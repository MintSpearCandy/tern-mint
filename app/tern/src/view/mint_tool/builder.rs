//! Native v1 authoring. The review step receives an immutable plan, never
//! a running tool or an execution grant from the previous inspector.
use std::cell::{Cell, OnceCell, RefCell};

use stencil_kit::{Dialog, DialogHandle, Segmented, SegmentedAction};
use stencil_ui::{Document, EventKind, NodeId, Tag};
use stencil_window::system::SaveDialog;
use tools::{
	Field, Spec,
	builder::{Draft, Plan},
};

use super::{
	dialogs::{button, input, line, node, present},
	*,
};

#[derive(Clone)]
struct Editor {
	h:        DialogHandle,
	data:     Rc<RefCell<Draft>>,
	menu:     Rc<Menu>,
	saved:    Option<Entry>,
	revision: Rc<Cell<u64>>,
}

pub(super) fn open(
	app: &mut Tern,
	menu: Rc<Menu>,
	source: Option<(PathBuf, String, Option<Entry>)>,
) {
	let (source, saved) = match source {
		Some((path, stamp, entry)) => (Some((path, stamp)), entry),
		None => (None, None),
	};
	let ctx = menu.context.clone();
	work(
		app,
		&ctx,
		move || Draft::load(source),
		move |app, result| {
			let draft = match result {
				Ok(d) => d,
				Err(e) => return mint_blocks::error(app, &e),
			};
			let owner = Rc::new(OnceCell::<Editor>::new());
			let tabs = owner.clone();
			let review = owner.clone();
			let title = if draft.original().is_some() {
				tr!("mint_builder.edit")
			} else {
				tr!("mint_builder.new")
			};
			let dialog = Dialog::new(title)
				.tabs(
					vec![
						("basic".into(), tr!("mint_builder.basic").into_owned()),
						("fields".into(), tr!("mint_builder.fields").into_owned()),
						("actions".into(), tr!("mint_builder.actions").into_owned()),
					],
					"basic",
					move |doc, page| {
						if let Some(e) = tabs.get() {
							e.draw(doc, page, None)
						}
					},
				)
				.primary(tr!("mint_builder.review"), move |doc| {
					if let Some(e) = review.get() {
						e.review(doc)
					}
				});
			let h = present(app, dialog, "mt-builder");
			let e = Editor {
				h,
				data: Rc::new(RefCell::new(draft)),
				menu,
				saved,
				revision: Rc::new(Cell::new(0)),
			};
			let _ = owner.set(e.clone());
			e.draw(&mut app.ui, "basic", None);
		},
	)
}

fn row(doc: &mut Document, body: NodeId, label: &str) -> NodeId {
	let r = node(doc, body, Tag::Div, "mb-row", "");
	if !label.is_empty() {
		line(doc, r, "mb-key", label);
	}
	node(doc, r, Tag::Div, "mb-values", "")
}

impl Editor {
	fn change(&self, doc: &mut Document, edit: impl FnOnce(&mut Draft)) {
		self.revision.set(self.revision.get() + 1);
		self.h.set_error(doc, None);
		edit(&mut self.data.borrow_mut());
	}

	fn field(
		&self,
		doc: &mut Document,
		parent: NodeId,
		class: &str,
		hint: &str,
		value: &str,
		edit: impl Fn(&mut Draft, String) + 'static,
	) -> NodeId {
		let id = input(doc, parent, class, hint, value);
		let e = self.clone();
		doc.on_event(id, EventKind::Input, move |doc, _| {
			let text = doc.input_value(id).to_owned();
			e.change(doc, |d| edit(d, text));
		});
		id
	}

	fn draw(&self, doc: &mut Document, page: &str, focus: Option<(usize, usize)>) {
		if !self.h.is_open(doc) {
			return;
		}
		self.h.set_error(doc, None);
		let d = self.data.borrow();
		let mut next = None;
		self.h.set_body(doc, |doc, body| match page {
			"fields" => self.fields(doc, body, &d, focus, &mut next),
			"actions" => self.actions(doc, body, &d, focus, &mut next),
			_ => self.basic(doc, body, &d),
		});
		if let Some(id) = next {
			doc.focus(id);
		}
	}

