//! The foreground page, independent tab and split share one per-launch file
//! channel. No password, alias lookup or shell input is involved in attaching a
//! view.
mod column;
mod drop;
mod model;
mod navigation;
mod operations;
mod selection;
#[path = "../../../../tools/mint/ssh/src/channel/stamp.rs"]
mod stamp;
mod surface;

use std::{
	collections::{BTreeMap, VecDeque},
	path::PathBuf,
};

use model::{Outcome, Page, Preview, Side, Transfer};
use navigation::{Pane, Sort};
use operations::Detail;
use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_thread::Qos;
use stencil_ui::{
	Document, NodeId, Tag,
	css::Property as P,
	top_layer::{InputTrap, KeyScope, LayerTier},
};
use stencil_window::system::{DialogResult, OpenDialog, Pick};

use super::{Tern, defer, mint_channels};
use crate::{mint_channel::Client, session::file::Where};

const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-files.css");

#[derive(Default)]
pub(super) struct Sessions {
	items: BTreeMap<String, Browser>,
}

impl Sessions {
	pub(super) fn copying(&self) -> bool {
		self.items.values().any(Browser::copying)
	}

	/// Use the monotonically increasing request number, never a path or
	/// byte counter. Progress must not invalidate an in-flight decision.
	pub(super) fn copy_ticket(&self, key: &str, terminal: u64) -> Option<u64> {
		let b = self.items.get(key)?;
		(b.terminal == terminal && b.copying()).then_some(b.serial)
	}
}

struct Browser {
	key:            String,
	terminal:       u64,
	auto:           bool,
	block:          Option<u64>,
	front:          Option<NodeId>,
	local_nav:      Pane,
	remote_nav:     Pane,
	focus_side:     Side,
	file_ops:       bool,
	transfer_pause: bool,
	download_mtime: bool,
	paused:         bool,
	waiting_pause:  Option<bool>,
	pending:        VecDeque<Preview>,
	detail:         Option<Detail>,
	view:           Option<surface::View>,
	position:       Option<surface::Position>,
	client:         Option<Client>,
	host:           String,
	upload_stamp:   bool,
	local:          Option<PathBuf>,
	remote:         String,
	local_page:     Page,
	remote_page:    Page,
	local_seq:      u64,
	loading:        bool,
	serial:         u64,
	ticket:         u64,
	job:            Option<Job>,
	preview:        Option<Preview>,
	progress:       u64,
	cancelling:     bool,
	notice:         String,
	failed:         bool,
	recent:         VecDeque<Transfer>,
	expanded:       bool,
	scroll:         surface::Scroll,
}

enum Job {
	Open,
	List { path: String, offset: usize },
	Copy(Preview),
	Read(model::Entry),
	Change,
}

#[derive(Clone)]
enum Action {
	Home(Side),
	Root,
	Up(Side),
	Reload(Side),
	Page(Side, bool),
	Choose,
	Back,
	Escape,
	Pin(Where),
	Address(Side, String),
	Travel(Side, bool),
	Mark(Side),
	Sort(Side, Sort),
	ToggleFilter(Side),
	Search(Side, String),
	Select(Side, usize, u64, bool, bool),
	All(Side),
	OpenSelection(Side),
	Step(Side, stencil_ui::Key, bool),
	ClearHistory,
	Open(Side, usize, u64),
	Send(Side),
	Drag(Side, usize, u64),
	Name(Side, bool),
	Change(u64, NodeId),
	Pause,
	Preview(Side),
	Menu(Side, Option<(usize, u64)>, f32, f32),
	Saved(Side, NodeId),
	Confirm(u64, NodeId),
	Cancel,
	Dismiss,
	Reconnect,
	History,
	Retry(u64),
}

impl Browser {
	fn new(key: &str, terminal: u64) -> Self {
		Self {
			key: key.into(),
			terminal,
			auto: false,
			block: None,
			front: None,
			local_nav: Pane::default(),
			remote_nav: Pane::default(),
			focus_side: Side::Remote,
			file_ops: false,
			transfer_pause: false,
			download_mtime: false,
			paused: false,
			waiting_pause: None,
			pending: VecDeque::new(),
			detail: None,
			view: None,
			position: None,
			client: None,
			host: String::new(),
			upload_stamp: false,
			local: None,
			remote: ".".into(),
			local_page: Page::default(),
			remote_page: Page::default(),
			local_seq: 0,
			loading: false,
			serial: 0,
			ticket: 0,
			job: None,
			preview: None,
			progress: 0,
			cancelling: false,
			notice: String::new(),
			failed: false,
			recent: VecDeque::new(),
			expanded: false,
			scroll: surface::Scroll::default(),
		}
	}

