use stencil_ui::PointerButton;

use super::*;

fn tone_name(tone: Tone) -> &'static str {
	match tone {
		Tone::Blue => "blue",
		Tone::Green => "green",
		Tone::Amber => "amber",
		Tone::Red => "red",
		Tone::Cyan => "cyan",
		Tone::Purple => "purple",
	}
}

fn scenes(d: &mut Document, body: NodeId, w: &Workbench, c: &Catalog) {
	let row = node(d, body, "mw-scenes");
	let strip = node(d, row, "mw-strip");
	let selected = c.groups.iter().position(|s| s == &w.group).unwrap_or(0);
	let count = c.groups.len().min(3);
	let first = (selected + 1).saturating_sub(count);
	for (idx, group) in c.groups.iter().enumerate().skip(first).take(count) {
		let label = actions::scene_label(group);
		let name = group.clone();
		let badge = scenes::badge(c, group, idx);
		let button =
			labeled(d, strip, "mw-scene", scenes::symbol_icon(badge.symbol), &label, move |app, _| {
				actions::scene(app, &name)
			});
		d.set_attr(button, "data-tint", tone_name(badge.tone));
		d.set_attr(button, "title", label);
		d.set_attr(button, "aria-pressed", if w.group == *group { "true" } else { "false" });
	}
	icon(d, row, "mw-scenes-menu", Icon::More, &tr!("workbench.scenes"), actions::scenes);
}

pub(super) fn draw(d: &mut Document, body: NodeId, w: &Workbench, c: &Catalog) -> NodeId {
	scenes(d, body, w, c);
	let order = c.settings.order(&c.library, &w.group);
	let head = head(d, body, &tr!("workbench.buttons"));
	if !order.is_empty() {
		text(d, head, "mw-count", &order.len().to_string());
		text(d, head, "mw-tip mw-cut", &tr!("workbench.drag"));
	}
	gap(d, head);
	icon(d, head, "mw-layout", Icon::Grid, &tr!("workbench.layout"), actions::layouts);
	icon(d, head, "mw-add", Icon::Plus, &tr!("workbench.add"), |app, _| actions::edit(app, None));
	if order.is_empty() {
		let empty = node(d, body, "mw-empty");
		labeled(d, empty, "btn ghost mw-first", Icon::Plus, &tr!("workbench.first"), |app, _| {
			actions::edit(app, None)
		});
		labeled(
			d,
			empty,
			"btn ghost mw-choose",
			Icon::Clipboard,
			&tr!("workbench.library"),
			|app, _| change(app, Section::Snippets),
		);
	} else {
		let grid = node(d, body, "mw-grid");
		d.add_class(grid, match c.settings.layout(&w.group) {
			Layout::Auto => "auto",
			Layout::List => "list",
			Layout::Two => "two",
			Layout::Three => "three",
			Layout::Four => "four",
		});
		for i in order {
			let entry = &c.library.rows[i];
			let opts = c.settings.options(entry);
			let button = tap(d, grid, "mw-key", move |app, n| {
				if !app.ui.has_class(n, "dragged") {
					match opts.mode {
						Mode::Copy => actions::copy_button(app, i),
						mode => actions::run(app, Some(i), mode == Mode::Send),
					}
				}
			});
			d.add_class(button, tone_name(opts.tone));
			let (key, mode) = match opts.mode {
				Mode::Fill => ("fill", tr!("workbench.fill")),
				Mode::Send => ("send", tr!("workbench.send")),
				Mode::Copy => ("copy", tr!("core.commands.copy")),
			};
			let warn =
				opts.mode == Mode::Send && mint_snippets::quick_input::review(&entry.text, true);
			let title = if warn {
				format!("{} · {}", entry.name, tr!("workbench.review_send"))
			} else {
				format!("{} · {}", entry.name, mode)
			};
			d.set_attr(button, "aria-label", title.clone());
			d.set_attr(button, "title", title);
			d.set_attr(button, "data-mode", key);
			text(d, button, "mw-key-label mw-cut", &entry.name);
			let badge = node(d, button, "mw-mode");
			if warn {
				glyph(d, badge, Icon::Warn);
			}
			d.append_text(badge, &mode);
			drag(d, button, i);
		}
	}
	scratch(d, body, w)
}

#[derive(Clone, Copy)]
struct Slot(usize);
#[derive(Clone, Copy)]
struct Drag {
	x:    f32,
	y:    f32,
	over: Option<NodeId>,
}

