//! The rolling .bak follows every edit. Before the first checkout write,
//! preserve the unmodified, old-reader-compatible catalog separately.
use std::os::windows::io::AsRawHandle as _;

use windows_sys::Win32::Storage::FileSystem::{
	BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
};

use super::*;

/// open_local rejects reparse points. Also reject a file that aliases
/// another path before reading its contents into a private backup.
pub(super) fn bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
	let Some(file) = open_local(path)? else {
		return Ok(None);
	};
	let mut info = BY_HANDLE_FILE_INFORMATION::default();
	// SAFETY: file is live and info is writable throughout this call.
	let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
	require(ok != 0 && info.nNumberOfLinks == 1, &err())?;
	let mut data = Vec::new();
	file
		.take(LIMIT as u64 + 1)
		.read_to_end(&mut data)
		.map_err(|_| err())?;
	require(data.len() <= LIMIT, &tr!("projects.limit"))?;
	Ok(Some(data))
}

/// Return false for an occupied name containing different bytes. Never
/// replace an earlier snapshot, even if a non-cooperating writer races us.
fn keep(path: &Path, data: &[u8]) -> Result<bool, String> {
	if let Some(previous) = bytes(path)? {
		return Ok(previous == data);
	}
	let mut temp = NamedTempFile::new_in(path.parent().ok_or_else(err)?).map_err(|_| err())?;
	temp.write_all(data).map_err(|_| err())?;
	temp.as_file().sync_all().map_err(|_| err())?;
	temp.persist_noclobber(path).map_err(|_| stale())?;
	Ok(true)
}

/// Called only on bytes already deserialized, validated and matched to the
/// user's snapshot under the profile catalog lock.
pub(super) fn preserve(file: &Path, data: &[u8]) -> Result<(), String> {
	require(file.file_name().is_some_and(|s| s == CATALOG), &err())?;
	// Even empty arrays and explicit nulls are unknown fields to old clients.
	let raw: serde_json::Value = serde_json::from_slice(data).map_err(|_| err())?;
	if raw.get("checkouts").is_some()
		|| raw["bindings"]
			.as_array()
			.is_some_and(|rows| rows.iter().any(|r| r.get("checkout").is_some()))
	{
		return Ok(());
	}
	if !keep(&file.with_extension("pre-checkouts.json"), data)? {
		let digest = stencil_encoding::hex::encode(&Sha256::digest(data));
		let alternate = file.with_extension(format!("pre-checkouts-{digest}.json"));
		require(keep(&alternate, data)?, &stale())?;
	}
	Ok(())
}
