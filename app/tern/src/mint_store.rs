//! Windows Mint profile connections. SSH launch catalogs contain only the
//! selected host and its pin. Secrets never enter a profile or launch
//! arguments.

mod credential;
use credential::Action as VaultAction;
pub(crate) use credential::Secret;

pub(crate) mod device_shortcuts;
pub(crate) mod peer;
pub(crate) mod rejoin;

use std::{
	env,
	fs::{self, File, OpenOptions},
	io::{ErrorKind, Read as _, Write as _},
	net::IpAddr,
	os::windows::fs::{MetadataExt as _, OpenOptionsExt as _},
	path::{Component, Path, PathBuf, Prefix},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use stencil_encoding::base64::{Engine as _, STANDARD_NO_PAD};
use stencil_os::{sid::User, user};
use stencil_sshkey::{PrivateKey, PublicKey};
use tempfile::NamedTempFile;
use windows_sys::Win32::{
	Storage::FileSystem::{
		FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDriveTypeW,
	},
	System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
};

pub(crate) mod import;
pub(crate) mod projects;
mod terminal;
pub(crate) use terminal::MAX_TERMINAL_ARGS;
pub(crate) mod snippets;
pub(crate) mod tools;

pub(crate) mod services;

const PROFILE: &str = "请从 Mint 窗口打开连接 / Open connections from a Mint window";
const LOCAL: &str = "请选择无链接的本机绝对路径 / Use a local absolute path without links";
const IO: &str = "无法访问连接文件 / Cannot access the connection files";
const CORRUPT: &str = "连接文件损坏，已保留原文件 / Invalid connection file left unchanged";
const STALE: &str = "连接已变更，请刷新 / Connection changed, please refresh";
const KEY: &str =
	"请选择可读取的 OpenSSH Ed25519 私钥 / Select a readable OpenSSH Ed25519 private key";
const LIMIT: usize = 1024 * 1024;
const ENTRIES: &str = "entries-v11.json";
const GROUPS: &str = "groups-v11.json";
const GROUP_MOVE: &str = "groups-move-v11.json";
const OLD_ENTRIES: &str = "entries-v5.json";
const OLD_GROUPS: &str = "groups.json";
const UNGROUPED: &str = "未分组";
const GROUP_EXISTS: &str = "该分组已存在 / This group already exists";
const RECENT: &str = "recent.json";
const RECENT_COUNT: usize = 8;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
	#[default]
	Ssh,
	Sftp,
	Serial,
	Tcp,
	Web,
	Sqlite,
	Rdp,
	Shell,
	Wsl,
	Cli,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forward {
	pub(crate) direction: String,
	pub(crate) listen:    u16,
	pub(crate) host:      String,
	pub(crate) port:      u16,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginStep {
	#[serde(default)]
	pub(crate) expect:   String,
	pub(crate) send:     String,
	#[serde(default)]
	pub(crate) regex:    bool,
	#[serde(default)]
	pub(crate) optional: bool,
	#[serde(default)]
	pub(crate) timeout:  u16,
}

impl LoginStep {
	pub(crate) fn valid_pattern(&self) -> bool {
		!self.regex
			|| self.expect.is_empty()
			|| (self.expect.len() <= 256
				&& regex::bytes::RegexBuilder::new(&self.expect)
					.size_limit(1 << 20)
					.dfa_size_limit(1 << 20)
					.build()
					.is_ok_and(|re| !re.is_match(b"")))
	}
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Connection {
	pub(crate) id:          String,
	pub(crate) name:        String,
	pub(crate) group:       String,
	pub(crate) host:        String,
	pub(crate) user:        String,
	pub(crate) identity:    String,
	pub(crate) fingerprint: String,
	pub(crate) port:        u16,
	pub(crate) prompt:      bool,
	#[serde(default)]
	pub(crate) kind:        Kind,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) cwd:         String,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) distro:      String,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub(crate) args:        Vec<String>,
	#[serde(default)]
	pub(crate) baud:        u32,
	#[serde(default)]
	pub(crate) frame:       String,
	#[serde(default)]
	pub(crate) flow:        String,
	#[serde(default)]
	pub(crate) enter:       String,
	#[serde(default)]
	pub(crate) backspace:   String,
	#[serde(default)]
	pub(crate) echo:        bool,
	/// Zero keeps the interactive terminal. A positive value permits only
	/// bounded device input and never opens the device inspector.
	#[serde(default)]
	pub(crate) receive_ms:  u32,
	/// Authentication mode only. Never store a password.
	#[serde(default)]
	pub(crate) password:    bool,
	/// Opt-in only. The SSH helper owns the Windows credential, never this file.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) remember:    bool,
	#[serde(default)]
	pub(crate) interactive: bool,
	#[serde(default)]
	pub(crate) keepalive:   u16,
	#[serde(default)]
	pub(crate) timeout:     u16,
	#[serde(default)]
	pub(crate) note:        String,
	#[serde(default)]
	pub(crate) favorite:    bool,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) route:       String,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) jump:        String,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) proxy_host:  String,
	#[serde(default)]
	pub(crate) proxy_port:  u16,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) proxy_user:  String,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub(crate) forwards:    Vec<Forward>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub(crate) login:       Vec<LoginStep>,

	/// A fresh opaque edit token, unrelated to the secret. Detect concurrent
	/// replacements even when every visible connection field is identical.
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) credential_revision: String,
}

fn require(ok: bool, message: &str) -> Result<(), String> {
	if ok { Ok(()) } else { Err(message.to_owned()) }
}

pub(crate) fn profile() -> Result<PathBuf, String> {
	let sid = User::current()
		.and_then(|u| u.sid_string())
		.map_err(|_| PROFILE)?;
	let level = if user::is_elevated() { "admin" } else { "user" };
	profile_in(user::Env::current(), &sid, level)
}

fn profile_in(current: user::Env<'_>, sid: &str, level: &str) -> Result<PathBuf, String> {
	let socket = current.var(crate::daemon::SOCKET_ENV).ok_or(PROFILE)?;
	let name = socket
		.to_str()
		.ok_or(PROFILE)?
		.strip_prefix(&format!(r"\\.\pipe\ternmint-{sid}-{level}-"))
		.ok_or(PROFILE)?;
	require(
		name.len() <= 40
			&& name.starts_with(|c: char| c.is_ascii_alphanumeric())
			&& name
				.bytes()
				.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c)),
		PROFILE,
	)?;
	let dir = current
		.path(crate::settings::CONFIG_DIR_ENV)
		.ok_or(PROFILE)?;
	let expected = current
		.state_dir("TernMint")
		.ok_or(PROFILE)?
		.join("Profiles")
		.join(format!("{level}-{name}"));
	require(dir == expected, PROFILE)?;
	Ok(dir.join("mint-connections"))
}

// A path such as C:\keys\COM1.pem can refer to a device even with a suffix.
fn plain(name: &str) -> bool {
	let stem = name
		.split('.')
		.next()
		.unwrap_or_default()
		.trim_end()
		.to_ascii_uppercase();
	!name.ends_with([' ', '.'])
		&& !name.contains([':', '*', '?', '"', '<', '>', '|'])
		&& !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
		&& !["COM", "LPT"].iter().any(|prefix| {
			stem
				.strip_prefix(prefix)
				.is_some_and(|digit| digit.chars().count() == 1 && "0123456789¹²³".contains(digit))
		})
}

fn disk_letter(path: &Path) -> Result<u8, String> {
	let Some(Component::Prefix(prefix)) = path.components().next() else {
		return Err(LOCAL.into());
	};
	let Prefix::Disk(letter) = prefix.kind() else {
		return Err(LOCAL.into());
	};
	require(
		path.is_absolute()
			&& path.components().all(|part| match part {
				Component::Normal(s) => s.to_str().is_some_and(plain),
				Component::ParentDir => false,
				_ => true,
			}),
		LOCAL,
	)?;
	Ok(letter)
}

// Walk from the drive root so even an intermediate junction is rejected
// before another path component is accessed.
pub(crate) fn local(path: &Path) -> Result<(), String> {
	let letter = disk_letter(path)?;
	let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
	// SAFETY: root contains a NUL-terminated UTF-16 drive root.
	let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
	require(matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE), LOCAL)?;
	for component in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
		match fs::symlink_metadata(component) {
			Ok(meta) => require(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, LOCAL)?,
			Err(e) if e.kind() == ErrorKind::NotFound => break,
			Err(_) => return Err(LOCAL.into()),
		}
	}
	Ok(())
}

fn open_local(path: &Path) -> Result<Option<File>, String> {
	local(path)?;
	let file = match File::options()
		.read(true)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)
	{
		Ok(file) => file,
		Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
		Err(_) => return Err(IO.into()),
	};
	let meta = file.metadata().map_err(|_| IO)?;
	require(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, LOCAL)?;
	Ok(Some(file))
}

pub(crate) fn read(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
	let Some(file) = open_local(path)? else {
		return Ok(None);
	};
	let mut bytes = Vec::new();
	file
		.take(limit as u64 + 1)
		.read_to_end(&mut bytes)
		.map_err(|_| IO)?;
	require(bytes.len() <= limit, "文件过大 / File too large")?;
	Ok(Some(bytes))
}

pub(crate) fn write(path: &Path, data: &[u8]) -> Result<(), String> {
	require(data.len() <= LIMIT, "连接列表过大 / Connection list too large")?;
	local(path)?;
	let mut temp = NamedTempFile::new_in(path.parent().ok_or(IO)?).map_err(|_| IO)?;
	temp.write_all(data).map_err(|_| IO)?;
	temp.as_file().sync_all().map_err(|_| IO)?;
	temp.persist(path).map_err(|_| IO)?;
	Ok(())
}

pub(crate) fn valid_proxy_user(user: &str) -> bool {
	user.len() <= 255
		&& user.trim() == user
		&& !user.contains(':')
		&& !user.chars().any(char::is_control)
}

pub(crate) fn valid_host(host: &str) -> bool {
	// Reject numeric spellings which the Windows resolver might reinterpret
	// as an IPv4 address (for example 127.1 or a hexadecimal number).
	let numeric = host.split('.').all(|s| {
		s.bytes().all(|b| b.is_ascii_digit())
			|| s
				.strip_prefix("0x")
				.or_else(|| s.strip_prefix("0X"))
				.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_hexdigit()))
	});
	host.parse::<IpAddr>().is_ok()
		|| (host.len() <= 253
			&& !numeric
			&& host.split('.').all(|s| {
				!s.is_empty()
					&& s.len() <= 63
					&& !s.starts_with('-')
					&& !s.ends_with('-')
					&& s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
			}))
}

