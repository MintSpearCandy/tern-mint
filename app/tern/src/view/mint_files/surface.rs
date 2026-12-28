//! Both placements use the same compact toolbar, panes and transfer strip.
//! A progress event only changes the status line. It never rebuilds a listing.
use std::{cell::Cell, rc::Rc};

use stencil_i18n::tr;
use stencil_ui::EventKind;
use tern_icons::Icon;

use super::{Action, Browser, Document, Job, NodeId, Outcome, Side, Tag, defer, model, update};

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

fn node(doc: &mut Document, parent: NodeId, class: &str, tag: Tag) -> NodeId {
	let id = doc.create(tag);
	doc.add_class(id, class);
	doc.append(parent, id);
	id
}

fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	node(doc, parent, class, Tag::Div)
}

fn words(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let id = part(doc, parent, class);
	doc.append_text(id, value)
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	key: &str,
	class: &str,
	label: &str,
	a: Action,
) -> NodeId {
	let id = node(doc, parent, class, Tag::Button);
	doc.set_attr(id, "aria-label", label.to_owned());
	doc.set_attr(id, "title", label.to_owned());
	let key = key.to_owned();
	doc.on_event(id, EventKind::Click, move |doc, _| {
		let key = key.clone();
		let a = a.clone();
		defer(doc, move |app| {
			if app.ui.contains(id) {
				update(app, &key, |app, b| b.act(app, a));
			}
		});
	});
	id
}

