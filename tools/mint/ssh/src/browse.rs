//! Non-interactive directory discovery and staged SFTP downloads.
use std::{
	io::{ErrorKind, IsTerminal},
	path::{Component, Path, PathBuf},
	time::Duration,
};

use russh::client;
use russh_sftp::{
	client::{RawSftpSession, SftpSession, error::Error as SftpError, fs::File},
	protocol::{FileAttributes, FileType, StatusCode},
};
use serde_json::json;
use tempfile::TempPath;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Error, Host, Pinned, Result, USAGE, require, tree};

const MAX_ENTRIES: usize = 200;
const MAX_COMPONENTS: usize = 64;

pub(super) enum Request<'a> {
	List(&'a str),
	Get { source: &'a str, target: PathBuf, limit: Option<u64> },
}

pub(super) enum Reply {
	Listing(serde_json::Value),
	Download { staged: TempPath, target: PathBuf, bytes: u64 },
}

pub(super) fn safe_name(s: &str) -> bool {
	!matches!(s, "" | "." | "..")
		&& s.len() <= 255
		&& !s.contains(['/', '\\', ':'])
		&& !s.chars().any(char::is_control)
}

pub(super) fn remote_path(path: &str, listing: bool) -> Result<()> {
	let tail = path.strip_prefix('/').unwrap_or(path);
	require(
		(listing && matches!(path, "." | "/"))
			|| (path.len() <= 4096
				&& tail.split('/').count() <= MAX_COMPONENTS
				&& tail.split('/').all(safe_name)),
		"Unsafe remote path",
	)
}

pub(super) fn local_name(name: &str) -> bool {
	let base = name
		.split('.')
		.next()
		.unwrap_or_default()
		.trim_end()
		.to_ascii_uppercase();
	!name.ends_with(['.', ' '])
		&& !name.contains([':', '<', '>', '"', '|', '?', '*'])
		&& !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
		&& !["COM", "LPT"].iter().any(|prefix| {
			base
				.strip_prefix(prefix)
				.is_some_and(|suffix| suffix.chars().count() == 1 && "0123456789¹²³".contains(suffix))
		})
}

pub(super) fn local_path(path: &str) -> Result<PathBuf> {
	let target = Path::new(path);
	require(
		!path.ends_with(['/', '\\']) && !path.chars().any(char::is_control),
		"Invalid download path",
	)?;
	for part in target.components() {
		match part {
			Component::ParentDir => return Err(Error::Message("Refusing parent traversal")),
			Component::Normal(s) if !local_name(&s.to_string_lossy()) => {
				return Err(Error::Message("Invalid local download path"));
			},
			#[cfg(windows)]
			Component::Prefix(p)
				if !matches!(p.kind(), std::path::Prefix::Disk(_)) || !target.is_absolute() =>
			{
				return Err(Error::Message("Expected a local download path"));
			},
			_ => {},
		}
	}
	let name = target
		.file_name()
		.and_then(|s| s.to_str())
		.ok_or(Error::Message("Missing download name"))?;
	require(safe_name(name), "Invalid download name")?;
	let target = std::path::absolute(target)?;
	for parent in target
		.ancestors()
		.skip(1)
		.collect::<Vec<_>>()
		.into_iter()
		.rev()
	{
		tree::plain(parent, true)?;
	}
	Ok(target)
}

pub(super) fn destination(path: &str) -> Result<PathBuf> {
	let target = local_path(path)?;
	match target.symlink_metadata() {
		Err(e) if e.kind() == ErrorKind::NotFound => Ok(target),
		Err(e) => Err(e.into()),
		Ok(_) => Err(Error::Message("Download target already exists")),
	}
}

pub(super) fn parse<'a>(host: &Host, args: &'a [String]) -> Result<Request<'a>> {
	match args {
		[op, path] if op == "list-json" => {
			require(!host.prompt, "Directory browsing cannot prompt for credentials")?;
			remote_path(path, true)?;
			Ok(Request::List(path))
		},
		[op, source, path, rest @ ..] if op == "get" => {
			let limit = match rest {
				[] => None,
				[flag, max] if flag == "--max-bytes" => Some(
					max.parse::<u64>()
						.map_err(|_| Error::Message("Invalid byte limit"))?,
				),
				_ => return Err(Error::Message(USAGE)),
			};
			require(
				!host.prompt || (rest.is_empty() && std::io::stdin().is_terminal()),
				"Download cannot prompt for credentials in this mode",
			)?;
			remote_path(source, false)?;
			Ok(Request::Get { source, target: destination(path)?, limit })
		},
		_ => Err(Error::Message(USAGE)),
	}
}