fn valid_web(address: &str) -> bool {
	let Some((scheme, rest)) = address.split_once("://") else {
		return false;
	};
	let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
	(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
		&& !authority.is_empty()
		&& !authority.contains('@')
		&& !address.contains('\\')
		&& !address.chars().any(char::is_whitespace)
		&& url::Url::parse(address).is_ok_and(|url| {
			url.has_host()
				&& url.username().is_empty()
				&& url.password().is_none()
				&& url.port() != Some(0)
		})
}

fn label(s: &str) -> bool {
	!s.is_empty() && s.trim() == s && s.chars().count() <= 128 && !s.chars().any(char::is_control)
}

pub(crate) fn valid_pin(fingerprint: &str) -> bool {
	fingerprint.strip_prefix("SHA256:").is_some_and(|pin| {
		pin.len() == 43 && STANDARD_NO_PAD.decode(pin).is_ok_and(|v| v.len() == 32)
	})
}

fn validate_group(path: &str) -> Result<(), String> {
	require(
		label(path)
			&& path.split('/').count() <= 8
			&& path
				.split('/')
				.all(|part| label(part) && !matches!(part, "." | "..") && !part.contains('\\')),
		"请用 / 分隔分组，最多八层 / Use up to eight groups separated by /",
	)
}

fn under(path: &str, parent: &str) -> bool {
	path == parent
		|| path
			.strip_prefix(parent)
			.is_some_and(|tail| tail.starts_with('/'))
}

impl Connection {
	pub(crate) fn can_skip_login(&self) -> bool {
		self.kind == Kind::Ssh && !self.id.is_empty() && !self.login.is_empty()
	}

	pub(crate) fn serial_frame(&self) -> &str {
		if self.frame.is_empty() {
			"8N1"
		} else {
			&self.frame
		}
	}

	pub(crate) fn summary(&self) -> String {
		let endpoint = || match self.host.parse::<IpAddr>() {
			Ok(ip) => std::net::SocketAddr::new(ip, self.port).to_string(),
			Err(_) => format!("{}:{}", self.host, self.port),
		};
		let mut text = match self.kind {
			Kind::Ssh => format!("SSH · {}@{}", self.user, endpoint()),
			Kind::Sftp => format!("SFTP · {}@{}", self.user, endpoint()),
			Kind::Serial => format!(
				"Serial · {} · {} baud · {}{}",
				self.host,
				self.baud,
				self.serial_frame(),
				match self.flow.as_str() {
					"rtscts" => " · RTS/CTS",
					"xonxoff" => " · XON/XOFF",
					_ => "",
				}
			),
			Kind::Rdp => format!("RDP · {}", endpoint()),
			Kind::Shell => format!("Shell · {}", self.host),
			Kind::Wsl => format!("WSL · {} · {}", self.distro, self.host),
			Kind::Cli => format!("CLI · {}", self.host),
			Kind::Tcp => format!("TCP · {}", endpoint()),
			Kind::Web => format!("Web · {}", self.host),
			Kind::Sqlite => format!("SQLite · {}", self.host),
		};
		if self.receive_ms != 0 {
			let mode = stencil_i18n::tr!("mint_settings.receive_only");
			text.push_str(&format!(" · {mode} {} ms", self.receive_ms));
		}
		text
	}

	fn normalize(&mut self) {
		if !self.kind.local_terminal() {
			self.cwd.clear();
		}
		if self.kind != Kind::Wsl {
			self.distro.clear();
		}
		if !matches!(self.kind, Kind::Cli | Kind::Wsl) {
			self.args.clear();
		}
		if self.group.trim().is_empty() {
			self.group = UNGROUPED.into();
		}
		if !matches!(self.kind, Kind::Serial | Kind::Tcp) {
			self.receive_ms = 0;
		}
		if self.receive_ms != 0 {
			self.flow.clear();
		}
		if self.receive_ms != 0 || !matches!(self.kind, Kind::Serial | Kind::Tcp) {
			self.enter.clear();
			self.backspace.clear();
			self.echo = false;
		}
		if self.kind != Kind::Serial {
			self.baud = 0;
			self.frame.clear();
			self.flow.clear();
		} else {
			self.host.make_ascii_uppercase();
			self.frame.make_ascii_uppercase();
		}
		if !matches!(self.kind, Kind::Ssh | Kind::Sftp | Kind::Tcp | Kind::Rdp) {
			self.port = 0;
		}
		if !self.can_remember() {
			self.remember = false;
		}
		if !self.remember {
			self.credential_revision.clear();
		}
		if self.kind != Kind::Ssh {
			self.forwards.clear();
			self.login.clear();
			self.password = false;
			self.interactive = false;
			self.keepalive = 0;
			self.timeout = 0;
			self.prompt = false;
		}
		if !matches!(self.kind, Kind::Ssh | Kind::Sftp) {
			self.route.clear();
			self.user.clear();
			self.identity.clear();
			self.fingerprint.clear();
		} else {
			if self.password {
				self.identity.clear();
				self.prompt = false;
			}
			if !self.fingerprint.is_empty() && !self.fingerprint.starts_with("SHA256:") {
				self.fingerprint.insert_str(0, "SHA256:");
			}
		}
		if self.route != "jump" {
			self.jump.clear();
		}
		if !matches!(self.route.as_str(), "socks5" | "http") {
			self.proxy_host.clear();
			self.proxy_user.clear();
			self.proxy_port = 0;
		}
	}

	pub(crate) fn can_be_jump(&self) -> bool {
		self.kind == Kind::Ssh
			&& !self.id.is_empty()
			&& (self.route.is_empty() || (self.route == "jump" && !self.jump.is_empty()))
			&& !self.interactive
			&& !self.prompt
			&& !self.fingerprint.is_empty()
			&& (self.password || !self.identity.is_empty())
	}

	fn validate_ssh_options(&self) -> Result<(), String> {
		require(
			match self.route.as_str() {
				"" => true,
				"jump" => !self.jump.is_empty() && self.jump != self.id,
				"socks5" | "http" => {
					valid_host(&self.proxy_host)
						&& self.proxy_port != 0
						&& valid_proxy_user(&self.proxy_user)
				},
				_ => false,
			},
			"请选择跳板机或检查代理地址与端口 / Check the jump host or proxy",
		)?;
		let mut bindings = std::collections::BTreeSet::new();
		require(
			self.forwards.len() <= 8
				&& self.forwards.iter().all(|rule| {
					let valid_target = match rule.direction.as_str() {
						"dynamic" => rule.host.is_empty() && rule.port == 0,
						"local" | "remote" => rule.port != 0 && valid_host(&rule.host),
						_ => false,
					};
					valid_target
						&& rule.listen != 0
						&& bindings.insert((rule.direction == "remote", rule.listen))
				}),
			"请检查转发地址及端口，同一端监听端口不能重复 / Check forwarding addresses and unique \
			 listener ports",
		)?;
		require(
			self.login.len() <= 8
				&& self.login.iter().all(|s| {
					s.timeout <= 120
						&& !s.send.trim().is_empty()
						&& s.send.len() <= 1024
						&& s.expect.len() <= 256
						&& !s.send.chars().chain(s.expect.chars()).any(char::is_control)
				}),
			"登录步骤需单行，等待文本最多 256 字节，发送文本不能为空且最多 1024 字节 / Invalid login \
			 step",
		)
	}

	fn validate(&self) -> Result<(), String> {
		self.validate_ssh_options()?;
		require(
			self.receive_ms == 0
				|| (matches!(self.kind, Kind::Tcp | Kind::Serial)
					&& (10..=60_000).contains(&self.receive_ms)
					&& self.enter.is_empty()
					&& self.backspace.is_empty()
					&& !self.echo
					&& self.flow.is_empty()
					&& self.login.is_empty()),
			&stencil_i18n::tr!("mint_settings.receive_hint"),
		)?;
		require(
			(!self.remember || self.can_remember())
				&& (self.credential_revision.is_empty()
					|| (self.remember && valid_id(&self.credential_revision))),
			CORRUPT,
		)?;
		require(
			self.note.chars().count() <= 256 && !self.note.chars().any(char::is_control),
			"备注限 256 字符，不支持换行 / Use a single-line note up to 256 characters",
		)?;
		require(
			self.timeout <= 120 && self.keepalive <= 3600 && (!self.interactive || self.password),
			"请检查认证和超时设置 / Check authentication and SSH timing settings",
		)?;
		require(
			matches!(self.enter.as_str(), "" | "cr" | "lf" | "crlf")
				&& matches!(self.backspace.as_str(), "" | "bs" | "del"),
			"请检查设备终端的按键设置 / Check device terminal key mappings",
		)?;
		require(label(&self.name), "请检查连接名称 / Check the connection name")?;
		validate_group(&self.group)?;
		require(
			!self.host.chars().any(char::is_control) && self.host.len() <= 8192,
			"请核对连接地址 / Check the address",
		)?;
		match self.kind {
			Kind::Shell | Kind::Cli | Kind::Wsl => return self.terminal_task().map(|_| ()),
			Kind::Serial => {
				require(
					matches!(self.serial_frame().as_bytes(), [
						b'5'..=b'8',
						b'N' | b'O' | b'E' | b'M' | b'S',
						b'1' | b'2'
					]) && matches!(self.flow.as_str(), "" | "rtscts" | "xonxoff"),
					"请检查串口格式和流控 / Check the serial frame and flow control",
				)?;
				return require(
					self.host.strip_prefix("COM").is_some_and(|n| {
						(1..=4).contains(&n.len())
							&& !n.starts_with('0')
							&& n.bytes().all(|b| b.is_ascii_digit())
					}) && (50..=4_000_000).contains(&self.baud),
					"请使用 COM1–COM9999，波特率 50–4000000 / Use COM1–COM9999 and 50–4000000 baud",
				);
			},
			Kind::Tcp => {
				return require(
					self.host.parse::<IpAddr>().is_ok() && self.port != 0,
					"请输入 IP 地址和端口 / Enter an IP address and port",
				);
			},
			Kind::Rdp => {
				return require(
					valid_host(&self.host) && !self.host.contains(':') && self.port != 0,
					&stencil_i18n::tr!("mint_settings.rdp_invalid"),
				);
			},
			Kind::Web => {
				return require(
					valid_web(&self.host),
					"请输入不含登录信息的 HTTP(S) 地址 / Enter an HTTP(S) URL without credentials",
				);
			},
			Kind::Sqlite => {
				let path = Path::new(&self.host);
				disk_letter(path)?;
				return require(
					!crate::settings::sqlite::is_project(path),
					"请直接选择数据库文件 / Select a database file directly",
				);
			},
			Kind::Ssh | Kind::Sftp => {},
		}
		require(
			valid_host(&self.host) && self.port != 0,
			"请核对主机地址和端口 / Check the host and port",
		)?;
		require(label(&self.user), "请输入用户名 / Enter a username")?;
		if !self.password {
			require(
				self.identity.len() <= 4096
					&& !self.identity.chars().any(char::is_control)
					&& Path::new(&self.identity).is_absolute(),
				KEY,
			)?;
		}
		if self.fingerprint.is_empty() {
			return Ok(());
		}
		require(
			valid_pin(&self.fingerprint),
			"请核对主机的 SHA256 指纹 / Check the SHA256 host fingerprint",
		)
	}

	// Check external resources on save and launch, never while listing records.
	// A moved file must not prevent users editing or deleting its connection.
	fn check_resources(&self) -> Result<(), String> {
		match self.kind {
			Kind::Shell | Kind::Cli | Kind::Wsl => self.terminal_plan().map(|_| ()),
			Kind::Sqlite => {
				let error = "请选择现有的 SQLite 数据库 / Select an existing SQLite database";
				let mut file = open_local(Path::new(&self.host))?.ok_or(error)?;
				let mut header = [0; 100];
				file.read_exact(&mut header).map_err(|_| error)?;
				require(header.starts_with(b"SQLite format 3\0"), error)
			},
			Kind::Ssh if self.password => Ok(()),
			Kind::Ssh | Kind::Sftp => self.check_key().map(|_| ()),
			_ => Ok(()),
		}
	}

	/// Return whether the selected OpenSSH key needs a passphrase.
	fn check_key(&self) -> Result<bool, String> {
		let data = zeroize::Zeroizing::new(
			read(Path::new(&self.identity), 65536)
				.map_err(|_| KEY)?
				.ok_or(KEY)?,
		);
		let pem = std::str::from_utf8(&data).map_err(|_| KEY)?;
		let public = PublicKey::from_private(pem).map_err(|_| KEY)?;
		require(public.algorithm() == "ssh-ed25519", KEY)?;
		match PrivateKey::from_openssh(pem) {
			Ok(_) => Ok(false),
			Err(stencil_sshkey::Error::Encrypted) if self.kind == Kind::Sftp => {
				Err("SFTP 需要未加密的 Ed25519 私钥 / SFTP requires an unencrypted Ed25519 key".into())
			},
			Err(stencil_sshkey::Error::Encrypted) => {
				require(self.prompt, "请启用密钥口令 / Enable the key passphrase")?;
				Ok(true)
			},
			Err(_) => Err(KEY.into()),
		}
	}
}

fn valid_id(id: &str) -> bool {
	id.len() == 32
		&& id
			.bytes()
			.all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn records(dir: &Path) -> Result<Vec<Connection>, String> {
	// Older builds reject unknown fields. Import once, on first mutation,
	// and leave the old list intact for those builds.
	let (data, legacy) = if let Some(data) = read(&dir.join(ENTRIES), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v10.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v9.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v8.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v7.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v6.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join(OLD_ENTRIES), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v4.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v3.json"), LIMIT)? {
		(data, false)
	} else if let Some(data) = read(&dir.join("entries-v2.json"), LIMIT)? {
		(data, true)
	} else if let Some(data) = read(&dir.join("entries.json"), LIMIT)? {
		(data, true)
	} else {
		return Ok(Vec::new());
	};
	let mut rows: Vec<Connection> = serde_json::from_slice(&data).map_err(|_| CORRUPT)?;
	if legacy {
		// Before configurable keepalives mint-ssh always used a 30-second
		// interval.
		for row in rows.iter_mut().filter(|row| row.kind == Kind::Ssh) {
			row.keepalive = 30;
		}
	}
	let mut ids = std::collections::BTreeSet::new();
	for row in &rows {
		let mut normalized = row.clone();
		normalized.normalize();
		require(
			&normalized == row && valid_id(&row.id) && ids.insert(&row.id) && row.validate().is_ok(),
			CORRUPT,
		)?;
	}
	check_routes(&rows).map_err(|_| CORRUPT)?;
	Ok(rows)
}

/// Renaming or moving an entry does not change an SSH route.
fn dependents<'a>(rows: &'a [Connection], id: &'a str) -> impl Iterator<Item = &'a Connection> {
	rows
		.iter()
		.filter(move |row| row.route == "jump" && row.jump == id)
}

/// A connection refers to its nearest jump. Keep references in that
/// order; reverse them for a human-readable route and for dialling.
pub(crate) struct Jumps<'a>(std::collections::BTreeMap<&'a str, &'a Connection>);

impl<'a> Jumps<'a> {
	pub(crate) fn new(rows: &'a [Connection]) -> Self {
		Self(rows.iter().map(|e| (e.id.as_str(), e)).collect())
	}

	pub(crate) fn path(&self, editing: &str, first: &str) -> Result<Vec<&'a Connection>, String> {
		let mut chain: Vec<&Connection> = Vec::new();
		let mut next = first;
		loop {
			require(
				chain.len() < 2 && next != editing && !chain.iter().any(|e| e.id == next),
				&stencil_i18n::tr!("mint_settings.jump_limit"),
			)?;
			let hop = self
				.0
				.get(next)
				.copied()
				.filter(|j| j.can_be_jump())
				.ok_or_else(|| stencil_i18n::tr!("mint_settings.jump_missing").into_owned())?;
			chain.push(hop);
			if hop.route.is_empty() {
				return Ok(chain);
			}
			next = &hop.jump;
		}
	}

	pub(crate) fn route(&self, e: &Connection) -> Result<Vec<&'a Connection>, String> {
		if e.route == "jump" {
			self.path(&e.id, &e.jump)
		} else {
			Ok(Vec::new())
		}
	}
}

fn check_routes(rows: &[Connection]) -> Result<(), String> {
	let index = Jumps::new(rows);
	for e in rows.iter().filter(|e| e.route == "jump") {
		index.route(e)?;
	}
	Ok(())
}

// A hop uses transport settings only. Turning local password storage on or
// off has no effect on other profiles that reference the same host.
fn jump_transport(e: &Connection) -> serde_json::Value {
	let mut host = transport(e);
	if let Some(map) = host.as_object_mut() {
		map.remove("remember");
	}
	host
}

fn transport(e: &Connection) -> serde_json::Value {
	let mut host = serde_json::json!({
	"id": e.id, "group": "manager", "host": e.host, "port": e.port,
	"user": e.user, "identity": e.identity, "fingerprint": e.fingerprint, "prompt": e.prompt,
	});
	if e.remember && !e.fingerprint.is_empty() {
		host["remember"] = true.into();
	}
	if e.password {
		host["auth"] = if e.interactive {
			"interactive"
		} else {
			"password"
		}
		.into();
	}
	if e.kind == Kind::Ssh && e.keepalive != 30 {
		host["keepalive"] = e.keepalive.into();
	}
	if e.timeout != 0 {
		host["timeout"] = e.timeout.into();
	}
	host
}