fn tool(
	doc: &mut Document,
	parent: NodeId,
	key: &str,
	icon: Icon,
	label: &str,
	a: Action,
) -> NodeId {
	let id = button(doc, parent, key, "mf-tool", label, a);
	doc.add_class(id, "icon-btn");
	stencil_kit::decorative_icon(doc, icon, id);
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

fn disable(doc: &mut Document, id: NodeId, off: bool) {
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

struct Column {
	panel:    NodeId,
	side:     Side,
	title:    NodeId,
	path:     NodeId,
	list:     NodeId,
	up:       NodeId,
	bar:      NodeId,
	prev:     NodeId,
	next:     NodeId,
	range:    NodeId,
	revision: Option<u64>,
	selected: Option<NodeId>,
}

impl Column {
	fn new(doc: &mut Document, pair: NodeId, side: Side, b: &Browser) -> Self {
		let key = &b.key;
		let panel = part(doc, pair, "mf-side");
		let local = side == Side::Local;
		doc.add_class(panel, if local { "mf-local" } else { "mf-remote" });
		let bar = part(doc, panel, "mf-nav");
		let title = words(doc, bar, "mf-title", " ");
		if local {
			let choose = tool(doc, bar, key, Icon::Folder, &tr!("mint_files.choose"), Action::Choose);
			doc.add_class(choose, "mf-choose");
		} else {
			let root = button(doc, bar, key, "mf-tool", &tr!("mint_files.root"), Action::Root);
			doc.append_text(root, "/");
			doc.add_class(root, "mf-root");
		}
		let home = tool(doc, bar, key, Icon::Home, &tr!("mint_files.home"), Action::Home(side));
		doc.add_class(home, "mf-home");
		let up = tool(doc, bar, key, Icon::ArrowUp, &tr!("mint_files.up"), Action::Up(side));
		doc.add_class(up, "mf-up");
		let reload =
			tool(doc, bar, key, Icon::Refresh, &tr!("mint_files.reload"), Action::Reload(side));
		doc.add_class(reload, "mf-reload");
		let path = words(doc, panel, "mf-path", " ");
		let list = part(doc, panel, "mf-list");
		let offset = if local {
			b.scroll.local.clone()
		} else {
			b.scroll.remote.clone()
		};
		doc.on_event(list, EventKind::Scroll, move |doc, _| {
			offset.set(doc.node(list).scroll.y);
		});
		let bottom = part(doc, panel, "mf-range");
		let range = words(doc, bottom, "mf-total", " ");
		let prev = tool(
			doc,
			bottom,
			key,
			Icon::ArrowLeft,
			&tr!("mint_files.prev"),
			Action::Page(side, false),
		);
		doc.add_class(prev, "mf-prev");
		let next = tool(
			doc,
			bottom,
			key,
			Icon::ArrowRight,
			&tr!("mint_files.next"),
			Action::Page(side, true),
		);
		doc.add_class(next, "mf-next");
		Self {
			panel,
			side,
			title,
			path,
			list,
			up,
			bar,
			prev,
			next,
			range,
			revision: None,
			selected: None,
		}
	}

	fn mark_source(&mut self, doc: &mut Document, b: &Browser) {
		let source = b.preview.as_ref().or(match &b.job {
			Some(Job::Copy(t)) => Some(t),
			_ => None,
		});
		let selected = source.filter(|p| p.source == self.side).and_then(|p| {
			if match self.side {
				Side::Local => p.local.parent() != b.local.as_deref(),
				Side::Remote => model::parent(&p.remote) != Some(b.remote.as_str()),
			} {
				return None;
			}
			let index = b
				.selected(self.side)
				.entries
				.iter()
				.position(|e| e.name == p.name)?;
			doc.children(self.list).get(index).copied()
		});
		if self.selected != selected {
			if let Some(old) = self.selected
				&& doc.contains(old)
			{
				doc.remove_class(old, "mf-source");
			}
			if let Some(new) = selected {
				doc.add_class(new, "mf-source");
			}
			self.selected = selected;
		}
	}

	fn update(&mut self, doc: &mut Document, b: &Browser) {
		let page = b.selected(self.side);
		let local = self.side == Side::Local;
		let ready = if local {
			b.local.is_some()
		} else {
			b.client.is_some()
		};
		let busy = b.loading || b.job.is_some();
		let can_up = if local {
			b.local.as_ref().and_then(|p| p.parent()).is_some()
		} else {
			model::parent(&b.remote).is_some()
		};
		for id in doc.children(self.bar).to_vec().into_iter().skip(1) {
			disable(doc, id, busy || (!ready && !local) || (id == self.up && !can_up));
		}
		disable(doc, self.prev, busy || !ready || page.offset == 0);
		disable(
			doc,
			self.next,
			busy || !ready || !page.truncated || page.offset >= model::MAX_OFFSET,
		);
		doc.toggle_class(self.list, "mf-busy", busy || !ready);
		let title = if local {
			tr!("mint_files.local").into_owned()
		} else if b.host.is_empty() {
			tr!("mint_files.remote").into_owned()
		} else {
			b.host.clone()
		};
		doc.set_text(self.title, &title);
		if let Some(parent) = doc.parent(self.title) {
			doc.patch_attr(parent, "title", title);
		}
		if self.revision == Some(page.revision) {
			return;
		}
		self.revision = Some(page.revision);
		self.selected = None;
		let path = if local {
			b.local
				.as_ref()
				.map_or_else(|| "…".into(), |p| p.display().to_string())
		} else {
			b.remote.clone()
		};
		doc.set_text(self.path, &compact(&path, 34));
		if let Some(parent) = doc.parent(self.path) {
			doc.patch_attr(parent, "title", path);
		}
		let mut range = if page.offset == 0 && !page.truncated {
			tr!("mint_files.count", count = page.entries.len())
		} else if page.entries.is_empty() {
			"0".to_string()
		} else {
			format!("{}–{}", page.offset + 1, page.offset + page.entries.len())
		};
		if page.skipped {
			range.push_str(" · ");
			range.push_str(&tr!("mint_files.skipped"));
		}
		doc.set_text(self.range, &range);
		for n in doc.children(self.list).to_vec() {
			doc.remove(n);
		}
		doc.set_scroll(
			self.list,
			0.,
			if local {
				b.scroll.local.get()
			} else {
				b.scroll.remote.get()
			},
		);
		if page.entries.is_empty() && page.revision != 0 {
			words(doc, self.list, "mf-empty", &tr!("mint_files.empty"));
		}
		for (idx, e) in page.entries.iter().enumerate() {
			let label = if e.enabled() {
				e.name.clone()
			} else {
				format!("{} · {}", e.name, tr!("mint_files.unsupported"))
			};
			let row = button(
				doc,
				self.list,
				&b.key,
				"mf-row",
				&label,
				Action::Row(self.side, idx, page.revision),
			);
			let glyph = if e.dir() { Icon::Folder } else { Icon::File };
			stencil_kit::decorative_icon(doc, glyph, row);
			if e.dir() {
				doc.add_class(row, "mf-directory");
			} else {
				doc.add_class(row, "mf-file");
				if local && e.enabled() {
					super::drop::arm(doc, row, &b.key, idx, page.revision);
				}
			}
			words(doc, row, "mf-name", &e.name);
			if !e.enabled() {
				disable(doc, row, true);
				words(doc, row, "mf-size", "—");
			} else if let Some(size) = e.size
				&& !e.dir()
			{
				words(doc, row, "mf-size", &model::bytes(size));
			}
		}
	}
}

pub(super) struct Position {
	local:  (u64, f32),
	remote: (u64, f32),
	draft:  Option<(u64, String)>,
}

pub(super) struct View {
	pub root:    NodeId,
	local:       Column,
	remote:      Column,
	status:      NodeId,
	mode:        Option<(u8, u64)>,
	line:        Option<NodeId>,
	name:        Option<NodeId>,
	history:     NodeId,
	history_tag: Option<(u64, bool, bool)>,
}

impl View {
	pub fn new(doc: &mut Document, parent: NodeId, b: &Browser) -> Self {
		let root = part(doc, parent, "tn-sftp");
		let pair = part(doc, root, "mf-columns");
		let local = Column::new(doc, pair, Side::Local, b);
		let remote = Column::new(doc, pair, Side::Remote, b);
		super::drop::attach(doc, root, remote.panel, &b.key);
		let history = part(doc, root, "mf-history");
		let status = part(doc, root, "mf-strip");
		Self {
			root,
			local,
			remote,
			status,
			mode: None,
			line: None,
			name: None,
			history,
			history_tag: None,
		}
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
		self.history(doc, b);
		super::drop::sync(doc, self.remote.panel, b);
		let mode = match (&b.job, &b.preview) {
			(Some(Job::Copy(_)), _) => {
				if b.cancelling {
					3
				} else {
					2
				}
			},
			(Some(Job::List { .. }), _) => {
				if b.cancelling {
					6
				} else {
					5
				}
			},
			(Some(Job::Open), _) => 4,
			(_, Some(_)) => 1,
			_ if b.client.is_none() => 7,
			_ => 0,
		};
		let tag = (mode, if mode == 1 { b.ticket } else { b.serial });
		// Keep a partially edited destination (including a temporarily invalid
		// one) intact when a delayed input event arrives or a disabled button is
		// tapped.
		if self.mode == Some(tag) && mode == 1 {
			return;
		}
		if self.mode == Some(tag) && matches!(mode, 2 | 3) {
			self.progress(doc, b);
			return;
		}
		self.local.update(doc, b);
		self.remote.update(doc, b);
		self.local.mark_source(doc, b);
		self.remote.mark_source(doc, b);
		if let Some(ref position) = position {
			if position.local.0 == b.local_page.revision {
				doc.set_scroll(self.local.list, 0., position.local.1);
			}
			if position.remote.0 == b.remote_page.revision {
				doc.set_scroll(self.remote.list, 0., position.remote.1);
			}
		}
		self.mode = Some(tag);
		for n in doc.children(self.status).to_vec() {
			doc.remove(n);
		}
		doc.toggle_class(self.status, "mf-reviewing", b.preview.is_some());
		let details = part(doc, self.status, "mf-details");
		self.line = None;
		self.name = None;
		if let Some(preview) = &b.preview {
			let (src, dst) = preview.paths();
			let (directory, target) = preview.destination();
			words(
				doc,
				details,
				"mf-lead",
				&format!("{} · {}", model::bytes(preview.size), compact(&src, 46)),
			);
			words(doc, details, "mf-hint", &format!("→ {}", compact(directory, 46)));
			doc.set_attr(
				details,
				"title",
				format!("{}\n{src}\n→ {dst}\n{}", b.host, tr!("mint_files.hint")),
			);
			let input = node(doc, self.status, "mf-filename", Tag::Input);
			doc.set_attr(input, "aria-label", tr!("mint_files.save_as").into_owned());
			doc.set_attr(input, "placeholder", tr!("mint_files.save_as").into_owned());
			doc.set_attr(input, "title", tr!("mint_files.save_as").into_owned());
			doc.set_attr(input, "spellcheck", "false");
			doc.set_attr(input, "autocomplete", "off");
			self.name = Some(input);
			let draft = position
				.and_then(|p| p.draft)
				.filter(|(ticket, _)| *ticket == b.ticket);
			let name = draft.as_ref().map_or(target, |(_, name)| name.as_str());
			doc.set_input_value(input, name);
			let label = if preview.source == Side::Local {
				tr!("mint_files.upload")
			} else {
				tr!("mint_files.download")
			};
			control(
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
				Action::Confirm(b.ticket, input),
			);
			doc.add_class(ok, "accent");
			if !model::safe(name) {
				disable(doc, ok, true);
				doc.add_class(input, "mf-invalid");
			}
			doc.on_event(input, EventKind::Input, move |doc, _| {
				let invalid = !model::safe(doc.input_value(input));
				disable(doc, ok, invalid);
				doc.toggle_class(input, "mf-invalid", invalid);
			});
		} else if let Some(job) = &b.job {
			match job {
				Job::Copy(t) => {
					let label = if t.source == Side::Local {
						tr!("mint_files.upload")
					} else {
						tr!("mint_files.download")
					};
					let (src, dst) = t.paths();
					words(doc, details, "mf-lead", &format!("{label} · {}", t.destination().1));
					doc.set_attr(details, "title", format!("{src}\n→ {dst}"));
					self.line = Some(words(doc, details, "mf-hint", " "));
					self.progress(doc, b);
				},
				Job::List { .. } => {
					words(doc, details, "mf-hint", &tr!("mint_files.reading"));
				},
				Job::Open => {
					words(doc, details, "mf-hint", &tr!("mint_files.connecting"));
				},
			}
			if !matches!(job, Job::Open) {
				let label = if b.cancelling {
					tr!("mint_files.stopping")
				} else {
					tr!("mint_files.cancel")
				};
				let stop = control(doc, self.status, &b.key, "mf-cancel", &label, Action::Cancel);
				disable(doc, stop, b.cancelling);
			}
		} else {
			let message = if b.notice.is_empty() {
				tr!("mint_files.hint").into_owned()
			} else {
				b.notice.clone()
			};
			words(doc, details, if b.failed { "mf-error" } else { "mf-hint" }, &message);
			doc.set_attr(details, "title", message);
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
		}
	}

	fn progress(&self, doc: &mut Document, b: &Browser) {
		if let (Some(Job::Copy(t)), Some(line)) = (&b.job, self.line) {
			let percent = (b.progress as u128 * 100) / u128::from(t.size.max(1));
			doc.set_text(
				line,
				&format!("{} / {} · {percent}%", model::bytes(b.progress), model::bytes(t.size)),
			);
		}
	}

	fn history(&mut self, doc: &mut Document, b: &Browser) {
		let disabled = b.loading || b.job.is_some() || b.client.is_none();
		let tag = (b.recent.front().map_or(0, |r| r.id), b.expanded, disabled);
		if self.history_tag == Some(tag) {
			return;
		}
		self.history_tag = Some(tag);
		let root = self.history;
		for child in doc.children(root).to_vec() {
			doc.remove(child);
		}
		if b.recent.is_empty() {
			return;
		}
		let heading = tr!("mint_files.recent", count = b.recent.len());
		let toggle = button(doc, root, &b.key, "mf-history-toggle", &heading, Action::History);
		doc.set_attr(toggle, "aria-expanded", if b.expanded { "true" } else { "false" });
		stencil_kit::decorative_icon(doc, if b.expanded { Icon::Chev } else { Icon::ChevR }, toggle);
		doc.append_text(toggle, &heading);
		if !b.expanded {
			return;
		}
		let list = part(doc, root, "mf-transfers");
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
