//! One local pipe per SSH launch. The random suffix selects the session,
//! not the authority to access it. Never hand off a live pipe name.
use std::{
	io,
	os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
	ptr,
	sync::Arc,
};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
	Foundation::{HANDLE, LocalFree, WAIT_TIMEOUT},
	Security::{
		Authorization::{
			ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
			SDDL_REVISION_1,
		},
		GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
		TokenElevation, TokenUser,
	},
	System::{
		Pipes::GetNamedPipeClientProcessId,
		Threading::{
			GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
			PROCESS_SYNCHRONIZE, WaitForSingleObject,
		},
	},
};

use crate::{Error, Result, require};

#[derive(Clone, PartialEq)]
struct Account {
	sid:      String,
	elevated: bool,
}

fn account(process: HANDLE) -> io::Result<Account> {
	let mut raw = ptr::null_mut();
	// SAFETY: the caller keeps the process handle live. The token is
	// returned only on success and then owned by one OwnedHandle.
	let token = unsafe {
		if OpenProcessToken(process, TOKEN_QUERY, &mut raw) == 0 {
			return Err(io::Error::last_os_error());
		}
		OwnedHandle::from_raw_handle(raw)
	};
	let mut elevated = TOKEN_ELEVATION::default();
	let mut len = 0;
	// Space for TOKEN_USER and the variable-size SID, pointer aligned.
	let mut user = [0usize; 128];
	let mut text = ptr::null_mut();
	// SAFETY: sizes are in bytes. On success the SID belongs to user and
	// the converted NUL-terminated string is LocalAlloc-owned.
	unsafe {
		if GetTokenInformation(
			token.as_raw_handle(),
			TokenElevation,
			ptr::from_mut(&mut elevated).cast(),
			size_of_val(&elevated) as u32,
			&mut len,
		) == 0
			|| GetTokenInformation(
				token.as_raw_handle(),
				TokenUser,
				user.as_mut_ptr().cast(),
				size_of_val(&user) as u32,
				&mut len,
			) == 0
			|| ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0
		{
			return Err(io::Error::last_os_error());
		}
		let mut n = 0;
		while *text.add(n) != 0 {
			n += 1;
		}
		let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
		LocalFree(text.cast());
		Ok(Account { sid, elevated: elevated.TokenIsElevated != 0 })
	}
}

fn endpoint(value: &str) -> Result<(&str, u32)> {
	const INVALID: &str = "Invalid files channel";
	let (name, pid) = value.split_once(':').ok_or(Error::Message(INVALID))?;
	require(
		name.len() == 32
			&& name
				.bytes()
				.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
			&& pid.bytes().all(|b| b.is_ascii_digit()),
		INVALID,
	)?;
	let pid = pid
		.parse::<u32>()
		.ok()
		.filter(|pid| *pid != 0)
		.ok_or(Error::Message(INVALID))?;
	Ok((name, pid))
}

pub(super) struct Pipe {
	pub(super) server: NamedPipeServer,
	pub(super) gui:    Arc<Gui>,
}

pub(super) struct Gui {
	process: OwnedHandle,
	pid:     u32,
}

impl Gui {
	pub(super) fn alive(&self) -> bool {
		// SAFETY: the pinned process handle has SYNCHRONIZE rights.
		unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
	}
}

pub(crate) struct Launch<'a> {
	name: &'a str,
	me:   Account,
	peer: OwnedHandle,
	pid:  u32,
}

impl<'a> Launch<'a> {
	pub(crate) fn prepare(value: &'a str) -> Result<Self> {
		let (name, pid) = endpoint(value)?;
		// SAFETY: no inherited handles. A successful call creates one
		// handle, which pins the process object even if the GUI exits.
		let peer = unsafe {
			let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
			if raw.is_null() {
				return Err(io::Error::last_os_error().into());
			}
			OwnedHandle::from_raw_handle(raw)
		};
		// SAFETY: this pseudo-handle is always valid in the current process.
		let me = account(unsafe { GetCurrentProcess() })?;
		require(account(peer.as_raw_handle())? == me, "Files channel account mismatch")?;
		Ok(Self { name, me, peer, pid })
	}

