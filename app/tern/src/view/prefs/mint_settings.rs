//! The local Mint profile's connection editor. The palette owns opening a
//! connection. Typing, picking a file or searching Settings never saves a
//! record.

use stencil_i18n::tr;
use stencil_kit::prefs::{self as kit, Prefs, actions, row, section};
use stencil_ui::{Document, EventKind, Key, NodeId, ScrollBehavior, Tag};
use stencil_window::system::{DialogResult, OpenDialog};

use super::{Page, with_model};
use crate::{
	mint_store::{self, Connection, Kind},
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
	current:  Target,
	others:   Vec<Target>,
	error:    String,
}

struct Target {
	value: Connection,
	// Keep intermediate input intact until the user submits.
	port:  String,
	baud:  String,
}

impl Target {
	fn blank(kind: Kind) -> Self {
		Self {
			value: Connection { kind, password: kind == Kind::Ssh, ..Connection::default() },
			port:  if matches!(kind, Kind::Ssh | Kind::Sftp) {
				"22".into()
			} else {
				String::new()
			},
			baud:  "115200".into(),
		}
	}

	fn edited(&self) -> Result<Connection, String> {
		let mut value = self.value.clone();
		if matches!(value.kind, Kind::Ssh | Kind::Sftp | Kind::Tcp) {
			value.port = self
				.port
				.trim()
				.parse()
				.ok()
				.filter(|p| *p != 0)
				.ok_or_else(|| tr!("mint_settings.port_hint").into_owned())?;
		}
		if value.kind == Kind::Serial {
			value.baud = self
				.baud
				.trim()
				.parse()
				.ok()
				.filter(|b| (50..=4_000_000).contains(b))
				.ok_or_else(|| tr!("mint_settings.baud_hint").into_owned())?;
		}
		if value.password {
			value.identity.clear();
			value.prompt = false;
		}
		Ok(value)
	}
}

impl Draft {
	fn open(current: Target, previous: Option<Connection>) -> State {
		State::Edit(Box::new(Self { previous, current, others: Vec::new(), error: String::new() }))
	}

	fn existing(mut value: Connection, copy: bool) -> State {
		let previous = if copy {
			value.id.clear();
			value.name.clear();
			None
		} else {
			Some(value.clone())
		};
		let current = Target { port: value.port.to_string(), baud: value.baud.to_string(), value };
		Self::open(current, previous)
	}

	// Only the name and group follow a protocol change. In particular, never
	// put a key path or a local database path in another protocol's host field.
	fn switch(&mut self, kind: Kind) {
		let mut next = self
			.others
			.iter()
			.position(|t| t.value.kind == kind)
			.map_or_else(|| Target::blank(kind), |i| self.others.swap_remove(i));
		next.value.name = std::mem::take(&mut self.current.value.name);
		next.value.group = std::mem::take(&mut self.current.value.group);
		self.others.push(std::mem::replace(&mut self.current, next));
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
	create_kind(doc, prefs, Kind::Ssh);
}

pub(super) fn create_kind(doc: &mut Document, prefs: Prefs, kind: Kind) {
	show(doc, prefs, Draft::open(Target::blank(kind), None));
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
) -> NodeId {
	let node = doc.create(Tag::Button);
	doc.add_class(node, "btn");
	doc.add_class(node, "sm");
	doc.add_class(node, class);
	doc.append_text(node, label);
	doc.append(ctl, node);
	doc.on_event(node, EventKind::Click, move |doc, _| click(doc));
	node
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
			let detail = row(doc, prefs, sec, &previous.name, &previous.summary());
			if let Some(parent) = doc.parent(detail) {
				doc.add_class(parent, "tn-mint-remove");
			}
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
			let ctl = actions(doc, prefs, sec, &item.name, &item.summary());
			if let Some(parent) = doc.parent(ctl) {
				doc.add_class(parent, "tn-mint-entry");
			}
			if !prefs.wide(doc) {
				kit::stack(doc, ctl);
			}
			let previous = item.clone();
			button(doc, ctl, "tn-mint-edit", &tr!("mint_settings.edit"), move |doc| {
				show(doc, prefs, Draft::existing(previous.clone(), false));
			});
			let previous = item.clone();
			button(doc, ctl, "tn-mint-copy", &tr!("mint_settings.copy"), move |doc| {
				show(doc, prefs, Draft::existing(previous.clone(), true));
			});
			let previous = item.clone();
			button(doc, ctl, "tn-mint-delete", &tr!("mint_settings.remove"), move |doc| {
				show(doc, prefs, State::Delete(previous.clone(), String::new()));
			});
		}
	}
}

struct Form<'a> {
	doc:    &'a mut Document,
	prefs:  Prefs,
	target: &'a mut Target,
	sec:    NodeId,
}

