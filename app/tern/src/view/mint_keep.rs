//! A retained terminal is still the original live pane. Every action
//! captures the pane and the destination, not the current selection.
use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle, MenuItem, ToastLevel};
use stencil_ui::{Document, EventKind, NodeId, Tag};
use tern_icons::Icon;

use super::{
	Tern,
	commands::Command,
	guard::{self, Target},
};
use crate::session::{
	hosts::LOCAL,
	mint_keep::{self, Destination, Impact, Origin, Shelf, Ticket},
};

pub(super) fn available(app: &Tern, command: Command, pane: Option<u64>) -> bool {
	let s = &app.session;
	if !super::mint::enabled() || s.current_host() != LOCAL || !s.window_key().is_empty() {
		return false;
	}
	if command == Command::KeptTerminals {
		return true;
	}
	let Some(id) = pane else {
		return false;
	};
	let Some(space) = s.pane_space(id).and_then(|id| s.space_of(id)) else {
		return false;
	};
	s.pane(id).is_some_and(|p| {
		p.body.is_program() && p.plugin.is_none() && p.exited.is_none() && !p.hibernated
	}) && !space.name.eq_ignore_ascii_case(mint_keep::LEGACY)
		&& !(command == Command::KeepTerminal && mint_keep::reserved(&space.name))
}

pub(super) fn menu(app: &Tern, pane: Option<u64>) -> Option<MenuItem> {
	if !available(app, Command::KeptTerminals, None) {
		return None;
	}
	let items = [Command::KeepTerminal, Command::MoveLiveTerminal, Command::KeptTerminals]
		.into_iter()
		.filter(|&cmd| available(app, cmd, pane))
		.map(|cmd| {
			MenuItem::new(cmd.label_in(app))
				.lead(cmd.icon())
				.on_click(move |doc: &mut Document| {
					super::defer(doc, move |app| run(app, cmd, pane));
				})
		})
		.collect();
	Some(MenuItem::submenu(tr!("mint_keep.menu"), items).lead(Icon::Cards))
}

fn notify(app: &mut Tern, level: ToastLevel, message: &str) {
	stencil_kit::toast_level(&mut app.ui, level, &tr!("mint_keep.list"), message);
}

pub(super) fn changed(app: &mut Tern) {
	notify(app, ToastLevel::Error, &tr!("mint_keep.stale"));
	app.render();
}

pub(super) fn impact(app: &Tern, targets: &[Target]) -> Vec<Impact> {
	if !super::mint::enabled() {
		return Vec::new();
	}
	let mut ids = Vec::new();
	for &target in targets {
		if target == Target::Window && !super::windows::close_ends_sessions(app) {
			continue;
		}
		ids.extend(guard::blocks(app, target));
		for space in &app.session.spaces {
			if target == Target::Window || target == Target::Space(space.id) {
				ids.extend(space.park.cards());
			}
		}
	}
	if ids.is_empty() {
		return Vec::new();
	}
	mint_keep::impact(&app.session, &ids)
}

enum Action {
	Keep(Ticket),
	Review(Ticket, Origin),
	Migrate(Ticket, Origin),
	List,
	Choose(Ticket),
	Move(Ticket, Destination),
	End(Ticket),
}

pub(super) fn run(app: &mut Tern, cmd: Command, pane: Option<u64>) {
	if !available(app, cmd, pane) {
		return changed(app);
	}
	dispatch(app, move |shelf, app| {
		if cmd == Command::KeptTerminals {
			return Ok(Action::List);
		}
		let ticket = shelf.capture(&app.session, pane.ok_or_else(|| tr!("mint_keep.stale"))?)?;
		Ok(if cmd == Command::KeepTerminal {
			Action::Keep(ticket)
		} else {
			Action::Choose(ticket)
		})
	});
}

