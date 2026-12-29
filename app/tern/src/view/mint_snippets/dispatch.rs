//! Cooperate with the existing Python writer, but use the daemon's exact
//! numeric APIs so there is no subprocess argument or name fallback.
use std::{
	os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
	path::PathBuf,
	time::{Duration, Instant},
};

mod cancel;
pub(super) use cancel::Cancellation;
use cancel::Interrupted;
use windows_sys::Win32::{
	Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT},
	System::Threading::{CreateEventW, WaitForSingleObject},
};

use super::{Result, Target, receipts::Fault, tr};
use crate::{
	daemon::script::Script,
	mint_actions::timeline::{Phase, Timeline, health::Cause},
	mint_store::snippets::{
		Library,
		plan::{Action, Plan},
	},
};

pub(super) fn stopped() -> String {
	tr!("snips.stopped").into_owned()
}

pub(super) struct Lease(OwnedHandle);
impl Lease {
	pub(super) fn acquire(socket: &str) -> Result<Self> {
		use sha2::{Digest as _, Sha256};
		let hash = stencil_encoding::hex::encode(&Sha256::digest(socket.as_bytes()));
		let name: Vec<_> = format!(r"Global\MintAutomation-{hash}")
			.encode_utf16()
			.chain([0])
			.collect();
		// SAFETY: valid NUL-terminated event name and default non-inheritable
		// attributes.
		let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
		// SAFETY: read the immediate result of CreateEventW on this thread.
		let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
		if h.is_null() {
			return Err(stopped());
		}
		// SAFETY: CreateEventW returned a new handle owned exclusively here.
		let handle = unsafe { OwnedHandle::from_raw_handle(h) };
		if exists {
			return Err(tr!("snips.busy").into_owned());
		}
		Ok(Self(handle))
	}

	pub(super) fn revoked(&self) -> Result<bool> {
		// SAFETY: self holds an open event handle for the duration of this poll.
		match unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } {
			WAIT_OBJECT_0 => Ok(true),
			WAIT_TIMEOUT => Ok(false),
			_ => Err(stopped()),
		}
	}
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Front {
	pub pid:  u32,
	pub name: String,
}

#[derive(Clone)]
pub(super) struct Request {
	pub tag:      Option<u32>,
	pub proposal: Option<super::suggest::Context>,
	pub window:   String,
	pub space:    u64,
	pub name:     String,
	pub origin:   super::binding::Origin,
	pub targets:  Vec<Target>,
	pub library:  Library,
	pub plan:     Plan,
	pub args:     Vec<(String, String)>,
	pub steps:    Vec<Action>,
}

pub(super) enum Gate {
	Allow,
	WindowChanged,
	TargetChanged(usize),
}

pub(super) enum Event {
	Check(usize, usize, flume::Sender<(Gate, Instant, Instant)>),
	Waiting(usize, u32),
	Done(usize, usize, Option<usize>),
	Failed(usize, usize, Fault),
	Final(Result, crate::mint_actions::timeline::health::Ticket),
}

// Both the cooperative writer event and a daemon notification stop the
// batch. Neither proves who took control. Keep the first observed cause,
// including a concurrent user stop, and timestamp it before releasing input.
fn revoked(trace: &mut Timeline, cancel: &Cancellation, step: usize) -> Result {
	cancel.request(Cause::Revoked);
	if matches!(cancel.requested(), Some((Cause::Revoked, _))) {
		trace.at(Phase::Revoked, step, 0);
		Err(tr!("snips.interrupted").into_owned())
	} else {
		trace.at(Phase::Cancel, step, 0);
		Err(stopped())
	}
}

fn wait_for(ms: u32, cancel: &Cancellation, mut check: impl FnMut() -> Result) -> Result {
	let deadline = Instant::now() + Duration::from_millis(u64::from(ms));
	loop {
		check()?;
		let left = deadline.saturating_duration_since(Instant::now());
		if left.is_zero() {
			return Ok(());
		}
		cancel.pause(left.min(Duration::from_millis(50)));
	}
}

pub(super) fn connect_window(window: &str) -> Result<(Script, String)> {
	let socket = std::env::var(crate::daemon::SOCKET_ENV).map_err(|_| stopped())?;
	let client = Script::connect_cli_in(&PathBuf::from(&socket), window).map_err(|_| stopped())?;
	client.check_window(window).map_err(|_| stopped())?;
	Ok((client, socket))
}

impl Request {
	fn current(&self) -> Result {
		self.library.current()?;
		self.plan.current()?;
		if self.plan.expand(&self.args)? != self.steps
			|| self.targets.is_empty()
			|| self.targets.len() > 16
			|| self.targets.iter().enumerate().any(|(i, t)| {
				self.targets[..i]
					.iter()
					.any(|other| other.pid == t.pid || other.pane == t.pane)
			})
			|| super::holding(&self.name)
			|| self
				.targets
				.iter()
				.any(|t| t.space != self.space || t.session != self.name)
			|| self.plan.session.as_ref().is_some_and(|s| *s != self.name)
		{
			return Err(tr!("snips.changed").into_owned());
		}
		Ok(())
	}

