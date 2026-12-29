//! Snapshots of opt-in, local WebView2 observations on a human-owned page.
use std::{
	cell::RefCell,
	fs::{self, OpenOptions},
	io::Write,
	path::PathBuf,
	rc::Rc,
};

use stencil_kit::{CheckAction, Checkbox, Dialog, ToastLevel};
use stencil_platform::{WebMetric, WebSample};
use stencil_ui::{EventKind, Tag};
use stencil_webview::{page_trace, start_trace};

use super::*;
use crate::{mint_store, view::defer};

pub(super) fn menu(items: &mut Vec<MenuItem>, app: &Tern, id: u64, page: NodeId, store: Store) {
	let trace = page_trace(&app.ui, page);
	if trace.as_ref().is_some_and(|trace| trace.failed()) {
		items.push(MenuItem::new(tr!("stage.mint_web.limited")).disabled(true));
	}
	let active = trace.is_some_and(|trace| trace.active());
	let label = if active {
		tr!("stage.mint_web.stop")
	} else {
		tr!("stage.mint_web.start")
	};
	items.push(
		MenuItem::new(label)
			.detail(tr!("stage.mint_web.scope_events"))
			.on_click(move |doc| {
				let store = store.clone();
				defer(doc, move |app| {
					if browser::web(app, id).and_then(|w| w.page(&app.ui)) != Some(page)
						|| app.session.page_store(id) != Some(store)
					{
						return;
					}
					if active {
						if let Some(trace) = page_trace(&app.ui, page).filter(|t| t.active()) {
							trace.stop();
							let (events, skipped) = trace.snapshot();
							review(app, events, skipped);
						}
					} else {
						start_trace(&mut app.ui, page);
						stencil_kit::toast_level(
							&mut app.ui,
							ToastLevel::Info,
							&tr!("stage.mint_web.events"),
							&tr!("stage.mint_web.started"),
						);
					}
				});
			}),
	);
}

fn save(samples: &[WebSample]) -> Option<PathBuf> {
	if samples.is_empty() {
		return None;
	}
	let dir = mint_store::profile()
		.ok()?
		.parent()?
		.join("mint-web-events");
	mint_store::local(&dir).ok()?;
	fs::create_dir_all(&dir).ok()?;
	let path = dir.join(format!("events-{:032x}.json", crate::random()?));
	mint_store::local(&path).ok()?;
	let bytes = serde_json::to_vec_pretty(samples).ok()?;
	let mut file = OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(&path)
		.ok()?;
	file.write_all(&bytes).ok()?;
	Some(path)
}

fn review(app: &mut Tern, events: Vec<WebSample>, skipped: usize) {
	let count = events.len();
	let dialog = Dialog::new(tr!("stage.mint_web.events"))
		.subtitle(tr!("stage.mint_web.summary", count = count, skipped = skipped))
		.no_cancel()
		.dismiss_on_backdrop()
		.open(&mut app.ui, app.regions.panel);
	let doc = &mut app.ui;
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../../../styles/mint-events.css");
	doc.add_class(dialog.layer, "tn-mint-events");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	dialog.set_body(doc, move |doc, body| {
		if events.is_empty() {
			doc.append_text(body, &tr!("stage.mint_web.empty"));
			return;
		}
		let list = doc.create(Tag::Div);
		doc.add_class(list, "we-list");
		doc.append(body, list);
		let note = doc.create(Tag::Div);
		doc.add_class(note, "we-note");
		doc.append(body, note);
		let message = doc.append_text(note, &tr!("stage.mint_web.privacy"));
		let button = doc.create(Tag::Button);
		for c in ["btn", "primary", "we-save"] {
			doc.add_class(button, c);
		}
		doc.set_attr(button, "disabled", true);
		let label = doc.append_text(button, &tr!("stage.mint_web.export", n = 0));
		doc.append(body, button);
		let selected = Rc::new(RefCell::new(vec![false; count]));
		for (i, e) in events.iter().enumerate() {
			let detail = match e.event {
				WebMetric::Http(status) => format!("HTTP  {status}"),
				WebMetric::Console(level) => format!("Console  {level}"),
			};
			let check = Checkbox::<()>::default()
				.label(format!("+{} ms     {detail}", e.ms))
				.render(doc, list);
			doc.add_class(check.root, "we-event");
			let selected = selected.clone();
			doc.on_action::<CheckAction>(check.root, move |doc, action| {
				let CheckAction::Changed(value) = *action;
				selected.borrow_mut()[i] = value;
				let n = selected.borrow().iter().filter(|v| **v).count();
				if n == 0 {
					doc.set_attr(button, "disabled", true);
				} else {
					doc.remove_attr(button, "disabled");
				}
				doc.set_text(label, &tr!("stage.mint_web.export", n = n));
				true
			});
		}
		doc.on_event(button, EventKind::Click, move |doc, ev| {
			ev.stop();
			if !dialog.is_open(doc) {
				return;
			}
			let rows: Vec<_> = events
				.iter()
				.zip(selected.borrow().iter())
				.filter_map(|(&sample, &on)| on.then_some(sample))
				.collect();
			match save(&rows) {
				Some(path) => doc
					.set_text(message, &tr!("stage.mint_web.saved", path = path.display().to_string())),
				None => doc.set_text(message, &tr!("stage.mint_web.failed")),
			};
		});
	});
}
