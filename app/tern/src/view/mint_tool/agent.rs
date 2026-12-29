//! An explicit handoff from one completed local chat to one saved Luau
//! tool. The opaque reference never selects fields or authorizes execution.
use std::cell::Cell;

use stencil_kit::{Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, Tag};

use super::{
	dialogs::{button, line, node, present, run_option},
	*,
};
use crate::{
	session::ToolOrigin,
	view::mint_snippets::{ReplySource, focus_epoch},
};

fn foreground(doc: &Document, h: DialogHandle) -> bool {
	h.is_open(doc)
		&& doc.window_focused()
		&& doc.top_layer() == Some(h.layer)
		&& doc.layer_allows(h.body)
		&& doc.visible(h.body)
}

pub(super) fn reference(doc: &mut Document, body: NodeId, h: DialogHandle, raw: String) {
	let group = node(doc, body, Tag::Div, "mt-row", "");
	let show = node(doc, group, Tag::Button, "btn sm mt-agent-ref", &tr!("mint_tool_agent.show"));
	doc.on_event(show, EventKind::Click, move |doc, _| {
		if !foreground(doc, h) {
			return;
		}
		doc.remove(show);
		let hint = node(doc, group, Tag::Div, "mt-note", &tr!("mint_tool_agent.reference_hint"));
		line(doc, group, "mt-command mt-agent-json", &raw);
		let raw = raw.clone();
		button(doc, group, "mt-agent-copy", &tr!("mint_tool_agent.copy"), move |doc| {
			let value = raw.clone();
			defer(doc, move |app| {
				if foreground(&app.ui, h) && app.ui.contains(hint) && app.session.window_focused {
					app.session.out.copy(value);
					app.ui.set_text(hint, &tr!("action_ref.copied"));
					app.render();
				}
			});
		});
	});
}

#[derive(Clone)]
pub(super) struct Approval {
	h:      DialogHandle,
	origin: ToolOrigin,
	source: ReplySource,
	epoch:  u64,
}

impl Approval {
	fn current(&self, app: &mut Tern) -> bool {
		// A blur and return can occur between any two asynchronous checks.
		if !foreground(&app.ui, self.h) || self.epoch != focus_epoch(&app.ui) {
			return false;
		}
		app.stage.reclaim_terms(&mut app.session);
		ToolOrigin::capture(&app.session).as_ref() == Some(&self.origin) && self.source.current(app)
	}

	fn changed(&self, app: &mut Tern) {
		if self.h.is_open(&app.ui) {
			self.h.set_body(&mut app.ui, |doc, body| {
				line(doc, body, "mt-change mt-agent-stale", &tr!("mint_tool_agent.stale"));
			});
		}
	}

	pub(super) fn finish(self, app: &mut Tern, ok: bool) -> bool {
		if !ok || !self.current(app) {
			self.changed(app);
			return false;
		}
		self.h.close(&mut app.ui);
		true
	}

	fn resolve(self, app: &mut Tern, menu: Rc<Menu>, anchor: NodeId) {
		if !app.ui.contains(anchor) {
			return;
		}
		if !menu.context.matches(app) || !self.current(app) {
			return self.changed(app);
		}
		let Some(entry) = self
			.source
			.selected_reply(app)
			.and_then(|raw| menu.lib.suggested(raw))
			.cloned()
		else {
			self
				.h
				.set_error(&mut app.ui, Some(&tr!("mint_tool_agent.invalid")));
			return;
		};
		loading(&mut app.ui, self.h);
		let ctx = menu.context.clone();
		let lib = menu.lib.clone();
		let project = ctx.project.clone();
		let file = entry.file.clone();
		work(
			app,
			&ctx,
			move || {
				lib.check(project.as_ref())?;
				tools::inspect(&file)
			},
			move |app, result| {
				let Ok(info) = result else {
					return self.changed(app);
				};
				if !self.current(app) || menu.lib.reference(&entry, &info).is_none() {
					return self.changed(app);
				}
				self.review(app, menu, entry, info);
			},
		);
	}

	fn review(self, app: &mut Tern, menu: Rc<Menu>, entry: Entry, info: Inspection) {
		let h = self.h;
		let allow = Rc::new(Cell::new(false));
		let placement = panels::Placement::new(app, menu.context.target);
		h.set_body(&mut app.ui, |doc, body| {
			let origin = format!(
				"Agent #{}  ·  {}  ·  A1/{}",
				self.source.pane,
				menu.scope(&entry),
				&info.stamp[..8]
			);
			line(doc, body, "mt-note mt-agent-from", &origin);
			let title = if entry.group.is_empty() {
				entry.title.clone()
			} else {
				format!("{} / {}", entry.group, entry.title)
			};
			line(doc, body, "mt-heading", &title);
			line(doc, body, "mt-file", &entry.file.display().to_string());
			let (name, cmd) = &info.actions[0];
			let action = node(doc, body, Tag::Div, "mt-action", "");
			line(doc, action, "mt-action-label", name);
			line(doc, action, "mt-command", cmd);
			line(doc, body, "mt-note", &tr!("mint_tool_agent.restrictions"));
			let grant = allow.clone();
			run_option(doc, body, move |value| grant.set(value));
			button(doc, body, "mt-agent-open accent", &tr!("mint_library.open"), move |doc| {
				if !foreground(doc, h) {
					return;
				}
				let approval = self.clone();
				let (menu, entry, placement) = (menu.clone(), entry.clone(), placement.clone());
				let read_only = !allow.get();
				loading(doc, h);
				defer(doc, move |app| {
					if !approval.current(app) || !menu.context.matches(app) {
						return approval.changed(app);
					}
					launch(app, menu, entry, read_only, placement, Some(approval));
				});
			});
		});
	}
}

fn loading(doc: &mut Document, h: DialogHandle) {
	h.set_error(doc, None);
	h.set_body(doc, |doc, body| {
		line(doc, body, "mt-note", &tr!("projects.loading"));
	});
}

pub(super) fn choose(app: &mut Tern, menu: Rc<Menu>) {
	app.stage.reclaim_terms(&mut app.session);
	let Some(origin) = ToolOrigin::capture(&app.session) else {
		return mint_blocks::error(app, &tr!("mint_tool_agent.terminal"));
	};
	let sources = ReplySource::available(app);
	let epoch = focus_epoch(&app.ui);
	let h = present(app, Dialog::new(tr!("mint_tool_agent.review")), "mt-agent");
	h.set_body(&mut app.ui, |doc, body| {
		let anchor = line(doc, body, "mt-note", &tr!("mint_tool_agent.hint"));
		if sources.is_empty() {
			line(doc, body, "mt-note", &tr!("agent_review.empty"));
		}
		for source in sources {
			let approval = Approval { source, origin: origin.clone(), h, epoch };
			let menu = menu.clone();
			button(doc, body, "mt-agent-source", &format!("Agent #{}", source.pane), move |doc| {
				let (approval, menu) = (approval.clone(), menu.clone());
				defer(doc, move |app| approval.resolve(app, menu, anchor));
			});
		}
	});
}
