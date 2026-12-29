//! Native Mint profile browser and editor. Keep private metadata out of
//! global settings search and persist only on explicit save.

use std::{
	collections::{BTreeMap, BTreeSet},
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_kit::{
	Dialog, DialogHandle, Menu, MenuItem,
	prefs::{self as kit, Prefs, actions, row, section},
};
use stencil_ui::{
	Document, EventKind, Key, NodeId, ScrollBehavior, ScrollBlock, Tag, css::Property as P,
};
use stencil_window::system::{DialogResult, OpenDialog};
use tern_icons::Icon;

use super::{Page, with_model};
use crate::{
	mint_store::{self, Connection, Forward, Kind, LoginStep},
	view::{Tern, defer, mint_blocks},
};

mod import;
mod login;
mod password;
mod templates;
mod terminal;

pub(super) fn enabled() -> bool {
	crate::view::mint::enabled()
}

#[derive(Default)]
pub(super) struct State {
	screen:  Screen,
	dialog:  Option<DialogHandle>,
	browser: Browser,
}

#[derive(Clone, Default)]
struct Browser {
	query:         String,
	folded:        BTreeSet<String>,
	// Search reveals matches without changing the normal tree.
	search_folded: BTreeSet<String>,
}

#[derive(Default)]
enum Screen {
	#[default]
	List,
	Edit(Box<Draft>),
	Delete(Box<Connection>, Result<Vec<(String, String)>, String>, String),
	Move(MoveGroup),
	DeleteGroup(String, String),
}

impl Screen {
	fn remove(entry: Connection, issue: String) -> Self {
		let impact = mint_store::delete_impact(&entry);
		Self::Delete(Box::new(entry), impact, issue)
	}
}

struct Draft {
	vault:    password::Status,
	quick:    bool,
	previous: Option<Connection>,
	current:  Target,
	others:   Vec<Target>,
}

const MAX_ROWS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
	#[default]
	Basic,
	Route,
	Forward,
	Advanced,
	Login,
}

#[derive(Clone)]
struct Proxy {
	user: String,
	host: String,
	port: String,
}

#[derive(Clone)]
struct Tunnel {
	direction: String,
	listen:    String,
	host:      String,
	port:      String,
}

impl Tunnel {
	fn blank() -> Self {
		Self {
			direction: "local".into(),
			listen:    String::new(),
			host:      String::new(),
			port:      String::new(),
		}
	}
}

#[derive(Clone)]
struct Network {
	tab:      Tab,
	jumps:    Vec<Connection>,
	socks:    Proxy,
	http:     Proxy,
	forwards: Vec<Tunnel>,
}

impl Default for Network {
	fn default() -> Self {
		Self {
			tab:      Tab::Basic,
			jumps:    Vec::new(),
			socks:    Proxy { user: String::new(), host: String::new(), port: "1080".into() },
			http:     Proxy { user: String::new(), host: String::new(), port: "8080".into() },
			forwards: Vec::new(),
		}
	}
}

fn can_jump(entry: &Connection, editing: &str) -> bool {
	entry.id != editing && entry.can_be_jump()
}

fn jump_name(entry: &Connection) -> String {
	format!("{} / {}", entry.group, entry.name)
}

fn port(input: &str) -> Option<u16> {
	input.trim().parse().ok().filter(|p| *p != 0)
}

#[derive(Debug)]
struct Issue {
	message: String,
	focus:   String,
	tab:     Tab,
}

impl From<String> for Issue {
	fn from(message: String) -> Self {
		Self { message, focus: "tn-mint-name".into(), tab: Tab::Basic }
	}
}

impl Network {
	fn proxy_mut(&mut self, route: &str) -> Option<&mut Proxy> {
		match route {
			"socks5" => Some(&mut self.socks),
			"http" => Some(&mut self.http),
			_ => None,
		}
	}

	fn apply(&self, value: &mut Connection) -> Result<(), Issue> {
		// Keep partially edited alternatives in memory, never in the profile.
		value.proxy_host.clear();
		value.proxy_user.clear();
		value.proxy_port = 0;
		value.forwards.clear();
		if !matches!(value.kind, Kind::Ssh | Kind::Sftp) {
			value.route.clear();
		}
		if value.route != "jump" {
			value.jump.clear();
		}
		match value.route.as_str() {
			"jump" if value.jump.is_empty() => {
				return Err(Issue {
					message: tr!("mint_settings.choose_jump").into_owned(),
					tab:     Tab::Route,
					focus:   "tn-mint-jump".into(),
				});
			},
			"socks5" | "http" => {
				let proxy = if value.route == "http" {
					&self.http
				} else {
					&self.socks
				};
				if !mint_store::valid_host(&proxy.host) {
					return Err(Issue {
						message: tr!("mint_settings.proxy_required").into_owned(),
						tab:     Tab::Route,
						focus:   "tn-mint-proxy-host".into(),
					});
				}
				if !mint_store::valid_proxy_user(&proxy.user) {
					return Err(Issue {
						message: tr!("mint_settings.proxy_user_invalid").into_owned(),
						tab:     Tab::Route,
						focus:   "tn-mint-proxy-user".into(),
					});
				}
				value.proxy_user.clone_from(&proxy.user);
				value.proxy_host.clone_from(&proxy.host);
				value.proxy_port = port(&proxy.port).ok_or_else(|| Issue {
					message: tr!("mint_settings.port_hint").into_owned(),
					tab:     Tab::Route,
					focus:   "tn-mint-proxy-port".into(),
				})?;
			},
			_ => {},
		}
		if value.kind != Kind::Ssh {
			value.login.clear();
			return Ok(());
		}
		let mut bindings = BTreeSet::new();
		for (i, row) in self.forwards.iter().enumerate() {
			let invalid = |field: &str| Issue {
				message: tr!("mint_settings.forward_invalid").into_owned(),
				tab:     Tab::Forward,
				focus:   format!("tn-mint-forward-{field}-{i}"),
			};
			let listen = port(&row.listen).ok_or_else(|| invalid("listen"))?;
			if !bindings.insert((row.direction == "remote", listen)) {
				return Err(invalid("listen"));
			}
			if row.direction == "dynamic" {
				value.forwards.push(Forward {
					direction: row.direction.clone(),
					listen,
					..Default::default()
				});
				continue;
			}
			if !mint_store::valid_host(&row.host) {
				return Err(invalid("host"));
			}
			value.forwards.push(Forward {
				direction: row.direction.clone(),
				listen,
				host: row.host.clone(),
				port: port(&row.port).ok_or_else(|| invalid("port"))?,
			});
		}
		for (i, step) in value.login.iter().enumerate() {
			if !step.valid_pattern() {
				return Err(Issue {
					message: tr!("mint_settings.invalid_pattern").into_owned(),
					tab:     Tab::Login,
					focus:   format!("tn-mint-login-expect-{i}"),
				});
			}
			let field = if step.expect.len() > 256 || step.expect.chars().any(char::is_control) {
				"expect"
			} else if step.send.trim().is_empty()
				|| step.send.len() > 1024
				|| step.send.chars().any(char::is_control)
			{
				"send"
			} else {
				continue;
			};
			return Err(Issue {
				message: tr!("mint_settings.send_required").into_owned(),
				tab:     Tab::Login,
				focus:   format!("tn-mint-login-{field}-{i}"),
			});
		}
		Ok(())
	}
}

#[derive(Clone)]
struct Target {
	value:     Connection,
	// Keep intermediate input intact until the user submits.
	port:      String,
	baud:      String,
	receive:   String,
	keepalive: String,
	timeout:   String,
	network:   Network,
}

impl Target {
	fn blank(kind: Kind) -> Self {
		Self {
			value:     Connection {
				kind,
				host: match kind {
					Kind::Shell => "powershell.exe".into(),
					Kind::Wsl => "/bin/sh".into(),
					_ => String::new(),
				},
				cwd: if kind == Kind::Wsl {
					"/".into()
				} else {
					String::new()
				},
				password: kind == Kind::Ssh,
				..Connection::default()
			},
			port:      if matches!(kind, Kind::Ssh | Kind::Sftp) {
				"22".into()
			} else if kind == Kind::Rdp {
				"3389".into()
			} else {
				String::new()
			},
			baud:      "115200".into(),
			receive:   "3000".into(),
			keepalive: if kind == Kind::Ssh {
				"30".into()
			} else {
				"0".into()
			},
			timeout:   "0".into(),
			network:   Network::default(),
		}
	}

	fn from_entry(mut value: Connection) -> Self {
		let mut network = Network::default();
		if let Some(proxy) = network.proxy_mut(&value.route) {
			proxy.user = std::mem::take(&mut value.proxy_user);
			proxy.host = std::mem::take(&mut value.proxy_host);
			proxy.port = value.proxy_port.to_string();
		}
		network.forwards = std::mem::take(&mut value.forwards)
			.into_iter()
			.map(|f| Tunnel {
				direction: f.direction,
				listen:    f.listen.to_string(),
				host:      f.host,
				port:      if f.port == 0 {
					String::new()
				} else {
					f.port.to_string()
				},
			})
			.collect();
		Self {
			port: value.port.to_string(),
			baud: value.baud.to_string(),
			receive: if value.receive_ms == 0 {
				"3000".into()
			} else {
				value.receive_ms.to_string()
			},
			keepalive: value.keepalive.to_string(),
			timeout: value.timeout.to_string(),
			network,
			value,
		}
	}

	// Show the effective key bindings for existing profiles without rewriting
	// an implicit default just because the editor was opened.
	fn enter(&self) -> &str {
		match self.value.enter.as_str() {
			"" => "cr",
			sequence => sequence,
		}
	}

	fn backspace(&self) -> &str {
		match self.value.backspace.as_str() {
			"" if self.value.kind == Kind::Serial => "bs",
			"" => "del",
			sequence => sequence,
		}
	}

	fn edited(&self) -> Result<Connection, Issue> {
		let mut value = self.value.clone();
		if value.receive_ms != 0 {
			let ms = self.receive.trim();
			value.receive_ms = ms
				.parse()
				.ok()
				.filter(|n| (10..=60_000).contains(n) && ms.bytes().all(|b| b.is_ascii_digit()))
				.ok_or_else(|| Issue {
					message: tr!("mint_settings.receive_hint").into_owned(),
					focus:   "tn-mint-receive-ms".into(),
					tab:     Tab::Basic,
				})?;
			value.enter.clear();
			value.backspace.clear();
			value.echo = false;
			value.flow.clear();
		}
		if matches!(value.kind, Kind::Ssh | Kind::Sftp | Kind::Tcp | Kind::Rdp) {
			value.port = port(&self.port).ok_or_else(|| Issue {
				message: tr!("mint_settings.port_hint").into_owned(),
				focus:   "tn-mint-port".into(),
				tab:     Tab::Basic,
			})?;
		}
		if value.kind == Kind::Serial {
			value.baud = self
				.baud
				.trim()
				.parse()
				.ok()
				.filter(|b| (50..=4_000_000).contains(b))
				.ok_or_else(|| tr!("mint_settings.baud_hint").into_owned())?;
			value.frame = value.frame.trim().to_ascii_uppercase();
			if !matches!(
				value.frame.as_bytes(),
				[] | [b'5'..=b'8', b'N' | b'O' | b'E' | b'M' | b'S', b'1' | b'2']
			) {
				return Err(tr!("mint_settings.frame_hint").into_owned().into());
			}
		}
		if value.kind == Kind::Ssh {
			value.keepalive = seconds(&self.keepalive, 3600).ok_or_else(|| Issue {
				message: tr!("mint_settings.keepalive_hint").into_owned(),
				focus:   "tn-mint-keepalive".into(),
				tab:     Tab::Advanced,
			})?;
			value.timeout = seconds(&self.timeout, 120).ok_or_else(|| Issue {
				message: tr!("mint_settings.timeout_hint").into_owned(),
				focus:   "tn-mint-timeout".into(),
				tab:     Tab::Advanced,
			})?;
		} else {
			value.keepalive = 0;
			value.timeout = 0;
		}
		if !value.can_remember() {
			value.remember = false;
		}
		if value.password {
			value.identity.clear();
			value.prompt = false;
		}
		self.network.apply(&mut value)?;
		Ok(value)
	}
}

fn seconds(input: &str, max: u16) -> Option<u16> {
	input.trim().parse().ok().filter(|n| *n <= max)
}

