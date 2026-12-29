//! Shared creation path for native Mint commands. A selection may outlive
//! the split action that opened it. Keep the original local placement and
//! refuse to launch if the user has switched to another pane or session.

use std::{
	env,
	path::{Component, Path, Prefix},
};

use stencil_i18n::tr;
pub(super) mod desktop;
mod jump_probe;
mod terminal;
pub(super) use terminal::preview_terminal;

use super::{Tern, commands::Command};
use crate::{
	mint_store::{self, Connection, Kind},
	session::{Landing, hosts},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
	space:              u64,
	pane:               Option<u64>,
	pub(super) landing: Landing,
	pub(super) kind:    Option<Kind>,
}

impl Target {
	pub(super) fn capture(app: &Tern) -> Self {
		let s = &app.session;
		Self { space: s.space, pane: s.focus_id(), landing: s.nav.landing, kind: None }
	}

	pub(super) fn picker_label(self) -> String {
		match self.kind {
			Some(Kind::Sftp) => tr!("core.commands.new_mint_sftp_block"),
			Some(Kind::Ssh) => tr!("core.commands.new_mint_ssh_block"),
			Some(Kind::Tcp) => tr!("core.commands.new_mint_tcp_block"),
			Some(Kind::Rdp) => tr!("core.commands.new_mint_rdp_block"),
			Some(Kind::Serial) => tr!("core.commands.new_mint_serial_block"),
			_ => tr!("core.commands.mint_connections"),
		}
		.into_owned()
	}

	pub(super) fn temporary(self, app: &mut Tern, kind: Kind) {
		let title = self.picker_label();
		match mint_store::device(kind, None) {
			Ok(argv) => self.launch(app, argv, title),
			Err(message) => error(app, &message),
		}
	}

	pub(super) fn matches(self, app: &Tern) -> bool {
		let s = &app.session;
		super::mint::enabled()
			&& s.current_host() == hosts::LOCAL
			&& self.space == s.space
			&& self.pane == s.focus_id()
	}

	pub(super) fn launch(self, app: &mut Tern, argv: Vec<String>, title: String) {
		self.launch_with_address(app, argv, title, None);
	}

	fn launch_with_address(
		self,
		app: &mut Tern,
		argv: Vec<String>,
		title: String,
		quick_address: Option<String>,
	) {
		let landing = match self.landing {
			Landing::Beside => Landing::Tab,
			other => other,
		};
		let dedicated = argv.last().is_some_and(|arg| arg == "files");
		if self.matches(app)
			&& app
				.session
				.open_mint_terminal(argv, landing, title, quick_address)
		{
			app.render();
			if dedicated {
				super::mint_files::after_login(app);
			}
		} else {
			error(app, &tr!("core.commands.mint_target_changed"));
		}
	}
}

pub(super) fn error(app: &mut Tern, message: &str) {
	stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, "Tern Mint", message);
}

pub(super) fn create(app: &mut Tern, command: Command) {
	let mut target = Target::capture(app);
	target.kind = Some(match command {
		Command::NewMintToolBlock => return super::mint_tool::open(app, target),
		Command::NewMintSshBlock => Kind::Ssh,
		Command::NewMintSftpBlock => Kind::Sftp,
		Command::NewMintSerialBlock => Kind::Serial,
		Command::NewMintTcpBlock => Kind::Tcp,
		Command::NewMintRdpBlock => Kind::Rdp,
		_ => return,
	});
	super::mint::pick(app, target);
}

// Do not search the terminal's working directory for a local executable.
// Scripts are bundled alongside the SDK. Only an explicit action loads Python.
fn disk(path: &Path) -> bool {
	path.is_absolute()
		&& matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
}

const MISSING: &str =
	"需要包含 Surface 的 Mint 安装包 / Install the Mint desktop kit with Surface support";

pub(super) fn bundled(script: &'static str) -> Result<std::path::PathBuf, String> {
	let missing = MISSING;
	let exe = env::current_exe().map_err(|_| missing)?;
	let root = dunce::simplified(&exe)
		.parent()
		.and_then(Path::parent)
		.filter(|d| d.ends_with("target"))
		.and_then(Path::parent)
		.ok_or(missing)?;
	let panel = root.join("tools/mint/blocks").join(script);
	if !panel.is_file() || !root.join("sdk/python/src/tern_sdk/__init__.py").is_file() {
		return Err(missing.into());
	}
	Ok(panel)
}

