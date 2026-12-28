//! Plain receive lines only. No terminal emulator, keyboard or shell access.
use std::{
	collections::VecDeque,
	fs::{File, OpenOptions},
	io::{self, BufWriter, Write},
	path::{Path, PathBuf},
};

const LINE: usize = 4096;
const KEEP: usize = 512;
const DISPLAY: usize = 32 * 1024;
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Default)]
enum Escape {
	#[default]
	Text,
	Start,
	Csi,
	String,
	Terminator,
}

#[derive(Default)]
struct Lane {
	bytes:         Vec<u8>,
	escape:        Escape,
	cut:           bool,
	cr:            bool,
	before_record: bool,
	before_clear:  bool,
}

impl Lane {
	fn push(&mut self, b: u8) -> Option<(String, bool)> {
		use Escape::{Csi, Start, String as Control, Terminator, Text};
		if matches!(b, b'\n' | b'\r') {
			let skip = self.cr && b == b'\n';
			self.cr = b == b'\r';
			if skip {
				return None;
			}
			return Some(self.take());
		}
		self.cr = false;
		self.escape = match self.escape {
			Control | Terminator if b == 7 || (matches!(self.escape, Terminator) && b == b'\\') => {
				Text
			},
			Control | Terminator => {
				if b == 27 {
					Terminator
				} else {
					Control
				}
			},
			_ if b == 27 => Start,
			Start if b == b'[' => Csi,
			Start if matches!(b, b']' | b'P' | b'_' | b'^' | b'X') => Control,
			Start => Text,
			Csi if (0x40..=0x7e).contains(&b) => Text,
			Csi => Csi,
			Text => {
				if b == b'\t' || (b >= 32 && b != 127) {
					if self.bytes.len() < LINE {
						self.bytes.push(b);
					} else {
						self.cut = true;
					}
				}
				Text
			},
		};
		None
	}

