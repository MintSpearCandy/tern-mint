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

pub(super) fn capacity(locals: &[Bound<'_>], remote: usize) -> bool {
	remote + locals.iter().map(|l| l.streams.len()).sum::<usize>() < super::MAX_CONNECTIONS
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
mod edit {
	use std::net::Ipv4Addr;

	use serde::Deserialize;
	use serde_json::{Value, json};
	use tokio::net::TcpSocket;

	use super::{Bound, Rule};
	use crate::forward::{Direction, route};

	#[derive(Deserialize)]
	#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
	pub(crate) enum Change {
		List,
		Set { revision: u64, previous: Option<u16>, listen: u16, host: String, port: u16 },
		Stop { revision: u64, listen: u16 },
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
					// Preserve the bind. Existing channels must not survive
					// a change of destination.
					locals[i].streams.clear();
					locals[i].rule = rule;
					locals[i].temporary = true;
					return Ok(());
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
		}
		Ok(())
	}

	impl Change {
		pub(in crate::forward) fn apply(
			self,
			locals: &mut Vec<Bound<'_>>,
			configured: &[Rule],
			revision: &mut u64,
		) -> Value {
			let remotes = || {
				configured
					.iter()
					.filter(|r| r.direction == Direction::Remote)
			};
			let editing = !matches!(self, Self::List);
			let error = update(locals, remotes().count(), self, *revision).err();
			if editing && error.is_none() {
				*revision += 1;
			}
			let mut rules = Vec::new();
			for l in locals {
				rules.push(json!({"rule":l.rule,"temporary":l.temporary}));
			}
			for r in remotes() {
				rules.push(json!({"rule":r,"temporary":false}));
			}
			json!({"event":"forwards","version":1,"revision":*revision,"rules":rules,"error":error})
		}
	}

	#[cfg(test)]
	mod tests {
		use super::*;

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
			let reply = stop.apply(&mut Vec::new(), &[remote], &mut revision);
			assert_eq!(reply["error"], "stale");
			assert_eq!(reply["rules"][0]["rule"]["direction"], "remote");
			assert_eq!(revision, 1);
		}
	}
}
