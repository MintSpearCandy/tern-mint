//! The existing job worker remains the only process-tree owner. This reader
//! never opens a handle with terminate access or starts a shell to read logs.
pub(crate) mod input;

use std::{
	ffi::OsString,
	io::{Read, Seek, SeekFrom},
	os::windows::{ffi::OsStringExt, process::CommandExt},
	process::{Command, Stdio},
};

use windows_sys::Win32::{
	Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, FILETIME},
	NetworkManagement::IpHelper::{
		GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
		TCP_TABLE_OWNER_PID_LISTENER,
	},
	Networking::WinSock::{AF_INET, AF_INET6},
	System::{
		SystemInformation::GetSystemDirectoryW,
		Threading::{
			CREATE_NO_WINDOW, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
		},
	},
};

use super::{super::open_local, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
	Start,
	StartManual,
	Stop,
	Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
	Stopped,
	Running,
	Exited(i32),
	Failed,
	Interrupted,
	Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
	pub state:      State,
	pub pid:        Option<u32>,
	pub port:       String,
	pub stdout:     String,
	pub stderr:     String,
	pub active:     Option<Spec>,
	pub incomplete: bool,
	pub input:      Option<input::Input>,
	hash:           String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
struct Instance {
	worker:       u32,
	worker_time:  u64,
	process_id:   u32,
	process_time: u64,
	#[serde(default)]
	manual:       bool,
}

impl Instance {
	fn matches(&self, run: &Path) -> Result<bool, String> {
		let Some(started) = read(&run.join("started.json"), 4096)? else {
			return Ok(false);
		};
		Ok(self.worker != 0
			&& self.process_id != 0
			&& self.worker != self.process_id
			&& self.worker_time != 0
			&& self.process_time != 0
			&& serde_json::from_slice::<Self>(json(&started)).as_ref().ok() == Some(self))
	}
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Record {
	#[serde(flatten)]
	identity:  Instance,
	run:       String,
	source:    PathBuf,
	program:   PathBuf,
	cwd:       PathBuf,
	log:       String,
	name:      String,
	port:      Option<u16>,
	arguments: Vec<String>,
}

pub(super) fn record(dir: &Path, name: &str, data: &[u8]) -> Result<Record, String> {
	let r: Record = serde_json::from_slice(json(data)).map_err(|_| invalid())?;
	if !r.name.eq_ignore_ascii_case(name)
		|| r.run.len() != 32
		|| !r
			.run
			.bytes()
			.all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
		|| !ident(&r.log)
	{
		return Err(invalid());
	}
	if r.source != definition(dir, name) {
		return Err(conflict());
	}
	Ok(r)
}

fn alive(pid: u32, ticks: u64) -> Result<bool, String> {
	// SAFETY: no inherited handles, only read-only process metadata.
	let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
	if handle.is_null() {
		return match std::io::Error::last_os_error().raw_os_error() {
			Some(code) if code == ERROR_INVALID_PARAMETER as i32 => Ok(false),
			_ => Err(stale()),
		};
	}
	let [mut created, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
	// SAFETY: live handle, four separate writable destinations, closed once.
	let ok = unsafe {
		let ok = GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user);
		CloseHandle(handle);
		ok
	};
	if ok == 0 {
		return Err(stale());
	}
	let stamp = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
	Ok(exit.dwLowDateTime == 0
		&& exit.dwHighDateTime == 0
		&& stamp.checked_add(504_911_232_000_000_000) == Some(ticks))
}

pub(super) fn inactive(dir: &Path, r: &Record) -> Result<bool, String> {
	let path = current(dir, &r.name);
	let run = path.parent().ok_or_else(io)?.join(&r.run);
	Ok(r.identity.matches(&run)?
		&& !alive(r.identity.worker, r.identity.worker_time)?
		&& !alive(r.identity.process_id, r.identity.process_time)?)
}

fn listeners(port: u16, pid: Option<u32>) -> Option<bool> {
	let mut busy = None;
	for (family, row, offset) in [
		(
			AF_INET,
			size_of::<MIB_TCPROW_OWNER_PID>(),
			std::mem::offset_of!(MIB_TCPROW_OWNER_PID, dwLocalPort),
		),
		(
			AF_INET6,
			size_of::<MIB_TCP6ROW_OWNER_PID>(),
			std::mem::offset_of!(MIB_TCP6ROW_OWNER_PID, dwLocalPort),
		),
	] {
		let mut len = 0;
		// SAFETY: null query returns the buffer length without writing a table.
		unsafe {
			GetExtendedTcpTable(
				std::ptr::null_mut(),
				&mut len,
				0,
				family.into(),
				TCP_TABLE_OWNER_PID_LISTENER,
				0,
			)
		};
		if !(4..=4 * 1024 * 1024).contains(&len) {
			continue;
		}
		let mut table = vec![0u32; len.div_ceil(4) as usize];
		// SAFETY: allocated at least len bytes, DWORD aligned. Both Windows
		// row types contain DWORDs and byte arrays, with owner PID last.
		if unsafe {
			GetExtendedTcpTable(
				table.as_mut_ptr().cast(),
				&mut len,
				0,
				family.into(),
				TCP_TABLE_OWNER_PID_LISTENER,
				0,
			)
		} != 0
		{
			continue;
		}
		for fields in table[1..].chunks_exact(row / 4).take(table[0] as usize) {
			if u16::from_be(fields[offset / 4] as u16) == port {
				if fields.last().copied() == pid {
					return Some(true);
				}
				busy = Some(false);
			}
		}
	}
	busy
}

fn tail(path: &Path, bytes: usize) -> Result<String, String> {
	let mut data = vec![0u8; bytes];
	let mut start = bytes;
	// Concatenate bytes, not decoded strings. A UTF-8 scalar can straddle
	// rotation. Legacy logs may have a multi-gigabyte final line.
	for part in [path.to_owned(), path.with_extension("log.1")] {
		if start == 0 {
			break;
		}
		let Some(mut file) = open_local(&part)? else {
			continue;
		};
		let end = file.metadata().map_err(|_| io())?.len();
		let n = end.min(start as u64) as usize;
		file
			.seek(SeekFrom::Start(end - n as u64))
			.map_err(|_| io())?;
		file
			.read_exact(&mut data[start - n..start])
			.map_err(|_| io())?;
		start -= n;
	}
	// Plain text only. Keep CR-only progress readable and fold CRLF to LF.
	let mut text = String::new();
	let mut cr = false;
	for c in String::from_utf8_lossy(&data[start..]).chars() {
		match c {
			'\r' => text.push('\n'),
			'\n' if cr => {},
			'\n' | '\t' => text.push(c),
			'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {},
			_ if !c.is_control() => text.push(c),
			_ => {},
		}
		cr = c == '\r';
	}
	Ok(text)
}

fn state(run: &Path, r: &Record) -> Result<State, String> {
	if !r.identity.matches(run)? {
		return Ok(State::Stale);
	}
	let worker = alive(r.identity.worker, r.identity.worker_time)?;
	let child = alive(r.identity.process_id, r.identity.process_time)?;
	let failed = read(&run.join("failure"), FILE_LIMIT)?.is_some();
	let exit = read(&run.join("exit"), 64)?;
	let stopped = read(&run.join("stop"), 64)?.is_some();
	// A marker alone cannot make a living instance safe to replace.
	if worker || child {
		return Ok(if worker && child && !failed && exit.is_none() && !stopped {
			State::Running
		} else {
			State::Stale
		});
	}
	if failed {
		return Ok(State::Failed);
	}
	if let Some(code) = exit {
		return Ok(State::Exited(
			std::str::from_utf8(&code)
				.ok()
				.and_then(|v| v.trim().parse().ok())
				.ok_or_else(invalid)?,
		));
	}
	Ok(if stopped {
		State::Stopped
	} else {
		State::Interrupted
	})
}

pub(super) fn snapshot(dir: &Path, entry: &Entry, output: bool) -> Result<Snapshot, String> {
	let path = current(dir, &entry.spec.name);
	let mut snap = Snapshot {
		state:      State::Stopped,
		pid:        None,
		hash:       "absent".into(),
		port:       String::new(),
		stdout:     String::new(),
		stderr:     String::new(),
		active:     None,
		incomplete: false,
		input:      None,
	};
	if let Some(data) = read(&path, FILE_LIMIT)? {
		// Never associate an independent worker or its logs with a Linux
		// terminal.
		if entry.spec.distro.is_some() {
			return Err(conflict());
		}
		let r = record(dir, &entry.spec.name, &data)?;
		let run = path.parent().ok_or_else(io)?.join(&r.run);
		snap.hash = digest(&data);
		snap.pid = Some(r.identity.process_id);
		snap.state = state(&run, &r)?;
		snap.incomplete = read(&run.join("incomplete"), 64)?.is_some();
		if output {
			snap.stdout = tail(&run.join(format!("service-{}.out.log", r.log)), 16 * 1024)?;
			snap.stderr = tail(&run.join(format!("service-{}.err.log", r.log)), 8 * 1024)?;
		}
		if snap.state == State::Running {
			if r.identity.manual {
				snap.input = Some(input::observe(&run, r.run, r.identity));
			}
			let active = Spec {
				distro:  None,
				name:    r.name,
				cwd:     r.cwd,
				program: r.program,
				args:    r.arguments,
				log:     r.log,
				port:    r.port,
			};
			active.check()?;
			snap.active = Some(active);
		}
	}
	if let Some(port) = snap.active.as_ref().unwrap_or(&entry.spec).port {
		let state = match listeners(port, snap.pid.filter(|_| snap.state == State::Running)) {
			Some(true) => tr!("mint_services.listening"),
			Some(false) => tr!("mint_services.occupied"),
			None => tr!("mint_services.not_seen"),
		};
		snap.port = format!("TCP {port} · {state}");
	}
	Ok(snap)
}

pub(crate) fn inspect(entry: &Entry) -> Result<Snapshot, String> {
	snapshot(&root()?, entry, true)
}

fn system_dir() -> Result<PathBuf, String> {
	let mut buf = [0u16; 512];
	// SAFETY: buffer capacity matches the passed UTF-16 element count.
	let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
	if n == 0 || n >= buf.len() {
		return Err(io());
	}
	Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}

fn powershell() -> Result<PathBuf, String> {
	Ok(system_dir()?.join("WindowsPowerShell/v1.0/powershell.exe"))
}

pub(super) fn wsl_plan(
	spec: &Spec,
	system: &Path,
) -> Result<crate::mint_store::projects::Launch, String> {
	let mut task = spec.wsl_task()?;
	task.program = system
		.join("wsl.exe")
		.to_str()
		.ok_or_else(invalid)?
		.to_owned();
	crate::mint_store::projects::Launch::prepare(system, &task)
		.map_err(|_| tr!("mint_services.wsl_missing").into_owned())
}

fn controller() -> Result<PathBuf, String> {
	let exe = env::current_exe().map_err(|_| io())?;
	let target = dunce::simplified(&exe)
		.parent()
		.and_then(Path::parent)
		.filter(|d| d.ends_with("target"))
		.ok_or_else(io)?;
	let script = target
		.parent()
		.ok_or_else(io)?
		.join("tools/mint/Manage-MintService.ps1");
	local(&script)?;
	if !script.is_file() {
		return Err(tr!("mint_services.controller").into_owned());
	}
	Ok(script)
}

/// Read-only handoff. Use the same service lock and identity checks as a
/// background start, but never create a run record, worker or log directory.
pub(crate) fn session_plan(
	entry: &Entry,
	preview: &Snapshot,
) -> Result<crate::mint_store::projects::Launch, String> {
	session_plan_at(&root()?, entry, preview)
}

pub(super) fn session_plan_at(
	dir: &Path,
	entry: &Entry,
	preview: &Snapshot,
) -> Result<crate::mint_store::projects::Launch, String> {
	use crate::mint_store::projects::{Launch, Task};
	let _guard = lock(dir)?;
	if !library(dir)?.contains(entry) {
		return Err(stale());
	}
	let now = snapshot(dir, entry, false)?;
	if preview.hash != now.hash
		|| preview.state != now.state
		|| matches!(now.state, State::Running | State::Stale)
	{
		return Err(stale());
	}
	if entry.spec.distro.is_some() {
		return wsl_plan(&entry.spec, &system_dir()?);
	}
	let spec = entry.spec.clone().resolve(None)?;
	if spec.port.is_some_and(|p| listeners(p, None).is_some()) {
		return Err(tr!("mint_services.occupied").into_owned());
	}
	let task = Task {
		name:    spec.name,
		program: spec.program.to_str().ok_or_else(invalid)?.to_owned(),
		args:    spec.args,
	};
	if task.wsl() {
		return Err(tr!("mint_services.local_only").into_owned());
	}
	Launch::prepare(&spec.cwd, &task)
}

pub(crate) fn control(entry: &Entry, preview: &Snapshot, action: Action) -> Result<(), String> {
	if entry.spec.distro.is_some() {
		return Err(invalid());
	}
	let dir = root()?;
	let _guard = lock(&dir)?;
	if !library(&dir)?.contains(entry) {
		return Err(stale());
	}
	let now = snapshot(&dir, entry, false)?;
	if now.hash != preview.hash
		|| now.state != preview.state
		|| now.state == State::Stale
		|| (matches!(action, Action::Start | Action::StartManual)) == (now.state == State::Running)
	{
		return Err(stale());
	}
	let profile = dir
		.parent()
		.and_then(Path::file_name)
		.and_then(|s| s.to_str())
		.and_then(|s| s.split_once('-'))
		.ok_or_else(io)?
		.1;
	let mut cmd = Command::new(powershell()?);
	let script = controller()?;
	cmd.current_dir(script.parent().ok_or_else(io)?)
		.creation_flags(CREATE_NO_WINDOW)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.args(["-NoProfile", "-NonInteractive", "-File"])
		.arg(script)
		.args(["-Profile", profile, "-ExpectedRecordSha256", &now.hash]);
	if action == Action::Stop {
		cmd.args(["-Action", "Stop", "-Name", &entry.spec.name]);
	} else {
		if action == Action::StartManual {
			let exe = env::current_exe().map_err(|_| io())?;
			cmd.arg("-ManualInputClient").arg(dunce::simplified(&exe));
		}
		let spec = entry.spec.clone().resolve(None)?;
		if spec != entry.spec {
			return Err(stale());
		}
		if let Some(port) = spec.port
			&& (matches!(action, Action::Start | Action::StartManual)
				|| now.active.as_ref().is_none_or(|s| s.port != Some(port)))
			&& listeners(port, None).is_some()
		{
			return Err(tr!("mint_services.occupied").into_owned());
		}
		let path = definition(&dir, &spec.name);
		local(&path)?;
		fs::create_dir_all(path.parent().ok_or_else(io)?).map_err(|_| io())?;
		let data = serde_json::to_vec(&spec).map_err(|_| io())?;
		write(&path, &data)?;
		cmd.args([
			"-Action",
			if action == Action::Restart {
				"Restart"
			} else {
				"Start"
			},
			"-Service",
		])
		.arg(path)
		.args(["-ExpectedSha256", &digest(&data)]);
	}
	// Do not wait for EOF on inherited handles of the independent job.
	let result = cmd.status().map_err(|_| io())?;
	if !result.success() {
		return Err(tr!("mint_services.failed").into_owned());
	}
	Ok(())
}
