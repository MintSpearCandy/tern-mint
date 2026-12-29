//! Render typed, window-local receipts. No runnable input or handle is
//! available to this view.
use super::*;
pub(super) use crate::mint_actions::{Journal, Outcome, Tally};
use crate::{
	mint_actions::{Action, Fault, Record, Run, Source},
	mint_store::snippets::plan::{Action as Step, Issue, Location, Plan},
};

impl Journal {
	pub(in crate::view) fn for_library(doc: &mut Document, library: &Library) -> Self {
		Self::for_scope(doc, &library.root)
	}

	pub(in crate::view) fn single(&self, send: bool, requested: bool, tag: Option<u32>) {
		let action = if send { Action::Send } else { Action::Insert };
		let result = if requested {
			Outcome::Requested
		} else {
			Outcome::Fault(Fault::Blocked)
		};
		self
			.begin(Source::Snippet, action, 1)
			.snippet(tag, None)
			.finish(result, None, Tally::default());
	}

	pub(in crate::view) fn review(&self, issue: Issue) -> String {
		self.begin(Source::Preview, Action::Review, 0).finish(
			Outcome::Failed,
			issue.location,
			Tally::default(),
		);
		issue.into()
	}

	pub(in crate::view) fn batch(&self, plan: &Plan, targets: usize) -> Run {
		let source = if plan.plain {
			Source::Batch
		} else if plan
			.script()
			.and_then(Path::extension)
			.is_some_and(|ext| ext.eq_ignore_ascii_case("luau"))
		{
			Source::Luau
		} else {
			Source::Plan
		};
		let action = match plan.steps.as_slice() {
			[Step::Input(_, true)] => Action::Send,
			[Step::Input(_, false)] => Action::Insert,
			[Step::Capture] => Action::Capture,
			_ => Action::Steps,
		};
		self.begin(source, action, targets)
	}
}

impl Record {
	fn draw(&self, doc: &mut Document, parent: NodeId) {
		let s = self.summary;
		let kind = match s.source {
			Source::Snippet if s.action == Action::Insert => tr!("snips.fill"),
			Source::Snippet => tr!("snips.send"),
			Source::Batch => tr!("snips.batch_kind"),
			Source::Luau => "Luau".into(),
			Source::Plan => tr!("snips.plan_kind"),
			Source::Preview if matches!(s.location, Some(Location::Line(_))) => "Luau".into(),
			Source::Preview => tr!("snips.review_kind"),
			Source::Tool => tr!("action_run.tool"),
			Source::PythonTool => tr!("action_run.python"),
			Source::LuauTool => tr!("action_run.luau_tool"),
		};
		let result = match s.result {
			Outcome::Requested => tr!("snips.requested"),
			Outcome::Dispatched => tr!("snips.dispatched"),
			Outcome::Failed => tr!("snips.failed"),
			Outcome::Stopped => tr!("snips.halted"),
			Outcome::Fault(Fault::Blocked) => tr!("snips.check_failed"),
			Outcome::Fault(Fault::Rejected) => tr!("snips.declined"),
			Outcome::Fault(Fault::Unknown) => tr!("snips.unknown"),
			Outcome::Exited(0) => tr!("action_run.success"),
			Outcome::Exited(code) => format!("{} {code}", tr!("action_run.exit")).into(),
			Outcome::NotStarted => tr!("action_run.not_started"),
			Outcome::Cancelled => tr!("action_run.cancelled"),
			Outcome::TimedOut => tr!("action_run.timed_out"),
		};
		let row = part(doc, parent, "ms-run");
		let heading = format!("{}   {kind} · {result}", self.at.strftime("%H:%M:%S"));
		text(doc, row, "ms-title", &heading);
		text(doc, row, "ms-meta", &format!("{} · {}", s.action, s.id));
		let mut detail = Vec::new();
		if let Some(tag) = s.snippet {
			detail.push(format!("{} {tag:08x}", tr!("action_ref.label")));
		}
		if let Some(parent) = s.proposed_by {
			detail.push(format!("{} {parent}", tr!("action_ref.tool")));
		}
		if let Some(location) = s.location {
			detail.push(location.label());
		}
		if s.targets != 0 {
			detail.push(format!("{} {}", tr!("snips.target_count"), s.targets));
			if matches!(s.source, Source::Batch | Source::Plan | Source::Luau) {
				detail.push(format!("{} {}", tr!("snips.sent"), s.tally.accepted));
				detail.push(format!("{} {}", tr!("snips.captured"), s.tally.captured));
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
		draw(doc, body, records);
	});
}

fn draw(doc: &mut Document, body: NodeId, records: Vec<Record>) {
	text(doc, body, "ms-meta", &tr!("snips.history_hint"));
	let list = part(doc, body, "ms-results");
	if records.is_empty() {
		text(doc, list, "ms-meta", &tr!("snips.no_runs"));
	}
	for record in records {
		record.draw(doc, list);
	}
}

pub(in crate::view) fn tool_history(app: &mut Tern, journal: &Journal) {
	let subtitle = if journal.global() {
		tr!("snips.global")
	} else {
		tr!("snips.project")
	};
	let dialog = Dialog::new(tr!("snips.history"))
		.subtitle(subtitle)
		.no_cancel()
		.dismiss_on_backdrop()
		.open(&mut app.ui, app.regions.panel);
	let doc = &mut app.ui;
	doc.add_class(dialog.layer, "tn-mint-snippets");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	dialog.set_body(doc, |doc, body| draw(doc, body, journal.list()));
}
