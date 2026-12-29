//! A profile library of pointers to trusted tools. A saved entry grants no
//! permission to execute an action. Ordinary searches never traverse the files.
use std::collections::BTreeSet;

use serde_json::Value;
use stencil_i18n::tr;

use super::{
	projects::{self, Book, Identity, Project},
	*,
};

pub(crate) mod builder;

#[cfg(test)]
mod tests;

const CATALOG: &str = "tools-v1.json";
const MAX: usize = 128;
const JSON_LIMIT: usize = 64 * 1024;

fn invalid() -> String {
	tr!("mint_library.invalid").into_owned()
}

fn stale() -> String {
	tr!("mint_library.changed").into_owned()
}

fn printable(t: &str) -> bool {
	!t.chars().any(|c| {
		c.is_control()
			|| matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')
	})
}

fn short(t: &str) -> bool {
	printable(t) && !t.trim().is_empty() && t.chars().count() <= 256
}

fn filename(p: &Path, ext: &str) -> Result<(), String> {
	disk_letter(p)?;
	require(
		p.to_str().is_some_and(printable)
			&& p.extension().is_some_and(|s| s.eq_ignore_ascii_case(ext)),
		&invalid(),
	)
}

fn relative(root: &Path, name: &str) -> Result<PathBuf, String> {
	require(
		short(name)
			&& Path::new(name)
				.components()
				.all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
		&tr!("mint_library.relative"),
	)?;
	let file = root.join(name);
	disk_letter(&file)?;
	Ok(file)
}

fn bytes(file: &Path, max: usize) -> Result<Vec<u8>, String> {
	read(file, max)?.ok_or_else(|| tr!("mint_library.missing").into_owned())
}

fn json<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<T, String> {
	serde_json::from_slice(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw)).map_err(|_| invalid())
}

// A missing preference leaves a v1 tool alone. Explicit null and objects
// must fail here just as they do in the Surface host.
fn preference<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
	String::deserialize(de).map(Some)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Definition {
	pub version: u8,
	pub title:   String,
	#[serde(default, deserialize_with = "preference", skip_serializing_if = "Option::is_none")]
	pub layout:  Option<String>,
	#[serde(default, deserialize_with = "preference", skip_serializing_if = "Option::is_none")]
	pub density: Option<String>,
	pub fields:  Vec<Field>,
	pub actions: Vec<Spec>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Field {
	pub id:      String,
	pub label:   String,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub group:   String,
	pub choices: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Spec {
	pub label:   String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub command: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub python:  Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub luau:    Option<String>,
	pub args:    Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inspection {
	pub title:       String,
	pub actions:     Vec<(String, String)>,
	pub single_luau: bool,
	pub stamp:       String,
	pub form:        Option<Form>,
}

/// Only the display hints for review. Group labels remain plain data in the
/// definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Form {
	pub paired:  bool,
	pub compact: bool,
	pub groups:  usize,
}

/// Match ReviewedPanel.source_stamp. No shell, PATH lookup, Python or
/// project initialization is involved during a preview or catalog import.
pub(crate) fn inspect(file: &Path) -> Result<Inspection, String> {
	filename(file, "json")?;
	let raw = bytes(file, JSON_LIMIT)?;
	inspect_bytes(file, &raw)
}

/// The picker never enumerates the block directory. Each shortcut refers
/// to a single known action supplied with this build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Builtin {
	Report,
	FirmwareLuau,
	FirmwarePython,
	Range,
	Trend,
}

impl Builtin {
	fn files(self) -> (&'static str, &'static [u8], &'static [u8]) {
		macro_rules! files {
			($definition:literal, $script:literal) => {
				(
					$definition,
					include_bytes!(concat!("../../../../tools/mint/blocks/", $definition)),
					include_bytes!(concat!("../../../../tools/mint/blocks/", $script)),
				)
			};
		}
		match self {
			Self::Report => files!("report.json", "mint_report.py"),
			Self::FirmwareLuau => files!("detail-luau.json", "detail.luau"),
			Self::FirmwarePython => files!("detail-python.json", "detail.py"),
			Self::Range => files!("sandbox.json", "sandbox.luau"),
			Self::Trend => files!("interactive.json", "interactive.py"),
		}
	}

	pub(crate) fn name(self) -> &'static str {
		self.files().0
	}

	/// Check the definition before following any script paths. The normal
	/// stamp checks still apply at open time and on each run.
	pub(crate) fn inspect(self, file: &Path) -> Result<Inspection, String> {
		let (_, definition, script) = self.files();
		filename(file, "json")?;
		let mismatch = match self {
			Self::Report => tr!("mint_report.mismatch"),
			_ => tr!("mint_samples.mismatch"),
		};
		require(bytes(file, JSON_LIMIT)? == definition, &mismatch)?;
		let info = inspect_bytes(file, definition)?;
		let mut hash = Sha256::new();
		hash.update(Sha256::digest(definition));
		hash.update(Sha256::digest(script));
		require(info.stamp == stencil_encoding::hex::encode(&hash.finalize()), &mismatch)?;
		Ok(info)
	}
}

