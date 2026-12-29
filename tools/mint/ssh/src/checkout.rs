//! One non-PTY SSH exec. Only the length of the embedded, reviewed source
//! enters the fixed command. Plans, paths and file bytes are stdin data.
mod plan;
mod receive;

use std::time::Duration;

use russh::{Channel, ChannelMsg, client};
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	time::timeout,
};

use super::{Console, Error, Pinned, Result, require};

const SOURCE: &str = include_str!("checkout/runner.py");
const INTERRUPTED: &str =
	"Build interrupted. Check the run directory before starting another build";
const BAD: &str = "Invalid build response. Delivery uncertain. No automatic retry";

pub(super) struct Batch {
	metadata: Vec<u8>,
	files:    Vec<Vec<u8>>,
	run_id:   String,
	verified: bool,
	receive:  Option<receive::Download>,
}

pub(super) fn prepare(path: &str, hash: &str, destination: Option<(&str, &str)>) -> Result<Batch> {
	plan::load(path, hash, destination)
}

async fn cancel() {
	let mut input = tokio::io::stdin();
	let mut keys = [0; 128];
	loop {
		match input.read(&mut keys).await {
			Ok(n) if n > 0 && !keys[..n].contains(&3) => {},
			_ => return,
		}
	}
}

// A runner frame ends at an arbitrary pipe read. Retain only a partial
// UTF-8 suffix for that descriptor, independent of the other descriptor.
// Invalid bytes in the middle still go through display's replacement policy.
fn printable_len(bytes: &[u8]) -> usize {
	let mut pos = bytes.len();
	while pos > 0 && bytes.len() - pos < 3 {
		pos -= 1;
		match bytes[pos] {
			0x80..=0xbf => continue,
			0xc2..=0xf4
				if std::str::from_utf8(&bytes[pos..]).is_err_and(|e| e.error_len().is_none()) =>
			{
				return pos;
			},
			_ => break,
		}
	}
	bytes.len()
}