impl Form<'_> {
	fn field(
		&mut self,
		class: &str,
		label: &str,
		hint: &str,
		value: fn(&mut Target) -> &mut String,
	) -> NodeId {
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let ctl = row(doc, prefs, self.sec, label, hint);
		if !prefs.wide(doc)
			|| matches!(class, "tn-mint-identity" | "tn-mint-fingerprint")
			|| (class == "tn-mint-host" && matches!(self.target.value.kind, Kind::Web | Kind::Sqlite))
		{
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
		doc.set_input_value(input, value(self.target));
		doc.on_event(input, EventKind::Input, move |doc, _| {
			with_model(doc, prefs, |model| {
				if let State::Edit(draft) = &mut model.mint {
					doc.input_value(input).clone_into(value(&mut draft.current));
				}
			});
		});
		ctl
	}

	fn file(&mut self, class: &str, label: &str, hint: &str, value: fn(&mut Target) -> &mut String) {
		let ctl = self.field(class, label, hint, value);
		let title = label.to_owned();
		let prefs = self.prefs;
		button(self.doc, ctl, "tn-mint-browse", &tr!("mint_settings.browse"), move |doc| {
			choose_file(doc, prefs, ctl, title.clone(), value)
		});
	}

	fn choices(&mut self, label: &str) -> NodeId {
		let ctl = row(self.doc, self.prefs, self.sec, label, "");
		if !self.prefs.wide(self.doc) {
			kit::stack(self.doc, ctl);
		}
		self.doc.add_class(ctl, "tn-mint-choices");
		self.doc.set_attr(ctl, "role", "group");
		self.doc.set_attr(ctl, "aria-label", label.to_owned());
		ctl
	}

	fn choice(
		&mut self,
		ctl: NodeId,
		class: &'static str,
		label: &str,
		selected: bool,
		change: impl Fn(&mut Draft) + 'static,
	) {
		let prefs = self.prefs;
		let node = button(self.doc, ctl, class, label, move |doc| {
			if selected {
				return;
			}
			with_model(doc, prefs, |m| {
				if let State::Edit(draft) = &mut m.mint {
					draft.error.clear();
					change(draft);
				}
			});
			kit::refresh(doc, prefs);
			kit::sync(doc, prefs);
			if let Ok(nodes) = doc.query_all_in(prefs.target(doc), &format!(".{class}"))
				&& let Some(&node) = nodes.first()
			{
				doc.focus(node);
			}
		});
		self
			.doc
			.set_attr(node, "aria-pressed", selected.to_string());
		self.doc.toggle_class(node, "quiet", !selected);
	}

	fn protocol(&mut self) {
		let ctl = self.choices(&tr!("mint_settings.protocol"));
		let serial = tr!("mint_settings.serial");
		for (kind, class, label) in [
			(Kind::Ssh, "tn-mint-type-ssh", "SSH"),
			(Kind::Sftp, "tn-mint-type-sftp", "SFTP"),
			(Kind::Serial, "tn-mint-type-serial", serial.as_ref()),
			(Kind::Tcp, "tn-mint-type-tcp", "TCP"),
			(Kind::Web, "tn-mint-type-web", "Web"),
			(Kind::Sqlite, "tn-mint-type-sqlite", "SQLite"),
		] {
			self.choice(ctl, class, label, self.target.value.kind == kind, move |d| d.switch(kind));
		}
	}

	fn authentication(&mut self) {
		self.sec = form_section(self.doc, self.prefs, &tr!("mint_settings.security"));
		let ssh = self.target.value.kind == Kind::Ssh;
		if ssh {
			let ctl = self.choices(&tr!("mint_settings.method"));
			let password = self.target.value.password;
			self.choice(ctl, "tn-mint-password", &tr!("mint_settings.password"), password, |d| {
				d.current.value.password = true
			});
			self.choice(ctl, "tn-mint-key", &tr!("mint_settings.key"), !password, |d| {
				d.current.value.password = false
			});
		}
		if !ssh || !self.target.value.password {
			let hint = if ssh {
				"".into()
			} else {
				tr!("mint_settings.sftp_hint")
			};
			self.file("tn-mint-identity", &tr!("mint_settings.identity"), &hint, |d| {
				&mut d.value.identity
			});
			if ssh {
				self.passphrase();
			}
		}
		self.field(
			"tn-mint-fingerprint",
			&tr!("mint_settings.fingerprint"),
			&tr!("mint_settings.verify"),
			|d| &mut d.value.fingerprint,
		);
	}

	fn passphrase(&mut self) {
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let prompt = tr!("mint_settings.prompt");
		let ctl = row(doc, prefs, self.sec, &prompt, &tr!("mint_settings.prompt_hint"));
		let toggle = kit::switch_frame(doc, ctl, self.target.value.prompt, &prompt);
		doc.add_class(toggle, "tn-mint-prompt");
		doc.on_event(toggle, EventKind::Click, move |doc, _| {
			let checked = with_model(doc, prefs, |model| {
				let State::Edit(draft) = &mut model.mint else {
					return false;
				};
				let prompt = &mut draft.current.value.prompt;
				*prompt = !*prompt;
				*prompt
			});
			doc.toggle_class(toggle, "on", checked);
			doc.set_attr(toggle, "aria-checked", checked.to_string());
		});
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
	let mut form = Form { doc, prefs, target: &mut draft.current, sec };
	form.protocol();
	form.field("tn-mint-name", &tr!("mint_settings.name"), "", |d| &mut d.value.name);
	form.field(
		"tn-mint-group",
		&tr!("mint_settings.group"),
		&tr!("mint_settings.group_hint"),
		|d| &mut d.value.group,
	);
	let kind = form.target.value.kind;
	match kind {
		Kind::Ssh | Kind::Sftp | Kind::Tcp => {
			let host = if kind == Kind::Tcp {
				tr!("mint_settings.ip")
			} else {
				tr!("mint_settings.host")
			};
			form.field("tn-mint-host", &host, "", |d| &mut d.value.host);
			form.field("tn-mint-port", &tr!("mint_settings.port"), "", |d| &mut d.port);
			if kind != Kind::Tcp {
				form.field("tn-mint-user", &tr!("mint_settings.user"), "", |d| &mut d.value.user);
				form.authentication();
			}
		},
		Kind::Serial => {
			form.field("tn-mint-host", &tr!("mint_settings.device"), "COM1, COM2, …", |d| {
				&mut d.value.host
			});
			form.field("tn-mint-baud", &tr!("mint_settings.baud"), "", |d| &mut d.baud);
		},
		Kind::Web => {
			form.field("tn-mint-host", "URL", &tr!("mint_settings.url_hint"), |d| &mut d.value.host);
		},
		Kind::Sqlite => {
			form.file(
				"tn-mint-host",
				&tr!("mint_settings.database"),
				&tr!("mint_settings.readonly"),
				|d| &mut d.value.host,
			);
		},
	}
	let ctl = actions(form.doc, prefs, form.sec, "", "");
	cancel(doc, ctl, prefs);
	let save = button(doc, ctl, "tn-mint-save", &tr!("mint_settings.save"), move |doc| {
		let next = with_model(doc, prefs, |model| {
			let State::Edit(mut draft) = std::mem::take(&mut model.mint) else {
				return State::List;
			};
			match draft
				.current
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
	doc.add_class(save, "accent");
}

fn choose_file(
	doc: &mut Document,
	prefs: Prefs,
	ctl: NodeId,
	title: String,
	value: fn(&mut Target) -> &mut String,
) {
	defer(doc, move |app| {
		let dialog = OpenDialog { title: Some(title), ..OpenDialog::default() };
		app.system
			.open_dialog_then(dialog, move |app: &mut Tern, result| {
				let DialogResult::Open { files, .. } = result else {
					return;
				};
				let Some(path) = files.first() else { return };
				// A late picker result must not populate a different editor.
				if !app.ui.contains(ctl) || prefs.page::<Page>(&app.ui) != Some(Page::Mint) {
					return;
				}
				with_model(&app.ui, prefs, |m| {
					if let State::Edit(draft) = &mut m.mint {
						*value(&mut draft.current) = path.to_string_lossy().into_owned();
					}
				});
				kit::refresh(&mut app.ui, prefs);
				app.render();
			});
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn switch_preserves_input_without_mixing_protocols() {
		let State::Edit(mut draft) = Draft::open(Target::blank(Kind::Ssh), None) else {
			unreachable!()
		};
		draft.current.value.name = "Demo".into();
		draft.current.value.host = "example.org".into();
		draft.current.port.clear();
		draft.switch(Kind::Serial);
		assert!(draft.current.value.host.is_empty());
		draft.current.value.host = "COM4".into();
		draft.current.baud = "9600".into();
		let serial = draft.current.edited().unwrap();
		assert_eq!(serial.name, "Demo");
		assert_eq!(serial.baud, 9600);
		assert_eq!(serial.port, 0);
		draft.switch(Kind::Ssh);
		assert_eq!(draft.current.value.host, "example.org");
		assert!(draft.current.edited().is_err());
		draft.current.port = "2222".into();
		assert_eq!(draft.current.edited().unwrap().port, 2222);
		draft.switch(Kind::Serial);
		assert_eq!(draft.current.edited().unwrap(), serial);
	}

	#[test]
	fn duplicate_creates_new_record_and_password_mode_omits_key() {
		let original = Connection {
			id: "first".into(),
			name: "Demo".into(),
			identity: "test-key".into(),
			prompt: true,
			port: 22,
			..Connection::default()
		};
		let State::Edit(mut draft) = Draft::existing(original, true) else {
			unreachable!()
		};
		assert!(draft.previous.is_none());
		assert!(draft.current.value.name.is_empty());
		draft.current.value.password = true;
		let copy = draft.current.edited().unwrap();
		assert!(copy.id.is_empty());
		assert!(copy.identity.is_empty());
		assert!(!copy.prompt);
		draft.current.value.password = false;
		assert_eq!(draft.current.edited().unwrap().identity, "test-key");
	}
}
