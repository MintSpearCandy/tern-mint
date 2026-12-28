//! Review portable terminal choices in the same sheet as team defaults.
use std::{cell::Cell, path::PathBuf, rc::Rc};

use stencil_i18n::tr;
use stencil_kit::{CheckAction, Checkbox, Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId};
use stencil_window::system::{DialogResult, FileFilter, OpenDialog, SaveDialog};

use super::{
	kit::{self, Prefs},
	mint_settings::{background, button, caption, part, text_input},
	with_model,
};
use crate::{
	settings::{
		self,
		team::{
			Field, Snapshot,
			transfer::{self, Choice, Choices, FIELDS, Patch},
		},
	},
	view::{Tern, defer},
};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
	Export,
	Import,
	Undo,
}

pub(super) fn buttons(doc: &mut Document, prefs: Prefs, sec: NodeId, undo: bool) {
	let ctl =
		kit::actions(doc, prefs, sec, &tr!("mint_prefs.title"), &tr!("mint_prefs.description"));
	let buttons = part(doc, ctl, "pf-btns");
	for (mode, class, label) in [
		(Mode::Export, "tn-mint-pref-export", tr!("mint_prefs.export")),
		(Mode::Import, "tn-mint-pref-import", tr!("mint_prefs.import")),
		(Mode::Undo, "tn-mint-pref-undo", tr!("mint_prefs.undo")),
	] {
		if mode != Mode::Undo || undo {
			button(doc, buttons, class, &label, move |doc| open(doc, prefs, mode));
		}
	}
}

#[derive(Clone)]
struct Editor {
	prefs:    Prefs,
	dialog:   DialogHandle,
	mode:     Mode,
	current:  Choices,
	team:     Snapshot,
	patch:    Rc<Cell<Patch>>,
	selected: Rc<Cell<[bool; 2]>>,
	path:     Rc<Cell<Option<NodeId>>>,
	busy:     Rc<Cell<bool>>,
}

fn open(doc: &mut Document, prefs: Prefs, mode: Mode) {
	let (current, Some(team), undo) = with_model(doc, prefs, |m| {
		(Choices::capture(&m.settings), m.settings.mint_defaults, m.undo_import)
	}) else {
		return;
	};
	let patch = match mode {
		Mode::Undo => {
			let Some(undo) = undo else { return };
			undo
		},
		_ => Patch { before: current, after: current },
	};
	let (title, action) = match mode {
		Mode::Export => (tr!("mint_prefs.export"), tr!("mint_prefs.write")),
		Mode::Import => (tr!("mint_prefs.import"), tr!("mint_prefs.apply")),
		Mode::Undo => (tr!("mint_prefs.undo"), tr!("mint_prefs.restore")),
	};
	let slot = Rc::new(std::cell::OnceCell::<Editor>::new());
	let submit = slot.clone();
	let busy = Rc::new(Cell::new(false));
	let locked = busy.clone();
	let dialog = Dialog::new(title)
		.cancel(tr!("stage.ask.cancel"))
		.on_escape(move |_| locked.get())
		.primary(action, move |doc| {
			if let Some(editor) = submit.get() {
				editor.confirm(doc)
			}
		})
		.open(doc, prefs.root());
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/mint-import.css");
	doc.add_class(dialog.layer, "tn-mint-import-dialog");
	doc.add_class(dialog.layer, "tn-mint-pref-dialog");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	if let Some(primary) = dialog.primary {
		doc.add_class(primary, "tn-mint-pref-confirm");
	}
	let editor = slot.get_or_init(|| Editor {
		prefs,
		dialog,
		mode,
		current,
		team,
		patch: Rc::new(Cell::new(patch)),
		selected: Rc::default(),
		path: Rc::default(),
		busy,
	});
	editor.draw(doc, None);
}

fn describe(field: Field, value: Choice, team: Snapshot) -> String {
	let (source, n) = match value {
		Choice::Personal(n) => (tr!("mint_prefs.personal").into_owned(), n),
		Choice::Builtin => (tr!("mint_prefs.pinned").into_owned(), field.builtin()),
		Choice::Follow => {
			let source = match team.revision() {
				Some(v) if team.invalid => tr!("mint_defaults.previous", revision = v),
				Some(v) => tr!("mint_prefs.revision", revision = v),
				None => tr!("mint_prefs.fallback").into_owned(),
			};
			(source, field.team(team).unwrap_or_else(|| field.builtin()))
		},
	};
	format!("{source} · {n}")
}

