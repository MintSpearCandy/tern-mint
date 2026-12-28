//! Local subscription to a single live device session. No PTY input, file
//! operations, terminal commands or automatic replay cross this pipe.
#[cfg(windows)]
mod pipe;
#[path = "../../../raw_stream.rs"]
pub(crate) mod raw_stream;
#[path = "../../../sync_input.rs"]
pub(crate) mod sync_input;

use std::{io, time::Duration};

#[cfg(windows)]
pub(crate) use pipe::Pipe;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
	io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt},
	sync::{broadcast, mpsc, watch},
	time::timeout,
};

use crate::{command, transfer::Transfer, view::Batch};
#[cfg(not(windows))]
pub struct Pipe;

pub fn prepare(args: &mut Vec<String>) -> io::Result<Option<Pipe>> {
	let [.., flag, value] = args.as_slice() else {
		return Ok(None);
	};
	if flag != "--debug-channel" {
		return Ok(None);
	}
	#[cfg(windows)]
	{
		let listener = pipe::Launch::prepare(value)?.bind()?;
		args.truncate(args.len() - 2);
		Ok(Some(listener))
	}
	#[cfg(not(windows))]
	{
		let _ = value;
		Err(io::ErrorKind::Unsupported.into())
	}
}

#[derive(Clone, Copy)]
pub enum Progress {
	Waiting,
	Running(u64),
	Complete(u64),
	Busy,
}

pub struct Send {
	pub job:    Transfer,
	pub report: watch::Sender<Progress>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
	Send { id: u64, format: String, data: String, count: u16, delay: u64 },
	Cancel { id: u64 },
}

fn transfer(format: &str, data: &str, count: u16, delay: u64) -> Option<Transfer> {
	if !matches!(format, "hex" | "txt" | "cr" | "lf" | "crlf")
		|| !(1..=1000).contains(&count)
		|| (count > 1 && !(50..=60000).contains(&delay))
		|| delay > 60000
	{
		return None;
	}
	let kind = if format == "hex" { "send" } else { format };
	let line = format!("{kind} {data}");
	let command::Command::Send(bytes) = command::parse(&line).ok()? else {
		return None;
	};
	Some(Transfer::quick(bytes, count, Duration::from_millis(delay)))
}

async fn read(input: &mut (impl AsyncBufRead + Unpin), buf: &mut Vec<u8>) -> io::Result<Request> {
	input
		.take((32 * 1024usize).saturating_sub(buf.len()) as u64)
		.read_until(b'\n', buf)
		.await?;
	if buf.last() != Some(&b'\n') {
		return Err(io::ErrorKind::InvalidData.into());
	}
	let request = serde_json::from_slice(buf)?;
	buf.clear();
	Ok(request)
}

async fn write(output: &mut (impl AsyncWrite + Unpin), event: Value) -> io::Result<()> {
	let mut buf = serde_json::to_vec(&event)?;
	buf.push(b'\n');
	timeout(Duration::from_secs(2), output.write_all(&buf)).await?
}

fn frame(batch: Batch) -> Value {
	use std::fmt::Write;
	let mut hex = String::with_capacity(batch.bytes.len() * 2);
	for b in batch.bytes.iter() {
		write!(hex, "{b:02X}").unwrap();
	}
	json!({"event":"rx","offset":batch.offset,"ms":batch.at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
		"gap":batch.gap.as_millis() as u64,"hex":hex})
}

#[derive(Default)]
struct Requests {
	last:    u64,
	pending: Option<(u64, watch::Receiver<Progress>)>,
}

impl Requests {
	fn handle(&mut self, request: Request, jobs: &mpsc::Sender<Send>) -> io::Result<Option<Value>> {
		match request {
			Request::Cancel { id } => {
				if self
					.pending
					.as_ref()
					.is_some_and(|(active, _)| *active == id)
				{
					// Dropping the receiver revokes this send in the bridge.
					self.pending = None;
					return Ok(Some(json!({"event":"cancelled","id":id})));
				}
				Ok(None)
			},
			Request::Send { id, format, data, count, delay } => {
				if id <= self.last {
					return Err(io::ErrorKind::InvalidData.into());
				}
				self.last = id;
				let busy = || Some(json!({"event":"error","id":id,"code":"busy"}));
				if self.pending.is_some() {
					return Ok(busy());
				}
				let Some(job) = transfer(&format, &data, count, delay) else {
					return Ok(Some(json!({"event":"error","id":id,"code":"invalid"})));
				};
				let (report, reply) = watch::channel(Progress::Waiting);
				if jobs.try_send(Send { job, report }).is_err() {
					return Ok(busy());
				}
				self.pending = Some((id, reply));
				Ok(None)
			},
		}
	}

