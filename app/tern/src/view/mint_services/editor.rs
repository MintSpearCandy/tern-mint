//! Inline editing and per-file review. Neither path dispatches a start.
use stencil_window::system::Pick;

use super::*;

fn input(
	doc: &mut Document,
	form: NodeId,
	class: &str,
	label: &str,
	value: &str,
	pick: Option<Pick>,
) -> NodeId {
	text(doc, form, "ms-label", label);
	let row = part(doc, form, "ms-field-row");
	let id = field(doc, row, class, label, value);
	if let Some(pick) = pick {
		let title = label.to_owned();
		button(doc, row, "ms-browse", &tr!("mint_services.browse"), Some(Icon::Folder), move |app| {
			let filters = if pick == Pick::Files {
				vec![FileFilter { name: "EXE".into(), extensions: vec!["exe".into()] }]
			} else {
				vec![]
			};
			let dialog =
				OpenDialog { title: Some(title.clone()), pick, filters, ..Default::default() };
			app.system
				.open_dialog_then(dialog, move |app: &mut Tern, result| {
					if app.ui.contains(id)
						&& let DialogResult::Open { files, .. } = result
						&& let [file] = files.as_slice()
						&& let Some(value) = file.to_str()
					{
						app.ui.set_input_value(id, value);
					}
				});
		});
	}
	id
}

impl Panel {
	fn form(self: &Rc<Self>, doc: &mut Document, title: &str) -> NodeId {
		self.message(doc, "");
		clear(doc, self.body);
		let bar = part(doc, self.body, "ms-head");
		let p = self.clone();
		button(doc, bar, "ms-back", &tr!("mint_services.back"), Some(Icon::ArrowLeft), move |app| {
			p.reload(app)
		});
		text(doc, bar, "ms-title", title);
		part(doc, self.body, "ms-form")
	}

	pub(super) fn edit(self: &Rc<Self>, app: &mut Tern, old: Option<Entry>) {
		if old.as_ref().is_some_and(|e| {
			e.spec.distro.is_some() && temporary::occupied(&app.session, &e.spec.name)
		}) {
			self.message(&mut app.ui, &tr!("mint_services.locate"));
			return;
		}
		let doc = &mut app.ui;
		let title = if old.is_some() {
			tr!("mint_services.edit")
		} else {
			tr!("mint_services.new")
		};
		let form = self.form(doc, &title);
		let spec = old.as_ref().map(|e| e.spec.clone()).unwrap_or_default();
		let is_wsl = Rc::new(Cell::new(spec.distro.is_some()));
		let target = old.is_none().then(|| {
			let target = doc.mount_component::<Segmented>(
				form,
				Segmented::default()
					.class("mode-seg sm ms-target")
					.option("windows", "Windows")
					.option("wsl", "WSL")
					.value("windows"),
			);
			doc.set_attr(target, "aria-label", tr!("mint_services.target").into_owned());
			target
		});
		let name = input(doc, form, "ms-id", &tr!("mint_services.name"), &spec.name, None);
		if old.is_some() {
			doc.set_attr(name, "disabled", true);
		}
		let windows = part(doc, form, "ms-target-fields");
		let program = input(
			doc,
			windows,
			"ms-program",
			&tr!("mint_services.program"),
			&spec.program.to_string_lossy(),
			Some(Pick::Files),
		);
		let cwd = input(
			doc,
			windows,
			"ms-cwd",
			&tr!("mint_services.cwd"),
			&spec.cwd.to_string_lossy(),
			Some(Pick::Directories),
		);
		let args =
			input(doc, windows, "ms-args", &tr!("mint_services.args"), &spec.args.join("\n"), None);
		let port = input(
			doc,
			windows,
			"ms-port",
			&tr!("mint_services.port"),
			&spec.port.map(|p| p.to_string()).unwrap_or_default(),
			None,
		);
		let linux = part(doc, form, "ms-target-fields");
		let distro = input(
			doc,
			linux,
			"ms-distro",
			&tr!("mint_services.distro"),
			spec.distro.as_deref().unwrap_or_default(),
			None,
		);
		if old.is_some() {
			doc.set_attr(distro, "disabled", true);
		}
		doc.set_attr(distro, "placeholder", tr!("mint_services.distro_hint").into_owned());
		let linux_cwd = input(
			doc,
			linux,
			"ms-linux-cwd",
			&tr!("mint_services.linux_cwd"),
			&spec.cwd.to_string_lossy(),
			None,
		);
		let linux_program = input(
			doc,
			linux,
			"ms-linux-program",
			&tr!("mint_services.linux_program"),
			&spec.program.to_string_lossy(),
			None,
		);
		let linux_args = input(
			doc,
			linux,
			"ms-linux-args",
			&tr!("mint_services.args"),
			&spec.args.join("\n"),
			None,
		);
		doc.add_class(linux_args, "ms-args");
		text(doc, linux, "ms-muted", &tr!("mint_services.wsl_scope"));
		text(doc, form, "ms-muted", &tr!("mint_services.no_secret"));
		doc.toggle_class(windows, "ms-hidden", is_wsl.get());
		doc.toggle_class(linux, "ms-hidden", !is_wsl.get());
		if let Some(target) = target {
			let current = is_wsl.clone();
			doc.on_action::<SegmentedAction>(target, move |doc, action| {
				let SegmentedAction::Select(value) = action;
				let wsl = value == "wsl";
				current.set(wsl);
				doc.toggle_class(windows, "ms-hidden", wsl);
				doc.toggle_class(linux, "ms-hidden", !wsl);
				true
			});
		}
		let foot = part(doc, self.body, "ms-actions");
		let p = self.clone();
		let save = button(doc, foot, "ms-save", &tr!("mint_services.save"), None, move |app| {
			if !p.current(app) {
				return;
			}
			let take = |id| app.ui.input_value(id).trim().to_owned();
			let name = take(name);
			let wsl = is_wsl.get();
			if wsl && old.is_some() && temporary::occupied(&app.session, &name) {
				return p.message(&mut app.ui, &tr!("mint_services.locate"));
			}
			let raw = app.ui.input_value(if wsl { linux_args } else { args });
			let args = if raw == spec.args.join("\n") {
				spec.args.clone()
			} else if raw.is_empty() {
				vec![]
			} else {
				raw.split('\n').map(str::to_owned).collect()
			};
			let mut item = Spec {
				log: if old.is_some() {
					spec.log.clone()
				} else {
					name.clone()
				},
				name: name.clone(),
				distro: wsl.then(|| app.ui.input_value(distro).to_owned()),
				program: if wsl {
					app.ui.input_value(linux_program).into()
				} else {
					take(program).into()
				},
				cwd: if wsl {
					app.ui.input_value(linux_cwd).into()
				} else {
					take(cwd).into()
				},
				args,
				port: None,
			};
			let port = take(port);
			if !wsl && !port.is_empty() {
				let Some(n) = port.parse::<u16>().ok().filter(|&n| n > 0) else {
					return p.message(&mut app.ui, &tr!("mint_services.invalid_port"));
				};
				item.port = Some(n);
			}
			let old = old.clone();
			p.work(
				app,
				move || services::save(old, Some(item)),
				move |panel, app, rows| {
					app.ui.set_input_value(panel.search, "");
					panel.selected.replace(name);
					panel.loaded(app, rows);
				},
			);
		});
		doc.add_class(save, "accent");
	}