	fn take(&mut self) -> (String, bool) {
		let mut s = String::from_utf8_lossy(&self.bytes).into_owned();
		s.retain(|c| c=='\t'||(!c.is_control() && !matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{061c}'|'\u{200e}'|'\u{200f}')));
		self.bytes.clear();
		if std::mem::take(&mut self.cut) {
			s.push('…');
		}
		(s, std::mem::take(&mut self.before_record))
	}
}

struct Recording {
	file: BufWriter<File>,
	left: usize,
}

impl Recording {
	fn create(dir: &Path, pane: u64, generation: u64) -> io::Result<(Self, PathBuf)> {
		let bad = || io::Error::from(io::ErrorKind::InvalidInput);
		crate::mint_store::local(dir).map_err(|_| bad())?;
		std::fs::create_dir_all(dir)?;
		let path = dir.join(format!("rx-{:032x}.log", crate::random().ok_or_else(bad)?));
		crate::mint_store::local(&path).map_err(|_| bad())?;
		let mut file = OpenOptions::new()
			.create_new(true)
			.write(true)
			.open(&path)?;
		writeln!(
			file,
			"# RX block {pane} generation {generation} | seconds since connection | UTF-8"
		)?;
		// Reserve space for the header and an explicit limit marker.
		Ok((Self { file: BufWriter::new(file), left: LIMIT - 256 }, path))
	}

	fn line(&mut self, text: &str) -> io::Result<()> {
		let Some(left) = self.left.checked_sub(text.len() + 1) else {
			writeln!(self.file, "# recording limit")?;
			return Err(io::Error::other("limit"));
		};
		self.left = left;
		writeln!(self.file, "{text}")
	}
}

#[derive(Default)]
pub(super) struct Snapshot {
	pub(super) generation: u64,
	pub(super) text:       String,
	pub(super) count:      usize,
	pub(super) total:      usize,
	pub(super) dropped:    u64,
	pub(super) gap:        u64,
	pub(super) cuts:       u64,
	pub(super) limited:    bool,
	pub(super) recording:  bool,
	pub(super) saved:      Option<PathBuf>,
	pub(super) failed:     bool,
	pub(super) ended:      bool,
	pub(super) lost:       bool,
}

struct Row {
	prefix: String,
	body:   String,
	marker: bool,
}
impl Row {
	fn matches(&self, q: &str) -> bool {
		self.marker || self.body.contains(q)
	}
}

#[derive(Default)]
pub(super) struct Timeline {
	pub(super) generation: u64,
	rows:                  VecDeque<Row>,
	lanes:                 [Lane; 2],
	gap:                   u64,
	cuts:                  u64,
	dropped:               u64,
	query:                 String,
	record:                Option<Recording>,
	path:                  Option<PathBuf>,
	failed:                bool,
}

impl Timeline {
	pub(super) fn query(&mut self, q: String) {
		self.query = q;
	}

	pub(super) fn start(&mut self, dir: &Path, pane: u64) {
		if self.record.is_some() || self.generation == 0 {
			return;
		}
		self.failed = false;
		match Recording::create(dir, pane, self.generation) {
			Ok((file, path)) => {
				// Do not leak a pre-consent partial line into the recording.
				for lane in &mut self.lanes {
					lane.before_record = !lane.bytes.is_empty();
				}
				self.record = Some(file);
				self.path = Some(path);
			},
			Err(_) => self.failed = true,
		}
	}

	pub(super) fn flush(&mut self) {
		if let Some(rec) = &mut self.record
			&& rec.file.flush().is_err()
		{
			self.failed = true;
			self.record = None;
		}
	}

	pub(super) fn stop(&mut self) {
		if let Some(mut record) = self.record.take() {
			self.failed |= record.file.flush().is_err();
		}
	}

	pub(super) fn clear(&mut self) {
		self.rows.clear();
		self.dropped = 0;
		self.gap = 0;
		self.cuts = 0;
		// Clearing the display must not destroy a partially recorded line.
		for lane in &mut self.lanes {
			lane.before_clear = !lane.bytes.is_empty();
		}
	}

	fn append(&mut self, us: u64, lane: usize, text: String, before: bool) {
		let tag = match lane {
			0 => "!",
			1 => "RX",
			_ => "EXT",
		};
		let row = Row {
			prefix: format!("+{}.{:03} {tag}  ", us / 1_000_000, us / 1000 % 1000),
			body:   text,
			marker: lane == 0,
		};
		if !before
			&& row.matches(&self.query)
			&& let Some(file) = &mut self.record
			&& file.line(&format!("{}{}", row.prefix, row.body)).is_err()
		{
			self.failed = true;
			self.stop();
		}
		if lane > 0 && std::mem::take(&mut self.lanes[lane - 1].before_clear) {
			return;
		}
		if self.rows.len() == KEEP {
			self.rows.pop_front();
			self.dropped += 1;
		}
		self.rows.push_back(row);
	}

	pub(super) fn gap(&mut self, us: u64, from: u64, to: u64) {
		self.gap += to - from;
		self.lanes = Default::default();
		self.append(us, 0, format!("GAP [{from}, {to}) / {} B", to - from), false);
	}

	pub(super) fn feed(&mut self, us: u64, lane: usize, bytes: &[u8]) {
		for &b in bytes {
			let over = self.lanes[lane - 1].cut;
			let line = self.lanes[lane - 1].push(b);
			if !over && self.lanes[lane - 1].cut {
				self.cuts += 1;
			}
			if let Some((text, before)) = line {
				self.append(us, lane, text, before);
			}
		}
	}

	pub(super) fn finish(&mut self, us: u64, lost: bool) {
		for i in 0..2 {
			if !self.lanes[i].bytes.is_empty() {
				let (text, before) = self.lanes[i].take();
				self.append(us, i + 1, text, before);
			}
		}
		if lost {
			self.append(us, 0, "STREAM INTERRUPTED".into(), false);
		}
		self.stop();
	}

	pub(super) fn snapshot(&self) -> Snapshot {
		let mut data = Snapshot {
			generation: self.generation,
			total: self.rows.len(),
			gap: self.gap,
			cuts: self.cuts,
			dropped: self.dropped,
			recording: self.record.is_some(),
			saved: self.path.clone(),
			failed: self.failed,
			..Default::default()
		};
		let mut kept = Vec::new();
		let mut len = 0;
		for row in self.rows.iter().rev().filter(|r| r.matches(&self.query)) {
			data.count += 1;
			len += row.prefix.len() + row.body.len() + 1;
			if len <= DISPLAY {
				kept.push(row);
			} else {
				data.limited = true;
			}
		}
		for row in kept.into_iter().rev() {
			data.text.push_str(&row.prefix);
			data.text.push_str(&row.body);
			data.text.push('\n');
		}
		data
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn boundaries_and_invisible_controls() {
		let mut t = Timeline::default();
		t.feed(12, 1, b"\x1b[31m\xe4\xb8");
		t.feed(13, 2, b"err\r");
		t.feed(14, 1, b"\xad\x1b[0m\x1b]52;secret\x07!\r\n");
		let s = t.snapshot();
		assert_eq!(s.total, 2);
		assert!(s.text.contains("EXT  err") && s.text.contains("RX  中!"));
		assert!(!s.text.contains("secret") && !s.text.contains('\x1b'));
		t.query("中".into());
		assert_eq!(t.snapshot().count, 1);
		t.clear();
		assert_eq!(t.snapshot().total, 0);
	}

	#[test]
	fn gap_cuts_lines_and_survives_filter() {
		let mut t = Timeline::default();
		t.feed(1, 1, b"pre");
		t.gap(2, 3, 21);
		t.feed(2, 1, b"fix\n");
		t.query("prefix".into());
		let s = t.snapshot();
		assert!(s.text.contains("GAP") && !s.text.contains("prefix"));
		assert_eq!(s.gap, 18);
		for _ in 0..KEEP + 3 {
			t.feed(3, 1, b"no\n");
		}
		t.feed(4, 1, &vec![b'x'; LINE * 2]);
		assert_eq!(t.lanes[0].bytes.len(), LINE);
		assert_eq!(t.snapshot().dropped, 5);
		assert_eq!(t.snapshot().cuts, 1);
	}

	#[test]
	fn recording_limit_stops_without_overwriting() {
		let d = tempfile::tempdir().unwrap();
		let mut t = Timeline { generation: 33, ..Default::default() };
		t.start(d.path(), 7);
		t.record.as_mut().unwrap().left = 0;
		t.feed(1, 1, b"never fits\n");
		let old = t.snapshot();
		assert!(old.failed && !old.recording);
		t.start(d.path(), 7);
		assert_ne!(old.saved, t.snapshot().saved);
		assert!(
			std::fs::read_to_string(old.saved.unwrap())
				.unwrap()
				.contains("recording limit")
		);
	}

	#[test]
	fn new_recording_only_includes_future_matches() {
		let d = tempfile::tempdir().unwrap();
		let mut t = Timeline { generation: 42, ..Default::default() };
		t.query("ok".into());
		t.feed(1, 1, b"ok before\nok partial");
		t.start(d.path(), 5);
		t.feed(2, 1, b" line\nunrelated\nok one\n");
		t.feed(2, 1, b"ok split");
		t.clear();
		t.feed(2, 1, b" line\n");
		assert_eq!(t.snapshot().total, 0);
		t.gap(3, 45, 89);
		t.stop();
		t.feed(4, 1, b"ok after\n");
		let log = std::fs::read_to_string(t.snapshot().saved.unwrap()).unwrap();
		assert!(log.contains("ok one") && log.contains("GAP") && log.contains("ok split line"));
		for excluded in ["before", "partial", "unrelated", "after"] {
			assert!(!log.contains(excluded));
		}
	}
}
