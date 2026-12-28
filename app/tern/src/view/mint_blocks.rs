//! Shared creation path for native Mint commands. A selection may outlive
//! the split action that opened it. Keep the original local placement and
//! refuse to launch if the user has switched to another pane or session.

use std::{
	env,
	path::{Component, Path, Prefix},
};

use stencil_i18n::tr;

use super::{Tern, commands::Command};
use crate::{
	mint_store::{self, Connection},
	session::{Landing, hosts},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
	space:   u64,
	pane:    Option<u64>,
	landing: Landing,
	files:   bool,
}

impl Target {
	pub(super) fn capture(app: &Tern) -> Self {
		let s = &app.session;
		Self { space: s.space, pane: s.focus_id(), landing: s.nav.landing, files: false }
	}

	pub(super) fn picker_label(self) -> String {
		if self.files {
			tr!("core.commands.new_mint_sftp_block").into_owned()
		} else {
			tr!("core.commands.mint_connections").into_owned()
		}
	}

	fn matches(self, app: &Tern) -> bool {
		let s = &app.session;
		super::mint::enabled()
			&& s.current_host() == hosts::LOCAL
			&& self.space == s.space
			&& self.pane == s.focus_id()
	}

	pub(super) fn launch(self, app: &mut Tern, argv: Vec<String>, title: String) {
		let landing = match self.landing {
			Landing::Beside => Landing::Tab,
			other => other,
		};
		if self.matches(app) && app.session.open_mint_terminal(argv, landing, title) {
			app.render();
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
	match command {
		Command::NewMintToolBlock => super::picker::open_mint_tool(app, target),
		Command::NewMintSshBlock | Command::NewMintSftpBlock => {
			target.files = command == Command::NewMintSftpBlock;
			super::mint::pick(app, target);
		},
		Command::NewMintSerialBlock | Command::NewMintTcpBlock => {
			let mode = if command == Command::NewMintSerialBlock {
				"serial"
			} else {
				"tcp"
			};
			match surface("mint_device.py", vec!["--mode".into(), mode.into()]) {
				Ok(argv) => target.launch(app, argv, command.label().into_owned()),
				Err(message) => error(app, &message),
			}
		},
		_ => {},
	}
}

// Do not search the terminal's working directory for a local executable.
// Scripts are bundled alongside the SDK. Only an explicit action loads Python.
fn disk(path: &Path) -> bool {
	path.is_absolute()
		&& matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
}

pub(super) fn surface(script: &'static str, args: Vec<String>) -> Result<Vec<String>, String> {
	let missing =
		"需要包含 Surface 的 Mint 安装包 / Install the Mint desktop kit with Surface support";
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

fn connection(entry: &Connection, files: bool) -> Result<Vec<String>, String> {
	if files && entry.prompt {
		return Err("SFTP 暂不支持密钥口令提示 / SFTP requires a non-interactive identity".into());
	}
	let mut argv = mint_store::prepare(entry)?;
	if !files {
		return Ok(argv);
	}
	if argv.pop().as_deref() != Some("shell") {
		return Err("Invalid SSH launch arguments".into());
	}
	let downloads = mint_store::downloads()?;
	let mut args = vec![
		"--downloads".into(),
		downloads
			.to_str()
			.ok_or("Invalid download path")?
			.to_owned(),
	];
	args.extend(argv);
	surface("mint_files.py", args)
}

pub(super) fn open(app: &mut Tern, entry: Connection, target: Target) {
	if !target.matches(app) {
		error(app, &tr!("core.commands.mint_target_changed"));
		return;
	}
	let title = if target.files {
		format!("SFTP · {}", entry.name)
	} else {
		entry.name.clone()
	};
	let (tx, rx) = flume::bounded::<Result<Vec<String>, String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		let title = title.clone();
		super::defer(doc, move |app| match result {
			Ok(argv) => target.launch(app, argv, title),
			Err(message) => error(app, &message),
		});
	});
	if let Err(reason) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(connection(&entry, target.files)).is_ok() {
			wake.wake();
		}
	}) {
		error(app, &reason.to_string());
	}
}
