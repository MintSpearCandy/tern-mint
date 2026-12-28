//! The local package and remote build use the exact same selection.
//! Selecting a host only opens the form. Run is a separate, final action.
use projects::sync::remote::{Options, Review, Target};
use stencil_ui::ScrollBlock;

use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Section {
	Command,
	Repos,
	Changes,
}

fn endpoint(doc: &mut Document, body: NodeId, target: &Target, full: bool) {
	let e = &target.endpoint;
	let name = if e.group.is_empty() {
		e.name.clone()
	} else {
		format!("{} / {}", e.group, e.name)
	};
	text(doc, body, "pj-label", &name);
	text(doc, body, "pj-path", &e.summary());
	if full {
		text(doc, body, "pj-path", &e.fingerprint);
	}
	if let Some(j) = &target.jump {
		text(doc, body, "pj-note", &tr!("mint_build.via", route = j.summary()));
		if full {
			text(doc, body, "pj-path", &j.fingerprint);
		}
	} else if !e.route.is_empty() {
		text(
			doc,
			body,
			"pj-note",
			&tr!("mint_build.via", route = format!("{} · {}:{}", e.route, e.proxy_host, e.proxy_port)),
		);
	}
}

#[derive(Clone)]
struct Builder {
	browser: Browser,
	package: Package,
	targets: Rc<Vec<Target>>,
}

impl Browser {
	pub(super) fn remote(&self, doc: &mut Document, package: Package) {
		let browser = self.clone();
		job(doc, self.ui.h, Target::available, move |doc, targets| {
			Builder { browser, package, targets: Rc::new(targets) }.choose(doc, Options::default());
		});
	}
}

#[derive(Clone)]
struct Entries {
	controls: Rc<RefCell<Vec<NodeId>>>,
	body:     NodeId,
	output:   bool,
}

impl Entries {
	fn append(&self, doc: &mut Document, value: &str) -> NodeId {
		let bar = node(doc, self.body, Tag::Div, "pj-bar");
		let (class, label) = if self.output {
			("pj-artifact", tr!("mint_build.output"))
		} else {
			("pj-argument", tr!("mint_build.argument"))
		};
		let input = field(doc, bar, class, &label, value);
		doc.set_attr(input, "placeholder", label.into_owned());
		self.controls.borrow_mut().push(input);
		let controls = self.controls.clone();
		button(doc, bar, "pj-drop-line ghost", &tr!("projects.remove"), move |doc| {
			controls.borrow_mut().retain(|n| *n != input);
			doc.remove(bar);
		});
		input
	}

	fn new(
		doc: &mut Document,
		parent: NodeId,
		h: DialogHandle,
		output: bool,
		values: &[String],
	) -> Self {
		let bar = node(doc, parent, Tag::Div, "pj-bar pj-vector");
		let (class, label, add, max) = if output {
			("pj-add-artifact", tr!("mint_build.outputs"), tr!("mint_build.add_file"), 16)
		} else {
			("pj-add-arg", tr!("mint_build.args"), tr!("mint_build.add_arg"), 63)
		};
		text(doc, bar, "pj-label", &label);
		let body = node(doc, parent, Tag::Div, "pj-lines");
		let list = Self { controls: Rc::default(), body, output };
		for value in values {
			list.append(doc, value);
		}
		let next = list.clone();
		button(doc, bar, class, &add, move |doc| {
			if next.controls.borrow().len() >= max {
				h.set_error(doc, Some(&tr!("mint_build.max", n = max)));
				return;
			}
			h.set_error(doc, None);
			let input = next.append(doc, "");
			doc.focus(input);
			doc.scroll_into_view(input, ScrollBlock::Nearest);
		});
		list
	}

	fn read(&self, doc: &Document) -> Vec<String> {
		self
			.controls
			.borrow()
			.iter()
			.map(|&id| doc.input_value(id).to_owned())
			.collect()
	}
}

