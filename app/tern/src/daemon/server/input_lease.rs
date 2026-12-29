//! Local one-shot input authority. The daemon loop serializes claims,
//! acceptance, user takeover and lifecycle events. No input is retained for
//! later delivery.
use std::time::{Duration, Instant};

use stencil_hash::HashMap;

use super::{
	ClientKind, Daemon, Reply, Request,
	wire::{self, InputAction},
};

const TTL: Duration = Duration::from_secs(120);
const MAX_STEPS: u64 = 2048;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const STALE: &str = "Script input expired or was interrupted.";
const DENIED: &str = "Local input authority required.";
const UNAVAILABLE: &str = "Script target unavailable or not ready for input.";

#[cfg(windows)]
use super::broadcast::pipe::{self, Peer};

struct Target {
	pane:     u64,
	pid:      u32,
	instance: u64,
	#[cfg(windows)]
	peer:     Option<Peer>,
}

struct Batch {
	grant:     u64,
	targets:   Vec<Target>,
	deadline:  Instant,
	next:      u64,
	remaining: usize,
}

pub(super) struct Leases {
	pub(super) focus: super::input_focus::Focus,
	serial:           u64,
	owners:           HashMap<u64, u64>, // pane -> connection
	batches:          HashMap<u64, Batch>,
	// One outstanding helper submission per CLI connection. Keep its
	// request ID even when a takeover or disconnect releases the lease.
	#[cfg(windows)]
	posted:           HashMap<u64, (u64, u64)>,
}

impl Default for Leases {
	fn default() -> Self {
		Self {
			focus:                  Default::default(),
			serial:                 super::epoch(),
			owners:                 HashMap::default(),
			batches:                HashMap::default(),
			#[cfg(windows)]
			posted:                 HashMap::default(),
		}
	}
}

#[cfg(windows)]
impl Batch {
	fn waiting(&self) -> bool {
		self
			.targets
			.iter()
			.any(|t| t.peer.as_ref().is_some_and(Peer::waiting))
	}

	fn connected(&mut self) -> bool {
		self
			.targets
			.iter_mut()
			.all(|t| t.peer.as_mut().is_none_or(Peer::live))
	}
}

impl Leases {
	#[cfg(windows)]
	pub(super) fn awaiting_receipts(&self) -> bool {
		!self.posted.is_empty()
	}

	pub(super) fn leave(&mut self, owner: u64) {
		if let Some(batch) = self.batches.remove(&owner) {
			for target in batch.targets {
				self.owners.remove(&target.pane);
			}
		}
	}

	pub(super) fn end(&mut self, pane: u64) {
		if let Some(&owner) = self.owners.get(&pane) {
			self.leave(owner);
		}
	}

	pub(super) fn expire(&mut self, now: Instant) {
		self.batches.retain(|_, batch| {
			if now < batch.deadline {
				return true;
			}
			for target in &batch.targets {
				self.owners.remove(&target.pane);
			}
			false
		});
	}

	pub(super) fn current(&mut self, pane: u64) -> Option<u64> {
		let owner = *self.owners.get(&pane)?;
		let batch = self.batches.get(&owner)?;
		if Instant::now() >= batch.deadline {
			self.leave(owner);
			return None;
		}
		Some(batch.grant)
	}

	fn reserve(&mut self, owner: u64, targets: Vec<Target>) -> Result<u64, &'static str> {
		if self.batches.len() >= 64
			|| self.batches.contains_key(&owner)
			|| targets.iter().any(|t| self.owners.contains_key(&t.pane))
		{
			return Err("Terminal input already reserved.");
		}
		self.serial = self.serial.wrapping_add(1).max(1);
		for target in &targets {
			self.owners.insert(target.pane, owner);
		}
		self.batches.insert(owner, Batch {
			grant: self.serial,
			targets,
			deadline: Instant::now() + TTL,
			next: 1,
			remaining: MAX_BYTES,
		});
		Ok(self.serial)
	}

	fn owned(&self, owner: u64, grant: u64) -> Result<&Batch, &'static str> {
		self
			.batches
			.get(&owner)
			.filter(|b| b.grant == grant)
			.ok_or(STALE)
	}
}