fn dispatch(app: &mut Tern, action: impl FnOnce(&Shelf, &Tern) -> Result<Action, String>) {
	let result = Shelf::current(&app.session).and_then(|shelf| {
		match action(&shelf, app)? {
			Action::Keep(ticket) => {
				shelf.retain(&mut app.session, &ticket)?;
				notify(app, ToastLevel::Info, &tr!("mint_keep.done", pid = ticket.pid()));
			},
			Action::List => list(app, &shelf)?,
			Action::Review(ticket, origin) => {
				shelf.verify(&app.session, &ticket, &origin)?;
				review(app, ticket, origin);
			},
			Action::Migrate(ticket, origin) => {
				shelf.migrate(&mut app.session, &ticket, &origin)?;
				list(app, &shelf)?;
			},
			Action::Move(ticket, dest) => shelf.transfer(&mut app.session, &ticket, &dest)?,
			Action::Choose(ticket) => {
				if shelf.capture(&app.session, ticket.pane)? != ticket {
					return Err(tr!("mint_keep.stale").into_owned());
				}
				choose(app, &ticket);
			},
			Action::End(ticket) => {
				if shelf.capture(&app.session, ticket.pane)? != ticket {
					return Err(tr!("mint_keep.stale").into_owned());
				}
				// This uses the same mandatory confirmation as closing a
				// held pane via the title bar or keyboard.
				guard::close(app, Target::Pane(ticket.pane));
			},
		}
		Ok(())
	});
	if let Err(message) = result {
		notify(app, ToastLevel::Error, &message);
	}
	app.render();
}

fn dialog(app: &mut Tern, title: &str, detail: &str) -> DialogHandle {
	open(app, Dialog::new(title).subtitle(detail))
}

