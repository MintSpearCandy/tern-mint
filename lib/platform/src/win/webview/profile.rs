//! Opt-in profile boundaries for applications sharing one WebView2
//! environment. A failed request must never open in the default store.
use std::{
	path::{Path, PathBuf},
	sync::OnceLock,
};

use sha2::{Digest as _, Sha256};
use webview2_com::Microsoft::Web::WebView2::Win32::{
	ICoreWebView2_13, ICoreWebView2CreateCoreWebView2ControllerCompletedHandler as Created,
	ICoreWebView2Environment7, ICoreWebView2Environment10,
};
use windows::Win32::System::Com::CoCreateGuid;

use super::*;
use crate::WebStore;

static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Opt in before the first window opens. Use the verified directory for
/// WebView2, with separate controller profiles for named and private
/// stores. Pass None to refuse page creation if verification failed.
/// The first call fixes the choice for the entire process.
pub fn set_webview_directory(path: Option<PathBuf>) {
	ROOT.get_or_init(|| path);
}

pub(crate) fn scoped() -> bool {
	ROOT.get().is_some()
}

// A policy refusal is not a successful HRESULT. Keep the diagnostic
// distinct from a missing COM result without logging directory names.
pub(super) fn denied() -> windows::core::Error {
	windows::core::Error::from_hresult(windows::Win32::Foundation::E_ACCESSDENIED)
}

pub(super) fn folder() -> Result<Option<HSTRING>, ()> {
	match ROOT.get() {
		None => Ok(stencil_os::user::Env::current()
			.state_dir(&crate::app_identity().id)
			.map(|dir| HSTRING::from(dir.join("WebView2").as_os_str()))),
		Some(Some(dir)) if dir.is_absolute() && !overridden(dir) => {
			Ok(Some(HSTRING::from(dir.as_os_str())))
		},
		_ => Err(()),
	}
}

fn overridden(expected: &Path) -> bool {
	std::env::var_os("WEBVIEW2_USER_DATA_FOLDER")
		.is_some_and(|path| !path.is_empty() && Path::new(&path) != expected)
		|| ["WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER", "WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER"]
			.iter()
			.any(|k| std::env::var_os(k).is_some())
		|| std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").is_some_and(|s| {
			let args = s.to_string_lossy().to_ascii_lowercase();
			["remote-debugging", "user-data-dir", "profile-directory", "auto-open-devtools"]
				.iter()
				.any(|k| args.contains(k))
		})
}

pub(super) fn verify_directory(env: &ICoreWebView2Environment) -> bool {
	let Some(expected) = ROOT.get() else {
		return true;
	};
	let Some(dir) = expected else { return false };
	let Ok(env) = env.cast::<ICoreWebView2Environment7>() else {
		return false;
	};
	let mut name = PWSTR::null();
	// SAFETY: WebView2 owns the environment on this thread and returns a
	// COM-allocated string, freed by take_pwstr.
	if unsafe { env.UserDataFolder(&raw mut name) }.is_err() {
		return false;
	}
	let actual = PathBuf::from(take_pwstr(name));
	actual == *dir
}

#[derive(Clone)]
pub(super) enum Profile {
	Legacy,
	Scoped { name: String, private: bool },
	Blocked,
}

impl Profile {
	pub(super) fn for_store(store: WebStore<'_>, proxy: bool) -> Self {
		if !scoped() {
			return Self::Legacy;
		}
		if proxy {
			return Self::Blocked;
		}
		Self::select(store)
	}

	fn select(store: WebStore<'_>) -> Self {
		let name = match store {
			WebStore::Default => "shared".to_owned(),
			WebStore::Named(s) => {
				// Raw names include local paths and addresses and may collide
				// after case folding. Use only lower-case ASCII and stay below
				// WebView2's 64-character limit.
				let hash = stencil_encoding::hex::encode(&Sha256::digest(s.as_bytes()));
				format!("p{}", &hash[..48])
			},
			WebStore::Private => {
				// SAFETY: CoCreateGuid returns an owned value without retaining
				// pointers.
				let Ok(id) = (unsafe { CoCreateGuid() }) else {
					return Self::Blocked;
				};
				format!("t{:032x}", id.to_u128())
			},
		};
		Self::Scoped { name, private: store == WebStore::Private }
	}

	pub(super) fn start(
		&self,
		env: &ICoreWebView2Environment,
		hwnd: HWND,
		handler: &Created,
	) -> windows::core::Result<()> {
		// SAFETY: the parent and environment are live on this UI thread.
		// WebView2 copies the options and invokes the retained handler here.
		unsafe {
			match self {
				Self::Legacy => env.CreateCoreWebView2Controller(hwnd, handler),
				Self::Blocked => Err(denied()),
				Self::Scoped { name, private } => {
					let env = env.cast::<ICoreWebView2Environment10>()?;
					let options = env.CreateCoreWebView2ControllerOptions()?;
					options.SetProfileName(&HSTRING::from(name.as_str()))?;
					options.SetIsInPrivateModeEnabled(*private)?;
					env.CreateCoreWebView2ControllerWithOptions(hwnd, &options, handler)
				},
			}
		}
	}

	// Check the effective profile before registering scripts or navigating.
	pub(super) fn verified(&self, web: &ICoreWebView2) -> bool {
		match self {
			Self::Legacy => true,
			Self::Blocked => false,
			Self::Scoped { name, private } => {
				let Ok(web) = web.cast::<ICoreWebView2_13>() else {
					return false;
				};
				let mut value = PWSTR::null();
				let mut flag = BOOL::default();
				// SAFETY: live web view on its controller thread. WebView2
				// writes to caller-owned outputs and take_pwstr frees the name.
				unsafe {
					let Ok(profile) = web.Profile() else {
						return false;
					};
					if profile.IsInPrivateModeEnabled(&raw mut flag).is_err()
						|| flag.as_bool() != *private
						|| profile.ProfileName(&raw mut value).is_err()
					{
						return false;
					}
				}
				take_pwstr(value).eq_ignore_ascii_case(name)
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn pair(store: WebStore<'_>) -> (String, bool) {
		let Profile::Scoped { name, private } = Profile::select(store) else {
			panic!("missing profile")
		};
		(name, private)
	}

	#[test]
	fn mint_webview_persistent_names_are_opaque_and_private_views_are_unique() {
		let work = pair(WebStore::Named("Work"));
		assert_eq!(work, pair(WebStore::Named("Work")));
		assert_ne!(work, pair(WebStore::Named("work")));
		assert_ne!(pair(WebStore::Default), pair(WebStore::Named("shared")));
		let (folder, private) = pair(WebStore::Named(r"folder:C:\example\demo"));
		assert!(!private && folder.len() < 64 && folder.bytes().all(|b| b.is_ascii_alphanumeric()));
		let first = pair(WebStore::Private);
		assert!(first.1 && first != pair(WebStore::Private));
	}
}
