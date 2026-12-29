//! Optional file access for one authenticated interactive session. A GUI
//! connection is one lease; no queue, retries, TCP listener or PTY input.
mod file_ops;
pub(crate) mod first;
pub(crate) mod forwarding;
pub(crate) mod login;
mod pipe;
#[path = "../../../raw_stream.rs"]
pub(crate) mod raw_stream;
mod stamp;
#[path = "../../../sync_input.rs"]
pub(crate) mod sync_input;
mod transfer;

use std::{io, time::Duration};

pub(crate) use pipe::Launch;
use russh::client;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
	io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
	sync::{oneshot, watch},
	time::{sleep, timeout},
};

use crate::{Error, Host, Pinned, Result};

const MAX_LINE: u64 = 32 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
	List {
		id:     u64,
		remote: String,
		#[serde(default)]
		offset: usize,
	},
	Mkdir {
		id:     u64,
		remote: String,
	},
	Rename {
		id:       u64,
		remote:   String,
		to:       String,
		expected: Option<file_ops::Expected>,
	},
	Preview {
		id:     u64,
		remote: String,
		size:   u64,
		mtime:  Option<u64>,
	},
	Get {
		id:     u64,
		remote: String,
		local:  String,
		size:   Option<u64>,
		mtime:  Option<u64>,
	},
	Put {
		stamp:  Option<stamp::Stamp>,
		id:     u64,
		remote: String,
		local:  String,
		size:   Option<u64>,
	},
	Cancel {
		id: u64,
	},
	Pause {
		id: u64,
	},
	Resume {
		id: u64,
	},
}

impl Request {
	fn id(&self) -> u64 {
		match self {
			Self::List { id, .. }
			| Self::Mkdir { id, .. }
			| Self::Rename { id, .. }
			| Self::Preview { id, .. }
			| Self::Get { id, .. }
			| Self::Put { id, .. }
			| Self::Pause { id }
			| Self::Resume { id }
			| Self::Cancel { id } => *id,
		}
	}
}

// read_until is cancellation safe. Preserve partial input across progress
// events and request completions, including split UTF-8 sequences.
async fn read(input: &mut (impl AsyncBufRead + Unpin), line: &mut Vec<u8>) -> io::Result<Request> {
	let left = MAX_LINE.saturating_sub(line.len() as u64);
	input.take(left).read_until(b'\n', line).await?;
	if line.last() != Some(&b'\n') {
		return Err(io::ErrorKind::InvalidData.into());
	}
	let request: Request = serde_json::from_slice(line)?;
	line.clear();
	if request.id() == 0 {
		return Err(io::ErrorKind::InvalidData.into());
	}
	Ok(request)
}

async fn write(output: &mut (impl AsyncWrite + Unpin), event: Value) -> io::Result<()> {
	let mut line = serde_json::to_vec(&event)?;
	if line.len() >= 256 * 1024 {
		return Err(io::ErrorKind::InvalidData.into());
	}
	line.push(b'\n');
	timeout(Duration::from_secs(5), output.write_all(&line)).await?
}

fn failure(error: Error) -> Value {
	// Never reflect remote status strings or raw filesystem errors to the UI.
	let message = match error {
		Error::Message(message) => message,
		Error::Io(e) if e.kind() == io::ErrorKind::AlreadyExists => "本地文件已存在",
		Error::Io(_) => "文件读写失败，请检查路径、权限或可用空间",
		Error::Ssh(_) => "无法打开 SSH 文件通道",
		_ => "远端 SFTP 请求失败，请检查服务、路径和权限",
	};
	json!({"event":"error","message":message})
}