	fn message(&mut self, msg: impl Into<String>, failed: bool) {
		self.notice = msg.into();
		self.failed = failed;
	}

	fn selected(&self, side: Side) -> &Page {
		match side {
			Side::Remote => &self.remote_page,
			Side::Local => &self.local_page,
		}
	}

	fn visible(&self) -> bool {
		self.front.is_some() || self.block.is_some()
	}

	fn copying(&self) -> bool {
		matches!(self.job, Some(Job::Copy(_)))
	}

	fn window_ready(app: &Tern) -> bool {
		app.session.window_focused
			&& app.ui.window_focused()
			&& !app.session.is_locked(app.session.space)
	}

	fn active(&self, app: &Tern) -> bool {
		Self::window_ready(app)
			&& app.session.focus_id() == Some(self.block.unwrap_or(self.terminal))
			&& app.session.pane(self.terminal).is_some_and(|pane| {
				pane.error.is_none()
					&& pane.exited.is_none()
					&& pane
						.mint_channel
						.as_ref()
						.is_some_and(|launch| launch.kind == "files" && launch.id == self.key)
			})
			&& self.view.as_ref().is_some_and(|v| {
				app.ui.contains(v.root) && app.ui.visible(v.root) && app.ui.layer_allows(v.root)
			})
	}

	fn record(&mut self, outcome: Outcome) {
		let Some(Job::Copy(t)) = &self.job else {
			return;
		};
		self.recent.truncate(23);
		self.recent.push_front(Transfer {
			id: self.serial,
			preview: t.clone(),
			bytes: if matches!(outcome, Outcome::Done) {
				t.size
			} else {
				self.progress
			},
			outcome,
		});
	}

	fn refresh(&mut self, app: &mut Tern) {
		if let Some(mut view) = self.view.take()
			&& app.ui.contains(view.root)
		{
			let position = self.position.take();
			view.draw(&mut app.ui, self, position);
			self.view = Some(view);
		}
	}

	fn connect(&mut self, app: &mut Tern) {
		self.client = None;
		self.upload_stamp = false;
		self.file_ops = false;
		self.transfer_pause = false;
		self.download_mtime = false;
		self.pending.clear();
		self.detail = None;
		self.job = Some(Job::Open);
		self.preview = None;
		self.message("", false);
		self.serial += 1;
		let client = if self.auto {
			Client::files_after_login(&self.key)
		} else {
			Client::open("files", &self.key)
		};
		match client {
			Ok(client) => {
				let key = self.key.clone();
				client.watch(&mut app.ui, app.stage.root(), move |doc| {
					let key = key.clone();
					defer(doc, move |app| update(app, &key, |app, b| b.receive(app)));
				});
				self.client = Some(client);
			},
			Err(e) => self.ended(e),
		}
	}

	fn ended(&mut self, message: String) {
		self.record(Outcome::Failed(message.clone()));
		self.auto = false;
		self.pending.clear();
		self.detail = None;
		self.waiting_pause = None;
		self.remote_nav.cancel_travel();
		self.client = None;
		self.job = None;
		self.cancelling = false;
		self.preview = None;
		self.message(message, true);
	}

	fn send(&self, request: Value) -> Result<(), String> {
		self
			.client
			.as_ref()
			.ok_or_else(|| tr!("mint_files.expired").into_owned())?
			.send(request)
	}

	fn list(&mut self, path: String, offset: usize) {
		if self.job.is_some() || offset > model::MAX_OFFSET {
			return;
		}
		self.preview = None;
		self.serial += 1;
		let request = json!({"op":"list","remote":path,"offset":offset,"id":self.serial});
		match self.send(request) {
			Ok(()) => self.job = Some(Job::List { path, offset }),
			Err(e) => self.ended(e),
		}
	}

