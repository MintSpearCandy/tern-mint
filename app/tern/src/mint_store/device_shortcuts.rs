//! Explicitly saved, local device payloads. No launch, history or automatic
//! send reads from this file. UI sessions only copy a chosen entry into a
//! draft.
use std::path::Path;

use stencil_encoding::hex;

use super::{CORRUPT, IO, STALE, Store, profile, read, require, write};

const FILE: &str = "device-shortcuts-v1.json";
pub(crate) const MAX: usize = 8;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
	pub name:  String,
	pub draft: Draft,
}

// v1 stores a format index. Never reorder FORMATS in an existing version.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
	pub kind:  usize,
	pub data:  String,
	pub count: u16,
	pub delay: u64,
}
pub(crate) const FORMATS: [&str; 5] = ["hex", "txt", "cr", "lf", "crlf"];
impl Draft {
	pub fn bytes(&self) -> Option<Vec<u8>> {
		let Self { kind, data, count, delay } = self;
		if data.is_empty()
			|| data.len() > 4090
			|| data.chars().any(char::is_control)
			|| !(1..=1000).contains(count)
			|| !(50..=60000).contains(delay)
		{
			return None;
		}
		if *kind == 0 {
			let mut bytes = Vec::new();
			for part in data.split_ascii_whitespace() {
				bytes.extend(hex::decode(part.as_bytes())?);
			}
			return (!bytes.is_empty()).then_some(bytes);
		}
		let mut bytes = data.as_bytes().to_vec();
		bytes.extend_from_slice(match kind {
			1 => b"",
			2 => b"\r",
			3 => b"\n",
			4 => b"\r\n",
			_ => return None,
		});
		Some(bytes)
	}
}

fn validate(entries: &[Entry]) -> Result<(), String> {
	require(entries.len() <= MAX, CORRUPT)?;
	for (i, entry) in entries.iter().enumerate() {
		let name = &entry.name;
		require(
			!name.is_empty()
				&& name.trim() == name
				&& name.len() <= 64
				&& !name.chars().any(char::is_control)
				&& !entries[..i]
					.iter()
					.any(|other| other.name.eq_ignore_ascii_case(name))
				&& entry.draft.bytes().is_some(),
			CORRUPT,
		)?;
	}
	Ok(())
}

fn load_in(dir: &Path) -> Result<Vec<Entry>, String> {
	let Some(bytes) = read(&dir.join(FILE), 96 * 1024)? else {
		return Ok(Vec::new());
	};
	let entries: Vec<Entry> = serde_json::from_slice(&bytes).map_err(|_| CORRUPT)?;
	validate(&entries)?;
	Ok(entries)
}

pub(crate) fn load() -> Result<Vec<Entry>, String> {
	load_in(&profile()?)
}

fn replace_in(store: Store, previous: &[Entry], next: Vec<Entry>) -> Result<Vec<Entry>, String> {
	validate(&next)?;
	require(load_in(&store.dir)? == previous, STALE)?;
	write(&store.dir.join(FILE), &serde_json::to_vec(&next).map_err(|_| IO)?)?;
	Ok(next)
}

pub(crate) fn replace(previous: &[Entry], next: Vec<Entry>) -> Result<Vec<Entry>, String> {
	replace_in(Store::open(profile()?)?, previous, next)
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn stale_or_corrupt_snapshot_is_never_overwritten() {
		let dir = tempfile::tempdir().unwrap();
		let open = || Store::open(dir.path().to_owned()).unwrap();
		let row = Entry {
			name:  "ping".into(),
			draft: Draft { kind: 0, data: "ff 00".into(), count: 2, delay: 500 },
		};
		let list = replace_in(open(), &[], vec![row.clone()]).unwrap();
		assert!(load_in(dir.path()).unwrap() == list);
		assert!(replace_in(open(), &[], vec![]).is_err());
		assert!(replace_in(open(), &list, vec![row.clone(), row]).is_err());
		assert!(load_in(dir.path()).unwrap() == list);
		let path = dir.path().join(FILE);
		std::fs::write(&path, b"bad").unwrap();
		assert!(replace_in(open(), &list, vec![]).is_err());
		assert_eq!(std::fs::read(path).unwrap(), b"bad");
	}
	#[test]
	fn preview_counts_encoded_bytes_and_rejects_partial_groups() {
		let mut draft = Draft { kind: 0, data: "1 2".into(), count: 1, delay: 200 };
		assert!(draft.bytes().is_none());
		draft.data = "00 ff".into();
		assert_eq!(draft.bytes().unwrap(), [0, 255]);
		draft.kind = 4;
		draft.data = "中".into();
		assert_eq!(draft.bytes().unwrap(), "中\r\n".as_bytes());
	}
}
