//! A short-lived device inspector. The node owns its pipe and drafts.
//! Dismissal drops the subscription and cancels any outstanding send.
mod model;

use std::{cell::Cell, rc::Rc};

use model::Window;
use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, ScrollBehavior, Tag};

use super::{Tern, defer, mint_blocks, mint_channels};
use crate::{
	mint_channel::Client,
	mint_store::device_shortcuts::{self as shortcuts, Draft, Entry, FORMATS},
};

struct Inspector {
	dialog:       DialogHandle,
	client:       Option<Client>,
	launch:       String,
	ready:        bool,
	window:       Window,
	frozen:       Option<Window>,
	as_text:      bool,
	view:         [NodeId; 2],
	pause:        NodeId,
	viewport:     NodeId,
	content:      NodeId,
	stats:        NodeId,
	clock:        NodeId,
	formats:      Vec<NodeId>,
	kind:         usize,
	payload:      NodeId,
	count:        NodeId,
	delay:        NodeId,
	name:         NodeId,
	saved:        NodeId,
	shortcuts:    Vec<Entry>,
	save_button:  NodeId,
	storage_note: NodeId,
	removing:     Option<usize>,
	notice:       NodeId,
	preview:      Option<Draft>,
	action:       NodeId,
	number:       u64,
	sending:      bool,
}

fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let node = doc.create(Tag::Div);
	doc.add_class(node, class);
	doc.append(parent, node);
	node
}

fn text(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let node = part(doc, parent, class);
	doc.append_text(node, value)
}

fn input(doc: &mut Document, parent: NodeId, class: &str, label: &str, value: &str) -> NodeId {
	let node = doc.create(Tag::Input);
	doc.add_class(node, class);
	doc.add_class(node, "pf-in");
	doc.set_attr(node, "aria-label", label.to_owned());
	doc.set_attr(node, "placeholder", label.to_owned());
	doc.set_attr(node, "spellcheck", "false");
	doc.set_attr(node, "autocomplete", "off");
	doc.append(parent, node);
	doc.set_input_value(node, value);
	node
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	body: NodeId,
	class: &str,
	label: &str,
	handler: impl Fn(&mut Document, &mut Inspector) + 'static,
) -> NodeId {
	let node = doc.create(Tag::Button);
	for c in ["btn", "sm", "ghost", class] {
		doc.add_class(node, c);
	}
	doc.append_text(node, label);
	doc.append(parent, node);
	doc.on_event(node, EventKind::Click, move |doc, ev| {
		ev.stop();
		doc.with_node_state::<Inspector, _>(body, |doc, state| {
			if state.dialog.is_open(doc) {
				handler(doc, state);
			}
		});
	});
	node
}

fn label(doc: &mut Document, button: NodeId, value: &str) {
	doc.set_text(doc.children(button)[0], value);
}

impl Inspector {
	fn draw(&self, doc: &mut Document) {
		for (i, btn) in self.view.iter().enumerate() {
			doc.set_attr(*btn, "aria-pressed", (self.as_text == (i == 1)).to_string());
		}
		let window = self.frozen.as_ref().unwrap_or(&self.window);
		let text = if window.len() == 0 {
			tr!("mint_debug.waiting").into_owned()
		} else {
			window.render(self.as_text)
		};
		doc.set_text(self.content, &text);
		doc.toggle_class(self.viewport, "empty", window.len() == 0);
		doc.toggle_class(self.viewport, "plain", self.as_text);
		let mut stats = format!("RX {} B", window.end);
		if window.len() == Window::LIMIT {
			stats.push_str(&format!(" · {}", tr!("mint_debug.recent")));
		}
		if window.gap {
			stats.push_str(&format!(" · {}", tr!("mint_debug.lost")));
		}
		doc.set_text(self.stats, &stats);
		doc.set_text(self.clock, &window.clock);
		let viewport = self.viewport;
		doc.after_layout(viewport, move |doc| {
			doc.scroll_to(viewport, 0.0, 100000.0, ScrollBehavior::Instant)
		});
	}

