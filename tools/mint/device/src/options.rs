use std::{
	fmt,
	io::{self, Write},
	net::{IpAddr, SocketAddr},
};

pub const USAGE: &str = "mint-device tcp IP PORT | serial COMn BAUD [--frame 8N1] [--flow \
                         rtscts|xonxoff]\n通用选项 [--enter cr|lf|crlf] [--backspace bs|del] \
                         [--echo] [--no-debug]\n限时只收 [--frame 8N1] --receive-ms 10..60000";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Flow {
	None,
	Hardware,
	Software,
}

#[derive(Debug)]
pub struct Port {
	pub name:  String,
	pub baud:  u32,
	pub frame: [u8; 3],
	pub flow:  Flow,
}

#[derive(Debug)]
pub enum Endpoint {
	Tcp(SocketAddr),
	Serial(Port),
}

impl fmt::Display for Endpoint {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Tcp(addr) => write!(f, "TCP {addr}"),
			Self::Serial(p) => write!(
				f,
				"{} · {} baud · {}{}",
				p.name,
				p.baud,
				String::from_utf8_lossy(&p.frame),
				match p.flow {
					Flow::None => "",
					Flow::Hardware => " · RTS/CTS",
					Flow::Software => " · XON/XOFF",
				}
			),
		}
	}
}

#[derive(Debug)]
pub struct Keys {
	pub enter:     &'static [u8],
	pub backspace: u8,
	pub echo:      bool,
	pub debug:     bool,
}

fn invalid(msg: &'static str) -> io::Error {
	io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// A separate grammar, checked before opening any debug channel. Nothing
/// that configures transmission or flow control belongs in a capture.
pub fn passive(args: &[String]) -> io::Result<Option<(Endpoint, u64)>> {
	if !args.iter().any(|s| s == "--receive-ms") {
		return Ok(None);
	}
	let [base @ .., flag, duration] = args else {
		return Err(invalid(USAGE));
	};
	if flag != "--receive-ms" || !(base.len() == 3 || (base.len() == 5 && base[3] == "--frame")) {
		return Err(invalid(USAGE));
	}
	let ms = duration
		.parse::<u64>()
		.ok()
		.filter(|ms| (10..=60000).contains(ms) && duration.bytes().all(|b| b.is_ascii_digit()))
		.ok_or_else(|| invalid(USAGE))?;
	let (endpoint, _) = parse(base)?;
	Ok(Some((endpoint, ms)))
}

pub fn parse(args: &[String]) -> io::Result<(Endpoint, Keys)> {
	let [mode, host, number, rest @ ..] = args else {
		return Err(invalid(USAGE));
	};
	let mut rest = rest;
	let mut enter = None;
	let mut backspace = None;
	let mut echo = false;
	let mut debug = true;
	let mut frame = None;
	let mut flow = None;
	while let [flag, tail @ ..] = rest {
		if flag == "--no-debug" && debug {
			debug = false;
			rest = tail;
			continue;
		}
		if flag == "--echo" && !echo {
			echo = true;
			rest = tail;
			continue;
		}
		let [value, tail @ ..] = tail else {
			return Err(invalid(USAGE));
		};
		rest = tail;
		let slot = match flag.as_str() {
			"--enter" => &mut enter,
			"--backspace" => &mut backspace,
			"--frame" if mode == "serial" => &mut frame,
			"--flow" if mode == "serial" => &mut flow,
			_ => return Err(invalid(USAGE)),
		};
		if slot.replace(value.as_str()).is_some() {
			return Err(invalid(USAGE));
		}
	}
	let endpoint = match mode.as_str() {
		"tcp" => {
			let ip = host
				.parse::<IpAddr>()
				.map_err(|_| invalid("请输入 IPv4 或 IPv6 地址"))?;
			let port = number
				.parse::<u16>()
				.ok()
				.filter(|&n| n != 0)
				.ok_or_else(|| invalid("端口范围为 1–65535"))?;
			Endpoint::Tcp(SocketAddr::new(ip, port))
		},
		"serial" => {
			let name = host.to_ascii_uppercase();
			if !name.strip_prefix("COM").is_some_and(|n| {
				(1..=4).contains(&n.len())
					&& !n.starts_with('0')
					&& n.bytes().all(|b| b.is_ascii_digit())
			}) {
				return Err(invalid("请输入 COM1–COM9999"));
			}
			let baud = number
				.parse::<u32>()
				.ok()
				.filter(|n| (50..=4_000_000).contains(n))
				.ok_or_else(|| invalid("波特率范围为 50–4000000"))?;
			let frame = frame.unwrap_or("8N1").to_ascii_uppercase();
			let [
				bits @ b'5'..=b'8',
				parity @ (b'N' | b'E' | b'O' | b'M' | b'S'),
				stop @ (b'1' | b'2'),
			] = frame.as_bytes()
			else {
				return Err(invalid("串口格式应为 5–8 位、N/E/O/M/S 校验和 1–2 个停止位"));
			};
			let flow = match flow {
				None => Flow::None,
				Some("rtscts") => Flow::Hardware,
				Some("xonxoff") => Flow::Software,
				_ => return Err(invalid(USAGE)),
			};
			Endpoint::Serial(Port { name, baud, frame: [*bits, *parity, *stop], flow })
		},
		_ => return Err(invalid(USAGE)),
	};
	let enter: &[u8] = match enter {
		None | Some("cr") => b"\r",
		Some("lf") => b"\n",
		Some("crlf") => b"\r\n",
		_ => return Err(invalid(USAGE)),
	};
	let backspace = match backspace {
		None if mode == "serial" => 8,
		Some("bs") => 8,
		None | Some("del") => 127,
		_ => return Err(invalid(USAGE)),
	};
	Ok((endpoint, Keys { enter, backspace, echo, debug }))
}

pub fn ask(args: &mut Vec<String>) -> io::Result<bool> {
	let prompts = match args[0].as_str() {
		"tcp" => ["TCP 地址（IPv4 / IPv6，留空退出）：", "TCP 端口（留空退出）："],
		"serial" => ["串口（COM1–COM9999，留空退出）：", "波特率（留空退出）："],
		_ => return Err(invalid(USAGE)),
	};
	for message in prompts {
		write!(io::stderr(), "{message}")?;
		io::stderr().flush()?;
		let mut line = String::new();
		io::stdin().read_line(&mut line)?;
		if line.trim().is_empty() {
			return Ok(false);
		}
		args.push(line.trim().to_owned());
	}
	Ok(true)
}