fn check_groups(groups: &[String]) -> Result<(), String> {
	let mut seen = std::collections::BTreeSet::new();
	for path in groups {
		validate_group(path)?;
		require(path != UNGROUPED && seen.insert(path.to_ascii_lowercase()), GROUP_EXISTS)?;
	}
	Ok(())
}

fn group_bytes(dir: &Path, file: &str) -> Result<Option<Vec<u8>>, String> {
	match read(&dir.join(file), LIMIT)? {
		None if file == GROUPS => group_bytes(dir, "groups-v10.json"),
		None if file == "groups-v10.json" => group_bytes(dir, "groups-v9.json"),
		None if file == "groups-v9.json" => group_bytes(dir, "groups-v8.json"),
		None if file == "groups-v8.json" => group_bytes(dir, "groups-v7.json"),
		None if file == "groups-v7.json" => group_bytes(dir, "groups-v6.json"),
		None if file == "groups-v6.json" => read(&dir.join(OLD_GROUPS), LIMIT),
		content => Ok(content),
	}
}

fn explicit_groups(dir: &Path) -> Result<Vec<String>, String> {
	let Some(data) = group_bytes(dir, GROUPS)? else {
		return Ok(Vec::new());
	};
	let groups: Vec<String> = serde_json::from_slice(&data).map_err(|_| CORRUPT)?;
	check_groups(&groups).map_err(|_| CORRUPT)?;
	Ok(groups)
}

// Only moves involving both explicit paths and connections need two file
// replacements. Publish the undo record first, then the paths, then the current
// array as the commit point. Never copy credentials or login steps here.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupMove {
	before:      Vec<String>,
	moved:       String,
	old_entries: Option<String>,
	new_entries: String,
}

fn digest(bytes: &[u8]) -> String {
	stencil_encoding::hex::encode(&Sha256::digest(bytes))
}

fn entries_digest(dir: &Path) -> Result<Option<String>, String> {
	Ok(read(&dir.join(ENTRIES), LIMIT)?.as_deref().map(digest))
}

fn recover_group_move(dir: &Path) -> Result<(), String> {
	// A v5 crash must be recovered against its own files, before importing
	// either list.
	recover_move_at(dir, "groups-move.json", OLD_ENTRIES, OLD_GROUPS)?;
	recover_move_at(dir, "groups-move-v6.json", "entries-v6.json", "groups-v6.json")?;
	recover_move_at(dir, "groups-move-v7.json", "entries-v7.json", "groups-v7.json")?;
	recover_move_at(dir, "groups-move-v8.json", "entries-v8.json", "groups-v8.json")?;
	recover_move_at(dir, "groups-move-v9.json", "entries-v9.json", "groups-v9.json")?;
	recover_move_at(dir, "groups-move-v10.json", "entries-v10.json", "groups-v10.json")?;
	recover_move_at(dir, GROUP_MOVE, ENTRIES, GROUPS)
}

fn recover_move_at(dir: &Path, journal: &str, catalog: &str, groups: &str) -> Result<(), String> {
	let path = dir.join(journal);
	let Some(data) = read(&path, LIMIT)? else {
		return Ok(());
	};
	let pending: GroupMove = serde_json::from_slice(&data).map_err(|_| CORRUPT)?;
	check_groups(&pending.before).map_err(|_| CORRUPT)?;
	let entries = read(&dir.join(catalog), LIMIT)?.as_deref().map(digest);
	let paths = group_bytes(dir, groups)?.ok_or(STALE)?;
	if entries == pending.old_entries {
		if digest(&paths) == pending.moved {
			write(&dir.join(groups), &serde_json::to_vec(&pending.before).map_err(|_| IO)?)?;
		} else {
			let current: Vec<String> = serde_json::from_slice(&paths).map_err(|_| CORRUPT)?;
			require(current == pending.before, STALE)?;
		}
	} else {
		require(
			entries.as_ref() == Some(&pending.new_entries) && digest(&paths) == pending.moved,
			STALE,
		)?;
	}
	fs::remove_file(path).map_err(|_| IO.into())
}

struct Store {
	dir:    PathBuf,
	rows:   Vec<Connection>,
	_guard: File,
}

impl Store {
	fn open(dir: PathBuf) -> Result<Self, String> {
		let path = dir.join("store.lock");
		local(&path)?;
		fs::create_dir_all(&dir).map_err(|_| IO)?;
		let guard = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
			.open(path)
			.map_err(|_| IO)?;
		guard
			.try_lock()
			.map_err(|_| "连接列表正忙，请重试 / Connections busy, try again")?;
		recover_group_move(&dir)?;
		Ok(Self { rows: records(&dir)?, dir, _guard: guard })
	}

	fn index(&self, previous: &Connection) -> Result<usize, String> {
		self
			.rows
			.iter()
			.position(|row| row == previous)
			.ok_or_else(|| STALE.into())
	}

	fn commit(&self, changed: &str) -> Result<(), String> {
		check_routes(&self.rows)?;
		// Invalidate the derived catalog on edit/deletion. An already opened SSH
		// process owns its transport and no longer needs this file.
		let catalog = self.dir.join(format!("shell-{changed}.json"));
		local(&catalog)?;
		if let Err(e) = fs::remove_file(catalog)
			&& e.kind() != ErrorKind::NotFound
		{
			return Err(IO.into());
		}
		write(&self.dir.join(ENTRIES), &serde_json::to_vec(&self.rows).map_err(|_| IO)?)
	}

	fn save(
		mut self,
		previous: Option<&Connection>,
		edited: Connection,
	) -> Result<Connection, String> {
		self.save_locked(previous, edited)
	}

	fn save_locked(
		&mut self,
		previous: Option<&Connection>,
		edited: Connection,
	) -> Result<Connection, String> {
		self.save_with_secret(previous, edited, None)
	}

	fn save_with_secret(
		&mut self,
		previous: Option<&Connection>,
		mut edited: Connection,
		secret: Option<Secret>,
	) -> Result<Connection, String> {
		let index = previous.map(|old| self.index(old)).transpose()?;
		edited.id = if let Some(old) = previous {
			old.id.clone()
		} else {
			format!("{:032x}", crate::random().ok_or(IO)?)
		};
		edited.normalize();
		edited.bind_revision(previous, secret.is_some())?;
		edited.validate()?;
		if edited.route == "jump" {
			Jumps::new(&self.rows).route(&edited)?;
		}
		// Compile only for the edited record, never for every row on a list
		// refresh.
		require(
			edited.login.iter().all(LoginStep::valid_pattern),
			"请检查登录正则表达式 / Invalid login pattern",
		)?;
		require(
			!self.rows.iter().enumerate().any(|(i, row)| {
				Some(i) != index
					&& row.kind == edited.kind
					&& row.name.eq_ignore_ascii_case(&edited.name)
					&& row.group.eq_ignore_ascii_case(&edited.group)
			}),
			"分组内同协议名称重复 / Name already used for this protocol in this group",
		)?;
		if secret.is_some() && !edited.password {
			require(edited.check_key()?, &stencil_i18n::tr!("mint_settings.unencrypted_key"))?;
		} else if !previous.is_some_and(|old| old.only_forgets(&edited)) {
			edited.check_resources()?;
		}
		if let Some(i) = index {
			let old = &self.rows[i];
			if dependents(&self.rows, &old.id).next().is_some() {
				require(
					jump_transport(old) == jump_transport(&edited)
						&& old.kind == edited.kind
						&& old.route == edited.route
						&& old.jump == edited.jump,
					"已有连接引用此跳板机，请先解除引用再修改登录参数 / Unlink dependent profiles \
					 before changing jump transport",
				)?;
			}
			self.rows[i] = edited.clone();
		} else {
			self.rows.push(edited.clone());
		}
		self.commit(&edited.id)?;
		// The profile lock covers both stores. Invalidate the launch snapshot
		// before a credential change, and restore the list on a helper error.
		if let Err(error) = self.update_credential(previous, &edited, secret.as_ref()) {
			if let (Some(i), Some(old)) = (index, previous) {
				self.rows[i] = old.clone();
			} else {
				self.rows.pop();
			}
			self.commit(&edited.id)?;
			return Err(error);
		}
		Ok(edited)
	}

	fn delete(mut self, previous: &Connection) -> Result<(), String> {
		let i = self.index(previous)?;
		self.rows.remove(i);
		self.commit(&previous.id)?;
		if previous.has_vault_scope()
			&& let Err(error) = self.credential(previous, VaultAction::Forget)
		{
			self.rows.insert(i, previous.clone());
			self.commit(&previous.id)?;
			return Err(error);
		}
		// History is advisory. Only prune after the actual deletion committed.
		let mut ids = history(&self.dir);
		if ids.contains(&previous.id) {
			ids.retain(|id| id != &previous.id);
			if let Ok(bytes) = serde_json::to_vec(&ids) {
				let _ = write(&self.dir.join(RECENT), &bytes);
			}
		}
		Ok(())
	}

	fn create_group(self, path: &str) -> Result<(), String> {
		validate_group(path)?;
		let mut groups = explicit_groups(&self.dir)?;
		let key = path.to_ascii_lowercase();
		require(
			path != UNGROUPED
				&& !groups
					.iter()
					.chain(self.rows.iter().map(|row| &row.group))
					.any(|item| under(&item.to_ascii_lowercase(), &key)),
			GROUP_EXISTS,
		)?;
		groups.push(path.to_owned());
		groups.sort();
		write(&self.dir.join(GROUPS), &serde_json::to_vec(&groups).map_err(|_| IO)?)
	}

	fn delete_group(self, path: &str) -> Result<(), String> {
		validate_group(path)?;
		let mut groups = explicit_groups(&self.dir)?;
		let i = groups.iter().position(|item| item == path).ok_or(STALE)?;
		groups.remove(i);
		require(
			!groups
				.iter()
				.chain(self.rows.iter().map(|row| &row.group))
				.any(|item| under(item, path)),
			"只能删除没有连接或子组的分组 / Remove connections and subgroups first",
		)?;
		write(&self.dir.join(GROUPS), &serde_json::to_vec(&groups).map_err(|_| IO)?)
	}

	#[cfg(test)]
	fn move_group(self, previous: &[Connection], from: &str, to: &str) -> Result<(), String> {
		let groups = explicit_groups(&self.dir)?;
		self.move_group_checked(previous, from, to, &groups)
	}

	fn move_group_checked(
		mut self,
		previous: &[Connection],
		from: &str,
		to: &str,
		explicit: &[String],
	) -> Result<(), String> {
		validate_group(from)?;
		validate_group(to)?;
		let destination = to.to_ascii_lowercase();
		require(
			from != UNGROUPED
				&& to != UNGROUPED
				&& from != to
				&& !(to.len() > from.len() && under(&destination, &from.to_ascii_lowercase())),
			"请选择其他分组路径 / Choose a different path outside the group",
		)?;
		let before = explicit_groups(&self.dir)?;
		let subtree = |groups: &[String]| {
			groups
				.iter()
				.filter(|g| under(g, from))
				.cloned()
				.collect::<std::collections::BTreeSet<_>>()
		};
		let source = subtree(&before);
		require(source == subtree(explicit), STALE)?;
		let occupied =
			|path: &String| !under(path, from) && under(&path.to_ascii_lowercase(), &destination);
		require(
			!before.iter().any(occupied)
				&& (source.is_empty() || !self.rows.iter().any(|row| occupied(&row.group))),
			GROUP_EXISTS,
		)?;
		let mut groups = before.clone();
		for path in &mut groups {
			if under(path, from) {
				path.replace_range(..from.len(), to);
			}
		}
		check_groups(&groups)?;
		groups.sort();
		let displayed: std::collections::BTreeMap<_, _> = previous
			.iter()
			.filter(|item| under(&item.group, from))
			.map(|item| (&item.id, item))
			.collect();
		let mut count = 0;
		let mut names = std::collections::BTreeSet::new();
		for item in &mut self.rows {
			if under(&item.group, from) {
				require(displayed.get(&item.id).is_some_and(|old| *old == item), STALE)?;
				item.group.replace_range(..from.len(), to);
				item.validate()?;
				count += 1;
			}
			require(
				names.insert((
					item.kind as u8,
					item.group.to_ascii_lowercase(),
					item.name.to_ascii_lowercase(),
				)),
				"目标分组有同名连接 / A connection already uses this name in the target group",
			)?;
		}
		require(count == displayed.len() && (count != 0 || !source.is_empty()), STALE)?;
		// Group changes leave SSH catalogs, connection IDs and history intact.
		if source.is_empty() {
			return write(&self.dir.join(ENTRIES), &serde_json::to_vec(&self.rows).map_err(|_| IO)?);
		}
		let paths = serde_json::to_vec(&groups).map_err(|_| IO)?;
		if count == 0 {
			return write(&self.dir.join(GROUPS), &paths);
		}
		let entries = serde_json::to_vec(&self.rows).map_err(|_| IO)?;
		let pending = GroupMove {
			before,
			moved: digest(&paths),
			old_entries: entries_digest(&self.dir)?,
			new_entries: digest(&entries),
		};
		let journal = self.dir.join(GROUP_MOVE);
		write(&journal, &serde_json::to_vec(&pending).map_err(|_| IO)?)?;
		let result = write(&self.dir.join(GROUPS), &paths)
			.and_then(|()| write(&self.dir.join(ENTRIES), &entries));
		if result.is_err() {
			recover_group_move(&self.dir)?;
		} else {
			// A failed unlink is harmless. The next locked open finishes cleanup.
			let _ = fs::remove_file(journal);
		}
		result
	}

	fn record(&self, id: &str) -> Result<(), String> {
		let mut ids = history(&self.dir);
		ids.retain(|old| old != id && self.rows.iter().any(|e| &e.id == old));
		ids.insert(0, id.into());
		ids.truncate(RECENT_COUNT);
		write(&self.dir.join(RECENT), &serde_json::to_vec(&ids).map_err(|_| IO)?)
	}

	fn ensure_current(&self, entry: &Connection) -> Result<(), String> {
		self.rows[self.index(entry)?].check_resources()
	}

