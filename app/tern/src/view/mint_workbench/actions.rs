use stencil_window::system::{DialogResult, OpenDialog, Pick};

use super::*;

pub(super) fn targets(app: &mut Tern, anchor: NodeId) {
	let mut choices = Vec::new();
	for (tab, ix) in app.session.numbered_tabs().iter().enumerate() {
		for (block, id) in app.session.tabs[*ix].blocks().iter().copied().enumerate() {
			let Some(expected) = Address::at(app, id) else {
				continue;
			};
			let item = menu(
				format!("{} · {}   {}", tab + 1, block + 1, name(app, id)),
				Icon::Terminal,
				anchor,
				move |app| {
					if Address::at(app, id) != Some(expected) || app.session.tab_of(id).is_none() {
						return error(app, &tr!("snips.blocked"));
					}
					app.session.focus(id);
					focus_term(app);
					refresh(app)
				},
			)
			.checked(Some(id) == app.session.focus_id());
			choices.push(item);
		}
	}
	if choices.is_empty() {
		return error(app, &tr!("workbench.none"));
	}
	menus::toggle_below(app, anchor, choices);
}

fn choose_root(app: &mut Tern) {
	let host = app.workbench.host;
	let space = app.session.space;
	let request = OpenDialog { pick: Pick::Directories, ..Default::default() };
	app.system
		.open_dialog_then(request, move |app: &mut Tern, result| {
			if app.workbench.open
				&& app.ui.contains(host)
				&& app.session.space == space
				&& let DialogResult::Open { files, .. } = result
				&& let Some(path) = files.first()
			{
				match snippets::project(path) {
					Err(e) => error(app, &e),
					Ok(root) => reload(app, root),
				}
			}
		});
}

pub(super) fn scopes(app: &mut Tern, anchor: NodeId) {
	let items = vec![
		menu(tr!("snips.global"), Icon::Layers, anchor, |app| reload(app, String::new()))
			.checked(app.workbench.root.is_empty()),
		menu(tr!("snips.project"), Icon::FolderOpen, anchor, choose_root)
			.checked(!app.workbench.root.is_empty()),
		MenuItem::separator(),
		menu(tr!("workbench.manage"), Icon::Clipboard, anchor, manager),
		menu(tr!("workbench.reload"), Icon::Refresh, anchor, |app| {
			reload(app, app.workbench.root.clone())
		}),
	];
	menus::toggle_below(app, anchor, items);
}

pub(super) fn edit(app: &mut Tern, at: Option<usize>) {
	edit_with_text(app, at, "");
}

fn edit_with_text(app: &mut Tern, at: Option<usize>, initial: &str) {
	let w = &app.workbench;
	let Some(c) = &w.catalog else { return };
	let group = w.group.clone();
	let library = c.library.clone();
	let saved = w.saved_scene.clone();
	app.workbench.editor = mint_snippets::edit_quick(app, library, at, &group, initial, saved);
}
pub(super) fn manager(app: &mut Tern) {
	let Some(c) = &app.workbench.catalog else {
		return;
	};
	app.workbench.editor = mint_snippets::open_for_dock(app, c.library.clone());
}

pub(super) fn scenes(app: &mut Tern, anchor: NodeId) {
	let w = &app.workbench;
	let Some(c) = &w.catalog else { return };
	let mut items = vec![MenuItem::section(tr!("workbench.scenes"))];
	for group in c.groups.iter() {
		let label = scene_label(group);
		let value = group.clone();
		items.push(
			menu(label, Icon::Folder, anchor, move |app| scene(app, &value))
				.checked(w.group == *group),
		);
	}
	items.push(MenuItem::separator());
	items.push(menu(tr!("workbench.new_scene"), Icon::FolderPlus, anchor, new_scene));
	if !w.group.is_empty()
		&& !c.by_scene.contains_key(&w.group.to_lowercase())
		&& c.scenes.draft(&w.group).is_none()
		&& c.scenes.groups().any(|group| group == w.group)
		&& w.draft.is_some_and(|id| app.ui.input_value(id).is_empty())
	{
		items.push(menu(tr!("workbench.remove_scene"), Icon::Trash, anchor, remove_empty));
	}
	items.push(menu(tr!("workbench.add"), Icon::Plus, anchor, |app| edit(app, None)));
	items.push(menu(tr!("workbench.manage"), Icon::Clipboard, anchor, manager));
	menus::toggle_below(app, anchor, items);
}