pub(super) fn parents(path: &str) -> impl Iterator<Item = &str> {
	path
		.match_indices('/')
		.filter(|(n, _)| *n > 0)
		.map(|(n, _)| &path[..n])
}

impl Request<'_> {
	pub(super) async fn fetch(self, session: &client::Handle<Pinned>) -> Result<Reply> {
		// Leave time for normal staging cleanup before a workbench process
		// timeout.
		let seconds = match &self {
			Self::List(_) => 10,
			Self::Get { limit: Some(_), .. } => 90,
			Self::Get { limit: None, .. } => 0,
		};
		let transfer = async {
			let channel = session.channel_open_session().await?;
			channel.request_subsystem(true, "sftp").await?;
			match self {
				Self::List(path) => {
					let sftp = RawSftpSession::new(channel.into_stream());
					sftp.init().await?;
					let (mut list, skipped) = page(&sftp, path, 0, false).await?;
					if skipped {
						list["truncated"] = json!(true);
					}
					Ok(Reply::Listing(list))
				},
				Self::Get { source, target, limit } => {
					let sftp = SftpSession::new(channel.into_stream()).await?;
					download(
						&sftp,
						source,
						target,
						limit.unwrap_or(u64::MAX),
						None,
						None,
						async |_, _| false,
					)
					.await
				},
			}
		};
		if seconds > 0 {
			tokio::time::timeout(Duration::from_secs(seconds), transfer)
				.await
				.map_err(|_| Error::Message("SFTP operation timed out"))?
		} else {
			transfer.await
		}
	}
}

pub(super) async fn page(
	sftp: &RawSftpSession,
	path: &str,
	offset: usize,
	metadata: bool,
) -> Result<(serde_json::Value, bool)> {
	require(offset <= 100_000, "Directory offset is too large")?;
	for prefix in parents(path).chain([path]) {
		require(
			sftp.lstat(prefix).await?.attrs.file_type().is_dir(),
			"Expected a directory without links",
		)?;
	}
	let handle = sftp.opendir(path).await?.handle;
	let mut entries = Vec::new();
	let mut truncated = false;
	let mut skipped = false;
	let mut remaining = offset;
	// The high-level read_dir eagerly collects every response, even with take().
	// Bound both the number of requests and retained entries.
	'pages: for page in 0..=offset + MAX_ENTRIES + 2 {
		let batch = match sftp.readdir(handle.clone()).await {
			Ok(batch) => batch,
			Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
			Err(e) => return Err(e.into()),
		};
		if page == offset + MAX_ENTRIES + 2 || batch.files.is_empty() {
			skipped = true;
			break;
		}
		for file in batch.files {
			let Ok(name) = std::str::from_utf8(file.filename.as_bytes()) else {
				skipped = true;
				continue;
			};
			if matches!(name, "." | "..") {
				continue;
			}
			// Printable POSIX names may be displayable but unsuitable as local
			// names.
			if name.is_empty()
				|| name.len() > 255
				|| name.contains('/')
				|| name.chars().any(char::is_control)
			{
				skipped = true;
				continue;
			}
			if remaining > 0 {
				remaining -= 1;
				continue;
			}
			if entries.len() == MAX_ENTRIES {
				truncated = true;
				break 'pages;
			}
			let kind = match file.attrs.file_type() {
				FileType::File => "file",
				FileType::Dir => "dir",
				FileType::Symlink => "link",
				FileType::Other => "other",
			};
			let mut item = json!({"name":name, "kind":kind, "size":file.attrs.size});
			// Keep list-json's wire format. The graphical view gets optional
			// attributes directly from READDIR, without one stat per row.
			if metadata {
				if let Some(time) = file.attrs.mtime {
					item["mtime"] = json!(time);
				}
				if let Some(mode) = file.attrs.permissions {
					item["mode"] = json!(mode & 0o7777);
				}
			}
			entries.push(item);
		}
	}
	sftp.close(handle).await?;
	sftp.close_session()?;
	Ok((json!({"entries":entries,"truncated":truncated}), skipped))
}

