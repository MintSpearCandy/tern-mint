//! Session-local selection, exact preview and one-shot execution.
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

use super::{
	dispatch::{Cancellation, Event, Front, Gate, Request, stopped},
	*,
};
use crate::{
	mint_actions::timeline::health::Cause,
	mint_store::snippets::plan::{Action, Location, Plan},
};

fn background<T: Send + 'static>(
	doc: &mut Document,
	dialog: DialogHandle,
	job: impl FnOnce() -> Result<T> + Send + 'static,
	mut finish: impl FnMut(&mut Document, &mut Panel, T) + 'static,
) -> Result {
	let owner = doc.children(dialog.body)[0];
	let (tx, rx) = flume::bounded(1);
	let wake = doc.receive(owner, rx, move |doc, result: Result<T>| {
		if !dialog.is_open(doc) {
			return;
		}
		doc.remove_attr(dialog.body, "inert");
		match result {
			Ok(v) => {
				doc.with_node_state::<Panel, _>(dialog.body, |doc, p| finish(doc, p, v));
			},
			Err(e) => dialog.set_error(doc, Some(&e)),
		}
	});
	stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(job()).is_ok() {
			wake.wake();
		}
	})
	.map_err(|_| stopped())?;
	doc.set_attr(dialog.body, "inert", true);
	Ok(())
}

pub(super) fn describe(doc: &mut Document, body: NodeId, steps: &[Action]) {
	for (i, action) in steps.iter().enumerate() {
		let label = match action {
			Action::Capture => tr!("snips.capture"),
			Action::Wait(ms) => format!("{} · {ms} ms", tr!("snips.wait")).into(),
			Action::Input(_, true) => tr!("snips.send"),
			Action::Input(_, false) => tr!("snips.fill"),
		};
		text(doc, body, "ms-meta", &format!("{} · {label}", i + 1));
		if let Action::Input(value, _) = action {
			text(doc, body, "ms-code", value);
		}
	}
}

// Anchor callbacks to the dialog body. Only the variable-height details
// scroll, so the forward and back actions never move between steps.
pub(super) fn review_layout(doc: &mut Document, body: NodeId) -> (NodeId, NodeId) {
	let list = part(doc, body, "ms-review-list");
	let actions = part(doc, body, "ms-row");
	doc.add_class(actions, "ms-review-actions");
	(list, actions)
}

pub(super) fn review_buttons(doc: &mut Document, actions: NodeId) -> NodeId {
	let row = part(doc, actions, "ms-row");
	doc.add_class(row, "ms-review-buttons");
	row
}

fn review_back(doc: &mut Document, actions: NodeId, body: NodeId) {
	button(doc, actions, body, "ms-edit", &tr!("snips.back"), |doc, p| {
		p.edit(doc);
		Ok(())
	});
}

pub(super) fn review_steps(
	doc: &mut Document,
	body: NodeId,
	row: NodeId,
	plan: Plan,
	args: Vec<(String, String)>,
	context: suggest::Context,
) {
	button(doc, row, body, "ms-review-steps", &tr!("snips.targets"), move |doc, p| {
		choose(doc, p, plan.clone(), args.clone(), false, Some(context.clone()))
	});
}

