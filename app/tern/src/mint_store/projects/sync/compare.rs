//! Local, read-only snapshots. No session binding or selected export is needed.
//! Raw file data and digests stay on the worker.
use super::*;

mod ancestry;
mod graph;
mod tracking;
pub(crate) use ancestry::Relation;
pub(crate) use tracking::{Status, Tracking};

type Files = BTreeMap<String, [u8; 32]>;

#[derive(Default)]
pub(super) struct Snapshot {
	budget: tracking::Budget,
	names:  usize,
	repos:  Vec<(Tracking, Files, Option<gix::Repository>)>,
}

impl Snapshot {
	pub(super) fn repository(
		&mut self,
		repo: gix::Repository,
		head: Option<&str>,
		shallow: bool,
		ordinary: bool,
	) {
		let tracking = if shallow {
			Tracking { status: Status::Shallow, ..Tracking::default() }
		} else if ordinary {
			self.budget.read(&repo, head)
		} else {
			Tracking::default()
		};
		self.repos.push((
			tracking,
			Files::new(),
			(ordinary && !shallow && head.is_some()).then_some(repo),
		));
	}

	pub(super) fn file(&mut self, seq: usize, path: &str, data: &[u8]) -> Result<(), String> {
		self.names += path.len();
		require(self.names <= 8 * LIMIT, &limit())?;
		self.repos[seq]
			.1
			.insert(path.into(), Sha256::digest(data).into());
		Ok(())
	}
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Difference {
	OnlyA,
	OnlyB,
	Bytes,
}

pub(crate) struct FileDifference {
	pub(crate) repo: String,
	pub(crate) path: String,
	pub(crate) kind: Difference,
}

const MAX_DETAILS: usize = 1024;

#[derive(Default)]
pub(crate) struct Changes {
	pub(crate) total: usize,
	pub(crate) files: Vec<FileDifference>,
}

impl Changes {
	fn add(&mut self, repo: &str, path: String, kind: Difference) {
		self.total += 1;
		if self.files.len() < MAX_DETAILS {
			self
				.files
				.push(FileDifference { repo: repo.into(), path, kind });
		}
	}