	async fn update(&mut self) -> io::Result<Value> {
		let Some((id, reply)) = &mut self.pending else {
			return std::future::pending().await;
		};
		reply
			.changed()
			.await
			.map_err(|_| io::ErrorKind::BrokenPipe)?;
		let status = *reply.borrow_and_update();
		let id = *id;
		let event = match status {
			Progress::Running(n) => return Ok(json!({"event":"progress","id":id,"sent":n})),
			Progress::Complete(n) => json!({"event":"done","id":id,"sent":n}),
			Progress::Busy => json!({"event":"error","id":id,"code":"busy"}),
			Progress::Waiting => return Err(io::ErrorKind::InvalidData.into()),
		};
		self.pending = None;
		Ok(event)
	}
}

async fn lease(
	stream: &mut (impl tokio::io::AsyncRead + AsyncWrite + Unpin),
	target: &str,
	mut rx: broadcast::Receiver<Batch>,
	jobs: &mpsc::Sender<Send>,
) -> io::Result<()> {
	let (input, mut output) = tokio::io::split(stream);
	let mut input = tokio::io::BufReader::new(input);
	let mut line = Vec::new();
	let mut requests = Requests::default();
	write(&mut output, json!({"event":"ready","version":1,"target":target})).await?;
	loop {
		let event = tokio::select! {
			update = requests.update() => update?,
			request = read(&mut input, &mut line) => match requests.handle(request?, jobs)? {
				Some(event) => event,
				None => continue,
			},
			batch = rx.recv() => match batch {
				Ok(batch) => frame(batch),
				Err(broadcast::error::RecvError::Lagged(n)) => json!({"event":"gap","batches":n}),
				Err(_) => return Ok(()),
			},
		};
		write(&mut output, event).await?;
	}
}

pub async fn serve(
	listener: &mut Option<Pipe>,
	target: &str,
	data: &broadcast::Sender<Batch>,
	jobs: mpsc::Sender<Send>,
) {
	#[cfg(windows)]
	if let Some(pipe) = listener {
		while pipe.gui.alive() && pipe.accept().await.is_ok() {
			{
				let lease = lease(&mut pipe.server, target, data.subscribe(), &jobs);
				tokio::pin!(lease);
				while pipe.gui.alive() {
					tokio::select! {_=&mut lease=>break, _=tokio::time::sleep(Duration::from_secs(1))=>{}}
				}
			}
			if pipe.server.disconnect().is_err() {
				break;
			}
		}
	}
	#[cfg(not(windows))]
	let _ = (listener, target, data, jobs);
}

pub fn detach(listener: &mut Option<Pipe>) {
	#[cfg(windows)]
	if let Some(pipe) = listener {
		let _ = pipe.server.disconnect();
	}
	#[cfg(not(windows))]
	let _ = listener;
}

#[cfg(test)]
mod tests {
	use super::*;

	fn send(id: u64, format: &str, data: &str) -> Request {
		Request::Send { id, format: format.into(), data: data.into(), count: 1, delay: 0 }
	}

	#[tokio::test]
	async fn unsupported_commands_and_invalid_wire_formats_never_submit_a_job() {
		let (tx, mut rx) = mpsc::channel(1);
		let mut commands = Requests::default();
		for (i, (kind, data)) in
			[("hex", "01 F"), ("txt", "bad\nline"), ("file", "ignored"), ("txt 00", "invalid")]
				.iter()
				.enumerate()
		{
			let response = commands
				.handle(send(i as u64 + 1, kind, data), &tx)
				.unwrap()
				.unwrap();
			assert_eq!(response["code"], "invalid");
		}
		assert!(commands.handle(send(4, "txt", "stale"), &tx).is_err());
		assert!(rx.try_recv().is_err());
		let line = format!("{}\n", " ".repeat(32768));
		let mut buf = Vec::new();
		assert!(read(&mut line.as_bytes(), &mut buf).await.is_err());
		assert_eq!(buf.len(), 32768);
	}

	#[test]
	fn cancel_and_drop_revoke_only_the_matching_sender() {
		let (tx, mut rx) = mpsc::channel(1);
		let mut commands = Requests::default();
		assert!(
			commands
				.handle(send(1, "hex", "00 FF"), &tx)
				.unwrap()
				.is_none()
		);
		let first = rx.try_recv().unwrap();
		assert_eq!(commands.handle(send(2, "txt", "x"), &tx).unwrap().unwrap()["code"], "busy");
		assert!(
			commands
				.handle(Request::Cancel { id: 2 }, &tx)
				.unwrap()
				.is_none()
		);
		assert!(!first.report.is_closed());
		commands.handle(Request::Cancel { id: 1 }, &tx).unwrap();
		assert!(first.report.is_closed());
		assert!(
			commands
				.handle(send(3, "txt", "end"), &tx)
				.unwrap()
				.is_none()
		);
		let next = rx.try_recv().unwrap();
		drop(commands);
		assert!(next.report.is_closed());
	}
}
