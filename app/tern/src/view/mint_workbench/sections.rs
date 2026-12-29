use std::{cell::RefCell, rc::Rc};

use super::*;
use crate::{
	mint_store::{projects::Identity, tools},
	view::{broadcast::selection::Candidates, mint_context, mint_files, mint_tool},
};

fn heading(app: &mut Tern, body: NodeId, label: &str) {
	let row = head(&mut app.ui, body, label);
	gap(&mut app.ui, row);
	icon(&mut app.ui, row, "mw-refresh", Icon::Refresh, &tr!("workbench.reload"), |app, _| {
		refresh(app)
	});
}

// The helper can finish authenticating without adding/removing a pane.
// Poll only the open chooser, and leave checked rows alone while the
// eligibility and identity of every candidate stay the same.
fn watch(app: &mut Tern, body: NodeId, previous: Candidates) {
	app.ui.after_for(body, 350.0, move |doc| {
		defer(doc, move |app| {
			if !app.ui.contains(body)
				|| app.workbench.section != Section::Sync
				|| app.session.broadcasting()
			{
				return;
			}
			if Candidates::capture(app) != previous {
				refresh(app);
			} else {
				watch(app, body, previous);
			}
		});
	});
}

pub(super) fn sync(app: &mut Tern, body: NodeId) {
	heading(app, body, &tr!("core.commands.broadcast_input"));
	if app.session.broadcasting() {
		let live = crate::view::broadcast::members(app);
		let status = if live.is_empty() {
			tr!("workbench.wait")
		} else {
			tr!("workbench.live")
		};
		text(&mut app.ui, body, "mw-note", &status);
		let rows = node(&mut app.ui, body, "mw-list");
		for id in live {
			let label = name(app, id);
			let source = app.session.focus_id() == Some(id);
			let (icon, role) = if source {
				(Icon::Broadcast, tr!("sync_input.source"))
			} else {
				(Icon::Terminal, tr!("sync_input.peer"))
			};
			let row = node(&mut app.ui, rows, "mw-member");
			glyph(&mut app.ui, row, icon);
			text(&mut app.ui, row, "mw-sync-name", &label);
			text(&mut app.ui, row, "mw-sync-meta", &role);
			if source {
				app.ui.add_class(row, "mw-source");
			}
		}
		labeled(
			&mut app.ui,
			body,
			"btn mw-stop",
			Icon::CircleStop,
			&tr!("workbench.stop"),
			|app, _| {
				if app.session.broadcasting() {
					app.session.toggle_broadcast();
				}
				refresh(app);
			},
		);
		return;
	}
	let choices = Candidates::capture(app);
	watch(app, body, choices.clone());
	if choices.shown.len() < 2 {
		text(&mut app.ui, body, "mw-note", &tr!("workbench.split"));
		return;
	}
	let help = if choices.source.is_none() || choices.peers.is_empty() {
		tr!("sync_input.unavailable")
	} else if choices.source.iter().chain(&choices.peers).any(|t| {
		app.session
			.pane(t.0)
			.is_some_and(|p| p.mint_channel.is_some())
	}) {
		tr!("sync_input.helper")
	} else {
		tr!("sync_input.hint")
	};
	text(&mut app.ui, body, "mw-note", &help);
	let list = node(&mut app.ui, body, "mw-list");
	for &id in &choices.shown {
		if choices.source.is_some_and(|s| s.0 == id) || choices.peers.iter().any(|p| p.0 == id) {
			continue;
		}
		let why = if mint_channels::input_ready(app, id) {
			tr!("workbench.busy")
		} else {
			tr!("workbench.wait_login")
		};
		let label = format!("{} · {why}", name(app, id));
		let row = text(&mut app.ui, list, "mw-note mw-unavailable", &label);
		app.ui.set_attr(row, "aria-disabled", "true");
	}
	if choices.source.is_none() || choices.peers.is_empty() {
		return;
	}
	let peers = Rc::new(RefCell::new(Vec::new()));
	let selected = peers.clone();
	let candidates = choices.peers.clone();
	let start = labeled(
		&mut app.ui,
		body,
		"btn accent mw-start",
		Icon::Broadcast,
		&tr!("sync_input.start"),
		move |app, _| match choices.start(app, &selected.borrow()) {
			Err(message) => error(app, &message),
			Ok(()) => refresh(app),
		},
	);
	app.ui.set_attr(start, "disabled", true);
	for peer in candidates {
		let title = name(app, peer.0);
		let picked = peers.clone();
		let row = tap(&mut app.ui, list, "mw-peer", move |app, n| {
			let mut items = picked.borrow_mut();
			if let Some(idx) = items.iter().position(|&t| t == peer) {
				items.remove(idx);
			} else {
				if items.len() >= 15 {
					return error(app, &tr!("sync_input.limit"));
				}
				items.push(peer);
			}
			app.ui.set_attr(
				n,
				"aria-pressed",
				if items.contains(&peer) {
					"true"
				} else {
					"false"
				},
			);
			if items.is_empty() {
				app.ui.set_attr(start, "disabled", true)
			} else {
				app.ui.remove_attr(start, "disabled");
			}
		});
		glyph(&mut app.ui, row, Icon::Check);
		text(&mut app.ui, row, "mw-sync-name", &title);
		text(&mut app.ui, row, "mw-sync-meta", &format!("PID {}", peer.1));
		app.ui.set_attr(row, "aria-pressed", "false");
	}
}

