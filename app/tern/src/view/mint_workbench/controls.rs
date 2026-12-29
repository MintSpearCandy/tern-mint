use std::rc::Rc;

use super::*;

pub(super) fn clear(d: &mut Document, id: NodeId) {
	for n in d.children(id).to_vec() {
		d.remove(n);
	}
}
pub(super) fn node(d: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let n = d.create(Tag::Div);
	d.add_classes(n, class);
	d.append(parent, n);
	n
}
pub(super) fn text(d: &mut Document, parent: NodeId, class: &str, label: &str) -> NodeId {
	let n = node(d, parent, class);
	d.append_text(n, label);
	n
}
pub(super) fn glyph(d: &mut Document, parent: NodeId, i: Icon) {
	ui!(retain d,parent=><span class="mw-glyph" aria-hidden="true"><Icon props={i}/></span>);
}

pub(super) fn tap(
	d: &mut Document,
	parent: NodeId,
	class: &str,
	handler: impl Fn(&mut Tern, NodeId) + 'static,
) -> NodeId {
	let n = d.create(Tag::Button);
	d.add_classes(n, class);
	d.append(parent, n);
	let handler = Rc::new(handler);
	d.on_event(n, EventKind::Click, move |d, e| {
		e.stop();
		if e.button == stencil_ui::PointerButton::Secondary {
			return;
		}
		let handler = handler.clone();
		defer(d, move |app| {
			if app.workbench.open && app.ui.contains(n) && app.ui.layer_allows(n) {
				handler(app, n);
			}
		})
	});
	n
}
pub(super) fn labeled(
	d: &mut Document,
	parent: NodeId,
	class: &str,
	i: Icon,
	title: &str,
	handler: impl Fn(&mut Tern, NodeId) + 'static,
) -> NodeId {
	let n = tap(d, parent, class, handler);
	glyph(d, n, i);
	text(d, n, "mw-cut", title);
	n
}
pub(super) fn icon(
	d: &mut Document,
	parent: NodeId,
	class: &str,
	i: Icon,
	title: &str,
	handler: impl Fn(&mut Tern, NodeId) + 'static,
) -> NodeId {
	let n = tap(d, parent, class, handler);
	d.add_class(n, "icon-btn");
	d.set_attr(n, "aria-label", title.to_owned());
	d.set_attr(n, "title", title.to_owned());
	glyph(d, n, i);
	n
}
pub(super) fn menu(
	label: impl Into<String>,
	icon: Icon,
	owner: NodeId,
	f: impl Fn(&mut Tern) + 'static,
) -> MenuItem {
	let f = Rc::new(f);
	MenuItem::new(label).lead(icon).on_click(move |d| {
		let f = f.clone();
		defer(d, move |app| {
			if app.workbench.open && app.ui.contains(owner) {
				f(app)
			}
		})
	})
}
pub(super) fn focus_term(app: &mut Tern) {
	app.ui.blur();
	stage::focus_grid(app);
}

pub(super) fn selected_value(doc: &Document, field: NodeId) -> Option<&str> {
	if !doc.contains(field) {
		return None;
	}
	let input = doc.node(field).input();
	if input.preedit().is_some() {
		return None;
	}
	let (a, b) = (input.anchor(), input.caret());
	let value = doc.input_value(field);
	Some(if a == b {
		value
	} else {
		&value[a.min(b)..a.max(b)]
	})
}

pub(super) fn copy_field(app: &mut Tern, field: NodeId) {
	if let Some(value) = selected_value(&app.ui, field).map(str::to_owned) {
		copy_text(app, value);
	}
}

pub(in crate::view) fn copy_text(app: &mut Tern, value: String) {
	if !value.is_empty() && app.ui.window_focused() && !app.session.is_locked(app.session.space) {
		app.system.set_clipboard(stencil_window::ClipboardData {
			text: Some(value),
			..stencil_window::ClipboardData::default()
		});
		stencil_kit::toast(&mut app.ui, &tr!("workbench.copied"), "");
	}
}

pub(super) fn head(d: &mut Document, parent: NodeId, label: &str) -> NodeId {
	let h = node(d, parent, "mw-head");
	text(d, h, "mw-heading mw-cut", label);
	h
}
pub(super) fn gap(d: &mut Document, parent: NodeId) {
	node(d, parent, "mw-space");
}

pub(super) fn search(
	d: &mut Document,
	parent: NodeId,
	class: &str,
	label: &str,
	value: &str,
) -> NodeId {
	let field = d.create(Tag::Input);
	d.add_classes(field, class);
	d.add_classes(field, "pf-in mw-query");
	d.set_attr(field, "aria-label", label.to_owned());
	d.set_attr(field, "placeholder", label.to_owned());
	d.set_attr(field, "autocomplete", "off");
	d.set_attr(field, "spellcheck", "false");
	d.append(parent, field);
	d.set_input_value(field, value);
	field
}
