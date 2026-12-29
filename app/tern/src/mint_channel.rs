//! Per-launch local side channels for the bundled terminal helpers. The
//! terminal keeps ownership of stdin. File operations and device controls
//! never pass through the PTY or require an extra network login.

use std::{
	env, io,
	path::{Path, PathBuf},
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

use flume::{Receiver, Sender};
use serde_json::Value;
use stencil_thread::{Qos, Wake};
use tokio::{
	io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
	sync::oneshot,
};
use zeroize::Zeroizing;

pub(crate) mod login;

const MAX_REQUEST: usize = 32 * 1024;
const MAX_EVENT: u64 = 256 * 1024;
const ENDED: &str = "连接已结束 / Connection closed";
const INVALID: &str = "无法识别此连接 / Invalid connection";
const BUSY: &str = "操作队列已满，请稍后重试 / Request queue full";

pub(crate) struct Launch {
	/// Stable user-facing name. A terminal title can be set by the remote.
	pub(crate) title:         String,
	/// The GUI login exchange is scoped to one live, local helper process.
	pub(crate) login:         Option<Box<login::Login>>,
	/// Only saved SSH shells opened in this window. No command or session
	/// credentials.
	pub(crate) rejoin:        Option<crate::mint_store::rejoin::Ticket>,
	/// Sanitized quick address only, scoped to this launch and never restored.
	pub(crate) quick_address: Option<String>,
	pub(crate) kind:          &'static str,
	pub(crate) shell:         bool,
	pub(crate) id:            String,
}

fn file_name(program: &str, file: &str) -> bool {
	Path::new(program)
		.file_name()
		.is_some_and(|s| s.eq_ignore_ascii_case(file))
}

fn helper(program: &str, args: &[String]) -> Option<&'static str> {
	if file_name(program, "mint-ssh.exe")
		&& (args.first().is_some_and(|s| s == "--quick-shell")
			|| args
				.last()
				.is_some_and(|s| matches!(s.as_str(), "shell" | "files")))
	{
		Some("files")
	} else if file_name(program, "mint-device.exe")
		&& !args.iter().any(|arg| arg == "--receive-ms")
		&& args
			.first()
			.is_some_and(|s| matches!(s.as_str(), "tcp" | "serial"))
	{
		Some("debug")
	} else {
		None
	}
}

impl Launch {
	/// Called only on direct launches prepared by the native Mint picker.
	pub(crate) fn attach(argv: &mut Vec<String>) -> Option<Self> {
		let (program, args) = argv.split_first()?;
		let kind = helper(program, args)?;
		let shell = kind == "files"
			&& (args.first().is_some_and(|a| a == "--quick-shell")
				|| args.last().is_some_and(|a| a == "shell"));
		let login =
			(kind == "files" && login::supported(program)).then(|| Box::new(login::Login::new(args)));
		let mut bytes = [0; 16];
		getrandom::fill(&mut bytes).ok()?;
		let id = stencil_encoding::hex::encode(&bytes);
		let endpoint = format!("{id}:{}", std::process::id());
		if kind == "files" {
			argv.splice(1..1, ["--files-channel".to_owned(), endpoint]);
			if login.is_some() {
				argv.insert(3, "--gui-login".into());
			}
		} else {
			argv.extend(["--debug-channel".to_owned(), endpoint]);
		}
		Some(Self { kind, shell, id, title: String::new(), login, quick_address: None, rejoin: None })
	}
}

