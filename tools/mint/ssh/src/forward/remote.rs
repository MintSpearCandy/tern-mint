//! SSH global forwarding requests have ordered replies but no cancellation
//! token. Keep one edit in flight, including a late reply. Never recycle
//! a server port: forwarded-tcpip has no binding generation on the wire.
use std::{collections::HashSet, future::poll_fn, task::Poll, time::Duration};

use futures_util::{StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use russh::client;
use tokio::{
	sync::OwnedSemaphorePermit,
	time::{Instant, sleep_until},
};

use super::{Direction, Incoming, LOOPBACK, Pinned, Rule};

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
	Opening,
	Active,
	Stopping,
	Late,
	Unconfirmed,
	Blocked,
}

pub(super) struct Binding {
	pub rule:      Rule,
	pub temporary: bool,
	pub phase:     Phase,
	streams:       FuturesUnordered<LocalBoxFuture<'static, ()>>,
}

impl Binding {
	fn new(rule: Rule, temporary: bool, phase: Phase) -> Self {
		Self { rule, temporary, phase, streams: FuturesUnordered::new() }
	}
}

pub(super) enum Event {
	Opened(u16, Result<u32, russh::Error>),
	Stopped(u16, bool),
	Deadline(u16),
}

#[derive(Default)]
pub(super) struct Server<'a> {
	pub entries: Vec<Binding>,
	used:        HashSet<u16>,
	opening:     Option<LocalBoxFuture<'a, Event>>,
	jobs:        FuturesUnordered<LocalBoxFuture<'a, Event>>,
	deadline:    Option<(u16, Instant)>,
}

const WAIT: Duration = Duration::from_secs(2);

impl<'a> Server<'a> {
	pub fn configured(rules: &[Rule]) -> Self {
		let mut server = Self::default();
		for rule in rules
			.iter()
			.filter(|rule| rule.direction == Direction::Remote)
		{
			server.used.insert(rule.listen);
			server
				.entries
				.push(Binding::new(rule.clone(), false, Phase::Active));
		}
		server
	}

