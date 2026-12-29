//! Exact symmetric reachability differences. Never infer ancestry from
//! timestamps or the first parent of a merge.
use std::collections::{BTreeMap, BTreeSet};

/// For short linear tails we only need to reach their intersection.
/// If either tail splits before meeting, count all reachable commits,
/// sharing the caller's object limit and cache across both walks.
pub(super) fn distance<T: Copy + Ord>(
	a: T,
	b: T,
	mut load: impl FnMut(T) -> Option<Vec<T>>,
) -> Option<(usize, usize)> {
	if a == b {
		return Some((0, 0));
	}
	let mut graph = BTreeMap::new();
	let mut tails = [BTreeMap::new(), BTreeMap::new()];
	let mut tips = [Some(a), Some(b)];
	while tips.iter().any(Option::is_some) {
		for i in 0..2 {
			let Some(id) = tips[i] else { continue };
			let depth = tails[i].len();
			if let Some(&other) = tails[1 - i].get(&id) {
				return Some(if i == 0 {
					(depth, other)
				} else {
					(other, depth)
				});
			}
			if tails[i].insert(id, depth).is_some() {
				return None;
			}
			let parents = load(id)?;
			tips[i] = match parents.as_slice() {
				[parent] => Some(*parent),
				_ => None,
			};
			graph.insert(id, parents);
		}
	}
	let mut reachable = [BTreeSet::new(), BTreeSet::new()];
	for (set, tip) in reachable.iter_mut().zip([a, b]) {
		let mut todo = vec![tip];
		while let Some(id) = todo.pop() {
			if !set.insert(id) {
				continue;
			}
			let parents = match graph.entry(id) {
				std::collections::btree_map::Entry::Vacant(slot) => slot.insert(load(id)?),
				std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
			};
			todo.extend(parents.iter().copied());
		}
	}
	let [a, b] = reachable;
	Some((a.difference(&b).count(), b.difference(&a).count()))
}

#[cfg(test)]
mod tests {
	use super::distance;
	#[test]
	fn mint_sync_same_tip_and_linear_tail_do_not_require_full_history() {
		assert_eq!(distance(3, 3, |_| panic!("same tip")), Some((0, 0)));
		assert_eq!(distance(22, 19, |n| (n >= 15).then(|| vec![n - 1])), Some((3, 0)));
		assert_eq!(distance(19, 22, |n| (n >= 15).then(|| vec![n - 1])), Some((0, 3)));
	}
	#[test]
	fn mint_sync_merge_and_disconnected_histories_count_each_commit_once() {
		let parents = |id| match id {
			1 | 8 => Some(vec![]),
			2 | 3 => Some(vec![1]),
			4 => Some(vec![2, 3]),
			5 => Some(vec![3]),
			6 => Some(vec![4, 5]),
			_ => None,
		};
		assert_eq!(distance(4, 5, parents), Some((2, 1)));
		assert_eq!(distance(5, 6, parents), Some((0, 3)));
		assert_eq!(distance(6, 8, parents), Some((6, 1)));
		assert_eq!(distance(5, 9, parents), None);
	}
}
