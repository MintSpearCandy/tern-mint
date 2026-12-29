use stencil_ui::{PointerButton, css::Property as P};

use super::*;

const WIDTH: u16 = 366;
const MIN: u16 = 264;
const MAX: u16 = 620;
const KEEP: u16 = 310;
const STYLE: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/mint-workbench.css");

impl Workbench {
	pub(in crate::view) fn room(&self) -> f32 {
		f32::from(self.room)
	}

	pub(in crate::view) fn has_focus(&self, doc: &Document) -> bool {
		self.visible > 0
			&& doc.focused().is_some_and(|id| {
				id == self.grip || doc.inclusive_ancestors(id).any(|n| n == self.host)
			})
	}
}

pub(in crate::view) fn install(app: &mut Tern) {
	if !super::super::mint::enabled() {
		return;
	}
	let root = app.stage.root();
	let d = &mut app.ui;
	stencil_kit::add_sheets(d, &[STYLE]);
	let label = tr!("workbench.title");
	let host = ui!(retain d,root=>
		<div class="tn-workbench" role="complementary" aria-label={label.as_ref()}/>
	);
	let grip = ui!(retain d,root=>
		<div class="mw-grip" role="separator" tabindex="0" aria-orientation="vertical"
			aria-label={label.as_ref()} aria-valuemin={u32::from(MIN)} aria-valuemax={u32::from(MAX)}/>
	);
	let w = &mut app.workbench;
	w.width = WIDTH;
	w.host = host;
	w.grip = grip;
	d.on_event(grip, EventKind::PointerDown, move |d, e| {
		if e.button != PointerButton::Primary {
			return;
		}
		e.prevent();
		e.stop();
		let x = e.x;
		d.set_pointer_capture(grip);
		d.add_class(grip, "dragging");
		defer(d, move |app| {
			let w = &mut app.workbench;
			w.drag = Some((x, w.visible, w.width));
		})
	});
	d.on_event(grip, EventKind::PointerMove, move |d, e| {
		if !d.has_class(grip, "dragging") {
			return;
		}
		let x = e.x;
		defer(d, move |app| {
			if let Some((origin, initial, _)) = app.workbench.drag {
				set_width(app, (f32::from(initial) + origin - x).round() as u16)
			}
		})
	});
	for kind in [EventKind::PointerUp, EventKind::LostPointerCapture, EventKind::PointerCancel] {
		d.on_event(grip, kind, move |d, _| {
			d.remove_class(grip, "dragging");
			defer(d, move |app| {
				if let Some((_, _, prev)) = app.workbench.drag.take()
					&& kind == EventKind::PointerCancel
				{
					set_width(app, prev)
				}
			})
		});
	}
	d.on_event(grip, EventKind::DblClick, |d, e| {
		e.stop();
		defer(d, |app| set_width(app, WIDTH))
	});
	d.on_event(grip, EventKind::KeyDown, |d, e| {
		let offset = match e.key {
			Some(Key::Left) => 16,
			Some(Key::Right) => -16,
			Some(Key::Home) => 0,
			_ => return,
		};
		e.prevent();
		e.stop();
		defer(d, move |app| {
			set_width(
				app,
				if offset == 0 {
					WIDTH
				} else {
					app.workbench.visible.saturating_add_signed(offset)
				},
			)
		})
	});
	d.on_event(host, EventKind::KeyDown, |d, e| {
		if e.key == Some(Key::Escape)
			&& d
				.focused()
				.is_none_or(|n| d.node(n).input().preedit().is_none())
		{
			e.prevent();
			e.stop();
			defer(d, |app| {
				if app.workbench.section == Section::Snippets && !app.workbench.search.is_empty() {
					app.workbench.search.clear();
					refresh(app)
				} else if app.workbench.room == 0 {
					toggle(app)
				} else {
					focus_term(app)
				}
			})
		}
	});
}

fn set_width(app: &mut Tern, w: u16) {
	app.workbench.width = w.clamp(MIN, MAX);
	app.render();
}

pub(in crate::view) fn toggle(app: &mut Tern) {
	if !super::super::mint::enabled() || !super::super::inspector_dock::supported(app) {
		return;
	}
	let w = &mut app.workbench;
	w.open = !w.open;
	if w.open {
		let root = w.root.clone();
		reload(app, root);
	} else {
		refresh(app);
	}
}

