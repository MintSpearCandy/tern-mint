//! Native service block. The view owns neither the worker nor its job.
mod editor;
mod input;
mod temporary;

use std::{
	cell::{Cell, RefCell},
	path::PathBuf,
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_kit::{Segmented, SegmentedAction};
use stencil_ui::{Document, EventKind, NodeId, Tag};
use stencil_window::system::{DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog};
use tern_icons::Icon;

use super::{Tern, defer};
use crate::{
	mint_store::services::{self, Action, Entry, Snapshot, Spec, State},
	session::hosts,
};

const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-services.css");

/// The service currently shown by this block. Never load a service file,
/// refresh the process, copy logs or expose its configuration for a handoff.
pub(super) fn displayed(app: &Tern, pane: u64) -> Option<(NodeId, State, Option<u32>, bool)> {
	let panel = app.stage.registered::<Rc<Panel>>(pane)?;
	let watch = panel.watch.borrow().upgrade()?;
	if watch.item.spec.distro.is_some()
		|| !app.ui.contains(watch.page)
		|| panel.busy.get()
		|| watch.sending.get()
	{
		return None;
	}
	let last = watch.last.borrow();
	let snap = last.as_ref()?;
	Some((watch.page, snap.state, snap.pid, snap.incomplete))
}

pub(crate) fn open(app: &mut Tern) {
	if super::mint::enabled() && app.session.current_host() == hosts::LOCAL {
		app.session.new_mint_services();
		app.render();
	}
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
			{
				watch.sync_session(&mut app.ui, &app.session);
				if watch.paused.replace(false) {
					watch.schedule(&mut app.ui);
				}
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
		if matches!(class, "ms-args" | "ms-linux-args" | "ms-input-text") {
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
		doc.remove_class(self.notice, "ms-confirmed");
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
				"{} {} {} {} {}",
				spec.name,
				spec
					.distro
					.as_ref()
					.map_or_else(String::new, |d| format!("WSL {d}")),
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
			if let Some(distro) = &spec.distro {
				text(doc, b, "ms-caption", &format!("WSL · {distro}"));
			} else {
				text(doc, b, "ms-caption", caption);
			}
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
		if let Some(distro) = &item.spec.distro {
			doc.add_class(config, "ms-linux-config");
			text(doc, config, "ms-label", &format!("WSL · {distro}"));
		}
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
		let output = if item.spec.distro.is_some() {
			text(doc, page, "ms-muted", &tr!("mint_services.wsl_scope"));
			part(doc, page, "ms-hidden")
		} else {
			page
		};
		let logbar = part(doc, output, "ms-logbar");
		let modes = doc.mount_component::<Segmented>(
			logbar,
			Segmented::default()
				.class("mode-seg sm ms-streams")
				.option("both", tr!("mint_services.both").into_owned())
				.option("out", tr!("mint_services.stdout").into_owned())
				.option("err", tr!("mint_services.stderr").into_owned())
				.value("both"),
		);
		doc.set_attr(modes, "aria-label", tr!("mint_services.channels").into_owned());
		let freeze = node(doc, logbar, Tag::Button, "ms-freeze");
		for style in ["btn", "sm"] {
			doc.add_class(freeze, style);
		}
		doc.set_text(freeze, &tr!("mint_services.freeze"));
		doc.set_attr(freeze, "title", tr!("mint_services.freeze_hint").into_owned());
		doc.set_attr(freeze, "aria-pressed", "false");
		let logs = part(doc, output, "ms-logs");
		let out = part(doc, logs, "ms-channel");
		text(doc, out, "ms-output-label", "STDOUT");
		let stdout = part(doc, out, "ms-stdout");
		let err = part(doc, logs, "ms-channel");
		let label = text(doc, err, "ms-output-label", "STDERR");
		doc.add_class(label, "ms-error-label");
		let stderr = part(doc, err, "ms-stderr");
		let empty = text(doc, logs, "ms-empty", &tr!("mint_services.no_output"));
		doc.add_class(out, "ms-hidden");
		doc.add_class(err, "ms-hidden");
		let dock = part(doc, page, "ms-dock");
		doc.add_class(dock, "ms-hidden");
		let session = Rc::new(Watch {
			purpose: crate::session::mint_keep::Purpose::service(&item.spec.name),
			controls: Cell::new(None),
			dock,
			sending: Cell::new(false),
			panel: self.clone(),
			page,
			item,
			status,
			actions,
			logs,
			out,
			err,
			empty,
			channel: Cell::new(Channel::Both),
			displayed: Cell::new((false, false)),
			frozen: Cell::new(false),
			stdout,
			stderr,
			last: RefCell::new(None),
			paused: Cell::new(false),
			settling: Cell::new(0),
		});
		let watch = session.clone();
		doc.on_action::<SegmentedAction>(modes, move |doc, action| {
			let SegmentedAction::Select(value) = action;
			watch.channel.set(match value.as_str() {
				"out" => Channel::Out,
				"err" => Channel::Err,
				_ => Channel::Both,
			});
			watch.filter(doc);
			watch.latest(doc);
			true
		});
		let watch = session.clone();
		doc.on_event(freeze, EventKind::Click, move |doc, event| {
			event.stop();
			let frozen = !watch.frozen.get();
			watch.frozen.set(frozen);
			doc.set_attr(freeze, "aria-pressed", if frozen { "true" } else { "false" });
			doc.set_text(
				freeze,
				&if frozen {
					tr!("mint_services.resume")
				} else {
					tr!("mint_services.freeze")
				},
			);
			let hint = if frozen {
				tr!("mint_services.resume_hint")
			} else {
				tr!("mint_services.freeze_hint")
			};
			doc.set_attr(freeze, "title", hint.into_owned());
			if !frozen && let Some(snap) = watch.last.borrow().as_ref() {
				watch.draw_logs(doc, snap, true);
			}
		});
		self.watch.replace(Rc::downgrade(&session));
		session.read(app);
	}

	fn execute(self: &Rc<Self>, app: &mut Tern, item: Entry, snap: Snapshot, action: Action) {
		if !self.current(app) {
			return;
		}
		if action != Action::Stop && temporary::occupied(&app.session, &item.spec.name) {
			self.message(&mut app.ui, &tr!("mint_services.locate"));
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
		if action == Action::StartManual {
			detail.push_str(&format!("\n{}", tr!("mint_services.input_start_hint")));
		} else if action != Action::Stop {
			detail.push_str(&format!("\n{}", tr!("mint_services.input_readonly")));
		}
		if matches!(action, Action::Restart | Action::Stop) {
			detail.push_str(&format!(
				"\nPID {} · {}",
				snap.pid.unwrap_or_default(),
				tr!("mint_services.force")
			));
		}
		let p = self.clone();
		ask(app, &label, &detail, move |app| {
			if action != Action::Stop && temporary::occupied(&app.session, &item.spec.name) {
				p.message(&mut app.ui, &tr!("mint_services.locate"));
				return;
			}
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
	if spec.distro.is_some() {
		// Show argv boundaries without suggesting shell evaluation.
		let argv = std::iter::once(spec.program.to_string_lossy().into_owned())
			.chain(spec.args.iter().cloned())
			.collect::<Vec<_>>();
		return serde_json::to_string(&argv).unwrap_or_default();
	}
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
	if let Some(distro) = &spec.distro {
		return format!("{} · WSL · {distro}\n{}\n{}", spec.name, spec.cwd.display(), command(spec));
	}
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
		Action::StartManual => tr!("mint_services.input_start"),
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

#[derive(Clone, Copy, PartialEq)]
enum Channel {
	Both,
	Out,
	Err,
}

struct Watch {
	purpose:   crate::session::mint_keep::Purpose,
	controls:  Cell<Option<temporary::Controls>>,
	dock:      NodeId,
	sending:   Cell<bool>,
	panel:     Rc<Panel>,
	item:      Entry,
	page:      NodeId,
	status:    NodeId,
	actions:   NodeId,
	logs:      NodeId,
	out:       NodeId,
	err:       NodeId,
	empty:     NodeId,
	channel:   Cell<Channel>,
	displayed: Cell<(bool, bool)>,
	frozen:    Cell<bool>,
	stdout:    NodeId,
	stderr:    NodeId,
	last:      RefCell<Option<Snapshot>>,
	paused:    Cell<bool>,
	settling:  Cell<u8>,
}

impl Watch {
	// The two files have no common time index. Keep the streams grouped,
	// with an explicit source, even when showing both of them.
	fn filter(&self, doc: &mut Document) {
		let channel = self.channel.get();
		let (has_out, has_err) = self.displayed.get();
		let out = channel != Channel::Err && has_out;
		let err = channel != Channel::Out && has_err;
		doc.toggle_class(self.out, "ms-hidden", !out);
		doc.toggle_class(self.err, "ms-hidden", !err);
		doc.toggle_class(self.empty, "ms-hidden", out || err);
	}

	fn latest(&self, doc: &mut Document) {
		let logs = self.logs;
		doc.after_layout(logs, move |doc| doc.set_scroll(logs, 0., doc.max_scroll(logs)[1]));
	}

	fn draw_logs(&self, doc: &mut Document, snap: &Snapshot, force: bool) {
		let previous = self.last.borrow();
		let out = force
			|| previous
				.as_ref()
				.is_none_or(|old| old.stdout != snap.stdout);
		let err = force
			|| previous
				.as_ref()
				.is_none_or(|old| old.stderr != snap.stderr);
		if !out && !err {
			return;
		}
		let follow = force || doc.node(self.logs).scroll[1] >= doc.max_scroll(self.logs)[1] - 4.;
		if out {
			doc.set_text(self.stdout, &snap.stdout);
		}
		if err {
			doc.set_text(self.stderr, &snap.stderr);
		}
		self
			.displayed
			.set((!snap.stdout.is_empty(), !snap.stderr.is_empty()));
		self.filter(doc);
		if follow
			&& ((out && self.channel.get() != Channel::Err)
				|| (err && self.channel.get() != Channel::Out))
		{
			self.latest(doc);
		}
	}

	fn read(self: Rc<Self>, app: &mut Tern) {
		let item = self.item.clone();
		let owner = self.page;
		if !background(
			&mut app.ui,
			owner,
			move || services::inspect(&item),
			move |app, result| match result {
				Ok(snap) => {
					self.clone().update(&mut app.ui, snap);
					self.sync_session(&mut app.ui, &app.session);
				},
				Err(e) => {
					self.controls.set(None);
					clear(&mut app.ui, self.actions);
					self.close_input(&mut app.ui);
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
		n < 6
	}

	fn update(self: Rc<Self>, doc: &mut Document, snap: Snapshot) {
		if self.item.spec.distro.is_some() {
			doc.set_text(self.status, &tr!("mint_services.wsl_ready"));
			self.session_controls(doc, None);
			self.last.replace(Some(snap));
			return;
		}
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
			State::Interrupted => tr!("mint_services.interrupted").into_owned(),
		};
		if snap.incomplete {
			status.push_str(&format!(" · {}", tr!("mint_services.incomplete")));
		}
		if !snap.port.is_empty() {
			status.push_str(&format!(" · {}", snap.port));
		}
		if snap
			.active
			.as_ref()
			.is_some_and(|active| active != &self.item.spec)
		{
			status.push_str(&format!(" · {}", tr!("mint_services.changed")));
		} else if let Some(input) = &snap.input {
			status.push_str(" · ");
			status.push_str(&input::caption(input));
		}
		let changed = self
			.last
			.borrow()
			.as_ref()
			.is_some_and(|old| old.input != snap.input);
		if changed {
			if !doc.children(self.dock).is_empty() {
				self.panel.message(doc, &tr!("mint_services.input_changed"));
			}
			self.close_input(doc);
		}
		doc.set_text(self.status, &format!("{} · {status}", tr!("mint_services.independent")));
		doc.toggle_class(self.status, "ms-running", running);
		doc.toggle_class(
			self.status,
			"ms-error",
			matches!(snap.state, State::Failed | State::Stale | State::Interrupted)
				|| matches!(snap.state, State::Exited(code) if code!=0)
				|| snap.incomplete
				|| snap.input.as_ref().is_some_and(|i| {
					matches!(i.state, services::InputState::Partial | services::InputState::Failed)
				}),
		);
		if self
			.last
			.borrow()
			.as_ref()
			.is_none_or(|old| old.state != snap.state || old.pid != snap.pid || changed)
		{
			clear(doc, self.actions);
			self.controls.set(None);
			if snap.state != State::Stale {
				let actions = if running {
					&[Action::Stop, Action::Restart][..]
				} else {
					&[Action::Start, Action::StartManual][..]
				};
				let mut start = None;
				for &action in actions {
					let watch = self.clone();
					let class = match action {
						Action::Start => "ms-start",
						Action::StartManual => "ms-start-manual",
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
						start = Some(b);
					} else if action == Action::StartManual
						&& let Some(start) = start
					{
						self.session_controls(doc, Some([start, b]));
					}
				}
			}
			if snap.active.as_ref() == Some(&self.item.spec)
				&& let Some(input) = snap.input.as_ref().filter(|i| i.writable())
			{
				let watch = self.clone();
				let ticket = input.clone();
				button(
					doc,
					self.actions,
					"ms-open-input",
					&tr!("mint_services.input_open"),
					None,
					move |app| watch.open_input(app, &ticket),
				);
			}
			text(doc, self.actions, "ms-caption", &tr!("mint_services.tail"));
		}
		// A pause freezes only the two displayed tails. Status and recovery
		// actions still follow the worker, even when it exits while paused.
		if !self.frozen.get() {
			self.draw_logs(doc, &snap, false);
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