	fn basic(&self, doc: &mut Document, body: NodeId, d: &Draft) {
		let title = tr!("mint_builder.title");
		let r = row(doc, body, &title);
		self.field(doc, r, "mb-title", &title, &d.def.title, |d, v| d.def.title = v);
		if let Some(path) = d.original() {
			let r = row(doc, body, &tr!("mint_library.source"));
			line(doc, r, "mt-file mb-grow", &path.display().to_string());
			let e = self.clone();
			let mode = if d.replace {
				tr!("mint_builder.target")
			} else {
				tr!("mint_builder.replace")
			};
			button(doc, r, "mb-replace", &mode, move |doc| {
				e.change(doc, |d| d.replace = !d.replace);
				e.draw(doc, "basic", None)
			});
		}
		if d.replace {
			line(doc, body, "mt-note", &tr!("mint_builder.existing"));
		} else {
			let r = row(doc, body, &tr!("mint_builder.target"));
			let id =
				self.field(doc, r, "mb-path", &tr!("mint_builder.path"), &d.path, |d, v| d.path = v);
			self.browse(doc, r, id, None);
			line(doc, body, "mt-note", &tr!("mint_builder.hint"));
		}
		for (layout, label, current, choices) in [
			(true, tr!("mint_builder.layout"), d.def.layout.as_deref().unwrap_or("stack"), [
				("stack", tr!("mint_builder.stack")),
				("pairs", tr!("mint_builder.pairs")),
			]),
			(false, tr!("mint_builder.spacing"), d.def.density.as_deref().unwrap_or("regular"), [
				("regular", tr!("mint_builder.regular")),
				("compact", tr!("mint_builder.compact")),
			]),
		] {
			let r = row(doc, body, &label);
			let class = if layout { "mb-layout" } else { "mb-density" };
			let mut control = Segmented::<()>::default().class(format!("mode-seg mb-mode {class}"));
			for (key, text) in choices {
				control = control.option(key, text.into_owned());
			}
			let root = doc.mount_component::<Segmented<()>>(r, control.value(current));
			doc.set_attr(root, "aria-label", label.into_owned());
			let e = self.clone();
			doc.on_action::<SegmentedAction>(root, move |doc, action| {
				let SegmentedAction::Select(value) = action;
				e.change(doc, |d| {
					let setting = if layout {
						&mut d.def.layout
					} else {
						&mut d.def.density
					};
					*setting = Some(value.clone());
				});
				true
			});
		}
		line(doc, body, "mt-note", &tr!("mint_builder.layout_hint"));
		for (page, label, count) in [
			("fields", tr!("mint_builder.fields"), d.def.fields.len()),
			("actions", tr!("mint_builder.actions"), d.def.actions.len()),
		] {
			let r = row(doc, body, &label);
			let labels = if page == "fields" {
				d.def
					.fields
					.iter()
					.map(|f| f.label.as_str())
					.collect::<Vec<_>>()
			} else {
				d.def.actions.iter().map(|a| a.label.as_str()).collect()
			};
			let summary = labels
				.into_iter()
				.filter(|v| !v.is_empty())
				.collect::<Vec<_>>()
				.join(" · ");
			let summary = if summary.is_empty() {
				format!("{count} / 6")
			} else {
				format!("{count} / 6 · {summary}")
			};
			line(doc, r, "mt-note mb-grow", &summary);
		}
	}

