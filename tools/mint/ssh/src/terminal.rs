//! A single console reader owns the shell, login sequence and local SFTP
//! prompt.
use std::{io::IsTerminal, time::Duration};

use crossterm::terminal;
use russh::{ChannelMsg, client};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use serde::Deserialize;
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt, Stdin},
	time::{Instant, timeout},
};

use super::{Console, Error, Pinned, Result, browse, require, tree};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoginStep {
	#[serde(default)]
	expect: String,
	send:   String,
}

pub(super) fn validate(steps: &[LoginStep]) -> Result<()> {
	require(
		steps.len() <= 8
			&& steps.iter().all(|s| {
				!s.send.trim().is_empty()
					&& s.send.len() <= 1024
					&& s.expect.len() <= 256
					&& !s.send.chars().chain(s.expect.chars()).any(char::is_control)
			}),
		"Invalid login step (8 maximum, single line, expect <=256 bytes, send <=1024 bytes)",
	)
}

struct Script<'a> {
	steps:    &'a [LoginStep],
	pending:  Vec<u8>,
	deadline: Instant,
}

impl<'a> Script<'a> {
	fn new(steps: &'a [LoginStep]) -> Self {
		Self { steps, pending: Vec::new(), deadline: Instant::now() + Duration::from_secs(15) }
	}

	fn cancel(&mut self) {
		self.steps = &[];
		self.pending.clear();
	}

	fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
		let mut send = Vec::new();
		if self.steps.is_empty() {
			return send;
		}
		self.pending.extend_from_slice(bytes);
		while let Some((step, rest)) = self.steps.split_first() {
			let n = step.expect.len();
			if n != 0 {
				let Some(i) = self
					.pending
					.windows(n)
					.position(|s| s == step.expect.as_bytes())
				else {
					// Retain only a possible prompt prefix across packets.
					self
						.pending
						.drain(..self.pending.len().saturating_sub(n - 1));
					break;
				};
				self.pending.drain(..i + n);
			}
			send.extend_from_slice(step.send.as_bytes());
			send.push(b'\r');
			self.steps = rest;
			self.deadline = Instant::now() + Duration::from_secs(15);
		}
		if self.steps.is_empty() {
			self.pending.clear();
		}
		send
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

pub(super) async fn files(session: &client::Handle<Pinned>) -> Result<u8> {
	require(std::io::stdin().is_terminal(), "SFTP prompt requires a terminal")?;
	terminal::enable_raw_mode()?;
	let _console = Console;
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
	Input(usize),
	Resize,
	Timeout,
	Remote(Option<ChannelMsg>),
}

pub(super) async fn run(
	session: &client::Handle<Pinned>,
	command: Option<&str>,
	steps: &[LoginStep],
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
	let mut script = Script::new(if input { steps } else { &[] });
	let mut acks = 0;
	loop {
		let event = tokio::select! {
			n = stdin.read(&mut buf), if input => Event::Input(n?),
			_ = poll.tick(), if console.is_some() => Event::Resize,
			_ = tokio::time::sleep_until(script.deadline), if !script.steps.is_empty() => Event::Timeout,
			msg = channel.wait() => Event::Remote(msg),
		};
		match event {
			Event::Input(0) => {
				channel.eof().await?;
				input = false;
				script.cancel();
			},
			Event::Input(n) => {
				if !script.steps.is_empty() {
					script.cancel();
					err.write_all(b"\r\n[Mint] Login steps cancelled by input\r\n")
						.await?;
					err.flush().await?;
				}
				if console.is_some() && buf[..n] == [FILE_KEY] {
					if !file_mode(session, &mut channel, &mut stdin, &mut cwd, &mut status).await? {
						break;
					}
				} else {
					channel.data(&buf[..n]).await?;
				}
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
				script.cancel();
				err.write_all(b"\r\n[Mint] Login step timed out. Continue manually.\r\n")
					.await?;
				err.flush().await?;
			},
			Event::Remote(msg) => {
				let send = match msg {
					// Both the PTY and shell requests must succeed before sending
					// anything.
					Some(ChannelMsg::Success) if acks < 2 => {
						acks += 1;
						if acks == 2 {
							script.feed(&[])
						} else {
							continue;
						}
					},
					Some(ChannelMsg::Data { data }) => {
						out.write_all(&data).await?;
						out.flush().await?;
						if acks == 2 {
							script.feed(&data)
						} else {
							continue;
						}
					},
					Some(ChannelMsg::ExtendedData { data, .. }) => {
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
				if !send.is_empty() {
					channel.data(&send[..]).await?;
				}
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
		let steps = [LoginStep { expect: "欢迎$".into(), send: "cd build".into() }, LoginStep {
			expect: "next?".into(),
			send:   "pwd".into(),
		}];
		let mut script = Script::new(&steps);
		assert!(script.feed(&[b'a'; 10000]).is_empty());
		assert!(script.pending.len() < 8);
		assert!(script.feed("欢迎".as_bytes()).is_empty());
		assert_eq!(script.feed(b"$next?"), b"cd build\rpwd\r");
		assert!(script.feed("欢迎$next?".as_bytes()).is_empty());
		assert!(validate(&[LoginStep { expect: String::new(), send: "x\nexit".into() }]).is_err());
	}
	#[test]
	fn sftp_path_stays_in_the_selected_directory() {
		assert_eq!(path_at("a/b", "../c").unwrap(), "a/c");
		assert_eq!(path_at("/a", "/tmp/test file").unwrap(), "/tmp/test file");
		assert!(path_at(".", "../x").is_err());
		assert!(path_at(".", "x\x1b[A").is_err());
	}
}
