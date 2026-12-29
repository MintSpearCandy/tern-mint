//! Options shared by the workbench's focused editor and the snippet library.
use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_kit::{CheckAction, Checkbox, Segmented, SegmentedAction, focus};
use tern_icons::Icon;

use super::*;
use crate::mint_store::snippets::quick::{Mode, Options, Settings, Tone};

/// Identity entered in the form, in the same order as Fields::capture.
#[derive(Debug, PartialEq, Eq)]
struct Content(String, String, String);

impl From<&Entry> for Content {
	fn from(entry: &Entry) -> Self {
		Self(entry.name.clone(), entry.group.clone(), entry.text.clone())
	}
}

#[derive(Clone, Copy)]
pub(super) struct Fields {
	pub name:    NodeId,
	pub group:   NodeId,
	pub payload: NodeId,
}

impl Fields {
	fn capture(self, doc: &Document) -> Content {
		Content(
			doc.input_value(self.name).trim().to_owned(),
			doc.input_value(self.group).trim().to_owned(),
			doc.input_value(self.payload).to_owned(),
		)
	}

	pub(super) fn read(self, doc: &Document, entry: &mut Entry) {
		let Content(name, group, text) = self.capture(doc);
		entry.name = name;
		entry.group = group;
		entry.text = text;
	}
}

/// Lives for a single edit, including a round trip to the argument/preview
/// page. The settings snapshot also protects a save from another window.
pub(super) struct Editor {
	settings: Result<Settings>,
	options:  Cell<Options>,
	send_for: RefCell<Option<Content>>,
}

impl Editor {
	pub(super) fn open(library: &Library, entry: &Entry) -> Rc<Self> {
		let settings = Settings::open(library);
		let options = settings
			.as_ref()
			.ok()
			.filter(|_| !entry.name.is_empty())
			.map(|s| s.options(entry))
			.unwrap_or_default();
		Rc::new(Self {
			settings,
			options: Cell::new(options),
			send_for: RefCell::new((options.mode == Mode::Send).then(|| Content::from(entry))),
		})
	}

	pub(super) fn save(
		&self,
		lib: &mut Library,
		index: Option<usize>,
		entry: Option<Entry>,
	) -> Result {
		let options = self.options.get();
		// Also check programmatic input changes without a corresponding
		// Input event. Never grant Send to text the user did not choose.
		if options.mode == Mode::Send
			&& entry.is_some()
			&& entry.as_ref().map(Content::from) != *self.send_for.borrow()
		{
			return Err(tr!("quick_editor.changed").into_owned());
		}
		self
			.settings
			.as_ref()
			.map_err(Clone::clone)?
			.save(lib, index, entry, options)
	}

	fn mode(mode: Mode) -> Segmented {
		Segmented::default()
			.class("mode-seg ms-mode")
			.option("fill", tr!("snips.fill"))
			.option("send", tr!("snips.send"))
			.option("copy", tr!("core.commands.copy"))
			.value(match mode {
				Mode::Fill => "fill",
				Mode::Send => "send",
				Mode::Copy => "copy",
			})
	}

	fn reset(&self, doc: &mut Document, mode: NodeId) {
		let options = self.options.get();
		if options.mode == Mode::Send {
			self.options.set(Options { mode: Mode::Fill, ..options });
			self.send_for.take();
			doc.patch_component::<Segmented>(mode, Self::mode(Mode::Fill));
		}
	}

	pub(super) fn draw(self: &Rc<Self>, doc: &mut Document, parent: NodeId, fields: Fields) {
		if let Err(e) = &self.settings {
			text(doc, parent, "ms-meta", e);
			return;
		}
		let options = self.options.get();
		let controls = part(doc, parent, "ms-quick-options");
		doc.set_attr(controls, "hidden", !options.visible);
		let mode = doc.mount_component::<Segmented>(controls, Self::mode(options.mode));
		doc.set_attr(mode, "aria-label", tr!("quick_editor.action").into_owned());
		let editor = self.clone();
		doc.on_action::<SegmentedAction>(mode, move |doc, action| {
			let SegmentedAction::Select(choice) = action;
			let old = editor.options.get();
			let mode = if old.visible && choice == "send" {
				Mode::Send
			} else if choice == "copy" {
				Mode::Copy
			} else {
				Mode::Fill
			};
			editor.options.set(Options { mode, ..old });
			editor
				.send_for
				.replace((mode == Mode::Send).then(|| fields.capture(doc)));
			true
		});
		self.palette(doc, controls);
		for id in [fields.name, fields.group, fields.payload] {
			let editor = self.clone();
			doc.on_event(id, EventKind::Input, move |doc, _| editor.reset(doc, mode));
		}
		let toggle = Checkbox::<()>::default()
			.label(tr!("quick_editor.show"))
			.checked(options.visible)
			.render(doc, parent)
			.root;
		doc.add_class(toggle, "ms-visible");
		let editor = self.clone();
		doc.on_action::<CheckAction>(toggle, move |doc, action| {
			let CheckAction::Changed(visible) = *action;
			editor.reset(doc, mode);
			editor
				.options
				.set(Options { visible, ..editor.options.get() });
			doc.set_attr(controls, "hidden", !visible);
			true
		});
	}

