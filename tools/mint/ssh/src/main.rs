//! Each invocation owns one transport. A catalog is private local data.
mod browse;
#[cfg(windows)]
mod channel;
mod checkout;
mod diagnostic;
#[cfg(windows)]
use channel::{raw_stream, sync_input};
mod forward;
mod interactive;
mod login;
mod prompt;
#[cfg(not(windows))]
#[path = "../../raw_stream.rs"]
mod raw_stream;
mod route;
#[cfg(not(windows))]
#[path = "../../sync_input.rs"]
mod sync_input;
mod terminal;
mod tree;
mod vault;

use std::{
	collections::{BTreeMap, HashSet},
	fmt::Write,
	io::IsTerminal,
	path::PathBuf,
	process::ExitCode,
	sync::{Arc, OnceLock},
	time::Duration,
};

use login::Login;
use russh::{
	Disconnect, client,
	keys::{
		HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key, ssh_key::Fingerprint,
	},
};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt, time::timeout};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
enum Error {
	#[error("{0}")]
	Message(&'static str),
	#[error("连接已停止 · {0}：{1}")]
	Stage(&'static str, &'static str),
	#[error("MINT-SSH/1 {0} {1}")]
	Probe(&'static str, &'static str),
	#[error("Invalid inventory at line {0}, column {1}")]
	Inventory(usize, usize),
	#[error(transparent)]
	Io(#[from] std::io::Error),
	#[error("SSH failed: {0}")]
	Ssh(#[from] russh::Error),
	#[error("SFTP failed: {0}")]
	Sftp(#[from] russh_sftp::client::error::Error),
}

type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
	// Endpoint labels and reasons must be local constants. Never include a
	// server rejection, catalog fields, a fingerprint or a key path.
	fn at(self, role: &'static str) -> Self {
		match self {
			Self::Stage(..) => self,
			Self::Message(reason) => Self::Stage(role, reason),
			_ => Self::Stage(role, "认证中断，请检查连接后手动重连"),
		}
	}
}

const TARGET: &str = "SSH 目标主机";

fn require(ok: bool, msg: &'static str) -> Result<()> {
	if ok { Ok(()) } else { Err(Error::Message(msg)) }
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Auth {
	#[default]
	Key,
	Password,
	Interactive,
}

fn default_keepalive() -> u16 {
	30
}

fn network_limit(seconds: u16, default: u16) -> Duration {
	Duration::from_secs(if seconds == 0 { default } else { seconds }.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
	id:          String,
	group:       String,
	host:        String,
	port:        u16,
	user:        String,
	#[serde(default)]
	fingerprint: String,
	identity:    PathBuf,
	#[serde(default)]
	auth:        Auth,
	#[serde(default)]
	remember:    bool,
	#[serde(default = "default_keepalive")]
	keepalive:   u16,
	#[serde(default)]
	timeout:     u16,
	#[serde(default)]
	prompt:      bool,
	#[serde(default)]
	tasks:       BTreeMap<String, String>,
	jump:        Option<Box<Host>>,
	proxy:       Option<route::Proxy>,
	#[serde(default)]
	forwards:    Vec<forward::Rule>,
	#[serde(default)]
	login:       Vec<terminal::LoginStep>,
}

fn valid_pin(pin: &str) -> bool {
	pin.parse::<Fingerprint>()
		.is_ok_and(|fp| fp.is_sha256() && fp.to_string() == pin)
}

fn parse(bytes: &[u8], probe: Option<&str>) -> Result<Vec<Host>> {
	parse_catalog(bytes, probe, false)
}

fn parse_catalog(bytes: &[u8], probe: Option<&str>, credentials: bool) -> Result<Vec<Host>> {
	let mut hosts: Vec<Host> =
		serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes))
			.map_err(|e| Error::Inventory(e.line(), e.column()))?;
	let mut seen = HashSet::new();
	let label = |s: &str| {
		!s.is_empty()
			&& s
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
	};
	for h in &hosts {
		require(label(&h.id) && seen.insert(h.id.clone()), "Invalid or duplicate host id")?;
		require(
			h.group.split('/').all(label) && h.tasks.keys().all(|k| label(k)),
			"Invalid group or task",
		)?;
		require(!h.host.is_empty() && !h.user.is_empty() && h.port != 0, "Invalid endpoint")?;
		require(h.keepalive <= 3600, "SSH 保活间隔应为 0 到 3600 秒")?;
		require(h.timeout <= 120, "SSH 超时应为 0 到 120 秒")?;
		match h.auth {
			Auth::Key => require(h.identity.is_absolute(), "Invalid identity")?,
			Auth::Password | Auth::Interactive => require(
				h.identity.as_os_str().is_empty() && !h.prompt,
				"使用密码或交互式验证时请清空私钥路径并关闭私钥口令提示",
			)?,
		}
		require(
			!h.remember || h.auth == Auth::Password || h.auth == Auth::Key && h.prompt,
			"仅支持保存登录密码或私钥口令",
		)?;
		require(!h.jump.as_ref().is_some_and(|jump| jump.remember), "跳板不可保存密码")?;
		route::validate(h)?;
		forward::validate(&h.forwards)?;
		terminal::validate(&h.login)?;
		let probing =
			probe == Some(h.id.as_str()) && (credentials || h.jump.is_some() || h.proxy.is_some());
		require(
			valid_pin(&h.fingerprint) || (probing && h.fingerprint.is_empty()),
			"请提供已核对的 OpenSSH SHA256 主机指纹",
		)?;
	}
	hosts.sort_by(|a, b| (&a.group, &a.id).cmp(&(&b.group, &b.id)));
	Ok(hosts)
}

// russh verifies the key exchange signature before this callback. Always
// reject the key here so a probe can never proceed to user authentication.
struct Probe(Arc<OnceLock<String>>);

impl client::Handler for Probe {
	type Error = russh::Error;

	async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
		if let PublicKeyOrCertificate::PublicKey { key, .. } = key {
			let _ = self.0.set(key.fingerprint(HashAlg::Sha256).to_string());
		}
		Ok(false)
	}
}

async fn fingerprint(host: &str, port: u16, seconds: u16) -> Result<String> {
	require(seconds <= 120, "SSH 超时应为 0 到 120 秒")?;
	require(
		!host.is_empty() && !host.chars().any(|c| c.is_control() || c.is_whitespace()) && port != 0,
		"请检查 SSH 主机地址和端口",
	)?;
	let pin = Arc::new(OnceLock::new());
	let _ = timeout(
		network_limit(seconds, 8),
		client::connect(Arc::default(), (host, port), Probe(pin.clone())),
	)
	.await
	.map_err(|_| Error::Message("获取 SSH 主机指纹超时"))?;
	pin.get()
		.cloned()
		.ok_or(Error::Message("无法获取 SSH 主机指纹，请检查地址、端口和网络"))
}

async fn routed_probe(h: &Host, desktop: bool) -> Result<String> {
	let mode = prompt::Mode::for_probe(desktop, route::requires_input(h))?;
	let limit = network_limit(h.timeout, 8);
	let socket = route::dial(h, mode, limit).await?;
	let pin = Arc::new(OnceLock::new());
	timeout(limit, async {
		let _ = client::connect_stream(Arc::default(), socket, Probe(pin.clone())).await;
		pin.get()
			.cloned()
			.ok_or(Error::Stage(TARGET, diagnostic::TARGET_PIN))
	})
	.await
	.map_err(|_| Error::Stage(TARGET, diagnostic::TARGET_TIMEOUT))?
}

struct Pinned {
	pin:       String,
	gate:      forward::Gate,
	#[cfg(windows)]
	challenge: Option<channel::first::Challenge>,
}

impl Pinned {
	fn known(h: &Host, gate: forward::Gate) -> Self {
		Self {
			pin: h.fingerprint.clone(),
			gate,
			#[cfg(windows)]
			challenge: None,
		}
	}
}

impl client::Handler for Pinned {
	type Error = russh::Error;

	async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
		let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
			return Ok(false);
		};
		let pin = key.fingerprint(HashAlg::Sha256).to_string();
		#[cfg(windows)]
		if let Some(challenge) = self.challenge.take() {
			let (accept, reply) = tokio::sync::oneshot::channel();
			if challenge.send((pin.clone(), accept)).is_err() || reply.await.is_err() {
				return Ok(false);
			}
			self.pin.clone_from(&pin);
		}
		Ok(pin == self.pin)
	}

