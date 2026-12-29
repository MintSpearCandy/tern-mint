//! Both placements use the same compact toolbar, panes and transfer strip.
//! A progress event only changes the status line. It never rebuilds a listing.
use std::{cell::Cell, rc::Rc};

use stencil_i18n::tr;
use stencil_ui::{
	EventKind, Key,
	css::{Length, Property as P},
};
use tern_icons::Icon;

use super::{
	Action, Browser, Detail, Document, Job, NodeId, Outcome, Side, Tag, Where, column::Column,
	defer, model, update,
};

/// Keep the final path components in view, with the full path in the tooltip.
fn compact(path: &str, width: usize) -> String {
	if path.chars().count() <= width {
		return path.into();
	}
	// Prefer whole trailing components to fragments of a profile or job id.
	let root = if path.as_bytes().get(1) == Some(&b':') && path.as_bytes().get(2) == Some(&b'\\') {
		&path[..3]
	} else if path.starts_with('/') {
		"/"
	} else {
		""
	};
	let available = width.saturating_sub(root.chars().count() + 1);
	let suffix = path
		.char_indices()
		.rev()
		.nth(available.saturating_sub(1))
		.map_or(0, |(i, _)| i);
	let tail = &path[suffix..];
	let pos = tail
		.find(['/', '\\'])
		.filter(|i| i + 1 < tail.len())
		.unwrap_or(0);
	format!("{root}…{}", &tail[pos..])
}

#[cfg(test)]
mod tests {
	use super::compact;

	#[test]
	fn compact_keeps_root_and_whole_trailing_names() {
		assert_eq!(compact(r"C:\Users\one_very_long_name\Downloads", 20), r"C:\…\Downloads");
		assert_eq!(compact("/srv/example/a/中文.txt", 12), "/…/a/中文.txt");
		assert_eq!(compact("中文.txt", 9), "中文.txt");
		assert_eq!(compact("abcde长名字.txt", 7), "…名字.txt");
	}
}

fn matches_name(occupied: &[String], side: Side, name: &str) -> bool {
	occupied.iter().any(|value| {
		if side == Side::Local {
			value.eq_ignore_ascii_case(name)
		} else {
			value == name
		}
	})
}

pub(super) fn node(doc: &mut Document, parent: NodeId, class: &str, tag: Tag) -> NodeId {
	let id = doc.create(tag);
	doc.add_class(id, class);
	doc.append(parent, id);
	id
}

pub(super) fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	node(doc, parent, class, Tag::Div)
}

pub(super) fn words(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let id = part(doc, parent, class);
	doc.append_text(id, value)
}

pub(super) fn issue(doc: &mut Document, host: NodeId, key: &str, action: Action) {
	let key = key.to_owned();
	defer(doc, move |app| {
		if app.ui.contains(host) {
			update(app, &key, |app, b| b.act(app, action))
		}
	})
}

pub(super) fn field(doc: &mut Document, parent: NodeId, class: &str, label: &str) -> NodeId {
	let input = node(doc, parent, class, Tag::Input);
	doc.set_attr(input, "aria-label", label.to_owned());
	doc.set_attr(input, "placeholder", label.to_owned());
	doc.set_attr(input, "spellcheck", "false");
	doc.set_attr(input, "autocomplete", "off");
	input
}

pub(super) fn button(
	doc: &mut Document,
	parent: NodeId,
	key: &str,
	class: &str,
	label: &str,
	a: Action,
) -> NodeId {
	let id = node(doc, parent, class, Tag::Button);
	doc.set_attr(id, "aria-label", label.to_owned());
	let key = key.to_owned();
	doc.on_event(id, EventKind::Click, move |doc, _| issue(doc, id, &key, a.clone()));
	id
}

pub(super) fn icon_button(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	icon: Icon,
	label: &str,
) -> NodeId {
	let id = node(doc, parent, class, Tag::Button);
	doc.set_attr(id, "title", label.to_owned());
	doc.set_attr(id, "aria-label", label.to_owned());
	doc.add_class(id, "icon-btn");
	stencil_kit::decorative_icon(doc, icon, id);
	id
}

