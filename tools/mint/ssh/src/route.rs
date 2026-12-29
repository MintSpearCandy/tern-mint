//! A configured route has no direct fallback. The target name is resolved
//! by the proxy or jump server, never by the local machine.
use std::{net::IpAddr, sync::Arc};

use base64ct::{Base64, Encoding};
use russh::{
	client,
	keys::{Algorithm, PrivateKeyWithHashAlg, load_secret_key},
};
use serde::{Deserialize, Serialize};
use tokio::{
	io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
	net::TcpStream,
	time::timeout,
};
use zeroize::Zeroizing;

use super::{Auth, Error, Host, Result, TARGET, diagnostic, network_limit, pinned_stream, require};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
	Http,
	Socks5,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proxy {
	kind:            Kind,
	host:            String,
	port:            u16,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(super) user: String,
}

pub fn valid_user(user: &str) -> bool {
	user.len() <= 255
		&& user.trim() == user
		&& !user.contains(':')
		&& !user.chars().any(char::is_control)
}

pub fn valid_host(host: &str) -> bool {
	// Match the desktop's canonical IP or DNS grammar. In particular, never
	// interpolate control characters, credentials or delimiters into CONNECT.
	let numeric = host.split('.').all(|s| {
		s.bytes().all(|b| b.is_ascii_digit())
			|| s
				.strip_prefix("0x")
				.or_else(|| s.strip_prefix("0X"))
				.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_hexdigit()))
	});
	host.parse::<IpAddr>().is_ok()
		|| (host.len() <= 253
			&& !numeric
			&& host.split('.').all(|s| {
				!s.is_empty()
					&& s.len() <= 63
					&& !s.starts_with('-')
					&& !s.ends_with('-')
					&& s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
			}))
}

/// Nearest to the target first, in the order used by the inventory.
pub(super) fn jumps(target: &Host) -> impl Iterator<Item = &Host> {
	std::iter::successors(target.jump.as_deref(), |h| h.jump.as_deref())
}

pub fn validate(target: &Host) -> Result<()> {
	require(target.proxy.is_none() || target.jump.is_none(), "跳板和代理不能同时使用")?;
	if let Some(proxy) = &target.proxy {
		require(valid_host(&proxy.host) && proxy.port != 0, "请检查代理主机和端口")?;
		require(valid_user(&proxy.user), "请检查代理用户名")?;
	}
	let mut seen = vec![target.id.as_str()];
	for jump in jumps(target) {
		require(seen.len() <= 2, "最多支持两台 SSH 跳板")?;
		require(!jump.id.is_empty() && !seen.contains(&jump.id.as_str()), "跳板 ID 缺失或路由循环")?;
		seen.push(jump.id.as_str());
		let authentication = match jump.auth {
			Auth::Key => jump.identity.is_absolute(),
			Auth::Password => {
				jump.identity.as_os_str().is_empty() && super::prompt::safe_user(&jump.user)
			},
			Auth::Interactive => false,
		};
		require(
			jump.proxy.is_none()
				&& jump.forwards.is_empty()
				&& jump.login.is_empty()
				&& authentication
				&& !jump.remember
				&& !jump.prompt
				&& valid_host(&jump.host)
				&& jump.port != 0
				&& !jump.user.is_empty()
				&& super::valid_pin(&jump.fingerprint)
				&& jump.timeout <= 120
				&& jump.keepalive <= 3600,
			"跳板须已核对指纹并使用无口令私钥或一次输入的密码，不可使用代理、登录脚本或转发",
		)?;
	}
	if target.proxy.is_some() || target.jump.is_some() {
		require(valid_host(&target.host), "请检查 SSH 目标主机")?;
	}
	Ok(())
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub fn requires_input(target: &Host) -> bool {
	jumps(target).any(|jump| jump.auth == Auth::Password)
		|| target
			.proxy
			.as_ref()
			.is_some_and(|proxy| !proxy.user.is_empty())
}

fn jump_role(index: usize, hops: usize) -> &'static str {
	match (index, hops) {
		(_, 1) => "SSH 跳板",
		(0, _) => "SSH 跳板 1/2",
		_ => "SSH 跳板 2/2",
	}
}

