use std::{io, path::PathBuf, sync::Arc, time::Duration};

use parking_lot::Mutex;
use stencil_thread::{Qos, Wake};
use tokio::{
	io::{AsyncRead, AsyncReadExt},
	sync::watch,
	time::Instant,
};

use super::model::{Snapshot, Timeline};

#[derive(Clone, Default)]
pub(super) struct Settings {
	pub(super) query:  String,
	pub(super) clear:  u64,
	pub(super) record: bool,
}

#[derive(Default)]
struct Cursor {
	generation: u64,
	seq:        u64,
	offset:     u64,
	time:       u64,
}

fn invalid() -> io::Error {
	io::ErrorKind::InvalidData.into()
}

impl Cursor {
	/// Same 37-byte RX records as the CLI. No implicit resubscription, no
	/// stitching across a missing interval or a replacement process.
	fn accept(
		&mut self,
		head: &[u8; 37],
		bytes: &[u8],
		timeline: &mut Timeline,
	) -> io::Result<bool> {
		let field = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().unwrap());
		let (lane, generation, seq, offset, us) = (head[0], field(1), field(9), field(17), field(25));
		match (lane, self.generation == 0, bytes.len()) {
			(0, true, 0) if generation != 0 => {
				timeline.generation = generation;
			},
			(1 | 2, false, 1..=8192) | (3, false, 0) => {
				if generation != self.generation
					|| seq < self.seq
					|| offset < self.offset
					|| us < self.time
					|| (seq == self.seq) != (offset == self.offset)
				{
					return Err(invalid());
				}
				if offset > self.offset {
					timeline.gap(us, self.offset, offset);
				}
			},
			_ => return Err(invalid()),
		}
		self.generation = generation;
		self.seq = seq
			.checked_add(u64::from(!bytes.is_empty()))
			.ok_or_else(invalid)?;
		self.offset = offset.checked_add(bytes.len() as u64).ok_or_else(invalid)?;
		self.time = us;
		if !bytes.is_empty() {
			timeline.feed(us, lane as usize, bytes);
		}
		Ok(lane == 3)
	}
}

pub(super) type Latest = Arc<Mutex<Option<Snapshot>>>;
pub(super) struct Output {
	pub(super) latest: Latest,
	pub(super) notify: flume::Sender<()>,
	pub(super) wake:   Wake,
}

impl Output {
	fn publish(&self, snapshot: Snapshot) {
		*self.latest.lock() = Some(snapshot);
		if self.notify.try_send(()).is_ok() {
			self.wake.wake();
		}
	}
}

struct Worker {
	output:   Output,
	settings: watch::Receiver<Settings>,
	dir:      PathBuf,
	pane:     u64,
	cursor:   Cursor,
	timeline: Timeline,
}

impl Worker {
	async fn pump(&mut self, mut pipe: impl AsyncRead + Unpin) -> io::Result<()> {
		let mut applied = Settings::default();
		let mut pending = false;
		let mut next = Instant::now();
		let mut buf = [0u8; 8192 + 37];
		let (mut used, mut need) = (0, 37);
		loop {
			tokio::select! {
				biased;
				change = self.settings.changed() => {
					if change.is_err() {
						self.timeline.stop();
						return Ok(());
					}
					let desired = self.settings.borrow_and_update().clone();
					if desired.clear != applied.clear {
						self.timeline.clear();
					}
					if desired.query != applied.query {
						self.timeline.query(desired.query.clone());
					}
					if desired.record != applied.record {
						if desired.record {
							self.timeline.start(&self.dir, self.pane);
						} else {
							self.timeline.stop();
						}
					}
					applied = desired;
					pending = true;
				}
				_ = tokio::time::sleep_until(next), if pending => {
					self.timeline.flush();
					self.output.publish(self.timeline.snapshot());
					next = Instant::now() + Duration::from_millis(125);
					pending = false;
				}
				// Retain partial frames across UI changes. read(), unlike
				// read_exact(), can safely be cancelled by another branch.
				n = pipe.read(&mut buf[used..need]) => {
					let n = n?;
					if n == 0 {
						return Err(invalid());
					}
					used += n;
					if used < need {
						continue;
					}
					if need == 37 {
						let len = u32::from_le_bytes(buf[33..37].try_into().unwrap()) as usize;
						if len > 8192 {
							return Err(invalid());
						}
						need += len;
						if len > 0 {
							continue;
						}
					}
					if self.cursor.accept(buf[..37].try_into().unwrap(), &buf[37..need], &mut self.timeline)? {
						return Ok(());
					}
					(used, need) = (0, 37);
					pending = true;
				}
			}
		}
	}
}