pub(super) fn tool(
	doc: &mut Document,
	parent: NodeId,
	key: &str,
	icon: Icon,
	label: &str,
	a: Action,
) -> NodeId {
	let id = icon_button(doc, parent, "mf-tool", icon, label);
	let key = key.to_owned();
	doc.on_event(id, EventKind::Click, move |doc, _| issue(doc, id, &key, a.clone()));
	id
}

fn control(
	doc: &mut Document,
	parent: NodeId,
	key: &str,
	class: &str,
	label: &str,
	a: Action,
) -> NodeId {
	let id = button(doc, parent, key, class, label, a);
	doc.add_class(id, "btn");
	doc.add_class(id, "sm");
	doc.append_text(id, label);
	id
}

pub(super) fn show(doc: &mut Document, id: NodeId, on: bool) {
	if on {
		doc.remove_attr(id, "hidden")
	} else {
		doc.set_attr(id, "hidden", true)
	}
}

pub(super) fn disable(doc: &mut Document, id: NodeId, off: bool) {
	if off {
		doc.set_attr(id, "disabled", true);
	} else {
		doc.remove_attr(id, "disabled");
	}
}

#[derive(Default)]
pub(super) struct Scroll {
	pub local:  Rc<Cell<f32>>,
	pub remote: Rc<Cell<f32>>,
}

fn shortcuts(doc: &mut Document, root: NodeId, key: &str) {
	let launch = key.to_owned();
	doc.on_event(root, EventKind::KeyDown, move |doc, ev| {
		let Some(key) = ev.key else { return };
		let chord = ev.mods.primary || ev.mods.secondary;
		let local = doc.closest(ev.target, ".mf-local").is_some();
		let side = if local { Side::Local } else { Side::Remote };
		let panel = if local { ".mf-local" } else { ".mf-remote" };
		let is_input = doc.closest(ev.target, "input,textarea").is_some();
		let action = match key {
			Key::Escape if !chord => Action::Escape,
			Key::Char('f' | 'F' | 'l' | 'L') if chord => {
				let find = matches!(key, Key::Char('f' | 'F'));
				let class = if find { "mf-filter" } else { "mf-path" };
				if let Some(input) = doc
					.query_all_in(root, &format!("{panel} .{class}"))
					.ok()
					.and_then(|nodes| nodes.first().copied())
					&& doc.visible(input)
				{
					doc.focus(input);
					doc.select_input(input);
					ev.prevent();
					ev.stop();
					return;
				}
				if !find {
					return;
				}
				Action::ToggleFilter(side)
			},
			Key::Enter if doc.closest(ev.target, ".mf-filter").is_some() => {
				Action::Step(side, Key::Home, false)
			},
			_ if is_input => return,
			Key::F(5) => Action::Reload(side),
			Key::F(2) => Action::Name(side, true),
			Key::Char('n' | 'N') if ev.mods.shift && chord => Action::Name(side, false),
			Key::Char('a' | 'A') if chord => Action::All(side),
			Key::Left | Key::Right if ev.mods.alt => Action::Travel(side, key == Key::Right),
			Key::Backspace => Action::Up(side),
			Key::Up if ev.mods.alt => Action::Up(side),
			Key::Down | Key::Up | Key::Home | Key::End | Key::PageDown | Key::PageUp => {
				Action::Step(side, key, ev.mods.shift)
			},
			Key::Left | Key::Right => Action::Step(
				if key == Key::Left {
					Side::Local
				} else {
					Side::Remote
				},
				Key::Home,
				false,
			),
			Key::Enter if doc.closest(ev.target, ".mf-row").is_some() => Action::OpenSelection(side),
			Key::Space if doc.closest(ev.target, ".mf-row").is_some() => Action::Preview(side),
			_ => return,
		};
		ev.prevent();
		ev.stop();
		issue(doc, root, &launch, action);
	});
}

