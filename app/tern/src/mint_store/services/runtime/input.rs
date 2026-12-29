//! Explicit, single-use stdin for one independently running local service.
//! Reading status never opens the pipe. No terminal or automation endpoint.
use std::{
	fs::OpenOptions,
	io::Write,
	os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
	ptr,
	time::{Duration, Instant},
};

use windows_sys::Win32::{
	Storage::FileSystem::SECURITY_IDENTIFICATION,
	System::{
		Pipes::{GetNamedPipeServerProcessId, PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState},
		Threading::GetCurrentProcess,
	},
};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputState {
	Ready,
	Busy,
	Partial,
	Eof,
	Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Input {
	pub run:     String,
	pub state:   InputState,
	pub written: u32,
	identity:    Instance,
	sequence:    u64,
}

impl Input {
	pub fn writable(&self) -> bool {
		matches!(self.state, InputState::Ready | InputState::Partial)
	}
}

fn parse(bytes: &[u8]) -> Option<(InputState, u64, u32)> {
	let mut fields = std::str::from_utf8(bytes).ok()?.split(' ');
	let state = match fields.next()? {
		"ready" => InputState::Ready,
		"busy" => InputState::Busy,
		"partial" => InputState::Partial,
		"eof" => InputState::Eof,
		"failed" => InputState::Failed,
		_ => return None,
	};
	let sequence = fields.next()?.parse::<u64>().ok()?;
	let written = fields.next()?.parse::<u32>().ok()?;
	(fields.next().is_none() && written <= 65536 && sequence < i64::MAX as u64)
		.then_some((state, sequence, written))
}

pub(super) fn observe(path: &Path, run: String, identity: Instance) -> Input {
	let (state, sequence, written) = read(&path.join("input-state"), 64)
		.ok()
		.flatten()
		.as_deref()
		.and_then(parse)
		.unwrap_or((InputState::Failed, 0, 0));
	Input { run, state, written, identity, sequence }
}

fn trusted(pid: u32, expected: &Path) -> Option<u64> {
	let _server = crate::mint_store::peer::verified(pid, expected)?;
	let [mut birth, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
	// SAFETY: the caller's pseudo-handle and four disjoint writable time
	// buffers.
	if unsafe { GetProcessTimes(GetCurrentProcess(), &mut birth, &mut exit, &mut kernel, &mut user) }
		== 0
	{
		return None;
	}
	let stamp = (u64::from(birth.dwHighDateTime) << 32) | u64::from(birth.dwLowDateTime);
	stamp.checked_add(504_911_232_000_000_000)
}

fn unknown() -> String {
	tr!("mint_services.input_unknown").into_owned()
}

fn receipt(reply: [u8; 5], length: Option<usize>) -> Result<InputState, String> {
	let [kind, a, b, c, d] = reply;
	let count = u32::from_le_bytes([a, b, c, d]) as usize;
	match (kind, length) {
		(0, None) if count == 0 => Ok(InputState::Eof),
		(0, Some(n)) if count == n => Ok(InputState::Ready),
		(1, _) if count == 0 => Err(stale()),
		(2, Some(n)) if count < n => Ok(InputState::Partial),
		(3, _) if count <= length.unwrap_or_default() => Ok(InputState::Failed),
		_ => Err(unknown()),
	}
}

/// None is a separately confirmed EOF. An empty edit never means EOF.
/// The server advances its sequence before accepting any bytes, including
/// attempts for which the receipt is lost. Never reconnect or retransmit.
pub(crate) fn submit(
	entry: &Entry,
	preview: &Input,
	data: Option<&[u8]>,
) -> Result<(InputState, u32), String> {
	if entry.spec.distro.is_some()
		|| !preview.writable()
		|| data.is_some_and(|b| !(1..=65536).contains(&b.len()))
	{
		return Err(stale());
	}
	let dir = root()?;
	let library_guard = lock(&dir)?;
	let path = current(&dir, &entry.spec.name);
	let gate = path.parent().ok_or_else(io)?.join("control.lock");
	local(&gate)?;
	let controller_guard = OpenOptions::new()
		.read(true)
		.write(true)
		.share_mode(0)
		.open(gate)
		.map_err(|_| tr!("mint_services.busy").into_owned())?;
	let now = snapshot(&dir, entry, false)?;
	if !library(&dir)?.contains(entry)
		|| now.input.as_ref() != Some(preview)
		|| now.active.as_ref() != Some(&entry.spec)
	{
		return Err(stale());
	}
	let mut pipe = OpenOptions::new()
		.read(true)
		.write(true)
		.security_qos_flags(SECURITY_IDENTIFICATION)
		.open(format!(r"\\.\pipe\tern-mint-stdin-{}", preview.run))
		.map_err(|_| tr!("mint_services.input_unavailable").into_owned())?;
	let handle = pipe.as_raw_handle();
	let mut pid = 0;
	// SAFETY: pipe owns a live local handle; pid is writable and mode is valid.
	let connected = unsafe {
		GetNamedPipeServerProcessId(handle, &mut pid) != 0
			&& SetNamedPipeHandleState(handle, &PIPE_NOWAIT, ptr::null(), ptr::null()) != 0
	};
	let id = &preview.identity;
	if !connected || pid != id.worker {
		return Err(stale());
	}
	let created = trusted(pid, &powershell()?)
		.ok_or_else(|| tr!("mint_services.input_untrusted").into_owned())?;
	if !alive(pid, id.worker_time)? || !alive(id.process_id, id.process_time)? {
		return Err(stale());
	}
	let mut packet = format!("TSI1{}", preview.run).into_bytes();
	for (pid, ticks) in
		[(pid, id.worker_time), (id.process_id, id.process_time), (std::process::id(), created)]
	{
		packet.extend(pid.to_le_bytes());
		packet.extend(ticks.to_le_bytes());
	}
	packet.extend(preview.sequence.to_le_bytes());
	packet.extend(data.map_or(-1i32, |b| b.len() as i32).to_le_bytes());
	packet.extend_from_slice(data.unwrap_or_default());
	let result = pipe.write(&packet);
	packet.fill(0);
	if result.ok() != Some(packet.len()) {
		return Err(unknown());
	}
	// Never hold up Stop while the child drains a full pipe.
	drop(controller_guard);
	drop(library_guard);
	let deadline = Instant::now() + Duration::from_secs(4);
	let mut reply = [0; 5];
	loop {
		let mut n = 0;
		// SAFETY: pipe stays open, with one output count and no data buffer.
		if unsafe {
			PeekNamedPipe(handle, ptr::null_mut(), 0, ptr::null_mut(), &mut n, ptr::null_mut())
		} == 0
			|| Instant::now() >= deadline
		{
			return Err(unknown());
		}
		if n >= 5 {
			if n != 5 || pipe.read(&mut reply).ok() != Some(5) {
				return Err(unknown());
			}
			let state = receipt(reply, data.map(<[u8]>::len))?;
			return Ok((state, u32::from_le_bytes(reply[1..].try_into().unwrap())));
		}
		std::thread::sleep(Duration::from_millis(10));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn service_input_checks_the_entire_running_process_path() {
		let exe = std::env::current_exe().unwrap();
		let mixed = dunce::simplified(&exe).to_str().unwrap().replace('\\', "/");
		let pid = std::process::id();
		let ticks = trusted(pid, Path::new(&mixed)).expect("same process and normalized image path");
		assert!(alive(pid, ticks).unwrap());
		let other = exe
			.with_file_name("unrelated")
			.join(exe.file_name().unwrap());
		assert!(trusted(pid, &other).is_none());
	}

	#[test]
	fn service_input_status_and_acknowledgement_are_exact() {
		assert_eq!(parse(b"partial 3 4096"), Some((InputState::Partial, 3, 4096)));
		for bad in [b"ready -1 1".as_slice(), b"partial 3 65537", b"ready 1 0 1", b"other 0 0"] {
			assert!(parse(bad).is_none());
		}
		assert_eq!(receipt([0; 5], None), Ok(InputState::Eof));
		assert_eq!(receipt([0, 1, 0, 0, 0], Some(1)), Ok(InputState::Ready));
		assert_eq!(receipt([2, 0, 16, 0, 0], Some(65536)), Ok(InputState::Partial));
		assert!(receipt([0; 5], Some(1)).is_err());
		assert!(receipt([2, 1, 0, 0, 0], Some(1)).is_err());
		assert!(receipt([0, 1, 0, 0, 0], None).is_err());
	}
}