impl Draft {
	fn open(current: Target, previous: Option<Connection>) -> Screen {
		Screen::Edit(Box::new(Self {
			previous,
			current,
			others: Vec::new(),
			quick: false,
			vault: password::Status::Unstored,
		}))
	}

	fn existing(mut value: Connection, copy: bool, entries: &[Connection]) -> Screen {
		let previous = if copy {
			value.id.clear();
			value.name.clear();
			// A duplicate may point to an entirely different server.
			value.fingerprint.clear();
			value.remember = false;
			value.credential_revision.clear();
			value.forwards.clear();
			value.login.clear();
			None
		} else {
			Some(value.clone())
		};
		let mut current = Target::from_entry(value);
		if let Ok(hops) = mint_store::Jumps::new(entries).route(&current.value) {
			current.network.jumps = hops.into_iter().cloned().collect();
		}
		Self::open(current, previous)
	}

	// Only descriptive fields follow a protocol change. In particular, never
	// put a key path or a local database path in another protocol's host field.
	fn switch(&mut self, kind: Kind) {
		let mut next = self
			.others
			.iter()
			.position(|t| t.value.kind == kind)
			.map_or_else(|| Target::blank(kind), |i| self.others.swap_remove(i));
		next.value.name = std::mem::take(&mut self.current.value.name);
		next.value.group = std::mem::take(&mut self.current.value.group);
		next.value.note = std::mem::take(&mut self.current.value.note);
		next.value.favorite = self.current.value.favorite;
		next.value.id.clone_from(&self.current.value.id);
		self.others.push(std::mem::replace(&mut self.current, next));
	}
}

impl State {
	pub(super) fn reset(&mut self, doc: &mut Document) {
		if let Some(handle) = self.dialog.take() {
			password::clear(doc, handle);
			handle.close(doc);
		}
		*self = Self::default();
	}
}

// The list remains mounted behind the dialog. The kit owns focus trapping,
// Escape, keyboard activation and the fixed header and action row.
fn open_editor(doc: &mut Document, prefs: Prefs, draft: Box<Draft>) {
	let title = if draft.quick {
		tr!("mint_quick.save")
	} else if draft.previous.is_some() {
		tr!("mint_settings.edit_title")
	} else {
		tr!("mint_settings.add")
	};
	let handle = Dialog::new(title)
		.cancel(tr!("mint_settings.cancel"))
		.primary(tr!("mint_settings.save"), move |doc| submit(doc, prefs))
		.on_close(move |doc| {
			if let Some(handle) = with_model(doc, prefs, |model| model.mint.dialog) {
				password::clear(doc, handle);
			}
			with_model(doc, prefs, |model| {
				model.mint.dialog = None;
				model.mint.screen = Screen::List;
			});
		})
		.open(doc, prefs.root());
	const DIALOG: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/mint-dialog.css");
	doc.add_class(handle.layer, "tn-mint-modal");
	doc.attach_component_sheets(handle.layer, stencil_kit::DIALOG_HOST, &[DIALOG]);
	if let Some(save) = handle.primary {
		doc.add_class(save, "tn-mint-save");
	}
	if let Ok(nodes) = doc.query_all_in(handle.foot, ".mdl-cancel")
		&& let Some(&cancel) = nodes.first()
	{
		doc.add_class(cancel, "tn-mint-cancel");
	}
	with_model(doc, prefs, |model| {
		model.mint.dialog = Some(handle);
		model.mint.screen = Screen::Edit(draft);
	});
	rebuild(doc, prefs, "tn-mint-name");
	password::check(doc, prefs, handle);
}

fn rebuild(doc: &mut Document, prefs: Prefs, focus: &str) {
	let Some((handle, mut target, quick, vault)) = with_model(doc, prefs, |m| {
		let Screen::Edit(draft) = &m.mint.screen else {
			return None;
		};
		Some((m.mint.dialog?, draft.current.clone(), draft.quick, draft.vault))
	}) else {
		return;
	};
	handle.set_error(doc, None);
	handle.set_primary_enabled(doc, vault != password::Status::Checking);
	let field = password::take(doc, handle, &target);
	handle.set_body(doc, |doc, body| editor(doc, prefs, &mut target, body, quick));
	password::restore(doc, prefs, handle, field, &target);
	if let Ok(nodes) = doc.query_all_in(handle.body, &format!(".{focus}"))
		&& let Some(&node) = nodes.first()
	{
		doc.focus(node);
		doc.scroll_into_view_within(node, handle.body, ScrollBlock::Nearest);
	}
}

fn submit(doc: &mut Document, prefs: Prefs) {
	let Some((handle, previous, result, jumps)) = with_model(doc, prefs, |model| {
		let Screen::Edit(draft) = &mut model.mint.screen else {
			return None;
		};
		let handle = model.mint.dialog?;
		let result = draft.current.edited();
		if let Err(issue) = &result {
			draft.current.network.tab = issue.tab;
		}
		Some((handle, draft.previous.clone(), result, draft.current.network.jumps.clone()))
	}) else {
		return;
	};
	if doc.attr(handle.card, "inert").is_some()
		|| handle
			.primary
			.is_some_and(|n| doc.attr(n, "disabled").is_some())
	{
		return;
	}
	let mut value = match result {
		Ok(value) => value,
		Err(issue) => {
			rebuild(doc, prefs, &issue.focus);
			handle.set_error(doc, Some(&issue.message));
			return;
		},
	};
	let secret = match password::read(doc, handle) {
		Ok(secret) => secret,
		Err(issue) => {
			with_model(doc, prefs, |m| {
				if let Screen::Edit(draft) = &mut m.mint.screen {
					draft.current.network.tab = Tab::Basic;
				}
			});
			rebuild(doc, prefs, "tn-mint-secret");
			password::invalid(doc, handle, &issue);
			return;
		},
	};
	value.remember |= secret.is_some();
	let needs_helper = secret.is_some()
		|| value.route == "jump"
		|| value.kind.local_terminal()
		|| previous.as_ref().is_some_and(Connection::has_vault_scope);
	let save = move || mint_store::save(previous.as_ref(), value, &jumps, secret);
	let finish = move |doc: &mut Document, result: Result<Connection, String>| {
		if !handle.is_open(doc) || with_model(doc, prefs, |m| m.mint.dialog) != Some(handle) {
			return;
		}
		match result {
			Ok(saved) => {
				password::clear(doc, handle);
				with_model(doc, prefs, |model| {
					model.mint.dialog = None;
					model.mint.browser.reveal(&saved.group);
				});
				handle.close(doc);
				show(doc, prefs, Screen::List);
			},
			Err(message) => {
				handle.set_error(doc, Some(&message));
			},
		}
	};
	if needs_helper {
		background(doc, handle.card, save, finish);
	} else {
		finish(doc, save());
	}
}

// A helper invocation must not block input or paint. Tie the completion to
// the originating UI, so a late reply cannot affect a newly opened profile.
pub(super) fn background<T: Send + 'static>(
	doc: &mut Document,
	owner: NodeId,
	job: impl FnOnce() -> Result<T, String> + Send + 'static,
	mut finish: impl FnMut(&mut Document, Result<T, String>) + 'static,
) {
	if doc.attr(owner, "inert").is_some() {
		return;
	}
	doc.set_attr(owner, "inert", true);
	let (tx, rx) = flume::bounded(1);
	let wake = doc.receive(owner, rx, move |doc, result| {
		doc.remove_attr(owner, "inert");
		finish(doc, result);
	});
	let fail = tx.clone();
	let fallback = wake.clone();
	if let Err(err) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(job()).is_ok() {
			wake.wake();
		}
	}) {
		let _ = fail.send(Err(err.to_string()));
		fallback.wake();
	}
}

fn show(doc: &mut Document, prefs: Prefs, state: Screen) {
	if let Screen::Edit(draft) = state {
		open_editor(doc, prefs, draft);
		return;
	}
	with_model(doc, prefs, |m| m.mint.screen = state);
	kit::refresh(doc, prefs);
	kit::sync(doc, prefs);
	if let Some(scroll) = super::scroller(doc, prefs) {
		doc.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	// Keep keyboard focus in the sheet after replacing its controls.
	let root = prefs.target(doc);
	if let Ok(nodes) = doc.query_all_in(
		root,
		".tn-mint-name, .tn-mint-destination, .tn-mint-cancel, .tn-mint-add, .tn-mint-reload",
	) && let Some(&first) = nodes.first()
	{
		doc.focus(first);
	}
}

pub(super) fn create(doc: &mut Document, prefs: Prefs) {
	templates::open(doc, prefs, String::new());
}

pub(super) fn create_kind(doc: &mut Document, prefs: Prefs, kind: Kind) {
	show(doc, prefs, Draft::open(Target::blank(kind), None));
}

pub(super) fn prefill(doc: &mut Document, prefs: Prefs, mut value: Connection) {
	value.id.clear();
	value.remember = false;
	value.credential_revision.clear();
	let quick = !value.kind.local_terminal();
	show(
		doc,
		prefs,
		Screen::Edit(Box::new(Draft {
			current: Target::from_entry(value),
			vault: password::Status::Unstored,
			previous: None,
			others: Vec::new(),
			quick,
		})),
	);
}

pub(super) fn back(doc: &mut Document, prefs: Prefs) -> bool {
	if prefs.page::<Page>(doc) != Some(Page::Mint)
		|| !prefs.query(doc).is_empty()
		|| with_model(doc, prefs, |m| matches!(m.mint.screen, Screen::List))
	{
		return false;
	}
	if let Some(handle) = with_model(doc, prefs, |m| m.mint.dialog) {
		handle.dismiss(doc);
	} else {
		show(doc, prefs, Screen::List);
	}
	true
}

pub(super) fn button(
	doc: &mut Document,
	ctl: NodeId,
	class: &str,
	label: &str,
	click: impl Fn(&mut Document) + 'static,
) -> NodeId {
	let node = doc.create(Tag::Button);
	doc.add_class(node, "btn");
	doc.add_class(node, "sm");
	doc.add_class(node, class);
	doc.append_text(node, label);
	doc.append(ctl, node);
	doc.on_event(node, EventKind::Click, move |doc, _| click(doc));
	node
}

fn cancel(doc: &mut Document, ctl: NodeId, prefs: Prefs) {
	button(doc, ctl, "tn-mint-cancel", &tr!("mint_settings.cancel"), move |doc| {
		show(doc, prefs, Screen::List)
	});
}

// The sheet normally sends Escape from a focused input to its containing
// row. A connection form has its own cancel action before that navigation.
fn form_section(doc: &mut Document, prefs: Prefs, title: &str) -> NodeId {
	let rows = section(doc, prefs, title);
	doc.on_event(rows, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::Escape) && ev.mods == Default::default() {
			ev.stop();
			ev.prevent();
			back(doc, prefs);
		}
	});
	rows
}

fn error(doc: &mut Document, prefs: Prefs, issue: &str) {
	if !issue.is_empty() {
		let sec = form_section(doc, prefs, &tr!("mint_settings.error"));
		let slot = row(doc, prefs, sec, issue, "");
		if let Some(parent) = doc.parent(slot) {
			doc.add_class(parent, "tn-mint-error");
		}
	}
}