pub(super) struct Position {
	local:  (u64, f32),
	remote: (u64, f32),
	draft:  Option<(u64, String)>,
}

pub(super) struct View {
	pub root:    NodeId,
	host:        NodeId,
	indicator:   NodeId,
	pair:        NodeId,
	local:       Column,
	remote:      Column,
	status:      NodeId,
	mode:        Option<(u8, u64)>,
	line:        Option<NodeId>,
	meter:       Option<NodeId>,
	pause:       Option<NodeId>,
	name:        Option<NodeId>,
	history:     NodeId,
	history_tag: Option<(u64, bool, bool, usize, bool)>,
	viewer:      NodeId,
}

impl View {
	pub fn new(doc: &mut Document, parent: NodeId, b: &Browser) -> Self {
		let root = part(doc, parent, "tn-sftp");
		doc.set_attr(root, "tabindex", "-1");
		shortcuts(doc, root, &b.key);
		let header = part(doc, root, "mf-page-head");
		words(doc, header, "mf-page-label", "SFTP");
		let indicator = part(doc, header, "mf-state");
		doc.set_attr(indicator, "aria-hidden", "true");
		let host = words(doc, header, "mf-host", " ");
		if b.front.is_some() {
			let split = tool(
				doc,
				header,
				&b.key,
				Icon::Split,
				&tr!("mint_files.pin"),
				Action::Pin(Where::Beside),
			);
			doc.add_class(split, "mf-split");
			let pin =
				button(doc, header, &b.key, "mf-pin", &tr!("mint_fs.pin"), Action::Pin(Where::Tab));
			stencil_kit::decorative_icon(doc, Icon::Open, pin);
			words(doc, pin, "mf-caption", &tr!("mint_fs.pin"));
		}
		let back = button(doc, header, &b.key, "mf-back", &tr!("mint_files.back"), Action::Back);
		stencil_kit::decorative_icon(doc, Icon::Terminal, back);
		words(doc, back, "mf-back-label", &tr!("mint_files.back"));
		let pair = part(doc, root, "mf-columns");
		let local = Column::new(doc, pair, Side::Local, b);
		let remote = Column::new(doc, pair, Side::Remote, b);
		super::drop::attach(doc, root, local.panel, remote.panel, &b.key);
		let viewer = part(doc, root, "mf-reader");
		show(doc, viewer, false);
		let history = part(doc, root, "mf-history");
		let status = part(doc, root, "mf-strip");
		Self {
			root,
			host,
			indicator,
			pair,
			local,
			remote,
			status,
			mode: None,
			line: None,
			meter: None,
			pause: None,
			name: None,
			history,
			history_tag: None,
			viewer,
		}
	}

	pub fn reveal(&self, doc: &mut Document, side: Side, index: usize) {
		let col = if side == Side::Local {
			&self.local
		} else {
			&self.remote
		};
		col.reveal(doc, index)
	}

	pub fn position(&self, doc: &Document, b: &Browser) -> Position {
		Position {
			local:  (b.local_page.revision, doc.node(self.local.list).scroll.y),
			remote: (b.remote_page.revision, doc.node(self.remote.list).scroll.y),
			draft:  self
				.name
				.map(|id| (b.ticket, doc.input_value(id).to_owned())),
		}
	}

