//! Each invocation owns one transport. A catalog is private local data.
mod browse;
mod interactive;
mod tree;

use std::{
	collections::{BTreeMap, HashSet},
	fmt::Write,
	io::IsTerminal,
	path::PathBuf,
	process::ExitCode,
	sync::{Arc, OnceLock},
	time::Duration,
};

use crossterm::terminal;
use russh::{
	ChannelMsg, Disconnect, client,
	keys::{
		HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key, ssh_key::Fingerprint,
	},
};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	time::timeout,
};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
enum Error {
	#[error("{0}")]
	Message(&'static str),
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
	fingerprint: String,
	identity:    PathBuf,
	#[serde(default)]
	auth:        Auth,
	#[serde(default = "default_keepalive")]
	keepalive:   u16,
	#[serde(default)]
	timeout:     u16,
	#[serde(default)]
	prompt:      bool,
	#[serde(default)]
	tasks:       BTreeMap<String, String>,
}

fn parse(bytes: &[u8]) -> Result<Vec<Host>> {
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
			h.fingerprint.starts_with("SHA256:") && h.fingerprint.len() == 50,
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

struct Pinned(String);

impl client::Handler for Pinned {
	type Error = russh::Error;

	async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
		Ok(matches!(key, PublicKeyOrCertificate::PublicKey {key,..}
            if key.fingerprint(HashAlg::Sha256).to_string() == self.0))
	}
}

async fn handshake(h: &Host) -> Result<client::Handle<Pinned>> {
	let mut cfg = client::Config::default();
	cfg.keepalive_interval = (h.keepalive != 0).then(|| Duration::from_secs(h.keepalive.into()));
	cfg.keepalive_max = 3;
	client::connect(Arc::new(cfg), (h.host.as_str(), h.port), Pinned(h.fingerprint.clone()))
		.await
		.map_err(|_| {
			Error::Message("SSH 连接失败或主机指纹不匹配，请核对地址、端口和指纹 (host key)")
		})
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

async fn password_login(h: &Host) -> Result<client::Handle<Pinned>> {
	let limit = network_limit(h.timeout, 15);
	let mut session = timeout(limit, handshake(h))
		.await
		.map_err(|_| Error::Message("SSH 连接超时"))??;
	println!("SSH 已核对主机 {:?} 端口 {}", h.host, h.port);
	for attempt in 1..=3 {
		let secret = prompt(if attempt == 1 {
			"请输入 SSH 密码（输入时不显示，留空取消）："
		} else {
			"登录失败，请重新输入 SSH 密码（留空取消）："
		})?;
		require(!secret.is_empty(), "已取消 SSH 登录")?;
		// russh takes an owned String. Erase our input buffer after each attempt.
		let reply = timeout(limit, session.authenticate_password(&h.user, secret.as_str()))
			.await
			.map_err(|_| Error::Message("SSH 密码验证超时"))?
			.map_err(|_| Error::Message("SSH 密码验证中断，请重新连接"))?;
		drop(secret);
		let client::AuthResult::Failure { remaining_methods, partial_success } = reply else {
			return Ok(session);
		};
		require(!partial_success, "服务器需要额外的身份验证")?;
		require(remaining_methods.contains(&russh::MethodKind::Password), "服务器不允许密码登录")?;
	}
	Err(Error::Message("SSH 登录失败，已尝试三次，请核对用户名和密码"))
}

async fn connect(h: &Host) -> Result<client::Handle<Pinned>> {
	match h.auth {
		Auth::Key => {},
		Auth::Password => return password_login(h).await,
		Auth::Interactive => return interactive::login(h).await,
	}
	let pass = if h.prompt {
		Some(Zeroizing::new(rpassword::prompt_password("Key passphrase: ")?))
	} else {
		None
	};
	let key = load_secret_key(&h.identity, pass.as_ref().map(|p| p.as_str()))
		.map_err(|_| Error::Message("Cannot load identity"))?;
	drop(pass);
	timeout(network_limit(h.timeout, 15), async {
		let mut session = handshake(h).await?;
		let auth = session
			.authenticate_publickey(&h.user, PrivateKeyWithHashAlg::new(Arc::new(key), None))
			.await?;
		if !auth.success() {
			let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
			let _ = timeout(Duration::from_secs(2), session).await;
			return Err(Error::Message("Public key authentication failed"));
		}
		Ok(session)
	})
	.await
	.map_err(|_| Error::Message("SSH login timed out"))?
}

struct Console;

impl Drop for Console {
	fn drop(&mut self) {
		let _ = terminal::disable_raw_mode();
	}
}

async fn run(session: &client::Handle<Pinned>, command: Option<&str>) -> Result<u8> {
	let mut channel = session.channel_open_session().await?;
	let mut stdin = tokio::io::stdin();
	let mut buf = [0; 4096];
	let mut size = (80, 24);
	let mut poll = tokio::time::interval(Duration::from_millis(250));
	let mut input = command.is_none();
	let _console = if let Some(cmd) = command {
		channel.exec(true, cmd).await?;
		channel.eof().await?;
		None
	} else {
		let console = if std::io::stdin().is_terminal() {
			size = terminal::size()?;
			terminal::enable_raw_mode()?;
			Some(Console)
		} else {
			None
		};
		channel
			.request_pty(true, "xterm-256color", size.0.into(), size.1.into(), 0, 0, &[])
			.await?;
		channel.request_shell(true).await?;
		console
	};
	let mut out = tokio::io::stdout();
	let mut err = tokio::io::stderr();
	let mut status = None;
	loop {
		tokio::select! {
					n=stdin.read(&mut buf), if input => {
		let n=n?;
		if n==0 {channel.eof().await?;input=false;} else {channel.data(&buf[..n]).await?;}
		}
		_ = poll.tick(), if _console.is_some() => {
						 if let Ok(next) = terminal::size() && size != next {
							  size = next;
							  channel.window_change(size.0.into(),size.1.into(),0,0).await?;
						 }
					}
					msg = channel.wait() => match msg {
						 Some(ChannelMsg::Data {data}) => { out.write_all(&data).await?; out.flush().await?; }
						 Some(ChannelMsg::ExtendedData {data,..}) => { err.write_all(&data).await?; err.flush().await?; }
						 Some(ChannelMsg::ExitStatus {exit_status}) => status = Some(u8::try_from(exit_status).unwrap_or(255)),
						 Some(ChannelMsg::Failure | ChannelMsg::ExitSignal {..}) => return Err(Error::Message("Remote request failed")),
						 None | Some(ChannelMsg::Close) => break,
						 _ => {}
					}
			  }
	}
	status.ok_or(Error::Message("Disconnected without an exit status"))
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
                     (shell | run TASK | ls REMOTE | list-json REMOTE | put LOCAL REMOTE | get \
                     REMOTE LOCAL [--max-bytes N] | put-tree PLAN [--apply SHA256])]";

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
	require(
		pin.parse::<Fingerprint>()
			.is_ok_and(|fp| fp.is_sha256() && fp.to_string() == *pin),
		"请提供已核对的 OpenSSH SHA256 主机指纹",
	)?;
	Ok(Host {
		id: "quick".into(),
		group: "quick".into(),
		host: host.clone(),
		port,
		user: user.clone(),
		fingerprint: pin.clone(),
		auth: Auth::Password,
		identity: PathBuf::new(),
		prompt: false,
		keepalive: default_keepalive(),
		timeout: 0,
		tasks: BTreeMap::new(),
	})
}

async fn start() -> Result<ExitCode> {
	let mut args = std::env::args().skip(1);
	let first = args.next().ok_or(Error::Message(USAGE))?;
	if first == "--quick-shell" {
		let h = quick_host(&args.collect::<Vec<_>>())?;
		return dispatch(&h, vec!["shell".into()]).await;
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
	let bytes = std::fs::read(path)?;
	if let Some(expected) = expected {
		let mut actual = String::with_capacity(64);
		for byte in Sha256::digest(&bytes) {
			write!(actual, "{byte:02x}").expect("writing to a string");
		}
		require(expected == actual, "Inventory changed. Review the connection again")?;
	}
	let hosts = parse(&bytes)?;
	let Some(id) = args.next() else {
		for h in hosts {
			println!("{}/{}  {:?}", h.group, h.id, h.tasks.keys().collect::<Vec<_>>());
		}
		return Ok(ExitCode::SUCCESS);
	};
	let h = hosts
		.iter()
		.find(|h| h.id == id)
		.ok_or(Error::Message("Unknown host"))?;
	dispatch(h, args.collect()).await
}

async fn dispatch(h: &Host, args: Vec<String>) -> Result<ExitCode> {
	if h.auth != Auth::Key {
		require(
			matches!(args.as_slice(), [op] if op == "shell")
				&& std::io::stdin().is_terminal()
				&& std::io::stdout().is_terminal(),
			"密码和交互式验证仅支持 SSH 终端，文件传输和任务请使用私钥",
		)?;
	}
	enum Action<'a> {
		Run(Option<&'a str>),
		Transfer,
		Browse(browse::Request<'a>),
		Tree(tree::Batch),
	}
	let action = match args.as_slice() {
		[op] if op == "shell" => Action::Run(None),
		[op, name] if op == "run" => Action::Run(Some(
			h.tasks
				.get(name)
				.ok_or(Error::Message("Unknown task"))?
				.as_str(),
		)),
		[op, _] if op == "ls" => Action::Transfer,
		[op, _, _] if op == "put" => Action::Transfer,
		[op, ..] if op == "list-json" || op == "get" => Action::Browse(browse::parse(h, &args)?),
		[op, plan, rest @ ..] if op == "put-tree" => {
			let Some(batch) = tree::prepare(h, plan, rest)? else {
				return Ok(ExitCode::SUCCESS);
			};
			Action::Tree(batch)
		},
		_ => return Err(Error::Message(USAGE)),
	};
	let session = connect(h).await?;
	let mut pending = None;
	let code = match action {
		Action::Run(cmd) => run(&session, cmd).await,
		Action::Transfer => transfer(&session, &args).await,
		Action::Browse(request) => request.fetch(&session).await.map(|reply| {
			pending = Some(reply);
			0
		}),
		Action::Tree(batch) => batch.upload(&session).await,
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
