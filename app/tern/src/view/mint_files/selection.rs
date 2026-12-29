//! Selection, menus and confirmed transfers use the same immutable listing
//! revision. A menu from an old page cannot retarget a later session.
use std::collections::VecDeque;

use stencil_i18n::tr;
use stencil_kit::MenuItem;
use tern_icons::Icon;

use super::{
	Action, Browser, Document, Job, NodeId, Pane, Preview, Side, Tern, defer, drop, model,
	navigation, operations, update,
};
use crate::view::menus;

impl Browser {
	pub(super) fn pane(&self, side: Side) -> &Pane {
		match side {
			Side::Local => &self.local_nav,
			Side::Remote => &self.remote_nav,
		}
	}

	pub(super) fn pane_mut(&mut self, side: Side) -> &mut Pane {
		match side {
			Side::Local => &mut self.local_nav,
			Side::Remote => &mut self.remote_nav,
		}
	}

	pub(super) fn select(&mut self, side: Side, index: usize, extend: bool, toggle: bool) {
		self.focus_side = side;
		match side {
			Side::Local => self
				.local_nav
				.select(&self.local_page, index, extend, toggle),
			Side::Remote => self
				.remote_nav
				.select(&self.remote_page, index, extend, toggle),
		}
	}

	pub(super) fn step(&mut self, app: &mut Tern, side: Side, key: stencil_ui::Key, extend: bool) {
		use stencil_ui::Key;
		let pane = self.pane(side);
		let page = self.selected(side);
		let rows: Vec<_> = pane
			.rows(page)
			.into_iter()
			.filter(|&i| page.entries[i].enabled())
			.collect();
		let Some(&last) = rows.last() else { return };
		let index = match (key, pane.cursor.and_then(|c| rows.iter().position(|&i| i == c))) {
			(Key::Home, _) => rows[0],
			(Key::End, _) | (Key::Up, None) => last,
			(_, None) => rows[0],
			(Key::Up, Some(i)) => rows[i.saturating_sub(1)],
			(Key::PageUp, Some(i)) => rows[i.saturating_sub(10)],
			(Key::PageDown, Some(i)) => rows[(i + 10).min(rows.len() - 1)],
			(_, Some(i)) => rows[(i + 1).min(rows.len() - 1)],
		};
		self.select(side, index, extend, false);
		if let Some(view) = self.view.as_ref() {
			view.reveal(&mut app.ui, side, index);
		}
	}

	pub(super) fn select_all(&mut self, side: Side) {
		let page = self.selected(side);
		let indices: Vec<_> = self
			.pane(side)
			.rows(page)
			.into_iter()
			.filter(|&i| page.entries[i].enabled())
			.collect();
		self.focus_side = side;
		let pane = self.pane_mut(side);
		pane.anchor = indices.first().copied();
		pane.cursor = indices.last().copied();
		pane.selection = indices;
	}

	pub(super) fn visit(&mut self, app: &mut Tern, side: Side, path: &str) {
		if !path.is_empty() && model::safe_path(path) {
			match side {
				Side::Local if std::path::Path::new(path).is_absolute() => {
					self.scan(app, Some(path.into()), 0);
					return;
				},
				Side::Remote if let Some(dir) = navigation::remote_path(path) => {
					self.list(dir, 0);
					return;
				},
				_ => {},
			}
		}
		self.pane_mut(side).cancel_travel();
		self.message(tr!("mint_fs.bad_path"), true);
	}

	pub(super) fn can_send(&self, side: Side) -> bool {
		self.client.is_some()
			&& self.local.is_some()
			&& self.remote_page.revision != 0
			&& self.pane(side).can_transfer(self.selected(side))
	}

	pub(super) fn review_selection(&mut self, app: &mut Tern, side: Side) {
		let Some(local) = &self.local else { return };
		if !self.can_send(side) {
			return;
		}
		let page = self.selected(side);
		let pane = self.pane(side);
		let Some(files) = pane
			.selection
			.iter()
			.map(|&i| Preview::new(local, &self.remote, side, &page.entries[i]))
			.collect::<Option<VecDeque<_>>>()
		else {
			return;
		};
		self.review(app, files);
	}

	pub(super) fn review(&mut self, app: &mut Tern, mut files: VecDeque<Preview>) {
		let Some(first) = files.front() else { return };
		if first.source == Side::Local {
			drop::inspect(app, self, tr!("mint_files.source_changed").into_owned(), move || {
				files.into_iter().map(Preview::checked).collect()
			});
		} else {
			self.preview = files.pop_front();
			self.pending = files;
		}
	}

	pub(super) fn dismiss_review(&mut self) {
		self.ticket += 1;
		self.preview = None;
		self.pending.clear();
		self.detail = None;
		self.message("", false);
	}

