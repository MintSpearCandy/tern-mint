//! Local, profile-scoped service definitions. Import copies one reviewed
//! definition. Neither listing nor restoring a pane can invoke a controller.
mod runtime;
#[cfg(test)]
mod tests;

use std::{
	env,
	fs::{self, File},
	path::{Path, PathBuf},
};

pub(crate) use runtime::{
	Action, Snapshot, State, control,
	input::{Input, InputState, submit},
	inspect, session_plan,
};
use serde::{Deserialize, Serialize};
use stencil_i18n::tr;

use super::{LIMIT, digest, local, plain, profile, read, write};

const MAX: usize = 128;
const FILE_LIMIT: usize = 128 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Spec {
	pub name:    String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub distro:  Option<String>,
	pub program: PathBuf,
	pub args:    Vec<String>,
	pub cwd:     PathBuf,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub port:    Option<u16>,
	pub log:     String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
	pub spec:   Spec,
	pub source: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
	pub path:   PathBuf,
	pub result: Result<Entry, String>,
	hash:       String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
	pub path: PathBuf,
	pub rows: Vec<Candidate>,
	hash:     String,
}

fn invalid() -> String {
	tr!("mint_services.invalid").into_owned()
}
fn stale() -> String {
	tr!("mint_services.stale").into_owned()
}
fn conflict() -> String {
	tr!("mint_services.conflict").into_owned()
}
fn io() -> String {
	tr!("mint_services.io").into_owned()
}