	async fn server_channel_open_forwarded_tcpip(
		&mut self,
		channel: russh::Channel<client::Msg>,
		address: &str,
		port: u32,
		origin: &str,
		_origin_port: u32,
		reply: client::ChannelOpenHandle,
		_session: &mut client::Session,
	) -> Result<(), Self::Error> {
		forward::offer(&self.gate, address, port, origin, channel, reply);
		Ok(())
	}
}

fn config(h: &Host) -> Arc<client::Config> {
	let mut cfg = client::Config::default();
	cfg.keepalive_interval = (h.keepalive != 0).then(|| Duration::from_secs(h.keepalive.into()));
	cfg.keepalive_max = 3;
	Arc::new(cfg)
}

async fn pinned_stream(
	h: &Host,
	gate: forward::Gate,
	socket: Box<dyn route::Stream>,
	limit: Duration,
) -> Result<client::Handle<Pinned>> {
	timeout(limit, client::connect_stream(config(h), socket, Pinned::known(h, gate)))
		.await
		.map_err(|_| Error::Message(diagnostic::HANDSHAKE_TIMEOUT))?
		.map_err(|err| match err {
			russh::Error::UnknownKey => Error::Message(diagnostic::PIN),
			_ => Error::Message(diagnostic::HANDSHAKE),
		})
}

