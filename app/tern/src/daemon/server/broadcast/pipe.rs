//! One nonblocking handle per selected helper, never reopened by a group.
//! A helper may reconnect inside its original PID; the old handles cannot
//! cross that boundary. No retry or fallback to the PTY.
use std::{
	fs::{File, OpenOptions},
	io::{Read, Write},
	os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
	path::Path,
	ptr,
	time::{Instant, SystemTime, UNIX_EPOCH},
};

use windows_sys::Win32::{
	Storage::FileSystem::SECURITY_IDENTIFICATION,
	System::Pipes::{
		GetNamedPipeServerProcessId, PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState,
	},
};

use super::{Broadcast, Mods};

pub(in crate::daemon::server) fn helper(program: &str) -> bool {
	Path::new(program).file_name().is_some_and(|name| {
		name.eq_ignore_ascii_case("mint-device.exe") || name.eq_ignore_ascii_case("mint-ssh.exe")
	})
}

pub(in crate::daemon::server) struct Peer {
	file:        File,
	outstanding: usize,
	last:        Instant,
}

impl Peer {
	pub(in crate::daemon::server) fn open(id: &str, expected: u32) -> Option<Self> {
		Self::open_service("sync", id, expected)
	}

	fn open_service(service: &str, id: &str, expected: u32) -> Option<Self> {
		let file = OpenOptions::new()
			.read(true)
			.write(true)
			.security_qos_flags(SECURITY_IDENTIFICATION)
			.open(format!(r"\\.\pipe\tern-mint-{service}-{id}"))
			.ok()?;
		let mut pid = 0;
		let handle = file.as_raw_handle();
		// SAFETY: file owns the handle throughout, with writable pid and valid
		// mode.
		unsafe {
			if GetNamedPipeServerProcessId(handle, &mut pid) == 0
				|| pid != expected
				|| SetNamedPipeHandleState(handle, &PIPE_NOWAIT, ptr::null(), ptr::null()) == 0
			{
				return None;
			}
		}
		Some(Self { file, outstanding: 0, last: Instant::now() })
	}

	pub(super) fn grant(id: &str, expected: u32, reader: u32) -> Option<String> {
		let mut ticket = [0; 16];
		getrandom::fill(&mut ticket).ok()?;
		let issued = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.ok()?
			.as_millis() as u64;
		let packet = [&issued.to_le_bytes()[..], &reader.to_le_bytes(), &ticket].concat();
		let mut peer = (0..4).find_map(|n| Self::open_service(&format!("rx{n}"), id, expected))?;
		(peer.file.write(&packet).ok() == Some(packet.len()))
			.then(|| stencil_encoding::hex::encode(&ticket))
	}

	pub(in crate::daemon::server) fn live(&mut self) -> bool {
		let mut available = 0;
		// SAFETY: valid handle and counter, no buffer. No waiting for a response.
		if unsafe {
			PeekNamedPipe(
				self.file.as_raw_handle(),
				ptr::null_mut(),
				0,
				ptr::null_mut(),
				&mut available,
				ptr::null_mut(),
			)
		} == 0
		{
			return false;
		}
		let mut buf = [0; 16];
		let n = available as usize;
		if n > self.outstanding {
			return false;
		}
		if n > 0 {
			if self.file.read(&mut buf[..n]).ok() != Some(n) || buf[..n].iter().any(|b| *b != 1) {
				return false;
			}
			self.outstanding -= n;
			self.last = Instant::now();
		}
		self.outstanding < buf.len()
			&& (self.outstanding == 0 || self.last.elapsed().as_millis() <= 250)
	}

	pub(super) fn send(&mut self, action: &Broadcast) -> bool {
		let data: &[u8] = match action {
			Broadcast::Text(s) | Broadcast::Paste(s) if Broadcast::printable(s) => s.as_bytes(),
			Broadcast::Key(name, mods) if *mods == Mods::CTRL && name == "c" => b"\x03",
			Broadcast::Key(name, mods) if *mods == Mods::EMPTY => match name.as_str() {
				"Enter" => b"\r",
				"Backspace" => b"\x7f",
				"Delete" => b"\x1b[3~",
				"Tab" => b"\t",
				"Home" => b"\x1b[H",
				"End" => b"\x1b[F",
				"Up" => b"\x1b[A",
				"Down" => b"\x1b[B",
				"Right" => b"\x1b[C",
				"Left" => b"\x1b[D",
				"Escape" => b"\x1b",
				_ => return false,
			},
			_ => return false,
		};
		self.post(data)
	}

	/// A tagged, reviewed line. Unlike a key event, text and the optional
	/// carriage return must be accepted together. Never split or replay it.
	pub(in crate::daemon::server) fn submit(&mut self, line: &str) -> bool {
		if self.outstanding != 0 {
			return false;
		}
		self.post(&[&[0_u8][..], line.as_bytes()].concat())
	}

	pub(in crate::daemon::server) fn waiting(&self) -> bool {
		self.outstanding != 0
	}

	fn post(&mut self, data: &[u8]) -> bool {
		let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
			return false;
		};
		let packet = [&(now.as_millis() as u64).to_le_bytes()[..], data].concat();
		// Message-mode + NOWAIT: a full pipe rejects the entire message.
		if self.file.write(&packet).ok() != Some(packet.len()) {
			return false;
		}
		if self.outstanding == 0 {
			self.last = Instant::now();
		}
		self.outstanding += 1;
		true
	}
}
