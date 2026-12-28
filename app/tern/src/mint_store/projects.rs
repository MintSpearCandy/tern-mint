//! Project definitions and session ownership. Reading the catalog does not
//! visit any checkout, resolve programs, open terminals or run commands.
//! All filesystem work belongs on a worker; capturing session IDs is cheap.

use std::collections::BTreeSet;

use stencil_i18n::tr;

use super::*;
use crate::session::{
	Session,
	hosts::{LOCAL as HERE, host_of},
	webdata,
};

mod checkouts;
mod rollback;
pub(crate) mod sync;
pub(crate) use checkouts::MapNotes;
mod launch;
pub(crate) use launch::{Launch, TASK_PROGRAM};
pub(crate) mod legacy;

fn err() -> String {
	tr!("projects.invalid").into_owned()
}
pub(crate) fn stale() -> String {
	tr!("projects.changed").into_owned()
}

fn safe(text: &str) -> bool {
	!text
		.chars()
		.any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

fn label(text: &str) -> bool {
	!text.is_empty() && text.trim() == text && text.len() <= 160 && safe(text)
}

fn valid_path(path: &Path) -> Result<(), String> {
	disk_letter(path)?;
	require(path.to_str().is_some_and(safe), LOCAL)
}

pub(crate) fn check_root(path: &Path) -> Result<(), String> {
	valid_path(path)?;
	local(path)?;
	require(path.is_dir(), &tr!("projects.missing_root"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Task {
	pub(crate) name:    String,
	pub(crate) program: String,
	#[serde(default)]
	pub(crate) args:    Vec<String>,
}

impl Task {
	pub(crate) fn wsl(&self) -> bool {
		Path::new(&self.program)
			.file_name()
			.is_some_and(|p| p.eq_ignore_ascii_case("wsl.exe"))
	}

	pub(crate) fn validate(&self) -> Result<(), String> {
		require(label(&self.name), &tr!("projects.name_required"))?;
		let path = Path::new(&self.program);
		let simple = self
			.program
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
			&& plain(&self.program);
		require(
			(simple || valid_path(path).is_ok())
				&& path
					.extension()
					.is_some_and(|e| e.eq_ignore_ascii_case("exe")),
			&tr!("projects.exe"),
		)?;
		require(
			self.args.len() <= 256
				&& self.args.iter().all(|a| safe(a))
				&& self.args.iter().map(String::len).sum::<usize>() <= 24576,
			&tr!("projects.bad_args"),
		)?;
		if self.wsl() {
			let [flag, distro, rest @ ..] = self.args.as_slice() else {
				return Err(tr!("projects.wsl_format").into_owned());
			};
			let rest = match rest {
				[cd, path, tail @ ..] if cd == "--cd" && super::terminal::linux_path(path) => tail,
				_ => rest,
			};
			let [exec, bin, ..] = rest else {
				return Err(tr!("projects.wsl_format").into_owned());
			};
			require(
				matches!(flag.as_str(), "-d" | "--distribution")
					&& label(distro)
					&& !distro.starts_with('-')
					&& matches!(exec.as_str(), "-e" | "--exec")
					&& !bin.trim().is_empty()
					&& !bin.starts_with('-'),
				&tr!("projects.wsl_format"),
			)?;
		}
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Project {
	pub(crate) id:             String,
	pub(crate) name:           String,
	pub(crate) root:           PathBuf,
	pub(crate) source:         Option<PathBuf>,
	pub(crate) legacy_session: Option<String>,
	pub(crate) tasks:          Vec<Task>,
}

impl Project {
	pub(crate) fn create(root: PathBuf) -> Self {
		let name = root
			.file_name()
			.and_then(|s| s.to_str())
			.unwrap_or_default()
			.to_owned();
		Self {
			id: webdata::space_key(),
			name,
			root,
			source: None,
			legacy_session: None,
			tasks: vec![],
		}
	}

	fn validate(&self) -> Result<(), String> {
		require(
			label(&self.name)
				&& !["Mint-Kept", "Mint-Retained"]
					.iter()
					.any(|s| s.eq_ignore_ascii_case(&self.name)),
			&tr!("projects.name_required"),
		)?;
		valid_path(&self.root)?;
		if let Some(path) = &self.source {
			valid_path(path)?;
		}
		require(self.tasks.len() <= 32, &tr!("projects.limit"))?;
		let mut names = BTreeSet::new();
		for task in &self.tasks {
			task.validate()?;
			require(names.insert(task.name.to_lowercase()), &tr!("projects.duplicate_task"))?;
		}
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
	pub(crate) id:     u64,
	pub(crate) key:    String,
	pub(crate) name:   String,
	pub(crate) locked: bool,
}

impl Identity {
	pub(crate) fn capture(s: &Session) -> Option<Self> {
		Self::of(s, s.space)
	}

	fn of(s: &Session, id: u64) -> Option<Self> {
		let sp = s.space_of(id)?;
		if !s.window_key().is_empty() || host_of(id) != HERE || sp.key.is_empty() {
			return None;
		}
		Some(Self { id, key: sp.key.clone(), name: sp.name.clone(), locked: sp.locked })
	}

	pub(crate) fn all(s: &Session) -> Vec<Self> {
		s.spaces
			.iter()
			.filter_map(|sp| Self::of(s, sp.id))
			.collect()
	}

	pub(crate) fn matches(&self, s: &Session) -> bool {
		Self::of(s, self.id).as_ref() == Some(self)
	}

	/// Resolve a captured identity on a worker, then match it against
	/// the live session before applying the result.
	#[allow(dead_code)]
	pub(crate) fn resolve(&self) -> Result<Option<Project>, String> {
		let book = Book::load()?;
		let Some(p) = book.bound(self) else {
			return Ok(None);
		};
		// Additional checkouts have their own tool scope, even if removed
		// and later registered again at the same path.
		if book.registered(p) {
			book.verify_root(p)?;
		}
		Ok(Some(p.clone()))
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
	session:  u64,
	key:      String,
	project:  String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	checkout: Option<String>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Book {
	pub(crate) projects: Vec<Project>,
	bindings:            Vec<Binding>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	checkouts:           Vec<checkouts::Checkout>,
}

const CATALOG: &str = "mint-projects-v1.json";

fn path() -> Result<PathBuf, String> {
	let root = profile()?;
	Ok(root.parent().ok_or_else(err)?.join(CATALOG))
}

impl Book {
	pub(crate) fn load() -> Result<Self, String> {
		Self::read_at(&path()?)
	}

	fn read_at(file: &Path) -> Result<Self, String> {
		Self::parse(rollback::bytes(file)?.as_deref())
	}

	fn parse(raw: Option<&[u8]>) -> Result<Self, String> {
		let Some(bytes) = raw else {
			return Ok(Self::default());
		};
		let data: Self = serde_json::from_slice(bytes).map_err(|_| err())?;
		data.validate()?;
		Ok(data)
	}

	fn validate(&self) -> Result<(), String> {
		let mut ids = BTreeSet::new();
		let mut names = BTreeSet::new();
		for p in &self.projects {
			p.validate()?;
			require(
				p.id.len() == 32 && p.id.bytes().all(|b| b.is_ascii_hexdigit()) && ids.insert(&p.id),
				&err(),
			)?;
			require(names.insert(p.name.to_lowercase()), &tr!("projects.duplicate"))?;
		}
		self.validate_copies()?;
		let mut seen = BTreeSet::new();
		for b in &self.bindings {
			require(
				self.selection(b).is_some() && !b.key.is_empty() && seen.insert((b.session, &b.key)),
				&err(),
			)?;
		}
		Ok(())
	}

	pub(crate) fn bound(&self, session: &Identity) -> Option<&Project> {
		let binding = self
			.bindings
			.iter()
			.find(|b| b.session == session.id && b.key == session.key)?;
		self.selection(binding)
	}

	pub(crate) fn verify(&self) -> Result<(), String> {
		require(Self::load()? == *self, &stale())
	}

	fn save_at(&self, old: &Self, file: &Path) -> Result<(), String> {
		self.validate()?;
		let lock = file.with_extension("lock");
		local(&lock)?;
		let guard = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
			.open(lock)
			.map_err(|_| err())?;
		guard.try_lock().map_err(|_| stale())?;
		let previous = rollback::bytes(file)?;
		require(Self::parse(previous.as_deref())? == *old, &stale())?;
		let data = serde_json::to_vec(self).map_err(|_| err())?;
		require(data.len() <= LIMIT, &tr!("projects.limit"))?;
		if let Some(prev) = &previous {
			if old.checkouts.is_empty() && !self.checkouts.is_empty() {
				rollback::preserve(file, prev)?;
			}
			write(&file.with_extension("bak"), prev).map_err(|_| err())?;
		}
		// A manual edit during backup must not be silently overwritten.
		require(rollback::bytes(file)? == previous, &stale())?;
		write(file, &data).map_err(|_| err())
	}

	fn save(&self, old: &Self) -> Result<(), String> {
		self.save_at(old, &path()?)
	}

	pub(crate) fn change(&self, p: Project, remove: bool) -> Result<Self, String> {
		let mut next = self.clone();
		if !remove && next.edit_copy(&p)? {
			next.save(self)?;
			return Ok(next);
		}
		let previous = self.projects.iter().find(|old| old.id == p.id);
		next.primary_change(&p, remove)?;
		if remove {
			require(previous == Some(&p), &stale())?;
			next.projects.retain(|item| item.id != p.id);
		} else {
			p.validate()?;
			check_root(&p.root)?;
			if let Some(item) = next.projects.iter_mut().find(|item| item.id == p.id) {
				item.clone_from(&p);
			} else {
				next.projects.push(p.clone());
			}
		}
		// No existing session silently follows an edit to another checkout.
		if remove || previous.is_some_and(|old| old.root != p.root) {
			next.bindings.retain(|b| b.project != p.id);
		}
		next.save(self)?;
		Ok(next)
	}

	pub(crate) fn bind(&self, p: &Project, to: &Identity) -> Result<(), String> {
		require(self.bound(to).is_none(), &stale())?;
		let mut next = self.clone();
		next.bindings.push(self.binding(p, to)?);
		next.save(self)
	}
}

#[cfg(test)]
mod tests;