pub(super) fn build(doc: &mut Document, prefs: Prefs, state: &mut State) {
	if !enabled() {
		return;
	}
	// The kit builds every page during a global settings search. Don't load
	// identities, search private connection names or expose a partial form
	// there.
	if !prefs.query(doc).is_empty() {
		let sec = section(doc, prefs, &tr!("mint_settings.headline"));
		let ctl = actions(doc, prefs, sec, &tr!("mint_settings.title"), &tr!("mint_settings.lead"));
		button(doc, ctl, "tn-mint-manage", &tr!("mint_settings.search"), |doc| {
			defer(doc, |app| super::open_mint(app, false));
		});
		return;
	}
	match &mut state.screen {
		Screen::List | Screen::Edit(_) => list(doc, prefs, &state.browser),
		Screen::Move(group) => move_editor(doc, prefs, group),
		Screen::DeleteGroup(path, issue) => {
			error(doc, prefs, issue);
			let sec = form_section(doc, prefs, &tr!("mint_tree.delete_group"));
			let ctl = actions(doc, prefs, sec, path, &tr!("mint_tree.delete_hint"));
			if !prefs.wide(doc) {
				kit::stack(doc, ctl);
			}
			cancel(doc, ctl, prefs);
			let path = path.clone();
			button(doc, ctl, "tn-mint-confirm", &tr!("mint_settings.confirm"), move |doc| {
				let next = match mint_store::delete_group(&path) {
					Ok(()) => Screen::List,
					Err(message) => Screen::DeleteGroup(path.clone(), message),
				};
				show(doc, prefs, next);
			});
		},
		Screen::Delete(previous, impact, issue) => {
			error(doc, prefs, issue);
			let sec = form_section(doc, prefs, &tr!("mint_settings.delete_title"));
			let detail = row(doc, prefs, sec, &previous.name, &previous.summary());
			if let Some(parent) = doc.parent(detail) {
				doc.add_class(parent, "tn-mint-remove");
			}
			let hint = if impact.as_ref().is_ok_and(|rows| !rows.is_empty()) {
				tr!("mint_quick.references")
			} else if previous.has_vault_scope() {
				tr!("mint_quick.forget")
			} else {
				tr!("mint_settings.delete_hint")
			};
			let ctl = actions(doc, prefs, sec, &previous.group, &hint);
			if !prefs.wide(doc) {
				kit::stack(doc, ctl);
			}
			cancel(doc, ctl, prefs);
			match impact {
				Err(reason) => return error(doc, prefs, reason),
				Ok(rows) if !rows.is_empty() => {
					let sec = form_section(doc, prefs, &tr!("mint_quick.dependents"));
					for (name, detail) in rows {
						let slot = row(doc, prefs, sec, name, detail);
						if let Some(parent) = doc.parent(slot) {
							doc.add_class(parent, "tn-mint-dependent");
						}
					}
					return;
				},
				_ => {},
			}
			let previous = previous.clone();
			button(doc, ctl, "tn-mint-confirm", &tr!("mint_settings.confirm"), move |doc| {
				let old = previous.clone();
				let finish = move |doc: &mut Document, result| {
					let next = match result {
						Ok(()) => Screen::List,
						Err(message) => Screen::remove(*old.clone(), message),
					};
					show(doc, prefs, next);
				};
				if previous.has_vault_scope() {
					let record = previous.clone();
					background(doc, ctl, move || mint_store::delete(&record), finish);
				} else {
					finish(doc, mint_store::delete(&previous));
				}
			});
		},
	}
}

pub(super) fn text_input(
	doc: &mut Document,
	ctl: NodeId,
	class: &str,
	label: &str,
	value: &str,
) -> NodeId {
	let input = doc.create(Tag::Input);
	doc.add_class(input, "pf-in");
	doc.add_class(input, class);
	doc.set_attr(input, "aria-label", label.to_owned());
	doc.set_attr(input, "autocomplete", "off");
	doc.set_attr(input, "spellcheck", "false");
	doc.append(ctl, input);
	doc.set_input_value(input, value);
	input
}

pub(super) fn icon(
	doc: &mut Document,
	ctl: NodeId,
	class: &str,
	glyph: Icon,
	title: &str,
	click: impl Fn(&mut Document) + 'static,
) -> NodeId {
	let node = kit::EditableList::action(doc, ctl, glyph, title, title, click);
	doc.add_class(node, class);
	node
}

#[derive(Default)]
struct Group {
	children: BTreeMap<String, Group>,
	items:    Vec<usize>,
	count:    usize,
}

impl Group {
	fn filtered(entries: &[Connection], query: &str) -> Self {
		let query = stencil_i18n::search_key(query);
		let mut root = Self::default();
		for (index, item) in entries.iter().enumerate() {
			if !query.is_empty() {
				let key = stencil_i18n::search_key(&format!(
					"{} {} {} {}",
					item.group,
					item.name,
					item.summary(),
					item.note
				));
				if !query.split_whitespace().all(|term| key.contains(term)) {
					continue;
				}
			}
			let mut group = &mut root;
			for name in item.group.split('/') {
				group = group.children.entry(name.to_owned()).or_default();
				group.count += 1;
			}
			group.items.push(index);
		}
		root
	}

	fn include_paths(&mut self, paths: &[String], query: &str) {
		let query = stencil_i18n::search_key(query);
		for path in paths {
			let key = stencil_i18n::search_key(path);
			if query.split_whitespace().all(|term| key.contains(term)) {
				let mut group = &mut *self;
				for name in path.split('/') {
					group = group.children.entry(name.to_owned()).or_default();
				}
			}
		}
	}
}

fn belongs(group: &str, path: &str) -> bool {
	group == path
		|| group
			.strip_prefix(path)
			.is_some_and(|suffix| suffix.starts_with('/'))
}

struct MoveGroup {
	entries:  Rc<Vec<Connection>>,
	explicit: Rc<Vec<String>>,
	from:     String,
	to:       String,
	error:    String,
}

fn move_editor(doc: &mut Document, prefs: Prefs, group: &MoveGroup) {
	error(doc, prefs, &group.error);
	let new = group.from.is_empty();
	let title = if new {
		tr!("mint_tree.new_group")
	} else {
		tr!("mint_settings.move")
	};
	let sec = form_section(doc, prefs, &title);
	if !new {
		let total = group
			.entries
			.iter()
			.filter(|e| belongs(&e.group, &group.from))
			.count();
		row(doc, prefs, sec, &group.from, &format!("{} · {total}", tr!("mint_settings.affected")));
	}
	let label = tr!("mint_settings.destination");
	let ctl = row(doc, prefs, sec, &label, &tr!("mint_settings.move_hint"));
	kit::stack(doc, ctl);
	doc.add_class(ctl, "tn-mint-field");
	let input = text_input(doc, ctl, "tn-mint-destination", &label, &group.to);
	doc.on_event(input, EventKind::Input, move |doc, _| {
		with_model(doc, prefs, |m| {
			if let Screen::Move(group) = &mut m.mint.screen {
				doc.input_value(input).clone_into(&mut group.to);
			}
		});
	});
	let ctl = actions(doc, prefs, sec, "", "");
	cancel(doc, ctl, prefs);
	let action = if new {
		tr!("mint_tree.create")
	} else {
		tr!("mint_settings.apply")
	};
	let apply = button(doc, ctl, "tn-mint-apply", &action, move |doc| {
		let next = with_model(doc, prefs, |m| {
			let Screen::Move(mut group) = std::mem::take(&mut m.mint.screen) else {
				return Screen::List;
			};
			let to = group.to.trim();
			let result = if new {
				mint_store::create_group(to)
			} else {
				mint_store::move_group_checked(&group.entries, &group.from, to, &group.explicit)
			};
			match result {
				Ok(()) => {
					m.mint.browser.reveal(to);
					Screen::List
				},
				Err(error) => {
					group.error = error;
					Screen::Move(group)
				},
			}
		});
		show(doc, prefs, next);
	});
	doc.add_class(apply, "accent");
}

impl Browser {
	fn folds(&mut self) -> &mut BTreeSet<String> {
		if self.query.trim().is_empty() {
			&mut self.folded
		} else {
			&mut self.search_folded
		}
	}

	fn reveal(&mut self, group: &str) {
		self.query.clear();
		self.search_folded.clear();
		self.folded.retain(|path| !belongs(group, path));
	}
}

#[derive(Clone)]
struct Tree {
	entries:  Rc<Vec<Connection>>,
	explicit: Rc<Vec<String>>,
	empty:    Rc<BTreeSet<String>>,
	prefs:    Prefs,
	rows:     NodeId,
}

impl Tree {
	fn edit_group(&self, doc: &mut Document, path: &str) {
		show(
			doc,
			self.prefs,
			Screen::Move(MoveGroup {
				entries:  self.entries.clone(),
				explicit: self.explicit.clone(),
				from:     path.to_owned(),
				to:       path.to_owned(),
				error:    String::new(),
			}),
		);
	}

	fn menu(&self, doc: &mut Document, anchor: NodeId) {
		let prefs = self.prefs;
		let tree = self.clone();
		let menu = Menu::default()
			.label(tr!("mint_tree.new").into_owned())
			.class("tn-mint-new-menu")
			.item(
				MenuItem::new(tr!("mint_settings.add").into_owned())
					.lead(Icon::Plus)
					.on_click(move |doc| create(doc, prefs)),
			)
			.item(
				MenuItem::new(tr!("mint_tree.new_group").into_owned())
					.lead(Icon::Folder)
					.on_click(move |doc| tree.edit_group(doc, "")),
			)
			.open_below(doc, anchor);
		if let Ok(items) = doc.query_all_in(menu.root, ".mi") {
			for (item, class) in items
				.into_iter()
				.zip(["tn-mint-new-profile", "tn-mint-new-group"])
			{
				doc.add_class(item, class);
			}
		}
	}

	fn draw(&self, doc: &mut Document, browser: &Browser) {
		// Only replace the results. The input, selection and IME stay live.
		for child in doc.children(self.rows).to_vec().into_iter().skip(1) {
			doc.remove(child);
		}
		let mut root = Group::filtered(&self.entries, &browser.query);
		root.include_paths(&self.explicit, &browser.query);
		if root.children.is_empty() {
			let empty = if self.entries.is_empty() && self.explicit.is_empty() {
				tr!("mint_settings.empty")
			} else {
				tr!("mint_settings.no_match")
			};
			row(doc, self.prefs, self.rows, &empty, "");
			return;
		}
		let folded = if browser.query.trim().is_empty() {
			&browser.folded
		} else {
			&browser.search_folded
		};
		self.groups(doc, &root, "", 0, folded);
	}

	fn groups(
		&self,
		doc: &mut Document,
		parent: &Group,
		prefix: &str,
		depth: u8,
		folded: &BTreeSet<String>,
	) {
		let prefs = self.prefs;
		for (name, group) in &parent.children {
			let path = if prefix.is_empty() {
				name.clone()
			} else {
				format!("{prefix}/{name}")
			};
			let closed = folded.contains(&path);
			let ctl = actions(doc, prefs, self.rows, &format!("{name}  ·  {}", group.count), "");
			let row = doc.parent(ctl).unwrap();
			doc.add_class(row, "tn-mint-folder");
			doc.add_class(row, "tn-resource-row");
			doc.add_class(ctl, "tn-resource-actions");
			doc.style(row).var("--tn-branch-depth", f32::from(depth));
			let label = doc.children(row)[0];
			doc.set_attr(label, "title", path.clone());
			let title = doc.children(label)[0];
			leading_icon(doc, title, Icon::Folder);
			let tree = self.clone();
			let key = path.clone();
			let glyph = if closed { Icon::ChevR } else { Icon::Chev };
			let fold = icon(doc, row, "tn-mint-fold", glyph, &path, move |doc| {
				let browser = with_model(doc, prefs, |m| {
					let folds = m.mint.browser.folds();
					if !folds.remove(&key) {
						folds.insert(key.clone());
					}
					m.mint.browser.clone()
				});
				tree.draw(doc, &browser);
				if let Ok(nodes) = doc.query_all_in(tree.rows, ".tn-mint-fold")
					&& let Some(node) = nodes.into_iter().find(|&n| {
						doc.attr(n, "data-path").and_then(|v| v.text()).as_deref() == Some(key.as_str())
					}) {
					doc.focus(node);
				}
			});
			doc.set_attr(fold, "data-path", path.clone());
			doc.set_attr(fold, "aria-expanded", (!closed).to_string());
			doc.insert_before(row, fold, Some(label));
			doc.on_event(label, EventKind::Click, move |doc, _| {
				doc.click(fold);
			});
			let into = path.clone();
			icon(
				doc,
				ctl,
				"tn-mint-group-add",
				Icon::Plus,
				&tr!("mint_settings.group_add"),
				move |doc| templates::open(doc, prefs, into.clone()),
			);
			if path != "未分组" {
				let from = path.clone();
				let tree = self.clone();
				icon(doc, ctl, "tn-mint-move", Icon::Pen, &tr!("mint_settings.move"), move |doc| {
					tree.edit_group(doc, &from);
				});
				if self.empty.contains(&path) {
					let from = path.clone();
					icon(
						doc,
						ctl,
						"tn-mint-group-delete",
						Icon::Trash,
						&tr!("mint_tree.delete_group"),
						move |doc| {
							show(doc, prefs, Screen::DeleteGroup(from.clone(), String::new()));
						},
					);
				}
			}
			if !closed {
				for &index in &group.items {
					self.entry(doc, index, depth);
				}
				self.groups(doc, group, &path, depth + 1, folded);
			}
		}
	}

