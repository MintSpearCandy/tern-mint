//! A project picker in the terminal window. Nothing opens on selection:
//! a project shows its sessions and tasks first. A task requires a separate
//! review of the exact executable, directory, arguments and destination.
use std::{cell::RefCell, collections::BTreeSet, path::PathBuf, rc::Rc};

use stencil_i18n::tr;
use stencil_kit::{CheckAction, Checkbox, Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, Key, NodeId, ScrollBehavior, Tag};
use stencil_window::system::{DialogResult, FileFilter, OpenDialog, Pick};

use super::{Tern, defer};
use crate::mint_store::projects::{self, Book, Identity, Launch, Project, Task, legacy};

mod checkouts;
mod compare;
mod edit;
mod import;
mod sync;

#[derive(Clone)]
struct Picker {
	h:        DialogHandle,
	current:  Identity,
	sessions: Rc<Vec<Identity>>,
	book:     Rc<Book>,
}

/// Ordinary palette entry. Session headings can instead start on the
/// project of the session the user actually clicked.
pub(crate) fn open(app: &mut Tern) {
	start(app, None);
}

pub(super) fn for_session(app: &mut Tern, id: u64) {
	start(app, Some(id));
}

fn start(app: &mut Tern, selected: Option<u64>) {
	if !super::mint::enabled() {
		return;
	}
	let Some(current) = Identity::capture(&app.session) else {
		return;
	};
	let sessions = Rc::new(Identity::all(&app.session));
	let h = Dialog::new(tr!("projects.title"))
		.no_cancel()
		.open(&mut app.ui, app.regions.panel);
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-projects.css");
	let doc = &mut app.ui;
	doc.add_class(h.layer, "tn-projects");
	doc.attach_component_sheets(h.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	h.set_body(doc, |doc, body| {
		text(doc, body, "pj-note", &tr!("projects.loading"));
	});
	job(doc, h, Book::load, move |doc, book| {
		let picker = Picker { h, current, sessions, book: Rc::new(book) };
		if let Some(target) = picker.sessions.iter().find(|s| Some(s.id) == selected)
			&& let Some(p) = picker.book.bound(target)
		{
			picker.detail(doc, p, Some(target.clone()));
		} else {
			picker.list(doc);
		}
	});
	app.render();
}

pub(super) fn job<T: Send + 'static>(
	doc: &mut Document,
	h: DialogHandle,
	work: impl FnOnce() -> Result<T, String> + Send + 'static,
	finish: impl FnOnce(&mut Document, T) + 'static,
) {
	if !h.is_open(doc) || doc.attr(h.card, "inert").is_some() {
		return;
	}
	doc.set_attr(h.card, "inert", true);
	h.set_error(doc, None);
	h.set_busy(doc, true);
	let (tx, rx) = flume::bounded(1);
	let mut done = Some(finish);
	let wake = doc.receive(h.body, rx, move |doc, result: Result<T, String>| {
		if !h.is_open(doc) {
			return;
		}
		doc.remove_attr(h.card, "inert");
		h.set_busy(doc, false);
		match result {
			Ok(value) => {
				if let Some(f) = done.take() {
					f(doc, value);
				}
			},
			Err(message) => h.set_error(doc, Some(&message)),
		}
	});
	let fail = tx.clone();
	let fallback = wake.clone();
	if let Err(error) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(work()).is_ok() {
			wake.wake();
		}
	}) {
		let _ = fail.send(Err(error.to_string()));
		fallback.wake();
	}
}

fn node(doc: &mut Document, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let n = doc.create(tag);
	doc.add_classes(n, class);
	doc.append(parent, n);
	n
}

fn text(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let n = node(doc, parent, Tag::Div, class);
	doc.append_text(n, value);
	n
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	label: &str,
	action: impl Fn(&mut Document) + 'static,
) -> NodeId {
	let n = node(doc, parent, Tag::Button, class);
	doc.add_classes(n, "btn sm");
	doc.append_text(n, label);
	doc.on_event(n, EventKind::Click, move |doc, _| action(doc));
	n
}

