//! A portable choice, not a snapshot of this machine's settings.
//! The receiving machine supplies all inherited values.
use std::{io::Write, path::Path};

use serde::{Deserialize, Deserializer, Serialize};
use stencil_i18n::tr;
use tempfile::NamedTempFile;

use super::{Field, Settings, Snapshot, Source};
use crate::{mint_store, settings};

const FORMAT: &str = "tern-mint-preferences-v1";
pub(crate) const FIELDS: [Field; 2] = [Field::Font, Field::Lines];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Choice {
	Follow,
	Builtin,
	Personal(usize),
}

impl Choice {
	pub(crate) fn current(field: Field, s: &Settings) -> Self {
		match field.source(s) {
			Source::Follow => Self::Follow,
			Source::Builtin => Self::Builtin,
			Source::Personal => Self::Personal(field.value(s)),
		}
	}

	fn valid(self, field: Field) -> bool {
		match (self, field) {
			(Self::Personal(v), Field::Font) => (8..=32).contains(&v),
			(Self::Personal(v), Field::Lines) => (1_000..=10_000_000).contains(&v),
			_ => true,
		}
	}

	fn apply(self, field: Field, s: &mut Settings) {
		match self {
			Self::Follow => field.select(s, Source::Follow),
			Self::Builtin => field.select(s, Source::Builtin),
			Self::Personal(value) => {
				field.select(s, Source::Personal);
				match field {
					Field::Font => s.font_size = value as u16,
					Field::Lines => s.scrollback_lines = value,
				}
			},
		}
	}
}

// An omitted field means leave alone. An explicit null is invalid.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Choice>, D::Error> {
	Choice::deserialize(d).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
	format:           String,
	#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
	font_size:        Option<Choice>,
	#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
	scrollback_lines: Option<Choice>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Choices(pub [Option<Choice>; 2]);

fn invalid() -> String {
	tr!("mint_prefs.invalid").into_owned()
}
pub(crate) fn stale() -> String {
	tr!("mint_prefs.stale").into_owned()
}

impl Choices {
	pub(crate) fn capture(settings: &Settings) -> Self {
		Self(FIELDS.map(|f| Some(Choice::current(f, settings))))
	}

	pub(crate) fn selected(mut self, mask: [bool; 2]) -> Self {
		for (c, chosen) in self.0.iter_mut().zip(mask) {
			if !chosen {
				*c = None;
			}
		}
		self
	}

	pub(crate) fn contains(self, subset: Self) -> bool {
		self
			.0
			.into_iter()
			.zip(subset.0)
			.all(|(a, b)| b.is_none() || a == b)
	}

	fn validate(self) -> Result<Self, String> {
		if self == Self::default()
			|| self
				.0
				.iter()
				.zip(FIELDS)
				.any(|(c, f)| c.is_some_and(|v| !v.valid(f)))
		{
			return Err(invalid());
		}
		Ok(self)
	}

	fn parse(bytes: &[u8]) -> Result<Self, String> {
		if !bytes.trim_ascii_start().starts_with(b"{") {
			return Err(invalid());
		}
		// Never echo an unknown field or its value from an untrusted file.
		let f: File = serde_json::from_slice(bytes)
			.map_err(|e| tr!("mint_prefs.malformed", line = e.line(), column = e.column()))?;
		if f.format != FORMAT {
			return Err(invalid());
		}
		let mut parsed = Self([f.font_size, f.scrollback_lines]).validate()?;
		for (entry, field) in parsed.0.iter_mut().zip(FIELDS) {
			if *entry == Some(Choice::Personal(field.builtin())) {
				*entry = Some(Choice::Builtin);
			}
		}
		Ok(parsed)
	}

	pub(crate) fn read(path: &Path) -> Result<Self, String> {
		let bytes = mint_store::read(path, 4096)?.ok_or_else(invalid)?;
		Self::parse(&bytes)
	}

