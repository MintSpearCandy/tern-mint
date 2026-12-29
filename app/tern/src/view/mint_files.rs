//! The foreground browser and pinned split present one per-launch file channel.
//! No password, alias lookup or shell input is involved in attaching a view.
mod drop;
mod model;
#[path = "../../../../tools/mint/ssh/src/channel/stamp.rs"]
mod stamp;
mod surface;

use std::{
	collections::{BTreeMap, VecDeque},
	path::PathBuf,
};

use model::{Outcome, Page, Preview, Side, Transfer};
use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_thread::Qos;
use stencil_ui::{Document, NodeId, Tag};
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
	key:          String,
	terminal:     u64,
	auto:         bool,
	block:        Option<u64>,
	dialog:       Option<DialogHandle>,
	view:         Option<surface::View>,
	position:     Option<surface::Position>,
	client:       Option<Client>,
	host:         String,
	upload_stamp: bool,
	local:        Option<PathBuf>,
	remote:       String,
	local_page:   Page,
	remote_page:  Page,
	local_seq:    u64,
	loading:      bool,
	serial:       u64,
	ticket:       u64,
	job:          Option<Job>,
	preview:      Option<Preview>,
	progress:     u64,
	cancelling:   bool,
	notice:       String,
	failed:       bool,
	recent:       VecDeque<Transfer>,
	expanded:     bool,
	scroll:       surface::Scroll,
}

enum Job {
	Open,
	List { path: String, offset: usize },
	Copy(Preview),
}