	fn compare(&mut self, repo: &str, [a, mut b]: [Files; 2]) {
		for (path, hash) in a {
			match b.remove(&path) {
				Some(other) if hash == other => {},
				Some(_) => self.add(repo, path, Difference::Bytes),
				None => self.add(repo, path, Difference::OnlyA),
			}
		}
		for path in b.into_keys() {
			self.add(repo, path, Difference::OnlyB);
		}
	}
}

#[cfg(test)]
#[test]
fn mint_sync_disk_report_bounds_names_without_truncating_counts() {
	let mut report = Changes::default();
	let entries = (0..=MAX_DETAILS)
		.map(|n| (format!("file{n}"), [0; 32]))
		.collect();
	report.compare(".", [entries, Files::default()]);
	assert_eq!(report.total, MAX_DETAILS + 1);
	assert_eq!(report.files.len(), MAX_DETAILS);
	assert!(
		report
			.files
			.iter()
			.all(|file| file.kind == Difference::OnlyA)
	);
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Baseline {
	OnlyA,
	OnlyB,
	Unborn,
	Same,
	Different,
}

#[derive(Default)]
pub(crate) struct Side {
	pub(crate) tracking:  Tracking,
	pub(crate) head:      Option<String>,
	pub(crate) tracked:   usize,
	pub(crate) untracked: usize,
}

#[derive(Default)]
pub(crate) struct Row {
	pub(crate) relation: Option<Relation>,
	pub(crate) sides:    [Option<Side>; 2],
	pub(crate) overlap:  usize,
	pub(crate) example:  Option<String>,
}

impl Row {
	pub(crate) fn baseline(&self) -> Baseline {
		match &self.sides {
			[None, _] => Baseline::OnlyB,
			[_, None] => Baseline::OnlyA,
			[Some(a), Some(b)] => match (&a.head, &b.head) {
				(Some(a), Some(b)) if a == b => Baseline::Same,
				(Some(_), Some(_)) => Baseline::Different,
				_ => Baseline::Unborn,
			},
		}
	}
}

pub(crate) struct Report {
	pub(crate) changes: Changes,
	pub(crate) shared:  Vec<Shared>,
	pub(crate) rows:    BTreeMap<String, Row>,
	pub(crate) skipped: [usize; 2],
}

/// Both sides have a local change at this path. The result describes saved
/// bytes only, even when the two edits started at unrelated commits.
pub(crate) struct Shared {
	pub(crate) repo:   String,
	pub(crate) path:   String,
	pub(crate) result: Outcome,
	pub(crate) edits:  [Edit; 2],
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub(crate) struct Edit {
	pub(crate) staged:    bool,
	pub(crate) modified:  bool,
	pub(crate) untracked: bool,
	pub(crate) mode:      bool,
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub(crate) enum Outcome {
	DeletedA,
	DeletedB,
	Different,
	BothDeleted,
	EqualBytes,
	Unknown,
}

impl Outcome {
	fn compare(a: &Change, b: &Change) -> Self {
		match (a.deleted, b.deleted, &a.sha256, &b.sha256) {
			(true, true, None, None) => Self::BothDeleted,
			(true, false, None, Some(_)) => Self::DeletedA,
			(false, true, Some(_), None) => Self::DeletedB,
			(false, false, Some(x), Some(y)) if x == y && a.bytes == b.bytes => Self::EqualBytes,
			(false, false, Some(_), Some(_)) => Self::Different,
			_ => Self::Unknown,
		}
	}

	fn priority(self) -> u8 {
		match self {
			Self::DeletedA | Self::DeletedB | Self::Unknown => 0,
			Self::Different => 1,
			Self::BothDeleted => 2,
			Self::EqualBytes => 3,
		}
	}
}

#[cfg(test)]
#[test]
fn mint_sync_shared_requires_evidence_for_both_sides() {
	let mut a = Change {
		repo:        0,
		path:        "file".into(),
		origin:      None,
		mode_change: false,
		staged:      true,
		modified:    false,
		untracked:   false,
		deleted:     false,
		bytes:       0,
		sha256:      Some(digest(b"")),
	};
	let mut b = a.clone();
	assert_eq!(Outcome::compare(&a, &b), Outcome::EqualBytes);
	b.sha256 = None;
	assert_eq!(Outcome::compare(&a, &b), Outcome::Unknown);
	b.deleted = true;
	assert_eq!(Outcome::compare(&a, &b), Outcome::DeletedB);
	assert_eq!(Outcome::compare(&b, &a), Outcome::DeletedA);
	a.sha256 = None;
	assert_eq!(Outcome::compare(&a, &b), Outcome::Unknown);
	a.deleted = true;
	assert_eq!(Outcome::compare(&a, &b), Outcome::BothDeleted);
}

fn summarize(pair: [(Preview, Snapshot); 2]) -> Report {
	let mut sources = BTreeMap::<String, [Option<gix::Repository>; 2]>::new();
	let mut disks = BTreeMap::<String, [Files; 2]>::new();
	let mut rows = BTreeMap::<String, Row>::new();
	let mut changed = BTreeMap::new();
	let mut shared = Vec::new();
	let skipped = pair.each_ref().map(|(p, _)| p.skipped.len());
	let [(first, a), (second, b)] = pair;
	for (i, (p, snapshot)) in [(&first, a), (&second, b)].into_iter().enumerate() {
		// Match exact project-relative names. Components/core and Libs/core
		// are unrelated even if they share a commit. Do not fold case.
		for (repo, (tracking, files, source)) in p.repos.iter().zip(snapshot.repos) {
			sources.entry(repo.path.clone()).or_default()[i] = source;
			disks.entry(repo.path.clone()).or_default()[i] = files;
			rows.entry(repo.path.clone()).or_default().sides[i] =
				Some(Side { tracking, head: repo.head.clone(), ..Side::default() });
		}
		for file in &p.changes {
			let path = &p.repos[file.repo].path;
			let row = rows.get_mut(path).expect("scanned repository");
			let side = row.sides[i].as_mut().expect("scanned side");
			// A staged deletion followed by an untracked replacement can be both.
			side.tracked += usize::from(file.staged || file.modified);
			side.untracked += usize::from(file.untracked);
			let key = (path.as_str(), file.path.as_str());
			if i == 0 {
				changed.insert(key, file);
			} else if let Some(left) = changed.remove(&key) {
				row.overlap += 1;
				row.example.get_or_insert_with(|| file.path.clone());
				shared.push(Shared {
					repo:   path.clone(),
					path:   file.path.clone(),
					result: Outcome::compare(left, file),
					edits:  [left, file].map(|f| Edit {
						staged:    f.staged,
						modified:  f.modified,
						untracked: f.untracked,
						mode:      f.mode_change,
					}),
				});
			}
		}
	}
	let mut changes = Changes::default();
	let mut budget = tracking::Budget::default();
	for (repo, pair) in sources {
		let row = rows.get_mut(&repo).expect("scanned repository");
		if row.baseline() == Baseline::Different {
			row.relation =
				Some(ancestry::compare(row, pair, &mut budget).unwrap_or(Relation::Unknown));
		}
	}
	for (repo, files) in disks {
		changes.compare(&repo, files);
	}
	// Each preview is capped at 4096 local edits. Keep even matching
	// outcomes and deletions outside the disk-difference detail budget.
	shared.sort_unstable_by(|a, b| {
		(a.result.priority(), &a.repo, &a.path).cmp(&(b.result.priority(), &b.repo, &b.path))
	});
	Report { rows, skipped, changes, shared }
}

pub(crate) fn open(book: &Book, pair: [&Project; 2]) -> Result<Report, String> {
	book.verify()?;
	let file = path()?;
	let report = inspect(book, pair, file.parent().ok_or_else(err)?)?;
	book.verify()?;
	Ok(report)
}

pub(super) fn inspect(book: &Book, pair: [&Project; 2], home: &Path) -> Result<Report, String> {
	let [a, b] = pair;
	let owner = book.owner(a);
	require(
		book.projects.contains(owner)
			&& pair
				.iter()
				.all(|p| book.registered(p) && book.copies(owner).any(|c| c == *p)),
		&stale(),
	)?;
	require(a.id != b.id, &tr!("checkout.overlap"))?;
	let verify = |i: usize| {
		book
			.verify_root(pair[i])
			.map_err(|e| format!("{} · {e}", ["A", "B"][i]))
	};
	verify(0)?;
	verify(1)?;
	// Check ancestor identities too: drive aliases need not share a spelling.
	for (first, second) in [(a, b), (b, a)] {
		let root = Directory::capture(&first.root)?;
		for parent in second.root.ancestors() {
			require(Directory::capture(parent)? != root, &tr!("checkout.overlap"))?;
		}
	}
	let scan = |i: usize| {
		let p = pair[i];
		verify(i)?;
		let mut snapshot = Snapshot::default();
		Preview::inspect(p, &owner.id, home, "comparison", Some(&mut snapshot))
			.map(|preview| (preview, snapshot))
			.map_err(|e| format!("{} · {e}", ["A", "B"][i]))
	};
	let result = summarize([scan(0)?, scan(1)?]);
	verify(0)?;
	verify(1)?;
	Ok(result)
}