	pub fn draw(&mut self, doc: &mut Document, b: &Browser, position: Option<Position>) {
		let mode = match (&b.job, &b.preview, &b.detail) {
			(Some(Job::Copy(_)), ..) if b.cancelling => 3,
			(Some(Job::Copy(_)), ..) if b.waiting_pause == Some(true) => 12,
			(Some(Job::Copy(_)), ..) if b.waiting_pause == Some(false) => 13,
			(Some(Job::Copy(_)), ..) if b.paused => 11,
			(Some(Job::Copy(_)), ..) => 2,
			(Some(Job::Open), ..) => 4,
			(Some(Job::List { .. } | Job::Read(_)), ..) => {
				if b.cancelling {
					6
				} else {
					5
				}
			},
			(Some(Job::Change), ..) => 8,
			(_, Some(_), _) => 1,
			(_, _, Some(Detail::Name { .. })) => 9,
			(_, _, Some(Detail::Text { .. })) => 10,
			_ if b.client.is_none() => 7,
			_ if b.loading => 5,
			_ => 0,
		};
		let tag = (
			mode,
			if matches!(mode, 1 | 9 | 10) {
				b.ticket
			} else {
				b.serial
			},
		);
		self.history(doc, b);
		// A progress event never rebuilds the directory or an editor. The
		// same goes for typing in a name field, even an invalid partial name.
		if self.mode == Some(tag) {
			if matches!(mode, 1 | 9 | 10) {
				return;
			}
			if b.copying() {
				self.progress(doc, b);
				return;
			}
		}
		doc.set_text(self.host, &b.host);
		doc.toggle_class(
			self.indicator,
			"mf-online",
			b.client.is_some() && !b.host.is_empty() && !matches!(b.job, Some(Job::Open)),
		);
		for panel in [self.local.panel, self.remote.panel] {
			super::drop::sync(doc, panel, b);
		}
		self.local.update(doc, b);
		self.remote.update(doc, b);
		if let Some(pos) = &position {
			if pos.local.0 == b.local_page.revision {
				doc.set_scroll(self.local.list, 0., pos.local.1)
			}
			if pos.remote.0 == b.remote_page.revision {
				doc.set_scroll(self.remote.list, 0., pos.remote.1)
			}
		}
		let previously_editing = self.mode.is_some_and(|(old, _)| matches!(old, 1 | 9 | 10));
		self.mode = Some(tag);
		for n in doc.children(self.status).to_vec() {
			doc.remove(n);
		}
		for n in doc.children(self.viewer).to_vec() {
			doc.remove(n);
		}
		let reading = mode == 10;
		show(doc, self.pair, !reading);
		show(doc, self.viewer, reading);
		show(doc, self.history, !reading);
		show(doc, self.status, !reading);
		doc.toggle_class(self.status, "mf-reviewing", matches!(mode, 1 | 9));
		self.line = None;
		self.meter = None;
		self.pause = None;
		self.name = None;
		if let Some(Detail::Text { side, name, text }) = &b.detail {
			let header = part(doc, self.viewer, "mf-reader-head");
			let source = if *side == Side::Local {
				tr!("mint_files.local")
			} else {
				tr!("mint_files.remote")
			};
			words(doc, header, "mf-reader-name", &format!("{source} · {name}"));
			words(doc, header, "mf-hint", &tr!("mint_fs.text"));
			control(doc, header, &b.key, "mf-dismiss", &tr!("mint_fs.list"), Action::Dismiss);
			let content = node(doc, self.viewer, "mf-text", Tag::Textarea);
			doc.set_attr(content, "readonly", true);
			doc.set_attr(content, "aria-label", name.clone());
			doc.set_attr(content, "spellcheck", "false");
			doc.set_input_value(content, text);
			doc.focus(content);
			doc.select_input_range(content, 0, 0);
			return;
		}
		let details = part(doc, self.status, "mf-details");
		if b.preview.is_some() || matches!(b.detail, Some(Detail::Name { .. })) {
			self.review(doc, b, details, position);
			return;
		}
		if previously_editing && doc.focused().is_none() {
			doc.focus(self.root)
		}
		if let Some(job) = &b.job {
			match job {
				Job::Copy(t) => {
					let label = if t.source == Side::Local {
						tr!("mint_files.upload")
					} else {
						tr!("mint_files.download")
					};
					let (src, dst) = t.paths();
					let mut title = format!("{label} · {}", t.destination().1);
					if !b.pending.is_empty() {
						title.push_str("  ·  ");
						title.push_str(&tr!("mint_fs.pending", count = b.pending.len()))
					}
					words(doc, details, "mf-lead", &title);
					doc.set_attr(details, "title", format!("{src}\n→ {dst}"));
					self.line = Some(words(doc, details, "mf-hint", " "));
					let meter = part(doc, self.status, "mf-meter");
					self.meter = Some(part(doc, meter, "mf-progress"));
					if b.transfer_pause && !b.cancelling {
						let (glyph, label) = if b.paused {
							(Icon::Play, tr!("mint_fs.resume"))
						} else {
							(Icon::Pause, tr!("mint_fs.pause"))
						};
						let pause = tool(doc, self.status, &b.key, glyph, &label, Action::Pause);
						doc.add_class(pause, "mf-pause");
						self.pause = Some(pause);
					}
					self.progress(doc, b);
				},
				Job::List { .. } | Job::Read(_) => {
					words(doc, details, "mf-hint", &tr!("mint_files.reading"));
				},
				Job::Open => {
					words(doc, details, "mf-hint", &tr!("mint_files.connecting"));
				},
				Job::Change => {
					words(doc, details, "mf-hint", &tr!("mint_fs.busy"));
				},
			}
			if !matches!(job, Job::Open | Job::Change) {
				let label = if b.cancelling {
					tr!("mint_files.stopping")
				} else {
					tr!("mint_files.cancel")
				};
				let stop = control(doc, self.status, &b.key, "mf-cancel", &label, Action::Cancel);
				disable(doc, stop, b.cancelling)
			}
		} else {
			let message = if !b.notice.is_empty() {
				b.notice.clone()
			} else if b.loading {
				tr!("mint_files.reading").into_owned()
			} else if b.recent.is_empty() {
				tr!("mint_fs.empty").into_owned()
			} else {
				String::new()
			};
			words(doc, details, if b.failed { "mf-error" } else { "mf-hint" }, &message);
			if b.client.is_none() {
				control(
					doc,
					self.status,
					&b.key,
					"mf-retry",
					&tr!("mint_files.retry"),
					Action::Reconnect,
				);
			}
			if b.recent.is_empty() && !b.failed && !b.loading {
				let tag = part(doc, self.status, "mf-idle");
				stencil_kit::decorative_icon(doc, Icon::History, tag);
				doc.append_text(tag, &tr!("mint_fs.transfer"));
				doc.insert_before(self.status, tag, Some(details));
			}
			if message.is_empty() {
				show(doc, self.status, false)
			}
		}
	}