fn ident(name: &str) -> bool {
	name.len() <= 63
		&& name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
		&& name
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn safe_arg(word: &str) -> bool {
	let lower = word.to_ascii_lowercase();
	!word
		.chars()
		.any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
		&& ![
			"--password",
			"--token",
			"--secret",
			"--api-key",
			"authorization:",
			"password=",
			"access_token=",
		]
		.iter()
		.any(|flag| lower.contains(flag))
		&& !(word.contains("://") && word.contains('@'))
}

impl Spec {
	/// Use exactly the local-terminal validation and argv envelope. Neither
	/// Linux path is ever resolved against the Windows filesystem.
	fn wsl_task(&self) -> Result<super::projects::Task, String> {
		let distro = self.distro.as_ref().ok_or_else(invalid)?;
		if self.port.is_some() || !safe_arg(distro) {
			return Err(invalid());
		}
		let connection = super::Connection {
			kind: super::Kind::Wsl,
			distro: distro.clone(),
			host: self.program.to_str().ok_or_else(invalid)?.into(),
			cwd: self.cwd.to_str().ok_or_else(invalid)?.into(),
			args: self.args.clone(),
			..Default::default()
		};
		connection
			.terminal_task()
			.map_err(|_| tr!("mint_services.wsl_invalid").into_owned())
	}

	fn check(&self) -> Result<(), String> {
		if !ident(&self.name)
			|| !ident(&self.log)
			|| self.port == Some(0)
			|| self.args.len() > 128
			|| self.args.iter().map(String::len).sum::<usize>() > 8192
			|| [&self.program, &self.cwd]
				.iter()
				.any(|p| p.to_str().is_none_or(|s| s.len() > 2048 || !safe_arg(s)))
		{
			return Err(invalid());
		}
		if !self.args.iter().all(|s| safe_arg(s)) {
			return Err(tr!("mint_services.unsafe_args").into_owned());
		}
		if self.distro.is_some() {
			return self.wsl_task().map(|_| ());
		}
		if !self
			.program
			.extension()
			.is_some_and(|s| s.eq_ignore_ascii_case("exe"))
		{
			return Err(invalid());
		}
		super::disk_letter(&self.program)?;
		super::disk_letter(&self.cwd)?;
		Ok(())
	}

	fn resolve(mut self, base: Option<&Path>) -> Result<Self, String> {
		if self.distro.is_some() {
			self.check()?;
			return Ok(self);
		}
		// Keep legacy definitions readable (including an already running
		// worker's Stop). Do not treat wsl.exe as a Windows PID to manage
		// for a new launch, save or import.
		if self
			.program
			.file_name()
			.is_some_and(|name| name.eq_ignore_ascii_case("wsl.exe"))
		{
			return Err(tr!("mint_services.wsl_legacy").into_owned());
		}
		if self.cwd.is_relative()
			&& let Some(base) = base
		{
			self.cwd = base.join(&self.cwd);
		}
		if let Some(name) = self.program.to_str().filter(|s| {
			plain(s) && !s.contains(['\\', '/']) && s.to_ascii_lowercase().ends_with(".exe")
		}) {
			self.program = env::split_paths(&env::var_os("PATH").unwrap_or_default())
				.map(|dir| dir.join(name))
				.find(|p| local(p).is_ok() && p.is_file())
				.ok_or_else(|| tr!("mint_services.missing").into_owned())?;
		}
		self.check()?;
		local(&self.program)?;
		local(&self.cwd)?;
		if !self.program.is_file() || !self.cwd.is_dir() {
			return Err(tr!("mint_services.missing").into_owned());
		}
		Ok(self)
	}
}

fn root() -> Result<PathBuf, String> {
	Ok(profile()?.parent().ok_or_else(io)?.join("services"))
}

fn current(dir: &Path, name: &str) -> PathBuf {
	dir.join(format!("svc-{}", name.to_ascii_lowercase()))
		.join("current.json")
}

fn definition(dir: &Path, name: &str) -> PathBuf {
	dir.join("native")
		.join(format!("svc-{}.json", name.to_ascii_lowercase()))
}

// Keep foreground-only definitions separate so older Windows workers
// and older application builds never consume Linux paths.
fn catalogue(dir: &Path, wsl: bool) -> PathBuf {
	dir.join(if wsl {
		"wsl-v1.json"
	} else {
		"definitions-v1.json"
	})
}

fn library(dir: &Path) -> Result<Vec<Entry>, String> {
	let mut entries = Vec::new();
	for wsl in [false, true] {
		let Some(bytes) = read(&catalogue(dir, wsl), LIMIT)? else {
			continue;
		};
		let rows: Vec<Entry> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
		if rows
			.iter()
			.any(|e| e.spec.distro.is_some() != wsl || (wsl && e.source.is_some()))
		{
			return Err(invalid());
		}
		entries.extend(rows);
	}
	let mut seen = std::collections::BTreeSet::new();
	if entries.len() > MAX {
		return Err(invalid());
	}
	for e in &entries {
		e.spec.check()?;
		if !seen.insert(e.spec.name.to_ascii_lowercase()) {
			return Err(conflict());
		}
	}
	Ok(entries)
}

pub(crate) fn list() -> Result<Vec<Entry>, String> {
	library(&root()?)
}

fn lock(dir: &Path) -> Result<File, String> {
	let path = dir.join("library.lock");
	local(&path)?;
	fs::create_dir_all(dir).map_err(|_| io())?;
	let f = File::options()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(path)
		.map_err(|_| io())?;
	f.try_lock()
		.map_err(|_| tr!("mint_services.busy").into_owned())?;
	Ok(f)
}

fn check_available(dir: &Path, items: &[Entry], spec: &Spec) -> Result<(), String> {
	if items.len() >= MAX
		|| items
			.iter()
			.any(|e| e.spec.name.eq_ignore_ascii_case(&spec.name))
	{
		return Err(conflict());
	}
	let path = current(dir, &spec.name);
	if let Some(data) = read(&path, FILE_LIMIT)? {
		if spec.distro.is_some() {
			return Err(conflict());
		}
		let record = runtime::record(dir, &spec.name, &data)?;
		if !runtime::inactive(dir, &record)? {
			return Err(conflict());
		}
	}
	Ok(())
}

pub(crate) fn save(old: Option<Entry>, spec: Option<Spec>) -> Result<Vec<Entry>, String> {
	let dir = root()?;
	let _guard = lock(&dir)?;
	let entry = spec
		.map(|s| s.resolve(None))
		.transpose()?
		.map(|spec| Entry { spec, source: old.as_ref().and_then(|x| x.source.clone()) });
	update(&dir, old.as_ref(), entry)
}

fn update(dir: &Path, old: Option<&Entry>, new: Option<Entry>) -> Result<Vec<Entry>, String> {
	let wsl = old
		.or(new.as_ref())
		.ok_or_else(invalid)?
		.spec
		.distro
		.is_some();
	if let Some(item) = &new {
		item.spec.check()?;
		if item.spec.distro.is_some() != wsl || (wsl && item.source.is_some()) {
			return Err(invalid());
		}
	}
	let mut rows = library(dir)?;
	if let Some(old) = old {
		let i = rows.iter().position(|s| s == old).ok_or_else(stale)?;
		let state = runtime::snapshot(dir, old, false)?;
		if state.state == State::Stale {
			return Err(stale());
		}
		if new.is_none() && state.state == State::Running {
			return Err(tr!("mint_services.stop_first").into_owned());
		}
		if let Some(new) = new {
			if new.spec.name != old.spec.name || new.spec.distro != old.spec.distro {
				return Err(stale());
			}
			rows[i] = new;
		} else {
			rows.remove(i);
		}
	} else {
		let entry = new.ok_or_else(invalid)?;
		check_available(dir, &rows, &entry.spec)?;
		rows.push(entry);
	}
	let changed = rows
		.iter()
		.filter(|e| e.spec.distro.is_some() == wsl)
		.collect::<Vec<_>>();
	let data = serde_json::to_vec(&changed).map_err(|_| io())?;
	if data.len() > LIMIT {
		return Err(invalid());
	}
	write(&catalogue(dir, wsl), &data)?;
	Ok(rows)
}

fn bytes(path: &Path) -> Result<Vec<u8>, String> {
	if !path
		.extension()
		.is_some_and(|s| s.eq_ignore_ascii_case("json"))
	{
		return Err(invalid());
	}
	read(path, FILE_LIMIT)?.ok_or_else(|| tr!("mint_services.missing").into_owned())
}

fn json(data: &[u8]) -> &[u8] {
	data.strip_prefix(&[239, 187, 191]).unwrap_or(data)
}

fn preview_at(dir: &Path, path: PathBuf) -> Result<Preview, String> {
	let raw = bytes(&path)?;
	let value: serde_json::Value = serde_json::from_slice(json(&raw)).map_err(|_| invalid())?;
	let paths = if let Some(services) = value.get("services") {
		let references = services
			.as_array()
			.filter(|s| !s.is_empty() && s.len() <= 32)
			.ok_or_else(invalid)?;
		let base = path.parent().ok_or_else(invalid)?;
		references
			.iter()
			.map(|s| s.as_str().map(|s| base.join(s)).ok_or_else(invalid))
			.collect::<Result<Vec<_>, _>>()?
	} else {
		vec![path.clone()]
	};
	let items = library(dir)?;
	let mut rows = vec![];
	for source in paths {
		let mut hash = String::new();
		let result = (|| {
			let data = bytes(&source)?;
			hash = digest(&data);
			let spec: Spec = serde_json::from_slice(json(&data)).map_err(|_| invalid())?;
			if spec.distro.is_some() {
				return Err(invalid());
			}
			let spec = spec.resolve(source.parent())?;
			check_available(dir, &items, &spec)?;
			Ok(Entry { spec, source: Some(source.clone()) })
		})();
		rows.push(Candidate { path: source, result, hash });
	}
	// Never pick a winner by array order when two references claim a name.
	let mut names = std::collections::BTreeMap::new();
	for e in rows.iter().filter_map(|r| r.result.as_ref().ok()) {
		*names
			.entry(e.spec.name.to_ascii_lowercase())
			.or_insert(0usize) += 1;
	}
	for row in &mut rows {
		if let Ok(e) = &row.result
			&& names[&e.spec.name.to_ascii_lowercase()] > 1
		{
			row.result = Err(conflict());
		}
	}
	Ok(Preview { path, hash: digest(&raw), rows })
}

pub(crate) fn preview(path: PathBuf) -> Result<Preview, String> {
	preview_at(&root()?, path)
}

pub(crate) fn import(review: &Preview, index: usize) -> Result<Vec<Entry>, String> {
	let dir = root()?;
	let _guard = lock(&dir)?;
	import_at(&dir, review, index)
}

fn import_at(dir: &Path, review: &Preview, index: usize) -> Result<Vec<Entry>, String> {
	let fresh = preview_at(dir, review.path.clone())?;
	if fresh.hash != review.hash || fresh.rows.get(index) != review.rows.get(index) {
		return Err(stale());
	}
	let item = fresh
		.rows
		.into_iter()
		.nth(index)
		.ok_or_else(invalid)?
		.result?;
	update(dir, None, Some(item))
}
