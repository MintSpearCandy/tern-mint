//! Local listeners own their relay futures. Dropping one rule closes just
//! that listener and its in-flight connections, including channel opens.
use std::{future::poll_fn, io, net::SocketAddr, task::Poll};

use futures_util::{StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use tokio::net::{TcpListener, TcpStream};

use super::Rule;

pub(super) struct Bound<'a> {
	pub rule:      Rule,
	listener:      TcpListener,
	pub temporary: bool,
	pub streams:   FuturesUnordered<LocalBoxFuture<'a, ()>>,
}

impl Bound<'_> {
	pub(super) fn new(rule: Rule, listener: TcpListener, temporary: bool) -> Self {
		Self { rule, listener, temporary, streams: FuturesUnordered::new() }
	}
}

/// At most eight sockets. Register every live relay's waker even when a
/// listener has a continuous stream of new connections.
pub(super) async fn accept(
	locals: &mut [Bound<'_>],
	cursor: usize,
) -> (usize, io::Result<(TcpStream, SocketAddr)>) {
	poll_fn(|cx| {
		for local in locals.iter_mut() {
			while let Poll::Ready(Some(())) = local.streams.poll_next_unpin(cx) {}
		}
		for i in 0..locals.len() {
			let index = (i + cursor) % locals.len();
			if let Poll::Ready(socket) = locals[index].listener.poll_accept(cx) {
				return Poll::Ready((index, socket));
			}
		}
		Poll::Pending
	})
	.await
}

#[cfg(windows)]
pub(crate) use edit::Change;
#[cfg(windows)]
pub(super) use edit::submit;

#[cfg(windows)]
mod edit {
	use std::net::Ipv4Addr;

	use serde::Deserialize;
	use serde_json::{Value, json};
	use tokio::net::TcpSocket;

	use super::{Bound, Rule};
	use crate::{
		Pinned,
		channel::forwarding::Input,
		forward::{Direction, remote::Server, route},
	};

	#[derive(Deserialize)]
	#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
	pub(crate) enum Change {
		List,
		Set { revision: u64, previous: Option<u16>, listen: u16, host: String, port: u16 },
		Stop { revision: u64, listen: u16 },
		Start { revision: u64, listen: u16, port: u16 },
		Revoke { revision: u64, listen: u16 },
	}

	/// Local edits reply here. Remote edits keep their reply until an ACK
	/// or the user-visible deadline, without stalling the shell.
	pub(in crate::forward) fn submit<'a>(
		input: Input,
		session: &'a russh::client::Handle<Pinned>,
		locals: &mut Vec<Bound<'_>>,
		server: &mut Server<'a>,
		revision: &mut u64,
	) -> Option<tokio::sync::oneshot::Sender<Value>> {
		if !input.authorized() {
			return None;
		}
		let (expected, listen, port) = match input.change {
			Change::Start { revision, listen, port } => (revision, listen, Some(port)),
			Change::Revoke { revision, listen } => (revision, listen, None),
			other => {
				let _ = input.reply.send(other.apply(locals, server, revision));
				return None;
			},
		};
		let request = if expected != *revision || *revision == u64::MAX {
			Err("stale")
		} else {
			server.begin(session, listen, port, locals.len())
		};
		if let Err(error) = request {
			let mut snapshot = Change::List.apply(locals, server, revision);
			snapshot["error"] = json!(error);
			let _ = input.reply.send(snapshot);
			return None;
		}
		*revision += 1;
		Some(input.reply)
	}

	fn find(locals: &[Bound<'_>], port: u16) -> Result<usize, &'static str> {
		locals
			.iter()
			.position(|l| l.rule.direction == Direction::Local && l.rule.listen == port)
			.ok_or("stale")
	}

	fn update(
		locals: &mut Vec<Bound<'_>>,
		remotes: usize,
		op: Change,
		current: u64,
	) -> Result<(), &'static str> {
		let rev = match op {
			Change::Set { revision, .. } | Change::Stop { revision, .. } => revision,
			Change::List => return Ok(()),
			_ => return Err("invalid"),
		};
		if rev != current || current == u64::MAX {
			return Err("stale");
		}
		match op {
			Change::Stop { listen, .. } => {
				let i = find(locals, listen)?;
				locals.remove(i);
			},
			Change::Set { previous, listen, host, port, .. } => {
				if listen == 0 || port == 0 || !route::valid_host(&host) {
					return Err("invalid");
				}
				let index = previous.map(|p| find(locals, p)).transpose()?;
				let rule = Rule { direction: Direction::Local, listen, host, port };
				if let Some(i) = index
					&& previous == Some(listen)
				{
					if locals[i].rule.host == rule.host && locals[i].rule.port == rule.port {
						return Err("same");
					}
					// Queued accepts belong to the old destination. Only a
					// fresh bind may serve an edited destination.
					return Err("restart");
				}
				if index.is_none() && locals.len() + remotes >= 8 {
					return Err("limit");
				}
				if locals.iter().any(|l| l.rule.listen == listen) {
					return Err("busy");
				}
				// Bind first so a conflict leaves the old rule and relays intact.
				let socket = TcpSocket::new_v4().map_err(|_| "busy")?;
				socket
					.bind((Ipv4Addr::LOCALHOST, listen).into())
					.map_err(|_| "busy")?;
				let next = Bound::new(rule, socket.listen(128).map_err(|_| "busy")?, true);
				if let Some(i) = index {
					locals[i] = next;
				} else {
					locals.push(next);
				}
			},
			Change::List => {},
			_ => return Err("invalid"),
		}
		Ok(())
	}

	impl Change {
		pub(in crate::forward) fn apply(
			self,
			locals: &mut Vec<Bound<'_>>,
			remotes: &Server<'_>,
			revision: &mut u64,
		) -> Value {
			let editing = !matches!(self, Self::List);
			let error = update(locals, remotes.entries.len(), self, *revision).err();
			if editing && error.is_none() {
				*revision += 1;
			}
			let mut rules = Vec::new();
			for l in locals {
				rules.push(json!({"rule":l.rule,"temporary":l.temporary}));
			}
			for r in &remotes.entries {
				rules.push(json!({"rule":r.rule,"temporary":r.temporary,"phase":r.phase}));
			}
			json!({"event":"forwards","version":1,"remote_control":true,"revision":*revision,"rules":rules,"error":error})
		}
	}

	#[cfg(test)]
	mod tests {
		use super::*;

		#[test]
		fn remote_requests_never_supply_a_bind_address_or_destination_host() {
			let mut start = json!({"op":"start","revision":1,"listen":18080,"port":80});
			assert!(serde_json::from_value::<Change>(start.clone()).is_ok());
			for field in ["host", "bind", "direction", "previous", "password"] {
				start[field] = json!("unexpected");
				assert!(serde_json::from_value::<Change>(start.clone()).is_err());
				start.as_object_mut().unwrap().remove(field);
			}
			start["op"] = json!("revoke");
			assert!(serde_json::from_value::<Change>(start).is_err());
		}

		#[test]
		fn reject_nonlocal_and_overlimit_changes() {
			let mut set = json!({"op":"set","revision":1,"listen":18080,"host":"localhost","port":80});
			let change: Change = serde_json::from_value(set.clone()).unwrap();
			assert_eq!(update(&mut Vec::new(), 8, change, 1), Err("limit"));
			for field in ["bind", "direction", "password", "user"] {
				set[field] = json!("unexpected");
				assert!(serde_json::from_value::<Change>(set.clone()).is_err());
				set.as_object_mut().unwrap().remove(field);
			}
			let mut revision = 1;
			let remote = Rule {
				direction: Direction::Remote,
				listen:    18080,
				host:      "localhost".into(),
				port:      80,
			};
			let stop = Change::Stop { revision, listen: 18080 };
			let reply = stop.apply(&mut Vec::new(), &Server::configured(&[remote]), &mut revision);
			assert_eq!(reply["error"], "stale");
			assert_eq!(reply["rules"][0]["rule"]["direction"], "remote");
			assert_eq!(revision, 1);
		}
	}
}
