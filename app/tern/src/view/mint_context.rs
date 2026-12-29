//! Local, one-shot handoff. Nothing here holds a process handle, invokes an
//! agent, reads a log or grants a subscriber access to subsequent updates.
use std::{cell::Cell, rc::Rc};

use sha2::{Digest as _, Sha256};
use stencil_i18n::tr;
use stencil_kit::{CheckAction, Checkbox, Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, Tag};

use super::{Tern, defer, mint_projects, mint_services};
use crate::{
	mint_store::{projects::Identity, services::State, snippets},
	session::{hosts, mint_keep},
};

const LIMIT: usize = 8;
const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-context.css");
type Fingerprint = [u8; 32];

pub(super) fn available(app: &Tern) -> bool {
	let s = &app.session;
	super::mint::enabled()
		&& s.current_host() == hosts::LOCAL
		&& !s.is_locked(s.space)
		&& !mint_keep::reserved(&s.current_space().name)
}

#[derive(Clone, PartialEq, Eq)]
struct Owner {
	space:    u64,
	focus:    Option<u64>,
	identity: Option<Identity>,
}

impl Owner {
	fn read(app: &Tern) -> Option<Self> {
		let s = &app.session;
		(available(app) && s.window_focused).then(|| Self {
			space:    s.space,
			focus:    s.focus_id(),
			identity: Identity::capture(s),
		})
	}

	// A digest pins the full registered definition, even if just the arguments
	// change. No project text is retained here or used as a display label.
	fn project(&self) -> Option<(Fingerprint, usize)> {
		let p = self.identity.as_ref()?.resolve().ok()??;
		let data = serde_json::to_vec(&p).ok()?;
		Some((Sha256::digest(data).into(), p.tasks.len()))
	}
}

type Point = (i64, u16);

#[derive(Clone, PartialEq, Eq)]
struct Selection {
	ends:      (Point, Point),
	rows:      Vec<u64>,
	rectangle: bool,
}

impl Selection {
	fn read(s: &stencil_term::Screen) -> Option<Self> {
		let ends = s.selection_ends()?;
		let ((a, _), (b, _)) = ends;
		if a > b || a.abs_diff(b) >= 8 || s.cols() > 1024 {
			return None;
		}
		Some(Self {
			ends,
			rows: (a..=b).map(|i| s.row_stamp_at_range(i)).collect(),
			rectangle: s.is_rectangle_selection(),
		})
	}
}

#[derive(Clone, PartialEq, Eq)]
enum Data {
	Project(Fingerprint, usize),
	Service(NodeId, State, Option<u32>, bool),
	Page {
		key:     u64,
		send:    u64,
		url:     Fingerprint,
		tab:     usize,
		count:   usize,
		paused:  bool,
		loading: bool,
		failed:  bool,
	},
	Terminal {
		pid:        u32,
		generation: u64,
		device:     bool,
		cols:       u16,
		rows:       u16,
		running:    bool,
		last:       Option<i32>,
	},
	Selection(u32, u64, Selection),
}

#[derive(Clone, PartialEq, Eq)]
struct Source {
	pane:     u64,
	instance: u64,
	data:     Data,
}

