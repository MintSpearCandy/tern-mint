//! Native local terminal templates. Each field is exactly one argument,
//! including leading/trailing whitespace and intentionally empty arguments.
use super::*;

impl Form<'_> {
	pub(super) fn terminal_heading(&mut self) {
		let header = part(self.doc, self.sec, "tn-mint-general");
		self.doc.add_class(header, "tn-mint-terminal-header");
		let prefs = self.prefs;
		caption(self.doc, header, "tn-mint-label", &tr!("mint_local.process"));
		button(self.doc, header, "tn-mint-try", &tr!("mint_local.try"), move |doc| {
			temporary(doc, prefs)
		});
	}

	pub(super) fn local_terminal(&mut self) {
		let kind = self.target.value.kind;
		match kind {
			Kind::Shell => {
				let ctl = self.choices(&tr!("mint_local.shell"));
				for (class, label, program) in [
					("tn-mint-powershell", "Windows PowerShell", "powershell.exe"),
					("tn-mint-pwsh", "PowerShell 7", "pwsh.exe"),
					("tn-mint-cmd", "cmd", "cmd.exe"),
				] {
					self.choice(ctl, class, label, self.target.value.host == program, move |d| {
						program.clone_into(&mut d.current.value.host)
					});
				}
			},
			Kind::Wsl => {
				self.field(
					"tn-mint-distro",
					&tr!("mint_local.distro"),
					&tr!("mint_local.distro_hint"),
					|t| &mut t.value.distro,
				);
				self.field("tn-mint-program", &tr!("mint_local.linux_program"), "", |t| {
					&mut t.value.host
				});
				self.field(
					"tn-mint-cwd",
					&tr!("mint_local.linux_dir"),
					&tr!("mint_local.linux_hint"),
					|t| &mut t.value.cwd,
				);
			},
			Kind::Cli => self.file(
				"tn-mint-program",
				&tr!("mint_local.program"),
				&tr!("mint_local.cli_hint"),
				|t| &mut t.value.host,
			),
			_ => return,
		}
		if kind != Kind::Wsl {
			self.file("tn-mint-cwd", &tr!("mint_local.directory"), &tr!("mint_local.home"), |t| {
				&mut t.value.cwd
			});
		}
		if kind != Kind::Shell {
			self.arguments();
		}
	}

	fn arguments(&mut self) {
		let prefs = self.prefs;
		let args = part(self.doc, self.sec, "tn-mint-item");
		caption(self.doc, args, "tn-mint-label", &tr!("mint_local.args"));
		for (i, value) in self.target.value.args.iter().enumerate() {
			let field = part(self.doc, args, "tn-mint-field");
			let label = format!("{} {}", tr!("mint_local.argument"), i + 1);
			caption(self.doc, field, "tn-mint-index", &(i + 1).to_string());
			let input = text_input(self.doc, field, "tn-mint-arg", &label, value);
			self.doc.add_class(input, &format!("tn-mint-arg-{i}"));
			self
				.doc
				.set_attr(input, "placeholder", tr!("mint_local.empty").into_owned());
			self.doc.on_event(input, EventKind::Input, move |doc, _| {
				with_model(doc, prefs, |m| {
					if let Screen::Edit(d) = &mut m.mint.screen
						&& let Some(value) = d.current.value.args.get_mut(i)
					{
						doc.input_value(input).clone_into(value);
					}
				});
			});
			let remove =
				button(self.doc, field, "tn-mint-remove-arg", &tr!("mint_local.remove"), move |doc| {
					let focus = with_model(doc, prefs, |m| {
						let Screen::Edit(d) = &mut m.mint.screen else {
							return String::new();
						};
						let args = &mut d.current.value.args;
						args.remove(i);
						if args.is_empty() {
							"tn-mint-add-arg".into()
						} else {
							format!("tn-mint-arg-{}", i.min(args.len() - 1))
						}
					});
					rebuild(doc, prefs, &focus);
				});
			self
				.doc
				.set_attr(remove, "aria-label", format!("{} {label}", tr!("mint_local.remove")));
		}
		if self.target.value.args.len() < mint_store::MAX_TERMINAL_ARGS {
			let field = part(self.doc, args, "tn-mint-field");
			button(self.doc, field, "tn-mint-add-arg", &tr!("mint_local.add"), move |doc| {
				let index = with_model(doc, prefs, |m| {
					let Screen::Edit(d) = &mut m.mint.screen else {
						return None;
					};
					let args = &mut d.current.value.args;
					let index = args.len();
					args.push(String::new());
					Some(index)
				});
				if let Some(index) = index {
					rebuild(doc, prefs, &format!("tn-mint-arg-{index}"));
				}
			});
		}
		caption(self.doc, args, "tn-mint-help", &tr!("mint_local.plain"));
	}
}

fn temporary(doc: &mut Document, prefs: Prefs) {
	let Some((handle, mut entry)) = with_model(doc, prefs, |m| {
		let Screen::Edit(d) = &m.mint.screen else {
			return None;
		};
		Some((m.mint.dialog?, d.current.value.clone()))
	}) else {
		return;
	};
	if !entry.kind.local_terminal() || !handle.is_open(doc) {
		return;
	}
	entry.id.clear();
	if entry.name.trim().is_empty() {
		entry.name = match entry.kind {
			Kind::Cli => std::path::Path::new(&entry.host)
				.file_name()
				.and_then(|s| s.to_str())
				.unwrap_or("CLI")
				.into(),
			Kind::Wsl => entry.distro.clone(),
			_ => entry.host.clone(),
		};
	}
	handle.set_error(doc, None);
	defer(doc, move |app| {
		if !handle.is_open(&app.ui) {
			return;
		}
		let target = mint_blocks::Target::capture(app);
		background(
			&mut app.ui,
			handle.card,
			move || {
				let entry = mint_store::quick(entry)?;
				let plan = entry.terminal_plan()?;
				Ok((entry, plan))
			},
			move |doc, result| {
				if !handle.is_open(doc) {
					return;
				}
				match result {
					Err(message) => handle.set_error(doc, Some(&message)),
					Ok((entry, plan)) => defer(doc, move |app| {
						if handle.is_open(&app.ui) {
							mint_blocks::preview_terminal(app, target, entry, plan, Some(handle));
						}
					}),
				}
			},
		);
	});
}
