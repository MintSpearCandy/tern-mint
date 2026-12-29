//! Per-launch navigation. Presentation order never becomes wire identity.
//! Indices in selection always refer to the underlying revision of a listing.
use super::model::{Entry, Page, safe};

const KEEP: usize = 36;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Sort {
	#[default]
	Name,
	Size,
	Time,
	Mode,
}

#[derive(Default)]
pub(super) struct Pane {
	trail:          Vec<String>,
	at:             usize,
	pending:        Option<usize>,
	pub marks:      Vec<String>,
	pub sort:       Sort,
	pub descending: bool,
	pub filter:     Option<String>,
	pub selection:  Vec<usize>,
	pub anchor:     Option<usize>,
	pub cursor:     Option<usize>,
}

impl Pane {
	pub fn entered(&mut self, directory: String) {
		self.clear();
		if let Some(i) = self.pending.take()
			&& self.trail.get(i) == Some(&directory)
		{
			self.at = i;
			self.filter = None;
		} else if self.trail.get(self.at) != Some(&directory) {
			self.filter = None;
			self.trail.truncate(self.at + 1);
			if self.trail.len() == KEEP {
				self.trail.remove(0);
			}
			self.trail.push(directory);
			self.at = self.trail.len() - 1;
		}
	}

	pub fn current(&self) -> Option<&str> {
		self.trail.get(self.at).map(String::as_str)
	}

	pub fn cancel_travel(&mut self) {
		self.pending = None;
	}

	pub fn can_go(&self, forward: bool) -> bool {
		if forward {
			self.at + 1 < self.trail.len()
		} else {
			self.at > 0
		}
	}

	pub fn travel(&mut self, forward: bool) -> Option<String> {
		if !self.can_go(forward) {
			return None;
		}
		let i = if forward { self.at + 1 } else { self.at - 1 };
		self.pending = Some(i);
		Some(self.trail[i].clone())
	}

	pub fn marked(&self) -> bool {
		self
			.current()
			.is_some_and(|d| self.marks.iter().any(|m| m == d))
	}

	pub fn toggle_mark(&mut self) {
		let Some(dir) = self.current() else { return };
		if let Some(i) = self.marks.iter().position(|m| m == dir) {
			self.marks.remove(i);
		} else {
			self.marks.insert(0, dir.to_owned());
			self.marks.truncate(KEEP);
		}
	}

	pub fn clear(&mut self) {
		self.anchor = None;
		self.cursor = None;
		self.selection.clear();
	}

	pub fn set_filter(&mut self, filter: Option<String>) {
		self.filter = filter;
		self.clear();
	}

	pub fn order(&mut self, order: Sort) {
		self.descending = self.sort == order && !self.descending;
		self.sort = order;
	}

	pub fn rows(&self, page: &Page) -> Vec<usize> {
		let query = self.filter.as_deref().unwrap_or_default().to_lowercase();
		let mut rows: Vec<_> = page
			.entries
			.iter()
			.enumerate()
			.filter_map(|(i, e)| {
				(query.is_empty() || e.name.to_lowercase().contains(&query)).then_some(i)
			})
			.collect();
		// The page arrives sorted by name. Preserve its ordering for ties.
		if self.sort != Sort::Name || self.descending {
			rows.sort_by(|&i, &j| {
				let (a, b) = (&page.entries[i], &page.entries[j]);
				b.dir().cmp(&a.dir()).then_with(|| {
					let by = match self.sort {
						Sort::Name => i.cmp(&j),
						Sort::Size => a.size.cmp(&b.size),
						Sort::Time => a.mtime.cmp(&b.mtime),
						Sort::Mode => a.mode.cmp(&b.mode),
					};
					if self.descending { by.reverse() } else { by }
				})
			});
		}
		rows
	}

	pub fn select(&mut self, page: &Page, index: usize, extend: bool, toggle: bool) {
		let enabled = |i: usize| page.entries.get(i).is_some_and(Entry::enabled);
		let rows = self.rows(page);
		let Some(position) = rows.iter().position(|&i| i == index) else {
			return;
		};
		if !enabled(index) {
			return;
		}
		self.cursor = Some(index);
		if extend && let Some(first) = self.anchor.and_then(|a| rows.iter().position(|&i| i == a)) {
			self.selection = rows[first.min(position)..=first.max(position)]
				.iter()
				.copied()
				.filter(|&i| enabled(i))
				.collect();
		} else {
			self.anchor = Some(index);
			if !toggle {
				self.selection.clear();
			}
			if let Some(pos) = self.selection.iter().position(|&i| i == index) {
				self.selection.remove(pos);
			} else {
				self.selection.push(index);
			}
		}
	}

	pub fn selected<'a>(&self, page: &'a Page) -> Option<&'a Entry> {
		let [index] = self.selection.as_slice() else {
			return None;
		};
		page.entries.get(*index).filter(|e| e.enabled())
	}

	pub fn can_transfer(&self, page: &Page) -> bool {
		!self.selection.is_empty()
			&& self
				.selection
				.iter()
				.all(|&i| page.entries.get(i).is_some_and(|e| e.enabled() && !e.dir()))
	}
}

