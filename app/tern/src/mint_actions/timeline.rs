//! Fixed vocabulary only. No text from a pane, process or user belongs here.
//! Durations measure this observer, never a remote command or a child clock.
pub(crate) mod health;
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
	start:        Option<Instant>,
	points:       VecDeque<Point>,
	pub omitted:  usize,
	pub skipped:  u32,
	leased:       Option<Instant>,
	last_running: Option<Instant>,
	pub health:   health::Health,
}

impl Timeline {
	pub fn mark(&mut self, phase: Phase) {
		self.at(phase, 0, 0);
	}

	pub fn at(&mut self, phase: Phase, step: usize, target: usize) {
		let now = Instant::now();
		// Only matched Surface revisions reach this point. Repeated running
		// reports update two scalars, never consume the event budget.
		if phase == Phase::Running {
			self.health.frames = self.health.frames.saturating_add(1);
			if self.last_running.replace(now).is_some() {
				return;
			}
		} else if let Some(last) = self.last_running.take() {
			self.health.report_gap = Some(now.duration_since(last));
		}
		if matches!(phase, Phase::Admitted | Phase::Running) && self.points.is_empty() {
			self.start = Some(now);
		}
		if phase == Phase::Lease {
			self.leased = Some(now);
		}
		if phase == Phase::Worker {
			self.health.worker = self.start.map(|t| now.duration_since(t));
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
		if let Some(acquired) = self.leased.take() {
			self.health.held = Some(acquired.elapsed());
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
		self.leased = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn repeated_tool_reports_do_not_evict_the_observation_boundary() {
		let mut t = Timeline::default();
		for _ in 0..512 {
			t.mark(Phase::Running);
		}
		t.seal();
		assert_eq!(t.health.frames, 512);
		assert_eq!(t.points().map(|p| p.phase).collect::<Vec<_>>(), [Phase::Running, Phase::Lost]);
		assert_eq!(t.omitted, 0);
		assert!(t.health.report_gap.is_some());
		let mut direct = Timeline::default();
		direct.mark(Phase::Finished);
		direct.seal();
		assert_eq!(direct.health.report_gap, None);
	}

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
