//! Native service block. The view owns neither the worker nor its job.
mod editor;
use std::{
	cell::{Cell, RefCell},
	path::PathBuf,
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_ui::{Document, EventKind, NodeId, Tag};
use stencil_window::system::{DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog};
use tern_icons::Icon;

use super::{Tern, defer};
use crate::{
	mint_store::services::{self, Action, Entry, Snapshot, Spec, State},
	session::hosts,
};

const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-services.css");

pub(crate) fn open(app: &mut Tern) {
	if super::mint::enabled() && app.session.current_host() == hosts::LOCAL {
		app.session.new_mint_services();
		app.render();
	}
}

/// Project views may pass a service file or a manifest selected by the user.
pub(crate) fn import(app: &mut Tern, path: PathBuf) {
	if !super::mint::enabled() || app.session.current_host() != hosts::LOCAL {
		return;
	}
	let id = app.session.new_mint_services();
	app.render();
	if let Some(panel) = app.stage.registered::<Rc<Panel>>(id).cloned() {
		panel.source(app, path);
	}
}

pub(crate) fn choose(app: &mut Tern, dir: PathBuf) {
	browse(app, Some(dir), move |app, path| import(app, path));
}

fn browse(
	app: &mut Tern,
	directory: Option<PathBuf>,
	then: impl FnOnce(&mut Tern, PathBuf) + 'static,
) {
	let dialog = OpenDialog {
		title: Some(tr!("mint_services.import").into_owned()),
		directory,
		filters: vec![FileFilter { name: "JSON".into(), extensions: vec!["json".into()] }],
		..Default::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| {
			if let DialogResult::Open { files, .. } = result
				&& let [path] = files.as_slice()
			{
				then(app, path.clone())
			}
		});
}

pub(in crate::view) static FACTORY: super::block::Factory = super::block::Factory {
	accepts: |session, pane| {
		super::mint::enabled()
			&& hosts::host_of(pane.id) == hosts::LOCAL
			&& pane.is_mint_services()
			&& session.current_host() == hosts::LOCAL
	},
	prepare: None,
	mount:   |mut cx| {
		cx.chrome(Icon::Activity, "mint-services");
		Box::new(Panel::mount(cx.ui, cx.slots.body, cx.pane.id))
	},
	sync:    None,
	detach:  None,
	focus:   None,
	head:    None,
	phone:   None,
	fit:     Some(|app, id| {
		if let Some(p) = app.stage.registered::<Rc<Panel>>(id) {
			let narrow = app.ui.rect(p.root).raw().w < 560.;
			app.ui.toggle_class(p.root, "ms-narrow", narrow);
			if let Some(watch) = p.watch.borrow().upgrade()
				&& app.ui.contains(watch.page)
				&& app.ui.visible(watch.page)
				&& watch.paused.replace(false)
			{
				watch.schedule(&mut app.ui);
			}
		}
	}),
};

fn node(doc: &mut Document, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let id = doc.create(tag);
	doc.add_class(id, class);
	doc.append(parent, id);
	id
}
fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	node(doc, parent, Tag::Div, class)
}
fn text(doc: &mut Document, parent: NodeId, class: &str, value: &str) -> NodeId {
	let id = part(doc, parent, class);
	doc.append_text(id, value);
	id
}
fn clear(doc: &mut Document, parent: NodeId) {
	for n in doc.children(parent).to_vec() {
		doc.remove(n);
	}
}
fn field(doc: &mut Document, parent: NodeId, class: &str, label: &str, value: &str) -> NodeId {
	let input = node(
		doc,
		parent,
		if class == "ms-args" {
			Tag::Textarea
		} else {
			Tag::Input
		},
		class,
	);
	doc.add_class(input, "ms-field");
	doc.set_attr(input, "aria-label", label.to_owned());
	doc.set_attr(input, "autocomplete", "off");
	doc.set_attr(input, "spellcheck", "false");
	doc.set_input_value(input, value);
	input
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	class: &str,
	label: &str,
	icon: Option<Icon>,
	click: impl Fn(&mut Tern) + 'static,
) -> NodeId {
	let b = node(doc, parent, Tag::Button, class);
	doc.set_attr(b, "aria-label", label.to_owned());
	if let Some(icon) = icon {
		doc.add_class(b, "icon-btn");
		doc.set_attr(b, "title", label.to_owned());
		stencil_kit::decorative_icon(doc, icon, b);
	} else {
		doc.add_class(b, "btn");
		doc.add_class(b, "sm");
		doc.append_text(b, label);
	}
	let click = Rc::new(click);
	doc.on_event(b, EventKind::Click, move |doc, _| {
		let click = click.clone();
		defer(doc, move |app| {
			if app.ui.contains(b) {
				click(app)
			}
		});
	});
	b
}

