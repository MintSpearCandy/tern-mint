//! A rail button is always addressed to the foreground terminal. It never
//! inherits a previous batch selection or a pinned target in the library.
mod helper;

use std::rc::Rc;

use snippets::quick::Settings;

use super::*;
use crate::view::stage;

struct Input {
	target:   Target,
	epoch:    u64,
	library:  Library,
	snapshot: Option<Settings>,
	entry:    Option<Entry>,
	send:     bool,
}

fn checked_text(s: &str) -> bool {
	!s.trim().is_empty() && s.len() <= 4096 && s.split('\n').all(snippets::safe)
}

fn one_line_required(value: &str, send: bool, helper: bool) -> bool {
	value.contains('\n') && (send || helper)
}

fn ready(app: &Tern) -> Option<Target> {
	let target = Target::capture(app)?;
	let term = app.session.pane(target.pane)?.term.as_ref()?;
	crate::daemon::wire::Broadcast::start_ready(term).then_some(target)
}

pub(super) fn confirmed(
	app: &mut Tern,
	target: Target,
	epoch: u64,
	library: Library,
	entry: Entry,
	send: bool,
	value: &str,
) -> Result {
	Input { target, epoch, library, entry: Some(entry), snapshot: None, send }.submit(app, value)
}

fn unresolved(s: &str) -> bool {
	s.split_once("{{")
		.is_some_and(|(_, value)| value.contains("}}"))
}

pub(in crate::view) fn review(s: &str, send: bool) -> bool {
	if s.contains('\n') || unresolved(s) {
		return true;
	}
	if !send {
		return false;
	}
	let lower = s.to_lowercase();
	let mut words = lower.split_whitespace().peekable();
	while let Some(word) = words.next() {
		if word == "git" && words.peek() == Some(&"clean") {
			return true;
		}
	}
	lower
		.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
		.any(|t| {
			matches!(
				t,
				"reboot"
					| "halt"
					| "poweroff"
					| "shutdown"
					| "rm"
					| "rmdir"
					| "del"
					| "erase"
					| "mkfs"
					| "format"
					| "dd"
					| "restart"
					| "reset"
					| "remove-item"
					| "stop-service"
					| "restart-service"
					| "restart-computer"
					| "stop-computer"
					| "rd"
					| "taskkill"
			)
		})
}

impl Input {
	fn matches(&self, app: &Tern) -> bool {
		self.epoch == focus_epoch(&app.ui)
			&& !app.session.is_locked(app.session.space)
			&& ready(app).as_ref() == Some(&self.target)
	}

	fn submit(&self, app: &mut Tern, value: &str) -> Result {
		if self.entry.is_some() {
			self.library.current()?;
		}
		if let Some(snapshot) = &self.snapshot {
			snapshot.current()?;
		}
		if !checked_text(value) {
			return Err(tr!("snips.invalid").into_owned());
		}
		app.stage.reclaim_terms(&mut app.session);
		let journal = history::Journal::for_library(&mut app.ui, &self.library);
		let tag = self.entry.as_ref().and_then(|e| self.library.action_tag(e));
		if !self.matches(app) {
			journal.single(self.send, false, tag);
			return Err(tr!("snips.blocked").into_owned());
		}
		let helper = app
			.session
			.pane(self.target.pane)
			.is_some_and(|p| p.mint_channel.is_some());
		// Never queue a second line: the first could open an authentication
		// prompt before the rest of a single PTY write is consumed.
		if one_line_required(value, self.send, helper) {
			return Err(tr!("workbench.select_line").into_owned());
		}
		if helper {
			return helper::dispatch(app, self, value, journal, tag);
		}
		let Some(term) = app
			.session
			.pane_mut(self.target.pane)
			.and_then(|p| p.term.as_mut())
		else {
			return Err(tr!("snips.blocked").into_owned());
		};
		// Filling a multi-line field must never silently submit its first line.
		if value.contains('\n') {
			if !term.screen().bracketed_paste() {
				return Err(tr!("workbench.single_line").into_owned());
			}
			term.paste(value, Vec::new());
		} else {
			let mut bytes = value.as_bytes().to_vec();
			if self.send {
				bytes.push(b'\r')
			}
			term.write(&bytes);
		}
		journal.single(self.send, true, tag);
		Ok(())
	}
}

