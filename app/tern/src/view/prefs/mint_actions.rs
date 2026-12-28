//! Tools and snippets are indexed together only while their settings page is
//! visible. An activation goes through the original editor and confirmation.
use std::{rc::Rc, sync::Arc};

use stencil_i18n::{search_key, tr};
use stencil_kit::{
	Menu, MenuItem,
	prefs::{self as kit, Prefs, actions, section},
};
use stencil_ui::{Document, EventKind, Key, NodeId, css::Property as P};
use tern_icons::Icon;

use super::{
	Page,
	mint_settings::{background, button, caption, icon, leading_icon, part, text_input},
};
use crate::{
	mint_store::{projects::Identity, snippets, tools},
	view::{Tern, defer, mint_blocks, mint_snippets, mint_tool},
};

/// One shared immutable library per scope. Never resolve a stale index in a
/// newly read library, even if a different entry now has the same name.
#[derive(Clone)]
enum Choice {
	Tool(Arc<tools::Library>, Option<usize>),
	Snippet(Arc<snippets::Library>, Option<usize>, Option<tools::Scope>),
}

impl Choice {
	fn check(&self, identity: Option<&Identity>) -> Result<(), String> {
		match self {
			Self::Tool(lib, _) => lib.check(identity),
			Self::Snippet(lib, _, scope) => {
				if scope.is_some() {
					let now = identity.map(Identity::resolve).transpose()?.flatten();
					if *scope != now.as_ref().map(tools::Scope::from) {
						return Err(tr!("snips.changed").into_owned());
					}
				}
				lib.current()
			},
		}
	}

	fn open(self, app: &mut Tern, target: mint_blocks::Target) {
		match self {
			Self::Tool(lib, index) => {
				mint_tool::open_library(app, target, Arc::unwrap_or_clone(lib), index)
			},
			Self::Snippet(lib, index, _) => {
				mint_snippets::open_library(app, Arc::unwrap_or_clone(lib), index, true)
			},
		}
	}
}

struct Row {
	name:    String,
	group:   String,
	kind:    String,
	detail:  String,
	key:     String,
	project: bool,
	choice:  Choice,
}

impl Row {
	fn matches(&self, query: &str) -> bool {
		query.split_whitespace().all(|term| self.key.contains(term))
	}
}

#[derive(Default)]
struct Index {
	project: String,
	rows:    Vec<Row>,
	create:  Vec<Choice>,
	errors:  Vec<String>,
}

impl Index {
	fn add(&mut self, scope: bool, name: &str, group: &str, file: &str, choice: Choice) {
		let origin = if scope {
			format!("project {} {}", tr!("snips.project"), self.project)
		} else {
			format!("global {}", tr!("snips.global"))
		};
		let (kind, alias) = match &choice {
			Choice::Tool(..) => (tr!("mint_actions.tool"), "tool"),
			Choice::Snippet(lib, Some(i), _) if lib.rows[*i].reference => {
				(tr!("mint_actions.script"), "script")
			},
			Choice::Snippet(..) => (tr!("mint_actions.snippet"), "snippet"),
		};
		let detail = [group, file]
			.into_iter()
			.filter(|s| !s.is_empty())
			.collect::<Vec<_>>()
			.join("  /  ");
		// Only labels and the tool basename enter the filter. No text, command
		// arguments, file contents or absolute paths enter the settings search.
		let key = search_key(&format!("{origin} {name} {group} {file} {kind} {alias}"));
		self.rows.push(Row {
			name: name.into(),
			group: group.into(),
			kind: kind.into_owned(),
			detail,
			key,
			project: scope,
			choice,
		});
	}

	fn tools(&mut self, library: tools::Library) {
		let lib = Arc::new(library);
		self.create.push(Choice::Tool(lib.clone(), None));
		for (i, entry) in lib.catalog.entries.iter().enumerate() {
			if lib.visible(entry) {
				let file = entry.file.file_name().unwrap_or_default().to_string_lossy();
				self.add(
					entry.scope.is_some(),
					&entry.title,
					&entry.group,
					&file,
					Choice::Tool(lib.clone(), Some(i)),
				);
			}
		}
	}

