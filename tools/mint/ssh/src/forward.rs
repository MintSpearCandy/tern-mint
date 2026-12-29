//! Listener and relay futures are scoped to the foreground shell.
pub(crate) mod live;
mod opening;
mod remote;
mod socks;
use std::{
	collections::HashSet,
	net::{IpAddr, SocketAddr},
	sync::{
		Arc, OnceLock,
		atomic::{AtomicU16, Ordering},
	},
	time::Duration,
};

pub(crate) use opening::managed;
use russh::{Channel, client};
use serde::{Deserialize, Serialize};
use tokio::{
	io::copy_bidirectional,
	net::{TcpListener, TcpStream},
	sync::{OwnedSemaphorePermit, Semaphore, mpsc},
	time::timeout,
};

use super::{Error, Pinned, Result, require, route};

const LOOPBACK: &str = "127.0.0.1";
const MAX_CONNECTIONS: usize = 64;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
enum Direction {
	Local,
	Remote,
	Dynamic,
}

#[derive(Clone, Deserialize, Serialize)]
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

pub struct Ingress {
	tx:     mpsc::Sender<Incoming>,
	active: [AtomicU16; 8],
}

impl Ingress {
	fn publish(&self, server: &remote::Server<'_>) {
		for (index, slot) in self.active.iter().enumerate() {
			let port = server
				.entries
				.get(index)
				.filter(|r| r.phase == remote::Phase::Active)
				.map_or(0, |r| r.rule.listen);
			slot.store(port, Ordering::Release);
		}
	}
}

pub type Gate = Arc<OnceLock<Ingress>>;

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
		&& let Some(input) = gate.get()
		&& input
			.active
			.iter()
			.any(|p| p.load(Ordering::Acquire) == port)
	{
		let _ = input.tx.try_send(Incoming { port, channel, reply });
	}
}

async fn local(
	opens: &mpsc::Sender<opening::Open>,
	slot: OwnedSemaphorePermit,
	rule: Rule,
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
	let dynamic = target.is_some();
	let (host, port) = target.unwrap_or((rule.host, rule.port));
	let open = opening::Open::request(opens, host, port, peer, slot);
	let Ok(Some((mut stream, _slot))) = timeout(limit, open).await else {
		if dynamic {
			let _ = socks::reply(&mut socket, 1).await;
		}
		return;
	};
	if dynamic && socks::reply(&mut socket, 0).await.is_err() {
		return;
	}
	let _ = copy_bidirectional(&mut socket, &mut stream).await;
}

async fn remote(rule: Rule, request: Incoming, limit: Duration, _slot: OwnedSemaphorePermit) {
	let open = TcpStream::connect((rule.host.as_str(), rule.port));
	if let Ok(Ok(mut socket)) = timeout(limit, open).await {
		request.reply.accept().await;
		let _ = copy_bidirectional(&mut socket, &mut request.channel.into_stream()).await;
	}
}