pub(super) fn surface(script: &'static str, args: Vec<String>) -> Result<Vec<String>, String> {
	let panel = bundled(script)?;
	let missing = MISSING;
	let path = env::var_os("PATH").unwrap_or_default();
	let uv = env::split_paths(&path)
		.filter(|dir| disk(dir))
		.map(|dir| dir.join("uv.exe"))
		.find(|file| file.is_file())
		.ok_or("请安装 uv 和 Python 3.11+ / Install uv and Python 3.11+ to open this block")?;
	let mut argv = vec![uv.to_str().ok_or(missing)?.to_owned()];
	argv.extend(
		[
			"run",
			"--offline",
			"--no-config",
			"--no-project",
			"--no-python-downloads",
			"--python",
			">=3.11",
			"python",
			"-I",
			"-B",
			"-X",
			"utf8",
			panel.to_str().ok_or(missing)?,
		]
		.map(str::to_owned),
	);
	argv.extend(args);
	Ok(argv)
}

enum Prepared {
	Files(Vec<String>, std::sync::Arc<mint_store::rejoin::Files>),
	Desktop(Vec<String>, String, String),
	Saved(Vec<String>, String, mint_store::rejoin::Ticket),
	Terminal(Box<(Connection, mint_store::projects::Launch)>),
	Verify(Connection, String, mint_store::RouteProof),
	First(Box<mint_store::FirstRoute>),
	Launch(Vec<String>, String, Option<String>),
	Web(String),
	Database(String),
}

// Probe only the explicitly selected server, outside the window event loop.
// A pinned jump may authenticate, but the target never receives credentials
// here.
fn fingerprint(entry: &Connection) -> Result<(String, mint_store::RouteProof), String> {
	use std::{os::windows::process::CommandExt as _, process::Command};

	use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
	let (args, proof) = if entry.id.is_empty() {
		(mint_store::quick_ssh(entry, None)?, Default::default())
	} else {
		mint_store::probe_args(entry)?
	};
	let (program, args) = args.split_first().ok_or("Missing SSH client")?;
	let mut command = Command::new(program);
	if entry.route == "jump" {
		command.env("MINT_SSH_PROBE_DIAGNOSTIC", "1");
	}
	let result = command
		.args(args)
		.creation_flags(CREATE_NO_WINDOW)
		.output()
		.map_err(|_| "无法启动 SSH 客户端 / Cannot start SSH client")?;
	if result.status.code() == Some(1)
		&& result.stdout.is_empty()
		&& entry.route == "jump"
		&& let Some(reason) = jump_probe::message(&result.stderr, proof.hops.len())
	{
		return Err(reason);
	}
	let pin = std::str::from_utf8(&result.stdout)
		.unwrap_or_default()
		.trim();
	if !result.status.success()
		|| !pin.starts_with("SHA256:")
		|| pin.len() != 50
		|| !pin[7..]
			.bytes()
			.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'+' | b'/'))
	{
		return Err(
			if entry.route.is_empty() {
				"无法获取服务器指纹，请检查地址、端口及网络 / Cannot read SSH host key"
			} else {
				"无法通过指定路由获取指纹，请检查跳板机凭据、代理与目标地址 / Cannot read host key via \
				 selected route"
			}
			.into(),
		);
	}
	Ok((pin.to_owned(), proof))
}

#[derive(Clone, Copy)]
enum Login {
	Normal,
	SkipOnce(u64),
}

impl Login {
	fn current(self, app: &Tern) -> bool {
		match self {
			Self::Normal => true,
			Self::SkipOnce(epoch) => {
				app.ui.window_focused()
					&& app.session.window_focused
					&& super::mint_snippets::focus_epoch(&app.ui) == epoch
			},
		}
	}
}

