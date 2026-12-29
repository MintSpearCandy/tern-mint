//! The standalone manager and the package picker share one editor.
//! Management has no package and therefore no path to the Run action.
use super::*;

impl Picker {
	pub(in crate::view::mint_projects) fn build_environments(&self, doc: &mut Document) {
		self.load_environments(doc, None);
	}

	pub(super) fn load_environments(
		&self,
		doc: &mut Document,
		flow: Option<Rc<(Browser, Package)>>,
	) {
		let ui = self.clone();
		defer(doc, move |app| {
			if !ui.h.is_open(&app.ui) {
				return;
			}
			if !ui.valid(app) || ui.current.locked {
				ui.h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			let (book, current) = ((*ui.book).clone(), ui.current.clone());
			let standalone = flow.is_none();
			job(
				&mut app.ui,
				ui.h,
				move || {
					let library = Library::open(&book, &current);
					// A damaged optional file must not block a one-off build.
					if standalone && let Err(e) = &library {
						return Err(e.clone());
					}
					Ok((library, Target::available()))
				},
				move |doc, (library, targets)| {
					let warning = targets
						.as_ref()
						.err()
						.or_else(|| library.as_ref().err())
						.cloned();
					let b = Builder {
						ui,
						flow,
						targets: Rc::new(targets.unwrap_or_default()),
						library: library.ok().map(Rc::new),
						selected: None,
					};
					b.choose(doc, None);
					b.ui.h.set_error(doc, warning.as_deref());
				},
			);
		});
	}
}

impl Builder {
	pub(super) fn environment_name(&self) -> Option<&str> {
		Some(&self.library.as_ref()?.entries.get(self.selected?)?.name)
	}

	fn list(&self, doc: &mut Document) {
		let mut b = self.clone();
		b.selected = None;
		b.choose(doc, None);
	}

	pub(super) fn back(&self, doc: &mut Document, draft: Option<&(Option<usize>, Options)>) {
		if let Some((index, options)) = draft {
			self.form(doc, *index, options);
		} else if self.selected.is_some() {
			self.list(doc);
		} else if let Some(flow) = &self.flow {
			flow.0.review(doc, flow.1.clone());
		} else if let Some(p) = self.ui.book.bound(&self.ui.current) {
			self.ui.detail(doc, p, Some(self.ui.current.clone()));
		}
	}

	pub(super) fn environment_rows(
		&self,
		doc: &mut Document,
		list: NodeId,
		rows: &mut Vec<(NodeId, NodeId, String)>,
	) {
		let Some(lib) = &self.library else {
			return;
		};
		if lib.entries.is_empty() && self.flow.is_none() {
			text(doc, list, "pj-note", &tr!("mint_env.first"));
		}
		for (i, e) in lib.entries.iter().enumerate() {
			let mut b = self.clone();
			b.selected = Some(i);
			let index = lib.resolve(e, &self.targets);
			let row = node(doc, list, Tag::Div, "pj-bar");
			let pick = node(doc, row, Tag::Button, "pj-project pj-env");
			let info = node(doc, pick, Tag::Div, "pj-info");
			text(doc, info, "pj-label", &e.name);
			let host = index
				.map(|j| {
					let h = &self.targets[j].endpoint;
					format!("{} · {}", h.name, h.summary())
				})
				.unwrap_or_else(|| tr!("mint_env.unbound").into_owned());
			text(doc, info, "pj-path", &host);
			text(doc, info, "pj-note", &e.options.base);
			rows.push((row, pick, format!("{} {} {}", e.name, host, e.options.base).to_lowercase()));
			let open = b.clone();
			let saved = lib.clone();
			doc.on_event(pick, EventKind::Click, move |doc, _| {
				open.form(doc, index, &saved.entries[i].options)
			});
			let saved = lib.clone();
			button(doc, row, "pj-delete-env ghost", &tr!("projects.remove"), move |doc| {
				b.change_page(doc, None, &saved.entries[i].options);
			});
		}
	}

	pub(super) fn change_page(&self, doc: &mut Document, target: Option<usize>, options: &Options) {
		let title = if target.is_none() {
			tr!("mint_env.delete")
		} else {
			tr!("mint_env.save")
		};
		self.ui.sync_page(doc, &title, |doc, body| {
			let name = self.environment_name().unwrap_or_default();
			let input = if target.is_some() {
				let field = edit::labeled(doc, body, "pj-env-name", &tr!("mint_env.name"), name);
				text(doc, body, "pj-note", &tr!("mint_env.warning"));
				Some(field)
			} else {
				text(doc, body, "pj-label", name);
				text(doc, body, "pj-note", &tr!("mint_env.remove_hint"));
				None
			};
			let list = node(doc, body, Tag::Div, "pj-list pj-scroll");
			if let Some(p) = self.ui.book.bound(&self.ui.current) {
				text(doc, list, "pj-path", &p.root.display().to_string());
			}
			if let Some(i) = target {
				endpoint(doc, list, &self.targets[i], true);
			}
			text(doc, list, "pj-label", &tr!("mint_build.base"));
			text(doc, list, "pj-value", &options.base);
			for (i, arg) in options.argv.iter().enumerate() {
				let key = if i == 0 {
					tr!("mint_build.program").into_owned()
				} else {
					format!("{} {i}", tr!("mint_build.argument"))
				};
				text(doc, list, "pj-path", &format!("{key}   {arg:?}"));
			}
			for path in &options.artifacts {
				text(doc, list, "pj-path", &format!("{}   {path}", tr!("mint_build.output")));
			}
			let foot = node(doc, body, Tag::Div, "pj-bar pj-commit");
			let (back, values) = (self.clone(), options.clone());
			button(doc, foot, "pj-back ghost", &tr!("projects.back"), move |doc| {
				if target.is_some() {
					back.form(doc, target, &values);
				} else {
					back.list(doc);
				}
			});
			let label = if target.is_none() {
				tr!("projects.remove")
			} else if self.selected.is_none() {
				tr!("mint_env.create")
			} else {
				tr!("mint_env.update")
			};
			let (next, values) = (self.clone(), options.clone());
			button(doc, foot, "pj-confirm-env accent", &label, move |doc| {
				let draft = input.zip(target).map(|(input, i)| {
					(doc.input_value(input).to_owned(), values.clone(), next.targets[i].clone())
				});
				next.change(doc, draft);
			});
			if let Some(field) = input {
				doc.focus(field);
			}
		});
	}

	fn change(&self, doc: &mut Document, draft: Option<(String, Options, Target)>) {
		let Some(library) = self.library.as_deref().cloned() else {
			return;
		};
		let mut b = self.clone();
		defer(doc, move |app| {
			let ui = &b.ui;
			if !ui.h.is_open(&app.ui) {
				return;
			}
			if !ui.valid(app) || ui.current.locked {
				ui.h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			let (book, current, index) = ((*ui.book).clone(), ui.current.clone(), b.selected);
			job(
				&mut app.ui,
				ui.h,
				move || library.change(&book, &current, index, draft),
				move |doc, library| {
					b.library = Some(Rc::new(library));
					b.list(doc);
				},
			);
		});
	}
}
