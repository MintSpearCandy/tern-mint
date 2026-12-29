//! A read-only view of one explicitly selected helper launch.
mod model;
mod reader;

use std::{cell::Cell, rc::Rc};

use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, ScrollBehavior, Tag};
use tokio::sync::watch;

use super::{Tern, defer, file, mint_blocks, mint_channels};
use crate::session::hosts;

#[derive(Clone, Copy)]
enum Surface {
	Window(DialogHandle),
	Rail(NodeId),
}

impl Surface {
	fn is_open(self, doc: &Document) -> bool {
		match self {
			Self::Window(h) => h.is_open(doc),
			Self::Rail(n) => doc.contains(n),
		}
	}
}

struct Inspector {
	dialog:   Surface,
	control:  Option<watch::Sender<reader::Settings>>,
	snapshot: model::Snapshot,
	source:   (u64, String),
	paused:   bool,
	stats:    NodeId,
	viewport: NodeId,
	content:  NodeId,
	pause:    NodeId,
	record:   NodeId,
	confirm:  NodeId,
	reopen:   NodeId,
	status:   NodeId,
	retry:    NodeId,
}

fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let n = doc.create(Tag::Div);
	doc.add_class(n, class);
	doc.append(parent, n);
	n
}
fn text(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let n = part(doc, parent, class);
	doc.append_text(n, "")
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	body: NodeId,
	class: &str,
	label: &str,
	handler: impl Fn(&mut Document, &mut Inspector) + 'static,
) -> NodeId {
	let n = doc.create(Tag::Button);
	for c in ["btn", "sm", class] {
		doc.add_class(n, c);
	}
	doc.append_text(n, label);
	doc.append(parent, n);
	doc.on_event(n, EventKind::Click, move |doc, ev| {
		ev.stop();
		doc.with_node_state::<Inspector, _>(body, |doc, state| {
			if state.dialog.is_open(doc) {
				handler(doc, state);
			}
		});
	});
	n
}
fn label(doc: &mut Document, n: NodeId, value: &str) {
	doc.set_text(doc.children(n)[0], value);
}

impl Inspector {
	fn draw(&self, doc: &mut Document) {
		let s = &self.snapshot;
		let mut stats = format!(
			"{} {}/{} · {} {} B",
			tr!("mint_filter.matches"),
			s.count,
			s.total,
			tr!("mint_filter.gap"),
			s.gap
		);
		if s.cuts > 0 {
			stats.push_str(&format!(" · {} {}", tr!("mint_filter.cuts"), s.cuts));
		}
		if s.limited || s.dropped > 0 {
			stats.push_str(&format!(" · {} (+{})", tr!("mint_filter.tail"), s.dropped));
		}
		doc.set_text(self.stats, &stats);
		let mode = if s.generation == 0 {
			if s.ended {
				tr!("mint_filter.unavailable")
			} else {
				tr!("mint_filter.connecting")
			}
		} else if s.lost {
			tr!("mint_filter.lost")
		} else if s.ended {
			tr!("mint_filter.ended")
		} else if s.recording {
			tr!("mint_filter.recording")
		} else {
			tr!("mint_filter.live")
		};
		let mut status = mode.into_owned();
		if s.generation != 0 {
			status.push_str(&format!(" · {} {}", tr!("mint_filter.generation"), s.generation));
		}
		if s.failed {
			status.push_str(&format!("\n{}", tr!("mint_filter.failed")));
		}
		if let Some(path) = &s.saved {
			status.push_str(&format!("\n{}", path.display()));
		}
		doc.set_text(self.status, &status);
		doc.toggle_class(self.retry, "mf-hidden", !s.ended);
		doc.toggle_class(self.record, "mf-hidden", s.ended || s.generation == 0);
		doc.toggle_class(self.reopen, "mf-hidden", s.saved.is_none() || s.recording);
		doc.toggle_class(self.record, "bad", s.recording);
		if s.ended || s.recording {
			doc.add_class(self.confirm, "mf-hidden");
		}
		if s.recording {
			label(doc, self.record, &tr!("mint_filter.stop"));
		} else {
			label(doc, self.record, &tr!("mint_filter.record"));
		}
		if !self.paused {
			let empty = tr!("mint_filter.wait");
			doc.set_text(self.content, if s.text.is_empty() { &empty } else { &s.text });
			let viewport = self.viewport;
			doc.after_layout(viewport, move |doc| {
				doc.scroll_to(viewport, 0.0, 1000000.0, ScrollBehavior::Instant)
			});
		}
	}

