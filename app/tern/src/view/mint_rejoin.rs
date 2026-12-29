//! Recheck a saved SSH profile and review any login steps. Modern SSH
//! blocks replace only this pane's PTY, older helpers retain the new-tab path.
use std::rc::Rc;

use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, Tag};

use super::{
	Tern, defer,
	mint_blocks::{Target, error},
};
use crate::{
	mint_store::{
		Connection,
		rejoin::{Review, Ticket},
	},
	session::{Landing, Pane},
};

pub(super) fn ended(p: &Pane) -> bool {
	p.term.is_none()
		&& (p.error.is_some() || p.exited.is_some())
		&& p.mint_channel.as_ref().is_some_and(|c| c.rejoin.is_some())
}

pub(super) fn available(app: &Tern) -> bool {
	super::mint::enabled()
		&& !app.session.is_locked(app.session.space)
		&& app.session.focused().is_some_and(ended)
}

#[derive(Clone)]
struct Source {
	pane:       u64,
	same_block: bool,
	target:     Target,
	channel:    String,
	ticket:     Ticket,
}

impl Source {
	fn current(&self, app: &Tern) -> bool {
		self.target.matches(app)
			&& (available(app) || self.same_block)
			&& !app.session.is_locked(app.session.space)
			&& app.session.nav.sync_input.is_none()
			&& app
				.mint_files
				.copy_ticket(&self.channel, self.pane)
				.is_none()
			&& app.session.focused().is_some_and(|p| {
				p.restart_id.is_none()
					&& p
						.mint_channel
						.as_ref()
						.is_some_and(|c| c.id == self.channel && c.rejoin.as_ref() == Some(&self.ticket))
			})
	}
}

// Never fall through to restarting a local shell when the review went stale.
pub(super) fn intercept(app: &mut Tern, id: u64) -> bool {
	if super::mint_ssh::intercept(app, id) {
		return true;
	}
	review_ended(app, id)
}

pub(super) fn review_ended(app: &mut Tern, id: u64) -> bool {
	let Some(channel) = app
		.session
		.pane(id)
		.filter(|p| {
			ended(p)
				|| p
					.mint_channel
					.as_ref()
					.and_then(|c| c.login.as_ref())
					.is_some_and(|l| l.ready())
		})
		.and_then(|p| p.mint_channel.as_ref())
	else {
		return false;
	};
	let Some(ticket) = channel.rejoin.clone() else {
		return false;
	};
	let source = Source {
		pane:       id,
		same_block: channel.login.is_some(),
		target:     Target::capture(app),
		channel:    channel.id.clone(),
		ticket:     ticket.clone(),
	};
	if !source.current(app) {
		error(app, &tr!("core.commands.mint_target_changed"));
		return true;
	}
	let doc = &mut app.ui;
	let h = Dialog::new(tr!("mint_rejoin.title"))
		.no_cancel()
		.open(doc, app.regions.panel);
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-rejoin.css");
	doc.add_class(h.layer, "tn-rejoin");
	doc.attach_component_sheets(h.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	h.set_body(doc, |doc, body| line(doc, body, "rj-detail", &tr!("projects.loading")));
	work(
		doc,
		h,
		source,
		move || ticket.review(),
		move |app, source, review| {
			show(&mut app.ui, h, source, Rc::new(review), false);
		},
	);
	app.render();
	true
}

fn node(doc: &mut Document, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let id = doc.create(tag);
	doc.add_classes(id, class);
	doc.append(parent, id);
	id
}

fn line(doc: &mut Document, parent: NodeId, class: &str, text: &str) {
	let id = node(doc, parent, Tag::Div, class);
	doc.append_text(id, text);
}

fn action(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	title: &str,
	click: impl Fn(&mut Document) + 'static,
) {
	let button = node(doc, parent, Tag::Button, class);
	doc.add_classes(button, "btn sm");
	doc.append_text(button, title);
	doc.on_event(button, EventKind::Click, move |doc, _| click(doc));
}

fn stale(doc: &mut Document, h: DialogHandle) {
	h.set_body(doc, |doc, body| {
		line(doc, body, "rj-stale", &tr!("mint_rejoin.changed"));
		let row = node(doc, body, Tag::Div, "rj-row");
		action(doc, row, "rj-cancel ghost", &tr!("stage.ask.cancel"), move |doc| h.close(doc));
		action(doc, row, "rj-manager", &tr!("core.commands.mint_connections"), move |doc| {
			h.close(doc);
			defer(doc, super::mint::open);
		});
	});
}

fn work<T: Send + 'static>(
	doc: &mut Document,
	h: DialogHandle,
	source: Source,
	read: impl FnOnce() -> Result<T, String> + Send + 'static,
	done: impl FnOnce(&mut Tern, Source, T) + 'static,
) {
	if !h.is_open(doc) || doc.attr(h.body, "inert").is_some() {
		return;
	}
	doc.set_attr(h.body, "inert", true);
	let (tx, rx) = flume::bounded(1);
	let mut once = Some((done, source));
	let wake = doc.receive(h.body, rx, move |doc, result: Result<T, String>| {
		let Some((done, source)) = once.take() else {
			return;
		};
		defer(doc, move |app| {
			if !h.is_open(&app.ui) {
				return;
			}
			app.ui.remove_attr(h.body, "inert");
			if !source.current(app) {
				h.close(&mut app.ui);
				error(app, &tr!("core.commands.mint_target_changed"));
			} else if let Ok(value) = result {
				done(app, source, value);
			} else {
				stale(&mut app.ui, h);
			}
			app.render();
		});
	});
	if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(read()).is_ok() {
			wake.wake();
		}
	})
	.is_err()
	{
		doc.remove_attr(h.body, "inert");
		stale(doc, h);
	}
}