	fn browse(&self, doc: &mut Document, r: NodeId, id: NodeId, script: Option<usize>) {
		let e = self.clone();
		button(doc, r, "mb-browse", &tr!("projects.browse"), move |doc| {
			let e = e.clone();
			defer(doc, move |app| {
				let path = e.data.borrow().target().to_owned();
				// Only use the previously inspected source as a dialog hint.
				let directory = e
					.data
					.borrow()
					.original()
					.and_then(Path::parent)
					.map(Path::to_owned);
				let ext = match script {
					Some(i) if e.data.borrow().def.actions[i].luau.is_some() => "luau",
					Some(_) => "py",
					None => "json",
				};
				let filters = vec![FileFilter {
					name:       ext.to_ascii_uppercase(),
					extensions: vec![ext.into()],
				}];
				let apply = move |app: &mut Tern, result| {
					let doc = &mut app.ui;
					if !e.h.is_open(doc) || !doc.contains(id) {
						return;
					}
					let file = match result {
						DialogResult::Save(Some(p)) => p,
						DialogResult::Open { files, .. } if files.len() == 1 => files[0].clone(),
						_ => return,
					};
					let file = dunce::simplified(&file);
					let value = if let Some(i) = script {
						let Some(p) = path
							.parent()
							.filter(|p| p.is_absolute())
							.and_then(|p| file.strip_prefix(p).ok())
						else {
							e.h.set_error(doc, Some(&tr!("mint_builder.script_hint")));
							return;
						};
						let value = p.to_string_lossy().into_owned();
						e.change(doc, |d| {
							let a = &mut d.def.actions[i];
							if ext == "luau" {
								a.luau = Some(value.clone())
							} else {
								a.python = Some(value.clone())
							}
						});
						value
					} else {
						let value = file.to_string_lossy().into_owned();
						e.change(doc, |d| d.path = value.clone());
						value
					};
					doc.set_input_value(id, &value);
					doc.focus(id);
				};
				if script.is_some() {
					app.system.open_dialog_then(
						OpenDialog { directory, filters, ..OpenDialog::default() },
						apply,
					);
				} else {
					app.system.save_dialog_then(
						SaveDialog {
							directory,
							filters,
							name: Some("tool.json".into()),
							..SaveDialog::default()
						},
						apply,
					);
				}
			})
		});
	}

	fn fields(
		&self,
		doc: &mut Document,
		body: NodeId,
		d: &Draft,
		focus: Option<(usize, usize)>,
		next: &mut Option<NodeId>,
	) {
		line(doc, body, "mt-note", &tr!("mint_builder.field_hint"));
		for (i, f) in d.def.fields.iter().enumerate() {
			let head = node(doc, body, Tag::Div, "mb-head", "");
			line(doc, head, "mb-title-row", &format!("{} {}", tr!("mint_builder.field"), i + 1));
			let e = self.clone();
			button(doc, head, "mb-remove-field", &tr!("mint_builder.remove"), move |doc| {
				e.change(doc, |d| {
					d.def.fields.remove(i);
				});
				e.draw(doc, "fields", None)
			});
			let r = row(doc, body, &tr!("mint_builder.label"));
			let id =
				self.field(doc, r, "mb-label", &tr!("mint_builder.label"), &f.label, move |d, v| {
					d.def.fields[i].label = v
				});
			if focus == Some((i, 0)) {
				*next = Some(id)
			}
			let r = row(doc, body, &tr!("mint_builder.id"));
			self.field(doc, r, "mb-id", &tr!("mint_builder.id_hint"), &f.id, move |d, v| {
				d.def.fields[i].id = v
			});
			let r = row(doc, body, &tr!("mint_builder.group"));
			self.field(doc, r, "mb-group", &tr!("mint_builder.group_hint"), &f.group, move |d, v| {
				d.def.fields[i].group = v
			});
			self.values(doc, body, (i, &f.choices), true, focus, next);
		}
		if d.def.fields.len() < 6 {
			let e = self.clone();
			button(doc, body, "mb-add-field mb-add", &tr!("mint_builder.field_add"), move |doc| {
				e.change(doc, |d| {
					d.def
						.fields
						.push(Field { choices: vec![String::new()], ..Field::default() })
				});
				let i = e.data.borrow().def.fields.len() - 1;
				e.draw(doc, "fields", Some((i, 0)));
			});
		}
	}