pub(super) async fn copy_exact<I: tokio::io::AsyncRead + Unpin>(
	input: &mut I,
	output: &mut (impl tokio::io::AsyncWrite + Unpin),
	size: u64,
	mut report: impl AsyncFnMut(u64, u64) -> bool,
	mut on_resume: impl AsyncFnMut(&I) -> Result<()>,
) -> Result<()> {
	let mut bytes = 0;
	let mut buf = vec![0; 64 * 1024];
	loop {
		if report(bytes, size).await {
			on_resume(input).await?;
		}
		if bytes == size {
			break;
		}
		let max = (size - bytes).min(buf.len() as u64) as usize;
		let n = input.read(&mut buf[..max]).await?;
		require(n != 0, "Source size mismatch")?;
		output.write_all(&buf[..n]).await?;
		bytes += n as u64;
	}
	require(input.read(&mut [0]).await? == 0, "Source size mismatch")
}

pub(super) async fn download(
	sftp: &SftpSession,
	source: &str,
	target: PathBuf,
	limit: u64,
	expected: Option<u64>,
	expected_mtime: Option<u64>,
	report: impl AsyncFnMut(u64, u64) -> bool,
) -> Result<Reply> {
	for prefix in parents(source) {
		require(
			sftp.symlink_metadata(prefix).await?.file_type().is_dir(),
			"Expected a directory without links",
		)?;
	}
	let attrs = sftp.symlink_metadata(source).await?;
	require(attrs.file_type().is_file(), "Expected a regular file without links")?;
	let size = attrs.size.ok_or(Error::Message("Missing file size"))?;
	require(size <= limit, "Download exceeds byte limit")?;
	const CHANGED: &str = "远端文件已更改，请刷新目录";
	require(
		expected.is_none_or(|n| n == size)
			&& expected_mtime.is_none_or(|time| attrs.mtime.map(u64::from) == Some(time)),
		CHANGED,
	)?;
	let mut input = sftp.open(source).await?;
	let opened = input.metadata().await?;
	require(
		opened.file_type().is_file()
			&& opened.size == Some(size)
			&& attrs.mtime.zip(opened.mtime).is_none_or(|(a, b)| a == b),
		CHANGED,
	)?;
	// LSTAT follows the name while FSTAT follows the original handle.
	// Either can diverge during a pause. Some servers only supply a time
	// on one of them. Require each available timestamp to remain stable.
	let same = |initial: &FileAttributes, current: FileAttributes| {
		current.file_type().is_file()
			&& current.size == Some(size)
			&& initial.mtime.is_none_or(|time| current.mtime == Some(time))
	};
	let check = async |file: &File| {
		tokio::time::timeout(Duration::from_secs(15), async {
			require(same(&opened, file.metadata().await?), CHANGED)?;
			require(same(&attrs, sftp.symlink_metadata(source).await?), CHANGED)
		})
		.await
		.map_err(|_| Error::Message("SFTP 请求超时"))?
	};
	let (file, staged) = tempfile::Builder::new()
		.prefix(".mint-")
		.suffix(".part")
		.tempfile_in(
			target
				.parent()
				.ok_or(Error::Message("Missing download directory"))?,
		)?
		.into_parts();
	let mut output = tokio::fs::File::from_std(file);
	copy_exact(&mut input, &mut output, size, report, &check).await?;
	output.flush().await?;
	output.sync_all().await?;
	drop(output);
	check(&input).await?;
	input.close().await?;
	sftp.close().await?;
	Ok(Reply::Download { staged, target, bytes: size })
}

impl Reply {
	pub(super) fn publish(self) -> Result<()> {
		match self {
			Self::Listing(value) => println!("{value}"),
			Self::Download { staged, target, bytes } => {
				staged
					.persist_noclobber(target)
					.map_err(|error| error.error)?;
				println!("Downloaded {bytes} bytes");
			},
		}
		Ok(())
	}
}
