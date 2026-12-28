//! Read-only output follows one explicit local PTY, never a moving focus.
//! Display plain text only. In particular do not send a terminal's queries
//! or binary control strings to the terminal running this command.
#[cfg(windows)]
mod raw;

use std::{
	io::{self, Write},
	process::ExitCode,
	time::Duration,
};

use super::{Args, Fail, wire::Observation};

pub(super) fn run(args: &Args, block: &str) -> Result<ExitCode, Fail> {
	if args.has("--raw") {
		args.allow(&["--raw"])?;
		let usage = || Fail::Usage(stencil_i18n::tr!("daemon.cli.raw_usage").into_owned());
		if !args.has("--json")
			|| args.value("--json").is_some()
			|| args.value("--raw").is_some()
			|| !args.command.is_empty()
			|| !block.parse::<u64>().is_ok_and(|n| n > 0)
		{
			return Err(usage());
		}
		#[cfg(windows)]
		return raw::run(args, block.parse().map_err(|_| usage())?);
		#[cfg(not(windows))]
		return Err(usage());
	}
	args.allow(&["--contains", "--replay"])?;
	let filter = args.value("--contains");
	let Some(pane) = block.parse::<u64>().ok().filter(|&id| {
		id != 0
			&& args.command.is_empty()
			&& args.value("--replay").is_none()
			&& args.values("--contains").count() <= 1
			&& filter
				.is_none_or(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
	}) else {
		return Err(Fail::Usage(stencil_i18n::tr!("daemon.cli.observe_usage").into_owned()));
	};
	let script = args.script()?;
	let mut output = Display {
		pane,
		filter,
		json: args.has("--json"),
		out: io::stdout().lock(),
		lines: Lines::default(),
	};
	let mut start = true;
	loop {
		let page = script.observe(pane, start, start && args.has("--replay"))?;
		output.page(&page, start)?;
		start = false;
		if page.ended {
			return Ok(ExitCode::SUCCESS);
		}
		if page.offset + page.data.len() as u64 == page.tail {
			std::thread::sleep(Duration::from_millis(125));
		}
	}
}

struct Display<'a, W> {
	pane:   u64,
	filter: Option<&'a str>,
	json:   bool,
	out:    W,
	lines:  Lines,
}

impl<W: Write> Display<'_, W> {
	fn event(
		&mut self,
		p: &Observation,
		kind: &str,
		start: u64,
		end: u64,
		text: &str,
	) -> io::Result<()> {
		if self.json {
			serde_json::to_writer(
				&mut self.out,
				&serde_json::json!({
					"pane":self.pane,"generation":p.generation,"event":kind,
					"from":start,"to":end,"live":p.live,"text":text
				}),
			)?;
			writeln!(self.out)
		} else if kind == "line" {
			writeln!(self.out, "{text}")
		} else {
			writeln!(
				self.out,
				"[PTY {}:{} {kind} {start}..{end} live={}]",
				self.pane, p.generation, p.live
			)
		}
	}

	fn page(&mut self, p: &Observation, start: bool) -> io::Result<()> {
		if start {
			self.lines.from = p.cursor;
			self.event(p, "start", p.cursor, p.tail, "")?;
		}
		if p.cursor < p.offset {
			// Never combine a partial command, escape or UTF-8 scalar with
			// unrelated text after an overrun.
			self.lines = Lines { from: p.offset, ..Default::default() };
			self.event(p, "gap", p.cursor, p.offset, "")?;
		}
		if p.cursor < p.live && p.offset >= p.live {
			self.event(p, "live", p.live, p.live, "")?;
		}
		for (i, &byte) in p.data.iter().enumerate() {
			if self.lines.push(byte) {
				self.line(p, p.offset + i as u64 + 1)?;
			}
		}
		let end = p.offset + p.data.len() as u64;
		if p.offset < p.live && end == p.live {
			self.event(p, "live", p.live, p.live, "")?;
		}
		if p.ended {
			self.line(p, end)?;
			self.event(p, "end", end, end, "")?;
		}
		self.out.flush()
	}

	fn line(&mut self, p: &Observation, end: u64) -> io::Result<()> {
		let from = std::mem::replace(&mut self.lines.from, end);
		if self.lines.long {
			self.event(p, "truncated", from, end, "")?;
		}
		if !self.lines.data.is_empty() {
			let text: String = String::from_utf8_lossy(&self.lines.data)
				.chars()
				.filter(|&c| {
					!c.is_control()
						&& !matches!(
					c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
						| '\u{2060}'..='\u{206f}' | '\u{feff}')
				})
				.collect();
			if !text.is_empty() && self.filter.is_none_or(|needle| text.contains(needle)) {
				self.event(p, "line", from, end, &text)?;
			}
		}
		self.lines.data.clear();
		self.lines.long = false;
		Ok(())
	}
}

const MAX_LINE: usize = 16 * 1024;

#[derive(Default)]
struct Lines {
	from:  u64,
	data:  Vec<u8>,
	state: State,
	long:  bool,
}

#[derive(Default, Clone, Copy)]
enum State {
	#[default]
	Text,
	Esc,
	Csi,
	String {
		osc: bool,
		esc: bool,
	},
}