	fn scan(&mut self, app: &mut Tern, dir: Option<PathBuf>, offset: usize) {
		if offset > model::MAX_OFFSET {
			return;
		}
		self.preview = None;
		self.loading = true;
		self.local_seq += 1;
		let serial = self.local_seq;
		let key = self.key.clone();
		let (tx, rx) = flume::bounded::<Result<(PathBuf, Page), String>>(1);
		let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
			let key = key.clone();
			defer(doc, move |app| {
				update(app, &key, |_, b| {
					if serial != b.local_seq {
						return;
					}
					b.loading = false;
					match result {
						Ok((path, mut page)) => {
							if b.local.as_ref() != Some(&path) || b.local_page.offset != page.offset {
								b.scroll.local.set(0.);
							}
							page.revision = serial;
							b.local_nav.entered(path.display().to_string());
							b.local = Some(path);
							b.local_page = page;
						},
						Err(e) => {
							b.local_nav.cancel_travel();
							b.message(e, true)
						},
					}
				})
			});
		});
		if let Err(e) = stencil_thread::blocking::run(Qos::User, move || {
			if tx.send(model::local(dir, offset)).is_ok() {
				wake.wake();
			}
		}) {
			self.loading = false;
			self.message(e.to_string(), true);
		}
	}

	fn receive(&mut self, app: &mut Tern) {
		while let Some(client) = self.client.as_ref() {
			match client.try_recv() {
				Ok(None) => break,
				Err(e) => {
					self.ended(e);
					break;
				},
				Ok(Some(msg)) => self.event(app, msg),
			}
		}
	}

	fn event(&mut self, app: &mut Tern, mut msg: Value) {
		if msg["event"] == "error" && msg["code"] == "source_changed" {
			msg["message"] = json!(tr!("mint_files.source_changed").into_owned());
		}
		let event = msg["event"].as_str().unwrap_or_default();
		if matches!(self.job, Some(Job::Open)) {
			if event != "ready" || msg["version"] != 1 {
				self.ended(tr!("mint_files.expired").into_owned());
				return;
			}
			self.upload_stamp = msg["upload_stamp"] == 1;
			self.file_ops = msg["file_ops"] == 1;
			self.transfer_pause = msg["transfer_pause"] == 1;
			self.download_mtime = msg["download_mtime"] == 1;
			self.host = format!(
				"{}@{}:{}",
				msg["user"].as_str().unwrap_or_default(),
				msg["host"].as_str().unwrap_or_default(),
				msg["port"]
			);
			self.job = None;
			if std::mem::take(&mut self.auto) {
				// Finish login in place. Do not interrupt a different session
				// or open a hidden folder because focus changed while waiting.
				if !Self::window_ready(app)
					|| mint_channels::focused(app, "files").as_ref() != Some(&self.key)
					|| app.session.focus_id() != Some(self.terminal)
					|| app
						.ui
						.query_all_in(app.regions.panel, ".mdl")
						.is_ok_and(|items| !items.is_empty())
				{
					return;
				}
				show(app, self);
				self.scan(app, self.local.clone(), self.local_page.offset);
			}
			self.list(self.remote.clone(), self.remote_page.offset);
			return;
		}
		if msg["id"].as_u64() != Some(self.serial) {
			return;
		}
		if event == "progress" {
			if let Some(Job::Copy(t)) = &self.job {
				self.progress = msg["bytes"].as_u64().unwrap_or_default().min(t.size);
				if let Some(paused) = msg["paused"].as_bool() {
					self.paused = paused;
					if self.waiting_pause == Some(paused) {
						self.waiting_pause = None
					}
				}
			}
			return;
		}
		if let Some(Job::Copy(t)) = &self.job {
			match event {
				"done" if msg["bytes"].as_u64() == Some(t.size) => self.record(Outcome::Done),
				"cancelled" => self.record(Outcome::Cancelled),
				"error" => {
					self.record(Outcome::Failed(msg["message"].as_str().unwrap_or_default().to_owned()))
				},
				_ => {
					self.ended(tr!("mint_files.expired").into_owned());
					return;
				},
			}
		}
		let Some(job) = self.job.take() else {
			return;
		};
		if self.cancelling {
			self.pending.clear();
		}
		self.cancelling = false;
		if event != "listing" {
			self.remote_nav.cancel_travel();
		}
		if event != "done" {
			self.pending.clear();
		}
		self.waiting_pause = None;
		match (event, job) {
			("text", Job::Read(item)) => {
				let Some(text) = msg["text"]
					.as_str()
					.filter(|s| item.size.is_some_and(|size| operations::text_ok(s, size)))
				else {
					self.message(tr!("mint_fs.not_text"), true);
					return;
				};
				if self.active(app) {
					self.detail =
						Some(Detail::Text { side: Side::Remote, name: item.name, text: text.to_owned() });
				}
			},
			("changed", Job::Change) => self.navigate(app, Side::Remote, self.remote_page.offset),
			("listing", Job::List { path, offset }) => {
				let Ok(mut page) = serde_json::from_value::<Page>(msg) else {
					self.ended(tr!("mint_files.expired").into_owned());
					return;
				};
				if page.entries.len() > model::PAGE {
					self.ended(tr!("mint_files.expired").into_owned());
					return;
				}
				page.offset = offset;
				page.revision = self.serial;
				page.sort();
				if self.remote != path || self.remote_page.offset != offset {
					self.scroll.remote.set(0.);
				}
				self.remote_page = page;
				self.remote_nav.entered(path.clone());
				self.remote = path;
			},
			("done", Job::Copy(t)) if msg["bytes"].as_u64() == Some(t.size) => {
				if let Some(next) = self.pending.pop_front() {
					self.start_copy(next);
					return;
				}
				self.message(
					format!(
						"{} · {} · {}",
						tr!("mint_files.done"),
						t.destination().1,
						model::bytes(t.size)
					),
					false,
				);
				if self.visible() {
					let target = if t.source == Side::Local {
						Side::Remote
					} else {
						Side::Local
					};
					// Retrying may write to a directory other than the one now
					// shown. Avoid replacing that unrelated list or its scroll.
					let shown = match target {
						Side::Local => self.local.as_deref() == t.local.parent(),
						Side::Remote => model::parent(&t.remote) == Some(self.remote.as_str()),
					};
					if shown {
						self.navigate(app, target, self.selected(target).offset);
					}
				} else {
					stencil_kit::toast(&mut app.ui, &self.host, &self.notice);
				}
			},
			("cancelled", _) => self.message(tr!("mint_files.cancelled"), false),
			("error", _) => {
				self.message(msg["message"].as_str().unwrap_or_default(), true);
				if !self.visible() {
					stencil_kit::toast(&mut app.ui, &self.host, &self.notice);
				}
			},
			_ => self.ended(tr!("mint_files.expired").into_owned()),
		}
	}

	fn navigate(&mut self, app: &mut Tern, side: Side, offset: usize) {
		match side {
			Side::Remote => self.list(self.remote.clone(), offset),
			Side::Local => self.scan(app, self.local.clone(), offset),
		}
	}

	fn open_item(&mut self, app: &mut Tern, side: Side, index: usize, generation: u64) {
		let version = self.selected(side).revision;
		if version != generation {
			return;
		}
		let Some(entry) = self
			.selected(side)
			.entries
			.get(index)
			.filter(|e| e.enabled())
		else {
			return;
		};
		if entry.dir() {
			match side {
				Side::Remote => {
					if let Some(dir) = model::child(&self.remote, &entry.name) {
						self.list(dir, 0);
					}
				},
				Side::Local => {
					if let Some(dir) = &self.local {
						self.scan(app, Some(dir.join(&entry.name)), 0);
					}
				},
			}
		} else {
			self.read_item(app, side, entry.clone());
		}
	}

	fn choose(&self, app: &mut Tern) {
		if !self.active(app) {
			return;
		}
		let dialog = OpenDialog {
			title: Some(tr!("mint_files.choose").into_owned()),
			directory: self.local.clone(),
			pick: Pick::Directories,
			..OpenDialog::default()
		};
		let key = self.key.clone();
		let version = (self.ticket, self.local_seq, self.serial);
		let root = self.view.as_ref().map(|v| v.root);
		app.system
			.open_dialog_then(dialog, move |app: &mut Tern, result| {
				if let DialogResult::Open { files, .. } = result
					&& let [file] = files.as_slice()
				{
					let path = file.clone();
					update(app, &key, move |app, b| {
						if b.active(app)
							&& b.view.as_ref().map(|v| v.root) == root
							&& (b.ticket, b.local_seq, b.serial) == version
							&& b.job.is_none()
							&& !b.loading
							&& b.preview.is_none()
							&& b.detail.is_none()
						{
							b.scan(app, Some(path), 0);
						}
					});
				}
			});
	}

	fn act(&mut self, app: &mut Tern, action: Action) {
		if !self.visible() {
			return;
		}
		match &action {
			Action::Back => return self.back(app),
			Action::Pin(how) => return self.pin(app, *how),
			Action::Escape => {
				if self.detail.is_some() || self.preview.is_some() {
					self.dismiss_review();
				} else if let Some(s) = [self.focus_side, Side::Local, Side::Remote]
					.into_iter()
					.find(|&s| self.pane(s).filter.is_some())
				{
					self.pane_mut(s).set_filter(None);
				} else if self.expanded {
					self.expanded = false;
				} else {
					self.back(app)
				}
				return;
			},
			Action::History => {
				self.expanded = !self.expanded;
				return;
			},
			Action::ClearHistory => {
				self.recent.clear();
				self.expanded = false;
				return;
			},
			Action::Pause => {
				if self.can_pause() && self.active(app) {
					let op = if self.paused { "resume" } else { "pause" };
					match self.send(json!({"op":op,"id":self.serial})) {
						Ok(()) => self.waiting_pause = Some(!self.paused),
						Err(e) => self.message(e, true),
					}
				}
				return;
			},
			Action::Cancel => {
				if matches!(self.job, Some(Job::List { .. } | Job::Copy(_) | Job::Read(_)))
					&& !self.cancelling
				{
					match self.send(json!({"op":"cancel","id":self.serial})) {
						Ok(()) => {
							self.cancelling = true;
							self.pending.clear()
						},
						Err(e) => self.message(e, true),
					}
				}
				return;
			},
			_ => {},
		}
		if self.job.is_some() || self.loading {
			return;
		}
		// While reviewing, the panes cannot change behind the user's back.
		if self.detail.is_some() && !matches!(action, Action::Change(..) | Action::Dismiss)
			|| self.preview.is_some() && !matches!(action, Action::Confirm(..) | Action::Dismiss)
		{
			return;
		}
		if matches!(
			action,
			Action::Confirm(..)
				| Action::Change(..)
				| Action::Retry(_)
				| Action::Send(_)
				| Action::Drag(..)
		) && !self.active(app)
		{
			self.dismiss_review();
			self.message(tr!("core.commands.mint_target_changed"), true);
			return;
		}
		self.ticket += u64::from(!matches!(action, Action::Confirm(..) | Action::Change(..)));
		self.message("", false);
		match action {
			Action::Home(Side::Local) => self.scan(app, None, 0),
			Action::Home(Side::Remote) => self.list(".".into(), 0),
			Action::Root => self.list("/".into(), 0),
			Action::Up(Side::Remote) => {
				if let Some(path) = model::parent(&self.remote) {
					self.list(path.into(), 0);
				}
			},
			Action::Up(Side::Local) => {
				if let Some(path) = self.local.as_ref().and_then(|p| p.parent()) {
					self.scan(app, Some(path.into()), 0);
				}
			},
			Action::Reload(side) => self.navigate(app, side, self.selected(side).offset),
			Action::Page(side, next) => {
				let page = self.selected(side);
				let offset = if next {
					page.offset + page.entries.len()
				} else {
					page.offset.saturating_sub(model::PAGE)
				};
				self.navigate(app, side, offset);
			},
			Action::Choose => self.choose(app),
			Action::Address(side, path) => self.visit(app, side, &path),
			Action::Travel(side, forward) => {
				if let Some(path) = self.pane_mut(side).travel(forward) {
					self.visit(app, side, &path)
				}
			},
			Action::Mark(side) => self.pane_mut(side).toggle_mark(),
			Action::Sort(side, order) => self.pane_mut(side).order(order),
			Action::ToggleFilter(side) => {
				self.focus_side = side;
				let pane = self.pane_mut(side);
				pane.set_filter(pane.filter.is_none().then(String::new));
			},
			Action::Search(side, search) => {
				self.focus_side = side;
				if self.pane(side).filter.is_some() {
					self.pane_mut(side).set_filter(Some(search));
				}
			},
			Action::Select(side, i, revision, extend, toggle) => {
				if self.selected(side).revision == revision {
					self.select(side, i, extend, toggle);
				}
			},
			Action::All(side) => self.select_all(side),
			Action::OpenSelection(side) => {
				if let [index] = self.pane(side).selection.as_slice() {
					self.open_item(app, side, *index, self.selected(side).revision)
				}
			},
			Action::Step(side, key, extend) => self.step(app, side, key, extend),
			Action::Open(side, i, revision) => self.open_item(app, side, i, revision),
			Action::Send(side) => self.review_selection(app, side),
			Action::Drag(side, index, rev) if self.selected(side).revision == rev => {
				if !self.pane(side).selection.contains(&index) {
					self.select(side, index, false, false);
				}
				self.review_selection(app, side)
			},
			Action::Name(side, rename) => self.begin_name(side, rename),
			Action::Change(ticket, input) if ticket == self.ticket && app.ui.contains(input) => {
				let name = app.ui.input_value(input).to_owned();
				self.apply_name(app, &name);
			},
			Action::Preview(side) => {
				if let Some(e) = self.pane(side).selected(self.selected(side)) {
					self.read_item(app, side, e.clone())
				}
			},
			Action::Menu(side, pick, x, y) => self.menu(app, side, pick, x, y),
			Action::Saved(side, anchor) => self.saved(app, side, anchor),
			Action::Retry(id) if self.client.is_some() => {
				if let Some(record) = self
					.recent
					.iter()
					.find(|r| r.id == id && !matches!(r.outcome, Outcome::Done))
				{
					self.review(app, VecDeque::from([record.preview.clone()]));
					self.expanded = false;
				}
			},
			Action::Confirm(serial, input) if serial == self.ticket && app.ui.contains(input) => {
				let name = if self.pending.is_empty() {
					app.ui.input_value(input)
				} else {
					""
				};
				if let Some(mut t) = self.preview.take() {
					if !self.pending.is_empty() || t.rename_to(name) {
						self.start_copy(t);
					} else {
						self.preview = Some(t)
					}
				}
			},
			Action::Dismiss => self.dismiss_review(),
			Action::Reconnect => self.connect(app),
			_ => {},
		}
	}
}