async fn handshake(h: &Host, gate: forward::Gate, login: &Login) -> Result<client::Handle<Pinned>> {
	let limit = network_limit(h.timeout, 15);
	login.stage("connecting").await?;
	let mode = if login.gui() {
		prompt::Mode::Gui(login)
	} else {
		prompt::Mode::Terminal
	};
	let socket = route::dial(h, mode, limit).await?;
	login.stage("host").await?;
	pinned_stream(h, gate, socket, limit)
		.await
		.map_err(|err| err.at(TARGET))
}

fn prompt(message: &str) -> Result<Zeroizing<String>> {
	// Use Unicode console output on legacy Windows code pages.
	let config = rpassword::ConfigBuilder::new()
		.output_writer(std::io::stdout())
		.build();
	rpassword::prompt_password_with_config(message, config)
		.map(Zeroizing::new)
		.map_err(|_| Error::Message("无法从终端读取 SSH 验证信息"))
}

fn saved_secret(vault: Option<&vault::Binding>) -> Option<Zeroizing<String>> {
	match vault.map(vault::Binding::password).transpose() {
		Ok(secret) => secret.flatten(),
		Err(_) => {
			eprintln!("无法读取 Windows 凭据，请手动输入验证信息");
			None
		},
	}
}

async fn credential(
	h: &Host,
	login: &Login,
	saved: Option<Zeroizing<String>>,
	attempt: u8,
) -> Result<login::Answer> {
	if let Some(secret) = saved {
		return Ok(login::Answer { secret, remember: false });
	}
	if login.gui() {
		let kind = if h.auth == Auth::Key {
			"passphrase"
		} else {
			"password"
		};
		return login
			.prompt(login::Prompt::target(h, kind, attempt, ""))
			.await;
	}
	let message = match (&h.auth, attempt) {
		(Auth::Key, 1) => "请输入私钥口令（输入时不显示，留空取消）：",
		(Auth::Key, _) => "解锁失败，请重新输入私钥口令（留空取消）：",
		(_, 1) => "目标主机：请输入 SSH 密码（输入时不显示，留空取消）：",
		_ => "目标主机：登录失败，请重新输入 SSH 密码（留空取消）：",
	};
	let secret = prompt(message)?;
	require(!secret.is_empty(), "已取消 SSH 登录")?;
	Ok(login::Answer { secret, remember: h.remember })
}

fn authenticated(vault: Option<&vault::Binding>, answer: login::Answer) {
	if answer.remember
		&& let Some(vault) = vault
		&& vault.store(&answer.secret).is_err()
	{
		eprintln!("SSH 已登录，但未能保存凭据。请检查连接设置与 Windows 凭据管理器");
	}
}

async fn password_login(
	h: &Host,
	mut session: client::Handle<Pinned>,
	vault: Option<&vault::Binding>,
	login: &Login,
) -> Result<client::Handle<Pinned>> {
	let limit = network_limit(h.timeout, 15);
	if !login.gui() {
		println!("SSH 已核对主机 {:?} 端口 {}", h.host, h.port);
	}
	// A stale stored secret counts towards the same three-attempt limit.
	let mut saved = saved_secret(vault);
	for attempt in 1..=3 {
		let answer = credential(h, login, saved.take(), attempt).await?;
		// russh takes an owned String. Erase our input buffer after each attempt.
		let reply = timeout(limit, session.authenticate_password(&h.user, answer.secret.as_str()))
			.await
			.map_err(|_| Error::Message("SSH 密码验证超时"))?
			.map_err(|_| Error::Message("SSH 密码验证中断，请重新连接"))?;
		let client::AuthResult::Failure { remaining_methods, partial_success } = reply else {
			authenticated(vault, answer);
			return Ok(session);
		};
		require(!partial_success, "服务器需要额外的身份验证")?;
		require(remaining_methods.contains(&russh::MethodKind::Password), "服务器不允许密码登录")?;
	}
	Err(Error::Message("SSH 登录失败，已尝试三次，请核对用户名和密码"))
}