	fn receive(&mut self, doc: &mut Document) {
		if !self.dialog.is_open(doc) {
			self.client = None;
			return;
		}
		let mut dirty = false;
		// Bound work per wake. The coalesced signal may already have been
		// consumed, so schedule the remaining drain on this node only.
		for i in 0..32 {
			let Some(client) = &self.client else { break };
			let event = match client.try_recv() {
				Ok(None) => break,
				Ok(Some(event)) => event,
				Err(_) => {
					self.disconnect(doc);
					break;
				},
			};
			match event["event"].as_str() {
				Some("ready") if !self.ready && event["version"] == 1 => {
					let Some(target) = event["target"].as_str() else {
						self.disconnect(doc);
						break;
					};
					self.dialog.set_subtitle(doc, Some(target));
					self.ready = true;
					doc.remove_attr(self.action, "disabled");
				},
				Some("rx") if self.ready => {
					if self.window.push(&event).is_none() {
						self.disconnect(doc);
						break;
					}
					dirty = true;
				},
				Some("gap") => {
					self.window.gap = true;
					dirty = true;
				},
				_ if self.sending && event["id"] == self.number => self.progress(doc, &event),
				_ => {},
			}
			if i == 31 {
				let owner = self.dialog.body;
				doc.after_for(owner, 16.0, move |doc| {
					doc.with_node_state::<Self, _>(owner, |doc, p| p.receive(doc));
				});
			}
		}
		if dirty && self.frozen.is_none() {
			self.draw(doc);
		}
	}

	fn progress(&mut self, doc: &mut Document, event: &Value) {
		let sent = event["sent"].as_u64().unwrap_or(0);
		let msg = match event["event"].as_str() {
			Some("progress") => {
				doc.set_text(self.notice, &format!("TX {sent} B"));
				return;
			},
			Some("done") => format!("{} · {sent} B", tr!("mint_debug.sent")),
			Some("cancelled") => tr!("mint_debug.cancelled").into_owned(),
			_ if event["code"] == "busy" => tr!("mint_debug.busy").into_owned(),
			_ => tr!("mint_debug.invalid").into_owned(),
		};
		self.sending = false;
		label(doc, self.action, &tr!("mint_debug.preview"));
		doc.set_text(self.notice, &msg);
	}

	fn disconnect(&mut self, doc: &mut Document) {
		self.ready = false;
		self.client = None;
		self.sending = false;
		self.preview = None;
		doc.set_attr(self.action, "disabled", true);
		label(doc, self.action, &tr!("mint_debug.preview"));
		self
			.dialog
			.set_subtitle(doc, Some(&tr!("mint_debug.closed")));
	}

	fn draft(&self, doc: &Document) -> Option<Draft> {
		let count = doc.input_value(self.count).parse().ok()?;
		let delay = doc.input_value(self.delay).parse().ok()?;
		Some(Draft { kind: self.kind, data: doc.input_value(self.payload).to_string(), count, delay })
	}

	fn invalidate(&mut self, doc: &mut Document) {
		self.preview = None;
		if !self.sending {
			label(doc, self.action, &tr!("mint_debug.preview"));
			doc.set_text(self.notice, "");
		}
		for (i, btn) in self.formats.iter().enumerate() {
			doc.set_attr(*btn, "aria-pressed", (i == self.kind).to_string());
		}
		let hint = if self.kind == 0 {
			tr!("mint_debug.hex")
		} else {
			tr!("mint_debug.input")
		};
		doc.set_attr(self.payload, "placeholder", hint.into_owned());
	}

	fn submit(&mut self, doc: &mut Document, focused: Option<&str>) {
		if !self.ready || !self.dialog.is_open(doc) {
			return;
		}
		if self.sending {
			if self
				.client
				.as_ref()
				.unwrap()
				.send(json!({"op":"cancel","id":self.number}))
				.is_err()
			{
				self.disconnect(doc);
			}
			return;
		}
		let preview = self.preview.take();
		self.invalidate(doc);
		if focused != Some(&self.launch) {
			doc.set_text(self.notice, &tr!("mint_debug.changed"));
			return;
		}
		let Some(draft) = self.draft(doc) else {
			doc.set_text(self.notice, &tr!("mint_debug.invalid"));
			return;
		};
		let Some(bytes) = draft.bytes() else {
			let error = if self.kind == 0
				&& draft
					.data
					.split_ascii_whitespace()
					.any(|s| stencil_encoding::hex::decode(s.as_bytes()).is_none())
			{
				tr!("mint_debug.invalid_hex")
			} else {
				tr!("mint_debug.invalid")
			};
			doc.set_text(self.notice, &error);
			return;
		};
		if preview.as_ref() != Some(&draft) {
			let sample = bytes
				.iter()
				.take(12)
				.map(|b| format!("{b:02X}"))
				.collect::<Vec<_>>()
				.join(" ");
			let ellipsis = if bytes.len() > 12 { " …" } else { "" };
			doc.set_text(
				self.notice,
				&format!("{sample}{ellipsis} · {} B × {}", bytes.len(), draft.count),
			);
			self.preview = Some(draft);
			label(doc, self.action, &tr!("mint_debug.send"));
			return;
		}
		self.number += 1;
		let command = json!({"op":"send","id":self.number,"format":FORMATS[self.kind],"data":draft.data,"count":draft.count,"delay":draft.delay});
		if self.client.as_ref().unwrap().send(command).is_err() {
			self.disconnect(doc);
			return;
		}
		self.sending = true;
		label(doc, self.action, &tr!("mint_debug.stop"));
		doc.set_text(self.notice, "TX 0 B");
	}

