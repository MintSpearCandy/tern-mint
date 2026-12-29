//! Verify a local helper before using its input pipe or desktop window.
use std::{
	ffi::OsString,
	os::windows::{
		ffi::OsStringExt as _,
		io::{AsRawHandle, FromRawHandle, OwnedHandle},
	},
	path::Path,
	ptr,
};

use stencil_os::sid::User;
use windows_sys::Win32::{
	Foundation::HANDLE,
	Security::{
		EqualSid, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation,
		TokenIntegrityLevel,
	},
	System::Threading::{
		GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
		QueryFullProcessImageNameW,
	},
};
// Both peers check the same Windows account, elevation and integrity level.
// Use aligned storage and compare the SIDs before either buffer moves.
fn rights(process: HANDLE, label: &mut [usize; 64]) -> Option<u32> {
	let mut raw = ptr::null_mut();
	// SAFETY: a live process and writable output for a new query-only token.
	if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
		return None;
	}
	// SAFETY: unique token handle on success.
	let token = unsafe { OwnedHandle::from_raw_handle(raw) };
	let mut elevation = 0u32;
	let mut len = 0;
	// SAFETY: both buffers are valid for their supplied byte lengths.
	let ok = unsafe {
		GetTokenInformation(
			token.as_raw_handle(),
			TokenElevation,
			(&raw mut elevation).cast(),
			4,
			&mut len,
		) != 0
			&& GetTokenInformation(
				token.as_raw_handle(),
				TokenIntegrityLevel,
				label.as_mut_ptr().cast(),
				size_of_val(label) as u32,
				&mut len,
			) != 0
	};
	ok.then_some(elevation)
}

pub(crate) fn verified(pid: u32, expected: &Path) -> Option<OwnedHandle> {
	if !User::current().ok()?.same(&User::of_process(pid).ok()?) {
		return None;
	}
	// SAFETY: querying the PID supplied by the kernel, without inheritance.
	let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
	if handle.is_null() {
		return None;
	}
	// SAFETY: unique owned process handle.
	let owner = unsafe { OwnedHandle::from_raw_handle(handle) };
	let server = owner.as_raw_handle();
	// SAFETY: a borrowed pseudo handle valid for the caller.
	let me = unsafe { GetCurrentProcess() };
	let mut a = [0usize; 64];
	let mut b = [0usize; 64];
	if rights(server, &mut a)? != rights(me, &mut b)? {
		return None;
	}
	let mut name = vec![0u16; 32768];
	let mut len = name.len() as u32;

	// SAFETY: the successful queries above initialized both aligned labels.
	// Both SID pointers still refer to their original buffers. The image
	// name output buffer is writable.
	let ok = unsafe {
		EqualSid(
			(*a.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid,
			(*b.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid,
		) != 0
			&& QueryFullProcessImageNameW(server, 0, name.as_mut_ptr(), &mut len) != 0
	};
	// The system directory is native, but the joined relative suffix may
	// use forward slashes. Compare the entire DOS path with native separators.
	let expected = expected.to_str()?.replace('/', "\\");
	if !ok
		|| !OsString::from_wide(&name[..len as usize])
			.eq_ignore_ascii_case(std::ffi::OsStr::new(&expected))
	{
		return None;
	}
	Some(owner)
}
