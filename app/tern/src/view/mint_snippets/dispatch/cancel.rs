//! One signal per confirmed run. The original reason survives subsequent
//! blur, teardown and button clicks. One worker waits at a time.
use std::{
	sync::OnceLock,
	time::{Duration, Instant},
};

use crate::mint_actions::timeline::health::Cause;

pub(in crate::view::mint_snippets) struct Cancellation {
	first:  OnceLock<(Cause, Instant)>,
	notify: flume::Sender<()>,
	wake:   flume::Receiver<()>,
}

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Interrupted {
	Cancelled,
	Closed,
	TimedOut,
}

impl Cancellation {
	pub fn new() -> Self {
		let (notify, wake) = flume::bounded(1);
		Self { first: OnceLock::new(), notify, wake }
	}

	pub fn request(&self, cause: Cause) -> bool {
		if self.first.set((cause, Instant::now())).is_ok() {
			let _ = self.notify.try_send(());
			true
		} else {
			false
		}
	}

	pub fn requested(&self) -> Option<(Cause, Instant)> {
		self.first.get().copied()
	}

	// Existing waits periodically recheck the daemon lease. A local stop
	// can wake that wait without waiting for its next lease check.
	pub(super) fn pause(&self, interval: Duration) {
		if self.requested().is_none() {
			let _ = self.wake.recv_timeout(interval);
		}
	}

	pub(super) fn wait<T>(
		&self,
		reply: &flume::Receiver<T>,
		timeout: Duration,
	) -> Result<T, Interrupted> {
		if self.first.get().is_some() {
			return Err(Interrupted::Cancelled);
		}
		let result = flume::Selector::new()
			.recv(&self.wake, |_| Err(Interrupted::Cancelled))
			.recv(reply, |r| r.map_err(|_| Interrupted::Closed))
			.wait_timeout(timeout)
			.unwrap_or(Err(Interrupted::TimedOut));
		// A reply can race with cancellation. Never treat a stale allow as
		// authoritative, even if both channels were ready.
		if self.first.get().is_some() {
			Err(Interrupted::Cancelled)
		} else {
			result
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn first_request_wins_over_a_ready_verdict_and_teardown() {
		let (reply, rx) = flume::bounded(1);
		reply.try_send(true).unwrap();
		let cancel = Cancellation::new();
		assert!(cancel.request(Cause::User));
		let first = cancel.requested();
		assert!(!cancel.request(Cause::Closed));
		assert_eq!(cancel.requested(), first);
		assert_eq!(cancel.wait(&rx, Duration::from_secs(5)), Err(Interrupted::Cancelled));
		assert_eq!(rx.try_recv(), Ok(true));
	}
	#[test]
	fn missing_ui_is_distinct_from_timeout_and_fresh_approval() {
		let cancel = Cancellation::new();
		let (reply, rx) = flume::bounded(1);
		assert_eq!(cancel.wait(&rx, Duration::from_millis(5)), Err(Interrupted::TimedOut));
		drop(rx);
		assert!(reply.try_send(true).is_err());
		let (reply, rx) = flume::bounded(1);
		reply.try_send(false).unwrap();
		assert_eq!(cancel.wait(&rx, Duration::from_secs(1)), Ok(false));
		drop(reply);
		assert_eq!(cancel.wait(&rx, Duration::from_secs(1)), Err(Interrupted::Closed));
	}
}