impl Lines {
	fn push(&mut self, b: u8) -> bool {
		use State::{Csi, Esc, String, Text};
		self.state = match (self.state, b) {
			(_, 0x18 | 0x1a) => Text,
			(String { osc: true, .. }, 7) | (String { esc: true, .. }, b'\\') => Text,
			(String { osc, .. }, _) => String { osc, esc: b == 27 },
			(_, 27) => Esc,
			(Esc, b'[') => Csi,
			(Esc, b']' | b'P' | b'X' | b'^' | b'_') => String { osc: b == b']', esc: false },
			(Esc, 0x20..=0x2f) => Esc,
			(Esc, _) | (Csi, 0x40..=0x7e) => Text,
			(Csi, _) => Csi,
			(Text, b'\n' | b'\r') => return true,
			(Text, b'\t' | 0x20..=0x7e | 0x80..=0xff) => {
				if self.data.len() < MAX_LINE {
					self.data.push(if b == b'\t' { b' ' } else { b })
				} else {
					self.long = true
				}
				Text
			},
			(Text, _) => Text,
		};
		false
	}
}

#[cfg(test)]
mod tests {
	use bytes::Bytes;

	use super::*;

	fn display() -> Display<'static, Vec<u8>> {
		Display { pane: 5, filter: None, json: false, out: vec![], lines: Lines::default() }
	}
	fn page(cursor: u64, data: &[u8]) -> Observation {
		Observation {
			generation: 6,
			cursor,
			offset: cursor,
			live: 0,
			tail: cursor + data.len() as u64,
			data: Bytes::copy_from_slice(data),
			ended: false,
		}
	}
	#[test]
	fn observe_filters_split_utf8_and_drops_controls_and_binary_strings() {
		let mut d = display();
		d.filter = Some("警告");
		let raw = concat!(
			"ignore\r\n警\x1b[31m告\x1b[0m",
			"\x1b]52;c;hidden\x07",
			"\x1bPdata\n\x1b\\",
			"\x1b_Gmore\x1b\\",
			"\u{202e}\u{9b}!\r\n"
		);
		for (i, b) in raw.bytes().enumerate() {
			d.page(&page(i as u64, &[b]), false).unwrap();
		}
		assert_eq!(String::from_utf8(d.out).unwrap(), "警告!\n");
	}
	#[test]
	fn observe_resets_partial_lines_and_marks_history_and_final_position() {
		let mut d = display();
		d.json = true;
		let mut a = page(0, b"history\nbad\x1b]1;");
		a.live = a.tail;
		d.page(&a, true).unwrap();
		let mut b = page(99, b"line");
		b.cursor = a.tail;
		b.ended = true;
		b.live = a.live;
		d.page(&b, false).unwrap();
		let events: Vec<serde_json::Value> = String::from_utf8(d.out)
			.unwrap()
			.lines()
			.map(|l| serde_json::from_str(l).unwrap())
			.collect();
		assert_eq!(
			events
				.iter()
				.map(|e| e["event"].as_str().unwrap())
				.collect::<Vec<_>>(),
			["start", "line", "live", "gap", "line", "end"]
		);
		assert_eq!(events[3]["to"], 99);
		assert_eq!(events[4]["text"], "line");
		assert_eq!(events[5]["to"], 103);
	}
	#[test]
	fn observe_marks_overlong_lines_even_if_a_filter_cannot_match() {
		let mut d = display();
		d.filter = Some("next");
		d.page(&page(0, &vec![b'x'; MAX_LINE * 2]), false).unwrap();
		assert_eq!(d.lines.data.len(), MAX_LINE);
		d.page(&page((MAX_LINE * 2) as u64, b"\rnext\n"), false)
			.unwrap();
		let actual = String::from_utf8(d.out).unwrap();
		assert!(actual.contains("truncated") && actual.ends_with("\nnext\n"));
	}
	#[test]
	#[cfg(desktop)]
	fn observe_old_daemon_is_rejected_before_sending_anything() {
		#[cfg(windows)]
		{
			let (client, sent) =
				crate::daemon::client::recording(crate::daemon::wire::RAW_LEVEL - 1, None);
			assert_eq!(client.observe_raw(7).unwrap_err().kind(), io::ErrorKind::Unsupported);
			assert!(sent.lock().is_empty());
		}
		let (client, sent) =
			crate::daemon::client::recording(crate::daemon::wire::OBSERVE_LEVEL - 1, None);
		assert_eq!(client.observe(7, true, false, 0).unwrap_err().kind(), io::ErrorKind::Unsupported);
		assert!(sent.lock().is_empty());
	}

	#[test]
	fn observe_requires_one_explicit_numeric_target() {
		for args in [
			&["observe", "@focused"][..],
			&["observe", "5", "--contains="],
			&["observe", "5", "--", "run"],
			&["observe", "5", "--replay=false"],
			&["observe", "5", "--raw"],
			&["observe", "5", "--raw", "--json", "--replay"],
			&["observe", "5", "--raw", "--json", "--contains=test"],
			&["observe", "5", "--raw=true", "--json"],
		] {
			let a = Args::parse(args[2..].iter().map(|s| s.to_string())).unwrap();
			assert!(matches!(run(&a, args[1]), Err(Fail::Usage(_))));
		}
	}
}
