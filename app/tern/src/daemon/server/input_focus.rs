//! Authority for local desktop views sharing a window key. The ordinary
//! Focus message is also sent when an input resizes a terminal. It can never
//! reclaim a writer or confirm that the user reviewed a script takeover.
//!
//! Enrolled windows send focus edges on the same ordered link as input. An
//! input waiting for a wake keeps the epoch at admission, so switching away
//! and back does not deliver a past key. Non-view clients keep their existing
//! command, script-lease and remote authorization paths.

use stencil_hash::{HashMap, HashSet};

use super::{ClientKind, Daemon, Reply, Request, wire};

#[derive(Default)]
struct Seat {
	viewers: HashSet<u64>,
	writer:  Option<u64>,
	// Permit the outgoing VT focus report until another viewer takes over.
	blurred: Option<u64>,
	review:  Option<(u64, u64)>,
	epoch:   u64,
}

#[derive(Default)]
pub(super) struct Focus {
	keys:   HashMap<String, Seat>,
	serial: u64,
}

impl Focus {
	/// Returns an old manual owner whose synchronized input must stop.
	fn change(&mut self, from: u64, key: &str, front: bool) -> Option<u64> {
		let seat = self.keys.entry(key.to_owned()).or_default();
		seat.viewers.insert(from);
		if (seat.writer == Some(from)) == front {
			return None;
		}
		self.serial = self.serial.wrapping_add(1).max(1);
		seat.epoch = self.serial;
		seat.blurred = (!front).then_some(from);
		seat.review = None;
		std::mem::replace(&mut seat.writer, front.then_some(from))
	}

	pub(super) fn leave(&mut self, from: u64, key: &str) {
		if let Some(seat) = self.keys.get_mut(key) {
			seat.viewers.remove(&from);
			if seat.blurred == Some(from) {
				seat.blurred = None;
			}
			if seat.writer == Some(from) {
				seat.writer = None;
				seat.review = None;
			}
			if seat.viewers.is_empty() {
				self.keys.remove(key);
			}
		}
	}

	/// Legacy, unshared sessions have no seat. A participating window must
	/// have seen exactly this grant in its current foreground interval.
	pub(super) fn review(
		&mut self,
		key: &str,
		from: u64,
		pane: u64,
		grant: Option<u64>,
		take: bool,
	) -> bool {
		let Some(seat) = self.keys.get_mut(key) else {
			return true;
		};
		if seat.writer != Some(from) {
			return false;
		}
		let seen = grant.map(|id| (pane, id));
		if take {
			return seen.is_some() && seat.review.take() == seen;
		}
		seat.review = seen;
		true
	}
}

impl Daemon {
	pub(super) fn viewer_focus(&mut self, from: u64, front: bool) {
		let Some(c) = self.clients.get(&from) else {
			return;
		};
		if !self.is_native_local(from)
			|| !c.conn.ready
			|| c.conn.kind != ClientKind::Window
			|| c.conn.version < wire::VIEW_FOCUS_LEVEL
			|| c.key.every
			|| c.key.closed
		{
			return;
		}
		if let Some(old) = self.leases.focus.change(from, &c.key.window, front) {
			self.groups.end_window(old, &self.clients);
		}
	}

	/// Zero means no local manual arbitration applies. None rejects a stale
	/// or background window. Lookup is independent of scrollback and pane count.
	pub(super) fn manual_epoch(&self, from: u64) -> Option<u64> {
		self.input_epoch(from, false)
	}

	/// A focus report follows drawing, which can be later than the native
	/// window edge. A late focus-out is harmless only while no other view
	/// has taken the keyboard, and only from the actual outgoing writer.
	pub(super) fn input_epoch(&self, from: u64, focus_out: bool) -> Option<u64> {
		let Some(c) = self
			.clients
			.get(&from)
			.filter(|c| c.conn.kind == ClientKind::Window)
		else {
			return Some(0);
		};
		if c.key.closed {
			return None;
		}
		let Some(seat) = self.leases.focus.keys.get(&c.key.window) else {
			return Some(0);
		};
		let allowed = seat.writer == Some(from)
			|| (focus_out && seat.writer.is_none() && seat.blurred == Some(from));
		(!c.key.every && allowed).then_some(seat.epoch)
	}