pub(in crate::view) fn invoke(
	app: &mut Tern,
	library: Library,
	saved: Option<(Settings, usize)>,
	draft: String,
	send: bool,
) -> Result {
	app.stage.reclaim_terms(&mut app.session);
	let Some(target) = ready(app) else {
		let message = if app.session.focused().is_some_and(|p| {
			p.mint_channel.is_some() && !crate::view::mint_channels::input_ready(app, p.id)
		}) {
			tr!("workbench.wait_login")
		} else if Target::capture(app).is_some() {
			tr!("workbench.busy")
		} else {
			tr!("snips.blocked")
		};
		return Err(message.into_owned());
	};
	let (entry, snapshot, value, params) = if let Some((settings, index)) = saved {
		let e = library.rows.get(index).ok_or(tr!("snips.changed"))?;
		let keys = e.params()?;
		let text = if keys.is_empty() {
			e.expand(&[])?
		} else {
			e.text.clone()
		};
		(Some(e.clone()), Some(settings), text, keys)
	} else {
		let text = draft
			.replace("\r\n", "\n")
			.trim_end_matches('\n')
			.to_owned();
		if !checked_text(&text) {
			return Err(tr!("snips.invalid").into_owned());
		}
		(None, None, text, Vec::new())
	};
	let action =
		Rc::new(Input { target, epoch: focus_epoch(&app.ui), library, snapshot, entry, send });
	if params.is_empty()
		&& !review(&value, send)
		&& !app.session.focused().is_some_and(|p| p.is_agent())
	{
		action.submit(app, &value)?;
		finish(app);
		return Ok(());
	}
	let title = action
		.entry
		.as_ref()
		.map(|e| e.name.clone())
		.unwrap_or_else(|| tr!("workbench.draft").into_owned());
	let dialog = Dialog::new(title)
		.subtitle(action.target.label())
		.dismiss_on_backdrop()
		.no_cancel()
		.open(&mut app.ui, app.regions.panel);
	let doc = &mut app.ui;
	doc.add_classes(dialog.layer, "tn-mint-snippets ms-direct ms-quick-review");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	let editing = !params.is_empty();
	let params = params.into_iter().map(|key| (key, String::new())).collect();
	present(doc, dialog, action, value, params, editing);
	Ok(())
}

