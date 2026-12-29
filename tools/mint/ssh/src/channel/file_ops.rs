//! Desktop file operations on a fresh subsystem of the current SSH login.
//! All paths are POSIX paths, including those rooted at the user's SFTP home.
use russh::client;
use russh_sftp::{
	client::{RawSftpSession, error::Error as SftpError},
	protocol::{FileAttributes, FileType, OpenFlags, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Error, Pinned, Result, browse, require};

const TEXT_LIMIT: u64 = 64 * 1024;
const CHANGED: &str = "远端文件已更改，请刷新目录";

async fn open(ssh: &client::Handle<Pinned>) -> Result<RawSftpSession> {
	let channel = ssh.channel_open_session().await?;
	channel.request_subsystem(true, "sftp").await?;
	let sftp = RawSftpSession::new(channel.into_stream());
	require(sftp.init().await?.version == 3, "需要 SFTP v3")?;
	Ok(sftp)
}

pub(super) async fn list(
	ssh: &client::Handle<Pinned>,
	remote: &str,
	offset: usize,
) -> Result<Value> {
	browse::remote_path(remote, true)?;
	let sftp = open(ssh).await?;
	let (mut page, skipped) = browse::page(&sftp, remote, offset, true).await?;
	page["event"] = json!("listing");
	page["skipped"] = json!(skipped);
	Ok(page)
}

fn hidden_control(c: char) -> bool {
	// Keep ordinary text, including scripts and emoji which use joiners.
	matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn path(name: &str) -> Result<()> {
	browse::remote_path(name, false)?;
	require(
		!name.chars().any(|c| {
			hidden_control(c) || matches!(c, '\u{200b}' | '\u{2028}' | '\u{2029}' | '\u{feff}')
		}),
		"路径含不可见字符",
	)
}

async fn parents(sftp: &RawSftpSession, name: &str) -> Result<()> {
	for parent in browse::parents(name) {
		require(sftp.lstat(parent).await?.attrs.file_type().is_dir(), "远端路径含链接或非目录")?;
	}
	Ok(())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
	File,
	Dir,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Expected {
	kind:  Kind,
	size:  Option<u64>,
	mtime: Option<u64>,
}

impl Expected {
	fn matches(self, attrs: &FileAttributes) -> bool {
		let kind = match self.kind {
			Kind::File => FileType::File,
			Kind::Dir => FileType::Dir,
		};
		attrs.file_type() == kind
			&& self.size.is_none_or(|size| attrs.size == Some(size))
			&& self
				.mtime
				.is_none_or(|time| attrs.mtime.map(u64::from) == Some(time))
	}
}

#[derive(Clone, Copy)]
pub(super) enum Change<'a> {
	Mkdir(&'a str),
	Rename { from: &'a str, to: &'a str, expected: Option<Expected> },
}

impl<'a> Change<'a> {
	fn destination(self) -> Result<&'a str> {
		let target = match self {
			Self::Mkdir(name) => name,
			Self::Rename { from, to, .. } => {
				path(from)?;
				// None (relative to home) differs from Some("") (the root).
				require(
					from != to && from.rsplit_once('/').map(|s| s.0) == to.rsplit_once('/').map(|s| s.0),
					"仅支持同一目录内重命名",
				)?;
				to
			},
		};
		path(target)?;
		Ok(target)
	}

	pub(super) async fn prepare(self, ssh: &client::Handle<Pinned>) -> Result<RawSftpSession> {
		let target = self.destination()?;
		let sftp = open(ssh).await?;
		parents(&sftp, target).await?;
		match sftp.lstat(target).await {
			Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {},
			Ok(_) => return Err(Error::Message("远端目标已存在，请更换名称")),
			Err(e) => return Err(e.into()),
		}
		if let Self::Rename { from, expected, .. } = self {
			let source = sftp.lstat(from).await?.attrs;
			require(
				matches!(source.file_type(), FileType::Dir | FileType::File),
				"请选择普通文件或目录",
			)?;
			require(expected.is_none_or(|e| e.matches(&source)), CHANGED)?;
		}
		Ok(sftp)
	}

	pub(super) async fn commit(self, sftp: &RawSftpSession) -> Result<Value> {
		// Only standard SSH_FXP_RENAME v3. The server must refuse a name
		// created after the LSTAT check. Never use posix-rename here.
		match self {
			Self::Mkdir(name) => sftp.mkdir(name, FileAttributes::empty()).await?,
			Self::Rename { from, to, .. } => sftp.rename(from, to).await?,
		};
		Ok(json!({"event":"changed"}))
	}
}

fn text(bytes: Vec<u8>) -> Result<String> {
	let message = "仅支持预览 UTF-8 文本";
	let text = String::from_utf8(bytes).map_err(|_| Error::Message(message))?;
	require(
		text
			.chars()
			.all(|c| matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && !hidden_control(c))),
		message,
	)?;
	Ok(text)
}

pub(super) async fn preview(
	ssh: &client::Handle<Pinned>,
	remote: &str,
	size: u64,
	mtime: Option<u64>,
) -> Result<Value> {
	path(remote)?;
	require(size <= TEXT_LIMIT, "预览上限为 64 KiB")?;
	let sftp = open(ssh).await?;
	parents(&sftp, remote).await?;
	let before = sftp.lstat(remote).await?.attrs;
	require(Expected { kind: Kind::File, size: Some(size), mtime }.matches(&before), CHANGED)?;
	let same = |attrs: FileAttributes| {
		attrs.file_type().is_file() && attrs.size == Some(size) && attrs.mtime == before.mtime
	};
	let handle = sftp
		.open(remote, OpenFlags::READ, FileAttributes::empty())
		.await?
		.handle;
	require(same(sftp.fstat(handle.clone()).await?.attrs), CHANGED)?;
	// Issue bounded reads instead of the pipelined reader, which can
	// prefetch beyond a preview's limit. Require EOF at exactly this size.
	let mut bytes = Vec::with_capacity(size as usize);
	while bytes.len() < size as usize {
		let len = (size as usize - bytes.len()).min(32 * 1024);
		let data = sftp
			.read(handle.clone(), bytes.len() as u64, len as u32)
			.await?
			.data;
		require(!data.is_empty() && data.len() <= len, CHANGED)?;
		bytes.extend_from_slice(&data);
	}
	match sftp.read(handle.clone(), size, 1).await {
		Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => {},
		Ok(data) if data.data.is_empty() => {},
		_ => return Err(Error::Message(CHANGED)),
	}
	require(same(sftp.fstat(handle.clone()).await?.attrs), CHANGED)?;
	sftp.close(handle).await?;
	require(same(sftp.lstat(remote).await?.attrs), CHANGED)?;
	Ok(json!({"event":"text","text":text(bytes)?}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_never_switch_parent_or_resolve_a_path_expression() {
		let valid = |from, to| {
			Change::Rename { from, to, expected: None }
				.destination()
				.is_ok()
		};
		assert!(valid("/board", "/开发板"));
		assert!(valid("board", "next"));
		assert!(valid("a/b", "a/c"));
		for (from, to) in [
			("/board", "board"),
			("board", "/next"),
			("/dir/board", "dir/next"),
			("a/x", "b/x"),
			("a/x", "a/x"),
			("a/x", "a/.."),
			("a/x", "a/."),
			("a/../x", "a/../y"),
			("x", r"a\b"),
			("x", "C:tmp"),
			("x", "x\u{2066}y"),
			("x\n", "y"),
		] {
			assert!(!valid(from, to));
		}
	}

	#[test]
	fn preview_keeps_line_endings_and_never_emits_untrusted_terminal_controls() {
		let content = "\u{feff}name: 开发板\r\n\tok\nक्\u{200d}ष\n";
		assert_eq!(text(content.as_bytes().to_vec()).unwrap(), content);
		for bytes in [
			&b"abc\xff"[..],
			b"a\0b",
			b"\x1b[32mOK",
			"\u{009b}31m".as_bytes(),
			"ok\u{202e}evil".as_bytes(),
		] {
			assert!(text(bytes.to_vec()).is_err());
		}
	}
}
