//! Explicit session bindings. A change never sends input to an existing
//! terminal, starts a shell or changes the working directory of a process.
use projects::MapNotes;

use super::*;

impl Picker {
	pub(super) fn copy_name(&self, p: &Project) -> String {
		if self.book.owner(p) == p {
			tr!("checkout.primary").into_owned()
		} else {
			p.name.clone()
		}
	}

	fn copy_back(&self, doc: &mut Document, bar: NodeId, base: &Project, target: Option<Identity>) {
		let (ui, base) = (self.clone(), base.clone());
		button(doc, bar, "pj-copy-back ghost", &tr!("projects.back"), move |doc| {
			ui.copies(doc, &base, target.clone())
		});
	}

	pub(super) fn copies(&self, doc: &mut Document, base: &Project, target: Option<Identity>) {
		self.page(doc, &tr!("checkout.title"), |doc, body| {
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let (ui, b, t) = (self.clone(), base.clone(), target.clone());
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				ui.detail(doc, &b, t.clone())
			});
			let (ui, b, t) = (self.clone(), base.clone(), target.clone());
			button(doc, bar, "pj-copy-add accent", &tr!("checkout.add"), move |doc| {
				ui.copy_form(doc, &b, None, t.clone())
			});
			if self.book.copies(base).nth(1).is_some() {
				let (ui, b, t) = (self.clone(), base.clone(), target.clone());
				button(doc, bar, "pj-compare", &tr!("checkout.compare"), move |doc| {
					ui.choose_side(doc, &b, t.clone(), None)
				});
			}
			let heading = target
				.as_ref()
				.map_or_else(|| base.name.clone(), |s| format!("{} · {}", base.name, session_label(s)));
			text(doc, body, "pj-label", &heading);
			let list = node(doc, body, Tag::Div, "pj-list");
			for p in self.book.copies(base) {
				let active = target.as_ref().and_then(|s| self.book.bound(s)) == Some(p);
				let row = node(doc, list, Tag::Div, "pj-row pj-copy-row");
				let info = node(doc, row, Tag::Div, "pj-info");
				let mut title = self.copy_name(p);
				if active {
					title.push_str(&format!(" · {}", tr!("checkout.selected")));
				}
				text(doc, info, "pj-label", &title);
				text(doc, info, "pj-path", &p.root.display().to_string());
				let notes = self.book.notes(p);
				for (label, value) in
					[(tr!("checkout.wsl"), notes.wsl), (tr!("checkout.remote"), notes.remote)]
				{
					if !value.is_empty() {
						text(doc, info, "pj-note", &format!("{label} · {value}"));
					}
				}
				let sessions = self
					.sessions
					.iter()
					.filter(|s| self.book.bound(s) == Some(p))
					.map(session_label)
					.collect::<Vec<_>>();
				if !sessions.is_empty() {
					text(doc, info, "pj-note", &sessions.join(" / "));
				}
				let actions = node(doc, row, Tag::Div, "pj-bar");
				let (ui, b, item, t) = (self.clone(), base.clone(), p.clone(), target.clone());
				button(doc, actions, "pj-copy-edit ghost", &tr!("projects.edit"), move |doc| {
					ui.copy_form(doc, &b, Some(&item), t.clone())
				});
				let (ui, item) = (self.clone(), p.clone());
				button(doc, actions, "pj-copy-open", &tr!("projects.new_session"), move |doc| {
					ui.execute(doc, &item, None, None)
				});
				if !active && let Some(t) = target.as_ref().filter(|s| !s.locked) {
					let (ui, item, t) = (self.clone(), p.clone(), t.clone());
					button(doc, actions, "pj-copy-choose accent", &tr!("checkout.choose"), move |doc| {
						ui.copy_review(doc, &item, Some(&t))
					});
				}
			}
			text(doc, body, "pj-note", &tr!("checkout.scope"));
		});
	}

	fn copy_form(
		&self,
		doc: &mut Document,
		base: &Project,
		old: Option<&Project>,
		target: Option<Identity>,
	) {
		let draft = old
			.cloned()
			.unwrap_or_else(|| Project::create(PathBuf::new()));
		let title = if old.is_none() {
			tr!("checkout.add")
		} else {
			tr!("checkout.edit")
		};
		self.page(doc, &title, |doc, body| {
			text(doc, body, "pj-label", &base.name);
			let name = if old == Some(base) {
				text(doc, body, "pj-key", &tr!("checkout.primary"));
				None
			} else {
				Some(edit::labeled(doc, body, "pj-copy-name", &tr!("checkout.name"), &draft.name))
			};
			let h = self.h;
			let root = if old.is_none() {
				text(doc, body, "pj-key", &tr!("checkout.folder"));
				let row = node(doc, body, Tag::Div, "pj-bar");
				let input = field(doc, row, "pj-copy-path", &tr!("checkout.folder"), "");
				button(doc, row, "pj-copy-browse", &tr!("projects.browse"), move |doc| {
					edit::browse(doc, h, input, None, name)
				});
				Some(input)
			} else {
				text(doc, body, "pj-path", &draft.root.display().to_string());
				None
			};
			let notes = self.book.notes(&draft);
			let wsl = edit::labeled(doc, body, "pj-copy-wsl", &tr!("checkout.wsl"), &notes.wsl);
			let remote =
				edit::labeled(doc, body, "pj-copy-remote", &tr!("checkout.remote"), &notes.remote);
			doc.set_attr(wsl, "placeholder", "Ubuntu:/work/demo");
			doc.set_attr(remote, "placeholder", "build:/srv/demo");
			text(doc, body, "pj-note", &tr!("checkout.metadata"));
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.copy_back(doc, bar, base, target.clone());
			if let Some(p) = old.filter(|p| *p != base) {
				let (ui, item) = (self.clone(), p.clone());
				button(doc, bar, "pj-copy-forget ghost", &tr!("checkout.forget"), move |doc| {
					ui.copy_review(doc, &item, None)
				});
			}
			let (ui, base) = (self.clone(), base.clone());
			button(doc, bar, "pj-copy-save accent", &tr!("projects.save"), move |doc| {
				let mut p = draft.clone();
				if let Some(input) = name {
					p.name = doc.input_value(input).trim().to_owned();
				}
				if let Some(input) = root {
					p.root = PathBuf::from(doc.input_value(input).trim())
						.components()
						.collect();
				}
				let notes = MapNotes {
					wsl:    doc.input_value(wsl).trim().to_owned(),
					remote: doc.input_value(remote).trim().to_owned(),
				};
				let (mut next, b, owner, t) = (ui.clone(), base.clone(), base.clone(), target.clone());
				let book = (*ui.book).clone();
				job(
					doc,
					h,
					move || book.register(&b, p, notes),
					move |doc, saved| {
						next.book = Rc::new(saved);
						next.copies(doc, &owner, t);
					},
				);
			});
		});
	}

	fn copy_review(&self, doc: &mut Document, p: &Project, target: Option<&Identity>) {
		let base = self.book.owner(p);
		let forget = target.is_none();
		let title = if forget {
			tr!("checkout.forget")
		} else {
			tr!("checkout.choose")
		};
		self.page(doc, &title, |doc, body| {
			text(doc, body, "pj-label", &format!("{} · {}", base.name, self.copy_name(p)));
			if let Some(t) = target
				&& let Some(old) = self.book.bound(t)
			{
				text(doc, body, "pj-label", &session_label(t));
				text(
					doc,
					body,
					"pj-path",
					&format!("{} · {}", self.copy_name(old), old.root.display()),
				);
			}
			text(doc, body, "pj-value", &p.root.display().to_string());
			let warning = if forget {
				tr!("checkout.forget_hint")
			} else {
				tr!("checkout.warning")
			};
			text(doc, body, "pj-note", &warning);
			let bar = node(doc, body, Tag::Div, "pj-bar");
			self.copy_back(doc, bar, base, target.cloned());
			let (ui, item, session) = (self.clone(), p.clone(), target.cloned());
			let class = if forget {
				"pj-copy-delete danger"
			} else {
				"pj-copy-confirm accent"
			};
			button(doc, bar, class, &title, move |doc| {
				let (mut ui, item, session) = (ui.clone(), item.clone(), session.clone());
				defer(doc, move |app| {
					let h = ui.h;
					if !h.is_open(&app.ui) {
						return;
					}
					if !ui.valid(app)
						|| session
							.as_ref()
							.is_some_and(|t| t.locked || !t.matches(&app.session))
					{
						h.set_error(&mut app.ui, Some(&projects::stale()));
						return;
					}
					if forget
						&& Identity::all(&app.session)
							.iter()
							.any(|s| ui.book.bound(s) == Some(&item))
					{
						h.set_error(&mut app.ui, Some(&tr!("checkout.in_use")));
						return;
					}
					let (book, t, b) =
						((*ui.book).clone(), session.clone(), ui.book.owner(&item).clone());
					job(
						&mut app.ui,
						h,
						move || match t {
							Some(t) => book.switch_copy(&item, &t),
							None => book.forget(&item),
						},
						move |doc, saved| {
							ui.book = Rc::new(saved);
							if session.is_some() {
								ui.detail(doc, &b, session);
							} else {
								ui.copies(doc, &b, None);
							}
						},
					);
				});
			});
		});
	}

	pub(super) fn valid(&self, app: &Tern) -> bool {
		app.session.project_ready() && Identity::capture(&app.session).as_ref() == Some(&self.current)
	}

	pub(super) fn open_tab(&self, doc: &mut Document, p: &Project) {
		let (ui, book, item, root) = (self.clone(), (*self.book).clone(), p.clone(), p.root.clone());
		job(
			doc,
			self.h,
			move || {
				book.verify()?;
				book.verify_root(&item)
			},
			move |doc, ()| {
				defer(doc, move |app| {
					if !ui.h.is_open(&app.ui) {
						return;
					}
					if ui.current.locked
						|| !ui.valid(app)
						|| app
							.session
							.new_tab_with(crate::session::Launch { cwd: Some(root), ..Default::default() })
							.is_none()
					{
						ui.h.set_error(&mut app.ui, Some(&projects::stale()));
						return;
					}
					ui.h.close(&mut app.ui);
					app.render();
				});
			},
		);
	}
}