fn update(app: &mut Tern, key: &str, run: impl FnOnce(&mut Tern, &mut Browser)) {
	let Some((id, mut browser)) = app.mint_files.items.remove_entry(key) else {
		return;
	};
	run(app, &mut browser);
	if !browser.visible() && !browser.copying() && !browser.auto {
		browser.client = None;
		browser.job = None;
		browser.preview = None;
		browser.pending.clear();
		browser.detail = None;
		browser.remote_nav.cancel_travel();
		browser.view = None;
	} else {
		browser.refresh(app);
	}
	app.mint_files.items.insert(id, browser);
}

/// Release stale leases even if a pane is closed by a different window.
/// A live transfer can outlast its foreground page while its owner is present.
pub(super) fn collect(app: &mut Tern) {
	if app.mint_files.items.is_empty() {
		return;
	}
	let focus = app.session.focus_id();
	let room = super::inspector_dock::room(app);
	let locked = app.session.is_locked(app.session.space);
	app.mint_files.items.retain(|key, b| {
		let terminal = app
			.session
			.pane(b.terminal)
			.and_then(|p| p.mint_channel.as_ref())
			.is_some_and(|c| c.id == *key);
		if let Some(front) = b.front {
			if !terminal || locked || focus != Some(b.terminal) || !app.ui.contains(front) {
				if app.ui.contains(front) {
					app.ui.hide_top_layer(front);
					app.ui.remove(front);
				}
				b.front = None;
				b.release_view();
			} else {
				// A sheet sits beside the stage; the page covers both without
				// resizing the PTY.
				app.ui.style(front).set(P::Right, -room);
			}
		}
		if b.auto
			&& !app
				.session
				.pane(b.terminal)
				.is_some_and(|p| p.exited.is_none() && p.error.is_none())
		{
			return false;
		}
		if let Some(block) = b.block
			&& !app.session.pane(block).is_some_and(|p| p.is_mint_sftp())
		{
			b.block = None;
			b.release_view();
		}
		terminal || b.visible()
	});
}

