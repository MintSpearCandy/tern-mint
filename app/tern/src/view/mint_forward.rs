//! Live SSH forwards. Bind a review to one launch and to the helper's
//! revision, never to a mutable profile or the newly focused terminal.
use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

mod save;

use serde::Deserialize;
use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, Tag};

use super::{Tern, defer, mint_blocks::Target};
use crate::{
	mint_channel::Client,
	mint_store::{Forward, valid_host},
};

#[derive(Deserialize)]
struct Snapshot {
	// Older helpers only support displaying dynamic rules.
	dynamic_ready:  Option<bool>,
	#[serde(default)]
	remote_control: bool,
	event:          String,
	version:        u8,
	revision:       u64,
	target:         Endpoint,
	rules:          Vec<Row>,
	error:          Option<String>,
}

#[derive(Deserialize)]
struct Endpoint {
	user: String,
	host: String,
	port: u16,
}

#[derive(Deserialize)]
struct Row {
	rule:      Forward,
	temporary: bool,
	phase:     Option<String>,
}

struct Panel {
	h:         DialogHandle,
	target:    Target,
	key:       String,
	child:     u32,
	client:    Client,
	pending:   Cell<bool>,
	replacing: Cell<Option<(u16, u16)>>,
	profile:   bool,
	commit:    RefCell<Option<save::Commit>>,
}

fn owner(app: &Tern) -> Option<u32> {
	let pane = app.session.focused()?;
	if !pane.mint_channel.as_ref()?.shell
		|| pane.error.is_some()
		|| app.session.is_locked(app.session.space)
	{
		return None;
	}
	app.session.local_child_pid(pane)
}

pub(super) fn available(app: &Tern) -> bool {
	owner(app).is_some()
}

