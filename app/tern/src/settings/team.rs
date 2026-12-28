//! Local, read-only Mint defaults. Only these two values can be inherited.
//! The sparse personal file is the sole record of explicit choices.

use std::{
	fs,
	io::{self, Read},
	path::Path,
};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{DEFAULT_FONT, Settings};
use crate::profile::SCROLLBACK_LINES;

pub(crate) mod transfer;

const FILE: &str = "mint-team-defaults.json";
const BACKUP: &str = "mint-team-defaults.previous.json";

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Team {
	revision:         u32,
	font_size:        u16,
	scrollback_lines: usize,
}

fn read(path: &Path) -> io::Result<Team> {
	let invalid = || io::Error::from(io::ErrorKind::InvalidData);
	if !fs::symlink_metadata(path)?.is_file() {
		return Err(invalid());
	}
	let mut bytes = Vec::new();
	fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
	if bytes.len() > 4096 {
		return Err(invalid());
	}
	let v: Team = serde_json::from_slice(&bytes)?;
	if !(1..=999_999_999).contains(&v.revision)
		|| !(8..=32).contains(&v.font_size)
		|| !(1_000..=10_000_000).contains(&v.scrollback_lines)
	{
		return Err(invalid());
	}
	Ok(v)
}

/// The startup snapshot and presence of each field in the personal file.
/// Never serialize this as a preference or forward it to remote hosts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapshot {
	team:               Option<Team>,
	pub(crate) invalid: bool,
	pub(super) font:    bool,
	lines:              bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Field {
	Font,
	Lines,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Source {
	Follow,
	Personal,
	Builtin,
}

impl Field {
	pub(crate) fn value(self, s: &Settings) -> usize {
		match self {
			Self::Font => usize::from(s.font_size),
			Self::Lines => s.scrollback_lines,
		}
	}

	pub(crate) fn builtin(self) -> usize {
		match self {
			Self::Font => usize::from(DEFAULT_FONT),
			Self::Lines => SCROLLBACK_LINES,
		}
	}

	pub(crate) fn team(self, snapshot: Snapshot) -> Option<usize> {
		let team = snapshot.team?;
		Some(match self {
			Self::Font => usize::from(team.font_size),
			Self::Lines => team.scrollback_lines,
		})
	}

	pub(crate) fn source(self, s: &Settings) -> Source {
		let Some(snapshot) = s.mint_defaults else {
			return Source::Follow;
		};
		let pinned = match self {
			Self::Font => snapshot.font,
			Self::Lines => snapshot.lines,
		};
		let value = self.value(s);
		if !pinned && value == self.team(snapshot).unwrap_or_else(|| self.builtin()) {
			Source::Follow
		} else if value == self.builtin() {
			Source::Builtin
		} else {
			Source::Personal
		}
	}

	pub(crate) fn select(self, s: &mut Settings, source: Source) {
		let Some(snapshot) = &mut s.mint_defaults else {
			return;
		};
		let team = (source == Source::Follow)
			.then_some(snapshot.team)
			.flatten();
		match self {
			Self::Font => {
				snapshot.font = source != Source::Follow;
				if source != Source::Personal {
					s.font_size = team.map_or(DEFAULT_FONT, |t| t.font_size);
				}
			},
			Self::Lines => {
				snapshot.lines = source != Source::Follow;
				if source != Source::Personal {
					s.scrollback_lines = team.map_or(SCROLLBACK_LINES, |t| t.scrollback_lines);
				}
			},
		}
	}
}

impl Snapshot {
	pub(crate) fn revision(self) -> Option<u32> {
		self.team.map(|t| t.revision)
	}

	pub(super) fn active(dir: &Path) -> bool {
		std::env::var_os("TERN_MINT").is_some_and(|v| v == "1")
			&& crate::mint_store::profile().is_ok_and(|p| p.parent() == Some(dir))
	}

	pub(super) fn load(dir: &Path, values: &Map<String, Value>) -> Option<Self> {
		Self::active(dir).then(|| Self::at(dir, values))
	}

	fn at(dir: &Path, values: &Map<String, Value>) -> Self {
		let (team, invalid) = match read(&dir.join(FILE)) {
			Ok(team) => (Some(team), false),
			Err(e) if e.kind() == io::ErrorKind::NotFound => (None, false),
			Err(_) => (read(&dir.join(BACKUP)).ok(), true),
		};
		Self {
			team,
			invalid,
			font: values
				.get("font_size")
				.and_then(Value::as_u64)
				.is_some_and(|v| u16::try_from(v).is_ok()),
			lines: values
				.get("scrollback_lines")
				.and_then(Value::as_u64)
				.is_some_and(|v| usize::try_from(v).is_ok()),
		}
	}

	pub(super) fn apply(self, s: &mut Settings) {
		s.mint_defaults = Some(self);
		if let Some(team) = self.team {
			if !self.font {
				s.font_size = team.font_size;
			}
			if !self.lines {
				s.scrollback_lines = team.scrollback_lines;
			}
		}
	}

	/// Run after normal pruning. Explicit values equal to the built-in
	/// default still override future team revisions.
	pub(super) fn sparse(s: &Settings, values: &mut Map<String, Value>) {
		if s.mint_defaults.is_none() {
			return;
		}
		for (field, key) in [(Field::Font, "font_size"), (Field::Lines, "scrollback_lines")] {
			if field.source(s) == Source::Follow {
				values.remove(key);
			} else {
				values.insert(key.into(), field.value(s).into());
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	const A: &[u8] = br#"{"revision":1,"font_size":17,"scrollback_lines":2000}"#;
	const B: &[u8] = br#"{"revision":2,"font_size":21,"scrollback_lines":3000}"#;

	fn start(dir: &Path, values: Value) -> Settings {
		let Value::Object(values) = values else {
			panic!("expected object")
		};
		let snapshot = Snapshot::at(dir, &values);
		let mut s = Settings::from_values(values);
		snapshot.apply(&mut s);
		s
	}

	#[test]
	fn upgrades_keep_only_personal_values_including_equal_ones() {
		let temp = tempfile::tempdir().unwrap();
		let dir = temp.path();
		fs::write(dir.join(FILE), A).unwrap();
		let mut s = start(dir, json!({}));
		assert_eq!((s.font_size, s.scrollback_lines), (17, 2000));
		assert_eq!(s.changes().unwrap(), json!({}));
		s.shell = "example".into();
		super::super::side::apply_host(&mut s, &Map::new()).unwrap();
		assert_eq!(s.changes().unwrap(), json!({"shell":"example"}));
		Field::Font.select(&mut s, Source::Personal);
		fs::write(dir.join(FILE), B).unwrap();
		let mut next = start(dir, s.changes().unwrap());
		assert_eq!((next.font_size, next.scrollback_lines), (17, 3000));
		Field::Lines.select(&mut next, Source::Builtin);
		Field::Font.select(&mut next, Source::Follow);
		assert_eq!(next.font_size, 21);
		assert_eq!(
			next.changes().unwrap(),
			json!({"shell":"example","scrollback_lines":SCROLLBACK_LINES})
		);
		let mut reload = start(dir, next.changes().unwrap());
		assert_eq!(Field::Lines.source(&reload), Source::Builtin);
		Field::Lines.select(&mut reload, Source::Follow);
		assert_eq!(reload.scrollback_lines, 3000);
		assert_eq!(reload.changes().unwrap(), json!({"shell":"example"}));
	}

	#[test]
	fn legacy_values_survive_and_unmanaged_settings_stay_unmanaged() {
		let temp = tempfile::tempdir().unwrap();
		let dir = temp.path();
		fs::write(dir.join(FILE), A).unwrap();
		let old = json!({"font_size":DEFAULT_FONT,"scrollback_lines":2000});
		let mut s = start(dir, old.clone());
		assert_eq!(s.changes().unwrap(), old);
		Field::Font.select(&mut s, Source::Follow);
		s.zoom_font(18);
		s.zoom_font(17);
		assert_eq!(s.changes().unwrap()["font_size"], 17);
		assert_eq!(Settings::load_from(dir).font_size, DEFAULT_FONT);
		assert!(
			serde_json::to_value(&s)
				.unwrap()
				.get("mint_defaults")
				.is_none()
		);
	}

	#[test]
	fn invalid_or_missing_deployment_never_activates_unknown_preferences() {
		let temp = tempfile::tempdir().unwrap();
		let dir = temp.path();
		fs::write(dir.join(BACKUP), A).unwrap();
		let s = start(dir, json!({}));
		assert_eq!(s.font_size, DEFAULT_FONT);
		assert!(!s.mint_defaults.unwrap().invalid);
		for bad in [
			r#"{"revision":0,"font_size":20,"scrollback_lines":2000}"#,
			r#"{"revision":3,"font_size":33,"scrollback_lines":2000}"#,
			r#"{"revision":3,"font_size":20,"scrollback_lines":999}"#,
			r#"{"revision":3,"font_size":20,"scrollback_lines":2000,"shell":"example"}"#,
			r#"{"revision":3,"font_size":20,"font_size":20,"scrollback_lines":2000}"#,
		] {
			fs::write(dir.join(FILE), bad).unwrap();
			let s = start(dir, json!({"scrollback_lines":5000}));
			assert!(s.mint_defaults.unwrap().invalid);
			assert_eq!((s.font_size, s.scrollback_lines), (17, 5000));
			assert_eq!(s.changes().unwrap(), json!({"scrollback_lines":5000}));
		}
		fs::write(dir.join(BACKUP), [b' '; 4097]).unwrap();
		assert_eq!(start(dir, json!({})).font_size, DEFAULT_FONT);
	}
}
