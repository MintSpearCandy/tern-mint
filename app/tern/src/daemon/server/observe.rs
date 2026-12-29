//! One PTY mirror per observed program. The daemon owns all mutations so a
//! replay registration and its live boundary are atomic. No worker, output
//! callbacks, writes to the PTY or per-reader queue on the hot path.
use std::{
	collections::VecDeque,
	time::{Duration, Instant},
};

use bytes::Bytes;
use stencil_hash::HashMap;

use super::{
	ClientKind, Daemon, Reply,
	wire::{self, Observation},
};

const WINDOW: usize = 256 * 1024;
const PAGE: usize = 32 * 1024;
const SOURCES: usize = 32;
const READERS: usize = 64;
// A blocked stdout must not pin a drained generation indefinitely.
const STALL: Duration = Duration::from_secs(120);
const CLOSED: &str = "Observation expired. Select a live terminal again.";
const FULL: &str = "Too many terminal observers.";

/// Sources are keyed by generation. A slow reader can drain a closed
/// program even after a replacement starts in the same pane.
#[derive(Default)]
pub(super) struct Streams {
	next:    u64,
	active:  HashMap<u64, u64>,
	sources: HashMap<u64, Source>,
	readers: HashMap<u64, Cursor>,
}

#[derive(Default)]
struct Source {
	bytes: VecDeque<u8>,
	tail:  u64,
	users: usize,
}

struct Cursor {
	sink:       u64,
	last:       Instant,
	pane:       u64,
	generation: u64,
	next:       u64,
	live:       u64,
}

impl Streams {
	pub(super) fn watches(&self, pane: u64) -> bool {
		!self.active.is_empty() && self.active.contains_key(&pane)
	}

	pub(super) fn publish(&mut self, pane: u64, bytes: &[u8]) {
		let Some(id) = self.active.get(&pane) else {
			return;
		};
		let s = self.sources.get_mut(id).expect("active source");
		s.tail += bytes.len() as u64;
		if s.bytes.capacity() == 0 && !bytes.is_empty() {
			s.bytes.reserve_exact(WINDOW);
		}
		let keep = &bytes[bytes.len().saturating_sub(WINDOW)..];
		let trim = (s.bytes.len() + keep.len()).saturating_sub(WINDOW);
		s.bytes.drain(..trim);
		s.bytes.extend(keep);
	}

	pub(super) fn end(&mut self, pane: u64) {
		self.active.remove(&pane);
	}

	pub(super) fn expire(&mut self, now: Instant) {
		let expired = self
			.readers
			.iter()
			.filter_map(|(&id, c)| (now.saturating_duration_since(c.last) >= STALL).then_some(id))
			.collect::<Vec<_>>();
		for client in expired {
			self.leave(client);
		}
	}

	pub(super) fn leave(&mut self, client: u64) {
		if let Some(c) = self.readers.remove(&client) {
			let source = self.sources.get_mut(&c.generation).expect("reader source");
			source.users -= 1;
			if source.users == 0 {
				self.sources.remove(&c.generation);
				if self.active.get(&c.pane) == Some(&c.generation) {
					self.end(c.pane);
				}
			}
		}
	}

	// A follows B and B follows A would feed each CLI's output back
	// forever. Check locally known edges only at registration. A claimed
	// sink is never used for authorization or to address a terminal.
	fn loops_back(&self, pane: u64, sink: u64) -> bool {
		if sink == 0 {
			return false;
		}
		let mut downstream = vec![sink];
		let mut i = 0;
		while let Some(&next) = downstream.get(i) {
			if next == pane {
				return true;
			}
			i += 1;
			for c in self.readers.values() {
				if c.pane == next
					&& self.active.get(&next) == Some(&c.generation)
					&& c.sink != 0
					&& !downstream.contains(&c.sink)
				{
					downstream.push(c.sink);
				}
			}
		}
		false
	}