	pub(super) fn refuse_stale_view(
		&self,
		from: u64,
		request: &Request,
		queued: Option<u64>,
	) -> bool {
		let pane = match *request {
			Request::Input { pane, .. }
			| Request::Key { pane, .. }
			| Request::Mouse { pane, .. }
			| Request::Paste { pane, .. } => pane,
			_ => return false,
		};
		let epoch = self.input_epoch(
			from,
			matches!(request, Request::Input { bytes, .. } if bytes.as_ref() == b"\x1b[O"),
		);
		if let Some(now) = epoch
			&& queued.is_none_or(|before| before == now)
			&& (now == 0
				|| self
					.panes
					.get(&pane)
					.is_some_and(|p| self.clients[&from].key.shows(&p.window)))
		{
			return false;
		}
		// Never turn a mouse move or terminal focus report into a toast.
		if !matches!(request, Request::Mouse { .. })
			&& !matches!(request, Request::Input { bytes, .. } if matches!(bytes.as_ref(), b"\x1b[I" | b"\x1b[O"))
		{
			self.send(from, &Reply::SleepAnswer {
				id: 0,
				pane,
				input: true,
				error: Some(wire::FOCUS_CHANGED.into()),
			});
		}
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::daemon::{
		server::{
			Store, channel,
			tests::{fed_pane, heard, join},
		},
		wire::InputAction,
	};

	#[test]
	fn focus_handoff_drops_late_keys_but_does_not_cross_window_keys() {
		let (_wake, notes) = channel().unwrap();
		let mut d = Daemon::new(std::path::Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut d, 7, "");
		fed_pane(&mut d, 8, "second");
		let mut connect = |id, kind, window: &str, version| {
			let rx = join(&mut d, id);
			d.request(id, Request::Hello {
				version,
				identity: None,
				kind,
				window: window.into(),
				fresh: false,
				every: false,
				native: true,
			});
			heard(&rx);
			rx
		};
		let a = connect(1, ClientKind::Window, "", wire::VERSION);
		let _b = connect(2, ClientKind::Window, "", wire::VERSION);
		let _other = connect(3, ClientKind::Window, "second", wire::VERSION);
		let _old = connect(4, ClientKind::Window, "", wire::VIEW_FOCUS_LEVEL - 1);
		let _cli = connect(5, ClientKind::Cli, "", wire::VERSION);
		let _web = connect(8, ClientKind::Window, "", wire::VERSION);
		d.clients.get_mut(&8).unwrap().conn.native = false;
		d.viewer_focus(8, true);
		assert_eq!(d.manual_epoch(1), Some(0));
		let focus =
			|front| Request::InputLease { id: 0, action: InputAction::ViewerFocus(front) };
		let input = |pane| Request::Input { pane, bytes: vec![b'x'].into() };
		assert_eq!(d.manual_epoch(1), Some(0));
		d.request(4, focus(true));
		d.request(5, focus(true));
		assert_eq!(d.manual_epoch(1), Some(0));
		d.request(1, focus(true));
		let first = d.manual_epoch(1).unwrap();
		assert_ne!(first, 0);
		d.request(1, focus(true));
		assert_eq!(d.manual_epoch(1), Some(first));
		d.request(3, focus(true));
		assert!(!d.refuse_stale_view(3, &input(8), None));
		assert!(d.refuse_stale_view(3, &input(7), None));
		assert!(!d.refuse_stale_view(1, &input(7), Some(first)));
		let out = Request::Input { pane: 7, bytes: b"\x1b[O".as_slice().into() };
		let other = Request::Input { pane: 7, bytes: b"\x1b[O!".as_slice().into() };
		d.request(1, focus(false));
		assert!(!d.refuse_stale_view(1, &out, None));
		assert!(d.refuse_stale_view(2, &out, None));
		assert!(d.refuse_stale_view(1, &other, None));
		assert!(d.refuse_stale_view(1, &input(7), Some(first)));
		let blur = d.input_epoch(1, true).unwrap();
		d.request(1, focus(true));
		assert!(d.refuse_stale_view(1, &out, Some(blur)));

		d.request(2, focus(true));
		assert!(d.refuse_stale_view(1, &out, None));
		// A size claim is not a keyboard focus transition.
		d.request(1, Request::Focus);
		d.request(1, focus(false));
		assert_eq!(d.manual_epoch(1), None);
		assert!(!d.refuse_stale_view(2, &input(7), None));
		let before = d.panes[&7].last_input_at;
		d.request(1, input(7));
		assert_eq!(d.panes[&7].last_input_at, before);
		assert!(heard(&a).into_iter().any(|r| matches!(r,
			Reply::SleepAnswer { pane: 7, error: Some(e), input: true, .. } if e == wire::FOCUS_CHANGED)));
		d.request(1, focus(true));
		assert!(d.refuse_stale_view(1, &input(7), Some(first)));
		assert!(!d.refuse_stale_view(1, &input(7), None));
		assert_eq!(d.manual_epoch(2), None);
		d.note(super::super::Note::Gone(1));
		assert!(d.refuse_stale_view(1, &input(7), Some(first)));
		assert_eq!(d.manual_epoch(2), None);
		d.request(2, focus(true));
		assert!(!d.refuse_stale_view(2, &input(7), None));
		d.note(super::super::Note::Gone(2));
		assert_eq!(d.manual_epoch(4), Some(0));
		assert!(d.manual_epoch(3).is_some_and(|n| n != 0));
		d.note(super::super::Note::Gone(3));
		assert!(d.leases.focus.keys.is_empty());
	}
}