pub(super) fn reference(doc: &mut Document, body: NodeId, entry: &Entry) {
	if !Plan::supported(entry) {
		if let Some(location) = Plan::invalid_step(entry) {
			text(
				doc,
				body,
				"ms-meta",
				&format!("{} · {}", location.label(), tr!("snips.unsupported")),
			);
		}
		text(doc, body, "ms-meta", &tr!("snips.readonly"));
		return;
	}
	if entry.linked() {
		text(doc, body, "ms-meta", &tr!("snips.linked"));
	}
	text(doc, body, "ms-meta", &tr!("snips.compile_hint"));
	let row = part(doc, body, "ms-row");
	if entry.can_suggest_steps() {
		let status = part(doc, body, "ms-meta");
		doc.add_class(status, "ms-copy-status");
		doc.set_attr(status, "hidden", true);
		button(doc, row, body, "ms-copy-ref", &tr!("step_ref.copy"), move |doc, p| {
			suggest::copy(doc, p, status)
		});
	}
	button(doc, row, body, "ms-plan", &tr!("snips.plan"), |doc, p| {
		let journal = history::Journal::for_library(doc, &p.library);
		let library = p.library.clone();
		let entry = p.entry.clone();
		background(
			doc,
			p.dialog,
			move || {
				library.current()?;
				let plan = Plan::prepare(&entry).map_err(|issue| journal.review(issue))?;
				let keys = plan.keys().map_err(|issue| journal.review(issue))?;
				Ok((plan, keys))
			},
			|doc, p, (plan, keys)| {
				let dialog = p.dialog;
				dialog.set_body(doc, |doc, body| {
					let row = part(doc, body, "ms-row");
					p.back(doc, row);
					text(doc, body, "ms-title", &p.entry.name);
					if let Some(path) = plan.script() {
						text(doc, body, "ms-meta", &path.display().to_string());
					}
					describe(doc, body, &plan.steps);
					let mut fields = Vec::new();
					if !keys.is_empty() {
						text(doc, body, "ms-meta", &tr!("snips.literal"));
					}
					for key in keys {
						let row = part(doc, body, "ms-row");
						let id = field(doc, row, "ms-param", &key, "");
						if key.starts_with("file:") {
							browse(doc, row, body, id, false);
						}
						fields.push((key, id));
					}
					let row = part(doc, body, "ms-row");
					let label = p.binding.label();
					let saved = plan.clone();
					let inputs = fields.clone();
					button(doc, row, body, "ms-plan-target", &label, move |doc, p| {
						let args = inputs
							.iter()
							.map(|(k, id)| (k.clone(), doc.input_value(*id).to_owned()))
							.collect();
						choose(doc, p, saved.clone(), args, true, None)
					});
					button(doc, row, body, "ms-many", &tr!("snips.targets"), move |doc, p| {
						let args = fields
							.iter()
							.map(|(k, id)| (k.clone(), doc.input_value(*id).to_string()))
							.collect();
						choose(doc, p, plan.clone(), args, false, None)
					});
				});
			},
		)
	});
}

pub(super) fn many(doc: &mut Document, bar: NodeId, body: NodeId, args: Vec<(String, String)>) {
	button(doc, bar, body, "ms-many", &tr!("snips.targets"), move |doc, _| {
		// Do not infer Enter from a text snippet.
		doc.remove(bar);
		intent(doc, body, args.clone(), false);
		Ok(())
	});
}

pub(super) fn intent(doc: &mut Document, body: NodeId, args: Vec<(String, String)>, saved: bool) {
	let row = part(doc, body, "ms-row");
	options(doc, body, row, args, saved, None);
	text(doc, body, "ms-meta", &tr!("snips.intent"));
}

pub(super) fn options(
	doc: &mut Document,
	body: NodeId,
	row: NodeId,
	args: Vec<(String, String)>,
	saved: bool,
	proposal: Option<suggest::Context>,
) {
	for enter in [false, true] {
		let proposal = proposal.clone();
		let args = args.clone();
		let (class, label) = if enter {
			("ms-all-send", tr!("snips.send"))
		} else {
			("ms-all-fill", tr!("snips.fill"))
		};
		button(doc, row, body, class, &label, move |doc, p| {
			choose(doc, p, Plan::text(&p.entry, enter)?, args.clone(), saved, proposal.clone())
		});
	}
}