async fn serve(
	server: &mut tokio::net::windows::named_pipe::NamedPipeServer,
	gui: &pipe::Gui,
	ssh: &client::Handle<Pinned>,
	host: &Host,
) -> io::Result<()> {
	let (input, mut output) = tokio::io::split(server);
	let mut input = BufReader::new(input);
	let mut line = Vec::new();
	write(
		&mut output,
		json!({
			"event":"ready","version":1,"upload_stamp":1,"file_ops":1,"transfer_pause":1,"download_mtime":1,
			"host":host.host,"port":host.port,"user":host.user
		}),
	)
	.await?;
	loop {
		let request = read(&mut input, &mut line).await?;
		if !gui.alive() {
			return Ok(());
		}
		if matches!(request, Request::Cancel { .. } | Request::Pause { .. } | Request::Resume { .. })
		{
			continue; // late controls must never affect a subsequent request
		}
		let id = request.id();
		let (signal, cancel) = oneshot::channel();
		let mut signal = Some(signal);
		let (suspend, pause) = watch::channel(false);
		let (notify, mut progress) = watch::channel((0, 0, false));
		let job = transfer::run(ssh, request, cancel, pause, &notify);
		tokio::pin!(job);
		let mut suspended = false;
		let result = loop {
			tokio::select! {
				biased;
				next = read(&mut input, &mut line) => match next {
					Ok(Request::Cancel { id: requested }) => {
						if requested == id && let Some(signal) = signal.take() {
							let _ = signal.send(());
						}
					}
					Ok(control @ (Request::Pause { .. } | Request::Resume { .. })) => {
						if control.id() == id && signal.is_some() {
							suspend.send_replace(matches!(control, Request::Pause { .. }));
						}
					}
					// Malformed framing, a second operation or GUI close ends
					// this lease. Allow staging cleanup without blocking the shell.
					_ => break None,
				},
				_ = progress.changed() => {
					let (bytes, total, paused) = *progress.borrow_and_update();
					suspended = paused;
					let event = json!({"event":"progress","id":id,"bytes":bytes,"total":total,"paused":paused});
					if !gui.alive() || write(&mut output, event).await.is_err() {
						break None;
					}
				},
				// A paused transfer has no further I/O to signal owner loss.
				// A duplicated pipe handle must not hold open its staged file.
				_ = sleep(Duration::from_secs(1)), if suspended => {
					if !gui.alive() || ssh.is_closed() {
						break None;
					}
				},
				result = &mut job => break Some(result.unwrap_or_else(failure)),
			}
		};
		let Some(mut event) = result else {
			drop(signal);
			let _ = timeout(Duration::from_secs(25), job).await;
			return Ok(());
		};
		event["id"] = json!(id);
		write(&mut output, event).await?;
	}
}

pub(super) async fn with_files(
	ssh: &client::Handle<Pinned>,
	host: &Host,
	launch: Option<Result<Launch<'_>>>,
	shell: impl Future<Output = Result<u8>>,
) -> Result<u8> {
	let Some(launch) = launch else {
		return shell.await;
	};
	let Ok(mut pipe) = launch.and_then(Launch::bind) else {
		eprintln!("无法启用图形文件通道，SSH 终端仍可使用");
		return shell.await;
	};
	tokio::pin!(shell);
	while pipe.gui.alive() {
		tokio::select! {
			result = &mut shell => return result,
			accepted = pipe.accept() => if accepted.is_err() { break; },
		}
		{
			let lease = serve(&mut pipe.server, &pipe.gui, ssh, host);
			tokio::pin!(lease);
			let exited = tokio::select! {
				result = &mut shell => Some(result),
				_ = &mut lease => None,
			};
			if let Some(result) = exited {
				// The shell has released its PTY and forwards. Only an already
				// attached file view keeps the transport alive at this point.
				while result.is_ok() && !ssh.is_closed() {
					tokio::select! {
						_ = &mut lease => break,
						_ = sleep(Duration::from_secs(1)) => {},
					}
					if !pipe.gui.alive() {
						// A duplicated client handle may outlive its owner.
						// Allow only bounded staging cleanup.
						let _ = timeout(Duration::from_secs(25), &mut lease).await;
						break;
					}
				}
				return result;
			}
		}
		if pipe.server.disconnect().is_err() {
			break;
		}
	}
	shell.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn frames_are_bounded_and_strict() {
		for body in [
			r#"{"op":"list","id":1,"remote":"."}"#.to_owned(),
			"{\"op\":\"cancel\",\"id\":0}\n".to_owned(),
			"{\"op\":\"preview\",\"id\":1,\"remote\":\"x\"}\n".to_owned(),
			"{\"op\":\"pause\",\"id\":1,\"remote\":\"x\"}\n".to_owned(),
			"{\"op\":\"rename\",\"id\":1,\"remote\":\"x\",\"to\":\"y\",\"overwrite\":true}\n"
				.to_owned(),
			"{\"op\":\"put\",\"id\":3,\"remote\":\"x\",\"local\":\"y\",\"overwrite\":true}\n"
				.to_owned(),
			format!("{}\n", " ".repeat(MAX_LINE as usize)),
		] {
			let mut line = Vec::new();
			assert!(read(&mut body.as_bytes(), &mut line).await.is_err());
			assert!(line.len() <= MAX_LINE as usize);
		}
		let mut body = "{\"op\":\"list\",\"id\":1,\"remote\":\"中文\"}\n{\"op\":\"cancel\",\"id\":\
		                1}\n"
			.as_bytes();
		let mut line = Vec::new();
		assert!(matches!(read(&mut body, &mut line).await.unwrap(), Request::List { offset: 0, .. }));
		assert!(matches!(read(&mut body, &mut line).await.unwrap(), Request::Cancel { id: 1 }));
	}
}
