//! Per-profile data, never executable files in a checkout. The full existing
//! snapshot is checked under a file lock before an atomic replacement.
pub(crate) mod action;
pub(crate) mod plan;
pub(crate) mod quick;
pub(crate) mod scenes;

use std::collections::BTreeSet;

use stencil_i18n::tr;

use super::*;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
	/// One unnamed draft per group.
	pub name:      String,
	pub group:     String,
	pub text:      String,
	/// Inert origin of a legacy definition. Complex plans are never dispatched
	/// here.
	#[serde(default)]
	pub origin:    String,
	#[serde(default)]
	pub reference: bool,
}

pub(crate) fn safe(s: &str) -> bool {
	!s.chars().any(|c| c.is_control() || matches!(c, '\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
}

fn valid(s: &str) -> bool {
	safe(s) && !s.trim().is_empty() && s.len() <= 4096
}

pub(crate) fn project(path: &Path) -> Result<String> {
	// Only accept ordinary local drive paths, even after canonicalization.
	local(path)?;
	require(path.is_dir(), LOCAL)?;
	let canonical = fs::canonicalize(path).map_err(|_| LOCAL)?;
	let s = canonical.to_str().ok_or(LOCAL)?;
	let key = s.strip_prefix(r"\\?\").unwrap_or(s);
	local(Path::new(key))?;
	require(safe(key), LOCAL)?;
	Ok(key.to_owned())
}

impl Entry {
	fn check(&self) -> Result<()> {
		if !self.group.is_empty() {
			validate_group(&self.group)?;
		}
		require(
			safe(&self.origin)
				&& self.origin.len() <= 2048
				&& safe(&self.name)
				&& safe(&self.group)
				&& (self.name.is_empty() || label(&self.name))
				&& valid(&self.text),
			&tr!("snips.invalid"),
		)
	}

	/// Single pass. An argument is text, never another template or a program.
	fn visit(&self, mut arg: impl FnMut(&str) -> Result<String>) -> Result<String> {
		self.check()?;
		require(!self.reference, &tr!("snips.readonly"))?;
		let invalid = tr!("snips.syntax");
		let mut rest = self.text.as_str();
		let mut out = String::new();
		while let Some((prefix, token)) = rest.split_once("{{") {
			let (key, tail) = token.split_once("}}").ok_or(invalid.as_ref())?;
			let name = key.strip_prefix("file:").unwrap_or(key);
			require(
				!name.is_empty()
					&& name.len() <= 64
					&& name
						.chars()
						.all(|c| c.is_alphanumeric() || "_.-".contains(c)),
				&invalid,
			)?;
			out.push_str(prefix);
			out.push_str(&arg(key)?);
			require(out.len() <= 4096, &tr!("snips.invalid"))?;
			rest = tail;
		}
		out.push_str(rest);
		Ok(out)
	}

	pub fn params(&self) -> Result<Vec<String>> {
		let mut names = Vec::new();
		self.visit(|key| {
			if !names.iter().any(|s| s == key) {
				names.push(key.to_owned());
			}
			require(names.len() <= 8, &tr!("snips.syntax"))?;
			Ok(String::new())
		})?;
		Ok(names)
	}

	pub fn expand(&self, values: &[(String, String)]) -> Result<String> {
		let out = self.visit(|key| {
			let (_, value) = values
				.iter()
				.find(|(k, _)| k == key)
				.ok_or(tr!("snips.invalid"))?;
			require(valid(value), &tr!("snips.invalid"))?;
			if key.starts_with("file:") {
				let path = Path::new(value);
				local(path)?;
				require(path.is_file(), LOCAL)?;
			}
			Ok(value.clone())
		})?;
		require(valid(&out), &tr!("snips.invalid"))?;
		Ok(out)
	}
}

#[derive(Default, Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Library {
	pub root: String,
	pub rows: Vec<Entry>,
}

impl Library {
	/// The empty name is the draft slot. Use the same key as check() even
	/// when the editor has changed the group's capitalization.
	pub(crate) fn draft(&self, group: &str) -> Option<usize> {
		let key = group.to_lowercase();
		self
			.rows
			.iter()
			.position(|e| e.name.is_empty() && e.group.to_lowercase() == key)
	}

	fn key(&self) -> String {
		if self.root.is_empty() {
			"global".to_string()
		} else {
			digest(self.root.as_bytes())
		}
	}

	fn path(&self, dir: &Path) -> PathBuf {
		dir.join(format!("snippets-v1-{}.json", self.key()))
	}

	fn check(&self) -> Result<()> {
		require(self.rows.len() <= 256, &tr!("snips.limit"))?;
		let mut keys = BTreeSet::new();
		for entry in &self.rows {
			entry.check()?;
			require(
				keys.insert((entry.group.to_lowercase(), entry.name.to_lowercase())),
				&tr!("snips.duplicate"),
			)?;
		}
		Ok(())
	}

	fn load(dir: &Path, root: String) -> Result<Self> {
		let empty = Self { root, rows: Vec::new() };
		let Some(data) = read(&empty.path(dir), LIMIT)? else {
			return Ok(empty);
		};
		let db: Self = serde_json::from_slice(&data).map_err(|_| tr!("snips.invalid"))?;
		require(db.root == empty.root, &tr!("snips.invalid"))?;
		db.check()?;
		Ok(db)
	}

	pub fn open(root: String) -> Result<Self> {
		Self::load(&profile()?, root)
	}

	fn check_scope(&self) -> Result<()> {
		if !self.root.is_empty() {
			require(project(Path::new(&self.root))? == self.root, LOCAL)?;
		}
		Ok(())
	}

	pub fn current(&self) -> Result<()> {
		self.check_scope()?;
		require(*self == Self::open(self.root.clone())?, &tr!("snips.changed"))
	}

	pub fn update(&mut self, at: Option<usize>, row: Option<Entry>) -> Result<()> {
		self.check_scope()?;
		self.commit(&profile()?, at, row)
	}

	fn commit(&mut self, dir: &Path, at: Option<usize>, row: Option<Entry>) -> Result<()> {
		self.edit(dir, at, row, None)
	}

	fn edit(
		&mut self,
		dir: &Path,
		at: Option<usize>,
		row: Option<Entry>,
		options: Option<(&quick::Settings, quick::Options)>,
	) -> Result<()> {
		let mut next = self.clone();
		let old = if let Some(i) = at {
			require(i < next.rows.len(), &tr!("snips.changed"))?;
			Some(next.rows.remove(i))
		} else {
			None
		};
		if let Some(entry) = &row {
			next
				.rows
				.insert(at.unwrap_or(next.rows.len()), entry.clone());
		}
		next.check()?;
		let _guard = Self::lock(dir)?;
		require(*self == Self::load(dir, self.root.clone())?, &tr!("snips.changed"))?;
		let bytes = serde_json::to_vec_pretty(&next).map_err(|_| IO)?;
		require(bytes.len() <= LIMIT, &tr!("snips.limit"))?;
		quick::edit(dir, &next, old.as_ref(), row.as_ref(), options, || {
			if next == *self {
				Ok(())
			} else {
				write(&self.path(dir), &bytes)
			}
		})?;
		*self = next;
		Ok(())
	}

	fn lock(dir: &Path) -> Result<File> {
		let lock = dir.join("snippets.lock");
		local(&lock)?;
		fs::create_dir_all(dir).map_err(|_| IO)?;
		let guard = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
			.open(lock)
			.map_err(|_| IO)?;
		guard.try_lock().map_err(|_| tr!("snips.changed"))?;
		Ok(guard)
	}
}

fn json(path: &Path) -> Result<serde_json::Value> {
	let message = || format!("{} · {}", tr!("snips.catalog"), path.display());
	require(
		path
			.extension()
			.is_some_and(|s| s.eq_ignore_ascii_case("json")),
		&message(),
	)?;
	let data = read(path, LIMIT)?.ok_or_else(message)?;
	serde_json::from_slice(data.strip_prefix(&[239, 187, 191]).unwrap_or(&data))
		.map_err(|_| message())
}

fn relative(path: &Path, name: &str) -> Result<PathBuf> {
	let p = Path::new(name);
	require(
		!name.is_empty()
			&& safe(name)
			&& p
				.components()
				.all(|c| matches!(c, Component::CurDir | Component::Normal(_))),
		LOCAL,
	)?;
	Ok(path.parent().ok_or(LOCAL)?.join(p))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
	op:    String,
	text:  String,
	enter: Option<bool>,
}

pub(crate) struct Candidate {
	pub entry:   Entry,
	pub detail:  String,
	pub allowed: bool,
}

// A broken project file cannot grant a binding. Once a session name is
// known, count it even if its root is missing or belongs to another project.
fn matches_root(file: &Path, value: &serde_json::Value, root: &str) -> bool {
	let Some(raw) = value["root"].as_str() else {
		return false;
	};
	let dir = if Path::new(raw).is_absolute() {
		PathBuf::from(raw)
	} else if let Ok(dir) = relative(file, raw) {
		dir
	} else {
		return false;
	};
	project(&dir).as_deref() == Ok(root)
}

/// Only JSON definitions are inspected. Never load, launch, or evaluate a
/// script. A session name alone does not establish a project binding.
pub(crate) fn legacy(path: &Path, root: &str) -> Result<Vec<Candidate>> {
	let raw = json(path)?;
	let mut sessions = BTreeSet::new();
	let mut ambiguous = BTreeSet::new();
	let (source, list) = if raw.is_array() {
		(path.to_owned(), raw)
	} else {
		if !root.is_empty()
			&& let Some(projects) = raw["projects"].as_array()
		{
			require(projects.len() <= 64, &tr!("snips.limit"))?;
			let mut seen = BTreeSet::new();
			for p in projects {
				let Some(file) = p.as_str().and_then(|s| relative(path, s).ok()) else {
					continue;
				};
				let Ok(p) = json(&file) else { continue };
				let Some(session) = p["session"].as_str() else {
					continue;
				};
				if !seen.insert(session.to_lowercase()) {
					ambiguous.insert(session.to_lowercase());
				} else if matches_root(&file, &p, root) {
					sessions.insert(session.to_string());
				}
			}
		}
		let file = relative(path, raw["snippets"].as_str().ok_or(tr!("snips.catalog"))?)?;
		let list = json(&file)?;
		(file, list)
	};
	let rows = list.as_array().ok_or(tr!("snips.catalog"))?;
	require((1..=32).contains(&rows.len()), &tr!("snips.limit"))?;
	let mut result = Vec::new();
	for row in rows {
		let name = row["name"].as_str().ok_or(tr!("snips.catalog"))?;
		require(label(name) && safe(name), &tr!("snips.catalog"))?;
		let (scope, allowed) = if let Some(session) = row.get("session") {
			let s = session
				.as_str()
				.filter(|s| label(s) && safe(s))
				.ok_or(LOCAL)?;
			(s.to_owned(), !root.is_empty() && sessions.contains(s))
		} else {
			(tr!("snips.global").into_owned(), root.is_empty())
		};
		let mut entry = Entry {
			name:      name.to_string(),
			group:     "Mint".into(),
			text:      row.to_string(),
			origin:    format!("{scope} · {}", source.display()),
			reference: true,
		};
		let mut detail = tr!("snips.readonly").into_owned();
		if row
			.as_object()
			.is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "name" | "steps")))
			&& let Some([step]) = row["steps"].as_array().map(Vec::as_slice)
			&& let Ok(send) = serde_json::from_value::<Send>(step.clone())
			&& send.op == "send"
			&& valid(&send.text)
			&& !send.text.contains("{{")
		{
			entry.text = send.text;
			entry.reference = false;
			detail = if send.enter.unwrap_or(false) {
				tr!("snips.send")
			} else {
				tr!("snips.fill")
			}
			.into_owned();
		}
		if entry.link_large_plan() {
			detail = tr!("snips.linked").into_owned();
		} else if plan::Plan::supported(&entry) {
			detail = tr!("snips.plan").into_owned();
		}
		if let Some(raw) = row["luau"].as_str() {
			// Report the exact reference without opening the program, following
			// junctions, or probing outside the chosen catalog's directory.
			let missing = relative(&source, raw).ok().is_none_or(|p| {
				!p.extension()
					.is_some_and(|ext| ext.eq_ignore_ascii_case("luau"))
					|| local(&p).is_err()
					|| !p.is_file()
			});
			if missing {
				detail = tr!("snips.missing").into_owned();
			}
		}
		let duplicate = row.get("session").is_some() && ambiguous.contains(&scope.to_lowercase());
		if duplicate {
			detail = tr!("snips.ambiguous").into_owned();
		} else if !allowed {
			detail = tr!("snips.scope").into_owned();
		}
		let allowed = if entry.check().is_err() {
			// Never render unbounded JSON or terminal control characters from a
			// catalog.
			entry.text.clear();
			entry.origin.clear();
			detail = tr!("snips.invalid").into_owned();
			false
		} else {
			allowed && !duplicate
		};
		result.push(Candidate { entry, detail, allowed });
	}
	Ok(result)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn row(name: &str, text: &str) -> Entry {
		Entry { name: name.into(), text: text.into(), ..Entry::default() }
	}

	#[test]
	fn drafts_survive_reload_without_replacing_a_named_command_or_another_scope() {
		let tmp = tempfile::tempdir().unwrap();
		let dir = tmp.path();
		let mut global = Library::default();
		let mut project = Library { root: project(dir).unwrap(), ..Library::default() };
		for (group, name, body) in [
			("Lab", "Status", "named"),
			("LAB", "", "original"),
			("Lab/Two", "", "nested"),
			("", "", "general"),
		] {
			let mut entry = row(name, body);
			entry.group = group.into();
			global.commit(dir, None, Some(entry)).unwrap();
		}
		let mut edit = row("", "changed");
		edit.group = "lab".into();
		assert_eq!(project.draft("Lab"), None);
		project.commit(dir, None, Some(edit.clone())).unwrap();
		assert!(global.commit(dir, None, Some(edit.clone())).is_err());
		let mut stale = global.clone();
		edit.text = "replacement".into();
		global
			.commit(dir, global.draft("lab"), Some(edit.clone()))
			.unwrap();
		assert!(stale.commit(dir, stale.draft("lab"), Some(edit)).is_err());
		let restored = Library::load(dir, String::new()).unwrap();
		assert_eq!(restored.rows[0].text, "named");
		for (group, body) in [("LaB", "replacement"), ("LAB/two", "nested"), ("", "general")] {
			assert_eq!(restored.rows[restored.draft(group).unwrap()].text, body);
		}
		assert_eq!(Library::load(dir, project.root).unwrap().rows[0].text, "changed");
	}

	#[test]
	fn templates_are_bounded_and_never_evaluated_twice() {
		let entry = row("a", "show {{v}} {{v}}");
		assert_eq!(entry.params().unwrap(), ["v"]);
		assert_eq!(
			entry.expand(&[("v".into(), "{{js:a}}".into())]).unwrap(),
			"show {{js:a}} {{js:a}}"
		);
		for arg in ["", "\r", "one\ntwo", "\x1b[31m", "a\u{202e}b", &"a".repeat(3000)] {
			assert!(entry.expand(&[("v".into(), arg.into())]).is_err());
		}
		for s in [
			"{{js:1}}",
			"{{delay:42}}",
			"{{invalid",
			"{{}}",
			"{{a}}{{b}}{{c}}{{d}}{{e}}{{f}}{{g}}{{h}}{{i}}",
		] {
			assert!(row("", s).params().is_err());
		}
	}

	#[test]
	fn file_arguments_are_literal_rechecked_and_not_read_as_text() {
		let tmp = tempfile::tempdir().unwrap();
		let path = tmp.path().join("binary test.dat");
		fs::write(&path, [0xff, 0x00, 0x1b]).unwrap();
		let entry = row("test", r#"load "{{file:data}}""#);
		let args = [("file:data".into(), path.to_str().unwrap().to_string())];
		assert_eq!(entry.expand(&args).unwrap(), format!(r#"load "{}""#, path.display()));
		fs::remove_file(&path).unwrap();
		assert!(entry.expand(&args).is_err());
		assert!(
			entry
				.expand(&[("file:data".into(), r"\\server\share\remote".into())])
				.is_err()
		);
	}

	#[test]
	fn corrupted_or_foreign_records_remain_untouched() {
		let tmp = tempfile::tempdir().unwrap();
		let dir = tmp.path();
		let mut db = Library::default();
		let path = db.path(dir);
		for content in
			["{", r#"{"root":"foreign","rows":[]}"#, r#"{"root":"","rows":[],"extra":true}"#]
		{
			fs::write(&path, content).unwrap();
			assert!(db.commit(dir, None, Some(row("added", "abc"))).is_err());
			assert_eq!(fs::read_to_string(&path).unwrap(), content);
		}
	}

	#[test]
	fn snapshots_drafts_conflicts_and_scopes() {
		let tmp = tempfile::tempdir().unwrap();
		let dir = tmp.path();
		let mut a = Library::load(dir, String::new()).unwrap();
		let mut stale = a.clone();
		let mut b = Library::load(dir, project(dir).unwrap()).unwrap();
		a.commit(dir, None, Some(row("status", "one"))).unwrap();
		b.commit(dir, None, Some(row("status", "two"))).unwrap();
		assert!(stale.commit(dir, None, Some(row("x", "y"))).is_err());
		assert!(a.commit(dir, None, Some(row("Status", "other"))).is_err());
		a.commit(dir, None, Some(row("", "draft"))).unwrap();
		let mut other = row("", "draft2");
		other.group = "two".into();
		a.commit(dir, None, Some(other)).unwrap();
		a.commit(dir, Some(0), None).unwrap();
		assert_eq!(Library::load(dir, String::new()).unwrap().rows.len(), 2);
		assert_eq!(Library::load(dir, b.root).unwrap().rows, [row("status", "two")]);
	}

	#[test]
	fn project_failures_and_ambiguous_sessions_are_local_to_their_rows() {
		let tmp = tempfile::tempdir().unwrap();
		let d = tmp.path();
		let m = d.join("manifest.json");
		fs::write(&m, r#"{"projects":["absent.json","a.json","b.json","duplicate.json","bad.json"],"snippets":"s.json"}"#).unwrap();
		fs::write(d.join("a.json"), r#"{"session":"A","root":"."}"#).unwrap();
		fs::write(d.join("b.json"), r#"{"session":"B","root":"."}"#).unwrap();
		fs::write(d.join("duplicate.json"), r#"{"session":"a","root":"missing"}"#).unwrap();
		fs::write(d.join("bad.json"), "{").unwrap();
		fs::write(d.join("s.json"),r#"[{"name":"demo","session":"A"},{"name":"demo","session":"B"},{"name":"demo","session":"absent"},{"name":"demo"}]"#).unwrap();
		let p = legacy(&m, &project(d).unwrap()).unwrap();
		assert_eq!(p.iter().map(|row| row.allowed).collect::<Vec<_>>(), [false, true, false, false]);
		assert_ne!(p[0].detail, p[2].detail);
		assert!(legacy(&m, "").unwrap()[3].allowed);
	}

	#[test]
	fn manifest_matches_directory_and_archives_untrusted_programs() {
		let tmp = tempfile::tempdir().unwrap();
		let d = tmp.path();
		let m = d.join("manifest.json");
		fs::write(&m, r#"{"projects":["p.json"],"snippets":"s.json"}"#).unwrap();
		fs::write(d.join("p.json"), r#"{"session":"demo","root":"."}"#).unwrap();
		fs::write(d.join("s.json"),r#"[{"name":"A","steps":[{"op":"send","text":"abc"}]},{"name":"A","session":"demo","luau":"missing.luau"},{"name":"B","steps":[{"op":"send","text":"a\nb"}]}]"#).unwrap();
		let g = legacy(&m, "").unwrap();
		assert!(g[0].allowed && !g[0].entry.reference && !g[1].allowed && g[2].entry.reference);
		let p = legacy(&m, &project(d).unwrap()).unwrap();
		assert!(!p[0].allowed && p[1].allowed && p[1].entry.expand(&[]).is_err());
		fs::write(d.join("missing.luau"), [0xff, 0xfe]).unwrap();
		let found = legacy(&m, &project(d).unwrap()).unwrap();
		assert_ne!(p[1].detail, found[1].detail);
		assert_eq!(p[1].entry, found[1].entry);
		assert!(!legacy(&d.join("s.json"), &project(d).unwrap()).unwrap()[1].allowed);
		fs::write(&m, r#"{"snippets":"../s.json"}"#).unwrap();
		assert!(legacy(&m, "").is_err());
	}
}