fn choose(
	doc: &mut Document,
	p: &Panel,
	plan: Plan,
	args: Vec<(String, String)>,
	saved: bool,
	proposal: Option<suggest::Context>,
) -> Result {
	let tag = p.library.action_tag(&p.entry);
	let steps = plan
		.expand(&args)
		.map_err(|issue| history::Journal::for_library(doc, &p.library).review(issue))?;
	let dialog = p.dialog;
	let binding = p.binding.clone();
	let epoch = binding::epoch(doc);
	let library = p.library.clone();
	let anchor = doc.children(dialog.body)[0];
	defer(doc, move |app| {
		if !app.ui.contains(anchor) || !dialog.is_open(&app.ui) {
			return;
		}
		app.stage.reclaim_terms(&mut app.session);
		let session = &app.session;
		let name = session.current_space().name.clone();
		let Some(origin) = binding.origin.clone().filter(|origin| {
			epoch == binding::epoch(&app.ui)
				&& origin.current(app)
				&& session.current_host() == crate::session::hosts::LOCAL
				&& !super::holding(&name)
				&& snippets::safe(&name)
				&& plan.session.as_ref().is_none_or(|s| *s == name)
		}) else {
			dialog.set_error(&mut app.ui, Some(&tr!("snips.scope")));
			return;
		};
		if proposal.as_ref().is_some_and(|source| !source.current(app)) {
			dialog.set_error(&mut app.ui, Some(&tr!("action_ref.expired")));
			return;
		}
		let mut req = Request {
			tag,
			proposal,
			origin,
			window: session.window_key().to_owned(),
			space: session.space,
			name,
			plan,
			args,
			steps,
			library,
			targets: vec![],
		};
		if saved {
			let Some(chosen) = binding.targets(app) else {
				dialog.set_error(&mut app.ui, Some(&tr!("snip_target.again")));
				return;
			};
			req.targets = chosen;
			if let Err(e) = preview(&mut app.ui, dialog, req, None) {
				dialog.set_error(&mut app.ui, Some(&e));
			}
			return;
		}
		let targets = binding::candidates(app);
		dialog.set_body(&mut app.ui, |doc, body| {
			let (list, actions) = review_layout(doc, body);
			review_back(doc, actions, body);
			text(doc, list, "ms-title", &req.name);
			text(doc, list, "ms-meta", &tr!("snips.select"));
			let chosen = Rc::new(RefCell::new(Vec::new()));
			for target in targets {
				let row = part(doc, list, "ms-row");
				let selected = chosen.clone();
				let label = target.summary();
				let tooltip = target.label();
				let position = target.position;
				let pane = target.pane;
				let id = button(doc, row, body, "ms-target", &label, move |doc, _| {
					let mut list = selected.borrow_mut();
					if let Some(at) = list.iter().position(|v: &Target| v.pane == target.pane) {
						list.remove(at);
					} else if list.len() < 16 {
						list.push(target.clone());
					} else {
						return Err(tr!("snips.select").into_owned());
					}
					doc.set_attr(
						doc.children(row)[0],
						"aria-pressed",
						list.iter().any(|t| t.pane == target.pane).to_string(),
					);
					Ok(())
				});
				position.mark(doc, id);
				doc.set_attr(id, "title", tooltip);
				doc.set_attr(id, "data-pane", pane.to_string());
				doc.set_attr(id, "aria-pressed", "false");
			}
			let row = review_buttons(doc, actions);
			button(doc, row, body, "ms-check", &tr!("snips.preview"), move |doc, _| {
				let mut req = req.clone();
				req.targets = chosen.borrow().clone();
				if req.targets.is_empty() {
					return Err(tr!("snips.select").into_owned());
				}
				preview(doc, dialog, req, None)
			});
		});
	});
	Ok(())
}

// Re-check the library, expanded plan, original terminal identity and
// foreground before showing another one-shot confirmation.
fn preview(
	doc: &mut Document,
	dialog: DialogHandle,
	req: Request,
	expected: Option<Vec<Front>>,
) -> Result {
	// A retry is limited to the original untouched targets. Never turn a
	// failed retry into a fresh selection that widens its scope.
	let can_reselect = expected.is_none();
	let epoch = binding::epoch(doc);
	background(
		doc,
		dialog,
		move || {
			let front = req.inspect_all()?;
			if expected.is_some_and(|old| old != front) {
				return Err(tr!("snips.changed").into_owned());
			}
			Ok((req, front))
		},
		move |doc, p, (req, front)| {
			if binding::epoch(doc) != epoch {
				dialog.set_error(doc, Some(&tr!("snips.blocked")));
				return;
			}
			confirm(doc, p, req, front, can_reselect);
		},
	)
}