pub(super) fn after_login(app: &mut Tern) {
	let Some(key) = mint_channels::focused(app, "files") else {
		return;
	};
	let Some(terminal) = app.session.focus_id() else {
		return;
	};
	let mut browser = Browser::new(&key, terminal);
	browser.auto = true;
	browser.connect(app);
	app.mint_files.items.insert(key, browser);
}

pub(super) fn open(app: &mut Tern) {
	present(app, None);
}

pub(super) fn reuse(app: &mut Tern, id: &str) {
	if mint_channels::focused(app, "files").as_deref() == Some(id) {
		present(app, Some(Where::Beside));
	} else {
		super::mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
	}
}

fn present(app: &mut Tern, placement: Option<Where>) {
	if !Browser::window_ready(app) {
		return;
	}
	let Some(key) = mint_channels::focused(app, "files") else {
		return;
	};
	let Some(terminal) = app.session.focus_id() else {
		return;
	};
	collect(app);
	if let Some(existing) = app.mint_files.items.get(&key) {
		if let Some(block) = existing.block {
			app.session.focus(block);
			return;
		}
		if existing.front.is_some() {
			update(app, &key, |app, b| b.back(app));
			return;
		}
	}
	app.mint_files
		.items
		.entry(key.clone())
		.or_insert_with(|| Browser::new(&key, terminal));
	update(app, &key, |app, b| {
		if let Some(how) = placement {
			b.block = Some(app.session.new_mint_sftp(how));
		} else {
			show(app, b);
		}
		if !b.copying() {
			b.scan(app, b.local.clone(), b.local_page.offset);
			if !std::mem::take(&mut b.auto) {
				b.connect(app);
			}
		}
	});
}

