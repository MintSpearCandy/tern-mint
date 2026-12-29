//! Explicit local selection. The daemon acknowledges the whole set before
//! this window mirrors the first key. Closing always discards the selection.
use std::{
	cell::{Cell, RefCell},
	rc::Rc,
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_term::{Key, Mods};
use stencil_ui::{EventKind, Tag};

use super::{Sending, Tern, terminals};
use crate::{
	daemon::wire::{self, Broadcast},
	session::{SyncInput, hosts},
	view::{defer, mint_channels, mint_snippets},
};

type Target = (u64, u32);

fn target(app: &Tern, id: u64) -> Option<Target> {
	let s = &app.session;
	let p = s.pane(id)?;
	if hosts::host_of(id) != hosts::LOCAL
		|| !s.window_focused
		|| !app.ui.window_focused()
		|| s.is_locked(s.space)
		|| !mint_channels::input_ready(app, id)
		|| p.shows_chat()
		|| p.waking
		|| p.error.is_some()
		|| p.tmux.is_some()
		|| p.is_agent()
		|| p.plugin.is_some()
		|| p.hibernated
		|| p.exited.is_some()
		|| !p.body.is_program()
		|| p.term.is_none()
		|| s.pane_space(id) != Some(s.space)
		|| crate::session::mint_keep::reserved(&s.current_space().name)
	{
		return None;
	}
	Some((id, s.local_child_pid(p)?))
}

fn ready(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(|p| p.term.as_ref())
		.is_some_and(Broadcast::start_ready)
}

fn valid(app: &Tern, tab: u64, shown: &[u64], targets: &[Target]) -> bool {
	app.session.tab().is_some_and(|t| t.id == tab)
		&& !app.ui.password_focused()
		&& app.session.focus_id() == Some(targets[0].0)
		&& terminals(app) == shown
		&& targets
			.iter()
			.all(|&(pane, pid)| shown.contains(&pane) && target(app, pane) == Some((pane, pid)))
}

pub(in crate::view) fn check(app: &mut Tern) {
	if let Some(g) = &app.session.nav.sync_input
		&& !valid(app, g.tab, &g.shown, &g.targets)
	{
		app.session.end_sync(true);
	}
}

fn label(app: &Tern, (pane, pid): Target) -> String {
	let name = app
		.session
		.pane(pane)
		.map(|p| p.label())
		.unwrap_or_default();
	let name = if !crate::mint_store::snippets::safe(&name) || Broadcast::sensitive(&name) {
		String::new()
	} else {
		name.chars().take(64).collect()
	};
	format!("{name}  ·  #{pane}  ·  PID {pid}")
}

struct Selection {
	shown:    Vec<u64>,
	tab:      u64,
	guard:    Guard,
	selected: Vec<Target>,
}

#[derive(Clone, PartialEq, Eq)]
struct Guard {
	epoch:     u64,
	instances: Vec<Option<(u64, Option<String>)>>,
}

impl Guard {
	fn capture(app: &Tern, shown: &[u64]) -> Self {
		Self {
			epoch:     mint_snippets::focus_epoch(&app.ui),
			instances: shown
				.iter()
				.map(|&id| {
					let p = app.session.pane(id)?;
					Some((p.snippet_instance()?, p.mint_channel.as_ref().map(|c| c.id.clone())))
				})
				.collect(),
		}
	}
}

fn confirm(app: &mut Tern, dialog: DialogHandle, choice: &Selection) {
	if !dialog.is_open(&app.ui) {
		return;
	}
	if let Err(message) = begin(app, choice, Some(dialog)) {
		dialog.set_error(&mut app.ui, Some(&message));
	}
}

fn begin(app: &mut Tern, choice: &Selection, dialog: Option<DialogHandle>) -> Result<(), String> {
	app.stage.reclaim_terms(&mut app.session);
	let targets = &choice.selected;
	let Some(&(source, _)) = targets.first() else {
		return Err(tr!("sync_input.changed").into_owned());
	};
	if !(2..=16).contains(&targets.len())
		|| app.session.broadcasting()
		|| choice.guard != Guard::capture(app, &choice.shown)
		|| !valid(app, choice.tab, &choice.shown, targets)
		|| !targets.iter().all(|&(id, _)| ready(app, id))
	{
		return Err(tr!("sync_input.changed").into_owned());
	}
	let Some(client) = app
		.session
		.client_of(source)
		.filter(|c| c.supports_mint(wire::BROADCAST_LEVEL))
		.cloned()
	else {
		return Err(tr!("sync_input.update").into_owned());
	};
	static NEXT: AtomicU64 = AtomicU64::new(1);
	let token = NEXT.fetch_add(1, Ordering::Relaxed);
	if let Some(d) = dialog {
		d.close(&mut app.ui)
	} else {
		app.ui.blur();
	}
	crate::view::stage::focus_grid(app);
	client.broadcast(token, Broadcast::Start(targets.clone()));
	app.session.start_sync(SyncInput {
		client,
		token,
		targets: targets.clone(),
		shown: choice.shown.clone(),
		tab: choice.tab,
		active: false,
	});
	Ok(())
}

/// Includes authenticated helper shells owned by the local daemon. The
/// process IDs, input readiness and layout are checked again when starting.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::view) struct Candidates {
	pub shown:  Vec<u64>,
	tab:        u64,
	guard:      Guard,
	pub source: Option<(u64, u32)>,
	pub peers:  Vec<(u64, u32)>,
}

