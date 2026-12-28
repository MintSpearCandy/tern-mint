//! Resolve a saved connection off the UI thread. Dispatch only into the
//! original local session and through the ordinary terminal spawn path.
use stencil_i18n::tr;

use super::Tern;
use crate::{
	mint_store::{self, Connection},
	session::{Landing, hosts},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
	space:   u64,
	pane:    Option<u64>,
	landing: Landing,
}

impl Target {
	pub(super) fn capture(app: &Tern) -> Self {
		let s = &app.session;
		Self { space: s.space, pane: s.focus_id(), landing: s.nav.landing }
	}

	fn matches(self, app: &Tern) -> bool {
		let s = &app.session;
		s.current_host() == hosts::LOCAL && self.space == s.space && self.pane == s.focus_id()
	}
}

fn changed(app: &mut Tern) {
	stencil_kit::toast(
		&mut app.ui,
		&tr!("core.commands.new_mint_ssh_block"),
		&tr!("core.commands.mint_target_changed"),
	);
}

pub(super) fn open(app: &mut Tern, entry: Connection, target: Target) {
	if !super::mint::enabled() || !target.matches(app) {
		changed(app);
		return;
	}
	let title = entry.name.clone();
	let (tx, rx) = flume::bounded::<Result<Vec<String>, String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		let title = title.clone();
		super::defer(doc, move |app| {
			let args = match result {
				Ok(args) => args,
				Err(message) => {
					stencil_kit::toast(&mut app.ui, &tr!("core.commands.new_mint_ssh_block"), &message);
					return;
				},
			};
			let landing = match target.landing {
				Landing::Beside => Landing::Tab,
				other => other,
			};
			if target.matches(app) && app.session.open_mint_terminal(args, landing, title) {
				app.render();
			} else {
				changed(app);
			}
		});
	});
	if let Err(error) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(mint_store::prepare(&entry)).is_ok() {
			wake.wake();
		}
	}) {
		stencil_kit::toast(&mut app.ui, &tr!("core.commands.new_mint_ssh_block"), &error.to_string());
	}
}