impl Daemon {
	/// Guard both fresh requests (before attention changes) and replay/plugin
	/// delivery.
	pub(super) fn reject_reserved_input(&mut self, from: u64, request: &Request) -> bool {
		if self.leases.owners.is_empty() {
			return false;
		}
		let pane = match *request {
			Request::Input { pane, .. }
			| Request::Key { pane, .. }
			| Request::Mouse { pane, .. }
			| Request::Paste { pane, .. } => pane,
			_ => return false,
		};
		let Some(grant) = self.leases.current(pane) else {
			return false;
		};
		// ConPTY requests focus reports in every pane. Opening or dismissing
		// the takeover dialog emits one too. Keep the write gate closed, but
		// never report a focus change as a second refused keystroke.
		let focus_report = matches!(request, Request::Input { bytes, .. }
			if matches!(bytes.as_ref(), b"\x1b[I" | b"\x1b[O"))
			&& self
				.clients
				.get(&from)
				.is_some_and(|c| c.conn.kind == ClientKind::Window);
		if from != 0 && !focus_report {
			self.send(from, &Reply::SleepAnswer {
				id: 0,
				pane,
				input: true,
				error: Some(format!("{}{grant}", wire::INPUT_CONFLICT)),
			});
		}
		true
	}

	pub(super) fn input_lease(&mut self, from: u64, id: u64, action: InputAction) {
		if id == 0
			&& let InputAction::ViewerFocus(front) = action
		{
			self.viewer_focus(from, front);
			return;
		}
		let release = matches!(action, InputAction::Release(_));
		if id == 0 && !release {
			return;
		}
		#[cfg(windows)]
		let writing = matches!(action, InputAction::Write { .. });
		let result = self.lease_action(from, action);
		if id != 0 {
			#[cfg(windows)]
			if writing
				&& let Ok(grant) = result
				&& self.leases.batches.get(&from).is_some_and(Batch::waiting)
			{
				self.leases.posted.insert(from, (id, grant));
				return;
			}
			self.send(from, &match result {
				Ok(grant) => Reply::InputLease { id, grant },
				Err(error) => Reply::Error { id, error: error.into() },
			});
		}
	}

	/// Poll only outstanding work while the daemon runs. An idle terminal
	/// needs no extra wakeups. A mismatched grant means delivery is unknown
	/// to the client, never a definite rejection or permission to retry.
	#[cfg(windows)]
	pub(super) fn poll_script_links(&mut self, idle_check: bool) {
		if !idle_check && !self.leases.awaiting_receipts() {
			return;
		}
		let mut lost = Vec::new();
		for (&owner, batch) in &mut self.leases.batches {
			if (idle_check || batch.waiting()) && !batch.connected() {
				lost.push((owner, batch.grant));
			}
		}
		for (owner, grant) in lost {
			self.leases.leave(owner);
			self.send(owner, &Reply::InputLease { id: 0, grant });
		}
		let mut replies = Vec::new();
		self.leases.posted.retain(|&owner, &mut (id, grant)| {
			let accepted = match self.leases.batches.get(&owner) {
				Some(batch) if batch.grant == grant => {
					if batch.waiting() {
						return true;
					}
					grant
				},
				_ => 0,
			};
			replies.push((owner, id, accepted));
			false
		});
		for (owner, id, grant) in replies {
			self.send(owner, &Reply::InputLease { id, grant });
		}
	}