pub async fn dial(
	target: &Host,
	mode: super::prompt::Mode<'_>,
	limit: std::time::Duration,
) -> Result<Box<dyn Stream>> {
	if target.jump.is_some() {
		// Only the outermost server is dialled locally. Every subsequent
		// handshake runs over the preceding server's direct-tcpip channel.
		let mut chain = vec![target];
		chain.extend(jumps(target));
		let outer = chain.last().unwrap();
		let hops = chain.len() - 1;
		let first = jump_role(0, hops);
		let mut socket: Box<dyn Stream> = Box::new(
			timeout(
				network_limit(outer.timeout, 15),
				TcpStream::connect((outer.host.as_str(), outer.port)),
			)
			.await
			.map_err(|_| Error::Stage(first, diagnostic::CONNECT_TIMEOUT))?
			.map_err(|_| Error::Stage(first, diagnostic::CONNECT))?,
		);
		for (index, pair) in chain.windows(2).rev().enumerate() {
			let role = jump_role(index, hops);
			socket = via_jump(socket, pair[1], pair[0], mode, role, index + 1 < hops)
				.await
				.map_err(|err| err.at(role))?;
		}
		return Ok(socket);
	}
	if let Some(proxy) = &target.proxy {
		let secret = if proxy.user.is_empty() {
			None
		} else {
			let role = match proxy.kind {
				Kind::Http => "HTTP 代理",
				Kind::Socks5 => "SOCKS5 代理",
			};
			Some(
				mode
					.ask("proxy", role, &proxy.user, &proxy.host, proxy.port)
					.await?,
			)
		};
		let auth = secret
			.as_ref()
			.map(|password| (proxy.user.as_str(), password.as_str()));
		let socket = timeout(limit, async {
			let mut socket = TcpStream::connect((proxy.host.as_str(), proxy.port))
				.await
				.map_err(|_| Error::Message("无法连接代理服务器"))?;
			match proxy.kind {
				Kind::Http => http(&mut socket, &target.host, target.port, auth).await?,
				Kind::Socks5 => socks5(&mut socket, &target.host, target.port, auth).await?,
			}
			Ok::<_, Error>(socket)
		})
		.await
		.map_err(|_| Error::Message("代理连接超时"))??;
		return Ok(Box::new(socket));
	}
	let socket = timeout(limit, TcpStream::connect((target.host.as_str(), target.port)))
		.await
		.map_err(|_| Error::Stage(TARGET, "连接超时，请检查网络和端口"))?
		.map_err(|_| Error::Stage(TARGET, "无法连接，请检查地址、端口和网络"))?;
	Ok(Box::new(socket))
}

async fn via_jump(
	socket: Box<dyn Stream>,
	jump: &Host,
	target: &Host,
	mode: super::prompt::Mode<'_>,
	role: &str,
	next_is_jump: bool,
) -> Result<Box<dyn Stream>> {
	let limit = network_limit(jump.timeout, 15);
	let mut tunnel = pinned_stream(jump, Default::default(), socket, limit).await?;
	// Never ask before the independent bastion pin is checked. The input
	// wait has no network deadline and never shares the target's vault.
	if jump.auth == Auth::Password {
		let secret = mode
			.ask("jump", role, &jump.user, &jump.host, jump.port)
			.await?;
		let auth = timeout(limit, tunnel.authenticate_password(&jump.user, secret.as_str()))
			.await
			.map_err(|_| Error::Message(diagnostic::PASSWORD_TIMEOUT))?
			.map_err(|_| Error::Message(diagnostic::PASSWORD_LOST))?;
		if let client::AuthResult::Failure { remaining_methods, partial_success } = auth {
			require(!partial_success, diagnostic::PARTIAL)?;
			require(
				remaining_methods.contains(&russh::MethodKind::Password),
				diagnostic::PASSWORD_METHOD,
			)?;
			return Err(Error::Message(diagnostic::PASSWORD));
		}
	} else {
		let key =
			load_secret_key(&jump.identity, None).map_err(|_| Error::Message(diagnostic::KEY_FILE))?;
		require(key.algorithm() == Algorithm::Ed25519, diagnostic::KEY_KIND)?;
		let auth = timeout(
			limit,
			tunnel.authenticate_publickey(&jump.user, PrivateKeyWithHashAlg::new(Arc::new(key), None)),
		)
		.await
		.map_err(|_| Error::Message(diagnostic::KEY_TIMEOUT))?
		.map_err(|_| Error::Message(diagnostic::KEY_LOST))?;
		require(auth.success(), diagnostic::KEY_AUTH)?;
	}
	let channel = timeout(
		limit,
		tunnel.channel_open_direct_tcpip(&target.host, target.port.into(), "127.0.0.1", 0),
	)
	.await
	.map_err(|_| {
		Error::Message(if next_is_jump {
			diagnostic::NEXT_TIMEOUT
		} else {
			diagnostic::DEST_TIMEOUT
		})
	})?
	.map_err(|_| {
		Error::Message(if next_is_jump {
			diagnostic::NEXT
		} else {
			diagnostic::DEST
		})
	})?;
	// The channel owns a session sender until the nested transport closes.
	Ok(Box::new(channel.into_stream()))
}

