//! Only the selected proposal is inspected. Scope and the execution grant
//! are independent. Never cache a previous window's run permission.
use std::{
	cell::{Cell, RefCell},
	collections::BTreeSet,
};

use stencil_kit::{CheckAction, Checkbox, Dialog, DialogHandle, Side};
use stencil_ui::{Document, EventKind, NodeId, Tag};

use super::*;

const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/mint-tools.css");

pub(super) fn source(app: &mut Tern, menu: Rc<Menu>, import: bool) {
	let state = Rc::new(Fields::default());
	let choose = state.clone();
	let title = if import {
		tr!("mint_library.import")
	} else {
		tr!("mint_tool.local")
	};
	let spec = Dialog::new(title).primary(tr!("projects.preview"), move |doc| {
		let (Some(h), Some(field)) = (choose.dialog(doc), choose.name.get()) else {
			return;
		};
		let path = PathBuf::from(doc.input_value(field).trim().trim_matches('"'));
		if local_json(&path).is_none() {
			h.set_error(doc, Some(&tr!("mint_tool.local")));
			doc.focus(field);
			return;
		}
		h.close(doc);
		let menu = menu.clone();
		defer(doc, move |app| menu.from_path(app, path, import));
	});
	let h = present(app, spec, "mt-source");
	h.set_body(&mut app.ui, |doc, body| {
		let row = node(doc, body, Tag::Div, "mt-form", "");
		let field = input(doc, row, "mt-path", &tr!("projects.source"), "");
		state.name.set(Some(field));
		button(doc, row, "mt-browse", &tr!("projects.browse"), move |doc| {
			defer(doc, move |app| {
				let dialog = OpenDialog {
					title: Some(tr!("mint_tool.local").into_owned()),
					filters: vec![FileFilter {
						name:       "JSON".into(),
						extensions: vec!["json".into()],
					}],
					..OpenDialog::default()
				};
				app.system
					.open_dialog_then(dialog, move |app: &mut Tern, result| {
						if h.is_open(&app.ui)
							&& let DialogResult::Open { files, .. } = result
							&& let [file] = files.as_slice()
						{
							if let Some(path) = local_json(file) {
								app.ui.set_input_value(field, path);
								h.set_error(&mut app.ui, None);
								app.ui.focus(field);
							} else {
								h.set_error(&mut app.ui, Some(&tr!("mint_tool.local")));
							}
						}
					});
			});
		});
		let note = if import {
			tr!("mint_library.import_note")
		} else {
			tr!("mint_library.path_note")
		};
		line(doc, body, "mt-note", &note);
		doc.focus(field);
	});
	state.owner.set(Some(h));
}

pub(super) fn node(
	doc: &mut Document,
	parent: NodeId,
	tag: Tag,
	class: &str,
	text: &str,
) -> NodeId {
	let id = doc.create(tag);
	doc.add_classes(id, class);
	if !text.is_empty() {
		doc.append_text(id, text);
	}
	doc.append(parent, id);
	id
}

pub(super) fn line(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let id = node(doc, parent, Tag::Div, class, value);
	doc.set_attr(id, "title", value.to_owned());
	id
}

pub(super) fn button(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	text: &str,
	click: impl Fn(&mut Document) + 'static,
) {
	let id = node(doc, parent, Tag::Button, class, text);
	doc.add_classes(id, "btn sm");
	doc.on_event(id, EventKind::Click, move |doc, _| click(doc));
}

pub(super) fn input(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	name: &str,
	value: &str,
) -> NodeId {
	let id = node(doc, parent, Tag::Input, class, "");
	doc.add_class(id, "mt-field");
	doc.set_attr(id, "placeholder", name.to_owned());
	doc.set_attr(id, "aria-label", name.to_owned());
	doc.set_attr(id, "spellcheck", "false");
	doc.set_attr(id, "autocomplete", "off");
	doc.set_input_value(id, value);
	id
}

pub(super) fn present(app: &mut Tern, spec: Dialog, style: &str) -> DialogHandle {
	let dialog = spec
		.cancel(tr!("mint_settings.cancel"))
		.open(&mut app.ui, app.regions.panel);
	app.ui.add_classes(dialog.layer, "tn-mint-tools");
	app.ui.add_class(dialog.layer, style);
	app.ui
		.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	dialog
}

#[derive(Default)]
struct Fields {
	owner:   Cell<Option<DialogHandle>>,
	name:    Cell<Option<NodeId>>,
	group:   Cell<Option<NodeId>>,
	project: Cell<bool>,
	allow:   Cell<bool>,
	busy:    Cell<bool>,
}

