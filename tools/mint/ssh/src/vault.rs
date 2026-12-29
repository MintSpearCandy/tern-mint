//! A local Windows generic credential for one saved connection.
//! No enumeration, wildcard lookups, or fallback to a less specific key.
#[cfg(windows)]
pub use windows::Binding;

use super::{Error, Host, Result, Zeroizing};

const LIMIT: usize = 2048;

pub(super) fn set(binding: &Binding) -> Result<()> {
	use std::io::{IsTerminal, Read};

	let input = std::io::stdin();
	crate::require(!input.is_terminal(), "凭据只能由设置页通过标准输入传入")?;
	let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
	input
		.lock()
		.take((LIMIT + 1) as u64)
		.read_to_end(&mut bytes)
		.map_err(|_| Error::Message("无法读取凭据"))?;
	let text = std::str::from_utf8(&bytes).map_err(|_| Error::Message("凭据格式无效"))?;
	crate::require(
		(1..=LIMIT).contains(&text.len()) && !text.contains(['\0', '\r', '\n']),
		"凭据须为 1 至 2048 字节的单行文本",
	)?;
	binding.store(text)
}

#[cfg(windows)]
mod windows {
	use std::{
		fmt::Write,
		fs::{File, OpenOptions},
		io::{self, Read},
		os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
		path::{Path, PathBuf},
		ptr,
	};

	use sha2::{Digest, Sha256};
	use windows_sys::Win32::{
		Foundation::{ERROR_NOT_FOUND, GetLastError},
		Security::Credentials::{
			CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
			CredDeleteW, CredFree, CredReadW, CredWriteW,
		},
		Storage::FileSystem::{
			BY_HANDLE_FILE_INFORMATION, DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
			FILE_GENERIC_READ, FILE_SHARE_READ, FileDispositionInfo, GetFileInformationByHandle,
			SetFileInformationByHandle,
		},
	};
	use zeroize::Zeroize;

	use super::*;
	use crate::{Auth, require};

	const ACCESS: Error = Error::Message("无法访问 Windows 凭据管理器");
	const CHANGED: Error = Error::Message("连接清单已更改，请重试");

	pub struct Binding {
		catalog:  PathBuf,
		expected: Vec<u8>,
		revision: [u32; 5],
		target:   Vec<u16>,
		pending:  Option<Vec<u16>>,
	}