fn prepare(
	entry: Connection,
	target: Target,
	login: Login,
	confirmed: Option<(String, mint_store::RouteProof)>,
) -> Result<Prepared, String> {
	let skip = matches!(login, Login::SkipOnce(_));
	let entry = if entry.id.is_empty() {
		let entry = mint_store::quick(entry)?;
		if entry.kind == Kind::Ssh && confirmed.is_some() {
			let argv = mint_store::quick_ssh(&entry, confirmed.map(|p| p.0))?;
			return Ok(Prepared::Launch(
				argv,
				entry.name.clone(),
				super::mint::quick::address_for_save(&entry),
			));
		}
		entry
	} else if let Some((pin, proof)) = confirmed {
		mint_store::trust(&entry, pin, &proof)?
	} else {
		mint_store::ensure_current(&entry)?;
		entry
	};
	match entry.kind {
		Kind::Shell | Kind::Wsl | Kind::Cli => {
			let plan = entry.terminal_plan()?;
			Ok(Prepared::Terminal(Box::new((entry, plan))))
		},
		Kind::Ssh | Kind::Sftp => {
			let files = target.kind == Some(Kind::Sftp) || entry.kind == Kind::Sftp;
			if entry.fingerprint.is_empty() {
				if let Some(mut route) = mint_store::FirstRoute::start(&entry, files)? {
					if skip {
						route.skip_login()?;
					}
					return Ok(Prepared::First(Box::new(route)));
				}
				let (pin, proof) = fingerprint(&entry)?;
				return Ok(Prepared::Verify(entry, pin, proof));
			}
			if !files {
				let (mut argv, ticket) = mint_store::rejoin::Ticket::start(&entry)?;
				if skip {
					argv.insert(1, "--skip-login".into());
				}
				mint_store::remember(&entry);
				return Ok(Prepared::Saved(argv, entry.name, ticket));
			}
			let files = std::sync::Arc::new(mint_store::rejoin::Files::capture(&entry)?);
			let argv = files.prepare()?;
			mint_store::remember(&entry);
			Ok(Prepared::Files(argv, files))
		},
		Kind::Rdp => {
			let argv = mint_store::rdp(&entry)?;
			mint_store::remember(&entry);
			let window = format!("Mint Remote Desktop - {} - port {}", entry.host, entry.port);
			Ok(Prepared::Desktop(argv, format!("RDP · {}", entry.name), window))
		},
		Kind::Web => {
			mint_store::remember(&entry);
			Ok(Prepared::Web(entry.host))
		},
		Kind::Sqlite => {
			mint_store::remember(&entry);
			Ok(Prepared::Database(entry.host))
		},
		kind @ (Kind::Serial | Kind::Tcp) => {
			let argv = mint_store::device(kind, Some(&entry))?;
			mint_store::remember(&entry);
			Ok(Prepared::Launch(
				argv,
				entry.name.clone(),
				super::mint::quick::address_for_save(&entry),
			))
		},
	}
}

pub(super) fn question(
	entry: &Connection,
	pin: &str,
	route: bool,
	proof: &mint_store::RouteProof,
) -> stencil_window::system::MessageBox {
	use stencil_window::system::{MessageBox, MessageKind};
	let mut detail = format!("{}\n{pin}", entry.summary());
	for (index, hop) in proof.hops.iter().rev().enumerate() {
		detail.push_str(&format!(
			"\n\n{} {} · {}\n{}",
			tr!("mint_settings.jump"),
			index + 1,
			hop.summary(),
			hop.fingerprint
		));
	}
	MessageBox {
		kind: MessageKind::Question,
		title: Some(tr!("core.mint.verify_title").into_owned()),
		message: if entry.id.is_empty() {
			tr!("core.mint.quick_verify")
		} else if route {
			tr!("core.mint.verify_route")
		} else {
			tr!("core.mint.verify_detail")
		}
		.into_owned(),
		detail: Some(detail),
		buttons: vec![
			tr!("stage.ask.cancel").into_owned(),
			if entry.id.is_empty() {
				tr!("core.mint.trust_once")
			} else {
				tr!("core.mint.trust")
			}
			.into_owned(),
		],
		default: 0,
		cancel: Some(0),
		..MessageBox::default()
	}
}

