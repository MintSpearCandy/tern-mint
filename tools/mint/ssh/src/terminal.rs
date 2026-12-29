//! A single console reader owns the shell, login sequence and local SFTP
//! prompt.
use std::{collections::VecDeque, io::IsTerminal, time::Duration};

use crossterm::terminal;
use regex::bytes::{Regex, RegexBuilder};
use russh::{ChannelMsg, client};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use serde::Deserialize;
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt, Stdin},
	time::{Instant, timeout},
};

use super::{Console, Error, Pinned, Result, browse, require, tree};

const WINDOW: usize = 8192;
const REGEX_LIMIT: usize = 1 << 20;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoginStep {
	#[serde(default)]
	expect:   String,
	send:     String,
	#[serde(default)]
	regex:    bool,
	#[serde(default)]
	optional: bool,
	#[serde(default)]
	timeout:  u16,
}

impl LoginStep {
	fn pattern(&self) -> Result<Option<Regex>> {
		if !self.regex || self.expect.is_empty() {
			return Ok(None);
		}
		// The parser's diagnostic includes the user's pattern. Do not echo it.
		let re = RegexBuilder::new(&self.expect)
			.size_limit(REGEX_LIMIT)
			.dfa_size_limit(REGEX_LIMIT)
			.build()
			.map_err(|_| Error::Message("Invalid or oversized login pattern"))?;
		require(!re.is_match(b""), "Login pattern matches empty text")?;
		Ok(Some(re))
	}
}

pub(super) fn validate(steps: &[LoginStep]) -> Result<()> {
	require(
		steps.len() <= 8
			&& steps.iter().all(|s| {
				!s.send.trim().is_empty()
					&& s.timeout <= 120
					&& s.send.len() <= 1024
					&& s.expect.len() <= 256
					&& !s.send.chars().chain(s.expect.chars()).any(char::is_control)
			}),
		"Invalid login step (8 maximum, single line, expect <=256 bytes, send <=1024 bytes, timeout \
		 <=120 seconds)",
	)?;
	for step in steps {
		step.pattern()?;
	}
	Ok(())
}

// Match prompt text, not the terminal's color changes or window title.
// Keep only the parser state across reads, even for an unterminated OSC.
#[derive(Default)]
enum Escape {
	#[default]
	Text,
	Esc,
	Intermediate,
	Csi,
	String,
	StringEsc,
}

impl Escape {
	fn push(&mut self, byte: u8, text: &mut Vec<u8>) {
		use Escape::*;
		*self = match (&*self, byte) {
			(String | StringEsc, 7) | (StringEsc, b'\\') => Text,
			(String | StringEsc, 0x1b) => StringEsc,
			(String | StringEsc, _) => String,
			(_, 0x1b) => Esc,
			(Esc, b'[') => Csi,
			(Esc, b']' | b'P' | b'X' | b'^' | b'_') => String,
			(Esc | Intermediate, 0x20..=0x2f) => Intermediate,
			(Csi, 0x20..=0x3f) => Csi,
			(Text, _) => {
				text.push(byte);
				Text
			},
			_ => Text,
		};
	}
}

struct Step<'a> {
	spec:    &'a LoginStep,
	pattern: Option<Regex>,
}

impl Step<'_> {
	fn end(&self, bytes: &[u8], clipped: bool) -> Option<usize> {
		let prompt = self.spec.expect.as_bytes();
		if prompt.is_empty() {
			Some(0)
		} else if let Some(re) = &self.pattern {
			// Stop at a complete prompt, without greedily consuming a second
			// prompt which happens to share its packet. Ignore zero-width hits.
			// Keep one byte of context at the window's left edge. Dropping
			// old output must not turn a mid-line substring into a ^ match.
			let start = usize::from(clipped);
			let hit = re.find_at(bytes, start).filter(|m| !m.is_empty())?;
			Some(
				re.shortest_match_at(bytes, start)
					.filter(|&end| end > hit.start())
					.unwrap_or(hit.end()),
			)
		} else {
			bytes
				.windows(prompt.len())
				.position(|s| s == prompt)
				.map(|i| i + prompt.len())
		}
	}
}

