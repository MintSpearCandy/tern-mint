//! Auth is independent of the files/trust pipes and of the remote PTY.
//! One bounded challenge may be pending. There is no human input deadline.
use std::{process::ExitCode, time::Duration};

use serde::Deserialize;
use serde_json::json;
use tokio::{
	io::AsyncReadExt,
	sync::mpsc,
	time::{sleep, timeout},
};
use zeroize::Zeroizing;

use super::{Launch, pipe::Pipe, write};
use crate::{
	Auth, Error, Host, Result, diagnostic,
	login::{Answer, CANCELLED, Login, Notice},
	prompt, require,
};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
	Answer,
	Cancel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
	op:       Op,
	id:       u64,
	#[serde(default, deserialize_with = "secret")]
	secret:   Option<Zeroizing<String>>,
	remember: Option<bool>,
}

fn secret<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Zeroizing<String>>, D::Error> {
	String::deserialize(d).map(|s| Some(Zeroizing::new(s)))
}

fn parse(line: &[u8], id: u64, remember: bool, allow_empty: bool) -> Result<Answer> {
	let response: Response = serde_json::from_slice(line).map_err(|_| CANCELLED)?;
	if response.id != id || matches!(response.op, Op::Cancel) {
		return Err(CANCELLED);
	}
	let secret = response.secret.ok_or(CANCELLED)?;
	if (!allow_empty && secret.is_empty())
		|| secret.len() > 2048
		|| secret.contains(['\0', '\n', '\r'])
	{
		return Err(CANCELLED);
	}
	Ok(Answer { secret, remember: remember && response.remember.unwrap_or(true) })
}

async fn answer(pipe: &mut Pipe, id: u64, remember: bool, allow_empty: bool) -> Result<Answer> {
	// Enough for a completely JSON-escaped 2048-byte secret. Do not retain
	// unused or unsolicited bytes for a later question.
	let mut line = Zeroizing::new(vec![0; 16 * 1024]);
	let mut n = 0;
	while n < line.len() {
		let count = pipe
			.server
			.read(&mut line[n..])
			.await
			.map_err(|_| CANCELLED)?;
		if count == 0 || !pipe.gui.alive() {
			return Err(CANCELLED);
		}
		n += count;
		if let Some(end) = line[n - count..n].iter().position(|&b| b == b'\n') {
			if end + 1 != count {
				return Err(CANCELLED);
			}
			return parse(&line[..n], id, remember, allow_empty);
		}
	}
	Err(CANCELLED)
}

async fn relay(
	pipe: &mut Pipe,
	mut requests: mpsc::Receiver<Notice>,
	reason: &mut &'static str,
) -> Result<()> {
	let mut id = 0;
	loop {
		let Notice { mut event, ack } = tokio::select! {
			biased;
			_ = pipe.server.read_u8() => return Err(CANCELLED),
			request = requests.recv() => request.ok_or(CANCELLED)?,
		};
		if !pipe.gui.alive() {
			return Err(CANCELLED);
		}
		let ready = event["event"] == "ready";
		let prompt = event["event"] == "prompt";
		if prompt {
			id += 1;
			event["id"] = json!(id);
		}
		*reason = match event["stage"].as_str() {
			Some("host") => "host",
			Some("connecting") => "network",
			Some("auth") => "auth",
			Some("shell") => "session",
			_ if event["kind"] == "dynamic" => "session",
			_ if event["kind"] == "passphrase" => "key",
			_ if prompt => "auth",
			_ => *reason,
		};
		let remember = event["remember"] == true;
		let allow_empty = event["kind"] == "dynamic";
		write(&mut pipe.server, event)
			.await
			.map_err(|_| CANCELLED)?;
		let value = if prompt {
			Some(answer(pipe, id, remember, allow_empty).await?)
		} else {
			None
		};
		ack.send(value).map_err(|_| CANCELLED)?;
		if ready {
			return Ok(());
		}
	}
}