	fn unpinned(&self, entry: &Connection) -> Result<(), String> {
		self.index(entry)?;
		require(matches!(entry.kind, Kind::Ssh | Kind::Sftp) && entry.fingerprint.is_empty(), STALE)
	}

	fn probe_args(&self, entry: &Connection, exe: &Path) -> Result<Vec<String>, String> {
		self.unpinned(entry)?;
		if !entry.route.is_empty() {
			return self.launch(entry, exe, true);
		}
		probe_command(entry, exe)
	}

	fn trust(self, entry: &Connection, pin: String) -> Result<Connection, String> {
		self.unpinned(entry)?;
		require(!pin.is_empty(), "未收到主机指纹 / Missing host fingerprint")?;
		self.save(Some(entry), Connection { fingerprint: pin, ..entry.clone() })
	}

	fn prepare(&self, previous: &Connection, exe: &Path) -> Result<Vec<String>, String> {
		let e = &self.rows[self.index(previous)?];
		require(
			matches!(e.kind, Kind::Ssh | Kind::Sftp) && !e.fingerprint.is_empty(),
			"请先确认主机指纹 / Confirm the host fingerprint first",
		)?;
		e.check_resources()?;
		self.launch(e, exe, false)
	}

	fn interactive_route(&self, e: &Connection) -> bool {
		match e.route.as_str() {
			"jump" => Jumps::new(&self.rows)
				.route(e)
				.is_ok_and(|hops| hops.iter().any(|j| j.password)),
			"http" | "socks5" => !e.proxy_user.is_empty(),
			_ => false,
		}
	}

	fn launch(&self, e: &Connection, exe: &Path, probe: bool) -> Result<Vec<String>, String> {
		let client = client(exe)?;
		let host = self.launch_host(e, probe)?;
		let command = match (probe, self.interactive_route(e)) {
			(true, true) => "probe-route",
			(true, false) => "probe",
			_ => "shell",
		};
		self.catalog(e, client, host, command)
	}

	fn launch_host(&self, e: &Connection, probe: bool) -> Result<serde_json::Value, String> {
		let mut host = transport(e);
		match e.route.as_str() {
			"jump" => {
				// Never carry standalone vault access, automation or forwards
				// into a tunnel, even on an indirect jump.
				let mut cursor = &mut host;
				for jump in Jumps::new(&self.rows).route(e)? {
					jump.check_resources()?;
					cursor["jump"] = jump_transport(jump);
					cursor = &mut cursor["jump"];
				}
			},
			"http" | "socks5" => {
				host["proxy"] =
					serde_json::json!({"kind":e.route,"host":e.proxy_host,"port":e.proxy_port});
				if !e.proxy_user.is_empty() {
					host["proxy"]["user"] = e.proxy_user.clone().into();
				}
			},
			"" => {},
			_ => return Err(CORRUPT.into()),
		}
		if !probe {
			if !e.forwards.is_empty() {
				host["forwards"] = serde_json::json!(&e.forwards);
			}
			if !e.login.is_empty() {
				host["login"] = serde_json::json!(&e.login);
			}
		}
		Ok(host)
	}

	fn catalog(
		&self,
		e: &Connection,
		client: PathBuf,
		host: serde_json::Value,
		command: &str,
	) -> Result<Vec<String>, String> {
		let prefix = if command.starts_with("credential-") {
			"credential"
		} else {
			"shell"
		};
		let catalog = self.dir.join(format!("{prefix}-{}.json", e.id));
		let data = serde_json::to_vec(&[host]).map_err(|_| IO)?;
		if read(&catalog, LIMIT)?.as_deref() != Some(data.as_slice()) {
			write(&catalog, &data)?;
		}
		Ok(vec![
			client.to_str().ok_or(LOCAL)?.to_owned(),
			"--expected-sha256".into(),
			stencil_encoding::hex::encode(&Sha256::digest(&data)),
			catalog.to_str().ok_or(LOCAL)?.to_owned(),
			e.id.clone(),
			command.into(),
		])
	}
}

/// Snapshot used while a user is reviewing a previously unknown target.
/// Include public key identities, never secret key bytes.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct RouteProof {
	pub(crate) hops: Vec<Connection>,
	keys:            Vec<Option<String>>,
}

impl RouteProof {
	fn capture(store: &Store, e: &Connection) -> Result<Self, String> {
		let hops = Jumps::new(&store.rows).route(e)?;
		let keys = hops
			.iter()
			.map(|j| rejoin::public_key(j))
			.collect::<Result<_, _>>()?;
		Ok(Self { hops: hops.into_iter().cloned().collect(), keys })
	}
}

/// One saved, unpinned route. A changed endpoint, jump profile or derived
/// catalog invalidates the prompt, even when the display name is unchanged.
pub(crate) struct FirstRoute {
	pub(crate) entry: Connection,
	pub(crate) argv:  Vec<String>,
	pub(crate) proof: RouteProof,
}

impl FirstRoute {
	// The catalog and route proof must describe the full saved profile.
	// Only the in-memory launch command can request a one-time omission.
	pub(crate) fn skip_login(&mut self) -> Result<(), String> {
		require(
			self.entry.can_skip_login()
				&& self.argv.get(1).is_some_and(|v| v == "--first-route")
				&& self.argv.last().is_some_and(|v| v == "shell"),
			STALE,
		)?;
		self.argv[1] = "--first-route-skip-login".into();
		Ok(())
	}

	pub(crate) fn start(entry: &Connection, files: bool) -> Result<Option<Self>, String> {
		if entry.id.is_empty() || entry.route.is_empty() {
			return Ok(None);
		}
		let store = Store::open(profile()?)?;
		if !store.interactive_route(entry) {
			return Ok(None);
		}
		Self::launch(&store, entry, &env::current_exe().map_err(|_| IO)?, files).map(Some)
	}

	fn launch(store: &Store, entry: &Connection, exe: &Path, files: bool) -> Result<Self, String> {
		store.unpinned(entry)?;
		require(store.interactive_route(entry), STALE)?;
		entry.check_resources()?;
		let mut host = store.launch_host(entry, false)?;
		// Only the fingerprint may differ when the helper reopens the catalog.
		if entry.remember {
			host["remember"] = true.into();
		}
		let command = if files { "files" } else { "shell" };
		let mut argv = store.catalog(entry, client(exe)?, host, command)?;
		argv.insert(1, "--first-route".into());
		let proof = RouteProof::capture(store, entry)?;
		Ok(Self { entry: entry.clone(), argv, proof })
	}

	fn check(&self, store: &Store, exe: &Path) -> Result<(), String> {
		store.unpinned(&self.entry)?;
		let path = store.dir.join(format!("shell-{}.json", self.entry.id));
		let [program, first, flag, hash, catalog, id, command] = self.argv.as_slice() else {
			return Err(STALE.into());
		};
		require(
			store.interactive_route(&self.entry)
				&& RouteProof::capture(store, &self.entry)? == self.proof
				&& client(exe)? == Path::new(program)
				&& (first == "--first-route"
					|| first == "--first-route-skip-login"
						&& command == "shell"
						&& self.entry.can_skip_login())
				&& flag == "--expected-sha256"
				&& path == Path::new(catalog)
				&& id == &self.entry.id
				&& matches!(command.as_str(), "shell" | "files")
				&& digest(&read(&path, LIMIT)?.ok_or(STALE)?) == *hash,
			STALE,
		)
	}

	pub(crate) fn current(&self) -> Result<(), String> {
		self.check(&Store::open(profile()?)?, &env::current_exe().map_err(|_| IO)?)
	}

	pub(crate) fn accept(&self, pin: String, live: impl FnOnce() -> bool) -> Result<String, String> {
		let store = Store::open(profile()?)?;
		self.commit(store, &env::current_exe().map_err(|_| IO)?, pin, live)
	}

	fn commit(
		&self,
		mut store: Store,
		exe: &Path,
		pin: String,
		live: impl FnOnce() -> bool,
	) -> Result<String, String> {
		self.check(&store, exe)?;
		require(valid_pin(&pin) && live(), STALE)?;
		let edited = Connection { fingerprint: pin, ..self.entry.clone() };
		let trusted = store.save_locked(Some(&self.entry), edited)?;
		let argv = store.prepare(&trusted, exe)?;
		let _ = store.record(&trusted.id);
		Ok(argv[2].clone())
	}
}

fn client(exe: &Path) -> Result<PathBuf, String> {
	bundled(exe, "ssh", "mint-ssh.exe")
}

pub(crate) fn bundled(exe: &Path, component: &str, name: &str) -> Result<PathBuf, String> {
	let bin = dunce::simplified(exe).parent().ok_or(LOCAL)?;
	let mut candidates = Vec::new();
	if let Some(target) = bin.parent()
		&& target.ends_with("target")
		&& let Some(root) = target.parent()
	{
		let builds = if bin.ends_with("release") {
			["release", "debug"]
		} else {
			["debug", "release"]
		};
		for build in builds {
			candidates.push(
				root
					.join("tools/mint")
					.join(component)
					.join("target")
					.join(build)
					.join(name),
			);
		}
	}
	candidates.push(bin.join(name));
	for path in candidates {
		local(&path)?;
		if path.is_file() {
			return Ok(path);
		}
	}
	Err(format!("未找到配套的 {name} / Missing bundled {name}"))
}

/// The independent ActiveX window belongs to the block's PowerShell process.
/// Never resolve the program, script or credentials from a project directory.
pub(crate) fn rdp(entry: &Connection) -> Result<Vec<String>, String> {
	use std::{ffi::OsString, os::windows::ffi::OsStringExt as _};

	use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

	let missing = stencil_i18n::tr!("mint_settings.rdp_missing");
	let mut buf = [0u16; 512];
	// SAFETY: buf has capacity for the advertised number of UTF-16 units.
	let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
	require(len > 0 && len < buf.len(), &missing)?;
	let shell = PathBuf::from(OsString::from_wide(&buf[..len]))
		.join("WindowsPowerShell")
		.join("v1.0")
		.join("powershell.exe");
	let exe = env::current_exe().map_err(|_| IO)?;
	rdp_args(&exe, &shell, entry)
}

fn rdp_args(exe: &Path, shell: &Path, entry: &Connection) -> Result<Vec<String>, String> {
	require(entry.kind == Kind::Rdp, STALE)?;
	entry.validate()?;
	let missing = stencil_i18n::tr!("mint_settings.rdp_missing");
	let script = dunce::simplified(exe)
		.parent()
		.and_then(Path::parent)
		.filter(|p| p.ends_with("target"))
		.and_then(Path::parent)
		.ok_or(missing.as_ref())?
		.join("tools/mint/Start-MintRdp.ps1");
	for path in [shell, &script] {
		local(path)?;
		require(path.is_file(), &missing)?;
	}
	Ok([
		shell.to_str().ok_or(LOCAL)?,
		"-NoProfile",
		"-NonInteractive",
		"-STA",
		"-File",
		script.to_str().ok_or(LOCAL)?,
		"-Server",
		&entry.host,
		"-Port",
		&entry.port.to_string(),
		"-Panel",
		"-Locale",
		&stencil_i18n::tr!("mint_settings.rdp_locale"),
	]
	.map(str::to_owned)
	.to_vec())
}

/// The device runs in the pane's PTY, with no shell, Surface, project script
/// or path lookup. Only the host and transport settings cross that boundary.
pub(crate) fn device(kind: Kind, preset: Option<&Connection>) -> Result<Vec<String>, String> {
	device_args(&env::current_exe().map_err(|_| IO)?, kind, preset)
}

fn device_args(exe: &Path, kind: Kind, preset: Option<&Connection>) -> Result<Vec<String>, String> {
	let mode = match kind {
		Kind::Serial => "serial",
		Kind::Tcp => "tcp",
		_ => return Err(STALE.into()),
	};
	let program = bundled(exe, "device", "mint-device.exe")?;
	let mut args = vec![program.to_str().ok_or(LOCAL)?.to_owned(), mode.into()];
	if let Some(entry) = preset {
		require(entry.kind == kind, STALE)?;
		entry.validate()?;
		args.push(entry.host.clone());
		if kind == Kind::Serial {
			args.extend([entry.baud.to_string(), "--frame".into(), entry.serial_frame().into()]);
			if !entry.flow.is_empty() {
				args.extend(["--flow".into(), entry.flow.clone()]);
			}
		} else {
			args.push(entry.port.to_string());
		}
		if entry.receive_ms != 0 {
			args.extend(["--receive-ms".into(), entry.receive_ms.to_string()]);
			return Ok(args);
		}
		if !entry.enter.is_empty() {
			args.extend(["--enter".into(), entry.enter.clone()]);
		}
		if !entry.backspace.is_empty() {
			args.extend(["--backspace".into(), entry.backspace.clone()]);
		}
		if entry.echo {
			args.push("--echo".into());
		}
	}
	Ok(args)
}

pub(crate) fn load() -> Result<Vec<Connection>, String> {
	records(&profile()?)
}

pub(crate) fn credential_saved(previous: &Connection) -> Result<bool, String> {
	let store = Store::open(profile()?)?;
	store.index(previous)?;
	store.credential(previous, VaultAction::Status)
}

pub(crate) fn save(
	previous: Option<&Connection>,
	edited: Connection,
	expected: &[Connection],
	secret: Option<Secret>,
) -> Result<Connection, String> {
	let mut store = Store::open(profile()?)?;
	if edited.route == "jump" {
		let hops = Jumps::new(&store.rows).route(&edited)?;
		require(hops.iter().copied().eq(expected.iter()), STALE)?;
		if !previous.is_some_and(|old| old.only_forgets(&edited)) {
			for hop in hops {
				hop.check_resources()?;
			}
		}
	}
	store.save_with_secret(previous, edited, secret)
}

/// Resolve the current snapshot when showing the impact. Delete independently
/// checks the old row and the entire remaining route graph under the store
/// lock.
pub(crate) fn delete_impact(previous: &Connection) -> Result<Vec<(String, String)>, String> {
	let store = Store::open(profile()?)?;
	store.index(previous)?;
	Ok(dependents(&store.rows, &previous.id)
		.map(|row| (row.name.clone(), format!("{} · {}", row.group, row.summary())))
		.collect())
}

