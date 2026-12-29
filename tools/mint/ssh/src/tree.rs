//! An explicit snapshot of selected worktree files. No Git walk or remote
//! overwrite.

use std::{
	collections::BTreeSet,
	fmt::Write as _,
	fs::{self, File, OpenOptions},
	io::Read,
	path::{Component, Path, PathBuf},
	time::Duration,
};

use russh::client;
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Error, Host, Pinned, Result, require, terminal};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
	root:      PathBuf,
	directory: String,
	files:     Vec<String>,
	task:      Option<String>,
}

pub(super) struct Batch {
	directory: String,
	files:     Vec<(String, Vec<u8>)>,
	command:   Option<String>,
}

pub(super) fn safe_name(name: &str) -> bool {
	let lower = name.to_ascii_lowercase();
	let base = lower.split('.').next().unwrap_or_default();
	let reserved = matches!(base, "con" | "nul" | "prn" | "aux" | "identity" | "credentials")
		|| ["com", "lpt"].iter().any(|prefix| {
			base
				.strip_prefix(prefix)
				.is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
		});
	!reserved
		&& !base.is_empty()
		&& !lower.starts_with("id_")
		&& !["pem", "pfx", "p12", "key", "ppk", "jks", "keystore", "kdbx", "ovpn", "env"]
			.iter()
			.any(|ext| lower.split('.').any(|s| s == *ext))
		&& !name.ends_with(['.', ' '])
		&& !name.starts_with(' ')
		&& name.len() <= 128
		&& name
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b" ._+-".contains(&b))
}

pub(super) fn plain(path: &Path, directory: bool) -> Result<()> {
	let metadata = fs::symlink_metadata(path)?;
	#[cfg(windows)]
	{
		use std::os::windows::fs::MetadataExt;

		use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
		require(
			metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
			"Refusing a reparse point",
		)?;
	}
	require(
		if directory {
			metadata.is_dir()
		} else {
			metadata.is_file()
		},
		"Expected ordinary local paths",
	)
}

#[cfg(windows)]
pub(super) fn open_file(path: &Path, root: &Path) -> Result<File> {
	use std::{
		ffi::OsString,
		os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
	};

	use windows_sys::Win32::Storage::FileSystem::{
		BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
		FILE_SHARE_READ, GetFileInformationByHandle, GetFinalPathNameByHandleW,
	};
	let file = OpenOptions::new()
		.read(true)
		.share_mode(FILE_SHARE_READ)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)?;
	let handle = file.as_raw_handle();
	let mut info = BY_HANDLE_FILE_INFORMATION::default();
	let mut name = vec![0u16; 32768];
	// SAFETY: file owns the handle for both calls and both output buffers are
	// writable.
	let (ok, len) = unsafe {
		(
			GetFileInformationByHandle(handle, &raw mut info),
			GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, 0) as usize,
		)
	};
	require(ok != 0 && len > 0 && len < name.len(), "Cannot verify the local file handle")?;
	let actual = PathBuf::from(OsString::from_wide(&name[..len]));
	require(
		info.nNumberOfLinks == 1
			&& info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
			&& actual.starts_with(root)
			&& actual == path,
		"Linked or redirected file",
	)?;
	Ok(file)
}

#[cfg(unix)]
pub(super) fn open_file(path: &Path, root: &Path) -> Result<File> {
	use std::os::unix::fs::MetadataExt;
	let file = OpenOptions::new().read(true).open(path)?;
	require(
		file.metadata()?.nlink() == 1 && path.canonicalize()?.starts_with(root),
		"Linked or redirected file",
	)?;
	Ok(file)
}

pub(super) fn bounded(file: File, limit: u64) -> Result<Vec<u8>> {
	let mut data = Vec::new();
	file.take(limit + 1).read_to_end(&mut data)?;
	require(data.len() as u64 <= limit, "Plan or files exceed size limits")?;
	Ok(data)
}

fn sha256(data: &[u8]) -> String {
	let mut digest = String::with_capacity(64);
	for byte in Sha256::digest(data) {
		write!(digest, "{byte:02x}").expect("writing to a string");
	}
	digest
}

fn snapshot(root: &Path, relative: &str, remaining: u64) -> Result<Vec<u8>> {
	require(relative.len() <= 512 && relative.split('/').count() <= 16, "Path too long or deep")?;
	let mut path = root.to_owned();
	let mut parts = relative.split('/').peekable();
	while let Some(part) = parts.next() {
		require(safe_name(part), "Unsafe, hidden or sensitive path component")?;
		path.push(part);
		plain(&path, parts.peek().is_some())?;
	}
	let data = bounded(open_file(&path, root)?, remaining.min(8 * 1024 * 1024))?;
	require(
		!data
			.windows(b"PRIVATE KEY-----".len())
			.any(|s| s == b"PRIVATE KEY-----")
			&& !data.starts_with(b"PuTTY-User-Key-File-"),
		"Refusing private key material",
	)?;
	Ok(data)
}

pub(super) fn local_root(root: &Path) -> Result<PathBuf> {
	require(
		root.is_absolute() && !root.components().any(|c| matches!(c, Component::ParentDir)),
		"Provide an absolute checkout root",
	)?;
	#[cfg(windows)]
	{
		use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
		let disk = match root.components().next() {
			Some(Component::Prefix(p)) => p.kind(),
			_ => return Err(Error::Message("Expected a local drive root")),
		};
		let std::path::Prefix::Disk(letter) = disk else {
			return Err(Error::Message("Expected a local drive root"));
		};
		let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
		// SAFETY: drive is a NUL-terminated UTF-16 volume root for this call.
		let kind = unsafe { GetDriveTypeW(drive.as_ptr()) };
		require(matches!(kind, 2 | 3), "Use a fixed or removable local drive")?;
	}
	for ancestor in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
		plain(ancestor, true)?;
	}
	let root = root.canonicalize()?;
	for part in root.components() {
		if let Component::Normal(name) = part {
			require(
				![".git", ".ssh", ".gnupg"]
					.iter()
					.any(|reserved| name.eq_ignore_ascii_case(reserved)),
				"Sensitive root",
			)?;
		}
	}
	Ok(root)
}

