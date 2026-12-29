//! Listings and transfer previews are values, independent of a page or block.
//! Only the helper performs transfers and rechecks both ends at commit time.
use std::{
	fs,
	os::windows::fs::MetadataExt,
	path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};
use stencil_i18n::tr;

use super::stamp::Stamp;
use crate::mint_store;

pub(super) const PAGE: usize = 200;
pub(super) const MAX_OFFSET: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Side {
	Local,
	Remote,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Entry {
	pub name:  String,
	pub kind:  String,
	pub size:  Option<u64>,
	#[serde(default)]
	pub mtime: Option<u64>,
	#[serde(default)]
	pub mode:  Option<u32>,
}

impl Entry {
	pub fn label(&self) -> std::borrow::Cow<'_, str> {
		if safe_path(&self.name) {
			(&self.name[..]).into()
		} else {
			// Preserve the wire name for listing offsets and never put directional
			// overrides or invisible path separators into visible or spoken text.
			self.name.replace(hidden_path_char, "\u{fffd}").into()
		}
	}

	pub fn enabled(&self) -> bool {
		safe(&self.name) && (self.kind == "dir" || (self.kind == "file" && self.size.is_some()))
	}

	pub fn dir(&self) -> bool {
		self.kind == "dir"
	}
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Page {
	pub entries:   Vec<Entry>,
	pub skipped:   bool,
	pub truncated: bool,
	#[serde(skip)]
	pub offset:    usize,
	#[serde(skip)]
	pub revision:  u64,
}

impl Page {
	pub fn sort(&mut self) {
		self
			.entries
			.sort_by_cached_key(|e| (!e.dir(), e.name.to_lowercase()));
	}
}

pub(super) fn safe(name: &str) -> bool {
	!matches!(name, "" | "." | "..")
		&& name.len() <= 255
		&& !name.contains(['/', '\\', ':'])
		&& safe_path(name)
}

pub(super) fn safe_path(name: &str) -> bool {
	!name.chars().any(hidden_path_char)
}

pub(super) fn directional_control(c: char) -> bool {
	matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn hidden_path_char(c: char) -> bool {
	c.is_control()
		|| directional_control(c)
		|| matches!(c, '\u{200b}' | '\u{2028}' | '\u{2029}' | '\u{feff}')
}

pub(super) fn child(dir: &str, name: &str) -> Option<String> {
	if !safe(name) {
		return None;
	}
	Some(match dir {
		"." => name.to_owned(),
		"/" => format!("/{name}"),
		_ => format!("{dir}/{name}"),
	})
}

pub(super) fn parent(dir: &str) -> Option<&str> {
	match dir {
		"/" | "." => None,
		_ => Some(match dir.rsplit_once('/') {
			None => ".",
			Some(("", _)) => "/",
			Some((p, _)) => p,
		}),
	}
}

pub(super) fn bytes(n: u64) -> String {
	let mut value = n as f64;
	for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
		if value < 1024.0 {
			return if unit == "B" {
				format!("{n} B")
			} else {
				format!("{value:.1} {unit}")
			};
		}
		value /= 1024.0;
	}
	format!("{n} B")
}

pub(super) fn local(dir: Option<PathBuf>, offset: usize) -> Result<(PathBuf, Page), String> {
	let dir = if let Some(dir) = dir {
		dir
	} else {
		mint_store::downloads()?
	};
	mint_store::local(&dir)?;
	let mut page = Page { offset, ..Page::default() };
	let mut valid = 0;
	for item in fs::read_dir(&dir).map_err(|_| tr!("mint_files.cannot_read").into_owned())? {
		let Some((name, meta)) = item
			.ok()
			.and_then(|e| Some((e.file_name().into_string().ok()?, e.metadata().ok()?)))
		else {
			page.skipped = true;
			continue;
		};
		if !safe(&name) {
			page.skipped = true;
			continue;
		}
		if valid < offset {
			valid += 1;
			continue;
		}
		if page.entries.len() == PAGE {
			page.truncated = true;
			break;
		}
		let kind = if meta.file_attributes() & 0x400 != 0 {
			"link"
		} else if meta.is_file() {
			"file"
		} else if meta.is_dir() {
			"dir"
		} else {
			"other"
		};
		page.entries.push(Entry {
			name,
			kind: kind.to_owned(),
			size: meta.is_file().then_some(meta.len()),
			mtime: meta
				.modified()
				.ok()
				.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
				.map(|d| d.as_secs()),
			mode: None,
		});
	}
	page.sort();
	Ok((dir, page))
}

#[derive(Clone)]
pub(super) struct Preview {
	stamp:      Option<Stamp>,
	mtime:      Option<u64>,
	pub source: Side,
	pub name:   String,
	pub local:  PathBuf,
	pub remote: String,
	pub size:   u64,
}

impl Preview {
	/// Inspect only the metadata of a single local regular file. The helper
	/// reopens the source and checks the reviewed identity and size when
	/// confirmed.
	pub fn dropped(path: &Path, remote: &str) -> Option<Self> {
		mint_store::local(path).ok()?;
		let name = path.file_name()?.to_str()?;
		let meta = fs::symlink_metadata(path).ok()?;
		if !meta.is_file() || meta.file_attributes() & 0x400 != 0 || !safe_path(path.to_str()?) {
			return None;
		}
		Self {
			stamp:  None,
			mtime:  None,
			source: Side::Local,
			name:   name.into(),
			local:  path.into(),
			remote: child(remote, name)?,
			size:   meta.len(),
		}
		.checked()
	}

	/// Worker only. A retry must match the original review, including after
	/// a change to the destination name. Release the handle before user input.
	pub fn checked(mut self) -> Option<Self> {
		use std::os::windows::fs::OpenOptionsExt;

		use windows_sys::Win32::Storage::FileSystem::{
			FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
		};
		mint_store::local(&self.local).ok()?;
		let file = fs::OpenOptions::new()
			.access_mode(FILE_READ_ATTRIBUTES)
			.share_mode(FILE_SHARE_READ)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
			.open(&self.local)
			.ok()?;
		let meta = file.metadata().ok()?;
		let stamp = Stamp::read(&file)?;
		if !meta.is_file()
			|| meta.len() != self.size
			|| self.stamp.as_ref().is_some_and(|s| s != &stamp)
		{
			return None;
		}
		self.stamp = Some(stamp);
		Some(self)
	}

	pub fn destination(&self) -> (&str, &str) {
		match self.source {
			Side::Local => self
				.remote
				.rsplit_once('/')
				.map_or((".", self.remote.as_str()), |(dir, name)| {
					(if dir.is_empty() { "/" } else { dir }, name)
				}),
			Side::Remote => (
				self
					.local
					.parent()
					.and_then(Path::to_str)
					.unwrap_or_default(),
				self
					.local
					.file_name()
					.and_then(|s| s.to_str())
					.unwrap_or_default(),
			),
		}
	}

	pub fn new(local: &Path, remote: &str, source: Side, entry: &Entry) -> Option<Self> {
		if !entry.enabled() || entry.dir() || !local.is_absolute() {
			return None;
		}
		Some(Self {
			stamp: None,
			mtime: entry.mtime,
			source,
			name: entry.name.clone(),
			local: local.join(&entry.name),
			remote: child(remote, &entry.name)?,
			size: entry.size?,
		})
	}

	pub fn paths(&self) -> (String, String) {
		let file = self.local.display().to_string();
		if self.source == Side::Local {
			(file, self.remote.clone())
		} else {
			(self.remote.clone(), file)
		}
	}

	/// A name field never changes either parent or the reviewed source.
	pub fn rename_to(&mut self, name: &str) -> bool {
		if !safe(name) {
			return false;
		}
		match self.source {
			Side::Local => {
				let prefix = self.remote.rsplit_once('/').map_or(0, |(p, _)| p.len() + 1);
				self.remote.truncate(prefix);
				self.remote.push_str(name);
			},
			Side::Remote => self.local.set_file_name(name),
		}
		true
	}

	pub fn request(&self, id: u64, download_mtime: bool) -> Option<Value> {
		let mut request =
			json!({"op":"get","id":id,"local":self.local,"remote":self.remote,"size":self.size});
		if self.source == Side::Local {
			request["op"] = json!("put");
			request["stamp"] = json!(self.stamp.as_ref()?);
		} else if download_mtime && let Some(mtime) = self.mtime {
			// Older helpers reject unknown fields, including a null timestamp.
			// All retries and queued operations stay bound to the listing
			// reviewed.
			request["mtime"] = json!(mtime);
		}
		Some(request)
	}
}

#[derive(Clone, Debug)]
pub(super) enum Outcome {
	Done,
	Cancelled,
	Failed(String),
}

pub(super) struct Transfer {
	pub id:      u64,
	pub preview: Preview,
	pub bytes:   u64,
	pub outcome: Outcome,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn independent_posix_roots_do_not_escape_or_convert_to_windows() {
		assert_eq!(child(".", "a").as_deref(), Some("a"));
		assert_eq!(child("/", "a").as_deref(), Some("/a"));
		assert_eq!(parent("a"), Some("."));
		assert_eq!(parent("/a"), Some("/"));
		assert_eq!(parent("a/b"), Some("a"));
		for path in ["/", "."] {
			assert!(parent(path).is_none());
		}
		for n in ["", ".", "..", "../x", "a\\b", "a:b", "a\0b", "\u{202e}a"] {
			assert!(child(".", n).is_none());
		}
	}

	#[test]
	fn preview_keeps_checked_paths_direction_and_exact_length() {
		let dir = Path::new(r"D:\tmp");
		let mut e =
			Entry { name: "板 1".into(), kind: "file".into(), size: Some(0), ..Default::default() };
		for side in [Side::Remote, Side::Local] {
			let transfer = Preview::new(dir, "/out", side, &e).unwrap();
			if side == Side::Local {
				assert!(transfer.request(15, true).is_none());
			} else {
				assert_eq!(
					transfer.request(15, true).unwrap(),
					json!({"id":15, "op":"get","remote":"/out/板 1","local":r"D:\tmp\板 1","size":0})
				);
			}
			assert_eq!(transfer.paths().0 == "/out/板 1", side == Side::Remote);
		}
		for kind in ["dir", "link", "other"] {
			e.kind = kind.into();
			assert!(Preview::new(dir, ".", Side::Remote, &e).is_none());
		}
		e.kind = "file".into();
		e.size = None;
		assert!(Preview::new(dir, ".", Side::Remote, &e).is_none());
	}

	#[test]
	fn only_negotiated_downloads_carry_the_reviewed_timestamp() {
		let entry = Entry {
			name: "board.img".into(),
			kind: "file".into(),
			size: Some(16),
			mtime: Some(123),
			..Default::default()
		};
		let original = Preview::new(Path::new(r"D:\lab"), ".", Side::Remote, &entry).unwrap();
		let mut retry = original.clone();
		assert!(retry.rename_to("new.img"));
		let legacy =
			json!({"op":"get","id":3,"local":r"D:\lab\new.img","remote":"board.img","size":16});
		assert_eq!(retry.request(3, false).unwrap(), legacy);
		let mut current = legacy;
		current["mtime"] = json!(123);
		assert_eq!(retry.request(3, true).unwrap(), current);
	}

	#[test]
	fn dropped_files_and_retries_keep_the_original_parent_and_reviewed_size() {
		let temp = tempfile::tempdir().unwrap();
		let path = temp.path().join("firmware 1.bin");
		assert!(Preview::dropped(temp.path(), "/").is_none());
		assert!(Preview::dropped(&path, "/").is_none());
		fs::write(&path, b"abc").unwrap();
		for dir in [".", "/", "/first/images", "build"] {
			let mut p = Preview::dropped(&path, dir).unwrap();
			assert_eq!(p.destination(), (dir, "firmware 1.bin"));
			assert!(p.rename_to("new.bin"));
			assert_eq!(p.destination(), (dir, "new.bin"));
			assert_eq!(p.local, path);
			assert_eq!(p.size, 3);
			assert!(!p.rename_to("../elsewhere"));
			assert_eq!(p.request(8, true).unwrap()["remote"], child(dir, "new.bin").unwrap());
		}
	}

	#[test]
	fn upload_retry_keeps_the_reviewed_identity_even_after_rename() {
		let temp = tempfile::tempdir().unwrap();
		let path = temp.path().join("firmware.bin");
		let other = temp.path().join("next.bin");
		fs::write(&path, b"old").unwrap();
		fs::write(&other, b"new").unwrap();
		let entry = Entry {
			name: "firmware.bin".into(),
			kind: "file".into(),
			size: Some(3),
			..Default::default()
		};
		let mut preview = Preview::new(temp.path(), ".", Side::Local, &entry)
			.unwrap()
			.checked()
			.unwrap();
		let request = preview.request(1, true).unwrap();
		assert!(request.get("mtime").is_none());
		assert_eq!(request["op"], "put");
		assert!(request["stamp"].is_object());
		assert!(preview.rename_to("retry.bin"));
		let retry = preview.clone().checked().unwrap();
		assert_eq!(retry.request(2, true).unwrap()["stamp"], request["stamp"]);
		fs::rename(other, &path).unwrap();
		assert!(retry.checked().is_none());
		assert!(preview.checked().is_none());
		let fresh = Preview::dropped(&path, ".").unwrap();
		assert_ne!(fresh.request(3, false).unwrap()["stamp"], request["stamp"]);
	}

	#[test]
	fn save_as_changes_only_the_destination_leaf() {
		let file =
			Entry { name: "a.txt".into(), kind: "file".into(), size: Some(4), ..Default::default() };
		for (source, dst) in [(Side::Remote, r"D:\out\other.txt"), (Side::Local, "/sub/other.txt")] {
			let mut p = Preview::new(Path::new(r"D:\out"), "/sub", source, &file).unwrap();
			let before = p.paths();
			for invalid in ["", "..", "./x", r"e:\out", r"..\run", "/another"] {
				assert!(!p.rename_to(invalid));
				assert_eq!(before, p.paths());
			}
			assert!(p.rename_to("other.txt"));
			assert_eq!(p.paths(), (before.0, dst.into()));
			assert_eq!(p.destination().1, "other.txt");
		}
	}

	#[test]
	fn local_pages_preserve_directory_and_do_not_open_file_contents() {
		let folder = tempfile::tempdir().unwrap();
		for n in 0..=PAGE {
			fs::write(folder.path().join(format!("unit{n}")), [0; 5]).unwrap();
		}
		let (path, first) = local(Some(folder.path().into()), 0).unwrap();
		assert_eq!(first.entries.len(), PAGE);
		assert!(first.truncated);
		let (_, last) = local(Some(path), PAGE).unwrap();
		assert_eq!(last.entries.len(), 1);
		assert_eq!(last.entries[0].size, Some(5));
		assert!(!last.truncated);
		assert_eq!(bytes(1024), "1.0 KiB");
	}
}