struct Script<'a> {
	steps:    VecDeque<Step<'a>>,
	total:    usize,
	ready:    VecDeque<usize>,
	escape:   Escape,
	pending:  Vec<u8>,
	clipped:  bool,
	deadline: Instant,
}

impl<'a> Script<'a> {
	fn new(steps: &'a [LoginStep]) -> Result<Self> {
		let total = steps.len();
		let steps = steps
			.iter()
			.map(|spec| Ok(Step { spec, pattern: spec.pattern()? }))
			.collect::<Result<_>>()?;
		Ok(Self {
			steps,
			total,
			ready: VecDeque::new(),
			escape: Escape::Text,
			pending: Vec::new(),
			clipped: false,
			deadline: Instant::now(),
		})
	}

	fn arm(&mut self) {
		if let Some(step) = self.steps.front() {
			let secs = match step.spec.timeout {
				0 => 15,
				n => n,
			};
			self.deadline = Instant::now() + Duration::from_secs(secs.into());
		}
	}

	fn cancel(&mut self) {
		self.steps.clear();
		self.ready.clear();
		self.pending.clear();
	}

	// Only an observed later prompt can bypass optional steps. An immediate
	// send has no such evidence. Never look past a required step.
	fn next_match(&self) -> Option<(usize, usize)> {
		let mut best = None;
		for (i, step) in self.steps.iter().enumerate() {
			if i != 0 && step.spec.expect.is_empty() {
				break;
			}
			if let Some(end) = step.end(&self.pending, self.clipped)
				&& best.is_none_or(|old| (end, i) < old)
			{
				best = Some((end, i));
			}
			if !step.spec.optional {
				break;
			}
		}
		best
	}

	fn advance(&mut self, send: &mut Vec<u8>) {
		while let Some((end, i)) = self.next_match() {
			self.ready.push_back(self.total - self.steps.len() + i + 1);
			send.extend_from_slice(self.steps[i].spec.send.as_bytes());
			send.push(b'\r');
			self.steps.drain(..=i);
			self.pending.drain(..end);
			if end != 0 {
				self.clipped = false;
			}
			self.arm();
		}
		// An optional step followed by an immediate one can time out with
		// another complete prompt already buffered. Preserve it for expire().
		let keep = self
			.steps
			.iter()
			.map(|step| {
				if step.pattern.is_some() || step.spec.optional {
					WINDOW
				} else {
					step.spec.expect.len().saturating_sub(1)
				}
			})
			.max()
			.unwrap_or(0);
		if self.pending.len() > keep {
			self.pending.drain(..self.pending.len() - keep);
			self.clipped = keep != 0;
		}
	}

	fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
		let mut send = Vec::new();
		if bytes.is_empty() {
			self.advance(&mut send);
		}
		for chunk in bytes.chunks(1024) {
			if self.steps.is_empty() {
				break;
			}
			for &byte in chunk {
				self.escape.push(byte, &mut self.pending);
			}
			self.advance(&mut send);
		}
		send
	}

	fn expire(&mut self) -> Option<Vec<u8>> {
		if !self.steps.pop_front()?.spec.optional {
			self.cancel();
			return None;
		}
		self.arm();
		Some(self.feed(&[]))
	}
}

const FILE_KEY: u8 = 0x1d;
const HELP: &str =
	"SFTP  ls [path]   cd <path>   pwd   get <remote file>   put <local name>   exit / Ctrl+]\r\n";

fn path_at(cwd: &str, arg: &str) -> Result<String> {
	let mut parts = Vec::new();
	let absolute = arg.starts_with('/') || cwd.starts_with('/');
	for part in (if arg.starts_with('/') { "" } else { cwd })
		.split('/')
		.chain(arg.split('/'))
	{
		match part {
			"" | "." => {},
			".." => {
				require(parts.pop().is_some() || absolute, "Use an absolute path above home")?;
			},
			name => parts.push(name),
		}
	}
	let path = if absolute {
		format!("/{}", parts.join("/"))
	} else if parts.is_empty() {
		".".to_owned()
	} else {
		parts.join("/")
	};
	browse::remote_path(&path, true)?;
	Ok(path)
}