#[derive(Clone)]
enum Action {
	Home(Side),
	Root,
	Up(Side),
	Reload(Side),
	Page(Side, bool),
	Choose,
	Row(Side, usize, u64),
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
			dialog: None,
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
		self.dialog.is_some() || self.block.is_some()
	}

	fn copying(&self) -> bool {
		matches!(self.job, Some(Job::Copy(_)))
	}

	fn active(&self, app: &Tern) -> bool {
		app.session.window_focused
			&& app.ui.window_focused()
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
			&& self.dialog.is_none_or(|d| d.is_open(&app.ui))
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
							b.local = Some(path);
							b.local_page = page;
						},
						Err(e) => b.message(e, true),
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
				if mint_channels::focused(app, "files").as_ref() != Some(&self.key)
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
		self.cancelling = false;
		match (event, job) {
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
				self.remote = path;
			},
			("done", Job::Copy(t)) if msg["bytes"].as_u64() == Some(t.size) => {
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

	fn pick(&mut self, app: &mut Tern, side: Side, index: usize, generation: u64) {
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
		} else if let Some(local) = &self.local
			&& self.client.is_some()
			&& !self.host.is_empty()
			&& let Some(preview) = Preview::new(local, &self.remote, side, entry)
		{
			self.review(app, preview);
		}
	}

	fn review(&mut self, app: &mut Tern, preview: Preview) {
		if preview.source == Side::Local {
			drop::inspect(app, self, tr!("mint_files.source_changed").into_owned(), move || {
				preview.checked()
			});
		} else {
			self.preview = Some(preview);
		}
	}

	fn choose(&self, app: &mut Tern) {
		let dialog = OpenDialog {
			title: Some(tr!("mint_files.choose").into_owned()),
			directory: self.local.clone(),
			pick: Pick::Directories,
			..OpenDialog::default()
		};
		let key = self.key.clone();
		let version = self.local_seq;
		app.system
			.open_dialog_then(dialog, move |app: &mut Tern, result| {
				if let DialogResult::Open { files, .. } = result
					&& let [file] = files.as_slice()
				{
					let path = file.clone();
					update(app, &key, move |app, b| {
						if b.visible() && b.local_seq == version && b.job.is_none() && !b.loading {
							b.scan(app, Some(path), 0);
						}
					});
				}
			});
	}

	fn act(&mut self, app: &mut Tern, action: Action) {
		if matches!(action, Action::History) {
			self.expanded = !self.expanded;
			return;
		}
		if matches!(action, Action::Cancel) {
			if matches!(self.job, Some(Job::List { .. } | Job::Copy(_))) && !self.cancelling {
				match self.send(json!({"op":"cancel","id":self.serial})) {
					Ok(()) => self.cancelling = true,
					Err(e) => self.message(e, true),
				}
			}
			return;
		}
		if self.job.is_some() || self.loading || !self.visible() {
			return;
		}
		if matches!(action, Action::Confirm(..) | Action::Retry(_)) && !self.active(app) {
			self.preview = None;
			self.message(tr!("core.commands.mint_target_changed"), true);
			return;
		}
		self.ticket += u64::from(!matches!(action, Action::Confirm(..)));
		self.message("", false);
		if !matches!(action, Action::Confirm(..)) {
			self.preview = None;
		}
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
			Action::Row(side, index, version) => self.pick(app, side, index, version),
			Action::Retry(id) if self.client.is_some() => {
				if let Some(record) = self
					.recent
					.iter()
					.find(|r| r.id == id && !matches!(r.outcome, Outcome::Done))
				{
					self.review(app, record.preview.clone());
					self.expanded = false;
				}
			},
			Action::Confirm(serial, input) if serial == self.ticket => {
				if !app.ui.contains(input) {
					return;
				}
				let name = app.ui.input_value(input);
				if !model::safe(name) {
					return;
				}
				if let Some(mut t) = self.preview.take() {
					if !t.rename_to(name) {
						return;
					}
					if t.source == Side::Local && !self.upload_stamp {
						self.message(tr!("mint_files.update_helper"), true);
						return;
					}
					let Some(request) = t.request(self.serial + 1) else {
						self.message(tr!("mint_files.source_changed"), true);
						return;
					};
					self.serial += 1;
					self.progress = 0;
					self.job = Some(Job::Copy(t));
					if let Err(e) = self.send(request) {
						self.ended(e);
					}
				}
			},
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
	app.mint_files.items.retain(|key, b| {
		let terminal = app
			.session
			.pane(b.terminal)
			.and_then(|p| p.mint_channel.as_ref())
			.is_some_and(|c| c.id == *key);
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
			b.position = None;
			b.view = None;
			if !b.copying() {
				b.client = None;
				b.job = None;
				b.preview = None;
			}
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
		if existing.dialog.is_some() {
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

fn show(app: &mut Tern, b: &mut Browser) {
	let close = b.key.clone();
	let pin = b.key.clone();
	let dialog = Dialog::new(tr!("mint_files.title"))
		.cancel(tr!("mint_files.back"))
		.primary(tr!("mint_files.pin"), move |doc| {
			let pin = pin.clone();
			defer(doc, move |app| {
				update(app, &pin, |app, b| {
					if app.session.focus_id() != Some(b.terminal) {
						stencil_kit::toast(
							&mut app.ui,
							&b.host,
							&tr!("core.commands.mint_target_changed"),
						);
						return;
					}
					if let Some(dialog) = b.dialog.take() {
						b.position = b
							.view
							.as_ref()
							.filter(|v| app.ui.contains(v.root))
							.map(|v| v.position(&app.ui, b));
						b.view = None;
						dialog.close(&mut app.ui);
						b.block = Some(app.session.new_mint_sftp(Where::Beside));
					}
				})
			});
		})
		.on_close(move |doc| {
			let close = close.clone();
			defer(doc, move |app| {
				update(app, &close, |app, b| {
					b.dialog = None;
					b.view = None;
					if b.copying() {
						stencil_kit::toast(&mut app.ui, &b.host, &tr!("mint_files.background"));
					}
				})
			});
		})
		.open(&mut app.ui, app.regions.panel);
	app.ui.add_class(dialog.layer, "tn-sftp-layer");
	app.ui
		.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	if let Some(pin) = dialog.primary {
		app.ui.add_class(pin, "mf-pin");
	}
	b.dialog = Some(dialog);
	dialog.set_body(&mut app.ui, |doc, body| {
		b.view = Some(surface::View::new(doc, body, b));
	});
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
	focus:   None,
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
		let file = model::Entry { name: "a.txt".into(), kind: "file".into(), size: Some(7) };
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
		let file = model::Entry { name: "a.txt".into(), kind: "file".into(), size: Some(7) };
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