	fn receive(&mut self, doc: &mut Document, latest: &reader::Latest) {
		if !self.dialog.is_open(doc) {
			self.control = None;
			return;
		}
		let frame = latest.lock().take();
		if let Some(snapshot) = frame {
			self.snapshot = snapshot;
			if self.snapshot.failed
				&& !self.snapshot.recording
				&& let Some(tx) = &self.control
			{
				tx.send_if_modified(|s| std::mem::take(&mut s.record));
			}
			self.draw(doc);
		}
	}
}

fn source(app: &Tern) -> Option<(u64, String)> {
	let p = app.session.focused()?;
	if !super::mint::enabled()
		|| app.session.current_host() != hosts::LOCAL
		|| mint_channels::kind(app).is_none()
	{
		return None;
	}
	Some((p.id, p.mint_channel.as_ref()?.id.clone()))
}

pub(super) fn open(app: &mut Tern) {
	present(app, None)
}

pub(super) fn rail(app: &mut Tern, body: NodeId) {
	present(app, Some(body))
}

fn present(app: &mut Tern, rail: Option<NodeId>) {
	let Some((pane, launch)) = source(app) else {
		return;
	};
	let Some(pid) = app
		.session
		.focused()
		.and_then(|p| app.session.local_child_pid(p))
	else {
		return mint_blocks::error(app, &tr!("mint_filter.unavailable"));
	};
	let window = app.session.window_key().to_owned();
	let Ok(profile) = crate::mint_store::profile() else {
		return mint_blocks::error(app, &tr!("mint_filter.unavailable"));
	};
	let Some(dir) = profile.parent().map(|p| p.join("mint-output")) else {
		return;
	};
	let dialog = if let Some(n) = rail {
		Surface::Rail(n)
	} else {
		let owner = Rc::new(Cell::new(None));
		let close = owner.clone();
		let dialog = Dialog::new(tr!("mint_filter.title"))
			.subtitle(format!("{} #{} · RX", tr!("mint_filter.block"), hosts::native(pane)))
			.no_cancel()
			.on_close(move |doc| {
				if let Some(body) = close.get() {
					doc.with_node_state::<Inspector, _>(body, |_, state| state.control = None);
				}
			})
			.open(&mut app.ui, app.regions.panel);
		owner.set(Some(dialog.body));
		const STYLE: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-filter.css");
		app.ui.add_class(dialog.layer, "tn-mint-filter");
		app.ui
			.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[STYLE]);
		Surface::Window(dialog)
	};
	let build = move |doc: &mut Document, body| {
		let input = doc.create(Tag::Input);
		doc.add_class(input, "mf-query");
		doc.add_class(input, "pf-in");
		for key in ["aria-label", "placeholder"] {
			doc.set_attr(input, key, tr!("mint_filter.keyword").into_owned());
		}
		doc.set_attr(input, "autocomplete", "off");
		doc.set_attr(input, "spellcheck", "false");
		doc.set_attr(input, "maxlength", "128");
		doc.append(body, input);
		doc.on_event(input, EventKind::Input, move |doc, _| {
			let query: String = doc.input_value(input).chars().take(128).collect();
			if query != doc.input_value(input) {
				doc.set_input_value(input, &query);
			}
			doc.with_node_state::<Inspector, _>(body, |_, state| {
				if let Some(tx) = &state.control {
					tx.send_modify(|s| s.query = query);
				}
			});
		});
		let bar = part(doc, body, "mf-row");
		let pause = button(doc, bar, body, "mf-pause", &tr!("mint_filter.pause"), |doc, p| {
			p.paused = !p.paused;
			if p.paused {
				label(doc, p.pause, &tr!("mint_filter.resume"));
			} else {
				label(doc, p.pause, &tr!("mint_filter.pause"));
				p.draw(doc);
			}
		});
		button(doc, bar, body, "mf-clear", &tr!("mint_debug.clear"), |doc, p| {
			if let Some(tx) = &p.control {
				tx.send_modify(|s| s.clear = s.clear.wrapping_add(1));
			}
			doc.set_text(p.content, "");
		});
		let record = button(doc, bar, body, "mf-record", &tr!("mint_filter.record"), |doc, p| {
			if p.snapshot.recording {
				if let Some(tx) = &p.control {
					tx.send_modify(|s| s.record = false);
				}
			} else if p.snapshot.generation != 0 && !p.snapshot.ended {
				doc.remove_class(p.confirm, "mf-hidden");
			}
		});
		let reopen = button(doc, bar, body, "mf-open", &tr!("mint_filter.open"), |doc, p| {
			if !p.snapshot.recording
				&& let Some(path) = p.snapshot.saved.clone()
			{
				let handle = p.dialog;
				defer(doc, move |app| {
					if !handle.is_open(&app.ui) {
						return;
					}
					if crate::mint_store::local(&path).is_err() || !path.is_file() {
						return mint_blocks::error(app, &tr!("mint_filter.missing"));
					}
					// Restoring the source terminal would enqueue a focus event
					// after the user has already asked to see the new log tab.
					if let Surface::Window(dialog) = handle {
						app.ui.set_layer_return_focus(dialog.layer, None);
						dialog.dismiss(&mut app.ui);
					}
					file::open(app, file::Open::new(file::FileRef::local(path), file::Where::Tab));
				});
			}
		});
		let retry = button(doc, bar, body, "mf-retry", &tr!("mint_filter.retry"), |doc, p| {
			let expected = p.source.clone();
			let handle = p.dialog;
			defer(doc, move |app| {
				if !handle.is_open(&app.ui) {
					return;
				}
				if source(app).as_ref() != Some(&expected) {
					return mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
				}
				match handle {
					Surface::Window(d) => {
						d.close(&mut app.ui);
						open(app)
					},
					Surface::Rail(_) => super::mint_workbench::refresh(app),
				}
			});
		});
		let confirm = part(doc, body, "mf-confirm");
		doc.add_class(confirm, "mf-hidden");
		doc.append_text(confirm, &format!("{}\n{}", tr!("mint_filter.warning"), dir.display()));
		let choices = part(doc, confirm, "mf-row");
		button(doc, choices, body, "mf-cancel", &tr!("mint_settings.cancel"), |doc, p| {
			doc.add_class(p.confirm, "mf-hidden")
		});
		let start = button(doc, choices, body, "mf-start", &tr!("mint_filter.start"), |doc, p| {
			if p.snapshot.generation != 0
				&& !p.snapshot.ended
				&& !p.snapshot.recording
				&& !doc.has_class(p.confirm, "mf-hidden")
				&& let Some(tx) = &p.control
			{
				tx.send_modify(|s| s.record = true);
			}
			doc.add_class(p.confirm, "mf-hidden");
		});
		doc.add_class(start, "accent");
		let stats = text(doc, body, "mf-stats");
		let viewport = part(doc, body, "mf-view");
		let content = doc.append_text(viewport, "");
		let status = text(doc, body, "mf-status");
		let (notify, rx) = flume::bounded(1);
		let latest = reader::Latest::default();
		let shared = latest.clone();
		let wake = doc.receive(body, rx, move |doc, ()| {
			doc.with_node_state::<Inspector, _>(body, |doc, p| p.receive(doc, &shared));
		});
		let control = reader::spawn(window, hosts::native(pane), pid, dir, reader::Output {
			latest,
			notify,
			wake,
		})
		.ok();
		let snapshot = model::Snapshot { ended: control.is_none(), ..Default::default() };
		let state = Inspector {
			dialog,
			control,
			snapshot,
			source: (pane, launch),
			paused: false,
			stats,
			viewport,
			content,
			pause,
			record,
			confirm,
			reopen,
			status,
			retry,
		};
		state.draw(doc);
		doc.set_state(body, state);
		if matches!(dialog, Surface::Window(_)) {
			doc.focus(input);
		}
	};
	match dialog {
		Surface::Window(h) => h.set_body(&mut app.ui, build),
		Surface::Rail(n) => build(&mut app.ui, n),
	}
}
