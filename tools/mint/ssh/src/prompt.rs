//! One-use route credentials. Only the explicit desktop probe can open a
//! Windows dialog. The SSH client's stdout stays available for the pin.
use std::io::IsTerminal;

use zeroize::Zeroizing;

use super::{Error, Result, require};

#[derive(Clone, Copy)]
pub(super) enum Mode<'a> {
	Terminal,
	Desktop,
	Gui(&'a crate::Login),
	#[cfg(windows)]
	FirstRoute,
}

fn terminal() -> bool {
	std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

pub(super) fn safe_user(user: &str) -> bool {
	!user.is_empty()
		&& user.len() <= 255
		&& user.trim() == user
		&& user.chars().all(|c| {
			c == ' '
				|| c.is_ascii_graphic()
				|| (!c.is_whitespace() && !c.is_control() && c.escape_debug().count() == 1)
		})
}

impl Mode<'_> {
	pub(super) fn for_probe(desktop: bool, needs_password: bool) -> Result<Self> {
		select(desktop, needs_password, terminal())
	}

	pub(super) async fn ask(
		self,
		kind: &'static str,
		role: &str,
		user: &str,
		host: &str,
		port: u16,
	) -> Result<Zeroizing<String>> {
		require(safe_user(user), "请检查路由用户名")?;
		let message = format!("{role}  主机 {host}  端口 {port}  用户 {user}");
		let secret = match self {
			Self::Gui(login) => {
				login
					.prompt(crate::login::Prompt {
						kind,
						user,
						host,
						port,
						label: role,
						attempt: 1,
						remember: false,
					})
					.await?
					.secret
			},
			Self::Terminal => {
				require(terminal(), "路由密码需要交互式终端")?;
				let config = rpassword::ConfigBuilder::new()
					.output_writer(std::io::stderr())
					.build();
				rpassword::prompt_password_with_config(
					format!("{message} 的密码（输入时不显示，留空取消）："),
					config,
				)
				.map(Zeroizing::new)
				.map_err(|_| Error::Message("无法从终端读取路由密码"))?
			},
			Self::Desktop => desktop(user, &message)?,
			#[cfg(windows)]
			Self::FirstRoute => first_route(&message).await?,
		};
		require(!secret.is_empty(), "已取消路由验证")?;
		Ok(secret)
	}
}

// Keep the trust-pipe reader runnable while the user is typing. A dropped
// confirmation cancels this read and exits the helper, without authenticating.
#[cfg(windows)]
async fn first_route(message: &str) -> Result<Zeroizing<String>> {
	use std::io::Write;

	use tokio::io::AsyncReadExt;
	use windows_sys::Win32::{
		Foundation::HANDLE,
		System::Console::{
			ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
			SetConsoleMode,
		},
	};

	struct Restore(HANDLE, u32);
	impl Drop for Restore {
		fn drop(&mut self) {
			// SAFETY: the process owns this standard handle for the whole prompt.
			unsafe { SetConsoleMode(self.0, self.1) };
		}
	}

	require(terminal(), "路由密码需要交互式终端")?;
	let mut mode = 0;
	// SAFETY: GetConsoleMode verifies the process standard input handle
	// and fills mode. Nothing is printed until echo has been disabled.
	let _restore = unsafe {
		let handle = GetStdHandle(STD_INPUT_HANDLE);
		require(
			GetConsoleMode(handle, &mut mode) != 0
				&& SetConsoleMode(handle, (mode | ENABLE_LINE_INPUT) & !ENABLE_ECHO_INPUT) != 0,
			"无法关闭终端回显",
		)?;
		Restore(handle, mode)
	};
	print!("{message} 的密码（输入时不显示，留空取消）：");
	std::io::stdout().flush()?;
	let mut line = Zeroizing::new([0u8; 8192]);
	let n = tokio::io::stdin().read(&mut line[..]).await?;
	println!();
	let text = std::str::from_utf8(&line[..n])
		.ok()
		.and_then(|s| s.strip_suffix('\n'))
		.ok_or(Error::Message("无法读取完整路由密码"))?;
	let text = text.strip_suffix('\r').unwrap_or(text);
	require(!text.chars().any(char::is_control), "无效的路由密码")?;
	Ok(Zeroizing::new(text.to_owned()))
}