	fn start(
		&mut self,
		client: u64,
		pane: u64,
		replay: bool,
		sink: u64,
	) -> Result<(), &'static str> {
		if self.loops_back(pane, sink) {
			return Err("This observer would send output back to its source.");
		}
		if self.readers.contains_key(&client) {
			return Err("Already observing a terminal.");
		}
		if self.readers.len() >= READERS {
			return Err(FULL);
		}
		let generation = if let Some(&id) = self.active.get(&pane) {
			id
		} else {
			if self.sources.len() >= SOURCES {
				return Err(FULL);
			}
			self.next += 1;
			self.active.insert(pane, self.next);
			self.next
		};
		let source = self.sources.entry(generation).or_default();
		source.users += 1;
		let live = source.tail;
		self.readers.insert(client, Cursor {
			sink,
			last: Instant::now(),
			pane,
			generation,
			next: if replay { 0 } else { live },
			live,
		});
		Ok(())
	}

	fn pull(&mut self, client: u64, pane: u64) -> Result<Observation, &'static str> {
		let c = self
			.readers
			.get_mut(&client)
			.filter(|c| c.pane == pane)
			.ok_or(CLOSED)?;
		c.last = Instant::now();
		let generation = c.generation;
		let s = &self.sources[&generation];
		let cursor = c.next;
		let floor = s.tail - s.bytes.len() as u64;
		let offset = cursor.max(floor);
		let until = if offset < c.live { c.live } else { s.tail };
		c.next = until.min(offset + PAGE as u64);
		let start = (offset - floor) as usize;
		let len = (c.next - offset) as usize;
		// Copy just this page, even at the wrap. No make_contiguous rotation.
		let data = if len == 0 {
			Bytes::new()
		} else {
			let (a, b) = s.bytes.as_slices();
			if start >= a.len() {
				Bytes::copy_from_slice(&b[start - a.len()..start - a.len() + len])
			} else if start + len <= a.len() {
				Bytes::copy_from_slice(&a[start..start + len])
			} else {
				let mut page = Vec::with_capacity(len);
				page.extend_from_slice(&a[start..]);
				page.extend_from_slice(&b[..len - page.len()]);
				Bytes::from(page)
			}
		};
		let ended = self.active.get(&pane) != Some(&generation) && c.next == s.tail;
		let page =
			Observation { generation, cursor, offset, live: c.live, tail: s.tail, data, ended };
		if ended {
			self.leave(client)
		}
		Ok(page)
	}
}

impl Daemon {
	pub(super) fn observe_raw(&self, from: u64, id: u64, pane: u64) {
		let ticket = self.raw_ticket(from, pane);
		let reply = match ticket {
			Some((pid, ticket)) => Reply::RawGrant { id, pid, ticket },
			None => {
				Reply::Error { id, error: stencil_i18n::tr!("daemon.cli.raw_unavailable").into_owned() }
			},
		};
		self.send(from, &reply);
	}

	#[cfg(not(windows))]
	fn raw_ticket(&self, _: u64, _: u64) -> Option<(u32, String)> {
		None
	}

	#[cfg(windows)]
	fn raw_ticket(&self, from: u64, pane: u64) -> Option<(u32, String)> {
		let c = self.clients.get(&from)?;
		let reader = c.conn.pid.filter(|&p| p != 0)?;
		if !self.is_native_local(from)
			|| !c.conn.ready
			|| c.conn.kind != ClientKind::Cli
			|| c.conn.version < wire::RAW_LEVEL
			|| c.key.every
		{
			return None;
		}
		let p = self.panes.get(&pane)?;
		if !c.key.sees(&p.window)
			|| !p.open
			|| p.exited.is_some()
			|| !p.sleep.is_awake()
			|| p.plugin.is_some()
			|| p.shadow.is_some()
			|| p.cc.is_some()
			|| p.password_input()
			|| p.term.output_closed()
		{
			return None;
		}
		let pid = p.term.child_pid()?;
		let ticket = self.groups.rx_ticket(pane, &p.program, pid, reader)?;
		Some((pid, ticket))
	}

	pub(super) fn observe(
		&mut self,
		from: u64,
		id: u64,
		pane: u64,
		start: bool,
		replay: bool,
		sink: u64,
	) {
		let result = self.observe_page(from, pane, start, replay, sink);
		let reply = match result {
			Ok(page) => Reply::Observed { id, page },
			Err(error) => Reply::Error { id, error },
		};
		self.send(from, &reply);
	}