impl Builder {
	fn choose(&self, doc: &mut Document, draft: Options) {
		let ui = &self.browser.ui;
		ui.sync_page(doc, &tr!("mint_build.host"), |doc, body| {
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let back = self.clone();
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.browser.review(doc, back.package.clone())
			});
			let label = tr!("mint_build.search");
			let search = field(doc, bar, "pj-search pj-find-host", &label, "");
			doc.set_attr(search, "placeholder", label.into_owned());
			text(doc, body, "pj-note", &tr!("mint_build.requires"));
			let list = node(doc, body, Tag::Div, "pj-list pj-scroll");
			let mut rows = Vec::new();
			if self.targets.is_empty() {
				text(doc, list, "pj-note", &tr!("mint_build.no_hosts"));
				return;
			}
			let draft = Rc::new(draft);
			for (index, t) in self.targets.iter().enumerate() {
				let row = node(doc, list, Tag::Button, "pj-project pj-build-host");
				let info = node(doc, row, Tag::Div, "pj-info");
				endpoint(doc, info, t, false);
				let e = &t.endpoint;
				let key = format!("{} {} {}", e.name, e.group, e.summary()).to_lowercase();
				rows.push((row, key));
				let (ui, values) = (self.clone(), draft.clone());
				doc.on_event(row, EventKind::Click, move |doc, _| ui.form(doc, index, &values));
			}
			let empty = text(doc, list, "pj-note pj-hidden", &tr!("projects.no_match"));
			let enter = rows.clone();
			doc.on_event(search, EventKind::Input, move |doc, _| {
				let q = doc.input_value(search).trim().to_lowercase();
				let mut any = false;
				for (row, key) in &rows {
					let ok = key.contains(&q);
					doc.toggle_class(*row, "pj-hidden", !ok);
					any |= ok;
				}
				doc.toggle_class(empty, "pj-hidden", any);
			});
			doc.on_event(search, EventKind::KeyDown, move |doc, ev| {
				if ev.key == Some(Key::Enter) && ev.mods == Default::default() {
					ev.prevent();
					ev.stop();
					let q = doc.input_value(search).trim().to_lowercase();
					if let Some((id, _)) = enter.iter().find(|(_, k)| k.contains(&q)) {
						doc.click(*id);
					}
				}
			});
			doc.focus(search);
		});
	}

	fn form(&self, doc: &mut Document, index: usize, options: &Options) {
		let ui = &self.browser.ui;
		ui.sync_page(doc, &tr!("mint_build.title"), |doc, body| {
			let h = ui.h;
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let info = node(doc, bar, Tag::Div, "pj-info");
			endpoint(doc, info, &self.targets[index], false);
			let fields = node(doc, body, Tag::Div, "pj-list pj-scroll pj-form-fields");
			let base = edit::labeled(doc, fields, "pj-base", &tr!("mint_build.base"), &options.base);
			doc.set_attr(base, "placeholder", "/srv/projects/firmware");
			let (exe, rest) = options
				.argv
				.split_first()
				.map_or(("", &[][..]), |(first, rest)| (first.as_str(), rest));
			let program = edit::labeled(doc, fields, "pj-executable", &tr!("mint_build.program"), exe);
			doc.set_attr(program, "placeholder", "ninja");
			let args = Entries::new(doc, fields, h, false, rest);
			let files = Entries::new(doc, fields, h, true, &options.artifacts);
			text(doc, fields, "pj-note", &tr!("mint_build.hint"));
			let read = move |doc: &Document| {
				let mut argv = vec![doc.input_value(program).to_owned()];
				argv.extend(args.read(doc));
				Options { base: doc.input_value(base).to_owned(), argv, artifacts: files.read(doc) }
			};
			let (other, restore) = (self.clone(), read.clone());
			button(doc, bar, "pj-other-host ghost", &tr!("mint_build.choose"), move |doc| {
				other.choose(doc, restore(doc));
			});
			let foot = node(doc, body, Tag::Div, "pj-bar pj-commit");
			let back = self.clone();
			button(doc, foot, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.browser.review(doc, back.package.clone());
			});
			let builder = self.clone();
			button(doc, foot, "pj-build-review accent", &tr!("mint_build.review"), move |doc| {
				match Review::new(&builder.package, &builder.targets[index], read(doc)) {
					Ok(review) => builder.confirm(doc, index, review, Section::Command),
					Err(message) => h.set_error(doc, Some(&message)),
				}
			});
			doc.focus(base);
		});
	}

	fn confirm(&self, doc: &mut Document, index: usize, review: Review, section: Section) {
		let ui = &self.browser.ui;
		let p = &self.browser.preview;
		ui.sync_page(doc, &tr!("mint_build.review"), |doc, body| {
			let exec = node(doc, body, Tag::Div, "pj-control");
			endpoint(doc, exec, &review.target, true);
			let tabs = node(doc, body, Tag::Div, "pj-bar");
			let count = self.browser.chosen.borrow().len();
			for (page, class, label) in [
				(Section::Command, "pj-show-command", tr!("mint_build.command").into_owned()),
				(
					Section::Repos,
					"pj-show-repos",
					format!("{} · {}", tr!("mint_sync.repositories"), p.repos.len()),
				),
				(Section::Changes, "pj-show-files", format!("{} · {count}", tr!("mint_sync.changes"))),
			] {
				let ui = self.clone();
				let plan = review.clone();
				let b = button(doc, tabs, class, &label, move |doc| {
					ui.confirm(doc, index, plan.clone(), page)
				});
				doc.add_class(b, "pj-target");
				doc.toggle_class(b, "on", page == section);
				doc.set_attr(b, "aria-pressed", (page == section).to_string());
			}
			let list = node(doc, body, Tag::Div, "pj-list pj-scroll pj-build-summary");
			let o = &review.options;
			let pair = |doc: &mut Document, key: &str, value: &str| {
				let line = node(doc, list, Tag::Div, "pj-pair");
				text(doc, line, "pj-key", key);
				text(doc, line, "pj-value", value);
			};
			match section {
				Section::Command => {
					let src = format!("~/mint-build-{}/src", review.run_id);
					pair(doc, &tr!("mint_build.base"), &o.base);
					pair(doc, &tr!("mint_build.work"), &src);
					pair(doc, &tr!("mint_build.local"), &p.destination.display().to_string());
					for (i, arg) in o.argv.iter().enumerate() {
						// Delimit literal argument boundaries, including empty
						// strings.
						let key = if i == 0 {
							tr!("mint_build.program").into_owned()
						} else {
							format!("{} {i}", tr!("mint_build.argument"))
						};
						pair(doc, &key, &format!("{arg:?}"));
					}
					for output in &o.artifacts {
						pair(doc, &tr!("mint_build.output"), output);
					}
					pair(doc, "SHA-256", &review.manifest);
				},
				Section::Repos => {
					for repo in &p.repos {
						pair(doc, &repo.path, repo.head.as_deref().unwrap_or("—"));
					}
				},
				Section::Changes => {
					for &i in self.browser.chosen.borrow().iter() {
						let line = node(doc, list, Tag::Div, "pj-row");
						row(doc, line, &p.changes[i], true);
					}
				},
			}
			let status = node(doc, body, Tag::Div, "pj-bar");
			text(
				doc,
				status,
				"pj-label",
				&tr!("mint_sync.size", n = count, bytes = self.package.size),
			);
			if !p.skipped.is_empty() {
				text(doc, status, "pj-note", &tr!("mint_build.skip", n = p.skipped.len()));
			}
			text(doc, body, "pj-note", &tr!("mint_build.warning"));
			let bar = node(doc, body, Tag::Div, "pj-bar pj-commit");
			let (back, values) = (self.clone(), o.clone());
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.form(doc, index, &values)
			});
			let next = ui.clone();
			button(doc, bar, "pj-run-build accent", &tr!("mint_build.run"), move |doc| {
				next.run_build(doc, review.clone())
			});
		});
	}
}

impl Picker {
	fn run_build(&self, doc: &mut Document, review: Review) {
		let ui = self.clone();
		defer(doc, move |app| {
			let h = ui.h;
			if !h.is_open(&app.ui) {
				return;
			}
			let Some(project) = ui.book.bound(&ui.current) else {
				h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			};
			if !ui.valid(app) || ui.current.locked {
				h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			let (book, session, root) = ((*ui.book).clone(), ui.current.clone(), project.root.clone());
			let title = format!("{} · {}", tr!("mint_build.title"), review.target.endpoint.name);
			job(
				&mut app.ui,
				h,
				move || review.prepare(&book, &session),
				move |doc, request| {
					defer(doc, move |app| {
						if !h.is_open(&app.ui) {
							return;
						}
						if !ui.valid(app)
							|| !app.session.project_open(
								&ui.current,
								false,
								root,
								Some((title, request, crate::session::mint_keep::Purpose::Build)),
							) {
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