fn endpoint(doc: &mut Document, parent: NodeId, e: &Connection, standalone: bool) {
	let auth = if e.interactive {
		tr!("mint_settings.interactive")
	} else if standalone && e.remember {
		tr!("mint_rejoin.saved")
	} else if e.password {
		tr!("mint_settings.password")
	} else if e.prompt {
		tr!("mint_settings.prompt")
	} else {
		tr!("mint_settings.key")
	};
	line(doc, parent, "rj-host", &format!("{} · {auth}", e.summary()));
	line(doc, parent, "rj-detail", &e.fingerprint);
}

fn show(doc: &mut Document, h: DialogHandle, source: Source, review: Rc<Review>, steps: bool) {
	h.set_body(doc, |doc, body| {
		let e = &review.entry;
		line(doc, body, "rj-name", &e.name);
		endpoint(doc, body, e, true);
		let list = node(doc, body, Tag::Div, "rj-list");
		for j in review.jumps.iter().rev() {
			line(doc, list, "rj-detail", &tr!("mint_build.via", route = j.name.as_str()));
			endpoint(doc, list, j, false);
		}
		if review.jumps.is_empty() && !e.route.is_empty() {
			let user = if e.proxy_user.is_empty() {
				String::new()
			} else {
				format!("{}@", e.proxy_user)
			};
			line(
				doc,
				list,
				"rj-detail",
				&tr!(
					"mint_build.via",
					route = format!("{} · {user}{}:{}", e.route, e.proxy_host, e.proxy_port)
				),
			);
		}
		if !e.forwards.is_empty() {
			line(doc, list, "rj-name", &tr!("mint_settings.forwards"));
			for f in &e.forwards {
				if f.direction == "dynamic" {
					line(
						doc,
						list,
						"rj-detail",
						&format!("{} · 127.0.0.1:{}", tr!("mint_settings.dynamic"), f.listen),
					);
					continue;
				}
				let side = if f.direction == "local" {
					tr!("mint_settings.local")
				} else {
					tr!("mint_settings.remote")
				};
				line(
					doc,
					list,
					"rj-detail",
					&format!("{side} · 127.0.0.1:{} → {}:{}", f.listen, f.host, f.port),
				);
			}
		}
		if steps {
			line(doc, list, "rj-name", &tr!("mint_settings.login"));
			for (i, s) in e.login.iter().enumerate() {
				let mut label =
					format!("{} · {} s", i + 1, if s.timeout == 0 { 15 } else { s.timeout });
				if s.optional {
					label.push_str(&format!(" · {}", tr!("mint_settings.optional")));
				}
				if s.regex {
					label.push_str(&format!(" · {}", tr!("mint_settings.regex")));
				}
				line(doc, list, "rj-detail", &label);
				line(doc, list, "rj-step", &format!("{:?} → {:?}", s.expect, s.send));
			}
		}
		line(
			doc,
			body,
			"rj-detail",
			&if source.same_block {
				if steps {
					tr!("mint_ssh.once")
				} else {
					tr!("mint_ssh.in_place")
				}
			} else if steps {
				tr!("mint_rejoin.once")
			} else {
				tr!("mint_rejoin.fresh")
			},
		);
		let row = node(doc, body, Tag::Div, "rj-row");
		action(doc, row, "rj-cancel ghost", &tr!("stage.ask.cancel"), move |doc| h.close(doc));
		if !e.login.is_empty() {
			let (next, preview) = (source.clone(), review.clone());
			let label = if steps {
				tr!("projects.back").into_owned()
			} else {
				tr!("mint_rejoin.steps", n = e.login.len())
			};
			action(doc, row, "rj-steps", &label, move |doc| {
				show(doc, h, next.clone(), preview.clone(), !steps)
			});
		}
		let (class, button) = if steps {
			("rj-run accent", tr!("mint_rejoin.run"))
		} else if e.login.is_empty() {
			(
				"rj-connect accent",
				if source.same_block {
					tr!("mint_ssh.retry")
				} else {
					tr!("mint_rejoin.connect")
				},
			)
		} else {
			("rj-connect accent", tr!("mint_rejoin.skip"))
		};
		let name = e.name.clone();
		action(doc, row, class, &button, move |doc| {
			let approved = (*review).clone();
			let title = name.clone();
			work(
				doc,
				h,
				source.clone(),
				move || approved.prepare(steps),
				move |app, origin, argv| {
					h.close(&mut app.ui);
					let ok = if origin.same_block {
						app.session
							.restart_mint_ssh(origin.pane, &origin.channel, argv)
					} else {
						app.session
							.open_mint_ssh(argv, Landing::Tab, title, origin.ticket)
					};
					if !ok {
						error(app, &tr!("core.commands.mint_target_changed"));
					}
				},
			);
		});
	});
}