	fn palette(self: &Rc<Self>, doc: &mut Document, parent: NodeId) {
		let row = part(doc, parent, "ms-row");
		let title = tr!("quick_editor.color");
		text(doc, row, "ms-caption", &title);
		let editor = self.clone();
		swatches(doc, row, self.options.get().tone, move |tone| {
			editor.options.set(Options { tone, ..editor.options.get() });
		});
	}
}

pub(in crate::view) fn swatches(
	doc: &mut Document,
	row: NodeId,
	selected: Tone,
	select: impl Fn(Tone) + Clone + 'static,
) {
	let title = tr!("quick_editor.color");
	let strip = part(doc, row, "ms-swatches");
	doc.set_attr(strip, "role", "radiogroup");
	doc.set_attr(strip, "aria-label", title.into_owned());
	for (tone, key, label) in [
		(Tone::Blue, "blue", tr!("quick_editor.blue")),
		(Tone::Cyan, "cyan", tr!("quick_editor.cyan")),
		(Tone::Green, "green", tr!("quick_editor.green")),
		(Tone::Amber, "amber", tr!("quick_editor.amber")),
		(Tone::Purple, "purple", tr!("quick_editor.purple")),
		(Tone::Red, "red", tr!("quick_editor.red")),
	] {
		let id = doc.create(Tag::Button);
		doc.add_class(id, "ms-tone");
		doc.set_attr(id, "data-tone", key);
		doc.set_attr(id, "role", "radio");
		doc.set_attr(id, "aria-label", label.clone().into_owned());
		doc.set_attr(id, "title", label.into_owned());
		doc.set_attr(id, "aria-checked", if selected == tone { "true" } else { "false" });
		doc.append(strip, id);
		let spot = part(doc, id, "ms-spot");
		stencil_kit::decorative_icon(doc, Icon::Check, spot);
		let select = select.clone();
		doc.on_event(id, EventKind::Click, move |doc, _| {
			select(tone);
			for child in doc.children(strip).to_vec() {
				doc.set_attr(child, "aria-checked", if child == id { "true" } else { "false" });
			}
		});
	}
	focus::roving(doc, strip, focus::Axis::Both);
}

#[cfg(test)]
mod tests {
	use stencil_ui::InputEvent;

	use super::*;

	fn find(doc: &Document, root: NodeId, predicate: &impl Fn(NodeId) -> bool) -> Option<NodeId> {
		if predicate(root) {
			return Some(root);
		}
		doc.children(root)
			.iter()
			.find_map(|&id| find(doc, id, predicate))
	}

	#[test]
	fn editing_or_hiding_disarms_send_until_explicitly_chosen_again() {
		let mut doc = Document::new();
		let body = doc.body();
		let fields = Fields {
			name:    field(&mut doc, body, "ms-name", "Name", "Inspect"),
			group:   field(&mut doc, body, "ms-group", "Group", "Lab"),
			payload: field(&mut doc, body, "ms-input", "Command", "echo OK"),
		};
		let editor = Rc::new(Editor {
			settings: Ok(Settings::default()),
			options:  Cell::default(),
			send_for: RefCell::default(),
		});
		editor.draw(&mut doc, body, fields);
		let send = find(&doc, body, &|n| {
			doc.attr(n, "data-m").and_then(|v| v.text()).as_deref() == Some("send")
		})
		.unwrap();
		for input in [fields.payload, fields.group, fields.name] {
			assert!(doc.click(send));
			assert_eq!(editor.options.get().mode, Mode::Send);
			assert_eq!(*editor.send_for.borrow(), Some(fields.capture(&doc)));
			doc.focus(input);
			doc.handle_input(InputEvent::Text("x".into()));
			assert!(doc.input_value(input).contains('x'));
			assert_eq!(editor.options.get().mode, Mode::Fill);
			assert!(!doc.has_class(send, "on"));
		}
		let green = find(&doc, body, &|n| {
			doc.attr(n, "data-tone").and_then(|v| v.text()).as_deref() == Some("green")
		})
		.unwrap();
		assert!(doc.click(send));
		assert!(doc.click(green));
		assert_eq!(editor.options.get(), Options {
			tone:    Tone::Green,
			visible: true,
			mode:    Mode::Send,
		});
		let toggle = find(&doc, body, &|n| doc.has_class(n, "ms-visible")).unwrap();
		assert!(doc.click(toggle));
		assert_eq!(editor.options.get(), Options {
			tone:    Tone::Green,
			visible: false,
			mode:    Mode::Fill,
		});
		assert!(doc.click(toggle));
		assert_eq!(editor.options.get(), Options {
			tone:    Tone::Green,
			visible: true,
			mode:    Mode::Fill,
		});
		let copy = find(&doc, body, &|n| {
			doc.attr(n, "data-m").and_then(|v| v.text()).as_deref() == Some("copy")
		})
		.unwrap();
		assert!(doc.click(copy));
		assert_eq!(editor.options.get().mode, Mode::Copy);
		assert_eq!(*editor.send_for.borrow(), None);
	}
}