async fn display(kind: u8, bytes: &[u8]) -> Result<()> {
	if bytes.is_empty() {
		return Ok(());
	}
	let mut line = String::from_utf8_lossy(bytes)
		.chars()
		.filter(|c| {
			matches!(c, '\n' | '\t')
				|| !(c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
		})
		.collect::<String>()
		.replace('\n', "\r\n");
	if kind == b'M' || kind == b'X' {
		line = format!("\r\n[Mint] {line}\r\n");
	}
	if kind == b'O' {
		let mut output = tokio::io::stdout();
		output.write_all(line.as_bytes()).await?;
		output.flush().await?;
	} else {
		let mut err = tokio::io::stderr();
		err.write_all(line.as_bytes()).await?;
		err.flush().await?;
	}
	Ok(())
}

impl Batch {
	pub(super) async fn run(self, session: &client::Handle<Pinned>) -> Result<u8> {
		let mut channel = session.channel_open_session().await?;
		crossterm::terminal::enable_raw_mode()?;
		let _console = Console;
		display(b'M', format!("Build {} · Ctrl+C cancel · no retries", self.run_id).as_bytes())
			.await?;
		let output = self.receive.as_ref().map(|r| r.destination());
		if let Some(path) = &output {
			display(
				b'M',
				format!("Receive ≤64 MiB after exit 0 · {} · no overwrite", path.display()).as_bytes(),
			)
			.await?;
		}
		let result = tokio::select! {
			biased;
			_ = cancel()=>Err(Error::Message(INTERRUPTED)),
			outcome = self.execute(&mut channel)=>outcome,
		};
		// EOF is the runner's cancellation signal. Do not resend a partial
		// upload, a launch decision or a command whose outcome is uncertain.
		if result.is_err() {
			let _ = timeout(Duration::from_secs(1), channel.eof()).await;
		}
		let _ = timeout(Duration::from_secs(1), channel.close()).await;
		if let Some(path) = output {
			let msg = if matches!(result, Ok(0)) {
				format!("Artifacts verified and saved · {} · receipt.json", path.display())
			} else {
				format!(
					"No artifacts published. Check remote build status and result.json before \
					 retrying. Any .{}.partial folder is incomplete.",
					path.file_name().unwrap().to_string_lossy()
				)
			};
			let _ = display(b'M', msg.as_bytes()).await;
		}
		result
	}

	async fn execute(mut self, ch: &mut Channel<client::Msg>) -> Result<u8> {
		let source = SOURCE.replace("\r\n", "\n");
		let command = format!(
			"python3 -I -S -u -c 'import sys; n={}; s=sys.stdin.buffer.read(n); len(s)==n or \
			 sys.exit(125); exec(compile(s,\"<mint-build>\",\"exec\"))'",
			source.len()
		);
		ch.exec(true, command).await?;
		require(
			matches!(timeout(Duration::from_secs(30), ch.wait()).await, Ok(Some(ChannelMsg::Success))),
			"Server refused build exec",
		)?;
		timeout(Duration::from_secs(60), async {
			ch.data(source.as_bytes()).await?;
			ch.data(self.metadata.as_slice()).await
		})
		.await
		.map_err(|_| Error::Message(INTERRUPTED))??;
		let mut frames = Vec::new();
		let mut streams = [Vec::new(), Vec::new()];
		let mut sent = false;
		let mut started = false;
		let mut failed = false;
		let mut done = None;
		let mut status = None;
		loop {
			let message =
				if started && done.is_none() && !self.receive.as_ref().is_some_and(|r| r.started()) {
					ch.wait().await
				} else {
					timeout(Duration::from_secs(if done.is_some() { 30 } else { 900 }), ch.wait())
						.await
						.map_err(|_| Error::Message(INTERRUPTED))?
				};
			match message {
				Some(ChannelMsg::Data { data }) => {
					frames.extend_from_slice(&data);
					let mut pos = 0;
					while frames.len() - pos >= 5 {
						let kind = frames[pos];
						let len =
							u32::from_be_bytes(frames[pos + 1..pos + 5].try_into().unwrap()) as usize;
						require(len <= 65536 && done.is_none(), BAD)?;
						if frames.len() - pos < 5 + len {
							break;
						}
						let payload = &frames[pos + 5..pos + 5 + len];
						match kind {
							b'M' => display(kind, payload).await?,
							b'O' | b'E' if started && !failed => {
								let buf = &mut streams[usize::from(kind == b'E')];
								buf.extend_from_slice(payload);
								let n = printable_len(buf);
								display(kind, &buf[..n]).await?;
								buf.drain(..n);
							},
							b'X' => {
								failed = true;
								display(kind, payload).await?;
							},
							b'B' | b'V' if len == 0 && !sent && !failed => {
								require(
									(kind == b'V') == self.verified,
									"Unexpected verification mode. No files sent",
								)?;
								sent = true;
								if self.verified {
									display(b'M', b"All ranges verified. Sending selected disk edits only.")
										.await?;
								} else {
									display(b'M', b"Baseline verified. Sending selected bytes.").await?;
								}
								timeout(Duration::from_secs(600), async {
									for data in &self.files {
										for chunk in data.chunks(65536) {
											ch.data(chunk).await?;
											tokio::task::yield_now().await;
										}
									}
									Ok::<(), Error>(())
								})
								.await
								.map_err(|_| Error::Message(INTERRUPTED))??;
							},
							b'G' if len == 0 && sent && !started && !failed => {
								started = true;
								let decision = if self.receive.is_some() {
									b"GET\n"
								} else {
									b"RUN\n"
								};
								ch.data(&decision[..]).await?;
							},
							b'H' if started && !failed => {
								self
									.receive
									.as_mut()
									.ok_or(Error::Message(BAD))?
									.bind(payload)?;
							},
							b'R' | b'A' if started && !failed => {
								let dst = self.receive.as_mut().ok_or(Error::Message(BAD))?;
								if kind == b'R' {
									dst.header(payload)?;
									display(b'M', b"Build succeeded. Receiving verified artifacts ...")
										.await?;
								} else {
									dst.push(payload)?;
								}
							},
							b'D' if len == 1 && (started || failed) && (!failed || payload[0] != 0) => {
								for (descriptor, pending) in [b'O', b'E'].into_iter().zip(&streams) {
									display(descriptor, pending).await?;
								}
								done = Some(payload[0])
							},
							_ => return Err(Error::Message(BAD)),
						}
						pos += 5 + len;
					}
					frames.drain(..pos);
				},
				Some(ChannelMsg::ExitStatus { exit_status }) => {
					require(status.is_none() && exit_status <= 255, BAD)?;
					status = Some(exit_status as u8);
				},
				None | Some(ChannelMsg::Close) => break,
				Some(ChannelMsg::ExtendedData { .. }) => {
					return Err(Error::Message(
						"Build runner unavailable. Check Linux, Python 3 and Git",
					));
				},
				Some(ChannelMsg::ExitSignal { .. } | ChannelMsg::Failure) => {
					return Err(Error::Message(INTERRUPTED));
				},
				_ => {},
			}
		}
		require(frames.is_empty() && done.is_some() && done == status, INTERRUPTED)?;
		let code = done.unwrap();
		if let Some(dst) = self.receive
			&& code == 0
		{
			dst.publish().await?;
		}
		Ok(code)
	}
}

#[cfg(test)]
mod tests {
	use super::printable_len;

	#[test]
	fn pipe_boundaries_do_not_lose_utf8_or_delay_invalid_bytes() {
		for ch in ["a", "é", "测", "🧭"] {
			let mut bytes = b"abc".to_vec();
			for (i, b) in ch.bytes().enumerate() {
				bytes.push(b);
				assert_eq!(printable_len(&bytes), if i + 1 == ch.len() { bytes.len() } else { 3 });
			}
			bytes.extend_from_slice(b"\r\n");
			assert_eq!(printable_len(&bytes), bytes.len());
		}
		for invalid in [&b"\xff"[..], b"\xed\xa0", b"\xf0\x84", b"\xe4\x80t", b"\x81\x80"] {
			assert_eq!(printable_len(invalid), invalid.len());
		}
		assert_eq!(printable_len(b"\xff\xe4\x80"), 1);
	}
}
