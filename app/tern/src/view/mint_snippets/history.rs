//! One bounded journal per window. Only typed metadata crosses into it.
//! A dispatch may outlive its dialog, so pin its scope before spawning.
use std::{collections::VecDeque, sync::Arc};

use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};

use super::{receipts::Fault, *};
use crate::mint_store::snippets::plan::{Issue, Location, Plan};

const LIMIT: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	Fill,
	Send,
	Batch,
	Plan,
	Luau,
	Review,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
	Requested,
	Finished,
	Failed,
	Stopped,
	Fault(Fault),
}

#[derive(Clone, Copy)]
struct Summary {
	kind:     Kind,
	result:   Outcome,
	location: Option<Location>,
	targets:  usize,
	accepted: usize,
	captured: usize,
}

#[derive(Clone)]
struct Record {
	scope:   [u8; 32],
	at:      jiff::civil::Time,
	summary: Summary,
}

type Window = Arc<Mutex<VecDeque<Record>>>;

pub(super) struct Journal {
	scope:  [u8; 32],
	window: Window,
}

impl Journal {
	fn new(window: Window, root: &str) -> Self {
		Self { window, scope: Sha256::digest(root.as_bytes()).into() }
	}

	pub fn for_library(doc: &mut Document, library: &Library) -> Self {
		let root = doc.root();
		let window = doc.state::<Window>(root).cloned().unwrap_or_else(|| {
			let window = Window::default();
			doc.set_state(root, window.clone());
			window
		});
		Self::new(window, &library.root)
	}

	fn push(&self, summary: Summary) {
		let at = jiff::Zoned::now().time();
		let mut rows = self.window.lock();
		if rows.len() == LIMIT {
			rows.pop_back();
		}
		rows.push_front(Record { scope: self.scope, at, summary });
	}

	fn list(&self) -> Vec<Record> {
		self
			.window
			.lock()
			.iter()
			.filter(|r| r.scope == self.scope)
			.cloned()
			.collect()
	}

	fn clear(&self) {
		self.window.lock().retain(|r| r.scope != self.scope);
	}

	pub fn single(&self, send: bool, requested: bool) {
		self.push(Summary {
			kind:     if send { Kind::Send } else { Kind::Fill },
			result:   if requested {
				Outcome::Requested
			} else {
				Outcome::Fault(Fault::Blocked)
			},
			location: None,
			targets:  1,
			accepted: 0,
			captured: 0,
		});
	}

	pub fn review(&self, issue: Issue) -> String {
		self.push(Summary {
			kind:     Kind::Review,
			result:   Outcome::Failed,
			location: issue.location,
			targets:  0,
			accepted: 0,
			captured: 0,
		});
		issue.into()
	}

	pub fn finish(
		&self,
		plan: &Plan,
		targets: usize,
		tally: Tally,
		location: Option<Location>,
		success: bool,
		stopped: bool,
	) {
		let kind = if plan.plain {
			Kind::Batch
		} else if plan
			.script()
			.and_then(Path::extension)
			.is_some_and(|ext| ext.eq_ignore_ascii_case("luau"))
		{
			Kind::Luau
		} else {
			Kind::Plan
		};
		let result = if let Some(fault) = tally.fault {
			Outcome::Fault(fault)
		} else if success {
			Outcome::Finished
		} else if stopped {
			Outcome::Stopped
		} else {
			Outcome::Failed
		};
		self.push(Summary {
			kind,
			result,
			location,
			targets,
			accepted: tally.accepted,
			captured: tally.captured,
		});
	}
}

#[derive(Default, Clone, Copy)]
pub(super) struct Tally {
	pub accepted: usize,
	pub captured: usize,
	pub fault:    Option<Fault>,
}