	fn storage(&mut self, doc: &mut Document, next: Option<Vec<Entry>>) {
		let owner = self.saved;
		let owner_for_body = self.dialog.body;
		doc.set_attr(owner, "inert", true);
		doc.set_attr(self.save_button, "disabled", true);
		let previous = self.shortcuts.clone();
		let added = next
			.as_ref()
			.is_some_and(|changes| changes.len() > previous.len());
		let (tx, rx) = flume::bounded(1);
		let wake = doc.receive(owner, rx, move |doc, result: Result<Vec<Entry>, String>| {
			doc.with_node_state::<Self, _>(owner_for_body, |doc, p| {
				if !p.dialog.is_open(doc) {
					return;
				}
				doc.remove_attr(owner, "inert");
				match result {
					Ok(entries) => {
						p.shortcuts = entries;
						p.removing = None;
						if added
							&& p
								.shortcuts
								.last()
								.is_some_and(|item| item.name == doc.input_value(p.name).trim())
						{
							doc.set_input_value(p.name, "");
						}
						p.list(doc);
						doc.remove_attr(p.save_button, "disabled");
					},
					Err(_) => {
						doc.set_text(p.storage_note, &tr!("mint_debug.storage_error"));
						doc.set_attr(owner, "inert", true);
					},
				}
			});
		});
		if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
			let result = match next {
				None => shortcuts::load(),
				Some(entries) => shortcuts::replace(&previous, entries),
			};
			if tx.send(result).is_ok() {
				wake.wake();
			}
		})
		.is_err()
		{
			doc.set_text(self.storage_note, &tr!("mint_debug.storage_error"));
		}
	}

	fn save(&mut self, doc: &mut Document) {
		if doc.attr(self.save_button, "disabled").is_some() {
			return;
		}
		let name = doc.input_value(self.name).trim().to_owned();
		self.invalidate(doc);
		if name.is_empty()
			|| name.len() > 64
			|| name.chars().any(char::is_control)
			|| self.shortcuts.len() >= shortcuts::MAX
			|| self
				.shortcuts
				.iter()
				.any(|item| item.name.eq_ignore_ascii_case(&name))
		{
			doc.set_text(self.notice, &tr!("mint_debug.name_error"));
			return;
		}
		let Some(draft) = self.draft(doc).filter(|d| d.bytes().is_some()) else {
			doc.set_text(self.notice, &tr!("mint_debug.invalid"));
			return;
		};
		let mut next = self.shortcuts.clone();
		next.push(Entry { name, draft });
		self.storage(doc, Some(next));
	}

	fn list(&self, doc: &mut Document) {
		for child in doc.children(self.saved).to_vec() {
			doc.remove(child);
		}
		for (i, entry) in self.shortcuts.iter().enumerate() {
			let row = part(doc, self.saved, "md-row");
			button(doc, row, self.dialog.body, "md-load", &entry.name, move |doc, p| {
				let draft = &p.shortcuts[i].draft;
				p.kind = draft.kind;
				doc.set_input_value(p.payload, &draft.data);
				doc.set_input_value(p.count, &draft.count.to_string());
				doc.set_input_value(p.delay, &draft.delay.to_string());
				p.invalidate(doc);
				if p.removing.take().is_some() {
					p.list(doc);
				}
			});
			let remove = if self.removing == Some(i) {
				tr!("mint_debug.confirm_remove")
			} else {
				tr!("mint_debug.remove")
			};
			button(doc, row, self.dialog.body, "md-remove", &remove, move |doc, p| {
				if p.removing == Some(i) {
					let mut next = p.shortcuts.clone();
					next.remove(i);
					p.storage(doc, Some(next));
				} else {
					p.removing = Some(i);
					p.list(doc);
				}
			});
		}
	}
}