pub(super) fn open(app: &mut Tern) {
	let target = Target::capture(app);
	let Some(child) = owner(app) else {
		return;
	};
	if !target.matches(app) {
		return;
	}
	let Some(key) = super::mint_channels::focused(app, "files") else {
		return;
	};
	let profile = app
		.session
		.focused()
		.and_then(|pane| pane.mint_channel.as_ref())
		.is_some_and(|channel| channel.rejoin.is_some());
	let doc = &mut app.ui;
	let h = Dialog::new(tr!("mint_forward.title"))
		.no_cancel()
		.open(doc, app.regions.panel);
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-forward.css");
	doc.add_class(h.layer, "tn-forward");
	doc.attach_component_sheets(h.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	let Ok(client) = Client::forwarding(&key, child) else {
		return unavailable(doc, h);
	};
	h.set_body(doc, |doc, body| line(doc, body, "fw-info", &tr!("projects.loading")));
	let panel = Rc::new(Panel {
		h,
		target,
		key,
		child,
		client,
		pending: Cell::new(true),
		replacing: Cell::new(None),
		profile,
		commit: RefCell::new(None),
	});
	let p = panel.clone();
	panel.client.watch(doc, h.layer, move |doc| {
		let p = p.clone();
		defer(doc, move |app| p.receive(app));
	});
	app.render();
}

fn unavailable(doc: &mut Document, h: DialogHandle) {
	h.set_body(doc, |doc, body| line(doc, body, "fw-error", &tr!("mint_forward.closed")));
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

fn button(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	title: &str,
	click: impl Fn(&mut Document) + 'static,
) {
	let id = node(doc, parent, Tag::Button, class);
	doc.add_classes(id, "btn sm");
	doc.append_text(id, title);
	doc.on_event(id, EventKind::Click, move |doc, _| click(doc));
}

fn field(doc: &mut Document, parent: NodeId, class: &str, label: &str, value: &str) -> NodeId {
	line(doc, parent, "fw-info", label);
	let id = node(doc, parent, Tag::Input, class);
	doc.set_attr(id, "aria-label", label.to_owned());
	doc.set_attr(id, "spellcheck", "false");
	doc.set_attr(id, "autocomplete", "off");
	doc.set_input_value(id, value);
	id
}

fn endpoint(host: &str, port: u16) -> String {
	if host.contains(':') {
		format!("[{host}]:{port}")
	} else {
		format!("{host}:{port}")
	}
}

fn describe(rule: &Forward) -> String {
	let side = match rule.direction.as_str() {
		"local" => tr!("mint_settings.local"),
		"remote" => tr!("mint_settings.remote"),
		_ => tr!("mint_settings.dynamic"),
	};
	let source = format!("{side}  127.0.0.1:{}", rule.listen);
	if rule.direction == "dynamic" {
		source
	} else if rule.direction == "remote" {
		format!("{source} → {} {}", tr!("mint_settings.local"), endpoint(&rule.host, rule.port))
	} else {
		format!("{source} → {}", endpoint(&rule.host, rule.port))
	}
}

impl Snapshot {
	fn header(&self, doc: &mut Document, body: NodeId) {
		let t = &self.target;
		line(doc, body, "fw-target", &format!("SSH · {}@{}", t.user, endpoint(&t.host, t.port)));
		line(doc, body, "fw-info", &tr!("mint_forward.scope"));
	}
}

impl Panel {
	fn current(&self, app: &Tern) -> bool {
		self.target.matches(app)
			&& owner(app) == Some(self.child)
			&& super::mint_channels::focused(app, "files").as_ref() == Some(&self.key)
	}

	fn authorized(&self, app: &Tern) -> bool {
		self.h.is_open(&app.ui)
			&& self.current(app)
			&& app.session.window_focused
			&& app.ui.window_focused()
			&& app.ui.top_layer() == Some(self.h.layer)
			&& app.ui.layer_allows(self.h.body)
			&& app.ui.visible(self.h.body)
	}

	fn receive(self: Rc<Self>, app: &mut Tern) {
		if !self.h.is_open(&app.ui) {
			return;
		}
		if !self.current(app) {
			return unavailable(&mut app.ui, self.h);
		}
		loop {
			let value = match self.client.try_recv() {
				Ok(None) => return,
				Ok(Some(value)) => value,
				Err(_) => return unavailable(&mut app.ui, self.h),
			};
			let Ok(s) = serde_json::from_value::<Snapshot>(value) else {
				return unavailable(&mut app.ui, self.h);
			};
			if s.event != "forwards" || s.version != 1 || s.rules.len() > 8 {
				return unavailable(&mut app.ui, self.h);
			}
			self.pending.set(false);
			if let Some(commit) = self.commit.take() {
				self.persist(app, s, commit);
				return;
			}
			if let Some((listen, port)) = self.replacing.take()
				&& s.error.is_none()
				&& !s
					.rules
					.iter()
					.any(|r| r.rule.direction == "remote" && r.rule.listen == listen)
				&& app.session.window_focused
				&& app.ui.window_focused()
				&& app.ui.top_layer() == Some(self.h.layer)
			{
				// Only a draft. The previous binding has stopped and cannot
				// be restored by going back or dismissing this dialog.
				self.edit(&mut app.ui, Rc::new(s), None, &Forward {
					direction: "remote".into(),
					port,
					..Default::default()
				});
				continue;
			}
			self.list(&mut app.ui, Rc::new(s));
		}
	}

	fn request(self: &Rc<Self>, doc: &mut Document, value: Value) {
		if self.pending.replace(true) {
			return;
		}
		// A delayed click must not borrow focus from a different window
		// or a dialog that was subsequently dismissed.
		let foreground = doc.window_focused() && doc.top_layer() == Some(self.h.layer);
		let p = self.clone();
		defer(doc, move |app| {
			if !p.h.is_open(&app.ui) {
				return;
			}
			if !foreground
				|| !app.session.window_focused
				|| !app.ui.window_focused()
				|| app.ui.top_layer() != Some(p.h.layer)
				|| !app.ui.layer_allows(p.h.body)
				|| !app.ui.visible(p.h.body)
			{
				p.h.set_body(&mut app.ui, |doc, body| {
					line(doc, body, "fw-error", &tr!("mint_forward.inactive"));
				});
				return;
			}
			if !p.current(app) || p.client.send(value).is_err() {
				return unavailable(&mut app.ui, p.h);
			}
			p.h.set_body(&mut app.ui, |doc, body| {
				line(doc, body, "fw-info", &tr!("projects.loading"))
			});
		});
	}

	fn list(self: &Rc<Self>, doc: &mut Document, s: Rc<Snapshot>) {
		self.h.set_body(doc, |doc, body| {
			s.header(doc, body);
			if let Some(code) = s.error.as_deref() {
				let text = match code {
					"stale" => tr!("mint_forward.stale"),
					"busy" => tr!("mint_forward.busy"),
					"limit" => tr!("mint_forward.limit"),
					"same" => tr!("mint_forward.same"),
					"restart" => tr!("mint_forward.restart"),
					"pending" => tr!("mint_forward.pending"),
					"retired" => tr!("mint_forward.retired"),
					"budget" => tr!("mint_forward.budget"),
					"refused" => tr!("mint_forward.refused"),
					"rollback" => tr!("mint_forward.rollback"),
					"noauth" => tr!("mint_forward.socks_setup"),
					_ => tr!("mint_settings.forward_invalid"),
				};
				line(doc, body, "fw-error", &text);
			}
			if s.rules.is_empty() {
				line(doc, body, "fw-empty", &tr!("mint_forward.empty"));
			}
			for row in &s.rules {
				let rule = &row.rule;
				let wrap = node(doc, body, Tag::Div, "fw-row");
				let desc = describe(rule);
				let label = if row.temporary {
					format!("{} · {desc}", tr!("mint_forward.temp"))
				} else {
					desc
				};
				if s.remote_control && rule.direction == "remote" {
					self.remote_row(doc, wrap, s.clone(), row, &label);
					continue;
				}
				line(doc, wrap, "fw-desc", &label);
				let dynamic = rule.direction == "dynamic";
				if rule.direction == "local" || (dynamic && s.dynamic_ready == Some(true)) {
					let edit = if dynamic {
						"fw-edit-socks ghost"
					} else {
						"fw-edit ghost"
					};
					let stop = if dynamic {
						"fw-stop-socks ghost"
					} else {
						"fw-stop ghost"
					};
					let (p, s1, old) = (self.clone(), s.clone(), rule.clone());
					button(doc, wrap, edit, &tr!("mint_settings.edit"), move |doc| {
						p.edit(doc, s1.clone(), Some(old.clone()), &old)
					});
					let (p, s1, old) = (self.clone(), s.clone(), rule.clone());
					button(doc, wrap, stop, &tr!("mint_services.stop"), move |doc| {
						p.review(doc, s1.clone(), Some(old.clone()), None)
					});
				} else if dynamic {
					line(doc, wrap, "fw-info", &tr!("mint_forward.legacy"));
				}
			}
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let p = self.clone();
			button(doc, actions, "fw-refresh ghost", &tr!("mint_forward.refresh"), move |doc| {
				p.request(doc, json!({"op":"list"}))
			});
			if self.profile && s.can_compare() {
				let (p, copy) = (self.clone(), s.clone());
				button(doc, actions, "fw-save ghost", &tr!("mint_retain.open"), move |doc| {
					p.choose(doc, copy.clone())
				});
			}
			if s.dynamic_ready == Some(false) {
				let (p, s1) = (self.clone(), s.clone());
				button(
					doc,
					actions,
					"fw-help-socks ghost",
					&tr!("mint_forward.socks_help"),
					move |doc| p.socks_help(doc, s1.clone()),
				);
			}
			if s.rules.len() < 8 {
				if s.dynamic_ready == Some(true) {
					let (p, s1) = (self.clone(), s.clone());
					button(
						doc,
						actions,
						"fw-add-socks ghost",
						&tr!("mint_forward.add_socks"),
						move |doc| {
							p.edit(doc, s1.clone(), None, &Forward {
								direction: "dynamic".into(),
								..Default::default()
							});
						},
					);
				}
				if s.remote_control {
					let (p, s1) = (self.clone(), s.clone());
					button(
						doc,
						actions,
						"fw-add-remote ghost",
						&tr!("mint_forward.add_remote"),
						move |doc| {
							p.edit(doc, s1.clone(), None, &Forward {
								direction: "remote".into(),
								..Default::default()
							});
						},
					);
				}
				let p = self.clone();
				button(doc, actions, "fw-add", &tr!("mint_forward.add"), move |doc| {
					p.edit(doc, s.clone(), None, &Forward::default())
				});
			} else {
				line(doc, actions, "fw-info", &tr!("mint_forward.limit"));
			}
		});
	}

	fn socks_help(self: &Rc<Self>, doc: &mut Document, s: Rc<Snapshot>) {
		self.h.set_body(doc, |doc, body| {
			s.header(doc, body);
			line(doc, body, "fw-setup", &tr!("mint_forward.socks_setup"));
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let p = self.clone();
			button(doc, actions, "fw-back ghost", &tr!("snips.back"), move |doc| {
				p.list(doc, s.clone())
			});
		});
	}

	fn remote_row(
		self: &Rc<Self>,
		doc: &mut Document,
		wrap: NodeId,
		s: Rc<Snapshot>,
		row: &Row,
		label: &str,
	) {
		let phase = row.phase.as_deref();
		let status = match phase {
			Some("active") => tr!("mint_forward.enabled"),
			Some("opening" | "late") => tr!("mint_forward.late"),
			Some("blocked") => tr!("mint_forward.blocked"),
			_ => tr!("mint_forward.wait_stop"),
		};
		doc.add_class(wrap, "fw-remote");
		let desc = node(doc, wrap, Tag::Div, "fw-desc");
		line(doc, desc, "fw-rule", label);
		line(
			doc,
			desc,
			if phase == Some("active") {
				"fw-info"
			} else {
				"fw-error"
			},
			&status,
		);
		if phase == Some("active") {
			let (p, s1, old) = (self.clone(), s.clone(), row.rule.clone());
			button(doc, wrap, "fw-change-remote ghost", &tr!("mint_forward.change"), move |doc| {
				p.revoke(doc, s1.clone(), old.clone(), true)
			});
		}
		if matches!(phase, Some("active" | "blocked")) {
			let (p, old) = (self.clone(), row.rule.clone());
			let stop = if phase == Some("blocked") {
				tr!("mint_forward.retry")
			} else {
				tr!("mint_services.stop")
			};
			button(doc, wrap, "fw-stop-remote ghost", &stop, move |doc| {
				p.revoke(doc, s.clone(), old.clone(), false)
			});
		}
	}

	fn revoke(self: &Rc<Self>, doc: &mut Document, s: Rc<Snapshot>, old: Forward, edit: bool) {
		self.h.set_body(doc, |doc, body| {
			s.header(doc, body);
			line(doc, body, "fw-old", &describe(&old));
			line(doc, body, "fw-info", &tr!("mint_forward.revoke"));
			if edit {
				line(doc, body, "fw-info", &tr!("mint_forward.change_hint"));
			}
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let revision = s.revision;
			let p = self.clone();
			button(doc, actions, "fw-back ghost", &tr!("snips.back"), move |doc| {
				p.list(doc, s.clone())
			});
			let p = self.clone();
			button(doc, actions, "fw-apply", &tr!("mint_services.stop"), move |doc| {
				if edit {
					let port = if old.host == "127.0.0.1" { old.port } else { 0 };
					p.replacing.set(Some((old.listen, port)));
				}
				p.request(doc, json!({"op":"revoke","revision":revision,"listen":old.listen}));
			});
		});
	}

	fn edit(
		self: &Rc<Self>,
		doc: &mut Document,
		s: Rc<Snapshot>,
		old: Option<Forward>,
		initial: &Forward,
	) {
		self.h.set_body(doc, |doc, body| {
			s.header(doc, body);
			let number = |n: u16| if n == 0 { String::new() } else { n.to_string() };
			let remote = initial.direction == "remote";
			let dynamic = initial.direction == "dynamic";
			if remote {
				line(doc, body, "fw-info", &tr!("mint_forward.remote_hint"));
			} else if dynamic {
				line(doc, body, "fw-info", &tr!("mint_forward.socks_hint"));
			}
			if old.is_some() && !dynamic {
				line(doc, body, "fw-info", &tr!("mint_forward.restart"));
			}
			let side = if remote {
				tr!("mint_settings.remote")
			} else {
				tr!("mint_settings.local")
			};
			let listen = field(
				doc,
				body,
				"fw-listen",
				&format!("{side} 127.0.0.1 · {}", tr!("mint_settings.listen")),
				&number(initial.listen),
			);
			let host = (!remote && !dynamic)
				.then(|| field(doc, body, "fw-host", &tr!("mint_forward.host"), &initial.host));
			let destination = if remote {
				tr!("mint_forward.destination")
			} else {
				tr!("mint_settings.port")
			};
			let port =
				(!dynamic).then(|| field(doc, body, "fw-port", &destination, &number(initial.port)));
			let err = node(doc, body, Tag::Div, "fw-error");
			let message = doc.append_text(err, "");
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let (p, s1) = (self.clone(), s.clone());
			button(doc, actions, "fw-cancel ghost", &tr!("mint_settings.cancel"), move |doc| {
				p.list(doc, s1.clone())
			});
			let p = self.clone();
			button(doc, actions, "fw-review", &tr!("mint_forward.review"), move |doc| {
				let listen = doc.input_value(listen).trim().parse().unwrap_or(0);
				let rule = if let Some(port) = port {
					Forward {
						direction: if remote { "remote" } else { "local" }.into(),
						listen,
						host: host.map_or_else(
							|| "127.0.0.1".into(),
							|id| doc.input_value(id).trim().to_owned(),
						),
						port: doc.input_value(port).trim().parse().unwrap_or(0),
					}
				} else {
					Forward { direction: "dynamic".into(), listen, ..Default::default() }
				};
				if dynamic && rule.listen == 0 {
					doc.set_text(message, &tr!("mint_forward.socks_invalid"));
				} else if !dynamic && (rule.listen == 0 || rule.port == 0 || !valid_host(&rule.host)) {
					doc.set_text(message, &tr!("mint_settings.forward_invalid"));
				} else if Some(&rule) == old.as_ref() {
					doc.set_text(message, &tr!("mint_forward.same"));
				} else if old.as_ref().is_some_and(|old| old.listen == rule.listen) {
					doc.set_text(message, &tr!("mint_forward.restart"));
				} else {
					p.review(doc, s.clone(), old.clone(), Some(rule));
				}
			});
		});
	}

	fn review(
		self: &Rc<Self>,
		doc: &mut Document,
		s: Rc<Snapshot>,
		old: Option<Forward>,
		next: Option<Forward>,
	) {
		self.h.set_body(doc, |doc, body| {
			s.header(doc, body);
			if let Some(rule) = &old {
				line(
					doc,
					body,
					"fw-old",
					&format!("{} · {}", tr!("mint_services.stop"), describe(rule)),
				);
				line(doc, body, "fw-info", &tr!("mint_forward.disconnect"));
				if rule.direction == "dynamic" && next.is_none() {
					line(doc, body, "fw-info", &tr!("mint_forward.socks_retained"));
				}
			}
			let revision = s.revision;
			let previous = old.as_ref().map(|r| r.listen);
			let request = if let Some(rule) = &next {
				line(doc, body, "fw-new", &describe(rule));
				if rule.direction == "dynamic" {
					line(doc, body, "fw-info", &tr!("mint_forward.socks_trust"));
					json!({"op":"socks","revision":revision,"previous":previous,"listen":rule.listen})
				} else if rule.direction == "remote" {
					line(doc, body, "fw-info", &tr!("mint_forward.trust"));
					json!({"op":"start","revision":revision,"listen":rule.listen,"port":rule.port})
				} else {
					line(doc, body, "fw-info", &tr!("mint_forward.exposure"));
					json!({
						 "op": "set",
						 "revision": revision,
						 "previous": previous,
						 "listen": rule.listen,
						 "host": rule.host,
						 "port": rule.port
					})
				}
			} else if old.as_ref().is_some_and(|rule| rule.direction == "dynamic") {
				json!({"op":"stopsocks","revision":revision,"listen":previous})
			} else {
				json!({"op":"stop","revision":revision,"listen":previous})
			};
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let p = self.clone();
			let label = if next.is_some() {
				tr!("mint_settings.apply")
			} else {
				tr!("mint_services.stop")
			};
			button(doc, actions, "fw-back ghost", &tr!("snips.back"), move |doc| match &next {
				Some(rule) => p.edit(doc, s.clone(), old.clone(), rule),
				None => p.list(doc, s.clone()),
			});
			let p = self.clone();
			button(doc, actions, "fw-apply", &label, move |doc| p.request(doc, request.clone()));
		});
	}
}
