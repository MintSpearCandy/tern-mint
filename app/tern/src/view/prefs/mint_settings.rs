//! Native Mint profile browser and editor. Keep private metadata out of
//! global settings search and persist only on explicit save.

use std::{
	collections::{BTreeMap, BTreeSet},
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_kit::{
	Dialog, DialogHandle, Menu, MenuItem,
	prefs::{self as kit, Prefs, actions, row, section},
};
use stencil_ui::{Document, EventKind, Key, NodeId, ScrollBehavior, Tag, css::Property as P};
use stencil_window::system::{DialogResult, OpenDialog};
use tern_icons::Icon;

use super::{Page, with_model};
use crate::{
	mint_store::{self, Connection, Kind},
	view::{Tern, defer, mint_blocks},
};

pub(super) fn enabled() -> bool {
	crate::view::mint::enabled()
}

#[derive(Default)]
pub(super) struct State {
	screen:  Screen,
	dialog:  Option<DialogHandle>,
	browser: Browser,
}

#[derive(Clone, Default)]
struct Browser {
	query:         String,
	folded:        BTreeSet<String>,
	// Search reveals matches without changing the normal tree.
	search_folded: BTreeSet<String>,
}

#[derive(Default)]
enum Screen {
	#[default]
	List,
	Edit(Box<Draft>),
	Delete(Box<Connection>, String),
	Move(MoveGroup),
}

struct Draft {
	previous: Option<Connection>,
	current:  Target,
	others:   Vec<Target>,
}

#[derive(Clone)]
struct Target {
	value:     Connection,
	// Keep intermediate input intact until the user submits.
	port:      String,
	baud:      String,
	keepalive: String,
	timeout:   String,
	advanced:  bool,
}

impl Target {
	fn blank(kind: Kind) -> Self {
		Self {
			value:     Connection { kind, password: kind == Kind::Ssh, ..Connection::default() },
			port:      if matches!(kind, Kind::Ssh | Kind::Sftp) {
				"22".into()
			} else {
				String::new()
			},
			baud:      "115200".into(),
			keepalive: if kind == Kind::Ssh {
				"30".into()
			} else {
				"0".into()
			},
			timeout:   "0".into(),
			advanced:  false,
		}
	}

	fn from_entry(value: Connection) -> Self {
		Self {
			port: value.port.to_string(),
			baud: value.baud.to_string(),
			keepalive: value.keepalive.to_string(),
			timeout: value.timeout.to_string(),
			advanced: false,
			value,
		}
	}

	// Show the effective key bindings for existing profiles without rewriting
	// an implicit default just because the editor was opened.
	fn enter(&self) -> &str {
		match self.value.enter.as_str() {
			"" => "cr",
			sequence => sequence,
		}
	}

	fn backspace(&self) -> &str {
		match self.value.backspace.as_str() {
			"" if self.value.kind == Kind::Serial => "bs",
			"" => "del",
			sequence => sequence,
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
			value.frame = value.frame.trim().to_ascii_uppercase();
			if !matches!(
				value.frame.as_bytes(),
				[] | [b'5'..=b'8', b'N' | b'O' | b'E' | b'M' | b'S', b'1' | b'2']
			) {
				return Err(tr!("mint_settings.frame_hint").into_owned());
			}
		}
		if value.kind == Kind::Ssh {
			value.keepalive = seconds(&self.keepalive, 3600)
				.ok_or_else(|| tr!("mint_settings.keepalive_hint").into_owned())?;
			value.timeout = seconds(&self.timeout, 120)
				.ok_or_else(|| tr!("mint_settings.timeout_hint").into_owned())?;
		} else {
			value.keepalive = 0;
			value.timeout = 0;
		}
		if value.password {
			value.identity.clear();
			value.prompt = false;
		}
		Ok(value)
	}
}

fn seconds(input: &str, max: u16) -> Option<u16> {
	input.trim().parse().ok().filter(|n| *n <= max)
}

impl Draft {
	fn open(current: Target, previous: Option<Connection>) -> Screen {
		Screen::Edit(Box::new(Self { previous, current, others: Vec::new() }))
	}

	fn existing(mut value: Connection, copy: bool) -> Screen {
		let previous = if copy {
			value.id.clear();
			value.name.clear();
			// A duplicate may point to an entirely different server.
			value.fingerprint.clear();
			None
		} else {
			Some(value.clone())
		};
		let current = Target::from_entry(value);
		Self::open(current, previous)
	}

	// Only descriptive fields follow a protocol change. In particular, never
	// put a key path or a local database path in another protocol's host field.
	fn switch(&mut self, kind: Kind) {
		let mut next = self
			.others
			.iter()
			.position(|t| t.value.kind == kind)
			.map_or_else(|| Target::blank(kind), |i| self.others.swap_remove(i));
		next.value.name = std::mem::take(&mut self.current.value.name);
		next.value.group = std::mem::take(&mut self.current.value.group);
		next.value.note = std::mem::take(&mut self.current.value.note);
		next.value.favorite = self.current.value.favorite;
		self.others.push(std::mem::replace(&mut self.current, next));
	}
}

impl State {
	pub(super) fn reset(&mut self, doc: &mut Document) {
		if let Some(handle) = self.dialog.take() {
			handle.close(doc);
		}
		*self = Self::default();
	}
}

// The list remains mounted behind the dialog. The kit owns focus trapping,
// Escape, keyboard activation and the fixed header and action row.
fn open_editor(doc: &mut Document, prefs: Prefs, draft: Box<Draft>) {
	let title = if draft.previous.is_some() {
		tr!("mint_settings.edit_title")
	} else {
		tr!("mint_settings.add")
	};
	let handle = Dialog::new(title)
		.cancel(tr!("mint_settings.cancel"))
		.primary(tr!("mint_settings.save"), move |doc| submit(doc, prefs))
		.on_close(move |doc| {
			with_model(doc, prefs, |model| {
				model.mint.dialog = None;
				model.mint.screen = Screen::List;
			});
		})
		.open(doc, prefs.root());
	const DIALOG: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/mint-dialog.css");
	doc.add_class(handle.layer, "tn-mint-modal");
	doc.attach_component_sheets(handle.layer, stencil_kit::DIALOG_HOST, &[DIALOG]);
	if let Some(save) = handle.primary {
		doc.add_class(save, "tn-mint-save");
	}
	if let Ok(nodes) = doc.query_all_in(handle.foot, ".mdl-cancel")
		&& let Some(&cancel) = nodes.first()
	{
		doc.add_class(cancel, "tn-mint-cancel");
	}
	with_model(doc, prefs, |model| {
		model.mint.dialog = Some(handle);
		model.mint.screen = Screen::Edit(draft);
	});
	rebuild(doc, prefs, "tn-mint-name");
}

fn rebuild(doc: &mut Document, prefs: Prefs, focus: &str) {
	let Some((handle, mut target)) = with_model(doc, prefs, |m| {
		let Screen::Edit(draft) = &m.mint.screen else {
			return None;
		};
		Some((m.mint.dialog?, draft.current.clone()))
	}) else {
		return;
	};
	handle.set_error(doc, None);
	handle.set_body(doc, |doc, body| editor(doc, prefs, &mut target, body));
	if let Ok(nodes) = doc.query_all_in(handle.body, &format!(".{focus}"))
		&& let Some(&node) = nodes.first()
	{
		doc.focus(node);
	}
}

fn submit(doc: &mut Document, prefs: Prefs) {
	let Some((handle, result, reveal)) = with_model(doc, prefs, |model| {
		let Screen::Edit(draft) = &mut model.mint.screen else {
			return None;
		};
		let handle = model.mint.dialog?;
		let result = draft
			.current
			.edited()
			.and_then(|v| mint_store::save(draft.previous.as_ref(), v));
		let reveal = draft.current.value.kind == Kind::Ssh
			&& !draft.current.advanced
			&& (seconds(&draft.current.keepalive, 3600).is_none()
				|| seconds(&draft.current.timeout, 120).is_none());
		if reveal {
			draft.current.advanced = true;
		}
		Some((handle, result, reveal))
	}) else {
		return;
	};
	match result {
		Ok(saved) => {
			with_model(doc, prefs, |model| {
				model.mint.dialog = None;
				model.mint.browser.reveal(&saved.group);
			});
			handle.close(doc);
			show(doc, prefs, Screen::List);
		},
		Err(message) => {
			if reveal {
				rebuild(doc, prefs, "tn-mint-advanced");
			}
			handle.set_error(doc, Some(&message));
			handle.shake(doc);
		},
	}
}

fn show(doc: &mut Document, prefs: Prefs, state: Screen) {
	if let Screen::Edit(draft) = state {
		open_editor(doc, prefs, draft);
		return;
	}
	with_model(doc, prefs, |m| m.mint.screen = state);
	kit::refresh(doc, prefs);
	kit::sync(doc, prefs);
	if let Some(scroll) = super::scroller(doc, prefs) {
		doc.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	// Keep keyboard focus in the sheet after replacing its controls.
	let root = prefs.target(doc);
	if let Ok(nodes) = doc.query_all_in(
		root,
		".tn-mint-name, .tn-mint-destination, .tn-mint-cancel, .tn-mint-add, .tn-mint-reload",
	) && let Some(&first) = nodes.first()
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

pub(super) fn prefill(doc: &mut Document, prefs: Prefs, mut value: Connection) {
	value.id.clear();
	show(doc, prefs, Draft::open(Target::from_entry(value), None));
}

pub(super) fn back(doc: &mut Document, prefs: Prefs) -> bool {
	if prefs.page::<Page>(doc) != Some(Page::Mint)
		|| !prefs.query(doc).is_empty()
		|| with_model(doc, prefs, |m| matches!(m.mint.screen, Screen::List))
	{
		return false;
	}
	if let Some(handle) = with_model(doc, prefs, |m| m.mint.dialog) {
		handle.dismiss(doc);
	} else {
		show(doc, prefs, Screen::List);
	}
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
		show(doc, prefs, Screen::List)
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
	match &mut state.screen {
		Screen::List | Screen::Edit(_) => list(doc, prefs, &state.browser),
		Screen::Move(group) => move_editor(doc, prefs, group),
		Screen::Delete(previous, issue) => {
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
					Ok(()) => Screen::List,
					Err(message) => Screen::Delete(previous.clone(), message),
				};
				show(doc, prefs, next);
			});
		},
	}
}