fn present(app: &mut Tern, target: Target, login: Login, prepared: Prepared) {
	use stencil_window::system::DialogResult;
	if !target.matches(app) || !login.current(app) {
		error(app, &tr!("core.commands.mint_target_changed"));
		return;
	}
	match prepared {
		Prepared::Terminal(pair) => {
			let (entry, plan) = *pair;
			preview_terminal(app, target, entry, plan, None);
		},
		Prepared::Files(argv, files) => {
			let prior = app.session.focus_id();
			target.launch(app, argv, format!("SFTP · {}", files.label()));
			if app.session.focus_id() != prior
				&& let Some(p) = app
					.session
					.focus_id()
					.and_then(|id| app.session.pane_mut(id))
				&& let Some(login) = p.mint_channel.as_mut().and_then(|c| c.login.as_mut())
			{
				login.files = Some(files);
			}
		},
		Prepared::Saved(argv, title, ticket) => {
			let landing = if target.landing == Landing::Beside {
				Landing::Tab
			} else {
				target.landing
			};
			if app.session.open_mint_ssh(argv, landing, title, ticket) {
				app.render();
			} else {
				error(app, &tr!("core.commands.mint_target_changed"));
			}
		},
		Prepared::Desktop(argv, title, window) => {
			let landing = match target.landing {
				Landing::Beside => Landing::Tab,
				other => other,
			};
			let exe = argv[0].clone();
			if app.session.open_mint_terminal(argv, landing, title, None) {
				desktop::remember(app, exe, window);
				app.render();
			} else {
				error(app, &tr!("core.commands.mint_target_changed"));
			}
		},
		Prepared::Launch(argv, title, address) => {
			target.launch_with_address(app, argv, title, address)
		},
		Prepared::First(route) => super::mint_trust::open(app, target, *route),
		Prepared::Verify(entry, pin, proof) => {
			let question = question(&entry, &pin, false, &proof);
			super::ask::drawn(app, question, move |app, answer| {
				if matches!(answer, DialogResult::Message { button: 1, .. }) {
					start(app, entry, target, login, Some((pin, proof)));
				}
			});
		},
		action => {
			let landing = if target.landing == Landing::Beside {
				Landing::Tab
			} else {
				target.landing
			};
			let restore = std::mem::replace(&mut app.session.nav.landing, landing);
			match action {
				Prepared::Web(url) => super::browser::open(app, &url),
				Prepared::Database(path) => {
					super::sqlite::open_path(
						app,
						Path::new(&path),
						true,
						crate::session::file::Where::Beside,
					);
				},
				_ => unreachable!(),
			}
			app.session.nav.landing = restore;
		},
	}
}

pub(super) fn quick(app: &mut Tern, entry: Connection, target: Target) {
	match mint_store::quick(entry) {
		Ok(entry) if target.kind.is_none_or(|kind| kind == entry.kind) => {
			start(app, entry, target, Login::Normal, None)
		},
		Ok(_) => error(app, &tr!("core.commands.mint_target_changed")),
		Err(message) => error(app, &message),
	}
}

pub(super) fn open(app: &mut Tern, entry: Connection, target: Target) {
	start(app, entry, target, Login::Normal, None);
}

pub(super) fn open_without_login(app: &mut Tern, entry: Connection, target: Target) {
	let login = Login::SkipOnce(super::mint_snippets::focus_epoch(&app.ui));
	start(app, entry, target, login, None);
}

fn start(
	app: &mut Tern,
	entry: Connection,
	target: Target,
	login: Login,
	confirmed: Option<(String, mint_store::RouteProof)>,
) {
	if !target.matches(app)
		|| !login.current(app)
		|| (matches!(login, Login::SkipOnce(_)) && (!entry.can_skip_login() || target.kind.is_some()))
	{
		error(app, &tr!("core.commands.mint_target_changed"));
		return;
	}
	if confirmed.is_none()
		&& entry.fingerprint.is_empty()
		&& matches!(entry.kind, Kind::Ssh | Kind::Sftp)
	{
		stencil_kit::toast(&mut app.ui, &entry.name, &tr!("core.mint.checking"));
	}
	let (tx, rx) = flume::bounded::<Result<Prepared, String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		super::defer(doc, move |app| match result {
			Ok(prepared) => present(app, target, login, prepared),
			Err(message) => error(app, &message),
		});
	});
	if let Err(reason) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if matches!(entry.kind, Kind::Ssh | Kind::Sftp) {
			crate::mint_channel::login::negotiate();
		}
		if tx.send(prepare(entry, target, login, confirmed)).is_ok() {
			wake.wake();
		}
	}) {
		error(app, &reason.to_string());
	}
}