pub(super) fn tools(app: &mut Tern, body: NodeId) {
	heading(app, body, &tr!("workbench.tools"));
	let rows = node(&mut app.ui, body, "mw-list");
	let origin = Address::focused(app);
	if mint_channels::kind(app) == Some("files") {
		labeled(
			&mut app.ui,
			rows,
			"mw-tool mw-files",
			Icon::Folder,
			&tr!("mint_files.title"),
			move |app, _| {
				if origin.is_none() || Address::focused(app) != origin {
					return error(app, &tr!("core.commands.mint_target_changed"));
				}
				if app
					.session
					.focus_id()
					.is_some_and(|id| mint_channels::input_ready(app, id))
				{
					mint_files::open(app)
				} else {
					error(app, &tr!("workbench.wait_login"))
				}
			},
		);
	}
	if mint_channels::kind(app) == Some("debug") {
		labeled(
			&mut app.ui,
			rows,
			"mw-tool mw-device",
			Icon::Activity,
			&tr!("mint_debug.title"),
			move |app, _| {
				if origin.is_some() && Address::focused(app) == origin {
					mint_channels::inspect(app)
				} else {
					error(app, &tr!("core.commands.mint_target_changed"))
				}
			},
		);
	}
	labeled(
		&mut app.ui,
		rows,
		"mw-tool mw-picker",
		Icon::Wrench,
		&tr!("workbench.tool_picker"),
		|app, _| mint_tool::open(app, mint_blocks::Target::capture(app)),
	);
	labeled(
		&mut app.ui,
		rows,
		"mw-tool mw-runs",
		Icon::History,
		&tr!("action_run.history"),
		|app, _| {
			let journal = crate::mint_actions::Journal::for_scope(&mut app.ui, &app.workbench.root);
			mint_snippets::tool_history(app, &journal);
		},
	);
	if mint_context::available(app) {
		labeled(
			&mut app.ui,
			rows,
			"mw-tool mw-context",
			Icon::Layers,
			&tr!("workbench.agent"),
			|app, _| mint_context::open(app),
		);
	}
	let project = Identity::capture(&app.session);
	let key = project.clone();
	let target = mint_blocks::Target::capture(app);
	let (tx, rx) = flume::bounded(1);
	let wake = app
		.ui
		.receive(rows, rx, move |d, loaded: Result<tools::Library, String>| {
			let key = key.clone();
			defer(d, move |app| {
				if !app.ui.contains(rows)
					|| !target.matches(app)
					|| Identity::capture(&app.session) != key
				{
					return;
				}
				let d = &mut app.ui;
				let lib = match loaded {
					Ok(lib) => Rc::new(lib),
					Err(message) => {
						text(d, rows, "mw-note", &message);
						return;
					},
				};
				let mut total = 0;
				for (i, entry) in lib.catalog.entries.iter().enumerate() {
					if !lib.visible(entry) {
						continue;
					}
					if total == 0 {
						text(d, rows, "mw-group", &tr!("workbench.saved"));
					}
					let snapshot = lib.clone();
					let key = key.clone();
					labeled(d, rows, "mw-tool mw-saved", Icon::Code, &entry.title, move |app, _| {
						if !target.matches(app)
							|| Identity::capture(&app.session) != key
							|| snapshot.check(key.as_ref()).is_err()
						{
							return error(app, &tr!("mint_library.changed"));
						}
						mint_tool::open_library(app, target, (*snapshot).clone(), Some(i))
					});
					total += 1;
				}
				if total == 0 {
					text(d, rows, "mw-note", &tr!("workbench.no_tools"));
				}
			})
		});
	if let Err(e) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(tools::Library::load(project.as_ref())).is_ok() {
			wake.wake();
		}
	}) {
		text(&mut app.ui, rows, "mw-note", &e.to_string());
	}
}