async fn upload(session: &client::Handle<Pinned>, cwd: &str, name: &str) -> Result<String> {
	require(tree::safe_name(name) && browse::local_name(name), "Expected a plain local filename")?;
	let local = std::path::absolute(name)?;
	for parent in local.ancestors().skip(1) {
		tree::plain(parent, true)?;
	}
	tree::plain(&local, false)?;
	let mut src = tokio::fs::File::open(local).await?;
	let size = src.metadata().await?.len();
	require(size <= 256 * 1024 * 1024, "Upload exceeds 256 MiB")?;
	let dest = path_at(cwd, name)?;
	let channel = session.channel_open_session().await?;
	channel.request_subsystem(true, "sftp").await?;
	let sftp = SftpSession::new(channel.into_stream()).await?;
	let mut out = sftp
		.open_with_flags(dest, OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE)
		.await?;
	let bytes = tokio::io::copy(&mut (&mut src).take(size), &mut out).await?;
	out.shutdown().await?;
	require(bytes == size, "Source changed during upload")?;
	sftp.close().await?;
	Ok(format!("Uploaded {bytes} bytes"))
}

async fn command(session: &client::Handle<Pinned>, cwd: &mut String, line: &str) -> Result<String> {
	let (op, arg) = line.split_once(' ').unwrap_or((line, ""));
	let arg = arg.trim();
	match op {
		"help" | "" => Ok(HELP.to_owned()),
		"pwd" => Ok(cwd.clone()),
		"cd" | "ls" => {
			let path = path_at(cwd, arg)?;
			let browse::Reply::Listing(list) = browse::Request::List(&path).fetch(session).await?
			else {
				unreachable!()
			};
			if op == "cd" {
				*cwd = path;
				return Ok(cwd.clone());
			}
			let mut result = String::new();
			for entry in list["entries"].as_array().into_iter().flatten() {
				result.push_str(entry["name"].as_str().unwrap_or_default());
				if entry["kind"] == "dir" {
					result.push('/');
				}
				result.push_str("\r\n");
			}
			if list["truncated"] == true {
				result.push_str("... (partial listing)");
			}
			Ok(result)
		},
		"get" => {
			let source = path_at(cwd, arg)?;
			let name = source.rsplit('/').next().unwrap_or_default();
			require(browse::safe_name(name), "Missing file name")?;
			let target = browse::destination(name)?;
			let reply =
				browse::Request::Get { source: &source, target, limit: Some(256 * 1024 * 1024) }
					.fetch(session)
					.await?;
			reply.publish()?;
			Ok(String::new())
		},
		"put" => upload(session, cwd, arg).await,
		_ => Err(Error::Message("Unknown command. Use help")),
	}
}