impl Browser {
	fn release_view(&mut self) {
		self.view = None;
		self.position = None;
		self.detail = None;
		self.ticket += 1;
		if !self.copying() {
			self.client = None;
			self.job = None;
			self.preview = None;
			self.pending.clear();
			self.remote_nav.cancel_travel();
		}
	}

	fn remove_front(&mut self, app: &mut Tern) {
		if let Some(root) = self.front.take()
			&& app.ui.contains(root)
		{
			app.ui.hide_top_layer(root);
			app.ui.remove(root);
		}
		self.view = None;
	}

	fn back(&mut self, app: &mut Tern) {
		if self.front.is_some() {
			self.remove_front(app);
			self.release_view();
			if self.copying() {
				stencil_kit::toast(&mut app.ui, &self.host, &tr!("mint_files.background"));
			}
		} else if app
			.session
			.pane(self.terminal)
			.is_some_and(|p| p.mint_channel.as_ref().is_some_and(|ch| ch.id == self.key))
			&& app.session.tab_of(self.terminal).is_some()
		{
			app.session.focus(self.terminal);
		} else {
			self.message(tr!("mint_files.expired"), true);
			return;
		}
		app.ui.blur();
		super::stage::focus_grid(app);
	}

	fn pin(&mut self, app: &mut Tern, how: Where) {
		if self.front.is_none() || app.session.focus_id() != Some(self.terminal) || !self.active(app)
		{
			self.message(tr!("core.commands.mint_target_changed"), true);
			return;
		}
		self.position = self
			.view
			.as_ref()
			.filter(|v| app.ui.contains(v.root))
			.map(|v| v.position(&app.ui, self));
		self.remove_front(app);
		self.block = Some(app.session.new_mint_sftp(how));
	}
}

