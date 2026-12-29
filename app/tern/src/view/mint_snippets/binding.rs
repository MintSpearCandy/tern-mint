//! Terminal targets are suggestions, not a grant. The only state kept when
//! leaving the sheet is the selected library and local PTY identities. A
//! prompt, an approval and a process handle never survive a new invocation.
use std::{cell::RefCell, rc::Rc};

use super::*;
use crate::session::{Session, hosts};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Key {
	pane:     u64,
	pid:      u32,
	instance: u64,
}

impl Key {
	pub(super) fn present(self, s: &Session) -> bool {
		s.pane_space(self.pane) == Some(s.space)
			&& s.tab_of(self.pane).is_some()
			&& s
				.pane(self.pane)
				.is_some_and(|p| p.snippet_instance() == Some(self.instance))
	}
}

impl Target {
	pub(super) fn key(&self) -> Key {
		Key { pane: self.pane, pid: self.pid, instance: self.instance }
	}
}

#[derive(Clone, PartialEq, Eq)]
struct Scope {
	space:  u64,
	key:    String,
	window: String,
}
impl Scope {
	fn capture(s: &Session) -> Self {
		Self {
			space:  s.space,
			key:    s.current_space().key.clone(),
			window: s.window_key().to_owned(),
		}
	}

	fn matches(&self, s: &Session) -> bool {
		self.space == s.space && self.key == s.current_space().key && self.window == s.window_key()
	}
}

/// Keep the actual focused view separate from the terminal which opened
/// the tool. A tool can never itself be used as a terminal target.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Origin {
	scope:        Scope,
	pub focus:    u64,
	instance:     u64,
	pub terminal: Key,
	position:     Position,
}

impl Origin {
	pub(super) fn from_tool(&self) -> bool {
		self.focus != self.terminal.pane
	}

	fn capture(app: &Tern) -> Option<Self> {
		let s = &app.session;
		let p = s.focused()?;
		if !s.window_focused
			|| s.current_host() != hosts::LOCAL
			|| holding(&s.current_space().name)
			|| s.broadcasting()
		{
			return None;
		}
		let id = if let Some(origin) = &p.mint_tool {
			if !origin.available(s, p.id) {
				return None;
			}
			origin.terminal
		} else {
			p.id
		};
		let target = Target::at(app, id)?;
		Some(Self {
			scope:    Scope::capture(s),
			focus:    p.id,
			instance: p.snippet_instance()?,
			terminal: target.key(),
			position: target.position,
		})
	}

	pub(super) fn current(&self, app: &Tern) -> bool {
		self.scope.matches(&app.session) && Self::capture(app).as_ref() == Some(self)
	}

	fn here(&self, s: &Session) -> bool {
		self.scope.matches(s)
			&& s.focus_id() == Some(self.focus)
			&& s.pane(self.focus).and_then(|p| p.snippet_instance()) == Some(self.instance)
			&& s.pane_space(self.terminal.pane) == Some(self.scope.space)
			&& s
				.pane(self.terminal.pane)
				.and_then(|p| p.snippet_instance())
				== Some(self.terminal.instance)
	}
}

#[derive(Clone, PartialEq, Eq)]
enum Mode {
	Follow,
	Pin(Key),
	Many(Vec<Key>),
	Expired,
}
impl Mode {
	fn keys(&self) -> &[Key] {
		match self {
			Self::Pin(k) => std::slice::from_ref(k),
			Self::Many(keys) => keys,
			_ => &[],
		}
	}

	fn desired(&self, origin: Key) -> Vec<Key> {
		if matches!(self, Self::Follow) {
			vec![origin]
		} else {
			self.keys().to_vec()
		}
	}

	fn direct(&self, origin: &Origin) -> bool {
		origin.focus == origin.terminal.pane
			&& match self {
				Self::Follow => true,
				Self::Pin(key) => *key == origin.terminal,
				_ => false,
			}
	}

	fn label(&self) -> String {
		match self {
			Self::Follow => tr!("snip_target.follow").into_owned(),
			Self::Pin(_) => tr!("snip_target.pin").into_owned(),
			Self::Many(keys) => format!("{} ({})", tr!("snip_target.many"), keys.len()),
			Self::Expired => tr!("snip_target.again").into_owned(),
		}
	}
}