/// Never resize an already narrow terminal to just a few columns. Cover it
/// with a dismissible rail until the window can hold both surfaces again.
fn fit(full: f32, width: u16) -> (u16, u16) {
	if !full.is_finite() || full < 1.0 {
		return (0, 0);
	}
	let full = full.floor() as u16;
	let width = width.clamp(MIN, MAX);
	if full < MIN + KEEP {
		(width.min(full), 0)
	} else {
		let shown = width.min(full - KEEP);
		(shown, shown)
	}
}

pub(in crate::view) fn sync(app: &mut Tern, full: f32, inspector: bool) {
	let w = &app.workbench;
	if !w.open && w.visible == 0 {
		return;
	}
	let show = w.open
		&& !inspector
		&& !app.session.is_locked(app.session.space)
		&& super::super::inspector_dock::supported(app);
	let (visible, room) = if show { fit(full, w.width) } else { (0, 0) };
	let focused = w.has_focus(&app.ui);
	let w = &mut app.workbench;
	if visible != w.visible || room != w.room {
		let doc = &mut app.ui;
		let on = visible > 0;
		if !inspector && room != w.room {
			doc.style(app.stage.root())
				.set(P::MarginRight, f32::from(room));
		}
		if on {
			doc.style(w.host).set(P::Width, f32::from(visible));
			doc.set_attr(w.grip, "aria-valuenow", u32::from(visible));
		} else {
			w.remember(doc);
			w.dirty = true;
			clear(doc, w.host);
			w.drag = None;
			doc.remove_class(w.grip, "dragging");
		}
		doc.toggle_class(w.host, "on", on);
		doc.toggle_class(w.host, "overlay", on && room == 0);
		doc.toggle_class(w.grip, "on", room > 0);
		if w.visible == 0 {
			w.dirty = true
		}
		w.visible = visible;
		w.room = room;
		let bar = super::super::tabbar::bar(app);
		let w = &mut app.workbench;
		if w.toggle.is_none_or(|n| !app.ui.contains(n)) {
			w.toggle = app
				.ui
				.query_all_in(bar, "[data-role=terminal-workbench]")
				.ok()
				.and_then(|v| v.first().copied());
		}
		if let Some(btn) = w.toggle {
			app.ui
				.set_attr(btn, "aria-pressed", if on { "true" } else { "false" });
			app.ui.toggle_class(btn, "on", on);
		}
		if !on && focused {
			focus_term(app)
		}
	}
	if visible == 0 {
		return;
	}
	let addr = Address::focused(app);
	let ready = addr.is_some_and(|a| mint_channels::input_ready(app, a.pane));
	let pane = app.session.focus_id();
	let locale = stencil_i18n::revision();
	let syncing = (
		app.session.broadcasting(),
		app.session
			.nav
			.sync_input
			.as_ref()
			.is_some_and(|g| g.active),
		app.session.panes.len(),
	);
	let w = &mut app.workbench;
	if w.ready != ready {
		w.ready = ready;
		if app.ui.contains(w.status) {
			app.ui.toggle_class(w.status, "ready", ready);
		}
		if matches!(w.section, Section::Log | Section::Tools) {
			w.dirty = true;
		}
	}
	if let Some(editor) = w.editor
		&& !editor.is_open(&app.ui)
	{
		w.editor = None;
		if let Some(group) = w.saved_scene.take() {
			w.select(&app.ui, group);
		}
		let root = w.root.clone();
		reload(app, root);
		return;
	}
	if w.dirty
		|| w.last != addr
		|| w.locale != locale
		|| w.pane != pane
		|| (w.section == Section::Sync && w.sync_state != syncing)
	{
		w.last = addr;
		w.locale = locale;
		w.pane = pane;
		w.sync_state = syncing;
		draw(app);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn narrow_rail_overlays_without_reflow_then_restores_the_request() {
		for w in [0.0, 320., 390., 550., 575., 735., 1250.] {
			let (shown, reserved) = fit(w, 380);
			assert!(f32::from(shown) <= w);
			assert!(reserved == 0 || w - f32::from(reserved) >= f32::from(KEEP));
		}
		assert_eq!(fit(390., 410), (390, 0));
		assert_eq!(fit(650., 410), (340, 340));
		assert_eq!(fit(1250., 410), (410, 410));
		assert_eq!(fit(f32::NAN, 410), (0, 0));
	}
}