fn field(doc: &mut Document, body: NodeId, class: &str, label: &str, value: &str) -> NodeId {
	let n = node(doc, body, Tag::Input, class);
	doc.add_class(n, "pj-input");
	doc.set_attr(n, "aria-label", label.to_owned());
	doc.set_attr(n, "autocomplete", "off");
	doc.set_attr(n, "spellcheck", "false");
	doc.set_input_value(n, value);
	n
}

fn location(task: &Task) -> String {
	if task.wsl() {
		format!("WSL · {}", task.args[1])
	} else {
		tr!("projects.local").into_owned()
	}
}

fn session_label(s: &Identity) -> String {
	format!("{} · #{}", s.name, s.id)
}

impl Picker {
	fn page(&self, doc: &mut Document, title: &str, body: impl FnOnce(&mut Document, NodeId)) {
		doc.remove_class(self.h.card, "pj-sync");
		self.h.set_title(doc, title);
		self.h.set_error(doc, None);
		self.h.set_body(doc, body);
		doc.scroll_to(self.h.body, 0., 0., ScrollBehavior::Instant);
	}

	fn back(&self, doc: &mut Document, bar: NodeId, p: Option<&Project>) {
		let ui = self.clone();
		let project = p.cloned();
		button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
			if let Some(p) = &project {
				ui.detail(doc, p, None)
			} else {
				ui.list(doc)
			}
		});
	}

	fn list(&self, doc: &mut Document) {
		self.page(doc, &tr!("projects.title"), |doc, body| {
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let search = field(doc, bar, "pj-search", &tr!("projects.search"), "");
			doc.set_attr(search, "placeholder", tr!("projects.search").into_owned());
			let ui = self.clone();
			button(doc, bar, "pj-add accent", &tr!("projects.add"), move |doc| {
				ui.project_form(doc, None)
			});
			let ui = self.clone();
			button(doc, bar, "pj-import", &tr!("projects.import"), move |doc| ui.choose_import(doc));
			let list = node(doc, body, Tag::Div, "pj-list");
			let mut fields = vec![];
			for p in &self.book.projects {
				let row = node(doc, list, Tag::Button, "pj-project");
				let folder = stencil_kit::decorative_icon(doc, tern_icons::Icon::FolderGo, row);
				doc.add_class(folder, "pj-folder");
				let info = node(doc, row, Tag::Div, "pj-info");
				text(doc, info, "pj-label", &p.name);
				let active = self
					.book
					.bound(&self.current)
					.filter(|c| self.book.owner(c) == p);
				text(doc, info, "pj-path", &active.unwrap_or(p).root.display().to_string());
				let count = self.book.copies(p).count();
				let summary = if count > 1 {
					if let Some(c) = active {
						tr!("checkout.current", name = self.copy_name(c))
					} else {
						tr!("checkout.count", n = count)
					}
				} else if active.is_some() {
					tr!("projects.current").into_owned()
				} else {
					tr!("projects.count", n = p.tasks.len())
				};
				text(doc, row, "pj-count", &summary);
				let mut key = format!("{} {}", p.name, p.root.display());
				for copy in self.book.copies(p) {
					key.push_str(&format!(" {} {}", copy.name, copy.root.display()));
					for t in &copy.tasks {
						key.push(' ');
						key.push_str(&t.name);
					}
				}
				fields.push((row, key.to_lowercase()));
				let (ui, p) = (self.clone(), p.clone());
				doc.on_event(row, EventKind::Click, move |doc, _| ui.detail(doc, &p, None));
			}
			if fields.is_empty() {
				text(doc, list, "pj-note", &tr!("projects.empty"));
				return;
			}
			let empty = text(doc, list, "pj-note pj-hidden", &tr!("projects.no_match"));
			let rows = fields.clone();
			doc.on_event(search, EventKind::Input, move |doc, _| {
				let query = doc.input_value(search).trim().to_lowercase();
				let mut seen = false;
				for (row, key) in &fields {
					let show = key.contains(&query);
					doc.toggle_class(*row, "pj-hidden", !show);
					seen |= show;
				}
				doc.toggle_class(empty, "pj-hidden", seen);
			});
			doc.on_event(search, EventKind::KeyDown, move |doc, ev| {
				if ev.key == Some(Key::Enter) && ev.mods == Default::default() {
					ev.prevent();
					ev.stop();
					let q = doc.input_value(search).trim().to_lowercase();
					if let Some((id, _)) = rows.iter().find(|(_, key)| key.contains(&q)) {
						doc.click(*id);
					}
				}
			});
		});
	}

	fn targets(&self, p: &Project) -> Vec<Identity> {
		self
			.sessions
			.iter()
			.filter(|s| {
				self
					.book
					.bound(s)
					.is_some_and(|c| self.book.owner(c) == self.book.owner(p))
			})
			.cloned()
			.collect()
	}

	fn detail(&self, doc: &mut Document, p: &Project, selected: Option<Identity>) {
		let base = self.book.owner(p);
		let targets = self.targets(p);
		let chosen = selected
			.or_else(|| {
				(p != base)
					.then(|| {
						targets
							.iter()
							.find(|s| self.book.bound(s) == Some(p))
							.cloned()
					})
					.flatten()
			})
			.or_else(|| {
				targets
					.iter()
					.find(|target| target.id == self.current.id)
					.cloned()
			})
			.or_else(|| targets.first().cloned());
		let p = chosen
			.as_ref()
			.and_then(|s| self.book.bound(s))
			.unwrap_or(p);
		self.page(doc, &base.name, |doc, body| {
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.back(doc, bar, None);
			let (ui, item) = (self.clone(), base.clone());
			button(doc, bar, "pj-edit", &tr!("projects.edit"), move |doc| {
				ui.project_form(doc, Some(&item))
			});
			let (ui, project, session) = (self.clone(), base.clone(), chosen.clone());
			button(doc, bar, "pj-copies", &tr!("checkout.title"), move |doc| {
				ui.copies(doc, &project, session.clone())
			});
			let (ui, item) = (self.clone(), p.clone());
			button(doc, bar, "pj-new-task", &tr!("projects.add_task"), move |doc| {
				ui.task_form(doc, &item, None)
			});
			if self.book.copies(base).count() > 1 {
				text(doc, body, "pj-label pj-selected-copy", &self.copy_name(p));
			}
			text(doc, body, "pj-path", &p.root.display().to_string());
			if let Some(source) = &p.source {
				text(
					doc,
					body,
					"pj-note",
					&tr!("projects.from", path = source.to_string_lossy().as_ref()),
				);
			}
			let sessions = node(doc, body, Tag::Div, "pj-bar");
			let (ui, item) = (self.clone(), p.clone());
			let action = if targets.is_empty() {
				tr!("projects.open")
			} else {
				tr!("projects.new_session")
			};
			let create = button(doc, sessions, "pj-open", &action, move |doc| {
				ui.execute(doc, &item, None, None)
			});
			doc.toggle_class(create, "accent", targets.is_empty());
			for target in targets {
				let (ui, item) = (self.clone(), p.clone());
				let mut label = session_label(&target);
				if self.book.copies(base).count() > 1
					&& let Some(c) = self.book.bound(&target)
				{
					label.push_str(&format!(" · {}", self.copy_name(c)));
				}
				let active = chosen.as_ref() == Some(&target);
				let b = button(doc, sessions, "pj-target", &label, move |doc| {
					ui.detail(doc, &item, Some(target.clone()))
				});
				doc.set_attr(b, "aria-pressed", active.to_string());
				doc.toggle_class(b, "on", active);
			}
			if let Some(target) = &chosen {
				let (ui, item, target) = (self.clone(), p.clone(), target.clone());
				button(doc, sessions, "pj-switch accent", &tr!("projects.switch"), move |doc| {
					ui.execute(doc, &item, Some(target.clone()), None)
				});
			}
			if chosen.as_ref() == Some(&self.current) && !self.current.locked {
				let actions = node(doc, body, Tag::Div, "pj-bar pj-links");
				self.package_button(doc, actions, p);
				if self.book.registered(p) {
					let (me, copy) = (self.clone(), p.clone());
					button(doc, actions, "pj-tab", &tr!("checkout.tab"), move |doc| {
						me.open_tab(doc, &copy)
					});
				}
				for (class, label) in [
					("pj-connections", tr!("core.commands.mint_connections")),
					("pj-tools", tr!("mint_library.title")),
					("pj-snippets", tr!("snips.title")),
					("pj-services", tr!("core.commands.mint_services")),
				] {
					let me = self.clone();
					let project = p.clone();
					button(doc, actions, class, &label, move |doc| {
						let me = me.clone();
						let root = project.root.clone();
						let project_root = project.clone();
						let book = (*me.book).clone();
						job(
							doc,
							me.h,
							move || {
								book.verify()?;
								book.verify_root(&project_root)
							},
							move |doc, ()| {
								defer(doc, move |app| {
									if !me.h.is_open(&app.ui) {
										return;
									}
									if Identity::capture(&app.session).as_ref() != Some(&me.current) {
										me.h.set_error(&mut app.ui, Some(&projects::stale()));
										return;
									}
									me.h.close(&mut app.ui);
									match class {
										"pj-connections" => super::mint::open(app),
										"pj-tools" => super::mint_tool::open(
											app,
											super::mint_blocks::Target::capture(app),
										),
										"pj-snippets" => super::mint_snippets::open_project(app, &root),
										_ => super::mint_services::open(app),
									}
								})
							},
						)
					});
				}
			}
			let tasks = node(doc, body, Tag::Div, "pj-bar pj-vector");
			text(doc, tasks, "pj-label", &tr!("mint_env.local"));
			if chosen.as_ref() == Some(&self.current)
				&& !self.current.locked
				&& self.book.bound(&self.current) == Some(p)
			{
				let ui = self.clone();
				button(doc, tasks, "pj-environments", &tr!("mint_env.title"), move |doc| {
					ui.build_environments(doc)
				});
			}
			let list = node(doc, body, Tag::Div, "pj-list");
			if p.tasks.is_empty() {
				text(doc, list, "pj-note", &tr!("projects.no_tasks"));
				return;
			}
			for task in &p.tasks {
				let row = node(doc, list, Tag::Div, "pj-row");
				let info = node(doc, row, Tag::Div, "pj-info");
				text(doc, info, "pj-label", &task.name);
				text(doc, info, "pj-path", &format!("{} · {}", location(task), task.program));
				let (ui, item, t, target) = (self.clone(), p.clone(), task.clone(), chosen.clone());
				button(doc, row, "pj-preview", &tr!("projects.preview"), move |doc| {
					ui.preview(doc, &item, &t, target.clone())
				});
				let (ui, item, t) = (self.clone(), p.clone(), task.clone());
				button(doc, row, "pj-task-edit ghost", &tr!("projects.edit"), move |doc| {
					ui.task_form(doc, &item, Some(&t))
				});
			}
		});
	}

	fn preview(&self, doc: &mut Document, p: &Project, task: &Task, target: Option<Identity>) {
		let (ui, item, t) = (self.clone(), p.clone(), task.clone());
		let (book, local, draft) = ((*self.book).clone(), p.clone(), task.clone());
		job(
			doc,
			self.h,
			move || {
				book.verify()?;
				book.verify_root(&local)?;
				Launch::prepare(&local.root, &draft)
			},
			move |doc, plan| {
				ui.page(doc, &tr!("projects.confirm", name = t.name.as_str()), |doc, body| {
					let destination = target.as_ref().map_or_else(
						|| tr!("projects.new_target", name = item.name.as_str()),
						session_label,
					);
					let source = item
						.source
						.as_ref()
						.map_or_else(|| tr!("projects.native").into_owned(), |s| s.display().to_string());
					for (label, value) in [
						(tr!("projects.project"), ui.book.owner(&item).name.clone()),
						(tr!("checkout.label"), ui.copy_name(&item)),
						(tr!("projects.source"), source),
						(tr!("projects.session"), destination),
						(tr!("projects.cwd"), plan.root.display().to_string()),
						(tr!("projects.location"), location(&t)),
						(tr!("projects.program"), plan.exe.display().to_string()),
						(tr!("projects.args"), serde_json::to_string(&plan.args).unwrap_or_default()),
					] {
						let row = node(doc, body, Tag::Div, "pj-pair");
						text(doc, row, "pj-key", &label);
						text(doc, row, "pj-value", &value);
					}
					text(doc, body, "pj-note", &tr!("projects.warning"));
					let bar = node(doc, body, Tag::Div, "pj-bar");
					let (back, p, dest) = (ui.clone(), item.clone(), target.clone());
					button(doc, bar, "pj-back", &tr!("projects.back"), move |doc| {
						back.detail(doc, &p, dest.clone())
					});
					let go = ui.clone();
					button(doc, bar, "pj-run accent", &tr!("projects.run"), move |doc| {
						go.execute(doc, &item, target.clone(), Some((t.clone(), plan.clone())))
					});
				});
			},
		);
	}

	fn execute(
		&self,
		doc: &mut Document,
		p: &Project,
		target: Option<Identity>,
		run: Option<(Task, Launch)>,
	) {
		let (ui, p) = (self.clone(), p.clone());
		defer(doc, move |app| {
			let h = ui.h;
			if !h.is_open(&app.ui) {
				return;
			}
			let current = ui.current;
			if !app.session.project_ready() {
				h.set_error(&mut app.ui, Some(&tr!("projects.unavailable")));
				return;
			}
			if Identity::capture(&app.session).as_ref() != Some(&current) {
				h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			if let Some(target) = &target
				&& (!target.matches(&app.session) || ui.book.bound(target) != Some(&p))
			{
				h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			if run.is_some() && target.as_ref().is_some_and(|s| s.locked) {
				h.set_error(&mut app.ui, Some(&tr!("projects.locked")));
				return;
			}
			let new = target.is_none();
			let dest = target.unwrap_or_else(|| {
				let base = ui.book.owner(&p);
				let name = if base == &p {
					p.name.clone()
				} else {
					format!("{} · {}", base.name, p.name)
				};
				app.session.project_identity(name)
			});
			let (book, to, root) = ((*ui.book).clone(), dest.clone(), p.root.clone());
			job(
				&mut app.ui,
				h,
				move || {
					book.verify()?;
					book.verify_root(&p)?;
					let launch = if let Some((task, plan)) = run {
						if !p.tasks.contains(&task) || Launch::prepare(&p.root, &task)? != plan {
							return Err(projects::stale());
						}
						Some((task.name, plan.encode()?, crate::session::mint_keep::Purpose::Task))
					} else {
						None
					};
					if new {
						book.bind(&p, &to)?;
					}
					Ok(launch)
				},
				move |doc, launch| {
					defer(doc, move |app| {
						if !h.is_open(&app.ui) {
							return;
						}
						if Identity::capture(&app.session).as_ref() != Some(&current)
							|| !app.session.project_open(&dest, new, root, launch)
						{
							h.set_error(&mut app.ui, Some(&projects::stale()));
						} else {
							h.close(&mut app.ui);
						}
						app.render();
					});
				},
			);
		});
	}
}