pub(super) fn open(app: &mut Tern, id: &str) {
	let client = match Client::open("debug", id) {
		Ok(v) => v,
		Err(error) => {
			mint_blocks::error(app, &error);
			return;
		},
	};
	let owner = Rc::new(Cell::new(None));
	let close = owner.clone();
	let dialog = Dialog::new(tr!("mint_debug.title"))
		.subtitle(tr!("mint_debug.connecting"))
		.no_cancel()
		.dismiss_on_backdrop()
		.on_close(move |doc| {
			if let Some(body) = close.get() {
				doc.with_node_state::<Inspector, _>(body, |_, state| state.client = None);
			}
		})
		.open(&mut app.ui, app.regions.panel);
	let doc = &mut app.ui;
	owner.set(Some(dialog.body));
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-debug.css");
	doc.add_class(dialog.layer, "tn-mint-debug");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	dialog.set_body(doc, |doc, body| {
		let bar = part(doc, body, "md-row");
		let view = ["HEX", &tr!("mint_debug.text")].map(|s| {
			let text = s != "HEX";
			button(doc, bar, body, if text { "md-text" } else { "md-hex" }, s, move |doc, p| {
				p.as_text = text;
				p.draw(doc);
			})
		});
		let pause = button(doc, bar, body, "md-pause", &tr!("mint_debug.pause"), |doc, p| {
			if p.frozen.take().is_none() {
				p.frozen = Some(p.window.clone());
				label(doc, p.pause, &tr!("mint_debug.resume"));
			} else {
				label(doc, p.pause, &tr!("mint_debug.pause"));
				p.draw(doc);
			}
		});
		button(doc, bar, body, "md-clear", &tr!("mint_debug.clear"), |doc, p| {
			p.window = Window::default();
			if let Some(window) = &mut p.frozen {
				*window = Window::default();
			}
			p.draw(doc);
		});
		let stats = text(doc, body, "md-stats", "");
		let viewport = part(doc, body, "md-stream");
		let content = doc.append_text(viewport, "");
		let clock = text(doc, body, "md-clock", "");
		let bar = part(doc, body, "md-row");
		text(doc, bar, "md-title", &tr!("mint_debug.draft"));
		let mut formats = Vec::new();
		for (kind, title) in ["HEX", "UTF-8", "+CR", "+LF", "+CRLF"]
			.into_iter()
			.enumerate()
		{
			formats.push(button(doc, bar, body, &format!("md-type-{kind}"), title, move |doc, p| {
				p.kind = kind;
				p.invalidate(doc);
			}));
		}
		let payload = input(doc, body, "md-payload", &tr!("mint_debug.input"), "");
		let bar = part(doc, body, "md-row");
		text(doc, bar, "md-meta", &tr!("mint_debug.count"));
		let count = input(doc, bar, "md-count", &tr!("mint_debug.count"), "1");
		text(doc, bar, "md-meta", &tr!("mint_debug.delay"));
		let delay = input(doc, bar, "md-delay", &tr!("mint_debug.delay"), "200");
		let action =
			button(doc, bar, body, "md-action", &tr!("mint_debug.preview"), move |doc, _| {
				defer(doc, move |app| {
					let focus = mint_channels::focused(app, "debug");
					app.ui
						.with_node_state::<Inspector, _>(body, |doc, p| p.submit(doc, focus.as_deref()));
				});
			});
		doc.remove_class(action, "ghost");
		doc.add_class(action, "accent");
		doc.set_attr(action, "disabled", true);
		let notice = text(doc, body, "md-notice", "");
		let bar = part(doc, body, "md-row");
		let name = input(doc, bar, "md-name", &tr!("mint_debug.name"), "");
		let save_button =
			button(doc, bar, body, "md-save", &tr!("mint_debug.save"), |doc, p| p.save(doc));
		let storage_note = text(doc, body, "md-meta", &tr!("mint_debug.storage_note"));
		let saved = part(doc, body, "md-shortcuts");
		for field in [payload, count, delay] {
			doc.on_event(field, EventKind::Input, move |doc, _| {
				doc.with_node_state::<Inspector, _>(body, |doc, p| p.invalidate(doc));
			});
		}
		client.watch(doc, body, move |doc| {
			doc.with_node_state::<Inspector, _>(body, |doc, p| p.receive(doc));
		});
		let mut state = Inspector {
			dialog,
			client: Some(client),
			launch: id.to_owned(),
			ready: false,
			window: Window::default(),
			frozen: None,
			as_text: false,
			view,
			pause,
			viewport,
			content,
			stats,
			clock,
			formats,
			kind: 0,
			payload,
			count,
			delay,
			name,
			saved,
			shortcuts: Vec::new(),
			save_button,
			storage_note,
			removing: None,
			notice,
			preview: None,
			action,
			number: 0,
			sending: false,
		};
		state.invalidate(doc);
		state.draw(doc);
		state.storage(doc, None);
		doc.set_state(body, state);
	});
}
