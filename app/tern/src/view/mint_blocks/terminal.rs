//! Explicitly approve a single native process. An edit or a different
//! foreground session invalidates the approval, including during resolution.
use stencil_kit::DialogHandle;
use stencil_window::system::{DialogResult, MessageBox, MessageKind};

use super::*;
use crate::mint_store::projects::{self, Identity, Launch};

pub(in crate::view) fn preview_terminal(
	app: &mut Tern,
	target: Target,
	entry: Connection,
	plan: Launch,
	editor: Option<DialogHandle>,
) {
	let Some(space) = Identity::capture(&app.session).filter(|s| !s.locked && target.matches(app))
	else {
		return error(app, &tr!("core.commands.mint_target_changed"));
	};
	let mut details = format!("{}\n{}\n{}", space.name, plan.root.display(), plan.exe.display());
	for (i, arg) in plan.args.iter().enumerate() {
		details.push_str(&format!("\n[{}] {arg:?}", i + 1));
	}
	let mut buttons = vec![tr!("stage.ask.cancel").into_owned(), tr!("mint_local.run").into_owned()];
	if editor.is_some() {
		buttons.push(tr!("mint_local.save_as").into_owned());
	}
	let review = MessageBox {
		kind: MessageKind::Question,
		title: Some(tr!("mint_local.review").into_owned()),
		message: tr!("mint_local.check").into_owned(),
		detail: Some(details),
		buttons,
		default: 0,
		cancel: Some(0),
		..Default::default()
	};
	crate::view::ask::drawn(app, review, move |app, answer| {
		if !target.matches(app)
			|| !space.matches(&app.session)
			|| editor.is_some_and(|d| !d.is_open(&app.ui))
		{
			return error(app, &projects::stale());
		}
		match answer {
			DialogResult::Message { button: 2, .. } if editor.is_some() => {
				if let Some(d) = editor {
					d.close(&mut app.ui);
				}
				crate::view::prefs::draft_mint(app, entry);
			},
			DialogResult::Message { button: 1, .. } => {
				if let Some(d) = editor {
					d.close(&mut app.ui);
					crate::view::prefs::close(app);
				}
				launch(app, target, space, entry, plan);
			},
			_ => {},
		}
	});
}

fn launch(app: &mut Tern, target: Target, space: Identity, entry: Connection, plan: Launch) {
	let title = entry.name.clone();
	let (tx, rx) = flume::bounded::<Result<(std::path::PathBuf, Vec<String>), String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		let title = title.clone();
		let space = space.clone();
		crate::view::defer(doc, move |app| {
			let (root, args) = match result {
				Ok(data) => data,
				Err(reason) => return error(app, &reason),
			};
			if target.matches(app)
				&& space.matches(&app.session)
				&& app.session.project_open(
					&space,
					false,
					root,
					Some((title, args, crate::session::mint_keep::Purpose::Terminal)),
				) {
				app.render();
			} else {
				error(app, &projects::stale());
			}
		});
	});
	if let Err(e) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		let resolve = || {
			if !entry.id.is_empty() {
				mint_store::ensure_current(&entry)?;
			}
			if entry.terminal_plan()? != plan {
				return Err(projects::stale());
			}
			let args = plan.encode()?;
			mint_store::remember(&entry);
			Ok((plan.root, args))
		};
		if tx.send(resolve()).is_ok() {
			wake.wake();
		}
	}) {
		error(app, &e.to_string());
	}
}