fn inspect_bytes(file: &Path, raw: &[u8]) -> Result<Inspection, String> {
	let def: Definition = json(raw)?;
	require(
		matches!(def.layout.as_deref(), None | Some("stack" | "pairs"))
			&& matches!(def.density.as_deref(), None | Some("regular" | "compact")),
		&tr!("mint_builder.layout_error"),
	)?;
	require(
		def.version == 1
			&& short(&def.title)
			&& def.fields.len() <= 6
			&& (1..=6).contains(&def.actions.len()),
		&invalid(),
	)?;
	let mut names = BTreeSet::new();
	for field in &def.fields {
		require(
			field.group.is_empty() || (short(&field.group) && field.group.chars().count() <= 48),
			&tr!("mint_builder.group_error"),
		)?;
		require(
			short(&field.label)
				&& short(&field.id)
				&& field.id.starts_with(|c: char| c.is_ascii_lowercase())
				&& field
					.id
					.bytes()
					.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
				&& names.insert(field.id.as_str())
				&& (1..=12).contains(&field.choices.len())
				&& field.choices.iter().all(|s| short(s))
				&& field.choices.iter().collect::<BTreeSet<_>>().len() == field.choices.len(),
			&tr!("mint_builder.field_error"),
		)?;
	}
	let mut hash = Sha256::new();
	hash.update(Sha256::digest(raw));
	let mut actions = Vec::new();
	// The run grant applies to the entire tool. Never expose another
	// action (including Python or a command) through a reviewed suggestion.
	let single_luau = matches!(&def.actions[..], [a] if a.luau.is_some());
	for action in def.actions {
		require(
			short(&action.label)
				&& action.args.len() <= 32
				&& action
					.args
					.iter()
					.all(|a| short(a) && a.strip_prefix("$form.").is_none_or(|id| names.contains(id))),
			&tr!("mint_builder.action_error"),
		)?;
		let command = match (action.command, action.python, action.luau) {
			(Some(name), None, None)
				if short(&name)
					&& name
						.chars()
						.all(|c| c.is_alphanumeric() || "._-".contains(c)) =>
			{
				name
			},
			(None, Some(path), None) => {
				let script = relative(file.parent().ok_or(LOCAL)?, &path)?;
				filename(&script, "py")?;
				require(script.extension().is_some_and(|s| s == "py"), &invalid())?;
				hash.update(Sha256::digest(bytes(&script, LIMIT)?));
				format!("Python   {path}")
			},
			(None, None, Some(path)) => {
				let script = relative(file.parent().ok_or(LOCAL)?, &path)?;
				filename(&script, "luau")?;
				require(script.extension().is_some_and(|s| s == "luau"), &invalid())?;
				let body = bytes(&script, JSON_LIMIT)?;
				require(std::str::from_utf8(&body).is_ok(), &invalid())?;
				hash.update(Sha256::digest(&body));
				format!("Luau   {path}")
			},
			_ => return Err(tr!("mint_builder.command_error").into_owned()),
		};
		let args = action
			.args
			.iter()
			.map(|a| serde_json::to_string(a).unwrap_or_default())
			.collect::<Vec<_>>();
		actions.push((
			action.label,
			format!("{command}   {}", args.join(" "))
				.trim_end()
				.to_string(),
		));
	}
	let groups = def
		.fields
		.chunk_by(|a, b| a.group == b.group)
		.filter(|fields| !fields[0].group.is_empty())
		.count();
	let form = (def.layout.is_some() || def.density.is_some() || groups > 0).then_some(Form {
		paired: def.layout.as_deref() == Some("pairs"),
		compact: def.density.as_deref() == Some("compact"),
		groups,
	});
	Ok(Inspection {
		title: def.title,
		single_luau,
		form,
		actions,
		stamp: stencil_encoding::hex::encode(&hash.finalize()),
	})
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
	id:   String,
	root: PathBuf,
}

