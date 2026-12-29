//! A window's local action receipts. Admission, arguments, process handles
//! and any cancellation capability stay with the executor. This value-only
//! interface grants neither permission to execute nor a way to replay input.
pub(crate) mod timeline;
mod tool;
use std::{
	collections::VecDeque,
	fmt,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};
use stencil_ui::Document;
use timeline::{Phase, Timeline, health::Cause};
pub(crate) use tool::Observer;

use crate::mint_store::snippets::plan::Location;

const LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
	Snippet,
	Agent,
	Batch,
	Plan,
	Luau,
	Preview,
	Tool,
	PythonTool,
	LuauTool,
}

/// Slots are one-based within a reviewed revision. The short revision and
/// run IDs are for correlation only, never a substitute for authorization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
	Insert,
	Send,
	Capture,
	Steps,
	Review,
	Program { revision: u32, slot: u8 },
}

impl fmt::Display for Action {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Insert => f.write_str("input.fill"),
			Self::Send => f.write_str("input.send"),
			Self::Capture => f.write_str("screen.capture"),
			Self::Steps => f.write_str("plan.run"),
			Self::Review => f.write_str("plan.check"),
			Self::Program { revision, slot } => write!(f, "A{slot}/{revision:08x}"),
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
	Blocked,
	Rejected,
	Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
	Requested,
	Dispatched,
	Failed,
	Stopped,
	Revoked,
	Fault(Fault),
	// Tool self-reports. Exit code zero says nothing about a device.
	Exited(i64),
	NotStarted,
	Cancelled,
	TimedOut,
	Protocol,
}

impl Outcome {
	pub(crate) fn batch(completed: bool, stop: Option<Cause>) -> Self {
		match (completed, stop) {
			(true, _) => Self::Dispatched,
			(false, Some(Cause::Revoked)) => Self::Revoked,
			(false, Some(Cause::User | Cause::Context | Cause::Suggestion | Cause::Closed)) => {
				Self::Stopped
			},
			(false, None) => Self::Failed,
		}
	}
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Tally {
	pub accepted: usize,
	pub captured: usize,
	pub fault:    Option<Fault>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RunId(u64);

impl RunId {
	/// A pasted #ID selects that run. A bare fragment also finds references.
	pub(crate) fn matches(self, typed: &str, parent: Option<Self>) -> bool {
		let typed = typed.trim();
		let query = typed.strip_prefix('#').unwrap_or(typed);
		if query.len() > 12 || !query.bytes().all(|b| b.is_ascii_hexdigit()) {
			return false;
		}
		let query = query.to_ascii_lowercase();
		query.is_empty()
			|| self.to_string().contains(&query)
			|| (!typed.starts_with('#') && parent.is_some_and(|v| v.to_string().contains(&query)))
	}
}

impl fmt::Display for RunId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "#{:012x}", self.0)
	}
}

#[derive(Clone, Copy)]
pub(crate) struct Report {
	/// Short revision for display only. A request is always matched with all 32
	/// bytes.
	pub snippet:     Option<u32>,
	pub proposed_by: Option<RunId>,
	pub id:          RunId,
	pub source:      Source,
	pub action:      Action,
	pub result:      Outcome,
	pub location:    Option<Location>,
	pub targets:     usize,
	pub tally:       Tally,
}

#[derive(Clone)]
pub(crate) struct Record {
	scope:        [u8; 32],
	pub at:       jiff::civil::Time,
	pub summary:  Report,
	pub timeline: Timeline,
}

type Window = Arc<Mutex<VecDeque<Record>>>;

#[derive(Clone)]
pub(crate) struct Journal {
	scope:  [u8; 32],
	window: Window,
}

impl Journal {
	fn new(window: Window, root: &str) -> Self {
		Self { window, scope: Sha256::digest(root.as_bytes()).into() }
	}

	pub fn for_scope(doc: &mut Document, scope: &str) -> Self {
		let root = doc.root();
		let window = doc.state::<Window>(root).cloned().unwrap_or_else(|| {
			let window = Window::default();
			doc.set_state(root, window.clone());
			window
		});
		Self::new(window, scope)
	}

	pub fn global(&self) -> bool {
		self.scope == <[u8; 32]>::from(Sha256::digest([]))
	}

	pub fn begin(&self, source: Source, action: Action, targets: usize) -> Run {
		static FALLBACK: AtomicU64 = AtomicU64::new(1);
		let mut bytes = [0; 8];
		let n = if getrandom::fill(&mut bytes).is_ok() {
			u64::from_le_bytes(bytes)
		} else {
			FALLBACK.fetch_add(1, Ordering::Relaxed)
		};
		self.run(RunId(n & 0xffff_ffff_ffff), source, action, targets)
	}

	fn run(&self, id: RunId, source: Source, action: Action, targets: usize) -> Run {
		let report = Report {
			snippet: None,
			proposed_by: None,
			id,
			source,
			action,
			targets,
			location: None,
			result: Outcome::Fault(Fault::Unknown),
			tally: Tally::default(),
		};
		Run { journal: self.clone(), report, timeline: Timeline::default() }
	}

	fn push(&self, summary: Report, timeline: Timeline) {
		let at = jiff::Zoned::now().time();
		let mut rows = self.window.lock();
		if rows.len() == LIMIT {
			rows.pop_back();
		}
		rows.push_front(Record { scope: self.scope, at, summary, timeline });
	}