	fn entry(&self, doc: &mut Document, index: usize, depth: u8) {
		let prefs = self.prefs;
		let item = &self.entries[index];
		let summary = item.summary();
		let (protocol, address) = summary.split_once(" · ").unwrap_or(("", &summary));
		let ctl = actions(doc, prefs, self.rows, &item.name, "");
		let row = doc.parent(ctl).unwrap();
		doc.add_class(row, "tn-mint-entry");
		doc.add_class(row, "tn-mint-link");
		doc.style(row).var("--tn-branch-depth", f32::from(depth));
		let label = doc.children(row)[0];
		leading_icon(doc, row, glyph(item.kind));
		if item.favorite {
			let star = stencil_kit::decorative_icon(doc, Icon::Star, row);
			doc.add_class(star, "tn-mint-star");
			doc.insert_before(row, star, Some(label));
		}
		let mut detail = target_first(item, address);
		if !item.note.is_empty() {
			detail.push_str(" · ");
			detail.push_str(&item.note);
		}
		caption(doc, label, "h", &detail);
		doc.set_attr(label, "title", format!("{}\n{protocol} · {detail}", item.name));
		if matches!(item.kind, Kind::Ssh | Kind::Sftp) {
			doc.add_class(label, "tn-mint-endpoint");
		}
		doc.add_class(row, "tn-resource-row");
		doc.add_class(ctl, "tn-resource-actions");
		let entries = self.entries.clone();
		let open =
			icon(doc, ctl, "tn-mint-open", Icon::Play, &tr!("mint_settings.open"), move |doc| {
				let entry = entries[index].clone();
				defer(doc, move |app| {
					let target = mint_blocks::Target::capture(app);
					super::close(app);
					mint_blocks::open(app, entry, target);
				});
			});
		let destination = format!("{} · {summary}", item.name);
		doc.set_attr(open, "title", format!("{}\n{destination}", tr!("mint_settings.open")));
		doc.set_attr(open, "aria-label", format!("{} {destination}", tr!("mint_settings.open")));
		let more = tr!("mint_tree.more");
		let anchor = doc.mount_component::<stencil_kit::IconButton>(
			ctl,
			stencil_kit::IconButton::default()
				.icon(Icon::More)
				.title(format!("{more}\n{destination}"))
				.label(format!("{more} · {destination}")),
		);
		doc.add_class(anchor, "tn-mint-more");
		doc.set_attr(anchor, "aria-haspopup", "menu");
		let tree = self.clone();
		doc.on_event(anchor, EventKind::Click, move |doc, ev| {
			ev.stop();
			tree.entry_menu(doc, anchor, index);
		});

		let kind = part(doc, row, "tn-mint-kind");
		let tag = part(doc, kind, "tn-mint-protocol");
		match item.kind {
			Kind::Ssh => {},
			Kind::Sftp | Kind::Tcp | Kind::Rdp => doc.add_class(tag, "network"),
			Kind::Serial => doc.add_class(tag, "serial"),
			Kind::Web | Kind::Sqlite => doc.add_class(tag, "resource"),
			Kind::Shell | Kind::Wsl | Kind::Cli => doc.add_class(tag, "resource"),
		}
		if item.kind == Kind::Serial {
			doc.append_text(tag, &tr!("mint_settings.serial"));
		} else {
			doc.append_text(tag, protocol);
		}
	}

	// Instantiate the menu and its callbacks only on demand. Hovering the
	// row changes paint only, without remounting controls or reading storage.
	fn entry_menu(&self, doc: &mut Document, anchor: NodeId, index: usize) {
		let prefs = self.prefs;
		let mut menu = Menu::default()
			.label(self.entries[index].name.clone())
			.class("tn-mint-entry-menu");
		for (label, glyph, copy) in [
			(tr!("mint_settings.edit"), Icon::Pen, false),
			(tr!("mint_settings.copy"), Icon::Copy, true),
		] {
			let entries = self.entries.clone();
			menu = menu.item(
				MenuItem::new(label.into_owned())
					.lead(glyph)
					.on_click(move |doc| {
						show(doc, prefs, Draft::existing(entries[index].clone(), copy, &entries));
					}),
			);
		}
		let skip = self.entries[index].can_skip_login();
		if skip {
			let entry = self.entries[index].clone();
			menu = menu.item(
				MenuItem::new(tr!("mint_tree.skip_login").into_owned())
					.lead(Icon::Terminal)
					.on_click(move |doc| {
						let entry = entry.clone();
						defer(doc, move |app| {
							let target = mint_blocks::Target::capture(app);
							super::close(app);
							mint_blocks::open_without_login(app, entry, target);
						});
					}),
			);
		}
		let entries = self.entries.clone();
		let handle = menu
			.item(
				MenuItem::new(tr!("mint_settings.remove").into_owned())
					.lead(Icon::Trash)
					.danger()
					.on_click(move |doc| {
						show(doc, prefs, Screen::remove(entries[index].clone(), String::new()));
					}),
			)
			.open_below(doc, anchor);
		if let Ok(items) = doc.query_all_in(handle.root, ".mi") {
			let classes = ["tn-mint-edit", "tn-mint-copy"]
				.into_iter()
				.chain(skip.then_some("tn-mint-skip-login"))
				.chain(["tn-mint-delete"]);
			for (node, class) in items.into_iter().zip(classes) {
				doc.add_class(node, class);
			}
		}
	}
}

/// Give the host the first visible characters even when an account or note
/// is very long. Search and connection commands still use the original data.
fn target_first(item: &Connection, address: &str) -> String {
	if matches!(item.kind, Kind::Ssh | Kind::Sftp)
		&& let Some(host) = address
			.strip_prefix(item.user.as_str())
			.and_then(|rest| rest.strip_prefix('@'))
	{
		format!("{host} · {}", item.user)
	} else {
		address.to_owned()
	}
}

fn glyph(kind: Kind) -> Icon {
	match kind {
		Kind::Ssh => Icon::Terminal,
		Kind::Sftp => Icon::FolderGo,
		Kind::Serial => Icon::Plug,
		Kind::Tcp => Icon::Server,
		Kind::Rdp => Icon::Monitor,
		Kind::Web => Icon::Globe,
		Kind::Sqlite => Icon::Database,
		Kind::Shell | Kind::Wsl | Kind::Cli => Icon::Terminal,
	}
}

pub(super) fn leading_icon(doc: &mut Document, parent: NodeId, glyph: Icon) {
	let first = doc.children(parent).first().copied();
	let svg = stencil_kit::decorative_icon(doc, glyph, parent);
	doc.add_class(svg, "tn-mint-glyph");
	if first.is_some() {
		doc.insert_before(parent, svg, first);
	}
}

// Filtering must never make an occupied folder appear deletable.
fn empty_groups(entries: &[Connection], explicit: &[String]) -> BTreeSet<String> {
	let mut empty = explicit.iter().cloned().collect::<BTreeSet<_>>();
	for entry in entries {
		empty.remove(&entry.group);
	}
	for path in explicit.iter().chain(entries.iter().map(|e| &e.group)) {
		for (i, _) in path.match_indices('/') {
			empty.remove(&path[..i]);
		}
	}
	empty
}

#[test]
fn explicit_folders_filter_without_hiding_occupancy() {
	let paths = ["Lab", "Lab/Spare", "Rack", "Rack2", "Site"].map(String::from);
	let entries = [Connection { group: "Rack".into(), ..Connection::default() }, Connection {
		group: "Site/West".into(),
		..Connection::default()
	}];
	let mut found = Group::filtered(&entries, "spare LAB");
	found.include_paths(&paths, "spare LAB");
	assert_eq!(found.children.len(), 1);
	assert_eq!(found.children["Lab"].children["Spare"].count, 0);
	assert_eq!(empty_groups(&entries, &paths), BTreeSet::from(["Lab/Spare".into(), "Rack2".into()]));
}

fn list(doc: &mut Document, prefs: Prefs, browser: &Browser) {
	let (mut entries, explicit) = match mint_store::library() {
		Ok(entries) => entries,
		Err(message) => {
			let sec = section(doc, prefs, &tr!("mint_settings.error"));
			let ctl = actions(doc, prefs, sec, &message, "");
			button(doc, ctl, "tn-mint-reload", &tr!("mint_settings.reload"), move |doc| {
				show(doc, prefs, Screen::List)
			});
			return;
		},
	};
	let sec = section(doc, prefs, &tr!("mint_settings.saved"));
	doc.add_class(sec, "tn-resource-list");
	doc.add_class(sec, "pf-flat");
	doc.add_class(doc.parent(sec).unwrap(), "tn-resource-section");
	entries.sort_by_cached_key(|c| (!c.favorite, stencil_i18n::search_key(&c.name)));
	let tree = Tree {
		empty: Rc::new(empty_groups(&entries, &explicit)),
		entries: Rc::new(entries),
		explicit: Rc::new(explicit),
		prefs,
		rows: sec,
	};
	let ctl = actions(doc, prefs, sec, "", "");
	doc.add_class(doc.parent(ctl).unwrap(), "tn-mint-toolbar");
	let hint = tr!("mint_settings.filter");
	let search = doc.create(Tag::Div);
	doc.add_class(search, "tn-mint-search");
	doc.append(ctl, search);
	leading_icon(doc, search, Icon::Search);
	let input = text_input(doc, search, "tn-mint-filter", &hint, &browser.query);
	doc.set_attr(input, "placeholder", hint.into_owned());
	button(doc, ctl, "tn-mint-import", &tr!("mint_import.open"), move |doc| {
		import::open(doc, prefs)
	});
	let add = doc.create(Tag::Button);
	for class in ["btn", "sm", "tn-mint-add"] {
		doc.add_class(add, class);
	}
	doc.set_attr(add, "aria-haspopup", "menu");
	doc.append_text(add, &tr!("mint_tree.new"));
	leading_icon(doc, add, Icon::Plus);
	stencil_kit::decorative_icon(doc, Icon::Chev, add);
	doc.append(ctl, add);
	let menu = tree.clone();
	doc.on_event(add, EventKind::Click, move |doc, _| menu.menu(doc, add));
	icon(doc, ctl, "tn-mint-reload", Icon::Refresh, &tr!("mint_settings.reload"), move |doc| {
		show(doc, prefs, Screen::List)
	});
	tree.draw(doc, browser);
	doc.on_event(input, EventKind::Input, move |doc, _| {
		let browser = with_model(doc, prefs, |m| {
			doc.input_value(input).clone_into(&mut m.mint.browser.query);
			m.mint.browser.search_folded.clear();
			m.mint.browser.clone()
		});
		tree.draw(doc, &browser);
	});
}

// Use suggestions for common values, while keeping the text field editable.
// Enumerating ports is a user action. It does not open or probe a device.
#[derive(Clone, Copy)]
enum Suggestions {
	Group,
	Serial,
	Baud,
	Frame,
}

impl Suggestions {
	fn options(self) -> Result<Vec<String>, String> {
		let values = match self {
			Self::Group => {
				let mut groups = BTreeSet::new();
				let (entries, mut paths) = mint_store::library()?;
				paths.extend(entries.into_iter().map(|entry| entry.group));
				for group in paths {
					let mut path = group.as_str();
					while !path.is_empty() && groups.insert(path.to_owned()) {
						let Some((parent, _)) = path.rsplit_once('/') else {
							break;
						};
						path = parent;
					}
				}
				return Ok(groups.into_iter().collect());
			},
			Self::Serial => return serial_ports(),
			Self::Baud => &[
				"9600", "19200", "38400", "57600", "115200", "230400", "460800", "921600", "1500000",
				"3000000",
			][..],
			Self::Frame => &["8N1", "8E1", "8O1", "8N2", "7E1", "7O1", "7E2"][..],
		};
		Ok(values.iter().map(|s| (*s).to_owned()).collect())
	}

	fn empty(self) -> String {
		if matches!(self, Self::Group) {
			tr!("mint_settings.no_groups").into_owned()
		} else {
			tr!("mint_settings.no_ports").into_owned()
		}
	}
}