impl From<&Project> for Scope {
	fn from(p: &Project) -> Self {
		Self { id: p.id.clone(), root: p.root.clone() }
	}
}

impl Scope {
	pub(crate) fn root(&self) -> &Path {
		&self.root
	}
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
	pub title: String,
	pub file:  PathBuf,
	pub group: String,
	pub scope: Option<Scope>,
	pub stamp: String,
}

impl Entry {
	/// An opaque suggestion, not an execution grant. Scope, local path,
	/// display identity, definition and script stamp all affect the digest.
	fn agent_id(&self) -> Option<String> {
		let mut hash = Sha256::new();
		hash.update(b"mint.tool.review.v1\0");
		hash.update(serde_json::to_vec(self).ok()?);
		Some(stencil_encoding::hex::encode(&hash.finalize()))
	}

	pub(crate) fn new(file: PathBuf, info: &Inspection, scope: Option<Scope>) -> Self {
		Self {
			file,
			title: info.title.trim().to_string(),
			group: String::new(),
			scope,
			stamp: info.stamp.clone(),
		}
	}

	fn same_file(&self, other: &Entry) -> bool {
		self.scope == other.scope
			&& self.file.to_string_lossy().to_lowercase()
				== other.file.to_string_lossy().to_lowercase()
	}

	fn collides(&self, other: &Entry) -> bool {
		self.scope == other.scope
			&& self.title.to_lowercase() == other.title.to_lowercase()
			&& self.group.to_lowercase() == other.group.to_lowercase()
	}

	fn validate(&self) -> Result<(), String> {
		filename(&self.file, "json")?;
		require(
			short(&self.title)
				&& self.title.trim() == self.title
				&& self.group.trim() == self.group
				&& (self.group.is_empty() || short(&self.group))
				&& self.stamp.len() == 64
				&& self.stamp.bytes().all(|c| c.is_ascii_hexdigit()),
			&invalid(),
		)?;
		if let Some(scope) = &self.scope {
			disk_letter(&scope.root)?;
			require(short(&scope.id) && scope.root.to_str().is_some_and(printable), &invalid())?;
		}
		Ok(())
	}
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalog {
	pub entries: Vec<Entry>,
}

impl Catalog {
	fn read_in(dir: &Path) -> Result<Self, String> {
		let Some(raw) = read(&dir.join(CATALOG), LIMIT)? else {
			return Ok(Self::default());
		};
		let library: Self = json(&raw)?;
		library.validate()?;
		Ok(library)
	}

