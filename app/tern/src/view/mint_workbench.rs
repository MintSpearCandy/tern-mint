//! A terminal's right rail. The rail borrows the focused terminal, never
//! owns its lifetime or creates a hidden terminal. Only explicitly invoked
//! controls may write to a PTY. Output frames do not rebuild this UI.
mod actions;
mod controls;
mod dock;
mod quick;
mod scenes;
mod sections;
mod snapshot;

use std::collections::BTreeMap;

pub(super) use controls::copy_text;
use controls::*;
pub(super) use dock::{install, sync, toggle};
use stencil_i18n::tr;
use stencil_kit::{DialogHandle, MenuItem};
use stencil_ui::{Document, EventKind, Key, NodeId, Tag, ui};
use tern_icons::Icon;

use super::{Tern, defer, menus, mint_blocks, mint_channels, mint_snippets, stage};
use crate::mint_store::snippets::{
	self, Library,
	quick::{Layout, Mode, Settings, Tone},
	scenes::{Badge, Edit as SceneEdit, Scenes, Symbol},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Section {
	#[default]
	Quick,
	Snippets,
	Sync,
	Log,
	Tools,
}

impl Section {
	fn tabs() -> [(Self, Icon, std::borrow::Cow<'static, str>); 5] {
		[
			(Self::Quick, Icon::Grid, tr!("workbench.quick")),
			(Self::Snippets, Icon::Clipboard, tr!("workbench.snippets")),
			(Self::Sync, Icon::Broadcast, tr!("workbench.sync")),
			(Self::Log, Icon::Activity, tr!("workbench.log")),
			(Self::Tools, Icon::Wrench, tr!("workbench.tools")),
		]
	}
}

struct Catalog {
	library:  Library,
	settings: Settings,
	scenes:   Scenes,
	groups:   Vec<String>,
	by_scene: BTreeMap<String, Vec<usize>>,
}

impl Catalog {
	fn open(root: String) -> Result<Self, String> {
		let library = Library::open(root)?;
		let settings = Settings::open(&library)?;
		let scenes = Scenes::open(&library)?;
		let mut groups = BTreeMap::new();
		let mut by_scene = BTreeMap::<String, Vec<usize>>::new();
		for (i, entry) in library.rows.iter().enumerate() {
			by_scene
				.entry(entry.group.to_lowercase())
				.or_default()
				.push(i);
			groups
				.entry(entry.group.to_lowercase())
				.or_insert_with(|| entry.group.clone());
		}
		for name in scenes.groups() {
			groups
				.entry(name.to_lowercase())
				.or_insert_with(|| name.to_owned());
		}
		if groups.is_empty() {
			groups.insert(String::new(), String::new());
		}
		Ok(Self { library, settings, scenes, by_scene, groups: groups.into_values().collect() })
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Address {
	space:    u64,
	pane:     u64,
	instance: u64,
}

impl Address {
	fn at(app: &Tern, id: u64) -> Option<Self> {
		let pane = app.session.pane(id)?;
		if !pane.body.is_program()
			|| pane.plugin.is_some()
			|| pane.shows_chat()
			|| pane.mint_tool.is_some()
			|| pane.mint_reports.is_some()
			|| pane.tmux.is_some()
			|| pane.waking
			|| app.session.is_locked(app.session.space)
			|| app.session.pane_space(id) != Some(app.session.space)
			|| crate::session::hosts::host_of(id) != crate::session::hosts::LOCAL
			|| crate::session::mint_keep::reserved(&app.session.current_space().name)
		{
			return None;
		}
		Some(Self { space: app.session.space, pane: id, instance: pane.snippet_instance()? })
	}

	fn focused(app: &Tern) -> Option<Self> {
		Self::at(app, app.session.focus_id()?)
	}
}

#[derive(Default)]
pub(super) struct Workbench {
	host:        NodeId,
	status:      NodeId,
	ready:       bool,
	grip:        NodeId,
	toggle:      Option<NodeId>,
	open:        bool,
	width:       u16,
	visible:     u16,
	room:        u16,
	drag:        Option<(f32, u16, u16)>,
	section:     Section,
	catalog:     Option<Catalog>,
	load:        u64,
	loading:     bool,
	error:       Option<String>,
	root:        String,
	group:       String,
	// Session edits stay private to this window. Only an explicit Save
	// writes a scene draft. Never include scratch text in run history.
	drafts:      BTreeMap<(String, String), String>,
	search:      String,
	editor:      Option<DialogHandle>,
	saved_scene: mint_snippets::SavedScene,
	last:        Option<Address>,
	pane:        Option<u64>,
	locale:      u64,
	sync_state:  (bool, bool, usize),
	dirty:       bool,
	draft:       Option<NodeId>,
}

impl Workbench {
	fn remember(&mut self, doc: &Document) {
		if let Some(node) = self.draft.take().filter(|&id| doc.contains(id)) {
			let value = doc.input_value(node);
			self
				.drafts
				.insert((self.root.clone(), self.group.clone()), value.to_owned());
		}
	}

	fn scratch(&self) -> &str {
		if let Some(draft) = self.drafts.get(&(self.root.clone(), self.group.clone())) {
			return draft;
		}
		self
			.catalog
			.as_ref()
			.and_then(|c| {
				c.scenes.draft(&self.group).or_else(|| {
					c.library
						.draft(&self.group)
						.map(|i| c.library.rows[i].text.as_str())
				})
			})
			.unwrap_or_default()
	}

	fn select(&mut self, doc: &Document, group: String) {
		self.remember(doc);
		self.group = group;
		self.dirty = true;
	}
}

fn error(app: &mut Tern, message: &str) {
	mint_blocks::error(app, message)
}

pub(super) fn refresh(app: &mut Tern) {
	app.workbench.dirty = true;
	app.render();
}

fn reload(app: &mut Tern, root: String) {
	let w = &mut app.workbench;
	w.load = w.load.wrapping_add(1);
	let epoch = w.load;
	w.error = None;
	w.loading = true;
	let (tx, rx) = flume::bounded(1);
	let wake = app
		.ui
		.receive(w.host, rx, move |doc, result: Result<Catalog, String>| {
			defer(doc, move |app| {
				let w = &mut app.workbench;
				if w.load != epoch {
					return;
				}
				w.loading = false;
				w.remember(&app.ui);
				match result {
					Ok(mut catalog) => {
						w.root = catalog.library.root.clone();
						// Keep a temporary scene reachable when its last shortcut is
						// deleted, or the first named scene replaces the empty list.
						for ((scope, name), text) in &w.drafts {
							if *scope == w.root && !text.is_empty() && !catalog.groups.contains(name) {
								catalog.groups.push(name.clone());
							}
						}
						if !catalog.groups.contains(&w.group) {
							w.group = catalog.groups[0].clone();
						}
						w.catalog = Some(catalog);
					},
					Err(e) => {
						w.error = Some(e);
						w.catalog = None
					},
				}
				refresh(app)
			})
		});
	if let Err(e) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		let result = Catalog::open(root);
		if tx.send(result).is_ok() {
			wake.wake()
		}
	}) {
		w.error = Some(e.to_string());
		w.loading = false;
	}
	refresh(app)
}

fn change(app: &mut Tern, section: Section) {
	app.workbench.section = section;
	refresh(app)
}

fn draw(app: &mut Tern) {
	let address = Address::focused(app);
	let name = address.map(|a| name(app, a.pane));
	let w = &mut app.workbench;
	w.remember(&app.ui);
	w.dirty = false;
	let root = w.host;
	let d = &mut app.ui;
	clear(d, root);
	let header = node(d, root, "mw-header");
	let target = tap(d, header, "mw-target", actions::targets);
	let status = node(d, target, if w.ready { "mw-dot ready" } else { "mw-dot" });
	w.status = status;
	d.set_attr(status, "aria-hidden", "true");
	text(
		d,
		target,
		"mw-cut",
		&format!(
			"{} · {}",
			tr!("workbench.target"),
			name.as_deref().unwrap_or(&tr!("workbench.none"))
		),
	);
	glyph(d, target, Icon::Chev);
	icon(d, header, "mw-search", Icon::Search, &tr!("snips.search"), |app, _| {
		app.workbench.search.clear();
		change(app, Section::Snippets);
		let host = app.workbench.host;
		app.ui.after_layout(host, move |doc| {
			if let Some(n) = doc
				.query_all_in(host, ".mw-query")
				.ok()
				.and_then(|v| v.first().copied())
			{
				doc.focus(n);
			}
		})
	});
	icon(d, header, "mw-close", Icon::X, &tr!("workbench.close"), |app, _| toggle(app));
	let body = node(d, root, "mw-body");
	let section = w.section;
	let nav = node(d, root, "mw-nav");
	for (page, i, label) in Section::tabs() {
		let button = tap(d, nav, "mw-section", move |app, _| change(app, page));
		d.set_attr(button, "aria-pressed", if page == section { "true" } else { "false" });
		glyph(d, button, i);
		text(d, button, "mw-cut", &label);
	}
	match section {
		Section::Quick | Section::Snippets => {
			if let Some(c) = w.catalog.as_ref() {
				if section == Section::Quick {
					w.draft = Some(quick::draw(d, body, w, c));
				} else {
					quick::library(d, body, w, c);
				}
			} else if w.loading {
				text(d, body, "mw-note", &tr!("workbench.loading"));
			} else {
				text(d, body, "mw-note", w.error.as_deref().unwrap_or(&tr!("snips.changed")));
				labeled(d, body, "btn mw-retry", Icon::History, &tr!("workbench.reload"), |app, _| {
					reload(app, app.workbench.root.clone())
				});
			}
		},
		Section::Sync => sections::sync(app, body),
		Section::Log => snapshot::draw(app, body),
		Section::Tools => sections::tools(app, body),
	}
}

fn name(app: &Tern, id: u64) -> String {
	let Some(p) = app.session.pane(id) else {
		return tr!("workbench.none").into_owned();
	};
	// A command line can include arguments that do not belong in the
	// target picker. Prefer the configured connection title or shell.
	let label = p
		.title()
		.filter(|title| {
			p.mint_channel.is_some() || !std::path::Path::new(title.as_ref()).is_absolute()
		})
		.map(|s| s.into_owned())
		.or_else(|| {
			p.command_word()
				.map(|word| word.rsplit(['/', '\\']).next().unwrap_or(word).to_owned())
		})
		.unwrap_or_default();
	if !snippets::safe(&label)
		|| label.trim().is_empty()
		|| crate::daemon::wire::Broadcast::sensitive(&label)
	{
		format!("{} #{}", tr!("workbench.terminal"), crate::session::hosts::native(id))
	} else {
		label.chars().take(84).collect()
	}
}