// Only chat-backed approvals subscribe to screen-only updates. The retained
// component lives on its own confirmation or run row, never on the window.
struct AgentApproval;
impl reactive::Reaction for AgentApproval {
	type Props = (DialogHandle, u64, ReplySource);

	const PHASE: reactive::Phase = reactive::Phase::Dialogs;
	const SCREENS: bool = true;

	fn react(
		app: &mut Tern,
		owner: NodeId,
		&(dialog, focus, source): &Self::Props,
		change: reactive::Change,
	) {
		if !owns_approval(&app.ui, owner, dialog) {
			return;
		}
		<Approval as reactive::Reaction>::react(app, owner, &(dialog, focus), change);
		if !source.current_screen(app, change) {
			expire(&mut app.ui, owner, dialog);
		}
	}
}

fn owns_approval(doc: &Document, owner: NodeId, dialog: DialogHandle) -> bool {
	doc.contains(owner)
		&& dialog.is_open(doc)
		&& doc
			.state::<VisibleApproval>(doc.root())
			.is_some_and(|v| v.owner == owner && v.dialog == dialog)
		&& doc
			.state::<Stop>(owner)
			.is_none_or(|s| s.0.requested().is_none())
}

fn expire(doc: &mut Document, owner: NodeId, dialog: DialogHandle) {
	if owns_approval(doc, owner, dialog) {
		revoke_with(doc, owner, Cause::Suggestion);
		dialog.set_error(doc, Some(&tr!("action_ref.expired")));
	}
}

fn watch(doc: &mut Document, owner: NodeId, dialog: DialogHandle, req: &Request) {
	doc.set_state(doc.root(), VisibleApproval { owner, dialog });
	if let Some(agent) = req.proposal.as_ref().and_then(suggest::Context::agent) {
		reactive::install::<AgentApproval>(doc, owner, (dialog, req.origin.focus, agent));
	} else {
		reactive::install::<Approval>(doc, owner, (dialog, req.origin.focus));
	}
}

fn approval_bar(
	doc: &mut Document,
	actions: NodeId,
	dialog: DialogHandle,
	req: &Request,
) -> NodeId {
	let bar = review_buttons(doc, actions);
	watch(doc, bar, dialog, req);
	bar
}