pub(super) fn owns_surface(app: &Tern) -> bool {
	app.mint_files.items.values().any(|b| b.front.is_some())
}

/// Keep the tab strip and system chrome accessible. The page owns the
/// stage's keys, including Esc, without freezing or resizing the PTY.
fn show(app: &mut Tern, b: &mut Browser) {
	let layer = app.ui.create(Tag::Div);
	app.ui.add_class(layer, "tn-sftp-layer");
	app.ui.set_attr(layer, "role", "region");
	app.ui
		.set_attr(layer, "aria-label", tr!("mint_files.title").into_owned());
	app.ui.append(app.stage.root(), layer);
	app.ui
		.attach_component_sheets(layer, "tn-sftp-layer", &[SHEET]);
	let room = super::inspector_dock::room(app);
	app.ui.style(layer).set(P::Right, -room);
	app.ui
		.show_top_layer(layer, LayerTier::StageOverlay, InputTrap::OverStage);
	app.ui.set_layer_key_scope(layer, KeyScope::Local);
	let key = b.key.clone();
	app.ui.on_layer_dismiss(layer, move |doc| {
		let key = key.clone();
		defer(doc, move |app| {
			update(app, &key, |app, b| {
				if b.front == Some(layer) {
					b.act(app, Action::Escape);
				}
			})
		});
	});
	b.front = Some(layer);
	let view = surface::View::new(&mut app.ui, layer, b);
	app.ui.focus(view.root);
	b.view = Some(view);
}

