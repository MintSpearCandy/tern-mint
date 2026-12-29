//! File operations share the authenticated channel's single-request lane.
//! Local work follows the same checks on a worker. Neither path runs a shell.
use std::{
	fs,
	os::windows::{ffi::OsStrExt, fs::MetadataExt},
	path::{Path, PathBuf},
};

use serde_json::json;
use stencil_i18n::tr;
use stencil_thread::Qos;

use super::{
	Browser, Job, Side, Tern, defer,
	model::{self, Entry},
	update,
};
use crate::mint_store;

const TEXT_LIMIT: u64 = 65_536;

#[derive(Clone)]
pub(super) enum Operation {
	Create(String),
	Rename(Entry, String),
	Read(Entry),
}

pub(super) enum Detail {
	Name { side: Side, original: Option<Entry> },
	Text { side: Side, name: String, text: String },
}

pub(super) fn previewable(e: &Entry) -> bool {
	e.enabled() && !e.dir() && e.size.is_some_and(|n| n <= TEXT_LIMIT)
}

pub(super) fn text_ok(s: &str, size: u64) -> bool {
	s.len() as u64 == size
		&& size <= TEXT_LIMIT
		&& !s.chars().any(|c| {
			c.is_control() && !matches!(c, '\n' | '\r' | '\t')
				|| matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
		})
}

fn modified(meta: &fs::Metadata) -> Option<u64> {
	meta
		.modified()
		.ok()
		.and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
		.map(|v| v.as_secs())
}

impl Operation {
	fn request(&self, dir: &str, id: u64) -> Option<serde_json::Value> {
		let remote = |name: &str| model::child(dir, name);
		Some(match self {
			Self::Create(new) => json!({"op":"mkdir","id":id,"remote":remote(new)?}),
			Self::Rename(old, new) if old.enabled() && old.name != *new => {
				json!({"op":"rename","id":id,"remote":remote(&old.name)?,"to":remote(new)?,"expected":{"kind":old.kind,"size":old.size,"mtime":old.mtime}})
			},
			Self::Read(file) if previewable(file) => {
				json!({"op":"preview","id":id,"remote":remote(&file.name)?,"size":file.size?,"mtime":file.mtime})
			},
			_ => return None,
		})
	}

	fn local(&self, dir: &Path) -> Result<Option<String>, String> {
		let invalid = || tr!("mint_fs.changed").into_owned();
		let cannot = || tr!("mint_fs.not_text").into_owned();
		let leaf = |name: &str| -> Result<PathBuf, String> {
			if !model::safe(name) {
				return Err(invalid());
			}
			let path = dir.join(name);
			mint_store::local(&path).map_err(|_| invalid())?;
			Ok(path)
		};
		match self {
			Self::Read(file) if previewable(file) => {
				let path = leaf(&file.name)?;
				if file.mtime.is_some()
					&& modified(&fs::symlink_metadata(&path).map_err(|_| invalid())?) != file.mtime
				{
					return Err(invalid());
				}
				let bytes = mint_store::read(&path, TEXT_LIMIT as usize)
					.map_err(|_| cannot())?
					.ok_or_else(invalid)?;
				let text = String::from_utf8(bytes).map_err(|_| cannot())?;
				if !text_ok(&text, file.size.unwrap_or_default()) {
					return Err(cannot());
				}
				Ok(Some(text))
			},
			Self::Create(new) => {
				fs::create_dir(leaf(new)?).map_err(|_| invalid())?;
				Ok(None)
			},
			Self::Rename(old, new) if old.enabled() && old.name != *new => {
				let from = leaf(&old.name)?;
				let to = leaf(new)?;
				let meta = fs::symlink_metadata(&from).map_err(|_| invalid())?;
				if meta.file_attributes() & 0x400 != 0
					|| meta.is_dir() != old.dir()
					|| !old.dir() && (!meta.is_file() || old.size != Some(meta.len()))
					|| old.mtime.is_some() && modified(&meta) != old.mtime
				{
					return Err(invalid());
				}
				let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
				let (from, to) = (wide(&from), wide(&to));
				// SAFETY: Both buffers hold NUL-terminated paths for the duration
				// of this call. MoveFileW refuses an existing destination, even if
				// it appeared after the listing was read.
				if unsafe {
					windows_sys::Win32::Storage::FileSystem::MoveFileW(from.as_ptr(), to.as_ptr())
				} == 0
				{
					return Err(invalid());
				}
				Ok(None)
			},
			_ => Err(invalid()),
		}
	}
}

impl Browser {
	pub(super) fn manages(&self, side: Side) -> bool {
		side == Side::Local || self.file_ops
	}

	pub(super) fn begin_name(&mut self, side: Side, rename: bool) {
		if !self.manages(side) || self.selected(side).revision == 0 {
			return;
		}
		let original = if rename {
			let Some(e) = self.pane(side).selected(self.selected(side)) else {
				return;
			};
			Some(e.clone())
		} else {
			None
		};
		self.detail = Some(Detail::Name { side, original });
	}

	pub(super) fn apply_name(&mut self, app: &mut Tern, name: &str) {
		if !model::safe(name) {
			return;
		}
		let Some(Detail::Name { side, original }) = self.detail.take() else {
			return;
		};
		let operation = if let Some(old) = original {
			Operation::Rename(old, name.to_owned())
		} else {
			Operation::Create(name.to_owned())
		};
		self.operate(app, side, operation);
	}

