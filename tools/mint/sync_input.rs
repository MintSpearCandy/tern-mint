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
}

#[cfg(any(windows, test))]
fn decode(packet: &[u8], now: u64) -> Option<&[u8]> {
	let (stamp, bytes) = packet.split_at_checked(8)?;
	let when = u64::from_le_bytes(stamp.try_into().ok()?);
	if now.checked_sub(when)? > 250 || !(1..=1024).contains(&bytes.len()) {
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
		self.connected = false;
		if let Some(pipe) = self.pipe.take() {
			let _ = pipe.server.disconnect();
		}
		if enabled {
			self.pipe = std::env::var("TERN_MINT_SYNC")
				.ok()
				.and_then(|endpoint| super::pipe::Launch::prepare(&endpoint).ok()?.sync().ok());
		}
	}

	#[cfg(not(windows))]
	pub(crate) fn online(&mut self, _: bool) {}

	pub(crate) async fn read(&mut self) -> Vec<u8> {
		#[cfg(windows)]
		while let Some(pipe) = self.pipe.as_mut() {
			use std::time::{SystemTime, UNIX_EPOCH};

			use tokio::io::AsyncReadExt;
			if !self.connected {
				match pipe.accept_once().await {
					Ok(true) => self.connected = true,
					Ok(false) => {
						self.online(false);
						self.online(true);
						continue;
					},
					Err(_) => {
						self.online(false);
						break;
					},
				}
			}
			// One message-mode write per key. An acknowledgement also confirms
			// the peer hasn't stopped copying while this session was busy.
			let mut buf = [0; 1032];
			if let Ok(n) = pipe.server.read(&mut buf).await
				&& let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH)
				&& let Some(bytes) = decode(&buf[..n], now.as_millis() as u64)
				&& pipe.gui.alive()
				&& matches!(pipe.server.try_write(&[1]), Ok(1))
			{
				return bytes.to_vec();
			}
			// Don't reuse a server whose overlapped I/O may still hold data.
			self.online(false);
			self.online(true);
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