struct Panel(NodeId);

pub(in crate::view) static FACTORY: super::block::Factory = super::block::Factory {
	accepts: |_, pane| pane.is_mint_sftp(),
	prepare: None,
	mount:   |mut cx| {
		cx.chrome(tern_icons::Icon::Folder, "mint-sftp");
		let root = cx.ui.create(Tag::Div);
		cx.ui.add_class(root, "tn-sftp-pane");
		cx.ui.append(cx.slots.body, root);
		cx.ui
			.attach_component_sheets(root, "tn-sftp-pane", &[SHEET]);
		Box::new(Panel(root))
	},
	sync:    Some(sync),
	detach:  None,
	focus:   Some(|app, id| {
		super::block::take_keys::<Panel>(
			app,
			id,
			|p, doc| doc.focused_within(p.0).is_some(),
			|p, doc| {
				if let Some(&root) = doc.children(p.0).first()
					&& doc.has_class(root, "tn-sftp")
				{
					doc.focus(root);
				}
			},
		)
	}),
	fit:     None,
	head:    None,
	phone:   None,
};

fn sync(app: &mut Tern, pane: u64) {
	let Some(&Panel(root)) = app.stage.registered::<Panel>(pane) else {
		return;
	};
	if !app.ui.children(root).is_empty() {
		return;
	}
	let key = app
		.mint_files
		.items
		.iter()
		.find(|(_, b)| b.block == Some(pane))
		.map(|(k, _)| k.clone());
	if let Some(key) = key {
		update(app, &key, |app, b| b.view = Some(surface::View::new(&mut app.ui, root, b)));
	} else {
		// A restored pane is a placeholder, never permission to log in.
		app.ui.add_class(root, "mf-expired");
		app.ui.append_text(root, &tr!("mint_files.expired"));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn close_ticket_tracks_the_owner_and_request_not_the_view() {
		let mut sessions = Sessions::default();
		let file = model::Entry {
			name: "a.txt".into(),
			kind: "file".into(),
			size: Some(7),
			..Default::default()
		};
		let p = Preview::new(std::path::Path::new(r"D:\out"), "/sub", Side::Remote, &file).unwrap();
		let mut browser = Browser::new("first", 1);
		browser.serial = 30;
		browser.block = Some(4);
		browser.job = Some(Job::Copy(p));
		sessions.items.insert("first".into(), browser);
		assert_eq!(sessions.copy_ticket("first", 4), None);
		assert_eq!(sessions.copy_ticket("second", 1), None);
		assert_eq!(sessions.copy_ticket("first", 1), Some(30));
		let browser = sessions.items.get_mut("first").unwrap();
		browser.block = None;
		browser.progress = 4;
		assert_eq!(sessions.copy_ticket("first", 1), Some(30));
		sessions.items.get_mut("first").unwrap().serial += 1;
		assert_eq!(sessions.copy_ticket("first", 1), Some(31));
		sessions.items.get_mut("first").unwrap().job = None;
		assert_eq!(sessions.copy_ticket("first", 1), None);
	}

	#[test]
	fn history_only_retains_recent_transfers_on_its_own_launch() {
		let mut first = Browser::new("first", 1);
		let second = Browser::new("second", 2);
		let file = model::Entry {
			name: "a.txt".into(),
			kind: "file".into(),
			size: Some(7),
			..Default::default()
		};
		let p = Preview::new(std::path::Path::new(r"D:\out"), "/sub", Side::Remote, &file).unwrap();
		first.progress = 4;
		for i in 1..=25 {
			first.serial = i;
			first.job = Some(Job::Copy(p.clone()));
			first.record(if i == 24 {
				Outcome::Done
			} else {
				Outcome::Cancelled
			});
		}
		assert_eq!(first.recent.len(), 24);
		assert_eq!(first.recent[0].bytes, 4);
		assert_eq!(first.recent[1].bytes, 7);
		assert_eq!(first.recent.back().unwrap().id, 2);
		first.serial += 1;
		first.ended("closed".into());
		assert!(matches!(&first.recent[0].outcome, Outcome::Failed(e) if e == "closed"));
		assert_eq!(first.recent[0].preview.remote, "/sub/a.txt");
		assert!(second.recent.is_empty());
	}
}
