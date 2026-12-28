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
				Component::Normal(s) => s.to_str().is_some_and(plain),
				Component::ParentDir => false,
				_ => true,
			}),
		LOCAL,
	)?;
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
			!fs::read_to_string(dir.join("entries.json"))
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
		let index = dir.join("entries.json");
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
