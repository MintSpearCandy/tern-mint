//! Explicit, local-only import of private Mint JSON catalogs. Never run a
//! launcher or read key material, a database, a task or a stored password.

use std::collections::BTreeSet;

use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use stencil_i18n::tr;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

use super::*;

#[derive(Deserialize)]
struct Catalog {
	connections: Option<String>,
	ssh:         Option<String>,
	endpoints:   Option<String>,
	items:       Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct Header {
	id:   String,
	#[serde(default, rename = "type")]
	kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
	id:          String,
	group:       String,
	host:        String,
	port:        u16,
	user:        String,
	fingerprint: String,
	#[serde(default)]
	identity:    String,
	#[serde(default)]
	prompt:      bool,
	#[serde(default)]
	auth:        String,
	#[serde(default)]
	keepalive:   Option<u16>,
	#[serde(default)]
	timeout:     u16,
	// A saved password preference belongs to its original Windows profile.
	#[serde(default, rename = "remember")]
	_remember:   bool,
	#[serde(rename = "tasks")]
	_tasks:      Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Device {
	id:     String,
	group:  String,
	#[serde(flatten)]
	target: DeviceTarget,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum DeviceTarget {
	#[serde(alias = "Rdp", alias = "RDP")]
	Rdp {
		host: String,
		#[serde(default = "rdp_port")]
		port: u16,
	},
	#[serde(alias = "Serial", alias = "SERIAL")]
	Serial {
		port:    String,
		baud:    Option<u32>,
		#[serde(rename = "receiveMs", default = "legacy_window")]
		receive: u32,
	},
	#[serde(alias = "Tcp", alias = "TCP")]
	Tcp {
		host:    IpAddr,
		port:    u16,
		#[serde(rename = "receiveMs", default = "legacy_window")]
		receive: u32,
	},
	#[serde(alias = "Web", alias = "WEB")]
	Web { url: String },
	#[serde(alias = "SQLite", alias = "Sqlite", alias = "SQLITE")]
	Sqlite { path: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
	Any,
	Hosts,
	Endpoints,
	Devices,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
	Add,
	Optional,
	Copy,
	Skip,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Item {
	pub(crate) source:  String,
	pub(crate) title:   String,
	pub(crate) detail:  String,
	pub(crate) message: String,
	pub(crate) action:  Action,
	entry:              Option<Connection>,
}

#[derive(Default)]
pub(crate) struct Plan {
	dir:              PathBuf,
	root:             PathBuf,
	previous:         Vec<Connection>,
	destination:      Option<String>,
	// Pin the bytes actually reviewed, including ignored fields and whitespace.
	files:            Vec<(PathBuf, String)>,
	// Older manifests can list the same endpoint file both directly and
	// through the connection catalog. Show each source record only once.
	endpoints:        BTreeSet<String>,
	pub(crate) items: Vec<Item>,
}

fn safe_text(s: &str) -> bool {
	!s.chars()
		.any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn valid_id(s: &str) -> bool {
	(1..=63).contains(&s.len())
		&& s
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn relative(base: &Path, raw: &str) -> Result<PathBuf, String> {
	let path = Path::new(raw);
	require(
		!raw.is_empty()
			&& safe_text(raw)
			&& path
				.components()
				.all(|c| matches!(c, Component::CurDir | Component::Normal(_))),
		LOCAL,
	)?;
	Ok(base.join(path))
}

fn check_path(entry: &Connection) -> Result<(), String> {
	let path = match entry.kind {
		Kind::Sqlite => Path::new(&entry.host),
		Kind::Ssh | Kind::Sftp if !entry.password => Path::new(&entry.identity),
		_ => return Ok(()),
	};
	local(path)?;
	require(fs::symlink_metadata(path).is_ok_and(|m| m.is_file()), &tr!("mint_import.resource"))
}

fn rdp_port() -> u16 {
	3389
}

// The old catalog was always receive-only, including when this key
// was omitted. An explicit null or zero must never enable sending.
const fn legacy_window() -> u32 {
	3000
}

fn device(raw: &str, path: &Path, section: Section) -> Result<Connection, String> {
	let Device { id, group, target } =
		serde_json::from_str(raw).map_err(|_| tr!("mint_import.fields"))?;
	let mut entry = Connection { name: id, group, ..Default::default() };
	match target {
		DeviceTarget::Rdp { host, port } => {
			entry.kind = Kind::Rdp;
			entry.host = host;
			entry.port = port;
		},
		DeviceTarget::Serial { port, baud, receive } => {
			entry.kind = Kind::Serial;
			entry.host = port;
			entry.baud = baud.unwrap_or(115200);
			entry.receive_ms = receive;
		},
		DeviceTarget::Tcp { host, port, receive } => {
			entry.kind = Kind::Tcp;
			entry.host = host.to_string();
			entry.port = port;
			entry.receive_ms = receive;
		},
		DeviceTarget::Web { url } => {
			let invalid = tr!("mint_import.url");
			require(valid_web(&url) && !url.contains(['?', '#', '@']) && safe_text(&url), &invalid)?;
			let parsed = url::Url::parse(&url).map_err(|_| invalid.clone())?;
			if let Some(url::Host::Ipv4(addr)) = parsed.host() {
				let authority = url.split_once("://").unwrap().1.split(['/', ':']).next();
				require(authority == Some(addr.to_string().as_str()), &invalid)?;
			}
			entry.kind = Kind::Web;
			entry.host = parsed.to_string();
		},
		DeviceTarget::Sqlite { path: file } => {
			let db = if Path::new(&file).is_absolute() {
				PathBuf::from(file)
			} else {
				relative(path.parent().ok_or(LOCAL)?, &file)?
			};
			require(
				db.extension().and_then(|s| s.to_str()).is_some_and(|s| {
					matches!(s.to_ascii_lowercase().as_str(), "db" | "sqlite" | "sqlite3")
				}),
				&tr!("mint_import.resource"),
			)?;
			entry.kind = Kind::Sqlite;
			entry.host = db.to_str().ok_or(LOCAL)?.to_owned();
		},
	}
	let endpoint = matches!(entry.kind, Kind::Web | Kind::Sqlite);
	require(
		section == Section::Any
			|| (section == Section::Endpoints && entry.kind == Kind::Rdp)
			|| section
				== if endpoint {
					Section::Endpoints
				} else {
					Section::Devices
				},
		&tr!("mint_import.fields"),
	)?;
	require(
		!endpoint || entry.name.starts_with(|c: char| c.is_ascii_alphabetic()),
		&tr!("mint_import.fields"),
	)?;
	if matches!(entry.kind, Kind::Serial | Kind::Tcp) {
		require((10..=60_000).contains(&entry.receive_ms), &tr!("mint_settings.receive_hint"))?;
	}
	Ok(entry)
}

fn parse(raw: &str, path: &Path, section: Section, kind: &str) -> Result<Connection, String> {
	let mut entry = match kind.to_ascii_lowercase().as_str() {
		"" if matches!(section, Section::Any | Section::Hosts) => {
			let host: Host = serde_json::from_str(raw).map_err(|_| tr!("mint_import.fields"))?;
			require(host.fingerprint.starts_with("SHA256:"), &tr!("mint_import.pin"))?;
			let password = match host.auth.as_str() {
				"key" | "" => false,
				"password" | "interactive" if host.identity.is_empty() && !host.prompt => true,
				_ => return Err(tr!("mint_import.fields").into_owned()),
			};
			Connection {
				name: host.id,
				group: host.group,
				user: host.user,
				host: host
					.host
					.parse::<IpAddr>()
					.map_or(host.host, |ip| ip.to_string()),
				port: host.port,
				identity: host.identity,
				fingerprint: host.fingerprint,
				prompt: host.prompt,
				password,
				interactive: host.auth == "interactive",
				keepalive: host.keepalive.unwrap_or(30),
				timeout: host.timeout,
				..Default::default()
			}
		},
		"rdp" | "serial" | "tcp" | "web" | "sqlite" => device(raw, path, section)?,
		_ => return Err(tr!("mint_import.unsupported").into_owned()),
	};
	require(
		!entry.group.is_empty()
			&& [&entry.group, &entry.identity, &entry.host, &entry.user]
				.iter()
				.all(|s| safe_text(s)),
		&tr!("mint_import.fields"),
	)?;
	entry.normalize();
	entry.validate()?;
	check_path(&entry)?;
	Ok(entry)
}

// Normalize lexical aliases such as "./" without resolving links.
fn path_key(path: &Path) -> String {
	path
		.components()
		.collect::<PathBuf>()
		.to_string_lossy()
		.to_lowercase()
}

fn same_target(a: &Connection, b: &Connection) -> bool {
	a.kind == b.kind
		&& a.receive_ms == b.receive_ms
		&& a.port == b.port
		&& a.user == b.user
		&& match a.kind {
			Kind::Ssh | Kind::Sftp => {
				a.host.eq_ignore_ascii_case(&b.host)
					&& a.fingerprint == b.fingerprint
					&& a.password == b.password
					&& a.interactive == b.interactive
					&& a.prompt == b.prompt
					&& a.timeout == b.timeout
					&& a.keepalive == b.keepalive
					&& a.route == b.route
					&& path_key(Path::new(&a.identity)) == path_key(Path::new(&b.identity))
			},
			Kind::Web => url::Url::parse(&a.host).ok() == url::Url::parse(&b.host).ok(),
			Kind::Sqlite => path_key(Path::new(&a.host)) == path_key(Path::new(&b.host)),
			Kind::Serial => {
				a.host == b.host
					&& a.baud == b.baud
					&& a.serial_frame() == b.serial_frame()
					&& a.flow == b.flow
			},
			_ => a.host.eq_ignore_ascii_case(&b.host),
		}
}

// Keep the v1 origin ID for the first import. Additional revisions must not
// share an ID just because they display the same user@host:port. Include only
// supported normalized source fields, before assigning the local copy name.
fn revision(entry: &Connection) -> String {
	let mut data = serde_json::to_vec(&(
		"mint-import-copy-v2",
		&entry.id,
		&entry.group,
		&entry.host,
		entry.port,
		&entry.user,
		&entry.identity,
		&entry.fingerprint,
		entry.prompt,
		entry.password,
		entry.interactive,
		entry.timeout,
		entry.keepalive,
		entry.baud,
	))
	.expect("only strings, integers and booleans");
	if entry.receive_ms != 0 {
		data.extend_from_slice(&entry.receive_ms.to_le_bytes());
	}
	digest(&data)[..32].to_owned()
}

fn conflict(a: &Connection, b: &Connection) -> bool {
	a.kind == b.kind
		&& a.group.eq_ignore_ascii_case(&b.group)
		&& a.name.eq_ignore_ascii_case(&b.name)
}

// The profile lock coordinates Mint writers. Deny external writers and
// renames while verifying each file and keep the reviewed inputs open.
fn hold(path: &Path, hash: &str, limit: usize) -> Result<File, String> {
	local(path)?;
	let mut file = File::options()
		.read(true)
		.share_mode(FILE_SHARE_READ)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)
		.map_err(|_| tr!("mint_import.stale"))?;
	let meta = file.metadata().map_err(|_| IO)?;
	require(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, LOCAL)?;
	let mut bytes = Vec::new();
	(&mut file)
		.take(limit as u64 + 1)
		.read_to_end(&mut bytes)
		.map_err(|_| IO)?;
	require(bytes.len() <= limit && digest(&bytes) == hash, &tr!("mint_import.stale"))?;
	Ok(file)
}

impl Plan {
	fn skip(&mut self, source: String, title: String, reason: impl Into<String>) {
		self.items.push(Item {
			source,
			title,
			detail: String::new(),
			message: reason.into(),
			action: Action::Skip,
			entry: None,
		});
	}

	fn reserved(&self) -> impl Iterator<Item = &Connection> {
		self
			.previous
			.iter()
			.chain(self.items.iter().filter_map(|i| i.entry.as_ref()))
	}

	fn propose(&mut self, path: &Path, source: String, mut entry: Connection) {
		// Keep a stable association through local renames and changes on
		// either side. Never use a catalog's ID as a native record ID.
		let origin = format!(
			"mint-import-v1\0{}\0{:?}\0{}",
			path_key(path),
			entry.kind,
			entry.name.to_ascii_lowercase()
		);
		entry.id = digest(origin.as_bytes())[..32].to_owned();
		let mut item = Item {
			source,
			title: format!("{} / {}", entry.group, entry.name),
			detail: entry.summary(),
			message: String::new(),
			action: Action::Skip,
			entry: None,
		};
		if matches!(entry.kind, Kind::Ssh | Kind::Sftp)
			&& self.reserved().any(|e| {
				matches!(e.kind, Kind::Ssh | Kind::Sftp)
					&& e.port == entry.port
					&& e.host.eq_ignore_ascii_case(&entry.host)
					&& !e.fingerprint.is_empty()
					&& e.fingerprint != entry.fingerprint
			}) {
			item.message = tr!("mint_import.mismatch").into_owned();
		} else if self.reserved().any(|e| same_target(e, &entry)) {
			item.message = tr!("mint_import.duplicate").into_owned();
		} else {
			let mapped = self.reserved().any(|e| e.id == entry.id);
			let named = self.reserved().any(|e| conflict(e, &entry));
			// Older imports created interactive terminals. Even if renamed,
			// never merge a receive-only copy into a terminal that can send.
			let changed_window = entry.receive_ms != 0
				&& self.reserved().any(|e| {
					e.kind == entry.kind
						&& e.host.eq_ignore_ascii_case(&entry.host)
						&& e.port == entry.port
						&& e.receive_ms != entry.receive_ms
				});
			if mapped {
				entry.id = revision(&entry);
			}
			if self.reserved().any(|e| e.id == entry.id) {
				item.message = tr!("mint_import.changed").into_owned();
				self.items.push(item);
				return;
			}
			if named || mapped || changed_window {
				let name = entry.name.clone();
				for n in 2.. {
					entry.name = format!("{name} ({n})");
					if !self.reserved().any(|e| conflict(e, &entry)) {
						break;
					}
				}
				item.message = tr!("mint_import.copy", name = entry.name.as_str());
				item.action = Action::Copy;
			} else if entry.kind == Kind::Sftp {
				item.action = Action::Optional;
			} else {
				item.action = Action::Add;
			}
			let hint = match entry.kind {
				Kind::Ssh if entry.password => tr!("mint_import.password"),
				Kind::Ssh if entry.prompt => tr!("mint_import.prompt"),
				Kind::Ssh => tr!("mint_import.key"),
				Kind::Sftp => tr!("mint_import.sftp"),
				Kind::Tcp | Kind::Serial => tr!("mint_import.device"),
				Kind::Rdp => tr!("mint_import.rdp"),
				Kind::Sqlite => tr!("mint_import.sqlite"),
				Kind::Web | Kind::Shell | Kind::Cli | Kind::Wsl => "".into(),
			};
			if entry.kind == Kind::Ssh {
				if entry.password {
					let auth = if entry.interactive {
						tr!("mint_settings.interactive")
					} else {
						tr!("mint_settings.password")
					};
					item.detail.push_str(&format!(" · {auth}"));
				}
				if mapped || named {
					item.detail.push_str(&format!(
						" · {} {} · {} {}",
						tr!("mint_settings.keepalive"),
						entry.keepalive,
						tr!("mint_settings.timeout"),
						entry.timeout
					));
				}
			}
			if !entry.fingerprint.is_empty() {
				item.detail.push_str(&format!(" · {}", entry.fingerprint));
			}
			if !hint.is_empty() {
				if !item.message.is_empty() {
					item.message.push_str(" · ");
				}
				item.message.push_str(&hint);
			}
			item.entry = Some(entry);
		}
		self.items.push(item);
	}

	fn rows(&mut self, path: &Path, raw: &str, section: Section) -> Result<(), String> {
		let rows: Vec<&RawValue> =
			serde_json::from_str(raw).map_err(|_| tr!("mint_import.format"))?;
		require(rows.len() <= 128, &tr!("mint_import.limit"))?;
		for (i, row) in rows.into_iter().enumerate() {
			let source = format!("{} · #{}", self.label(path), i + 1);
			let Ok(Header { id, kind }) = serde_json::from_str(row.get()) else {
				self.skip(source, String::new(), tr!("mint_import.fields"));
				continue;
			};
			if !valid_id(&id) {
				self.skip(source, String::new(), tr!("mint_import.fields"));
				continue;
			}
			match parse(row.get(), path, section, &kind) {
				Ok(entry) => {
					let sftp = entry.kind == Kind::Ssh && !entry.prompt && !entry.password;
					self.propose(path, source.clone(), entry.clone());
					if sftp {
						self.propose(path, source, Connection {
							kind: Kind::Sftp,
							keepalive: 0,
							timeout: 0,
							..entry
						});
					}
				},
				Err(reason) => self.skip(source, id, reason),
			}
		}
		Ok(())
	}

	fn label(&self, path: &Path) -> String {
		path
			.strip_prefix(self.root.parent().unwrap_or(Path::new("")))
			.unwrap_or(path)
			.to_string_lossy()
			.into_owned()
	}

	fn json(&mut self, path: &Path) -> Result<String, String> {
		require(
			path
				.extension()
				.is_some_and(|s| s.eq_ignore_ascii_case("json"))
				&& path.to_str().is_some_and(safe_text),
			&tr!("mint_import.format"),
		)?;
		let bytes = read(path, 128 * 1024)?.ok_or_else(|| tr!("mint_import.missing"))?;
		self.files.push((path.to_owned(), digest(&bytes)));
		let data = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
		Ok(std::str::from_utf8(data)
			.map_err(|_| tr!("mint_import.format"))?
			.to_owned())
	}

	fn reference(&mut self, field: &str, value: &str, section: Section) {
		let Ok(path) = self
			.root
			.parent()
			.ok_or(LOCAL.to_owned())
			.and_then(|base| relative(base, value))
		else {
			self.skip(field.into(), String::new(), LOCAL);
			return;
		};
		if section == Section::Endpoints && !self.endpoints.insert(path_key(&path)) {
			return;
		}
		let result = self.json(&path).and_then(|raw| {
			if section == Section::Any {
				self.catalog(&path, &raw, false)
			} else {
				self.rows(&path, &raw, section)
			}
		});
		if let Err(reason) = result {
			self.skip(self.label(&path), field.into(), reason);
		}
	}

	fn catalog(&mut self, path: &Path, raw: &str, root: bool) -> Result<(), String> {
		let catalog: Catalog = serde_json::from_str(raw).map_err(|_| tr!("mint_import.format"))?;
		if let Some(file) = catalog.connections {
			require(
				root && catalog.ssh.is_none() && catalog.items.is_none(),
				&tr!("mint_import.format"),
			)?;
			self.reference("connections", &file, Section::Any);
		}
		if let Some(file) = catalog.ssh {
			self.reference("ssh", &file, Section::Hosts);
		}
		if let Some(raw) = catalog.items
			&& let Err(reason) = self.rows(path, raw.get(), Section::Devices)
		{
			self.skip(self.label(path), "items".to_owned(), reason);
		}
		if let Some(file) = catalog.endpoints {
			self.reference("endpoints", &file, Section::Endpoints);
		}
		Ok(())
	}

	fn preview(dir: PathBuf, root: PathBuf) -> Result<Self, String> {
		let destination = read(&dir.join(ENTRIES), LIMIT)?.as_deref().map(digest);
		let mut plan =
			Self { previous: records(&dir)?, destination, dir, root: root.clone(), ..Self::default() };
		let raw = plan.json(&root)?;
		if raw.trim_start().starts_with('[') {
			plan.rows(&root, &raw, Section::Any)?;
		} else {
			plan.catalog(&root, &raw, true)?;
		}
		require(!plan.items.is_empty(), &tr!("mint_import.empty"))?;
		Ok(plan)
	}

	fn apply(self, chosen: BTreeSet<usize>) -> Result<(), String> {
		require(!chosen.is_empty(), &tr!("mint_import.empty"))?;
		// Do not follow new references if the manifest changed after review.
		let _sources = self
			.files
			.iter()
			.map(|(path, hash)| hold(path, hash, 128 * 1024))
			.collect::<Result<Vec<_>, _>>()?;
		let mut store = Store::open(self.dir)?;
		require(store.rows == self.previous, STALE)?;
		for i in chosen {
			let entry = self
				.items
				.get(i)
				.and_then(|i| i.entry.as_ref())
				.ok_or(STALE)?;
			entry.validate()?;
			check_path(entry)?;
			require(
				!store
					.rows
					.iter()
					.any(|e| e.id == entry.id || conflict(e, entry) || same_target(e, entry)),
				STALE,
			)?;
			store.rows.push(entry.clone());
		}
		// Append only. No old row, derived SSH catalog, credential or
		// history needs invalidation. Publish one atomic file replacement.
		check_routes(&store.rows)?;
		let path = store.dir.join(ENTRIES);
		local(&path)?;
		let data = serde_json::to_vec(&store.rows).map_err(|_| IO)?;
		require(data.len() <= LIMIT, &tr!("mint_import.limit"))?;
		let mut temp = NamedTempFile::new_in(&store.dir).map_err(|_| IO)?;
		temp.write_all(&data).map_err(|_| IO)?;
		temp.as_file().sync_all().map_err(|_| IO)?;
		if let Some(hash) = self.destination {
			// The Windows replace operation needs the destination closed.
			// Verify it last and retain the Mint store lock through the rename.
			drop(hold(&path, &hash, LIMIT)?);
			temp.persist(&path).map_err(|_| IO)?;
		} else {
			temp.persist_noclobber(&path).map_err(|_| IO)?;
		}
		Ok(())
	}

	pub(crate) fn confirm(self, chosen: BTreeSet<usize>) -> Result<(), String> {
		require(self.dir == profile()?, PROFILE)?;
		self.apply(chosen)
	}
}

pub(crate) fn preview(path: PathBuf) -> Result<Plan, String> {
	Plan::preview(profile()?, path)
}

#[cfg(test)]
mod tests;
