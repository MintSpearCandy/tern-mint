//! Windows Mint profile connections. The daemon receives only a pinned catalog
//! path and a generated host ID. Each launch starts a separate SSH transport.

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
}

fn require(ok: bool, message: &str) -> Result<(), String> {
	if ok { Ok(()) } else { Err(message.to_owned()) }
}

fn profile() -> Result<PathBuf, String> {
	let sid = User::current()
		.and_then(|u| u.sid_string())
		.map_err(|_| PROFILE)?;
	let level = if user::is_elevated() { "admin" } else { "user" };
	let socket = env::var(crate::daemon::SOCKET_ENV).map_err(|_| PROFILE)?;
	let name = socket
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
	let current = user::Env::current();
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

// Walk from the drive root so even an intermediate junction is rejected
// before another path component is accessed.
fn local(path: &Path) -> Result<(), String> {
	let Some(Component::Prefix(prefix)) = path.components().next() else {
		return Err(LOCAL.into());
	};
	let Prefix::Disk(letter) = prefix.kind() else {
		return Err(LOCAL.into());
	};
	require(
		path.is_absolute()
			&& path.components().all(|part| match part {
				Component::Normal(s) => !s.to_string_lossy().contains(':'),
				Component::ParentDir => false,
				_ => true,
			}),
		LOCAL,
	)?;
	let root = [u16::from(letter), 58, 92, 0];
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

fn read(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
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
	host.parse::<IpAddr>().is_ok()
		|| (host.len() <= 253
			&& !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
			&& host.split('.').all(|s| {
				!s.is_empty()
					&& s.len() <= 63
					&& !s.starts_with('-')
					&& !s.ends_with('-')
					&& s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
			}))
}

impl Connection {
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
			valid_host(&self.host) && self.port != 0,
			"请核对主机地址和端口 / Check the host and port",
		)?;
		require(label(&self.user), "请输入用户名 / Enter a username")?;
		require(
			self.identity.len() <= 4096
				&& !self.identity.chars().any(char::is_control)
				&& Path::new(&self.identity).is_absolute(),
			KEY,
		)?;
		let pin = self.fingerprint.strip_prefix("SHA256:").unwrap_or_default();
		require(
			pin.len() == 43 && STANDARD_NO_PAD.decode(pin).is_ok_and(|v| v.len() == 32),
			"请核对主机的 SHA256 指纹 / Check the SHA256 host fingerprint",
		)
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
			Err(stencil_sshkey::Error::Encrypted) => {
				require(self.prompt, "请启用密钥口令提示 / Enable the key passphrase prompt")
			},
			Err(_) => Err(KEY.into()),
		}
	}
}

fn records(dir: &Path) -> Result<Vec<Connection>, String> {
	let Some(data) = read(&dir.join("entries.json"), LIMIT)? else {
		return Ok(Vec::new());
	};
	let rows: Vec<Connection> = serde_json::from_slice(&data).map_err(|_| CORRUPT)?;
	let mut ids = std::collections::BTreeSet::new();
	for row in &rows {
		require(
			row.id.len() == 32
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
		write(&self.dir.join("entries.json"), &serde_json::to_vec(&self.rows).map_err(|_| IO)?)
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
		if edited.group.trim().is_empty() {
			edited.group = "未分组".into();
		}
		if !edited.fingerprint.starts_with("SHA256:") {
			edited.fingerprint.insert_str(0, "SHA256:");
		}
		edited.validate()?;
		require(
			!self.rows.iter().enumerate().any(|(i, row)| {
				Some(i) != index
					&& row.name.eq_ignore_ascii_case(&edited.name)
					&& row.group.eq_ignore_ascii_case(&edited.group)
			}),
			"分组内名称重复 / Name already used in this group",
		)?;
		edited.check_key()?;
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

	fn prepare(&self, previous: &Connection, exe: &Path) -> Result<Vec<String>, String> {
		let e = &self.rows[self.index(previous)?];
		e.check_key()?;
		let client = client(exe)?;
		let catalog = self.dir.join(format!("shell-{}.json", e.id));
		// mint-ssh v1 accepts ASCII group labels and no display name.
		let data = serde_json::to_vec(&serde_json::json!([{
			 "id": e.id, "group": "manager", "host": e.host, "port": e.port,
			 "user": e.user, "identity": e.identity, "fingerprint": e.fingerprint, "prompt": e.prompt,
		}]))
		.map_err(|_| IO)?;
		write(&catalog, &data)?;
		Ok(vec![
			client.to_str().ok_or(LOCAL)?.to_owned(),
			"--expected-sha256".into(),
			format!("{:x}", Sha256::digest(&data)),
			catalog.to_str().ok_or(LOCAL)?.to_owned(),
			e.id.clone(),
			"shell".into(),
		])
	}
}

fn client(exe: &Path) -> Result<PathBuf, String> {
	let bin = exe.parent().ok_or(LOCAL)?;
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

pub(crate) fn prepare(previous: &Connection) -> Result<Vec<String>, String> {
	Store::open(profile()?)?.prepare(previous, &env::current_exe().map_err(|_| IO)?)
}