fn text_input(doc: &mut Document, ctl: NodeId, class: &str, label: &str, value: &str) -> NodeId {
	let input = doc.create(Tag::Input);
	doc.add_class(input, "pf-in");
	doc.add_class(input, class);
	doc.set_attr(input, "aria-label", label.to_owned());
	doc.set_attr(input, "autocomplete", "off");
	doc.set_attr(input, "spellcheck", "false");
	doc.append(ctl, input);
	doc.set_input_value(input, value);
	input
}

fn icon(
	doc: &mut Document,
	ctl: NodeId,
	class: &str,
	glyph: Icon,
	title: &str,
	click: impl Fn(&mut Document) + 'static,
) -> NodeId {
	let node = kit::EditableList::action(doc, ctl, glyph, title, title, click);
	doc.add_class(node, class);
	node
}

#[derive(Default)]
struct Group {
	children: BTreeMap<String, Group>,
	items:    Vec<usize>,
	count:    usize,
}

impl Group {
	fn filtered(entries: &[Connection], query: &str) -> Self {
		let query = stencil_i18n::search_key(query);
		let mut root = Self::default();
		for (index, item) in entries.iter().enumerate() {
			if !query.is_empty() {
				let key = stencil_i18n::search_key(&format!(
					"{} {} {} {}",
					item.group,
					item.name,
					item.summary(),
					item.note
				));
				if !query.split_whitespace().all(|term| key.contains(term)) {
					continue;
				}
			}
			let mut group = &mut root;
			for name in item.group.split('/') {
				group = group.children.entry(name.to_owned()).or_default();
				group.count += 1;
			}
			group.items.push(index);
		}
		root
	}
}

