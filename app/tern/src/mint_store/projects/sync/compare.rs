//! Local, read-only snapshots. No session binding or selected export is needed.
//! Raw file data and digests stay on the worker.
use super::*;

mod graph;
mod tracking;
pub(crate) use tracking::{Status, Tracking};

type Files = BTreeMap<String, [u8; 32]>;

#[derive(Default)]
pub(super) struct Snapshot {
	budget: tracking::Budget,
	names:  usize,
	repos:  Vec<(Tracking, Files)>,
}

impl Snapshot {
	pub(super) fn repository(&mut self, repo: &gix::Repository, head: Option<&str>, ordinary: bool) {
		let tracking = if ordinary {
			self.budget.read(repo, head)
		} else {
			Tracking::default()
		};
		self.repos.push((tracking, Files::new()));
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
	pub(crate) sides:   [Option<Side>; 2],
	pub(crate) overlap: usize,
	pub(crate) example: Option<String>,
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
	pub(crate) rows:    BTreeMap<String, Row>,
	pub(crate) skipped: [usize; 2],
}

fn summarize(pair: [(Preview, Snapshot); 2]) -> Report {
	let mut disks = BTreeMap::<String, [Files; 2]>::new();
	let mut rows = BTreeMap::<String, Row>::new();
	let mut changed = BTreeSet::new();
	let skipped = pair.each_ref().map(|(p, _)| p.skipped.len());
	for (i, (p, snapshot)) in pair.into_iter().enumerate() {
		// Match exact project-relative names. Components/core and Libs/core
		// are unrelated even if they share a commit. Do not fold case.
		for (repo, (tracking, files)) in p.repos.iter().zip(snapshot.repos) {
			disks.entry(repo.path.clone()).or_default()[i] = files;
			rows.entry(repo.path.clone()).or_default().sides[i] =
				Some(Side { tracking, head: repo.head.clone(), ..Side::default() });
		}
		for file in p.changes {
			let path = &p.repos[file.repo].path;
			let row = rows.get_mut(path).expect("scanned repository");
			let side = row.sides[i].as_mut().expect("scanned side");
			// A staged deletion followed by an untracked replacement can be both.
			side.tracked += usize::from(file.staged || file.modified);
			side.untracked += usize::from(file.untracked);
			if i == 0 {
				changed.insert((path.clone(), file.path));
			} else if changed.contains(&(path.clone(), file.path.clone())) {
				row.overlap += 1;
				row.example.get_or_insert(file.path);
			}
		}
	}
	let mut changes = Changes::default();
	for (repo, files) in disks {
		changes.compare(&repo, files);
	}
	Report { rows, skipped, changes }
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
