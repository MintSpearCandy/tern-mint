//! Compare the selected HEADs, independently of tracking refs. Each walk
//! reads parents from its own isolated repository. No repository handles,
//! commit messages or object data leave the scan worker.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use gix::ObjectId;

use super::{Row, tracking};

// Both walks share this per-pair allowance. The scan also shares one
// tracking::Budget across repository pairs, apart from upstream queries.
const PAIR_LIMIT: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relation {
	AContainsB,
	BContainsA,
	Fork,
	Separate,
	Unknown,
}

pub(super) fn compare(
	row: &Row,
	repos: [Option<gix::Repository>; 2],
	budget: &mut tracking::Budget,
) -> Option<Relation> {
	let [Some(a), Some(b)] = repos else {
		return None;
	};
	let [Some(left), Some(right)] = &row.sides else {
		return None;
	};
	let parse = |id: &str| ObjectId::from_hex(id.as_bytes()).ok();
	let tips = [parse(left.head.as_deref()?)?, parse(right.head.as_deref()?)?];
	if a.object_hash() != b.object_hash() {
		return None;
	}
	let pair = [a, b];
	walk(tips, |i, id| budget.parents(&pair[i], id))
}

// A shared ancestor alone does not prove a fork. A later parent of a
// merge may still lead to the other tip. Only prune ancestors already
// reachable from both tips: none of them can lead back to either tip.
fn walk<T: Copy + Ord>(
	tips: [T; 2],
	mut load: impl FnMut(usize, T) -> Option<Vec<T>>,
) -> Option<Relation> {
	let mut todo = tips.map(|tip| VecDeque::from([tip]));
	let mut visited = tips.map(|_| BTreeMap::<T, Vec<T>>::new());
	let mut common = BTreeSet::new();
	let mut remaining = PAIR_LIMIT;
	while todo.iter().any(|q| !q.is_empty()) {
		for i in 0..2 {
			let Some(id) = todo[i].pop_front() else {
				continue;
			};
			if common.contains(&id) || visited[i].contains_key(&id) {
				continue;
			}
			remaining = remaining.checked_sub(1)?;
			let parents = load(i, id)?;
			if id == tips[1 - i] {
				return Some(if i == 0 {
					Relation::AContainsB
				} else {
					Relation::BContainsA
				});
			}
			if visited[1 - i].contains_key(&id) {
				let mut prune = vec![id];
				while let Some(shared) = prune.pop() {
					if common.insert(shared) {
						for side in &visited {
							if let Some(earlier) = side.get(&shared) {
								prune.extend(earlier.iter().copied());
							}
						}
					}
				}
			} else {
				if todo[i].len() + parents.len() > PAIR_LIMIT {
					return None;
				}
				todo[i].extend(parents.iter().copied());
				visited[i].insert(id, parents);
			}
		}
	}
	Some(if common.is_empty() {
		Relation::Separate
	} else {
		Relation::Fork
	})
}

#[cfg(test)]
mod tests {
	use super::{PAIR_LIMIT, Relation::*, walk};

	#[test]
	fn mint_sync_ancestry_checks_every_merge_parent() {
		let parents = |_: usize, id| match id {
			0 | 1 => Some(vec![]),
			2 | 3 => Some(vec![1]),
			4 => Some(vec![1, 2]),
			5 => Some(vec![3, 4]),
			6 => Some(vec![0, 7]),
			_ => None,
		};
		assert_eq!(walk([5, 2], parents), Some(AContainsB));
		assert_eq!(walk([2, 5], parents), Some(BContainsA));
		assert_eq!(walk([3, 4], parents), Some(Fork));
		assert_eq!(walk([5, 0], parents), Some(Separate));
		assert_eq!(walk([3, 6], parents), None);
	}

	#[test]
	fn mint_sync_ancestry_requires_local_evidence_and_stops_at_limits() {
		// The object exists only in A. Its absence in B is not proof
		// that the two histories are separate.
		assert_eq!(
			walk([1, 2], |i, n| match n {
				1 | 2 => Some(vec![0]),
				_ if i == 0 => Some(Vec::new()),
				_ => None,
			}),
			None
		);
		let mut reads = 0;
		assert_eq!(
			walk([0, 1], |_, n| {
				reads += 1;
				Some(vec![n + 2])
			}),
			None
		);
		assert_eq!(reads, PAIR_LIMIT);
	}
}