fn belongs(group: &str, path: &str) -> bool {
	group == path
		|| group
			.strip_prefix(path)
			.is_some_and(|suffix| suffix.starts_with('/'))
}

struct MoveGroup {
	entries: Rc<Vec<Connection>>,
	from:    String,
	to:      String,
	error:   String,
}

fn move_editor(doc: &mut Document, prefs: Prefs, group: &MoveGroup) {
	error(doc, prefs, &group.error);
	let sec = form_section(doc, prefs, &tr!("mint_settings.move"));
	let total = group
		.entries
		.iter()
		.filter(|e| belongs(&e.group, &group.from))
		.count();
	row(doc, prefs, sec, &group.from, &format!("{} · {total}", tr!("mint_settings.affected")));
	let label = tr!("mint_settings.destination");
	let ctl = row(doc, prefs, sec, &label, &tr!("mint_settings.move_hint"));
	kit::stack(doc, ctl);
	doc.add_class(ctl, "tn-mint-field");
	let input = text_input(doc, ctl, "tn-mint-destination", &label, &group.to);
	doc.on_event(input, EventKind::Input, move |doc, _| {
		with_model(doc, prefs, |m| {
			if let Screen::Move(group) = &mut m.mint.screen {
				doc.input_value(input).clone_into(&mut group.to);
			}
		});
	});
	let ctl = actions(doc, prefs, sec, "", "");
	cancel(doc, ctl, prefs);
	let apply = button(doc, ctl, "tn-mint-apply", &tr!("mint_settings.apply"), move |doc| {
		let next = with_model(doc, prefs, |m| {
			let Screen::Move(mut group) = std::mem::take(&mut m.mint.screen) else {
				return Screen::List;
			};
			match mint_store::move_group(&group.entries, &group.from, &group.to) {
				Ok(()) => {
					m.mint.browser.reveal(&group.to);
					Screen::List
				},
				Err(error) => {
					group.error = error;
					Screen::Move(group)
				},
			}
		});
		show(doc, prefs, next);
	});
	doc.add_class(apply, "accent");
}

impl Browser {
	fn folds(&mut self) -> &mut BTreeSet<String> {
		if self.query.trim().is_empty() {
			&mut self.folded
		} else {
			&mut self.search_folded
		}
	}

	fn reveal(&mut self, group: &str) {
		self.query.clear();
		self.search_folded.clear();
		self.folded.retain(|path| !belongs(group, path));
	}
}

#[derive(Clone)]
struct Tree {
	entries: Rc<Vec<Connection>>,
	prefs:   Prefs,
	rows:    NodeId,
}

impl Tree {
	fn draw(&self, doc: &mut Document, browser: &Browser) {
		// Only replace the results. The input, selection and IME stay live.
		for child in doc.children(self.rows).to_vec().into_iter().skip(1) {
			doc.remove(child);
		}
		let root = Group::filtered(&self.entries, &browser.query);
		if root.children.is_empty() {
			let empty = if self.entries.is_empty() {
				tr!("mint_settings.empty")
			} else {
				tr!("mint_settings.no_match")
			};
			row(doc, self.prefs, self.rows, &empty, "");
			return;
		}
		let folded = if browser.query.trim().is_empty() {
			&browser.folded
		} else {
			&browser.search_folded
		};
		self.groups(doc, &root, "", 0, folded);
	}

