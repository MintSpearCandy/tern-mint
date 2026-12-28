//! The local Mint profile's connection editor. The palette owns opening a
//! terminal. Typing, picking a key or searching Settings never saves a record.

use stencil_i18n::tr;
use stencil_kit::prefs::{self as kit, Prefs, actions, row, section};
use stencil_ui::{Document, EventKind, Key, NodeId, ScrollBehavior, Tag};
use stencil_window::system::{DialogResult, OpenDialog};

use super::{Page, with_model};
use crate::{
	mint_store::{self, Connection},
	view::{Tern, defer},
};

pub(super) fn enabled() -> bool {
	crate::view::mint::enabled()
}

#[derive(Default)]
pub(super) enum State {
	#[default]
	List,
	Edit(Box<Draft>),
	Delete(Connection, String),
}

pub(super) struct Draft {
	previous: Option<Connection>,
	value:    Connection,
	// Keep invalid intermediate input intact until the user submits.
	port:     String,
	error:    String,
}

impl Draft {
	fn new(previous: Option<Connection>) -> Self {
		let value = previous
			.clone()
			.unwrap_or_else(|| Connection { port: 22, ..Connection::default() });
		Self { previous, port: value.port.to_string(), value, error: String::new() }
	}

	fn edited(&self) -> Result<Connection, String> {
		let port = self
			.port
			.trim()
			.parse::<u16>()
			.ok()
			.filter(|p| *p != 0)
			.ok_or_else(|| tr!("mint_settings.port_hint").into_owned())?;
		Ok(Connection { port, ..self.value.clone() })
	}
}

fn show(doc: &mut Document, prefs: Prefs, state: State) {
	with_model(doc, prefs, |m| m.mint = state);
	kit::refresh(doc, prefs);
	kit::sync(doc, prefs);
	if let Some(scroll) = super::scroller(doc, prefs) {
		doc.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	// Keep keyboard focus in the sheet after replacing its controls.
	let root = prefs.target(doc);
	if let Ok(nodes) =
		doc.query_all_in(root, ".tn-mint-name, .tn-mint-cancel, .tn-mint-add, .tn-mint-reload")
		&& let Some(&first) = nodes.first()
	{
		doc.focus(first);
	}
}

pub(super) fn create(doc: &mut Document, prefs: Prefs) {
	show(doc, prefs, State::Edit(Box::new(Draft::new(None))));
}

pub(super) fn back(doc: &mut Document, prefs: Prefs) -> bool {
	if prefs.page::<Page>(doc) != Some(Page::Mint)
		|| !prefs.query(doc).is_empty()
		|| with_model(doc, prefs, |m| matches!(m.mint, State::List))
	{
		return false;
	}
	show(doc, prefs, State::List);
	true
}

fn button(
	doc: &mut Document,
	ctl: NodeId,
	class: &str,
	label: &str,
	click: impl Fn(&mut Document) + 'static,
) {
	let node = doc.create(Tag::Button);
	doc.add_class(node, "btn");
	doc.add_class(node, "sm");
	doc.add_class(node, class);
	doc.append_text(node, label);
	doc.append(ctl, node);
	doc.on_event(node, EventKind::Click, move |doc, _| click(doc));
}

fn cancel(doc: &mut Document, ctl: NodeId, prefs: Prefs) {
	button(doc, ctl, "tn-mint-cancel", &tr!("mint_settings.cancel"), move |doc| {
		show(doc, prefs, State::List)
	});
}

// The sheet normally sends Escape from a focused input to its containing
// row. A connection form has its own cancel action before that navigation.
fn form_section(doc: &mut Document, prefs: Prefs, title: &str) -> NodeId {
	let rows = section(doc, prefs, title);
	doc.on_event(rows, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::Escape) && ev.mods == Default::default() {
			ev.stop();
			ev.prevent();
			back(doc, prefs);
		}
	});
	rows
}

fn error(doc: &mut Document, prefs: Prefs, issue: &str) {
	if !issue.is_empty() {
		let sec = form_section(doc, prefs, &tr!("mint_settings.error"));
		let slot = row(doc, prefs, sec, issue, "");
		if let Some(parent) = doc.parent(slot) {
			doc.add_class(parent, "tn-mint-error");
		}
	}
}