fn serial_ports() -> Result<Vec<String>, String> {
	use windows_sys::Win32::{
		Devices::Communication::GetCommPorts,
		Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
	};
	let mut ports = vec![0_u32; 32];
	loop {
		let mut count = 0;
		// SAFETY: ports is a live writable buffer of the indicated number of
		// u32 entries. count is a separate writable output for this call.
		let result = unsafe { GetCommPorts(ports.as_mut_ptr(), ports.len() as u32, &mut count) };
		match result {
			ERROR_FILE_NOT_FOUND => return Ok(Vec::new()),
			ERROR_MORE_DATA if count as usize > ports.len() && count <= 10_000 => {
				ports.resize(count as usize, 0);
			},
			ERROR_SUCCESS => {
				ports.truncate(count as usize);
				ports.sort_unstable();
				ports.dedup();
				return Ok(ports
					.into_iter()
					.filter(|n| (1..=9999).contains(n))
					.map(|n| format!("COM{n}"))
					.collect());
			},
			code => return Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
		}
	}
}

fn suggestions(
	doc: &mut Document,
	prefs: Prefs,
	input: NodeId,
	which: Suggestions,
	label: &str,
	value: fn(&mut Target) -> &mut String,
) {
	let slot = doc.parent(input).unwrap();
	let label = label.to_owned();
	let title = tr!("mint_settings.choose", field = label.as_str());
	let button = doc.mount_component::<stencil_kit::IconButton>(
		slot,
		stencil_kit::IconButton::default()
			.icon(Icon::Chev)
			.title(title.clone())
			.label(title),
	);
	doc.add_class(button, "tn-mint-suggest");
	doc.set_attr(button, "aria-haspopup", "menu");
	doc.on_event(button, EventKind::Click, move |doc, _| {
		let mut menu = Menu::default()
			.label(label.clone())
			.class("tn-mint-options");
		match which.options() {
			Ok(rows) if !rows.is_empty() => {
				for row in rows {
					let selected = doc.input_value(input) == row;
					menu = menu.item(MenuItem::new(row.clone()).checked(selected).on_click(
						move |doc| {
							if !doc.contains(input) {
								return;
							}
							with_model(doc, prefs, |m| {
								if let Screen::Edit(draft) = &mut m.mint.screen {
									value(&mut draft.current).clone_from(&row);
								}
							});
							doc.set_input_value(input, &row);
							doc.focus(input);
						},
					));
				}
			},
			result => {
				let message = result.err().unwrap_or_else(|| which.empty());
				menu = menu.item(MenuItem::new(message).disabled(true));
			},
		}
		menu.open_below(doc, button);
	});
}

struct Form<'a> {
	doc:    &'a mut Document,
	prefs:  Prefs,
	target: &'a mut Target,
	sec:    NodeId,
}

pub(super) fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let node = doc.create(Tag::Div);
	doc.add_class(node, class);
	doc.append(parent, node);
	node
}

pub(super) fn caption(doc: &mut Document, parent: NodeId, class: &str, text: &str) {
	if !text.is_empty() {
		let label = part(doc, parent, class);
		doc.append_text(label, text);
	}
}