	fn actions(
		&self,
		doc: &mut Document,
		body: NodeId,
		d: &Draft,
		focus: Option<(usize, usize)>,
		next: &mut Option<NodeId>,
	) {
		for (i, a) in d.def.actions.iter().enumerate() {
			let head = node(doc, body, Tag::Div, "mb-head", "");
			line(doc, head, "mb-title-row", &format!("{} {}", tr!("mint_builder.action"), i + 1));
			if d.def.actions.len() > 1 {
				let e = self.clone();
				button(doc, head, "mb-remove-action", &tr!("mint_builder.remove"), move |doc| {
					e.change(doc, |d| {
						d.def.actions.remove(i);
					});
					e.draw(doc, "actions", None)
				});
			}
			let r = row(doc, body, &tr!("mint_builder.label"));
			let id =
				self.field(doc, r, "mb-action", &tr!("mint_builder.label"), &a.label, move |d, v| {
					d.def.actions[i].label = v
				});
			if focus == Some((i, 0)) {
				*next = Some(id)
			}
			let luau = a.luau.is_some();
			let mode_name = if luau {
				"luau"
			} else if a.python.is_some() {
				"python"
			} else {
				"path"
			};
			let r = row(doc, body, &tr!("mint_builder.command"));
			let e = self.clone();
			let mode = Segmented::<()>::default()
				.class("mode-seg mb-mode")
				.option("path", "PATH")
				.option("python", "Python")
				.option("luau", "Luau")
				.value(mode_name);
			let root = doc.mount_component::<Segmented<()>>(r, mode);
			doc.set_attr(root, "aria-label", tr!("mint_builder.command").into_owned());
			doc.on_action::<SegmentedAction>(root, move |doc, action| {
				let SegmentedAction::Select(value) = action;
				if value != mode_name {
					e.change(doc, |d| {
						let a = &mut d.def.actions[i];
						if luau || value == "luau" {
							// Never reinterpret a script path as an executable.
							a.luau = (value == "luau").then(String::new);
							a.python = (value == "python").then(String::new);
							a.command = (value == "path").then(String::new);
						} else {
							std::mem::swap(&mut a.command, &mut a.python);
						}
					});
					e.draw(doc, "actions", None);
				}
				true
			});
			let r = row(
				doc,
				body,
				if luau {
					"Luau"
				} else if a.python.is_some() {
					"Python"
				} else {
					"PATH"
				},
			);
			let hint = if luau {
				tr!("mint_builder.luau")
			} else if a.python.is_some() {
				tr!("mint_builder.script")
			} else {
				tr!("mint_builder.program")
			};
			let id = self.field(
				doc,
				r,
				"mb-program",
				&hint,
				a.command
					.as_deref()
					.or(a.python.as_deref())
					.or(a.luau.as_deref())
					.unwrap_or_default(),
				move |d, v| {
					let a = &mut d.def.actions[i];
					if luau {
						a.luau = Some(v)
					} else if mode_name == "python" {
						a.python = Some(v)
					} else {
						a.command = Some(v)
					}
				},
			);
			if mode_name != "path" {
				self.browse(doc, r, id, Some(i));
			}
			self.values(doc, body, (i, &a.args), false, focus, next);
		}
		if d.def.actions.len() < 6 {
			let e = self.clone();
			button(doc, body, "mb-add-action mb-add", &tr!("mint_builder.action_add"), move |doc| {
				e.change(doc, |d| d.def.actions.push(Spec::blank()));
				let i = e.data.borrow().def.actions.len() - 1;
				e.draw(doc, "actions", Some((i, 0)));
			});
		}
	}

	fn values(
		&self,
		doc: &mut Document,
		body: NodeId,
		(i, items): (usize, &[String]),
		choices: bool,
		focus: Option<(usize, usize)>,
		next: &mut Option<NodeId>,
	) {
		let page = if choices { "fields" } else { "actions" };
		let label = if choices {
			tr!("mint_builder.choice")
		} else {
			tr!("mint_builder.arg")
		};
		if !choices {
			line(doc, body, "mt-note", &tr!("mint_builder.arg_hint"));
		}
		for (n, text) in items.iter().enumerate() {
			let r = row(doc, body, &format!("{label} {}", n + 1));
			let class = if choices { "mb-choice" } else { "mb-arg" };
			let id = self.field(doc, r, class, &label, text, move |d, v| values(d, i, choices)[n] = v);
			if focus == Some((i, n + 1)) {
				*next = Some(id)
			}
			if n > 0 {
				let e = self.clone();
				button(doc, r, "mb-up", &tr!("mint_builder.up"), move |doc| {
					e.change(doc, |d| values(d, i, choices).swap(n - 1, n));
					e.draw(doc, page, Some((i, n)));
				});
			}
			if !choices || items.len() > 1 {
				let e = self.clone();
				button(doc, r, "mb-remove", &tr!("mint_builder.remove"), move |doc| {
					e.change(doc, |d| {
						values(d, i, choices).remove(n);
					});
					e.draw(doc, page, Some((i, n)));
				});
			}
		}
		if items.len() >= if choices { 12 } else { 32 } {
			return;
		}
		let r = node(doc, body, Tag::Div, "mb-insert", "");
		let (class, add) = if choices {
			("mb-add-choice", tr!("mint_builder.choice_add"))
		} else {
			("mb-add-arg", tr!("mint_builder.arg_add"))
		};
		let n = items.len();
		let e = self.clone();
		button(doc, r, class, &add, move |doc| {
			e.change(doc, |d| values(d, i, choices).push(String::new()));
			e.draw(doc, page, Some((i, n + 1)));
		});
		if !choices {
			for field in &self.data.borrow().def.fields {
				if field.id.is_empty() {
					continue;
				}
				let label = format!("$form.{}", field.id);
				let value = label.clone();
				let e = self.clone();
				button(doc, r, "mb-ref", &label, move |doc| {
					e.change(doc, |d| d.def.actions[i].args.push(value.clone()));
					e.draw(doc, page, Some((i, n + 1)));
				});
			}
		}
	}