fn select(desktop: bool, needs_password: bool, tty: bool) -> Result<Mode<'static>> {
	if !needs_password || tty {
		Ok(Mode::Terminal)
	} else if desktop {
		Ok(Mode::Desktop)
	} else {
		Err(Error::Message("请在交互式终端输入路由密码"))
	}
}

#[cfg(not(windows))]
fn desktop(_: &str, _: &str) -> Result<Zeroizing<String>> {
	Err(Error::Message("系统路由密码提示仅支持 Windows"))
}

#[cfg(windows)]
fn desktop(user: &str, message: &str) -> Result<Zeroizing<String>> {
	use windows_sys::Win32::{
		Foundation::{ERROR_CANCELLED, ERROR_SUCCESS},
		Security::Credentials::{
			CREDUI_FLAGS_ALWAYS_SHOW_UI, CREDUI_FLAGS_DO_NOT_PERSIST,
			CREDUI_FLAGS_GENERIC_CREDENTIALS, CREDUI_FLAGS_KEEP_USERNAME, CREDUI_INFOW,
			CREDUI_MAX_USERNAME_LENGTH, CredUIPromptForCredentialsW,
		},
	};
	let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
	let caption = wide("Tern Mint · 路由验证");
	let message = wide(&format!("{message}\n仅本次探测使用，不保存。"));
	let target = wide(&format!("TernMint/Route/{}", std::process::id()));
	let info = CREDUI_INFOW {
		cbSize: size_of::<CREDUI_INFOW>() as u32,
		pszCaptionText: caption.as_ptr(),
		pszMessageText: message.as_ptr(),
		..Default::default()
	};
	let expected = wide(user);
	let mut account = [0u16; CREDUI_MAX_USERNAME_LENGTH as usize + 1];
	account[..expected.len()].copy_from_slice(&expected);
	// wincred.h defines CREDUI_MAX_PASSWORD_LENGTH as 256 UTF-16 units.
	let mut password = Zeroizing::new([0u16; 256 + 1]);
	let mut save = 0;
	// SAFETY: all strings are NUL terminated. The writable buffers are
	// distinct, sized in UTF-16 units, and live through the modal call.
	let status = unsafe {
		CredUIPromptForCredentialsW(
			&info,
			target.as_ptr(),
			std::ptr::null(),
			0,
			account.as_mut_ptr(),
			account.len() as u32,
			password.as_mut_ptr(),
			password.len() as u32,
			&mut save,
			CREDUI_FLAGS_GENERIC_CREDENTIALS
				| CREDUI_FLAGS_ALWAYS_SHOW_UI
				| CREDUI_FLAGS_KEEP_USERNAME
				| CREDUI_FLAGS_DO_NOT_PERSIST,
		)
	};
	require(status != ERROR_CANCELLED, "已取消路由验证")?;
	require(
		status == ERROR_SUCCESS && save == 0 && account.starts_with(&expected),
		"系统路由密码验证已中止",
	)?;
	let end = password
		.iter()
		.position(|&c| c == 0)
		.ok_or(Error::Message("密码长度超限"))?;
	let mut secret = Zeroizing::new(String::with_capacity(end * 3));
	for scalar in char::decode_utf16(password[..end].iter().copied()) {
		secret.push(scalar.map_err(|_| Error::Message("密码字符无效"))?);
	}
	Ok(secret)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_explicit_non_terminal_probes_use_the_dialog() {
		assert!(select(false, true, false).is_err());
		assert!(matches!(select(true, true, false), Ok(Mode::Desktop)));
		assert!(matches!(select(true, true, true), Ok(Mode::Terminal)));
		assert!(matches!(select(true, false, false), Ok(Mode::Terminal)));
	}

	#[test]
	fn account_cannot_inject_a_second_prompt() {
		assert!(safe_user("用户@example"));
		for bad in ["", " u", "user\raccount", "u\u{202e}x", "u\0x", "u\u{200b}x"] {
			assert!(!safe_user(bad));
		}
	}
}
