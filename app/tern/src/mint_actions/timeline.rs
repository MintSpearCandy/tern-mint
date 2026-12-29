//! Fixed vocabulary only. No text from a pane, process or user belongs here.
//! Durations measure this observer, never a remote command or a child clock.
use std::{collections::VecDeque, time::Instant};

pub(crate) const HEAD: usize = 4;
const CAP: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
	Admitted,
	Worker,
	Lease,
	Check,
	Allowed,
	GateClosed,
	GateTimeout,
	Wait,
	WaitDone,
	Send,
	Accepted,
	Refused,
	Unconfirmed,
	Captured,
	Cancel,
	Deadline,
	Revoked,
	LocalReleased,
	Running,
	Replaced,
	Detached,
	Lost,
	Finished,
}

// One-based step and selection ordinals only. A zero means no ordinal.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Point {
	pub phase:  Phase,
	pub step:   usize,
	pub target: usize,
	pub ms:     Option<u64>,
}

#[derive(Clone, Default)]
pub(crate) struct Timeline {
	start:       Option<Instant>,
	points:      VecDeque<Point>,
	pub omitted: usize,
	pub skipped: u32,
	leased:      bool,
}

impl Timeline {
	pub fn mark(&mut self, phase: Phase) {
		self.at(phase, 0, 0);
	}

	pub fn at(&mut self, phase: Phase, step: usize, target: usize) {
		let now = Instant::now();
		if matches!(phase, Phase::Admitted | Phase::Running) && self.points.is_empty() {
			self.start = Some(now);
		}
		if phase == Phase::Lease {
			self.leased = true;
		}
		let ms = self
			.start
			.map(|t| now.saturating_duration_since(t).as_millis() as u64);
		if self.points.len() == CAP {
			self.points.remove(HEAD);
			self.omitted += 1;
		}
		self.points.push_back(Point { phase, step, target, ms });
	}

	// Only after execute() has returned and dropped its local InputLease.
	// The daemon does not acknowledge that release request.
	pub fn worker_returned(&mut self) {
		if self.leased {
			self.mark(Phase::LocalReleased);
		}
	}

	pub fn points(&self) -> impl Iterator<Item = &Point> {
		self.points.iter()
	}

	pub fn duration(&self) -> Option<u64> {
		self.points.back().and_then(|p| p.ms)
	}

	pub(super) fn seal(&mut self) {
		if !self
			.points
			.back()
			.is_some_and(|p| matches!(p.phase, Phase::Finished | Phase::Detached | Phase::Replaced))
		{
			self.mark(Phase::Lost);
		}
		self.start = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn missing_start_never_gains_a_duration_or_a_release() {
		let mut trace = Timeline::default();
		trace.worker_returned();
		trace.seal();
		assert_eq!(trace.duration(), None);
		assert_eq!(trace.points().map(|p| p.phase).collect::<Vec<_>>(), [Phase::Lost]);
	}

	#[test]
	fn long_plan_keeps_admission_and_terminal_evidence() {
		let mut trace = Timeline::default();
		trace.mark(Phase::Admitted);
		trace.mark(Phase::Lease);
		for n in 1..=512 {
			trace.at(Phase::Check, (n - 1) / 16 + 1, (n - 1) % 16 + 1);
		}
		trace.mark(Phase::Cancel);
		trace.worker_returned();
		trace.mark(Phase::Finished);
		trace.seal();
		let points = trace.points().collect::<Vec<_>>();
		assert_eq!((points.len(), trace.omitted), (CAP, 517 - CAP));
		assert_eq!(points[0].ms, Some(0));
		assert_eq!(points[1].phase, Phase::Lease);
		assert!(points.windows(2).all(|p| p[0].ms <= p[1].ms));
		assert_eq!((points[CAP - 4].step, points[CAP - 4].target), (32, 16));
		assert_eq!(points[CAP - 2].phase, Phase::LocalReleased);
		assert_eq!(points[CAP - 1].phase, Phase::Finished);
	}
}
