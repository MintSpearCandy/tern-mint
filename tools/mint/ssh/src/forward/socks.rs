//! Per-shell, password-authenticated SOCKS5 CONNECT. Destinations are
//! passed to SSH as names or canonical addresses, never resolved here.
use std::{
	io::{self, IsTerminal},
	net::{Ipv4Addr, Ipv6Addr},
};

use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use super::{Direction, LOOPBACK, Rule, route};

pub(super) fn unavailable(port: u16, managed: bool) {
	let remedy = if managed {
		"请在当前 SSH 标签的「转发」中添加其他 SOCKS5 端口。"
	} else {
		"请在连接设置 → 转发中更换端口后重新连接。"
	};
	eprintln!("SOCKS5 · {LOOPBACK}:{port} 不可用。{remedy}");
}

pub(super) async fn authorize(
	rules: &[Rule],
	login: &crate::Login,
) -> crate::Result<Option<Zeroizing<String>>> {
	let mut dynamic = rules
		.iter()
		.filter(|r| r.direction == Direction::Dynamic)
		.peekable();
	let Some(first) = dynamic.peek() else {
		return Ok(None);
	};
	if login.gui() {
		let port = first.listen;
		let ports = dynamic
			.map(|rule| rule.listen.to_string())
			.collect::<Vec<_>>()
			.join(", ");
		let secret = login
			.prompt(crate::login::Prompt {
				kind: "dynamic",
				host: LOOPBACK,
				user: "mint",
				port,
				attempt: 1,
				label: &format!("SOCKS5 · {LOOPBACK} · {ports}"),
				remember: false,
			})
			.await?
			.secret;
		if secret.is_empty() {
			return Ok(None);
		}
		crate::require(
			valid_password(&secret),
			"SOCKS5 临时密码须为 12–128 个可见 ASCII 字符，不含空格",
		)?;
		return Ok(Some(secret));
	}
	if !(io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal()) {
		eprintln!("SOCKS5 skipped: interactive console required.");
		return Ok(None);
	}
	for rule in dynamic {
		println!("SOCKS5 · {LOOPBACK}:{} · 仅 TCP CONNECT", rule.listen);
	}
	println!("仅本次会话。客户端须支持密码认证，用户名 mint。请勿复用 SSH 密码。");
	let password =
		crate::prompt("设置独立临时密码以启用 SOCKS5（12–128 位可见 ASCII，输入隐藏，留空跳过）：");
	match password {
		Ok(s) if valid_password(&s) => Ok(Some(s)),
		_ => {
			println!("已跳过 SOCKS5。重新连接时可设置临时密码。");
			Ok(None)
		},
	}
}

fn valid_password(s: &str) -> bool {
	(12..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}

pub(super) async fn reply(stream: &mut (impl AsyncWrite + Unpin), status: u8) -> io::Result<()> {
	// The SSH server does not report its outbound socket address.
	stream.write_all(&[5, status, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

pub(super) async fn request(
	stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
	password: &str,
) -> io::Result<(String, u16)> {
	let invalid = || io::Error::from(io::ErrorKind::InvalidData);
	if stream.read_u8().await? != 5 {
		return Err(invalid());
	}
	let mut buf = [0; 255];
	let n = usize::from(stream.read_u8().await?);
	stream.read_exact(&mut buf[..n]).await?;
	if !buf[..n].contains(&2) {
		stream.write_all(&[5, 255]).await?;
		return Err(invalid());
	}
	stream.write_all(&[5, 2]).await?;
	if stream.read_u8().await? != 1 {
		return Err(invalid());
	}
	let user_len = usize::from(stream.read_u8().await?);
	stream.read_exact(&mut buf[..user_len]).await?;
	let mut secret = Zeroizing::new([0; 255]);
	let len = usize::from(stream.read_u8().await?);
	stream.read_exact(&mut secret[..len]).await?;
	if &buf[..user_len] != b"mint" || !bool::from(secret[..len].ct_eq(password.as_bytes())) {
		stream.write_all(&[1, 1]).await?;
		return Err(io::ErrorKind::PermissionDenied.into());
	}
	stream.write_all(&[1, 0]).await?;
	let mut header = [0; 4];
	stream.read_exact(&mut header).await?;
	if header[0] != 5 || header[2] != 0 {
		reply(stream, 1).await?;
		return Err(invalid());
	}
	if header[1] != 1 {
		reply(stream, 7).await?;
		return Err(invalid());
	}
	let host = match header[3] {
		1 => Ipv4Addr::from(stream.read_u32().await?).to_string(),
		4 => Ipv6Addr::from(stream.read_u128().await?).to_string(),
		3 => {
			let n = usize::from(stream.read_u8().await?);
			stream.read_exact(&mut buf[..n]).await?;
			let Ok(name) = std::str::from_utf8(&buf[..n]) else {
				reply(stream, 8).await?;
				return Err(invalid());
			};
			name.to_owned()
		},
		_ => {
			reply(stream, 8).await?;
			return Err(invalid());
		},
	};
	let port = stream.read_u16().await?;
	if port == 0 || !route::valid_host(&host) {
		reply(stream, 1).await?;
		return Err(invalid());
	}
	Ok((host, port))
}

#[cfg(test)]
mod tests {
	use tokio::io::duplex;

	use super::*;

	async fn exchange(bytes: &[u8], expected: &[u8]) -> io::Result<(String, u16)> {
		let (mut peer, mut local) = duplex(1024);
		peer.write_all(bytes).await.unwrap();
		peer.shutdown().await.unwrap();
		let result = request(&mut local, "fixture-only").await;
		drop(local);
		let mut reply = Vec::new();
		peer.read_to_end(&mut reply).await.unwrap();
		assert_eq!(reply, expected);
		result
	}

	const HELLO: &[u8] = b"\x05\x02\x00\x02\x01\x04mint\x0cfixture-only";

	#[tokio::test]
	async fn names_and_addresses_are_preserved_until_ssh_accepts_the_channel() {
		for (request, host) in [
			(&b"\x01\x7f\x00\x00\x01"[..], "127.0.0.1"),
			(&b"\x03\x09localhost"[..], "localhost"),
			(&b"\x04\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01"[..], "::1"),
		] {
			let input = [HELLO, b"\x05\x01\0", request, b"\x1f\x90"].concat();
			assert_eq!(exchange(&input, &[5, 2, 1, 0]).await.unwrap(), (host.into(), 8080));
		}
	}

	#[tokio::test]
	async fn no_anonymous_access_no_bind_or_udp_and_no_malformed_targets() {
		assert!(exchange(&[5, 1, 0], &[5, 255]).await.is_err());
		assert!(
			exchange(b"\x05\x01\x02\x01\x04mint\x03bad", &[5, 2, 1, 1])
				.await
				.is_err()
		);
		for (tail, status) in [
			(&b"\x05\x02\0\x01"[..], 7),
			(&b"\x05\x03\0\x01"[..], 7),
			(&b"\x05\x01\0\x06"[..], 8),
			(&b"\x05\x01\0\x03\x03x\ny\0\x50"[..], 1),
			(&b"\x05\x01\0\x01\x7f\0\0\x01\0\0"[..], 1),
		] {
			let input = [HELLO, tail].concat();
			assert!(
				exchange(&input, &[5, 2, 1, 0, 5, status, 0, 1, 0, 0, 0, 0, 0, 0])
					.await
					.is_err()
			);
		}
	}
}