/// A reorder never acts as a click. Use retained nodes, not a fresh layout
/// on each pointer motion. Persist only the final position.
fn drag(d: &mut Document, n: NodeId, index: usize) {
	d.set_state(n, Slot(index));
	d.on_event(n, EventKind::PointerDown, move |d, e| {
		e.stop();
		d.remove_class(n, "dragged");
		if e.button == PointerButton::Secondary {
			e.prevent();
			let pos = (e.x, e.y);
			defer(d, move |app| {
				if app.ui.contains(n) {
					actions::context(app, n, index, Some(pos))
				}
			});
		} else if e.button == PointerButton::Primary {
			d.set_pointer_capture(n);
			d.set_state(n, Drag { x: e.x, y: e.y, over: None });
		}
	});
	d.on_event(n, EventKind::KeyDown, move |d, e| {
		if matches!(e.key, Some(Key::Enter | Key::Space)) {
			d.remove_class(n, "dragged");
		}
		if matches!(e.key, Some(Key::F(10))) && e.mods.shift {
			e.prevent();
			e.stop();
			defer(d, move |app| {
				if app.ui.contains(n) {
					actions::context(app, n, index, None)
				}
			})
		}
	});
	for kind in [
		EventKind::PointerMove,
		EventKind::PointerUp,
		EventKind::PointerCancel,
		EventKind::LostPointerCapture,
	] {
		d.on_event(n, kind, move |d, e| {
			let Some(mut state) = d.take_state::<Drag>(n) else {
				return;
			};
			let moved =
				d.has_class(n, "dragged") || (state.x - e.x).abs() + (state.y - e.y).abs() > 6.;
			if let Some(old) = state.over.take().filter(|&id| d.contains(id)) {
				d.remove_class(old, "drop");
			}
			if moved {
				d.add_class(n, "dragged");
			}
			if kind != EventKind::PointerMove {
				d.remove_class(n, "moving");
			}
			if kind == EventKind::PointerCancel || kind == EventKind::LostPointerCapture {
				return;
			}
			let dest = if moved {
				d.hit_test(e.x, e.y)
					.and_then(|hit| d.closest(hit, ".mw-key"))
					.filter(|&over| over != n)
			} else {
				None
			};
			if kind == EventKind::PointerMove {
				d.toggle_class(n, "moving", moved);
				if let Some(id) = dest {
					d.add_class(id, "drop");
					state.over = Some(id);
				}
				d.set_state(n, state);
			} else if let Some(id) = dest
				&& let Some(&Slot(to)) = d.state::<Slot>(id)
			{
				e.prevent();
				defer(d, move |app| {
					if app.ui.contains(n) && app.ui.contains(id) {
						actions::reorder(app, index, to)
					}
				});
			}
		})
	}
}

fn scratch(d: &mut Document, body: NodeId, w: &Workbench) -> NodeId {
	let h = head(d, body, &tr!("workbench.draft"));
	text(d, h, "mw-tip mw-cut", &tr!("workbench.draft_tip"));
	gap(d, h);
	icon(d, h, "mw-more", Icon::More, &tr!("workbench.draft_menu"), actions::draft_menu);
	let pad = node(d, body, "mw-pad");
	let field = d.create(Tag::Textarea);
	d.add_class(field, "mw-draft");
	d.set_attr(field, "aria-label", tr!("workbench.draft").into_owned());
	d.set_attr(field, "placeholder", tr!("workbench.placeholder").into_owned());
	d.set_attr(field, "spellcheck", "false");
	d.set_attr(field, "autocomplete", "off");
	d.append(pad, field);
	d.set_input_value(field, w.scratch());
	let bar = node(d, pad, "mw-compose");
	icon(d, bar, "mw-insert", Icon::Clipboard, &tr!("workbench.snippets"), |app, _| {
		change(app, Section::Snippets)
	});
	let count = node(d, bar, "mw-tip mw-cut");
	let label = d.append_text(count, "");
	gap(d, bar);
	let fill =
		labeled(d, bar, "btn sm mw-fill", Icon::CornerDownRight, &tr!("workbench.fill"), |app, _| {
			actions::run(app, None, false)
		});
	let send =
		labeled(d, bar, "btn sm accent mw-send", Icon::Send, &tr!("workbench.send"), |app, _| {
			actions::run(app, None, true)
		});
	d.set_attr(send, "title", format!("{} · Ctrl+Enter", tr!("workbench.send")));
	d.set_attr(send, "aria-keyshortcuts", "Control+Enter");
	let update = move |d: &mut Document| {
		let input = d.node(field).input();
		let draft = input.value();
		let empty = draft.trim().is_empty();
		let selected = input.anchor().abs_diff(input.caret());
		let value = if selected != 0 {
			let range = input.caret().min(input.anchor())..input.caret().max(input.anchor());
			format!("{} {}", tr!("workbench.selection"), draft[range].chars().count())
		} else {
			let n = if draft.is_empty() {
				0
			} else {
				1 + draft.bytes().filter(|&b| b == b'\n').count()
			};
			let unit = if n == 1 {
				tr!("workbench.line")
			} else {
				tr!("workbench.lines")
			};
			format!("{n} {unit}")
		};
		d.set_text(label, &value);
		for b in [fill, send] {
			if empty {
				d.set_attr(b, "disabled", true)
			} else {
				d.remove_attr(b, "disabled");
			}
		}
	};
	update(d);
	for kind in [EventKind::Input, EventKind::PointerUp, EventKind::KeyUp] {
		d.on_event(field, kind, move |d, _| update(d))
	}
	d.on_capture_event(field, EventKind::KeyDown, move |d, e| {
		if e.key == Some(Key::Enter) && e.mods.primary && d.node(field).input().preedit().is_none() {
			e.prevent();
			e.stop();
			defer(d, move |app| {
				if app.ui.contains(field)
					&& app.workbench.draft == Some(field)
					&& app.ui.layer_allows(field)
				{
					actions::run(app, None, true)
				}
			})
		}
	});
	field
}

