//! Explicit scenes and opt-in scratchpad saves. A scratchpad can contain
//! several lines, so it must never become a runnable library entry.
use std::collections::BTreeMap;

use super::{quick::Tone, *};

/// Only bundled icons and theme colors. Never load external icon fonts,
/// images or style rules from a snippet library.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Symbol {
	Folder,
	Terminal,
	Server,
	Cpu,
	Plug,
	Web,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Badge {
	pub(crate) symbol: Symbol,
	pub(crate) tone:   Tone,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
	group: String,
	draft: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	badge: Option<Badge>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scenes {
	scope: String,
	items: BTreeMap<String, Scene>,
}

pub(crate) enum Edit {
	Create(Badge),
	Appearance(Badge),
	Save(String),
	Forget,
	Remove,
}

impl Scenes {
	fn path(dir: &Path, scope: &str) -> PathBuf {
		dir.join(format!("snippet-scenes-v1-{scope}.json"))
	}

	fn load(dir: &Path, lib: &Library) -> Result<Self> {
		let scope = lib.key();
		let Some(bytes) = read(&Self::path(dir, &scope), LIMIT)? else {
			return Ok(Self { scope, items: BTreeMap::new() });
		};
		let scenes: Self = serde_json::from_slice(&bytes).map_err(|_| tr!("snips.invalid"))?;
		require(scenes.scope == scope, &tr!("snips.invalid"))?;
		scenes.validate()?;
		Ok(scenes)
	}

	fn validate(&self) -> Result<()> {
		require(self.items.len() <= 257, &tr!("snips.limit"))?;
		for (key, item) in &self.items {
			require(*key == item.group.to_lowercase() && safe(&item.group), &tr!("snips.invalid"))?;
			if !item.group.is_empty() {
				validate_group(&item.group)?;
			}
			if let Some(s) = &item.draft {
				require(
					!s.trim().is_empty() && s.len() <= 64 * 1024 && s.split(['\n', '\t']).all(safe),
					&tr!("workbench.draft_invalid"),
				)?;
			}
		}
		Ok(())
	}

	pub(crate) fn open(lib: &Library) -> Result<Self> {
		Self::load(&profile()?, lib)
	}

	pub(crate) fn groups(&self) -> impl Iterator<Item = &str> {
		self.items.values().map(|item| item.group.as_str())
	}

	pub(crate) fn badge(&self, group: &str) -> Option<Badge> {
		self.items.get(&group.to_lowercase())?.badge
	}

	pub(crate) fn draft(&self, group: &str) -> Option<&str> {
		self.items.get(&group.to_lowercase())?.draft.as_deref()
	}

	pub(crate) fn update(&mut self, lib: &Library, group: &str, edit: Edit) -> Result<()> {
		self.commit(&profile()?, lib, group, edit)
	}

	fn commit(&mut self, dir: &Path, lib: &Library, group: &str, edit: Edit) -> Result<()> {
		let _guard = Library::lock(dir)?;
		lib.check_scope()?;
		require(
			*self == Self::load(dir, lib)? && *lib == Library::load(dir, lib.root.clone())?,
			&tr!("snips.changed"),
		)?;
		let mut next = self.clone();
		let key = group.to_lowercase();
		let has_entries = lib.rows.iter().any(|e| e.group.to_lowercase() == key);
		match edit {
			Edit::Create(badge) => {
				require(
					!group.is_empty() && !has_entries && !next.items.contains_key(&key),
					&tr!("workbench.scene_invalid"),
				)?;
				next.items.insert(key, Scene {
					group: group.to_owned(),
					draft: None,
					badge: Some(badge),
				});
			},
			Edit::Appearance(badge) => {
				require(
					has_entries || next.items.contains_key(&key) || group.is_empty(),
					&tr!("snips.changed"),
				)?;
				next
					.items
					.entry(key)
					.or_insert_with(|| Scene { group: group.to_owned(), draft: None, badge: None })
					.badge = Some(badge);
			},
			Edit::Save(text) => {
				next
					.items
					.entry(key)
					.or_insert_with(|| Scene { group: group.to_owned(), draft: None, badge: None })
					.draft = Some(text.replace("\r\n", "\n"));
			},
			Edit::Forget => {
				let item = next.items.get_mut(&key).ok_or(tr!("snips.changed"))?;
				item.draft = None;
				if group.is_empty() && item.badge.is_none() {
					next.items.remove(&key);
				}
			},
			Edit::Remove => {
				require(
					!group.is_empty() && !has_entries && next.draft(group).is_none(),
					&tr!("snips.changed"),
				)?;
				next.items.remove(&key).ok_or(tr!("snips.changed"))?;
			},
		}
		next.validate()?;
		let bytes = serde_json::to_vec(&next).map_err(|_| IO)?;
		require(bytes.len() <= LIMIT, &tr!("snips.limit"))?;
		write(&Self::path(dir, &self.scope), &bytes)?;
		*self = next;
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn style_and_draft_are_independent_and_old_scenes_still_open() {
		let dir = tempfile::tempdir().unwrap();
		let dir = dir.path();
		let lib = Library::default();
		let path = Scenes::path(dir, &lib.key());
		std::fs::write(
			&path,
			br#"{"scope":"global","items":{"bench":{"group":"Bench","draft":"old"}}}"#,
		)
		.unwrap();
		let mut scenes = Scenes::load(dir, &lib).unwrap();
		assert_eq!(scenes.badge("Bench"), None);
		let badge = Badge { symbol: Symbol::Cpu, tone: Tone::Purple };
		scenes
			.commit(dir, &lib, "Bench", Edit::Appearance(badge))
			.unwrap();
		assert_eq!(scenes.draft("Bench"), Some("old"));
		scenes
			.commit(dir, &lib, "Bench", Edit::Save("new".into()))
			.unwrap();
		scenes.commit(dir, &lib, "Bench", Edit::Forget).unwrap();
		let saved = Scenes::load(dir, &lib).unwrap();
		assert_eq!(saved.badge("BENCH"), Some(badge));
		assert_eq!(saved.draft("bench"), None);
		assert!(!lib.path(dir).exists());
	}

	#[test]
	fn scenes_can_exist_without_commands_and_only_explicit_saves_write_text() {
		let dir = tempfile::tempdir().unwrap();
		let dir = dir.path();
		let lib = Library::default();
		let mut scenes = Scenes::load(dir, &lib).unwrap();
		assert!(!Scenes::path(dir, &lib.key()).exists());
		scenes
			.commit(
				dir,
				&lib,
				"Lab",
				Edit::Create(Badge { symbol: Symbol::Folder, tone: Tone::Green }),
			)
			.unwrap();
		assert!(
			scenes
				.commit(
					dir,
					&lib,
					"lab",
					Edit::Create(Badge { symbol: Symbol::Folder, tone: Tone::Green })
				)
				.is_err()
		);
		let mut stale = scenes.clone();
		scenes
			.commit(dir, &lib, "Lab", Edit::Save("echo a\r\n\techo b".into()))
			.unwrap();
		assert!(stale.commit(dir, &lib, "Lab", Edit::Remove).is_err());
		let mut saved = Scenes::load(dir, &lib).unwrap();
		assert_eq!(saved.draft("lab"), Some("echo a\n\techo b"));
		assert!(saved.commit(dir, &lib, "Lab", Edit::Remove).is_err());
		assert!(
			saved
				.commit(dir, &lib, "Lab", Edit::Save("x\x1b[A".into()))
				.is_err()
		);
		saved.commit(dir, &lib, "Lab", Edit::Forget).unwrap();
		saved.commit(dir, &lib, "Lab", Edit::Remove).unwrap();
		assert!(saved.groups().next().is_none());
		assert!(!lib.path(dir).exists());
	}
}
