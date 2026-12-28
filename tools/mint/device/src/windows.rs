use std::{
	fs::OpenOptions,
	io::{self, IsTerminal, Write},
	os::windows::{
		fs::OpenOptionsExt,
		io::{AsRawHandle, IntoRawHandle},
	},
};

use tokio::{
	io::{AsyncRead, AsyncWriteExt},
	net::windows::named_pipe::NamedPipeClient,
};
use windows_sys::Win32::{
	Devices::Communication::*,
	Foundation::{HANDLE, WAIT_OBJECT_0},
	Storage::FileSystem::FILE_FLAG_OVERLAPPED,
	System::{
		Console::*,
		IO::CancelIoEx,
		Threading::{INFINITE, WaitForSingleObject},
	},
};

use crate::options::{Flow, Port};

struct Mode(HANDLE, u32);

impl Mode {
	fn get(which: STD_HANDLE) -> io::Result<Self> {
		let mut flags = 0;
		// SAFETY: GetStdHandle is borrowed for the process lifetime. The
		// writable flags slot remains live throughout GetConsoleMode.
		unsafe {
			let handle = GetStdHandle(which);
			if GetConsoleMode(handle, &mut flags) == 0 {
				return Err(io::Error::last_os_error());
			}
			Ok(Self(handle, flags))
		}
	}

	fn set(&self, flags: u32) -> io::Result<()> {
		// SAFETY: self holds the standard console handle checked by get().
		if unsafe { SetConsoleMode(self.0, flags) } == 0 {
			return Err(io::Error::last_os_error());
		}
		Ok(())
	}
}

impl Drop for Mode {
	fn drop(&mut self) {
		let _ = self.set(self.1);
	}
}

pub fn terminal() -> io::Result<impl Drop> {
	let mut restore = Vec::new();
	if io::stdin().is_terminal() {
		let input = Mode::get(STD_INPUT_HANDLE)?;
		crossterm::terminal::enable_raw_mode()?;
		let raw = input.1 & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT);
		input.set(raw | ENABLE_VIRTUAL_TERMINAL_INPUT)?;
		restore.push(input);
	}
	if io::stdout().is_terminal() {
		let output = Mode::get(STD_OUTPUT_HANDLE)?;
		output.set(output.1 | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING)?;
		restore.push(output);
	}
	Ok(restore)
}

fn read_console(units: &mut [u16; 4096]) -> io::Result<usize> {
	let mut read = 0;
	// SAFETY: the console owns the standard handle. The OS receives the
	// writable slice length in UTF-16 units and an initialized count slot.
	let ok = unsafe {
		let handle = GetStdHandle(STD_INPUT_HANDLE);
		if WaitForSingleObject(handle, INFINITE) != WAIT_OBJECT_0 {
			return Err(io::Error::last_os_error());
		}
		ReadConsoleW(
			handle,
			units.as_mut_ptr().cast(),
			units.len() as u32,
			&mut read,
			std::ptr::null(),
		)
	};
	if ok == 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(read as usize)
}

pub fn input() -> Box<dyn AsyncRead + Unpin> {
	if !io::stdin().is_terminal() {
		return Box::new(tokio::io::stdin());
	}
	// Wait for input before ReadConsoleW. Calling ReadConsoleW eagerly can
	// defer a keystroke until the next one under ConPTY. Keep this reader
	// for the entire terminal lifetime, including the reconnect prompt.
	let (mut tx, rx) = tokio::io::duplex(8192);
	tokio::spawn(async move {
		tokio::task::block_in_place(|| {
			let rt = tokio::runtime::Handle::current();
			let mut units = [0; 4096];
			let mut text = String::new();
			let mut high = None;
			loop {
				let count = match read_console(&mut units) {
					Ok(0) => break,
					Ok(n) => n,
					Err(err) => {
						let _ = write!(io::stderr(), "终端读取失败 · {err}\r\n");
						break;
					},
				};
				text.clear();
				let mut chunk = &units[..count];
				let previous = high.take();
				if (0xd800..=0xdbff).contains(&chunk[count - 1]) {
					high = Some(chunk[count - 1]);
					chunk = &chunk[..count - 1];
				}
				text.extend(
					char::decode_utf16(previous.into_iter().chain(chunk.iter().copied()))
						.map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
				);
				if rt.block_on(tx.write_all(text.as_bytes())).is_err() {
					break;
				}
			}
		});
	});
	Box::new(rx)
}