pub(super) fn build(doc: &mut Document, prefs: Prefs, state: &mut State) {
	if !enabled() {
		return;
	}
	// The kit builds every page during a global settings search. Don't load
	// identities, search private connection names or expose a partial form
	// there.
	if !prefs.query(doc).is_empty() {
		let sec = section(doc, prefs, &tr!("mint_settings.headline"));
		let ctl = actions(doc, prefs, sec, &tr!("mint_settings.title"), &tr!("mint_settings.lead"));
		button(doc, ctl, "tn-mint-manage", &tr!("mint_settings.search"), |doc| {
			defer(doc, |app| super::open_mint(app, false));
		});
		return;
	}
	match state {
		State::List => list(doc, prefs),
		State::Edit(draft) => editor(doc, prefs, draft),
		State::Delete(previous, issue) => {
			error(doc, prefs, issue);
			let sec = form_section(doc, prefs, &tr!("mint_settings.delete_title"));
			row(doc, prefs, sec, &previous.name, &address(previous));
			let ctl = actions(doc, prefs, sec, &previous.group, &tr!("mint_settings.delete_hint"));
			if !prefs.wide(doc) {
				kit::stack(doc, ctl);
			}
			cancel(doc, ctl, prefs);
			let previous = previous.clone();
			button(doc, ctl, "tn-mint-confirm", &tr!("mint_settings.confirm"), move |doc| {
				let next = match mint_store::delete(&previous) {
					Ok(()) => State::List,
					Err(message) => State::Delete(previous.clone(), message),
				};
				show(doc, prefs, next);
			});
		},
	}
}

fn address(item: &Connection) -> String {
	let host = if item.host.contains(':') {
		format!("[{}]", item.host)
	} else {
		item.host.clone()
	};
	format!("{}@{host}:{}", item.user, item.port)
}

fn list(doc: &mut Document, prefs: Prefs) {
	let mut entries = match mint_store::load() {
		Ok(entries) => entries,
		Err(message) => {
			let sec = section(doc, prefs, &tr!("mint_settings.error"));
			let ctl = actions(doc, prefs, sec, &message, "");
			button(doc, ctl, "tn-mint-reload", &tr!("mint_settings.reload"), move |doc| {
				show(doc, prefs, State::List)
			});
			return;
		},
	};
	let sec = section(doc, prefs, &tr!("mint_settings.saved"));
	let label = if entries.is_empty() {
		tr!("mint_settings.empty")
	} else {
		tr!("mint_settings.headline")
	};
	let ctl = actions(doc, prefs, sec, &label, "");
	if !prefs.wide(doc) {
		kit::stack(doc, ctl);
	}
	button(doc, ctl, "tn-mint-add", &tr!("mint_settings.add"), move |doc| create(doc, prefs));
	button(doc, ctl, "tn-mint-reload", &tr!("mint_settings.reload"), move |doc| {
		show(doc, prefs, State::List)
	});
	entries.sort_by_cached_key(|c| (c.group.to_lowercase(), c.group.clone(), c.name.to_lowercase()));
	for group in entries.chunk_by(|a, b| a.group == b.group) {
		let sec = section(doc, prefs, &group[0].group);
		for item in group {
			let ctl = actions(doc, prefs, sec, &item.name, &address(item));
			if let Some(parent) = doc.parent(ctl) {
				doc.add_class(parent, "tn-mint-entry");
			}
			if !prefs.wide(doc) {
				kit::stack(doc, ctl);
			}
			let previous = item.clone();
			button(doc, ctl, "tn-mint-edit", &tr!("mint_settings.edit"), move |doc| {
				show(doc, prefs, State::Edit(Box::new(Draft::new(Some(previous.clone())))));
			});
			let previous = item.clone();
			button(doc, ctl, "tn-mint-delete", &tr!("mint_settings.remove"), move |doc| {
				show(doc, prefs, State::Delete(previous.clone(), String::new()));
			});
		}
	}
}

struct Form<'a> {
	doc:   &'a mut Document,
	prefs: Prefs,
	draft: &'a mut Draft,
	sec:   NodeId,
}