	#[cfg(windows)]
	pub fn begin(
		&mut self,
		session: &'a client::Handle<Pinned>,
		listen: u16,
		destination: Option<u16>,
		locals: usize,
	) -> Result<(), &'static str> {
		if self.opening.is_some() || !self.jobs.is_empty() {
			return Err("pending");
		}
		if listen == 0 || destination == Some(0) {
			return Err("invalid");
		}
		if let Some(port) = destination {
			if self.entries.len() + locals >= 8 {
				return Err("limit");
			}
			if self.used.contains(&listen) {
				return Err("retired");
			}
			if self.used.len() >= 128 {
				return Err("budget");
			}
			self.used.insert(listen);
			let rule = Rule { direction: Direction::Remote, listen, host: LOOPBACK.into(), port };
			self.entries.push(Binding::new(rule, true, Phase::Opening));
			self.opening = Some(Box::pin(async move {
				Event::Opened(listen, session.tcpip_forward(LOOPBACK, u32::from(listen)).await)
			}));
		} else {
			let row = self
				.entries
				.iter_mut()
				.find(|r| r.rule.listen == listen)
				.ok_or("stale")?;
			if !matches!(row.phase, Phase::Active | Phase::Blocked) {
				return Err("pending");
			}
			// Cut off access before the network round trip. A refused
			// cancellation must never silently re-enable this destination.
			row.phase = Phase::Stopping;
			row.streams.clear();
			self.jobs.push(Self::cancellation(session, listen));
		}
		self.deadline = Some((listen, Instant::now() + WAIT));
		Ok(())
	}

	fn cancellation(session: &'a client::Handle<Pinned>, listen: u16) -> LocalBoxFuture<'a, Event> {
		Box::pin(async move {
			Event::Stopped(
				listen,
				session
					.cancel_tcpip_forward(LOOPBACK, u32::from(listen))
					.await
					.is_ok(),
			)
		})
	}

	pub async fn next(&mut self) -> Event {
		let deadline = async {
			let Some((listen, at)) = self.deadline else {
				return std::future::pending().await;
			};
			sleep_until(at).await;
			Event::Deadline(listen)
		};
		tokio::select! {
			biased;
			event = deadline => event,
			event = poll_fn(|cx| {
				for row in &mut self.entries {
					while let Poll::Ready(Some(())) = row.streams.poll_next_unpin(cx) {}
				}
				if let Some(open) = self.opening.as_mut()
					&& let Poll::Ready(event) = open.as_mut().poll(cx)
				{
					self.opening = None;
					return Poll::Ready(event);
				}
				match self.jobs.poll_next_unpin(cx) {
					Poll::Ready(Some(event)) => Poll::Ready(event),
					_ => Poll::Pending,
				}
			}) => event,
		}
	}

	pub fn resolve(
		&mut self,
		session: &'a client::Handle<Pinned>,
		event: Event,
	) -> Option<&'static str> {
		let port = match event {
			Event::Opened(p, _) | Event::Stopped(p, _) | Event::Deadline(p) => p,
		};
		let index = self.entries.iter().position(|r| r.rule.listen == port)?;
		let row = &mut self.entries[index];
		let expired = self
			.deadline
			.take_if(|(listen, _)| *listen == port)
			.is_some_and(|(_, at)| Instant::now() >= at);
		match event {
			Event::Deadline(_) => {
				row.phase = if row.phase == Phase::Opening {
					Phase::Late
				} else {
					Phase::Unconfirmed
				};
			},
			Event::Opened(_, Ok(bound))
				if !expired
					&& row.phase == Phase::Opening
					&& (bound == 0 || bound == u32::from(port)) =>
			{
				row.phase = Phase::Active;
			},
			Event::Opened(_, Ok(_)) => {
				// Never activate a late response. Only cancel the requested
				// port, never another number supplied by the server.
				row.phase = Phase::Unconfirmed;
				self.jobs.push(Self::cancellation(session, port));
				return Some("rollback");
			},
			Event::Opened(_, Err(_)) => {
				self.entries.remove(index);
				return Some("refused");
			},
			Event::Stopped(_, true) => {
				self.entries.remove(index);
			},
			Event::Stopped(_, false) => {
				row.phase = Phase::Blocked;
			},
		}
		None
	}

	pub fn offer(
		&self,
		request: Incoming,
		limit: Duration,
		slot: OwnedSemaphorePermit,
		owner_alive: bool,
	) {
		if let Some(row) = self.entries.iter().find(|r| {
			r.phase == Phase::Active && r.rule.listen == request.port && (!r.temporary || owner_alive)
		}) {
			row.streams
				.push(Box::pin(super::remote(row.rule.clone(), request, limit, slot)));
		}
	}

	#[cfg(windows)]
	pub fn owner_lost(&mut self, session: &'a client::Handle<Pinned>) {
		self.deadline = None;
		for row in &mut self.entries {
			if row.temporary {
				row.streams.clear();
				match row.phase {
					Phase::Opening => row.phase = Phase::Late,
					Phase::Active => {
						row.phase = Phase::Stopping;
						self.jobs.push(Self::cancellation(session, row.rule.listen));
					},
					_ => {},
				}
			}
		}
	}

	pub async fn shutdown(mut self, session: &'a client::Handle<Pinned>) {
		// Never initiate an unsent open during shutdown. An open that
		// already reached the SSH sender precedes our cancel on the wire.
		self.opening = None;
		for row in self.entries.drain(..) {
			if !matches!(row.phase, Phase::Stopping | Phase::Unconfirmed) {
				self.jobs.push(Self::cancellation(session, row.rule.listen));
			}
		}
		let finish = async {
			let mut confirmed = true;
			while let Some(event) = self.jobs.next().await {
				confirmed &= matches!(event, Event::Stopped(_, true));
			}
			confirmed
		};
		if !matches!(tokio::time::timeout(WAIT, finish).await, Ok(true)) {
			eprintln!(
				"部分远程监听未确认停止。本机转发已断开，关闭此连接的文件视图即可结束 SSH 连接。"
			);
		}
	}
}