pub async fn shell(
	session: &client::Handle<Pinned>,
	opens: mpsc::Sender<opening::Open>,
	#[cfg(windows)] control: Option<crate::channel::forwarding::Control>,
	host: &crate::Host,
	gate: Gate,
	login: &crate::Login,
	action: impl Future<Output = Result<u8>>,
) -> Result<u8> {
	let rules = &host.forwards;
	let limit = crate::network_limit(host.timeout, 15);
	#[cfg(windows)]
	let mut enabled = control.is_some();
	#[cfg(not(windows))]
	let enabled = false;
	if rules.is_empty() && !enabled {
		return action.await;
	}
	let password = socks::authorize(rules, login).await?;
	#[cfg(windows)]
	let dynamic_ready = password.is_some();
	let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
	let mut listeners = Vec::new();
	let remotes = || rules.iter().filter(|r| r.direction == Direction::Remote);
	for rule in rules.iter().filter(|r| {
		r.direction == Direction::Local || (r.direction == Direction::Dynamic && password.is_some())
	}) {
		let listener = match TcpListener::bind((LOOPBACK, rule.listen)).await {
			Ok(listener) => listener,
			Err(_) if rule.direction == Direction::Dynamic => {
				socks::unavailable(rule.listen, enabled);
				continue;
			},
			Err(_) => return Err(Error::Message("无法监听本地转发端口，请检查端口是否被占用")),
		};
		if rule.direction == Direction::Dynamic {
			println!("SOCKS5 · {LOOPBACK}:{} · mint · 仅本次 SSH 终端有效", rule.listen);
		}
		listeners.push(live::Bound::new(rule.clone(), listener, false));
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
		.set(Ingress { tx, active: Default::default() })
		.map_err(|_| Error::Message("不能重复启用转发"))?;
	let mut server = remote::Server::configured(rules);
	let ingress = gate.get().unwrap();
	ingress.publish(&server);
	#[cfg(windows)]
	let owner = control.as_ref().map(|c| c.owner());
	#[cfg(windows)]
	let mut reply: Option<tokio::sync::oneshot::Sender<serde_json::Value>> = None;
	let mut cursor = 0;
	let mut revision = 1u64;
	#[cfg(windows)]
	let (send, mut edits) = mpsc::channel(1);
	#[cfg(windows)]
	let worker = async move {
		if let Some(control) = control {
			control.run(send).await;
		}
	};
	#[cfg(windows)]
	tokio::pin!(worker);
	tokio::pin!(action);
	let result = loop {
		tokio::select! {
			result = &mut action => break result,
			event = server.next() => {
				let _error = server.resolve(session, event);
				ingress.publish(&server);
				revision = revision.saturating_add(1);
				#[cfg(windows)]
				if let Some(tx) = reply.take() {
					let mut snapshot = live::Change::List.apply(&mut listeners, &server, &mut revision, dynamic_ready);
					snapshot["error"] = serde_json::json!(_error);
					let _ = tx.send(snapshot);
				}
			},
			_update = async {
				#[cfg(windows)]
				{
					tokio::select! {
						input = edits.recv() => input,
						_ = &mut worker => None,
					}
				}
				#[cfg(not(windows))]
				std::future::pending::<()>().await
			}, if enabled => {
				#[cfg(windows)]
				match _update {
					Some(input) => {
						if let Some(tx) = live::submit(input, session, &mut listeners, &mut server, &mut revision, dynamic_ready) {
							ingress.publish(&server);
							reply = Some(tx);
						}
					},
					None => {
						enabled = false;
						reply = None;
						listeners.retain(|l| !l.temporary);
						server.owner_lost(session);
						ingress.publish(&server);
					}
				}
			},
			(index, accepted) = live::accept(&mut listeners, cursor), if !listeners.is_empty() => {
				let (socket, peer) = match accepted {
					Ok(pair) => pair,
					Err(_) => {
						let failed = listeners.remove(index);
						revision = revision.saturating_add(1);
						if failed.rule.direction == Direction::Dynamic {
							socks::unavailable(failed.rule.listen, enabled);
						} else {
							eprintln!("本机转发 127.0.0.1:{} 已停止，请检查监听端口。", failed.rule.listen);
						}
						continue;
					}
				};
				cursor = index + 1;
				if peer.ip().is_loopback() && let Ok(slot) = slots.clone().try_acquire_owned() {
					let bound = &listeners[index];
					let secret = password.as_ref().map(|s| s.as_str());
					let relay = local(&opens, slot, bound.rule.clone(), socket, peer, limit, secret);
					bound.streams.push(Box::pin(relay));
				}
			},
			Some(request) = rx.recv() => {
				if let Ok(slot) = slots.clone().try_acquire_owned() {
					#[cfg(windows)]
					let live = owner.as_ref().is_some_and(|alive| alive());
					#[cfg(not(windows))]
					let live = false;
					server.offer(request, limit, slot, live);
				}
			},
		}
	};
	drop(rx);
	drop(listeners);
	server.shutdown(session).await;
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