// Never echo an untrusted server error or forward local SFTP keystrokes to the
// PTY.
async fn prompt(
	session: &client::Handle<Pinned>,
	stdin: &mut Stdin,
	cwd: &mut String,
) -> Result<()> {
	let mut out = tokio::io::stdout();
	out.write_all(
		format!("\r\n{HELP}Local: {:?} (new files only)\r\nsftp> ", std::env::current_dir()?)
			.as_bytes(),
	)
	.await?;
	out.flush().await?;
	let mut line = Vec::new();
	let mut buf = [0; 1024];
	let mut invalid = false;
	loop {
		let n = stdin.read(&mut buf).await?;
		if n == 0 {
			return Ok(());
		}
		for &b in &buf[..n] {
			match b {
				FILE_KEY | 3 | 4 => {
					out.write_all(b"\r\n").await?;
					out.flush().await?;
					return Ok(());
				},
				8 | 127 => {
					if !line.is_empty() {
						while line.pop().is_some_and(|byte| byte & 0xc0 == 0x80) {}
						out.write_all(b"\x08 \x08").await?;
					}
				},
				b'\r' | b'\n' => {
					out.write_all(b"\r\n").await?;
					out.flush().await?;
					let text = std::str::from_utf8(&line).unwrap_or("").trim();
					if !invalid && matches!(text, "exit" | "quit" | "bye") {
						return Ok(());
					}
					let message = if invalid || text.chars().any(char::is_control) {
						"Invalid input".to_owned()
					} else {
						match timeout(Duration::from_secs(95), command(session, cwd, text)).await {
							Ok(Ok(s)) => s,
							Ok(Err(Error::Message(msg))) => msg.to_owned(),
							Ok(Err(_)) => {
								"SFTP failed. Check path, subsystem, permissions or existing file".into()
							},
							Err(_) => "SFTP timed out".into(),
						}
					};
					out.write_all(message.as_bytes()).await?;
					out.write_all(b"\r\nsftp> ").await?;
					invalid = false;
					line.clear();
				},
				_ if b >= 32 && line.len() < 4096 => {
					line.push(b);
					out.write_all(&[b]).await?;
				},
				_ => invalid = true,
			}
		}
		out.flush().await?;
	}
}

pub(super) async fn files(session: &client::Handle<Pinned>, login: &crate::Login) -> Result<u8> {
	require(std::io::stdin().is_terminal(), "SFTP prompt requires a terminal")?;
	terminal::enable_raw_mode()?;
	let _console = Console;
	login.ready(false).await?;
	prompt(session, &mut tokio::io::stdin(), &mut ".".to_owned()).await?;
	Ok(0)
}

// Keep draining a noisy PTY while a local command is active. Replay at most
// 64 KiB afterwards. Never mix remote output into the local file prompt.
async fn file_mode(
	session: &client::Handle<Pinned>,
	channel: &mut russh::Channel<client::Msg>,
	stdin: &mut Stdin,
	cwd: &mut String,
	status: &mut Option<u8>,
) -> Result<bool> {
	let mut delayed = Vec::new();
	let mut dropped = false;
	let local = prompt(session, stdin, cwd);
	tokio::pin!(local);
	loop {
		let message = tokio::select! {
			result = &mut local => { result?; break; }
			message = channel.wait() => message,
		};
		match message {
			Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
				if !dropped && delayed.len() + data.len() <= 65536 {
					delayed.extend_from_slice(&data);
				} else {
					dropped = true;
				}
			},
			Some(ChannelMsg::ExitStatus { exit_status }) => {
				*status = Some(u8::try_from(exit_status).unwrap_or(255))
			},
			None | Some(ChannelMsg::Close | ChannelMsg::ExitSignal { .. }) => return Ok(false),
			_ => {},
		}
	}
	let mut out = tokio::io::stdout();
	out.write_all(b"\r\n[Mint] SSH\r\n").await?;
	out.write_all(&delayed).await?;
	if dropped {
		out.write_all(b"\r\n[Mint] Shell output truncated\r\n")
			.await?;
	}
	out.flush().await?;
	Ok(true)
}

enum Event {
	Copy(Vec<u8>),
	Input(usize),
	Send,
	Resize,
	Timeout,
	Remote(Option<ChannelMsg>),
}

// The writer is local stderr, never the remote channel.
async fn progress(
	err: &mut (impl tokio::io::AsyncWrite + Unpin),
	step: usize,
	total: usize,
	action: &str,
) -> Result<()> {
	let line = format!("\r\n[Mint] Login {step}/{total} · {action}\r\n");
	err.write_all(line.as_bytes()).await?;
	err.flush().await?;
	Ok(())
}