const KEY_INVALID: &str = "无法读取私钥，请检查密钥和口令";
const KEY_DENIED: &str = "公钥认证未通过，请核对账号和公钥授权";

async fn unlock(
	h: &Host,
	vault: Option<&vault::Binding>,
	login: &Login,
) -> Result<(russh::keys::PrivateKey, Option<login::Answer>)> {
	use russh::keys::decode_secret_key;
	use tokio::io::AsyncReadExt;

	const INVALID: Error = Error::Stage(TARGET, KEY_INVALID);
	// The selected file cannot silently change between retries. Do not ask
	// for, retrieve, or store a passphrase for an unencrypted key.
	let mut text = Zeroizing::new(String::new());
	tokio::fs::File::open(&h.identity)
		.await
		.map_err(|_| INVALID)?
		.take(1024 * 1024 + 1)
		.read_to_string(&mut text)
		.await
		.map_err(|_| INVALID)?;
	if text.len() > 1024 * 1024 {
		return Err(INVALID);
	}
	match decode_secret_key(&text, None) {
		Ok(key) => return Ok((key, None)),
		Err(russh::keys::Error::KeyIsEncrypted) if h.prompt => (),
		Err(_) if h.prompt && text.trim_start().starts_with("PuTTY-User-Key-File-") => (),
		Err(_)
			if h.prompt
				&& text
					.trim_start()
					.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----") =>
		{
			()
		},
		Err(_) => return Err(INVALID),
	}
	let text = Arc::new(text);
	let mut saved = saved_secret(vault);
	for attempt in 1..=3 {
		let answer = credential(h, login, saved.take(), attempt).await?;
		let text = text.clone();
		let (key, answer) = tokio::task::spawn_blocking(move || {
			(decode_secret_key(&text, Some(&answer.secret)), answer)
		})
		.await
		.map_err(|_| INVALID)?;
		if let Ok(key) = key {
			return Ok((key, answer.remember.then_some(answer)));
		}
	}
	Err(INVALID)
}

async fn connect(
	h: &Host,
	gate: forward::Gate,
	vault: Option<&vault::Binding>,
	verified: Option<client::Handle<Pinned>>,
	login: &Login,
) -> Result<client::Handle<Pinned>> {
	// Preserve the original non-GUI key prompt and order for existing CLI
	// launches. A stored credential is only read after host verification.
	let cli_key = if h.auth == Auth::Key && !login.gui() && vault.is_none() {
		let pass = if h.prompt {
			Some(Zeroizing::new(rpassword::prompt_password("Key passphrase: ")?))
		} else {
			None
		};
		Some(
			load_secret_key(&h.identity, pass.as_ref().map(|p| p.as_str()))
				.map_err(|_| Error::Stage(TARGET, KEY_INVALID))?,
		)
	} else {
		None
	};
	let mut session = match verified {
		Some(session) => session,
		None => handshake(h, gate, login).await?,
	};
	login.stage("auth").await?;
	if h.auth != Auth::Key {
		return if h.auth == Auth::Password {
			password_login(h, session, vault, login).await
		} else {
			interactive::login(h, session, login).await
		}
		.map_err(|err| err.at(TARGET));
	}
	let (key, answer) = match cli_key {
		Some(key) => (key, None),
		None => unlock(h, vault, login).await?,
	};
	timeout(network_limit(h.timeout, 15), async {
		let auth = session
			.authenticate_publickey(&h.user, PrivateKeyWithHashAlg::new(Arc::new(key), None))
			.await
			.map_err(|_| Error::Stage(TARGET, diagnostic::KEY_LOST))?;
		if !auth.success() {
			let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
			let _ = timeout(Duration::from_secs(2), session).await;
			return Err(Error::Stage(TARGET, KEY_DENIED));
		}
		if let Some(answer) = answer {
			authenticated(vault, answer);
		}
		Ok(session)
	})
	.await
	.map_err(|_| Error::Stage(TARGET, diagnostic::KEY_TIMEOUT))?
}

