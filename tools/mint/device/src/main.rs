mod channel;
mod command;
mod files;
mod options;
mod panel;
#[cfg(test)]
mod tests;
mod transfer;
mod view;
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

async fn open(endpoint: &Endpoint, _writable: bool) -> io::Result<Session> {
	match endpoint {
		Endpoint::Tcp(addr) => {
			let socket = timeout(Duration::from_secs(10), TcpStream::connect(addr))
				.await
				.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TCP 连接超时"))??;
			socket.set_nodelay(true)?;
			Ok(Session::Tcp(socket))
		},
		#[cfg(windows)]
		Endpoint::Serial(port) => windows::serial(port, _writable).map(Session::Serial),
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

enum Input {
	Local(io::Result<usize>),
	Copy(Vec<u8>),
}

async fn bridge(
	mut session: Session,
	input: &mut (impl AsyncRead + Unpin),
	keys: &Keys,
	target: &Endpoint,
	listener: &mut Option<channel::Pipe>,
) -> io::Result<Option<&'static str>> {
	use panel::Panel;
	let (view_tx, view_rx) = tokio::sync::mpsc::channel(32);
	let terminal = io::stdout().is_terminal();
	let mut view = tokio::spawn(view::display(view_rx));
	let mut panel = Panel::default();
	let mut raw = channel::raw_stream::Feed::default();
	raw.open();
	let (data, _) = tokio::sync::broadcast::channel(32);
	let (submit, mut jobs) = tokio::sync::mpsc::channel(1);
	let result = async {
		let label = target.to_string();
		let mut serving = listener.is_some();
		let service = channel::serve(listener, &label, &data, submit);
		tokio::pin!(service);
		let (mut reader, mut writer) = tokio::io::split(session.stream());
		let mut rx = [0; 16384];
		let mut typed = [0; 4096];
		let mut sync = channel::sync_input::Receiver::default();
		loop {
			sync.online(panel.can_copy());
			tokio::select! {
				_ = &mut service, if serving => serving = false,
				Some(job) = jobs.recv(), if serving => panel.submit(job),
				_ = async {panel.gui.as_ref().unwrap().closed().await}, if panel.gui.is_some() => panel.cancel()?,
				_ = view_tx.closed() => return Ok(Some("显示输出中断")),
				done = Panel::recorded(&mut panel.recording), if panel.recording.is_some() => done?,
				read = async {
					// Piped stdout is a byte stream. Slow it at the source rather
					// than dropping bytes; keep keyboard cancellation responsive.
					if !terminal && view_tx.capacity() == 0 {
						drop(view_tx.reserve().await.map_err(io::Error::other)?);
					}
					reader.read(&mut rx).await
				} => {
					let count = read?;
					if count == 0 {return Ok(Some("对端已关闭连接"));}
					raw.publish(1, &rx[..count]);
					let batch = panel.rx.capture(&rx[..count]);
					if data.receiver_count() > 0 {
						let _ = data.send(batch.clone());
					}
					if let Some(rec) = &mut panel.recording && !rec.push(&batch.bytes) {
						write!(io::stderr(), "\r\n录制过慢或失败，停止录制 · 已入队 {} 字节\r\n", rec.queued)?;
					}
					// Offset gaps report drops, including any trailing gap at close.
					let _ = view_tx.try_send(batch);
				},
				key = async {
					// Manual disconnects take priority over simultaneously ready
					// copies, without starving ordinary device reads or writes.
					tokio::select! {
						biased;
						n = input.read(&mut typed) => Input::Local(n),
						bytes = sync.read(), if panel.out.is_empty() => Input::Copy(bytes),
					}
				} => {
					let count = match key {
						Input::Local(n) => n?,
						Input::Copy(bytes) => {
							panel.copy(&bytes, keys)?;
							continue;
						}
					};
					if typed[..count].contains(&0x1d) || (keys.debug && typed[..count].contains(&command::KEY)) {
						sync.online(false);
					}
					let disconnect = panel.keys(&typed[..count], keys, target).await?;
					if disconnect || count == 0 {
						// Only flush earlier ordinary keys, never a cancelled transfer.
						let sent = panel.active.is_some() || matches!(
							timeout(Duration::from_millis(250), writer.write_all(&panel.out)).await, Ok(Ok(()))
						);
						if count == 0 {return Ok(None);}
						return Ok(Some(if sent {
							"已主动断开"
						} else {
							"已主动断开，部分输入可能未发送"
						}));
					}
					if panel.out.len() > 65536 {
						return Ok(Some("待发数据超过 64 KiB，已断开，请检查对端和流控设置"));
					}
				},
				chunk = async {panel.active.as_mut().unwrap().next().await},
					if panel.active.is_some() && panel.out.is_empty() => {
					match chunk {
						Ok(bytes) => panel.out = bytes,
						Err(e) => {
							let job = panel.active.take().unwrap();
							write!(io::stderr(), "\r\n文件读取失败 · {} · {e}\r\n",job.progress())?;
						}
					}
				},
				written = async {
					// A cancellation may arrive as the service is polled, after
					// select! has evaluated its guards for this iteration.
					if panel.gui.as_ref().is_some_and(|tx| tx.is_closed()) {
						return std::future::pending().await;
					}
					writer.write(&panel.out).await
				}, if !panel.out.is_empty() => {
					let n = written?;
					if n == 0 {return Ok(Some("无法向设备写入数据"));}
					panel.advance(n)?;
				},
			}
		}
	}
	.await;
	drop(session);
	channel::detach(listener);
	raw.close().await;
	drop(view_tx);
	panel.close().await?;
	match timeout(Duration::from_secs(3), &mut view).await {
		Ok(result) => {
			let rendered = result.map_err(io::Error::other)??;
			if rendered < panel.rx.offset {
				write!(io::stderr(), "\r\n显示过慢，跳过 {} 字节\r\n", panel.rx.offset - rendered)?;
			}
		},
		Err(_) => {
			view.abort();
			write!(io::stderr(), "\r\n显示收尾超时，输出已截断\r\n")?;
		},
	}
	result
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

// Keep the legacy 1 MiB / 4096 read bounds. The receiver never sees a
// writer, stdin, panel jobs or a reconnect prompt. Render binary traffic
// as hex + printable ASCII so escape sequences cannot drive the terminal.
async fn receive(
	reader: &mut (impl AsyncRead + Unpin + ?Sized),
	ms: u64,
	tx: &tokio::sync::mpsc::Sender<view::Batch>,
) -> io::Result<(&'static str, u64)> {
	const LIMIT: usize = 1 << 20;
	let mut rx = view::Receiver::default();
	rx.view.hex = true;
	rx.view.clock = view::Clock::Relative;
	let mut buf = [0; 4096];
	let end = tokio::time::sleep(Duration::from_millis(ms));
	tokio::pin!(end);
	for _ in 0..4096 {
		let room = buf.len().min(LIMIT - rx.offset as usize);
		if room == 0 {
			break;
		}
		let n = tokio::select! {
			biased;
			_ = &mut end => return Ok(("时间到", rx.offset)),
			n = reader.read(&mut buf[..room]) => n?,
		};
		if n == 0 {
			return Ok(("对端关闭", rx.offset));
		}
		tx.try_send(rx.capture(&buf[..n]))
			.map_err(|_| io::Error::other("接收显示中断"))?;
	}
	Ok(("已达接收上限", rx.offset))
}

async fn passive(target: Endpoint, ms: u64) -> io::Result<()> {
	#[cfg(windows)]
	let _restore = windows::terminal()?;
	write!(io::stderr(), "限时只收 · {target} · {ms} ms · 不发送数据\r\n")?;
	let mut session = open(&target, false).await?;
	// One slot per permitted read. A stalled output cannot prolong the
	// capture or hold the serial port open while the last rows are shown.
	let (tx, rx) = tokio::sync::mpsc::channel(4096);
	let display = tokio::spawn(view::display(rx));
	let result = receive(session.stream(), ms, &tx).await;
	drop(session);
	drop(tx);
	display.await.map_err(io::Error::other)??;
	let (reason, received) = result?;
	write!(io::stderr(), "\r\n{reason} · 已断开 · RX {received} B · TX 0 B\r\n")
}

async fn run() -> io::Result<()> {
	let mut args = std::env::args().skip(1).collect::<Vec<_>>();
	if let Some((target, ms)) = options::passive(&args)? {
		return passive(target, ms).await;
	}
	let mut listener = channel::prepare(&mut args)?;
	let manual = args.len() == 1;
	if manual && !options::ask(&mut args)? {
		return Ok(());
	}
	let (endpoint, mut keys) = options::parse(&args)?;
	keys.debug &= io::stdin().is_terminal();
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
		match open(&endpoint, true).await {
			Err(err) => write!(io::stderr(), "连接失败 · {err}\r\n")?,
			Ok(stream) => {
				let help = if keys.debug {
					" · Ctrl+\\ 本地调试"
				} else {
					""
				};
				write!(io::stderr(), "已连接 {endpoint} · Ctrl+] 断开{help}\r\n")?;
				match bridge(stream, &mut input, &keys, &endpoint, &mut listener).await {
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
