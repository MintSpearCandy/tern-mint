//! Windows Mint profile connections. SSH launch catalogs contain only the
//! selected host and its pin. Passwords are entered in the client terminal.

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

const PROFILE: &str = "请从 Mint 窗口打开连接 / Open connections from a Mint window";
const LOCAL: &str = "请选择无链接的本机绝对路径 / Use a local absolute path without links";
const IO: &str = "无法访问连接文件 / Cannot access the connection files";
const CORRUPT: &str = "连接文件损坏，已保留原文件 / Invalid connection file left unchanged";
const STALE: &str = "连接已变更，请刷新 / Connection changed, please refresh";
const KEY: &str =
	"请选择可读取的 OpenSSH Ed25519 私钥 / Select a readable OpenSSH Ed25519 private key";
const LIMIT: usize = 1024 * 1024;
const ENTRIES: &str = "entries-v2.json";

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
	#[serde(default)]
	pub(crate) baud:        u32,
	/// Authentication mode only. Never store a password.
	#[serde(default)]
	pub(crate) password:    bool,
}

fn require(ok: bool, message: &str) -> Result<(), String> {
	if ok { Ok(()) } else { Err(message.to_owned()) }
}

fn profile() -> Result<PathBuf, String> {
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
fn local(path: &Path) -> Result<(), String> {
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

fn read(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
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

fn write(path: &Path, data: &[u8]) -> Result<(), String> {
	require(data.len() <= LIMIT, "连接列表过大 / Connection list too large")?;
	local(path)?;
	let mut temp = NamedTempFile::new_in(path.parent().ok_or(IO)?).map_err(|_| IO)?;
	temp.write_all(data).map_err(|_| IO)?;
	temp.as_file().sync_all().map_err(|_| IO)?;
	temp.persist(path).map_err(|_| IO)?;
	Ok(())
}

fn valid_host(host: &str) -> bool {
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

impl Connection {
	pub(crate) fn summary(&self) -> String {
		let endpoint = || match self.host.parse::<IpAddr>() {
			Ok(ip) => std::net::SocketAddr::new(ip, self.port).to_string(),
			Err(_) => format!("{}:{}", self.host, self.port),
		};
		match self.kind {
			Kind::Ssh => format!("SSH · {}@{}", self.user, endpoint()),
			Kind::Sftp => format!("SFTP · {}@{}", self.user, endpoint()),
			Kind::Serial => format!("Serial · {} · {} baud", self.host, self.baud),
			Kind::Tcp => format!("TCP · {}", endpoint()),
			Kind::Web => format!("Web · {}", self.host),
			Kind::Sqlite => format!("SQLite · {}", self.host),
		}
	}

	fn normalize(&mut self) {
		if self.group.trim().is_empty() {
			self.group = "未分组".into();
		}
		if self.kind != Kind::Serial {
			self.baud = 0;
		} else {
			self.host.make_ascii_uppercase();
		}
		if !matches!(self.kind, Kind::Ssh | Kind::Sftp | Kind::Tcp) {
			self.port = 0;
		}
		if self.kind != Kind::Ssh {
			self.password = false;
			self.prompt = false;
		}
		if !matches!(self.kind, Kind::Ssh | Kind::Sftp) {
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
	}

	fn validate(&self) -> Result<(), String> {
		let label = |s: &str| {
			!s.is_empty()
				&& s.trim() == s
				&& s.chars().count() <= 128
				&& !s.chars().any(char::is_control)
		};
		require(label(&self.name), "请检查连接名称 / Check the connection name")?;
		require(
			label(&self.group)
				&& self.group.split('/').count() <= 8
				&& self
					.group
					.split('/')
					.all(|part| label(part) && !matches!(part, "." | "..") && !part.contains('\\')),
			"请用 / 分隔分组，最多八层 / Use up to eight groups separated by /",
		)?;
		require(
			!self.host.chars().any(char::is_control) && self.host.len() <= 8192,
			"请核对连接地址 / Check the address",
		)?;
		match self.kind {
			Kind::Serial => {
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
		let pin = self.fingerprint.strip_prefix("SHA256:").unwrap_or_default();
		require(
			pin.len() == 43 && STANDARD_NO_PAD.decode(pin).is_ok_and(|v| v.len() == 32),
			"请核对主机的 SHA256 指纹 / Check the SHA256 host fingerprint",
		)
	}

	// Check external resources on save and launch, never while listing records.
	// A moved file must not prevent users editing or deleting its connection.
	fn check_resources(&self) -> Result<(), String> {
		match self.kind {
			Kind::Sqlite => {
				let error = "请选择现有的 SQLite 数据库 / Select an existing SQLite database";
				let mut file = open_local(Path::new(&self.host))?.ok_or(error)?;
				let mut header = [0; 100];
				file.read_exact(&mut header).map_err(|_| error)?;
				require(header.starts_with(b"SQLite format 3\0"), error)
			},
			Kind::Ssh if self.password => Ok(()),
			Kind::Ssh | Kind::Sftp => self.check_key(),
			_ => Ok(()),
		}
	}

	fn check_key(&self) -> Result<(), String> {
		let data = read(Path::new(&self.identity), 65536)
			.map_err(|_| KEY)?
			.ok_or(KEY)?;
		let pem = std::str::from_utf8(&data).map_err(|_| KEY)?;
		let public = PublicKey::from_private(pem).map_err(|_| KEY)?;
		require(public.algorithm() == "ssh-ed25519", KEY)?;
		match PrivateKey::from_openssh(pem) {
			Ok(_) => Ok(()),
			Err(stencil_sshkey::Error::Encrypted) if self.kind == Kind::Sftp => {
				Err("SFTP 需要未加密的 Ed25519 私钥 / SFTP requires an unencrypted Ed25519 key".into())
			},
			Err(stencil_sshkey::Error::Encrypted) => {
				require(self.prompt, "请启用密钥口令提示 / Enable the key passphrase prompt")
			},
			Err(_) => Err(KEY.into()),
		}
	}
}

fn records(dir: &Path) -> Result<Vec<Connection>, String> {
	// Older builds reject unknown fields. Import once, on first mutation,
	// and leave the old list intact for those builds.
	let data = match read(&dir.join(ENTRIES), LIMIT)? {
		Some(data) => data,
		None => match read(&dir.join("entries.json"), LIMIT)? {
			Some(data) => data,
			None => return Ok(Vec::new()),
		},
	};
	let rows: Vec<Connection> = serde_json::from_slice(&data).map_err(|_| CORRUPT)?;
	let mut ids = std::collections::BTreeSet::new();
	for row in &rows {
		let mut normalized = row.clone();
		normalized.normalize();
		require(
			&normalized == row
				&& row.id.len() == 32
				&& row
					.id
					.bytes()
					.all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
				&& ids.insert(&row.id)
				&& row.validate().is_ok(),
			CORRUPT,
		)?;
	}
	Ok(rows)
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
		mut edited: Connection,
	) -> Result<Connection, String> {
		let index = previous.map(|old| self.index(old)).transpose()?;
		edited.id = if let Some(old) = previous {
			old.id.clone()
		} else {
			format!("{:032x}", crate::random().ok_or(IO)?)
		};
		edited.normalize();
		edited.validate()?;
		require(
			!self.rows.iter().enumerate().any(|(i, row)| {
				Some(i) != index
					&& row.kind == edited.kind
					&& row.name.eq_ignore_ascii_case(&edited.name)
					&& row.group.eq_ignore_ascii_case(&edited.group)
			}),
			"分组内同协议名称重复 / Name already used for this protocol in this group",
		)?;
		edited.check_resources()?;
		if let Some(i) = index {
			self.rows[i] = edited.clone();
		} else {
			self.rows.push(edited.clone());
		}
		self.commit(&edited.id)?;
		Ok(edited)
	}

	fn delete(mut self, previous: &Connection) -> Result<(), String> {
		let i = self.index(previous)?;
		self.rows.remove(i);
		self.commit(&previous.id)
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
		Ok(vec![
			client(exe)?.to_str().ok_or(LOCAL)?.to_owned(),
			"--fingerprint".into(),
			entry.host.clone(),
			entry.port.to_string(),
		])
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
		let client = client(exe)?;
		let catalog = self.dir.join(format!("shell-{}.json", e.id));
		// mint-ssh v1 accepts ASCII group labels and no display name.
		let mut host = serde_json::json!({
			 "id": e.id, "group": "manager", "host": e.host, "port": e.port,
			 "user": e.user, "identity": e.identity, "fingerprint": e.fingerprint, "prompt": e.prompt,
		});
		if e.password {
			host["auth"] = "password".into();
		}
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
			"shell".into(),
		])
	}
}

fn client(exe: &Path) -> Result<PathBuf, String> {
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
					.join("tools/mint/ssh/target")
					.join(build)
					.join("mint-ssh.exe"),
			);
		}
	}
	candidates.push(bin.join("mint-ssh.exe"));
	for path in candidates {
		local(&path)?;
		if path.is_file() {
			return Ok(path);
		}
	}
	Err("未找到配套的 mint-ssh.exe / Missing bundled mint-ssh.exe".into())
}

pub(crate) fn load() -> Result<Vec<Connection>, String> {
	records(&profile()?)
}

pub(crate) fn save(
	previous: Option<&Connection>,
	edited: Connection,
) -> Result<Connection, String> {
	Store::open(profile()?)?.save(previous, edited)
}

pub(crate) fn delete(previous: &Connection) -> Result<(), String> {
	Store::open(profile()?)?.delete(previous)
}

pub(crate) fn downloads() -> Result<PathBuf, String> {
	let root = profile()?;
	let downloads = root.parent().ok_or(PROFILE)?.join("Downloads");
	local(&downloads)?;
	fs::create_dir_all(&downloads).map_err(|_| IO)?;
	local(&downloads)?;
	Ok(downloads)
}

pub(crate) fn prepare(previous: &Connection) -> Result<Vec<String>, String> {
	Store::open(profile()?)?.prepare(previous, &env::current_exe().map_err(|_| IO)?)
}

pub(crate) fn ensure_current(entry: &Connection) -> Result<(), String> {
	Store::open(profile()?)?.ensure_current(entry)
}

pub(crate) fn probe_args(entry: &Connection) -> Result<Vec<String>, String> {
	Store::open(profile()?)?.probe_args(entry, &env::current_exe().map_err(|_| IO)?)
}

pub(crate) fn trust(entry: &Connection, pin: String) -> Result<Connection, String> {
	Store::open(profile()?)?.trust(entry, pin)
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
	fn first_mutation_imports_legacy_keys_and_leaves_the_old_file_untouched() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().to_owned();
		let legacy = dir.join("entries.json");
		let entry = Connection { id: "1".repeat(32), ..fixture(&dir) };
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
