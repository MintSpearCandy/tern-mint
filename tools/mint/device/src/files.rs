//! File operations belong to one connected session. Recording is lossless
//! up to the first failed batch; a slow disk ends the capture, never the link.
use std::{
	io,
	path::{Component, Path, PathBuf},
	sync::Arc,
};

use tokio::{
	fs::{self, File, OpenOptions},
	io::{AsyncWrite, AsyncWriteExt},
	sync::mpsc,
	task::JoinHandle,
};

fn local(path: &Path) -> bool {
	if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
		return false;
	}
	#[cfg(windows)]
	{
		use std::path::Prefix;
		let Some(Component::Prefix(prefix)) = path.components().next() else {
			return false;
		};
		if !matches!(prefix.kind(), Prefix::Disk(_)) {
			return false;
		}
		for component in path.components() {
			if let Component::Normal(name) = component {
				let name = name.to_string_lossy();
				let stem = name
					.split('.')
					.next()
					.unwrap()
					.trim_end()
					.to_ascii_uppercase();
				if name.contains(':')
					|| name.ends_with([' ', '.'])
					|| matches!(stem.as_str(), "AUX" | "PRN" | "CON" | "NUL" | "CONIN$" | "CONOUT$")
					|| ["COM", "LPT"].iter().any(|prefix| {
						stem
							.strip_prefix(prefix)
							.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_numeric()))
					}) {
					return false;
				}
			}
		}
	}
	path.file_name().is_some()
}

fn redirected(meta: &std::fs::Metadata) -> bool {
	#[cfg(windows)]
	{
		use std::os::windows::fs::MetadataExt;

		use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
		meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
	}
	#[cfg(not(windows))]
	{
		meta.is_symlink()
	}
}

pub async fn open(path: &Path, record: bool) -> io::Result<File> {
	tokio::time::timeout(std::time::Duration::from_secs(3), open_file(path, record))
		.await
		.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "打开文件超时，请检查文件状态"))?
}

async fn open_file(path: &Path, record: bool) -> io::Result<File> {
	let bad =
		|| io::Error::new(io::ErrorKind::InvalidInput, "仅支持普通文件绝对路径，不能使用设备或链接");
	if !local(path) {
		return Err(bad());
	}
	for parent in path
		.ancestors()
		.skip(1)
		.collect::<Vec<_>>()
		.into_iter()
		.rev()
	{
		if redirected(&fs::symlink_metadata(parent).await?) {
			return Err(bad());
		}
	}
	if !record {
		let meta = fs::symlink_metadata(path).await?;
		if !meta.is_file() || redirected(&meta) {
			return Err(bad());
		}
	}
	let mut options = OpenOptions::new();
	options.read(!record).write(record).create_new(record);
	#[cfg(windows)]
	{
		use windows_sys::Win32::Storage::FileSystem::{
			FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
		};
		options
			.share_mode(FILE_SHARE_READ)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
	}
	let file = options.open(path).await?;
	let meta = file.metadata().await?;
	if !meta.is_file() || redirected(&meta) {
		return Err(bad());
	}
	Ok(file)
}

type Chunk = Arc<[u8]>;
async fn drain(
	mut file: impl AsyncWrite + Unpin,
	mut rx: mpsc::Receiver<Chunk>,
) -> (u64, io::Result<()>) {
	let mut written = 0;
	let result = async {
		while let Some(bytes) = rx.recv().await {
			file.write_all(&bytes).await?;
			// A Tokio file may report a deferred error on the next flush.
			file.flush().await?;
			written += bytes.len() as u64;
		}
		Ok(())
	}
	.await;
	(written, result)
}

pub struct Recorder {
	pub truncated: bool,
	pub path:      PathBuf,
	pub queued:    u64,
	tx:            Option<mpsc::Sender<Chunk>>,
	pub task:      JoinHandle<(u64, io::Result<()>)>,
}

impl Recorder {
	pub fn start(path: PathBuf, file: File) -> Self {
		// At most 64 x 16 KiB queued, shared with the display by Arc.
		let (tx, rx) = mpsc::channel(64);
		Self { path, queued: 0, tx: Some(tx), task: tokio::spawn(drain(file, rx)), truncated: false }
	}

	pub fn push(&mut self, bytes: &Chunk) -> bool {
		if let Some(tx) = &self.tx {
			if tx.try_send(bytes.clone()).is_err() {
				self.truncated = true;
				self.stop();
				return false;
			}
			self.queued += bytes.len() as u64;
		}
		true
	}

	pub fn stop(&mut self) {
		self.tx.take();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(windows)]
	#[test]
	fn reject_special_files_before_opening() {
		for path in [
			r"relative",
			r"C:\NUL.bin",
			r"C:\COM1",
			r"C:\com¹.log",
			r"C:\logs\Lpt2.bin",
			r"C:\a:stream",
			r"C:\a\..\b",
			r"\\.\COM1",
			r"\\host\share\a",
			r"\\?\C:\a",
		] {
			assert!(!local(Path::new(path)), "{path}");
		}
		assert!(local(Path::new(r"C:\a b\数据.bin")));
	}

	#[tokio::test]
	async fn full_recorder_stops_at_a_contiguous_prefix() {
		let (tx, rx) = mpsc::channel(1);
		let mut recording = Recorder {
			truncated: false,
			path:      PathBuf::new(),
			queued:    0,
			tx:        Some(tx),
			task:      tokio::spawn(drain(Vec::new(), rx)),
		};
		assert!(recording.push(&Arc::from(&b"first"[..])));
		assert!(!recording.push(&Arc::from(&b"second"[..])));
		assert!(recording.truncated);
		assert!(recording.tx.is_none());
		let (bytes, result) = recording.task.await.unwrap();
		result.unwrap();
		assert_eq!(bytes, 5);
	}

	#[tokio::test]
	async fn output_failure_reports_last_complete_batch() {
		let (mut file, peer) = tokio::io::duplex(5);
		let (tx, rx) = mpsc::channel(2);
		tx.try_send(Arc::from(&b"first"[..])).unwrap();
		tx.try_send(Arc::from(&b"second"[..])).unwrap();
		drop(tx);
		let (result, _) = tokio::join!(drain(&mut file, rx), async {
			tokio::task::yield_now().await;
			drop(peer)
		});
		assert_eq!(result.0, 5);
		assert!(result.1.is_err());
	}
}
