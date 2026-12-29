//! The local package and remote build use the exact same selection.
//! Selecting a host only opens the form. Run is a separate, final action.
use projects::sync::remote::{Options, Review, Target, environments::Library};
use stencil_ui::ScrollBlock;

use super::*;
mod environments;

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
	for j in target.outer.iter().chain(&target.jump) {
		text(doc, body, "pj-note", &tr!("mint_build.via", route = j.summary()));
		if full {
			text(doc, body, "pj-path", &j.fingerprint);
		}
	}
	if target.jump.is_none() && !e.route.is_empty() {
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
	ui:       Picker,
	flow:     Option<Rc<(Browser, Package)>>,
	targets:  Rc<Vec<Target>>,
	library:  Option<Rc<Library>>,
	selected: Option<usize>,
}

impl Browser {
	pub(super) fn remote(&self, doc: &mut Document, package: Package) {
		self
			.ui
			.load_environments(doc, Some(Rc::new((self.clone(), package))));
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
	fn choose(&self, doc: &mut Document, draft: Option<(Option<usize>, Options)>) {
		let ui = &self.ui;
		let title = if draft.is_some() {
			tr!("mint_build.host")
		} else {
			tr!("mint_env.title")
		};
		ui.sync_page(doc, &title, |doc, body| {
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let back = self.clone();
			let restore = draft.clone();
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.back(doc, restore.as_ref())
			});
			let label = if draft.is_some() {
				tr!("mint_build.search")
			} else {
				tr!("mint_env.search")
			};
			let search = field(doc, bar, "pj-search pj-find-host", &label, "");
			doc.set_attr(search, "placeholder", label.into_owned());
			text(doc, body, "pj-note", &tr!("mint_build.requires"));
			let list = node(doc, body, Tag::Div, "pj-list pj-scroll");
			let mut rows = Vec::new();
			if draft.is_none() {
				self.environment_rows(doc, list, &mut rows);
			}
			if self.targets.is_empty() {
				text(doc, list, "pj-note", &tr!("mint_build.no_hosts"));
			} else if !rows.is_empty() {
				text(doc, list, "pj-note", &tr!("mint_build.host"));
			}
			let draft = Rc::new(draft.map(|(_, options)| options).unwrap_or_default());
			for (index, t) in self.targets.iter().enumerate() {
				let row = node(doc, list, Tag::Button, "pj-project pj-build-host");
				let info = node(doc, row, Tag::Div, "pj-info");
				endpoint(doc, info, t, false);
				let e = &t.endpoint;
				let key = format!("{} {} {}", e.name, e.group, e.summary()).to_lowercase();
				rows.push((row, row, key));
				let (ui, values) = (self.clone(), draft.clone());
				doc.on_event(row, EventKind::Click, move |doc, _| ui.form(doc, Some(index), &values));
			}
			let empty = text(doc, list, "pj-note pj-hidden", &tr!("projects.no_match"));
			let enter = rows.clone();
			doc.on_event(search, EventKind::Input, move |doc, _| {
				let q = doc.input_value(search).trim().to_lowercase();
				let mut any = false;
				for (row, _, key) in &rows {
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
					if let Some((_, id, _)) = enter.iter().find(|(_, _, k)| k.contains(&q)) {
						doc.click(*id);
					}
				}
			});
			doc.focus(search);
		});
	}

	fn form(&self, doc: &mut Document, index: Option<usize>, options: &Options) {
		let ui = &self.ui;
		ui.sync_page(doc, &tr!("mint_build.title"), |doc, body| {
			let h = ui.h;
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let info = node(doc, bar, Tag::Div, "pj-info");
			if let Some(name) = self.environment_name() {
				text(doc, info, "pj-label", name);
			}
			if let Some(i) = index {
				endpoint(doc, info, &self.targets[i], false);
			} else {
				text(doc, info, "pj-note", &tr!("mint_env.unbound"));
			}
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
				let mut next = other.clone();
				let values = restore(doc);
				job(doc, h, Target::available, move |doc, targets| {
					// Back must never inherit a different host at the old row index.
					let index =
						index.and_then(|old| targets.iter().position(|host| host == &next.targets[old]));
					next.targets = Rc::new(targets);
					next.choose(doc, Some((index, values)));
				});
			});
			let foot = node(doc, body, Tag::Div, "pj-bar pj-commit");
			let back = self.clone();
			button(doc, foot, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.back(doc, None);
			});
			if let Some(index) = index {
				if self.library.is_some() {
					let (save, values) = (self.clone(), read.clone());
					button(doc, foot, "pj-save-env", &tr!("mint_env.save"), move |doc| {
						let o = values(doc);
						match o.validate() {
							Ok(()) => save.change_page(doc, Some(index), &o),
							Err(e) => h.set_error(doc, Some(&e)),
						}
					});
				}
				if let Some(flow) = self.flow.clone() {
					let builder = self.clone();
					button(doc, foot, "pj-build-review accent", &tr!("mint_build.review"), move |doc| {
						match Review::new(&flow.1, &builder.targets[index], read(doc)) {
							Ok(mut review) => {
								if builder.selected.is_some() {
									review.environment =
										builder.library.as_ref().map(|l| l.snapshot.clone());
								}
								builder.confirm(doc, index, review, Section::Command)
							},
							Err(message) => h.set_error(doc, Some(&message)),
						}
					});
				}
			}
			doc.focus(base);
		});
	}

	fn choose_folder(&self, doc: &mut Document, index: usize, review: Review) {
		let h = self.ui.h;
		self
			.ui
			.sync_page(doc, &tr!("mint_build.receive"), |doc, body| {
				endpoint(doc, body, &review.target, false);
				text(doc, body, "pj-note", &tr!("mint_build.delivery_note"));
				let row = node(doc, body, Tag::Div, "pj-bar");
				let initial = review.folder().and_then(|p| p.to_str()).unwrap_or("");
				let field = field(doc, row, "pj-receive-folder", &tr!("mint_build.folder"), initial);
				doc.set_attr(field, "placeholder", tr!("mint_build.folder").into_owned());
				button(doc, row, "pj-receive-browse", &tr!("projects.browse"), move |doc| {
					edit::browse(doc, h, field, None, None)
				});
				text(doc, body, "pj-label", &format!("mint-build-{} / files", review.run_id));
				let list = node(doc, body, Tag::Div, "pj-list pj-scroll");
				for artifact in &review.options.artifacts {
					text(doc, list, "pj-path", artifact);
				}
				let bar = node(doc, body, Tag::Div, "pj-bar pj-commit");
				let (back, previous) = (self.clone(), review.clone());
				button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
					back.confirm(doc, index, previous.clone(), Section::Command)
				});
				if review.folder().is_some() {
					let (clear, item) = (self.clone(), review.clone());
					button(doc, bar, "pj-receive-clear", &tr!("mint_build.keep_remote"), move |doc| {
						if let Ok(plan) = item.clone().receive(None) {
							clear.confirm(doc, index, plan, Section::Command)
						}
					});
				}
				let save = self.clone();
				button(
					doc,
					bar,
					"pj-receive-apply accent",
					&tr!("mint_build.use_folder"),
					move |doc| {
						let path = PathBuf::from(doc.input_value(field).trim().trim_matches('"'));
						let (owner, plan) = (save.clone(), review.clone());
						job(
							doc,
							h,
							move || plan.receive(Some(path)),
							move |doc, plan| owner.confirm(doc, index, plan, Section::Command),
						);
					},
				);
				doc.focus(field);
			});
	}

	fn confirm(&self, doc: &mut Document, index: usize, review: Review, section: Section) {
		let ui = &self.ui;
		let Some(flow) = &self.flow else {
			return;
		};
		let (browser, package) = flow.as_ref();
		let p = &browser.preview;
		ui.sync_page(doc, &tr!("mint_build.review"), |doc, body| {
			let exec = node(doc, body, Tag::Div, "pj-control");
			endpoint(doc, exec, &review.target, true);
			let tabs = node(doc, body, Tag::Div, "pj-bar");
			let count = package.files.len();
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
			if !package.ranges.is_empty() {
				let enabled = review.verified_upload().is_some();
				let (builder, plan) = (self.clone(), review.clone());
				let bar = node(doc, list, Tag::Div, "pj-bar");
				let toggle = button(
					doc,
					bar,
					"pj-verify-commits pj-target",
					&tr!("mint_build.verify_commits"),
					move |doc| match plan.clone().verification(!enabled) {
						Ok(next) => builder.confirm(doc, index, next, section),
						Err(message) => builder.ui.h.set_error(doc, Some(&message)),
					},
				);
				doc.toggle_class(toggle, "on", enabled);
				doc.set_attr(toggle, "aria-pressed", enabled.to_string());
				let note = if let Some(bytes) = review.verified_upload() {
					tr!("mint_build.verified", bytes = bytes)
				} else {
					tr!("mint_build.net_files").into_owned()
				};
				text(doc, list, "pj-note pj-verify-note", &note);
			}
			let compare = review.compares_disk();
			let (builder, plan) = (self.clone(), review.clone());
			let bar = node(doc, list, Tag::Div, "pj-bar");
			let toggle = button(
				doc,
				bar,
				"pj-compare-disk pj-target",
				&tr!("mint_build.compare_disk"),
				move |doc| match plan.clone().compare_disk(!compare) {
					Ok(next) => builder.confirm(doc, index, next, section),
					Err(message) => builder.ui.h.set_error(doc, Some(&message)),
				},
			);
			doc.toggle_class(toggle, "on", compare);
			doc.set_attr(toggle, "aria-pressed", compare.to_string());
			if compare {
				text(doc, list, "pj-note", &tr!("mint_build.compare_scope"));
			}
			let o = &review.options;
			let pair = |doc: &mut Document, key: &str, value: &str| {
				let line = node(doc, list, Tag::Div, "pj-pair");
				text(doc, line, "pj-key", key);
				text(doc, line, "pj-value", value);
			};
			match section {
				Section::Command => {
					if let Some(name) = self.environment_name() {
						pair(doc, &tr!("mint_env.source"), name);
					}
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
					if !package.ranges.is_empty() {
						pair(
							doc,
							&tr!("mint_sync.net"),
							&tr!("mint_sync.ranges", n = package.ranges.len()),
						);
					}
					pair(doc, "SHA-256", &review.manifest);
				},
				Section::Repos => {
					for (seq, repo) in p.repos.iter().enumerate() {
						let head = repo.head.as_deref().unwrap_or("—");
						if let Some(d) = package.ranges.get(&seq) {
							pair(doc, &repo.path, &format!("{}\nHEAD · {head}", history::summary(d)));
						} else {
							pair(doc, &repo.path, head);
						}
					}
				},
				Section::Changes => {
					for item in package.files.iter() {
						let line = node(doc, list, Tag::Div, "pj-row");
						row(doc, line, item, true);
					}
				},
			}
			let status = node(doc, body, Tag::Div, "pj-bar");
			text(
				doc,
				status,
				"pj-label",
				&tr!("mint_build.package_size", n = count, bytes = package.size),
			);
			if !p.skipped.is_empty() {
				text(doc, status, "pj-note", &tr!("mint_build.skip", n = p.skipped.len()));
			}
			if let Some(dir) = review.folder() {
				let path = dir.join(format!("mint-build-{}", review.run_id));
				text(
					doc,
					body,
					"pj-path pj-receive-path",
					&tr!("mint_build.return_path", path = path.to_string_lossy().as_ref()),
				);
			}
			text(doc, body, "pj-note", &tr!("mint_build.warning"));
			let bar = node(doc, body, Tag::Div, "pj-bar pj-commit");
			let (back, values) = (self.clone(), o.clone());
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.form(doc, Some(index), &values)
			});
			if !o.artifacts.is_empty() {
				let (change, item) = (self.clone(), review.clone());
				let label = if review.folder().is_some() {
					tr!("mint_build.change_folder")
				} else {
					tr!("mint_build.receive")
				};
				button(doc, bar, "pj-receive", &label, move |doc| {
					change.choose_folder(doc, index, item.clone())
				});
			}
			let next = ui.clone();
			let action = if review.verified_upload().is_some() {
				tr!("mint_build.verify_run")
			} else {
				tr!("mint_build.run")
			};
			button(doc, bar, "pj-run-build accent", &action, move |doc| {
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