struct Console;

impl Drop for Console {
	fn drop(&mut self) {
		let _ = crossterm::terminal::disable_raw_mode();
	}
}

async fn transfer(session: &client::Handle<Pinned>, args: &[String]) -> Result<u8> {
	let channel = session.channel_open_session().await?;
	channel.request_subsystem(true, "sftp").await?;
	let sftp = SftpSession::new(channel.into_stream()).await?;
	match args {
		[_, path] => {
			for entry in sftp.read_dir(path.as_str()).await? {
				println!("{:?}", entry.file_name());
			}
		},
		[op, src, dst] if op == "put" => {
			let mut input = tokio::fs::File::open(src).await?;
			let mut output = sftp
				.open_with_flags(
					dst.as_str(),
					OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
				)
				.await?;
			let n = tokio::io::copy(&mut input, &mut output).await?;
			output.shutdown().await?;
			println!("Uploaded {n} bytes");
		},
		_ => return Err(Error::Message("Bad transfer arguments")),
	}
	sftp.close().await?;
	Ok(0)
}

const USAGE: &str = "mint-ssh --fingerprint HOST PORT [TIMEOUT]\nmint-ssh --quick-shell HOST PORT \
                     USER SHA256:FINGERPRINT\nmint-ssh [--expected-sha256 HEX] INVENTORY [ID \
                     (shell | files | probe | probe-route | run TASK | ls REMOTE | list-json \
                     REMOTE | put LOCAL REMOTE | get REMOTE LOCAL [--max-bytes N] | put-tree PLAN \
                     [--apply SHA256] | build-checkout PLAN PLANHASH [--receive DIR DIRID])]";

fn main() -> ExitCode {
	match execute() {
		Ok(code) => code,
		Err(error) => {
			eprintln!("{error}");
			ExitCode::FAILURE
		},
	}
}

fn execute() -> Result<ExitCode> {
	let rt = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()?;
	let result = rt.block_on(start());
	// Do not wait on a pending blocking console read after the SSH channel
	// closes.
	rt.shutdown_background();
	result
}

fn quick_host(args: &[String]) -> Result<Host> {
	let [host, port, user, pin] = args else {
		return Err(Error::Message("用法：mint-ssh --quick-shell 主机地址 端口 用户名 SHA256:指纹"));
	};
	let port = port
		.parse::<u16>()
		.ok()
		.filter(|&p| p != 0)
		.ok_or(Error::Message("SSH 端口无效"))?;
	for field in [host, user] {
		require(
			!field.is_empty()
				&& field.len() <= 255
				&& !field.chars().any(|c| c.is_control() || c.is_whitespace()),
			"请检查临时 SSH 连接的主机地址和用户名",
		)?;
	}
	require(valid_pin(pin), "请提供已核对的 OpenSSH SHA256 主机指纹")?;
	Ok(Host {
		id: "quick".into(),
		group: "quick".into(),
		host: host.clone(),
		port,
		user: user.clone(),
		fingerprint: pin.clone(),
		auth: Auth::Password,
		remember: false,
		identity: PathBuf::new(),
		prompt: false,
		keepalive: default_keepalive(),
		timeout: 0,
		tasks: BTreeMap::new(),
		jump: None,
		proxy: None,
		forwards: Vec::new(),
		login: Vec::new(),
	})
}

fn inventory_digest(bytes: &[u8]) -> String {
	sha256_hex(Sha256::digest(bytes))
}

fn sha256_hex(bytes: sha2::digest::Output<Sha256>) -> String {
	let mut actual = String::with_capacity(64);
	for byte in bytes {
		write!(actual, "{byte:02x}").expect("writing to a string");
	}
	actual
}

// The desktop gives each newly opened shell a fresh local channel. The
// daemon removes that channel from restart and restore records. A restored
// native catalog is still good for authentication, never for replay.
fn manager_catalog(path: &str, host: &Host) -> bool {
	host.group == "manager"
		&& std::path::Path::new(path)
			.file_name()
			.is_some_and(|name| name.eq_ignore_ascii_case(format!("shell-{}.json", host.id).as_str()))
}

