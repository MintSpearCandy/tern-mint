//! Edits create catalog entries only. The user must separately open a
//! project or confirm a task from the saved project view.
use super::*;

pub(super) fn browse(
	doc: &mut Document,
	h: DialogHandle,
	input: NodeId,
	extension: Option<&'static str>,
	name: Option<NodeId>,
) {
	defer(doc, move |app| {
		let mut choice = OpenDialog::default();
		if let Some(ext) = extension {
			choice.filters =
				vec![FileFilter { name: ext.to_ascii_uppercase(), extensions: vec![ext.into()] }];
		} else {
			choice.pick = Pick::Directories;
		}
		app.system
			.open_dialog_then(choice, move |app: &mut Tern, result| {
				if let DialogResult::Open { files, .. } = result
					&& let Some(path) = files.first()
					&& h.is_open(&app.ui)
					&& app.ui.contains(input)
				{
					let path = dunce::simplified(path);
					app.ui.set_input_value(input, &path.to_string_lossy());
					if let Some(n) = name
						&& app.ui.contains(n)
						&& app.ui.input_value(n).trim().is_empty()
						&& let Some(base) = path.file_name()
					{
						app.ui.set_input_value(n, &base.to_string_lossy());
					}
					app.render();
				}
			});
	});
}

pub(super) fn labeled(
	doc: &mut Document,
	body: NodeId,
	class: &str,
	label: &str,
	value: &str,
) -> NodeId {
	let row = node(doc, body, Tag::Div, "pj-control");
	text(doc, row, "pj-key", label);
	field(doc, row, class, label, value)
}

impl Picker {
	fn save(&self, doc: &mut Document, p: Project, remove: bool) {
		let (mut ui, book, id) = (self.clone(), (*self.book).clone(), p.id.clone());
		job(
			doc,
			self.h,
			move || book.change(p, remove),
			move |doc, book| {
				ui.book = Rc::new(book);
				if let Some(saved) = ui
					.book
					.projects
					.iter()
					.flat_map(|base| ui.book.copies(base))
					.find(|p| p.id == id)
				{
					ui.detail(doc, saved, None);
				} else {
					ui.list(doc);
				}
			},
		);
	}

	pub(super) fn project_form(&self, doc: &mut Document, old: Option<&Project>) {
		let draft = old
			.cloned()
			.unwrap_or_else(|| Project::create(PathBuf::new()));
		let title = if old.is_some() {
			tr!("projects.edit_project")
		} else {
			tr!("projects.add")
		};
		self.page(doc, &title, |doc, body| {
			let name = labeled(doc, body, "pj-name", &tr!("projects.name"), &draft.name);
			text(doc, body, "pj-key", &tr!("projects.cwd"));
			let row = node(doc, body, Tag::Div, "pj-bar");
			let path = field(doc, row, "pj-root", &tr!("projects.cwd"), &draft.root.to_string_lossy());
			let h = self.h;
			button(doc, row, "pj-browse", &tr!("projects.browse"), move |doc| {
				browse(doc, h, path, None, Some(name))
			});
			let count = old.map_or(0, |p| self.targets(p).len());
			if let Some(p) = old
				&& self.book.registered(p)
			{
				doc.set_attr(path, "readonly", true);
				doc.set_attr(row, "inert", true);
				text(doc, body, "pj-note", &tr!("checkout.root_fixed"));
			} else if count > 0 {
				text(doc, body, "pj-note", &tr!("projects.detach", n = count));
			}
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.back(doc, bar, old);
			if let Some(p) = old {
				let (ui, item) = (self.clone(), p.clone());
				button(doc, bar, "pj-remove ghost", &tr!("projects.remove"), move |doc| {
					ui.remove(doc, &item, None)
				});
			}
			let ui = self.clone();
			button(doc, bar, "pj-save accent", &tr!("projects.save"), move |doc| {
				let mut edited = draft.clone();
				edited.name = doc.input_value(name).trim().to_owned();
				edited.root = PathBuf::from(doc.input_value(path).trim())
					.components()
					.collect();
				ui.save(doc, edited, false);
			});
		});
	}

