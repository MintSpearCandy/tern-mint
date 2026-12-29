//! A rail button is always addressed to the foreground terminal. It never
//! inherits a previous batch selection or a pinned target in the library.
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

fn review(s: &str, send: bool) -> bool {
	if s.contains('\n') {
		return true;
	}
	if !send {
		return false;
	}
	let lower = s.to_lowercase();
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
			)
		})
}

impl Input {
	fn matches(&self, app: &Tern) -> bool {
		self.epoch == focus_epoch(&app.ui)
			&& !app.session.is_locked(app.session.space)
			&& Target::capture(app).as_ref() == Some(&self.target)
	}

	fn submit(&self, app: &mut Tern, value: &str) -> Result {
		if let Some(snapshot) = &self.snapshot {
			self.library.current()?;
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
		let Some(term) = app
			.session
			.pane_mut(self.target.pane)
			.and_then(|p| p.term.as_mut())
		else {
			return Err(tr!("snips.blocked").into_owned());
		};
		// Filling a multi-line field must never silently submit its first line.
		if value.contains('\n') && !self.send {
			if !term.screen().bracketed_paste() {
				return Err(tr!("workbench.single_line").into_owned());
			}
			term.paste(value, Vec::new());
		} else {
			let mut bytes = value.replace('\n', "\r").into_bytes();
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
	let target = Target::capture(app).ok_or(tr!("snips.blocked"))?;
	if app.session.is_locked(app.session.space) {
		return Err(tr!("snips.blocked").into_owned());
	}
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
	if params.is_empty() && !review(&value, send) {
		action.submit(app, &value)?;
		finish(app);
		return Ok(());
	}
	let label = if send {
		tr!("workbench.send")
	} else {
		tr!("workbench.fill")
	};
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
	doc.add_class(dialog.layer, "tn-mint-snippets");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	dialog.set_body(doc, |doc, body| {
		text(doc, body, "ms-code", &value);
		let mut fields = Vec::new();
		for param in params {
			text(doc, body, "ms-meta", &param);
			let node = field(doc, body, "ms-param", &param, "");
			fields.push((param, node));
		}
		if let Some((_, n)) = fields.first() {
			doc.focus(*n)
		}
		let bar = part(doc, body, "ms-row");
		let cancel = doc.create(Tag::Button);
		doc.add_classes(cancel, "btn sm ghost mw-cancel");
		doc.append_text(cancel, &tr!("mint_settings.cancel"));
		doc.append(bar, cancel);
		doc.on_event(cancel, EventKind::Click, move |doc, e| {
			e.stop();
			dialog.close(doc);
		});
		let confirm = doc.create(Tag::Button);
		doc.add_classes(confirm, "btn sm accent mw-confirm");
		doc.append_text(confirm, &label);
		doc.append(bar, confirm);
		doc.set_state(doc.root(), VisibleApproval { owner: bar, dialog });
		reactive::install::<Approval>(doc, bar, (dialog, action.target.pane));
		doc.on_event(confirm, EventKind::Click, move |doc, e| {
			e.stop();
			let args = fields
				.iter()
				.map(|(key, n)| (key.clone(), doc.input_value(*n).to_owned()))
				.collect::<Vec<_>>();
			let value = match action
				.entry
				.as_ref()
				.map(|entry| entry.expand(&args))
				.transpose()
			{
				Ok(text) => text.unwrap_or_else(|| value.clone()),
				Err(err) => {
					dialog.set_error(doc, Some(&err));
					return;
				},
			};
			let action = action.clone();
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
	Ok(())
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
	fn scratch_allows_text_and_line_breaks_but_no_terminal_controls() {
		assert!(checked_text("echo 设备\npwd"));
		for bad in ["", " \n ", "echo hi\rreboot", "echo \x1b[A", "echo \u{202e}bad", "\0"] {
			assert!(!checked_text(bad))
		}
		assert!(!checked_text(&"X".repeat(4097)));
	}
	#[test]
	fn line_breaks_and_device_restarts_have_a_review_step() {
		for cmd in ["reboot", "sudo /bin/rm -r x", "systemctl restart service", "Restart-Service X"] {
			assert!(review(cmd, true));
			assert!(!review(cmd, false))
		}
		assert!(review("pwd\nls", false));
		assert!(!review("echo firmware", true));
	}
}