	fn validate(&self) -> Result<(), String> {
		require(self.entries.len() <= MAX, &tr!("mint_library.full"))?;
		for (i, e) in self.entries.iter().enumerate() {
			e.validate()?;
			require(
				!self.entries[..i]
					.iter()
					.any(|old| old.same_file(e) || old.collides(e)),
				&tr!("mint_library.conflict"),
			)?;
		}
		Ok(())
	}

	fn replace_in(&self, dir: &Path, next: Self) -> Result<(), String> {
		next.validate()?;
		let lock = dir.join("tools.lock");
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
		guard.try_lock().map_err(|_| stale())?;
		require(Self::read_in(dir)? == *self, &stale())?;
		write(&dir.join(CATALOG), &serde_json::to_vec(&next).map_err(|_| invalid())?)
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Library {
	pub catalog: Catalog,
	pub current: Option<Scope>,
	pub project: String,
}

impl Library {
	pub(crate) fn reference(&self, entry: &Entry, review: &Inspection) -> Option<String> {
		if !review.single_luau
			|| entry.stamp != review.stamp
			|| entry.scope != self.current
			|| !self.catalog.entries.contains(entry)
		{
			return None;
		}
		Some(serde_json::json!({"v":1, "tool":entry.agent_id()?}).to_string())
	}

	/// Only inspect a matching local entry. The untrusted response supplies
	/// no path, action index, parameters, destination or permissions.
	pub(crate) fn suggested(&self, raw: &str) -> Option<&Entry> {
		#[derive(Deserialize)]
		#[serde(deny_unknown_fields)]
		struct Suggestion {
			v:    u8,
			tool: String,
		}
		let request: Suggestion = serde_json::from_str(raw).ok()?;
		if request.v != 1 || request.tool.len() != 64 {
			return None;
		}
		let mut matches = self.catalog.entries.iter().filter(|entry| {
			entry.scope == self.current && entry.agent_id().as_ref() == Some(&request.tool)
		});
		let entry = matches.next()?;
		matches.next().is_none().then_some(entry)
	}

	pub(crate) fn load(identity: Option<&Identity>) -> Result<Self, String> {
		let p = identity.map(Identity::resolve).transpose()?.flatten();
		Self::for_project(p.as_ref())
	}

	pub(crate) fn for_project(p: Option<&Project>) -> Result<Self, String> {
		Ok(Self {
			catalog: Catalog::read_in(&profile()?)?,
			current: p.map(Scope::from),
			project: p.map(|p| p.name.clone()).unwrap_or_default(),
		})
	}

	pub(crate) fn visible(&self, entry: &Entry) -> bool {
		entry.scope.is_none() || self.current == entry.scope
	}

	pub(crate) fn check(&self, identity: Option<&Identity>) -> Result<(), String> {
		require(Self::load(identity)? == *self, &stale())
	}

	pub(crate) fn edit(
		&self,
		identity: Option<&Identity>,
		original: Option<&Entry>,
		new: Option<Entry>,
	) -> Result<(), String> {
		self.check(identity)?;
		let mut next = self.catalog.clone();
		if let Some(old) = original {
			require(self.visible(old) && self.catalog.entries.contains(old), &stale())?;
			next.entries.retain(|e| e != old);
		}
		if let Some(entry) = new {
			require(self.visible(&entry) && inspect(&entry.file)?.stamp == entry.stamp, &stale())?;
			next.entries.push(entry);
		}
		self.catalog.replace_in(&profile()?, next)
	}
}

#[derive(Deserialize)]
struct Manifest {
	tools: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
	scope:   String,
	session: Option<String>,
	group:   String,
	file:    String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
	pub path:    String,
	pub project: Option<String>,
	pub entry:   Option<Entry>,
	pub issue:   String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Import {
	pub path: PathBuf,
	pub rows: Vec<Row>,
	digest:   [u8; 32],
}

fn project_scope<'a>(
	name: &str,
	sources: &[Project],
	book: &'a Book,
) -> Result<&'a Project, String> {
	let mut named = sources
		.iter()
		.filter(|p| p.legacy_session.as_deref() == Some(name));
	let p = named
		.next()
		.filter(|_| named.next().is_none())
		.ok_or_else(|| tr!("mint_library.needs_project"))?;
	let mut matching = book.projects.iter().filter(|existing| {
		existing.legacy_session == p.legacy_session
			&& existing.source == p.source
			&& existing.root == p.root
	});
	matching
		.next()
		.filter(|_| matching.next().is_none())
		.ok_or_else(|| tr!("mint_library.needs_project").into_owned())
}

impl Import {
	pub(crate) fn review(path: PathBuf, catalog: &Catalog) -> Result<Self, String> {
		filename(&path, "json")?;
		let raw = bytes(&path, 256 * 1024)?;
		let manifest: Manifest = json(&raw)?;
		require((1..=32).contains(&manifest.tools.len()), &invalid())?;
		let parent = path.parent().ok_or(LOCAL)?;
		let (projects, book) = if manifest.tools.iter().any(|r| r.get("session").is_some()) {
			let sources = projects::legacy::review(path.clone(), &Book::default())
				.ok()
				.into_iter()
				.flat_map(|r| r.rows)
				.filter_map(|r| r.project)
				.collect::<Vec<_>>();
			(sources, Book::load()?)
		} else {
			(vec![], Book::default())
		};
		let mut rows = Vec::new();
		let mut seen = catalog.entries.clone();
		for raw_row in manifest.tools {
			let path = raw_row
				.get("file")
				.and_then(Value::as_str)
				.filter(|s| short(s))
				.unwrap_or_default()
				.to_owned();
			let review = || -> Result<(Entry, Option<String>, String), String> {
				let item: Legacy = serde_json::from_value(raw_row).map_err(|_| invalid())?;
				require(short(&item.group), &invalid())?;
				let project = match (item.scope.as_str(), item.session) {
					("global", None) => None,
					("project", Some(name)) => Some(project_scope(&name, &projects, &book)?),
					_ => return Err(invalid()),
				};
				let file = relative(parent, &item.file)?;
				let info = inspect(&file)?;
				let mut e = Entry::new(file, &info, project.map(Scope::from));
				e.group = item.group.trim().to_string();
				require(!seen.iter().any(|s| s.same_file(&e)), &tr!("mint_library.registered"))?;
				let title = e.title.clone();
				let mut n = 1;
				while seen.iter().any(|s| s.collides(&e)) {
					n += 1;
					e.title = format!("{} ({n})", title.chars().take(248).collect::<String>())
				}
				e.validate()?;
				let label = if n > 1 {
					tr!("mint_library.copy").into_owned()
				} else {
					String::new()
				};
				let target = project.map(|p| match p.legacy_session.as_deref() {
					Some(alias) if alias != p.name => format!("{alias} → {}", p.name),
					_ => p.name.clone(),
				});
				Ok((e, target, label))
			};
			match review() {
				Ok((entry, project, issue)) => {
					seen.push(entry.clone());
					rows.push(Row { path, project, entry: Some(entry), issue })
				},
				Err(issue) => rows.push(Row { path, project: None, entry: None, issue }),
			}
		}
		Ok(Self { path, rows, digest: Sha256::digest(&raw).into() })
	}

	pub(crate) fn commit(
		&self,
		catalog: &Catalog,
		selected: &BTreeSet<usize>,
	) -> Result<usize, String> {
		require(
			!selected.is_empty() && Self::review(self.path.clone(), catalog)? == *self,
			&stale(),
		)?;
		let mut next = catalog.clone();
		for i in selected {
			let entry = self
				.rows
				.get(*i)
				.and_then(|r| r.entry.as_ref())
				.ok_or_else(stale)?;
			next.entries.push(entry.clone());
		}
		catalog.replace_in(&profile()?, next)?;
		Ok(selected.len())
	}
}