	fn review(&self, doc: &mut Document) {
		let draft = self.data.borrow().clone();
		let revision = self.revision.get();
		let e = self.clone();
		let h = self.h;
		h.set_busy(doc, true);
		defer(doc, move |app| {
			let ctx = e.menu.context.clone();
			work(
				app,
				&ctx,
				move || draft.preview(),
				move |app, result| {
					if !h.is_open(&app.ui) {
						return;
					}
					h.set_busy(&mut app.ui, false);
					if revision != e.revision.get() {
						return;
					}
					match result {
						Err(msg) => h.set_error(&mut app.ui, Some(&msg)),
						Ok(plan) => e.confirm(app, plan),
					}
				},
			);
		});
	}

	fn confirm(&self, app: &mut Tern, plan: Plan) {
		let slot = Rc::new(Cell::new(None::<DialogHandle>));
		let owner = slot.clone();
		let plan = Rc::new(plan);
		let action = plan.clone();
		let label = if plan.replace {
			tr!("mint_builder.replace")
		} else {
			tr!("mint_builder.save")
		};
		let e = self.clone();
		let dialog = Dialog::new(tr!("mint_builder.review"))
			.danger(plan.replace)
			.primary(label, move |doc| {
				let Some(h) = owner.get() else { return };
				let plan = (*action).clone();
				let e = e.clone();
				h.set_busy(doc, true);
				defer(doc, move |app| {
					if !h.is_open(&app.ui) || !e.h.is_open(&app.ui) {
						return;
					}
					let ctx = e.menu.context.clone();
					let lib = e.menu.lib.clone();
					let binding = ctx.project.clone();
					work(
						app,
						&ctx,
						move || {
							lib.check(binding.as_ref())?;
							plan.save()?;
							Ok(plan)
						},
						move |app, result| {
							if !h.is_open(&app.ui) {
								return;
							}
							match result {
								Err(err) => {
									h.set_busy(&mut app.ui, false);
									h.set_error(&mut app.ui, Some(&err));
								},
								Ok(plan) => {
									h.close(&mut app.ui);
									e.h.close(&mut app.ui);
									let saved = if plan.replace { e.saved } else { None };
									dialogs::inspect(app, e.menu, plan.file, saved, Ok(plan.review));
								},
							}
						},
					)
				})
			});
		let h = present(app, dialog, "mt-confirm");
		slot.set(Some(h));
		h.set_body(&mut app.ui, |doc, body| {
			line(doc, body, "mb-title-row", &plan.review.title);
			line(doc, body, "mt-file", &plan.file.display().to_string());
			if plan.replace {
				line(doc, body, "mt-change", &tr!("mint_builder.existing"));
			}
			dialogs::form_note(doc, body, &plan.review);
			for ((name, command), sample) in plan.review.actions.iter().zip(&plan.sample) {
				line(doc, body, "mt-heading", name);
				line(doc, body, "mt-command", command);
				if sample != "[]" {
					line(doc, body, "mt-note", &tr!("mint_builder.sample"));
					line(doc, body, "mt-command", sample);
				}
			}
			line(doc, body, "mt-note", &tr!("mint_builder.preview_note"));
		});
	}
}

fn values(d: &mut Draft, i: usize, choices: bool) -> &mut Vec<String> {
	if choices {
		&mut d.def.fields[i].choices
	} else {
		&mut d.def.actions[i].args
	}
}