impl Source {
	fn capture(app: &Tern, id: u64, selected: bool) -> Option<Self> {
		let s = &app.session;
		if hosts::host_of(id) != hosts::LOCAL || s.pane_space(id) != Some(s.space) {
			return None;
		}
		let p = s.pane(id)?;
		let data = if selected {
			let term = p.term.as_ref()?;
			if s.focus_id() != Some(id)
				|| p.shows_chat()
				|| p.waking
				|| p.exited.is_some()
				|| p.error.is_some()
				|| p.tmux.is_some()
				|| term.password_input()
				|| term.input_held()
				|| term.deferring_input()
				|| term.screen().alt_screen()
				|| term.screen().surfaces().live().is_some()
			{
				return None;
			}
			Data::Selection(
				s.local_child_pid(p)?,
				p.commands.generation,
				Selection::read(term.screen())?,
			)
		} else if let Some(tabs) = p.tabs() {
			let web = tabs.shown();
			Data::Page {
				key:     tabs.shown_key(),
				send:    web.sent,
				url:     Sha256::digest(web.url.as_bytes()).into(),
				tab:     tabs.shown_index() + 1,
				count:   tabs.len(),
				paused:  web.paused,
				loading: web.loading.is_some(),
				failed:  web.error.is_some(),
			}
		} else if p.is_mint_services() {
			let (owner, state, pid, partial) = mint_services::displayed(app, id)?;
			Data::Service(owner, state, pid, partial)
		} else {
			let term = p.term.as_ref()?;
			if !p.body.is_program()
				|| p.shows_chat()
				|| p.tmux.is_some()
				|| p.waking
				|| p.error.is_some()
				|| p.exited.is_some()
				|| term.screen().surfaces().live().is_some()
			{
				return None;
			}
			Data::Terminal {
				pid:        s.local_child_pid(p)?,
				generation: p.commands.generation,
				device:     p.mint_channel.as_ref().is_some_and(|c| c.kind == "debug"),
				cols:       term.screen().cols(),
				rows:       term.screen().rows(),
				running:    p.commands.running.is_some(),
				last:       p.commands.last.as_ref().map(|c| c.status),
			}
		};
		Some(Self { pane: id, instance: p.handoff_instance(), data })
	}

	fn class(&self) -> &'static str {
		match self.data {
			Data::Project(..) => "mh-project",
			Data::Terminal { device: true, .. } => "mh-device",
			Data::Terminal { .. } => "mh-terminal",
			Data::Selection(..) => "mh-selection",
			Data::Service(..) => "mh-service",
			Data::Page { .. } => "mh-page",
		}
	}

	fn label(&self) -> String {
		let id = self.pane;
		match self.data {
			Data::Project(_, tasks) => {
				format!("{} #{} · {} {}", tr!("handoff.project"), id, tr!("handoff.tasks"), tasks)
			},
			Data::Selection(..) => format!("{} #{id}", tr!("handoff.selected")),
			Data::Terminal { device, cols, rows, running, last, .. } => {
				let kind = if device {
					tr!("handoff.device")
				} else {
					tr!("handoff.terminal")
				};
				let mut text = format!("{kind} #{id} · {cols}×{rows}");
				if running {
					text.push_str(&format!(" · {}", tr!("handoff.running")))
				} else if let Some(code) = last {
					text.push_str(&format!(" · {} {code}", tr!("handoff.last")))
				}
				text
			},
			Data::Service(_, state, _, partial) => {
				let status = match state {
					State::Running => tr!("handoff.running"),
					State::Stopped => tr!("handoff.stopped"),
					State::Exited(code) => format!("{} {code}", tr!("handoff.exit")).into(),
					State::Failed => tr!("handoff.failed"),
					State::Interrupted | State::Stale => tr!("handoff.unknown"),
				};
				let mut text = format!("{} #{id} · {status}", tr!("handoff.service"));
				if partial {
					text.push_str(&format!(" · {}", tr!("handoff.partial")))
				}
				text
			},
			Data::Page { tab, count, paused, loading, failed, .. } => {
				let status = if paused {
					tr!("handoff.paused")
				} else if failed {
					tr!("handoff.failed")
				} else if loading {
					tr!("handoff.loading")
				} else {
					tr!("handoff.idle")
				};
				format!("{} #{id} · {tab}/{count} · {status}", tr!("handoff.page"))
			},
		}
	}
}

fn excerpt(text: &str) -> Option<String> {
	if text.len() > 1024 || text.trim().is_empty() || !text.split('\n').all(snippets::safe) {
		return None;
	}
	Some(
		text
			.split('\n')
			.map(|line| format!("| {line}"))
			.collect::<Vec<_>>()
			.join("\n"),
	)
}

