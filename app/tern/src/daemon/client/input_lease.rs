//! Blocking local script transactions. An ambiguous response always ends the
//! batch.
use std::io;

use super::{
	Client, QUERY, Reply, Request, unexpected,
	wire::{self, InputAction},
};

/// A rejected input's lease identifier, never a command or payload.
#[must_use]
pub fn input_lease_conflict(error: &str) -> Option<u64> {
	let value = error.strip_prefix(wire::INPUT_CONFLICT)?;
	value
		.parse()
		.ok()
		.filter(|v: &u64| *v != 0 && v.to_string() == value)
}

/// A connection-bound batch. Dropping it releases all targets together.
pub struct InputLease {
	client:   Client,
	grant:    u64,
	sequence: u64,
}

impl Client {
	/// A separate foreground edge, never an implicit takeover. Enrol when a
	/// window first acts after attaching, then send only changes in focus.
	#[cfg(windows)]
	pub(crate) fn viewer_focus(&self, front: bool) {
		if !self.supports_mint(wire::VIEW_FOCUS_LEVEL) {
			return;
		}
		let state = if front { 1 } else { 2 };
		if self
			.shared
			.meta
			.viewer_focus
			.swap(state, std::sync::atomic::Ordering::Relaxed)
			!= state
		{
			self
				.shared
				.send(&Request::InputLease { id: 0, action: InputAction::ViewerFocus(front) });
		}
	}

	fn lease_request(&self, action: InputAction) -> io::Result<u64> {
		if !self.supports_mint(wire::INPUT_LEASE_LEVEL) {
			return Err(io::Error::new(
				io::ErrorKind::Unsupported,
				"Update the daemon to use reserved input.",
			));
		}
		match self.ask(|id| Request::InputLease { id, action }, Some(QUERY))? {
			Reply::InputLease { grant, .. } => Ok(grant),
			_ => Err(unexpected()),
		}
	}

	pub(in crate::daemon) fn claim_input(&self, targets: &[(u64, u32)]) -> io::Result<InputLease> {
		if cfg!(windows) && !self.supports_mint(wire::LIVE_SCRIPT_LEVEL) {
			return Err(io::Error::new(
				io::ErrorKind::Unsupported,
				"Update the daemon to reserve live terminal input.",
			));
		}
		if !(1..=64).contains(&targets.len()) {
			return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid input target count."));
		}
		let grant = self.lease_request(InputAction::Claim(targets.to_vec()))?;
		if grant == 0 {
			return Err(unexpected());
		}
		Ok(InputLease { client: self.clone(), grant, sequence: 1 })
	}

	/// Query a local window's current grant. Older daemons never grant leases.
	///
	/// # Errors
	/// If the pane isn't visible or the daemon cannot answer.
	pub fn input_lease(&self, pane: u64) -> io::Result<Option<u64>> {
		if !self.supports_mint(wire::INPUT_LEASE_LEVEL) {
			return Ok(None);
		}
		let grant = self.lease_request(InputAction::Inspect(pane))?;
		Ok((grant != 0).then_some(grant))
	}

	/// Explicitly interrupt exactly the observed batch, without replaying any
	/// input.
	///
	/// # Errors
	/// If the grant has changed or this window cannot take it over.
	pub fn take_over_input(&self, pane: u64, grant: u64) -> io::Result<()> {
		self
			.lease_request(InputAction::Takeover { pane, grant })
			.map(|_| ())
	}
}

impl InputLease {
	/// Nonblocking hint for waits. A local takeover interrupts the batch.
	/// A false result never authorizes input. Every write is checked by the
	/// daemon.
	#[must_use]
	pub fn is_revoked(&self) -> bool {
		self.grant == 0
			|| self
				.client
				.shared
				.revoked_input
				.load(std::sync::atomic::Ordering::Relaxed)
				== self.grant
	}

	/// Submit one printable line. Success means daemon acceptance, not program
	/// execution.
	///
	/// # Errors
	/// Any validation, connection or lease error ends this batch. Never retry
	/// it.
	pub fn send(&mut self, pane: u64, text: &str, enter: bool) -> io::Result<()> {
		if self.is_revoked() {
			self.release();
			return Err(io::Error::other("Script input was interrupted."));
		}
		if !wire::valid_input_line(text) {
			self.release();
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"Invalid or inactive script input.",
			));
		}
		let result = self.client.lease_request(InputAction::Write {
			grant: self.grant,
			pane,
			sequence: self.sequence,
			text: text.to_owned(),
			enter,
		});
		match result {
			Ok(grant) if grant == self.grant => {
				self.sequence += 1;
				Ok(())
			},
			other => {
				self.release();
				Err(other.err().unwrap_or_else(unexpected))
			},
		}
	}

	fn release(&mut self) {
		let grant = std::mem::take(&mut self.grant);
		if grant != 0 {
			self
				.client
				.shared
				.send(&Request::InputLease { id: 0, action: InputAction::Release(grant) });
		}
	}
}

impl Drop for InputLease {
	fn drop(&mut self) {
		self.release();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(desktop)]
	#[test]
	fn mint_capability_is_required_even_on_future_upstream_versions() {
		for version in [98, 99, 100, 101, 102, 103, 104, wire::VERSION, wire::VERSION + 5] {
			let client = Client::replaying(version);
			assert!(!client.supports_mint(wire::BROADCAST_LEVEL));
			assert_eq!(client.input_lease(2).unwrap(), None);
			assert_eq!(
				client.claim_input(&[(2, 1)]).err().unwrap().kind(),
				io::ErrorKind::Unsupported
			);
		}
		let (native, _) = super::super::recording(wire::VERSION, None);
		assert!(native.supports_mint(wire::BROADCAST_LEVEL));
	}
	#[cfg(desktop)]
	#[test]
	fn input_lease_legacy_never_downgrades() {
		let (c, sent) = super::super::recording(wire::INPUT_LEASE_LEVEL - 1, None);
		assert_eq!(c.input_lease(1).unwrap(), None);
		assert!(c.claim_input(&[(1, 123)]).is_err());
		assert!(c.take_over_input(1, 123).is_err());
		assert!(sent.lock().is_empty());
	}
	#[cfg(desktop)]
	#[test]
	fn input_lease_takeover_cancels_wait_without_writing() {
		let (c, sent) = super::super::recording(wire::INPUT_LEASE_LEVEL, None);
		let mut lease = InputLease { client: c.clone(), grant: 11, sequence: 1 };
		c.shared.apply(Reply::InputLease { id: 0, grant: 10 });
		assert!(!lease.is_revoked());
		c.shared.apply(Reply::InputLease { id: 0, grant: 11 });
		assert!(lease.is_revoked());
		assert!(lease.send(7, "sample", true).is_err());
		assert!(matches!(sent.lock().as_slice(), [Request::InputLease {
			id:     0,
			action: InputAction::Release(11),
		}]));
	}
	#[test]
	fn input_lease_conflicts_are_unambiguous() {
		let prefix = wire::INPUT_CONFLICT;
		assert_eq!(input_lease_conflict(&format!("{prefix}47")), Some(47));
		for bad in ["0", "01", "+1", "4.", "8 ", ""] {
			assert_eq!(input_lease_conflict(&format!("{prefix}{bad}")), None);
		}
		assert_eq!(input_lease_conflict("other error #47"), None);
	}
}