impl Editor {
	fn active(&self, doc: &Document) -> bool {
		self.dialog.is_open(doc) && self.prefs.is_open(doc)
	}

	fn draw(&self, doc: &mut Document, source: Option<PathBuf>) {
		self.selected.set([false; 2]);
		self.path.set(None);
		self.dialog.set_error(doc, None);
		self.dialog.set_primary_enabled(doc, false);
		self.dialog.set_body(doc, |doc, body| {
			if self.mode != Mode::Undo {
				let bar = part(doc, body, "tn-mint-import-source");
				if let Some(source) = source.as_ref() {
					caption(doc, bar, "tn-mint-import-file", &source.to_string_lossy());
					let editor = self.clone();
					button(doc, bar, "tn-mint-pref-change", &tr!("mint_import.change"), move |doc| {
						editor.draw(doc, None)
					});
				} else {
					let hint = tr!("mint_prefs.path");
					let input = text_input(doc, bar, "tn-mint-import-path", &hint, "");
					doc.add_class(input, "tn-mint-pref-path");
					doc.set_attr(input, "placeholder", hint.into_owned());
					self.path.set(Some(input));
					let editor = self.clone();
					button(doc, bar, "tn-mint-pref-browse", &tr!("mint_settings.browse"), move |doc| {
						editor.browse(doc, input)
					});
					doc.focus(input);
					if self.mode == Mode::Import {
						let editor = self.clone();
						button(
							doc,
							bar,
							"tn-mint-pref-preview",
							&tr!("mint_import.preview"),
							move |doc| editor.preview(doc, input),
						);
						let editor = self.clone();
						doc.on_event(input, EventKind::KeyDown, move |doc, ev| {
							if ev.key == Some(stencil_ui::Key::Enter) && ev.mods == Default::default() {
								ev.prevent();
								ev.stop();
								editor.preview(doc, input)
							}
						});
						caption(doc, body, "tn-mint-import-note", &tr!("mint_prefs.import_hint"));
						return;
					}
				}
			}
			let hint = match self.mode {
				Mode::Export => tr!("mint_prefs.export_hint"),
				Mode::Import => tr!("mint_prefs.choose"),
				Mode::Undo => tr!("mint_prefs.undo_hint"),
			};
			caption(doc, body, "tn-mint-import-note", &hint);
			let list = part(doc, body, "tn-mint-import-list");
			for (i, field) in FIELDS.into_iter().enumerate() {
				let Some(after) = self.patch.get().after.0[i] else {
					continue;
				};
				let Some(current) = self.current.0[i] else {
					continue;
				};
				let row = part(doc, list, "tn-mint-import-row");
				let (title, class) = match field {
					Field::Font => (tr!("mint_prefs.font"), "tn-mint-pref-font"),
					Field::Lines => (tr!("mint_prefs.lines"), "tn-mint-pref-lines"),
				};
				let old = describe(field, current, self.team);
				let conflict = self.mode == Mode::Undo && self.patch.get().before.0[i] != Some(current);
				let same = self.mode != Mode::Export && current == after;
				let detail = if conflict || same || self.mode == Mode::Export {
					old
				} else {
					format!("{old}  →  {}", describe(field, after, self.team))
				};
				if !same && !conflict {
					let check = Checkbox::<()>::default()
						.aria_label(format!("{title} · {detail}"))
						.render(doc, row);
					doc.add_class(check.root, class);
					doc.add_class(check.root, "tn-mint-import-check");
					let editor = self.clone();
					doc.on_action::<CheckAction>(check.root, move |doc, act| {
						let CheckAction::Changed(on) = *act;
						let mut selected = editor.selected.get();
						selected[i] = on;
						editor.selected.set(selected);
						editor
							.dialog
							.set_primary_enabled(doc, selected.contains(&true) && !editor.busy.get());
						true
					});
				}
				let info = part(doc, row, "tn-mint-import-info");
				caption(doc, info, "tn-mint-import-name", &title);
				caption(doc, info, "tn-mint-import-detail", &detail);
				if same || conflict {
					let note = if conflict {
						tr!("mint_prefs.conflict")
					} else {
						tr!("mint_prefs.same")
					};
					caption(doc, info, "tn-mint-import-message", &note);
				}
			}
			if self.mode != Mode::Export && self.patch.get().after.0[1].is_some() {
				caption(doc, body, "tn-mint-import-note", &tr!("mint_prefs.history"));
			}
		});
		// Store the reviewed path independently of the editable filename.
		doc.set_state(self.dialog.body, source);
	}