struct Memory {
	scope: Scope,
	root:  String,
	mode:  Mode,
}

#[derive(Clone)]
pub(super) struct Binding {
	pub origin: Option<Origin>,
	pin:        Option<Position>,
	mode:       Mode,
	root:       String,
}

impl Binding {
	pub fn open(app: &mut Tern, root: &str) -> Self {
		let origin = Origin::capture(app);
		let mode = match app.ui.state::<Memory>(app.ui.root()) {
			None => Mode::Follow,
			Some(m) if m.root == root && m.scope.matches(&app.session) => m.mode.clone(),
			Some(_) => Mode::Expired,
		};
		let mut b = Self { origin, mode, pin: None, root: root.to_owned() };
		if !b.follow() {
			match b.targets(app) {
				Some(targets) if matches!(b.mode, Mode::Pin(_)) => b.pin = Some(targets[0].position),
				None => b.mode = Mode::Expired,
				_ => {},
			}
		}
		b
	}

	pub fn switch(&mut self, root: &str) {
		if self.root != root {
			self.root = root.to_owned();
			if !self.follow() {
				self.mode = Mode::Expired;
				self.pin = None;
			}
		}
	}

	pub fn follow(&self) -> bool {
		matches!(self.mode, Mode::Follow)
	}

	pub fn direct(&self) -> bool {
		self.origin.as_ref().is_some_and(|o| self.mode.direct(o))
	}

	pub fn targets(&self, app: &Tern) -> Option<Vec<Target>> {
		let origin = self.origin.as_ref().filter(|o| o.current(app))?;
		let keys = self.mode.desired(origin.terminal);
		if keys.is_empty() {
			return None;
		}
		keys
			.into_iter()
			.map(|key| {
				Target::at(app, key.pane)
					.filter(|t| t.key() == key && self.pin.is_none_or(|p| p == t.position))
			})
			.collect()
	}

	pub fn subtitle(&self, app: &Tern) -> String {
		let Some(o) = &self.origin else {
			return tr!("snips.offline").into_owned();
		};
		let Some(t) = Target::at(app, o.terminal.pane) else {
			return tr!("snips.offline").into_owned();
		};
		let label = if o.focus != t.pane {
			format!("{} → {}", tr!("snip_target.tool"), t.summary())
		} else {
			t.summary()
		};
		format!("{} · {label}", tr!("snip_target.from"))
	}

	pub fn label(&self) -> String {
		let Some(origin) = &self.origin else {
			return tr!("snip_target.paused").into_owned();
		};
		let label = if self.follow() {
			format!("{} {}", self.mode.label(), origin.position.short())
		} else if let (Mode::Pin(_), Some(position)) = (&self.mode, self.pin) {
			format!("{} {}", self.mode.label(), position.short())
		} else {
			self.mode.label()
		};
		format!("{} · {label}", tr!("snip_target.title"))
	}
}

pub(super) fn candidates(app: &Tern) -> Vec<Target> {
	let mut seen = std::collections::BTreeSet::new();
	let s = &app.session;
	let mut targets = Vec::new();
	// Take the tab order just once. Filtering unavailable targets never
	// renumbers the visible tabs or the other blocks in a split.
	for (tab, index) in s.numbered_tabs().into_iter().enumerate() {
		let page = &s.tabs[index];
		if page.space != s.space {
			continue;
		}
		for (block, id) in page.blocks().into_iter().enumerate() {
			let position = Position { tab: tab + 1, block: block + 1 };
			if let Some(t) = Target::read(app, id, position)
				&& seen.insert(t.pid)
			{
				targets.push(t);
			}
		}
	}
	targets
}