	pub(super) fn task_form(&self, doc: &mut Document, p: &Project, old: Option<&Task>) {
		let title = if old.is_some() {
			tr!("projects.edit_task")
		} else {
			tr!("projects.add_task")
		};
		let wsl = old.filter(|t| t.wsl());
		let exe = old.map_or("", |t| if t.wsl() { &t.args[3] } else { &t.program });
		let args = old.map_or(&[][..], |t| if t.wsl() { &t.args[4..] } else { &t.args[..] });
		let distro = wsl.map_or("", |t| t.args[1].as_str());
		self.page(doc, &title, |doc, body| {
			text(doc, body, "pj-note", &format!("{} · {}", p.name, p.root.display()));
			let name = labeled(
				doc,
				body,
				"pj-task-name",
				&tr!("projects.task_name"),
				old.map_or("", |t| t.name.as_str()),
			);
			let distribution = labeled(doc, body, "pj-distro", &tr!("projects.distro"), distro);
			doc.set_attr(distribution, "placeholder", tr!("projects.distro_hint").into_owned());
			text(doc, body, "pj-key", &tr!("projects.program"));
			let row = node(doc, body, Tag::Div, "pj-bar");
			let program = field(doc, row, "pj-program", &tr!("projects.program"), exe);
			doc.set_attr(program, "placeholder", tr!("projects.exe_hint").into_owned());
			let h = self.h;
			let picker = button(doc, row, "pj-exe-browse", &tr!("projects.browse"), move |doc| {
				browse(doc, h, program, Some("exe"), None)
			});
			doc.toggle_class(picker, "pj-hidden", !distro.is_empty());
			doc.on_event(distribution, EventKind::Input, move |doc, _| {
				let linux = !doc.input_value(distribution).trim().is_empty();
				doc.toggle_class(picker, "pj-hidden", linux);
			});
			let argv = labeled(
				doc,
				body,
				"pj-args",
				&tr!("projects.args"),
				&serde_json::to_string(&args).unwrap_or_default(),
			);
			text(doc, body, "pj-note", &tr!("projects.args_hint"));
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.back(doc, bar, Some(p));
			if let Some(t) = old {
				let (ui, item, task) = (self.clone(), p.clone(), t.clone());
				button(doc, bar, "pj-task-remove ghost", &tr!("projects.remove"), move |doc| {
					ui.remove(doc, &item, Some(&task))
				});
			}
			let (ui, item, original) = (self.clone(), p.clone(), old.cloned());
			button(doc, bar, "pj-task-save accent", &tr!("projects.save"), move |doc| {
				let mut edited = item.clone();
				let Ok(mut args) = serde_json::from_str::<Vec<String>>(doc.input_value(argv)) else {
					h.set_error(doc, Some(&tr!("projects.bad_args")));
					return;
				};
				let mut program = doc.input_value(program).trim().to_owned();
				let distro = doc.input_value(distribution).trim();
				if !distro.is_empty() {
					args.splice(0..0, [
						"-d".to_owned(),
						distro.to_owned(),
						"--exec".to_owned(),
						program,
					]);
					program = original
						.as_ref()
						.filter(|t| t.wsl())
						.map_or_else(|| "wsl.exe".to_owned(), |t| t.program.clone());
				}
				let task = Task { name: doc.input_value(name).trim().to_owned(), program, args };
				if let Some(index) = edited
					.tasks
					.iter()
					.position(|t| Some(t) == original.as_ref())
				{
					edited.tasks[index] = task;
				} else {
					edited.tasks.push(task);
				}
				ui.save(doc, edited, false);
			});
		});
	}

	fn remove(&self, doc: &mut Document, p: &Project, task: Option<&Task>) {
		let label = task.map_or(p.name.as_str(), |t| t.name.as_str());
		self.page(doc, &tr!("projects.delete", name = label), |doc, body| {
			text(doc, body, "pj-path", &p.root.display().to_string());
			let only_task = task.is_some();
			let warning = if only_task {
				tr!("projects.task_remove").into_owned()
			} else {
				tr!("projects.project_remove", sessions = self.targets(p).len(), tasks = p.tasks.len())
			};
			text(doc, body, "pj-note", &warning);
			if !only_task && self.book.copies(p).count() > 1 {
				text(
					doc,
					body,
					"pj-note",
					&tr!("checkout.cascade", n = self.book.copies(p).count() - 1),
				);
			}
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.back(doc, bar, Some(p));
			let (ui, mut item) = (self.clone(), p.clone());
			item.tasks.retain(|t| Some(t) != task);
			button(doc, bar, "pj-delete danger", &tr!("projects.remove"), move |doc| {
				ui.save(doc, item.clone(), !only_task)
			});
		});
	}
}