	fn connect(&self) -> Result<(Script, String)> {
		self.current()?;
		connect_window(&self.window)
	}

	fn inspect(&self, client: &Script, target: &Target) -> Result<Front> {
		let tree = client.tree();
		let session = tree
			.sessions
			.iter()
			.find(|s| s.id == self.space && s.name == self.name && s.shown)
			.ok_or_else(stopped)?;
		if session
			.tabs
			.iter()
			.flat_map(|t| &t.blocks)
			.filter(|b| b.id == target.pane && b.live && !b.hibernated && b.exited.is_none())
			.count()
			!= 1
		{
			return Err(stopped());
		}
		let info = client.process(target.pane).map_err(|_| stopped())?;
		if info.pane != target.pane || info.child.is_none_or(|c| c.pid != target.pid) {
			return Err(stopped());
		}
		let front = info
			.foreground
			.filter(|p| p.pid != 0 && super::snippets::safe(&p.name))
			.ok_or_else(stopped)?;
		Ok(Front { pid: front.pid, name: front.name })
	}

	pub fn inspect_all(&self) -> Result<Vec<Front>> {
		let (client, _) = self.connect()?;
		self
			.targets
			.iter()
			.map(|target| self.inspect(&client, target))
			.collect()
	}

	/// One worker per run. Every operation waits for the UI's current
	/// terminal and cancellation checks. Dropping the owner closes the gate.
	pub fn execute(
		&self,
		approved: &[Front],
		cancel: &Cancellation,
		report: impl Fn(Event),
		step_number: &mut Option<usize>,
		trace: &mut Timeline,
		review: Option<(&super::repeat::Review, crate::mint_actions::RunId)>,
	) -> Result {
		let start = Instant::now();
		trace.mark(Phase::Worker);
		let (mut client, socket) = self.connect()?;
		let lease = self
			.steps
			.iter()
			.any(|op| matches!(op, Action::Input(..)))
			.then(|| Lease::acquire(&socket))
			.transpose()?;
		let check = |trace: &mut Timeline, step: usize, daemon_revoked: bool| {
			if cancel.requested().is_some() {
				trace.at(Phase::Cancel, step, 0);
				return Err(stopped());
			}
			if start.elapsed() >= Duration::from_secs(120) {
				trace.at(Phase::Deadline, step, 0);
				return Err(stopped());
			}
			if daemon_revoked
				|| lease
					.as_ref()
					.map(Lease::revoked)
					.transpose()?
					.unwrap_or(false)
			{
				return revoked(trace, cancel, step);
			}
			Ok(())
		};
		// Reject a changed later target before sending to the first one.
		if approved.len() != self.targets.len() {
			return Err(stopped());
		}
		for (n, target) in self.targets.iter().enumerate() {
			check(trace, 0, false)?;
			if self.inspect(&client, target).as_ref().ok() != Some(&approved[n]) {
				report(Event::Failed(0, n, Fault::Blocked));
				return Err(stopped());
			}
		}
		// Keep the named event for older Python writers. Only the daemon can
		// order manual, remote and script input against the same PTYs.
		let mut reserved = if lease.is_some() {
			check(trace, 0, false)?;
			let targets = self
				.targets
				.iter()
				.map(|t| (t.pane, t.pid))
				.collect::<Vec<_>>();
			Some(client.claim_input(&targets).map_err(|e| {
				if e.kind() == std::io::ErrorKind::Unsupported {
					tr!("snips.older").into_owned()
				} else {
					tr!("snips.reserve_failed").into_owned()
				}
			})?)
		} else {
			None
		};
		if reserved.is_some() {
			trace.mark(Phase::Lease);
			// A previous worker could have attempted input between approval
			// and acquiring the exclusive lease. Require a fresh preview.
			if review.is_some_and(|(r, _)| r.changed()) {
				trace.mark(Phase::GateClosed);
				return Err(tr!("snip_target.again").into_owned());
			}
		}
		for (i, step) in self.steps.iter().enumerate() {
			*step_number = Some(i + 1);
			for (n, target) in self.targets.iter().enumerate() {
				check(trace, i + 1, reserved.as_ref().is_some_and(|r| r.is_revoked()))?;
				let blocked = || {
					report(Event::Failed(i, n, Fault::Blocked));
					stopped()
				};
				client.reload().map_err(|_| stopped())?;
				let now = self.inspect(&client, target).map_err(|_| blocked())?;
				if matches!(step, Action::Input(..)) && now != approved[n] {
					return Err(blocked());
				}
				self.current()?;
				let (tx, rx) = flume::bounded(1);
				trace.at(Phase::Check, i + 1, n + 1);
				let queued = Instant::now();
				report(Event::Check(i, n, tx));
				let reply = cancel.wait(&rx, Duration::from_secs(5));
				let received = Instant::now();
				let verdict = match reply {
					Ok((gate, began, ended)) => {
						trace
							.health
							.gate(i + 1, n + 1, queued, began, ended, received);
						gate
					},
					Err(reason) => {
						trace
							.health
							.unanswered
							.add(i + 1, n + 1, received.duration_since(queued));
						let phase = match reason {
							Interrupted::Cancelled => Phase::Cancel,
							Interrupted::TimedOut => Phase::GateTimeout,
							Interrupted::Closed => Phase::GateClosed,
						};
						trace.at(phase, i + 1, n + 1);
						return Err(stopped());
					},
				};
				match verdict {
					Gate::Allow => trace.at(Phase::Allowed, i + 1, n + 1),
					Gate::TargetChanged(index) => {
						trace.at(Phase::GateClosed, i + 1, index + 1);
						check(trace, i + 1, reserved.as_ref().is_some_and(|r| r.is_revoked()))?;
						report(Event::Failed(i, index, Fault::Blocked));
						return Err(stopped());
					},
					Gate::WindowChanged => {
						trace.at(Phase::GateClosed, i + 1, n + 1);
						return Err(stopped());
					},
				}
				check(trace, i + 1, reserved.as_ref().is_some_and(|r| r.is_revoked()))?;
				let pane = target.pane;
				let captured = match step {
					Action::Input(text, enter) => {
						let input = reserved.as_mut().ok_or_else(stopped)?;
						if let Some((review, run)) = review {
							review.mark(n, run);
						}
						trace.at(Phase::Send, i + 1, n + 1);
						let sent = Instant::now();
						let result = input.send(pane, text, *enter);
						trace.health.write.add(i + 1, n + 1, sent.elapsed());
						result.map_err(|e| {
							use std::io::ErrorKind;
							let reason = if matches!(e.kind(), ErrorKind::Other | ErrorKind::InvalidInput)
							{
								trace.at(Phase::Refused, i + 1, n + 1);
								report(Event::Failed(i, n, Fault::Rejected));
								tr!("snips.rejected")
							} else {
								trace.at(Phase::Unconfirmed, i + 1, n + 1);
								report(Event::Failed(i, n, Fault::Unknown));
								tr!("snips.uncertain")
							};
							format!("{} · {reason}", super::target_number(n + 1))
						})?;
						None
					},
					Action::Wait(_) => continue,
					Action::Capture => {
						let output = client
							.capture(
								pane,
								stencil_term::CaptureFormat::Text,
								stencil_term::Capture::default(),
							)
							.map_err(|_| blocked())?;
						Some(output.chars().take(8192).count())
					},
				};
				trace.at(
					if captured.is_some() {
						Phase::Captured
					} else {
						Phase::Accepted
					},
					i + 1,
					n + 1,
				);
				report(Event::Done(i, n, captured));
			}
			// A wait is one barrier for the whole selection. No PTY is written.
			if let Action::Wait(ms) = step {
				trace.at(Phase::Wait, i + 1, 0);
				report(Event::Waiting(i, *ms));
				wait_for(*ms, cancel, || {
					check(trace, i + 1, reserved.as_ref().is_some_and(|r| r.is_revoked()))
				})?;
				trace.at(Phase::WaitDone, i + 1, 0);
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use windows_sys::Win32::System::Threading::SetEvent;

	use super::*;
	#[test]
	fn wait_stops_on_revocation_and_preserves_the_requested_interval() {
		let start = Instant::now();
		wait_for(15, &Cancellation::new(), || Ok(())).unwrap();
		assert!(start.elapsed() >= Duration::from_millis(15));
		let calls = std::cell::Cell::new(0);
		let result = wait_for(30_000, &Cancellation::new(), || {
			calls.set(calls.get() + 1);
			if calls.get() >= 2 {
				Err(stopped())
			} else {
				Ok(())
			}
		});
		assert!(result.is_err());
		assert_eq!(calls.get(), 2);
	}

	#[test]
	fn takeover_preserves_the_first_stop_cause_and_step() {
		for (first, expected, phase) in [
			(None, Cause::Revoked, Phase::Revoked),
			(Some(Cause::User), Cause::User, Phase::Cancel),
			(Some(Cause::Context), Cause::Context, Phase::Cancel),
			(Some(Cause::Suggestion), Cause::Suggestion, Phase::Cancel),
		] {
			let mut trace = Timeline::default();
			let cancel = Cancellation::new();
			if let Some(cause) = first {
				cancel.request(cause);
			}
			assert!(wait_for(5000, &cancel, || revoked(&mut trace, &cancel, 2)).is_err());
			let returned = Instant::now();
			cancel.request(Cause::Closed);
			trace.health.returned(cancel.requested(), returned);
			assert_eq!(trace.health.stop.unwrap().0, expected);
			assert_eq!(
				trace
					.points()
					.map(|p| (p.phase, p.step))
					.collect::<Vec<_>>(),
				[(phase, 2)]
			);
		}
	}

	#[test]
	fn writer_is_exclusive_until_it_releases_the_event() {
		let key = format!("test-{}", std::process::id());
		let one = Lease::acquire(&key).unwrap();
		assert!(!one.revoked().unwrap() && Lease::acquire(&key).is_err());
		// SAFETY: one retains ownership of this test event.
		assert_ne!(unsafe { SetEvent(one.0.as_raw_handle()) }, 0);
		assert!(one.revoked().unwrap());
		drop(one);
		assert!(!Lease::acquire(&key).unwrap().revoked().unwrap());
	}
}
