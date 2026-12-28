//! Non-interactive directory discovery and staged SFTP downloads.
use std::{
	io::{ErrorKind, IsTerminal},
	path::{Component, Path, PathBuf},
	time::Duration,
};

use russh::client;
use russh_sftp::{
	client::{RawSftpSession, SftpSession, error::Error as SftpError},
	protocol::{FileType, StatusCode},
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

pub(super) fn destination(path: &str) -> Result<PathBuf> {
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

fn parents(path: &str) -> impl Iterator<Item = &str> {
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
					list(&sftp, path).await
				},
				Self::Get { source, target, limit } => {
					let sftp = SftpSession::new(channel.into_stream()).await?;
					download(&sftp, source, target, limit.unwrap_or(u64::MAX)).await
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

async fn list(sftp: &RawSftpSession, path: &str) -> Result<Reply> {
	for prefix in parents(path).chain([path]) {
		require(
			sftp.lstat(prefix).await?.attrs.file_type().is_dir(),
			"Expected a directory without links",
		)?;
	}
	let handle = sftp.opendir(path).await?.handle;
	let mut entries = Vec::new();
	let mut truncated = false;
	// The high-level read_dir eagerly collects every response, even with take().
	// Bound both the number of requests and retained entries.
	'pages: for page in 0..=MAX_ENTRIES + 2 {
		let batch = match sftp.readdir(handle.clone()).await {
			Ok(batch) => batch,
			Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
			Err(e) => return Err(e.into()),
		};
		if page == MAX_ENTRIES + 2 || batch.files.is_empty() {
			truncated = true;
			break;
		}
		for file in batch.files {
			let Ok(name) = std::str::from_utf8(file.filename.as_bytes()) else {
				truncated = true;
				continue;
			};
			if matches!(name, "." | "..") {
				continue;
			}
			if entries.len() == MAX_ENTRIES {
				truncated = true;
				break 'pages;
			}
			// Printable POSIX names may be displayable but unsuitable as local
			// names.
			if name.is_empty()
				|| name.len() > 255
				|| name.contains('/')
				|| name.chars().any(char::is_control)
			{
				truncated = true;
				continue;
			}
			let kind = match file.attrs.file_type() {
				FileType::File => "file",
				FileType::Dir => "dir",
				FileType::Symlink => "link",
				FileType::Other => "other",
			};
			entries.push(json!({"name":name, "kind":kind, "size":file.attrs.size}));
		}
	}
	sftp.close(handle).await?;
	sftp.close_session()?;
	Ok(Reply::Listing(json!({"entries":entries,"truncated":truncated})))
}

async fn download(sftp: &SftpSession, source: &str, target: PathBuf, limit: u64) -> Result<Reply> {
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
	let mut input = sftp.open(source).await?;
	let opened = input.metadata().await?;
	require(opened.file_type().is_file() && opened.size == Some(size), "Remote source changed")?;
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
	let bytes = tokio::io::copy(&mut (&mut input).take(size), &mut output).await?;
	require(
		bytes == size
			&& input.read(&mut [0]).await? == 0
			&& input.metadata().await?.size == Some(size),
		"Remote size mismatch",
	)?;
	input.close().await?;
	sftp.close().await?;
	output.flush().await?;
	output.sync_all().await?;
	drop(output);
	Ok(Reply::Download { staged, target, bytes })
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
