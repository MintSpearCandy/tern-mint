//! Explicit RX subscription. Nothing from the transport is interpreted as
//! text, VT or input. A grant is scoped to this process and never renewed.
use std::{
	fs::{File, OpenOptions},
	io::{self, Read, Write},
	os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
	process::ExitCode,
	time::{Duration, Instant},
};

use stencil_encoding::base64::{Engine as _, STANDARD};
use windows_sys::Win32::{
	Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType, SECURITY_IDENTIFICATION},
	System::Pipes::GetNamedPipeServerProcessId,
};

use super::{Args, Fail};

fn unavailable() -> io::Error {
	io::Error::other(stencil_i18n::tr!("daemon.cli.raw_unavailable").into_owned())
}

pub(super) fn run(args: &Args, pane: u64) -> Result<ExitCode, Fail> {
	let stdout = io::stdout();
	// SAFETY: the process retains stdout for the duration of the call.
	if unsafe { GetFileType(stdout.as_raw_handle()) } != FILE_TYPE_PIPE {
		return Err(Fail::Usage(stencil_i18n::tr!("daemon.cli.raw_usage").into_owned()));
	}
	let script = args.script()?;
	let (pid, ticket) = script.observe_raw(pane)?;
	let mut pipe = connect(pid, &ticket)?;
	let mut output = stdout.lock();
	stream(&mut pipe, &mut output, pane, pid)?;
	Ok(ExitCode::SUCCESS)
}

fn connect(pid: u32, ticket: &str) -> io::Result<File> {
	if pid == 0 || ticket.len() != 32 || !ticket.bytes().all(|b| b.is_ascii_hexdigit()) {
		return Err(unavailable());
	}
	let path = format!(r"\\.\pipe\tern-mint-rx-reader-{ticket}");
	let deadline = Instant::now() + Duration::from_secs(2);
	loop {
		match OpenOptions::new()
			.read(true)
			.write(true)
			.security_qos_flags(SECURITY_IDENTIFICATION)
			.open(&path)
		{
			Ok(file) => {
				let mut actual = 0;
				// SAFETY: file owns a live handle and actual is writable.
				if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut actual) } == 0
					|| actual != pid
				{
					return Err(unavailable());
				}
				return Ok(file);
			},
			Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => {
				std::thread::sleep(Duration::from_millis(10));
			},
			Err(_) => return Err(unavailable()),
		}
	}
}

fn stream(input: &mut impl Read, out: &mut impl Write, pane: u64, pid: u32) -> io::Result<()> {
	let invalid = || io::Error::other(stencil_i18n::tr!("daemon.cli.raw_lost").into_owned());
	let mut cursor = None;
	loop {
		let mut header = [0; 37];
		input.read_exact(&mut header).map_err(|_| invalid())?;
		let field = |n: usize| u64::from_le_bytes(header[n..n + 8].try_into().unwrap());
		let (lane, generation, seq, offset, us) =
			(header[0], field(1), field(9), field(17), field(25));
		let n = u32::from_le_bytes(header[33..].try_into().unwrap()) as usize;
		let event = match (lane, cursor.is_none(), n) {
			(0, true, 0) => "start",
			(1 | 2, false, 1..=8192) => "data",
			(3, false, 0) => "end",
			_ => return Err(invalid()),
		};
		if let Some((last, next, from, time)) = cursor {
			if last != generation
				|| time > us
				|| seq < next
				|| offset < from
				|| (offset == from) != (seq == next)
			{
				return Err(invalid());
			}
			if offset > from {
				writeln!(
					out,
					"{}",
					serde_json::json!({
						"event":"gap","pane":pane,"pid":pid,"generation":generation.to_string(),
						"seq":next,"next_seq":seq,"from":from,"to":offset,"us":us
					})
				)?;
			}
		}
		let mut bytes = vec![0; n];
		input.read_exact(&mut bytes).map_err(|_| invalid())?;
		let to = offset.checked_add(n as u64).ok_or_else(invalid)?;
		let mut info = serde_json::json!({
			"event":event,"pane":pane,"pid":pid,"generation":generation.to_string(),
			"seq":seq,"from":offset,"to":to,"us":us
		});
		if n > 0 {
			info["lane"] = if lane == 2 { "extended" } else { "rx" }.into();
			info["base64"] = STANDARD.encode(bytes).into();
		}
		writeln!(out, "{info}")?;
		out.flush()?;
		if lane == 3 {
			return Ok(());
		}
		cursor = Some((generation, seq.checked_add(u64::from(n != 0)).ok_or_else(invalid)?, to, us));
	}
}

#[test]
fn observe_raw_reports_gaps_and_rejects_mixed_generations_and_abrupt_ends() {
	let frame = |lane: u8, g: u64, seq: u64, offset: u64, data: &[u8]| {
		let mut v = vec![lane];
		for f in [g, seq, offset, seq] {
			v.extend(f.to_le_bytes());
		}
		v.extend((data.len() as u32).to_le_bytes());
		v.extend(data);
		v
	};
	let start = frame(0, 9, 4, 100, &[]);
	let payload = frame(2, 9, 6, 104, &[255, 0, 27]);
	let end = frame(3, 9, 7, 107, &[]);
	let mut output = Vec::new();
	stream(
		&mut [start.clone(), payload.clone(), end.clone()]
			.concat()
			.as_slice(),
		&mut output,
		4,
		7,
	)
	.unwrap();
	let events = String::from_utf8(output)
		.unwrap()
		.lines()
		.map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
		.collect::<Vec<_>>();
	assert_eq!(events.len(), 4);
	assert_eq!(events[1]["event"], "gap");
	assert_eq!(events[1]["from"], 100);
	assert_eq!(events[1]["to"], 104);
	assert_eq!(events[2]["base64"], "/wAb");
	assert_eq!(events[3]["event"], "end");
	for bad in [
		vec![start.clone()],
		vec![start.clone(), frame(3, 10, 4, 100, &[])],
		vec![payload, end],
		vec![start, frame(3, 9, 2, 10, &[])],
	] {
		assert!(stream(&mut bad.concat().as_slice(), &mut vec![], 4, 7).is_err());
	}
}