impl Fields {
	fn dialog(&self, doc: &Document) -> Option<DialogHandle> {
		self
			.owner
			.get()
			.filter(|h| h.is_open(doc) && !self.busy.get())
	}

	fn scope(&self, menu: &Menu, entry: &Entry) -> Entry {
		let mut new = entry.clone();
		new.scope = if self.project.get() {
			menu.lib.current.clone()
		} else {
			None
		};
		new
	}

	fn change(
		self: &Rc<Self>,
		doc: &mut Document,
		menu: &Rc<Menu>,
		old: Option<Entry>,
		new: Option<Entry>,
	) {
		let Some(h) = self.dialog(doc) else { return };
		h.set_busy(doc, true);
		self.busy.set(true);
		let menu = menu.clone();
		let state = self.clone();
		defer(doc, move |app| {
			let lib = menu.lib.clone();
			let identity = menu.context.project.clone();
			let ctx = menu.context.clone();
			work(
				app,
				&ctx,
				move || lib.edit(identity.as_ref(), old.as_ref(), new),
				move |app, result| {
					if !h.is_open(&app.ui) {
						return;
					}
					state.busy.set(false);
					h.set_busy(&mut app.ui, false);
					match result {
						Ok(()) => {
							h.close(&mut app.ui);
							open(app, menu.context.target)
						},
						Err(e) => h.set_error(&mut app.ui, Some(&e)),
					}
				},
			);
		});
	}
}

fn forget(app: &mut Tern, menu: Rc<Menu>, entry: Entry) {
	let state = Rc::new(Fields::default());
	let save = state.clone();
	let name = entry.title.clone();
	let spec = Dialog::new(tr!("mint_library.remove_title", name = name))
		.subtitle(tr!("mint_library.remove_note"))
		.danger(true)
		.primary(tr!("mint_library.remove"), move |doc| {
			save.change(doc, &menu, Some(entry.clone()), None)
		});
	let h = present(app, spec, "mt-remove");
	state.owner.set(Some(h));
}

pub(super) fn form_note(doc: &mut Document, body: NodeId, review: &Inspection) {
	let Some(form) = &review.form else {
		return;
	};
	let layout = if form.paired {
		tr!("mint_builder.pairs")
	} else {
		tr!("mint_builder.stack")
	};
	let density = if form.compact {
		tr!("mint_builder.compact")
	} else {
		tr!("mint_builder.regular")
	};
	let groups = tr!("mint_builder.groups", count = form.groups);
	line(doc, body, "mt-note mb-layout-summary", &format!("{layout} · {density} · {groups}"));
}

/// Packaged tools have no registration action or persistent run grant.
pub(super) fn packaged(
	app: &mut Tern,
	menu: Rc<Menu>,
	tool: Builtin,
	file: PathBuf,
	info: Inspection,
) {
	let (title, hint) = description(tool);
	let mut entry = Entry::new(file, &info, None);
	entry.title = title.clone();
	let state = Rc::new(Fields::default());
	let run = state.clone();
	let placement = panels::Placement::new(app, menu.context.target);
	let spec = Dialog::new(title)
		.subtitle(hint)
		.primary(tr!("mint_library.open"), move |doc| {
			let Some(h) = run.dialog(doc) else { return };
			if !doc.window_focused()
				|| doc.top_layer() != Some(h.layer)
				|| !doc.layer_allows(h.body)
				|| !doc.visible(h.body)
			{
				return;
			}
			let read_only = !run.allow.get();
			h.close(doc);
			let (menu, entry, placement) = (menu.clone(), entry.clone(), placement.clone());
			defer(doc, move |app| launch(app, menu, entry, read_only, placement, None));
		});
	let report = tool == Builtin::Report;
	let h = present(app, spec, if report { "mt-report" } else { "mt-sample" });
	state.owner.set(Some(h));
	h.set_body(&mut app.ui, |doc, body| {
		if report {
			line(doc, body, "mt-note", &tr!("mint_report.permission"));
			line(doc, body, "mt-heading", &tr!("mint_report.steps"));
		} else {
			let boundary = if info.single_luau {
				tr!("mint_samples.luau")
			} else {
				tr!("mint_samples.python")
			};
			line(doc, body, "mt-note", &boundary);
		}
		line(doc, body, "mt-file", &info.actions[0].1);
		run_option(doc, body, move |value| state.allow.set(value));
	});
}