	pub(super) fn remove(self: &Rc<Self>, app: &mut Tern, item: Entry) {
		let p = self.clone();
		ask(app, &tr!("mint_services.delete"), &description(&item.spec), move |app| {
			if item.spec.distro.is_some() && temporary::occupied(&app.session, &item.spec.name) {
				p.message(&mut app.ui, &tr!("mint_services.locate"));
				return;
			}
			if p.current(app) {
				p.work(
					app,
					move || services::save(Some(item), None),
					|panel, app, rows| panel.loaded(app, rows),
				);
			}
		});
	}

	pub(super) fn source(self: &Rc<Self>, app: &mut Tern, path: PathBuf) {
		let doc = &mut app.ui;
		let form = self.form(doc, &tr!("mint_services.import"));
		text(doc, form, "ms-muted", &tr!("mint_services.import_hint"));
		let bar = part(doc, form, "ms-field-row");
		let field =
			field(doc, bar, "ms-source", &tr!("mint_services.source"), &path.to_string_lossy());
		doc.set_attr(field, "placeholder", tr!("mint_services.source").into_owned());
		doc.on_event(field, EventKind::Input, move |doc, _| {
			for child in doc.children(form).to_vec().into_iter().skip(2) {
				doc.remove(child);
			}
		});
		let p = self.clone();
		button(doc, bar, "ms-browse", &tr!("mint_services.browse"), Some(Icon::Folder), move |app| {
			let p = p.clone();
			browse(app, None, move |app, path| {
				if app.ui.contains(field) {
					p.source(app, path)
				}
			});
		});
		let p = self.clone();
		button(doc, bar, "ms-preview", &tr!("mint_services.preview"), None, move |app| {
			let path = PathBuf::from(app.ui.input_value(field).trim());
			p.preview(app, form, path);
		});
		if !path.as_os_str().is_empty() {
			self.preview(app, form, path);
		}
	}

	fn preview(self: &Rc<Self>, app: &mut Tern, form: NodeId, path: PathBuf) {
		for child in app.ui.children(form).to_vec().into_iter().skip(2) {
			app.ui.remove(child);
		}
		self.work(
			app,
			move || services::preview(path),
			move |panel, app, review| {
				let doc = &mut app.ui;
				if !doc.contains(form) {
					return;
				}
				let review = std::sync::Arc::new(review);
				for (index, row) in review.rows.iter().enumerate() {
					let group = part(doc, form, "ms-candidate");
					text(doc, group, "ms-muted", &row.path.to_string_lossy());
					match &row.result {
						Err(message) => {
							text(doc, group, "ms-error", message);
						},
						Ok(entry) => {
							text(doc, group, "ms-command", &description(&entry.spec));
							let name = entry.spec.name.clone();
							let p = panel.clone();
							let reviewed = review.clone();
							let multiple = reviewed.rows.len() > 1;
							let detail = format!(
								"{}\n{}\n{}",
								tr!("mint_services.import_hint"),
								row.path.display(),
								description(&entry.spec)
							);
							button(doc, group, "ms-copy", &tr!("mint_services.copy"), None, move |app| {
								let p = p.clone();
								let reviewed = reviewed.clone();
								let name = name.clone();
								ask(app, &tr!("mint_services.copy"), &detail, move |app| {
									if p.current(app) && app.ui.contains(group) {
										let path = reviewed.path.clone();
										p.work(
											app,
											move || services::import(&reviewed, index),
											move |panel, app, rows| {
												panel.selected.replace(name);
												app.ui.set_input_value(panel.search, "");
												panel.loaded(app, rows);
												if multiple {
													panel.source(app, path);
												}
											},
										);
									}
								});
							});
						},
					}
				}
			},
		);
	}
}
