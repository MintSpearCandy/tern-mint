//! Read-only RX subscriptions for one online transport. Every client gets a
//! fresh cursor; neither the daemon nor the helper ever replays prior bytes.
#[cfg(any(windows, test))]
use std::{
	sync::{Arc, Mutex},
	time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(any(windows, test))]
use tokio::sync::{Semaphore, broadcast};
#[cfg(windows)]
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	time::timeout,
};

#[cfg(windows)]
use super::pipe::{Launch, Pipe};

#[cfg(any(windows, test))]
const READERS: u32 = 8;
#[cfg(any(windows, test))]
const CHUNK: usize = 8192;
#[cfg(any(windows, test))]
const RING: usize = 32;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Default)]
struct Cursor {
	seq:    u64,
	offset: u64,
}

#[cfg(any(windows, test))]
struct Batch {
	at:    Cursor,
	us:    u64,
	lane:  u8,
	bytes: Box<[u8]>,
}

#[cfg(any(windows, test))]
struct Ring {
	tail: Cursor,
	tx:   Option<broadcast::Sender<Arc<Batch>>>,
}

#[cfg(any(windows, test))]
impl Ring {
	fn new() -> Self {
		Self { tail: Cursor::default(), tx: Some(broadcast::channel(RING).0) }
	}

	fn subscribe(&self) -> Option<(Cursor, broadcast::Receiver<Arc<Batch>>)> {
		Some((self.tail, self.tx.as_ref()?.subscribe()))
	}

	fn publish(&mut self, lane: u8, data: &[u8], us: u64) {
		let Some(tx) = &self.tx else { return };
		for chunk in data.chunks(CHUNK) {
			let at = self.tail;
			self.tail.offset += chunk.len() as u64;
			self.tail.seq += 1;
			if tx.receiver_count() > 0 {
				let _ = tx.send(Arc::new(Batch { at, us, lane, bytes: chunk.into() }));
			}
		}
	}
}

#[cfg(windows)]
struct Live {
	generation: u64,
	started:    Instant,
	ring:       Mutex<Ring>,
	permits:    Arc<Semaphore>,
}

#[cfg(windows)]
impl Live {
	fn now(&self) -> u64 {
		self.started.elapsed().as_micros() as u64
	}

	fn ring(&self) -> std::sync::MutexGuard<'_, Ring> {
		self
			.ring
			.lock()
			.unwrap_or_else(std::sync::PoisonError::into_inner)
	}
}

#[derive(Default)]
pub(crate) struct Feed {
	#[cfg(windows)]
	state: Option<(Arc<Live>, Vec<tokio::task::JoinHandle<()>>, tokio::sync::watch::Sender<()>)>,
}

#[cfg(windows)]
impl Feed {
	/// The owning transport controls this boundary, never a display string.
	pub(crate) fn open(&mut self) {
		if self.state.is_some() {
			return;
		}
		let Ok(endpoint) = std::env::var("TERN_MINT_SYNC") else {
			return;
		};
		let Ok(epoch) = SystemTime::now().duration_since(UNIX_EPOCH) else {
			return;
		};
		static PREV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
		let next = |last: u64| (epoch.as_nanos() as u64).max(last.saturating_add(1));
		let last = PREV
			.try_update(
				std::sync::atomic::Ordering::Relaxed,
				std::sync::atomic::Ordering::Relaxed,
				|x| Some(next(x)),
			)
			.unwrap();
		let shared = Arc::new(Live {
			generation: next(last),
			started:    Instant::now(),
			ring:       Mutex::new(Ring::new()),
			permits:    Arc::new(Semaphore::new(READERS as usize)),
		});
		let mut tasks = Vec::new();
		let (shutdown, cancel) = tokio::sync::watch::channel(());
		for slot in 0..4 {
			let path = format!("rx{slot}");
			let Some(pipe) = listen(&endpoint, &path) else {
				continue;
			};
			tasks.push(tokio::spawn(authorize(
				shared.clone(),
				endpoint.clone(),
				path,
				pipe,
				cancel.clone(),
			)));
		}
		self.state = Some((shared, tasks, shutdown));
	}

	pub(crate) fn publish(&self, lane: u8, bytes: &[u8]) {
		if let Some((live, ..)) = &self.state {
			live.ring().publish(lane, bytes, live.now());
		}
	}

	fn stop(&mut self) -> Option<(Arc<Live>, tokio::sync::watch::Sender<()>)> {
		let (live, tasks, shutdown) = self.state.take()?;
		live.ring().tx.take();
		for t in tasks {
			t.abort();
		}
		Some((live, shutdown))
	}

	pub(crate) async fn close(&mut self) {
		if let Some((live, _shutdown)) = self.stop() {
			// Bound the final drain even if a reader has stopped consuming.
			let _ = timeout(Duration::from_millis(200), live.permits.acquire_many(READERS)).await;
		}
	}
}

#[cfg(windows)]
impl Drop for Feed {
	fn drop(&mut self) {
		self.stop();
	}
}

#[cfg(not(windows))]
impl Feed {
	pub(crate) fn open(&mut self) {}

	pub(crate) fn publish(&self, _: u8, _: &[u8]) {}

	pub(crate) async fn close(&mut self) {}
}

#[cfg(windows)]
fn listen(endpoint: &str, service: &str) -> Option<Pipe> {
	Launch::prepare(endpoint).ok()?.create(service).ok()
}