struct Card {
	h:        DialogHandle,
	owner:    Owner,
	items:    Vec<(Source, Cell<bool>)>,
	overflow: bool,
}
struct Preview {
	stamp: String,
	text:  String,
}
struct Active(DialogHandle);

pub(super) fn window_blurred(app: &mut Tern) {
	let ui = &mut app.ui;
	if let Some(Active(h)) = ui.take_state::<Active>(ui.root())
		&& h.is_open(ui)
	{
		h.set_body(ui, |_, _| {});
		h.close(ui);
	}
}

pub(super) fn open(app: &mut Tern) {
	let Some(owner) = Owner::read(app) else {
		return;
	};
	let h = Dialog::new(tr!("handoff.title"))
		.no_cancel()
		.dismiss_on_backdrop()
		.open(&mut app.ui, app.regions.panel);
	let doc = &mut app.ui;
	doc.set_state(doc.root(), Active(h));
	doc.add_class(h.layer, "tn-mint-context");
	doc.attach_component_sheets(h.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	h.set_body(doc, |doc, body| {
		line(doc, body, "mh-hint", &tr!("handoff.loading"));
	});
	let check = owner.clone();
	mint_projects::job(
		doc,
		h,
		move || Ok(check.project()),
		move |doc, project| {
			defer(doc, move |app| {
				if !h.is_open(&app.ui) {
					return;
				}
				if Owner::read(app).as_ref() != Some(&owner) {
					h.close(&mut app.ui);
					return;
				}
				let mut items = Vec::new();
				if let Some((stamp, n)) = project {
					items.push(Source {
						pane:     owner.space,
						instance: 0,
						data:     Data::Project(stamp, n),
					});
				}
				if let Some(id) = owner.focus {
					if let Some(t) = Source::capture(app, id, false) {
						items.push(t);
					}
					if let Some(t) = Source::capture(app, id, true) {
						items.push(t);
					}
				}
				for p in &app.session.panes {
					if items.len() > 64 {
						break;
					}
					if Some(p.id) != owner.focus
						&& let Some(t) = Source::capture(app, p.id, false)
					{
						items.push(t);
					}
				}
				let overflow = items.len() > 64;
				let items = items
					.into_iter()
					.take(64)
					.map(|s| (s, Cell::new(false)))
					.collect();
				Rc::new(Card { h, owner, items, overflow }).choose(&mut app.ui);
			})
		},
	);
	app.render();
}

fn line(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let id = doc.create(Tag::Div);
	doc.add_class(id, class);
	doc.append(parent, id);
	if !value.is_empty() {
		doc.append_text(id, value);
	}
	id
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	label: &str,
	action: impl Fn(&mut Document) + 'static,
) -> NodeId {
	let id = doc.create(Tag::Button);
	for name in [
		"btn",
		"sm",
		class,
		if class == "mh-back" {
			"ghost"
		} else {
			"accent"
		},
	] {
		doc.add_class(id, name);
	}
	doc.append_text(id, label);
	doc.append(parent, id);
	doc.on_event(id, EventKind::Click, move |doc, e| {
		e.stop();
		action(doc);
	});
	id
}

impl Card {
	fn selection_state(&self, doc: &mut Document, preview: NodeId) {
		let n = self.items.iter().filter(|(_, tick)| tick.get()).count();
		doc.set_attr(preview, "disabled", !(1..=LIMIT).contains(&n));
		let text = doc.children(preview)[0];
		doc.set_text(text, &format!("{} · {n}/{LIMIT}", tr!("handoff.preview")));
		if n > LIMIT {
			self.h.set_error(doc, Some(&tr!("handoff.limit")));
		} else {
			self.h.set_error(doc, None);
		}
	}

	fn choose(self: Rc<Self>, doc: &mut Document) {
		let h = self.h;
		h.set_error(doc, None);
		h.set_body(doc, |doc, body| {
			line(
				doc,
				body,
				"mh-hint",
				&format!(
					"{} #{} · {}",
					tr!("handoff.session"),
					self.owner.space,
					tr!("handoff.choose")
				),
			);
			let list = line(doc, body, "mh-list", "");
			let bar = line(doc, body, "mh-bar", "");
			let me = self.clone();
			button(doc, bar, "mh-back", &tr!("handoff.refresh"), move |doc| {
				me.h.close(doc);
				defer(doc, open);
			});
			if self.items.is_empty() {
				line(doc, list, "mh-hint", &tr!("handoff.none"));
				return;
			}
			let me = self.clone();
			let preview = button(doc, bar, "mh-preview", &tr!("handoff.preview"), move |doc| {
				me.clone().verify(doc, None)
			});
			self.selection_state(doc, preview);
			for (index, (source, tick)) in self.items.iter().enumerate() {
				let control = Checkbox::<()>::default()
					.checked(tick.get())
					.label(source.label())
					.render(doc, list);
				doc.add_class(control.root, source.class());
				let me = self.clone();
				doc.on_action::<CheckAction>(control.root, move |doc, change| {
					let CheckAction::Changed(on) = *change;
					me.items[index].1.set(on);
					me.selection_state(doc, preview);
					true
				});
				if matches!(source.data, Data::Selection(..)) {
					line(doc, list, "mh-risk", &tr!("handoff.risk"));
				}
			}
			if self.overflow {
				line(doc, list, "mh-hint", &tr!("handoff.overflow"));
			}
		});
	}

	fn verify(self: Rc<Self>, doc: &mut Document, previous: Option<Rc<Preview>>) {
		let h = self.h;
		let Some(&anchor) = doc.children(h.body).first() else {
			return;
		};
		let selected = self
			.items
			.iter()
			.filter(|(_, on)| on.get())
			.map(|(s, _)| s)
			.collect::<Vec<_>>();
		if !(1..=LIMIT).contains(&selected.len()) {
			h.set_error(doc, Some(&tr!("handoff.limit")));
			return;
		}
		let project = selected.iter().any(|s| matches!(s.data, Data::Project(..)));
		let owner = self.owner.clone();
		mint_projects::job(
			doc,
			h,
			move || Ok(if project { owner.project() } else { None }),
			move |doc, binding| {
				defer(doc, move |app| {
					if !h.is_open(&app.ui) || !app.ui.contains(anchor) {
						return;
					}
					let stamp = previous
						.as_ref()
						.map_or_else(|| jiff::Timestamp::now().to_string(), |p| p.stamp.clone());
					let result = self.render(app, binding, &stamp);
					let doc = &mut app.ui;
					match (previous, result) {
						(None, Ok(text)) => self.preview(doc, Rc::new(Preview { stamp, text })),
						(Some(review), Ok(text)) if text == review.text => {
							h.close(doc);
							app.session.out.copy(text);
							app.render();
						},
						(_, Err(message)) => self.invalid(doc, &message),
						_ => self.invalid(doc, &tr!("handoff.stale")),
					}
				})
			},
		);
	}

	fn invalid(&self, doc: &mut Document, message: &str) {
		self.h.set_body(doc, |doc, body| {
			line(doc, body, "mh-hint", message);
			let h = self.h;
			let bar = line(doc, body, "mh-bar", "");
			button(doc, bar, "mh-refresh", &tr!("handoff.refresh"), move |doc| {
				h.close(doc);
				defer(doc, open);
			});
		});
	}

	fn render(
		&self,
		app: &Tern,
		project: Option<(Fingerprint, usize)>,
		stamp: &str,
	) -> Result<String, String> {
		let stale = || tr!("handoff.stale").into_owned();
		if Owner::read(app).as_ref() != Some(&self.owner) {
			return Err(stale());
		}
		let mut lines = vec![
			format!("{} #{} · {stamp}", tr!("handoff.session"), self.owner.space),
			tr!("handoff.scope").into_owned(),
		];
		for (item, on) in &self.items {
			if !on.get() {
				continue;
			}
			let selected = matches!(item.data, Data::Selection(..));
			if let Data::Project(hash, n) = item.data {
				if project != Some((hash, n)) {
					return Err(stale());
				}
			} else if Source::capture(app, item.pane, selected).as_ref() != Some(item) {
				return Err(stale());
			}
			lines.push(item.label());
			if selected {
				let screen = app
					.session
					.pane(item.pane)
					.and_then(|p| p.term.as_ref())
					.ok_or_else(stale)?
					.screen();
				let text = screen.selection_text().ok_or_else(stale)?;
				let value = excerpt(&text).ok_or_else(|| tr!("handoff.invalid").into_owned())?;
				lines.push(tr!("handoff.untrusted").into_owned());
				lines.push(value);
			}
		}
		Ok(lines.join("\n"))
	}

	fn preview(self: Rc<Self>, doc: &mut Document, review: Rc<Preview>) {
		let h = self.h;
		h.set_body(doc, |doc, body| {
			line(doc, body, "mh-hint", &tr!("handoff.review"));
			let list = line(doc, body, "mh-list", "");
			line(doc, list, "mh-text", &review.text);
			let bar = line(doc, body, "mh-bar", "");
			let me = self.clone();
			button(doc, bar, "mh-back", &tr!("handoff.edit"), move |doc| me.clone().choose(doc));
			let me = self.clone();
			button(doc, bar, "mh-copy", &tr!("handoff.copy"), move |doc| {
				me.clone().verify(doc, Some(review.clone()))
			});
		});
	}
}

#[cfg(test)]
mod tests {
	use stencil_term::{Screen, SelectionMode};

	use super::*;

	#[test]
	fn selection_is_opt_in_and_bounded_before_text_extraction() {
		let mut screen = Screen::new(40, 12);
		screen.feed(b"private outside\r\npick only this\r\nprivate after");
		assert!(Selection::read(&screen).is_none());
		screen.begin_selection((1, 0));
		screen.extend_selection((1, 3), SelectionMode::Char);
		screen.finish_selection();
		let old = Selection::read(&screen).unwrap();
		let text = screen.selection_text().unwrap();
		assert_eq!(excerpt(&text).unwrap(), "| pick");
		screen.begin_selection((1, 2));
		screen.extend_selection((1, 4), SelectionMode::Char);
		assert!(Selection::read(&screen) != Some(old));
		screen.begin_selection((0, 0));
		screen.extend_selection((8, 2), SelectionMode::Char);
		assert!(Selection::read(&screen).is_none());
	}

	#[test]
	fn explicit_text_is_quoted_and_rejected_rather_than_silently_clipped() {
		assert_eq!(excerpt("first\n\nsecond").unwrap(), "| first\n| \n| second");
		assert!(excerpt(&"a".repeat(1024)).is_some());
		for s in [" ", "x\ty", "x\u{202e}y", "\x1b[0m", &"界".repeat(342)] {
			assert!(excerpt(s).is_none())
		}
	}

	#[test]
	fn page_and_process_stamps_are_private_and_invalidate_same_visible_state() {
		let page = |url: &str| Source {
			pane:     4,
			instance: 2,
			data:     Data::Page {
				key:     5,
				send:    1,
				url:     Sha256::digest(url.as_bytes()).into(),
				tab:     1,
				count:   2,
				paused:  false,
				loading: false,
				failed:  false,
			},
		};
		let before = page("https://example.invalid/?token=secret");
		let next = page("https://example.invalid/changed");
		assert!(before != next);
		assert_eq!(before.label(), next.label());
		assert!(!before.label().contains("secret"));
		let mut terminal = Source {
			pane:     4,
			instance: 2,
			data:     Data::Terminal {
				pid:        123456,
				generation: 1,
				device:     true,
				cols:       80,
				rows:       22,
				running:    false,
				last:       None,
			},
		};
		let prior = terminal.clone();
		terminal.instance += 1;
		assert!(prior != terminal);
		assert_eq!(prior.label(), terminal.label());
		assert!(!prior.label().contains("123456"));
	}
}