	pub(super) fn read_item(&mut self, app: &mut Tern, side: Side, entry: Entry) {
		if !self.manages(side) || !previewable(&entry) {
			self.message(tr!("mint_fs.not_text"), true);
			return;
		}
		self.operate(app, side, Operation::Read(entry));
	}

	fn operate(&mut self, app: &mut Tern, side: Side, op: Operation) {
		if !self.active(app) || !self.manages(side) || self.job.is_some() || self.loading {
			self.message(tr!("core.commands.mint_target_changed"), true);
			return;
		}
		if side == Side::Remote {
			let Some(request) = op.request(&self.remote, self.serial + 1) else {
				self.message(tr!("mint_fs.changed"), true);
				return;
			};
			self.serial += 1;
			self.job = Some(match op {
				Operation::Read(item) => Job::Read(item),
				_ => Job::Change,
			});
			if let Err(e) = self.send(request) {
				self.ended(e)
			}
			return;
		}
		let Some(dir) = self.local.clone() else {
			return;
		};
		self.local_seq += 1;
		self.loading = true;
		let id = self.local_seq;
		let key = self.key.clone();
		let (tx, rx) = flume::bounded(1);
		let name = match &op {
			Operation::Read(e) => e.name.clone(),
			_ => String::new(),
		};
		let wake = app.ui.receive(
			app.stage.root(),
			rx,
			move |doc, result: Result<Option<String>, String>| {
				let (key, name) = (key.clone(), name.clone());
				defer(doc, move |app| {
					update(app, &key, |app, b| {
						if b.local_seq != id {
							return;
						}
						b.loading = false;
						if !b.visible() {
							return;
						}
						match result {
							Ok(Some(text)) if b.active(app) => {
								b.detail = Some(Detail::Text { side, name, text })
							},
							Ok(Some(_)) => {},
							Ok(None) => b.navigate(app, side, b.local_page.offset),
							Err(message) => b.message(message, true),
						}
					})
				})
			},
		);
		if let Err(e) = stencil_thread::blocking::run(Qos::User, move || {
			if tx.send(op.local(&dir)).is_ok() {
				wake.wake();
			}
		}) {
			self.loading = false;
			self.message(e.to_string(), true)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn file(name: &str, size: u64) -> Entry {
		Entry { name: name.to_owned(), size: Some(size), kind: "file".into(), ..Default::default() }
	}

	#[test]
	fn requests_keep_the_parent_and_do_not_join_arbitrary_paths() {
		assert_eq!(
			Operation::Create("logs".into()).request("/app", 7),
			Some(json!({"op":"mkdir","id":7,"remote":"/app/logs"}))
		);
		assert_eq!(
			Operation::Read(file("readme", 42)).request(".", 8),
			Some(json!({"op":"preview","id":8,"remote":"readme","size":42,"mtime":null}))
		);
		assert_eq!(
			Operation::Rename(file("logs", 1), "old".into()).request("/", 9),
			Some(
				json!({"op":"rename","id":9,"remote":"/logs","to":"/old","expected":{"kind":"file","size":1,"mtime":null}})
			)
		);
		assert!(
			Operation::Rename(file("a", 1), "../x".into())
				.request("/", 1)
				.is_none()
		);
		assert!(Operation::Create("/tmp".into()).request(".", 1).is_none());
		assert!(
			Operation::Read(file("too-big", TEXT_LIMIT + 1))
				.request(".", 1)
				.is_none()
		);
	}

	#[test]
	fn local_create_and_rename_do_not_replace_an_existing_target() {
		let tmp = tempfile::tempdir().unwrap();
		let root = tmp.path();
		let new = Operation::Create("stage".into());
		assert!(new.local(root).unwrap().is_none());
		assert!(new.local(root).is_err());
		fs::write(root.join("firmware"), b"test").unwrap();
		fs::write(root.join("old"), b"kept").unwrap();
		let rename = |name: &str| Operation::Rename(file("firmware", 4), name.into()).local(root);
		for name in ["old", "stage", "../other", "x/y", "nul", "a:stream", "trailing."] {
			assert!(rename(name).is_err(), "{name}");
		}
		assert_eq!(fs::read(root.join("old")).unwrap(), b"kept");
		assert!(rename("new").unwrap().is_none());
		assert_eq!(fs::read(root.join("new")).unwrap(), b"test");
		assert!(!root.join("firmware").exists());
	}

	#[test]
	fn text_preview_is_bounded_and_does_not_interpret_terminal_input() {
		let tmp = tempfile::tempdir().unwrap();
		for value in ["", "串口\r\n\tOK", "plain"] {
			fs::write(tmp.path().join("a"), value).unwrap();
			assert_eq!(
				Operation::Read(file("a", value.len() as u64))
					.local(tmp.path())
					.unwrap()
					.as_deref(),
				Some(value)
			);
		}
		for data in ["a\0b".as_bytes(), "abc\u{202e}x".as_bytes(), b"\x1b[2J", b"\xff"] {
			fs::write(tmp.path().join("a"), data).unwrap();
			assert!(
				Operation::Read(file("a", data.len() as u64))
					.local(tmp.path())
					.is_err()
			);
		}
		assert!(!text_ok("abc", 2));
		assert!(!text_ok(&"a".repeat(65537), 65537));
	}
}
