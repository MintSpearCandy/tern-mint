//! The receiver stamps a batch once, before UTF-8 decoding or display.
//! Offsets count all received bytes, including any dropped by this view.
use std::{
	fmt::Write as _,
	io::{self, IsTerminal, Write},
	sync::Arc,
	time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tokio::{io::AsyncWriteExt, sync::mpsc};

#[derive(Clone, Copy, Default)]
pub enum Clock {
	#[default]
	Off,
	Absolute,
	Relative,
}

#[derive(Clone, Copy, Default)]
pub struct View {
	pub hex:   bool,
	pub clock: Clock,
}

#[derive(Clone)]
pub struct Batch {
	pub bytes:  Arc<[u8]>,
	pub offset: u64,
	pub at:     SystemTime,
	pub gap:    Duration,
	pub view:   View,
}

#[derive(Default)]
pub struct Receiver {
	pub view:   View,
	pub offset: u64,
	last:       Option<Instant>,
}

impl Receiver {
	pub fn capture(&mut self, bytes: &[u8]) -> Batch {
		let now = Instant::now();
		let batch = Batch {
			at:     SystemTime::now(),
			gap:    self
				.last
				.replace(now)
				.map_or(Duration::ZERO, |old| now.duration_since(old)),
			offset: self.offset,
			bytes:  Arc::from(bytes),
			view:   self.view,
		};
		self.offset += bytes.len() as u64;
		batch
	}
}

impl Batch {
	fn prefix(&self, out: &mut String) {
		match self.view.clock {
			Clock::Off => (),
			Clock::Relative => write!(out, "[+{} ms] RX ", self.gap.as_millis()).unwrap(),
			Clock::Absolute => {
				let time = self.at.duration_since(UNIX_EPOCH).unwrap_or_default();
				let s = time.as_secs() % 86400;
				write!(
					out,
					"[{:02}:{:02}:{:02}.{:03}Z] RX ",
					s / 3600,
					s / 60 % 60,
					s % 60,
					time.subsec_millis()
				)
				.unwrap();
			},
		}
	}

	fn render(&self, decoder: &mut super::Display, terminal: bool) -> io::Result<Vec<u8>> {
		let mut out = String::new();
		self.prefix(&mut out);
		if !self.view.hex {
			let mut buf = out.into_bytes();
			if terminal {
				decoder.push(&self.bytes, &mut buf)?;
			} else {
				buf.extend_from_slice(&self.bytes);
			}
			return Ok(buf);
		}
		decoder.0.clear();
		if !out.is_empty() {
			out.push_str("\r\n");
		}
		for (row, bytes) in self.bytes.chunks(16).enumerate() {
			write!(out, "{:08X}  ", self.offset + (row * 16) as u64).unwrap();
			for byte in bytes {
				write!(out, "{byte:02X} ").unwrap();
			}
			for _ in bytes.len()..16 {
				out.push_str("   ");
			}
			out.push('|');
			for b in bytes {
				out.push(if (32..127).contains(b) {
					*b as char
				} else {
					'.'
				});
			}
			out.push_str("|\r\n");
		}
		Ok(out.into_bytes())
	}
}

pub async fn display(mut queue: mpsc::Receiver<Batch>) -> io::Result<u64> {
	let mut decoder = super::Display::default();
	let mut stdout = tokio::io::stdout();
	let terminal = io::stdout().is_terminal();
	let mut next = 0;
	while let Some(batch) = queue.recv().await {
		if batch.offset > next {
			decoder.0.clear();
			write!(io::stderr(), "\r\n显示过慢，跳过 {} 字节\r\n", batch.offset - next)?;
		}
		next = batch.offset + batch.bytes.len() as u64;
		stdout
			.write_all(&batch.render(&mut decoder, terminal)?)
			.await?;
		stdout.flush().await?;
	}
	Ok(next)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn hex_rows_follow_raw_offsets_not_characters() {
		let mut receiver = Receiver::default();
		let mut decoder = super::super::Display::default();
		let split = receiver.capture(&[0xe4]);
		assert!(split.render(&mut decoder, true).unwrap().is_empty());
		receiver.view.hex = true;
		receiver.view.clock = Clock::Absolute;
		let mut batch = receiver.capture(b"\0\xff\r\n\x1bAAabcdefghij");
		batch.at = UNIX_EPOCH + Duration::from_millis(3_723_004);
		let rendered = String::from_utf8(batch.render(&mut decoder, true).unwrap()).unwrap();
		assert!(rendered.starts_with("[01:02:03.004Z] RX \r\n00000001  00 FF 0D 0A 1B 41 41 "));
		assert!(rendered.contains("|.....AAabcdefghi|\r\n00000011  6A"));
		receiver.view.hex = false;
		receiver.view.clock = Clock::Relative;
		let mut batch = receiver.capture(b"ok");
		batch.gap = Duration::from_millis(321);
		assert_eq!(batch.render(&mut decoder, true).unwrap(), b"[+321 ms] RX ok");
	}
}
