//! A tool, chat reply or pasted request can suggest a saved snippet. The user
//! still owns the library, the target list, Enter and the final approval.
mod agent;
pub(in crate::view) use agent::Agent as ReplySource;
pub(super) use agent::Revision;

use super::*;
use crate::{mint_actions::RunId, mint_store::snippets::action::Preview};

#[derive(Clone)]
enum Source {
	Paste,
	Tool(RunId, String),
	Agent(agent::Agent),
}

#[derive(Clone)]
pub(super) struct Context {
	source: Source,
	tag:    u32,
	name:   String,
}

fn proposal(app: &Tern) -> Option<(RunId, String)> {
	let p = app.session.focused()?;
	p.mint_tool.as_ref()?;
	let observer = p.mint_reports.as_ref()?;
	observer.proposal(p.snippet_instance()?, p.term.as_ref()?.screen().surfaces())
}

impl Context {
	pub(super) fn current(&self, app: &Tern) -> bool {
		match &self.source {
			Source::Paste => true,
			Source::Tool(id, value) => {
				proposal(app).is_some_and(|(run, text)| run == *id && text == *value)
			},
			Source::Agent(agent) => agent.current(app),
		}
	}

	pub(super) fn parent(&self) -> Option<RunId> {
		match self.source {
			Source::Tool(id, _) => Some(id),
			_ => None,
		}
	}

	pub(super) fn agent(&self) -> Option<ReplySource> {
		match self.source {
			Source::Agent(source) => Some(source),
			_ => None,
		}
	}

	pub(super) fn from_agent(&self) -> bool {
		self.agent().is_some()
	}

	pub(super) fn summary(&self, doc: &mut Document, body: NodeId) {
		let from = match self.source {
			Source::Tool(id, _) => format!("{} {id}", tr!("action_ref.tool")),
			Source::Agent(agent) => {
				format!("{} · {}", agent.label(), tr!("agent_review.untrusted"))
			},
			Source::Paste => tr!("action_ref.pasted").into_owned(),
		};
		text(doc, body, "ms-title", &self.name);
		text(doc, body, "ms-meta", &format!("{from} · {} {:08x}", tr!("action_ref.label"), self.tag));
	}
}

pub(super) fn copy(doc: &mut Document, p: &Panel, status: NodeId) -> Result {
	let saved = p.selected.and_then(|i| p.library.rows.get(i));
	if saved != Some(&p.entry) {
		return Err(tr!("action_ref.save").into_owned());
	}
	p.library.current()?;
	let raw = p.library.template(&p.entry)?;
	let tag = p
		.library
		.action_tag(&p.entry)
		.ok_or_else(|| tr!("action_ref.invalid").into_owned())?;
	let anchor = doc.children(p.dialog.body)[0];
	let dialog = p.dialog;
	defer(doc, move |app| {
		if !app.ui.contains(anchor) || !dialog.is_open(&app.ui) {
			return;
		}
		app.session.out.copy(raw);
		let doc = &mut app.ui;
		if doc.contains(status) {
			doc.remove_attr(status, "hidden");
			doc.set_text(status, &format!("{} · {tag:08x}", tr!("action_ref.copied")));
		}
		app.render();
	});
	Ok(())
}

fn review(doc: &mut Document, p: &mut Panel, raw: &str, source: Source) -> Result {
	p.library.current()?;
	let request = match &source {
		Source::Agent(_) => p.library.resolve_agent(raw)?,
		Source::Paste | Source::Tool(..) => p.library.resolve(raw)?,
	};
	p.selected = Some(request.index);
	p.entry = p.library.rows[request.index].clone();
	let context = Context { source, tag: request.tag, name: p.entry.name.clone() };
	p.dialog.set_body(doc, |doc, body| {
		let (list, actions) = batch::review_layout(doc, body);
		p.back(doc, actions);
		let row = batch::review_buttons(doc, actions);
		context.summary(doc, list);
		let scope = if p.entry.group.is_empty() {
			p.scope()
		} else {
			format!("{} · {}", p.scope(), p.entry.group)
		};
		text(doc, list, "ms-meta", &scope);
		for (key, value) in &request.args {
			text(doc, list, "ms-meta", &format!("{key} = {value}"));
		}
		match request.preview {
			Preview::Text(value) => {
				text(doc, list, "ms-code", &value);
				text(doc, list, "ms-meta", &tr!("action_ref.check"));
				text(doc, list, "ms-meta", &tr!("snips.intent"));
				batch::options(doc, body, row, request.args, false, Some(context));
			},
			Preview::Steps { plan, expanded } => {
				text(doc, list, "ms-meta", &tr!("step_ref.review"));
				batch::describe(doc, list, &expanded);
				batch::review_steps(doc, body, row, plan, request.args, context);
			},
		}
	});
	Ok(())
}

fn paste(doc: &mut Document, p: &Panel) {
	p.dialog.set_body(doc, |doc, body| {
		let top = part(doc, body, "ms-row");
		p.back(doc, top);
		text(doc, body, "ms-title", &p.scope());
		text(doc, body, "ms-meta", &tr!("action_ref.hint"));
		let input = field(doc, body, "ms-envelope", &tr!("action_ref.input"), "");
		let row = part(doc, body, "ms-row");
		button(doc, row, body, "ms-resolve", &tr!("action_ref.review"), move |doc, p| {
			let value = doc.input_value(input).to_owned();
			review(doc, p, &value, Source::Paste)
		});
		agent::choices(doc, p, input);
		doc.focus(input);
	});
}

pub(super) fn control(doc: &mut Document, row: NodeId, p: &Panel) {
	let body = p.dialog.body;
	let tool = p
		.binding
		.origin
		.as_ref()
		.is_some_and(binding::Origin::from_tool);
	if !tool
		&& p
			.library
			.rows
			.iter()
			.all(|e| e.name.is_empty() || (e.reference && !e.can_suggest_steps()))
	{
		return;
	}
	let label = if tool {
		tr!("action_ref.pull")
	} else {
		tr!("action_ref.request")
	};
	button(doc, row, body, "ms-request", &label, move |doc, p| {
		if !tool {
			paste(doc, p);
			return Ok(());
		}
		let anchor = doc.children(body)[0];
		let dialog = p.dialog;
		defer(doc, move |app| {
			if !app.ui.contains(anchor) || !dialog.is_open(&app.ui) {
				return;
			}
			app.stage.reclaim_terms(&mut app.session);
			let suggested = proposal(app);
			let doc = &mut app.ui;
			doc.with_node_state::<Panel, _>(body, |doc, p| {
				let Some((id, value)) = suggested else {
					dialog.set_error(doc, Some(&tr!("action_ref.missing")));
					return;
				};
				if let Err(e) = review(doc, p, &value, Source::Tool(id, value.clone())) {
					dialog.set_error(doc, Some(&e));
				}
			});
		});
		Ok(())
	});
}
