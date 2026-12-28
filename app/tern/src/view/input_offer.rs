//! Explicit handoff after the daemon rejected keyboard or paste input.
//! No key is buffered. A toast, never a modal, is the first response.
use std::{rc::Rc, sync::Arc};

use stencil_i18n::tr;
use stencil_kit::{DialogHandle, ToastLevel, ToastSpec};
use stencil_ui::NodeId;
use stencil_window::system::{DialogResult, MessageBox, MessageKind};

use super::Tern;
use crate::session::{attach::InputConflict, hosts::native};

pub(super) struct Offer {
	target: Rc<Target>,
	stage:  Stage,
}

struct Target {
	conflict: InputConflict,
	owner:    NodeId,
	// Queued work must not outlive an invalidated offer.
	valid:    Arc<()>,
}

enum Stage {
	Notice(NodeId),
	Checking,
	Review(DialogHandle),
	Taking,
}

impl Target {
	fn current(&self, app: &Tern) -> bool {
		self.conflict.current(&app.session)
			&& app.ui.window_focused()
			&& !app.ui.occluded()
			&& !super::picker::is_open(app)
			&& !super::prefs::has_focus(app)
			&& app.stage.pane_root(self.conflict.pane) == Some(self.owner)
	}
}

fn clear(app: &mut Tern) {
	if let Some(offer) = app.daemon_ux.input.take() {
		match offer.stage {
			Stage::Notice(node) if app.ui.contains(node) => app.ui.remove(node),
			Stage::Review(dialog) if dialog.is_open(&app.ui) => dialog.close(&mut app.ui),
			_ => {},
		}
	}
}

/// A key held down updates neither the deadline nor the visible action.
/// Once dismissed, a new refused input can make a fresh offer.
pub(super) fn sync(app: &mut Tern) {
	let next = app.session.out.input_conflict.take();
	if let Some(active) = &app.daemon_ux.input {
		let keep = active.target.current(app)
			&& next
				.as_ref()
				.is_none_or(|c| c.grant == active.target.conflict.grant)
			&& !matches!(active.stage, Stage::Notice(n) if !app.ui.contains(n));
		if keep {
			return;
		}
		clear(app);
	}
	let Some(conflict) = next else { return };
	let Some(owner) = app.stage.pane_root(conflict.pane) else {
		return;
	};
	let target = Rc::new(Target { conflict, owner, valid: Arc::new(()) });
	if !target.current(app) {
		return;
	}
	let toast = ToastSpec {
		level: ToastLevel::Warning,
		text: &tr!("stage.input.busy"),
		sub: &tr!("stage.input.dropped"),
		..Default::default()
	};
	let weak = Rc::downgrade(&target);
	if let Some(node) = toast.action(&mut app.ui, &tr!("stage.input.review"), "", move |doc| {
		let weak = weak.clone();
		super::defer(doc, move |app| {
			if let Some(target) = weak.upgrade() {
				request(app, &target, false);
			}
		});
	}) {
		app.ui.add_class(node, "tn-input-offer");
		app.daemon_ux.input = Some(Offer { target, stage: Stage::Notice(node) });
	}
}

fn request(app: &mut Tern, target: &Rc<Target>, take: bool) {
	if !target.current(app) {
		return clear(app);
	}
	let Some(offer) = &mut app.daemon_ux.input else {
		return;
	};
	match (&offer.stage, take) {
		(Stage::Notice(_), false) => offer.stage = Stage::Checking,
		(Stage::Review(_), true) => offer.stage = Stage::Taking,
		_ => return,
	}
	let weak = Rc::downgrade(target);
	let valid = Arc::downgrade(&target.valid);
	let client = target.conflict.client.clone();
	let pane = native(target.conflict.pane);
	let grant = target.conflict.grant;
	let (tx, rx) = flume::bounded::<std::io::Result<bool>>(1);
	let wake = app.ui.receive(target.owner, rx, move |doc, result| {
		let weak = weak.clone();
		super::defer(doc, move |app| {
			let Some(target) = weak.upgrade() else { return };
			if !target.current(app) {
				return clear(app);
			}
			match result {
				Ok(true) if !take => review(app, &target),
				Ok(true) => finish(app, ToastLevel::Success, &tr!("stage.input.taken")),
				Ok(false) => finish(app, ToastLevel::Info, &tr!("stage.input.changed")),
				Err(_) => finish(app, ToastLevel::Error, &tr!("stage.input.failed")),
			}
		});
	});
	if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if valid.upgrade().is_none() {
			return;
		}
		let result = if take {
			// The daemon compares the original grant atomically with cancellation.
			client.take_over_input(pane, grant).map(|()| true)
		} else {
			client
				.input_lease(pane)
				.map(|current| current == Some(grant))
		};
		if tx.send(result).is_ok() {
			wake.wake();
		}
	})
	.is_err()
	{
		finish(app, ToastLevel::Error, &tr!("stage.input.failed"));
	}
}

fn finish(app: &mut Tern, level: ToastLevel, text: &str) {
	clear(app);
	stencil_kit::toast_level(&mut app.ui, level, text, "");
}

fn review(app: &mut Tern, target: &Rc<Target>) {
	// The user may have moved to a find field or a different prompt
	// during the asynchronous lease lookup. Never steal its focus.
	if app.ui.focused().is_some_and(|f| {
		app.ui
			.closest(f, ".mdl-layer,[aria-modal='true']")
			.is_some()
			|| (app.ui.closest(f, "input,textarea").is_some() && !app.ui.has_class(f, "tv-input"))
	}) {
		return clear(app);
	}
	let pane = native(target.conflict.pane).to_string();
	let message = MessageBox {
		kind: MessageKind::Warning,
		title: Some(tr!("stage.input.confirm", pane = &pane).into_owned()),
		message: tr!("stage.input.effect").into_owned(),
		buttons: vec![tr!("stage.ask.cancel").into_owned(), tr!("stage.input.take").into_owned()],
		default: 0,
		cancel: Some(0),
		..Default::default()
	};
	let weak = Rc::downgrade(target);
	let dialog = super::ask::drawn_handle(app, message, move |app, answer| {
		let Some(target) = weak.upgrade() else { return };
		if matches!(answer, DialogResult::Message { button: 1, .. }) {
			request(app, &target, true);
		} else {
			clear(app);
		}
	});
	if let Some(offer) = &mut app.daemon_ux.input {
		offer.stage = Stage::Review(dialog);
	}
}
