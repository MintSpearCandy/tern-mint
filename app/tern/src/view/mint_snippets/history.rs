//! Render typed, window-local receipts. No runnable input or handle is
//! available to this view.
use super::*;
pub(super) use crate::mint_actions::{Journal, Outcome, Tally};
use crate::{
	mint_actions::{
		Action, Fault, Record, Run, Source,
		timeline::{HEAD, Phase},
	},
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

	pub(in crate::view) fn batch(&self, plan: &Plan, targets: usize, from_agent: bool) -> Run {
		let source = if from_agent {
			Source::Agent
		} else if plan.plain {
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

fn phase_name(phase: Phase) -> String {
	match phase {
		Phase::Admitted => tr!("run_inspect.admitted"),
		Phase::Worker => tr!("run_inspect.worker"),
		Phase::Lease => tr!("run_inspect.lease"),
		Phase::Check => tr!("run_inspect.check"),
		Phase::Allowed => tr!("run_inspect.allowed"),
		Phase::GateClosed => tr!("run_inspect.gateclosed"),
		Phase::GateTimeout => tr!("run_inspect.gatetimeout"),
		Phase::Wait => tr!("run_inspect.wait"),
		Phase::WaitDone => tr!("run_inspect.waitdone"),
		Phase::Send => tr!("run_inspect.send"),
		Phase::Accepted => tr!("run_inspect.accepted"),
		Phase::Refused => tr!("snips.declined"),
		Phase::Unconfirmed => tr!("snips.unknown"),
		Phase::Captured => tr!("run_inspect.captured"),
		Phase::Cancel => tr!("run_inspect.cancel"),
		Phase::Deadline => tr!("run_inspect.deadline"),
		Phase::Revoked => tr!("run_inspect.revoked"),
		Phase::LocalReleased => tr!("run_inspect.localreleased"),
		Phase::Running => tr!("run_inspect.running"),
		Phase::Replaced => tr!("run_inspect.replaced"),
		Phase::Detached => tr!("run_inspect.detached"),
		Phase::Lost => tr!("run_inspect.lost"),
		Phase::Finished => tr!("run_inspect.finished"),
	}
	.into_owned()
}

fn milliseconds(ms: u64) -> String {
	if ms == 0 {
		"<1 ms".to_owned()
	} else {
		format!("{ms} ms")
	}
}

impl crate::mint_actions::timeline::health::Health {
	fn tool_samples(&self, lines: &mut Vec<String>, script: bool) {
		let pump = &self.pump;
		if pump.samples != 0 {
			lines.push(tr!(
				"run_queue.host",
				peak = milliseconds(pump.longest.as_millis() as u64),
				backlog = pump.backlogged,
				samples = pump.samples
			));
		}
		let Some(q) = self.progress else {
			if script {
				lines.push(tr!("run_queue.absent").into_owned());
			}
			return;
		};
		lines.push(tr!(
			"run_queue.slot",
			writes = q.writes,
			replaced = q.overwritten,
			unread = u8::from(q.pending)
		));
		if let Some(ms) = q.peak_ms {
			lines.push(tr!("run_queue.wait", peak = milliseconds(u64::from(ms))));
		}
		lines.push(
			if q.waited {
				tr!("run_queue.waited")
			} else {
				tr!("run_queue.unconfirmed")
			}
			.into_owned(),
		);
	}

	fn explain(&self, lines: &mut Vec<String>) {
		use crate::mint_actions::timeline::health::{Cause, Delivery};
		let duration = |time: std::time::Duration| milliseconds(time.as_millis() as u64);
		if let Some((cause, wait)) = self.stop {
			let label = match cause {
				Cause::User => tr!("run_health.manual"),
				Cause::Context => tr!("run_health.context"),
				Cause::Suggestion => tr!("run_health.suggestion"),
				Cause::Closed => tr!("run_health.closed"),
				Cause::Revoked => tr!("run_health.revoked"),
			};
			lines.push(format!("{label} · {}", duration(wait)));
		}
		match self.delivery() {
			Some(Delivery::Handled(d)) => {
				lines.push(format!("{} · {}", tr!("run_health.final"), duration(d)))
			},
			Some(Delivery::Dropped) => lines.push(tr!("run_health.dropped").into_owned()),
			None => {},
		}
		if let Some(held) = self.held {
			lines.push(format!("{} · {}", tr!("run_health.held"), duration(held)));
		}
		if let Some(worker) = self.worker {
			lines.push(format!("{} · {}", tr!("run_health.worker"), duration(worker)));
		}
		for (key, value) in [
			(tr!("run_health.unanswered"), &self.unanswered),
			(tr!("run_health.queue"), &self.queue),
			(tr!("run_health.check"), &self.check),
			(tr!("run_health.reply"), &self.reply),
			(tr!("run_health.write"), &self.write),
		] {
			if value.count == 0 {
				continue;
			}
			let heading = if value.count == 1 {
				key.into_owned()
			} else {
				format!("{key} ×{} · {}", value.count, tr!("run_health.peak"))
			};
			lines.push(format!(
				"{heading} · {} · {} {} · {} {}",
				duration(value.longest),
				tr!("snips.step"),
				value.step,
				tr!("run_inspect.target"),
				value.target
			));
		}
	}
}

// Both entry points use the same snapshot. Build the clipboard text only
// from typed fields, without traversing the window, scope or terminal.
impl Record {
	fn labels(&self) -> (String, String, String) {
		let s = self.summary;
		let kind = match s.source {
			Source::Snippet if s.action == Action::Insert => tr!("snips.fill"),
			Source::Snippet => tr!("snips.send"),
			Source::Batch => tr!("snips.batch_kind"),
			Source::Agent => tr!("agent_review.origin"),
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
			Outcome::Revoked => tr!("run_inspect.revoked"),
			Outcome::Fault(Fault::Blocked) => tr!("snips.check_failed"),
			Outcome::Fault(Fault::Rejected) => tr!("snips.declined"),
			Outcome::Fault(Fault::Unknown) => tr!("snips.unknown"),
			Outcome::Exited(0) => tr!("action_run.success"),
			Outcome::Exited(code) => format!("{} {code}", tr!("action_run.exit")).into(),
			Outcome::NotStarted => tr!("action_run.not_started"),
			Outcome::Cancelled => tr!("action_run.cancelled"),
			Outcome::TimedOut => tr!("action_run.timed_out"),
			Outcome::Protocol => tr!("run_inspect.protocol"),
		};

		let heading = format!("{}   {kind} · {result}", self.at.strftime("%H:%M:%S"));
		let mut description = format!("{} · {}", s.action, s.id);
		if let Some(ms) = self.timeline.duration() {
			description.push_str(&format!(" · {} {}", tr!("run_inspect.elapsed"), milliseconds(ms)));
		}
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
			if matches!(s.source, Source::Agent | Source::Batch | Source::Plan | Source::Luau) {
				detail.push(format!("{} {}", tr!("snips.sent"), s.tally.accepted));
				detail.push(format!("{} {}", tr!("snips.captured"), s.tally.captured));
			}
		}
		(heading, description, detail.join(" · "))
	}

	fn notes(&self) -> String {
		let trace = &self.timeline;
		let mut lines = Vec::new();
		if trace.skipped != 0 {
			lines.push(format!("{} · {}", tr!("run_inspect.skipped"), trace.skipped));
		}
		if trace.duration().is_none() {
			lines.push(tr!("run_inspect.unmeasured").into_owned());
		}
		let s = self.summary;
		if matches!(s.source, Source::Tool | Source::PythonTool | Source::LuauTool) {
			if let Some(gap) = trace.health.report_gap {
				lines.push(format!(
					"{} · {} · {} {}",
					tr!("run_health.frames"),
					trace.health.frames,
					tr!("run_health.last"),
					milliseconds(gap.as_millis() as u64)
				));
			}
			trace
				.health
				.tool_samples(&mut lines, matches!(s.source, Source::PythonTool | Source::LuauTool));
			match s.result {
				Outcome::Fault(Fault::Unknown) => lines.push(tr!("run_health.missing").into_owned()),
				Outcome::Protocol => lines.push(tr!("run_health.invalid").into_owned()),
				_ => {},
			}
		} else {
			trace.health.explain(&mut lines);
		}
		for (i, p) in trace.points().enumerate() {
			if i == HEAD && trace.omitted > 0 {
				lines.push(format!("… {} · {}", tr!("run_inspect.gap"), trace.omitted));
			}
			let mut parts = Vec::new();
			if let Some(t) = p.ms {
				parts.push(format!("+{t} ms"));
			}
			if p.step > 0 {
				parts.push(format!("{} {}", tr!("snips.step"), p.step));
			}
			if p.target > 0 {
				parts.push(format!("{} {}", tr!("run_inspect.target"), p.target));
			}
			parts.push(phase_name(p.phase));
			lines.push(parts.join(" · "));
		}
		let boundary = match s.source {
			Source::Tool | Source::PythonTool | Source::LuauTool => tr!("run_inspect.tool"),
			Source::Agent | Source::Batch | Source::Luau | Source::Plan => tr!("run_inspect.batch"),
			_ => tr!("run_inspect.single"),
		};
		lines.push(boundary.into_owned());
		lines.join("\n")
	}

	fn draw(&self, doc: &mut Document, parent: NodeId) -> NodeId {
		let (heading, description, detail) = self.labels();
		let row = part(doc, parent, "ms-run");
		text(doc, row, "ms-title", &heading);
		let line = part(doc, row, "ms-row");
		text(doc, line, "ms-meta", &description);
		let toggle = control(doc, line, "ms-inspect");
		let label = doc.append_text(toggle, &tr!("run_inspect.details"));
		doc.set_attr(toggle, "aria-expanded", "false");
		if !detail.is_empty() {
			text(doc, row, "ms-meta", &detail);
		}
		let item = self.clone();
		doc.on_event(toggle, EventKind::Click, move |doc, event| {
			event.stop();
			if let Some(expanded) = doc
				.state::<Option<NodeId>>(toggle)
				.copied()
				.flatten()
				.filter(|id| doc.contains(*id))
			{
				doc.remove(expanded);
				doc.set_state(toggle, None::<NodeId>);
				doc.set_attr(toggle, "aria-expanded", "false");
				doc.set_text(label, &tr!("run_inspect.details"));
				return;
			}
			let expanded = part(doc, row, "ms-inspection");
			doc.set_state(toggle, Some(expanded));
			doc.set_attr(toggle, "aria-expanded", "true");
			doc.set_text(label, &tr!("run_inspect.less"));
			let copy = control(doc, expanded, "ms-copy-run");
			let copy_label = doc.append_text(copy, &tr!("run_inspect.copy"));
			let notes = item.notes();
			text(doc, expanded, "ms-meta", &notes);
			let summary = [heading.as_str(), description.as_str(), detail.as_str(), &notes]
				.into_iter()
				.filter(|s| !s.is_empty())
				.collect::<Vec<_>>()
				.join("\n");
			doc.on_event(copy, EventKind::Click, move |doc, event| {
				event.stop();
				let summary = summary.clone();
				defer(doc, move |app| {
					if !app.ui.contains(copy) {
						return;
					}
					app.session.out.copy(summary);
					app.ui.set_text(copy_label, &tr!("run_inspect.copied"));
					app.render();
				});
			});
		});
		row
	}
}

// Tool history has no snippet Panel. Keep these controls independent of it.
fn control(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let button = doc.create(Tag::Button);
	for c in ["btn", "sm", "ghost", class] {
		doc.add_class(button, c);
	}
	doc.append(parent, button);
	button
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
	if records.is_empty() {
		text(doc, body, "ms-meta", &tr!("snips.no_runs"));
		return;
	}
	let search = field(doc, body, "ms-run-search", &tr!("run_inspect.find"), "");
	let list = part(doc, body, "ms-results");
	let rows = records
		.iter()
		.map(|record| {
			let s = record.summary;
			let row = record.draw(doc, list);
			(row, s.id, s.proposed_by)
		})
		.collect::<Vec<_>>();
	let empty = part(doc, list, "ms-collapsed");
	text(doc, empty, "ms-meta", &tr!("run_inspect.none"));
	doc.on_event(search, EventKind::Input, move |doc, _| {
		let typed = doc.input_value(search).to_owned();
		let mut found = false;
		for &(row, id, parent) in &rows {
			let visible = id.matches(&typed, parent);
			if visible {
				doc.remove_class(row, "ms-collapsed");
			} else {
				doc.add_class(row, "ms-collapsed");
			}
			found |= visible;
		}
		if found {
			doc.add_class(empty, "ms-collapsed");
		} else {
			doc.remove_class(empty, "ms-collapsed");
		}
	});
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