	fn progress(&self, doc: &mut Document, b: &Browser) {
		if let (Some(Job::Copy(t)), Some(line)) = (&b.job, self.line) {
			let percent = (b.progress as u128 * 100) / u128::from(t.size.max(1));
			let status = match b.waiting_pause {
				Some(true) => Some(tr!("mint_fs.pausing")),
				Some(false) => Some(tr!("mint_fs.resuming")),
				None if b.paused => Some(tr!("mint_fs.paused")),
				_ => None,
			};
			let mut info =
				format!("{} / {} · {percent}%", model::bytes(b.progress), model::bytes(t.size));
			if let Some(status) = status {
				info.push_str(" · ");
				info.push_str(&status)
			}
			doc.set_text(line, &info);
			if let Some(meter) = self.meter {
				doc.style(meter)
					.set(P::Width, Length::Percent(percent as f32));
			}
			if let Some(id) = self.pause {
				disable(doc, id, !b.can_pause());
			}
		}
	}

	fn review(
		&mut self,
		doc: &mut Document,
		b: &Browser,
		details: NodeId,
		position: Option<Position>,
	) {
		let mut occupied = Vec::new();
		let (source, text, label, initial, side, original) = if let Some(preview) = &b.preview {
			let (src, dst) = preview.paths();
			let (directory, target) = preview.destination();
			let (label, destination) = if preview.source == Side::Local {
				(tr!("mint_files.upload"), Side::Remote)
			} else {
				(tr!("mint_files.download"), Side::Local)
			};
			let count = b.pending.len() + 1;
			if count > 1 {
				words(
					doc,
					details,
					"mf-lead",
					&format!("{} → {}", tr!("mint_fs.batch", count = count), compact(directory, 46)),
				);
				words(doc, details, "mf-hint", &tr!("mint_fs.no_replace"));
				let cancel = control(
					doc,
					self.status,
					&b.key,
					"mf-dismiss",
					&tr!("mint_files.cancel"),
					Action::Dismiss,
				);
				let ok = control(
					doc,
					self.status,
					&b.key,
					"mf-confirm",
					&label,
					Action::Confirm(b.ticket, cancel),
				);
				doc.add_class(ok, "accent");
				doc.focus(cancel);
				return;
			}
			if b.pane(destination).current() == Some(directory) {
				occupied = b
					.selected(destination)
					.entries
					.iter()
					.map(|e| e.name.clone())
					.collect();
			}
			doc.set_attr(
				details,
				"title",
				format!("{}\n{src}\n→ {dst}\n{}", b.host, tr!("mint_files.hint")),
			);
			(
				format!("{} · {}", model::bytes(preview.size), compact(&src, 46)),
				format!("→ {}", compact(directory, 46)),
				label,
				target,
				destination,
				None,
			)
		} else if let Some(Detail::Name { side, original }) = &b.detail {
			let (title, label) = if original.is_some() {
				(tr!("mint_fs.rename"), tr!("mint_fs.rename"))
			} else {
				(tr!("mint_fs.mkdir"), tr!("mint_fs.create"))
			};
			let path = b.pane(*side).current().unwrap_or_default();
			occupied = b
				.selected(*side)
				.entries
				.iter()
				.map(|e| e.name.clone())
				.collect();
			let name = original.as_ref().map_or("", |e| e.name.as_str());
			(
				title.into_owned(),
				compact(path, 46),
				label,
				name,
				*side,
				original.as_ref().map(|e| e.name.clone()),
			)
		} else {
			return;
		};
		words(doc, details, "mf-lead", &source);
		let hint = words(doc, details, "mf-hint", &text);
		let conflict_label = tr!("mint_fs.conflict").into_owned();
		let input = field(
			doc,
			self.status,
			"mf-filename",
			&if b.preview.is_some() {
				tr!("mint_files.save_as")
			} else {
				tr!("mint_fs.name")
			},
		);
		self.name = Some(input);
		let restored = position
			.and_then(|p| p.draft)
			.filter(|(ticket, _)| *ticket == b.ticket);
		let name = restored.as_ref().map_or(initial, |(_, s)| s.as_str());
		doc.set_input_value(input, name);
		control(doc, self.status, &b.key, "mf-dismiss", &tr!("mint_files.cancel"), Action::Dismiss);
		let action = if b.preview.is_some() {
			Action::Confirm(b.ticket, input)
		} else {
			Action::Change(b.ticket, input)
		};
		let ok = control(doc, self.status, &b.key, "mf-confirm", &label, action.clone());
		doc.add_class(ok, "accent");
		let validate = move |doc: &mut Document| {
			let name = doc.input_value(input);
			let unchanged = original.as_deref() == Some(name);
			let conflict = !unchanged && matches_name(&occupied, side, name);
			let invalid = conflict || !model::safe(name);
			let mark = invalid && !name.is_empty();
			disable(doc, ok, invalid || unchanged);
			doc.toggle_class(input, "mf-invalid", mark);
			doc.set_text(hint, if conflict { &conflict_label } else { &text });
			if let Some(line) = doc.parent(hint) {
				doc.toggle_class(line, "mf-error", conflict)
			}
		};
		validate(doc);
		doc.on_event(input, EventKind::Input, move |doc, _| validate(doc));
		let key = b.key.clone();
		doc.on_event(input, EventKind::KeyDown, move |doc, event| {
			if event.key == Some(Key::Enter) {
				event.stop();
				event.prevent();
				if doc.attr(ok, "disabled").is_none() {
					issue(doc, input, &key, action.clone())
				}
			}
		});
		doc.focus(input);
		doc.select_input(input);
	}