	pub(crate) fn export(self, path: &Path) -> Result<(), String> {
		let [font_size, scrollback_lines] = self.validate()?.0;
		let bytes = serde_json::to_vec_pretty(&File {
			format: FORMAT.to_owned(),
			font_size,
			scrollback_lines,
		})
		.map_err(|_| invalid())?;
		let error = || tr!("mint_prefs.destination").into_owned();
		// Never create a package where Mint treats a newly appeared JSON
		// file as a live data store or as a deployed default.
		if let Some(dir) = settings::config_dir()
			&& let Some(profiles) = dir.parent().filter(|p| {
				p.file_name()
					.is_some_and(|n| n.eq_ignore_ascii_case("Profiles"))
			})
			&& path
				.ancestors()
				.any(|p| p.as_os_str().eq_ignore_ascii_case(profiles.as_os_str()))
		{
			return Err(error());
		}
		if !path
			.extension()
			.is_some_and(|e| e.eq_ignore_ascii_case("json"))
			|| path.file_name().is_some_and(|name| {
				[settings::FILE, super::FILE, super::BACKUP, "state.json"]
					.iter()
					.any(|s| name.eq_ignore_ascii_case(s))
			}) {
			return Err(error());
		}
		mint_store::local(path)?;
		let mut file =
			NamedTempFile::new_in(path.parent().ok_or_else(error)?).map_err(|_| error())?;
		file.write_all(&bytes).map_err(|_| error())?;
		file.as_file().sync_all().map_err(|_| error())?;
		file.persist_noclobber(path).map_err(|_| error())?;
		Ok(())
	}
}

/// Only the selected fields survive in the in-memory undo record.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Patch {
	pub before: Choices,
	pub after:  Choices,
}

impl Patch {
	pub(crate) fn selected(self, mask: [bool; 2]) -> Self {
		Self { before: self.before.selected(mask), after: self.after.selected(mask) }
	}

	pub(crate) fn reverse(self) -> Self {
		Self { before: self.after, after: self.before }
	}

	pub(crate) fn apply(self, s: &mut Settings) -> Result<(), String> {
		self.before.validate()?;
		self.after.validate()?;
		if s.mint_defaults.is_none()
			|| !Choices::capture(s).contains(self.before)
			|| self.before.0.map(|v| v.is_some()) != self.after.0.map(|v| v.is_some())
		{
			return Err(stale());
		}
		for (field, value) in FIELDS.into_iter().zip(self.after.0) {
			if let Some(value) = value {
				value.apply(field, s);
			}
		}
		Ok(())
	}
}

// A full preferences save follows the normal Tern path. Refuse to replace
// settings edited on disk but not yet adopted by this window. State such
// as sidebar widths is not a preference and lives in a different file.
pub(crate) fn verify(s: &Settings) -> Result<(), String> {
	let dir = settings::config_dir()
		.filter(|dir| Snapshot::active(dir))
		.ok_or_else(stale)?;
	settings::flush();
	verify_at(&dir, s)
}