pub(super) fn library(d: &mut Document, body: NodeId, w: &Workbench, c: &Catalog) {
	let row = node(d, body, "mw-head mw-library");
	let scope = if w.root.is_empty() {
		tr!("snips.global").into_owned()
	} else {
		w.root.clone()
	};
	labeled(d, row, "mw-scope", Icon::FolderOpen, &scope, actions::scopes);
	gap(d, row);
	icon(d, row, "mw-manage", Icon::Layers, &tr!("workbench.manage"), |app, _| {
		actions::manager(app)
	});
	icon(d, row, "mw-add", Icon::Plus, &tr!("snips.new"), |app, _| actions::edit(app, None));
	let field = search(d, body, "mw-find", &tr!("snips.search"), &w.search);
	let rows = node(d, body, "mw-list");
	results(d, rows, c, &w.search);
	d.on_event(field, EventKind::Input, move |d, _| {
		let value = d.input_value(field).to_owned();
		defer(d, move |app| {
			if !app.ui.contains(rows) {
				return;
			}
			app.workbench.search = value;
			if let Some(c) = app.workbench.catalog.as_ref() {
				results(&mut app.ui, rows, c, &app.workbench.search)
			}
		})
	});
	d.on_event(field, EventKind::KeyDown, move |d, e| {
		if e.key == Some(Key::Enter) && d.node(field).input().preedit().is_none() {
			e.prevent();
			e.stop();
			defer(d, move |app| {
				if app.ui.contains(rows)
					&& let Ok(nodes) = app.ui.query_all_in(rows, ".mw-command")
					&& let Some(&id) = nodes.first()
					&& let Some(&Slot(i)) = app.ui.state::<Slot>(id)
				{
					actions::run(app, Some(i), false)
				}
			});
		}
	});
}
fn results(d: &mut Document, rows: NodeId, c: &Catalog, search: &str) {
	clear(d, rows);
	let search = search.trim().to_lowercase();
	let mut matches = 0;
	for group in &c.groups {
		let mut labeled = false;
		let Some(indices) = c.by_scene.get(&group.to_lowercase()) else {
			continue;
		};
		for &i in indices {
			let entry = &c.library.rows[i];
			if entry.name.is_empty()
				|| ![&entry.name, &entry.group, &entry.text]
					.into_iter()
					.any(|t| t.to_lowercase().contains(&search))
			{
				continue;
			}
			if !labeled {
				text(d, rows, "mw-group mw-cut", &actions::scene_label(group));
				labeled = true;
			}
			let row = node(d, rows, "mw-row");
			let reference = entry.reference;
			let btn = tap(
				d,
				row,
				if reference {
					"mw-reference"
				} else {
					"mw-command"
				},
				move |app, _| {
					if reference {
						actions::edit(app, Some(i))
					} else {
						actions::run(app, Some(i), false)
					}
				},
			);
			d.set_state(btn, Slot(i));
			text(d, btn, "mw-cut", &entry.name);
			text(d, btn, "mw-preview mw-cut", &entry.text);
			if !reference {
				let visible = c.settings.options(entry).visible;
				let label = if visible {
					tr!("workbench.unpin")
				} else {
					tr!("workbench.pin")
				};
				let pin =
					icon(d, row, "mw-pin", Icon::Pin, &label, move |app, _| actions::visibility(app, i));
				d.set_attr(pin, "aria-pressed", if visible { "true" } else { "false" });
			}
			icon(d, row, "mw-more", Icon::More, &tr!("workbench.edit"), move |app, n| {
				actions::context(app, n, i, None)
			});
			matches += 1;
		}
	}
	if matches == 0 {
		text(d, rows, "mw-note", &tr!("snips.empty"));
	}
}
