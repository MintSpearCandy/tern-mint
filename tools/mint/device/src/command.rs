//! Local commands are parsed atomically. No terminal keys or device I/O here.
use std::{path::Path, time::Duration};

use crate::view::Clock;

pub const KEY: u8 = 0x1c;
pub const HELP: &str = "\
hex / text 切换显示 · time off|abs|rel 时间戳（UTC / 批次间隔）\r\nsend 00 FF 或 txt|cr|lf|crlf \
                        文本 · file 绝对路径 · go 确认发送\r\nsave 名称 send 00 FF（也可用 \
                        txt|cr|lf|crlf）· list · remove 名称\r\nrun 名称 [次数 间隔毫秒]（1–1000 \
                        次，50–60000 ms）· cancel 或 Ctrl+C 取消发送\r\nrecord 新文件绝对路径 · \
                        stop 停止录制 · status 状态 · help 帮助\r\nCtrl+\\ 返回终端 · Ctrl+] 断开 \
                        · 命令和快捷项仅限本次连接\r\n";

pub enum Command<'a> {
	Help,
	Status,
	Hex(bool),
	Time(Clock),
	Send(Vec<u8>),
	File(&'a Path),
	Save(&'a str, Vec<u8>),
	List,
	Remove(&'a str),
	Run(&'a str, u16, Duration),
	Go,
	Cancel,
	Record(&'a Path),
	Stop,
}

type Result<T> = std::result::Result<T, &'static str>;

fn split(s: &str) -> (&str, &str) {
	s.split_once(' ').unwrap_or((s, ""))
}

fn payload(s: &str) -> Result<Vec<u8>> {
	let (command, data) = split(s);
	if command == "send" {
		let mut bytes = Vec::new();
		for part in data.split_ascii_whitespace() {
			if !part.bytes().all(|b| b.is_ascii_hexdigit()) || part.len() % 2 != 0 {
				return Err("HEX 需每两位组成一个字节，整条未发送");
			}
			for i in (0..part.len()).step_by(2) {
				bytes.push(u8::from_str_radix(&part[i..i + 2], 16).unwrap());
			}
		}
		if bytes.is_empty() {
			return Err("请输入 HEX 字节");
		}
		return Ok(bytes);
	}
	let mut bytes = data.as_bytes().to_vec();
	bytes.extend_from_slice(match command {
		"txt" if !data.is_empty() => b"",
		"cr" => b"\r",
		"lf" => b"\n",
		"crlf" => b"\r\n",
		_ => return Err("请使用 send、txt、cr、lf 或 crlf"),
	});
	Ok(bytes)
}

pub fn parse(s: &str) -> Result<Command<'_>> {
	use Command::*;
	if s.len() > 4096 || s.chars().any(char::is_control) {
		return Err("命令过长或含控制字符，整条未执行");
	}
	Ok(match (s, split(s)) {
		("help" | "?", _) => Help,
		("status", _) => Status,
		("hex", _) => Hex(true),
		("text", _) => Hex(false),
		("time off", _) => Time(Clock::Off),
		("time abs", _) => Time(Clock::Absolute),
		("time rel", _) => Time(Clock::Relative),
		("go", _) => Go,
		("cancel", _) => Cancel,
		("stop", _) => Stop,
		("list", _) => List,
		(_, ("send" | "txt" | "cr" | "lf" | "crlf", _)) => Send(payload(s)?),
		(_, ("record", path)) if !path.is_empty() => Record(Path::new(path)),
		(_, ("file", path)) if !path.is_empty() => File(Path::new(path)),
		(_, ("remove", name)) if !name.is_empty() => Remove(name),
		(_, ("save", rest)) => {
			let (name, data) = split(rest);
			if name.is_empty() || name.len() > 64 || name.chars().any(char::is_whitespace) {
				return Err("名称不能为空、含空白或超过 64 字节");
			}
			Save(name, payload(data)?)
		},
		(_, ("run", args)) => {
			let mut parts = args.split_ascii_whitespace();
			let Some(name) = parts.next() else {
				return Err("请输入快捷项名称");
			};
			match (parts.next(), parts.next(), parts.next()) {
				(None, None, None) => Run(name, 1, Duration::ZERO),
				(Some(count), Some(delay), None) => {
					let Some(n @ 1..=1000) = count.parse().ok() else {
						return Err("次数范围为 1–1000");
					};
					let Some(ms @ 50..=60000) = delay.parse().ok() else {
						return Err("间隔范围为 50–60000 ms");
					};
					Run(name, n, Duration::from_millis(ms))
				},
				_ => return Err("用法：run 名称 [次数 间隔毫秒]"),
			}
		},
		_ => return Err("未知命令，输入 help 查看帮助"),
	})
}

#[derive(Default)]
pub struct Line {
	buf:      Vec<u8>,
	rejected: bool,
}

impl Line {
	pub fn push(&mut self, b: u8) -> &[u8] {
		if self.rejected {
			return &[];
		}
		match b {
			8 | 127 if !self.buf.is_empty() => {
				while self.buf.pop().is_some_and(|c| c & 0xc0 == 0x80) {}
				b"\x08 \x08"
			},
			8 | 127 => &[],
			_ if b < 32 || self.buf.len() >= 4096 => {
				self.rejected = true;
				b"!"
			},
			_ => {
				self.buf.push(b);
				&self.buf[self.buf.len() - 1..]
			},
		}
	}

	pub fn finish(self) -> Result<String> {
		if self.rejected {
			return Err("命令过长或含无效按键，整条未执行");
		}
		String::from_utf8(self.buf).map_err(|_| "命令含无效 UTF-8，整条未执行")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn atomic_hex_and_text() {
		for bad in
			["send ", "send 00 0", "send 0 0", "send 1x", "send FF卌", "txt a\n", "save a send 00 1"]
		{
			assert!(parse(bad).is_err(), "{bad}");
		}
		let hex = (0..=255).map(|n| format!("{n:02x}")).collect::<String>();
		assert_eq!(payload(&format!("send {hex}")).unwrap(), (0..=255).collect::<Vec<u8>>());
		assert_eq!(payload("crlf  数据 ").unwrap(), " 数据 \r\n".as_bytes());
		assert_eq!(payload("txt abc").unwrap(), b"abc");
		assert_eq!(payload("lf").unwrap(), b"\n");
	}

	#[test]
	fn bounded_repetitions_and_lines() {
		for bad in [
			"run a 0 50",
			"run a 1001 50",
			"run a 2 49",
			"run a 2 60001",
			"run a 2",
			"run a 2 50 extra",
		] {
			assert!(parse(bad).is_err());
		}
		assert!(
			matches!(parse("run a 1000 60000"), Ok(Command::Run("a", 1000, d)) if d == Duration::from_secs(60))
		);
		let mut line = Line::default();
		for _ in 0..4097 {
			line.push(b'A');
		}
		line.push(8);
		assert!(line.finish().is_err());
	}
}