pub(super) fn spawn(
	window: String,
	pane: u64,
	pid: u32,
	dir: PathBuf,
	output: Output,
) -> io::Result<watch::Sender<Settings>> {
	let (tx, settings) = watch::channel(Settings::default());
	// A single worker per open inspector. Even a slow disk cannot stall the
	// source helper, its other readers, the window or the shared IO reactor.
	stencil_thread::Builder::new("mint-rx-filter", Qos::Utility).spawn(move || {
		let mut worker = Worker {
			output,
			settings,
			dir,
			pane,
			cursor: Cursor::default(),
			timeline: Timeline::default(),
		};
		let result = crate::daemon::raw_reader(&window, pane, pid)
			.and_then(|pipe| stencil_os::io(Qos::User).block_on(worker.pump(pipe)));
		worker.timeline.finish(worker.cursor.time, result.is_err());
		// The pipe is gone. Retain the bounded preview for local searching
		// only until dismissal. A new owner must obtain a fresh grant.
		let mut clear = worker.settings.borrow().clear;
		loop {
			let mut snapshot = worker.timeline.snapshot();
			snapshot.ended = true;
			snapshot.lost = result.is_err();
			worker.output.publish(snapshot);
			if stencil_os::io(Qos::User)
				.block_on(worker.settings.changed())
				.is_err()
			{
				break;
			}
			let desired = worker.settings.borrow_and_update().clone();
			if desired.clear != clear {
				worker.timeline.clear();
				clear = desired.clear;
			}
			worker.timeline.query(desired.query);
		}
	})?;
	Ok(tx)
}

#[cfg(test)]
mod tests {
	use super::*;
	fn head(lane: u8, generation: u64, seq: u64, offset: u64) -> [u8; 37] {
		let mut head = [0; 37];
		head[0] = lane;
		for (i, n) in [(1, generation), (9, seq), (17, offset)] {
			head[i..i + 8].copy_from_slice(&n.to_le_bytes());
		}
		head
	}

	#[test]
	fn starts_once_and_never_rebinds() {
		let mut cursor = Cursor::default();
		let mut log = Timeline::default();
		assert!(cursor.accept(&head(1, 22, 0, 0), b"x", &mut log).is_err());
		cursor.accept(&head(0, 22, 3, 90), b"", &mut log).unwrap();
		cursor.accept(&head(1, 22, 4, 93), b"x", &mut log).unwrap();
		assert_eq!(log.snapshot().gap, 3);
		assert!(cursor.accept(&head(1, 23, 5, 94), b"x", &mut log).is_err());
		assert!(cursor.accept(&head(1, 22, 5, 95), b"x", &mut log).is_err());
		assert!(cursor.accept(&head(3, 22, 5, 94), b"", &mut log).unwrap());
	}

	#[test]
	fn fragmented_frame_survives_query_change_and_idle_close() {
		use tokio::io::AsyncWriteExt;
		let (tx, settings) = watch::channel(Settings::default());
		let (notify, rx) = flume::bounded(1);
		let latest = Latest::default();
		let output = Output { latest: latest.clone(), notify, wake: Wake::Noop };
		let mut worker = Worker {
			output,
			settings,
			pane: 7,
			dir: PathBuf::new(),
			cursor: Cursor::default(),
			timeline: Timeline::default(),
		};
		stencil_os::io(Qos::User).block_on(async {
			let (mut feed, pipe) = tokio::io::duplex(4);
			let sender = async {
				feed.write_all(&head(0, 28, 0, 0)).await.unwrap();
				let mut first = head(1, 28, 0, 0);
				first[33] = 9;
				feed.write_all(&first[..13]).await.unwrap();
				tx.send_modify(|s| s.query = "ok".into());
				feed.write_all(&first[13..]).await.unwrap();
				feed.write_all(b"no\nok-42\n").await.unwrap();
				loop {
					rx.recv_async().await.unwrap();
					if let Some(view) = latest.lock().take()
						&& view.count > 0
					{
						assert!(view.text.contains("ok-42") && !view.text.contains("no"));
						break;
					}
				}
				drop(tx);
				feed
			};
			let (result, _) = tokio::time::timeout(Duration::from_secs(4), async {
				tokio::join!(worker.pump(pipe), sender)
			})
			.await
			.unwrap();
			result.unwrap();
		});
	}
}