fn managed_id(h: &Host) -> bool {
	h.group == "manager"
		&& h.id.len() == 32
		&& h
			.id
			.bytes()
			.all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

async fn start() -> Result<ExitCode> {
	let mut args = std::env::args().skip(1);
	let mut first = args.next().ok_or(Error::Message(USAGE))?;
	#[cfg(windows)]
	if first == "--gui-login-version" {
		require(args.next().is_none(), USAGE)?;
		println!("1");
		return Ok(ExitCode::SUCCESS);
	}
	let mut gui = false;
	let files_channel = if first == "--files-channel" {
		let endpoint = args.next().ok_or(Error::Message(USAGE))?;
		first = args.next().ok_or(Error::Message(USAGE))?;
		if first == "--gui-login" {
			require(
				cfg!(windows) && std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
				USAGE,
			)?;
			gui = true;
			first = args.next().ok_or(Error::Message(USAGE))?;
		}
		require(
			matches!(
				first.as_str(),
				"--expected-sha256"
					| "--quick-shell"
					| "--first-route"
					| "--first-route-skip-login"
					| "--skip-login"
					| "--run-login"
			),
			USAGE,
		)?;
		Some(endpoint)
	} else {
		None
	};
	let gui_address = files_channel.as_deref().filter(|_| gui);
	// An explicit login choice belongs to one desktop launch. Reject it
	// in restored arguments (the per-launch desktop channel was stripped).
	let login_choice = match first.as_str() {
		"--skip-login" => Some(false),
		"--run-login" => Some(true),
		_ => None,
	};
	if login_choice.is_some() {
		require(cfg!(windows) && files_channel.is_some(), USAGE)?;
		first = args.next().ok_or(Error::Message(USAGE))?;
		require(first == "--expected-sha256", USAGE)?;
	}
	let skip_first = first == "--first-route-skip-login";
	let first_route = first == "--first-route" || skip_first;
	if first_route {
		require(cfg!(windows) && files_channel.is_some(), USAGE)?;
		first = args.next().ok_or(Error::Message(USAGE))?;
		require(first == "--expected-sha256", USAGE)?;
	}
	if first == "--quick-shell" {
		let h = quick_host(&args.collect::<Vec<_>>())?;
		return login::run(&h, gui_address, async |login| {
			dispatch(
				&h,
				vec!["shell".into()],
				None,
				#[cfg(windows)]
				files_channel.as_deref().map(channel::Launch::prepare),
				None,
				login,
			)
			.await
		})
		.await;
	}
	if first == "--fingerprint" {
		let usage = "用法：mint-ssh --fingerprint 主机地址 端口 [超时秒数]";
		let host = args.next().ok_or(Error::Message(usage))?;
		let port = args
			.next()
			.and_then(|s| s.parse().ok())
			.ok_or(Error::Message(usage))?;
		let seconds = args
			.next()
			.map(|s| s.parse())
			.transpose()
			.map_err(|_| Error::Message(usage))?
			.unwrap_or(0);
		require(args.next().is_none(), usage)?;
		println!("{}", fingerprint(&host, port, seconds).await?);
		return Ok(ExitCode::SUCCESS);
	}
	let (path, expected) = if first == "--expected-sha256" {
		let digest = args.next().ok_or(Error::Message(USAGE))?;
		(args.next().ok_or(Error::Message(USAGE))?, Some(digest))
	} else {
		(first, None)
	};
	let mut catalog = std::fs::File::open(&path)?;
	let mut bytes = Vec::new();
	std::io::Read::read_to_end(&mut catalog, &mut bytes)?;
	if let Some(expected) = &expected {
		require(
			*expected == inventory_digest(&bytes),
			"Inventory changed. Review the connection again",
		)?;
	}
	let id = args.next();
	let args = args.collect::<Vec<_>>();
	require(
		files_channel.is_none()
			|| matches!(args.as_slice(), [op] if op == "shell" || op == "files") && id.is_some(),
		USAGE,
	)?;
	if args.first().is_some_and(|s| s == "build-checkout") {
		require(
			expected.is_some() && !first_route && files_channel.is_none(),
			"Build requires a reviewed catalog digest",
		)?;
	}
	let desktop = matches!(args.as_slice(), [op] if op == "probe-route");
	let probe = desktop || matches!(args.as_slice(), [op] if op == "probe");
	require(!probe || expected.is_some(), "指纹探测需要核对清单摘要")?;
	let credential = matches!(args.as_slice(), [op] if matches!(op.as_str(),
		"credential-set" | "credential-promote" | "credential-status" | "credential-forget"));
	let mut hosts = if credential {
		parse_catalog(&bytes, id.as_deref(), true)?
	} else {
		parse(&bytes, id.as_deref().filter(|_| probe || first_route))?
	};
	let single = hosts.len() == 1;
	let Some(id) = id else {
		for h in hosts {
			println!("{}/{}  {:?}", h.group, h.id, h.tasks.keys().collect::<Vec<_>>());
		}
		return Ok(ExitCode::SUCCESS);
	};
	let h = hosts
		.iter_mut()
		.find(|h| h.id == id)
		.ok_or(Error::Message("Unknown host"))?;
	if login_choice.is_some() || skip_first {
		require(
			single
				&& (if skip_first {
					h.fingerprint.is_empty() && !h.login.is_empty()
				} else {
					valid_pin(&h.fingerprint)
				})
				&& managed_id(h)
				&& expected.is_some()
				&& manager_catalog(&path, h)
				&& matches!(args.as_slice(), [op] if op == "shell")
				&& std::io::stdin().is_terminal()
				&& std::io::stdout().is_terminal(),
			USAGE,
		)?;
		if login_choice == Some(false) {
			h.login.clear();
		}
	}
	if !h.login.is_empty()
		&& matches!(args.as_slice(), [op] if op == "shell")
		&& expected.is_some()
		&& files_channel.is_none()
		&& manager_catalog(&path, h)
	{
		h.login.clear();
		eprintln!("[Mint] Login steps skipped on resume. Open the profile again to run them.");
	}
	#[cfg(windows)]
	if first_route {
		require(single && h.fingerprint.is_empty() && route::requires_input(h), USAGE)?;
		let address = files_channel.as_deref().ok_or(Error::Message(USAGE))?;
		drop(catalog);
		let launch = channel::Launch::prepare(address)?;
		return login::run(h, gui_address, async |login| {
			let mut verified = channel::first::confirm(h, &path, &bytes, &launch, login).await?;
			// Compare the complete catalog, including steps, before applying the
			// user's choice to this shell. Leave the credential binding intact.
			if skip_first {
				verified.host.login.clear();
			}
			dispatch(
				&verified.host,
				args,
				verified.binding.as_ref(),
				Some(Ok(launch)),
				Some((verified.session, verified.gate)),
				login,
			)
			.await
		})
		.await;
	}
	if probe {
		require(!desktop || h.jump.is_some() || h.proxy.is_some(), "请先配置跳板或代理")?;
		let pin = routed_probe(h, desktop).await.map_err(|err| {
			if h.jump.is_some()
				&& !std::io::stderr().is_terminal()
				&& std::env::var_os("MINT_SSH_PROBE_DIAGNOSTIC").as_deref()
					== Some(std::ffi::OsStr::new("1"))
			{
				diagnostic::for_probe(err)
			} else {
				err
			}
		})?;
		println!("{pin}");
		return Ok(ExitCode::SUCCESS);
	}
	let binding = if h.remember {
		require(single && expected.is_some(), "保存密码需要单个已核对摘要的连接")?;
		let dedicated = credential && managed_id(h);
		if credential
			&& (h.fingerprint.is_empty()
				|| matches!(args[0].as_str(), "credential-set" | "credential-promote"))
		{
			require(dedicated, "请在连接设置中管理凭据")?;
		}
		Some(vault::Binding::new(h, &path, bytes, &catalog, dedicated)?)
	} else {
		None
	};
	drop(catalog);
	if credential {
		let binding = binding.ok_or(Error::Message("请先启用保存密码"))?;
		match args[0].as_str() {
			"credential-set" => {
				vault::set(&binding)?;
				println!("saved");
			},
			"credential-promote" => println!(
				"{}",
				if binding.promote()? {
					"saved"
				} else {
					"missing"
				}
			),
			"credential-status" => println!(
				"{}",
				if binding.exists()? {
					"saved"
				} else {
					"missing"
				}
			),
			_ => binding.forget()?,
		}
		return Ok(ExitCode::SUCCESS);
	}
	// Keep the process object pinned through authentication. Normal launches
	// can tolerate an unavailable optional files channel. An explicit login
	// choice cannot.
	#[cfg(windows)]
	let launch = if login_choice.is_some() || gui {
		let address = files_channel.as_deref().ok_or(Error::Message(USAGE))?;
		Some(Ok(channel::Launch::prepare(address)?))
	} else {
		files_channel.as_deref().map(channel::Launch::prepare)
	};
	login::run(h, gui_address, async |login| {
		dispatch(
			h,
			args,
			binding.as_ref(),
			#[cfg(windows)]
			launch,
			None,
			login,
		)
		.await
	})
	.await
}

async fn dispatch(
	h: &Host,
	args: Vec<String>,
	binding: Option<&vault::Binding>,
	#[cfg(windows)] files_channel: Option<Result<channel::Launch<'_>>>,
	connected: Option<(client::Handle<Pinned>, forward::Gate)>,
	login: &Login,
) -> Result<ExitCode> {
	let files = matches!(args.as_slice(), [op] if op == "files");
	let build = matches!(args.as_slice(), [op,..] if op=="build-checkout");
	if build {
		require(
			std::io::stdin().is_terminal()
				&& std::io::stdout().is_terminal()
				&& std::io::stderr().is_terminal()
				&& valid_pin(&h.fingerprint),
			"Build requires a console and a verified host",
		)?;
	} else if h.auth != Auth::Key || h.remember || files || route::requires_input(h) {
		require(
			(files || matches!(args.as_slice(), [op] if op == "shell"))
				&& std::io::stdin().is_terminal()
				&& std::io::stdout().is_terminal(),
			"请在交互式终端打开 SSH 或 SFTP，后台文件传输和任务请使用私钥",
		)?;
	}
	enum Action<'a> {
		Run(Option<&'a str>),
		Files,
		Transfer,
		Browse(browse::Request<'a>),
		Tree(tree::Batch),
		Build(checkout::Batch),
	}
	let action = match args.as_slice() {
		[op] if op == "shell" => Action::Run(None),
		[op] if op == "files" => Action::Files,
		[op, name] if op == "run" => Action::Run(Some(
			h.tasks
				.get(name)
				.ok_or(Error::Message("Unknown task"))?
				.as_str(),
		)),
		[op, _] if op == "ls" => Action::Transfer,
		[op, _, _] if op == "put" => Action::Transfer,
		[op, ..] if op == "list-json" || op == "get" => Action::Browse(browse::parse(h, &args)?),
		[op, plan, digest] if op == "build-checkout" => {
			Action::Build(checkout::prepare(plan, digest, None)?)
		},
		[op, plan, digest, flag, dir, id] if op == "build-checkout" && flag == "--receive" => {
			Action::Build(checkout::prepare(plan, digest, Some((dir, id)))?)
		},
		[op, plan, rest @ ..] if op == "put-tree" => {
			let Some(batch) = tree::prepare(h, plan, rest)? else {
				return Ok(ExitCode::SUCCESS);
			};
			Action::Tree(batch)
		},
		_ => return Err(Error::Message(USAGE)),
	};
	let (verified, gate) = match connected {
		Some((session, gate)) => (Some(session), gate),
		None => (None, forward::Gate::default()),
	};
	let session = connect(h, gate.clone(), binding, verified, login).await?;
	login.stage("shell").await?;
	let mut pending = None;
	let code = match action {
		Action::Run(None) => {
			#[cfg(windows)]
			let control = files_channel
				.as_ref()
				.and_then(|launch| launch.as_ref().ok())
				.and_then(|launch| channel::forwarding::Control::open(launch, h));
			forward::managed(&session, |opens| {
				let shell = forward::shell(
					&session,
					opens,
					#[cfg(windows)]
					control,
					h,
					gate,
					login,
					terminal::run(&session, None, &h.login, login),
				);
				#[cfg(windows)]
				let shell = channel::with_files(&session, h, files_channel, shell);
				shell
			})
			.await
		},
		Action::Run(cmd) => terminal::run(&session, cmd, &[], login).await,
		Action::Files => {
			let prompt = terminal::files(&session, login);
			#[cfg(windows)]
			let prompt = channel::with_files(&session, h, files_channel, prompt);
			prompt.await
		},
		Action::Transfer => transfer(&session, &args).await,
		Action::Browse(request) => request.fetch(&session).await.map(|reply| {
			pending = Some(reply);
			0
		}),
		Action::Tree(batch) => batch.upload(&session).await,
		Action::Build(batch) => batch.run(&session).await,
	};
	session
		.disconnect(Disconnect::ByApplication, "", "")
		.await?;
	let _ = timeout(Duration::from_secs(2), session).await;
	if let Some(reply) = pending {
		reply.publish()?;
	}
	Ok(ExitCode::from(code?))
}
