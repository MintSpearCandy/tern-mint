//! A project keeps its original checkout. Each additional local checkout
//! owns a fresh tool scope and task list. Mappings are labels, never paths
//! used to open a file, resolve a credential, or construct a command.
use std::os::windows::io::AsRawHandle as _;

use windows_sys::Win32::Storage::FileSystem::{
	BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
};

use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MapNotes {
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) wsl:    String,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) remote: String,
}

// A host alias and an absolute POSIX path only. In particular do not
// accept connection URLs, embedded accounts or command-line options.
fn mapping(note: &str) -> bool {
	if note.is_empty() {
		return true;
	}
	let Some((alias, path)) = note.split_once(':') else {
		return false;
	};
	note.len() <= 512
		&& safe(note)
		&& alias.len() <= 80
		&& alias.starts_with(|c: char| c.is_ascii_alphanumeric())
		&& alias
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
		&& path.starts_with('/')
		&& !path.contains("//")
		&& path.trim() == path
		&& !path.contains(['@', ':', '?', '#', '\\', '='])
		&& path.split('/').all(|s| s != "." && s != "..")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Checkout {
	project:   String,
	// None records mappings and identity for the project's original root.
	// Another checkout has its own local definition, never an imported source.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	local:     Option<Project>,
	directory: Directory,
	notes:     MapNotes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Directory {
	volume:  u32,
	index:   u64,
	created: u64,
}

impl Directory {
	/// Local helper identity for a single reviewed build, never a path or an
	/// authorization.
	pub(super) fn build_stamp(self) -> String {
		format!("{:08x}{:016x}{:016x}", self.volume, self.index, self.created)
	}

	pub(super) fn capture(root: &Path) -> Result<Self, String> {
		check_root(root)?;
		let dir = File::options()
			.access_mode(0)
			.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
			.open(root)
			.map_err(|_| stale())?;
		let meta = dir.metadata().map_err(|_| stale())?;
		require(meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, LOCAL)?;
		let mut info = BY_HANDLE_FILE_INFORMATION::default();
		// SAFETY: dir stays open, and info is writable for the duration of the
		// call.
		let ok = unsafe { GetFileInformationByHandle(dir.as_raw_handle(), &raw mut info) };
		let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
		require(ok != 0 && index != 0, &stale())?;
		Ok(Self { volume: info.dwVolumeSerialNumber, index, created: meta.creation_time() })
	}
}

impl Checkout {
	fn id(&self) -> &str {
		self.local.as_ref().map_or(&self.project, |p| &p.id)
	}
}

impl Book {
	pub(crate) fn registered(&self, p: &Project) -> bool {
		self.record(&p.id).is_some()
	}

	fn record(&self, id: &str) -> Option<&Checkout> {
		self.checkouts.iter().find(|c| c.id() == id)
	}

	pub(crate) fn owner<'a>(&'a self, p: &'a Project) -> &'a Project {
		self
			.record(&p.id)
			.and_then(|c| self.projects.iter().find(|a| a.id == c.project))
			.unwrap_or(p)
	}

	pub(crate) fn notes(&self, p: &Project) -> MapNotes {
		self
			.record(&p.id)
			.map(|c| c.notes.clone())
			.unwrap_or_default()
	}

	pub(crate) fn copies<'a>(&'a self, base: &'a Project) -> impl Iterator<Item = &'a Project> {
		std::iter::once(base).chain(
			self
				.checkouts
				.iter()
				.filter(move |c| c.project == base.id)
				.filter_map(|c| c.local.as_ref()),
		)
	}

	pub(super) fn selection(&self, b: &Binding) -> Option<&Project> {
		let owner = self.projects.iter().find(|p| p.id == b.project)?;
		match &b.checkout {
			None => Some(owner),
			Some(id) => self
				.record(id)
				.filter(|c| c.project == owner.id)?
				.local
				.as_ref(),
		}
	}

	pub(super) fn validate_copies(&self) -> Result<(), String> {
		let mut ids: BTreeSet<_> = self.projects.iter().map(|p| &p.id).collect();
		let mut roots = BTreeSet::new();
		let mut names = BTreeSet::new();
		let mut primary = BTreeSet::new();
		let mut paths = BTreeSet::new();
		for c in &self.checkouts {
			let owner = self
				.projects
				.iter()
				.find(|p| p.id == c.project)
				.ok_or_else(err)?;
			require(
				c.directory.index != 0
					&& roots.insert((&c.project, c.directory.volume, c.directory.index)),
				&tr!("checkout.duplicate"),
			)?;
			for note in [&c.notes.wsl, &c.notes.remote] {
				require(mapping(note), &tr!("checkout.bad_notes"))?;
			}
			let local = c.local.as_ref().unwrap_or(owner);
			require(
				paths.insert((&c.project, local.root.to_string_lossy().to_lowercase())),
				&tr!("checkout.duplicate"),
			)?;
			if let Some(p) = &c.local {
				p.validate()?;
				require(
					p.id.len() == 32
						&& p.id.bytes().all(|b| b.is_ascii_hexdigit())
						&& ids.insert(&p.id)
						&& p.source.is_none()
						&& p.legacy_session.is_none()
						&& p.root != owner.root,
					&err(),
				)?;
				require(
					!["Original checkout", "主副本"]
						.iter()
						.any(|n| p.name.eq_ignore_ascii_case(n))
						&& names.insert((&c.project, p.name.to_lowercase())),
					&tr!("checkout.duplicate"),
				)?;
			} else {
				require(primary.insert(&c.project), &err())?;
			}
		}
		for c in &self.checkouts {
			require(primary.contains(&c.project), &err())?;
		}
		Ok(())
	}

	/// Check a snapshot on a worker immediately before opening its root.
	pub(crate) fn verify_root(&self, p: &Project) -> Result<(), String> {
		if let Some(c) = self.record(&p.id) {
			require(c.directory == Directory::capture(&p.root)?, &tr!("checkout.replaced"))
		} else {
			check_root(&p.root)
		}
	}

	pub(super) fn edit_copy(&mut self, p: &Project) -> Result<bool, String> {
		let Some(old) = self.record(&p.id).and_then(|c| c.local.as_ref()) else {
			return Ok(false);
		};
		require(old.root == p.root && old.name == p.name, &stale())?;
		self.verify_root(old)?;
		let entry = self
			.checkouts
			.iter_mut()
			.find(|c| c.id() == p.id)
			.ok_or_else(stale)?;
		entry.local = Some(p.clone());
		Ok(true)
	}

	pub(super) fn primary_change(&mut self, p: &Project, remove: bool) -> Result<(), String> {
		if remove {
			self.checkouts.retain(|c| c.project != p.id);
		} else if let Some(c) = self.record(&p.id) {
			let old = self
				.projects
				.iter()
				.find(|old| old.id == p.id)
				.ok_or_else(stale)?;
			require(old.root == p.root, &tr!("checkout.root_fixed"))?;
			require(c.directory == Directory::capture(&p.root)?, &tr!("checkout.replaced"))?;
		}
		Ok(())
	}

	pub(super) fn add_or_edit(
		&self,
		base: &Project,
		p: Project,
		notes: MapNotes,
	) -> Result<Self, String> {
		require(self.projects.contains(base), &stale())?;
		let mut next = self.clone();
		if self.record(&base.id).is_none() {
			next.checkouts.push(Checkout {
				project:   base.id.clone(),
				local:     None,
				directory: Directory::capture(&base.root)?,
				notes:     MapNotes::default(),
			});
		}
		if let Some(c) = next.checkouts.iter_mut().find(|c| c.id() == p.id) {
			require(c.project == base.id, &stale())?;
			let old = c.local.as_ref().unwrap_or(base);
			require(old.root == p.root && old.tasks == p.tasks, &stale())?;
			if c.local.is_some() {
				c.local = Some(p);
			}
			c.notes = notes;
		} else {
			require(p.tasks.is_empty() && self.copies(base).count() < 32, &tr!("projects.limit"))?;
			let directory = Directory::capture(&p.root)?;
			next.checkouts.push(Checkout {
				project: base.id.clone(),
				local: Some(p),
				directory,
				notes,
			});
		}
		next.validate()?;
		Ok(next)
	}

	pub(crate) fn register(
		&self,
		base: &Project,
		p: Project,
		notes: MapNotes,
	) -> Result<Self, String> {
		let next = self.add_or_edit(base, p, notes)?;
		next.save(self)?;
		Ok(next)
	}

	pub(crate) fn forget(&self, p: &Project) -> Result<Self, String> {
		require(self.record(&p.id).and_then(|c| c.local.as_ref()) == Some(p), &stale())?;
		let mut next = self.clone();
		next.bindings.retain(|b| b.checkout.as_ref() != Some(&p.id));
		next.checkouts.retain(|c| c.id() != p.id);
		next.save(self)?;
		Ok(next)
	}

	pub(super) fn binding(&self, p: &Project, to: &Identity) -> Result<Binding, String> {
		let owner = self.owner(p);
		require(
			self.projects.contains(owner) && self.copies(owner).any(|local| local == p) && !to.locked,
			&stale(),
		)?;
		self.verify_root(p)?;
		Ok(Binding {
			session:  to.id,
			key:      to.key.clone(),
			project:  owner.id.clone(),
			checkout: (p.id != owner.id).then(|| p.id.clone()),
		})
	}

	pub(super) fn reassign(&self, p: &Project, to: &Identity) -> Result<Self, String> {
		let mut next = self.clone();
		let b = next
			.bindings
			.iter_mut()
			.find(|b| b.session == to.id && b.key == to.key)
			.ok_or_else(stale)?;
		let replacement = self.binding(p, to)?;
		require(b.project == replacement.project, &stale())?;
		*b = replacement;
		Ok(next)
	}

	pub(crate) fn switch_copy(&self, p: &Project, to: &Identity) -> Result<Self, String> {
		let next = self.reassign(p, to)?;
		next.save(self)?;
		Ok(next)
	}
}