pub(super) fn inspect(
	app: &mut Tern,
	menu: Rc<Menu>,
	file: PathBuf,
	saved: Option<Entry>,
	info: Result<Inspection, String>,
) {
	let title = saved
		.as_ref()
		.map(|e| e.title.clone())
		.or_else(|| info.as_ref().ok().map(|i| i.title.clone()))
		.unwrap_or_else(|| tr!("mint_library.source").into_owned());
	let group = saved
		.as_ref()
		.map(|e| menu.scope(e))
		.unwrap_or_else(|| tr!("mint_library.local").into_owned());
	let state = Rc::new(Fields::default());
	state
		.project
		.set(saved.as_ref().is_some_and(|e| e.scope.is_some()));
	let mut spec = Dialog::new(title).subtitle(group);
	let placement = Rc::new(super::panels::Placement::new(app, menu.context.target));
	let item = info.as_ref().ok().map(|review| {
		let mut item = saved
			.clone()
			.unwrap_or_else(|| Entry::new(file.clone(), review, None));
		item.stamp = review.stamp.clone();
		item
	});
	if let Some(old) = saved.clone() {
		let menu = menu.clone();
		let state = state.clone();
		spec = spec.button(tr!("mint_library.remove"), Side::Lead, move |doc| {
			if let Some(h) = state.dialog(doc) {
				h.close(doc);
				let (menu, old) = (menu.clone(), old.clone());
				defer(doc, move |app| forget(app, menu, old));
			}
		});
	}
	if let Some(entry) = item.clone() {
		let placement = placement.clone();
		let state = state.clone();
		let menu = menu.clone();
		spec = spec.primary(tr!("mint_library.open"), move |doc| {
			if let Some(h) = state.dialog(doc) {
				let read_only = !state.allow.get();
				let selected = state.scope(&menu, &entry);
				h.close(doc);
				let menu = menu.clone();
				let placement = (*placement).clone();
				defer(doc, move |app| launch(app, menu, selected, read_only, placement, None));
			}
		});
	}
	let h = present(app, spec, "mt-inspect");
	state.owner.set(Some(h));
	h.set_body(&mut app.ui, |doc, body| {
		line(doc, body, "mt-file", &file.display().to_string());
		let (Ok(review), Some(entry)) = (&info, item) else {
			if let Err(error) = info {
				h.set_error(doc, Some(&error));
			}
			return;
		};
		if saved.as_ref().is_some_and(|e| e.stamp != review.stamp) {
			line(doc, body, "mt-change", &tr!("mint_library.modified"));
		}
		let form = node(doc, body, Tag::Div, "mt-form", "");
		state
			.name
			.set(Some(input(doc, form, "mt-name", &tr!("mint_library.name"), &entry.title)));
		state
			.group
			.set(Some(input(doc, form, "mt-group", &tr!("mint_library.group"), &entry.group)));
		let register = if saved.is_some() {
			tr!("mint_library.save")
		} else {
			tr!("mint_library.add")
		};
		let saved_project = if saved.is_none() {
			menu.lib.project.clone()
		} else {
			String::new()
		};
		let edit_menu = menu.clone();
		let edit_saved = saved.clone();
		let reference = saved.as_ref().and_then(|e| menu.lib.reference(e, review));
		let edit = state.clone();
		button(doc, form, "mt-add", &register, move |doc| {
			let (Some(name), Some(group)) = (edit.name.get(), edit.group.get()) else {
				return;
			};
			let mut next = edit.scope(&menu, &entry);
			next.title = doc.input_value(name).trim().to_owned();
			next.group = doc.input_value(group).trim().to_owned();
			if next.title.is_empty() {
				h.set_error(doc, Some(&tr!("mint_library.name")));
				doc.focus(name);
				return;
			}
			edit.change(doc, &menu, saved.clone(), Some(next));
		});
		if !state.project.get() && !saved_project.is_empty() {
			let slot = state.clone();
			let item = Checkbox::<()>::default()
				.label(tr!("mint_library.only", name = saved_project))
				.render(doc, body);
			doc.add_class(item.root, "mt-limit");
			doc.on_action::<CheckAction>(item.root, move |_, a| {
				let CheckAction::Changed(value) = *a;
				slot.project.set(value);
				true
			});
		}
		let actions = node(doc, body, Tag::Div, "mb-head", "");
		line(doc, actions, "mt-heading", &tr!("mint_library.actions"));
		button(doc, actions, "mt-edit", &tr!("mint_builder.edit"), {
			let menu = edit_menu;
			let stamp = review.stamp.clone();
			let state = state.clone();
			move |doc| {
				if let Some(h) = state.dialog(doc) {
					h.close(doc);
					let menu = menu.clone();
					let source = (file.clone(), stamp.clone(), edit_saved.clone());
					defer(doc, move |app| builder::open(app, menu, Some(source)));
				}
			}
		});
		if let Some(raw) = reference {
			agent::reference(doc, body, h, raw);
		}
		form_note(doc, body, review);
		for (action, cmd) in &review.actions {
			let row = node(doc, body, Tag::Div, "mt-action", "");
			line(doc, row, "mt-action-label", action);
			line(doc, row, "mt-command", cmd);
		}
		placement.options(doc, body);
		run_option(doc, body, move |value| state.allow.set(value));
	});
}