pub(super) fn prepare(host: &Host, path: &str, args: &[String]) -> Result<Option<Batch>> {
	let expected = match args {
		[] => None,
		[flag, digest] if flag == "--apply" => Some(digest),
		_ => return Err(Error::Message(super::USAGE)),
	};
	let bytes = bounded(File::open(path)?, 65536)?;
	let Plan { root, directory, files, task } =
		serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
			.map_err(|_| Error::Message("Invalid put-tree plan"))?;
	let root = local_root(&root)?;
	require(
		safe_name(&directory)
			&& directory.len() <= 64
			&& directory.as_bytes()[0].is_ascii_alphanumeric()
			&& directory
				.bytes()
				.all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
		"Expected a new directory name",
	)?;
	require((1..=128).contains(&files.len()), "Expected 1-128 selected files")?;
	let command = task
		.as_ref()
		.map(|name| host.tasks.get(name).ok_or(Error::Message("Unknown task")))
		.transpose()?;
	let mut selected = Vec::new();
	let mut manifest = Vec::new();
	let mut seen = BTreeSet::new();
	let mut remaining = 64 * 1024 * 1024;
	for relative in files {
		require(seen.insert(relative.to_ascii_lowercase()), "Duplicate file path")?;
		let data = snapshot(&root, &relative, remaining)?;
		remaining -= data.len() as u64;
		manifest.push(json!({"path":relative,"bytes":data.len(),"sha256":sha256(&data)}));
		selected.push((relative, data));
	}
	let mut preview = json!({"id":host.id,"host":host.host,"port":host.port,"user":host.user,
		"fingerprint":host.fingerprint,"root":root,"directory":directory,"task":task,"files":manifest});
	let mut binding = vec![preview.clone(), json!(command), json!(host.identity)];
	for jump in super::route::jumps(host) {
		binding.push(json!([
			"jump",
			jump.host,
			jump.port,
			jump.user,
			jump.identity,
			jump.fingerprint
		]));
	}
	if let Some(proxy) = &host.proxy {
		binding.push(json!(proxy));
	}
	let digest = sha256(&serde_json::to_vec(&binding).expect("JSON values serialize"));
	let Some(expected) = expected else {
		preview["approval"] = json!(digest);
		println!("{preview}");
		return Ok(None);
	};
	require(*expected == digest, "Preview changed. Review the new put-tree plan")?;
	// A single validated ASCII component, never an arbitrary shell path.
	let command = command.map(|cmd| format!("cd ./{directory} || exit 125\n{cmd}"));
	Ok(Some(Batch { directory, files: selected, command }))
}

impl Batch {
	async fn send(&self, ssh: &client::Handle<Pinned>, verified: &mut usize) -> Result<()> {
		let channel = ssh.channel_open_session().await?;
		channel.request_subsystem(true, "sftp").await?;
		let sftp = SftpSession::new(channel.into_stream()).await?;
		let home = sftp.canonicalize(".").await?.to_string();
		let home = home.trim_end_matches('/');
		let mut created = BTreeSet::new();
		sftp.create_dir(self.directory.as_str()).await?;
		for (relative, data) in &self.files {
			let mut parent = self.directory.clone();
			let mut parts = relative.split('/').peekable();
			while let Some(part) = parts.next() {
				require(
					sftp
						.symlink_metadata(parent.as_str())
						.await?
						.file_type()
						.is_dir()
						&& sftp.canonicalize(parent.as_str()).await? == format!("{home}/{parent}"),
					"Remote directory changed",
				)?;
				parent.push('/');
				parent.push_str(part);
				if parts.peek().is_some() && created.insert(parent.clone()) {
					sftp.create_dir(parent.as_str()).await?;
				}
			}
			let mut output = sftp
				.open_with_flags(
					parent.as_str(),
					OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
				)
				.await?;
			output.write_all(data).await?;
			output.close().await?;
			require(
				sftp
					.symlink_metadata(parent.as_str())
					.await?
					.file_type()
					.is_file()
					&& sftp.canonicalize(parent.as_str()).await? == format!("{home}/{parent}"),
				"Remote file changed",
			)?;
			let mut input = sftp.open(parent.as_str()).await?;
			let mut check = Vec::new();
			(&mut input)
				.take(data.len() as u64 + 1)
				.read_to_end(&mut check)
				.await?;
			input.close().await?;
			require(&check == data, "Remote verification failed")?;
			println!("{}", json!({"verified":relative,"bytes":data.len()}));
			*verified += 1;
		}
		sftp.close().await?;
		Ok(())
	}

	pub(super) async fn upload(self, ssh: &client::Handle<Pinned>) -> Result<u8> {
		let mut verified = 0;
		let result = tokio::time::timeout(Duration::from_secs(300), self.send(ssh, &mut verified))
			.await
			.unwrap_or(Err(Error::Message("Upload timed out")));
		if let Err(error) = result {
			for (relative, _) in &self.files[verified..] {
				println!("{}", json!({"unverified":relative}));
			}
			eprintln!("Upload failed. Inspect {} for partial files. No task started.", self.directory);
			return Err(error);
		}
		if let Some(command) = self.command {
			return terminal::run(ssh, Some(&command), &[], &crate::Login::default()).await;
		}
		Ok(0)
	}
}
