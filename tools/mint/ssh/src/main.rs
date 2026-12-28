//! Each invocation owns one transport. A catalog is private local data.
mod browse;
mod tree;

use std::{
	collections::{BTreeMap, HashSet},
	fmt::Write,
	io::IsTerminal,
	path::PathBuf,
	process::ExitCode,
	sync::Arc,
	time::Duration,
};

use crossterm::terminal;
use russh::{
	ChannelMsg, Disconnect, client,
	keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key},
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
		require(
			h.identity.is_absolute() && !h.host.is_empty() && !h.user.is_empty() && h.port != 0,
			"Invalid endpoint or identity",
		)?;
		require(
			h.fingerprint.starts_with("SHA256:") && h.fingerprint.len() == 50,
			"Expected an OpenSSH SHA256 fingerprint",
		)?;
	}
	hosts.sort_by(|a, b| (&a.group, &a.id).cmp(&(&b.group, &b.id)));
	Ok(hosts)
}

struct Pinned(String);

impl client::Handler for Pinned {
	type Error = russh::Error;

	async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
		Ok(matches!(key, PublicKeyOrCertificate::PublicKey {key,..}
            if key.fingerprint(HashAlg::Sha256).to_string() == self.0))
	}
}

async fn connect(h: &Host) -> Result<client::Handle<Pinned>> {
	let pass = if h.prompt {
		Some(Zeroizing::new(rpassword::prompt_password("Key passphrase: ")?))
	} else {
		None
	};
	let key = load_secret_key(&h.identity, pass.as_ref().map(|p| p.as_str()))
		.map_err(|_| Error::Message("Cannot load identity"))?;
	drop(pass);
	let mut cfg = client::Config::default();
	cfg.keepalive_interval = Some(Duration::from_secs(30));
	cfg.keepalive_max = 3;
	timeout(Duration::from_secs(15), async {
		let mut session =
			client::connect(Arc::new(cfg), (h.host.as_str(), h.port), Pinned(h.fingerprint.clone()))
				.await
				.map_err(|_| Error::Message("SSH connection or host key check failed"))?;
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

const USAGE: &str = "mint-ssh [--expected-sha256 HEX] INVENTORY [ID (shell | run TASK | ls REMOTE \
                     | list-json REMOTE | put LOCAL REMOTE | get REMOTE LOCAL [--max-bytes N] | \
                     put-tree PLAN [--apply SHA256])]";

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

async fn start() -> Result<ExitCode> {
	let mut args = std::env::args().skip(1);
	let first = args.next().ok_or(Error::Message(USAGE))?;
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
	let args = args.collect::<Vec<_>>();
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