impl Form<'_> {
	fn pair(&mut self, draw: impl FnOnce(&mut Self)) {
		let parent = self.sec;
		self.sec = part(self.doc, parent, "tn-mint-pair");
		draw(self);
		self.sec = parent;
	}

	fn slot(&mut self, label: &str, hint: &str) -> NodeId {
		let item = part(self.doc, self.sec, "tn-mint-item");
		caption(self.doc, item, "tn-mint-label", label);
		let ctl = part(self.doc, item, "tn-mint-field");
		caption(self.doc, item, "tn-mint-help", hint);
		ctl
	}

	fn field(
		&mut self,
		class: &str,
		label: &str,
		hint: &str,
		value: fn(&mut Target) -> &mut String,
	) -> NodeId {
		let ctl = if class == "tn-mint-identity" && self.target.value.kind == Kind::Ssh {
			password::identity(self.doc, self.prefs, self.sec, label, self.target.value.prompt)
		} else {
			self.slot(label, hint)
		};
		if matches!(class, "tn-mint-port" | "tn-mint-baud" | "tn-mint-proxy-port") {
			let item = self.doc.parent(ctl).unwrap();
			self.doc.add_class(item, "tn-mint-number");
		}
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let input = text_input(doc, ctl, class, label, value(self.target));
		let suggest = match class {
			"tn-mint-group" => {
				doc.set_attr(input, "placeholder", tr!("mint_settings.group_hint").into_owned());
				Some(Suggestions::Group)
			},
			"tn-mint-host" if self.target.value.kind == Kind::Serial => {
				doc.set_attr(input, "placeholder", "COM3");
				Some(Suggestions::Serial)
			},
			"tn-mint-host" if self.target.value.kind == Kind::Web => {
				doc.set_attr(input, "placeholder", "https://example.org");
				None
			},
			"tn-mint-fingerprint" => {
				let hint = tr!("mint_settings.verify");
				doc.set_attr(input, "placeholder", hint.to_string());
				doc.set_attr(input, "aria-description", hint.into_owned());
				None
			},
			"tn-mint-baud" => Some(Suggestions::Baud),
			"tn-mint-frame" => {
				doc.set_attr(input, "placeholder", "8N1");
				Some(Suggestions::Frame)
			},
			_ => None,
		};
		if let Some(which) = suggest {
			suggestions(doc, prefs, input, which, label, value);
		}
		let identity = self.target.value.kind == Kind::Ssh
			&& matches!(
				class,
				"tn-mint-host"
					| "tn-mint-port"
					| "tn-mint-user"
					| "tn-mint-identity"
					| "tn-mint-fingerprint"
			);
		doc.on_event(input, EventKind::Input, move |doc, _| {
			with_model(doc, prefs, |model| {
				if let Screen::Edit(draft) = &mut model.mint.screen {
					doc.input_value(input).clone_into(value(&mut draft.current));
				}
			});
			if identity {
				password::identity_changed(doc, prefs);
			}
		});
		ctl
	}

	fn file(&mut self, class: &str, label: &str, hint: &str, value: fn(&mut Target) -> &mut String) {
		let ctl = self.field(class, label, hint, value);
		let title = label.to_owned();
		let prefs = self.prefs;
		let directory = class == "tn-mint-cwd";
		button(self.doc, ctl, "tn-mint-browse", &tr!("mint_settings.browse"), move |doc| {
			choose_file(doc, prefs, ctl, title.clone(), value, directory)
		});
	}

	fn choices(&mut self, label: &str) -> NodeId {
		let ctl = self.slot(label, "");
		self.doc.add_class(ctl, "tn-mint-choices");
		self.doc.set_attr(ctl, "role", "group");
		self.doc.set_attr(ctl, "aria-label", label.to_owned());
		ctl
	}

	fn choice(
		&mut self,
		ctl: NodeId,
		class: &str,
		label: &str,
		selected: bool,
		change: impl Fn(&mut Draft) + 'static,
	) -> NodeId {
		let prefs = self.prefs;
		let focus = class.to_owned();
		let node = button(self.doc, ctl, class, label, move |doc| {
			if selected {
				return;
			}
			with_model(doc, prefs, |m| {
				if let Screen::Edit(draft) = &mut m.mint.screen {
					change(draft);
				}
			});
			rebuild(doc, prefs, &focus);
		});
		self
			.doc
			.set_attr(node, "aria-pressed", selected.to_string());
		self.doc.toggle_class(node, "quiet", !selected);
		node
	}

	fn navigation(&mut self) {
		let ctl = part(self.doc, self.sec, "tn-mint-tabs");
		self.doc.add_class(ctl, "tn-mint-choices");
		self.doc.set_attr(ctl, "role", "group");
		self
			.doc
			.set_attr(ctl, "aria-label", tr!("mint_settings.tabs").into_owned());
		let tab = self.target.network.tab;
		for (section, class, label) in [
			(Tab::Basic, "tn-mint-tab-basic", tr!("mint_settings.basic")),
			(Tab::Route, "tn-mint-tab-route", tr!("mint_settings.route")),
			(Tab::Advanced, "tn-mint-tab-advanced", tr!("mint_settings.timing")),
			(Tab::Forward, "tn-mint-tab-forward", tr!("mint_settings.forwards")),
			(Tab::Login, "tn-mint-tab-login", tr!("mint_settings.login")),
		] {
			if self.target.value.kind == Kind::Sftp && !matches!(section, Tab::Basic | Tab::Route) {
				continue;
			}
			self.choice(ctl, class, &label, tab == section, move |d| d.current.network.tab = section);
		}
	}

	fn routing(&mut self) {
		let ctl = self.choices(&tr!("mint_settings.via"));
		let direct = tr!("mint_settings.direct");
		let jump = tr!("mint_settings.jump");
		for (class, label, route) in [
			("tn-mint-route-direct", direct.as_ref(), ""),
			("tn-mint-route-jump", jump.as_ref(), "jump"),
			("tn-mint-route-socks5", "SOCKS5", "socks5"),
			("tn-mint-route-http", "HTTP CONNECT", "http"),
		] {
			self.choice(ctl, class, label, self.target.value.route == route, move |d| {
				route.clone_into(&mut d.current.value.route);
			});
		}
		match self.target.value.route.as_str() {
			"jump" => self.jump_menu(),
			"socks5" | "http" => {
				self.pair(|form| {
					form.field("tn-mint-proxy-host", &tr!("mint_settings.proxy_host"), "", |d| {
						&mut d.network.proxy_mut(&d.value.route).unwrap().host
					});
					form.field("tn-mint-proxy-port", &tr!("mint_settings.port"), "", |d| {
						&mut d.network.proxy_mut(&d.value.route).unwrap().port
					});
				});
				self.field("tn-mint-proxy-user", &tr!("mint_settings.proxy_user"), "", |d| {
					&mut d.network.proxy_mut(&d.value.route).unwrap().user
				});
				caption(self.doc, self.sec, "tn-mint-help", &tr!("mint_settings.proxy_hint"));
			},
			_ => {},
		}
	}

	fn jump_menu(&mut self) {
		let prefs = self.prefs;
		let ctl = self.slot(&tr!("mint_settings.jump"), &tr!("mint_settings.jump_hint"));
		let label = if self.target.value.jump.is_empty() {
			tr!("mint_settings.choose_jump").into_owned()
		} else if let Some(hop) = self.target.network.jumps.first() {
			jump_name(hop)
		} else {
			tr!("mint_settings.jump_missing").into_owned()
		};
		let selected = self.target.value.jump.clone();
		let editing = self.target.value.id.clone();
		let doc = &mut *self.doc;
		let anchor = doc.create(Tag::Button);
		doc.add_class(anchor, "btn");
		doc.add_class(anchor, "tn-mint-jump");
		doc.set_attr(anchor, "aria-haspopup", "menu");
		caption(doc, anchor, "tn-mint-jump-label", &label);
		stencil_kit::decorative_icon(doc, Icon::Chev, anchor);
		doc.append(ctl, anchor);
		if !self.target.network.jumps.is_empty() {
			for (i, hop) in self.target.network.jumps.iter().rev().enumerate() {
				let auth = if hop.password {
					tr!("mint_settings.password")
				} else {
					tr!("mint_settings.key")
				};
				caption(
					doc,
					self.sec,
					"tn-mint-hop",
					&format!("{} · {} · {} · {auth}", i + 1, hop.name, hop.summary()),
				);
				caption(doc, self.sec, "tn-mint-hop-pin", &hop.fingerprint);
			}
			if !self.target.value.host.is_empty() {
				let mut dest = self.target.value.clone();
				if let Some(port) = port(&self.target.port) {
					dest.port = port;
					caption(doc, self.sec, "tn-mint-hop", &format!("→ {}", dest.summary()));
				}
			}
		}
		doc.on_event(anchor, EventKind::Click, move |doc, _| {
			let mut menu = Menu::default()
				.label(tr!("mint_settings.jump").into_owned())
				.class("tn-mint-options");
			match mint_store::load() {
				Ok(entries) => {
					let index = mint_store::Jumps::new(&entries);
					let mut entries = entries
						.iter()
						.filter(|entry| can_jump(entry, &editing))
						.filter_map(|entry| {
							index
								.path(&editing, &entry.id)
								.ok()
								.map(|hops| (entry, hops))
						})
						.collect::<Vec<_>>();
					entries.sort_by_cached_key(|(e, _)| jump_name(e));
					if entries.is_empty() {
						menu = menu
							.item(MenuItem::new(tr!("mint_settings.no_jump").into_owned()).disabled(true));
					}
					for (entry, hops) in entries {
						let detail = hops
							.iter()
							.rev()
							.map(|e| e.summary())
							.collect::<Vec<_>>()
							.join(" → ");
						let item = MenuItem::new(jump_name(entry))
							.detail(detail)
							.checked(entry.id == selected);
						let id = entry.id.clone();
						let hops = hops.into_iter().cloned().collect::<Vec<_>>();
						menu = menu.item(item.on_click(move |doc| {
							if !doc.contains(anchor) {
								return;
							}
							with_model(doc, prefs, |m| {
								if let Screen::Edit(draft) = &mut m.mint.screen {
									draft.current.value.jump.clone_from(&id);
									draft.current.network.jumps.clone_from(&hops);
								}
							});
							rebuild(doc, prefs, "tn-mint-jump");
						}));
					}
				},
				Err(error) => menu = menu.item(MenuItem::new(error).disabled(true)),
			}
			menu.open_below(doc, anchor);
		});
	}

	fn indexed_field(
		&mut self,
		index: usize,
		class: &str,
		label: &str,
		value: fn(&mut Target, usize) -> &mut String,
	) {
		let ctl = self.slot(label, "");
		let prefs = self.prefs;
		let doc = &mut *self.doc;
		let input = text_input(doc, ctl, class, label, value(self.target, index));
		if class == "tn-mint-login-expect" {
			doc.set_attr(input, "placeholder", tr!("mint_settings.immediate").into_owned());
		}
		doc.add_class(input, &format!("{class}-{index}"));
		if matches!(class, "tn-mint-forward-listen" | "tn-mint-forward-port") {
			doc.add_class(doc.parent(ctl).unwrap(), "tn-mint-tunnel-port");
		}
		doc.on_event(input, EventKind::Input, move |doc, _| {
			with_model(doc, prefs, |m| {
				if let Screen::Edit(draft) = &mut m.mint.screen {
					doc.input_value(input)
						.clone_into(value(&mut draft.current, index));
				}
			});
		});
	}

	fn rules(&mut self, forwarding: bool) {
		let (prefix, first, title, add, hint, count) = if forwarding {
			(
				"tn-mint-forward",
				"listen",
				tr!("mint_settings.forward"),
				tr!("mint_settings.add_forward"),
				tr!("mint_settings.forward_hint"),
				self.target.network.forwards.len(),
			)
		} else {
			(
				"tn-mint-login",
				"expect",
				tr!("mint_settings.step"),
				tr!("mint_settings.add_step"),
				tr!("mint_settings.login_hint"),
				self.target.value.login.len(),
			)
		};
		let prefs = self.prefs;
		caption(self.doc, self.sec, "tn-mint-help", &hint);
		for index in 0..count {
			let head = part(self.doc, self.sec, "tn-mint-rule-head");
			caption(self.doc, head, "tn-mint-label", &format!("{title} {}", index + 1));
			if !forwarding {
				self.step_options(head, index, count);
			}
			let remove = icon(
				self.doc,
				head,
				&format!("{prefix}-remove"),
				Icon::Trash,
				&tr!("mint_settings.remove"),
				move |doc| {
					with_model(doc, prefs, |m| {
						if let Screen::Edit(draft) = &mut m.mint.screen {
							if forwarding {
								draft.current.network.forwards.remove(index);
							} else {
								draft.current.value.login.remove(index);
							}
						}
					});
					let focus = if count == 1 {
						format!("{prefix}-add")
					} else {
						format!("{prefix}-{first}-{}", index.min(count - 2))
					};
					rebuild(doc, prefs, &focus);
				},
			);
			self
				.doc
				.add_class(remove, &format!("{prefix}-remove-{index}"));
			if forwarding {
				self.forward(index);
			} else {
				self.pair(|form| {
					form.indexed_field(
						index,
						"tn-mint-login-expect",
						&tr!("mint_settings.expect"),
						|d, i| &mut d.value.login[i].expect,
					);
					form.indexed_field(
						index,
						"tn-mint-login-send",
						&tr!("mint_settings.send"),
						|d, i| &mut d.value.login[i].send,
					);
				});
			}
		}
		let tail = part(self.doc, self.sec, "tn-mint-rule-actions");
		let node = button(self.doc, tail, &format!("{prefix}-add"), &add, move |doc| {
			if count >= MAX_ROWS {
				return;
			}
			with_model(doc, prefs, |m| {
				if let Screen::Edit(draft) = &mut m.mint.screen {
					if forwarding {
						draft.current.network.forwards.push(Tunnel::blank());
					} else {
						draft.current.value.login.push(LoginStep::default());
					}
				}
			});
			rebuild(doc, prefs, &format!("{prefix}-{first}-{count}"));
		});
		if count >= MAX_ROWS {
			self.doc.set_attr(node, "disabled", true);
		}
		if !forwarding {
			let sec = self.sec;
			let add =
				button(self.doc, tail, "tn-mint-login-library", &tr!("mint_login.open"), move |doc| {
					login::open(doc, prefs, sec)
				});
			if count >= MAX_ROWS {
				self.doc.set_attr(add, "disabled", true);
			}
		}
		caption(self.doc, tail, "tn-mint-help", &format!("{count} / {MAX_ROWS}"));
	}

	fn forward(&mut self, index: usize) {
		let ctl = self.choices(&tr!("mint_settings.listen_on"));
		for (class, name, direction) in [
			("tn-mint-forward-local", tr!("mint_settings.local"), "local"),
			("tn-mint-forward-remote", tr!("mint_settings.remote"), "remote"),
			("tn-mint-forward-dynamic", tr!("mint_settings.dynamic"), "dynamic"),
		] {
			let selected = self.target.network.forwards[index].direction == direction;
			let node = self.choice(ctl, &format!("{class}-{index}"), &name, selected, move |d| {
				direction.clone_into(&mut d.current.network.forwards[index].direction);
			});
			self.doc.add_class(node, class);
		}
		if self.target.network.forwards[index].direction == "remote" {
			caption(self.doc, self.sec, "tn-mint-help", &tr!("mint_settings.remote_hint"));
		}
		let dynamic = self.target.network.forwards[index].direction == "dynamic";
		self.pair(|form| {
			form.indexed_field(
				index,
				"tn-mint-forward-listen",
				&tr!("mint_settings.listen"),
				|d, i| &mut d.network.forwards[i].listen,
			);
			if dynamic {
				return;
			}
			form.indexed_field(
				index,
				"tn-mint-forward-host",
				&tr!("mint_settings.destination_host"),
				|d, i| &mut d.network.forwards[i].host,
			);
			form.indexed_field(
				index,
				"tn-mint-forward-port",
				&tr!("mint_settings.destination_port"),
				|d, i| &mut d.network.forwards[i].port,
			);
		});
		if dynamic {
			caption(self.doc, self.sec, "tn-mint-help", &tr!("mint_settings.dynamic_hint"));
		}
	}

	fn protocol(&mut self) {
		let prefs = self.prefs;
		let selected = self.target.value.kind;
		let doc = &mut *self.doc;
		let anchor = doc.create(Tag::Button);
		doc.add_class(anchor, "btn");
		doc.add_class(anchor, "tn-mint-protocol-select");
		doc.set_attr(anchor, "aria-haspopup", "menu");
		let items = [
			(Kind::Ssh, "SSH".to_owned(), Icon::Terminal),
			(Kind::Sftp, "SFTP".to_owned(), Icon::FolderGo),
			(Kind::Serial, tr!("mint_settings.serial").into_owned(), Icon::Plug),
			(Kind::Tcp, "TCP".to_owned(), Icon::Server),
			(Kind::Rdp, "RDP".to_owned(), Icon::Monitor),
			(Kind::Web, "Web".to_owned(), Icon::Globe),
			(Kind::Sqlite, "SQLite".to_owned(), Icon::Database),
			(Kind::Shell, tr!("mint_local.shell").into_owned(), Icon::Terminal),
			(Kind::Wsl, "WSL".to_owned(), Icon::Terminal),
			(Kind::Cli, tr!("mint_local.cli").into_owned(), Icon::Terminal),
		];
		for (kind, label, icon) in &items {
			if *kind == selected {
				stencil_kit::decorative_icon(doc, *icon, anchor);
				caption(doc, anchor, "tn-mint-protocol-select-title", label);
				doc.set_attr(
					anchor,
					"aria-label",
					format!("{} · {label}", tr!("mint_settings.protocol")),
				);
			}
		}
		stencil_kit::decorative_icon(doc, Icon::Chev, anchor);
		doc.append(self.sec, anchor);
		doc.on_event(anchor, EventKind::Click, move |doc, _| {
			let mut menu = Menu::default()
				.label(tr!("mint_settings.protocol").into_owned())
				.class("tn-mint-type-menu");
			for (kind, label, icon) in &items {
				let kind = *kind;
				menu = menu.item(
					MenuItem::new(label.clone())
						.lead(*icon)
						.checked(kind == selected)
						.on_click(move |doc| {
							if kind == selected || !doc.contains(anchor) {
								return;
							}
							with_model(doc, prefs, |m| {
								if let Screen::Edit(draft) = &mut m.mint.screen {
									draft.switch(kind);
								}
							});
							rebuild(doc, prefs, "tn-mint-protocol-select");
						}),
				);
			}
			menu.open_below(doc, anchor);
		});
	}

	fn serial_options(&mut self) {
		self.field(
			"tn-mint-frame",
			&tr!("mint_settings.frame"),
			&tr!("mint_settings.frame_hint"),
			|d| &mut d.value.frame,
		);
		if self.target.value.receive_ms != 0 {
			return;
		}
		let ctl = self.choices(&tr!("mint_settings.flow"));
		let off = tr!("mint_settings.flow_off");
		for (class, label, value) in [
			("tn-mint-flow-off", off.as_ref(), ""),
			("tn-mint-flow-rtscts", "RTS/CTS", "rtscts"),
			("tn-mint-flow-xonxoff", "XON/XOFF", "xonxoff"),
		] {
			self.choice(ctl, class, label, self.target.value.flow == value, move |d| {
				value.clone_into(&mut d.current.value.flow);
			});
		}
	}

	fn device_mode(&mut self) {
		let passive = self.target.value.receive_ms != 0;
		let ctl = self.choices(&tr!("mint_settings.terminal_input"));
		self.choice(
			ctl,
			"tn-mint-mode-interactive",
			&tr!("mint_settings.live_terminal"),
			!passive,
			|d| {
				d.current.value.receive_ms = 0;
			},
		);
		self.choice(ctl, "tn-mint-mode-receive", &tr!("mint_settings.receive_only"), passive, |d| {
			d.current.value.receive_ms = 3000;
		});
	}

	fn terminal_input(&mut self) {
		if self.target.value.receive_ms != 0 {
			self.field(
				"tn-mint-receive-ms",
				&tr!("mint_settings.receive_ms"),
				&tr!("mint_settings.receive_hint"),
				|d| &mut d.receive,
			);
			return;
		}
		self.pair(|form| form.keys());
		self.toggle(
			"tn-mint-echo",
			&tr!("mint_settings.echo"),
			&tr!("mint_settings.echo_hint"),
			|d| &mut d.echo,
		);
		caption(self.doc, self.sec, "tn-mint-help", &tr!("mint_settings.terminal_hint"));
	}

	fn keys(&mut self) {
		let ctl = self.choices(&tr!("mint_settings.enter"));
		for (class, label, value) in [
			("tn-mint-enter-cr", "CR", "cr"),
			("tn-mint-enter-lf", "LF", "lf"),
			("tn-mint-enter-crlf", "CRLF", "crlf"),
		] {
			self.choice(ctl, class, label, self.target.enter() == value, move |d| {
				value.clone_into(&mut d.current.value.enter);
			});
		}
		let ctl = self.choices(&tr!("mint_settings.backspace"));
		for (class, label, value) in [
			("tn-mint-backspace-bs", "BS (0x08)", "bs"),
			("tn-mint-backspace-del", "DEL (0x7F)", "del"),
		] {
			self.choice(ctl, class, label, self.target.backspace() == value, move |d| {
				value.clone_into(&mut d.current.value.backspace);
			});
		}
	}

	fn step_options(&mut self, head: NodeId, index: usize, count: usize) {
		let prefs = self.prefs;
		let doc = &mut *self.doc;
		doc.add_class(head, "tn-mint-step");
		let step = &self.target.value.login[index];
		let settings = part(doc, head, "tn-mint-step-settings");
		for (class, label, active, is_regex) in [
			("regex", tr!("mint_settings.regex"), step.regex, true),
			("optional", tr!("mint_settings.optional"), step.optional, false),
		] {
			let class = format!("tn-mint-login-{class}-{index}");
			let focus = class.clone();
			let toggle = button(doc, settings, &class, &label, move |doc| {
				with_model(doc, prefs, |m| {
					if let Screen::Edit(draft) = &mut m.mint.screen
						&& let Some(step) = draft.current.value.login.get_mut(index)
					{
						let flag = if is_regex {
							&mut step.regex
						} else {
							&mut step.optional
						};
						*flag = !*flag;
					}
				});
				rebuild(doc, prefs, &focus);
			});
			doc.add_class(toggle, "quiet");
			doc.set_attr(toggle, "aria-pressed", active.to_string());
		}
		let timeout = match step.timeout {
			0 => 15,
			other => other,
		};
		let seconds = tr!("mint_settings.seconds_unit").into_owned();
		let class = format!("tn-mint-login-timeout-{index}");
		let anchor = doc.create(Tag::Button);
		for style in ["btn", "sm", "quiet", &class] {
			doc.add_class(anchor, style);
		}
		doc.set_attr(anchor, "aria-haspopup", "menu");
		doc.set_attr(
			anchor,
			"aria-label",
			format!("{} · {timeout} {seconds}", tr!("mint_settings.wait_timeout")),
		);
		doc.append_text(anchor, &format!("{timeout} {seconds}"));
		stencil_kit::decorative_icon(doc, Icon::Chev, anchor);
		doc.append(settings, anchor);
		doc.on_event(anchor, EventKind::Click, move |doc, _| {
			let mut menu = Menu::default()
				.class("tn-mint-options")
				.label(tr!("mint_settings.wait_timeout").into_owned());
			for limit in [3, 5, 10, 15, 30, 60, 120] {
				let focus = class.clone();
				menu = menu.item(
					MenuItem::new(format!("{limit} {seconds}"))
						.checked(limit == timeout)
						.on_click(move |doc| {
							if !doc.contains(anchor) {
								return;
							}
							with_model(doc, prefs, |m| {
								if let Screen::Edit(draft) = &mut m.mint.screen
									&& let Some(step) = draft.current.value.login.get_mut(index)
								{
									step.timeout = limit;
								}
							});
							rebuild(doc, prefs, &focus);
						}),
				);
			}
			menu.open_below(doc, anchor);
		});
		if count < 2 {
			return;
		}
		for (name, label, glyph, other) in [
			("up", tr!("mint_settings.move_up"), Icon::ArrowUp, index.checked_sub(1)),
			(
				"down",
				tr!("mint_settings.move_down"),
				Icon::ArrowDown,
				(index + 1 < count).then_some(index + 1),
			),
		] {
			let node =
				icon(doc, head, &format!("tn-mint-login-{name}-{index}"), glyph, &label, move |doc| {
					let Some(other) = other else {
						return;
					};
					with_model(doc, prefs, |m| {
						if let Screen::Edit(draft) = &mut m.mint.screen {
							let steps = &mut draft.current.value.login;
							if other < steps.len() && index < steps.len() {
								steps.swap(index, other);
							}
						}
					});
					rebuild(doc, prefs, &format!("tn-mint-login-expect-{other}"));
				});
			if other.is_none() {
				doc.set_attr(node, "disabled", true);
			}
		}
	}

	fn authentication(&mut self) {
		let ssh = self.target.value.kind == Kind::Ssh;
		if ssh {
			let ctl = self.choices(&tr!("mint_settings.method"));
			self.doc.add_class(ctl, "tn-mint-auth");
			let password = self.target.value.password;
			let interactive = self.target.value.interactive;
			for (class, label, use_password, ask) in [
				("tn-mint-password", tr!("mint_settings.password"), true, false),
				("tn-mint-interactive", tr!("mint_settings.interactive"), true, true),
				("tn-mint-key", tr!("mint_settings.key"), false, false),
			] {
				let option = self.choice(
					ctl,
					class,
					&label,
					password == use_password && interactive == ask,
					move |d| {
						let remember = d.previous.as_ref().is_some_and(|old| {
							old.remember && old.password == use_password && old.interactive == ask
						});
						d.current.value.password = use_password;
						d.current.value.interactive = ask;
						d.current.value.remember = remember;
					},
				);
				let icon = if ask {
					Icon::Keyboard
				} else if use_password {
					Icon::Lock
				} else {
					Icon::Key
				};
				let first = self.doc.children(option).first().copied();
				let glyph = stencil_kit::decorative_icon(self.doc, icon, option);
				self.doc.insert_before(option, glyph, first);
			}
		}
		if !ssh || !self.target.value.password {
			let hint = if ssh {
				"".into()
			} else {
				tr!("mint_settings.sftp_hint")
			};
			self.file("tn-mint-identity", &tr!("mint_settings.identity"), &hint, |d| {
				&mut d.value.identity
			});
		}
		if self.target.value.can_remember() {
			password::row(self.doc, self.prefs, self.sec, self.target.value.password);
		}
		self.field("tn-mint-fingerprint", &tr!("mint_settings.fingerprint"), "", |d| {
			&mut d.value.fingerprint
		});
	}

	fn advanced(&mut self) {
		self.field(
			"tn-mint-keepalive",
			&tr!("mint_settings.keepalive"),
			&tr!("mint_settings.keepalive_hint"),
			|d| &mut d.keepalive,
		);
		self.field(
			"tn-mint-timeout",
			&tr!("mint_settings.timeout"),
			&tr!("mint_settings.timeout_hint"),
			|d| &mut d.timeout,
		);
	}

	fn toggle(
		&mut self,
		class: &str,
		label: &str,
		hint: &str,
		field: fn(&mut Connection) -> &mut bool,
	) {
		let doc = &mut *self.doc;
		let prefs = self.prefs;
		let ctl = part(doc, self.sec, "tn-mint-toggle");
		let text = part(doc, ctl, "tn-mint-switch-text");
		caption(doc, text, "tn-mint-label", label);
		caption(doc, text, "tn-mint-help", hint);
		let toggle = kit::switch_frame(doc, ctl, *field(&mut self.target.value), label);
		doc.add_class(toggle, class);
		doc.on_event(toggle, EventKind::Click, move |doc, _| {
			let checked = with_model(doc, prefs, |model| {
				let Screen::Edit(draft) = &mut model.mint.screen else {
					return false;
				};
				let checked = field(&mut draft.current.value);
				*checked = !*checked;
				*checked
			});
			doc.toggle_class(toggle, "on", checked);
			doc.set_attr(toggle, "aria-checked", checked.to_string());
		});
	}
}