	fn browse(&self, doc: &mut Document, input: NodeId) {
		let editor = self.clone();
		let export = self.mode == Mode::Export;
		defer(doc, move |app| {
			let select = move |app: &mut Tern, result| {
				if !editor.active(&app.ui) || !app.ui.contains(input) {
					return;
				}
				let path = match result {
					DialogResult::Save(Some(p)) => p,
					DialogResult::Open { files, .. } if files.len() == 1 => files[0].clone(),
					_ => return,
				};
				app.ui.set_input_value(input, &path.to_string_lossy());
				if !export {
					editor.preview(&mut app.ui, input)
				}
			};
			let filters =
				vec![FileFilter { name: "JSON".into(), extensions: vec!["json".into()] }];
			if export {
				app.system.save_dialog_then(
					SaveDialog {
						name: Some("terminal-preferences.json".into()),
						filters,
						..Default::default()
					},
					select,
				);
			} else {
				app.system
					.open_dialog_then(OpenDialog { filters, ..Default::default() }, select);
			}
		});
	}

	fn preview(&self, doc: &mut Document, input: NodeId) {
		let path = PathBuf::from(doc.input_value(input).trim());
		let editor = self.clone();
		background(
			doc,
			self.dialog.body,
			move || Choices::read(&path).map(|choices| (path, choices)),
			move |doc, result| {
				if !editor.active(doc) || !doc.contains(input) {
					return;
				}
				match result {
					Ok((path, choices)) => {
						editor
							.patch
							.set(Patch { before: editor.current, after: choices });
						editor.draw(doc, Some(path));
					},
					Err(error) => editor.dialog.set_error(doc, Some(&error)),
				}
			},
		);
	}

	fn confirm(&self, doc: &mut Document) {
		let selected = self.selected.get();
		if !self.active(doc) || !selected.contains(&true) || self.busy.replace(true) {
			return;
		}
		self.dialog.set_primary_enabled(doc, false);
		let editor = self.clone();
		let plan = self.patch.get();
		let patch = plan.selected(selected);
		let source = doc
			.state::<Option<PathBuf>>(self.dialog.body)
			.cloned()
			.flatten();
		let destination = self
			.path
			.get()
			.map(|node| PathBuf::from(doc.input_value(node).trim()));
		let revision = settings::saves();
		let current = with_model(doc, self.prefs, |m| m.settings.clone());
		let export = self.mode == Mode::Export;
		let import = self.mode == Mode::Import;
		background(
			doc,
			self.dialog.body,
			move || {
				if export {
					return patch
						.after
						.export(&destination.ok_or_else(transfer::stale)?);
				}
				if import && Choices::read(&source.ok_or_else(transfer::stale)?)? != plan.after {
					return Err(transfer::stale());
				}
				transfer::verify(&current)
			},
			move |doc, result| {
				let editor = editor.clone();
				defer(doc, move |app| {
					if !editor.active(&app.ui) {
						return;
					}
					let apply = || {
						result?;
						if !export {
							if settings::saves() != revision
								|| super::remote::host(app).is_some()
								|| app.session.settings.mint_defaults != Some(editor.team)
							{
								return Err(transfer::stale());
							}
							let mut next = app.session.settings.clone();
							patch.apply(&mut next)?;
							app.session.apply_settings(next);
							let undo = if import {
								Some(patch.reverse())
							} else {
								let remaining = plan.selected(std::array::from_fn(|i| {
									!selected[i] && editor.current.0[i] == plan.before.0[i]
								}));
								(remaining.after != Choices::default()).then_some(remaining)
							};
							with_model(&app.ui, editor.prefs, |m| m.undo_import = undo);
						}
						Ok::<(), String>(())
					};
					editor.busy.set(false);
					if let Err(error) = apply() {
						editor.dialog.set_error(&mut app.ui, Some(&error));
						editor.dialog.set_primary_enabled(&mut app.ui, true);
						return;
					}
					editor.dialog.close(&mut app.ui);
					let message = match editor.mode {
						Mode::Export => tr!("mint_prefs.exported"),
						Mode::Import => tr!("mint_prefs.applied"),
						Mode::Undo => tr!("mint_prefs.restored"),
					};
					super::refresh(app);
					stencil_kit::toast(&mut app.ui, &message, "");
					app.render();
				});
			},
		);
	}
}