fn check_auth(user: &str, password: &str) -> Result<()> {
	require(
		!user.is_empty()
			&& valid_user(user)
			&& (1..=255).contains(&password.len())
			&& !password.chars().any(char::is_control),
		"请检查代理用户名和密码",
	)
}

async fn http(
	socket: &mut impl Stream,
	host: &str,
	port: u16,
	auth: Option<(&str, &str)>,
) -> Result<()> {
	let addr = if host.contains(':') {
		format!("[{host}]:{port}")
	} else {
		format!("{host}:{port}")
	};
	{
		let mut request =
			Zeroizing::new(format!("CONNECT {addr} HTTP/1.1\r\nHost: {addr}\r\n").into_bytes());
		if let Some((user, password)) = auth {
			check_auth(user, password)?;
			let mut raw = Zeroizing::new(Vec::with_capacity(user.len() + 1 + password.len()));
			raw.extend_from_slice(user.as_bytes());
			raw.push(b':');
			raw.extend_from_slice(password.as_bytes());
			request.extend_from_slice(b"Proxy-Authorization: Basic ");
			// Allocate the entire header before encoding so no reallocation leaves
			// a copy.
			let start = request.len();
			let end = start + Base64::encoded_len(&raw);
			request.resize(end + 4, 0);
			Base64::encode(&raw, &mut request[start..end])
				.map_err(|_| Error::Message("代理认证编码失败"))?;
			request[end..].copy_from_slice(b"\r\n\r\n");
		} else {
			request.extend_from_slice(b"\r\n");
		}
		socket.write_all(&request).await?;
	}
	// Never consume the SSH identification string following the last CRLF.
	let mut response = Zeroizing::new(Vec::with_capacity(8192));
	while !response.ends_with(b"\r\n\r\n") {
		require(response.len() < 8192, "HTTP 代理响应过长")?;
		response.push(socket.read_u8().await?);
	}
	let status = response
		.split(|&b| b == b'\n')
		.next()
		.unwrap_or_default()
		.strip_suffix(b"\r")
		.ok_or(Error::Message("HTTP 代理响应无效"))?;
	require(
		matches!(status.get(..12), Some(b"HTTP/1.0 200" | b"HTTP/1.1 200"))
			&& matches!(status.get(12), None | Some(b' '))
			&& !status.iter().any(u8::is_ascii_control),
		"HTTP 代理未接受 CONNECT 请求",
	)
}

