//! A reminder for a person reviewing a repeated Agent suggestion. The actual
//! send attempt is recorded even when the dialog or its final reply is lost.
//! This window-local history cannot authorize, replay or prove execution.
use std::{collections::VecDeque, sync::Arc};

use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};

use super::{binding::Key, dispatch::Request, *};
use crate::mint_actions::RunId;

const LIMIT: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
	reply: suggest::Revision,
	space: u64,
	scope: [u8; 32],
}

struct Entry<S, K, R> {
	source:  S,
	targets: Vec<K>,
	run:     R,
}

struct History<S, K, R>(VecDeque<Entry<S, K, R>>);

impl<S: Copy + Eq, K: Copy + Eq, R: Copy + Eq> History<S, K, R> {
	fn last(&self, source: S, key: K) -> Option<R> {
		self
			.0
			.iter()
			.rev()
			.find(|r| r.source == source && r.targets.contains(&key))
			.map(|r| r.run)
	}

	fn mark(&mut self, source: S, key: K, run: R) {
		// A single lease covers all targets and steps of a run.
		if let Some(r) = self
			.0
			.back_mut()
			.filter(|r| r.run == run && r.source == source)
		{
			if !r.targets.contains(&key) {
				r.targets.push(key);
			}
			return;
		}
		if self.0.len() == LIMIT {
			self.0.pop_front();
		}
		self.0.push_back(Entry { source, targets: vec![key], run });
	}
}

type Window = Arc<Mutex<History<Source, Key, RunId>>>;

#[derive(Clone)]
pub(super) struct Review {
	window: Window,
	source: Source,
	seen:   Vec<(Key, Option<RunId>)>,
}

impl Review {
	pub(super) fn capture(doc: &mut Document, req: &Request) -> Option<Self> {
		let reply = req.proposal.as_ref()?.agent()?;
		let source = Source {
			reply: reply.revision,
			space: req.space,
			scope: Sha256::digest(req.library.root.as_bytes()).into(),
		};
		let root = doc.root();
		let window = doc.state::<Window>(root).cloned().unwrap_or_else(|| {
			let history = Arc::new(Mutex::new(History(VecDeque::new())));
			doc.set_state(root, history.clone());
			history
		});
		let seen = {
			let h = window.lock();
			// Prompt stamps, foreground commands and titles may change on every
			// write. Use the same PTY identity as the selection and ownership
			// gate.
			req.targets
				.iter()
				.map(|t| (t.key(), h.last(source, t.key())))
				.collect()
		};
		Some(Self { window, source, seen })
	}

	pub(super) fn previous(&self, n: usize) -> Option<RunId> {
		self.seen[n].1
	}

	pub(super) fn changed(&self) -> bool {
		let h = self.window.lock();
		self
			.seen
			.iter()
			.any(|&(key, run)| h.last(self.source, key) != run)
	}

	pub(super) fn mark(&self, n: usize, run: RunId) {
		self.window.lock().mark(self.source, self.seen[n].0, run);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn partial_attempts_follow_the_terminal_and_reply() {
		let mut h = History(VecDeque::new());
		let source = (1, 10, 5);
		let original = (2, 9);
		assert_eq!(h.last(source, original), None);
		h.mark(source, original, 42);
		assert_eq!(h.last(source, (3, 5)), None);
		assert_eq!(h.last(source, (2, 10)), None);
		for other in [(1, 10, 6), (1, 11, 5), (2, 10, 5)] {
			assert_eq!(h.last(other, original), None);
		}
		h.mark(source, (3, 5), 42);
		h.mark(source, original, 43);
		assert_eq!(h.last(source, original), Some(43));
		assert_eq!(h.last(source, (3, 5)), Some(42));
	}

	#[test]
	fn retention_counts_runs_not_steps_or_targets() {
		let mut h = History(VecDeque::new());
		for run in 0..=LIMIT {
			for target in 0..16 {
				h.mark(run, target, run);
				h.mark(run, target, run);
			}
		}
		assert_eq!(h.0.len(), LIMIT);
		assert!(h.0.iter().all(|r| r.targets.len() == 16));
		assert_eq!(h.last(0, 0), None);
		assert_eq!(h.last(1, 15), Some(1));
	}
}
