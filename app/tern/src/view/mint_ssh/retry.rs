//! A retry always resolves the profile again off the UI thread. The old
//! pane is identified before and after every boundary by its launch nonce.
use std::sync::Arc;

use stencil_window::system::{DialogResult, MessageBox, MessageKind};

use super::*;
use crate::{
	mint_store,
	view::{ask, mint, mint_blocks, mint_rejoin},
};

pub(super) fn can_retry(c: &Launch) -> bool {
	c.login.as_ref().is_some_and(|l| {
		c.rejoin.is_some()
			|| l.first.is_some()
			|| l.files.is_some()
			|| (c.quick_address.is_some() && l.quick_pin.is_some())
	})
}

enum Proof {
	Saved(mint_store::rejoin::Ticket),
	Quick(String, String),
	Files(Arc<mint_store::rejoin::Files>),
	First(Arc<mint_store::FirstRoute>),
}

impl Proof {
	fn capture(c: &Launch) -> Option<Self> {
		let login = c.login.as_ref()?;
		if let Some(ticket) = &c.rejoin {
			return Some(Self::Saved(ticket.clone()));
		}
		if let Some(first) = &login.first {
			return Some(Self::First(first.clone()));
		}
		if let Some(files) = &login.files {
			return Some(Self::Files(files.clone()));
		}
		Some(Self::Quick(c.quick_address.clone()?, login.quick_pin.clone()?))
	}

	fn prepare(self) -> Result<Option<Vec<String>>, String> {
		Ok(Some(match self {
			Self::Saved(ticket) => {
				let review = ticket.review()?;
				if !review.entry.login.is_empty() || !review.entry.forwards.is_empty() {
					return Ok(None);
				}
				review.prepare(false)?
			},
			Self::Quick(address, pin) => {
				let e = mint::quick::parse(&address, None)
					.ok_or_else(|| tr!("mint_rejoin.changed").into_owned())?;
				mint_store::quick_ssh(&e, Some(pin))?
			},
			Self::Files(files) => files.prepare()?,
			Self::First(route) => {
				route.current()?;
				route.argv.clone()
			},
		}))
	}
}

fn blocked(app: &mut Tern, owner: &Owner) -> bool {
	if !owner.matches(app)
		|| app.session.focus_id() != Some(owner.pane)
		|| app.session.nav.sync_input.is_some()
		|| !app.ui.window_focused()
		|| !app.session.window_focused
	{
		mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
		return true;
	}
	if app
		.mint_files
		.copy_ticket(&owner.launch, owner.pane)
		.is_some()
	{
		mint_blocks::error(app, &tr!("mint_ssh.transfer"));
		return true;
	}
	false
}

pub(in crate::view) fn intercept(app: &mut Tern, id: u64) -> bool {
	let Some(p) = app.session.pane(id) else {
		return false;
	};
	let Some(c) = p.mint_channel.as_ref().filter(|c| c.login.is_some()) else {
		return false;
	};
	let owner = Owner::new(id, c);
	let Some(proof) = Proof::capture(c) else {
		return true;
	};
	let live = p.error.is_none() && p.exited.is_none();
	if live && !c.login.as_ref().is_some_and(|l| l.ready()) {
		return true;
	}
	if blocked(app, &owner) {
		return true;
	}
	if live {
		let message = MessageBox {
			kind: MessageKind::Question,
			title: Some(tr!("mint_ssh.reconnect").into_owned()),
			message: tr!("mint_ssh.replace").into_owned(),
			detail: app
				.session
				.pane(id)
				.and_then(|p| Some(p.mint_channel.as_ref()?.title.clone())),
			buttons: vec![tr!("stage.ask.cancel").into_owned(), tr!("mint_ssh.retry").into_owned()],
			default: 0,
			cancel: Some(0),
			..MessageBox::default()
		};
		ask::drawn(app, message, move |app, result| {
			if matches!(result, DialogResult::Message { button: 1, .. }) && !blocked(app, &owner) {
				resolve(app, owner, proof);
			}
		});
	} else {
		resolve(app, owner, proof);
	}
	true
}

fn resolve(app: &mut Tern, owner: Owner, proof: Proof) {
	let Some(root) = app.stage.pane_root(owner.pane) else {
		return;
	};
	let (tx, rx) = flume::bounded(1);
	let ticket = if let Proof::Saved(t) = &proof {
		Some(t.clone())
	} else {
		None
	};
	let wake = app
		.ui
		.receive(root, rx, move |doc, result: Result<Option<Vec<String>>, String>| {
			let owner = owner.clone();
			let ticket = ticket.clone();
			defer(doc, move |app| {
				if blocked(app, &owner) {
					return;
				}
				if let Some(t) = ticket
					&& app
						.session
						.pane(owner.pane)
						.and_then(|p| p.mint_channel.as_ref()?.rejoin.as_ref())
						!= Some(&t)
				{
					return mint_blocks::error(app, &tr!("mint_rejoin.changed"));
				}
				match result {
					Err(_) => mint_blocks::error(app, &tr!("mint_rejoin.changed")),
					Ok(None) => {
						mint_rejoin::review_ended(app, owner.pane);
					},
					Ok(Some(argv)) => {
						if !app
							.session
							.restart_mint_ssh(owner.pane, &owner.launch, argv)
						{
							mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
						}
						app.render();
					},
				}
			});
		});
	if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(proof.prepare()).is_ok() {
			wake.wake();
		}
	})
	.is_err()
	{
		mint_blocks::error(app, &tr!("mint_rejoin.changed"));
	}
}