impl Record {
	fn draw(&self, doc: &mut Document, parent: NodeId) {
		let s = self.summary;
		let kind = match s.kind {
			Kind::Fill => tr!("snips.fill"),
			Kind::Send => tr!("snips.send"),
			Kind::Batch => tr!("snips.batch_kind"),
			Kind::Luau => "Luau".into(),
			Kind::Plan => tr!("snips.plan_kind"),
			Kind::Review if matches!(s.location, Some(Location::Line(_))) => "Luau".into(),
			Kind::Review => tr!("snips.review_kind"),
		};
		let result = match s.result {
			Outcome::Requested => tr!("snips.requested"),
			Outcome::Finished => tr!("snips.dispatched"),
			Outcome::Failed => tr!("snips.failed"),
			Outcome::Stopped => tr!("snips.halted"),
			Outcome::Fault(Fault::Blocked) => tr!("snips.check_failed"),
			Outcome::Fault(Fault::Rejected) => tr!("snips.declined"),
			Outcome::Fault(Fault::Unknown) => tr!("snips.unknown"),
		};
		let row = part(doc, parent, "ms-run");
		let heading = format!("{}   {kind} · {result}", self.at.strftime("%H:%M:%S"));
		text(doc, row, "ms-title", &heading);
		let mut detail = Vec::new();
		if let Some(location) = s.location {
			detail.push(location.label());
		}
		if s.targets != 0 {
			detail.push(format!("{} {}", tr!("snips.target_count"), s.targets));
			if matches!(s.kind, Kind::Batch | Kind::Plan | Kind::Luau) {
				detail.push(format!("{} {}", tr!("snips.sent"), s.accepted));
				detail.push(format!("{} {}", tr!("snips.captured"), s.captured));
			}
		}
		if !detail.is_empty() {
			text(doc, row, "ms-meta", &detail.join(" · "));
		}
	}
}

pub(super) fn button_in(doc: &mut Document, row: NodeId, body: NodeId) {
	button(doc, row, body, "ms-history", &tr!("snips.history"), |doc, p| {
		show(doc, p);
		Ok(())
	});
}

fn show(doc: &mut Document, p: &Panel) {
	let journal = Journal::for_library(doc, &p.library);
	let records = journal.list();
	p.dialog.set_body(doc, |doc, body| {
		let bar = part(doc, body, "ms-row");
		p.back(doc, bar);
		text(doc, bar, "ms-title", &tr!("snips.history"));
		if !records.is_empty() {
			button(doc, bar, body, "ms-clear-history", &tr!("snips.clear_history"), move |doc, p| {
				journal.clear();
				show(doc, p);
				Ok(())
			});
		}
		text(doc, body, "ms-meta", &p.scope());
		text(doc, body, "ms-meta", &tr!("snips.history_hint"));
		let list = part(doc, body, "ms-results");
		if records.is_empty() {
			text(doc, list, "ms-meta", &tr!("snips.no_runs"));
		}
		for record in records {
			record.draw(doc, list);
		}
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scopes_survive_dialog_rebuild_and_never_cross_windows() {
		let window = Window::default();
		let global = Journal::new(window.clone(), "");
		let project = Journal::new(window.clone(), "A");
		project.single(false, true);
		global.single(true, false);
		assert_eq!(Journal::new(window.clone(), "A").list().len(), 1);
		assert!(Journal::new(window, "B").list().is_empty());
		assert!(Journal::new(Window::default(), "A").list().is_empty());
		global.clear();
		assert!(global.list().is_empty());
		assert_eq!(project.list()[0].summary.result, Outcome::Requested);
	}

	#[test]
	fn unconfirmed_input_is_not_reported_as_a_safe_stop() {
		let journal = Journal::new(Window::default(), "original");
		let plan =
			Plan::text(&Entry { text: "never retained".into(), ..Entry::default() }, true).unwrap();
		journal.finish(
			&plan,
			2,
			Tally { accepted: 1, captured: 0, fault: Some(Fault::Unknown) },
			Some(Location::Step(1)),
			false,
			true,
		);
		let report = journal.list()[0].summary;
		assert_eq!(report.result, Outcome::Fault(Fault::Unknown));
		assert_eq!(report.location, Some(Location::Step(1)));
		assert_eq!((report.targets, report.accepted), (2, 1));
	}

	#[test]
	fn newest_reports_replace_oldest_across_scopes() {
		let window = Window::default();
		let old = Journal::new(window.clone(), "old");
		old.single(true, true);
		let live = Journal::new(window, "");
		for i in 0..LIMIT {
			live.single(true, i != LIMIT - 1);
		}
		assert!(old.list().is_empty());
		let rows = live.list();
		assert_eq!(rows.len(), LIMIT);
		assert_eq!(rows[0].summary.result, Outcome::Fault(Fault::Blocked));
		assert_eq!(rows[1].summary.result, Outcome::Requested);
	}
}
