//! Pick individual legacy definitions to copy. Selection is initially empty.
use super::*;
impl Picker {
	pub(super) fn choose_import(&self, doc: &mut Document) {
		self.import_form(doc, "");
	}

	fn import_form(&self, doc: &mut Document, path: &str) {
		self.page(doc, &tr!("projects.import"), |doc, body| {
			text(doc, body, "pj-note", &tr!("projects.import_hint"));
			let row = node(doc, body, Tag::Div, "pj-bar");
			let source = field(doc, row, "pj-import-path", &tr!("projects.source"), path);
			let h = self.h;
			button(doc, row, "pj-import-browse", &tr!("projects.browse"), move |doc| {
				edit::browse(doc, h, source, Some("json"), None)
			});
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.back(doc, bar, None);
			let ui = self.clone();
			button(doc, bar, "pj-import-preview accent", &tr!("projects.preview"), move |doc| {
				let path = PathBuf::from(doc.input_value(source).trim());
				ui.import_path(doc, path);
			});
		});
	}

	pub(super) fn import_path(&self, doc: &mut Document, path: PathBuf) {
		let (ui, book) = (self.clone(), (*self.book).clone());
		self.import_form(doc, &path.to_string_lossy());
		job(
			doc,
			self.h,
			move || legacy::review(path, &book),
			move |doc, plan| ui.show_review(doc, plan),
		);
	}

	fn show_review(&self, doc: &mut Document, plan: legacy::Review) {
		self.page(doc, &tr!("projects.import"), |doc, body| {
			text(doc, body, "pj-path", &plan.path.display().to_string());
			text(doc, body, "pj-note", &tr!("projects.import_notice"));
			let list = node(doc, body, Tag::Div, "pj-list");
			let chosen = Rc::new(RefCell::new(BTreeSet::new()));
			for (index, row) in plan.rows.iter().enumerate() {
				let line = node(doc, list, Tag::Div, "pj-row pj-import-row");
				if let Some(p) = &row.project {
					let check = Checkbox::<()>::default()
						.checked(false)
						.aria_label(p.name.clone())
						.render(doc, line);
					doc.add_class(check.root, "pj-import-check");
					let selected = chosen.clone();
					doc.on_action::<CheckAction>(check.root, move |_, a| {
						let CheckAction::Changed(yes) = *a;
						if yes {
							selected.borrow_mut().insert(index);
						} else {
							selected.borrow_mut().remove(&index);
						}
						true
					});
				} else {
					text(doc, line, "pj-key", &tr!("projects.skip"));
				}
				let info = node(doc, line, Tag::Div, "pj-info");
				text(doc, info, "pj-note", &row.source);
				if let Some(p) = &row.project {
					text(doc, info, "pj-label", &p.name);
					text(doc, info, "pj-path", &p.root.display().to_string());
					for task in &p.tasks {
						let args = serde_json::to_string(&task.args).unwrap_or_default();
						text(
							doc,
							info,
							"pj-value",
							&format!("{} · {} · {} {}", task.name, location(task), task.program, args),
						);
					}
				}
				if !row.issue.is_empty() {
					text(doc, info, "pj-note", &row.issue);
				}
			}
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let ui = self.clone();
			button(doc, bar, "pj-back", &tr!("projects.back"), move |doc| ui.choose_import(doc));
			if plan.rows.iter().any(|r| r.project.is_some()) {
				let ui = self.clone();
				button(
					doc,
					bar,
					"pj-import-confirm accent",
					&tr!("projects.import_selected"),
					move |doc| {
						let (plan, book, mut picker) = (plan.clone(), (*ui.book).clone(), ui.clone());
						let indices = chosen.borrow().iter().copied().collect::<Vec<_>>();
						job(
							doc,
							ui.h,
							move || plan.import(&book, &indices),
							move |doc, saved| {
								picker.book = Rc::new(saved);
								picker.list(doc);
							},
						);
					},
				);
			}
		});
	}
}
