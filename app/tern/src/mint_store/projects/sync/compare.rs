//! Local, read-only snapshots. No session binding or selected export is needed.
//! Only relative repository keys, commits, counts and a sample overlap leave
//! the worker.
use super::*;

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
	pub(crate) rows:    BTreeMap<String, Row>,
	pub(crate) skipped: [usize; 2],
}

fn summarize(pair: [Preview; 2]) -> Report {
	let mut rows = BTreeMap::<String, Row>::new();
	let mut changed = BTreeSet::new();
	let skipped = pair.each_ref().map(|p| p.skipped.len());
	for (i, p) in pair.into_iter().enumerate() {
		// Match exact project-relative names. Components/core and Libs/core
		// are unrelated even if they share a commit. Do not fold case.
		for repo in &p.repos {
			rows.entry(repo.path.clone()).or_default().sides[i] =
				Some(Side { head: repo.head.clone(), ..Side::default() });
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
	Report { rows, skipped }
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
		Preview::inspect(p, &owner.id, home, "comparison")
			.map_err(|e| format!("{} · {e}", ["A", "B"][i]))
	};
	let result = summarize([scan(0)?, scan(1)?]);
	verify(0)?;
	verify(1)?;
	Ok(result)
}