	fn groups(
		&self,
		doc: &mut Document,
		parent: &Group,
		prefix: &str,
		depth: u8,
		folded: &BTreeSet<String>,
	) {
		let prefs = self.prefs;
		for (name, group) in &parent.children {
			let path = if prefix.is_empty() {
				name.clone()
			} else {
				format!("{prefix}/{name}")
			};
			let closed = folded.contains(&path);
			let ctl = actions(doc, prefs, self.rows, &format!("{name}  ·  {}", group.count), "");
			let row = doc.parent(ctl).unwrap();
			doc.add_class(row, "tn-mint-folder");
			doc.style(row)
				.set(P::PaddingLeft, 8.0 + f32::from(depth) * 12.0);
			let label = doc.children(row)[0];
			let tree = self.clone();
			let key = path.clone();
			let glyph = if closed { Icon::ChevR } else { Icon::Chev };
			let fold = icon(doc, row, "tn-mint-fold", glyph, &path, move |doc| {
				let browser = with_model(doc, prefs, |m| {
					let folds = m.mint.browser.folds();
					if !folds.remove(&key) {
						folds.insert(key.clone());
					}
					m.mint.browser.clone()
				});
				tree.draw(doc, &browser);
				if let Ok(nodes) = doc.query_all_in(tree.rows, ".tn-mint-fold")
					&& let Some(node) = nodes.into_iter().find(|&n| {
						doc.attr(n, "data-path").and_then(|v| v.text()).as_deref() == Some(key.as_str())
					}) {
					doc.focus(node);
				}
			});
			doc.set_attr(fold, "data-path", path.clone());
			doc.set_attr(fold, "aria-expanded", (!closed).to_string());
			doc.insert_before(row, fold, Some(label));
			doc.on_event(label, EventKind::Click, move |doc, _| {
				doc.click(fold);
			});
			let into = path.clone();
			icon(
				doc,
				ctl,
				"tn-mint-group-add",
				Icon::Plus,
				&tr!("mint_settings.group_add"),
				move |doc| {
					let mut target = Target::blank(Kind::Ssh);
					target.value.group.clone_from(&into);
					show(doc, prefs, Draft::open(target, None));
				},
			);
			let from = path.clone();
			let entries = self.entries.clone();
			icon(doc, ctl, "tn-mint-move", Icon::Pen, &tr!("mint_settings.move"), move |doc| {
				show(
					doc,
					prefs,
					Screen::Move(MoveGroup {
						entries: entries.clone(),
						from:    from.clone(),
						to:      from.clone(),
						error:   String::new(),
					}),
				);
			});
			if !closed {
				for &index in &group.items {
					self.entry(doc, index, depth);
				}
				self.groups(doc, group, &path, depth + 1, folded);
			}
		}
	}

	fn entry(&self, doc: &mut Document, index: usize, depth: u8) {
		let prefs = self.prefs;
		let item = &self.entries[index];
		let ctl = actions(doc, prefs, self.rows, &item.name, &item.summary());
		let row = doc.parent(ctl).unwrap();
		doc.add_class(row, "tn-mint-entry");
		doc.style(row)
			.set(P::PaddingLeft, 36.0 + f32::from(depth) * 12.0);
		let label = doc.children(row)[0];
		if !item.note.is_empty() {
			let note = doc.create(Tag::Div);
			doc.add_class(note, "tn-mint-annotation");
			doc.append_text(note, &item.note);
			doc.append(label, note);
		}
		if item.favorite {
			let title = doc.children(label)[0];
			let first = doc.children(title).first().copied();
			let star = stencil_kit::decorative_icon(doc, Icon::Star, title);
			doc.add_class(star, "tn-mint-star");
			doc.insert_before(title, star, first);
		}
		if !prefs.wide(doc) {
			kit::stack(doc, ctl);
		}
		let entries = self.entries.clone();
		button(doc, ctl, "tn-mint-open", &tr!("mint_settings.open"), move |doc| {
			let entry = entries[index].clone();
			defer(doc, move |app| {
				let target = mint_blocks::Target::capture(app);
				super::close(app);
				mint_blocks::open(app, entry, target);
			});
		});
		let entries = self.entries.clone();
		icon(doc, ctl, "tn-mint-edit", Icon::Pen, &tr!("mint_settings.edit"), move |doc| {
			show(doc, prefs, Draft::existing(entries[index].clone(), false));
		});
		let entries = self.entries.clone();
		icon(doc, ctl, "tn-mint-copy", Icon::Copy, &tr!("mint_settings.copy"), move |doc| {
			show(doc, prefs, Draft::existing(entries[index].clone(), true));
		});
		let entries = self.entries.clone();
		icon(doc, ctl, "tn-mint-delete", Icon::Trash, &tr!("mint_settings.remove"), move |doc| {
			show(doc, prefs, Screen::Delete(Box::new(entries[index].clone()), String::new()));
		});
	}
}

fn list(doc: &mut Document, prefs: Prefs, browser: &Browser) {
	let mut entries = match mint_store::load() {
		Ok(entries) => entries,
		Err(message) => {
			let sec = section(doc, prefs, &tr!("mint_settings.error"));
			let ctl = actions(doc, prefs, sec, &message, "");
			button(doc, ctl, "tn-mint-reload", &tr!("mint_settings.reload"), move |doc| {
				show(doc, prefs, Screen::List)
			});
			return;
		},
	};
	let sec = section(doc, prefs, &tr!("mint_settings.saved"));
	let ctl = actions(doc, prefs, sec, "", "");
	doc.add_class(doc.parent(ctl).unwrap(), "tn-mint-toolbar");
	let hint = tr!("mint_settings.filter");
	let input = text_input(doc, ctl, "tn-mint-filter", &hint, &browser.query);
	doc.set_attr(input, "placeholder", hint.into_owned());
	button(doc, ctl, "tn-mint-add", &tr!("mint_settings.add"), move |doc| create(doc, prefs));
	icon(doc, ctl, "tn-mint-reload", Icon::Refresh, &tr!("mint_settings.reload"), move |doc| {
		show(doc, prefs, Screen::List)
	});
	entries.sort_by_cached_key(|c| (!c.favorite, stencil_i18n::search_key(&c.name)));
	let tree = Tree { entries: Rc::new(entries), prefs, rows: sec };
	tree.draw(doc, browser);
	doc.on_event(input, EventKind::Input, move |doc, _| {
		let browser = with_model(doc, prefs, |m| {
			doc.input_value(input).clone_into(&mut m.mint.browser.query);
			m.mint.browser.search_folded.clear();
			m.mint.browser.clone()
		});
		tree.draw(doc, &browser);
	});
}