	fn snippets(&mut self, scope: Option<tools::Scope>, library: Result<snippets::Library, String>) {
		let library = match library {
			Ok(lib) => Arc::new(lib),
			Err(error) => {
				self.errors.push(error);
				return;
			},
		};
		self
			.create
			.push(Choice::Snippet(library.clone(), None, scope.clone()));
		for (i, entry) in library.rows.iter().enumerate() {
			let name = if entry.name.is_empty() {
				tr!("snips.draft").into_owned()
			} else {
				entry.name.clone()
			};
			self.add(
				scope.is_some(),
				&name,
				&entry.group,
				"",
				Choice::Snippet(library.clone(), Some(i), scope.clone()),
			);
		}
	}

	fn load(identity: Option<Identity>) -> Self {
		let mut data = Self::default();
		let project = match identity.as_ref().map(Identity::resolve).transpose() {
			Ok(project) => project.flatten(),
			Err(e) => {
				data.errors.push(e);
				None
			},
		};
		if let Some(p) = &project {
			data.project = p.name.clone();
		}
		match tools::Library::for_project(project.as_ref()) {
			Ok(lib) => data.tools(lib),
			Err(e) => data.errors.push(e),
		}
		if let Some(p) = &project {
			data
				.snippets(Some(p.into()), snippets::project(&p.root).and_then(snippets::Library::open));
		}
		data.snippets(None, snippets::Library::open(String::new()));
		data
			.rows
			.sort_by_cached_key(|row| (!row.project, search_key(&row.group), search_key(&row.name)));
		data
	}
}

#[derive(Clone)]
struct PageView {
	prefs:    Prefs,
	rows:     NodeId,
	identity: Option<Identity>,
	target:   mint_blocks::Target,
	data:     Rc<Index>,
}

fn visible(doc: &Document, prefs: Prefs, rows: NodeId) -> bool {
	doc.contains(rows)
		&& prefs.is_open(doc)
		&& prefs.page::<Page>(doc) == Some(Page::MintTools)
		&& prefs.query(doc).is_empty()
}

impl PageView {
	fn choose(&self, doc: &mut Document, choice: Choice) {
		if !visible(doc, self.prefs, self.rows) {
			return;
		}
		let id = self.identity.clone();
		let current = self.clone();
		let check = choice.clone();
		background(
			doc,
			self.rows,
			move || check.check(id.as_ref()),
			move |doc, result| {
				let this = current.clone();
				let choice = choice.clone();
				defer(doc, move |app| {
					if !visible(&app.ui, this.prefs, this.rows) {
						return;
					}
					if let Err(error) = result {
						this.fail(&mut app.ui, &error);
					} else if this.target.matches(app)
						&& this.identity == Identity::capture(&app.session)
					{
						super::close(app);
						choice.open(app, this.target);
					} else {
						this.fail(&mut app.ui, &tr!("core.commands.mint_target_changed"));
					}
				});
			},
		);
	}

	fn clear(&self, doc: &mut Document) {
		for child in doc.children(self.rows).to_vec().into_iter().skip(1) {
			doc.remove(child);
		}
	}

	fn fail(&self, doc: &mut Document, message: &str) {
		// A stale search must not repopulate the invalidated snapshot.
		for child in doc.children(self.rows).to_vec() {
			doc.remove(child);
		}
		let ctl = actions(doc, self.prefs, self.rows, message, "");
		let prefs = self.prefs;
		button(doc, ctl, "tn-action-retry", &tr!("mint_settings.reload"), move |doc| {
			kit::refresh(doc, prefs)
		});
	}

	fn menu(&self, doc: &mut Document, anchor: NodeId) {
		let mut menu = Menu::default()
			.label(tr!("mint_tree.new").into_owned())
			.class("tn-mint-new-menu");
		for value in &self.data.create {
			let (name, glyph) = match value {
				Choice::Tool(..) => (tr!("mint_builder.new").into_owned(), Icon::Wrench),
				Choice::Snippet(_, _, Some(_)) => {
					(format!("{} · {}", tr!("mint_actions.snippet"), self.data.project), Icon::Folder)
				},
				Choice::Snippet(..) => (
					format!("{} · {}", tr!("mint_actions.snippet"), tr!("snips.global")),
					Icon::Terminal,
				),
			};
			let this = self.clone();
			let action = value.clone();
			menu = menu.item(
				MenuItem::new(name)
					.lead(glyph)
					.on_click(move |doc| this.choose(doc, action.clone())),
			);
		}
		menu.open_below(doc, anchor);
	}