fn confirm(doc: &mut Document, p: &Panel, req: Request, front: Vec<Front>, can_reselect: bool) {
	let dialog = p.dialog;
	dialog.set_body(doc, |doc, body| {
		let (list, actions) = review_layout(doc, body);
		text(doc, list, "ms-title", &format!("{} · {}", req.name, p.scope()));
		if let Some(source) = &req.proposal {
			source.summary(doc, list);
		}
		if let Some(path) = req.plan.script() {
			text(doc, list, "ms-meta", &path.display().to_string());
		}
		for (key, value) in &req.args {
			text(doc, list, "ms-meta", &format!("{key} = {value}"));
		}
		let review = repeat::Review::capture(doc, &req);
		let mut repeated = false;
		for (n, (t, f)) in req.targets.iter().zip(&front).enumerate() {
			text(doc, list, "ms-title", &format!("{} · {}", target_number(n + 1), t.position.label()));
			if !t.title.is_empty() {
				let name = part(doc, list, "ms-review-name");
				doc.set_attr(name, "title", t.title.clone());
				doc.append_text(name, &t.title);
			}
			let dir = if t.pid == f.pid {
				t.cwd.clone()
			} else {
				format!("PID {} · {}", t.pid, t.cwd)
			};
			text(doc, list, "ms-meta", &dir);
			text(
				doc,
				list,
				"ms-meta",
				&format!("{} · PID {} · {}", tr!("snips.foreground"), f.pid, f.name),
			);
			if let Some(run) = review.as_ref().and_then(|r| r.previous(n)) {
				repeated = true;
				text(doc, list, "ms-repeat", &format!("{} · {run}", tr!("agent_repeat.attempted")));
			}
		}
		describe(doc, list, &req.steps);
		text(doc, list, "ms-meta", &tr!("snips.batch_warning"));
		if req.steps.iter().any(|s| matches!(s, Action::Input(..))) {
			text(doc, list, "ms-meta", &tr!("snips.reserve"));
		}
		review_back(doc, actions, body);
		let bar = approval_bar(doc, actions, dialog, &req);
		let label = if repeated {
			tr!("agent_repeat.confirm")
		} else {
			tr!("snips.confirm")
		};
		button(doc, bar, body, "ms-confirm", &label, move |doc, _| {
			let review = review.clone();
			let (req, front) = (req.clone(), front.clone());
			defer(doc, move |app| {
				if !dialog.is_open(&app.ui) || !app.ui.contains(bar) {
					return;
				}
				app.stage.reclaim_terms(&mut app.session);
				if req.steps.is_empty() || review.as_ref().is_some_and(repeat::Review::changed) {
					revoke(&mut app.ui, bar);
					dialog.set_error(&mut app.ui, Some(&tr!("snip_target.again")));
					return;
				}
				match gate(app, dialog, bar, &req, 0, 0) {
					Gate::WindowChanged if !app.ui.contains(bar) => return,
					Gate::Allow => {},
					Gate::TargetChanged(_) if can_reselect => {
						// A queued second click must not reuse the expired approval.
						// The replacement can only open a new, empty selection.
						let doc = &mut app.ui;
						revoke(doc, bar);
						let fresh = approval_bar(doc, actions, dialog, &req);
						dialog.set_error(doc, Some(&tr!("snip_reselect.changed")));
						button(doc, fresh, body, "ms-reselect", &tr!("snips.targets"), move |doc, p| {
							if p.library != req.library || p.binding.origin.as_ref() != Some(&req.origin) {
								return Err(tr!("snips.changed").into_owned());
							}
							choose(doc, p, req.plan.clone(), req.args.clone(), false, req.proposal.clone())
						});
						return;
					},
					Gate::TargetChanged(_) | Gate::WindowChanged => {
						revoke(&mut app.ui, bar);
						dialog.set_error(&mut app.ui, Some(&tr!("snip_target.again")));
						return;
					},
				}
				if let Err(e) = run(&mut app.ui, dialog, req, front, review) {
					dialog.set_error(&mut app.ui, Some(&e));
				}
			});
			Ok(())
		});
	});
}

struct Stop(Arc<Cancellation>, NodeId);

// Keep the result receiver alive for an in-flight command on focus loss.
// Removing the confirmation itself is sufficient before dispatch begins.
pub(super) fn revoke(doc: &mut Document, owner: NodeId) {
	revoke_with(doc, owner, Cause::Context);
}

fn revoke_with(doc: &mut Document, owner: NodeId, cause: Cause) {
	if let Some(stop) = doc.state::<Stop>(owner) {
		stop.0.request(cause);
		doc.set_text(stop.1, &tr!("run_health.stopping"));
		doc.set_attr(doc.children(owner)[0], "disabled", true);
		handoff::finish(doc, owner);
	} else {
		doc.remove(owner);
	}
}
impl Drop for Stop {
	fn drop(&mut self) {
		self.0.request(Cause::Closed);
	}
}

pub(super) fn can_stop(doc: &Document, owner: NodeId) -> bool {
	doc.contains(owner)
		&& doc
			.state::<VisibleApproval>(doc.root())
			.is_some_and(|v| v.owner == owner)
		&& doc
			.state::<Stop>(owner)
			.is_some_and(|s| s.0.requested().is_none())
}

pub(super) fn stop(doc: &mut Document, owner: NodeId) -> bool {
	if !can_stop(doc, owner) {
		return false;
	}
	let Some(Stop(cancel, current)) = doc.state::<Stop>(owner) else {
		return false;
	};
	if !cancel.request(Cause::User) {
		return false;
	}
	doc.set_text(*current, &tr!("run_health.stopping"));
	doc.set_attr(doc.children(owner)[0], "disabled", true);
	handoff::finish(doc, owner);
	true
}

