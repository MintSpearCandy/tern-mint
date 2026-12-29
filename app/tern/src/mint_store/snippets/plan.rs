//! The input to the native dispatcher. No script is evaluated at import or
//! execution time. A deliberate preview compiles a pinned copy out of process.
use std::{
	collections::BTreeMap,
	os::windows::{io::AsRawHandle as _, process::CommandExt as _},
	process::{Command, Stdio},
};

use windows_sys::Win32::{
	Foundation::WAIT_OBJECT_0,
	System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Location {
	Step(usize),
	Line(usize),
}

impl Location {
	pub fn label(self) -> String {
		match self {
			Self::Step(n) => format!("{} {n}", tr!("snips.step")),
			Self::Line(n) => format!("{} {n}", tr!("snips.line")),
		}
	}
}

#[derive(Debug)]
pub(crate) struct Issue {
	pub location: Option<Location>,
	reason:       String,
}

type Checked<T> = std::result::Result<T, Issue>;

impl Issue {
	fn step(index: usize, reason: impl Into<String>) -> Self {
		Self { location: Some(Location::Step(index + 1)), reason: reason.into() }
	}
}

impl From<String> for Issue {
	fn from(reason: String) -> Self {
		Self { location: None, reason }
	}
}

impl From<&str> for Issue {
	fn from(reason: &str) -> Self {
		reason.to_owned().into()
	}
}

impl From<Issue> for String {
	fn from(error: Issue) -> Self {
		match error.location {
			Some(place) => format!("{} · {}", place.label(), error.reason),
			None => error.reason,
		}
	}
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
	name:     String,
	session:  Option<String>,
	#[serde(default)]
	snippets: BTreeMap<String, String>,
	steps:    Option<Vec<Op>>,
	luau:     Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Op {
	Send {
		text:  String,
		#[serde(default)]
		enter: bool,
	},
	Snippet {
		name:  String,
		#[serde(default)]
		enter: bool,
	},
	Wait {
		ms: u32,
	},
	Capture {},
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Action {
	Input(String, bool),
	Wait(u32),
	Capture,
}

#[derive(Clone)]
pub(crate) struct Plan {
	pub steps:   Vec<Action>,
	pub session: Option<String>,
	pub plain:   bool,
	pins:        Vec<(PathBuf, String)>,
}

fn checked(text: &str) -> bool {
	valid(text) && text.len() <= 1024
}

fn source(path: &Path, limit: usize) -> Result<Vec<u8>> {
	read(path, limit)?.ok_or_else(|| format!("{} · {}", tr!("snips.missing"), path.display()))
}

const MAX_DEFINITION: usize = 128 * 1024;

// Keep v1 libraries readable by earlier clients. This is neither JSON nor
// editable text. Old clients treat the reference as an unsupported plan.
impl Entry {
	pub(crate) fn linked(&self) -> bool {
		self.reference
			&& self
				.text
				.strip_prefix("SHA256 ")
				.is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
	}

	pub(super) fn link_large_plan(&mut self) -> bool {
		if self.reference && self.text.len() > 4096 && parse(self, &self.text).is_ok() {
			self.text = format!("SHA256 {}", digest(self.text.as_bytes()));
			return true;
		}
		false
	}
}

fn parse(entry: &Entry, text: &str) -> Result<Definition> {
	let reject = tr!("snips.unsupported");
	require(entry.reference && text.len() <= MAX_DEFINITION && safe(text), &reject)?;
	let def: Definition = serde_json::from_str(text).map_err(|_| reject.as_ref())?;
	require(
		def.name == entry.name
			&& def.steps.is_some() != def.luau.is_some()
			&& def.session.as_ref().is_none_or(|s| label(s) && safe(s))
			&& def.snippets.len() <= 64
			&& def.snippets.iter().all(|(k, v)| checked(k) && checked(v)),
		&reject,
	)?;
	Ok(def)
}

/// Only called by the explicit preview worker, never while listing entries.
fn linked_definition(entry: &Entry, pins: &mut Vec<(PathBuf, String)>) -> Result<Definition> {
	let changed = tr!("snips.changed");
	let (_, list) = entry.origin.split_once(" · ").ok_or(changed.as_ref())?;
	let list = Path::new(list);
	require(
		list
			.extension()
			.is_some_and(|s| s.eq_ignore_ascii_case("json")),
		&changed,
	)?;
	let bytes = source(list, LIMIT)?;
	let rows: Vec<serde_json::Value> =
		serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
			.map_err(|_| changed.as_ref())?;
	require(rows.len() <= 32, &changed)?;
	let mut matches = rows.iter().map(|row| row.to_string()).filter(|text| {
		if let Some(hash) = entry.text.strip_prefix("SHA256 ") {
			digest(text.as_bytes()) == hash
		} else {
			*text == entry.text
		}
	});
	let text = matches.next().ok_or(changed.as_ref())?;
	require(matches.next().is_none(), &changed)?;
	pins.push((list.to_owned(), digest(&bytes)));
	parse(entry, &text)
}

impl Plan {
	pub fn supported(entry: &Entry) -> bool {
		entry.linked() || parse(entry, &entry.text).is_ok()
	}

	/// Give a location for an unsupported operation when the user inspects
	/// an inert definition. Do not resolve a script or accept a partial plan.
	pub fn invalid_step(entry: &Entry) -> Option<Location> {
		let raw: serde_json::Value = serde_json::from_str(&entry.text).ok()?;
		raw.get("steps")?
			.as_array()?
			.iter()
			.position(|step| serde_json::from_value::<Op>(step.clone()).is_err())
			.map(|index| Location::Step(index + 1))
	}

	pub fn text(entry: &Entry, enter: bool) -> Result<Self> {
		require(!entry.reference, &tr!("snips.readonly"))?;
		Ok(Self {
			steps:   vec![Action::Input(entry.text.clone(), enter)],
			session: None,
			plain:   true,
			pins:    vec![],
		})
	}

	/// An SSH profile has no project or script authorization. Decode only a
	/// self-contained definition. Never resolve file references or run Luau.
	pub(crate) fn login(entry: &Entry) -> Result<Self> {
		let invalid = tr!("mint_login.unsupported");
		require(!entry.name.is_empty(), &invalid)?;
		if !entry.reference {
			return Self::text(entry, true);
		}
		let mut def = parse(entry, &entry.text).map_err(|_| invalid.to_string())?;
		require(def.session.is_none() && def.luau.is_none(), &invalid)?;
		let ops = def.steps.take().ok_or(invalid.as_ref())?;
		require(
			ops.iter()
				.all(|op| matches!(op, Op::Send { enter: true, .. } | Op::Snippet { enter: true, .. })),
			&invalid,
		)?;
		Ok(Self::from_ops(ops, def.snippets, None, vec![])?)
	}

	pub(super) fn suggested(entry: &Entry) -> Result<Self> {
		// Parsing a suggestion must never touch a path or invoke a compiler.
		// Accept only definitions already present in full in this library.
		let invalid = tr!("step_ref.invalid");
		require(!entry.name.is_empty() && entry.text.len() <= 4096, &invalid)?;
		let mut def = parse(entry, &entry.text).map_err(|_| invalid.to_string())?;
		require(def.session.is_none() && def.luau.is_none(), &invalid)?;
		let ops = def.steps.take().ok_or(invalid.as_ref())?;
		require(!ops.iter().any(|op| matches!(op, Op::Capture {})), &invalid)?;
		let plan =
			Self::from_ops(ops, def.snippets, None, vec![]).map_err(|_| invalid.to_string())?;
		Ok(plan)
	}

	pub fn prepare(entry: &Entry) -> Checked<Self> {
		let mut pins = vec![];
		let def = if entry.linked() {
			linked_definition(entry, &mut pins)?
		} else {
			let def = parse(entry, &entry.text)?;
			if def.luau.is_some() {
				linked_definition(entry, &mut pins)?
			} else {
				def
			}
		};
		let ops = match (def.steps, def.luau) {
			(Some(steps), None) => steps,
			(None, Some(raw)) => {
				let (list, _) = pins.first().ok_or(LOCAL)?;
				let path = relative(list, &raw)?;
				require(
					path
						.extension()
						.is_some_and(|s| s.eq_ignore_ascii_case("luau")),
					LOCAL,
				)?;
				let data = source(&path, 65536)?;
				pins.push((path, digest(&data)));
				compile(&data)?
			},
			_ => return Err(tr!("snips.unsupported").into_owned().into()),
		};
		Self::from_ops(ops, def.snippets, def.session, pins)
	}

	fn from_ops(
		ops: Vec<Op>,
		snippets: BTreeMap<String, String>,
		session: Option<String>,
		pins: Vec<(PathBuf, String)>,
	) -> Checked<Self> {
		let invalid = tr!("snips.unsupported");
		if ops.len() > 32 {
			return Err(Issue::step(32, tr!("snips.step_limit")));
		}
		require(!ops.is_empty(), &invalid)?;
		let mut steps = Vec::new();
		let mut wait_ms = 0;
		for (index, op) in ops.into_iter().enumerate() {
			let (text, enter) = match op {
				Op::Wait { ms } => {
					// One wait per step, regardless of how many targets are
					// selected.
					if !(1..=30_000).contains(&ms) {
						return Err(Issue::step(index, tr!("snips.wait_limit")));
					}
					wait_ms += ms;
					if wait_ms > 60_000 {
						return Err(Issue::step(index, tr!("snips.wait_limit")));
					}
					steps.push(Action::Wait(ms));
					continue;
				},
				Op::Capture {} => {
					steps.push(Action::Capture);
					continue;
				},
				Op::Send { text, enter } => (text, enter),
				Op::Snippet { name, enter } => (
					snippets
						.get(&name)
						.ok_or_else(|| Issue::step(index, tr!("snips.unknown_snippet")))?
						.clone(),
					enter,
				),
			};
			if !checked(&text) {
				return Err(Issue::step(index, invalid));
			}
			steps.push(Action::Input(text, enter));
		}
		if steps.iter().all(|s| matches!(s, Action::Wait(_))) {
			return Err(Issue::step(0, tr!("snips.only_wait")));
		}
		Ok(Self { steps, session, plain: false, pins })
	}

	pub fn script(&self) -> Option<&Path> {
		self.pins.last().map(|(path, _)| path.as_path())
	}

	pub fn current(&self) -> Result<()> {
		for (path, expected) in &self.pins {
			require(digest(&source(path, LIMIT)?) == *expected, &tr!("snips.changed"))?;
		}
		Ok(())
	}

	pub fn keys(&self) -> Checked<Vec<String>> {
		let mut names = Vec::new();
		for (index, step) in self.steps.iter().enumerate() {
			if let Action::Input(text, _) = step {
				for name in (Entry { text: text.clone(), ..Entry::default() })
					.params()
					.map_err(|e| Issue::step(index, e))?
				{
					if !names.contains(&name) {
						names.push(name);
						if names.len() > 8 {
							return Err(Issue::step(index, tr!("snips.syntax")));
						}
					}
				}
			}
		}
		Ok(names)
	}

	pub fn expand(&self, args: &[(String, String)]) -> Checked<Vec<Action>> {
		let mut steps = self.steps.clone();
		for (index, step) in steps.iter_mut().enumerate() {
			if let Action::Input(text, _) = step {
				*text = Entry { text: text.clone(), ..Entry::default() }
					.expand(args)
					.map_err(|e| Issue::step(index, e))?;
				if !checked(text) {
					return Err(Issue::step(index, tr!("snips.unsupported")));
				}
			}
		}
		Ok(steps)
	}
}

fn compile(data: &[u8]) -> Checked<Vec<Op>> {
	let err = tr!("snips.compile");
	let exe = bundled(&env::current_exe().map_err(|_| IO)?, "luau", "mint-luau.exe")?;
	let dir = profile()?;
	local(&dir)?;
	let mut file = NamedTempFile::new_in(&dir).map_err(|_| IO)?;
	file.write_all(data).map_err(|_| IO)?;
	let mut output = NamedTempFile::new_in(&dir).map_err(|_| IO)?;
	let mut child = Command::new(&exe)
		.current_dir(exe.parent().ok_or(LOCAL)?)
		.creation_flags(CREATE_NO_WINDOW)
		.env("TERN_MINT_LUAU_LINE", "1")
		.arg(file.path())
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.stdout(output.as_file().try_clone().map_err(|_| IO)?)
		.spawn()
		.map_err(|_| err.as_ref())?;
	// SAFETY: child owns a valid Windows process handle until it is reaped.
	if unsafe { WaitForSingleObject(child.as_raw_handle(), 8000) } != WAIT_OBJECT_0 {
		let _ = child.kill();
		let _ = child.wait();
		return Err(err.into_owned().into());
	}
	let success = child.wait().is_ok_and(|s| s.success());
	use std::io::Seek as _;
	output.rewind().map_err(|_| IO)?;
	if !success {
		let mut line = String::new();
		let _ = output.take(16).read_to_string(&mut line);
		let location = line
			.trim()
			.parse::<usize>()
			.ok()
			.filter(|n| (1..=data.split(|b| *b == b'\n').count()).contains(n))
			.map(Location::Line);
		return Err(Issue { location, reason: err.into_owned() });
	}
	let mut bytes = Vec::new();
	output
		.take(256 * 1024)
		.read_to_end(&mut bytes)
		.map_err(|_| IO)?;
	serde_json::from_slice(&bytes).map_err(|_| err.into_owned().into())
}

#[cfg(test)]
mod tests {
	use super::*;
	fn imported(json: &str) -> Entry {
		Entry { name: "test".into(), text: json.into(), reference: true, ..Entry::default() }
	}
	#[test]
	fn ordered_literal_steps_and_arguments() {
		let p=Plan::prepare(&imported(r#"{"name":"test","snippets":{"x":"echo {{name}}"},"steps":[{"op":"snippet","name":"x","enter":true},{"op":"send","text":"{{name}}"},{"op":"capture"}]}"#)).unwrap();
		assert_eq!(p.keys().unwrap(), ["name"]);
		assert_eq!(p.expand(&[("name".into(), "WORLD".into())]).unwrap(), [
			Action::Input("echo WORLD".into(), true),
			Action::Input("WORLD".into(), false),
			Action::Capture
		]);
		assert!(p.expand(&[("name".into(), "a\rb".into())]).is_err());
	}

	#[test]
	fn only_explicit_bounded_waits_are_accepted() {
		let make = |ops: &str| imported(&format!(r#"{{"name":"test","steps":[{ops}]}}"#));
		let e = make(r#"{"op":"send","text":"hi"},{"op":"wait","ms":225},{"op":"capture"}"#);
		assert_eq!(Plan::prepare(&e).unwrap().expand(&[]).unwrap(), [
			Action::Input("hi".into(), false),
			Action::Wait(225),
			Action::Capture
		]);
		for ops in [
			r#"{"op":"wait","ms":200}"#,
			r#"{"op":"capture"},{"op":"wait","ms":0}"#,
			r#"{"op":"wait","ms":30001},{"op":"capture"}"#,
			r#"{"op":"wait","ms":30000},{"op":"wait","ms":30000},{"op":"wait","ms":1},{"op":"capture"}"#,
			r#"{"op":"wait","ms":20,"text":"more"},{"op":"capture"}"#,
		] {
			assert!(Plan::prepare(&make(ops)).is_err());
		}
	}

	#[test]
	fn step_errors_keep_the_original_index_and_never_embed_text() {
		let bad = imported(r#"{"name":"test","steps":[{"op":"capture"},{"op":"unknown"}]}"#);
		assert!(!Plan::supported(&bad));
		assert_eq!(Plan::invalid_step(&bad), Some(Location::Step(2)));
		for bad in [
			r#"{"op":"wait","ms":0}"#,
			r#"{"op":"snippet","name":"sensitive"}"#,
			r#"{"op":"send","text":"bad\nsensitive"}"#,
		] {
			let raw = format!(r#"{{"name":"test","steps":[{{"op":"capture"}},{bad}]}}"#);
			let issue = Plan::prepare(&imported(&raw)).err().unwrap();
			assert_eq!(issue.location, Some(Location::Step(2)));
			assert!(!String::from(issue).contains("sensitive"));
		}
		let plan = Plan::prepare(&imported(
			r#"{"name":"test","steps":[{"op":"capture"},{"op":"send","text":"{{missing}}"}]}"#,
		))
		.unwrap();
		let missing = plan.expand(&[]).unwrap_err();
		assert_eq!(missing.location, Some(Location::Step(2)));
	}

	#[test]
	fn large_plans_stay_inert_and_pin_the_unique_source() {
		let tmp = tempfile::tempdir().unwrap();
		let list = tmp.path().join("list.json");
		let send = serde_json::json!({"op":"send","text":"a".repeat(900)});
		let row = serde_json::json!({"name":"large","steps":vec![send; 6]});
		let original = format!("[{row}]");
		fs::write(&list, &original).unwrap();
		let candidate = legacy(&list, "").unwrap().pop().unwrap();
		let entry = candidate.entry;
		assert!(candidate.allowed && entry.linked() && entry.text.len() < 4096);
		assert!(entry.expand(&[]).is_err());
		assert!(Plan::text(&entry, true).is_err());
		assert!(serde_json::from_str::<Definition>(&entry.text).is_err());
		let plan = Plan::prepare(&entry).unwrap();
		assert_eq!(plan.steps.len(), 6);
		plan.current().unwrap();
		fs::write(&list, format!("[{row},{row}]")).unwrap();
		assert!(plan.current().is_err());
		assert!(Plan::prepare(&entry).is_err());
		fs::write(&list, original.replace("aaaa", "bbbb")).unwrap();
		assert!(Plan::prepare(&entry).is_err());
		fs::remove_file(&list).unwrap();
		assert!(Plan::supported(&entry));
		assert!(Plan::prepare(&entry).is_err());
	}

	#[test]
	fn rejects_unknown_or_ambiguous_definitions() {
		for field in [
			r#""python":"x.py""#,
			r#""steps":[],"luau":"x.luau""#,
			r#""steps":[{"op":"exec"}]"#,
			r#""steps":[{"op":"capture","text":"oops"}]"#,
			r#""steps":[{"op":"send","text":"a\nb"}]"#,
			r#""steps":[{"op":"snippet","name":"missing"}]"#,
		] {
			assert!(Plan::prepare(&imported(&format!(r#"{{"name":"test",{field}}}"#))).is_err());
		}
	}
}