	// A status refresh can recreate an identical catalog after a forget.
	// Reject that new file even if its bytes still match the old digest.
	fn revision(file: &File) -> Result<[u32; 5]> {
		let mut info = BY_HANDLE_FILE_INFORMATION::default();
		// SAFETY: the handle stays open and info is writable for this call.
		if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
			return Err(CHANGED);
		}
		Ok([
			info.dwVolumeSerialNumber,
			info.nFileIndexHigh,
			info.nFileIndexLow,
			info.ftLastWriteTime.dwHighDateTime,
			info.ftLastWriteTime.dwLowDateTime,
		])
	}

	impl Binding {
		pub fn new(
			h: &Host,
			path: &str,
			expected: Vec<u8>,
			source: &File,
			management: bool,
		) -> Result<Self> {
			let path = Path::new(path);
			let file = path.file_name().ok_or(CHANGED)?;
			require(
				path.is_absolute()
					&& (file == std::ffi::OsStr::new(&format!("shell-{}.json", h.id))
						|| management
							&& file == std::ffi::OsStr::new(&format!("credential-{}.json", h.id))),
				"保存密码需要本地连接清单",
			)?;
			let profile = path.parent().ok_or(CHANGED)?.canonicalize()?;
			let target = Self::target(h, &profile, &h.fingerprint);
			let pending = (!h.fingerprint.is_empty()).then(|| Self::target(h, &profile, ""));
			Ok(Self {
				catalog: profile.join(file),
				expected,
				target,
				pending,
				revision: revision(source)?,
			})
		}

		fn target(h: &Host, profile: &Path, pin: &str) -> Vec<u16> {
			let mut hash = Sha256::new();
			let directory = profile
				.as_os_str()
				.encode_wide()
				.flat_map(u16::to_le_bytes)
				.collect::<Vec<_>>();
			for field in [
				directory.as_slice(),
				h.id.as_bytes(),
				h.user.as_bytes(),
				h.host.as_bytes(),
				&h.port.to_be_bytes(),
				pin.as_bytes(),
			] {
				hash.update((field.len() as u64).to_be_bytes());
				hash.update(field);
			}
			// Retain the existing password namespace. A key passphrase never
			// travels to the server and belongs to one specific identity path.
			let mut key = if h.auth == Auth::Key {
				for c in h.identity.as_os_str().encode_wide() {
					hash.update(c.to_le_bytes());
				}
				String::from("TernMint/SSH/passphrase/v1/")
			} else {
				String::from("TernMint/SSH/v1/")
			};
			if pin.is_empty() {
				key.push_str("pending/");
			}
			for byte in hash.finalize() {
				write!(key, "{byte:02x}").expect("writing to a string");
			}
			key.encode_utf16().chain([0]).collect()
		}

		// Hold a handle denying writes and replacement for the whole operation.
		// A settings change during a manual prompt must invalidate the save.
		fn checked(&self, deleting: bool) -> Result<File> {
			let mut file = OpenOptions::new()
				.read(true)
				.access_mode(FILE_GENERIC_READ | if deleting { DELETE } else { 0 })
				.share_mode(FILE_SHARE_READ)
				.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
				.open(&self.catalog)?;
			if revision(&file)? != self.revision {
				return Err(CHANGED);
			}
			let mut data = Vec::new();
			file
				.by_ref()
				.take(self.expected.len() as u64 + 1)
				.read_to_end(&mut data)?;
			require(data == self.expected, "连接清单已更改，请重试")?;
			Ok(file)
		}

		fn read(target: &[u16]) -> Result<Option<Credential>> {
			let mut ptr = ptr::null_mut();
			// SAFETY: target is NUL terminated. CredReadW initializes a single
			// CredFree-owned allocation on success; Credential owns it thereafter.
			if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) } != 0 {
				Ok(Some(Credential(ptr)))
			} else if io::Error::last_os_error().raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
				Ok(None)
			} else {
				Err(ACCESS)
			}
		}

		pub fn exists(&self) -> Result<bool> {
			let _guard = self.checked(false)?;
			// CredReadW has no metadata-only option. Do not copy or decode its
			// blob when answering the UI; the guard wipes the OS allocation.
			Ok(Self::read(&self.target)?.is_some())
		}

		pub fn password(&self) -> Result<Option<Zeroizing<String>>> {
			require(self.pending.is_some(), "请先核对 SSH 主机指纹")?;
			let _guard = self.checked(false)?;
			let Some(mut cred) = Self::read(&self.target)? else {
				return Ok(None);
			};
			let text = std::str::from_utf8(cred.blob()).map_err(|_| ACCESS)?;
			require(!text.is_empty(), "Windows 凭据为空")?;
			Ok(Some(Zeroizing::new(text.to_owned())))
		}

		pub fn store(&self, secret: &str) -> Result<()> {
			let _guard = self.checked(false)?;
			self.write(secret)
		}

		// Only an explicit post-trust command can consume a pending secret.
		// Never overwrite an existing credential for this exact server key.
		pub fn promote(&self) -> Result<bool> {
			let pending = self.pending.as_deref().ok_or(CHANGED)?;
			let _guard = self.checked(false)?;
			let already_saved = Self::read(&self.target)?.is_some();
			let Some(mut value) = Self::read(pending)? else {
				return Ok(already_saved);
			};
			if !already_saved {
				self.write(std::str::from_utf8(value.blob()).map_err(|_| ACCESS)?)?;
			}
			Self::delete(pending)?;
			Ok(true)
		}

		fn write(&self, secret: &str) -> Result<()> {
			require(
				!secret.is_empty() && secret.len() <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize,
				"密码长度超限",
			)?;
			let cred = CREDENTIALW {
				Type: CRED_TYPE_GENERIC,
				TargetName: self.target.as_ptr().cast_mut(),
				Persist: CRED_PERSIST_LOCAL_MACHINE,
				CredentialBlob: secret.as_ptr().cast_mut(),
				CredentialBlobSize: secret.len() as u32,
				..Default::default()
			};
			// SAFETY: CredWriteW only reads the supplied input buffers. Both
			// the target and the length-delimited UTF-8 blob outlive the call.
			if unsafe { CredWriteW(&cred, 0) } == 0 {
				return Err(ACCESS);
			}
			Ok(())
		}

		pub fn forget(&self) -> Result<()> {
			let file = self.checked(true)?;
			let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
			// SAFETY: the handle is open with DELETE access, and the info
			// pointer and size describe the same initialized value. Remove only
			// the exact catalog we verified, never a replacement at its path.
			let removed = unsafe {
				SetFileInformationByHandle(
					file.as_raw_handle(),
					FileDispositionInfo,
					ptr::from_ref(&disposition).cast(),
					size_of::<FILE_DISPOSITION_INFO>() as u32,
				)
			};
			if removed == 0 {
				return Err(CHANGED);
			}
			drop(file);
			Self::delete(&self.target)
		}

		fn delete(target: &[u16]) -> Result<()> {
			// SAFETY: this is the same live NUL-terminated target used to save.
			unsafe {
				if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0
					&& GetLastError() != ERROR_NOT_FOUND
				{
					return Err(ACCESS);
				}
			}
			Ok(())
		}
	}

	struct Credential(*mut CREDENTIALW);

	impl Credential {
		fn blob(&mut self) -> &mut [u8] {
			// SAFETY: this guard uniquely owns CredReadW's allocation. For
			// nonzero sizes CredentialBlob points to exactly that many bytes.
			unsafe {
				let cred = &*self.0;
				if cred.CredentialBlobSize == 0 {
					return &mut [];
				}
				std::slice::from_raw_parts_mut(cred.CredentialBlob, cred.CredentialBlobSize as usize)
			}
		}
	}

	impl Drop for Credential {
		fn drop(&mut self) {
			self.blob().zeroize();
			// SAFETY: the unique allocation from CredReadW is released once.
			unsafe { CredFree(self.0.cast()) };
		}
	}
}

#[cfg(not(windows))]
pub enum Binding {}

#[cfg(not(windows))]
impl Binding {
	pub fn new(_: &Host, _: &str, _: Vec<u8>, _: &std::fs::File, _: bool) -> Result<Self> {
		Err(Error::Message("仅支持 Windows 凭据管理器"))
	}

	pub fn password(&self) -> Result<Option<Zeroizing<String>>> {
		match *self {}
	}

	pub fn exists(&self) -> Result<bool> {
		match *self {}
	}

	pub fn promote(&self) -> Result<bool> {
		match *self {}
	}

	pub fn store(&self, _: &str) -> Result<()> {
		match *self {}
	}

	pub fn forget(&self) -> Result<()> {
		match *self {}
	}
}
