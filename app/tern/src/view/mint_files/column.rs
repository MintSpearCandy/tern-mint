//! Keep the pane toolbars and rows alive between progress events, selection
//! changes and inline transfer reviews. Sort and filter only this bounded page.
use stencil_i18n::tr;
use stencil_ui::{EventKind, Key, PointerButton};
use tern_icons::Icon;

use super::{
	Action, Browser, Document, Job, NodeId, Side, Tag, model,
	surface::{button, disable, field, icon_button, issue, node, part, show, tool, words},
};
use crate::view::mint_files::navigation::{self, Sort};

pub(super) struct Column {
	pub panel: NodeId,
	pub list:  NodeId,
	side:      Side,
	back:      NodeId,
	forward:   NodeId,
	up:        NodeId,
	address:   NodeId,
	display:   NodeId,
	filter:    NodeId,
	area:      NodeId,
	stars:     NodeId,
	nav:       NodeId,
	headers:   Vec<(Sort, NodeId)>,
	prev:      NodeId,
	next:      NodeId,
	range:     NodeId,
	create:    NodeId,
	more:      NodeId,
	send:      NodeId,
	rows:      Vec<(usize, NodeId)>,
	key:       Option<(u64, Sort, bool, Option<String>)>,
}

impl Column {
	pub fn new(doc: &mut Document, pair: NodeId, side: Side, b: &Browser) -> Self {
		let key = &b.key;
		let local = side == Side::Local;
		let panel = part(doc, pair, "mf-side");
		doc.add_class(panel, if local { "mf-local" } else { "mf-remote" });
		let nav = part(doc, panel, "mf-nav");
		let dir = if local {
			tool(doc, nav, key, Icon::Monitor, &tr!("mint_files.choose"), Action::Choose)
		} else {
			tool(doc, nav, key, Icon::Globe, &tr!("mint_files.root"), Action::Root)
		};
		doc.add_class(dir, if local { "mf-choose" } else { "mf-root" });
		doc.add_class(dir, "mf-title");
		let title = if local {
			tr!("mint_files.local")
		} else {
			tr!("mint_files.remote")
		};
		words(doc, dir, "mf-label", &title);
		// An actual input always contains the complete path. The unfocused
		// label uses middle ellipsis so the current directory stays visible.
		let path = part(doc, nav, "mf-address");
		let address = field(doc, path, "mf-path", &tr!("mint_fs.address"));
		let face = part(doc, path, "mf-display");
		doc.set_attr(face, "aria-hidden", "true");
		let display = doc.append_text(face, " ");
		let key2 = key.clone();
		doc.on_event(address, EventKind::KeyDown, move |doc, event| {
			let Some(Key::Enter | Key::Escape) = event.key else {
				return;
			};
			event.prevent();
			event.stop();
			if event.key == Some(Key::Enter) {
				issue(doc, address, &key2, Action::Address(side, doc.input_value(address).to_owned()));
			}
			if let Some(path) = doc.state::<String>(address).cloned() {
				doc.set_input_value(address, &path)
			}
			doc.focus(panel);
		});
		doc.on_event(address, EventKind::Blur, move |doc, _| {
			if let Some(path) = doc.state::<String>(address).cloned()
				&& doc.input_value(address) != path
			{
				doc.set_input_value(address, &path)
			}
		});
		let back =
			tool(doc, nav, key, Icon::ArrowLeft, &tr!("mint_fs.prev"), Action::Travel(side, false));
		doc.add_class(back, "mf-prior");
		let forward =
			tool(doc, nav, key, Icon::ArrowRight, &tr!("mint_fs.next"), Action::Travel(side, true));
		doc.add_class(forward, "mf-forward");
		let up = tool(doc, nav, key, Icon::ArrowUp, &tr!("mint_files.up"), Action::Up(side));
		doc.add_class(up, "mf-up");
		let reload =
			tool(doc, nav, key, Icon::Refresh, &tr!("mint_files.reload"), Action::Reload(side));
		doc.add_class(reload, "mf-reload");
		let home = tool(doc, nav, key, Icon::Home, &tr!("mint_files.home"), Action::Home(side));
		doc.add_class(home, "mf-home");
		let find =
			tool(doc, nav, key, Icon::Funnel, &tr!("mint_fs.filter"), Action::ToggleFilter(side));
		doc.add_class(find, "mf-find");
		let stars = icon_button(doc, nav, "mf-stars", Icon::Star, &tr!("mint_fs.marks"));
		doc.add_class(stars, "mf-tool");
		let key2 = key.clone();
		doc.on_event(stars, EventKind::Click, move |doc, _| {
			issue(doc, stars, &key2, Action::Saved(side, stars))
		});
		let area = part(doc, panel, "mf-search");
		let filter = field(doc, area, "mf-filter", &tr!("mint_fs.filter"));
		let key2 = key.clone();
		doc.on_event(filter, EventKind::Input, move |doc, _| {
			issue(doc, filter, &key2, Action::Search(side, doc.input_value(filter).to_string()))
		});
		tool(doc, area, key, Icon::X, &tr!("mint_files.cancel"), Action::ToggleFilter(side));
		doc.set_attr(area, "hidden", true);
		doc.set_attr(panel, "tabindex", "-1");
		let heading = part(doc, panel, "mf-headings");
		let mut headers = Vec::new();
		for (sort, label, class) in [
			(Sort::Name, tr!("mint_fs.name"), "mf-name"),
			(Sort::Size, tr!("mint_fs.size"), "mf-size"),
			(Sort::Time, tr!("mint_fs.time"), "mf-time"),
			(Sort::Mode, tr!("mint_fs.mode"), "mf-mode"),
		] {
			if local && sort == Sort::Mode {
				continue;
			}
			let id = button(doc, heading, key, class, &label, Action::Sort(side, sort));
			doc.append_text(id, &label);
			headers.push((sort, id))
		}
		let list = part(doc, panel, "mf-list");
		doc.set_attr(list, "role", "listbox");
		doc.set_attr(list, "aria-label", title.into_owned());
		doc.set_attr(list, "aria-multiselectable", "true");
		let offset = if local {
			b.scroll.local.clone()
		} else {
			b.scroll.remote.clone()
		};
		doc.on_event(list, EventKind::Scroll, move |doc, _| offset.set(doc.node(list).scroll.y));
		let key2 = key.clone();
		doc.on_event(list, EventKind::PointerDown, move |doc, ev| {
			if ev.button == PointerButton::Secondary && doc.closest(ev.target, ".mf-row").is_none() {
				ev.stop();
				ev.prevent();
				issue(doc, list, &key2, Action::Menu(side, None, ev.x, ev.y));
			}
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
		let create =
			tool(doc, bottom, key, Icon::FolderPlus, &tr!("mint_fs.mkdir"), Action::Name(side, false));
		doc.add_class(create, "mf-mkdir");
		let more = icon_button(doc, bottom, "mf-more", Icon::More, &tr!("mint_fs.more"));
		doc.add_class(more, "mf-tool");
		let key2 = key.clone();
		doc.on_event(more, EventKind::Click, move |doc, _| {
			let r = doc.rect(more).raw();
			issue(doc, more, &key2, Action::Menu(side, None, r.x, r.bottom()))
		});
		let label = if local {
			tr!("mint_files.upload")
		} else {
			tr!("mint_files.download")
		};
		let send = button(doc, bottom, key, "mf-send", &label, Action::Send(side));
		if !local {
			stencil_kit::decorative_icon(doc, Icon::ArrowLeft, send);
		}
		doc.append_text(send, &label);
		if local {
			stencil_kit::decorative_icon(doc, Icon::ArrowRight, send);
		}
		Self {
			panel,
			list,
			side,
			back,
			forward,
			up,
			address,
			display,
			filter,
			area,
			stars,
			nav,
			headers,
			prev,
			next,
			range,
			create,
			more,
			send,
			rows: Vec::new(),
			key: None,
		}
	}

	pub fn reveal(&self, doc: &mut Document, index: usize) {
		if let Some(&(_, row)) = self.rows.iter().find(|&&(i, _)| i == index)
			&& doc.contains(row)
		{
			doc.focus(row);
			doc.scroll_into_view_within(row, self.list, stencil_ui::ScrollBlock::Nearest);
		}
	}

	pub fn update(&mut self, doc: &mut Document, b: &Browser) {
		let side = self.side;
		let local = side == Side::Local;
		let page = b.selected(side);
		let pane = b.pane(side);
		let ready = if local {
			b.local.is_some()
		} else {
			b.client.is_some() && !b.host.is_empty()
		};
		let busy = b.loading || b.job.is_some() || b.preview.is_some() || b.detail.is_some();
		let locked = busy || (!ready && !local);
		let can_up = if local {
			b.local.as_ref().and_then(|p| p.parent()).is_some()
		} else {
			model::parent(&b.remote).is_some()
		};
		for id in doc.children(self.nav).to_vec() {
			disable(
				doc,
				id,
				locked
					|| (id == self.up && !can_up)
					|| (id == self.back && !pane.can_go(false))
					|| (id == self.forward && !pane.can_go(true)),
			);
		}
		disable(doc, self.address, locked);
		disable(doc, self.filter, locked);
		show(doc, self.prev, page.offset > 0 || page.truncated);
		show(doc, self.next, page.offset > 0 || page.truncated);
		disable(doc, self.prev, locked || page.offset == 0);
		disable(doc, self.next, locked || !page.truncated || page.offset >= model::MAX_OFFSET);
		doc.toggle_class(self.stars, "mf-starred", pane.marked());
		doc.toggle_class(self.list, "mf-busy", locked);
		show(doc, self.create, b.manages(side));
		disable(doc, self.create, locked || page.revision == 0);
		disable(doc, self.more, locked);
		disable(doc, self.send, locked || !b.can_send(side));
		if let Some(id) = doc.children(self.area).last().copied() {
			disable(doc, id, locked);
		}
		let selection_count = pane.selection.len();
		let changed = self.key.as_ref().is_none_or(|(rev, order, desc, filter)| {
			*rev != page.revision
				|| *order != pane.sort
				|| *desc != pane.descending
				|| *filter != pane.filter
		});
		for &(order, id) in &self.headers {
			disable(doc, id, locked);
			if changed {
				let active = order == pane.sort;
				doc.toggle_class(id, "mf-sort", active);
				doc.patch_attr(
					id,
					"aria-sort",
					if active {
						if pane.descending {
							"descending"
						} else {
							"ascending"
						}
					} else {
						"none"
					},
				);
				for old in doc.children(id).to_vec().into_iter().skip(1) {
					doc.remove(old)
				}
				if active {
					stencil_kit::decorative_icon(
						doc,
						if pane.descending {
							Icon::Chev
						} else {
							Icon::ChevUp
						},
						id,
					);
				}
			}
		}
		if changed {
			let was_open = self.key.as_ref().is_some_and(|(_, _, _, f)| f.is_some());
			let reset = self.key.as_ref().is_some_and(|(_, order, desc, f)| {
				*order != pane.sort || *desc != pane.descending || *f != pane.filter
			});
			self.key = Some((page.revision, pane.sort, pane.descending, pane.filter.clone()));
			let path = pane.current().unwrap_or(if local { "" } else { "." });
			doc.set_state(self.address, path.to_owned());
			if !local && path == "." {
				doc.set_text(self.display, &tr!("mint_files.home"));
			} else {
				doc.set_text(self.display, path);
			}
			doc.set_attr(self.address, "title", path.to_owned());
			if doc.input_value(self.address) != path {
				doc.set_input_value(self.address, path)
			}
			show(doc, self.area, pane.filter.is_some());
			if let Some(filter) = &pane.filter {
				if doc.input_value(self.filter) != filter {
					doc.set_input_value(self.filter, filter);
				}
				if !was_open {
					doc.focus(self.filter);
				}
			} else if was_open && doc.focused_within(self.area).is_some() {
				doc.focus(self.panel);
			}
			let y = if reset {
				0.
			} else if local {
				b.scroll.local.get()
			} else {
				b.scroll.remote.get()
			};
			self.fill(doc, b);
			doc.set_scroll(self.list, 0., y);
		}
		let mut count = if selection_count > 0 {
			tr!("mint_fs.selected", count = selection_count)
		} else if pane.filter.is_some() {
			format!("{} / {}", self.rows.len(), page.entries.len())
		} else if page.offset == 0 && !page.truncated {
			tr!("mint_files.count", count = page.entries.len())
		} else if page.entries.is_empty() {
			"0".into()
		} else {
			format!("{}–{}", page.offset + 1, page.offset + page.entries.len())
		};
		if page.skipped {
			count.push_str(" · ");
			count.push_str(&tr!("mint_files.skipped"));
		}
		doc.set_text(self.range, &count);
		self.mark(doc, b)
	}

	fn mark(&self, doc: &mut Document, b: &Browser) {
		let pane = b.pane(self.side);
		let source = b.preview.as_ref().or(match &b.job {
			Some(Job::Copy(t)) => Some(t),
			_ => None,
		});
		let src = source.filter(|p| {
			p.source == self.side
				&& if self.side == Side::Local {
					p.local.parent() == b.local.as_deref()
				} else {
					model::parent(&p.remote) == Some(&b.remote)
				}
		});
		let page = b.selected(self.side);
		for &(i, row) in &self.rows {
			let on =
				src.is_some_and(|p| p.name == page.entries[i].name) || pane.selection.contains(&i);
			doc.toggle_class(row, "mf-source", on);
			doc.patch_attr(row, "aria-selected", if on { "true" } else { "false" });
		}
	}

	fn fill(&mut self, doc: &mut Document, b: &Browser) {
		let side = self.side;
		let page = b.selected(side);
		let revision = page.revision;
		let indices = b.pane(side).rows(page);
		let zone = jiff::tz::TimeZone::system();
		self.rows.clear();
		for old in doc.children(self.list).to_vec() {
			doc.remove(old)
		}
		if indices.is_empty() && revision != 0 {
			words(
				doc,
				self.list,
				"mf-empty",
				&if page.entries.is_empty() {
					tr!("mint_files.empty")
				} else {
					tr!("mint_fs.no_match")
				},
			);
		}
		for idx in indices {
			let e = &page.entries[idx];
			let name = e.label();
			let row = node(doc, self.list, "mf-row", Tag::Button);
			doc.set_attr(row, "role", "option");
			doc.set_attr(
				row,
				"aria-label",
				if e.enabled() {
					name.to_string()
				} else {
					format!("{} · {}", name, tr!("mint_files.unsupported"))
				},
			);
			doc.add_class(row, if e.dir() { "mf-directory" } else { "mf-file" });
			let glyph = if !e.enabled() {
				Icon::Link
			} else {
				// Match Tern's file browser without probing file contents or
				// requesting any extra metadata over SSH.
				let entry = if e.dir() {
					stencil_icons::Entry::Folder { open: false }
				} else {
					stencil_icons::Entry::File { exec: e.mode.is_some_and(|p| p & 0o111 != 0) }
				};
				Icon::from(stencil_icons::Icon::for_entry(&e.name, entry))
			};
			let icon = stencil_kit::decorative_icon(doc, glyph, row);
			if !e.dir() && e.enabled() {
				use stencil_files::kind::FileKind;
				let exec = e.mode.is_some_and(|mode| mode & 0o111 != 0);
				match FileKind::of(e.name.as_bytes(), false, exec) {
					FileKind::Script | FileKind::Build => doc.add_class(icon, "mf-run"),
					FileKind::Data | FileKind::Image | FileKind::Code | FileKind::Markdown => {
						doc.add_class(icon, "mf-doc")
					},
					FileKind::Archive => doc.add_class(icon, "mf-archive"),
					_ => {},
				}
			}
			words(doc, row, "mf-name", &name);
			let size = if e.dir() {
				String::new()
			} else {
				e.size.map_or_else(|| "—".into(), model::bytes)
			};
			words(doc, row, "mf-size", &size);
			let date = e
				.mtime
				.and_then(|s| i64::try_from(s).ok())
				.and_then(|s| jiff::Timestamp::from_second(s).ok())
				.map_or_else(
					|| "—".into(),
					|t| {
						t.to_zoned(zone.clone())
							.strftime("%Y-%m-%d %H:%M")
							.to_string()
					},
				);
			words(doc, row, "mf-time", &date);
			if side == Side::Remote {
				words(doc, row, "mf-mode", &navigation::permissions(e.mode));
			}
			self.rows.push((idx, row));
			if !e.enabled() {
				disable(doc, row, true);
				continue;
			}
			if !e.dir() {
				crate::view::mint_files::drop::arm(doc, row, &b.key, side, idx, revision);
			}
			let key = b.key.clone();
			doc.on_event(row, EventKind::PointerDown, move |doc, ev| {
				if ev.button == PointerButton::Secondary {
					ev.stop();
					ev.prevent();
					issue(doc, row, &key, Action::Menu(side, Some((idx, revision)), ev.x, ev.y))
				}
			});
			let key = b.key.clone();
			doc.on_event(row, EventKind::Click, move |doc, ev| {
				if ev.button == PointerButton::Primary {
					issue(
						doc,
						row,
						&key,
						Action::Select(
							side,
							idx,
							revision,
							ev.mods.shift,
							ev.mods.primary || ev.mods.secondary,
						),
					);
				}
			});
			let key = b.key.clone();
			doc.on_event(row, EventKind::DblClick, move |doc, ev| {
				if ev.button == PointerButton::Primary {
					ev.prevent();
					ev.stop();
					issue(doc, row, &key, Action::Open(side, idx, revision));
				}
			});
		}
	}
}