pub(crate) fn delete(previous: &Connection) -> Result<(), String> {
	Store::open(profile()?)?.delete(previous)
}

pub(crate) fn library() -> Result<(Vec<Connection>, Vec<String>), String> {
	let store = Store::open(profile()?)?;
	let groups = explicit_groups(&store.dir)?;
	Ok((store.rows, groups))
}

pub(crate) fn create_group(path: &str) -> Result<(), String> {
	Store::open(profile()?)?.create_group(path)
}

pub(crate) fn delete_group(path: &str) -> Result<(), String> {
	Store::open(profile()?)?.delete_group(path)
}

pub(crate) fn move_group_checked(
	previous: &[Connection],
	from: &str,
	to: &str,
	explicit: &[String],
) -> Result<(), String> {
	Store::open(profile()?)?.move_group_checked(previous, from, to, explicit)
}

fn history(dir: &Path) -> Vec<String> {
	let Some(bytes) = read(&dir.join(RECENT), 4096).ok().flatten() else {
		return Vec::new();
	};
	let mut ids: Vec<String> = serde_json::from_slice(&bytes).unwrap_or_default();
	ids.retain(|id| id.len() == 32 && id.bytes().all(|ch| ch.is_ascii_hexdigit()));
	ids.truncate(RECENT_COUNT);
	ids
}

pub(crate) fn recent() -> Vec<String> {
	profile().map_or_else(|_| Vec::new(), |dir| history(&dir))
}

pub(crate) fn clear_recent() -> Result<(), String> {
	let store = Store::open(profile()?)?;
	write(&store.dir.join(RECENT), b"[]")
}

/// Only remember selected saved profiles. A history write failure should
/// neither block the connection nor replace an edited record.
pub(crate) fn remember(entry: &Connection) {
	if !entry.id.is_empty()
		&& let Ok(store) = profile().and_then(Store::open)
		&& store.index(entry).is_ok()
	{
		let _ = store.record(&entry.id);
	}
}

fn probe_command(entry: &Connection, exe: &Path) -> Result<Vec<String>, String> {
	let mut argv = vec![
		client(exe)?.to_str().ok_or(LOCAL)?.to_owned(),
		"--fingerprint".into(),
		entry.host.clone(),
		entry.port.to_string(),
	];
	if entry.timeout != 0 {
		argv.push(entry.timeout.to_string());
	}
	Ok(argv)
}

/// Pure validation for picker keystrokes. A temporary SSH shell accepts no
/// saved secrets or caller-provided trust and never creates a launch catalog.
pub(crate) fn quick(mut entry: Connection) -> Result<Connection, String> {
	require(
		entry.id.is_empty()
			&& !entry.remember
			&& entry.credential_revision.is_empty()
			&& entry.route.is_empty()
			&& entry.login.is_empty()
			&& entry.forwards.is_empty()
			&& entry.fingerprint.is_empty()
			&& match entry.kind {
				Kind::Ssh => {
					entry.password
						&& entry.user.len() <= 255
						&& !entry.interactive
						&& entry.identity.is_empty()
						&& !entry
							.user
							.chars()
							.any(|c| c.is_whitespace() || matches!(c, ':' | '@'))
				},
				Kind::Serial
				| Kind::Web
				| Kind::Tcp
				| Kind::Rdp
				| Kind::Shell
				| Kind::Cli
				| Kind::Wsl => true,
				Kind::Sftp | Kind::Sqlite => false,
			},
		"请检查临时连接 / Check the temporary connection",
	)?;
	entry.normalize();
	entry.validate()?;
	Ok(entry)
}

fn check_quick_host(entry: &Connection, rows: &[Connection]) -> Result<(), String> {
	let host = |h: &str| {
		h.parse::<IpAddr>().map_or_else(
			|_| h.trim_end_matches('.').to_ascii_lowercase(),
			|ip| ip.to_canonical().to_string(),
		)
	};
	let selected = host(&entry.host);
	require(
		!rows.iter().any(|old| {
			matches!(old.kind, Kind::Ssh | Kind::Sftp)
				&& old.port == entry.port
				&& host(&old.host) == selected
		}),
		"该主机已有配置，请使用保存的连接 / Use the existing profile for this server",
	)
}

pub(crate) fn quick_ssh(entry: &Connection, pin: Option<String>) -> Result<Vec<String>, String> {
	let mut entry = quick(entry.clone())?;
	require(entry.kind == Kind::Ssh, STALE)?;
	let exe = env::current_exe().map_err(|_| IO)?;
	let store = Store::open(profile()?)?;
	check_quick_host(&entry, &store.rows)?;
	let Some(pin) = pin else {
		return probe_command(&entry, &exe);
	};
	require(!pin.is_empty(), STALE)?;
	entry.fingerprint = pin;
	entry.validate()?;
	Ok(vec![
		client(&exe)?.to_str().ok_or(LOCAL)?.to_owned(),
		"--quick-shell".into(),
		entry.host,
		entry.port.to_string(),
		entry.user,
		entry.fingerprint,
	])
}

pub(crate) fn downloads() -> Result<PathBuf, String> {
	let root = profile()?;
	let downloads = root.parent().ok_or(PROFILE)?.join("Downloads");
	local(&downloads)?;
	fs::create_dir_all(&downloads).map_err(|_| IO)?;
	local(&downloads)?;
	Ok(downloads)
}

pub(crate) fn prepare(previous: &Connection) -> Result<(Vec<String>, bool), String> {
	let store = Store::open(profile()?)?;
	let args = store.prepare(previous, &env::current_exe().map_err(|_| IO)?)?;
	let interactive = previous.password || previous.prompt || store.interactive_route(previous);
	Ok((args, interactive))
}

pub(crate) fn ensure_current(entry: &Connection) -> Result<(), String> {
	Store::open(profile()?)?.ensure_current(entry)
}

pub(crate) fn probe_args(entry: &Connection) -> Result<(Vec<String>, RouteProof), String> {
	let store = Store::open(profile()?)?;
	let args = store.probe_args(entry, &env::current_exe().map_err(|_| IO)?)?;
	Ok((args, RouteProof::capture(&store, entry)?))
}