fn valid_id(id: &str) -> bool {
	id.len() == 32
		&& id
			.bytes()
			.all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// The helper already received its launch parameters. Do not expose temporary
/// IPC coordinates in snapshots, the inspection API or cold restore.
pub(crate) fn forget(program: &str, mut args: Vec<String>) -> Vec<String> {
	if file_name(program, "mint-ssh.exe") {
		if matches!(args.as_slice(), [flag, _, gui, ..] if flag == "--files-channel" && gui == "--gui-login")
		{
			args.remove(2);
		}
		let launch = match args.as_slice() {
			[flag, _, rest @ ..] if flag == "--files-channel" => rest,
			other => other,
		};
		// The decision to skip or run login steps belongs to this new
		// process only. Do not persist it or leave a replayable catalog.
		if matches!(launch,[choice,flag,_,_,_,op]
			if matches!(choice.as_str(),"--skip-login"|"--run-login")
			&& flag=="--expected-sha256" && op=="shell")
		{
			return vec!["--mint-expired-rejoin".into()];
		}
		if matches!(launch, [first, flag, _, _, _, command]
			if matches!(first.as_str(), "--first-route" | "--first-route-skip-login") && flag == "--expected-sha256"
			&& matches!(command.as_str(), "shell" | "files"))
		{
			return vec!["--mint-expired-route".into()];
		}
	}
	let start = if file_name(program, "mint-ssh.exe")
		&& args.first().is_some_and(|x| x == "--files-channel")
	{
		0
	} else if file_name(program, "mint-device.exe")
		&& args.len() >= 2
		&& args[args.len() - 2] == "--debug-channel"
	{
		args.len() - 2
	} else {
		return args;
	};
	if args
		.get(start + 1)
		.and_then(|s| s.split_once(':'))
		.is_some_and(|(name, pid)| valid_id(name) && pid.parse::<u32>().is_ok_and(|p| p > 0))
	{
		args.drain(start..start + 2);
	}
	args
}

struct Mailbox {
	inbox:  Sender<Result<Value, String>>,
	signal: Sender<()>,
	wake:   Arc<OnceLock<Wake>>,
}

impl Mailbox {
	async fn post(&self, event: Result<Value, String>) -> Result<(), String> {
		self.inbox.send_async(event).await.map_err(|_| ENDED)?;
		let _ = self.signal.try_send(());
		if let Some(wake) = self.wake.get() {
			wake.wake()
		}
		Ok(())
	}
}

pub(crate) struct Client {
	request: Sender<Zeroizing<Vec<u8>>>,
	events:  Receiver<Result<Value, String>>,
	signal:  Receiver<()>,
	wake:    Arc<OnceLock<Wake>>,
	// Dropping the owner cancels pending asynchronous reads and writes,
	// including a full consumer queue. There is no process-wide registry.
	_close:  oneshot::Sender<()>,
}

impl Client {
	pub(crate) fn open(kind: &str, id: &str) -> Result<Self, String> {
		Self::wait(kind, id, if kind == "trust" { 15 } else { 2 }, None)
	}

	pub(crate) fn authentication(id: &str, child: u32) -> Result<Self, String> {
		Self::wait("auth", id, 15, Some(child))
	}

	pub(crate) fn forwarding(id: &str, child: u32) -> Result<Self, String> {
		Self::wait("forward", id, 2, Some(child))
	}

	/// Wait off the UI thread while the dedicated SFTP terminal handles login.
	/// Peer identity and the one-launch pipe name are still checked on every
	/// attempt.
	pub(crate) fn files_after_login(id: &str) -> Result<Self, String> {
		Self::wait("files", id, 300, None)
	}

	fn wait(kind: &str, id: &str, seconds: u64, child: Option<u32>) -> Result<Self, String> {
		let (component, file) = match kind {
			"files" | "trust" => ("ssh", "mint-ssh.exe"),
			"forward" | "auth" if child.is_some_and(|pid| pid != 0) => ("ssh", "mint-ssh.exe"),
			"debug" => ("device", "mint-device.exe"),
			_ => return Err(INVALID.into()),
		};
		if !valid_id(id) {
			return Err(INVALID.into());
		}
		let forwarding = kind == "forward";
		let path = PathBuf::from(format!(r"\\.\pipe\tern-mint-{kind}-{id}"));
		let (tx, rx) = flume::bounded(8);
		let (inbox, events) = flume::bounded(16);
		let (notify, signal) = flume::bounded(1);
		let (close, dropped) = oneshot::channel();
		let wake = Arc::new(OnceLock::new());
		let mailbox = Mailbox { inbox, signal: notify, wake: wake.clone() };
		// Retrying a not-yet-ready helper must not monopolize a blocking
		// worker. Cancelling a tab also cancels the next attempt immediately.
		stencil_os::io(Qos::User).spawn(async move {
			let work = async {
				let deadline = Instant::now() + Duration::from_secs(seconds);
				let mut interval = Duration::from_millis(60);
				let pipe = loop {
					let (send, receive) = oneshot::channel();
					let path = path.clone();
					stencil_thread::blocking::run(Qos::User, move || {
						let opened = (|| {
							let exe = env::current_exe().map_err(|_| INVALID)?;
							let expected = crate::mint_store::bundled(&exe, component, file)?;
							Ok::<_, String>(crate::daemon::connect_helper(&path, &expected, child))
						})();
						let _ = send.send(opened);
					})
					.map_err(|_| BUSY)?;
					match receive.await.map_err(|_| ENDED)?? {
						Ok(pipe) => break pipe,
						Err(err)
							if err.kind() == io::ErrorKind::NotFound && Instant::now() < deadline =>
						{
							tokio::time::sleep(interval).await;
							interval = (interval * 2).min(Duration::from_millis(550));
						},
						Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
							return Err("无法验证本地连接进程 / Cannot verify helper".into());
						},
						Err(_) => {
							return Err("连接尚未就绪，请完成登录后重试 / Connection not ready".into());
						},
					}
				};
				pump(pipe, rx, &mailbox, forwarding).await
			};
			tokio::select! {
				_ = dropped=>{},
				result = work=>{let _=mailbox.post(Err(result.err().unwrap_or_else(||ENDED.into()))).await;},
			}
		});
		Ok(Self { request: tx, events, signal, wake, _close: close })
	}

	pub(crate) fn send(&self, req: Value) -> Result<(), String> {
		self.enqueue(Zeroizing::new(serde_json::to_vec(&req).map_err(|_| INVALID)?))
	}

	fn enqueue(&self, mut line: Zeroizing<Vec<u8>>) -> Result<(), String> {
		line.push(b'\n');
		if line.len() > MAX_REQUEST {
			return Err("请求过长 / Request too large".into());
		}
		self.request.try_send(line).map_err(|err| {
			if matches!(err, flume::TrySendError::Full(_)) {
				BUSY.into()
			} else {
				ENDED.into()
			}
		})
	}

	pub(crate) fn try_recv(&self) -> Result<Option<Value>, String> {
		match self.events.try_recv() {
			Ok(result) => result.map(Some),
			Err(flume::TryRecvError::Empty) => Ok(None),
			Err(flume::TryRecvError::Disconnected) => Err(ENDED.into()),
		}
	}

	/// Deliver a coalesced wake to a live UI owner. The callback drains
	/// try_recv until empty or until a terminal error.
	pub(crate) fn watch(
		&self,
		doc: &mut stencil_ui::Document,
		owner: stencil_ui::NodeId,
		mut f: impl FnMut(&mut stencil_ui::Document) + 'static,
	) {
		let wake = doc.receive(owner, self.signal.clone(), move |doc, ()| f(doc));
		let _ = self.wake.set(wake.clone());
		wake.wake();
	}
}