struct Panel {
	pane:     u64,
	root:     NodeId,
	list:     NodeId,
	search:   NodeId,
	body:     NodeId,
	notice:   NodeId,
	rows:     RefCell<Vec<Entry>>,
	selected: RefCell<String>,
	busy:     Cell<bool>,
	watch:    RefCell<std::rc::Weak<Watch>>,
}

impl Panel {
	fn mount(doc: &mut Document, parent: NodeId, pane: u64) -> Rc<Self> {
		let root = part(doc, parent, "tn-services");
		doc.attach_component_sheets(root, "tn-services", &[SHEET]);
		let bar = part(doc, root, "ms-toolbar");
		let label = tr!("mint_services.search");
		let search = field(doc, bar, "ms-search", &label, "");
		doc.set_attr(search, "placeholder", label.into_owned());
		let notice = part(doc, root, "ms-notice");
		doc.add_class(notice, "ms-hidden");
		let split = part(doc, root, "ms-split");
		let list = part(doc, split, "ms-list");
		let body = part(doc, split, "ms-body");
		let p = Rc::new(Self {
			pane,
			root,
			list,
			search,
			body,
			notice,
			rows: RefCell::new(vec![]),
			selected: RefCell::new(String::new()),
			busy: Cell::new(false),
			watch: RefCell::default(),
		});
		let panel = p.clone();
		doc.on_event(search, EventKind::Input, move |doc, _| panel.rows(doc));
		let panel = p.clone();
		button(
			doc,
			bar,
			"ms-refresh",
			&tr!("mint_services.refresh"),
			Some(Icon::Refresh),
			move |app| panel.reload(app),
		);
		let panel = p.clone();
		button(
			doc,
			bar,
			"ms-import",
			&tr!("mint_services.import"),
			Some(Icon::Download),
			move |app| panel.source(app, PathBuf::new()),
		);
		let panel = p.clone();
		let add = button(doc, bar, "ms-new", &tr!("mint_services.new"), None, move |app| {
			panel.edit(app, None)
		});
		doc.add_class(add, "accent");
		let panel = p.clone();
		doc.after_for(root, 0., move |doc| {
			defer(doc, move |app| {
				if app.ui.contains(root) && app.ui.children(body).is_empty() {
					panel.reload(app)
				}
			})
		});
		p
	}

	fn current(&self, app: &Tern) -> bool {
		app.ui.contains(self.root)
			&& app.session.current_host() == hosts::LOCAL
			&& app.session.focus_id() == Some(self.pane)
			&& app.session.focused().is_some_and(|p| p.is_mint_services())
	}

	fn message(&self, doc: &mut Document, msg: &str) {
		doc.toggle_class(self.notice, "ms-hidden", msg.is_empty());
		doc.set_text(self.notice, msg);
	}