fn verify_at(dir: &Path, s: &Settings) -> Result<(), String> {
	let config = dir.join(settings::FILE);
	let values = match mint_store::read(&config, 4 * 1024 * 1024)? {
		None => serde_json::Map::new(),
		Some(data) => {
			if !config.metadata().is_ok_and(|m| !m.permissions().readonly()) {
				return Err(tr!("mint_prefs.read_only").into_owned());
			}
			serde_json::from_slice(&data).map_err(|_| stale())?
		},
	};
	let snapshot = Snapshot::at(dir, &values);
	let expected = s.mint_defaults.ok_or_else(stale)?;
	if snapshot.team != expected.team || snapshot.invalid != expected.invalid {
		return Err(stale());
	}
	for (key, field) in [("font_size", Field::Font), ("scrollback_lines", Field::Lines)] {
		let pinned = (field.source(s) != Source::Follow).then(|| field.value(s) as u64);
		if values.get(key).map(serde_json::Value::as_u64) != pinned.map(Some) {
			return Err(stale());
		}
	}
	let mut saved = Settings::from_values(values);
	snapshot.apply(&mut saved);
	let preferences = |s: &Settings| {
		let mut values = s.changes().map_err(|_| stale())?;
		settings::ui_state::take(values.as_object_mut().ok_or_else(stale)?);
		Ok::<_, String>(values)
	};
	if preferences(s)? != preferences(&saved)? {
		return Err(stale());
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use std::fs;

	use serde_json::json;

	use super::*;

	fn setup(dir: &Path, values: serde_json::Value) -> Settings {
		fs::write(dir.join(settings::FILE), values.to_string()).unwrap();
		fs::write(
			dir.join(super::super::FILE),
			r#"{"revision":3,"font_size":17,"scrollback_lines":12345}"#,
		)
		.unwrap();
		let values = values.as_object().unwrap().clone();
		let snapshot = Snapshot::at(dir, &values);
		let mut s = Settings::from_values(values);
		snapshot.apply(&mut s);
		s
	}

	#[test]
	fn export_contains_only_the_chosen_policy_and_never_overwrites() {
		let dir = tempfile::tempdir().unwrap();
		let s = setup(dir.path(), json!({"shell":"SYNTHETIC","font_size":19,"theme_light":"other"}));
		let path = dir.path().join("choices.json");
		let choices = Choices::capture(&s);
		choices.selected([false, true]).export(&path).unwrap();
		let data: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
		assert_eq!(data, json!({"format":FORMAT,"scrollback_lines":"follow"}));
		assert!(choices.export(&path).is_err());
		assert_eq!(Choices::read(&path).unwrap(), choices.selected([false, true]));
		assert!(
			choices
				.export(&dir.path().join(super::super::BACKUP))
				.is_err()
		);
		assert!(!dir.path().join(super::super::BACKUP).exists());
	}

	#[test]
	fn unknown_duplicate_null_and_out_of_bounds_fields_fail_closed() {
		let message =
			Choices::parse(br#"{"format":"tern-mint-preferences-v1","PRIVATE_EXAMPLE":17}"#)
				.unwrap_err();
		assert!(!message.contains("PRIVATE_EXAMPLE"));
		for body in [
			r#""shell":"cmd.exe""#,
			r#""font_size":"follow","font_size":"builtin""#,
			r#""font_size":null"#,
			r#""font_size":{"personal":33}"#,
			r#""scrollback_lines":{"personal":999}"#,
			r#""scrollback_lines":{"personal":10000001}"#,
			r#""font_size":{"personal":"14"}"#,
			r#""font_size":{"personal":16},"cwd":"opaque""#,
		] {
			assert!(Choices::parse(format!(r#"{{"format":"{FORMAT}",{body}}}"#).as_bytes()).is_err());
		}
		assert!(Choices::parse(br#"{"format":"tern-mint-preferences-v1"}"#).is_err());
		assert!(Choices::parse(br#"{"format":"v2","font_size":"follow"}"#).is_err());
	}

	#[test]
	fn undo_restores_inheritance_but_preserves_other_edits_and_refuses_a_source_change() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = setup(dir.path(), json!({"scrollback_lines":2000}));
		let change = Patch {
			before: Choices::capture(&s),
			after:  Choices([Some(Choice::Personal(17)), Some(Choice::Follow)]),
		}
		.selected([true, false]);
		change.apply(&mut s).unwrap();
		assert_eq!(s.changes().unwrap(), json!({"font_size":17,"scrollback_lines":2000}));
		s.scrollback_lines = 3000;
		change.reverse().apply(&mut s).unwrap();
		assert_eq!(s.changes().unwrap(), json!({"scrollback_lines":3000}));
		assert_eq!(s.font_size, 17);
		change.apply(&mut s).unwrap();
		Field::Font.select(&mut s, Source::Follow);
		assert!(change.reverse().apply(&mut s).is_err());
		assert_eq!(s.changes().unwrap(), json!({"scrollback_lines":3000}));
	}

	#[test]
	fn importing_follow_uses_recipient_defaults_and_pinned_builtin_stays_explicit() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = setup(dir.path(), json!({"font_size":22}));
		let choices=Choices::parse(br#"{"format":"tern-mint-preferences-v1","font_size":"follow","scrollback_lines":"builtin"}"#).unwrap();
		let edit = Patch { before: Choices::capture(&s), after: choices };
		edit.apply(&mut s).unwrap();
		assert_eq!(s.font_size, 17);
		assert_eq!(s.changes().unwrap(), json!({"scrollback_lines":Field::Lines.builtin()}));
		edit.reverse().apply(&mut s).unwrap();
		assert_eq!(s.changes().unwrap(), json!({"font_size":22}));
		assert_eq!(s.scrollback_lines, 12345);
	}

	#[test]
	fn concurrent_edits_to_disk_and_team_revisions_stop_confirmation() {
		let dir = tempfile::tempdir().unwrap();
		let s = setup(dir.path(), json!({"font_size":19}));
		verify_at(dir.path(), &s).unwrap();
		let personal = dir.path().join(settings::FILE);
		for other in [
			r#"{"font_size":18}"#,
			r#"{"font_size":19,"shell":"SYNTHETIC"}"#,
			r#"{"font_size":19,"scrollback_lines":12345}"#,
			"invalid",
		] {
			fs::write(&personal, other).unwrap();
			assert!(verify_at(dir.path(), &s).is_err());
			assert_eq!(fs::read_to_string(&personal).unwrap(), other);
		}
		fs::write(&personal, r#"{"font_size":19}"#).unwrap();
		fs::write(
			dir.path().join(super::super::FILE),
			r#"{"revision":4,"font_size":17,"scrollback_lines":12345}"#,
		)
		.unwrap();
		assert!(verify_at(dir.path(), &s).is_err());
	}
}