impl Candidates {
	pub(in crate::view) fn capture(app: &mut Tern) -> Self {
		app.stage.reclaim_terms(&mut app.session);
		let shown = terminals(app);
		let guard = Guard::capture(app, &shown);
		let source = app
			.session
			.focus_id()
			.filter(|id| shown.contains(id))
			.and_then(|id| target(app, id))
			.filter(|t| ready(app, t.0));
		let peers = shown
			.iter()
			.copied()
			.filter_map(|id| target(app, id))
			.filter(|&t| Some(t) != source && ready(app, t.0))
			.collect();
		let tab = app.session.tab().map_or(0, |t| t.id);
		Self { shown, tab, guard, source, peers }
	}

	pub(in crate::view) fn start(&self, app: &mut Tern, peers: &[(u64, u32)]) -> Result<(), String> {
		let mut selected = vec![self.source.ok_or(tr!("sync_input.changed"))?];
		for peer in peers {
			if !self.peers.contains(peer) || selected.contains(peer) {
				return Err(tr!("sync_input.changed").into_owned());
			}
			selected.push(*peer);
		}
		begin(
			app,
			&Selection {
				tab: self.tab,
				shown: self.shown.clone(),
				guard: self.guard.clone(),
				selected,
			},
			None,
		)
	}
}

