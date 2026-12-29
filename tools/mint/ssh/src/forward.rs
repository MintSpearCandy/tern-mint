//! Listener and relay futures are scoped to the foreground shell.
mod socks;

use std::{
	collections::HashSet,
	net::{IpAddr, SocketAddr},
	sync::{Arc, OnceLock},
	time::Duration,
};

use futures_util::{StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use russh::{Channel, client};
use serde::Deserialize;
use tokio::{
	io::copy_bidirectional,
	net::{TcpListener, TcpStream},
	sync::mpsc,
	time::timeout,
};

use super::{Error, Pinned, Result, require, route};

const LOOPBACK: &str = "127.0.0.1";
const MAX_CONNECTIONS: usize = 64;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
enum Direction {
	Local,
	Remote,
	Dynamic,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
	direction: Direction,
	listen:    u16,
	host:      String,
	port:      u16,
}

pub fn validate(rules: &[Rule]) -> Result<()> {
	require(rules.len() <= 8, "每个 SSH 会话最多设置 8 条转发")?;
	let mut seen = HashSet::new();
	for rule in rules {
		let target = match rule.direction {
			Direction::Dynamic => rule.port == 0 && rule.host.is_empty(),
			_ => rule.port > 0 && route::valid_host(&rule.host),
		};
		require(rule.listen > 0 && target, "请检查转发主机和端口")?;
		require(
			seen.insert((rule.direction == Direction::Remote, rule.listen)),
			"同一端的监听端口不能重复",
		)?;
	}
	Ok(())
}

pub struct Incoming {
	port:    u16,
	channel: Channel<client::Msg>,
	reply:   client::ChannelOpenHandle,
}

pub type Gate = Arc<OnceLock<mpsc::Sender<Incoming>>>;

fn remote_port(address: &str, port: u32, origin: &str) -> Option<u16> {
	if address != LOOPBACK || !origin.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
		return None;
	}
	u16::try_from(port).ok().filter(|&p| p != 0)
}

pub fn offer(
	gate: &Gate,
	address: &str,
	port: u32,
	origin: &str,
	channel: Channel<client::Msg>,
	reply: client::ChannelOpenHandle,
) {
	// Dropping the reply rejects the request. Never wait on an outgoing
	// connection inside the SSH protocol handler.
	if let Some(port) = remote_port(address, port, origin)
		&& let Some(tx) = gate.get()
	{
		let _ = tx.try_send(Incoming { port, channel, reply });
	}
}

async fn accept(
	rule: &Rule,
	listener: TcpListener,
) -> (&Rule, TcpListener, std::io::Result<(TcpStream, SocketAddr)>) {
	let accepted = listener.accept().await;
	(rule, listener, accepted)
}

async fn local(
	session: &client::Handle<Pinned>,
	rule: &Rule,
	mut socket: TcpStream,
	peer: SocketAddr,
	limit: Duration,
	password: Option<&str>,
) {
	let target = if rule.direction == Direction::Dynamic {
		let Some(password) = password else { return };
		let Ok(Ok(target)) =
			timeout(limit.min(Duration::from_secs(10)), socks::request(&mut socket, password)).await
		else {
			return;
		};
		Some(target)
	} else {
		None
	};
	let (host, port) = target
		.as_ref()
		.map_or((&rule.host, rule.port), |(host, port)| (host, *port));
	let open = session.channel_open_direct_tcpip(
		host,
		port.into(),
		peer.ip().to_string(),
		peer.port().into(),
	);
	let Ok(Ok(channel)) = timeout(limit, open).await else {
		if target.is_some() {
			let _ = socks::reply(&mut socket, 1).await;
		}
		return;
	};
	if target.is_some() && socks::reply(&mut socket, 0).await.is_err() {
		return;
	}
	let _ = copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
}

async fn remote(rule: &Rule, request: Incoming, limit: Duration) {
	let open = TcpStream::connect((rule.host.as_str(), rule.port));
	if let Ok(Ok(mut socket)) = timeout(limit, open).await {
		request.reply.accept().await;
		let _ = copy_bidirectional(&mut socket, &mut request.channel.into_stream()).await;
	}
}

