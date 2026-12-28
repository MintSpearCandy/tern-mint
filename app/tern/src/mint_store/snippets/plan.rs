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
	Capture {},
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Action {
	Input(String, bool),
	Capture,
}

#[derive(Clone)]
pub(crate) struct Plan {
	pub steps:   Vec<Action>,
	pub session: Option<String>,
	pins:        Vec<(PathBuf, String)>,
}

fn checked(text: &str) -> bool {
	valid(text) && text.len() <= 1024
}

fn source(path: &Path, limit: usize) -> Result<Vec<u8>> {
	read(path, limit)?.ok_or_else(|| format!("{} · {}", tr!("snips.missing"), path.display()))
}

fn parse(entry: &Entry) -> Result<Definition> {
	let reject = tr!("snips.unsupported");
	require(entry.reference, &reject)?;
	let def: Definition = serde_json::from_str(&entry.text).map_err(|_| reject.as_ref())?;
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

impl Plan {
	pub fn supported(entry: &Entry) -> bool {
		parse(entry).is_ok()
	}

	pub fn text(entry: &Entry, enter: bool) -> Self {
		Self {
			steps:   vec![Action::Input(entry.text.clone(), enter)],
			session: None,
			pins:    vec![],
		}
	}

	pub fn prepare(entry: &Entry) -> Result<Self> {
		let def = parse(entry)?;
		let mut pins = vec![];
		let ops = match (def.steps, def.luau) {
			(Some(steps), None) => steps,
			(None, Some(raw)) => {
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
				require(rows.iter().filter(|v| v.to_string() == entry.text).count() == 1, &changed)?;
				pins.push((list.to_owned(), digest(&bytes)));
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
			_ => return Err(tr!("snips.unsupported").into_owned()),
		};
		let invalid = tr!("snips.unsupported");
		require((1..=32).contains(&ops.len()), &invalid)?;
		let mut steps = Vec::new();
		for op in ops {
			let (text, enter) = match op {
				Op::Capture {} => {
					steps.push(Action::Capture);
					continue;
				},
				Op::Send { text, enter } => (text, enter),
				Op::Snippet { name, enter } => {
					(def.snippets.get(&name).ok_or(invalid.as_ref())?.clone(), enter)
				},
			};
			require(checked(&text), &invalid)?;
			steps.push(Action::Input(text, enter));
		}
		Ok(Self { steps, session: def.session, pins })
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

	pub fn keys(&self) -> Result<Vec<String>> {
		let mut names = Vec::new();
		for step in &self.steps {
			if let Action::Input(text, _) = step {
				for name in (Entry { text: text.clone(), ..Entry::default() }).params()? {
					if !names.contains(&name) {
						names.push(name);
					}
				}
			}
		}
		require(names.len() <= 8, &tr!("snips.syntax"))?;
		Ok(names)
	}

	pub fn expand(&self, args: &[(String, String)]) -> Result<Vec<Action>> {
		let mut steps = self.steps.clone();
		for step in &mut steps {
			if let Action::Input(text, _) = step {
				*text = Entry { text: text.clone(), ..Entry::default() }.expand(args)?;
				require(checked(text), &tr!("snips.unsupported"))?;
			}
		}
		Ok(steps)
	}
}

fn compile(data: &[u8]) -> Result<Vec<Op>> {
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
		return Err(err.into_owned());
	}
	require(child.wait().is_ok_and(|s| s.success()), &err)?;
	use std::io::Seek as _;
	output.rewind().map_err(|_| IO)?;
	let mut bytes = Vec::new();
	output
		.take(256 * 1024)
		.read_to_end(&mut bytes)
		.map_err(|_| IO)?;
	serde_json::from_slice(&bytes).map_err(|_| err.into_owned())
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
