//! Snapshots of opt-in, local WebView2 observations on a human-owned page.
use std::{
	cell::RefCell,
	fs::{self, OpenOptions},
	io::Write,
	path::PathBuf,
	rc::Rc,
};

use stencil_kit::{CheckAction, Checkbox, Dialog, ToastLevel};
use stencil_platform::{WebMetric, WebSample, WebTrace};
use stencil_ui::{EventKind, Tag};
use stencil_webview::{page_trace, start_trace};

use super::*;
use crate::{mint_store, view::defer};

pub(super) fn menu(items: &mut Vec<MenuItem>, app: &Tern, id: u64, page: NodeId, store: Store) {
	let trace = page_trace(&app.ui, page);
	if trace.as_ref().is_some_and(|trace| trace.failed()) {
		items.push(MenuItem::new(tr!("stage.mint_web.limited")).disabled(true));
	}
	let current = move |app: &Tern| {
		browser::web(app, id).and_then(|w| w.page(&app.ui)) == Some(page)
			&& app.session.page_store(id).as_ref() == Some(&store)
	};
	let Some(trace) = trace.filter(WebTrace::active) else {
		items.push(
			MenuItem::new(tr!("stage.mint_web.start"))
				.detail(tr!("stage.mint_web.scope_events"))
				.on_click(move |doc| {
					let current = current.clone();
					defer(doc, move |app| {
						if !current(app) || page_trace(&app.ui, page).is_some_and(|t| t.active()) {
							return;
						}
						start_trace(&mut app.ui, page);
						stencil_kit::toast_level(
							&mut app.ui,
							ToastLevel::Info,
							&tr!("stage.mint_web.events"),
							&tr!("stage.mint_web.started"),
						);
					});
				}),
		);
		return;
	};
	// The same visible page can start another collection before dispatch.
	let key = trace.key();
	let resolve = move |app: &Tern| {
		if !current(app) {
			return None;
		}
		page_trace(&app.ui, page).filter(|t| key.matches(t) && t.active())
	};
	let stop = resolve.clone();
	items.push(
		MenuItem::new(tr!("stage.mint_web.stop"))
			.detail(tr!("stage.mint_web.scope_events"))
			.on_click(move |doc| {
				let stop = stop.clone();
				defer(doc, move |app| {
					if let Some(trace) = stop(app) {
						trace.stop();
						review(app, &trace);
					}
				});
			}),
	);
	let count = trace.marks().len();
	items.push(
		MenuItem::new(tr!("stage.mint_web.mark"))
			.sub(format!("{count}/{}", WebTrace::MAX_MARKS))
			.disabled(count >= WebTrace::MAX_MARKS)
			.on_click(move |doc| {
				let resolve = resolve.clone();
				defer(doc, move |app| {
					if let Some(n) = resolve(app).and_then(|t| t.mark()) {
						stencil_kit::toast_level(
							&mut app.ui,
							ToastLevel::Success,
							&tr!("stage.mint_web.events"),
							&tr!("stage.mint_web.marked", n = n),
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

fn review(app: &mut Tern, trace: &WebTrace) {
	let (events, skipped) = trace.snapshot();
	let marks = trace.marks();
	let console = trace.console_since();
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
		let status = doc.create(Tag::Div);
		doc.add_class(status, "we-note");
		doc.append(body, status);
		if let Some(ms) = console {
			doc.append_text(status, &tr!("stage.mint_web.console_since", ms = ms));
		} else {
			doc.add_class(status, "we-limited");
			doc.append_text(status, &tr!("stage.mint_web.no_console"));
		}
		if !marks.is_empty() {
			doc.append_text(status, &format!(" {}", tr!("stage.mint_web.timing")));
		}
		if events.is_empty() && marks.is_empty() {
			doc.append_text(body, &tr!("stage.mint_web.empty"));
			return;
		}
		let list = doc.create(Tag::Div);
		doc.add_class(list, "we-list");
		doc.append(body, list);
		if count == 0 {
			for (i, (_, ms)) in sections(count, &marks).enumerate() {
				heading(doc, list, i, ms, 0);
			}
			return;
		}
		let selected = Rc::new(RefCell::new(vec![false; count]));
		let note = doc.create(Tag::Div);
		doc.add_class(note, "we-note");
		doc.append(body, note);
		let privacy = if marks.is_empty() {
			tr!("stage.mint_web.privacy")
		} else {
			tr!("stage.mint_web.marked_export")
		};
		let message = doc.append_text(note, &privacy);
		let button = doc.create(Tag::Button);
		for c in ["btn", "primary", "we-save"] {
			doc.add_class(button, c);
		}
		doc.set_attr(button, "disabled", true);
		let label = doc.append_text(button, &tr!("stage.mint_web.export", n = 0));
		doc.append(body, button);
		for (section, (range, base)) in sections(count, &marks).enumerate() {
			if !marks.is_empty() {
				heading(doc, list, section, base, range.len());
			}
			for i in range {
				let e = events[i];
				let detail = match e.event {
					WebMetric::Http(status) => format!("HTTP  {status}"),
					WebMetric::Console(level) => format!("Console  {level}"),
				};
				let check = Checkbox::<()>::default()
					.label(format!("+{} ms     {detail}", e.ms.saturating_sub(base)))
					.render(doc, list);
				doc.add_class(check.root, "we-event");
				if matches!(e.event, WebMetric::Http(400..=599) | WebMetric::Console("error")) {
					doc.add_class(check.root, "we-error");
				}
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

fn heading(doc: &mut stencil_ui::Document, list: NodeId, n: usize, ms: u64, count: usize) {
	let row = doc.create(Tag::Div);
	doc.add_class(row, "we-group");
	doc.append(list, row);
	let label = if n == 0 {
		tr!("stage.mint_web.before", count = count)
	} else {
		tr!("stage.mint_web.after", n = n, ms = ms, count = count)
	};
	doc.append_text(row, &label);
}

// Empty sections must stay visible even when the ring no longer contains
// their events. Keep the original indices for the export checkboxes.
fn sections(
	count: usize,
	marks: &[(usize, u64)],
) -> impl Iterator<Item = (std::ops::Range<usize>, u64)> {
	std::iter::once((0, 0))
		.chain(marks.iter().copied())
		.enumerate()
		.map(move |(i, (start, ms))| {
			let end = marks.get(i).map_or(count, |&(end, _)| end);
			(start..end, ms)
		})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn web_trace_sections_preserve_empty_groups_and_selection_indices() {
		// The first boundary predates all retained responses. Two more marks
		// share a timestamp, with an event between their callbacks.
		let marks = [(0, 2), (1, 7), (2, 7), (2, 9)];
		let groups = sections(2, &marks).collect::<Vec<_>>();
		assert_eq!(groups, [(0..0, 0), (0..1, 2), (1..2, 7), (2..2, 7), (2..2, 9)]);
		let events = [7_u64, 7];
		let rows = groups
			.into_iter()
			.flat_map(|(range, base)| range.map(move |i| (i, events[i].saturating_sub(base))))
			.collect::<Vec<_>>();
		assert_eq!(rows, [(0, 5), (1, 0)]);
		assert_eq!(sections(2, &[]).collect::<Vec<_>>(), [(0..2, 0)]);
	}
}