	fn draw(&self, doc: &mut Document, filter: &str, limit: usize) {
		self.clear(doc);
		for error in &self.data.errors {
			actions(doc, self.prefs, self.rows, error, "");
		}
		let query = search_key(filter);
		let mut matched = self
			.data
			.rows
			.iter()
			.filter(|r| r.matches(&query))
			.peekable();
		if matched.peek().is_none() {
			if self.data.errors.is_empty() {
				let hint = if self.data.rows.is_empty() {
					tr!("mint_actions.empty")
				} else {
					tr!("mint_actions.none")
				};
				actions(doc, self.prefs, self.rows, &hint, "");
			}
			return;
		}
		let mut previous = None;
		for row in matched.by_ref().take(limit) {
			if previous != Some(row.project) {
				previous = Some(row.project);
				let scope = if row.project {
					format!("{}  /  {}", tr!("snips.project"), self.data.project)
				} else {
					tr!("snips.global").into_owned()
				};
				let ctl = actions(doc, self.prefs, self.rows, &scope, "");
				let root = doc.parent(ctl).unwrap();
				doc.add_class(root, "tn-action-scope");
				leading_icon(doc, root, Icon::Folder);
			}
			let ctl = actions(doc, self.prefs, self.rows, &row.name, "");
			let root = doc.parent(ctl).unwrap();
			let label = doc.children(root)[0];
			for class in ["tn-resource-row", "tn-mint-entry", "tn-action-row"] {
				doc.add_class(root, class);
			}
			doc.style(root).set(P::PaddingLeft, 26.);
			doc.add_class(ctl, "tn-resource-actions");
			let glyph = match &row.choice {
				Choice::Tool(..) => Icon::Wrench,
				Choice::Snippet(lib, Some(i), _) if lib.rows[*i].reference => Icon::Code,
				Choice::Snippet(..) => Icon::Terminal,
			};
			leading_icon(doc, root, glyph);
			caption(doc, label, "h", &row.detail);
			doc.set_attr(label, "title", format!("{} · {}\n{}", row.name, row.kind, row.detail));
			let go = self.clone();
			let choice = row.choice.clone();
			let tooltip = format!("{} · {}", tr!("mint_actions.review"), row.name);
			icon(doc, ctl, "tn-action-open", Icon::Play, &tooltip, move |doc| {
				go.choose(doc, choice.clone())
			});
			let go = self.clone();
			let choice = row.choice.clone();
			doc.on_event(label, EventKind::Click, move |doc, event| {
				event.stop();
				go.choose(doc, choice.clone());
			});
			let tag = part(doc, root, "tn-mint-kind");
			let chip = part(doc, tag, "tn-mint-protocol");
			doc.add_class(
				chip,
				if matches!(row.choice, Choice::Tool(..)) {
					"resource"
				} else {
					"network"
				},
			);
			doc.append_text(chip, &row.kind);
		}
		if matched.peek().is_some() {
			let ctl = actions(doc, self.prefs, self.rows, "", "");
			let more = self.clone();
			let filter = filter.to_owned();
			button(doc, ctl, "tn-action-more", &tr!("mint_actions.more"), move |doc| {
				more.draw(doc, &filter, limit + PAGE)
			});
		}
	}

	fn render(&self, doc: &mut Document) {
		let ctl = actions(doc, self.prefs, self.rows, "", "");
		doc.add_class(doc.parent(ctl).unwrap(), "tn-mint-toolbar");
		let hint = tr!("mint_actions.search");
		let search = part(doc, ctl, "tn-mint-search");
		leading_icon(doc, search, Icon::Search);
		let input = text_input(doc, search, "tn-mint-filter", &hint, "");
		doc.add_class(input, "tn-action-filter");
		doc.set_attr(input, "placeholder", hint.into_owned());
		if !self.data.create.is_empty() {
			let add = doc.create(stencil_ui::Tag::Button);
			for class in ["btn", "sm", "tn-mint-add", "tn-action-add"] {
				doc.add_class(add, class);
			}
			doc.set_attr(add, "aria-haspopup", "menu");
			doc.append_text(add, &tr!("mint_tree.new"));
			leading_icon(doc, add, Icon::Plus);
			stencil_kit::decorative_icon(doc, Icon::Chev, add);
			doc.append(ctl, add);
			let menu = self.clone();
			doc.on_event(add, EventKind::Click, move |doc, _| menu.menu(doc, add));
		}
		let prefs = self.prefs;
		icon(doc, ctl, "tn-action-reload", Icon::Refresh, &tr!("mint_settings.reload"), move |doc| {
			kit::refresh(doc, prefs);
		});
		self.draw(doc, "", PAGE);
		let this = self.clone();
		doc.on_event(input, EventKind::Input, move |doc, _| {
			let filter = doc.input_value(input).to_owned();
			this.draw(doc, &filter, PAGE);
		});
		let one = self.clone();
		doc.on_event(input, EventKind::KeyDown, move |doc, ev| {
			if ev.key == Some(Key::Enter) && ev.mods == Default::default() {
				ev.stop();
				let query = search_key(doc.input_value(input));
				let mut found = one.data.rows.iter().filter(|r| r.matches(&query));
				if let Some(row) = found.next()
					&& found.next().is_none()
				{
					one.choose(doc, row.choice.clone());
				}
			}
		});
	}
}

