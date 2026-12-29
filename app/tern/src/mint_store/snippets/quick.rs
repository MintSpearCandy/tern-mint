//! Per-library presentation of named snippets. No commands, terminal targets
//! or parameter values go in the sidecar. Old libraries need no migration.
use std::collections::BTreeMap;

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Layout {
	#[default]
	Auto,
	List,
	Two,
	Three,
	Four,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tone {
	#[default]
	Blue,
	Green,
	Amber,
	Red,
	Purple,
	Cyan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
	Fill,
	Send,
	Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Options {
	pub visible: bool,
	pub mode:    Mode,
	pub tone:    Tone,
}

impl Default for Options {
	fn default() -> Self {
		Self { visible: true, mode: Mode::Fill, tone: Tone::default() }
	}
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Button {
	visible:   bool,
	tone:      Tone,
	/// An explicit selection of Send applies only to this exact revision.
	send_for:  Option<String>,
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	copy_only: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
	scope:   String,
	layouts: BTreeMap<String, Layout>,
	orders:  BTreeMap<String, Vec<String>>,
	buttons: BTreeMap<String, Button>,
}

fn scene(group: &str) -> String {
	digest(group.to_lowercase().as_bytes())
}

fn key(entry: &Entry) -> String {
	digest(format!("{}\0{}", entry.group.to_lowercase(), entry.name.to_lowercase()).as_bytes())
}

fn revision(scope: &str, entry: &Entry) -> String {
	// Entry::check rejects control characters, including the separator.
	digest(
		[scope, &entry.group, &entry.name, &entry.text, &entry.origin]
			.join("\0")
			.as_bytes(),
	)
}

fn eligible(entry: &Entry) -> bool {
	!entry.name.is_empty() && !entry.reference && entry.params().is_ok()
}

impl Settings {
	fn path(dir: &Path, scope: &str) -> PathBuf {
		dir.join(format!("snippet-buttons-v1-{scope}.json"))
	}

	fn load(dir: &Path, scope: String) -> Result<Self> {
		let Some(bytes) = read(&Self::path(dir, &scope), LIMIT)? else {
			return Ok(Self { scope, ..Self::default() });
		};
		let saved: Self = serde_json::from_slice(&bytes).map_err(|_| tr!("snips.invalid"))?;
		require(saved.scope == scope && saved.within_limits(), &tr!("snips.invalid"))?;
		Ok(saved)
	}

	fn within_limits(&self) -> bool {
		// A scene per entry plus the permanent ungrouped scene.
		self.layouts.len() <= 257
			&& self.orders.len() <= 256
			&& self.buttons.len() <= 256
			&& self.orders.values().map(Vec::len).sum::<usize>() <= 256
	}

	fn persist(&self, dir: &Path) -> Result<()> {
		let bytes = serde_json::to_vec(self).map_err(|_| IO)?;
		require(bytes.len() <= LIMIT && self.within_limits(), &tr!("snips.limit"))?;
		write(&Self::path(dir, &self.scope), &bytes)
	}

	pub(crate) fn open(library: &Library) -> Result<Self> {
		Self::load(&profile()?, library.key())
	}

	pub(crate) fn current(&self) -> Result<()> {
		self.check(&profile()?)
	}

	fn check(&self, dir: &Path) -> Result<()> {
		require(*self == Self::load(dir, self.scope.clone())?, &tr!("snips.changed"))
	}

	pub(crate) fn layout(&self, group: &str) -> Layout {
		self.layouts.get(&scene(group)).copied().unwrap_or_default()
	}

	pub(crate) fn options(&self, entry: &Entry) -> Options {
		if !eligible(entry) {
			return Options { visible: false, ..Options::default() };
		}
		self
			.buttons
			.get(&key(entry))
			.map_or_else(Options::default, |b| Options {
				visible: b.visible,
				tone:    b.tone,
				mode:    if b.copy_only {
					Mode::Copy
				} else if b.visible
					&& b
						.send_for
						.as_ref()
						.is_some_and(|rev| *rev == revision(&self.scope, entry))
				{
					Mode::Send
				} else {
					Mode::Fill
				},
			})
	}

	fn configure(&mut self, entry: &Entry, options: Options) {
		let id = key(entry);
		if options == Options::default() {
			self.buttons.remove(&id);
		} else {
			self.buttons.insert(id, Button {
				visible:   options.visible,
				tone:      options.tone,
				send_for:  (options.visible && options.mode == Mode::Send)
					.then(|| revision(&self.scope, entry)),
				copy_only: options.mode == Mode::Copy,
			});
		}
	}

	/// Rank by stable scene/name identity, then by original library order.
	/// A move never rewrites the underlying library or changes row indices.
	pub(crate) fn order(&self, library: &Library, group: &str) -> Vec<usize> {
		if self.scope != library.key() {
			return Vec::new();
		}
		let ranks = self
			.orders
			.get(&scene(group))
			.into_iter()
			.flatten()
			.enumerate()
			.map(|(pos, id)| (id, pos))
			.collect::<BTreeMap<_, _>>();
		let group = group.to_lowercase();
		let mut rows = library
			.rows
			.iter()
			.enumerate()
			.filter_map(|(index, entry)| {
				if entry.group.to_lowercase() != group || !eligible(entry) {
					return None;
				}
				let id = key(entry);
				if self.buttons.get(&id).is_some_and(|b| !b.visible) {
					return None;
				}
				Some((ranks.get(&id).copied().unwrap_or(usize::MAX), index))
			})
			.collect::<Vec<_>>();
		rows.sort_unstable();
		rows.into_iter().map(|(_, index)| index).collect()
	}

	fn change(
		&mut self,
		dir: &Path,
		lib: Option<&Library>,
		edit: impl FnOnce(&mut Self) -> Result<()>,
	) -> Result<()> {
		let _guard = Library::lock(dir)?;
		self.check(dir)?;
		if let Some(lib) = lib {
			lib.check_scope()?;
			require(
				self.scope == lib.key() && Library::load(dir, lib.root.clone())? == *lib,
				&tr!("snips.changed"),
			)?;
		}
		let mut next = self.clone();
		edit(&mut next)?;
		if next != *self {
			next.persist(dir)?;
			*self = next;
		}
		Ok(())
	}

	pub(crate) fn set_layout(&mut self, group: &str, layout: Layout) -> Result<()> {
		self.change(&profile()?, None, |s| s.place(group, layout))
	}

	fn place(&mut self, group: &str, layout: Layout) -> Result<()> {
		if !group.is_empty() {
			validate_group(group)?;
			require(safe(group), &tr!("snips.invalid"))?;
		}
		if layout == Layout::Auto {
			self.layouts.remove(&scene(group));
		} else {
			self.layouts.insert(scene(group), layout);
		}
		Ok(())
	}

	pub(crate) fn reorder(&mut self, library: &Library, from: usize, to: usize) -> Result<()> {
		self.change(&profile()?, Some(library), |s| s.move_button(library, from, to))
	}

	fn move_button(&mut self, library: &Library, from: usize, to: usize) -> Result<()> {
		let group = &library.rows.get(from).ok_or(tr!("snips.changed"))?.group;
		let mut rows = self.order(library, group);
		let pos = |i| {
			rows
				.iter()
				.position(|&r| r == i)
				.ok_or(tr!("snips.changed"))
		};
		let (a, b) = (pos(from)?, pos(to)?);
		if a != b {
			rows.remove(a);
			rows.insert(b, from);
			self
				.orders
				.insert(scene(group), rows.iter().map(|&i| key(&library.rows[i])).collect());
		}
		Ok(())
	}

	pub(crate) fn set_options(
		&mut self,
		library: &Library,
		at: usize,
		options: Options,
	) -> Result<()> {
		let row = library
			.rows
			.get(at)
			.filter(|e| eligible(e))
			.ok_or(tr!("snips.changed"))?;
		self.change(&profile()?, Some(library), |s| {
			s.configure(row, options);
			Ok(())
		})
	}

	/// Save the editor's function and appearance together under snippets.lock.
	pub(crate) fn save(
		&self,
		library: &mut Library,
		at: Option<usize>,
		row: Option<Entry>,
		options: Options,
	) -> Result<()> {
		library.check_scope()?;
		library.edit(&profile()?, at, row, Some((self, options)))
	}
}

/// Called with the library lock held. Purge old identities on deletion or
/// replacement, including edits made outside the quick button editor.
pub(super) fn edit(
	dir: &Path,
	next: &Library,
	before: Option<&Entry>,
	after: Option<&Entry>,
	options: Option<(&Settings, Options)>,
	save: impl FnOnce() -> Result<()>,
) -> Result<()> {
	let before = before.filter(|e| !e.name.is_empty());
	let after = after.filter(|e| !e.name.is_empty());
	if before.is_none() && after.is_none() {
		return save();
	}
	let current = Settings::load(dir, next.key())?;
	if let Some((expected, _)) = options {
		require(expected == &current, &tr!("snips.changed"))?;
	}
	let mut updated = current.clone();
	if let Some(old) = before {
		let id = key(old);
		updated.buttons.remove(&id);
		let group = scene(&old.group);
		if let Some(order) = updated.orders.get_mut(&group) {
			if let Some(entry) = after.filter(|e| scene(&e.group) == group && eligible(e)) {
				for item in order.iter_mut().filter(|item| **item == id) {
					*item = key(entry);
				}
			} else {
				order.retain(|key| key != &id);
			}
			if order.is_empty() {
				updated.orders.remove(&group);
			}
		}
		if !old.group.is_empty() && !next.rows.iter().any(|e| scene(&e.group) == group) {
			updated.layouts.remove(&group);
		}
	}
	if let Some(entry) = after {
		updated.buttons.remove(&key(entry));
		if let Some((_, options)) = options {
			require(eligible(entry), &tr!("snips.invalid"))?;
			updated.configure(entry, options);
		}
	}
	// A new Send binding is inert until the exact command revision exists.
	// Publish it first so a failed sidecar write never changes a snippet.
	if updated == current {
		return save();
	}
	updated.persist(dir)?;
	if let Err(error) = save() {
		current.persist(dir)?;
		return Err(error);
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn item(group: &str, name: &str) -> Entry {
		Entry {
			name: name.into(),
			group: group.into(),
			text: format!("echo {name}"),
			..Entry::default()
		}
	}

	fn sample(dir: &Path) -> (Library, Settings) {
		let mut lib = Library::default();
		for entry in [
			item("Lab", "One"),
			item("LAB", "Two"),
			item("lab", "Three"),
			item("Lab", ""),
			item("Lab/Other", "One"),
			Entry { reference: true, ..item("Lab", "Reference") },
		] {
			lib.commit(dir, None, Some(entry)).unwrap();
		}
		let settings = Settings::load(dir, lib.key()).unwrap();
		(lib, settings)
	}

	#[test]
	fn old_libraries_are_visible_fill_only_and_layout_changes_do_not_modify_them() {
		let dir = tempfile::tempdir().unwrap();
		let dir = dir.path();
		let (lib, mut s) = sample(dir);
		let before = fs::read(lib.path(dir)).unwrap();
		assert_eq!(s.order(&lib, "Lab"), [0, 1, 2]);
		assert_eq!(s.options(&lib.rows[0]), Options {
			visible: true,
			mode:    Mode::Fill,
			tone:    Tone::Blue,
		});
		assert!(!s.options(&lib.rows[3]).visible);
		assert!(!s.options(&lib.rows[5]).visible);
		s.change(dir, None, |s| s.place("lAb", Layout::Four))
			.unwrap();
		s.change(dir, Some(&lib), |s| s.move_button(&lib, 0, 2))
			.unwrap();
		assert_eq!(s.order(&lib, "Lab"), [1, 2, 0]);
		s.change(dir, Some(&lib), |s| s.move_button(&lib, 0, 1))
			.unwrap();
		assert_eq!(s.order(&lib, "lAb"), [0, 1, 2]);
		for invalid in [3, 4, 5, 99] {
			assert!(
				s.change(dir, Some(&lib), |s| s.move_button(&lib, 1, invalid))
					.is_err()
			);
		}
		s.change(dir, Some(&lib), |s| {
			s.configure(&lib.rows[0], Options {
				visible: false,
				mode:    Mode::Send,
				tone:    Tone::Amber,
			});
			Ok(())
		})
		.unwrap();
		let restored = Settings::load(dir, lib.key()).unwrap();
		assert_eq!(restored.order(&lib, "lab"), [1, 2]);
		assert_eq!(restored.options(&lib.rows[0]).mode, Mode::Fill);
		assert_eq!(restored.layout("Lab"), Layout::Four);
		assert_eq!(restored.layout("Lab/Other"), Layout::Auto);
		assert_eq!(restored.order(&lib, "Lab/Other"), [4]);
		let project = Library { root: project(dir).unwrap(), rows: lib.rows.clone() };
		let local = Settings::load(dir, project.key()).unwrap();
		assert_eq!(local.layout("Lab"), Layout::Auto);
		assert_eq!(local.order(&project, "Lab"), [0, 1, 2]);
		assert!(s.order(&project, "Lab").is_empty());
		assert_eq!(fs::read(lib.path(dir)).unwrap(), before);
	}

	#[test]
	fn send_is_bound_to_the_exact_revision_and_removed_on_replacement() {
		let dir = tempfile::tempdir().unwrap();
		let dir = dir.path();
		let (mut lib, settings) = sample(dir);
		let saved = lib.rows[0].clone();
		let send = Options { mode: Mode::Send, tone: Tone::Cyan, visible: true };
		lib.edit(dir, Some(0), Some(saved.clone()), Some((&settings, send)))
			.unwrap();
		let s = Settings::load(dir, lib.key()).unwrap();
		assert_eq!(s.options(&saved), send);
		assert!(
			!String::from_utf8(fs::read(Settings::path(dir, &lib.key())).unwrap())
				.unwrap()
				.contains(&saved.text)
		);
		assert_eq!(
			s.options(&Entry { origin: "Imported".into(), ..saved.clone() })
				.mode,
			Mode::Fill
		);
		assert_eq!(s.options(&Entry { reference: true, ..saved.clone() }).mode, Mode::Fill);
		assert_eq!(
			s.options(&Entry { name: "one".into(), ..saved.clone() })
				.mode,
			Mode::Fill
		);
		let changed = Entry { text: "echo changed".into(), ..saved.clone() };
		assert_eq!(s.options(&changed).mode, Mode::Fill);
		lib.commit(dir, Some(0), Some(changed)).unwrap();
		lib.commit(dir, Some(0), Some(saved.clone())).unwrap();
		assert_eq!(Settings::load(dir, lib.key()).unwrap().options(&saved).mode, Mode::Fill);
		lib.edit(dir, Some(0), Some(saved.clone()), Some((&settings, send)))
			.unwrap();
		lib.commit(dir, Some(0), None).unwrap();
		lib.commit(dir, None, Some(saved.clone())).unwrap();
		assert_eq!(Settings::load(dir, lib.key()).unwrap().options(&saved).mode, Mode::Fill);
	}

	#[test]
	fn copy_is_a_non_executing_mode_and_old_settings_remain_readable() {
		let dir = tempfile::tempdir().unwrap();
		let (lib, mut s) = sample(dir.path());
		let entry = &lib.rows[0];
		let legacy: Button =
			serde_json::from_str(r#"{"visible":true,"tone":"cyan","send_for":null}"#).unwrap();
		assert!(!legacy.copy_only);
		let copy = Options { mode: Mode::Copy, ..Options::default() };
		s.change(dir.path(), Some(&lib), |s| {
			s.configure(entry, copy);
			Ok(())
		})
		.unwrap();
		let restored = Settings::load(dir.path(), lib.key()).unwrap();
		assert_eq!(restored.options(entry), copy);
		assert!(restored.buttons[&key(entry)].send_for.is_none());
	}

	#[test]
	fn competing_edits_do_not_clobber_layout_or_write_a_different_command() {
		let dir = tempfile::tempdir().unwrap();
		let dir = dir.path();
		let (mut lib, stale) = sample(dir);
		let mut other = stale.clone();
		other
			.change(dir, None, |s| s.place("Lab", Layout::Two))
			.unwrap();
		assert!(
			lib.edit(dir, Some(1), Some(item("Lab", "X")), Some((&stale, Options::default())))
				.is_err()
		);
		assert_eq!(Library::load(dir, String::new()).unwrap().rows[1].name, "Two");
		let old = lib.clone();
		lib.commit(dir, None, Some(item("Lab", "Another"))).unwrap();
		assert!(
			other
				.change(dir, Some(&old), |s| s.move_button(&old, 0, 1))
				.is_err()
		);
		assert_eq!(Settings::load(dir, lib.key()).unwrap(), other);

		let bad = b"bad prefs";
		let path = Settings::path(dir, &lib.key());
		fs::write(&path, bad).unwrap();
		assert!(
			other
				.change(dir, None, |s| s.place("Lab", Layout::Three))
				.is_err()
		);
		assert_eq!(fs::read(path).unwrap(), bad);
	}

	#[test]
	fn renaming_keeps_the_position_and_failed_writes_restore_the_old_settings() {
		let dir = tempfile::tempdir().unwrap();
		let dir = dir.path();
		let (mut lib, mut s) = sample(dir);
		s.change(dir, Some(&lib), |s| s.move_button(&lib, 2, 0))
			.unwrap();
		let options = Options { tone: Tone::Red, ..Options::default() };
		let renamed = item("LAB", "Renamed");
		assert!(
			edit(dir, &lib, Some(&lib.rows[2]), Some(&renamed), Some((&s, options)), || Err(
				IO.into()
			))
			.is_err()
		);
		assert_eq!(Settings::load(dir, lib.key()).unwrap(), s);
		lib.edit(dir, Some(2), Some(renamed.clone()), Some((&s, options)))
			.unwrap();
		let current = Settings::load(dir, lib.key()).unwrap();
		assert_eq!(current.order(&lib, "Lab"), [2, 0, 1]);
		assert_eq!(current.options(&renamed), options);
	}
}