pub async fn shell(
	session: &client::Handle<Pinned>,
	rules: &[Rule],
	gate: Gate,
	limit: Duration,
	action: impl Future<Output = Result<u8>>,
) -> Result<u8> {
	if rules.is_empty() {
		return action.await;
	}
	let password = socks::authorize(rules);
	let mut listeners = FuturesUnordered::new();
	let remotes = || rules.iter().filter(|r| r.direction == Direction::Remote);
	for rule in rules.iter().filter(|r| {
		r.direction == Direction::Local || (r.direction == Direction::Dynamic && password.is_some())
	}) {
		let listener = match TcpListener::bind((LOOPBACK, rule.listen)).await {
			Ok(listener) => listener,
			Err(_) if rule.direction == Direction::Dynamic => {
				socks::unavailable(rule.listen);
				continue;
			},
			Err(_) => return Err(Error::Message("无法监听本地转发端口，请检查端口是否被占用")),
		};
		if rule.direction == Direction::Dynamic {
			println!("SOCKS5 · {LOOPBACK}:{} · mint · 仅本次 SSH 终端有效", rule.listen);
		}
		listeners.push(accept(rule, listener));
	}
	// No callbacks can reach a local destination until every request has
	// succeeded. The caller disconnects the session on setup failure.
	timeout(limit, async {
		for rule in remotes() {
			let port = session
				.tcpip_forward(LOOPBACK, rule.listen.into())
				.await
				.map_err(|_| Error::Message("服务器拒绝远程端口转发"))?;
			// For a fixed port a successful SSH reply normally has no payload.
			require(port == 0 || port == u32::from(rule.listen), "远程监听端口与请求不匹配")?;
		}
		Ok::<_, Error>(())
	})
	.await
	.map_err(|_| Error::Message("远程端口转发超时"))??;
	let (tx, mut rx) = mpsc::channel(MAX_CONNECTIONS);
	gate
		.set(tx)
		.map_err(|_| Error::Message("不能重复启用转发"))?;
	let mut relays: FuturesUnordered<LocalBoxFuture<'_, ()>> = FuturesUnordered::new();
	tokio::pin!(action);
	let result = loop {
		tokio::select! {
			result = &mut action => break result,
			Some((rule, listener, accepted)) = listeners.next(), if !listeners.is_empty() => {
				let (socket, peer) = match accepted {
					Ok(pair) => pair,
					Err(_) if rule.direction == Direction::Dynamic => {
						socks::unavailable(rule.listen);
						continue;
					}
					Err(e) => return Err(e.into()),
				};
				listeners.push(accept(rule, listener));
				if peer.ip().is_loopback() && relays.len() < MAX_CONNECTIONS {
					relays.push(Box::pin(local(session, rule, socket, peer, limit, password.as_ref().map(|s| s.as_str()))));
				}
			},
			Some(request) = rx.recv() => {
				if relays.len() < MAX_CONNECTIONS && let Some(rule) = remotes().find(|r| r.listen == request.port) {
					relays.push(Box::pin(remote(rule, request, limit)));
				}
			},
			_ = relays.next(), if !relays.is_empty() => {},
		}
	};
	drop(rx);
	drop(listeners);
	drop(relays);
	let _ = timeout(Duration::from_secs(2), async {
		for rule in remotes() {
			let _ = session
				.cancel_tcpip_forward(LOOPBACK, rule.listen.into())
				.await;
		}
	})
	.await;
	result
}

#[cfg(test)]
mod tests {
	use super::*;

	fn rule(direction: Direction, listen: u16) -> Rule {
		Rule { direction, listen, host: "localhost".to_owned(), port: 8080 }
	}

	#[test]
	fn only_loopback_origin_and_exact_requested_address_are_eligible() {
		assert_eq!(remote_port(LOOPBACK, 8080, "::1"), Some(8080));
		for (address, port, origin) in [
			("0.0.0.0", 8080, LOOPBACK),
			("localhost", 8080, LOOPBACK),
			(LOOPBACK, 0, LOOPBACK),
			(LOOPBACK, 65537, LOOPBACK),
			(LOOPBACK, 8080, "192.0.2.1"),
			(LOOPBACK, 8080, "127.0.0.1.invalid"),
		] {
			assert_eq!(remote_port(address, port, origin), None);
		}
	}

	#[test]
	fn dynamic_ports_require_empty_targets_and_share_the_local_namespace() {
		use Direction::{Dynamic, Local, Remote};
		let dynamic =
			|| Rule { direction: Dynamic, listen: 1080, host: String::new(), port: 0 };
		assert!(validate(&[dynamic(), rule(Remote, 1080)]).is_ok());
		assert!(validate(&[dynamic(), rule(Local, 1080)]).is_err());
		assert!(validate(&[dynamic(), dynamic()]).is_err());
		assert!(validate(&[rule(Dynamic, 1080)]).is_err());
		assert!(validate(&[Rule { listen: 0, ..dynamic() }]).is_err());
	}

	#[test]
	fn listeners_are_unique_per_side_and_bounded() {
		use Direction::{Local, Remote};
		assert!(validate(&[rule(Local, 80), rule(Remote, 80)]).is_ok());
		assert!(validate(&[rule(Remote, 80), rule(Remote, 80)]).is_err());
		assert!(validate(&[rule(Local, 0)]).is_err());
		let rules: Vec<_> = (1..=9).map(|port| rule(Local, port)).collect();
		assert!(validate(&rules[..8]).is_ok());
		assert!(validate(&rules).is_err());
	}
}