	pub fn list(&self) -> Vec<Record> {
		self
			.window
			.lock()
			.iter()
			.filter(|r| r.scope == self.scope)
			.cloned()
			.collect()
	}

	pub fn clear(&self) {
		self.window.lock().retain(|r| r.scope != self.scope);
	}
}

/// One owner, one terminal report. If the owner is lost after admission,
/// retain an unknown result. A dropped handle cannot retry or cancel.
pub(crate) struct Run {
	journal:      Journal,
	report:       Report,
	pub timeline: Timeline,
}

impl Run {
	pub fn snippet(mut self, revision: Option<u32>, parent: Option<RunId>) -> Self {
		self.report.snippet = revision;
		self.report.proposed_by = parent;
		self
	}

	pub fn id(&self) -> RunId {
		self.report.id
	}

	pub fn finish(mut self, result: Outcome, location: Option<Location>, tally: Tally) {
		self.timeline.mark(Phase::Finished);
		self.report.result = tally.fault.map(Outcome::Fault).unwrap_or(result);
		self.report.location = location;
		self.report.tally = tally;
	}
}

impl Drop for Run {
	fn drop(&mut self) {
		self.timeline.seal();
		self
			.journal
			.push(self.report, std::mem::take(&mut self.timeline));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn takeover_preserves_confirmed_counts_and_never_overrides_a_write_fault() {
		let journal = Journal::new(Window::default(), "");
		for fault in [None, Some(Fault::Unknown), Some(Fault::Rejected), Some(Fault::Blocked)] {
			let run = journal.begin(Source::Plan, Action::Steps, 2);
			run.finish(Outcome::batch(false, Some(Cause::Revoked)), Some(Location::Step(2)), Tally {
				accepted: 1,
				captured: 0,
				fault,
			});
			let summary = journal.list()[0].summary;
			assert_eq!(summary.tally.accepted, 1);
			assert_eq!(summary.result, fault.map(Outcome::Fault).unwrap_or(Outcome::Revoked));
		}
		assert_eq!(Outcome::batch(false, None), Outcome::Failed);
		assert_eq!(Outcome::batch(false, Some(Cause::User)), Outcome::Stopped);
		assert_eq!(Outcome::batch(false, Some(Cause::Suggestion)), Outcome::Stopped);
		assert_eq!(Outcome::batch(true, Some(Cause::Closed)), Outcome::Dispatched);
	}

	#[test]
	fn run_lookup_limits_matches_to_ids_and_explicit_references() {
		let id = RunId(0x1234_abcd_4321);
		let parent = RunId(0xfedc_cdef_2345);
		assert!(id.matches(" #1234ABCD4321 ", None));
		assert!(id.matches("4abc", None));
		assert!(id.matches("fedc", Some(parent)));
		assert!(!id.matches("#fedccdef2345", Some(parent)));
		assert!(!id.matches("fedc", None));
		assert!(!id.matches("input.send", Some(parent)));
		assert!(!id.matches("1234abcd43210", None));
	}

	#[test]
	fn abandoned_run_is_unknown_and_a_late_reply_keeps_its_original_scope() {
		let window = Window::default();
		let global = Journal::new(window.clone(), "");
		let project = Journal::new(window.clone(), "A");
		let pending = project.begin(Source::Luau, Action::Steps, 2);
		let id = pending.id();
		drop(project);
		drop(global.begin(Source::Snippet, Action::Send, 1));
		assert_eq!(global.list()[0].summary.result, Outcome::Fault(Fault::Unknown));
		global.clear();
		pending.finish(Outcome::Dispatched, None, Tally::default());
		assert!(global.list().is_empty());
		assert_eq!(Journal::new(window.clone(), "A").list()[0].summary.id, id);
		assert!(Journal::new(window, "B").list().is_empty());
		assert!(Journal::new(Window::default(), "A").list().is_empty());
	}

	#[test]
	fn unconfirmed_input_is_not_reported_as_a_safe_stop() {
		let journal = Journal::new(Window::default(), "original");
		journal.begin(Source::Batch, Action::Steps, 2).finish(
			Outcome::Stopped,
			Some(Location::Step(1)),
			Tally { accepted: 1, captured: 0, fault: Some(Fault::Unknown) },
		);
		let report = journal.list()[0].summary;
		assert_eq!(report.result, Outcome::Fault(Fault::Unknown));
		assert_eq!(report.location, Some(Location::Step(1)));
		assert_eq!((report.targets, report.tally.accepted), (2, 1));
	}

	#[test]
	fn newest_reports_replace_oldest_across_scopes() {
		let window = Window::default();
		let old = Journal::new(window.clone(), "old");
		drop(old.begin(Source::Snippet, Action::Send, 1));
		let live = Journal::new(window, "");
		for _ in 0..LIMIT {
			live.begin(Source::Snippet, Action::Insert, 1).finish(
				Outcome::Requested,
				None,
				Tally::default(),
			);
		}
		assert!(old.list().is_empty());
		let rows = live.list();
		assert_eq!(rows.len(), LIMIT);
		assert_eq!(rows[0].summary.result, Outcome::Requested);
		assert_ne!(rows[0].summary.id, rows[1].summary.id);
	}
}