	fn work<T: Send + 'static>(
		self: &Rc<Self>,
		app: &mut Tern,
		job: impl FnOnce() -> Result<T, String> + Send + 'static,
		done: impl FnOnce(&Rc<Self>, &mut Tern, T) + 'static,
	) {
		if self.busy.replace(true) {
			return;
		}
		self.message(&mut app.ui, &tr!("mint_services.busy"));
		app.ui.set_attr(self.root, "inert", true);
		let panel = self.clone();
		if !background(&mut app.ui, self.root, job, move |app, result| {
			app.ui.remove_attr(panel.root, "inert");
			panel.busy.set(false);
			match result {
				Ok(data) => {
					panel.message(&mut app.ui, "");
					done(&panel, app, data);
				},
				Err(e) => panel.message(&mut app.ui, &e),
			}
		}) {
			self.busy.set(false);
			app.ui.remove_attr(self.root, "inert");
			self.message(&mut app.ui, &tr!("mint_services.io"));
		}
	}

	fn reload(self: &Rc<Self>, app: &mut Tern) {
		self.work(app, services::list, |p, app, rows| p.loaded(app, rows));
	}

	fn loaded(self: &Rc<Self>, app: &mut Tern, rows: Vec<Entry>) {
		let current = rows
			.iter()
			.find(|r| r.spec.name == *self.selected.borrow())
			.or_else(|| rows.first())
			.cloned();
		*self.rows.borrow_mut() = rows;
		if let Some(entry) = current {
			self.select(app, entry);
		} else {
			self.rows(&mut app.ui);
			clear(&mut app.ui, self.body);
			text(&mut app.ui, self.body, "ms-empty", &tr!("mint_services.empty"));
		}
	}

	fn rows(self: &Rc<Self>, doc: &mut Document) {
		clear(doc, self.list);
		let query = stencil_i18n::search_key(doc.input_value(self.search));
		for entry in self.rows.borrow().iter() {
			let spec = &entry.spec;
			let key = stencil_i18n::search_key(&format!(
				"{} {} {} {}",
				spec.name,
				spec.program.display(),
				spec.cwd.display(),
				spec.port.unwrap_or_default()
			));
			if !query.split_whitespace().all(|s| key.contains(s)) {
				continue;
			}
			let b = node(doc, self.list, Tag::Button, "ms-row");
			doc.toggle_class(b, "ms-current", spec.name == *self.selected.borrow());
			text(doc, b, "ms-name", &spec.name);
			let caption = spec
				.program
				.file_name()
				.and_then(|s| s.to_str())
				.unwrap_or_default();
			text(doc, b, "ms-caption", caption);
			let p = self.clone();
			let item = entry.clone();
			doc.on_event(b, EventKind::Click, move |doc, _| {
				let p = p.clone();
				let item = item.clone();
				defer(doc, move |app| {
					if app.ui.contains(b) {
						p.select(app, item)
					}
				});
			});
		}
		if doc.children(self.list).is_empty() && !self.rows.borrow().is_empty() {
			text(doc, self.list, "ms-muted", &tr!("mint_services.none"));
		}
	}

	fn select(self: &Rc<Self>, app: &mut Tern, item: Entry) {
		let doc = &mut app.ui;
		self.message(doc, "");
		self.selected.replace(item.spec.name.clone());
		self.rows(doc);
		clear(doc, self.body);
		let page = part(doc, self.body, "ms-detail");
		let head = part(doc, page, "ms-head");
		text(doc, head, "ms-title", &item.spec.name);
		let p = self.clone();
		let edit = item.clone();
		button(doc, head, "ms-edit", &tr!("mint_services.edit"), Some(Icon::Pen), move |app| {
			p.edit(app, Some(edit.clone()))
		});
		let p = self.clone();
		let remove = item.clone();
		button(doc, head, "ms-delete", &tr!("mint_services.delete"), Some(Icon::Trash), move |app| {
			p.remove(app, remove.clone())
		});
		let config = part(doc, page, "ms-config");
		text(doc, config, "ms-command", &command(&item.spec));
		text(doc, config, "ms-muted", &item.spec.cwd.to_string_lossy());
		if let Some(source) = &item.source {
			text(
				doc,
				config,
				"ms-muted",
				&format!("{} · {}", tr!("mint_services.source"), source.display()),
			);
		}
		let status = text(doc, page, "ms-status", &tr!("mint_services.busy"));
		let actions = part(doc, page, "ms-actions");
		let logs = part(doc, page, "ms-logs");
		let stdout = part(doc, logs, "ms-stdout");
		let stderr = part(doc, logs, "ms-stderr");
		let session = Rc::new(Watch {
			panel: self.clone(),
			page,
			item,
			status,
			actions,
			logs,
			stdout,
			stderr,
			last: RefCell::new(None),
			paused: Cell::new(false),
			settling: Cell::new(0),
		});
		self.watch.replace(Rc::downgrade(&session));
		session.read(app);
	}

	fn execute(self: &Rc<Self>, app: &mut Tern, item: Entry, snap: Snapshot, action: Action) {
		if !self.current(app) {
			return;
		}
		let label = action_name(action);
		let executing = snap.active.as_ref().unwrap_or(&item.spec);
		let mut detail = description(executing);
		if action != Action::Stop {
			detail.push_str(&format!("\n{}", tr!("mint_services.lifetime")));
		}
		if action == Action::Restart && executing != &item.spec {
			detail.push_str(&format!(
				"\n\n{}\n{}",
				tr!("mint_services.next"),
				description(&item.spec)
			));
		}
		if action != Action::Start {
			detail.push_str(&format!(
				"\nPID {} · {}",
				snap.pid.unwrap_or_default(),
				tr!("mint_services.force")
			));
		}
		let p = self.clone();
		ask(app, &label, &detail, move |app| {
			if p.current(app) {
				p.work(
					app,
					move || services::control(&item, &snap, action),
					|panel, app, ()| panel.reload(app),
				);
			}
		});
	}
}