// Use suggestions for common values, while keeping the text field editable.
// Enumerating ports is a user action. It does not open or probe a device.
#[derive(Clone, Copy)]
enum Suggestions {
	Group,
	Serial,
	Baud,
	Frame,
}

impl Suggestions {
	fn options(self) -> Result<Vec<String>, String> {
		let values = match self {
			Self::Group => {
				let mut groups = BTreeSet::new();
				for entry in mint_store::load()? {
					let mut path = entry.group.as_str();
					while !path.is_empty() && groups.insert(path.to_owned()) {
						let Some((parent, _)) = path.rsplit_once('/') else {
							break;
						};
						path = parent;
					}
				}
				return Ok(groups.into_iter().collect());
			},
			Self::Serial => return serial_ports(),
			Self::Baud => &[
				"9600", "19200", "38400", "57600", "115200", "230400", "460800", "921600", "1500000",
				"3000000",
			][..],
			Self::Frame => &["8N1", "8E1", "8O1", "8N2", "7E1", "7O1", "7E2"][..],
		};
		Ok(values.iter().map(|s| (*s).to_owned()).collect())
	}

	fn empty(self) -> String {
		if matches!(self, Self::Group) {
			tr!("mint_settings.no_groups").into_owned()
		} else {
			tr!("mint_settings.no_ports").into_owned()
		}
	}
}

fn serial_ports() -> Result<Vec<String>, String> {
	use windows_sys::Win32::{
		Devices::Communication::GetCommPorts,
		Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
	};
	let mut ports = vec![0_u32; 32];
	loop {
		let mut count = 0;
		// SAFETY: ports is a live writable buffer of the indicated number of
		// u32 entries. count is a separate writable output for this call.
		let result = unsafe { GetCommPorts(ports.as_mut_ptr(), ports.len() as u32, &mut count) };
		match result {
			ERROR_FILE_NOT_FOUND => return Ok(Vec::new()),
			ERROR_MORE_DATA if count as usize > ports.len() && count <= 10_000 => {
				ports.resize(count as usize, 0);
			},
			ERROR_SUCCESS => {
				ports.truncate(count as usize);
				ports.sort_unstable();
				ports.dedup();
				return Ok(ports
					.into_iter()
					.filter(|n| (1..=9999).contains(n))
					.map(|n| format!("COM{n}"))
					.collect());
			},
			code => return Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
		}
	}
}

fn suggestions(
	doc: &mut Document,
	prefs: Prefs,
	input: NodeId,
	which: Suggestions,
	label: &str,
	value: fn(&mut Target) -> &mut String,
) {
	let slot = doc.parent(input).unwrap();
	let label = label.to_owned();
	let title = tr!("mint_settings.choose", field = label.as_str());
	let button = doc.mount_component::<stencil_kit::IconButton>(
		slot,
		stencil_kit::IconButton::default()
			.icon(Icon::Chev)
			.title(title.clone())
			.label(title),
	);
	doc.add_class(button, "tn-mint-suggest");
	doc.set_attr(button, "aria-haspopup", "menu");
	doc.on_event(button, EventKind::Click, move |doc, _| {
		let mut menu = Menu::default()
			.label(label.clone())
			.class("tn-mint-options");
		match which.options() {
			Ok(rows) if !rows.is_empty() => {
				for row in rows {
					let selected = doc.input_value(input) == row;
					menu = menu.item(MenuItem::new(row.clone()).checked(selected).on_click(
						move |doc| {
							if !doc.contains(input) {
								return;
							}
							with_model(doc, prefs, |m| {
								if let Screen::Edit(draft) = &mut m.mint.screen {
									value(&mut draft.current).clone_from(&row);
								}
							});
							doc.set_input_value(input, &row);
							doc.focus(input);
						},
					));
				}
			},
			result => {
				let message = result.err().unwrap_or_else(|| which.empty());
				menu = menu.item(MenuItem::new(message).disabled(true));
			},
		}
		menu.open_below(doc, button);
	});
}

struct Form<'a> {
	doc:    &'a mut Document,
	prefs:  Prefs,
	target: &'a mut Target,
	sec:    NodeId,
}

fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let node = doc.create(Tag::Div);
	doc.add_class(node, class);
	doc.append(parent, node);
	node
}

fn caption(doc: &mut Document, parent: NodeId, class: &str, text: &str) {
	if !text.is_empty() {
		let label = part(doc, parent, class);
		doc.append_text(label, text);
	}
}