	fn history(&mut self, doc: &mut Document, b: &Browser) {
		let disabled = b.loading
			|| b.job.is_some()
			|| b.preview.is_some()
			|| b.detail.is_some()
			|| b.client.is_none();
		let group = b.preview.is_some() && !b.pending.is_empty();
		let tag =
			(b.recent.front().map_or(0, |r| r.id), b.expanded, disabled, b.pending.len(), group);
		if self.history_tag == Some(tag) {
			return;
		}
		self.history_tag = Some(tag);
		let root = self.history;
		for old in doc.children(root).to_vec() {
			doc.remove(old);
		}
		if group {
			let list = part(doc, root, "mf-transfers");
			for file in b.preview.iter().chain(b.pending.iter()) {
				let row = part(doc, list, "mf-transfer");
				let (src, dst) = file.paths();
				words(doc, row, "mf-name", &src);
				words(doc, row, "mf-name", &format!("→ {dst}"));
				words(doc, row, "mf-size", &model::bytes(file.size));
			}
			return;
		}
		if b.recent.is_empty() && b.pending.is_empty() {
			return;
		}
		let heading = tr!("mint_files.recent", count = b.recent.len());
		let bar = part(doc, root, "mf-queue");
		let toggle = button(doc, bar, &b.key, "mf-history-toggle", &heading, Action::History);
		doc.set_attr(toggle, "aria-expanded", if b.expanded { "true" } else { "false" });
		stencil_kit::decorative_icon(doc, if b.expanded { Icon::Chev } else { Icon::ChevUp }, toggle);
		doc.append_text(toggle, &heading);
		if !b.recent.is_empty() {
			let clear = tool(doc, bar, &b.key, Icon::X, &tr!("mint_fs.clear"), Action::ClearHistory);
			doc.add_class(clear, "mf-clear");
		}
		if !b.expanded {
			return;
		}
		let list = part(doc, root, "mf-transfers");
		for file in &b.pending {
			let row = part(doc, list, "mf-transfer");
			stencil_kit::decorative_icon(doc, Icon::Clock, row);
			words(doc, row, "mf-name", &file.name);
			words(doc, row, "mf-size", &model::bytes(file.size));
		}

		for item in &b.recent {
			let row = part(doc, list, "mf-transfer");
			let p = &item.preview;
			let (src, dst) = p.paths();
			let direction = if p.source == Side::Local {
				tr!("mint_files.upload")
			} else {
				tr!("mint_files.download")
			};
			let state = match &item.outcome {
				Outcome::Done => tr!("mint_files.done").into_owned(),
				Outcome::Cancelled => tr!("mint_files.cancelled").into_owned(),
				Outcome::Failed(reason) => {
					doc.add_class(row, "mf-failed");
					reason.clone()
				},
			};
			let details = part(doc, row, "mf-details");
			let label = format!("{direction} · {}", p.destination().1);
			words(doc, details, "mf-lead", &label);
			let size = if matches!(item.outcome, Outcome::Done) {
				model::bytes(p.size)
			} else {
				format!("{} / {}", model::bytes(item.bytes), model::bytes(p.size))
			};
			words(doc, details, "mf-hint", &format!("{size} · {state}"));
			doc.set_attr(row, "title", format!("{src}\n→ {dst}\n{state}"));
			if !matches!(item.outcome, Outcome::Done) {
				let retry = control(
					doc,
					row,
					&b.key,
					"mf-review-again",
					&tr!("mint_files.review_again"),
					Action::Retry(item.id),
				);
				disable(doc, retry, disabled);
			}
		}
	}
}
