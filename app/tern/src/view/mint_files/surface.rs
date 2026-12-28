//! Both placements use the same compact toolbar, panes and transfer strip.
//! A progress event only changes the status line. It never rebuilds a listing.
use stencil_i18n::tr;
use stencil_ui::EventKind;
use tern_icons::Icon;

use super::{Action, Browser, Document, Job, NodeId, Side, Tag, defer, model, update};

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

struct Column {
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
}

impl Column {
	fn new(doc: &mut Document, pair: NodeId, side: Side, key: &str) -> Self {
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
		Self { side, title, path, list, up, bar, prev, next, range, revision: None }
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
		let path = if local {
			b.local
				.as_ref()
				.map_or_else(|| "…".into(), |p| p.display().to_string())
		} else {
			b.remote.clone()
		};
		doc.set_text(self.path, &path);
		if let Some(parent) = doc.parent(self.path) {
			doc.patch_attr(parent, "title", path);
		}
		let mut range = if page.entries.is_empty() {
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
		doc.set_scroll(self.list, 0., 0.);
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

pub(super) struct View {
	pub root: NodeId,
	local:    Column,
	remote:   Column,
	status:   NodeId,
	mode:     Option<(u8, u64)>,
	line:     Option<NodeId>,
}

impl View {
	pub fn new(doc: &mut Document, parent: NodeId, b: &Browser) -> Self {
		let root = part(doc, parent, "tn-sftp");
		let pair = part(doc, root, "mf-columns");
		let local = Column::new(doc, pair, Side::Local, &b.key);
		let remote = Column::new(doc, pair, Side::Remote, &b.key);
		let status = part(doc, root, "mf-strip");
		Self { root, local, remote, status, mode: None, line: None }
	}

	pub fn draw(&mut self, doc: &mut Document, b: &Browser) {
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
		if self.mode == Some(tag) && matches!(mode, 2 | 3) {
			self.progress(doc, b);
			return;
		}
		self.local.update(doc, b);
		self.remote.update(doc, b);
		self.mode = Some(tag);
		for n in doc.children(self.status).to_vec() {
			doc.remove(n);
		}
		let details = part(doc, self.status, "mf-details");
		self.line = None;
		if let Some(preview) = &b.preview {
			let (src, dst) = preview.paths();
			words(doc, details, "mf-lead", &format!("{} · {}", src, model::bytes(preview.size)));
			words(doc, details, "mf-hint", &format!("→ {dst}"));
			doc.set_attr(details, "title", format!("{src}\n→ {dst}"));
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
			let ok =
				control(doc, self.status, &b.key, "mf-confirm", &label, Action::Confirm(b.ticket));
			doc.add_class(ok, "primary");
		} else if let Some(job) = &b.job {
			match job {
				Job::Copy(t) => {
					words(doc, details, "mf-lead", &t.name);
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
}