fn command(spec: &Spec) -> String {
	let mut line = format!("\"{}\"", spec.program.display());
	for arg in &spec.args {
		line.push(' ');
		if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains('"') {
			// Match the worker's Windows argv escaping, including trailing
			// slashes.
			line.push('"');
			let mut slashes = 0;
			for ch in arg.chars() {
				if ch == '"' {
					line.extend(std::iter::repeat_n('\\', slashes + 1));
				}
				slashes = if ch == '\\' { slashes + 1 } else { 0 };
				line.push(ch);
			}
			line.extend(std::iter::repeat_n('\\', slashes));
			line.push('"');
		} else {
			line.push_str(arg);
		}
	}
	line
}

fn description(spec: &Spec) -> String {
	let mut result = format!("{}\n{}\n{}", spec.name, command(spec), spec.cwd.display());
	if let Some(port) = spec.port {
		result.push_str(&format!("\nTCP {port}"));
	}
	result
}

fn ask(app: &mut Tern, label: &str, detail: &str, then: impl FnOnce(&mut Tern) + 'static) {
	super::ask::drawn(
		app,
		MessageBox {
			kind: MessageKind::Question,
			title: Some(label.to_owned()),
			message: tr!("mint_services.review").into_owned(),
			detail: Some(detail.to_owned()),
			buttons: vec![tr!("stage.ask.cancel").into_owned(), label.to_owned()],
			default: 0,
			cancel: Some(0),
			..Default::default()
		},
		move |app, result| {
			if matches!(result, DialogResult::Message { button: 1, .. }) {
				then(app)
			}
		},
	);
}

fn action_name(a: Action) -> String {
	match a {
		Action::Start => tr!("mint_services.start"),
		Action::Stop => tr!("mint_services.stop"),
		Action::Restart => tr!("mint_services.restart"),
	}
	.into_owned()
}

fn background<T: Send + 'static>(
	doc: &mut Document,
	owner: NodeId,
	job: impl FnOnce() -> T + Send + 'static,
	done: impl FnOnce(&mut Tern, T) + 'static,
) -> bool {
	let (tx, rx) = flume::bounded(1);
	let mut done = Some(done);
	let wake = doc.receive(owner, rx, move |doc, value| {
		if let Some(done) = done.take() {
			defer(doc, move |app| {
				if app.ui.contains(owner) {
					done(app, value)
				}
			});
		}
	});
	stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(job()).is_ok() {
			wake.wake();
		}
	})
	.is_ok()
}

struct Watch {
	panel:    Rc<Panel>,
	item:     Entry,
	page:     NodeId,
	status:   NodeId,
	actions:  NodeId,
	logs:     NodeId,
	stdout:   NodeId,
	stderr:   NodeId,
	last:     RefCell<Option<Snapshot>>,
	paused:   Cell<bool>,
	settling: Cell<u8>,
}