pub(crate) fn trust(
	entry: &Connection,
	pin: String,
	proof: &RouteProof,
) -> Result<Connection, String> {
	let store = Store::open(profile()?)?;
	require(RouteProof::capture(&store, entry)? == *proof, STALE)?;
	store.trust(entry, pin)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn fixture(root: &Path) -> Connection {
		let key = PrivateKey::ed25519("local fixture").unwrap();
		let path = root.join("测试 identity");
		fs::write(&path, key.to_openssh()).unwrap();
		Connection {
			name: "开发板".into(),
			group: "设备/测试".into(),
			host: "127.0.0.1".into(),
			port: 22,
			user: "tester".into(),
			identity: path.to_str().unwrap().into(),
			fingerprint: key.public().fingerprint(),
			..Connection::default()
		}
	}

	#[test]
	fn skip_once_requires_saved_ssh_with_steps() {
		let mut entry = Connection {
			kind: Kind::Ssh,
			login: vec![LoginStep { send: "pwd".into(), ..Default::default() }],
			..Connection::default()
		};
		assert!(!entry.can_skip_login());
		entry.id = "a".repeat(32);
		assert!(entry.can_skip_login());
		entry.kind = Kind::Sftp;
		assert!(!entry.can_skip_login());
		entry.kind = Kind::Ssh;
		entry.login.clear();
		assert!(!entry.can_skip_login());
	}

	#[test]
	fn pinned_jump_survives_rename_and_is_bound_to_probe_and_launch() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		fs::create_dir_all(&dir).unwrap();
		let open = || Store::open(dir.clone()).unwrap();
		let base = Connection {
			id: "b".repeat(32),
			login: vec![LoginStep { send: "pwd".into(), ..Default::default() }],
			..fixture(root.path())
		};
		let old = dir.join("entries-v4.json");
		let mut row = serde_json::json!(&base);
		for k in ["login", "proxy_port"] {
			row.as_object_mut().unwrap().remove(k);
		}
		let bytes = serde_json::to_vec(&[row]).unwrap();
		fs::write(&old, &bytes).unwrap();
		let old_row = open().rows.remove(0);
		let jump = open().save(Some(&old_row), base).unwrap();
		assert_eq!(fs::read(old).unwrap(), bytes);
		let entry = open()
			.save(None, Connection {
				name: "via".into(),
				route: "jump".into(),
				jump: jump.id.clone(),
				password: true,
				fingerprint: String::new(),
				port: 2022,
				..jump.clone()
			})
			.unwrap();
		assert!(open().delete(&jump).is_err());
		assert_eq!(dependents(&open().rows, &jump.id).next(), Some(&entry));
		assert!(
			open()
				.save(Some(&jump), Connection { port: 42, ..jump.clone() })
				.is_err()
		);
		let jump = open()
			.save(Some(&jump), Connection { name: "renamed".into(), ..jump.clone() })
			.unwrap();
		assert_eq!(dependents(&open().rows, &jump.id).next(), Some(&entry));
		assert!(dependents(&open().rows, &jump.name).next().is_none());
		let exe = root.path().join("target/debug/tern.exe");
		let client = root.path().join("tools/mint/ssh/target/debug/mint-ssh.exe");
		fs::create_dir_all(exe.parent().unwrap()).unwrap();
		fs::create_dir_all(client.parent().unwrap()).unwrap();
		fs::write(client, []).unwrap();
		let args = open().probe_args(&entry, &exe).unwrap();
		assert_eq!(args[5], "probe");
		let catalog = |args: &[String]| {
			serde_json::from_slice::<serde_json::Value>(&fs::read(&args[3]).unwrap()).unwrap()[0]
				.clone()
		};
		let probe = catalog(&args);
		assert!(probe.get("login").is_none() && probe["jump"].get("login").is_none());
		assert_eq!(probe["jump"]["id"], jump.id);
		assert!(open().prepare(&entry, &exe).is_err());
		let pinned = open().trust(&entry, jump.fingerprint.clone()).unwrap();
		let launch = catalog(&open().prepare(&pinned, &exe).unwrap());
		assert_eq!(launch["jump"], probe["jump"]);
		assert_eq!(launch["login"][0]["send"], "pwd");
		open().delete(&pinned).unwrap();
		open().delete(&jump).unwrap();
	}

	#[test]
	fn double_jump_checks_dependencies_and_carries_only_transport() {
		let root = tempfile::tempdir().unwrap();
		let open = || Store::open(root.path().join("profile")).unwrap();
		let exe = root.path().join("tern.exe");
		fs::write(exe.with_file_name("mint-ssh.exe"), []).unwrap();
		let base = fixture(root.path());
		let outer = open()
			.save(None, Connection {
				name: "outer".into(),
				password: true,
				remember: true,
				login: vec![LoginStep { send: "pwd".into(), ..Default::default() }],
				forwards: vec![Forward {
					direction: "local".into(),
					listen:    3010,
					host:      "127.0.0.1".into(),
					port:      22,
				}],
				..base.clone()
			})
			.unwrap();
		let inner = open()
			.save(None, Connection {
				name: "inner".into(),
				port: 2222,
				route: "jump".into(),
				jump: outer.id.clone(),
				..base.clone()
			})
			.unwrap();
		let target = open()
			.save(None, Connection {
				name: "target".into(),
				port: 2223,
				route: "jump".into(),
				jump: inner.id.clone(),
				fingerprint: String::new(),
				..base.clone()
			})
			.unwrap();
		assert!(open().interactive_route(&target));
		let catalog = open().launch_host(&target, false).unwrap();
		assert_eq!(catalog["jump"]["id"], inner.id);
		let hop = &catalog["jump"]["jump"];
		assert_eq!(hop["id"], outer.id);
		for field in ["forwards", "remember", "login"] {
			assert!(hop.get(field).is_none());
		}
		let pending = FirstRoute::launch(&open(), &target, &exe, true).unwrap();
		{
			let mut store = open();
			assert!(pending.check(&store, &exe).is_ok());
			let edited = store.rows.iter_mut().find(|e| e.id == outer.id).unwrap();
			edited.name = "new name".into();
			assert!(pending.check(&store, &exe).is_err());
		}
		let other = open()
			.save(None, Connection { name: "other".into(), port: 2224, ..base.clone() })
			.unwrap();
		assert!(
			open()
				.save(Some(&inner), Connection { jump: other.id, ..inner.clone() })
				.is_err()
		);
		let rows = [outer.clone(), inner.clone(), Connection {
			fingerprint: base.fingerprint,
			..target.clone()
		}];
		let index = Jumps::new(&rows);
		assert!(index.path("", &target.id).is_err());
		assert!(index.path(&outer.id, &inner.id).is_err());
		assert!(index.path("", &inner.id).is_ok());
	}

	#[test]
	fn first_route_requires_the_original_catalog_and_live_confirmation() {
		let root = tempfile::tempdir().unwrap();
		let open = || Store::open(root.path().join("test profile")).unwrap();
		let exe = root.path().join("tern.exe");
		fs::write(exe.with_file_name("mint-ssh.exe"), []).unwrap();
		let base = fixture(root.path());
		let pin = base.fingerprint.clone();
		let target = open()
			.save(None, Connection {
				fingerprint: String::new(),
				route: "socks5".into(),
				proxy_user: "relay".into(),
				proxy_host: "127.0.0.1".into(),
				proxy_port: 1080,
				password: true,
				remember: true,
				login: vec![LoginStep { send: "pwd".into(), ..Default::default() }],
				..base
			})
			.unwrap();
		let mut once = FirstRoute::launch(&open(), &target, &exe, false).unwrap();
		let regular = once.argv.clone();
		once.skip_login().unwrap();
		assert_eq!(once.argv[1], "--first-route-skip-login");
		assert_eq!(once.argv[2..], regular[2..]);
		once.check(&open(), &exe).unwrap();
		once.argv[6] = "files".into();
		assert!(once.check(&open(), &exe).is_err());
		let mut route = FirstRoute::launch(&open(), &target, &exe, true).unwrap();
		assert!(route.skip_login().is_err());
		assert_eq!(route.argv[1], "--first-route");
		assert_eq!(route.argv[6], "files");
		let catalog = &route.argv[4];
		let bytes = fs::read(catalog).unwrap();
		let mut original: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
		assert_eq!(original[0]["remember"], true);
		assert_eq!(original[0]["login"][0]["send"], "pwd");
		assert!(route.commit(open(), &exe, pin.clone(), || false).is_err());
		fs::write(catalog, b"[]").unwrap();
		assert!(route.commit(open(), &exe, pin.clone(), || true).is_err());
		assert_eq!(open().rows, [target.clone()]);
		fs::write(catalog, bytes).unwrap();
		let digest = route.commit(open(), &exe, pin.clone(), || true).unwrap();
		let saved = fs::read(catalog).unwrap();
		assert_eq!(digest, stencil_encoding::hex::encode(&Sha256::digest(&saved)));
		original[0]["fingerprint"] = pin.into();
		assert_eq!(serde_json::from_slice::<serde_json::Value>(&saved).unwrap(), original);
		assert!(route.check(&open(), &exe).is_err());
	}

	#[test]
	fn interactive_routes_require_route_prompts_without_inheriting_secrets() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let exe = root.path().join("tern.exe");
		fs::write(exe.with_file_name("mint-ssh.exe"), []).unwrap();
		let base = fixture(root.path());
		let gateway = open()
			.save(None, Connection {
				name: "Gateway".into(),
				password: true,
				remember: true,
				login: vec![LoginStep { send: "pwd".into(), ..Default::default() }],
				..base.clone()
			})
			.unwrap();
		assert!(gateway.can_be_jump());
		let target = open()
			.save(None, Connection {
				route: "jump".into(),
				jump: gateway.id.clone(),
				fingerprint: String::new(),
				..base.clone()
			})
			.unwrap();
		let catalog = |args: &[String]| {
			serde_json::from_slice::<serde_json::Value>(&fs::read(&args[3]).unwrap()).unwrap()[0]
				.clone()
		};
		let args = open().probe_args(&target, &exe).unwrap();
		assert_eq!(args[5], "probe-route");
		let route = catalog(&args);
		assert_eq!(route["jump"]["auth"], "password");
		for field in ["remember", "login", "password"] {
			assert!(route["jump"].get(field).is_none());
		}
		assert!(open().interactive_route(&target));
		let first = FirstRoute::launch(&open(), &target, &exe, false).unwrap();
		assert_eq!(first.argv[6], "shell");
		let mut renamed = gateway.clone();
		renamed.name = "Renamed".into();
		open().save(Some(&gateway), renamed).unwrap();
		assert!(first.check(&open(), &exe).is_err());
		let target = open().trust(&target, base.fingerprint.clone()).unwrap();
		assert_eq!(catalog(&open().prepare(&target, &exe).unwrap())["jump"], route["jump"]);
		let mut previous = target;
		for kind in ["http", "socks5"] {
			let mut proxy = previous.clone();
			proxy.route = kind.into();
			proxy.proxy_host = "proxy.example".into();
			proxy.proxy_port = 1080;
			proxy.proxy_user = "alice".into();
			proxy.fingerprint.clear();
			let entry = open().save(Some(&previous), proxy).unwrap();
			let args = open().probe_args(&entry, &exe).unwrap();
			assert_eq!(args[5], "probe-route");
			assert_eq!(catalog(&args)["proxy"]["user"], "alice");
			assert!(open().interactive_route(&entry));
			previous = entry;
		}
		let direct = open()
			.save(Some(&previous), Connection { route: String::new(), ..previous.clone() })
			.unwrap();
		assert!(direct.proxy_user.is_empty());
		assert!(!open().interactive_route(&direct));
		for invalid in [" bad", "bad ", "u:p", "u\rv", &"x".repeat(256)] {
			assert!(!valid_proxy_user(invalid));
		}
	}

	#[test]
	fn invalid_routes_duplicate_binds_and_multiline_steps_fail_closed() {
		let root = tempfile::tempdir().unwrap();
		let base = fixture(root.path());
		let rule = Forward {
			direction: "local".into(),
			listen:    8022,
			host:      "localhost".into(),
			port:      22,
		};
		let mut row = Connection {
			route: "http".into(),
			proxy_host: "localhost".into(),
			proxy_port: 8080,
			forwards: vec![rule.clone()],
			..base
		};
		assert!(row.validate().is_ok());
		row.forwards.push(rule);
		assert!(row.validate().is_err());
		row.forwards[1].direction = "remote".into();
		assert!(row.validate().is_ok());
		row.forwards.push(Forward {
			direction: "dynamic".into(),
			listen: 8022,
			..Default::default()
		});
		assert!(row.validate().is_err());
		row.forwards[2].listen = 1080;
		assert!(row.validate().is_ok());
		row.forwards[2].host = "localhost".into();
		assert!(row.validate().is_err());
		row.forwards.pop();
		row.login.push(LoginStep {
			expect: "$".into(),
			send: "date\nexit".into(),
			..Default::default()
		});
		assert!(row.validate().is_err());
		row.login.clear();
		row.proxy_port = 0;
		assert!(row.validate().is_err());
		row.route = "invalid".into();
		assert!(row.validate().is_err());
		row.kind = Kind::Web;
		row.normalize();
		assert!(row.route.is_empty() && row.forwards.is_empty() && row.proxy_host.is_empty());
	}

	#[test]
	fn first_mutation_imports_legacy_keys_and_leaves_the_old_file_untouched() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().to_owned();
		let legacy = dir.join("entries.json");
		let entry = Connection { id: "1".repeat(32), keepalive: 30, ..fixture(&dir) };
		let bytes = serde_json::to_vec(&serde_json::json!([{
			"id": entry.id, "group": entry.group, "name": entry.name,
			"host": entry.host, "port": entry.port, "user": entry.user,
			"identity": entry.identity, "fingerprint": entry.fingerprint, "prompt": false,
		}]))
		.unwrap();
		fs::write(&legacy, &bytes).unwrap();
		assert_eq!(records(&dir).unwrap(), [entry.clone()]);
		assert!(!dir.join(ENTRIES).exists());
		let sftp = Store::open(dir.clone())
			.unwrap()
			.save(None, Connection {
				kind: Kind::Sftp,
				prompt: true,
				password: true,
				fingerprint: String::new(),
				..entry.clone()
			})
			.unwrap();
		assert!(!sftp.prompt && !sftp.password);
		assert_eq!(sftp.identity, entry.identity);
		assert_eq!(records(&dir).unwrap(), [entry.clone(), sftp.clone()]);
		let exe = dir.join("tern.exe");
		fs::write(dir.join("mint-ssh.exe"), []).unwrap();
		assert!(
			Store::open(dir.clone())
				.unwrap()
				.prepare(&sftp, &exe)
				.is_err()
		);
		let sftp = Store::open(dir.clone())
			.unwrap()
			.trust(&sftp, entry.fingerprint.clone())
			.unwrap();
		let args = Store::open(dir.clone())
			.unwrap()
			.prepare(&sftp, &exe)
			.unwrap();
		assert_eq!(args[4], sftp.id);
		Store::open(dir.clone()).unwrap().delete(&entry).unwrap();
		assert_eq!(records(&dir).unwrap(), [sftp]);
		assert_eq!(fs::read(legacy).unwrap(), bytes);
		fs::write(dir.join(ENTRIES), b"[").unwrap();
		assert_eq!(records(&dir).unwrap_err(), CORRUPT);
	}

	#[test]
	fn vault_scope_is_explicit_and_bound_to_the_authenticated_host() {
		let root = tempfile::tempdir().unwrap();
		let mut e =
			Connection { password: true, remember: true, id: "1".repeat(32), ..fixture(root.path()) };
		e.normalize();
		assert!(e.has_vault_scope());
		assert_eq!(transport(&e)["remember"], true);
		assert!(e.same_vault(&Connection { name: "renamed".into(), ..e.clone() }));
		for v in [
			Connection { user: "another".into(), ..e.clone() },
			Connection { port: 2222, ..e.clone() },
			Connection { remember: false, ..e.clone() },
			Connection { interactive: true, ..e.clone() },
			Connection { fingerprint: String::new(), ..e.clone() },
			Connection { id: "2".repeat(32), ..e.clone() },
		] {
			assert!(!e.same_vault(&v));
		}
		e.fingerprint.clear();
		assert!(transport(&e).get("remember").is_none());
		assert!(quick(e).is_err());
		let old: LoginStep = serde_json::from_str(r#"{"send":"pwd"}"#).unwrap();
		assert!(!old.regex && !old.optional && old.timeout == 0);
		assert!(!LoginStep { regex: true, expect: "a*".into(), ..old }.valid_pattern());
	}

	#[test]
	fn rdp_v8_preserves_v7_and_never_falls_back_on_a_broken_newer_catalog() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profiles");
		fs::create_dir_all(&dir).unwrap();
		let open = || Store::open(dir.clone()).unwrap();
		let old = Connection { id: "f".repeat(32), ..fixture(root.path()) };
		let bytes = serde_json::to_vec(&[&old]).unwrap();
		write(&dir.join("entries-v7.json"), &bytes).unwrap();
		write(&dir.join("groups-v7.json"), br#"["Lab"]"#).unwrap();
		assert_eq!(open().rows, [old.clone()]);
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab"]);
		assert!(!dir.join(ENTRIES).exists() && !dir.join(GROUPS).exists());
		let rdp = open()
			.save(None, Connection {
				kind: Kind::Rdp,
				group: "Lab".into(),
				name: "Host".into(),
				host: "lab.invalid".into(),
				port: 3390,
				..fixture(root.path())
			})
			.unwrap();
		assert!(rdp.user.is_empty() && rdp.identity.is_empty() && rdp.fingerprint.is_empty());
		assert_eq!(rdp.summary(), "RDP · lab.invalid:3390");
		open().create_group("Other").unwrap();
		assert_eq!(fs::read(dir.join("entries-v7.json")).unwrap(), bytes);
		assert_eq!(fs::read(dir.join("groups-v7.json")).unwrap(), br#"["Lab"]"#);
		assert_eq!(open().rows, [old, rdp]);
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab", "Other"]);
		write(&dir.join(ENTRIES), b"bad").unwrap();
		write(&dir.join(GROUPS), b"bad").unwrap();
		assert!(Store::open(dir.clone()).is_err() && explicit_groups(&dir).is_err());
		assert_eq!(fs::read(dir.join(ENTRIES)).unwrap(), b"bad");
		assert_eq!(fs::read(dir.join(GROUPS)).unwrap(), b"bad");
	}

	#[test]
	fn rdp_uses_the_bundled_script_and_an_explicit_target_only() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("kit with spaces");
		let exe = dir.join("target/debug/tern.exe");
		let script = dir.join("tools/mint/Start-MintRdp.ps1");
		let shell = dir.join("powershell.exe");
		let mut row = Connection {
			kind: Kind::Rdp,
			name: "demo".into(),
			host: "lab.invalid".into(),
			port: 3389,
			..Connection::default()
		};
		row.normalize();
		assert!(rdp_args(&exe, &shell, &row).is_err());
		fs::create_dir_all(script.parent().unwrap()).unwrap();
		fs::write(&script, []).unwrap();
		fs::write(&shell, []).unwrap();
		let args = rdp_args(&exe, &shell, &row).unwrap();
		assert_eq!(&args[..12], [
			shell.to_str().unwrap(),
			"-NoProfile",
			"-NonInteractive",
			"-STA",
			"-File",
			script.to_str().unwrap(),
			"-Server",
			"lab.invalid",
			"-Port",
			"3389",
			"-Panel",
			"-Locale"
		]);
		for host in [
			"127.1",
			"0177.0.0.1",
			"0x7f000001",
			"::1",
			"-Command",
			"x;y",
			"user@server",
			"a:80",
			"lab.invalid/",
		] {
			row.host = host.to_string();
			assert!(rdp_args(&exe, &shell, &row).is_err(), "{host}");
		}
	}

	#[test]
	fn v5_password_profiles_survive_upgrade_and_group_recovery() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		fs::create_dir_all(&dir).unwrap();
		let open = || Store::open(dir.clone()).unwrap();
		let mut old = fixture(root.path());
		old.id = "1".repeat(32);
		old.password = true;
		old.group = "Lab".into();
		old.normalize();
		let mut row = serde_json::json!(&old);
		row.as_object_mut().unwrap().remove("remember");
		row["login"] = serde_json::json!([{"send":"pwd","expect":"ready"}]);
		let bytes = serde_json::to_vec(&[row]).unwrap();
		write(&dir.join(OLD_ENTRIES), &bytes).unwrap();
		let moved = br#"["New"]"#;
		write(&dir.join(OLD_GROUPS), moved).unwrap();
		let pending = GroupMove {
			before:      vec!["Lab".into()],
			moved:       digest(moved),
			old_entries: Some(digest(&bytes)),
			new_entries: "uncommitted".into(),
		};
		write(&dir.join("groups-move.json"), &serde_json::to_vec(&pending).unwrap()).unwrap();
		let previous = open().rows.remove(0);
		assert!(!previous.remember && !previous.login[0].regex);
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab"]);
		assert!(!dir.join(ENTRIES).exists());
		let mut updated = previous.clone();
		updated.remember = true;
		updated.login[0].regex = true;
		updated.login[0].timeout = 5;
		let saved = open().save(Some(&previous), updated).unwrap();
		assert_eq!(open().rows, [saved]);
		open().create_group("Boards").unwrap();
		assert_eq!(fs::read(dir.join(OLD_ENTRIES)).unwrap(), bytes);
		assert_eq!(fs::read(dir.join(OLD_GROUPS)).unwrap(), br#"["Lab"]"#);
	}

	#[test]
	fn dynamic_forwards_keep_v9_readable_and_recover_its_group_move_before_import() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		fs::create_dir_all(&dir).unwrap();
		let open = || Store::open(dir.clone()).unwrap();
		let mut previous = fixture(root.path());
		previous.id = "1".repeat(32);
		previous.group = "Lab".into();
		previous.normalize();
		let bytes = serde_json::to_vec(&[&previous]).unwrap();
		write(&dir.join("entries-v9.json"), &bytes).unwrap();
		let moved = br#"["New"]"#;
		write(&dir.join("groups-v9.json"), moved).unwrap();
		let pending = GroupMove {
			before:      vec!["Lab".into()],
			moved:       digest(moved),
			old_entries: Some(digest(&bytes)),
			new_entries: "uncommitted".into(),
		};
		write(&dir.join("groups-move-v9.json"), &serde_json::to_vec(&pending).unwrap()).unwrap();
		assert_eq!(open().rows, [previous.clone()]);
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab"]);
		assert!(!dir.join("groups-move-v9.json").exists());
		assert!(!dir.join(ENTRIES).exists() && !dir.join(GROUPS).exists());
		let mut edited = previous.clone();
		edited.forwards.push(Forward {
			direction: "dynamic".into(),
			listen: 1080,
			..Default::default()
		});
		let saved = open().save(Some(&previous), edited).unwrap();
		open().create_group("Serial").unwrap();
		assert_eq!(open().rows, [saved]);
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab", "Serial"]);
		assert_eq!(fs::read(dir.join("entries-v9.json")).unwrap(), bytes);
		assert_eq!(fs::read(dir.join("groups-v9.json")).unwrap(), br#"["Lab"]"#);
		// A corrupt current file must not silently revive the older snapshot.
		write(&dir.join(ENTRIES), b"[").unwrap();
		assert!(Store::open(dir).is_err());
	}

	#[test]
	fn password_launch_requires_a_pin_confirmed_for_this_snapshot() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let exe = root.path().join("tern.exe");
		let client = exe.with_file_name("mint-ssh.exe");
		fs::write(&client, []).unwrap();
		let mut entry = fixture(root.path());
		let pin = std::mem::take(&mut entry.fingerprint);
		fs::remove_file(&entry.identity).unwrap();
		entry.keepalive = 30;
		entry.password = true;
		entry.prompt = true;
		let saved = open().save(None, entry).unwrap();
		assert!(saved.identity.is_empty() && !saved.prompt && saved.password);
		let data = fs::read(dir.join(ENTRIES)).unwrap();
		let mut rows: serde_json::Value = serde_json::from_slice(&data).unwrap();
		assert_eq!(rows[0]["password"], true);
		rows[0]["password"] = "invalid string".into();
		assert!(serde_json::from_value::<Vec<Connection>>(rows).is_err());
		assert!(open().prepare(&saved, &exe).is_err());
		let argv = open().probe_args(&saved, &exe).unwrap();
		assert_eq!(Path::new(&argv[0]), client);
		assert_eq!(&argv[1..], ["--fingerprint", "127.0.0.1", "22"]);
		assert!(open().trust(&saved, String::new()).is_err());
		assert!(open().trust(&saved, "invalid".into()).is_err());
		let changed = open()
			.save(Some(&saved), Connection { port: 2222, ..saved.clone() })
			.unwrap();
		assert_eq!(open().trust(&saved, pin.clone()).unwrap_err(), STALE);
		assert_eq!(open().probe_args(&saved, &exe).unwrap_err(), STALE);
		let trusted = open().trust(&changed, pin.clone()).unwrap();
		assert!(open().trust(&trusted, pin.clone()).is_err());
		assert_eq!(open().ensure_current(&changed).unwrap_err(), STALE);
		let launch = open().prepare(&trusted, &exe).unwrap();
		let data = fs::read(&launch[3]).unwrap();
		let catalog: serde_json::Value = serde_json::from_slice(&data).unwrap();
		assert_eq!(
			catalog,
			serde_json::json!([{
				"id": saved.id, "group": "manager", "host": saved.host, "port": 2222, "user": saved.user,
				"auth": "password", "identity": "", "prompt": false, "fingerprint": pin,
			}])
		);
	}

	#[test]
	fn devices_and_web_validate_endpoints_and_drop_hidden_ssh_fields() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let entry = Connection { prompt: true, password: true, ..fixture(root.path()) };
		let save = |kind, host: &str, port, baud| {
			open().save(None, Connection { kind, host: host.into(), port, baud, ..entry.clone() })
		};
		for (host, baud) in
			[("COM0", 50), ("COM01", 50), ("COM10000", 50), ("COM3", 49), ("COM3", 4_000_001)]
		{
			assert!(save(Kind::Serial, host, 22, baud).is_err());
		}
		let serial = save(Kind::Serial, "com9999", 22, 4_000_000).unwrap();
		assert_eq!(serial.host, "COM9999");
		assert_eq!(serial.serial_frame(), "8N1");
		let mut framed = Connection { frame: "7e2".into(), flow: "rtscts".into(), ..serial.clone() };
		framed.normalize();
		framed.validate().unwrap();
		assert!(framed.summary().contains("7E2 · RTS/CTS"));
		for value in ["4E2", "8X1", "7N0", "8N1 extra"] {
			assert!(
				Connection { frame: value.into(), ..framed.clone() }
					.validate()
					.is_err()
			);
		}
		assert!(
			Connection { flow: "bad".into(), ..framed }
				.validate()
				.is_err()
		);
		assert_eq!(serial.port, 0);
		assert_eq!(serial.baud, 4_000_000);
		assert!(
			serial.user.is_empty() && serial.identity.is_empty() && serial.fingerprint.is_empty()
		);
		assert!(!serial.prompt && !serial.password);
		assert!(open().probe_args(&serial, root.path()).is_err());
		for (host, port) in [("example.org", 80), ("127.1", 80), ("::1", 0), ("fe80::1%2", 22)] {
			assert!(save(Kind::Tcp, host, port, 0).is_err());
		}
		let tcp = save(Kind::Tcp, "::1", 8080, 9600).unwrap();
		assert_eq!(tcp.baud, 0);
		assert!(tcp.summary().contains("[::1]:8080"));
		for address in [
			"file:///C:/demo",
			"https://user:pass@example.org/",
			"https://@example.org",
			"http:///host",
			"http:host",
			"https://example.org:65536",
			"http://a\nb",
		] {
			assert!(save(Kind::Web, address, 0, 0).is_err());
		}
		let web = save(Kind::Web, "https://example.org/a?q=2#home", 22, 9600).unwrap();
		assert_eq!(web.port, 0);
		assert_eq!(records(&dir).unwrap(), [serial, tcp, web]);
	}

	#[test]
	fn device_profiles_use_the_bundled_terminal_and_only_transport_arguments() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().to_owned();
		let open = || Store::open(dir.clone()).unwrap();
		let exe = dir.join("target/debug/tern.exe");
		let device = dir.join("tools/mint/device/target/debug/mint-device.exe");
		assert!(device_args(&exe, Kind::Serial, None).is_err());
		fs::create_dir_all(device.parent().unwrap()).unwrap();
		fs::write(&device, []).unwrap();
		let legacy = dir.join("entries-v3.json");
		let bytes = serde_json::to_vec(&serde_json::json!([{
			"id":"b".repeat(32), "kind":"serial","name":"Console","group":"TTL","host":"COM17",
			"user":"","port":0,"baud":115200,"frame":"7E2","flow":"rtscts",
			"prompt":false,"identity":"","fingerprint":"","note":"local only"
		}]))
		.unwrap();
		fs::write(&legacy, &bytes).unwrap();
		let old = records(&dir).unwrap().pop().unwrap();
		let argv = device_args(&exe, Kind::Serial, Some(&old)).unwrap();
		assert_eq!(Path::new(&argv[0]), device);
		assert_eq!(&argv[1..], ["serial", "COM17", "115200", "--frame", "7E2", "--flow", "rtscts"]);
		assert_eq!(&device_args(&exe, Kind::Serial, None).unwrap()[1..], ["serial"]);
		let mut passive = Connection { receive_ms: 250, ..old.clone() };
		assert!(device_args(&exe, Kind::Serial, Some(&passive)).is_err(), "flow control");
		passive.normalize();
		let args = device_args(&exe, Kind::Serial, Some(&passive)).unwrap();
		assert_eq!(&args[1..], [
			"serial",
			"COM17",
			"115200",
			"--frame",
			"7E2",
			"--receive-ms",
			"250"
		]);
		passive.echo = true;
		assert!(device_args(&exe, Kind::Serial, Some(&passive)).is_err());
		passive.echo = false;
		passive.receive_ms = 9;
		assert!(device_args(&exe, Kind::Serial, Some(&passive)).is_err());
		assert!(device_args(&exe, Kind::Tcp, Some(&old)).is_err());
		let saved = open()
			.save(Some(&old), Connection {
				enter: "crlf".into(),
				backspace: "del".into(),
				echo: true,
				..old.clone()
			})
			.unwrap();
		assert_eq!(records(&dir).unwrap(), [saved.clone()]);
		assert_eq!(fs::read(&legacy).unwrap(), bytes);
		assert_eq!(&device_args(&exe, Kind::Serial, Some(&saved)).unwrap()[8..], [
			"--enter",
			"crlf",
			"--backspace",
			"del",
			"--echo"
		]);
		let tcp = open()
			.save(None, Connection {
				kind: Kind::Tcp,
				host: "::1".into(),
				port: 8023,
				..saved.clone()
			})
			.unwrap();
		assert_eq!(&device_args(&exe, Kind::Tcp, Some(&tcp)).unwrap()[1..], [
			"tcp",
			"::1",
			"8023",
			"--enter",
			"crlf",
			"--backspace",
			"del",
			"--echo"
		]);
		for invalid in [Connection { enter: "auto".into(), ..tcp.clone() }, Connection {
			backspace: "--echo".into(),
			..tcp.clone()
		}] {
			assert!(open().save(Some(&tcp), invalid).is_err());
		}
		let web = open()
			.save(Some(&tcp), Connection {
				kind: Kind::Web,
				host: "https://example.org/".into(),
				..tcp.clone()
			})
			.unwrap();
		assert!(!web.echo && web.enter.is_empty() && web.backspace.is_empty());
	}

	#[test]
	fn explicit_empty_paths_survive_reopen_and_only_leaves_can_be_deleted() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		for invalid in ["", " ", " Lab", "Lab//A", "Lab/..", r"Lab\A", "1/2/3/4/5/6/7/8/9", UNGROUPED]
		{
			assert!(open().create_group(invalid).is_err());
		}
		assert!(open().create_group(&"长".repeat(129)).is_err());
		open().create_group("Lab").unwrap();
		open().create_group("Lab/空").unwrap();
		assert!(open().create_group("lab").is_err());
		assert!(open().delete_group("Lab").is_err());
		assert!(open().delete_group(UNGROUPED).is_err());
		assert!(open().move_group(&[], "Lab", "Lab/空").is_err());
		assert!(open().move_group(&[], "Lab", "lab/Empty").is_err());
		assert!(open().move_group(&[], "Lab", "1/2/3/4/5/6/7/8").is_err());
		open().move_group(&[], "Lab", "新组/设备").unwrap();
		assert_eq!(explicit_groups(&dir).unwrap(), ["新组/设备", "新组/设备/空"]);
		assert!(open().delete_group("新组").is_err());
		assert!(open().delete_group("Lab/空").is_err());
		open().delete_group("新组/设备/空").unwrap();
		open().delete_group("新组/设备").unwrap();
		assert!(explicit_groups(&dir).unwrap().is_empty());
		assert!(!dir.join(ENTRIES).exists());
	}

	#[test]
	fn malformed_group_files_are_preserved_without_hiding_connections() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let saved = open().save(None, fixture(root.path())).unwrap();
		for data in [r#"["Lab","lab"]"#, r#"["bad//name"]"#, "[] trailing"] {
			fs::write(dir.join(GROUPS), data).unwrap();
			assert!(open().create_group("New").is_err());
			assert!(open().delete_group("Lab").is_err());
			assert!(
				open()
					.move_group(std::slice::from_ref(&saved), "设备", "New")
					.is_err()
			);
			assert_eq!(fs::read_to_string(dir.join(GROUPS)).unwrap(), data);
			assert_eq!(records(&dir).unwrap(), [saved.clone()]);
		}
	}

	#[test]
	fn group_moves_check_both_snapshots_and_preserve_unrelated_paths() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		open().create_group("Lab").unwrap();
		let saved = open()
			.save(None, Connection { group: "Lab/Sub".into(), ..fixture(root.path()) })
			.unwrap();
		let rows = records(&dir).unwrap();
		let old = explicit_groups(&dir).unwrap();
		assert!(open().delete_group("Lab").is_err());
		assert!(open().create_group("Lab/Sub").is_err());
		open().create_group("Lab/Empty").unwrap();
		assert_eq!(
			open()
				.move_group_checked(&rows, "Lab", "New", &old)
				.unwrap_err(),
			STALE
		);
		let explicit = explicit_groups(&dir).unwrap();
		assert_eq!(
			open()
				.move_group_checked(&[], "Lab", "New", &explicit)
				.unwrap_err(),
			STALE
		);
		open().create_group("Lab2").unwrap();
		assert!(
			open()
				.move_group_checked(&rows, "Lab", "lab2", &explicit)
				.is_err()
		);
		assert_eq!(records(&dir).unwrap(), rows);
		open()
			.move_group_checked(&rows, "Lab", "New", &explicit)
			.unwrap();
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab2", "New", "New/Empty"]);
		let moved = Connection { group: "New/Sub".into(), ..saved.clone() };
		assert_eq!(records(&dir).unwrap(), [moved.clone()]);
		assert!(open().delete(&saved).is_err());
		open().delete(&moved).unwrap();
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab2", "New", "New/Empty"]);
		assert!(!dir.join(GROUP_MOVE).exists());
	}

	#[test]
	fn failed_entry_replacement_restores_explicit_groups_and_keeps_rows() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		open().create_group("设备").unwrap();
		open().save(None, fixture(root.path())).unwrap();
		let rows = records(&dir).unwrap();
		// Permit reads but temporarily prevent replacing the current array.
		let lock = File::options()
			.read(true)
			.share_mode(1)
			.open(dir.join(ENTRIES))
			.unwrap();
		assert!(open().move_group(&rows, "设备", "New").is_err());
		drop(lock);
		assert_eq!(explicit_groups(&dir).unwrap(), ["设备"]);
		assert_eq!(records(&dir).unwrap(), rows);
		assert!(!dir.join(GROUP_MOVE).exists());
		open().move_group(&rows, "设备", "New").unwrap();
		assert_eq!(explicit_groups(&dir).unwrap(), ["New"]);
	}

	#[test]
	fn interrupted_move_recovery_checks_the_commit_point_and_rejects_external_changes() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		open().create_group("Lab").unwrap();
		let old = open()
			.save(None, Connection { group: "Lab".into(), ..fixture(root.path()) })
			.unwrap();
		let entries =
			serde_json::to_vec(&[Connection { group: "New".into(), ..old.clone() }]).unwrap();
		let paths = br#"["New"]"#;
		let journal = serde_json::to_vec(&GroupMove {
			before:      vec!["Lab".into()],
			moved:       digest(paths),
			old_entries: entries_digest(&dir).unwrap(),
			new_entries: digest(&entries),
		})
		.unwrap();
		write(&dir.join(GROUP_MOVE), &journal).unwrap();
		write(&dir.join(GROUPS), paths).unwrap();
		assert_eq!(open().rows, [old]);
		assert_eq!(explicit_groups(&dir).unwrap(), ["Lab"]);
		write(&dir.join(GROUP_MOVE), &journal).unwrap();
		write(&dir.join(GROUPS), paths).unwrap();
		write(&dir.join(ENTRIES), &entries).unwrap();
		assert_eq!(open().rows[0].group, "New");
		assert_eq!(explicit_groups(&dir).unwrap(), ["New"]);
		assert!(!dir.join(GROUP_MOVE).exists());
		write(&dir.join(GROUP_MOVE), &journal).unwrap();
		write(&dir.join(GROUPS), br#"["Other"]"#).unwrap();
		assert!(Store::open(dir.clone()).is_err());
		assert_eq!(explicit_groups(&dir).unwrap(), ["Other"]);
	}

	#[test]
	fn moves_a_whole_subtree_or_nothing_even_with_concurrent_changes() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let add = |group: &str| {
			open()
				.save(None, Connection {
					group: group.into(),
					name: "board".into(),
					kind: Kind::Serial,
					host: "COM1".into(),
					baud: 115_200,
					..Connection::default()
				})
				.unwrap()
		};
		let first = add("Lab");
		let nested = add("Lab/A");
		let old = records(&dir).unwrap();
		let other = add("Lab2");
		let still = add("Lab/B");
		let before = records(&dir).unwrap();
		assert_eq!(open().move_group(&old, "Lab", "Devices").unwrap_err(), STALE);
		assert!(open().move_group(&before, "Lab", "Lab/A").is_err());
		assert!(open().move_group(&before, "Lab", "lab2").is_err());
		assert!(open().move_group(&before, "Lab", "Bad//Path").is_err());
		assert_eq!(before, records(&dir).unwrap());
		open().move_group(&before, "Lab", "设备/试验").unwrap();
		assert_eq!(records(&dir).unwrap(), [
			Connection { group: "设备/试验".into(), ..first },
			Connection { group: "设备/试验/A".into(), ..nested },
			other,
			Connection { group: "设备/试验/B".into(), ..still },
		]);
	}

	#[test]
	fn v2_profiles_keep_existing_ssh_defaults_and_recent_items_are_ids_only() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().to_owned();
		let open = || Store::open(dir.clone()).unwrap();
		let legacy = dir.join("entries-v2.json");
		let bytes = serde_json::to_vec(&serde_json::json!([{
			"id": "a".repeat(32), "group": "Lab", "name": "工作机", "kind":"ssh", "baud":0,
			"host": "example.org", "port": 22, "user": "tester", "password":true,
			"identity": "", "fingerprint": "", "prompt": false,
		}]))
		.unwrap();
		fs::write(&legacy, &bytes).unwrap();
		let old = records(&dir).unwrap().pop().unwrap();
		assert_eq!(old.keepalive, 30);
		assert!(old.password && !old.interactive && !old.favorite);
		let exe = dir.join("tern.exe");
		fs::write(dir.join("mint-ssh.exe"), []).unwrap();
		let edited = open()
			.save(Some(&old), Connection {
				favorite: true,
				interactive: true,
				note: "设备间".into(),
				timeout: 4,
				keepalive: 0,
				..old.clone()
			})
			.unwrap();
		assert_eq!(open().probe_args(&edited, &exe).unwrap().last().unwrap(), "4");
		let pinned = open().trust(&edited, fixture(&dir).fingerprint).unwrap();
		let args = open().prepare(&pinned, &exe).unwrap();
		let json: serde_json::Value = serde_json::from_slice(&fs::read(&args[3]).unwrap()).unwrap();
		assert_eq!(json[0]["auth"], "interactive");
		assert_eq!(json[0]["keepalive"], 0);
		assert_eq!(json[0]["timeout"], 4);
		assert!(json[0].get("note").is_none());
		assert!(
			open()
				.save(Some(&pinned), Connection { timeout: 121, ..pinned.clone() })
				.is_err()
		);
		assert!(
			open()
				.save(Some(&pinned), Connection { keepalive: 3601, ..pinned.clone() })
				.is_err()
		);
		assert_eq!(fs::read(&legacy).unwrap(), bytes);
		assert_eq!(records(&dir).unwrap(), [pinned.clone()]);
		let second = open()
			.save(None, Connection { name: "spare".into(), ..old.clone() })
			.unwrap();
		for entry in [&pinned, &second, &pinned] {
			open().record(&entry.id).unwrap();
		}
		assert_eq!(history(&dir), [pinned.id.clone(), second.id.clone()]);
		open().delete(&second).unwrap();
		assert_eq!(history(&dir), [pinned.id.clone()]);
		fs::write(dir.join(RECENT), b"[").unwrap();
		assert!(history(&dir).is_empty());
		assert_eq!(records(&dir).unwrap()[0], pinned);
	}

	#[test]
	fn quick_shell_cannot_supply_a_pin_or_supersede_a_known_endpoint() {
		let entry = Connection {
			name: "test".into(),
			host: "::ffff:127.0.0.1".into(),
			port: 22,
			user: "user".into(),
			password: true,
			..Connection::default()
		};
		assert!(quick(entry.clone()).is_ok());
		assert!(quick(Connection { fingerprint: "x".into(), ..entry.clone() }).is_err());
		assert!(quick(Connection { user: "user:secret".into(), ..entry.clone() }).is_err());
		assert!(quick(Connection { kind: Kind::Sqlite, ..entry.clone() }).is_err());
		let other = Connection { host: "127.0.0.1".into(), kind: Kind::Sftp, ..entry.clone() };
		assert!(check_quick_host(&entry, &[other.clone()]).is_err());
		assert!(check_quick_host(&entry, &[Connection { port: 2222, ..other }]).is_ok());
	}

	#[test]
	fn sqlite_rechecks_local_file_on_launch_and_keeps_missing_entries_editable() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let path = root.path().join("数据.db");
		let save = |path: &Path| {
			open().save(None, Connection {
				kind: Kind::Sqlite,
				name: "local".into(),
				host: path.to_str().unwrap().into(),
				..Connection::default()
			})
		};
		assert!(save(Path::new(r"\\host\share\test.db")).is_err());
		assert!(save(&path).is_err());
		assert!(!path.exists());
		rusqlite::Connection::open(&path)
			.unwrap()
			.execute_batch("CREATE TABLE sample(x)")
			.unwrap();
		let project = path.with_extension("sqbpro");
		fs::copy(&path, &project).unwrap();
		assert!(save(&project).is_err());
		let saved = save(&path).unwrap();
		open().ensure_current(&saved).unwrap();
		fs::write(&path, b"invalid").unwrap();
		assert!(open().ensure_current(&saved).is_err());
		fs::remove_file(&path).unwrap();
		assert!(open().ensure_current(&saved).is_err());
		open().delete(&saved).unwrap();
		assert!(records(&dir).unwrap().is_empty());
	}

	#[test]
	fn profile_binds_the_current_sid_level_and_directory() {
		let pick = |socket: &str| {
			let var = |key: &str| match key {
				"LOCALAPPDATA" => Some(r"C:\Local".into()),
				"TERN_CONFIG_DIR" => Some(r"C:\Local\TernMint\Profiles\user-test".into()),
				"TERN_DAEMON_SOCKET" => Some(socket.into()),
				_ => None,
			};
			profile_in(user::Env::new(&var), "fixture", "user")
		};
		assert_eq!(
			pick(r"\\.\pipe\ternmint-fixture-user-test").unwrap(),
			Path::new(r"C:\Local\TernMint\Profiles\user-test\mint-connections")
		);
		for other in
			["other-user-test", "fixture-admin-test", "fixture-user-x", "fixture-user-../test"]
		{
			assert!(pick(&format!(r"\\.\pipe\ternmint-{other}")).is_err());
		}
	}

	#[test]
	fn blank_group_is_saved_under_the_default_label() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let mut entry = fixture(root.path());
		entry.group.clear();
		let first = Store::open(dir.clone()).unwrap().save(None, entry).unwrap();
		assert_eq!(first.group, "未分组");
		assert_eq!(records(&dir).unwrap(), [first.clone()]);
		let mut edit = first.clone();
		edit.group = "   ".into();
		let saved = Store::open(dir.clone())
			.unwrap()
			.save(Some(&first), edit)
			.unwrap();
		assert_eq!(saved.group, first.group);
		assert_eq!(records(&dir).unwrap(), [saved]);
	}

	#[test]
	fn prepare_pins_only_the_selected_host_and_never_includes_key_material() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let mut entry = fixture(root.path());
		// Match the 30-second setting used by the original key-only profile.
		// Explicit zero is serialized separately to disable keepalives.
		entry.keepalive = 30;
		entry.fingerprint = entry.fingerprint[7..].into();
		let saved = open().save(None, entry).unwrap();
		let mut other = saved.clone();
		other.name = "另一个".into();
		other.host = "::1".into();
		other.id.clear();
		open().save(None, other).unwrap();

		let exe = root.path().join("target/debug/tern.exe");
		let client = root.path().join("tools/mint/ssh/target/debug/mint-ssh.exe");
		assert!(open().prepare(&saved, &exe).is_err());
		fs::create_dir_all(exe.parent().unwrap()).unwrap();
		fs::create_dir_all(client.parent().unwrap()).unwrap();
		fs::write(exe.with_file_name("mint-ssh.exe"), []).unwrap();
		fs::write(&client, []).unwrap();
		let argv = open().prepare(&saved, &exe).unwrap();
		assert_eq!(argv, open().prepare(&saved, &exe).unwrap());
		assert_eq!(argv.len(), 6);
		assert_eq!(Path::new(&argv[0]), client);
		assert_eq!(argv[1], "--expected-sha256");
		let data = fs::read(&argv[3]).unwrap();
		assert_eq!(argv[2], stencil_encoding::hex::encode(&Sha256::digest(&data)));
		assert_eq!(argv[4], saved.id);
		assert_eq!(argv[5], "shell");
		let catalog: serde_json::Value = serde_json::from_slice(&data).unwrap();
		assert_eq!(
			catalog,
			serde_json::json!([{
				"id": saved.id, "group": "manager", "host": "127.0.0.1", "port": 22,
				"user": "tester", "identity": saved.identity, "fingerprint": saved.fingerprint, "prompt": false
			}])
		);
		assert!(
			!fs::read_to_string(dir.join(ENTRIES))
				.unwrap()
				.contains("PRIVATE KEY")
		);
		fs::remove_file(&saved.identity).unwrap();
		assert!(open().prepare(&saved, &exe).is_err());
		open().delete(&saved).unwrap();
		assert!(!Path::new(&argv[3]).exists());
		assert_eq!(records(&dir).unwrap().len(), 1);
	}

	#[test]
	fn stale_edit_delete_and_launch_fail_without_replacing_the_new_record() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("profile");
		let open = || Store::open(dir.clone()).unwrap();
		let initial = open().save(None, fixture(root.path())).unwrap();
		assert!(open().save(None, initial.clone()).is_err());
		let mut edit = initial.clone();
		edit.name = "新名称".into();
		let saved = open().save(Some(&initial), edit).unwrap();
		assert_eq!(initial.id, saved.id);
		assert!(open().save(Some(&initial), initial.clone()).is_err());
		assert!(open().delete(&initial).is_err());
		assert_eq!(open().prepare(&initial, root.path()).unwrap_err(), STALE);
		let store = open();
		assert!(Store::open(dir.clone()).is_err());
		assert_eq!(records(&dir).unwrap(), [saved]);
		drop(store);
		let index = dir.join(ENTRIES);
		fs::write(&index, b"[{").unwrap();
		assert!(Store::open(dir).is_err());
		assert_eq!(fs::read(&index).unwrap(), b"[{");
	}

	#[test]
	fn reject_bad_addresses_unsafe_files_and_non_keys() {
		let root = tempfile::tempdir().unwrap();
		let mut item = fixture(root.path());
		for address in ["127.1", "0x7f000001", "host:22", "demo@host", "bad\nname"] {
			item.host = address.into();
			assert!(item.validate().is_err());
		}
		item.host = "localhost".into();
		item.fingerprint = "SHA256:invalid".into();
		assert!(item.validate().is_err());
		fs::write(&item.identity, "no private key").unwrap();
		assert!(item.check_key().is_err());
		for path in [
			r"\\remote\share\file",
			r"C:\foo\..\file",
			r"C:\file:stream",
			"relative",
			r"C:\keys\COM1.pem",
			r"C:\NUL",
		] {
			assert!(local(Path::new(path)).is_err());
		}
	}
}
