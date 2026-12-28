//! Bounded live window of original bytes. A view switch re-renders this
//! window; it never asks the terminal emulator for a reconstructed stream.
use std::fmt::Write;

use serde_json::Value;
use stencil_encoding::hex;

#[derive(Default, Clone)]
pub(super) struct Window {
	bytes:     Vec<u8>,
	pub end:   u64,
	pub gap:   bool,
	pub clock: String,
}

impl Window {
	pub const LIMIT: usize = 512;

	pub fn push(&mut self, event: &Value) -> Option<()> {
		let offset = event["offset"].as_u64()?;
		let data = event["hex"].as_str()?.as_bytes();
		if data.is_empty() || data.len() > 32768 {
			return None;
		}
		let bytes = hex::decode(data)?;
		if offset != self.end && !self.bytes.is_empty() {
			self.gap = true;
			self.bytes.clear();
		}
		self.end = offset.checked_add(bytes.len() as u64)?;
		self.bytes.extend(bytes);
		self
			.bytes
			.drain(..self.bytes.len().saturating_sub(Self::LIMIT));
		let ms = event["ms"].as_u64()? % 86_400_000;
		let elapsed = event["gap"].as_u64()?;
		self.clock = format!(
			"{:02}:{:02}:{:02}.{:03}Z  +{elapsed} ms",
			ms / 3600000,
			ms / 60000 % 60,
			ms / 1000 % 60,
			ms % 1000
		);
		Some(())
	}

	pub fn len(&self) -> usize {
		self.bytes.len()
	}

	pub fn render(&self, text: bool) -> String {
		if text {
			return String::from_utf8_lossy(&self.bytes)
				.chars()
				.map(|ch| match ch {
					'\n' | '\t' => ch,
					_ if ch.is_control() => '·',
					_ => ch,
				})
				.collect();
		}
		let mut offset = self.end - self.bytes.len() as u64;
		let mut out = String::new();
		for row in self.bytes.chunks(8) {
			if !out.is_empty() {
				out.push('\n');
			}
			write!(out, "{offset:08X}  ").unwrap();
			for b in row {
				write!(out, "{b:02X} ").unwrap();
			}
			out.push_str(&"   ".repeat(8 - row.len()));
			out.push(' ');
			for &b in row {
				out.push(if (32..127).contains(&b) {
					b as char
				} else {
					'.'
				});
			}
			offset += row.len() as u64;
		}
		out
	}
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Draft {
	pub kind:  usize,
	pub data:  String,
	pub count: u16,
	pub delay: u64,
}
pub(super) const FORMATS: [&str; 5] = ["hex", "txt", "cr", "lf", "crlf"];
impl Draft {
	pub fn bytes(&self) -> Option<Vec<u8>> {
		let Self { kind, data, count, delay } = self;
		if data.is_empty()
			|| data.len() > 4090
			|| data.chars().any(char::is_control)
			|| !(1..=1000).contains(count)
			|| !(50..=60000).contains(delay)
		{
			return None;
		}
		if *kind == 0 {
			let mut bytes = Vec::new();
			for part in data.split_ascii_whitespace() {
				bytes.extend(hex::decode(part.as_bytes())?);
			}
			return (!bytes.is_empty()).then_some(bytes);
		}
		let mut bytes = data.as_bytes().to_vec();
		bytes.extend_from_slice(match kind {
			1 => b"",
			2 => b"\r",
			3 => b"\n",
			4 => b"\r\n",
			_ => return None,
		});
		Some(bytes)
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	#[test]
	fn window_redecodes_split_text_and_exposes_a_gap() {
		let mut window = Window::default();
		let packet = |offset: u64, data: &str| json!({"offset":offset,"hex":data,"ms":0,"gap":1});
		window.push(&packet(4, "e4")).unwrap();
		window.push(&packet(5, "b8ad1b")).unwrap();
		assert_eq!(window.render(true), "中·");
		assert!(window.render(false).starts_with("00000004  E4 B8 AD 1B"));
		window.push(&packet(99, &"0a".repeat(1024))).unwrap();
		assert!(window.gap);
		assert_eq!(window.len(), 512);
		assert!(window.render(false).starts_with("00000263  0A"));
	}
	#[test]
	fn preview_counts_encoded_bytes_and_rejects_partial_groups() {
		let mut draft = Draft { kind: 0, data: "1 2".into(), count: 1, delay: 200 };
		assert!(draft.bytes().is_none());
		draft.data = "00 ff".into();
		assert_eq!(draft.bytes().unwrap(), [0, 255]);
		draft.kind = 4;
		draft.data = "中".into();
		assert_eq!(draft.bytes().unwrap(), "中\r\n".as_bytes());
	}
}