	pub(super) fn bind(self) -> Result<Pipe> {
		self.create("files")
	}

	// Duplicate the pinned object rather than reopening a potentially
	// recycled PID after interactive authentication.
	fn duplicate(&self, service: &str) -> Result<Pipe> {
		Self { peer: self.peer.try_clone()?, me: self.me.clone(), pid: self.pid, name: self.name }
			.create(service)
	}

	pub(super) fn forwarding(&self) -> Result<Pipe> {
		self.duplicate("forward")
	}

	pub(super) fn trust(&self) -> Result<Pipe> {
		self.duplicate("trust")
	}

	pub(crate) fn verify(&self) -> Result<()> {
		// SAFETY: the original process handle has SYNCHRONIZE rights
		// and remains owned throughout this check.
		let alive = unsafe { WaitForSingleObject(self.peer.as_raw_handle(), 0) == WAIT_TIMEOUT };
		require(alive && account(self.peer.as_raw_handle())? == self.me, "Desktop session changed")
	}

	pub(super) fn sync(self) -> Result<Pipe> {
		self.create("sync")
	}

	pub(super) fn create(self, service: &str) -> Result<Pipe> {
		self.verify()?;
		let Self { name, me, peer, pid } = self;
		let label = if me.elevated { "S:(ML;;NW;;;HI)" } else { "" };
		let sddl = format!("D:P(A;;GA;;;{}){label}\0", me.sid)
			.encode_utf16()
			.collect::<Vec<_>>();
		let mut descriptor = ptr::null_mut();
		let mut options = ServerOptions::new();
		options
			.first_pipe_instance(true)
			.max_instances(1)
			.reject_remote_clients(true)
			.in_buffer_size(65536)
			.out_buffer_size(65536);
		if service == "sync" {
			options
				.pipe_mode(tokio::net::windows::named_pipe::PipeMode::Message)
				.in_buffer_size(8192)
				.out_buffer_size(4096);
		}
		let path = format!(r"\\.\pipe\tern-mint-{service}-{name}");
		// SAFETY: the SDDL is NUL terminated. Its resulting descriptor
		// remains live until CreateNamedPipe has copied the security data.
		let server = unsafe {
			if ConvertStringSecurityDescriptorToSecurityDescriptorW(
				sddl.as_ptr(),
				SDDL_REVISION_1,
				&mut descriptor,
				ptr::null_mut(),
			) == 0
			{
				return Err(io::Error::last_os_error().into());
			}
			let mut attributes = SECURITY_ATTRIBUTES {
				nLength:              size_of::<SECURITY_ATTRIBUTES>() as u32,
				lpSecurityDescriptor: descriptor,
				bInheritHandle:       0,
			};
			let result = options
				.create_with_security_attributes_raw(path, ptr::from_mut(&mut attributes).cast());
			LocalFree(descriptor);
			result?
		};
		Ok(Pipe { server, gui: Arc::new(Gui { process: peer, pid }) })
	}
}

impl Pipe {
	pub(super) async fn accept_once(&self) -> io::Result<bool> {
		self.server.connect().await?;
		let mut client = 0;
		// SAFETY: the server's live handle and a writable DWORD.
		let ok = unsafe { GetNamedPipeClientProcessId(self.server.as_raw_handle(), &mut client) };
		Ok(ok != 0 && client == self.gui.pid && self.gui.alive())
	}

	pub(super) async fn accept(&self) -> io::Result<()> {
		while !self.accept_once().await? {
			self.server.disconnect()?;
		}
		Ok(())
	}
}

#[test]
fn pipe_name_cannot_select_another_namespace() {
	let id = "0123456789abcdef0123456789abcdef";
	assert_eq!(endpoint(&format!("{id}:14")).unwrap(), (id, 14));
	for value in [format!("{id}:0"), format!("{id}:1:2"), format!("{id}/x:2"), "../a:8".into()] {
		assert!(endpoint(&value).is_err());
	}
}