fn editor(doc: &mut Document, prefs: Prefs, target: &mut Target, body: NodeId, quick: bool) {
	let sec = part(doc, body, "tn-mint-form");
	let meta = part(doc, sec, "tn-mint-meta");
	if quick {
		let note = if target.value.kind == Kind::Web {
			tr!("mint_quick.web")
		} else if !target.value.fingerprint.is_empty() {
			tr!("mint_quick.pin")
		} else {
			tr!("mint_quick.review")
		};
		caption(doc, meta, "tn-mint-quick-review", &note);
	}
	let mut form = Form { doc, prefs, target, sec: meta };
	form.protocol();
	form.field("tn-mint-name", &tr!("mint_settings.name"), "", |d| &mut d.value.name);
	form.field("tn-mint-group", &tr!("mint_settings.group"), "", |d| &mut d.value.group);
	form.field("tn-mint-note", &tr!("mint_settings.note"), "", |d| &mut d.value.note);
	form.toggle("tn-mint-favorite", &tr!("mint_settings.favorite"), "", |d| &mut d.favorite);
	let kind = form.target.value.kind;
	if !form.target.value.can_remember()
		&& with_model(
			form.doc,
			prefs,
			|m| matches!(&m.mint.screen, Screen::Edit(draft) if draft.vault == password::Status::Saved),
		) {
		caption(form.doc, meta, "tn-mint-help", &tr!("mint_settings.forgetting"));
	}
	if kind == Kind::Ssh {
		caption(form.doc, meta, "tn-mint-help", &tr!("mint_settings.session_sftp"));
	}
	let detail = part(form.doc, sec, "tn-mint-detail");
	form.sec = detail;
	if matches!(kind, Kind::Ssh | Kind::Sftp) {
		form.navigation();
	} else if kind.local_terminal() {
		form.terminal_heading();
	} else {
		caption(form.doc, detail, "tn-mint-general", &tr!("mint_settings.basic"));
	}
	form.sec = part(form.doc, detail, "tn-mint-parameters");
	if matches!(kind, Kind::Ssh | Kind::Sftp) {
		match form.target.network.tab {
			Tab::Basic => {},
			Tab::Route => return form.routing(),
			Tab::Advanced => return form.advanced(),
			Tab::Forward => return form.rules(true),
			Tab::Login => return form.rules(false),
		}
	}
	if matches!(kind, Kind::Serial | Kind::Tcp) {
		form.device_mode();
	}
	match kind {
		Kind::Shell | Kind::Wsl | Kind::Cli => form.local_terminal(),
		Kind::Ssh | Kind::Sftp | Kind::Tcp | Kind::Rdp => {
			let host = if kind == Kind::Tcp {
				tr!("mint_settings.ip")
			} else {
				tr!("mint_settings.host")
			};
			form.pair(|form| {
				form.field("tn-mint-host", &host, "", |d| &mut d.value.host);
				form.field("tn-mint-port", &tr!("mint_settings.port"), "", |d| &mut d.port);
			});
			if kind == Kind::Rdp {
				caption(form.doc, form.sec, "tn-mint-help", &tr!("mint_settings.rdp_hint"));
			} else if kind != Kind::Tcp {
				form.field("tn-mint-user", &tr!("mint_settings.user"), "", |d| &mut d.value.user);
				form.authentication();
			}
		},
		Kind::Serial => {
			form.pair(|form| {
				form.field("tn-mint-host", &tr!("mint_settings.device"), "", |d| &mut d.value.host);
				form.field("tn-mint-baud", &tr!("mint_settings.baud"), "", |d| &mut d.baud);
			});
			form.serial_options();
		},
		Kind::Web => {
			form.field("tn-mint-host", "URL", &tr!("mint_settings.url_hint"), |d| &mut d.value.host);
		},
		Kind::Sqlite => {
			form.file(
				"tn-mint-host",
				&tr!("mint_settings.database"),
				&tr!("mint_settings.readonly"),
				|d| &mut d.value.host,
			);
		},
	}
	if matches!(kind, Kind::Serial | Kind::Tcp) {
		form.terminal_input();
	}
}