	fn observe_page(
		&mut self,
		from: u64,
		pane: u64,
		start: bool,
		replay: bool,
		sink: u64,
	) -> Result<Observation, String> {
		// The daemon stamps every network hello as Remote regardless of
		// its claimed role. An observer has no window, focus or input lease.
		let client = self
			.clients
			.get(&from)
			.filter(|c| {
				c.native_local()
					&& c.conn.ready
					&& c.conn.kind == ClientKind::Cli
					&& c.conn.version >= wire::OBSERVE_LEVEL
					&& !c.key.every
			})
			.ok_or_else(|| {
				stencil_i18n::tr!("daemon.cli.observe_client", level = wire::OBSERVE_LEVEL)
			})?;
		if start {
			self
				.panes
				.get(&pane)
				.filter(|p| {
					client.key.sees(&p.window)
						&& p.open
						&& p.exited.is_none()
						&& p.sleep.is_awake()
						&& p.plugin.is_none()
						&& p.shadow.is_none()
						&& p.cc.is_none()
						&& !p.password_input()
				})
				.ok_or("Select a live local terminal outside password entry.")?;
			self.streams.start(from, pane, replay, sink)?;
		}
		self.streams.pull(from, pane).map_err(Into::into)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::daemon::server::{
		Note, Request, Store, channel,
		tests::{fed_pane, heard, join, written},
	};

	#[test]
	fn observe_distinct_cursors_wrap_and_atomic_replay() {
		let mut s = Streams::default();
		s.publish(5, b"not saved");
		assert!(s.sources.is_empty());
		s.start(1, 5, false, 0).unwrap();
		s.start(2, 5, false, 0).unwrap();
		let mut all = Vec::new();
		for i in 0..21 {
			let chunk = vec![i; PAGE - 17];
			all.extend_from_slice(&chunk);
			s.publish(5, &chunk);
			let page = s.pull(1, 5).unwrap();
			assert_eq!(page.cursor, page.offset);
			assert_eq!(page.data, chunk);
		}
		s.start(3, 5, true, 0).unwrap();
		s.start(4, 5, false, 0).unwrap();
		let h = all.len();
		s.publish(5, b"now");
		assert_eq!(s.pull(4, 5).unwrap().data, &b"now"[..]);
		let mut replay = Vec::new();
		let slow = s.pull(2, 5).unwrap();
		assert_eq!((slow.cursor, slow.offset), (0, (h + 3 - WINDOW) as u64));
		for n in 0..WINDOW / PAGE {
			let p = s.pull(3, 5).unwrap();
			assert_eq!(p.live, h as u64);
			if n == 0 {
				assert_eq!(p.data, slow.data);
				assert_eq!(p.offset, slow.offset);
			} else {
				assert_eq!(p.cursor, p.offset);
			}
			replay.extend_from_slice(&p.data);
		}
		assert_eq!(replay, all[h + 3 - WINDOW..]);
		let live = s.pull(3, 5).unwrap();
		assert_eq!(live.live, live.offset);
		assert_eq!(live.data, &b"now"[..]);
		assert_eq!(s.sources.len(), 1);
		assert!(
			s.sources
				.values()
				.all(|source| source.bytes.capacity() <= WINDOW)
		);
	}

	#[test]
	fn observe_final_gap_survives_replacement_and_drops_the_last_reference() {
		let mut s = Streams::default();
		s.start(20, 9, false, 0).unwrap();
		assert!(s.start(20, 8, false, 0).is_err());
		assert!(s.pull(20, 8).is_err());
		s.publish(9, &vec![b'a'; WINDOW * 4]);
		s.end(9);
		s.start(21, 9, true, 0).unwrap();
		s.publish(9, b"new");
		let new = s.pull(21, 9).unwrap();
		assert_eq!(new.data, &b"new"[..]);
		for i in 1..=WINDOW / PAGE {
			let p = s.pull(20, 9).unwrap();
			assert_ne!(p.generation, new.generation);
			if i == 1 {
				assert_eq!(p.offset, (WINDOW * 3) as u64);
			}
			assert_eq!(p.data.len(), PAGE);
			assert!(p.data.iter().all(|&b| b == b'a'));
			assert_eq!(p.ended, i == WINDOW / PAGE);
		}
		assert!(s.pull(20, 9).is_err());
		assert!(s.watches(9));
		s.leave(21);
		assert!(!s.watches(9));
		assert!(s.sources.is_empty() && s.readers.is_empty());
	}

	#[test]
	fn observe_idle_expiry_releases_an_ended_source_even_when_stdout_is_blocked() {
		let mut s = Streams::default();
		s.start(10, 7, false, 0).unwrap();
		s.publish(7, b"end");
		s.end(7);
		let now = Instant::now();
		s.expire(now);
		assert_eq!(s.sources.len(), 1);
		s.expire(now + STALL);
		assert!(s.sources.is_empty());
		assert_eq!(s.pull(10, 7), Err(CLOSED));
	}

	#[test]
	fn observe_feedback_loops_are_rejected_before_allocating() {
		let mut s = Streams::default();
		assert!(s.start(1, 1, false, 1).is_err());
		s.start(1, 1, false, 2).unwrap();
		s.start(2, 2, true, 3).unwrap();
		s.start(3, 1, false, 4).unwrap();
		assert!(s.start(4, 2, false, 1).is_err());
		assert!(s.start(4, 3, false, 1).is_err());
		assert_eq!((s.sources.len(), s.readers.len()), (2, 3));
		// The drained cursor for 2 no longer relays live bytes to 3.
		s.end(2);
		s.start(4, 3, false, 1).unwrap();
		s.leave(1);
		s.start(5, 2, false, 1).unwrap();
	}

	#[test]
	fn observe_bounds_include_stalled_closed_readers() {
		let mut s = Streams::default();
		for i in 0..SOURCES as u64 {
			s.start(i, 7, false, 0).unwrap();
			s.end(7);
		}
		assert_eq!(s.start(88, 7, false, 0), Err(FULL));
		for i in 0..SOURCES as u64 {
			s.leave(i);
		}
		for i in 0..READERS as u64 {
			s.start(i, 7, false, 0).unwrap();
		}
		assert_eq!(s.start(88, 7, false, 0), Err(FULL));
		assert_eq!(s.sources.len(), 1);
	}

	#[test]
	fn observe_local_only_authorization_and_no_crossing_the_pane_instance() {
		let (_wake, notes) = channel().unwrap();
		let mut daemon = Daemon::new(std::path::Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		fed_pane(&mut daemon, 8, "other");
		let mut connect = |id, remote: bool, version| {
			let rx = join(&mut daemon, id);
			daemon.request(id, Request::Hello {
				version,
				identity: remote.then(|| daemon.local.clone()),
				kind: ClientKind::Cli,
				window: String::new(),
				fresh: false,
				every: false,
				native: !remote,
			});
			heard(&rx);
			rx
		};
		let client = connect(1, false, wire::VERSION);
		let remote = connect(2, true, wire::VERSION);
		let old = connect(3, false, wire::OBSERVE_LEVEL - 1);
		let relay = join(&mut daemon, 4);
		daemon.request(4, Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Cli,
			window:   String::new(),
			fresh:    false,
			every:    false,
			native:   false,
		});
		assert!(
			heard(&relay)
				.iter()
				.any(|r| matches!(r, Reply::Welcome { mint_input: false, .. }))
		);
		let request = |daemon: &mut Daemon, id, pane, start| {
			daemon.request(id, Request::Observe { id: 27, pane, start, replay: true, sink: 0 });
		};
		for (id, pane, rx) in
			[(2, 7, &remote), (3, 7, &old), (4, 7, &relay), (1, 8, &client), (1, 42, &client)]
		{
			request(&mut daemon, id, pane, true);
			assert!(
				heard(rx)
					.iter()
					.any(|r| matches!(r, Reply::Error { id: 27, .. }))
			);
		}
		written(&mut daemon, 7, b"before");
		request(&mut daemon, 1, 7, true);
		assert!(
			heard(&client)
				.iter()
				.any(|r| matches!(r, Reply::Observed { page, .. } if page.data.is_empty()))
		);
		written(&mut daemon, 7, b"one");
		written(&mut daemon, 8, b"other");
		daemon.drop_pane(7);
		fed_pane(&mut daemon, 7, "");
		written(&mut daemon, 7, b"new");
		request(&mut daemon, 1, 7, false);
		assert!(heard(&client).iter().any(
			|r| matches!(r, Reply::Observed { page, .. } if page.ended && page.data.as_ref() == b"one")
		));
		request(&mut daemon, 1, 7, true);
		assert!(daemon.streams.watches(7));
		let layout = r#"{"panes":[{"id":7}]}"#;
		daemon.relay_key(1, "other".into(), layout.into());
		written(&mut daemon, 7, b"elsewhere");
		request(&mut daemon, 1, 7, false);
		assert!(
			heard(&client)
				.iter()
				.any(|r| matches!(r, Reply::Observed {page,..} if page.ended && page.data.is_empty()))
		);
		assert!(!daemon.streams.watches(7));
		daemon.relay_key(1, String::new(), layout.into());
		request(&mut daemon, 1, 7, true);
		assert!(daemon.streams.watches(7));
		daemon.note(Note::Gone(1));
		assert!(!daemon.streams.watches(7));
	}
}