impl Form<'_> {
	fn pair(&mut self, draw: impl FnOnce(&mut Self)) {
		let parent = self.sec;
		self.sec = part(self.doc, parent, "tn-mint-pair");
		draw(self);
		self.sec = parent;
	}

	fn slot(&mut self, label: &str, hint: &str) -> NodeId {
		let item = part(self.doc, self.sec, "tn-mint-item");
		caption(self.doc, item, "tn-mint-label", label);
		let ctl = part(self.doc, item, "tn-mint-field");
		caption(self.doc, item, "tn-mint-help", hint);
		ctl
	}

	fn field(
		&mut self,
		class: &str,
		label: &str,
		hint: &str,
		value: fn(&mut Target) -> &mut String,
	) -> NodeId {
		let ctl = self.slot(label, hint);
		if matches!(class, "tn-mint-port" | "tn-mint-baud") {
			let item = self.doc.parent(ctl).unwrap();
			self.doc.add_class(item, "tn-mint-number");
		}
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let input = text_input(doc, ctl, class, label, value(self.target));
		let suggest = match class {
			"tn-mint-group" => {
				doc.set_attr(input, "placeholder", tr!("mint_settings.group_hint").into_owned());
				Some(Suggestions::Group)
			},
			"tn-mint-host" if self.target.value.kind == Kind::Serial => {
				doc.set_attr(input, "placeholder", "COM3");
				Some(Suggestions::Serial)
			},
			"tn-mint-host" if self.target.value.kind == Kind::Web => {
				doc.set_attr(input, "placeholder", "https://example.org");
				None
			},
			"tn-mint-baud" => Some(Suggestions::Baud),
			"tn-mint-frame" => {
				doc.set_attr(input, "placeholder", "8N1");
				Some(Suggestions::Frame)
			},
			_ => None,
		};
		if let Some(which) = suggest {
			suggestions(doc, prefs, input, which, label, value);
		}
		doc.on_event(input, EventKind::Input, move |doc, _| {
			with_model(doc, prefs, |model| {
				if let Screen::Edit(draft) = &mut model.mint.screen {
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
		let ctl = self.slot(label, "");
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
				if let Screen::Edit(draft) = &mut m.mint.screen {
					change(draft);
				}
			});
			rebuild(doc, prefs, class);
		});
		self
			.doc
			.set_attr(node, "aria-pressed", selected.to_string());
		self.doc.toggle_class(node, "quiet", !selected);
	}

	fn protocol(&mut self) {
		let ctl = part(self.doc, self.sec, "tn-mint-protocols");
		self.doc.add_class(ctl, "tn-mint-choices");
		self.doc.set_attr(ctl, "role", "group");
		self
			.doc
			.set_attr(ctl, "aria-label", tr!("mint_settings.protocol").into_owned());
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

	fn serial_options(&mut self) {
		self.field(
			"tn-mint-frame",
			&tr!("mint_settings.frame"),
			&tr!("mint_settings.frame_hint"),
			|d| &mut d.value.frame,
		);
		let ctl = self.choices(&tr!("mint_settings.flow"));
		let off = tr!("mint_settings.flow_off");
		for (class, label, value) in [
			("tn-mint-flow-off", off.as_ref(), ""),
			("tn-mint-flow-rtscts", "RTS/CTS", "rtscts"),
			("tn-mint-flow-xonxoff", "XON/XOFF", "xonxoff"),
		] {
			self.choice(ctl, class, label, self.target.value.flow == value, move |d| {
				value.clone_into(&mut d.current.value.flow);
			});
		}
	}

	fn terminal_input(&mut self) {
		caption(self.doc, self.sec, "tn-mint-subhead", &tr!("mint_settings.terminal_input"));
		self.pair(|form| form.keys());
		self.toggle(
			"tn-mint-echo",
			&tr!("mint_settings.echo"),
			&tr!("mint_settings.echo_hint"),
			|d| &mut d.echo,
		);
	}

	fn keys(&mut self) {
		let ctl = self.choices(&tr!("mint_settings.enter"));
		for (class, label, value) in [
			("tn-mint-enter-cr", "CR", "cr"),
			("tn-mint-enter-lf", "LF", "lf"),
			("tn-mint-enter-crlf", "CRLF", "crlf"),
		] {
			self.choice(ctl, class, label, self.target.enter() == value, move |d| {
				value.clone_into(&mut d.current.value.enter);
			});
		}
		let ctl = self.choices(&tr!("mint_settings.backspace"));
		for (class, label, value) in [
			("tn-mint-backspace-bs", "BS (0x08)", "bs"),
			("tn-mint-backspace-del", "DEL (0x7F)", "del"),
		] {
			self.choice(ctl, class, label, self.target.backspace() == value, move |d| {
				value.clone_into(&mut d.current.value.backspace);
			});
		}
	}

	fn authentication(&mut self) {
		let ssh = self.target.value.kind == Kind::Ssh;
		if ssh {
			let ctl = self.choices(&tr!("mint_settings.method"));
			let password = self.target.value.password;
			let interactive = self.target.value.interactive;
			for (class, label, use_password, ask) in [
				("tn-mint-password", tr!("mint_settings.password"), true, false),
				("tn-mint-interactive", tr!("mint_settings.interactive"), true, true),
				("tn-mint-key", tr!("mint_settings.key"), false, false),
			] {
				self.choice(
					ctl,
					class,
					&label,
					password == use_password && interactive == ask,
					move |d| {
						d.current.value.password = use_password;
						d.current.value.interactive = ask;
					},
				);
			}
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
				self.toggle(
					"tn-mint-prompt",
					&tr!("mint_settings.prompt"),
					&tr!("mint_settings.prompt_hint"),
					|d| &mut d.prompt,
				);
			}
		}
		self.field(
			"tn-mint-fingerprint",
			&tr!("mint_settings.fingerprint"),
			&tr!("mint_settings.verify"),
			|d| &mut d.value.fingerprint,
		);
	}

	fn advanced(&mut self) {
		let prefs = self.prefs;
		let expanded = self.target.advanced;
		let ctl = part(self.doc, self.sec, "tn-mint-advanced-row");
		caption(self.doc, ctl, "tn-mint-label", &tr!("mint_settings.advanced"));
		let label = if expanded {
			tr!("mint_settings.hide")
		} else {
			tr!("mint_settings.show")
		};
		let toggle = button(self.doc, ctl, "tn-mint-advanced", &label, move |doc| {
			with_model(doc, prefs, |m| {
				if let Screen::Edit(draft) = &mut m.mint.screen {
					draft.current.advanced = !expanded;
				}
			});
			rebuild(doc, prefs, "tn-mint-advanced");
		});
		self
			.doc
			.set_attr(toggle, "aria-expanded", expanded.to_string());
		if expanded {
			self.field(
				"tn-mint-keepalive",
				&tr!("mint_settings.keepalive"),
				&tr!("mint_settings.keepalive_hint"),
				|d| &mut d.keepalive,
			);
			self.field(
				"tn-mint-timeout",
				&tr!("mint_settings.timeout"),
				&tr!("mint_settings.timeout_hint"),
				|d| &mut d.timeout,
			);
		}
	}

	fn toggle(
		&mut self,
		class: &str,
		label: &str,
		hint: &str,
		field: fn(&mut Connection) -> &mut bool,
	) {
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let ctl = part(doc, self.sec, "tn-mint-toggle");
		let text = part(doc, ctl, "tn-mint-switch-text");
		caption(doc, text, "tn-mint-label", label);
		caption(doc, text, "tn-mint-help", hint);
		let toggle = kit::switch_frame(doc, ctl, *field(&mut self.target.value), label);
		doc.add_class(toggle, class);
		doc.on_event(toggle, EventKind::Click, move |doc, _| {
			let checked = with_model(doc, prefs, |model| {
				let Screen::Edit(draft) = &mut model.mint.screen else {
					return false;
				};
				let checked = field(&mut draft.current.value);
				*checked = !*checked;
				*checked
			});
			doc.toggle_class(toggle, "on", checked);
			doc.set_attr(toggle, "aria-checked", checked.to_string());
		});
	}
}

