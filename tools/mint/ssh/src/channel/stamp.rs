//! Shared by the Windows file page and the authenticated SSH file channel.
//! Bind a review to the open file, not just its path. Never persist or log it.
use std::{fs::File, mem::size_of, os::windows::io::AsRawHandle};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Storage::FileSystem::{
	FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_ID_INFO,
	FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
	volume:  u64,
	file:    [u8; 16],
	written: i64,
	changed: i64,
}

impl Stamp {
	pub(super) fn read(file: &File) -> Option<Self> {
		let mut id = FILE_ID_INFO::default();
		let mut basic = FILE_BASIC_INFO::default();
		let handle = file.as_raw_handle();
		// SAFETY: file owns the live handle. Each class matches its writable
		// result type and exact byte length. No pointers escape either call.
		let ok = unsafe {
			GetFileInformationByHandleEx(
				handle,
				FileIdInfo,
				(&raw mut id).cast(),
				size_of::<FILE_ID_INFO>() as u32,
			) != 0
				&& GetFileInformationByHandleEx(
					handle,
					FileBasicInfo,
					(&raw mut basic).cast(),
					size_of::<FILE_BASIC_INFO>() as u32,
				) != 0
		};
		(ok && basic.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0
			&& id.FileId.Identifier != [0; 16])
			.then_some(Self {
				volume:  id.VolumeSerialNumber,
				file:    id.FileId.Identifier,
				written: basic.LastWriteTime,
				changed: basic.ChangeTime,
			})
	}
}

#[cfg(test)]
mod tests {
	use std::{fs, os::windows::fs::OpenOptionsExt};

	use windows_sys::Win32::Storage::FileSystem::{
		FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
	};

	use super::*;

	#[test]
	fn equal_length_replacement_is_not_the_reviewed_source() {
		let dir = tempfile::tempdir().unwrap();
		let first = dir.path().join("a");
		let second = dir.path().join("b");
		fs::write(&first, b"aaa").unwrap();
		fs::write(&second, b"bbb").unwrap();
		let reviewed = fs::OpenOptions::new()
			.access_mode(FILE_READ_ATTRIBUTES)
			.share_mode(FILE_SHARE_READ)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
			.open(&first)
			.unwrap();
		assert_eq!(reviewed.metadata().unwrap().len(), 3);
		let stamp = Stamp::read(&reviewed).unwrap();
		drop(reviewed);
		let wire = serde_json::to_vec(&stamp).unwrap();
		let expected = serde_json::from_slice::<Stamp>(&wire).unwrap();
		assert!(Stamp::read(&File::open(&first).unwrap()).as_ref() == Some(&expected));
		fs::rename(second, &first).unwrap();
		let new = Stamp::read(&File::open(&first).unwrap()).unwrap();
		assert!(new.file != expected.file);
	}
}