#[cfg(windows)]
async fn authorize(
	live: Arc<Live>,
	endpoint: String,
	path: String,
	mut pipe: Pipe,
	cancel: tokio::sync::watch::Receiver<()>,
) {
	loop {
		// Only a client whose OS PID is the pinned local daemon can request a
		// subscription. Do not reuse a server with possibly buffered input.
		if matches!(pipe.accept_once().await, Ok(true)) {
			let mut buf = [0; 28];
			if matches!(
				timeout(Duration::from_secs(1), pipe.server.read_exact(&mut buf)).await,
				Ok(Ok(_))
			) && pipe.gui.alive()
				&& let Ok(permit) = live.permits.clone().try_acquire_owned()
			{
				let issued = u64::from_le_bytes(buf[..8].try_into().unwrap());
				let pid = u32::from_le_bytes(buf[8..12].try_into().unwrap());
				let name = buf[12..]
					.iter()
					.map(|b| format!("{b:02x}"))
					.collect::<String>();
				if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH)
					&& let Some(age) = (now.as_millis() as u64).checked_sub(issued)
					&& age < 2000
					&& let Some(peer) = listen(&format!("{name}:{pid}"), "rx-reader")
				{
					let stream = live.clone();
					let mut stopped = cancel.clone();
					tokio::spawn(async move {
						let _permit = permit;
						let subscription = async {
							let until = Duration::from_millis(2000 - age);
							if matches!(timeout(until, peer.accept_once()).await, Ok(Ok(true))) {
								let _ = consume(stream, peer).await;
							}
						};
						tokio::select! {
							biased;
							_ = stopped.changed() => {},
							_ = subscription => {},
						}
					});
				}
			}
		}
		let _ = pipe.server.disconnect();
		drop(pipe);
		// IOCP can briefly retain a closed, first-instance-only handle.
		let mut attempts = 0;
		pipe = loop {
			if let Some(next) = listen(&endpoint, &path) {
				break next;
			}
			if attempts >= 30 {
				return;
			}
			attempts += 1;
			tokio::time::sleep(Duration::from_millis(10)).await;
		};
	}
}

#[cfg(windows)]
async fn write(
	pipe: &mut Pipe,
	live: &Live,
	at: Cursor,
	us: u64,
	lane: u8,
	data: &[u8],
) -> std::io::Result<()> {
	let mut buf = Vec::with_capacity(37 + data.len());
	buf.push(lane);
	for field in [live.generation, at.seq, at.offset, us] {
		buf.extend(field.to_le_bytes());
	}
	buf.extend((data.len() as u32).to_le_bytes());
	buf.extend(data);
	timeout(Duration::from_secs(10), pipe.server.write_all(&buf)).await??;
	Ok(())
}

#[cfg(windows)]
async fn consume(live: Arc<Live>, mut pipe: Pipe) -> std::io::Result<()> {
	let start_us = live.now();
	let Some((start, mut rx)) = live.ring().subscribe() else {
		return Ok(());
	};
	write(&mut pipe, &live, start, start_us, 0, &[]).await?;
	loop {
		let batch = tokio::select! {
			_ = pipe.server.read_u8() => return Ok(()),
			event=rx.recv()=>event,
		};
		match batch {
			Ok(b) => write(&mut pipe, &live, b.at, b.us, b.lane, &b.bytes).await?,
			Err(broadcast::error::RecvError::Lagged(_)) => continue,
			Err(broadcast::error::RecvError::Closed) => {
				let tail = live.ring().tail;
				write(&mut pipe, &live, tail, live.now(), 3, &[]).await?;
				let _ = timeout(Duration::from_secs(1), pipe.server.read_u8()).await;
				return Ok(());
			},
		}
	}
}

#[test]
fn raw_stream_starts_live_and_slow_consumers_skip_independently() {
	let mut ring = Ring::new();
	ring.publish(1, b"before", 0);
	let (start, mut slow) = ring.subscribe().unwrap();
	assert_eq!((start.seq, start.offset), (1, 6));
	let (_, mut fast) = ring.subscribe().unwrap();
	for i in 0..40 {
		ring.publish(2, &[0xff, 0, i], i as u64);
		let b = fast.try_recv().unwrap();
		assert_eq!(
			(b.at.seq, b.at.offset, b.us, b.lane),
			(i as u64 + 1, 6 + 3 * i as u64, i as u64, 2)
		);
		assert_eq!(b.bytes.as_ref(), &[0xff, 0, i]);
	}
	assert!(matches!(slow.try_recv(), Err(broadcast::error::TryRecvError::Lagged(8))));
	let first = slow.try_recv().unwrap();
	assert_eq!((first.at.seq, first.at.offset), (9, 30));
	ring.tx.take();
	assert!(ring.subscribe().is_none());
	assert!(matches!(fast.try_recv(), Err(broadcast::error::TryRecvError::Closed)));
	let mut next = Ring::new();
	let (_, mut fresh) = next.subscribe().unwrap();
	next.publish(1, &vec![0; CHUNK + 2], 1);
	assert_eq!(fresh.try_recv().unwrap().bytes.len(), CHUNK);
	assert_eq!(fresh.try_recv().unwrap().bytes.len(), 2);
	assert_eq!(ring.tail.offset, 126);
}