impl Form<'_> {
	fn field(
		&mut self,
		class: &str,
		label: &str,
		hint: &str,
		value: fn(&mut Draft) -> &mut String,
	) -> NodeId {
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let ctl = row(doc, prefs, self.sec, label, hint);
		if !prefs.wide(doc) || matches!(class, "tn-mint-identity" | "tn-mint-fingerprint") {
			kit::stack(doc, ctl);
		}
		doc.add_class(ctl, "tn-mint-field");
		let input = doc.create(Tag::Input);
		doc.add_class(input, "pf-in");
		doc.add_class(input, class);
		doc.set_attr(input, "aria-label", label.to_owned());
		doc.set_attr(input, "autocomplete", "off");
		doc.set_attr(input, "spellcheck", "false");
		doc.append(ctl, input);
		doc.set_input_value(input, value(self.draft));
		doc.on_event(input, EventKind::Input, move |doc, _| {
			with_model(doc, prefs, |model| {
				if let State::Edit(draft) = &mut model.mint {
					doc.input_value(input).clone_into(value(draft));
				}
			});
		});
		ctl
	}
}

fn editor(doc: &mut Document, prefs: Prefs, draft: &mut Draft) {
	error(doc, prefs, &draft.error);
	let title = if draft.previous.is_some() {
		tr!("mint_settings.edit_title")
	} else {
		tr!("mint_settings.add")
	};
	let sec = form_section(doc, prefs, &title);
	let mut form = Form { doc, prefs, draft, sec };
	form.field("tn-mint-name", &tr!("mint_settings.name"), "", |d| &mut d.value.name);
	form.field(
		"tn-mint-group",
		&tr!("mint_settings.group"),
		&tr!("mint_settings.group_hint"),
		|d| &mut d.value.group,
	);
	form.field("tn-mint-host", &tr!("mint_settings.host"), "", |d| &mut d.value.host);
	form.field("tn-mint-port", &tr!("mint_settings.port"), "", |d| &mut d.port);
	form.field("tn-mint-user", &tr!("mint_settings.user"), "", |d| &mut d.value.user);
	let sec = form_section(form.doc, prefs, &tr!("mint_settings.security"));
	form.sec = sec;
	let key =
		form.field("tn-mint-identity", &tr!("mint_settings.identity"), "", |d| &mut d.value.identity);
	form.field(
		"tn-mint-fingerprint",
		&tr!("mint_settings.fingerprint"),
		&tr!("mint_settings.verify"),
		|d| &mut d.value.fingerprint,
	);
	button(doc, key, "tn-mint-browse", &tr!("mint_settings.browse"), move |doc| {
		choose_key(doc, prefs, key)
	});
	let prompt = tr!("mint_settings.prompt");
	let ctl = row(doc, prefs, sec, &prompt, &tr!("mint_settings.prompt_hint"));
	let toggle = kit::switch_frame(doc, ctl, draft.value.prompt, &prompt);
	doc.add_class(toggle, "tn-mint-prompt");
	doc.on_event(toggle, EventKind::Click, move |doc, _| {
		let checked = with_model(doc, prefs, |model| {
			let State::Edit(draft) = &mut model.mint else {
				return false;
			};
			draft.value.prompt = !draft.value.prompt;
			draft.value.prompt
		});
		doc.toggle_class(toggle, "on", checked);
		doc.set_attr(toggle, "aria-checked", checked.to_string());
	});
	let ctl = actions(doc, prefs, sec, &title, "");
	cancel(doc, ctl, prefs);
	button(doc, ctl, "tn-mint-save", &tr!("mint_settings.save"), move |doc| {
		let next = with_model(doc, prefs, |model| {
			let State::Edit(mut draft) = std::mem::take(&mut model.mint) else {
				return State::List;
			};
			match draft
				.edited()
				.and_then(|v| mint_store::save(draft.previous.as_ref(), v))
			{
				Ok(_) => State::List,
				Err(message) => {
					draft.error = message;
					State::Edit(draft)
				},
			}
		});
		show(doc, prefs, next);
	});
}

fn choose_key(doc: &mut Document, prefs: Prefs, key: NodeId) {
	defer(doc, move |app| {
		let dialog = OpenDialog {
			title: Some(tr!("mint_settings.identity").into_owned()),
			..OpenDialog::default()
		};
		app.system
			.open_dialog_then(dialog, move |app: &mut Tern, result| {
				let DialogResult::Open { files, .. } = result else {
					return;
				};
				let Some(path) = files.first() else { return };
				// A late picker result must not populate a different editor.
				if !app.ui.contains(key) || prefs.page::<Page>(&app.ui) != Some(Page::Mint) {
					return;
				}
				with_model(&app.ui, prefs, |m| {
					if let State::Edit(draft) = &mut m.mint {
						draft.value.identity = path.to_string_lossy().into_owned();
					}
				});
				kit::refresh(&mut app.ui, prefs);
				app.render();
			});
	});
}
