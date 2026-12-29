//! Keyboard-interactive is an explicit choice. Never reuse other credentials.
use std::time::Duration;

use russh::client::{self, KeyboardInteractiveAuthResponse as Reply};
use tokio::time::timeout;
use zeroize::Zeroizing;

use super::{Error, Host, Pinned, Result, network_limit, prompt, require};

// Treat line breaks as spaces. Reject terminal escapes, direction overrides,
// invisible formatting characters and non-ASCII whitespace before any output.
fn remote(text: &str, max_bytes: usize) -> Result<String> {
	require(text.len() <= max_bytes, "服务器的 SSH 验证提示过长")?;
	let line = text.replace(['\r', '\n', '\t'], " ");
	require(
		line.chars().all(|c| {
			c == ' '
				|| c.is_ascii_graphic()
				|| (!c.is_whitespace() && c.escape_debug().count() == 1 && !c.is_control())
		}),
		"服务器的 SSH 验证提示含有不安全的字符，已取消登录",
	)?;
	Ok(line)
}

async fn exchange(
	limit: Duration,
	request: impl Future<Output = Result<Reply, russh::Error>>,
) -> Result<Reply> {
	timeout(limit, request)
		.await
		.map_err(|_| Error::Message("SSH 交互式验证超时"))?
		.map_err(|_| Error::Message("SSH 交互式验证中断，请重新连接"))
}

pub(super) async fn login(
	h: &Host,
	mut session: client::Handle<Pinned>,
	login: &crate::Login,
) -> Result<client::Handle<Pinned>> {
	let limit = network_limit(h.timeout, 15);
	let mut reply =
		exchange(limit, session.authenticate_keyboard_interactive_start(&h.user, None)).await?;
	let mut rounds = 0;
	let mut total = 0;
	loop {
		let (name, instructions, questions) = match reply {
			Reply::Success => return Ok(session),
			Reply::Failure { .. } => {
				return Err(Error::Message("SSH 交互式验证失败，请核对登录方式和验证信息"));
			},
			Reply::InfoRequest { name, instructions, prompts } => (name, instructions, prompts),
		};
		rounds += 1;
		total += questions.len();
		require(
			rounds <= 8 && questions.len() <= 4 && total <= 12,
			"SSH 验证轮次或问题过多，已取消登录",
		)?;
		let name = remote(&name, 128)?;
		let instructions = remote(&instructions, 512)?;
		let questions = questions
			.iter()
			.map(|q| remote(&q.prompt, 256))
			.collect::<Result<Vec<_>>>()?;
		// Label remote text separately from the local input prompt.
		if !login.gui() && !name.is_empty() {
			println!("服务器验证名称 {name:?}");
		}
		if !login.gui() && !instructions.is_empty() {
			println!("服务器说明 {instructions:?}");
		}
		let mut answers = Zeroizing::new(Vec::with_capacity(questions.len()));
		for question in questions {
			// Ignore the server's echo flag even for one-time codes.
			let mut answer = if login.gui() {
				// The overlay may truncate long labels. Keep the current question
				// ahead of descriptive text. A new round need not be a rejection.
				let label = [&question, &name, &instructions]
					.into_iter()
					.map(|s| s.trim())
					.filter(|s| !s.is_empty())
					.collect::<Vec<_>>()
					.join(" · ");
				login
					.prompt(crate::login::Prompt::target(h, "interactive", 1, &label))
					.await?
					.secret
			} else {
				println!("服务器问题 {question:?}");
				prompt(&format!(
					"SSH 已核对主机 {:?} 端口 {}，第 {rounds} 轮（输入隐藏，留空取消）：",
					h.host, h.port
				))?
			};
			require(!answer.is_empty(), "已取消 SSH 登录")?;
			require(answer.len() <= 1024, "SSH 验证信息过长，已取消登录")?;
			answers.push(std::mem::take(&mut *answer));
		}
		// russh accepts an owned vector, including for an empty challenge.
		reply = exchange(
			limit,
			session.authenticate_keyboard_interactive_respond(std::mem::take(&mut *answers)),
		)
		.await?;
	}
}

#[cfg(test)]
mod tests {
	use super::remote;

	#[test]
	fn remote_messages_stay_on_one_line() {
		assert_eq!(remote("短信\nOTP\tcode", 32).unwrap(), "短信 OTP code");
		for text in
			["\x1b]52;payload", "\u{9b}2J", "\u{202e}code", "\u{200b}", "\u{2028}", "\u{2066}"]
		{
			assert!(remote(text, 32).is_err());
		}
		assert!(remote("验证码", 8).is_err());
	}
}