pub(super) fn control(doc: &mut Document, parent: NodeId, p: &Panel) {
	let main = p.dialog;
	let id = button(doc, parent, main.body, "ms-binding", &p.binding.label(), move |doc, p| {
		let origin = p
			.binding
			.origin
			.clone()
			.ok_or_else(|| tr!("snip_target.paused").into_owned())?;
		let mode = p.binding.mode.clone();
		let anchor = doc.children(main.body)[0];
		defer(doc, move |app| {
			if !main.is_open(&app.ui) || !app.ui.contains(anchor) {
				return;
			}
			app.stage.reclaim_terms(&mut app.session);
			if !origin.current(app) {
				main.set_error(&mut app.ui, Some(&tr!("snip_target.paused")));
				return;
			}
			let choices = candidates(app);
			let h = Dialog::new(tr!("snip_target.title"))
				.subtitle(tr!("snip_target.hint"))
				.no_cancel()
				.dismiss_on_backdrop()
				.open(&mut app.ui, app.regions.panel);
			let doc = &mut app.ui;
			doc.add_class(h.layer, "tn-mint-snippets");
			doc.attach_component_sheets(h.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
			let picker = Rc::new(Picker { main, h, anchor, choices, origin });
			let mode = if matches!(mode, Mode::Expired)
				|| mode
					.keys()
					.iter()
					.any(|k| !picker.choices.iter().any(|t| t.key() == *k))
			{
				Mode::Expired
			} else {
				mode
			};
			picker.draw(doc, mode);
		});
		Ok(())
	});
	doc.set_state(main.body, Label(id));
}

struct Label(NodeId);

// Invalidate work that left for a daemon check, even after A → B → A.
// A fresh preview is still possible without discarding edited text.
struct Epoch(u64);
pub(super) fn epoch(doc: &Document) -> u64 {
	doc.state::<Epoch>(doc.root()).map_or(0, |e| e.0)
}
pub(super) fn invalidate(doc: &mut Document) {
	handoff::invalidate(doc);
	doc.set_state(doc.root(), Epoch(epoch(doc).wrapping_add(1)));
}
struct Watch;
struct Paused;
impl reactive::Reaction for Watch {
	type Props = (DialogHandle, Origin);

	const PHASE: reactive::Phase = reactive::Phase::Dialogs;

	fn react(app: &mut Tern, node: NodeId, (dialog, origin): &Self::Props, _: reactive::Change) {
		if !dialog.is_open(&app.ui) {
			return;
		}
		let s = &app.session;
		let missing = app
			.ui
			.state::<Panel>(node)
			.is_some_and(|p| p.binding.mode.keys().iter().any(|key| !key.present(s)));
		let away = !origin.here(s) || s.broadcasting() || !s.window_focused;
		if missing {
			app.ui.with_node_state::<Panel, _>(node, |doc, p| {
				p.binding.mode = Mode::Expired;
				p.binding.pin = None;
				if let Some(&Label(id)) = doc.state::<Label>(node)
					&& doc.contains(id)
				{
					doc.set_text(id, &p.binding.label());
				}
			});
		}
		if !away {
			app.ui.take_state::<Paused>(node);
		}
		if missing || (away && app.ui.state::<Paused>(node).is_none()) {
			if away {
				app.ui.set_state(node, Paused);
			}
			invalidate(&mut app.ui);
			if let Some(VisibleApproval { owner, dialog: active }) =
				app.ui.state::<VisibleApproval>(app.ui.root())
				&& active.body == node
				&& app.ui.contains(*owner)
			{
				let bar = *owner;
				batch::revoke(&mut app.ui, bar);
				dialog.set_error(&mut app.ui, Some(&tr!("snip_target.again")));
			}
		}
	}
}
pub(super) fn watch(doc: &mut Document, h: DialogHandle) {
	if let Some(origin) = doc
		.state::<Panel>(h.body)
		.and_then(|p| p.binding.origin.clone())
	{
		reactive::install::<Watch>(doc, h.body, (h, origin));
	}
}

struct Picker {
	main:    DialogHandle,
	h:       DialogHandle,
	anchor:  NodeId,
	choices: Vec<Target>,
	origin:  Origin,
}

impl Picker {
	fn draw(self: Rc<Self>, doc: &mut Document, mode: Mode) {
		let h = self.h;
		h.set_error(doc, None);
		h.set_body(doc, |doc, body| {
			let bar = part(doc, body, "ms-row");
			let main = self.main;
			let many = matches!(mode, Mode::Many(_));
			let pinned = matches!(mode, Mode::Pin(_) | Mode::Expired);
			for (cls, title, next, active) in [
				("ms-bind-follow", tr!("snip_target.follow"), Mode::Follow, !many && !pinned),
				("ms-bind-pin", tr!("snip_target.pin"), Mode::Expired, pinned),
				("ms-bind-many", tr!("snip_target.many"), Mode::Many(vec![]), many),
			] {
				let picker = self.clone();
				let b = button(doc, bar, main.body, cls, &title, move |doc, _| {
					if !active {
						picker.clone().draw(doc, next.clone())
					}
					Ok(())
				});
				doc.set_attr(b, "aria-pressed", active.to_string());
			}
			let help = if many {
				tr!("snip_target.multi_hint")
			} else if pinned {
				tr!("snip_target.pin_hint")
			} else {
				tr!("snip_target.focus_hint")
			};
			text(doc, body, "ms-meta", &help);
			let list = part(doc, body, "ms-results");
			let selected = Rc::new(RefCell::new(mode.desired(self.origin.terminal)));
			for target in &self.choices {
				let key = target.key();
				if !many && !pinned {
					if key == self.origin.terminal {
						text(doc, list, "ms-title", &target.label());
					}
					continue;
				}
				let row = part(doc, list, "ms-row");
				let chosen = selected.clone();
				let count = if many { 16 } else { 1 };
				let id =
					button(doc, row, main.body, "ms-pin-target", &target.summary(), move |doc, _| {
						let mut keys = chosen.borrow_mut();
						if !toggle(&mut keys, key, count) {
							h.set_error(doc, Some(&tr!("snips.select")));
							return Ok(());
						}
						h.set_error(doc, None);
						let rows = doc.children(list).to_vec();
						for line in rows {
							let b = doc.children(line)[0];
							let on = doc.state::<Key>(b).is_some_and(|k| keys.contains(k));
							doc.set_attr(b, "aria-pressed", on.to_string());
						}
						Ok(())
					});
				target.position.mark(doc, id);
				doc.set_state(id, key);
				doc.set_attr(id, "title", target.label());
				doc.set_attr(id, "data-pane", key.pane.to_string());
				doc.set_attr(id, "aria-pressed", selected.borrow().contains(&key).to_string());
			}
			let row = part(doc, body, "ms-row");
			button(doc, row, main.body, "ms-bind-cancel", &tr!("snips.back"), move |doc, _| {
				h.close(doc);
				Ok(())
			});
			let picker = self.clone();
			button(doc, row, main.body, "ms-bind-apply", &tr!("snip_target.apply"), move |doc, _| {
				let keys = selected.borrow().clone();
				let Some(first) = keys.first().copied() else {
					h.set_error(doc, Some(&tr!("snips.select")));
					return Ok(());
				};
				let next = if many {
					Mode::Many(keys)
				} else if pinned {
					Mode::Pin(first)
				} else {
					Mode::Follow
				};
				let me = picker.clone();
				defer(doc, move |app| me.apply(app, next));
				Ok(())
			});
		});
	}

	fn apply(&self, app: &mut Tern, mode: Mode) {
		if !self.main.is_open(&app.ui) || !self.h.is_open(&app.ui) || !app.ui.contains(self.anchor) {
			return;
		}
		app.stage.reclaim_terms(&mut app.session);
		if !self.origin.current(app)
			|| mode.desired(self.origin.terminal).iter().any(|key| {
				// Recheck the actual instance and the number the user saw.
				let shown = self.choices.iter().find(|target| target.key() == *key);
				Target::at(app, key.pane).is_none_or(|t| {
					t.key() != *key || shown.is_none_or(|original| t.position != original.position)
				})
			}) {
			self
				.h
				.set_error(&mut app.ui, Some(&tr!("snip_target.again")));
			return;
		}
		let doc = &mut app.ui;
		doc.with_node_state::<Panel, _>(self.main.body, |doc, p| {
			if mode == Mode::Follow {
				doc.take_state::<Memory>(doc.root());
			} else {
				doc.set_state(doc.root(), Memory {
					scope: self.origin.scope.clone(),
					root:  p.library.root.clone(),
					mode:  mode.clone(),
				});
			}
			p.binding.pin = match &mode {
				Mode::Pin(key) => self
					.choices
					.iter()
					.find(|t| t.key() == *key)
					.map(|t| t.position),
				_ => None,
			};
			p.binding.mode = mode;
			if let Some(&Label(id)) = doc.state::<Label>(self.main.body)
				&& doc.contains(id)
			{
				doc.set_text(id, &p.binding.label());
			}
			self.h.close(doc);
		});
	}
}

fn toggle(keys: &mut Vec<Key>, key: Key, max: usize) -> bool {
	if let Some(i) = keys.iter().position(|k| *k == key) {
		keys.remove(i);
		return true;
	}
	if max == 1 {
		keys.clear()
	}
	if keys.len() >= max || keys.iter().any(|k| k.pid == key.pid || k.pane == key.pane) {
		return false;
	}
	keys.push(key);
	true
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::settings::Settings;

	fn key(pane: u64) -> Key {
		Key { pane, pid: 1000 + pane as u32, instance: 1 }
	}

	#[test]
	fn mirrors_are_deduplicated_and_an_independent_process_counts_separately() {
		let mut keys = vec![key(1)];
		assert!(!toggle(&mut keys, Key { pane: 9, ..key(1) }, 16));
		assert!(!toggle(&mut keys, Key { pid: 8, ..key(1) }, 16));
		for i in 2..=16 {
			assert!(toggle(&mut keys, key(i), 16));
		}
		assert!(!toggle(&mut keys, key(17), 16));
		assert!(toggle(&mut keys, key(1), 16));
		assert!(toggle(&mut keys, key(17), 16));
		assert_eq!(keys, (2..=17).map(key).collect::<Vec<_>>());
		assert!(toggle(&mut keys, key(1), 1));
		assert_eq!(keys, [key(1)]);
	}

	#[test]
	fn ordinal_follows_the_tab_strip_and_the_split_tree_not_the_pane_id() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let first = s.focus_id().unwrap();
		let shown = Position::at(&s, first).unwrap();
		assert_eq!(shown.short(), "1·1");
		s.split(crate::layout::Axis::Row);
		let second = s.focus_id().unwrap();
		assert_eq!(Position::at(&s, second).unwrap().short(), "1·2");
		s.new_tab();
		let other = s.focus_id().unwrap();
		assert_eq!(Position::at(&s, other).unwrap().short(), "2·1");
		s.move_tab(-1);
		assert_eq!(Position::at(&s, other), Some(shown));
		assert_ne!(Position::at(&s, first), Some(shown));
		assert_eq!(Position::at(&s, second).unwrap().short(), "2·2");
		s.close_pane(first);
		assert_eq!(Position::at(&s, second).unwrap().short(), "2·1");
		assert!(Position::at(&s, first).is_none());
	}

	#[test]
	fn entering_a_tool_keeps_origin_but_never_direct_write_permission() {
		let s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let origin = Origin {
			scope:    Scope::capture(&s),
			focus:    1,
			instance: 1,
			terminal: key(1),
			position: Position { tab: 1, block: 1 },
		};
		let mut tool = origin.clone();
		tool.focus = 3;
		assert!(Mode::Follow.direct(&origin));
		assert_eq!(Mode::Follow.desired(tool.terminal), [key(1)]);
		assert!(!Mode::Follow.direct(&tool));
		assert!(!Mode::Pin(key(1)).direct(&tool));
		assert!(!Mode::Many(vec![key(1)]).direct(&origin));
		assert!(!Mode::Pin(Key { instance: 2, ..key(1) }).direct(&origin));
		assert!(!Mode::Pin(key(2)).direct(&origin));
		assert_eq!(Mode::Pin(key(2)).desired(origin.terminal), [key(2)]);
	}

	#[test]
	fn a_lost_member_or_a_library_switch_cannot_redirect_to_focus() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let scope = Scope::capture(&s);
		let terminal = s.focus_id().unwrap();
		let original =
			Key { instance: s.pane(terminal).unwrap().snippet_instance().unwrap(), ..key(terminal) };
		s.new_tab();
		assert!(original.present(&s));
		let next = s.focus_id().unwrap();
		let selected =
			Key { instance: s.pane(next).unwrap().snippet_instance().unwrap(), ..key(next) };
		assert!(!Key { instance: original.instance.wrapping_add(1), ..original }.present(&s));
		let mut binding = Binding {
			origin: None,
			pin:    None,
			mode:   Mode::Many(vec![original, selected]),
			root:   String::new(),
		};
		s.close_pane(terminal);
		assert!(binding.mode.keys().iter().any(|key| !key.present(&s)));
		assert!(selected.present(&s));
		binding.switch("another");
		assert!(binding.mode.desired(selected).is_empty());
		let name = s.current_space().name.clone();
		s.new_space(Some(name));
		assert!(!scope.matches(&s));
	}
}