fn gate(
	app: &mut Tern,
	dialog: DialogHandle,
	owner: NodeId,
	req: &Request,
	i: usize,
	n: usize,
) -> Gate {
	if !req.origin.current(app)
		|| app.session.space != req.space
		|| app.session.current_space().name != req.name
		|| app.session.window_key() != req.window
	{
		return Gate::WindowChanged;
	}
	// A queued gate can run before the next presentation of a reply edit.
	if let Some(source) = &req.proposal
		&& !source.current(app)
	{
		if source.from_agent() {
			expire(&mut app.ui, owner, dialog);
		}
		return Gate::WindowChanged;
	}
	let allowed = |t: &Target, first: bool| {
		Target::at(app, t.pane).is_some_and(|now| {
			now.key() == t.key() && now.position == t.position && (!first || &now == t)
		})
	};
	// A leading wait or capture must not consume the initial prompt check.
	// Check the full selection before the first write and identify the actual
	// stale sibling. Losing focus or a window never implicates a single row.
	let first_input = matches!(req.steps[i], Action::Input(..))
		&& !req.steps[..i]
			.iter()
			.any(|a| matches!(a, Action::Input(..)));
	let first = i == 0 || first_input;
	// Losing any member must stop subsequent writes to the rest. Do not
	// require an unchanged prompt after our own first input.
	if let Some(lost) = req
		.targets
		.iter()
		.position(|t| !t.key().present(&app.session))
	{
		return Gate::TargetChanged(lost);
	}
	if first && n == 0 {
		return req
			.targets
			.iter()
			.position(|t| !allowed(t, true))
			.map_or(Gate::Allow, Gate::TargetChanged);
	}
	if allowed(&req.targets[n], first) {
		Gate::Allow
	} else {
		Gate::TargetChanged(n)
	}
}