fn open(app: &mut Tern, dialog: Dialog) -> DialogHandle {
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-keep.css");
	let handle = dialog
		.cancel(tr!("mint_settings.cancel"))
		.open(&mut app.ui, app.regions.panel);
	app.ui.add_class(handle.layer, "tn-mint-keep-dialog");
	app.ui
		.attach_component_sheets(handle.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	handle
}

fn review(app: &mut Tern, ticket: Ticket, origin: Origin) {
	let detail = tr!(
		"mint_keep.review",
		space = ticket.source.id.to_string(),
		block = ticket.pane.to_string(),
		pid = ticket.pid().to_string(),
	);
	let cwd = origin.cwd.display().to_string();
	let slot = std::rc::Rc::new(std::cell::Cell::new(None::<DialogHandle>));
	let close = slot.clone();
	let dialog = Dialog::new(tr!("mint_keep.confirm"))
		.subtitle(detail)
		.primary(tr!("mint_keep.migrate"), move |doc| {
			let Some(handle) = close.take() else {
				return;
			};
			handle.close(doc);
			let action = Action::Migrate(ticket.clone(), origin.clone());
			super::defer(doc, move |app| dispatch(app, move |_, _| Ok(action)));
		});
	let h = open(app, dialog);
	slot.set(Some(h));
	h.set_body(&mut app.ui, |doc, body| {
		node(doc, body, Tag::Div, "tn-keep-path", &cwd);
	});
}

fn node(doc: &mut Document, root: NodeId, tag: Tag, class: &str, text: &str) -> NodeId {
	let id = doc.create(tag);
	doc.add_classes(id, class);
	if !text.is_empty() {
		doc.append_text(id, text);
	}
	doc.append(root, id);
	id
}

fn button(
	doc: &mut Document,
	root: NodeId,
	h: DialogHandle,
	class: &str,
	label: &str,
	action: impl Fn() -> Action + 'static,
) {
	let id = node(doc, root, Tag::Button, class, label);
	doc.add_classes(id, "btn sm");
	doc.on_event(id, EventKind::Click, move |doc, _| {
		let action = action();
		h.close(doc);
		super::defer(doc, move |app| dispatch(app, move |_, _| Ok(action)));
	});
}

struct Row {
	title:  String,
	detail: String,
	ticket: Ticket,
	dest:   Option<Destination>,
	origin: Option<Origin>,
}

fn rows(app: &mut Tern, h: DialogHandle, items: Vec<Row>, message: &str, choosing: bool) {
	h.set_body(&mut app.ui, |doc, body| {
		if !message.is_empty() {
			node(doc, body, Tag::Div, "tn-keep-message", message);
		}
		if items.is_empty() {
			return;
		}
		let search = node(doc, body, Tag::Input, "tn-keep-search", "");
		let label = tr!("mint_keep.search");
		doc.set_attr(search, "aria-label", label.to_string());
		doc.set_attr(search, "placeholder", label.into_owned());
		let list = node(doc, body, Tag::Div, "tn-keep-rows", "");
		let mut index = Vec::new();
		for Row { title, detail, ticket, dest, origin } in items {
			let row = node(doc, list, Tag::Div, "tn-keep-row", "");
			let info = node(doc, row, Tag::Div, "tn-keep-info", "");
			doc.set_attr(info, "title", format!("{title}\n{detail}"));
			index.push((row, format!("{title} {detail}").to_lowercase()));
			node(doc, info, Tag::Div, "tn-keep-title", &title);
			node(doc, info, Tag::Div, "tn-keep-detail", &detail);
			let actions = node(doc, row, Tag::Div, "tn-keep-actions", "");
			if let Some(origin) = origin {
				button(doc, actions, h, "tn-keep-migrate", &tr!("mint_keep.preview"), move || {
					Action::Review(ticket.clone(), origin.clone())
				});
				continue;
			}
			if let Some(target) = dest {
				let t = ticket.clone();
				let label = if choosing {
					tr!("mint_keep.move")
				} else {
					tr!("mint_keep.bring")
				};
				button(doc, actions, h, "tn-keep-bring accent", &label, move || {
					Action::Move(t.clone(), target.clone())
				});
			}
			if !choosing {
				let t = ticket.clone();
				button(doc, actions, h, "tn-keep-choose", &tr!("mint_keep.choose"), move || {
					Action::Choose(t.clone())
				});
				button(doc, actions, h, "tn-keep-end", &tr!("mint_keep.end"), move || {
					Action::End(ticket.clone())
				});
			}
		}
		let empty =
			node(doc, list, Tag::Div, "tn-keep-message tn-keep-hidden", &tr!("mint_keep.no_match"));
		doc.on_event(search, EventKind::Input, move |doc, _| {
			let query = doc.input_value(search).trim().to_lowercase();
			let mut any = false;
			for (id, text) in &index {
				let matched = text.contains(&query);
				doc.toggle_class(*id, "tn-keep-hidden", !matched);
				any |= matched;
			}
			doc.toggle_class(empty, "tn-keep-hidden", any);
		});
	});
}

fn list(app: &mut Tern, shelf: &Shelf) -> Result<(), String> {
	let s = &app.session;
	let list = shelf.list(s)?;
	let current = Destination::from(s.current_space());
	let can_bring = !s.current_space().locked && !mint_keep::reserved(&current.name);
	let mut items = Vec::new();
	for ticket in list.entries {
		let Some(p) = s.pane(ticket.pane) else {
			continue;
		};
		let dest = can_bring.then(|| current.clone());
		let label = s
			.tab_of(ticket.pane)
			.and_then(|i| s.tabs[i].name.clone())
			.unwrap_or_else(|| p.program_name());
		items.push(Row {
			title: format!("PID {} · {label}", ticket.pid()),
			detail: p.dir.path.display().to_string(),
			ticket,
			dest,
			origin: None,
		});
	}
	let mut notices = Vec::new();
	let mut unavailable = list.unavailable;
	match shelf.legacy(s) {
		Ok((old, skipped)) => {
			unavailable += skipped;
			for (ticket, origin) in old {
				let p = s.pane(ticket.pane).ok_or_else(|| tr!("mint_keep.stale"))?;
				items.push(Row {
					title: tr!(
						"mint_keep.legacy",
						id = ticket.pane.to_string(),
						pid = ticket.pid().to_string()
					),
					detail: format!("{} · {}", p.program_name(), origin.cwd.display()),
					ticket,
					dest: None,
					origin: Some(origin),
				});
			}
		},
		Err(reason) => notices.push(reason),
	}
	if unavailable > 0 {
		notices.push(tr!("mint_keep.unavailable", count = unavailable));
	}
	if items.is_empty() && notices.is_empty() {
		notices.push(tr!("mint_keep.empty").into_owned());
	}
	let message = notices.join("\n");
	let h = dialog(app, &tr!("mint_keep.list"), &tr!("mint_keep.scope"));
	rows(app, h, items, &message, false);
	Ok(())
}

fn choose(app: &mut Tern, ticket: &Ticket) {
	let items: Vec<Row> = mint_keep::destinations(&app.session, ticket)
		.into_iter()
		.map(|dest| {
			let count = app.session.space_tabs(dest.id).len();
			Row {
				title:  dest.name.clone(),
				detail: format!("ID {} · {}", dest.id, tr!("mint_keep.tabs", count = count)),
				ticket: ticket.clone(),
				dest:   Some(dest),
				origin: None,
			}
		})
		.collect();
	let message = if items.is_empty() {
		tr!("mint_keep.none").into_owned()
	} else {
		String::new()
	};
	let h = dialog(
		app,
		&tr!("mint_keep.move_to"),
		&format!("PID {} · {} #{}", ticket.pid(), ticket.source.name, ticket.source.id),
	);
	rows(app, h, items, &message, true);
}