fn new_scene(app: &mut Tern) {
	use std::{cell::Cell, rc::Rc};

	use stencil_kit::{Dialog, DialogSize, TextField};
	let owner = Rc::new(Cell::new(None::<(DialogHandle, NodeId)>));
	let confirm = owner.clone();
	let generation = app.workbench.load;
	let dialog = Dialog::new(tr!("workbench.new_scene"))
		.icon(Icon::FolderPlus)
		.size(DialogSize::Sm)
		.primary(tr!("mint_settings.save"), move |doc| {
			let Some((dialog, input)) = confirm.get() else {
				return;
			};
			let name = doc.input_value(input).trim().to_owned();
			defer(doc, move |app| {
				if !dialog.is_open(&app.ui) || !app.workbench.open {
					return;
				}
				let w = &mut app.workbench;
				let result = if !w.loading
					&& w.load == generation
					&& let Some(c) = &mut w.catalog
				{
					c.scenes.update(&c.library, &name, SceneEdit::Create)
				} else {
					Err(tr!("snips.changed").into_owned())
				};
				if let Err(e) = result {
					return dialog.set_error(&mut app.ui, Some(&e));
				}
				dialog.close(&mut app.ui);
				w.select(&app.ui, name);
				let scope = w.root.clone();
				reload(app, scope);
			});
		})
		.open(&mut app.ui, app.regions.panel);
	dialog.set_body(&mut app.ui, |doc, body| {
		let field = TextField::<()>::default()
			.label(tr!("quick_editor.scene"))
			.render(doc, body);
		doc.add_class(field.input, "mw-scene-name");
		doc.set_attr(field.input, "autocomplete", "off");
		doc.set_attr(field.input, "spellcheck", "false");
		owner.set(Some((dialog, field.input)));
		field.focus(doc);
	});
}

fn remove_empty(app: &mut Tern) {
	let w = &mut app.workbench;
	if w.loading
		|| w
			.draft
			.is_none_or(|id| !app.ui.contains(id) || !app.ui.input_value(id).is_empty())
	{
		return;
	}
	let Some(c) = w.catalog.as_mut() else { return };
	if let Err(message) = c.scenes.update(&c.library, &w.group, SceneEdit::Remove) {
		return error(app, &message);
	}
	let scope = w.root.clone();
	reload(app, scope);
}

fn save_draft(app: &mut Tern, draft: NodeId, save: bool) {
	let w = &mut app.workbench;
	if w.loading
		|| w.draft != Some(draft)
		|| !app.ui.contains(draft)
		|| app.session.is_locked(app.session.space)
	{
		return;
	}
	let Some(c) = w.catalog.as_mut() else { return };
	let action = if save {
		SceneEdit::Save(app.ui.input_value(draft).to_owned())
	} else {
		SceneEdit::Forget
	};
	if let Err(message) = c.scenes.update(&c.library, &w.group, action) {
		return error(app, &message);
	}
	let message = if save {
		tr!("workbench.draft_saved")
	} else {
		tr!("workbench.draft_forgotten")
	};
	stencil_kit::toast(&mut app.ui, &message, "");
}
pub(super) fn scene_label(group: &str) -> String {
	if group.is_empty() {
		tr!("snips.general").into_owned()
	} else {
		group.to_owned()
	}
}
pub(super) fn scene(app: &mut Tern, group: &str) {
	if app.workbench.group != group {
		app.workbench.select(&app.ui, group.to_owned());
		refresh(app);
	}
}

fn mutate(app: &mut Tern, change: impl FnOnce(&mut Settings, &Library) -> Result<(), String>) {
	let Some(c) = &mut app.workbench.catalog else {
		return;
	};
	if let Err(e) = change(&mut c.settings, &c.library) {
		error(app, &e);
		reload(app, app.workbench.root.clone())
	} else {
		refresh(app)
	}
}