fn run(
	doc: &mut Document,
	dialog: DialogHandle,
	req: Request,
	front: Vec<Front>,
	review: Option<repeat::Review>,
) -> Result {
	let journal = history::Journal::for_library(doc, &req.library);
	let mut receipt = journal
		.batch(
			&req.plan,
			req.targets.len(),
			req.proposal
				.as_ref()
				.is_some_and(suggest::Context::from_agent),
		)
		.snippet(req.tag, req.proposal.as_ref().and_then(suggest::Context::parent));
	receipt
		.timeline
		.mark(crate::mint_actions::timeline::Phase::Admitted);
	let run_id = receipt.id();
	let cancel = Arc::new(Cancellation::new());
	// At most 32 steps × 16 terminals × (check + receipt), then a final report.
	let (tx, rx) = flume::bounded(2 * 32 * 16 + 1);
	let req = Arc::new(req);
	let mut signal = None;
	dialog.set_body(doc, |doc, body| {
		let row = part(doc, body, "ms-row");
		let status = part(doc, body, "ms-title");
		let current = doc.append_text(status, &tr!("snips.progress"));
		button(doc, row, body, "ms-stop", &tr!("snips.stop"), move |doc, _| {
			stop(doc, row);
			Ok(())
		});
		text(doc, row, "ms-meta", &run_id.to_string());
		let log = part(doc, body, "ms-results");
		let total = req
			.steps
			.iter()
			.filter(|a| !matches!(a, Action::Wait(_)))
			.count();
		let mut rows = req
			.targets
			.iter()
			.enumerate()
			.map(|(i, target)| receipts::Row::new(doc, log, target, i + 1, total))
			.collect::<Vec<_>>();
		let wait = part(doc, log, "ms-meta");
		let timer = doc.append_text(wait, "");
		let mut waiting = false;
		let reviewed = front.clone();
		watch(doc, row, dialog, &req);
		doc.set_state(row, Stop(cancel.clone(), current));
		let pending = cancel.clone();
		let live = req.clone();
		signal = Some(doc.receive(row, rx, move |doc, event| {
			if !dialog.is_open(doc) {
				return;
			}
			match event {
				Event::Check(i, n, reply) => {
					if waiting {
						doc.set_text(timer, "");
						waiting = false;
					}
					let live = live.clone();
					let pending = pending.clone();
					defer(doc, move |app| {
						if pending.requested().is_some() || reply.is_disconnected() {
							return;
						}
						let began = Instant::now();
						app.stage.reclaim_terms(&mut app.session);
						let verdict = if dialog.is_open(&app.ui) && app.ui.contains(row) {
							gate(app, dialog, row, &live, i, n)
						} else {
							Gate::WindowChanged
						};
						let _ = reply.try_send((verdict, began, Instant::now()));
					});
				},
				Event::Waiting(i, ms) => {
					waiting = true;
					doc.set_text(timer, &format!("{} · {} · {ms} ms", i + 1, tr!("snips.wait")));
				},
				Event::Done(i, n, captured) => {
					rows[n].record(doc, i, Ok(captured));
					if captured.is_none()
						&& live
							.proposal
							.as_ref()
							.is_some_and(suggest::Context::from_agent)
					{
						rows[n].offer(doc, dialog, row, n);
					}
				},
				Event::Failed(i, n, fault) => rows[n].record(doc, i, Err(fault)),
				Event::Final(result, ticket) => {
					ticket.arrived();
					handoff::finish(doc, row);
					let handoff = doc.take_state::<handoff::Choice>(row);
					doc.remove(row);
					doc.remove(wait);
					let can_restart = result.is_err()
						&& !matches!(pending.requested(), Some((Cause::Suggestion, _)))
						&& live.steps.iter().any(|op| matches!(op, Action::Input(..)));
					let untouched = rows.iter().map(|r| r.finish(doc)).collect::<Vec<_>>();
					let summary = result
						.err()
						.unwrap_or_else(|| tr!("snips.finished").into_owned());
					doc.set_text(current, &format!("{run_id} · {summary}"));
					let offer = can_restart && untouched.contains(&true);
					if offer {
						text(doc, body, "ms-meta", &tr!("snips.retry_help"));
					}
					let row = part(doc, body, "ms-row");
					button(doc, row, body, "ms-back", &tr!("snips.library"), |doc, p| {
						p.list(doc);
						Ok(())
					});
					history::button_in(doc, row, body);
					if let Some(choice) = handoff {
						choice.action(doc, dialog, row, &live);
					}
					if offer {
						let mut next = live.as_ref().clone();
						let (targets, expected): (Vec<_>, Vec<_>) = live
							.targets
							.iter()
							.zip(&reviewed)
							.zip(untouched)
							.filter(|(_, keep)| *keep)
							.map(|((target, front), _)| (target.clone(), front.clone()))
							.unzip();
						next.targets = targets;
						let label = format!("{} ({})", tr!("snips.review_again"), next.targets.len());
						button(doc, row, body, "ms-retry", &label, move |doc, _| {
							preview(doc, dialog, next.clone(), Some(expected.clone()))
						});
					}
				},
			}
		}));
	});
	let wake = signal.ok_or_else(stopped)?;
	stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		let tally = std::cell::Cell::new(history::Tally::default());
		let report = |event| {
			let mut progress = tally.get();
			match &event {
				Event::Done(_, _, None) => progress.accepted += 1,
				Event::Done(_, _, Some(_)) => progress.captured += 1,
				Event::Failed(_, _, fault) => progress.fault = Some(*fault),
				_ => {},
			}
			tally.set(progress);
			if tx.try_send(event).is_ok() {
				wake.wake();
			}
		};
		let mut step = None;
		let result = req.execute(
			&front,
			&cancel,
			&report,
			&mut step,
			&mut receipt.timeline,
			review.as_ref().map(|review| (review, run_id)),
		);
		let returned = Instant::now();
		receipt
			.timeline
			.health
			.returned(cancel.requested(), returned);
		receipt.timeline.worker_returned();
		let place = step.filter(|_| result.is_err()).map(Location::Step);
		let outcome =
			history::Outcome::batch(result.is_ok(), receipt.timeline.health.stop.map(|s| s.0));
		let ticket = receipt.timeline.health.ticket();
		receipt.finish(outcome, place, tally.get());
		let result = match (place, result) {
			(Some(location), Err(reason)) => Err(format!("{} · {reason}", location.label())),
			(_, result) => result,
		};
		report(Event::Final(result, ticket));
	})
	.map_err(|_| stopped())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn run_controls(doc: &mut Document, dialog: DialogHandle) -> (NodeId, Arc<Cancellation>) {
		let owner = part(doc, dialog.body, "ms-row");
		let stop = doc.create(Tag::Button);
		doc.append(owner, stop);
		let current = doc.append_text(dialog.body, "");
		let cancel = Arc::new(Cancellation::new());
		doc.set_state(owner, Stop(cancel.clone(), current));
		doc.set_state(doc.root(), VisibleApproval { owner, dialog });
		(owner, cancel)
	}

	#[test]
	fn suggestion_expiry_drops_only_its_confirmation_and_preserves_receipts() {
		let mut doc = Document::new();
		let root = doc.body();
		let dialog = Dialog::new("Test").open(&mut doc, root);
		let preview = part(&mut doc, dialog.body, "ms-row");
		doc.set_state(doc.root(), VisibleApproval { owner: preview, dialog });
		expire(&mut doc, preview, dialog);
		assert!(!doc.contains(preview));

		let (owner, first) = run_controls(&mut doc, dialog);
		let details = part(&mut doc, dialog.body, "ms-r-detail");
		handoff::offer(&mut doc, details, true, dialog, owner, 0);
		expire(&mut doc, owner, dialog);
		assert_eq!(first.requested().unwrap().0, Cause::Suggestion);
		assert!(doc.contains(owner) && doc.contains(details));
		assert!(doc.children(details).is_empty());
		assert!(!stop(&mut doc, owner));
		let (later, second) = run_controls(&mut doc, dialog);
		expire(&mut doc, owner, dialog);
		assert!(second.requested().is_none());
		assert!(stop(&mut doc, later));
		expire(&mut doc, later, dialog);
		assert_eq!(second.requested().unwrap().0, Cause::User);
	}

	#[test]
	fn late_suggestion_callback_cannot_revoke_the_next_visible_owner() {
		let mut doc = Document::new();
		let root = doc.body();
		let dialog = Dialog::new("Test").open(&mut doc, root);
		let (old, previous) = run_controls(&mut doc, dialog);
		let (owner, current) = run_controls(&mut doc, dialog);
		expire(&mut doc, old, dialog);
		assert!(previous.requested().is_none());
		assert!(current.requested().is_none());
		assert!(can_stop(&doc, owner));
	}

	#[test]
	fn stale_receipts_cannot_stop_a_later_batch_or_relabel_a_lost_window() {
		let mut doc = Document::new();
		let root = doc.body();
		let dialog = Dialog::new("Test").open(&mut doc, root);
		let (old, first) = run_controls(&mut doc, dialog);
		revoke(&mut doc, old);
		assert!(!stop(&mut doc, old));
		assert_eq!(first.requested().unwrap().0, Cause::Context);
		doc.remove(old);
		let (now, second) = run_controls(&mut doc, dialog);
		assert!(!stop(&mut doc, old));
		assert!(second.requested().is_none());
		assert!(stop(&mut doc, now));
		assert!(!stop(&mut doc, now));
		assert_eq!(second.requested().unwrap().0, Cause::User);
	}

	#[test]
	fn receipt_actions_exist_only_while_an_acknowledged_row_is_open_and_running() {
		let mut doc = Document::new();
		let root = doc.body();
		let dialog = Dialog::new("Test").open(&mut doc, root);
		let (owner, _) = run_controls(&mut doc, dialog);
		let details = part(&mut doc, dialog.body, "ms-r-detail");
		handoff::toggle(&mut doc, details, true);
		assert!(doc.children(details).is_empty());
		handoff::offer(&mut doc, details, true, dialog, owner, 1);
		assert_eq!(doc.children(details).len(), 1);
		handoff::toggle(&mut doc, details, false);
		assert!(doc.children(details).is_empty());
		handoff::toggle(&mut doc, details, true);
		assert_eq!(doc.children(details).len(), 1);
		let other = part(&mut doc, dialog.body, "ms-r-detail");
		handoff::offer(&mut doc, other, true, dialog, owner, 0);
		assert_eq!(doc.children(other).len(), 1);
		assert!(stop(&mut doc, owner));
		assert!(doc.children(other).is_empty());
		handoff::toggle(&mut doc, details, true);
		assert!(doc.children(details).is_empty());
	}
}
