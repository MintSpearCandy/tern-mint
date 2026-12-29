//! A request gets a fresh subsystem on the original authenticated transport.
//! No file names or commands are sent to the terminal.
use std::{os::windows::fs::OpenOptionsExt, path::Path, time::Duration};

use russh::client;
use russh_sftp::{
	client::{SftpSession, error::Error as SftpError},
	protocol::{OpenFlags, StatusCode},
};
use serde_json::{Value, json};
use tokio::{
	sync::{oneshot, watch},
	time::{Instant, timeout},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

use super::{
	Request,
	file_ops::{self, Change},
};
use crate::{Error, Pinned, Result, browse, require, tree};

const OPEN: Duration = Duration::from_secs(15);
const TIMEOUT: Error = Error::Message("SFTP 请求超时");

fn cancelled() -> Value {
	json!({"event":"cancelled", "message":"已取消"})
}

fn done(bytes: u64) -> Value {
	json!({"event":"done","bytes":bytes,"total":bytes})
}

async fn open(ssh: &client::Handle<Pinned>) -> Result<SftpSession> {
	let channel = ssh.channel_open_session().await?;
	channel.request_subsystem(true, "sftp").await?;
	Ok(SftpSession::new(channel.into_stream()).await?)
}

async fn change(
	ssh: &client::Handle<Pinned>,
	action: Change<'_>,
	cancel: oneshot::Receiver<()>,
) -> Result<Value> {
	let sftp = tokio::select! {
		biased;
		_ = cancel => return Ok(cancelled()),
		result = timeout(OPEN, action.prepare(ssh)) => result.map_err(|_| TIMEOUT)??,
	};
	// Once a mutation is on the wire, cancellation cannot undo it. Wait
	// for the peer's status instead of reporting a false cancellation.
	timeout(OPEN, action.commit(&sftp))
		.await
		.map_err(|_| Error::Message("操作结果未知，请先刷新目录"))?
}

fn open_source(
	local: &str,
	size: Option<u64>,
	stamp: Option<&super::stamp::Stamp>,
) -> Result<(std::fs::File, u64)> {
	let source = browse::local_path(local)?;
	tree::plain(&source, false)?;
	let file = std::fs::OpenOptions::new()
		.read(true)
		.share_mode(FILE_SHARE_READ)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(source)?;
	let metadata = file.metadata()?;
	let bytes = metadata.len();
	require(metadata.is_file() && size.is_none_or(|n| n == bytes), "本地源文件已更改")?;
	if let Some(expected) = stamp {
		require(
			size == Some(bytes) && super::stamp::Stamp::read(&file).as_ref() == Some(expected),
			"本地源文件已更改",
		)?;
	}
	Ok((file, bytes))
}

pub(super) async fn run(
	ssh: &client::Handle<Pinned>,
	request: Request,
	mut cancel: oneshot::Receiver<()>,
	mut pause: watch::Receiver<bool>,
	progress: &watch::Sender<(u64, u64, bool)>,
) -> Result<Value> {
	let mut last = Instant::now();
	let report = async |bytes, total| {
		// Stop only between copy chunks. Keep the checked source handle and
		// exclusive staging file, and let the outer select handle cancellation.
		let paused = bytes < total && *pause.borrow_and_update();
		if paused {
			progress.send_replace((bytes, total, true));
			let _ = pause.wait_for(|held| !*held).await;
		}
		if paused || bytes == 0 || last.elapsed() >= Duration::from_millis(100) {
			progress.send_replace((bytes, total, false));
			last = Instant::now();
		}
		paused
	};
	match request {
		Request::List { remote, offset, .. } => tokio::select! {
			biased;
			_ = cancel => Ok(cancelled()),
			result = timeout(OPEN, file_ops::list(ssh, &remote, offset)) => result.map_err(|_| TIMEOUT)?,
		},
		Request::Preview { remote, size, mtime, .. } => tokio::select! {
			biased;
			_ = cancel => Ok(cancelled()),
			result = timeout(OPEN, file_ops::preview(ssh, &remote, size, mtime)) => result.map_err(|_| TIMEOUT)?,
		},
		Request::Mkdir { remote, .. } => change(ssh, Change::Mkdir(&remote), cancel).await,
		Request::Rename { remote, to, expected, .. } => {
			change(ssh, Change::Rename { from: &remote, to: &to, expected }, cancel).await
		},
		Request::Get { remote, local, size, mtime, .. } => {
			browse::remote_path(&remote, false)?;
			require(Path::new(&local).is_absolute(), "需要本地绝对路径")?;
			let target = browse::destination(&local)?;
			let copy = async {
				let sftp = timeout(OPEN, open(ssh)).await.map_err(|_| TIMEOUT)??;
				browse::download(&sftp, &remote, target, u64::MAX, size, mtime, report).await
			};
			let result = tokio::select! {
				biased;
				_ = cancel => return Ok(cancelled()),
				result = copy => result?,
			};
			let browse::Reply::Download { staged, target, bytes } = result else {
				unreachable!()
			};
			staged.persist_noclobber(target).map_err(|e| e.error)?;
			Ok(done(bytes))
		},
		Request::Put { remote, local, size, stamp, .. } => {
			browse::remote_path(&remote, false)?;
			require(Path::new(&local).is_absolute(), "需要本地绝对路径")?;
			// Check the actual read handle before opening any SFTP subsystem.
			let (file, bytes) = match open_source(&local, size, stamp.as_ref()) {
				Err(_) if stamp.is_some() => {
					return Ok(
						json!({"event":"error","code":"source_changed","message":"无法核对本地文件，请重新选择"}),
					);
				},
				result => result?,
			};
			let mut source = tokio::fs::File::from_std(file);
			let prepare = async {
				let sftp = open(ssh).await?;
				for parent in browse::parents(&remote) {
					require(
						sftp.symlink_metadata(parent).await?.file_type().is_dir(),
						"远端路径含链接或非目录",
					)?;
				}
				absent(&sftp, &remote).await?;
				Ok::<_, Error>(sftp)
			};
			let sftp = tokio::select! {
				biased;
				_ = &mut cancel => return Ok(cancelled()),
				result = timeout(OPEN, prepare) => result.map_err(|_| TIMEOUT)??,
			};
			let parent = remote.rfind('/').map_or("", |i| &remote[..=i]);
			let mut random = [0; 16];
			getrandom::fill(&mut random).map_err(|_| Error::Message("无法创建临时文件名"))?;
			let stage = format!("{parent}.mint-{:032x}.part", u128::from_le_bytes(random));
			// Wait for exclusive creation to finish before allowing cancellation:
			// only a temporary file we actually created may ever be removed.
			let mut out = sftp
				.open_with_flags(
					stage.as_str(),
					OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE,
				)
				.await?;
			let copied = tokio::select! {
				biased;
				_ = &mut cancel => None,
				// open_source excludes local writers for the handle's lifetime.
				result = browse::copy_exact(&mut source, &mut out, bytes, report, async |_| Ok(())) => Some(result),
			};
			// Drop queues a CLOSE without waiting for the server. Wait for its
			// reply even on cancellation before attempting to unlink the stage.
			let closed = timeout(OPEN, out.close()).await;
			let checked = match copied {
				Some(Ok(())) => tokio::select! {
					biased;
					_ = cancel => None,
					result = async {
						closed.map_err(|_| TIMEOUT)??;
						require(
							sftp.symlink_metadata(stage.as_str()).await?.size == Some(bytes),
							"远端大小不匹配",
						)?;
						absent(&sftp, &remote).await
					} => Some(result),
				},
				other => other,
			};
			// SSH_FXP_RENAME v3 must fail if the destination exists. Never
			// request the overwriting posix-rename extension. A commit in
			// flight is allowed to finish, even if cancellation arrives late.
			let outcome = match checked {
				None => Ok(cancelled()),
				Some(Err(error)) => Err(error),
				Some(Ok(())) => match sftp.rename(stage.as_str(), remote.as_str()).await {
					Ok(()) => return Ok(done(bytes)),
					Err(error) => Err(error.into()),
				},
			};
			// Keep CLOSE + REMOVE within the disconnected client's cleanup grace.
			require(
				matches!(timeout(Duration::from_secs(8), sftp.remove_file(stage)).await, Ok(Ok(()))),
				"请检查远端目录，临时文件可能未清除",
			)?;
			outcome
		},
		Request::Cancel { .. } | Request::Pause { .. } | Request::Resume { .. } => unreachable!(),
	}
}

async fn absent(sftp: &SftpSession, path: &str) -> Result<()> {
	match sftp.symlink_metadata(path).await {
		Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(()),
		Ok(_) => Err(Error::Message("远端文件已存在")),
		Err(e) => Err(e.into()),
	}
}

#[cfg(test)]
mod tests {
	use std::fs;

	use super::open_source;
	use crate::channel::stamp::Stamp;

	#[test]
	fn sender_checks_review_before_copy_and_accepts_legacy_requests() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("selected.bin");
		let other = dir.path().join("edited.bin");
		fs::write(&path, b"old").unwrap();
		fs::write(&other, b"new").unwrap();
		let local = path.to_str().unwrap();
		let stamp = Stamp::read(&fs::File::open(&path).unwrap()).unwrap();
		assert!(open_source(local, Some(3), Some(&stamp)).is_ok());
		assert!(open_source(local, None, Some(&stamp)).is_err());
		assert!(open_source(local, Some(4), Some(&stamp)).is_err());
		fs::rename(&other, &path).unwrap();
		assert!(open_source(local, Some(3), Some(&stamp)).is_err());
		assert!(open_source(local, Some(3), None).is_ok());
		let fresh = Stamp::read(&fs::File::open(&path).unwrap()).unwrap();
		let (reader, _) = open_source(local, Some(3), Some(&fresh)).unwrap();
		assert!(fs::write(&path, b"bad").is_err());
		drop(reader);
		// Same file identity and length, different revision. Set a known
		// timestamp rather than relying on clock granularity or sleeps.
		fs::write(&path, b"mod").unwrap();
		fs::File::options()
			.write(true)
			.open(&path)
			.unwrap()
			.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
			.unwrap();
		assert!(open_source(local, Some(3), Some(&fresh)).is_err());
		fs::remove_file(&path).unwrap();
		assert!(open_source(local, Some(3), Some(&fresh)).is_err());
	}
}
