mod options;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use std::{
	io::{self, IsTerminal, Write},
	process::ExitCode,
	time::Duration,
};

use options::{Endpoint, Keys};
use tokio::{
	io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
	net::TcpStream,
	time::timeout,
};

trait Wire: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Wire for T {}

enum Session {
	Tcp(TcpStream),
	#[cfg(windows)]
	Serial(windows::Serial),
}

impl Session {
	fn stream(&mut self) -> &mut dyn Wire {
		match self {
			Self::Tcp(socket) => socket,
			#[cfg(windows)]
			Self::Serial(port) => &mut port.0,
		}
	}
}

async fn open(endpoint: &Endpoint) -> io::Result<Session> {
	match endpoint {
		Endpoint::Tcp(addr) => {
			let socket = timeout(Duration::from_secs(10), TcpStream::connect(addr))
				.await
				.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TCP 连接超时"))??;
			socket.set_nodelay(true)?;
			Ok(Session::Tcp(socket))
		},
		#[cfg(windows)]
		Endpoint::Serial(port) => windows::serial(port).map(Session::Serial),
		#[cfg(not(windows))]
		Endpoint::Serial(_) => Err(io::Error::new(io::ErrorKind::Unsupported, "串口需要 Windows")),
	}
}

// WriteConsoleW (via Rust stdout) needs complete UTF-8. Keep only a partial
// trailing code point between reads. A redirected stdout remains byte-exact.
#[derive(Default)]
struct Display(Vec<u8>);

impl Display {
	fn push(&mut self, bytes: &[u8], output: &mut impl Write) -> io::Result<()> {
		self.0.extend_from_slice(bytes);
		let mut remaining = self.0.as_slice();
		while let Err(err) = str::from_utf8(remaining) {
			output.write_all(&remaining[..err.valid_up_to()])?;
			remaining = &remaining[err.valid_up_to()..];
			let Some(n) = err.error_len() else {
				self.0.drain(..self.0.len() - remaining.len());
				return Ok(());
			};
			output.write_all("�".as_bytes())?;
			remaining = &remaining[n..];
		}
		output.write_all(remaining)?;
		self.0.clear();
		Ok(())
	}

	fn show(&mut self, bytes: &[u8]) -> io::Result<()> {
		let mut out = io::stdout().lock();
		if out.is_terminal() {
			self.push(bytes, &mut out)?;
		} else {
			out.write_all(bytes)?;
		}
		out.flush()
	}
}

fn translate(
	keys: &Keys,
	bytes: &[u8],
	after_cr: &mut bool,
	send: &mut Vec<u8>,
	echo: &mut Vec<u8>,
) -> bool {
	for &b in bytes {
		if b == 0x1d {
			return true;
		}
		let crlf = b == b'\n' && *after_cr;
		*after_cr = b == b'\r';
		if crlf {
			continue;
		}
		let (wire, local): (&[u8], &[u8]) = match b {
			b'\r' | b'\n' => (keys.enter, b"\r\n"),
			8 | 127 => (std::slice::from_ref(&keys.backspace), b"\x08 \x08"),
			_ => (std::slice::from_ref(&b), std::slice::from_ref(&b)),
		};
		send.extend_from_slice(wire);
		if keys.echo {
			echo.extend_from_slice(local);
		}
	}
	false
}

async fn bridge(
	mut session: Session,
	input: &mut (impl AsyncRead + Unpin),
	keys: &Keys,
) -> io::Result<Option<&'static str>> {
	let (mut reader, mut writer) = tokio::io::split(session.stream());
	let mut rx = [0; 16384];
	let mut typed = [0; 4096];
	let mut send = Vec::new();
	let mut echo = Vec::new();
	let mut remote = Display::default();
	let mut local = Display::default();
	let mut after_cr = false;
	loop {
		tokio::select! {
			read = reader.read(&mut rx) => {
				let count = read?;
				if count == 0 {return Ok(Some("对端已关闭连接"));}
				remote.show(&rx[..count])?;
			},
			read = input.read(&mut typed) => {
				let count = read?;
				echo.clear();
				let disconnect = translate(keys, &typed[..count], &mut after_cr, &mut send, &mut echo);
				if !echo.is_empty() {local.show(&echo)?;}
				if disconnect || count == 0 {
					// Give earlier keys in the same read a bounded chance to leave.
					// Bytes after Ctrl+] never reach this or a subsequent session.
					let sent = timeout(Duration::from_millis(250), writer.write_all(&send)).await;
					if count == 0 {return Ok(None);}
					return Ok(Some(if matches!(sent, Ok(Ok(()))) {
						"已主动断开"
					} else {
						"已主动断开，部分输入可能未发送"
					}));
				}
				// Keep accepting Ctrl+] even when the device stops reading.
				if send.len() > 65536 {
					return Ok(Some("待发数据超过 64 KiB，已断开，请检查对端和流控设置"));
				}
			},
			written = writer.write(&send), if !send.is_empty() => {
				let n = written?;
				if n == 0 {return Ok(Some("无法向设备写入数据"));}
				send.drain(..n);
			},
		}
	}
}

async fn confirm(input: &mut (impl AsyncRead + Unpin), message: &str) -> io::Result<bool> {
	write!(io::stderr(), "{message}\r\n")?;
	let mut response = [0; 4096];
	loop {
		let n = input.read(&mut response).await?;
		match &response[..n] {
			b"\r" | b"\n" | b"\r\n" => return Ok(true),
			b"" | b"\x1b" => return Ok(false),
			_ => {},
		}
	}
}

async fn run() -> io::Result<()> {
	let mut args = std::env::args().skip(1).collect::<Vec<_>>();
	let manual = args.len() == 1;
	if manual && !options::ask(&mut args)? {
		return Ok(());
	}
	let (endpoint, keys) = options::parse(&args)?;
	#[cfg(windows)]
	let _restore = windows::terminal()?;
	#[cfg(windows)]
	let mut input = windows::input();
	#[cfg(not(windows))]
	let mut input = tokio::io::stdin();
	if manual && !confirm(&mut input, &format!("{endpoint} · 按 Enter 连接，Esc 退出")).await?
	{
		return Ok(());
	}
	loop {
		write!(io::stderr(), "\r\n──── 正在连接 {endpoint} ────\r\n")?;
		match open(&endpoint).await {
			Err(err) => write!(io::stderr(), "连接失败 · {err}\r\n")?,
			Ok(stream) => {
				write!(io::stderr(), "已连接 {endpoint} · Ctrl+] 断开\r\n")?;
				match bridge(stream, &mut input, &keys).await {
					Ok(None) => return Ok(()),
					Ok(Some(reason)) => write!(io::stderr(), "\r\n{reason}\r\n")?,
					Err(err) => write!(io::stderr(), "\r\n连接中断 · {err}\r\n")?,
				}
			},
		}
		if !confirm(&mut input, "按 Enter 重新连接，Esc 退出").await? {
			return Ok(());
		}
	}
}

fn main() -> ExitCode {
	let rt = tokio::runtime::Builder::new_multi_thread()
		.worker_threads(1)
		.enable_all()
		.build()
		.expect("Tokio runtime");
	let result = rt.block_on(run());
	rt.shutdown_background();
	if let Err(err) = result {
		let _ = writeln!(io::stderr(), "{err}");
		return ExitCode::FAILURE;
	}
	ExitCode::SUCCESS
}