async fn socks5(
	socket: &mut impl Stream,
	host: &str,
	port: u16,
	auth: Option<(&str, &str)>,
) -> Result<()> {
	if let Some((user, password)) = auth {
		check_auth(user, password)?;
		// Offer only RFC 1929. Never accept anonymous access in this mode.
		socket.write_all(&[5, 1, 2]).await?;
		require(socket.read_u16().await? == 0x0502, "SOCKS5 代理未选择用户名密码认证")?;
		{
			let mut packet = Zeroizing::new(Vec::with_capacity(3 + user.len() + password.len()));
			packet.extend([1, user.len() as u8]);
			packet.extend_from_slice(user.as_bytes());
			packet.push(password.len() as u8);
			packet.extend_from_slice(password.as_bytes());
			socket.write_all(&packet).await?;
		}
		require(socket.read_u16().await? == 0x0100, "SOCKS5 代理认证失败")?;
	} else {
		socket.write_all(&[5, 1, 0]).await?;
		require(socket.read_u16().await? == 0x0500, "SOCKS5 代理不支持免认证连接")?;
	}
	let mut request = vec![5, 1, 0];
	match host.parse() {
		Ok(IpAddr::V4(ip)) => {
			request.push(1);
			request.extend(ip.octets());
		},
		Ok(IpAddr::V6(ip)) => {
			request.push(4);
			request.extend(ip.octets());
		},
		Err(_) => {
			request.extend([3, host.len() as u8]);
			request.extend(host.as_bytes());
		},
	}
	request.extend(port.to_be_bytes());
	socket.write_all(&request).await?;
	let mut header = [0; 4];
	socket.read_exact(&mut header).await?;
	require(header[..3] == [5, 0, 0], "SOCKS5 代理未接受 CONNECT 请求")?;
	let len = match header[3] {
		1 => 4,
		4 => 16,
		3 => usize::from(socket.read_u8().await?),
		_ => 0,
	};
	require(len > 0, "SOCKS5 代理响应无效")?;
	socket.read_exact(&mut [0; 257][..len + 2]).await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use serde_json::json;
	use tokio::io::duplex;

	use super::*;

	#[test]
	fn proxy_user_defaults_to_anonymous_and_limits_wire_bytes() {
		let legacy = json!({"kind":"http","host":"localhost","port":8080});
		let proxy: Proxy = serde_json::from_value(legacy.clone()).unwrap();
		assert!(proxy.user.is_empty() && valid_user(&proxy.user));
		assert_eq!(serde_json::to_value(proxy).unwrap(), legacy);
		assert!(valid_user(&"例".repeat(85)));
		assert!(valid_user("one two"));
		for bad in [" name", "name\u{3000}", "u:p", "a\nb", "a\u{7f}", &"例".repeat(86)] {
			assert!(!valid_user(bad));
		}
	}

	#[tokio::test]
	async fn basic_is_sent_once_and_proxy_errors_are_redacted() {
		for status in ["200 OK", "407 mock:42 dTptb2NrOjQy"] {
			let (mut socket, mut peer) = duplex(1024);
			peer
				.write_all(format!("HTTP/1.1 {status}\r\n\r\nSSH").as_bytes())
				.await
				.unwrap();
			peer.shutdown().await.unwrap();
			let result = http(&mut socket, "::1", 22, Some(("u", "mock:42"))).await;
			if status.starts_with("200") {
				result.unwrap();
				let mut banner = [0; 3];
				socket.read_exact(&mut banner).await.unwrap();
				assert_eq!(&banner, b"SSH");
			} else {
				let error = result.unwrap_err().to_string();
				assert!(!error.contains("mock:42") && !error.contains("dTptb2NrOjQy"));
			}
			drop(socket);
			let mut request = Vec::new();
			peer.read_to_end(&mut request).await.unwrap();
			assert_eq!(request, b"CONNECT [::1]:22 HTTP/1.1\r\nHost: [::1]:22\r\nProxy-Authorization: Basic dTptb2NrOjQy\r\n\r\n");
		}
	}

	#[tokio::test]
	async fn socks_only_connects_after_rfc1929_success() {
		for (reply, selected, accepted) in [
			(&b"\x05\x00"[..], false, false),
			(b"\x05\xff", false, false),
			(b"\x05\x02\x01\x01", true, false),
			(b"\x05\x02\x02\x00", true, false),
			(b"\x05\x02\x01\x00\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x16", true, true),
		] {
			let (mut socket, mut peer) = duplex(1024);
			peer.write_all(reply).await.unwrap();
			peer.shutdown().await.unwrap();
			let result = socks5(&mut socket, "127.0.0.1", 22, Some(("é", "例"))).await;
			assert_eq!(result.is_ok(), accepted);
			drop(socket);
			let mut request = Vec::new();
			peer.read_to_end(&mut request).await.unwrap();
			let mut expected = vec![5, 1, 2];
			if selected {
				expected.extend_from_slice("\x01\x02é\x03例".as_bytes());
			}
			if accepted {
				expected.extend([5, 1, 0, 1, 127, 0, 0, 1, 0, 22]);
			}
			assert_eq!(request, expected);
		}
	}

	#[tokio::test]
	async fn invalid_credentials_never_start_anonymous_handshake() {
		assert!(check_auth("user", &"x".repeat(255)).is_ok());
		for pair in [("", "mock"), ("u:p", "mock"), ("u", ""), ("u", "a\rb"), ("u", &"x".repeat(256))]
		{
			let (mut socket, mut peer) = duplex(2048);
			peer.shutdown().await.unwrap();
			assert!(http(&mut socket, "::1", 22, Some(pair)).await.is_err());
			assert!(socks5(&mut socket, "::1", 22, Some(pair)).await.is_err());
			drop(socket);
			assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
		}
	}

	#[tokio::test]
	async fn connect_keeps_immediate_ssh_banner_and_brackets_ipv6() {
		let (mut socket, mut peer) = duplex(512);
		peer
			.write_all(b"HTTP/1.1 200 OK\r\nX-Test: OK\r\n\r\nSSH-2.0")
			.await
			.unwrap();
		http(&mut socket, "::1", 2222, None).await.unwrap();
		let expected = b"CONNECT [::1]:2222 HTTP/1.1\r\nHost: [::1]:2222\r\n\r\n";
		let mut request = vec![0; expected.len()];
		peer.read_exact(&mut request).await.unwrap();
		assert_eq!(request, expected);
		let mut banner = [0; 7];
		socket.read_exact(&mut banner).await.unwrap();
		assert_eq!(&banner, b"SSH-2.0");
	}

	#[tokio::test]
	async fn socks_delegates_dns_and_consumes_exactly_the_reply() {
		let (mut socket, mut peer) = duplex(512);
		peer
			.write_all(b"\x05\x00\x05\x00\x00\x03\x03abc\x00\x16SSH")
			.await
			.unwrap();
		socks5(&mut socket, "board.invalid", 22, None)
			.await
			.unwrap();
		let expected = b"\x05\x01\x00\x05\x01\x00\x03\x0dboard.invalid\x00\x16";
		let mut request = vec![0; expected.len()];
		peer.read_exact(&mut request).await.unwrap();
		assert_eq!(request, expected);
		let mut banner = [0; 3];
		socket.read_exact(&mut banner).await.unwrap();
		assert_eq!(&banner, b"SSH");
	}

	#[tokio::test]
	async fn proxies_reject_wrong_status_auth_and_truncated_replies() {
		for response in ["HTTP/1.1 407 Auth", "HTTP/1.0 2000", "HTTP/1.1 200\rInvalid"] {
			let (mut socket, mut peer) = duplex(512);
			peer
				.write_all(format!("{response}\r\n\r\n").as_bytes())
				.await
				.unwrap();
			assert!(http(&mut socket, "board.invalid", 22, None).await.is_err());
		}
		for response in [&b"\x05\x02"[..], b"\x05\x00\x05\x01\x00\x01", b"\x05\x00\x05\x00\x00\x04"] {
			let (mut socket, mut peer) = duplex(512);
			peer.write_all(response).await.unwrap();
			peer.shutdown().await.unwrap();
			assert!(socks5(&mut socket, "::1", 22, None).await.is_err());
		}
	}

	#[test]
	fn two_pinned_hops_are_bounded_and_both_affect_prompt_policy() {
		let pin = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
		let outer = json!({"id":"a","group":"test","host":"outer.invalid","port":22,"user":"u",
			"auth":"password","identity":"","fingerprint":pin});
		let key = std::env::temp_dir().join("unused");
		let mut inner = json!({"id":"b","group":"test","host":"inner.invalid","port":22,"user":"u",
			"identity":key,"fingerprint":pin,"jump":outer});
		let parse = |inner: &serde_json::Value| {
			super::super::parse(&serde_json::to_vec(&[json!({
			"id":"c","group":"test","host":"target.invalid","port":22,"user":"u","identity":key,"jump":inner
		})]).unwrap(),Some("c"))
		};
		let hosts = parse(&inner).unwrap();
		assert!(requires_input(&hosts[0]));
		assert_eq!(jumps(&hosts[0]).map(|h| h.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
		for (field, value) in [
			("id", json!("c")),
			("id", json!("b")),
			("fingerprint", json!("")),
			("remember", json!(true)),
			("proxy", json!({"kind":"http","host":"localhost","port":8080})),
			(
				"jump",
				json!({"id":"d","group":"test","user":"u","host":"other.invalid","port":22,"identity":key,"fingerprint":pin}),
			),
		] {
			let mut rejected = inner.clone();
			rejected["jump"][field] = value;
			assert!(parse(&rejected).is_err(), "{field}");
		}
		inner["jump"]["auth"] = json!("key");
		inner["jump"]["identity"] = json!(key);
		assert!(!requires_input(&parse(&inner).unwrap()[0]));
	}

	#[test]
	fn missing_pin_only_allowed_for_selected_routed_probe() {
		let mut target = json!({"id":"a","group":"test","host":"board.invalid","port":22,"user":"u",
			"auth":"password","identity":""});
		let parse = |host: &serde_json::Value, id: Option<&str>| {
			super::super::parse(&serde_json::to_vec(&[host]).unwrap(), id)
		};
		assert!(parse(&target, Some("a")).is_err());
		target["proxy"] = json!({"kind":"http","host":"localhost","port":8080});
		assert!(parse(&target, Some("a")).is_ok());
		assert!(parse(&target, None).is_err());
		assert!(parse(&target, Some("b")).is_err());
		for bad in ["host\r\nHost: other", "user@host", "127.1", "host/path", "host:22"] {
			target["host"] = json!(bad);
			assert!(parse(&target, Some("a")).is_err());
		}
	}
}
