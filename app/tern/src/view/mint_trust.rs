//! A first connection through an authenticated route stays in its own
//! terminal. Only the target identity and catalog digest cross this pipe.
use std::{
	cell::{Cell, RefCell},
	rc::Rc,
	sync::Arc,
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_kit::DialogHandle;
use stencil_ui::NodeId;
use stencil_window::system::DialogResult;

use super::{
	Tern, ask,
	mint_blocks::{Target, error, question},
	mint_channels,
};
use crate::{
	mint_channel::Client,
	mint_store::{Connection, FirstRoute, valid_pin},
};

struct Pending {
	target:    Target,
	pane:      u64,
	owner:     NodeId,
	id:        String,
	route:     Arc<FirstRoute>,
	client:    RefCell<Option<Arc<Client>>>,
	challenge: Cell<Option<(Instant, u64)>>,
	dialog:    Cell<Option<DialogHandle>>,
}

fn verified(entry: &Connection, event: &Value) -> Option<String> {
	let pin = event["fingerprint"].as_str()?;
	(valid_pin(pin)
		&& *event
			== json!({
				"event": "verified", "version": 1, "id": entry.id, "host": entry.host,
				"user": entry.user, "port": entry.port, "fingerprint": pin,
			}))
	.then(|| pin.to_owned())
}

pub(super) fn open(app: &mut Tern, target: Target, route: FirstRoute) {
	let title = if route.argv.last().is_some_and(|s| s == "files") {
		format!("SFTP · {}", route.entry.name)
	} else {
		route.entry.name.clone()
	};
	let initial = app.session.focus_id();
	target.launch(app, route.argv.clone(), title);
	if initial == app.session.focus_id() {
		return;
	}
	let route = Arc::new(route);
	if let Some(id) = app.session.focus_id()
		&& let Some(login) = app
			.session
			.pane_mut(id)
			.and_then(|p| p.mint_channel.as_mut()?.login.as_mut())
	{
		login.first = Some(route.clone());
		login.watching = true;
	}
	watch(app, route);
}

pub(super) fn watch(app: &mut Tern, route: Arc<FirstRoute>) {
	let Some((pane, owner, id)) = app.session.focus_id().and_then(|pane| {
		Some((pane, app.stage.pane_root(pane)?, mint_channels::launched(app, "files")?))
	}) else {
		error(app, &tr!("core.commands.mint_target_changed"));
		return;
	};
	let client = match Client::open("trust", &id) {
		Ok(client) => Arc::new(client),
		Err(reason) => return error(app, &reason),
	};
	let pending = Rc::new(Pending {
		target: Target::capture(app),
		pane,
		owner,
		id,
		route,
		client: RefCell::new(Some(client.clone())),
		challenge: Cell::new(None),
		dialog: Cell::new(None),
	});
	// The pane owns the only strong UI reference. An answer delivered after
	// unmount, even to a restored pane with the same number, is inert.
	client.watch(&mut app.ui, owner, move |doc| {
		// The final EOF notification may disconnect the subscription in
		// this same frame. Keep it alive until its dialog is dismissed.
		let pending = pending.clone();
		super::defer(doc, move |app| pending.read(app));
	});
}

impl Pending {
	fn stop(&self, app: &mut Tern) {
		drop(self.client.take());
		if let Some(dialog) = self.dialog.take() {
			dialog.close(&mut app.ui);
		}
	}

	fn live(&self, app: &Tern) -> bool {
		self.target.matches(app)
			&& app.session.window_focused
			&& app.ui.window_focused()
			&& app
				.session
				.focused()
				.is_some_and(|pane| pane.term.is_some())
			&& app.stage.pane_root(self.pane) == Some(self.owner)
			&& mint_channels::launched(app, "files").as_ref() == Some(&self.id)
			&& self.challenge.get().is_some_and(|(t, epoch)| {
				t.elapsed() < Duration::from_secs(120)
					&& epoch == super::mint_snippets::focus_epoch(&app.ui)
			})
			&& self
				.client
				.borrow()
				.as_ref()
				.is_some_and(|c| matches!(c.try_recv(), Ok(None)))
	}

	fn read(self: &Rc<Self>, app: &mut Tern) {
		let event = self.client.borrow().as_ref().map(|c| c.try_recv());
		let pin = match event {
			Some(Ok(Some(event))) if self.challenge.get().is_none() => {
				verified(&self.route.entry, &event)
			},
			Some(Ok(None)) | None => return,
			_ => None,
		};
		let Some(pin) = pin else {
			return self.stop(app);
		};
		self
			.challenge
			.set(Some((Instant::now(), super::mint_snippets::focus_epoch(&app.ui))));
		self.run(
			app,
			|route, _| route.current(),
			move |pending, app, ()| {
				let weak = Rc::downgrade(pending);
				let msg = question(&pending.route.entry, &pin, true, &pending.route.proof);
				let dialog = ask::drawn_handle(app, msg, move |app, answer| {
					let Some(pending) = weak.upgrade() else {
						return;
					};
					pending.dialog.set(None);
					if !matches!(answer, DialogResult::Message { button: 1, .. }) {
						return pending.stop(app);
					}
					pending.run(
						app,
						move |route, client| {
							let mut entry = route.entry.clone();
							entry.fingerprint = pin.clone();
							let digest = route.accept(pin, || {
								client
									.upgrade()
									.is_some_and(|c| matches!(c.try_recv(), Ok(None)))
							})?;
							let files = route.argv.last().is_some_and(|op| op == "files");
							let ticket = if !files {
								Some(crate::mint_store::rejoin::Ticket::pinned(&entry)?)
							} else {
								None
							};
							let file = if files {
								Some(Arc::new(crate::mint_store::rejoin::Files::capture(&entry)?))
							} else {
								None
							};
							Ok((digest, ticket, file))
						},
						|pending, app, (digest, ticket, file)| {
							if let Some(c) = app
								.session
								.pane_mut(pending.pane)
								.and_then(|p| p.mint_channel.as_mut())
								&& let Some(login) = &mut c.login
							{
								login.first = None;
								login.files = file;
								c.rejoin = ticket;
							}
							let reply = json!({"event":"saved", "digest":digest});
							let sent = pending
								.client
								.borrow()
								.as_ref()
								.is_some_and(|c| c.send(reply).is_ok());
							if !sent {
								pending.stop(app);
							}
						},
					);
				});
				pending.dialog.set(Some(dialog));
			},
		);
	}

	// Lock and check the profile off the UI thread. Validate the live
	// terminal on both sides of every async boundary.
	fn run<T: Send + 'static>(
		self: &Rc<Self>,
		app: &mut Tern,
		work: impl FnOnce(&FirstRoute, std::sync::Weak<Client>) -> Result<T, String> + Send + 'static,
		done: impl FnOnce(&Rc<Self>, &mut Tern, T) + 'static,
	) {
		if !self.live(app) {
			return self.stop(app);
		}
		let Some(client) = self.client.borrow().as_ref().map(Arc::downgrade) else {
			return;
		};
		let route = self.route.clone();
		let weak = Rc::downgrade(self);
		let (tx, rx) = flume::bounded::<Result<T, String>>(1);
		let mut done = Some(done);
		let wake = app.ui.receive(self.owner, rx, move |doc, result| {
			let Some(done) = done.take() else { return };
			let weak = weak.clone();
			super::defer(doc, move |app| {
				let Some(pending) = weak.upgrade() else {
					return;
				};
				if !pending.live(app) {
					return pending.stop(app);
				}
				match result {
					Ok(value) => done(&pending, app, value),
					Err(message) => {
						pending.stop(app);
						error(app, &message);
					},
				}
			});
		});
		if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
			if tx.send(work(&route, client)).is_ok() {
				wake.wake();
			}
		})
		.is_err()
		{
			self.stop(app);
			error(app, &tr!("core.commands.mint_target_changed"));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn verification_is_bound_to_the_complete_endpoint() {
		let entry = Connection {
			id: "unit".into(),
			user: "test".into(),
			host: "127.0.0.1".into(),
			port: 22,
			..Default::default()
		};
		let pin = format!("SHA256:{}", "A".repeat(43));
		let message = json!({"event":"verified", "version":1,"id":"unit","user":"test","host":"127.0.0.1","port":22,"fingerprint":pin});
		assert_eq!(verified(&entry, &message), Some(pin));
		for key in ["event", "version", "id", "host", "port", "user", "fingerprint", "extra"] {
			let mut changed = message.clone();
			changed[key] = json!("changed");
			assert!(verified(&entry, &changed).is_none());
		}
	}
}