fn editor(doc: &mut Document, prefs: Prefs, target: &mut Target, body: NodeId) {
	let sec = part(doc, body, "tn-mint-form");
	let mut form = Form { doc, prefs, target, sec };
	form.protocol();
	form.pair(|form| {
		form.field("tn-mint-name", &tr!("mint_settings.name"), "", |d| &mut d.value.name);
		form.field("tn-mint-group", &tr!("mint_settings.group"), "", |d| &mut d.value.group);
	});
	let kind = form.target.value.kind;
	match kind {
		Kind::Ssh | Kind::Sftp | Kind::Tcp => {
			let host = if kind == Kind::Tcp {
				tr!("mint_settings.ip")
			} else {
				tr!("mint_settings.host")
			};
			form.pair(|form| {
				form.field("tn-mint-host", &host, "", |d| &mut d.value.host);
				form.field("tn-mint-port", &tr!("mint_settings.port"), "", |d| &mut d.port);
			});
			if kind != Kind::Tcp {
				form.field("tn-mint-user", &tr!("mint_settings.user"), "", |d| &mut d.value.user);
				form.authentication();
				if kind == Kind::Ssh {
					form.advanced();
				}
			}
		},
		Kind::Serial => {
			form.pair(|form| {
				form.field("tn-mint-host", &tr!("mint_settings.device"), "", |d| &mut d.value.host);
				form.field("tn-mint-baud", &tr!("mint_settings.baud"), "", |d| &mut d.baud);
			});
			form.serial_options();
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
	if matches!(kind, Kind::Serial | Kind::Tcp) {
		form.terminal_input();
		caption(form.doc, form.sec, "tn-mint-help", &tr!("mint_settings.terminal_hint"));
	}
	form.pair(|form| {
		form.field("tn-mint-note", &tr!("mint_settings.note"), "", |d| &mut d.value.note);
		form.toggle("tn-mint-favorite", &tr!("mint_settings.favorite"), "", |d| &mut d.favorite);
	});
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
					if let Screen::Edit(draft) = &mut m.mint.screen {
						*value(&mut draft.current) = path.to_string_lossy().into_owned();
					}
				});
				rebuild(&mut app.ui, prefs, "tn-mint-browse");
				app.render();
			});
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn serial_presets_and_custom_rates_round_trip_through_the_editor() {
		let mut target = Target::blank(Kind::Serial);
		target.value.host = "COM17".into();
		target.value.name = "Lab".into();
		let mut rates = Suggestions::Baud.options().unwrap();
		rates.push("74880".into());
		for frame in Suggestions::Frame.options().unwrap() {
			for rate in &rates {
				target.baud.clone_from(rate);
				target.value.frame.clone_from(&frame);
				let loaded = Target::from_entry(target.edited().unwrap());
				assert_eq!(&loaded.baud, rate);
				assert_eq!(loaded.value.frame, frame);
			}
		}
	}

	#[test]
	fn switch_preserves_input_without_mixing_protocols() {
		let Screen::Edit(mut draft) = Draft::open(Target::blank(Kind::Ssh), None) else {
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
			host: "first.example".into(),
			fingerprint: "SHA256:old".into(),
			identity: "test-key".into(),
			prompt: true,
			port: 22,
			..Connection::default()
		};
		let Screen::Edit(mut draft) = Draft::existing(original, true) else {
			unreachable!()
		};
		assert!(draft.previous.is_none());
		assert!(draft.current.value.name.is_empty());
		draft.current.value.host = "other.example".into();
		draft.current.value.password = true;
		let copy = draft.current.edited().unwrap();
		assert!(copy.id.is_empty());
		assert!(copy.fingerprint.is_empty());
		assert!(copy.identity.is_empty());
		assert!(!copy.prompt);
		draft.current.value.password = false;
		assert_eq!(draft.current.edited().unwrap().identity, "test-key");
	}

	#[test]
	fn filter_reveals_descendants_but_does_not_search_key_paths() {
		let entries = [
			Connection {
				group: "Lab/Rack".into(),
				name: "Test".into(),
				host: "router.example".into(),
				note: "spare".into(),
				identity: "private-location".into(),
				..Connection::default()
			},
			Connection { group: "Lab".into(), ..Connection::default() },
			Connection { group: "Lab2".into(), ..Connection::default() },
		];
		let all = Group::filtered(&entries, "");
		assert_eq!(all.children["Lab"].count, 2);
		let found = Group::filtered(&entries, "TEST router spare");
		assert_eq!(found.children.len(), 1);
		assert_eq!(found.children["Lab"].count, 1);
		assert_eq!(found.children["Lab"].children["Rack"].items, [0]);
		assert!(
			Group::filtered(&entries, "private-location")
				.children
				.is_empty()
		);

		let mut browser = Browser::default();
		browser
			.folded
			.extend(["Lab".into(), "Lab2".into(), "Lab/Rack".into()]);
		browser.query = "TEST".into();
		assert!(!browser.folds().contains("Lab"));
		browser.query.clear();
		assert!(browser.folds().contains("Lab"));
		browser.reveal("Lab/Rack");
		assert_eq!(browser.folded, BTreeSet::from(["Lab2".to_owned()]));
	}

	#[test]
	fn serial_frame_defaults_to_empty_and_validates_all_three_positions() {
		let mut target = Target::blank(Kind::Serial);
		assert!(target.edited().unwrap().frame.is_empty());
		for frame in ["8N1", "7e1", "8N2", "5s1", "6o2", "7m1"] {
			target.value.frame = frame.to_owned();
			assert_eq!(target.edited().unwrap().frame, frame.to_ascii_uppercase());
		}
		for frame in ["9N1", "7P1", "8N3", "8N", "8N12"] {
			target.value.frame = frame.to_owned();
			assert!(target.edited().is_err());
		}
	}

	#[test]
	fn terminal_key_bindings_follow_the_protocol_without_overwriting_defaults() {
		let Screen::Edit(mut draft) = Draft::open(Target::blank(Kind::Serial), None) else {
			unreachable!()
		};
		assert_eq!(draft.current.enter(), "cr");
		assert_eq!(draft.current.backspace(), "bs");
		let original = draft.current.edited().unwrap();
		assert!(original.enter.is_empty() && original.backspace.is_empty() && !original.echo);
		draft.current.value.enter = "crlf".into();
		draft.current.value.backspace = "del".into();
		draft.current.value.echo = true;
		draft.switch(Kind::Tcp);
		assert_eq!(draft.current.enter(), "cr");
		assert_eq!(draft.current.backspace(), "del");
		assert!(!draft.current.value.echo);
		draft.current.port = "8080".into();
		draft.current.value.enter = "lf".into();
		draft.current.value.backspace = "bs".into();
		let tcp = Target::from_entry(draft.current.edited().unwrap());
		assert_eq!(tcp.enter(), "lf");
		assert_eq!(tcp.backspace(), "bs");
		draft.switch(Kind::Serial);
		let serial = Target::from_entry(draft.current.edited().unwrap());
		assert_eq!(serial.enter(), "crlf");
		assert_eq!(serial.backspace(), "del");
		assert!(serial.value.echo);
	}

	#[test]
	fn ssh_limits_apply_only_to_ssh_and_preserve_zero() {
		let mut target = Target::blank(Kind::Ssh);
		target.keepalive = "3601".into();
		assert!(target.edited().is_err());
		target.keepalive = "3600".into();
		target.timeout = "121".into();
		assert!(target.edited().is_err());
		target.timeout = "120".into();
		let saved = target.edited().unwrap();
		assert_eq!((saved.keepalive, saved.timeout), (3600, 120));
		target.keepalive = "0".into();
		target.timeout = "0".into();
		assert_eq!(target.edited().unwrap().keepalive, 0);
		let mut other = Target::blank(Kind::Sftp);
		other.keepalive = "bad".into();
		let saved = other.edited().unwrap();
		assert_eq!((saved.keepalive, saved.timeout), (0, 0));
	}
}