pub(super) async fn run(
	session: &client::Handle<Pinned>,
	command: Option<&str>,
	steps: &[LoginStep],
	login: &crate::Login,
) -> Result<u8> {
	let mut channel = session.channel_open_session().await?;
	let mut stdin = tokio::io::stdin();
	let mut buf = [0; 4096];
	let mut size = (80, 24);
	let mut poll = tokio::time::interval(Duration::from_millis(250));
	let mut input = command.is_none();
	let console = if let Some(cmd) = command {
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
	let mut cwd = ".".to_owned();
	let mut script = Script::new(if input { steps } else { &[] })?;
	let mut send = Vec::new();
	let mut acks = 0;
	let mut reported = 0;
	let mut waiting = 0;
	let mut raw = crate::raw_stream::Feed::default();
	let mut sync = crate::sync_input::Receiver::default();
	let mut ended = false;
	let mut announced = !login.gui();
	loop {
		let usable = input
			&& console.is_some()
			&& !ended
			&& status.is_none()
			&& acks == 2
			&& script.steps.is_empty()
			&& send.is_empty();
		let online = usable && reported == script.total;
		sync.online(online);
		if online {
			raw.open();
		} else {
			raw.close().await;
		}
		if usable && !announced {
			// An interrupted or required timed-out script allows manual input,
			// but the normal automation guard must still remain in force.
			login.ready(online).await?;
			announced = true;
		}
		if acks == 2 && !script.steps.is_empty() && send.is_empty() {
			let next = script.total - script.steps.len() + 1;
			if next != waiting {
				progress(&mut err, next, script.total, "waiting").await?;
				waiting = next;
			}
		}
		let event = tokio::select! {
			// Recheck input before sending an automatic reply. This also covers
			// keys arriving while the remote output was being rendered.
			biased;
			n = stdin.read(&mut buf), if input => Event::Input(n?),
			_ = std::future::ready(()), if !send.is_empty() => Event::Send,
			_ = poll.tick(), if console.is_some() => Event::Resize,
			_ = tokio::time::sleep_until(script.deadline), if acks == 2 && !script.steps.is_empty() => Event::Timeout,
			msg = channel.wait() => Event::Remote(msg),
			bytes = sync.read() => Event::Copy(bytes),
		};
		match event {
			Event::Copy(bytes) => channel.data(bytes.as_slice()).await?,
			Event::Input(0) => {
				sync.online(false);
				raw.close().await;
				send.clear();
				channel.eof().await?;
				input = false;
				script.cancel();
			},
			Event::Input(n) => {
				if !script.steps.is_empty() || !send.is_empty() {
					send.clear();
					script.cancel();
					err.write_all(b"\r\n[Mint] Login steps cancelled by input\r\n")
						.await?;
					err.flush().await?;
				}
				if console.is_some() && buf[..n] == [FILE_KEY] {
					sync.online(false);
					raw.close().await;
					if !file_mode(session, &mut channel, &mut stdin, &mut cwd, &mut status).await? {
						break;
					}
				} else {
					channel.data(&buf[..n]).await?;
				}
			},
			Event::Send => {
				// Even batched prompts get one write and one input check per step.
				let n = script
					.ready
					.pop_front()
					.ok_or(Error::Message("Missing login step"))?;
				let end = send
					.iter()
					.position(|&c| c == b'\r')
					.ok_or(Error::Message("Invalid login step"))?;
				channel
					.data(&send[..=end])
					.await
					.map_err(|_| Error::Message("Login write failed. Delivery uncertain."))?;
				send.drain(..=end);
				for skipped in reported + 1..n {
					progress(&mut err, skipped, script.total, "skipped").await?;
				}
				progress(&mut err, n, script.total, "sent").await?;
				reported = n;
			},
			Event::Resize => {
				if let Ok(next) = terminal::size()
					&& size != next
				{
					size = next;
					channel
						.window_change(size.0.into(), size.1.into(), 0, 0)
						.await?;
				}
			},
			Event::Timeout => {
				let n = script.total - script.steps.len() + 1;
				if let Some(next) = script.expire() {
					progress(&mut err, n, script.total, "skipped (timeout)").await?;
					reported = n;
					send = next;
				} else {
					progress(&mut err, n, script.total, "timed out. Continue manually.").await?;
				}
			},
			Event::Remote(msg) => {
				if matches!(
					msg,
					None
						| Some(
							ChannelMsg::ExitStatus { .. }
								| ChannelMsg::Eof
								| ChannelMsg::Close
								| ChannelMsg::ExitSignal { .. }
								| ChannelMsg::Failure
						)
				) {
					ended = true;
					sync.online(false);
					raw.close().await;
				}
				if ended && !script.steps.is_empty() {
					progress(&mut err, script.total - script.steps.len() + 1, script.total, "stopped")
						.await?;
					script.cancel();
				}
				send = match msg {
					// Both the PTY and shell requests must succeed before sending
					// anything.
					Some(ChannelMsg::Success) if acks < 2 => {
						acks += 1;
						if acks == 2 {
							script.arm();
							script.feed(&[])
						} else {
							continue;
						}
					},
					Some(ChannelMsg::Data { data }) => {
						raw.publish(1, &data);
						out.write_all(&data).await?;
						out.flush().await?;
						if acks == 2 {
							script.feed(&data)
						} else {
							continue;
						}
					},
					Some(ChannelMsg::ExtendedData { data, .. }) => {
						raw.publish(2, &data);
						err.write_all(&data).await?;
						err.flush().await?;
						continue;
					},
					Some(ChannelMsg::ExitStatus { exit_status }) => {
						status = Some(u8::try_from(exit_status).unwrap_or(255));
						continue;
					},
					Some(ChannelMsg::Failure | ChannelMsg::ExitSignal { .. }) => {
						return Err(Error::Message("Remote request failed"));
					},
					None | Some(ChannelMsg::Close) => break,
					_ => continue,
				};
			},
		}
	}
	status.ok_or(Error::Message("Disconnected without an exit status"))
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn script_is_ordered_bounded_and_one_shot() {
		let steps = [
			LoginStep { expect: "欢迎$".into(), send: "cd build".into(), ..LoginStep::default() },
			LoginStep { expect: "next?".into(), send: "pwd".into(), ..LoginStep::default() },
		];
		let mut script = Script::new(&steps).unwrap();
		assert!(script.feed(&[b'a'; 10000]).is_empty());
		assert!(script.pending.len() < 8);
		assert!(script.feed("欢迎".as_bytes()).is_empty());
		assert_eq!(script.feed(b"$next?"), b"cd build\rpwd\r");
		assert!(script.feed("欢迎$next?".as_bytes()).is_empty());
		assert!(validate(&[LoginStep { send: "x\nexit".into(), ..LoginStep::default() }]).is_err());
	}
	#[test]
	fn matches_split_ansi_and_utf8_without_acting_on_window_titles() {
		let steps: Vec<LoginStep> = serde_json::from_str(
			r#"[
			{"expect":"欢迎 [0-9]+:","regex":true,"send":"ready"},
			{"expect":"$","send":"pwd"}
		]"#,
		)
		.unwrap();
		let mut script = Script::new(&steps).unwrap();
		assert!(
			script
				.feed("\x1b]0;欢迎 1:$\x07\x1bP欢迎 2:$\x1b\\".as_bytes())
				.is_empty()
		);
		assert!(script.feed(&[b'x'; WINDOW * 4]).is_empty());
		assert!(script.pending.len() <= WINDOW);
		let bytes = "欢\x1b[32m迎 123:\x1b[0m$".as_bytes();
		for n in 0..=bytes.len() {
			let mut script = Script::new(&steps).unwrap();
			let mut sends = script.feed(&bytes[..n]);
			sends.extend(script.feed(&bytes[n..]));
			assert_eq!(sends, b"ready\rpwd\r");
			assert!(script.feed(bytes).is_empty());
		}
	}

	#[test]
	fn optional_steps_wait_for_evidence_and_never_skip_a_required_prompt() {
		let steps: Vec<LoginStep> = serde_json::from_str(
			r#"[
			{"expect":"banner:","optional":true,"send":"one"},
			{"expect":"menu [0-9]:","optional":true,"regex":true,"send":"two"},
			{"expect":"user:","send":"three"},
			{"expect":"next:","send":"four"}
		]"#,
		)
		.unwrap();
		for (input, expected) in [
			("banner:menu 1:user:next:", "one\rtwo\rthree\rfour\r"),
			("menu 2:user:next:", "two\rthree\rfour\r"),
			("user:banner:next:", "three\rfour\r"),
			("next:menu 1:next:", "two\r"),
		] {
			for n in 0..=input.len() {
				let mut script = Script::new(&steps).unwrap();
				let mut sends = script.feed(&input.as_bytes()[..n]);
				sends.extend(script.feed(&input.as_bytes()[n..]));
				assert_eq!(sends, expected.as_bytes(), "{input} at {n}");
			}
		}
	}

	#[test]
	fn timeout_advances_only_an_optional_step_and_preserves_partial_input() {
		let steps: Vec<LoginStep> = serde_json::from_str(
			r#"[
			{"expect":"skip","optional":true,"send":"ignored","timeout":1},
			{"send":"start"},
			{"expect":"ready","send":"continue","timeout":120},
			{"expect":"end","send":"done"},
			{"send":"never"}
		]"#,
		)
		.unwrap();
		validate(&steps).unwrap();
		let mut script = Script::new(&steps).unwrap();
		let start = Instant::now();
		script.arm();
		let deadline = script.deadline;
		assert!(deadline >= start + Duration::from_secs(1));
		assert!(deadline <= Instant::now() + Duration::from_secs(1));
		assert!(script.feed(b"rea").is_empty());
		assert_eq!(script.deadline, deadline);
		assert_eq!(script.expire().unwrap(), b"start\r");
		assert!(script.deadline >= start + Duration::from_secs(120));
		assert_eq!(script.feed(b"dy"), b"continue\r");
		assert!(script.deadline >= start + Duration::from_secs(15));
		assert!(script.deadline <= Instant::now() + Duration::from_secs(15));
		assert!(script.expire().is_none());
		assert!(script.feed(b"end").is_empty());
	}

	#[test]
	fn window_rollover_never_synthesizes_a_line_start() {
		let steps = [LoginStep {
			expect: "^prompt:".into(),
			regex: true,
			send: "no".into(),
			..LoginStep::default()
		}];
		let mut script = Script::new(&steps).unwrap();
		assert!(script.feed(b"prefix-prompt:").is_empty());
		assert!(
			script
				.feed(&vec![b'x'; WINDOW - "prompt:".len()])
				.is_empty()
		);
		assert!(script.feed(b"more").is_empty());
	}

	#[test]
	fn optional_expiry_can_reveal_a_complete_prompt_after_an_immediate_send() {
		let steps: Vec<LoginStep> = serde_json::from_str(
			r#"[
			{"expect":"menu","optional":true,"send":"skip"},
			{"send":"resume"},
			{"expect":"ready:","send":"run"}
		]"#,
		)
		.unwrap();
		let mut script = Script::new(&steps).unwrap();
		assert!(script.feed(b"ready:").is_empty());
		assert_eq!(script.expire().unwrap(), b"resume\rrun\r");
	}

	#[test]
	fn rejects_invalid_or_unbounded_patterns_without_disclosing_input() {
		for pattern in [r"hidden[", r"\w{5000}", r"(a?)*"] {
			let step = LoginStep {
				expect: pattern.into(),
				regex: true,
				send: "private-line".into(),
				..LoginStep::default()
			};
			let err = validate(&[step]).unwrap_err().to_string();
			assert!(!err.contains(pattern) && !err.contains("private-line"));
		}
		assert!(
			validate(&[LoginStep { timeout: 121, send: "pwd".into(), ..LoginStep::default() }])
				.is_err()
		);
	}

	#[test]
	fn sftp_path_stays_in_the_selected_directory() {
		assert_eq!(path_at("a/b", "../c").unwrap(), "a/c");
		assert_eq!(path_at("/a", "/tmp/test file").unwrap(), "/tmp/test file");
		assert!(path_at(".", "../x").is_err());
		assert!(path_at(".", "x\x1b[A").is_err());
	}
}