impl Watch {
	fn read(self: Rc<Self>, app: &mut Tern) {
		let item = self.item.clone();
		let owner = self.page;
		if !background(
			&mut app.ui,
			owner,
			move || services::inspect(&item),
			move |app, result| match result {
				Ok(snap) => self.update(&mut app.ui, snap),
				Err(e) => {
					clear(&mut app.ui, self.actions);
					app.ui.toggle_class(self.status, "ms-running", false);
					app.ui.toggle_class(self.status, "ms-error", true);
					app.ui.set_text(self.status, &e);
					self.last.take();
					if self.retry() {
						self.schedule(&mut app.ui);
					}
				},
			},
		) {
			super::mint_blocks::error(app, &tr!("mint_services.io"));
		}
	}

	// The child may have exited just before the worker publishes its exit file.
	// Do not leave a stale action in place while that final write settles.
	fn retry(&self) -> bool {
		let n = self.settling.get();
		self.settling.set(n.saturating_add(1));
		n < 2
	}

	fn update(self: Rc<Self>, doc: &mut Document, snap: Snapshot) {
		let running = snap.state == State::Running;
		if running {
			self.settling.set(0);
		}
		let settling = snap.state == State::Stale && self.retry();
		let mut status = match snap.state {
			State::Running => {
				format!("{} · PID {}", tr!("mint_services.running"), snap.pid.unwrap_or_default())
			},
			State::Stopped => tr!("mint_services.stopped").into_owned(),
			State::Exited(code) => format!("{} · {code}", tr!("mint_services.exited")),
			State::Stale => tr!("mint_services.stale").into_owned(),
			State::Failed => tr!("mint_services.failed").into_owned(),
		};
		if !snap.port.is_empty() {
			status.push_str(&format!(" · {}", snap.port));
		}
		if snap
			.active
			.as_ref()
			.is_some_and(|active| active != &self.item.spec)
		{
			status.push_str(&format!(" · {}", tr!("mint_services.changed")));
		}
		doc.set_text(self.status, &status);
		doc.toggle_class(self.status, "ms-running", running);
		doc.toggle_class(self.status, "ms-error", matches!(snap.state, State::Failed | State::Stale));
		if self
			.last
			.borrow()
			.as_ref()
			.is_none_or(|old| old.state != snap.state || old.pid != snap.pid)
		{
			clear(doc, self.actions);
			if snap.state != State::Stale {
				let actions = if running {
					&[Action::Stop, Action::Restart][..]
				} else {
					&[Action::Start][..]
				};
				for &action in actions {
					let watch = self.clone();
					let class = match action {
						Action::Start => "ms-start",
						Action::Stop => "ms-stop",
						Action::Restart => "ms-restart",
					};
					let b = button(doc, self.actions, class, &action_name(action), None, move |app| {
						if let Some(s) = watch.last.borrow().clone() {
							watch.panel.execute(app, watch.item.clone(), s, action)
						}
					});
					if action == Action::Start {
						doc.add_class(b, "accent");
					}
				}
			}
			text(doc, self.actions, "ms-caption", &tr!("mint_services.tail"));
		}
		if self
			.last
			.borrow()
			.as_ref()
			.is_none_or(|old| old.stdout != snap.stdout || old.stderr != snap.stderr)
		{
			let logs = self.logs;
			let follow = doc.node(logs).scroll[1] >= doc.max_scroll(logs)[1] - 4.;
			doc.set_text(self.stdout, &snap.stdout);
			doc.set_text(self.stderr, &snap.stderr);
			if follow {
				doc.after_layout(logs, move |doc| doc.set_scroll(logs, 0., doc.max_scroll(logs)[1]));
			}
		}
		self.last.replace(Some(snap));
		if running || settling {
			self.schedule(doc);
		}
	}

	// Only an open, visible live service reads its bounded tail. Never poll
	// PowerShell or create a second timer before the preceding read finishes.
	fn schedule(self: Rc<Self>, doc: &mut Document) {
		doc.after_for(self.page, 750., move |doc| {
			if doc.visible(self.page) {
				defer(doc, move |app| {
					if app.ui.contains(self.page) {
						self.read(app)
					}
				});
			} else {
				self.paused.set(true);
			}
		});
	}
}
