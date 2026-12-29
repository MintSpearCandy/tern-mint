//! A deliberate capture of the selected terminal's visible rows. No second
//! stream reader, background recording or persistent transcript.
use std::{io::Write, path::Path};

use stencil_window::system::{DialogResult, FileFilter, SaveDialog};

use super::*;

pub(super) fn draw(app: &mut Tern, body: NodeId) {
	let row = head(&mut app.ui, body, &tr!("workbench.log"));
	gap(&mut app.ui, row);
	let reload = |app: &mut Tern, _| refresh(app);
	app.stage.reclaim_terms(&mut app.session);
	let address = Address::focused(app);
	let terminal = app.session.focused().and_then(|p| p.term.as_ref());
	let Some((address, term)) = address
		.zip(terminal)
		.filter(|(a, t)| mint_channels::input_ready(app, a.pane) && !t.password_input())
	else {
		icon(&mut app.ui, row, "mw-refresh", Icon::Refresh, &tr!("workbench.reload"), reload);
		text(&mut app.ui, body, "mw-note", &tr!("workbench.no_screen"));
		return;
	};
	let output = visible_rows(term.screen());
	let doc = &mut app.ui;
	let field = doc.create(Tag::Textarea);
	doc.add_class(field, "mw-output");
	doc.set_attr(field, "readonly", true);
	doc.set_attr(field, "spellcheck", "false");
	doc.set_attr(field, "aria-label", tr!("workbench.log").into_owned());
	doc.append(body, field);
	doc.set_input_value(field, &output);
	doc.select_input_range(field, 0, 0);
	text(doc, body, "mw-note", &tr!("workbench.snapshot"));
	if !output.is_empty() {
		icon(doc, row, "mw-copy", Icon::Copy, &tr!("workbench.copy"), move |app, _| {
			if Address::focused(app) == Some(address) {
				copy_field(app, field);
			}
		});
		icon(doc, row, "mw-export", Icon::Download, &tr!("workbench.export"), move |app, _| {
			export(app, address, field);
		});
	}
	icon(doc, row, "mw-refresh", Icon::Refresh, &tr!("workbench.reload"), reload);
}

fn visible_rows(screen: &stencil_term::Screen) -> String {
	let first = -(screen.display_offset() as i64);
	let mut out = String::new();
	for row in first..first + i64::from(screen.rows()) {
		for run in screen.runs_at_range(row) {
			out.push_str(&run.text);
		}
		out.truncate(out.trim_end_matches(' ').len());
		out.push('\n');
	}
	out.truncate(out.trim_end_matches('\n').len());
	out
}

fn export(app: &mut Tern, target: Address, field: NodeId) {
	if Address::focused(app) != Some(target) {
		return;
	}
	let dialog = SaveDialog {
		name: Some("terminal.txt".into()),
		filters: vec![FileFilter { name: "TXT".into(), extensions: vec!["txt".into()] }],
		..SaveDialog::default()
	};
	app.system
		.save_dialog_then(dialog, move |app: &mut Tern, result| {
			let DialogResult::Save(Some(path)) = result else {
				return;
			};
			if !app.ui.contains(field) || Address::focused(app) != Some(target) {
				return error(app, &tr!("core.commands.mint_target_changed"));
			}
			let data = app.ui.input_value(field).to_owned();
			let (tx, rx) = flume::bounded(1);
			let wake = app.ui.receive(app.stage.root(), rx, |doc, ok: bool| {
				if ok {
					stencil_kit::toast(doc, &tr!("workbench.exported"), "");
				} else {
					defer(doc, |app| error(app, &tr!("workbench.export_failed")));
				}
			});
			if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
				if tx
					.send(save(dunce::simplified(&path), &data).is_some())
					.is_ok()
				{
					wake.wake();
				}
			})
			.is_err()
			{
				error(app, &tr!("workbench.export_failed"));
			}
		});
}

fn save(path: &Path, data: &str) -> Option<()> {
	crate::mint_store::local(path).ok()?;
	if !path.extension()?.eq_ignore_ascii_case("txt") {
		return None;
	}
	let mut file = tempfile::NamedTempFile::new_in(path.parent()?).ok()?;
	file.write_all(data.as_bytes()).ok()?;
	file.as_file().sync_all().ok()?;
	file.persist_noclobber(path).ok()?;
	Some(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn snapshot_uses_only_the_visible_screen_and_preserves_layout() {
		let mut screen = stencil_term::Screen::new(24, 4);
		screen.feed(b"offscreen\r\n  one  \r\n\r\n\x1b[31mtwo\x1b[0m\r\n");
		assert_eq!(visible_rows(&screen), "  one\n\ntwo");
	}

	#[test]
	fn export_never_replaces_a_file_or_writes_a_script() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("log.txt");
		assert!(save(&path, "one").is_some());
		assert!(save(&path, "two").is_none());
		assert_eq!(std::fs::read_to_string(path).unwrap(), "one");
		assert!(save(&dir.path().join("test.cmd"), "data").is_none());
	}
}