/// Remote addresses are absolute or relative to the login folder. Never
/// let a pasted Windows path or dot segment silently select another host.
pub(super) fn remote_path(value: &str) -> Option<String> {
	if value.contains("//") {
		return None;
	}
	if value == "." || value == "/" {
		return Some(value.to_string());
	}
	let path = value
		.strip_prefix("./")
		.unwrap_or(value)
		.trim_end_matches('/');
	if path.len() > 4096 || !path.strip_prefix('/').unwrap_or(path).split('/').all(safe) {
		return None;
	}
	Some(path.into())
}

pub(super) fn permissions(mode: Option<u32>) -> String {
	let Some(mode) = mode.filter(|&v| v <= 0o7777) else {
		return "—".into();
	};
	[(6, 0o4000, 's', 'S'), (3, 0o2000, 's', 'S'), (0, 0o1000, 't', 'T')]
		.into_iter()
		.flat_map(|(shift, bit, set, unset)| {
			let m = mode >> shift;
			[
				if m & 4 != 0 { 'r' } else { '-' },
				if m & 2 != 0 { 'w' } else { '-' },
				match (m & 1 != 0, mode & bit != 0) {
					(true, true) => set,
					(false, true) => unset,
					(true, false) => 'x',
					_ => '-',
				},
			]
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn navigation_changes_only_on_success_and_does_not_mix_hosts() {
		let mut local = Pane::default();
		let mut remote = Pane::default();
		for path in ["/a", "/b", "/c"] {
			remote.entered(path.into());
		}
		local.entered(r"D:\test".into());
		remote.toggle_mark();
		assert!(remote.marked());
		assert_eq!(remote.travel(false).as_deref(), Some("/b"));
		remote.cancel_travel();
		assert_eq!(remote.current(), Some("/c"));
		let path = remote.travel(false).unwrap();
		remote.entered(path);
		assert!(!remote.marked() && remote.can_go(true));
		remote.entered("/new".into());
		assert!(!remote.can_go(true));
		assert!(!local.can_go(false) && local.marks.is_empty());
		for i in 0..100 {
			local.entered(format!("D:\\{i}"));
			local.toggle_mark();
		}
		assert_eq!(local.marks.len(), KEEP);
		assert_eq!(local.trail.len(), KEEP);
		assert_eq!(local.current(), Some(r"D:\99"));
	}

	#[test]
	fn selection_survives_sort_but_not_filter_or_new_revision() {
		let mut pane = Pane::default();
		let mut page = Page::default();
		for (name, kind, size) in [
			("dir", "dir", None),
			("Aa", "file", Some(400)),
			("Ba", "file", Some(4)),
			("Cc", "link", None),
			("Dd", "file", Some(40)),
		] {
			page.entries.push(Entry {
				name: name.into(),
				kind: kind.into(),
				size,
				..Default::default()
			});
		}
		pane.select(&page, 1, false, false);
		pane.order(Sort::Size);
		assert_eq!(pane.selected(&page).unwrap().name, "Aa");
		assert_eq!(pane.rows(&page), [0, 3, 2, 4, 1]);
		pane.select(&page, 2, true, false);
		assert_eq!(pane.selection, [2, 4, 1]);
		assert!(pane.can_transfer(&page));
		pane.select(&page, 4, false, true);
		assert_eq!(pane.selection, [2, 1]);
		pane.select(&page, 0, false, true);
		assert!(!pane.can_transfer(&page));
		pane.set_filter(Some("a".into()));
		assert!(pane.selection.is_empty());
		assert_eq!(pane.rows(&page), [2, 1]);
		pane.select(&page, 4, false, false);
		assert_eq!(pane.cursor, None);
		pane.select(&page, 1, false, false);
		pane.entered("/dir".into());
		assert_eq!(pane.cursor, None);
		assert_eq!(pane.filter, None);
	}
	#[test]
	fn no_implicit_parent_or_windows_path_in_remote_address() {
		for path in [
			"..",
			"./../a",
			"",
			"a/..",
			"a/../b",
			"c:/abc",
			"//nas/share",
			".//srv",
			"/srv//",
			"a\u{202e}b",
			"a\\b",
			"dir//a",
		] {
			assert!(remote_path(path).is_none(), "{path:?}");
		}
		assert_eq!(remote_path("/build/out/").as_deref(), Some("/build/out"));
		assert_eq!(remote_path("./工程/out/").as_deref(), Some("工程/out"));
		assert_eq!(remote_path("/").as_deref(), Some("/"));
	}
	#[test]
	fn rejected_names_are_inert_and_shown_without_direction_controls() {
		for c in [
			'\u{061c}', '\u{200b}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202e}',
			'\u{2066}', '\u{feff}',
		] {
			let file = Entry {
				kind: "file".into(),
				size: Some(1),
				name: format!("ab{c}cd"),
				..Default::default()
			};
			assert!(!file.enabled());
			assert_eq!(file.label(), "ab\u{fffd}cd");
			assert!(remote_path(&file.name).is_none());
		}
		assert!(safe("क्\u{200d}ष"));
	}

	#[test]
	fn metadata_optional_for_older_helpers_and_special_bits_unambiguous() {
		let entry: Entry = serde_json::from_str(r#"{"name":"test","kind":"file","size":5}"#).unwrap();
		assert!(entry.mtime.is_none() && entry.mode.is_none());
		assert_eq!(permissions(None), "—");
		assert_eq!(permissions(Some(0o755)), "rwxr-xr-x");
		assert_eq!(permissions(Some(0o7644)), "rwSr-Sr-T");
		assert_eq!(permissions(Some(0o5775)), "rwsrwxr-t");
	}
}