pub(super) fn run_option(doc: &mut Document, body: NodeId, set: impl Fn(bool) + 'static) {
	let permission = Checkbox::<()>::default()
		.label(tr!("mint_library.allow"))
		.checked(false)
		.render(doc, body);
	doc.add_class(permission.root, "mt-allow");
	doc.on_action::<CheckAction>(permission.root, move |_, a| {
		let CheckAction::Changed(value) = *a;
		set(value);
		true
	});
	line(doc, body, "mt-note", &tr!("mint_library.permission"));
}

pub(super) fn import(app: &mut Tern, menu: Rc<Menu>, plan: Import) {
	let selected = Rc::new(RefCell::new(BTreeSet::new()));
	let checked = selected.clone();
	let state = Rc::new(Fields::default());
	let owner = state.clone();
	let rows = plan.rows.clone();
	let spec = Dialog::new(tr!("mint_library.import"))
		.subtitle(plan.path.display().to_string())
		.primary(tr!("mint_library.add"), move |doc| {
			let Some(h) = owner.dialog(doc) else { return };
			let picks = checked.borrow().clone();
			if picks.is_empty() {
				return;
			}
			let menu = menu.clone();
			let review = plan.clone();
			let state = owner.clone();
			state.busy.set(true);
			h.set_busy(doc, true);
			defer(doc, move |app| {
				let catalog = menu.lib.catalog.clone();
				let ctx = menu.context.clone();
				work(
					app,
					&ctx,
					move || review.commit(&catalog, &picks),
					move |app, result| {
						if !h.is_open(&app.ui) {
							return;
						}
						h.set_busy(&mut app.ui, false);
						state.busy.set(false);
						match result {
							Ok(n) => {
								h.close(&mut app.ui);
								stencil_kit::toast(
									&mut app.ui,
									&tr!("mint_library.title"),
									&tr!("mint_library.imported", count = n),
								);
								open(app, menu.context.target)
							},
							Err(e) => h.set_error(&mut app.ui, Some(&e)),
						}
					},
				);
			});
		});
	let h = present(app, spec, "mt-import");
	state.owner.set(Some(h));
	h.set_primary_enabled(&mut app.ui, false);
	h.set_body(&mut app.ui, |doc, body| {
		line(doc, body, "mt-note", &tr!("mint_library.import_note"));
		for (index, entry) in rows.iter().enumerate() {
			let row = node(doc, body, Tag::Div, "mt-row", "");
			if let Some(item) = &entry.entry {
				let mut label = if let Some(name) = entry.project.as_deref() {
					format!("{} · {name}", tr!("mint_library.project"))
				} else {
					tr!("mint_library.global").into_owned()
				};
				if !item.group.is_empty() {
					label.push_str("    /    ");
					label.push_str(&item.group);
				}
				let check = Checkbox::<()>::default()
					.label(format!("{label}    /    {}", item.title))
					.render(doc, row);
				doc.add_class(check.root, "mt-pick");
				let selected = selected.clone();
				let state = state.clone();
				doc.on_action::<CheckAction>(check.root, move |doc, a| {
					let CheckAction::Changed(value) = *a;
					let mut set = selected.borrow_mut();
					if value {
						set.insert(index);
					} else {
						set.remove(&index);
					}
					h.set_primary_enabled(doc, !state.busy.get() && !set.is_empty());
					true
				});
			} else {
				doc.add_class(row, "mt-skipped");
			}
			line(doc, row, "mt-file", &entry.path);
			if !entry.issue.is_empty() {
				line(doc, row, "mt-note", &entry.issue);
			}
		}
	});
}