async fn pump(
	pipe: impl AsyncRead + AsyncWrite + Unpin,
	rx: Receiver<Zeroizing<Vec<u8>>>,
	out: &Mailbox,
	forwarding: bool,
) -> Result<(), String> {
	let (read, mut write) = tokio::io::split(pipe);
	let mut read = BufReader::new(read);
	let mut line = Vec::new();
	// A forward pipe may exist before the shell starts serving, e.g.
	// during the interactive SOCKS prompt. Bound the initial snapshot
	// and every reply, but never expire an idle review or file transfer.
	let deadline = || tokio::time::Instant::now() + Duration::from_secs(5);
	let mut awaiting = forwarding.then(deadline);
	loop {
		let mut frame = (&mut read).take(MAX_EVENT - line.len() as u64);
		tokio::select! {
			n=async {
				let read = frame.read_until(b'\n',&mut line);
				if let Some(by) = awaiting {
					tokio::time::timeout_at(by, read).await.map_err(|_| ENDED)?
				} else {
					read.await
				}.map_err(|_| ENDED)
			}=>{
				if n? == 0 {return Err(ENDED.into())}
				awaiting = None;
				if line.last()!=Some(&b'\n'){return Err(INVALID.into())}
				let event=serde_json::from_slice::<Value>(&line).map_err(|_|INVALID)?;
				if !event.is_object(){return Err(INVALID.into())}
				line.clear();
				out.post(Ok(event)).await?;
			},
			request=rx.recv_async()=>{
				let data=request.map_err(|_|ENDED)?;
				tokio::time::timeout(Duration::from_secs(5),write.write_all(&data)).await.map_err(|_|ENDED)?.map_err(|_|ENDED)?;
				awaiting = forwarding.then(deadline);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn auth_is_never_restored_or_armed_without_a_child() {
		let id = "a".repeat(32);
		assert!(Client::wait("auth", &id, 1, None).is_err());
		assert!(Client::wait("auth", &id, 1, Some(0)).is_err());
		for (option, expected) in
			[("--skip-login", "--mint-expired-rejoin"), ("--first-route", "--mint-expired-route")]
		{
			let args = [
				"--files-channel",
				&format!("{id}:1"),
				"--gui-login",
				option,
				"--expected-sha256",
				"digest",
				"catalog",
				"p",
				"shell",
			]
			.map(str::to_owned)
			.to_vec();
			assert_eq!(forget("mint-ssh.exe", args), [expected]);
		}
		let args = [
			"--files-channel",
			&format!("{id}:1"),
			"--gui-login",
			"--quick-shell",
			"host",
			"22",
			"alice",
			"pin",
		]
		.map(str::to_owned)
		.to_vec();
		assert_eq!(forget("mint-ssh.exe", args.clone()), args[3..]);
	}

	#[test]
	fn passive_devices_have_no_debug_channel() {
		for mode in ["serial", "tcp"] {
			let mut args = ["mint-device.exe", mode, "target", "80", "--receive-ms", "30"]
				.map(str::to_owned)
				.to_vec();
			assert!(Launch::attach(&mut args).is_none());
			assert_eq!(args.len(), 6);
		}
	}

	#[test]
	fn local_channel_is_ephemeral_per_terminal() {
		for cmd in [
			vec!["mint-device.exe", "serial", "COM1", "115200"],
			vec!["mint-device.exe", "tcp"],
			vec!["mint-ssh.exe", "--quick-shell", "host", "22", "user", "pin"],
			vec!["mint-ssh.exe", "--expected-sha256", "digest", "catalog", "a", "shell"],
			vec!["mint-ssh.exe", "--expected-sha256", "digest", "catalog", "a", "files"],
		] {
			let old = cmd.into_iter().map(String::from).collect::<Vec<_>>();
			let mut a = old.clone();
			let first = Launch::attach(&mut a).unwrap();
			assert_eq!(first.shell, old[1] == "--quick-shell" || old.last().unwrap() == "shell");
			assert!(valid_id(&first.id));
			assert_ne!(first.id, Launch::attach(&mut old.clone()).unwrap().id);
			assert_eq!(forget(&a[0], a[1..].to_vec()), old[1..]);
		}
		let mut other = vec!["uv.exe".into(), "mint-ssh.exe".into(), "shell".into()];
		assert!(Launch::attach(&mut other).is_none());
		assert_eq!(forget("powershell.exe", other.clone()), other);
		assert!(Client::open("files", r"..\other").is_err());
		assert!(Client::open("forward", &"a".repeat(32)).is_err());
		assert!(Client::forwarding(&"a".repeat(32), 0).is_err());
	}
}