	pub(super) fn ready_target(&self, from: u64, pane: u64, pid: u32) -> Result<u64, &'static str> {
		#[cfg(windows)]
		if matches!(self.groups.launches.get(&pane), Some(super::broadcast::Link::ManualOnly)) {
			return Err(UNAVAILABLE);
		}
		let p = self
			.panes
			.get(&pane)
			.filter(|p| {
				self.clients[&from].key.sees(&p.window)
					&& p.open
					&& p.exited.is_none()
					&& p.sleep.is_awake()
					&& p.typed.is_none()
					&& p.plugin.is_none()
					&& p.shadow.is_none()
					&& p.cc.is_none()
					&& !self.is_gateway(pane)
					&& pid != 0
					&& p.term.child_pid() == Some(pid)
					&& !p.term.output_closed()
					&& p.term.accepts_script_input()
			})
			.ok_or(UNAVAILABLE)?;
		Ok(p.instance)
	}

	fn script_target(&self, from: u64, pane: u64, pid: u32) -> Result<u64, &'static str> {
		let instance = self.ready_target(from, pane, pid)?;
		#[cfg(windows)]
		{
			let p = &self.panes[&pane];
			if pipe::helper(&p.program) && !wire::Broadcast::ready(&p.term) {
				return Err(UNAVAILABLE);
			}
		}
		Ok(instance)
	}

	fn lease_action(&mut self, from: u64, action: InputAction) -> Result<u64, &'static str> {
		self.leases.expire(Instant::now());
		let c = self
			.clients
			.get(&from)
			.filter(|c| {
				c.native_local()
					&& c.conn.ready
					&& c.conn.version >= wire::INPUT_LEASE_LEVEL
					&& !c.key.every
			})
			.ok_or(DENIED)?;
		match action {
			InputAction::ViewerFocus(_) => Err(DENIED),
			InputAction::Inspect(pane) | InputAction::Takeover { pane, .. } => {
				if c.conn.kind != ClientKind::Window
					|| !self.panes.get(&pane).is_some_and(|p| c.key.sees(&p.window))
				{
					return Err(DENIED);
				}
				let current = self.leases.current(pane);
				if c.key.closed
					|| !self.leases.focus.review(
						&c.key.window,
						from,
						pane,
						current,
						matches!(action, InputAction::Takeover { .. }),
					) {
					return Err(STALE);
				}
				if let InputAction::Takeover { grant, .. } = action {
					if current != Some(grant) {
						return Err(STALE);
					}
					let owner = self.leases.owners[&pane];
					self.send(owner, &Reply::InputLease { id: 0, grant });
					self.leases.end(pane);
					return Ok(0);
				}
				Ok(current.unwrap_or(0))
			},
			_ if c.conn.kind != ClientKind::Cli => Err(DENIED),
			InputAction::Claim(pairs) => {
				if !(1..=64).contains(&pairs.len()) {
					return Err(UNAVAILABLE);
				}
				let mut targets = Vec::with_capacity(pairs.len());
				for (pane, pid) in pairs {
					if targets.iter().any(|t: &Target| t.pane == pane) {
						return Err(UNAVAILABLE);
					}
					let instance = self.script_target(from, pane, pid)?;
					// The same process can show a login prompt or reconnect
					// without exiting. Never fall back to that process's stdin.
					#[cfg(windows)]
					let peer = if pipe::helper(&self.panes[&pane].program) {
						if !wire::Broadcast::start_ready(&self.panes[&pane].term) {
							return Err(UNAVAILABLE);
						}
						let endpoint = self
							.groups
							.launches
							.get(&pane)
							.and_then(|l| l.channel())
							.ok_or(UNAVAILABLE)?;
						Some(Peer::open(endpoint, pid).ok_or(UNAVAILABLE)?)
					} else {
						None
					};
					targets.push(Target {
						pane,
						pid,
						instance,
						#[cfg(windows)]
						peer,
					});
				}
				let grant = self.leases.reserve(from, targets)?;
				for target in &self.leases.owned(from, grant)?.targets {
					self.groups.end(target.pane, &self.clients);
				}
				Ok(grant)
			},
			InputAction::Release(grant) => {
				self.leases.owned(from, grant)?;
				self.leases.leave(from);
				Ok(0)
			},
			InputAction::Write { grant, pane, sequence, mut text, enter } => {
				// An old grant can never cancel a newer batch on the same
				// connection.
				let b = self.leases.owned(from, grant)?;
				let cost = text.len() + usize::from(enter);
				if b.next != sequence
					|| sequence > MAX_STEPS
					|| cost > b.remaining
					|| !wire::valid_input_line(&text)
					|| !b.targets.iter().any(|t| t.pane == pane)
					|| !b
						.targets
						.iter()
						.all(|t| self.script_target(from, t.pane, t.pid) == Ok(t.instance))
					|| Instant::now() >= b.deadline
				{
					self.leases.leave(from);
					return Err(STALE);
				}
				#[cfg(windows)]
				if self.leases.posted.contains_key(&from) {
					return Err(STALE);
				}
				#[cfg(windows)]
				if sequence == 1
					&& pipe::helper(&self.panes[&pane].program)
					&& !wire::Broadcast::start_ready(&self.panes[&pane].term)
				{
					self.leases.leave(from);
					return Err(STALE);
				}
				let b = self.leases.batches.get_mut(&from).ok_or(STALE)?;
				#[cfg(windows)]
				if !b.connected() {
					self.leases.leave(from);
					return Err(STALE);
				}
				b.next += 1;
				b.remaining -= cost;
				if enter {
					text.push('\r');
				}
				#[cfg(windows)]
				if let Some(peer) = b
					.targets
					.iter_mut()
					.find(|t| t.pane == pane)
					.and_then(|t| t.peer.as_mut())
				{
					if !peer.submit(&text) {
						self.leases.leave(from);
						return Err(STALE);
					}
					return Ok(grant);
				}
				self.input(from, pane, text.as_bytes());
				Ok(grant)
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_term::{Mods, MouseAction, Terminal};

	use super::*;
	use crate::daemon::server::{
		Note, Store, channel,
		tests::{fed_pane, heard, join},
	};

	#[test]
	fn input_lease_atomic_expiry_and_teardown() {
		let mut l = Leases::default();
		let target = |pane| Target {
			pane,
			pid: 123,
			instance: 1,
			#[cfg(windows)]
			peer: None,
		};
		let first = l.reserve(1, vec![target(7), target(8)]).unwrap();
		assert!(l.reserve(2, vec![target(9), target(7)]).is_err());
		assert_eq!(l.current(9), None);
		assert!(l.reserve(1, vec![target(9)]).is_err());
		assert!(l.owned(2, first).is_err());
		l.end(8);
		assert_eq!(l.current(7), None);
		let second = l.reserve(1, vec![target(7)]).unwrap();
		assert_ne!(first, second);
		let deadline = l.batches[&1].deadline;
		l.expire(deadline);
		assert!(l.batches.is_empty() && l.owners.is_empty());
		l.reserve(2, vec![target(9)]).unwrap();
		l.batches.get_mut(&2).unwrap().deadline = Instant::now();
		assert_eq!(l.current(9), None);
	}

	#[test]
	fn input_lease_local_pty_excludes_manual_remote_plugin_and_stale_writes() {
		let dir = tempfile::tempdir().unwrap();
		#[cfg(windows)]
		let (program, args) = ("cmd.exe", &["/D", "/Q", "/K"][..]);
		#[cfg(unix)]
		let (program, args) = ("/bin/sh", &[][..]);
		let term =
			Terminal::spawn_command(program, args, dir.path(), 80, 10, stencil_thread::Wake::Noop)
				.unwrap();
		let pid = term.child_pid().unwrap();
		let (_wake, notes) = channel().unwrap();
		let mut d = Daemon::new(std::path::Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut d, 7, "");
		d.panes.get_mut(&7).unwrap().term = term;
		let mut connect = |id, kind, remote: bool, window: &str, version| {
			let rx = join(&mut d, id);
			d.request(id, Request::Hello {
				version,
				identity: remote.then(|| d.local.clone()),
				kind,
				window: window.into(),
				fresh: false,
				every: false,
				native: !remote,
			});
			heard(&rx);
			rx
		};
		let cli = connect(1, ClientKind::Cli, false, "", wire::VERSION);
		let gui = connect(2, ClientKind::Window, false, "", wire::VERSION);
		let remote = connect(3, ClientKind::Cli, true, "", wire::VERSION);
		let _old = connect(4, ClientKind::Cli, false, "", wire::INPUT_LEASE_LEVEL - 1);
		let _other = connect(5, ClientKind::Window, false, "other", wire::VERSION);
		let agent = connect(6, ClientKind::Cli, false, "", wire::VERSION);
		let delegated = connect(17, ClientKind::Cli, false, "", wire::VERSION);
		d.request(17, Request::ActFor { identity: d.local.clone() });
		assert!(!d.is_native_local(17));
		assert!(
			d.lease_action(17, InputAction::Claim(vec![(7, pid)]))
				.is_err()
		);
		drop(delegated);
		let claim = || InputAction::Claim(vec![(7, pid)]);
		let write = |grant, sequence, text: &str, enter| InputAction::Write {
			grant,
			sequence,
			pane: 7,
			text: text.into(),
			enter,
		};
		let raw = |s: &str| Request::Input { pane: 7, bytes: s.as_bytes().to_vec().into() };
		for id in [2, 3, 4] {
			assert!(d.lease_action(id, claim()).is_err());
		}
		for pairs in [vec![], vec![(7, 0)], vec![(7, pid), (7, pid)], vec![(7, pid), (8, pid)]] {
			assert!(d.lease_action(1, InputAction::Claim(pairs)).is_err());
		}
		#[cfg(windows)]
		{
			let shell = d.panes[&7].program.clone();
			use crate::daemon::server::broadcast::Link;
			d.groups.launches.insert(7, Link::ManualOnly);
			assert!(d.lease_action(1, claim()).is_err());
			d.groups.launches.remove(&7);
			for program in ["mint-device.exe", r"C:\bin\MINT-SSH.EXE"] {
				d.panes.get_mut(&7).unwrap().program = program.to_owned();
				assert!(d.lease_action(1, claim()).is_err());
				d.groups
					.launches
					.insert(7, Link::Channel(format!("{}-missing", std::process::id())));
				assert!(d.lease_action(1, claim()).is_err());
				d.groups.launches.remove(&7);
			}
			d.panes.get_mut(&7).unwrap().program = shell;
			// Losing a submission during takeover must complete the pending
			// request with an unknown result, never a success or rejection.
			let grant = d.lease_action(1, claim()).unwrap();
			d.leases.posted.insert(1, (40, grant));
			d.leases.end(7);
			d.poll_script_links(false);
			assert!(heard(&cli).contains(&Reply::InputLease { id: 40, grant: 0 }));
			assert!(!d.leases.awaiting_receipts());
		}
		d.request(1, Request::InputLease { id: 41, action: claim() });
		let grant = heard(&cli)
			.iter()
			.find_map(|r| match r {
				Reply::InputLease { id: 41, grant } => Some(*grant),
				_ => None,
			})
			.unwrap();
		let focus = |on| Request::InputLease { id: 0, action: InputAction::ViewerFocus(on) };
		d.request(2, focus(true));
		assert_eq!(d.lease_action(2, InputAction::Inspect(7)), Ok(grant));
		let revoke = InputAction::Takeover { pane: 7, grant };
		d.request(2, focus(false));
		assert!(d.lease_action(2, revoke.clone()).is_err());
		d.request(2, focus(true));
		// Returning to the same process is not consent to the old dialog.
		assert!(d.lease_action(2, revoke.clone()).is_err());
		assert_eq!(d.lease_action(2, InputAction::Inspect(7)), Ok(grant));
		for id in [1, 3, 5] {
			assert!(d.lease_action(id, revoke.clone()).is_err());
		}
		assert!(d.lease_action(6, write(grant, 1, "bad", true)).is_err());
		let debug = format!("{:?}", Request::InputLease {
			id:     77,
			action: write(grant, 1, "synthetic-secret", true),
		});
		assert!(!debug.contains("synthetic-secret"));
		d.request(1, Request::Inspect { id: 76 });
		assert!(
			heard(&cli)
				.iter()
				.any(|r| matches!(r, Reply::Inspect { id: 76, .. }))
		);
		let before = d.panes[&7].last_input_at;
		for report in ["\x1b[I", "\x1b[O"] {
			d.request(2, raw(report));
			assert!(
				!heard(&gui)
					.iter()
					.any(|r| matches!(r, Reply::SleepAnswer { .. }))
			);
			d.request(1, raw(report));
			assert!(
				heard(&cli)
					.iter()
					.any(|r| matches!(r, Reply::SleepAnswer { input: true, .. }))
			);
		}
		for (id, rx) in [(1, &cli), (2, &gui), (3, &remote), (6, &agent)] {
			for request in [
				raw("bad"),
				Request::Key { pane: 7, key: "Up".into(), mods: Mods::EMPTY },
				Request::Paste { pane: 7, text: "bad".into(), flavors: Vec::new() },
				Request::Mouse {
					pane:   7,
					action: MouseAction::Motion,
					button: None,
					col:    0,
					row:    0,
					mods:   Mods::EMPTY,
				},
			] {
				d.request(id, request);
				assert!(heard(rx).iter().any(|r|matches!(r,Reply::SleepAnswer{pane:7,input:true,error:Some(msg),..} if crate::daemon::client::input_lease_conflict(msg)==Some(grant))));
			}
		}
		d.pane_input(0, 7, raw("plugin"));
		d.deliver_input(2, raw("late"));
		assert_eq!(d.panes[&7].last_input_at, before);
		d.lease_action(2, revoke.clone()).unwrap();
		assert!(heard(&cli).contains(&Reply::InputLease { id: 0, grant }));
		let next = d.lease_action(1, claim()).unwrap();
		assert!(d.lease_action(2, revoke).is_err());
		assert!(d.lease_action(1, InputAction::Release(grant)).is_err());
		assert!(d.lease_action(1, write(grant, 1, "bad", true)).is_err());
		assert_eq!(d.lease_action(1, write(next, 1, "echo ok", false)), Ok(next));
		assert_eq!(d.lease_action(1, write(next, 2, ">script.out", true)), Ok(next));
		assert!(d.lease_action(1, write(next, 2, "bad", true)).is_err());
		assert_eq!(d.leases.current(7), None);
		for bad in ["", "\r", "a\nb", "\t", "\x1b", "a\u{202e}", &"字".repeat(1366)] {
			let g = d.lease_action(1, claim()).unwrap();
			assert!(d.lease_action(1, write(g, 1, bad, true)).is_err());
			assert_eq!(d.leases.current(7), None);
		}
		let g = d.lease_action(1, claim()).unwrap();
		d.leases.batches.get_mut(&1).unwrap().remaining = 3;
		assert!(d.lease_action(1, write(g, 1, "bad", true)).is_err());
		let g = d.lease_action(1, claim()).unwrap();
		d.leases.batches.get_mut(&1).unwrap().next = MAX_STEPS + 1;
		assert!(
			d.lease_action(1, write(g, MAX_STEPS + 1, "bad", true))
				.is_err()
		);
		let g = d.lease_action(1, claim()).unwrap();
		d.panes.get_mut(&7).unwrap().instance += 1;
		assert!(d.lease_action(1, write(g, 1, "bad", true)).is_err());
		let g = d.lease_action(1, claim()).unwrap();
		d.request(1, Request::InputLease { id: 0, action: InputAction::Release(g) });
		assert_eq!(d.leases.current(7), None);
		d.lease_action(1, claim()).unwrap();
		d.note(Note::Gone(1));
		assert_eq!(d.leases.current(7), None);
		d.request(2, raw("echo manual>manual.out\r"));
		let last = d.lease_action(6, claim()).unwrap();
		d.lease_action(6, write(last, 1, "exit", true)).unwrap();
		let deadline = Instant::now() + Duration::from_secs(8);
		while Instant::now() < deadline {
			d.pane_wrote(7);
			d.reap();
			if d.panes[&7].exited.is_some() {
				break;
			}
			std::thread::sleep(Duration::from_millis(15));
		}
		assert_eq!(d.panes[&7].exited, Some(0));
		assert_eq!(d.leases.current(7), None);
		for (file, value) in [("script.out", "ok"), ("manual.out", "manual")] {
			assert_eq!(
				std::fs::read_to_string(dir.path().join(file))
					.unwrap()
					.trim(),
				value
			);
		}
	}
}
