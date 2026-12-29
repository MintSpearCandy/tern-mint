//! Publish with FileRenameInfo on a pinned staging handle. Never request
//! replace, never merge into an existing directory, never recursively clean.
use std::{
	collections::BTreeSet,
	fs::{self, File},
	os::windows::{
		ffi::OsStrExt,
		fs::{MetadataExt, OpenOptionsExt},
		io::AsRawHandle,
	},
	path::{Path, PathBuf},
};

use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use windows_sys::Win32::Storage::FileSystem::{
	BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
	FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ,
	FILE_SHARE_WRITE, FileRenameInfo, GetFileInformationByHandle, SetFileInformationByHandle,
};

use super::{Download, LOCAL, Result, require};

fn info(f: &File) -> Result<BY_HANDLE_FILE_INFORMATION> {
	let mut i = BY_HANDLE_FILE_INFORMATION::default();
	// SAFETY: f is live and i is writable for the call.
	let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &raw mut i) };
	require(ok != 0 && i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0, LOCAL)?;
	Ok(i)
}

fn pin(path: &Path, rename: bool) -> Result<File> {
	let f = File::options()
		.access_mode(FILE_READ_ATTRIBUTES | if rename { DELETE } else { 0 })
		.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
		.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)?;
	info(&f)?;
	require(f.metadata()?.is_dir(), LOCAL)?;
	Ok(f)
}

fn temporary(d: &Download) -> PathBuf {
	d.root.join(format!(".mint-build-{}.partial", d.run))
}

pub(super) fn check(d: &Download) -> Result<Vec<File>> {
	let canonical = crate::tree::local_root(&d.root)?;
	let actual = canonical.to_string_lossy();
	require(
		actual
			.strip_prefix(r"\\?\")
			.unwrap_or(&actual)
			.eq_ignore_ascii_case(&d.root.to_string_lossy()),
		LOCAL,
	)?;
	let mut pins = Vec::new();
	for p in d.root.ancestors().collect::<Vec<_>>().into_iter().rev() {
		pins.push(pin(p, false)?);
	}
	let f = pins.last().unwrap();
	let i = info(f)?;
	let index = (u64::from(i.nFileIndexHigh) << 32) | u64::from(i.nFileIndexLow);
	let stamp =
		format!("{:08x}{:016x}{:016x}", i.dwVolumeSerialNumber, index, f.metadata()?.creation_time());
	require(index != 0 && stamp == d.identity, LOCAL)?;
	for p in [temporary(d), d.destination()] {
		require(
			fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
			LOCAL,
		)?;
	}
	Ok(pins)
}

pub(super) struct Ready {
	_ancestors: Vec<File>,
	dir:        File,
	final_name: PathBuf,
}

impl Ready {
	pub(super) fn publish(self) -> Result<()> {
		let name = self
			.final_name
			.as_os_str()
			.encode_wide()
			.collect::<Vec<_>>();
		let bytes = name.len() * 2;
		require(bytes <= 65532, LOCAL)?;
		let size = size_of::<FILE_RENAME_INFO>() + bytes;
		let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
		let rename = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
		// SAFETY: usize provides pointer alignment, size includes the entire
		// flexible UTF-16 field. Zeroed flags leave ReplaceIfExists disabled.
		let ok = unsafe {
			(*rename).FileNameLength = bytes as u32;
			std::ptr::copy_nonoverlapping(
				name.as_ptr(),
				(&raw mut (*rename).FileName).cast::<u16>(),
				name.len(),
			);
			SetFileInformationByHandle(
				self.dir.as_raw_handle(),
				FileRenameInfo,
				rename.cast(),
				size as u32,
			)
		};
		require(ok != 0, "Cannot publish the verified build folder. No replacement attempted")
	}
}

async fn write(path: &Path, data: &[u8]) -> Result<File> {
	let f = File::options()
		.create_new(true)
		.read(true)
		.write(true)
		.share_mode(FILE_SHARE_READ)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)?;
	require(info(&f)?.nNumberOfLinks == 1 && f.metadata()?.is_file(), LOCAL)?;
	let mut writer = tokio::fs::File::from_std(f);
	writer.write_all(data).await?;
	writer.flush().await?;
	writer.sync_all().await?;
	writer.rewind().await?;
	let mut buf = vec![0; 65536];
	for chunk in data.chunks(buf.len()) {
		writer.read_exact(&mut buf[..chunk.len()]).await?;
		require(&buf[..chunk.len()] == chunk, LOCAL)?;
	}
	let f = writer.into_std().await;
	require(f.metadata()?.len() == data.len() as u64 && info(&f)?.nNumberOfLinks == 1, LOCAL)?;
	Ok(f)
}

pub(super) async fn stage(d: &Download) -> Result<Ready> {
	let receipt = d.verified().await?;
	let ancestors = check(d)?;
	let tmp = temporary(d);
	fs::create_dir(&tmp)?;
	let dir = pin(&tmp, true)?;
	let mut pinned = Vec::new();
	let mut dirs = BTreeSet::new();
	let mut expected = BTreeSet::new();
	let mut tail = d.data.as_slice();
	for item in &d.header.as_ref().unwrap().0.artifacts {
		let mut path = tmp.join("files");
		let mut parts = item.path.split('/').peekable();
		while let Some(part) = parts.next() {
			if dirs.insert(path.clone()) {
				fs::create_dir(&path)?;
				pinned.push(pin(&path, false)?);
				expected.insert(path.clone());
			}
			path.push(part);
			if parts.peek().is_none() {
				break;
			}
		}
		let (data, rest) = tail.split_at(item.bytes);
		pinned.push(write(&path, data).await?);
		expected.insert(path);
		tail = rest;
	}
	let path = tmp.join("receipt.json");
	pinned.push(write(&path, receipt).await?);
	expected.insert(path);
	dirs.insert(tmp);
	for folder in dirs {
		for child in fs::read_dir(folder)? {
			require(expected.remove(&child?.path()), LOCAL)?;
		}
	}
	require(expected.is_empty(), LOCAL)?;
	Ok(Ready { _ancestors: ancestors, dir, final_name: d.destination() })
}