	pub(super) fn can_pause(&self) -> bool {
		self.transfer_pause
			&& !self.cancelling
			&& self.waiting_pause.is_none()
			&& matches!(&self.job,Some(Job::Copy(t)) if self.progress>0 && self.progress<t.size)
	}

	/// Only called after a confirmation, or after successful completion of
	/// the previous item in that same reviewed batch. Stop on first failure.
	pub(super) fn start_copy(&mut self, t: Preview) {
		if t.source == Side::Local && !self.upload_stamp {
			self.pending.clear();
			self.message(tr!("mint_files.update_helper"), true);
			return;
		}
		let Some(request) = t.request(self.serial + 1, self.download_mtime) else {
			self.pending.clear();
			self.message(tr!("mint_files.source_changed"), true);
			return;
		};
		self.serial += 1;
		self.progress = 0;
		self.waiting_pause = None;
		self.paused = false;
		self.job = Some(Job::Copy(t));
		if let Err(e) = self.send(request) {
			self.ended(e)
		}
	}

	fn item(&self, text: impl Into<String>, icon: Icon, action: Action) -> MenuItem {
		let key = self.key.clone();
		let (ticket, revision, local) = (self.ticket, self.serial, self.local_seq);
		let view = self.view.as_ref().map(|v| v.root);
		MenuItem::new(text.into())
			.lead(icon)
			.on_click(move |doc: &mut Document| {
				let (key, action) = (key.clone(), action.clone());
				defer(doc, move |app| {
					update(app, &key, |app, b| {
						if b.ticket == ticket
							&& b.serial == revision
							&& b.local_seq == local
							&& b.active(app)
							&& b.view.as_ref().map(|v| v.root) == view
						{
							b.act(app, action);
						}
					})
				})
			})
	}

	pub(super) fn saved(&self, app: &mut Tern, side: Side, anchor: NodeId) {
		let pane = self.pane(side);
		let label = if pane.marked() {
			tr!("mint_fs.unmark")
		} else {
			tr!("mint_fs.mark")
		};
		let mut items = vec![self.item(label, Icon::Star, Action::Mark(side))];
		if !pane.marks.is_empty() {
			items.push(MenuItem::separator());
			items.extend(
				pane
					.marks
					.iter()
					.map(|dir| self.item(dir.clone(), Icon::Folder, Action::Address(side, dir.clone()))),
			);
		}
		menus::toggle_below(app, anchor, items);
	}

	pub(super) fn menu(
		&mut self,
		app: &mut Tern,
		side: Side,
		pick: Option<(usize, u64)>,
		x: f32,
		y: f32,
	) {
		if let Some((index, rev)) = pick {
			if self.selected(side).revision != rev {
				return;
			}
			if !self.pane(side).selection.contains(&index) {
				self.select(side, index, false, false)
			}
		}
		self.focus_side = side;
		let pane = self.pane(side);
		let page = self.selected(side);
		let mut items = Vec::new();
		let current = pane.selected(page);
		if let Some(entry) = current {
			if entry.dir() {
				items.push(self.item(
					tr!("mint_fs.open"),
					Icon::FolderOpen,
					Action::Open(side, pane.selection[0], page.revision),
				));
			} else if self.manages(side) {
				items.push(
					self
						.item(tr!("mint_fs.preview"), Icon::Eye, Action::Preview(side))
						.disabled(!operations::previewable(entry)),
				);
			}
		}
		if self.can_send(side) {
			let (label, icon) = if side == Side::Local {
				(tr!("mint_files.upload"), Icon::ArrowRight)
			} else {
				(tr!("mint_files.download"), Icon::ArrowLeft)
			};
			items.push(self.item(label, icon, Action::Send(side)));
		}
		if self.manages(side) {
			if current.is_some() {
				items.push(
					self
						.item(tr!("mint_fs.rename"), Icon::FilesPen, Action::Name(side, true))
						.keys("F2"),
				);
			}
			items.push(
				self
					.item(tr!("mint_fs.mkdir"), Icon::FolderPlus, Action::Name(side, false))
					.keys("Ctrl+Shift+N"),
			);
		}
		if !items.is_empty() {
			items.push(MenuItem::separator())
		}
		if side == Side::Local {
			items.push(self.item(tr!("mint_files.choose"), Icon::FolderGo, Action::Choose))
		} else {
			items.push(self.item(tr!("mint_files.root"), Icon::Server, Action::Root))
		}
		items.push(self.item(tr!("mint_files.home"), Icon::Home, Action::Home(side)));
		items.push(
			self
				.item(tr!("mint_files.reload"), Icon::Refresh, Action::Reload(side))
				.keys("F5"),
		);
		items.push(
			self
				.item(tr!("mint_fs.filter"), Icon::Funnel, Action::ToggleFilter(side))
				.keys("Ctrl+F"),
		);
		menus::open_at(app, x, y, items);
	}
}
