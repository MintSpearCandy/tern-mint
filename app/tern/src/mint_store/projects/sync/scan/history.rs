//! An explicitly selected linear ancestor is the only alternative baseline.
//! Walk from the reviewed HEAD, never from user-supplied revisions. Transfer
//! endpoint file bytes only, not commit objects, messages or intermediate
//! blobs.
use gix::{ObjectId, objs::Kind};

use super::*;

pub(crate) type Ranges = BTreeMap<usize, Arc<Delta>>;
type Files = BTreeMap<String, (u16, ObjectId)>;
type Bodies = BTreeMap<String, Vec<u8>>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Delta {
	pub(crate) base: String,
	pub(crate) head: String,
	pub(crate) commits: usize,
	pub(crate) files: Vec<Change>,
	pub(in crate::mint_store::projects::sync) promisor: bool,
}

fn refuse() -> String {
	tr!("mint_sync.range_blocked").into_owned()
}

struct Reader {
	repo:   gix::Repository,
	root:   PathBuf,
	head:   ObjectId,
	budget: Budget,
}

pub(super) fn ordinary(repo: &gix::Repository, budget: &mut Budget) -> Result<(), String> {
	let git = repo.git_dir();
	for name in [
		"refs/replace",
		"info/grafts",
		"MERGE_HEAD",
		"CHERRY_PICK_HEAD",
		"REVERT_HEAD",
		"rebase-apply",
		"rebase-merge",
		"sequencer",
	] {
		require(!exists(&git.join(name))?, &refuse())?;
	}
	let packed = git.join("packed-refs");
	if exists(&packed)? {
		let refs = budget.read(&packed, 8 * LIMIT)?;
		require(
			!refs
				.windows(b" refs/replace/".len())
				.any(|w| w == b" refs/replace/"),
			&refuse(),
		)?;
	}

	Ok(())
}

impl Reader {
	fn new(p: &Preview, seq: usize) -> Result<Self, String> {
		let selected = p.repos.get(seq).ok_or_else(stale)?;
		let root = if selected.path == "." {
			p.project.root.clone()
		} else {
			p.project.root.join(&selected.path)
		};
		require(Directory::capture(&p.project.root)? == p.source, &stale())?;
		local(&root)?;
		let mut budget = Budget::default();
		let (repo, _) = open(&root, &mut budget, false)?;
		ordinary(&repo, &mut budget)?;
		let head = repo.head_id().map_err(|_| refuse())?.detach();
		require(
			selected.head.as_deref() == Some(head.to_string().as_str()),
			&tr!("mint_sync.drift"),
		)?;
		Ok(Self { repo, head, root, budget })
	}

	fn object(&mut self, id: ObjectId, kind: Kind, max: usize) -> Result<gix::Object<'_>, String> {
		let header = self.repo.find_header(id).map_err(|_| refuse())?;
		require(header.kind() == kind && header.size() <= max as u64, &refuse())?;
		self.budget.bytes += header.size() as usize;
		require(self.budget.bytes <= 256 * LIMIT, &limit())?;
		let object = self.repo.find_object(id).map_err(|_| refuse())?;
		require(
			object.kind == kind
				&& object.data.len() as u64 == header.size()
				&& gix::objs::compute_hash(id.kind(), kind, &object.data).map_err(|_| refuse())? == id,
			&refuse(),
		)?;
		Ok(object)
	}

	// Merges form a boundary. A merge may be the shared base, never one
	// of the selected commits. Decode parent IDs locally, without revision
	// parsing.
	fn lineage(&mut self, depth: usize) -> Result<Vec<(ObjectId, ObjectId)>, String> {
		let mut result = Vec::new();
		let mut id = self.head;
		for i in 0..=depth {
			let commit = self
				.object(id, Kind::Commit, LIMIT)?
				.try_into_commit()
				.map_err(|_| refuse())?;
			let decoded = commit.decode().map_err(|_| refuse())?;
			let tree = ObjectId::from_hex(decoded.tree).map_err(|_| refuse())?;
			result.push((id, tree));
			if i == depth || decoded.parents.len() != 1 {
				break;
			}
			id = ObjectId::from_hex(decoded.parents[0]).map_err(|_| refuse())?;
		}
		Ok(result)
	}

	fn tree(&mut self, root: ObjectId, prefix: &str, repos: &[Repository]) -> Result<Files, String> {
		let mut pending = vec![(String::new(), root)];
		let mut files = BTreeMap::new();
		let mut names = BTreeSet::new();
		while let Some((dir, id)) = pending.pop() {
			let tree = self
				.object(id, Kind::Tree, FILE_LIMIT)?
				.try_into_tree()
				.map_err(|_| refuse())?;
			for entry in tree.iter() {
				let entry = entry.map_err(|_| refuse())?;
				let name = std::str::from_utf8(entry.filename()).map_err(|_| refuse())?;
				require(
					!name.is_empty()
						&& plain(name)
						&& safe(name)
						&& !name.contains(['/', '\\'])
						&& !name.eq_ignore_ascii_case(".git"),
					&refuse(),
				)?;
				let rel = join(&dir, name);
				let path = join(prefix, &rel);
				require(
					path.len() <= 4096
						&& path.split('/').count() <= 64
						&& names.len() < 50000
						&& names.insert(path.to_lowercase()),
					&refuse(),
				)?;
				// Do not allow a parent baseline to occupy a nested checkout,
				// even if that whole subtree disappeared from local HEAD.
				require(!repos.iter().any(|r| r.path.eq_ignore_ascii_case(&path)), &refuse())?;
				let mode = entry.mode().value();
				match mode {
					0o40000 => pending.push((rel, entry.object_id())),
					0o100644 | 0o100755 => {
						files.insert(rel, (mode, entry.object_id()));
					},
					_ => return Err(refuse()),
				}
			}
		}
		Ok(files)
	}

	// A worktree edit to .gitignore must not expose a force-added
	// tracked file that was ignored in the reviewed commit.
	fn check_ignored(&mut self, rel: &str, committed: Option<&Files>) -> Result<(), String> {
		let mut rules = Search::default();
		let exclude = self.repo.git_dir().join("info/exclude");
		if exists(&exclude)? {
			rules
				.add_patterns_buffer(
					&self.budget.read(&exclude, LIMIT)?,
					exclude,
					None,
					Default::default(),
				)
				.map_err(|_| refuse())?;
		}
		let mut path = String::new();
		for name in rel.split('/') {
			let relative = join(&path, ".gitignore");
			let ignore = self.root.join(&relative);
			let data = if let Some(files) = committed {
				if let Some((_, id)) = files.get(&relative) {
					Some(self.object(*id, Kind::Blob, LIMIT)?.detach().data)
				} else {
					None
				}
			} else if exists(&ignore)? {
				Some(self.budget.read(&ignore, LIMIT)?)
			} else {
				None
			};
			if let Some(data) = data {
				rules
					.add_patterns_buffer(&data, ignore, Some(&self.root), Default::default())
					.map_err(|_| refuse())?;
			}
			path = join(&path, name);
			let found = rules.pattern_matching_relative_path(
				gix::bstr::BStr::new(path.as_bytes()),
				Some(path != rel),
				Case::Fold,
			);
			require(!found.is_some_and(|m| !m.pattern.is_negative()), &refuse())?;
		}
		Ok(())
	}
}