// DCB bitfields are exposed as one u32 by windows-sys. Preserve DTR and
// static RTS levels. Only hardware flow control requests RTS handshaking.
fn configure(dcb: &mut DCB, port: &Port) {
	const BINARY: u32 = 1;
	const PARITY: u32 = 1 << 1;
	const CTS: u32 = 1 << 2;
	const DTR: u32 = 3 << 4;
	const OUT_X: u32 = 1 << 8;
	const IN_X: u32 = 1 << 9;
	const RTS: u32 = 3 << 12;
	const HANDSHAKE: u32 = 2 << 12;
	let [bits, parity, stop] = port.frame;
	dcb.BaudRate = port.baud;
	dcb.ByteSize = bits - b'0';
	dcb.Parity = match parity {
		b'E' => EVENPARITY,
		b'O' => ODDPARITY,
		b'M' => MARKPARITY,
		b'S' => SPACEPARITY,
		_ => NOPARITY,
	};
	dcb.StopBits = if stop == b'2' {
		TWOSTOPBITS
	} else {
		ONESTOPBIT
	};
	let static_rts = if dcb._bitfield & RTS < HANDSHAKE {
		dcb._bitfield & RTS
	} else {
		0
	};
	dcb._bitfield = BINARY
		| (dcb._bitfield & DTR)
		| if parity == b'N' { 0 } else { PARITY }
		| match port.flow {
			Flow::Hardware => CTS | HANDSHAKE,
			Flow::Software => static_rts | OUT_X | IN_X,
			Flow::None => static_rts,
		};
	dcb.XonChar = 0x11;
	dcb.XoffChar = 0x13;
}

pub struct Serial(pub NamedPipeClient);

impl Drop for Serial {
	fn drop(&mut self) {
		// mio normally leaves pending writes running on drop. A flow-controlled
		// device can block them indefinitely and keep the COM handle in use.
		// SAFETY: we own this handle, and null cancels all of its operations.
		unsafe {
			CancelIoEx(self.0.as_raw_handle(), std::ptr::null());
		}
	}
}

pub fn serial(port: &Port, writable: bool) -> io::Result<Serial> {
	// Open exactly once. A close/reopen between configuration and async I/O
	// can reset attached boards and briefly releases exclusive ownership.
	let file = OpenOptions::new()
		.read(true)
		.write(writable)
		.share_mode(0)
		.custom_flags(FILE_FLAG_OVERLAPPED)
		.open(format!(r"\\.\{}", port.name))?;
	let handle = file.as_raw_handle();
	let mut dcb = DCB { DCBlength: size_of::<DCB>() as u32, ..Default::default() };
	// SAFETY: file owns the COM handle and dcb has the required size.
	if unsafe { GetCommState(handle, &mut dcb) } == 0 {
		return Err(io::Error::last_os_error());
	}
	configure(&mut dcb, port);
	// Wait for the first byte indefinitely, then complete on a 1 ms gap.
	let timeouts = COMMTIMEOUTS { ReadIntervalTimeout: 1, ..Default::default() };
	// SAFETY: both structs are initialized and file owns handle for both calls.
	if unsafe { SetCommState(handle, &dcb) == 0 || SetCommTimeouts(handle, &timeouts) == 0 } {
		return Err(io::Error::last_os_error());
	}
	// SAFETY: transfer sole ownership of the OVERLAPPED handle to Tokio's
	// IOCP adapter. As in tokio-serial, use only ReadFile/WriteFile operations.
	unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }.map(Serial)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn serial_frames_apply_without_pulsing_static_lines() {
		let mut port =
			Port { name: "COM3".into(), baud: 115200, frame: *b"7M2", flow: Flow::None };
		let mut dcb = DCB { _bitfield: 0x1010, ..Default::default() };
		configure(&mut dcb, &port);
		assert_eq!(
			(dcb.BaudRate, dcb.ByteSize, dcb.Parity, dcb.StopBits),
			(115200, 7, MARKPARITY, TWOSTOPBITS)
		);
		assert_eq!(dcb._bitfield, 0x1013);
		port.frame = *b"8S1";
		port.flow = Flow::Software;
		configure(&mut dcb, &port);
		assert_eq!(
			(dcb.Parity, dcb.XonChar, dcb.XoffChar, dcb._bitfield),
			(SPACEPARITY, 17, 19, 0x1313)
		);
		port.frame = *b"8N1";
		port.flow = Flow::Hardware;
		configure(&mut dcb, &port);
		assert_eq!((dcb.Parity, dcb.StopBits, dcb._bitfield), (NOPARITY, ONESTOPBIT, 0x2015));
	}
}