pub(crate) async fn serve(
	h: &Host,
	address: &str,
	work: impl AsyncFnOnce(&Login) -> Result<ExitCode>,
) -> Result<ExitCode> {
	require(prompt::safe_user(&h.host) && prompt::safe_user(&h.user), "请检查 SSH 主机名和用户名")?;
	// Pin the same desktop process for the whole lifetime of the PTY. Start
	// before dialing or connecting the separate first-route approval pipe.
	let mut pipe = Launch::prepare(address)?.create("auth")?;
	let gui = pipe.gui.clone();
	let gone = async {
		while gui.alive() {
			sleep(Duration::from_secs(1)).await;
		}
	};
	tokio::pin!(gone);
	tokio::select! {
		biased;
		_ = &mut gone => return Err(CANCELLED),
		status = timeout(Duration::from_secs(15), pipe.accept()) => {
			status.map_err(|_| Error::Message("等待桌面登录界面超时"))??;
		},
	}
	let method = match h.auth {
		Auth::Key => "key",
		Auth::Password => "password",
		Auth::Interactive => "interactive",
	};
	write(
		&mut pipe.server,
		json!({
			"event":"start", "version":1, "method":method, "host":h.host, "user":h.user, "port":h.port
		}),
	)
	.await?;
	let mut reason = "network";
	let (tx, rx) = mpsc::channel(1);
	let login = Login(Some(tx));
	let task = work(&login);
	tokio::pin!(task);
	let result = tokio::select! {
		biased;
		_ = &mut gone => Err(CANCELLED),
		status = relay(&mut pipe, rx, &mut reason) => match status {
			// Keep the pipe open to signal shell exit. Once ready, a closed
			// login overlay must no longer be able to terminate the session.
			Ok(()) => return task.await,
			Err(err) => Err(err),
		},
		result = &mut task => result,
	};
	let reason = match &result {
		Err(Error::Message("已取消 SSH 登录" | "已取消首次路由验证")) => "cancelled",
		Err(Error::Stage(_, diagnostic::PIN)) => "host",
		Err(Error::Stage(_, diagnostic::KEY_FILE | diagnostic::KEY_KIND | crate::KEY_INVALID)) => {
			"key"
		},
		Err(Error::Stage(_, diagnostic::KEY_AUTH | crate::KEY_DENIED)) => "auth",
		Err(Error::Stage(
			_,
			diagnostic::HANDSHAKE
			| diagnostic::HANDSHAKE_TIMEOUT
			| diagnostic::KEY_TIMEOUT
			| diagnostic::PASSWORD_TIMEOUT
			| diagnostic::DEST
			| diagnostic::DEST_TIMEOUT
			| diagnostic::NEXT
			| diagnostic::NEXT_TIMEOUT,
		)) => "network",
		_ => reason,
	};
	let _ = write(&mut pipe.server, json!({"event":"failed", "reason":reason})).await;
	result
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn answer_must_match_and_can_only_narrow_persistence() {
		let line = br#"{"op":"answer","id":1,"secret":" abc "}"#;
		let answer = parse(line, 1, true, false).unwrap();
		assert!(answer.remember);
		assert_eq!(answer.secret.as_str(), " abc ");
		assert!(
			!parse(br#"{"op":"answer","id":1,"secret":"x","remember":true}"#, 1, false, false)
				.unwrap()
				.remember
		);
		assert!(
			!parse(br#"{"op":"answer","id":1,"secret":"x","remember":false}"#, 1, true, false)
				.unwrap()
				.remember
		);
		assert!(parse(line, 2, true, false).is_err());
		assert!(parse(br#"{"op":"answer","id":1,"secret":""}"#, 1, false, true).is_ok());
		for bad in [
			r#"{"op":"cancel","id":1}"#,
			r#"{"op":"answer","id":1,"secret":""}"#,
			r#"{"op":"answer","id":1,"secret":"a\nb"}"#,
			r#"{"op":"answer","id":1,"secret":"a\u0000b"}"#,
			r#"{"op":"answer","id":1,"unknown":true,"secret":"x"}"#,
			r#"{"op":"answer","id":1,"id":1,"secret":"x"}"#,
		] {
			assert!(parse(bad.as_bytes(), 1, true, false).is_err());
		}
	}
}