impl Preview {
	pub(in crate::mint_store::projects::sync) fn verify_head(
		&self,
		seq: usize,
	) -> Result<(), String> {
		Reader::new(self, seq).map(|_| ())
	}

	pub(crate) fn ancestors(&self, seq: usize) -> Result<Vec<String>, String> {
		let history = Reader::new(self, seq)?.lineage(32)?;
		require(history.len() > 1, &tr!("mint_sync.no_base"))?;
		Ok(history
			.into_iter()
			.skip(1)
			.map(|(id, _)| id.to_string())
			.collect())
	}

	pub(crate) fn delta(&self, seq: usize, commits: usize, base: &str) -> Result<Delta, String> {
		self.read_delta(seq, commits, base).map(|(d, _)| d)
	}

	pub(in crate::mint_store::projects::sync) fn read_delta(
		&self,
		seq: usize,
		commits: usize,
		base: &str,
	) -> Result<(Delta, Bodies), String> {
		require((1..=32).contains(&commits), &refuse())?;
		let mut reader = Reader::new(self, seq)?;
		let history = reader.lineage(commits)?;
		require(
			history.len() == commits + 1 && history[commits].0.to_string() == base,
			&tr!("mint_sync.drift"),
		)?;
		let repo = &self.repos[seq];
		let prefix = if repo.path == "." {
			""
		} else {
			repo.path.as_str()
		};
		let old = reader.tree(history[commits].1, prefix, &self.repos)?;
		let new = reader.tree(history[0].1, prefix, &self.repos)?;
		let mut files = Vec::new();
		let mut bodies = BTreeMap::new();
		let mut size = 0;
		let mut paths = BTreeSet::new();
		for rel in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
			let (before, after) = (old.get(rel), new.get(rel));
			if before == after {
				continue;
			}
			let path = join(prefix, rel);
			require(
				valid(&path)
					&& paths.insert(path.to_lowercase())
					&& before.map_or(0o100644, |e| e.0) == after.map_or(0o100644, |e| e.0)
					&& !self.skipped.iter().any(|(s, _)| {
						s == &path
							|| path
								.strip_prefix(s.as_str())
								.is_some_and(|p| p.starts_with('/'))
					}),
				&refuse(),
			)?;
			require(files.len() < MAX_FILES, &limit())?;
			reader.check_ignored(rel, None)?;
			reader.check_ignored(rel, Some(&new))?;
			let mut change = Change {
				origin:      Some(Origin::Commit),
				mode_change: false,
				repo:        seq,
				path:        path.clone(),
				staged:      false,
				modified:    false,
				untracked:   false,
				deleted:     after.is_none(),
				bytes:       0,
				sha256:      None,
			};
			if let Some((_, id)) = after {
				let data = reader.object(*id, Kind::Blob, FILE_LIMIT)?.detach().data;
				size += data.len();
				require(size <= TOTAL_LIMIT, &limit())?;
				require(
					!sensitive(&data) && !data.starts_with(b"version https://git-lfs.github.com/spec/"),
					&refuse(),
				)?;
				change.bytes = data.len();
				change.sha256 = Some(digest(&data));
				bodies.insert(path, data);
			}
			files.push(change);
		}
		require(!files.is_empty(), &tr!("mint_sync.no_delta"))?;
		let promisor = reader.budget.promisor;
		Ok((
			Delta { base: base.into(), head: reader.head.to_string(), commits, files, promisor },
			bodies,
		))
	}
}