pub(super) fn layouts(app: &mut Tern, anchor: NodeId) {
	let w = &app.workbench;
	let Some(c) = &w.catalog else { return };
	let mut items = vec![MenuItem::section(tr!("workbench.layout"))];
	for (layout, label) in [
		(Layout::Auto, tr!("workbench.auto")),
		(Layout::List, tr!("workbench.list")),
		(Layout::Two, tr!("workbench.two")),
		(Layout::Three, tr!("workbench.three")),
		(Layout::Four, tr!("workbench.four")),
	] {
		let group = w.group.clone();
		let icon = if layout == Layout::List {
			Icon::List
		} else {
			Icon::Grid
		};
		items.push(
			menu(label, icon, anchor, move |app| mutate(app, |s, _| s.set_layout(&group, layout)))
				.checked(c.settings.layout(&w.group) == layout),
		);
	}
	menus::toggle_below(app, anchor, items);
}

pub(super) fn reorder(app: &mut Tern, from: usize, to: usize) {
	if from != to {
		mutate(app, |s, l| s.reorder(l, from, to))
	}
}

pub(super) fn visibility(app: &mut Tern, at: usize) {
	mutate(app, |s, l| {
		let Some(entry) = l.rows.get(at) else {
			return Err(tr!("snips.changed").into_owned());
		};
		let mut opts = s.options(entry);
		opts.visible = !opts.visible;
		s.set_options(l, at, opts)
	})
}

pub(super) fn context(app: &mut Tern, anchor: NodeId, i: usize, at: Option<(f32, f32)>) {
	let Some(c) = &app.workbench.catalog else {
		return;
	};
	let Some(e) = c.library.rows.get(i) else {
		return;
	};
	let opts = c.settings.options(e);
	let mut items = vec![
		menu(tr!("workbench.edit"), Icon::Pen, anchor, move |app| edit(app, Some(i))),
		menu(tr!("workbench.copy_text"), Icon::Copy, anchor, move |app| copy_entry(app, i)),
	];
	if !e.reference {
		items
			.push(menu(tr!("workbench.to_draft"), Icon::Clipboard, anchor, move |app| insert(app, i)));
		items.push(menu(tr!("workbench.fill"), Icon::CornerDownRight, anchor, move |app| {
			run(app, Some(i), false)
		}));
		items
			.push(menu(tr!("workbench.send"), Icon::Send, anchor, move |app| run(app, Some(i), true)));
		items.push(MenuItem::separator());
		if opts.visible {
			let order = c.settings.order(&c.library, &e.group);
			if let Some(rank) = order.iter().position(|p| *p == i) {
				if rank > 0 {
					let prev = order[rank - 1];
					items.push(menu(tr!("workbench.earlier"), Icon::ArrowUp, anchor, move |app| {
						reorder(app, i, prev)
					}));
				}
				if let Some(&next) = order.get(rank + 1) {
					items.push(menu(tr!("workbench.later"), Icon::ArrowDown, anchor, move |app| {
						reorder(app, i, next)
					}));
				}
			}
		}
		let label = if opts.visible {
			tr!("workbench.unpin")
		} else {
			tr!("workbench.pin")
		};
		items.push(menu(label, Icon::Pin, anchor, move |app| visibility(app, i)));
	}
	if let Some((x, y)) = at {
		menus::open_at(app, x, y, items);
	} else {
		menus::toggle_below(app, anchor, items);
	}
}

pub(super) fn copy_button(app: &mut Tern, i: usize) {
	let Some(c) = &app.workbench.catalog else {
		return;
	};
	if let Err(e) = mint_snippets::quick_input::copy(app, c.library.clone(), c.settings.clone(), i) {
		error(app, &e);
	}
}