// Preserve the values for Back, but never send while any parameter is
// editable. A newly expanded command requires its own explicit confirmation.
fn present(
	doc: &mut Document,
	dialog: DialogHandle,
	action: Rc<Input>,
	value: String,
	params: Vec<(String, String)>,
	editing: bool,
) {
	dialog.set_error(doc, None);
	doc.toggle_class(dialog.layer, "many", editing && params.len() > 1);
	dialog.set_body(doc, |doc, body| {
		let mut fields = Vec::new();
		if editing {
			if let Some(entry) = &action.entry {
				text(doc, body, "ms-code", &entry.text);
			}
			for (key, prior) in &params {
				text(doc, body, "ms-meta", key);
				fields.push((key.clone(), field(doc, body, "ms-param", key, prior)));
			}
			if let Some((_, n)) = fields.first() {
				doc.focus(*n)
			}
		} else {
			text(doc, body, "ms-code", &value);
			text(doc, body, "ms-meta", &tr!("snips.check"));
			if action.entry.is_none() && unresolved(&value) {
				text(doc, body, "ms-meta", &tr!("workbench.literal"));
			}
		}
		let bar = part(doc, body, "ms-row");
		doc.add_class(bar, "ms-quick-actions");
		let cancel = doc.create(Tag::Button);
		doc.add_classes(cancel, "btn sm ghost mw-cancel");
		doc.append_text(cancel, &tr!("mint_settings.cancel"));
		doc.append(bar, cancel);
		doc.on_event(cancel, EventKind::Click, move |doc, e| {
			e.stop();
			dialog.close(doc);
		});
		if !editing && one_line_required(&value, action.send, false) {
			dialog.set_error(doc, Some(&tr!("workbench.select_line")));
			return;
		}
		if !editing && !params.is_empty() {
			let back = doc.create(Tag::Button);
			doc.add_classes(back, "btn sm ghost mw-back");
			doc.append_text(back, &tr!("snips.back"));
			doc.append(bar, back);
			let input = action.clone();
			let original = params.clone();
			doc.on_event(back, EventKind::Click, move |doc, e| {
				e.stop();
				present(doc, dialog, input.clone(), String::new(), original.clone(), true);
			});
		}
		let label = if editing {
			tr!("snips.preview")
		} else if action.send {
			tr!("workbench.send")
		} else {
			tr!("workbench.fill")
		};
		let confirm = doc.create(Tag::Button);
		doc.add_classes(
			confirm,
			if editing {
				"btn sm accent mw-preview-input"
			} else {
				"btn sm accent mw-confirm"
			},
		);
		doc.append_text(confirm, &label);
		doc.append(bar, confirm);
		doc.set_state(doc.root(), VisibleApproval { owner: bar, dialog });
		reactive::install::<Approval>(doc, bar, (dialog, action.target.pane));
		doc.on_event(confirm, EventKind::Click, move |doc, e| {
			e.stop();
			if editing {
				let args = fields
					.iter()
					.map(|(key, n)| (key.clone(), doc.input_value(*n).to_owned()))
					.collect::<Vec<_>>();
				let Some(entry) = action.entry.as_ref() else {
					return;
				};
				match entry.expand(&args) {
					Err(err) => dialog.set_error(doc, Some(&err)),
					Ok(cmd) => present(doc, dialog, action.clone(), cmd, args, false),
				}
				return;
			}
			if let Some(entry) = &action.entry {
				match entry.expand(&params) {
					Ok(cmd) if cmd == value => {},
					_ => {
						dialog.set_error(doc, Some(&tr!("snips.changed")));
						return;
					},
				}
			}
			let action = action.clone();
			let value = value.clone();
			defer(doc, move |app| {
				if !app.ui.contains(confirm) || !dialog.is_open(&app.ui) {
					return;
				}
				match action.submit(app, &value) {
					Err(e) => dialog.set_error(&mut app.ui, Some(&e)),
					Ok(()) => {
						dialog.close(&mut app.ui);
						finish(app)
					},
				}
			})
		});
	});
}

fn finish(app: &mut Tern) {
	app.ui.blur();
	stage::focus_grid(app);
	app.render();
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn never_queue_a_second_command_after_a_password_prompt() {
		for helper in [false, true] {
			assert!(one_line_required("sudo -i\npwd", true, helper));
			assert!(!one_line_required("pwd", true, helper));
		}
		assert!(one_line_required("echo a\necho b", false, true));
		assert!(!one_line_required("echo a\necho b", false, false));
	}

	#[test]
	fn scratch_allows_text_and_line_breaks_but_no_terminal_controls() {
		assert!(checked_text("echo 设备\npwd"));
		for bad in ["", " \n ", "echo hi\rreboot", "echo \x1b[A", "echo \u{202e}bad", "\0"] {
			assert!(!checked_text(bad))
		}
		assert!(!checked_text(&"X".repeat(4097)));
	}
	#[test]
	fn line_breaks_and_device_restarts_have_a_review_step() {
		for cmd in [
			"reboot",
			"sudo /bin/rm -r x",
			"systemctl restart service",
			"Restart-Service X",
			"git clean -xdf",
			"Restart-Computer",
			"rd /s named",
		] {
			assert!(review(cmd, true));
			assert!(!review(cmd, false))
		}
		assert!(review("pwd\nls", false));
		assert!(review("echo {{device}}", false));
		assert!(!review("echo firmware", true));
	}
}