pub(in crate::view) fn toggle(app: &mut Tern) {
	if app.session.broadcasting() {
		app.session.toggle_broadcast();
		return;
	}
	let Candidates { shown, tab, guard, source, peers: choices } = Candidates::capture(app);
	let supported = source.is_some_and(|(id, _)| {
		app.session
			.client_of(id)
			.is_some_and(|c| c.supports_mint(wire::BROADCAST_LEVEL))
	});
	let choice = Rc::new(RefCell::new(Selection {
		shown,
		tab,
		guard,
		selected: source.into_iter().collect(),
	}));
	let picked = choice.clone();
	let handle = Rc::new(Cell::new(None));
	let on_start = handle.clone();
	let subtitle = source
		.map_or_else(String::new, |t| format!("{}   {}", tr!("sync_input.source"), label(app, t)));
	let dialog = Dialog::new(tr!("core.commands.broadcast_input"))
		.subtitle(subtitle)
		.primary(tr!("sync_input.start"), move |doc| {
			let Some(d) = on_start.get() else {
				return;
			};
			let picked = picked.clone();
			defer(doc, move |app| confirm(app, d, &picked.borrow()));
		})
		.dismiss_on_backdrop()
		.open(&mut app.ui, app.regions.panel);
	handle.set(Some(dialog));
	let choices = choices
		.into_iter()
		.map(|t| (t, label(app, t)))
		.collect::<Vec<_>>();
	let doc = &mut app.ui;
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/broadcast.css");
	doc.add_class(dialog.layer, "tn-sync");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	dialog.set_primary_enabled(doc, false);
	dialog.set_body(doc, |doc, body| {
		let note = doc.create(Tag::Div);
		doc.add_class(note, "sync-note");
		doc.append(body, note);
		let help = if source.is_none() || choices.is_empty() {
			tr!("sync_input.unavailable")
		} else if !supported {
			tr!("sync_input.update")
		} else if source
			.iter()
			.chain(choices.iter().map(|(t, _)| t))
			.any(|t| {
				app.session
					.pane(t.0)
					.is_some_and(|p| p.mint_channel.is_some())
			}) {
			tr!("sync_input.helper")
		} else {
			tr!("sync_input.hint")
		};
		doc.append_text(note, &help);
		if !supported {
			return;
		}
		for (t, name) in choices {
			let row = doc.create(Tag::Button);
			for c in ["btn", "ghost", "sync-row"] {
				doc.add_class(row, c);
			}
			doc.set_attr(row, "aria-pressed", "false");
			doc.set_attr(row, "title", name.clone());
			doc.set_attr(row, "data-pane", t.0.to_string());
			doc.append(body, row);
			let mark = doc.create(Tag::Span);
			doc.add_class(mark, "sync-check");
			doc.append(row, mark);
			let tick = doc.append_text(mark, "");
			let title = doc.create(Tag::Span);
			doc.add_class(title, "sync-label");
			doc.append(row, title);
			doc.append_text(title, &name);
			let choice = choice.clone();
			doc.on_event(row, EventKind::Click, move |doc, ev| {
				ev.stop();
				let mut state = choice.borrow_mut();
				let on = !state.selected.contains(&t);
				if on && state.selected.len() >= 16 {
					dialog.set_error(doc, Some(&tr!("sync_input.limit")));
					return;
				}
				if on {
					state.selected.push(t);
				} else {
					state.selected.retain(|&x| x != t);
				}
				doc.set_attr(row, "aria-pressed", if on { "true" } else { "false" });
				doc.toggle_class(row, "picked", on);
				doc.set_text(tick, if on { "✓" } else { "" });
				dialog.set_error(doc, None);
				dialog.set_primary_enabled(doc, state.selected.len() > 1);
			});
		}
	});
}

/// A rejected copy never changes, replays or delays the focused terminal's
/// input.
fn copy(app: &mut Tern, source: u64, action: Option<Broadcast>) {
	check(app);
	let Some(g) = &app.session.nav.sync_input else {
		return;
	};
	if g.active
		&& source == g.targets[0].0
		&& let Some(action) = action
	{
		g.client.broadcast(g.token, action);
	} else {
		app.session.end_sync(true);
	}
}

pub(super) fn typed(app: &mut Tern, id: u64, input: Sending<'_>) {
	let action = match input {
		Sending::Paste(_) => return, // ask::paste applies paste policy first
		Sending::Text(s) if Broadcast::printable(s) => Some(Broadcast::Text(s.into())),
		Sending::Key(Key::Char('c'), Mods::CTRL, _) => Some(Broadcast::Key("c".into(), Mods::CTRL)),
		Sending::Key(
			key @ (Key::Enter
			| Key::Tab
			| Key::Escape
			| Key::Backspace
			| Key::Delete
			| Key::Up
			| Key::Down
			| Key::Left
			| Key::Right
			| Key::Home
			| Key::End),
			Mods::EMPTY,
			_,
		) => Some(Broadcast::Key(format!("{key:?}"), Mods::EMPTY)),
		_ => None,
	};
	copy(app, id, action);
}

pub(in crate::view) fn paste(app: &mut Tern, source: u64, text: &str) {
	copy(app, source, Broadcast::printable(text).then(|| Broadcast::Paste(text.into())));
}