fn copy_entry(app: &mut Tern, i: usize) {
	let Some(c) = app.workbench.catalog.as_ref() else {
		return;
	};
	let Some(entry) = c.library.rows.get(i) else {
		return;
	};
	if c.library.current().is_err() || c.settings.current().is_err() {
		return error(app, &tr!("snips.changed"));
	}
	let value = entry.text.clone();
	copy_text(app, value);
}

pub(super) fn insert(app: &mut Tern, i: usize) {
	let w = &mut app.workbench;
	let Some(entry) = w
		.catalog
		.as_ref()
		.and_then(|c| c.library.rows.get(i))
		.cloned()
	else {
		return;
	};
	if entry.reference {
		return error(app, &tr!("snips.readonly"));
	}
	w.remember(&app.ui);
	w.group = entry.group;
	let mut draft = w.scratch().to_owned();
	if !draft.is_empty() && !draft.ends_with('\n') {
		draft.push('\n')
	}
	draft.push_str(&entry.text);
	w.drafts.insert((w.root.clone(), w.group.clone()), draft);
	change(app, Section::Quick)
}

pub(super) fn run(app: &mut Tern, index: Option<usize>, send: bool) {
	let w = &app.workbench;
	if w.last.is_none() || w.last != Address::focused(app) || w.loading {
		return error(app, &tr!("snips.blocked"));
	}
	let Some(c) = &w.catalog else { return };
	let mut draft = String::new();
	if index.is_none() {
		let Some(node) = w.draft.filter(|&n| app.ui.contains(n)) else {
			return;
		};
		let Some(value) = selected_value(&app.ui, node) else {
			return;
		};
		draft = value.to_owned();
	}
	let saved = index.map(|i| (c.settings.clone(), i));
	let library = c.library.clone();
	if let Err(e) = mint_snippets::quick_input::invoke(app, library, saved, draft, send) {
		error(app, &e)
	}
}

pub(super) fn draft_menu(app: &mut Tern, anchor: NodeId) {
	let mut items = vec![
		menu(tr!("workbench.select_all"), Icon::Copy, anchor, |app| {
			if let Some(n) = app.workbench.draft {
				app.ui.focus(n);
				app.ui.select_input(n)
			}
		}),
		menu(tr!("workbench.snippets"), Icon::Clipboard, anchor, |app| {
			change(app, Section::Snippets)
		}),
		menu(tr!("workbench.manage"), Icon::Layers, anchor, manager),
	];
	if let Some(draft) = app.workbench.draft {
		let empty = app.ui.input_value(draft).is_empty();
		let w = &app.workbench;
		if let Some(saved) = w.catalog.as_ref().and_then(|c| c.scenes.draft(&w.group)) {
			if empty {
				let value = saved.to_owned();
				items.push(menu(tr!("workbench.load_draft"), Icon::History, anchor, move |app| {
					if app.ui.contains(draft) && app.ui.input_value(draft).is_empty() {
						app.ui.focus(draft);
						app.ui.insert_input_text(draft, &value);
					}
				}));
			}
			items.push(menu(tr!("workbench.forget_draft"), Icon::Trash, anchor, move |app| {
				save_draft(app, draft, false);
			}));
		}
		if !empty {
			items.push(menu(tr!("workbench.save_draft"), Icon::Save, anchor, move |app| {
				save_draft(app, draft, true);
			}));
			items.insert(
				0,
				menu(tr!("workbench.copy"), Icon::Copy, anchor, move |app| copy_field(app, draft)),
			);
			items.push(menu(tr!("workbench.clear"), Icon::Trash, anchor, move |app| {
				app.ui.focus(draft);
				app.ui.select_input(draft);
				app.ui.insert_input_text(draft, "");
			}));
			items.insert(
				1,
				menu(tr!("workbench.make_button"), Icon::Plus, anchor, move |app| {
					let Some(value) = selected_value(&app.ui, draft) else {
						return;
					};
					let value = value.trim_end_matches(['\r', '\n']);
					if !crate::daemon::wire::valid_input_line(value) {
						return error(app, &tr!("workbench.pick_command"));
					}
					let initial = value.to_owned();
					edit_with_text(app, None, &initial);
				}),
			);
		}
	}
	menus::toggle_below(app, anchor, items);
}
