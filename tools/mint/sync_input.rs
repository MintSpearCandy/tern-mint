//! Only the owning local daemon can deliver mirrored keys, and only while
//! the transport is ready. No background reader, stdin injection or replay.
//! Included by both terminal helpers.
#[derive(Default)]
pub(crate) struct Receiver {
	#[cfg(windows)]
	pipe:      Option<super::pipe::Pipe>,
	#[cfg(windows)]
	connected: bool,
	#[cfg(windows)]
	active:    bool,
	// Keep the original process pinned while the old pipe is being retired,
	// including across a temporary suspension for a local prompt.
	#[cfg(windows)]
	owner:     Option<std::sync::Arc<super::pipe::Gui>>,
	#[cfg(windows)]
	retry:     Option<(tokio::time::Instant, u64)>,
	#[cfg(windows)]
	waiting:   Option<(tokio::time::Instant, Vec<u8>)>,
}

#[cfg(any(windows, test))]
fn decode(packet: &[u8], now: u64) -> Option<&[u8]> {
	let (stamp, bytes) = packet.split_at_checked(8)?;
	let when = u64::from_le_bytes(stamp.try_into().ok()?);
	if now.checked_sub(when)? > 250 {
		return None;
	}
	if let Some(input) = bytes.strip_prefix(&[0]) {
		let line = input.strip_suffix(b"\r").unwrap_or(input);
		let text = std::str::from_utf8(line).ok()?;
		return (line.len() <= 4096
			&& !text.trim().is_empty()
			&& !text.chars().any(char::is_control))
		.then_some(input);
	}
	if !(1..=1024).contains(&bytes.len()) {
		return None;
	}
	match bytes {
		b"\x03"
		| b"\r"
		| b"\t"
		| b"\x7f"
		| b"\x1b"
		| b"\x1b[3~"
		| [27, b'[', b'A'..=b'D' | b'H' | b'F'] => Some(bytes),
		_ => std::str::from_utf8(bytes)
			.ok()?
			.chars()
			.all(|c| !c.is_control())
			.then_some(bytes),
	}
}

impl Receiver {
	#[cfg(windows)]
	pub(crate) fn online(&mut self, enabled: bool) {
		if self.active == enabled {
			return;
		}
		self.active = enabled;
		self.retire();
		if enabled {
			self.bind(1);
		}
	}

	#[cfg(windows)]
	fn retire(&mut self) {
		self.connected = false;
		self.retry = None;
		self.waiting = None;
		if let Some(pipe) = self.pipe.take() {
			let _ = pipe.server.disconnect();
			self.owner = Some(pipe.gui.into());
		}
	}

	#[cfg(windows)]
	fn bind(&mut self, backoff: u64) {
		use tokio::time::{Duration, Instant};

		self.retry = None;
		if self.owner.as_ref().is_some_and(|owner| !owner.alive()) {
			return;
		}
		let Ok(endpoint) = std::env::var("TERN_MINT_SYNC") else {
			return;
		};
		let Ok(launch) = super::pipe::Launch::prepare(&endpoint) else {
			return;
		};
		if let Ok(pipe) = launch.sync() {
			self.pipe = Some(pipe);
			self.owner = None;
		} else if self.owner.is_some() {
			// Windows can keep the previous first-instance name reserved until
			// the reactor drains cancelled overlapped I/O. Retry only the bind,
			// never a client, frame or acknowledgement. Persist the deadline
			// across select! cancellation by unrelated terminal traffic.
			self.retry =
				Some((Instant::now() + Duration::from_millis(backoff), (backoff * 2).min(1000)));
		}
	}

	#[cfg(not(windows))]
	pub(crate) fn online(&mut self, _: bool) {}

	pub(crate) async fn read(&mut self) -> Vec<u8> {
		#[cfg(windows)]
		loop {
			use std::time::{SystemTime, UNIX_EPOCH};

			use tokio::{
				io::AsyncReadExt,
				time::{Duration, Instant, timeout_at},
			};
			if let Some((when, backoff)) = self.retry {
				tokio::time::sleep_until(when).await;
				self.bind(backoff);
				continue;
			}
			let Some(pipe) = self.pipe.as_mut() else {
				break;
			};
			if !self.connected {
				match pipe.accept_once().await {
					Ok(true) => self.connected = true,
					Ok(false) | Err(_) => {
						self.retire();
						self.bind(1);
						continue;
					},
				}
			}
			// One message-mode write per key. An acknowledgement also confirms
			// the peer hasn't stopped copying while this session was busy.
			// Timestamp, script marker, printable line and optional CR.
			let mut buf = [0; 8 + 1 + 4096 + 1];
			let read = if let Some((until, packet)) = &self.waiting {
				// Mio permits one overlapped write. Keep at most the current,
				// unacknowledged frame through select! cancellation while the
				// previous ACK drains. Never carry it into another claim.
				if matches!(timeout_at(*until, pipe.server.writable()).await, Ok(Ok(()))) {
					buf[..packet.len()].copy_from_slice(packet);
					Some(packet.len())
				} else {
					None
				}
			} else {
				pipe.server.read(&mut buf).await.ok()
			};
			if let Some(n) = read
				&& let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH)
				&& let Some(bytes) = decode(&buf[..n], now.as_millis() as u64)
				&& pipe.gui.alive()
			{
				match pipe.server.try_write(&[1]) {
					Ok(1) => {
						self.waiting = None;
						return bytes.to_vec();
					},
					Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
						self.waiting.get_or_insert_with(|| {
							(Instant::now() + Duration::from_millis(250), buf[..n].to_vec())
						});
						continue;
					},
					_ => (),
				}
			}
			// Don't reuse a server whose overlapped I/O may still hold data.
			self.retire();
			self.bind(1);
		}
		std::future::pending().await
	}
}

impl Drop for Receiver {
	fn drop(&mut self) {
		self.online(false);
	}
}

#[test]
fn sync_tagged_line_is_one_printable_submission() {
	let packet = |b: &[u8]| [&100u64.to_le_bytes()[..], &[0], b].concat();
	for ok in [b"one".as_slice(), b"one\r", "测试\r".as_bytes(), &[b'a'; 4096]] {
		assert_eq!(decode(&packet(ok), 200), Some(ok));
		assert!(decode(&packet(ok), 351).is_none());
	}
	for bad in
		[b"\r".as_slice(), b" \r", b"two\rlines", b"x\r\r", b"x\n", b"\0x", b"\x1c", &[b'a'; 4097]]
	{
		assert!(decode(&packet(bad), 101).is_none());
	}
}

#[test]
fn sync_only_accepts_fresh_single_keys_or_printable_text() {
	let packet = |b: &[u8]| [&100u64.to_le_bytes()[..], b].concat();
	for ok in [b"\r".as_slice(), b"\x03", b"\x1b[A", "测试".as_bytes()] {
		assert_eq!(decode(&packet(ok), 350), Some(ok));
		assert!(decode(&packet(ok), 351).is_none());
		assert!(decode(&packet(ok), 99).is_none());
	}
	for bad in [b"".as_slice(), b"\x1c", b"\x1d", b"a\nb", b"\xff", b"\x1b[5n", &[b'a'; 1025]] {
		assert!(decode(&packet(bad), 100).is_none());
	}
}