const PAGE: usize = 48;

pub(super) fn build(doc: &mut Document, prefs: Prefs) {
	if !super::mint_settings::enabled() {
		return;
	}
	let section = section(doc, prefs, &tr!("mint_actions.title"));
	if !prefs.query(doc).is_empty() {
		let ctl = actions(doc, prefs, section, &tr!("mint_actions.title"), &tr!("mint_actions.lead"));
		button(doc, ctl, "tn-action-manage", &tr!("mint_actions.manage"), |doc| {
			defer(doc, |app| super::open(app, Some(Page::MintTools)));
		});
		return;
	}
	doc.add_class(section, "tn-resource-list");
	doc.add_class(section, "pf-flat");
	doc.add_class(section, "tn-action-list");
	doc.add_class(doc.parent(section).unwrap(), "tn-resource-section");
	defer(doc, move |app| {
		if !visible(&app.ui, prefs, section) {
			return;
		}
		let target = mint_blocks::Target::capture(app);
		let identity = Identity::capture(&app.session);
		let lookup = identity.clone();
		background(
			&mut app.ui,
			section,
			move || Ok(Index::load(lookup)),
			move |doc, result| {
				if !visible(doc, prefs, section) {
					return;
				}
				let data = match result {
					Ok(data) => data,
					Err(e) => Index { errors: vec![e], ..Index::default() },
				};
				let snapshot = PageView {
					prefs,
					rows: section,
					identity: identity.clone(),
					target,
					data: Rc::new(data),
				};
				defer(doc, move |app| {
					if !visible(&app.ui, prefs, section) {
						return;
					}
					if target.matches(app) && Identity::capture(&app.session) == snapshot.identity {
						snapshot.render(&mut app.ui);
					} else {
						snapshot.fail(&mut app.ui, &tr!("core.commands.mint_target_changed"));
					}
				});
			},
		);
	});
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::mint_store::projects::Project;

	#[test]
	fn search_by_scope_group_and_kind_without_indexing_payloads_or_paths() {
		let project = Project::create("hidden-location/MintLab".into());
		let mut index = Index { project: project.name.clone(), ..Index::default() };
		let rows = vec![
			snippets::Entry {
				name:      "Build Image".into(),
				group:     "Board".into(),
				text:      "internal-command".into(),
				origin:    "hidden-reference".into(),
				reference: true,
			},
			snippets::Entry::default(),
		];
		for scope in [None, Some((&project).into())] {
			index.snippets(
				scope,
				Ok(snippets::Library { root: "hidden-location".into(), rows: rows.clone() }),
			);
		}
		let count = |q: &str| {
			index
				.rows
				.iter()
				.filter(|r| r.matches(&search_key(q)))
				.count()
		};
		assert_eq!(count("build BOARD"), 2);
		assert_eq!(count("project image Script"), 1);
		assert_eq!(count("MintLab"), 2);
		assert_eq!(count("snippet global"), 1);
		assert_eq!(count("global mintlab"), 0);
		assert_eq!(count(&tr!("snips.project")), 2);
		for hidden in ["hidden-location", "internal-command", "hidden-reference"] {
			assert_eq!(count(hidden), 0);
		}
	}

	#[test]
	fn failed_scope_is_not_offered_for_creation() {
		let mut index = Index::default();
		index.snippets(None, Err("unreadable".into()));
		assert!(index.create.is_empty() && index.rows.is_empty());
		assert_eq!(index.errors, ["unreadable"]);
	}
}