fn choose_file(
	doc: &mut Document,
	prefs: Prefs,
	ctl: NodeId,
	title: String,
	value: fn(&mut Target) -> &mut String,
	directory: bool,
) {
	defer(doc, move |app| {
		use stencil_window::system::Pick;
		let dialog = OpenDialog {
			title: Some(title),
			pick: if directory {
				Pick::Directories
			} else {
				Pick::Files
			},
			..OpenDialog::default()
		};
		app.system
			.open_dialog_then(dialog, move |app: &mut Tern, result| {
				let DialogResult::Open { files, .. } = result else {
					return;
				};
				let Some(path) = files.first() else { return };
				// A late picker result must not populate a different editor.
				if !app.ui.contains(ctl) || prefs.page::<Page>(&app.ui) != Some(Page::Mint) {
					return;
				}
				let changed = with_model(&app.ui, prefs, |m| {
					if let Screen::Edit(draft) = &mut m.mint.screen {
						let entry = value(&mut draft.current);
						let chosen = path.to_string_lossy();
						if entry.as_str() != chosen.as_ref() {
							*entry = chosen.into_owned();
							return draft.current.value.kind == Kind::Ssh;
						}
					}
					false
				});
				if changed {
					password::identity_changed(&mut app.ui, prefs);
				}
				rebuild(&mut app.ui, prefs, "tn-mint-browse");
				app.render();
			});
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ssh_proxy_changes_keep_the_draft_and_drop_inactive_fields() {
		let mut target = Target::blank(Kind::Sftp);
		target.value.route = "http".into();
		target.network.http.host = "proxy.example".into();
		target.network.http.user = "incorrect:secret".into();
		assert_eq!(target.edited().unwrap_err().focus, "tn-mint-proxy-user");
		target.network.http.user = "service".into();
		let saved = target.edited().unwrap();
		assert_eq!(saved.proxy_port, 8080);
		let mut target = Target::from_entry(saved);
		target.value.route = "socks5".into();
		target.network.socks.host = "socks.example".into();
		let socks = target.edited().unwrap();
		assert_eq!(socks.proxy_host, "socks.example");
		assert!(socks.proxy_user.is_empty());
		assert_eq!(socks.proxy_port, 1080);
		target.network.socks.port = "65536".into();
		assert_eq!(target.edited().unwrap_err().tab, Tab::Route);
		target.value.route = "jump".into();
		target.value.jump = "gateway".into();
		let jump = target.edited().unwrap();
		assert!(jump.proxy_host.is_empty());
		assert_eq!(jump.proxy_port, 0);
		target.value.route.clear();
		assert!(target.edited().unwrap().jump.is_empty());
		target.value.route = "http".into();
		assert_eq!(target.edited().unwrap().proxy_host, "proxy.example");
		assert_eq!(target.edited().unwrap().proxy_user, "service");
	}

	#[test]
	fn ssh_jump_candidates_exclude_self_incomplete_and_unverified_hosts() {
		let mut host = Connection {
			id: "gateway".into(),
			identity: "test-key".into(),
			fingerprint: "SHA256:fixture".into(),
			..Connection::default()
		};
		assert!(can_jump(&host, "target"));
		assert!(!can_jump(&host, "gateway"));
		host.prompt = true;
		assert!(!can_jump(&host, "target"));
		host.prompt = false;
		host.route = "jump".into();
		assert!(!can_jump(&host, "target"));
		host.jump = "outer".into();
		assert!(can_jump(&host, "target"));
		host.jump.clear();
		host.route.clear();
		host.identity.clear();
		host.password = true;
		assert!(can_jump(&host, "target"));
		host.interactive = true;
		assert!(!can_jump(&host, "target"));
		host.interactive = false;
		host.fingerprint.clear();
		assert!(!can_jump(&host, "target"));
	}

	#[test]
	fn ssh_rules_round_trip_without_running_on_copies_or_sftp() {
		let mut target = Target::blank(Kind::Ssh);
		target.network.forwards.push(Tunnel {
			listen: "8080".into(),
			host: "service.example".into(),
			port: "80".into(),
			..Tunnel::blank()
		});
		target
			.network
			.forwards
			.push(target.network.forwards[0].clone());
		assert_eq!(target.edited().unwrap_err().focus, "tn-mint-forward-listen-1");
		target.network.forwards[1].direction = "dynamic".into();
		assert_eq!(target.edited().unwrap_err().focus, "tn-mint-forward-listen-1");
		let mut socks = target.network.forwards[1].clone();
		socks.listen = "1080".into();
		target.network.forwards.push(socks);
		target.network.forwards[1].direction = "remote".into();
		target.value.login.push(LoginStep::default());
		assert_eq!(target.edited().unwrap_err().focus, "tn-mint-login-send-0");
		target.value.login[0].send = "pwd".into();
		target.value.remember = true;
		target.value.login[0].regex = true;
		target.value.login[0].expect = "[".into();
		assert_eq!(target.edited().unwrap_err().focus, "tn-mint-login-expect-0");
		target.value.login[0].expect = "ready[$#]".into();
		target.value.login[0].optional = true;
		target.value.login[0].timeout = 30;
		let saved = target.edited().unwrap();
		assert_eq!(saved.forwards[2], Forward {
			direction: "dynamic".into(),
			listen: 1080,
			..Default::default()
		});
		let Screen::Edit(mut draft) = Draft::existing(saved.clone(), false, &[]) else {
			unreachable!()
		};
		draft.switch(Kind::Sftp);
		let sftp = draft.current.edited().unwrap();
		assert!(sftp.forwards.is_empty() && sftp.login.is_empty() && !sftp.remember);
		draft.switch(Kind::Ssh);
		assert_eq!(draft.current.edited().unwrap(), saved);
		let Screen::Edit(copy) = Draft::existing(saved, true, &[]) else {
			unreachable!()
		};
		let duplicate = copy.current.edited().unwrap();
		assert!(duplicate.forwards.is_empty() && duplicate.login.is_empty() && !duplicate.remember);
	}

	#[test]
	fn serial_presets_and_custom_rates_round_trip_through_the_editor() {
		let mut target = Target::blank(Kind::Serial);
		target.value.host = "COM17".into();
		target.value.name = "Lab".into();
		let mut rates = Suggestions::Baud.options().unwrap();
		rates.push("74880".into());
		for frame in Suggestions::Frame.options().unwrap() {
			for rate in &rates {
				target.baud.clone_from(rate);
				target.value.frame.clone_from(&frame);
				let loaded = Target::from_entry(target.edited().unwrap());
				assert_eq!(&loaded.baud, rate);
				assert_eq!(loaded.value.frame, frame);
			}
		}
	}

	#[test]
	fn switch_preserves_input_without_mixing_protocols() {
		let Screen::Edit(mut draft) = Draft::open(Target::blank(Kind::Ssh), None) else {
			unreachable!()
		};
		draft.current.value.name = "Demo".into();
		draft.current.value.host = "example.org".into();
		draft.current.port.clear();
		draft.switch(Kind::Serial);
		assert!(draft.current.value.host.is_empty());
		draft.current.value.host = "COM4".into();
		draft.current.baud = "9600".into();
		let serial = draft.current.edited().unwrap();
		assert_eq!(serial.name, "Demo");
		assert_eq!(serial.baud, 9600);
		assert_eq!(serial.port, 0);
		draft.switch(Kind::Ssh);
		assert_eq!(draft.current.value.host, "example.org");
		assert!(draft.current.edited().is_err());
		draft.current.port = "2222".into();
		assert_eq!(draft.current.edited().unwrap().port, 2222);
		draft.switch(Kind::Serial);
		assert_eq!(draft.current.edited().unwrap(), serial);
	}

	#[test]
	fn duplicate_creates_new_record_and_password_mode_omits_key() {
		let original = Connection {
			id: "first".into(),
			name: "Demo".into(),
			host: "first.example".into(),
			fingerprint: "SHA256:old".into(),
			identity: "test-key".into(),
			prompt: true,
			remember: true,
			credential_revision: "a".repeat(32),
			port: 22,
			..Connection::default()
		};
		let Screen::Edit(mut draft) = Draft::existing(original, true, &[]) else {
			unreachable!()
		};
		assert!(draft.previous.is_none());
		assert!(draft.current.value.name.is_empty());
		assert!(!draft.current.value.remember);
		assert!(draft.current.value.credential_revision.is_empty());
		assert!(draft.vault == password::Status::Unstored);
		draft.current.value.host = "other.example".into();
		draft.current.value.password = true;
		let copy = draft.current.edited().unwrap();
		assert!(copy.id.is_empty());
		assert!(copy.fingerprint.is_empty());
		assert!(copy.identity.is_empty());
		assert!(!copy.prompt);
		draft.current.value.password = false;
		assert_eq!(draft.current.edited().unwrap().identity, "test-key");
	}

	#[test]
	fn filter_reveals_descendants_but_does_not_search_key_paths() {
		let entries = [
			Connection {
				group: "Lab/Rack".into(),
				name: "Test".into(),
				host: "router.example".into(),
				note: "spare".into(),
				identity: "private-location".into(),
				..Connection::default()
			},
			Connection { group: "Lab".into(), ..Connection::default() },
			Connection { group: "Lab2".into(), ..Connection::default() },
		];
		let all = Group::filtered(&entries, "");
		assert_eq!(all.children["Lab"].count, 2);
		let found = Group::filtered(&entries, "TEST router spare");
		assert_eq!(found.children.len(), 1);
		assert_eq!(found.children["Lab"].count, 1);
		assert_eq!(found.children["Lab"].children["Rack"].items, [0]);
		assert!(
			Group::filtered(&entries, "private-location")
				.children
				.is_empty()
		);

		let mut browser = Browser::default();
		browser
			.folded
			.extend(["Lab".into(), "Lab2".into(), "Lab/Rack".into()]);
		browser.query = "TEST".into();
		assert!(!browser.folds().contains("Lab"));
		browser.query.clear();
		assert!(browser.folds().contains("Lab"));
		browser.reveal("Lab/Rack");
		assert_eq!(browser.folded, BTreeSet::from(["Lab2".to_owned()]));
	}

	#[test]
	fn serial_frame_defaults_to_empty_and_validates_all_three_positions() {
		let mut target = Target::blank(Kind::Serial);
		assert!(target.edited().unwrap().frame.is_empty());
		for frame in ["8N1", "7e1", "8N2", "5s1", "6o2", "7m1"] {
			target.value.frame = frame.to_owned();
			assert_eq!(target.edited().unwrap().frame, frame.to_ascii_uppercase());
		}
		for frame in ["9N1", "7P1", "8N3", "8N", "8N12"] {
			target.value.frame = frame.to_owned();
			assert!(target.edited().is_err());
		}
	}

	#[test]
	fn passive_mode_round_trips_and_rejects_empty_or_zero_duration() {
		let mut target = Target::blank(Kind::Serial);
		assert_eq!(target.edited().unwrap().receive_ms, 0);
		target.value.receive_ms = 3000;
		target.value.echo = true;
		target.value.flow = "xonxoff".into();
		target.value.enter = "lf".into();
		target.value.backspace = "bs".into();
		for bad in ["", "0", "9", "60001", "+100"] {
			target.receive = bad.into();
			assert!(target.edited().is_err());
		}
		for ok in ["10", "3000", "60000"] {
			target.receive = ok.into();
			let entry = target.edited().unwrap();
			assert!(
				!entry.echo
					&& entry.flow.is_empty()
					&& entry.enter.is_empty()
					&& entry.backspace.is_empty()
			);
			assert_eq!(Target::from_entry(entry).receive, ok);
		}
	}

	#[test]
	fn terminal_key_bindings_follow_the_protocol_without_overwriting_defaults() {
		let Screen::Edit(mut draft) = Draft::open(Target::blank(Kind::Serial), None) else {
			unreachable!()
		};
		assert_eq!(draft.current.enter(), "cr");
		assert_eq!(draft.current.backspace(), "bs");
		let original = draft.current.edited().unwrap();
		assert!(original.enter.is_empty() && original.backspace.is_empty() && !original.echo);
		draft.current.value.enter = "crlf".into();
		draft.current.value.backspace = "del".into();
		draft.current.value.echo = true;
		draft.switch(Kind::Tcp);
		assert_eq!(draft.current.enter(), "cr");
		assert_eq!(draft.current.backspace(), "del");
		assert!(!draft.current.value.echo);
		draft.current.port = "8080".into();
		draft.current.value.enter = "lf".into();
		draft.current.value.backspace = "bs".into();
		let tcp = Target::from_entry(draft.current.edited().unwrap());
		assert_eq!(tcp.enter(), "lf");
		assert_eq!(tcp.backspace(), "bs");
		draft.switch(Kind::Serial);
		let serial = Target::from_entry(draft.current.edited().unwrap());
		assert_eq!(serial.enter(), "crlf");
		assert_eq!(serial.backspace(), "del");
		assert!(serial.value.echo);
	}

	#[test]
	fn ssh_limits_apply_only_to_ssh_and_preserve_zero() {
		let mut target = Target::blank(Kind::Ssh);
		target.keepalive = "3601".into();
		assert!(target.edited().is_err());
		target.keepalive = "3600".into();
		target.timeout = "121".into();
		assert!(target.edited().is_err());
		target.timeout = "120".into();
		let saved = target.edited().unwrap();
		assert_eq!((saved.keepalive, saved.timeout), (3600, 120));
		target.keepalive = "0".into();
		target.timeout = "0".into();
		assert_eq!(target.edited().unwrap().keepalive, 0);
		let mut other = Target::blank(Kind::Sftp);
		other.keepalive = "bad".into();
		let saved = other.edited().unwrap();
		assert_eq!((saved.keepalive, saved.timeout), (0, 0));
	}
}
