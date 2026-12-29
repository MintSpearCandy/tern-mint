//! Replicate only explicit manual input. The source follows the ordinary
//! input path. No selection survives its owning connection or an interruption.
#[cfg(windows)]
pub(super) mod pipe;

use stencil_hash::HashMap;
use stencil_term::{Key, Mods};

use super::{
	Client, ClientKind, Daemon, Reply, Request,
	wire::{self, Broadcast},
};

struct Recipient {
	pane:     u64,
	pid:      u32,
	instance: u64,
	#[cfg(windows)]
	peer:     Option<pipe::Peer>,
}
/// Track only the set of matching prefix lengths across successive text
/// events. This handles non-echoing programs without retaining typed text.
struct Prefixes([u32; Broadcast::PROMPTS.len()]);

impl Prefixes {
	fn blocked(&mut self, text: &str) -> bool {
		for b in text.bytes() {
			for (&word, states) in Broadcast::PROMPTS.iter().zip(&mut self.0) {
				let mut candidates = (*states << 1) | 1;
				*states = 0;
				while candidates != 0 {
					let at = candidates.trailing_zeros() as usize;
					candidates &= candidates - 1;
					if word.as_bytes()[at] == b.to_ascii_lowercase() {
						if at + 1 == word.len() {
							return true;
						}
						*states |= 1 << at;
					}
				}
			}
		}
		false
	}
}

struct Group {
	prefixes: Prefixes,
	token:    u64,
	targets:  Vec<Recipient>,
}

#[derive(Default)]
pub(super) struct Groups {
	groups:              HashMap<u64, Group>, // local window connection -> fixed membership
	owners:              HashMap<u64, u64>,
	#[cfg(windows)]
	pub(super) launches: HashMap<u64, Link>,
}

// A project task deliberately erases its program on spawn. Remember only
// the input policy so a build cannot be mistaken for an ordinary PTY
// during SSH authentication. Never retain its plan or connection arguments.
#[cfg(windows)]
pub(super) enum Link {
	Channel(String),
	ManualOnly,
}

#[cfg(windows)]
impl Link {
	pub(super) fn channel(&self) -> Option<&str> {
		match self {
			Self::Channel(id) => Some(id),
			Self::ManualOnly => None,
		}
	}
}

type Clients = super::HashMap<u64, Client>;

#[cfg(windows)]
pub(super) fn prepare(
	program: &str,
	args: &[String],
	env: &mut Vec<(String, String)>,
) -> Option<String> {
	if !pipe::helper(program)
		|| !args
			.iter()
			.any(|arg| matches!(arg.as_str(), "--files-channel" | "--debug-channel"))
	{
		return None;
	}
	let mut bytes = [0; 16];
	getrandom::fill(&mut bytes).ok()?;
	let id = stencil_encoding::hex::encode(&bytes);
	env.retain(|(key, _)| !key.eq_ignore_ascii_case("TERN_MINT_SYNC"));
	env.push(("TERN_MINT_SYNC".into(), format!("{id}:{}", std::process::id())));
	Some(id)
}

impl Groups {
	#[cfg(windows)]
	pub(super) fn rx_ticket(
		&self,
		pane: u64,
		program: &str,
		pid: u32,
		reader: u32,
	) -> Option<String> {
		if !pipe::helper(program) {
			return None;
		}
		pipe::Peer::grant(self.launches.get(&pane)?.channel()?, pid, reader)
	}

	#[cfg(windows)]
	pub(super) fn check_links(&mut self, clients: &Clients) {
		let mut lost = Vec::new();
		for group in self.groups.values_mut() {
			if group
				.targets
				.iter_mut()
				.any(|t| t.peer.as_mut().is_some_and(|p| !p.live()))
			{
				lost.push(group.targets[0].pane);
			}
		}
		for pane in lost {
			self.end(pane, clients);
		}
	}

	pub(super) fn includes(&self, pane: u64) -> bool {
		self.owners.contains_key(&pane)
	}

	pub(super) fn leave(&mut self, owner: u64) {
		if let Some(group) = self.groups.remove(&owner) {
			for target in group.targets {
				self.owners.remove(&target.pane);
			}
		}
	}

	pub(super) fn end_window(&mut self, from: u64, clients: &Clients) {
		if let Some(group) = self.groups.get(&from) {
			self.end(group.targets[0].pane, clients);
		}
	}

	pub(super) fn end(&mut self, pane: u64, clients: &Clients) {
		if let Some(&owner) = self.owners.get(&pane) {
			let token = self.groups[&owner].token;
			self.leave(owner);
			if let Some(c) = clients.get(&owner) {
				c.send(&Reply::Broadcast { token, active: false });
			}
		}
	}

	/// Never hold back an independent writer. It ends the group instead.
	pub(super) fn check_writer(&mut self, from: u64, request: &Request, clients: &Clients) {
		if self.owners.is_empty() {
			return;
		}
		let pane = match *request {
			Request::Input { pane, .. }
			| Request::Key { pane, .. }
			| Request::Mouse { pane, .. }
			| Request::Paste { pane, .. } => pane,
			_ => return,
		};
		if let Some(&owner) = self.owners.get(&pane)
			&& (owner != from || self.groups[&owner].targets[0].pane != pane)
		{
			self.end(pane, clients);
		}
	}
}

impl Daemon {
	fn select_recipients(&mut self, from: u64, pairs: Vec<(u64, u32)>) -> Option<Vec<Recipient>> {
		if !(2..=16).contains(&pairs.len()) || self.groups.groups.len() >= 64 {
			return None;
		}
		let mut targets = Vec::with_capacity(pairs.len());
		for (pane, pid) in pairs {
			if self.groups.includes(pane)
				|| self.leases.current(pane).is_some()
				|| targets
					.iter()
					.any(|t: &Recipient| t.pid == pid || t.pane == pane)
			{
				return None;
			}
			let instance = self.ready_target(from, pane, pid).ok()?;
			// A helper can outlive its connection and enter an unrelated prompt.
			#[cfg(windows)]
			let peer = if pipe::helper(&self.panes[&pane].program) {
				Some(pipe::Peer::open(self.groups.launches.get(&pane)?.channel()?, pid)?)
			} else {
				None
			};
			if !Broadcast::start_ready(&self.panes[&pane].term) {
				return None;
			}
			targets.push(Recipient {
				pane,
				pid,
				instance,
				#[cfg(windows)]
				peer,
			});
		}
		Some(targets)
	}

	pub(super) fn copy_input(&mut self, from: u64, token: u64, action: Broadcast) {
		if token == 0
			|| !self.clients.get(&from).is_some_and(|c| {
				c.conn.ready
					&& c.conn.kind == ClientKind::Window
					&& !c.key.every
					&& c.conn.version >= wire::BROADCAST_LEVEL
			}) {
			return;
		}
		if !self.is_native_local(from) || self.manual_epoch(from).is_none() {
			self.groups.leave(from);
			self.send(from, &Reply::Broadcast { token, active: false });
			return;
		}
		if let Broadcast::Start(pairs) = action {
			self.groups.leave(from);
			let selected = self.select_recipients(from, pairs);
			let active = selected.is_some();
			if let Some(targets) = selected {
				for t in &targets {
					self.groups.owners.insert(t.pane, from);
				}
				self.groups.groups.insert(from, Group {
					token,
					targets,
					prefixes: Prefixes([0; Broadcast::PROMPTS.len()]),
				});
			}
			self.send(from, &Reply::Broadcast { token, active });
			return;
		}
		let Some(group) = self.groups.groups.get(&from).filter(|g| g.token == token) else {
			return;
		};
		if matches!(action, Broadcast::Stop) {
			self.groups.leave(from);
			return;
		}
		// Password/alt-screen changes are also checked on every output pump.
		// Check again on each write to catch termios changes without output.
		let source = group.targets[0].pane;
		if !group.targets.iter().all(|t| {
			self.ready_target(from, t.pane, t.pid) == Ok(t.instance)
				&& Broadcast::ready(&self.panes[&t.pane].term)
		}) {
			self.groups.end(source, &self.clients);
			return;
		}
		let peers = group
			.targets
			.iter()
			.skip(1)
			.filter(|t| {
				#[cfg(windows)]
				{
					t.peer.is_none()
				}
				#[cfg(not(windows))]
				{
					let _ = t;
					true
				}
			})
			.map(|t| t.pane)
			.collect::<Vec<_>>();
		if let Some(group) = self.groups.groups.get_mut(&from) {
			match &action {
				Broadcast::Text(s) | Broadcast::Paste(s)
					if s.len() > 1024 || group.prefixes.blocked(s) =>
				{
					self.groups.end(source, &self.clients);
					return;
				},
				Broadcast::Key(name, _) if name == "Enter" || name == "c" => group.prefixes.0.fill(0),
				_ => {},
			}
			#[cfg(windows)]
			if group
				.targets
				.iter_mut()
				.any(|t| t.peer.as_mut().is_some_and(|p| !p.live()))
				|| group
					.targets
					.iter_mut()
					.skip(1)
					.any(|t| t.peer.as_mut().is_some_and(|p| !p.send(&action)))
			{
				self.groups.end(source, &self.clients);
				return;
			}
		}
		match action {
			Broadcast::Text(s) if Broadcast::printable(&s) => {
				for pane in peers {
					self.input(from, pane, s.as_bytes());
				}
			},
			Broadcast::Paste(s) if Broadcast::printable(&s) => {
				for pane in peers {
					self.paste(pane, &s, Vec::new());
				}
			},
			Broadcast::Key(name, mods)
				if let Some(key) = wire::key_named(&name)
					&& (mods == Mods::EMPTY
						&& matches!(
							key,
							Key::Enter
								| Key::Backspace
								| Key::Delete
								| Key::Tab
								| Key::Home
								| Key::End
								| Key::Left
								| Key::Right
								| Key::Up
								| Key::Down
								| Key::Escape
						)
						|| mods == Mods::CTRL && key == Key::Char('c')) =>
			{
				for pane in peers {
					if let Some(p) = self.panes.get_mut(&pane) {
						p.last_input_at = std::time::Instant::now();
						if !p.term.press(key, mods) {
							self.groups.end(source, &self.clients);
							break;
						}
					}
				}
			},
			_ => self.groups.end(source, &self.clients),
		}
	}
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use stencil_term::Terminal;

	use super::*;
	use crate::daemon::{
		server::{
			Note, Store, channel,
			tests::{fed_pane, heard, join},
		},
		wire::InputAction,
	};
	#[test]
	fn broadcast_prompt_and_paste_guards() {
		for marker in Broadcast::PROMPTS {
			assert!(marker.len() <= 32);
			let mut p = Prefixes([0; Broadcast::PROMPTS.len()]);
			assert!(marker.chars().any(|ch| p.blocked(&ch.to_string())));
		}
		for bad in [
			"",
			"x\r",
			"x\ny",
			"\x1b[0m",
			"otp:",
			"请输密码",
			"Enter Passphrase:",
			"api_KEY=test",
			"Bearer test",
			"a\u{202e}",
			&"a".repeat(1025),
		] {
			assert!(!Broadcast::printable(bad));
		}
		assert!(Broadcast::printable("echo 测试"));
		assert!(Broadcast::printable(" "));
		assert!(
			!format!("{:?}", Broadcast::Paste("private payload".into())).contains("private payload")
		);
	}

	#[test]
	fn broadcast_only_selected_peers_until_conflict_or_cancel() {
		let dir = tempfile::tempdir().unwrap();
		#[cfg(windows)]
		let (program, args) = ("cmd.exe", &["/D", "/Q", "/K"][..]);
		#[cfg(unix)]
		let (program, args) = ("/bin/sh", &[][..]);
		let (_wake, notes) = channel().unwrap();
		let mut d = Daemon::new(std::path::Path::new("daemon.sock"), Store::new(None), notes);
		let mut targets = Vec::new();
		for pane in [7, 8] {
			let path = dir.path().join(pane.to_string());
			std::fs::create_dir(&path).unwrap();
			let term =
				Terminal::spawn_command(program, args, &path, 80, 10, stencil_thread::Wake::Noop)
					.unwrap();
			targets.push((pane, term.child_pid().unwrap()));
			fed_pane(&mut d, pane, "");
			d.panes.get_mut(&pane).unwrap().term = term;
		}
		let mut connect = |id, kind, remote: bool, version| {
			let rx = join(&mut d, id);
			d.request(id, Request::Hello {
				kind,
				identity: remote.then(|| d.local.clone()),
				version,
				window: String::new(),
				fresh: false,
				every: false,
				native: !remote,
			});
			heard(&rx);
			rx
		};
		let window = connect(1, ClientKind::Window, false, wire::VERSION);
		let cli = connect(2, ClientKind::Cli, false, wire::VERSION);
		let _remote = connect(3, ClientKind::Window, true, wire::VERSION);
		let _old = connect(4, ClientKind::Window, false, wire::BROADCAST_LEVEL - 1);
		let relay = connect(9, ClientKind::Window, false, wire::VERSION);
		d.clients.get_mut(&9).unwrap().conn.native = false;
		d.copy_input(9, 1, Broadcast::Start(targets.clone()));
		assert!(heard(&relay).contains(&Reply::Broadcast { token: 1, active: false }));
		assert!(d.groups.owners.is_empty());
		let start = || Broadcast::Start(targets.clone());
		let send = |d: &mut Daemon, token, action| d.request(1, Request::Broadcast { token, action });
		for id in [2, 3, 4] {
			d.request(id, Request::Broadcast { token: 1, action: start() });
			assert!(d.groups.owners.is_empty());
		}
		for bad in [vec![targets[0]], vec![targets[0]; 2], vec![targets[0], (8, 0)]] {
			send(&mut d, 2, Broadcast::Start(bad));
			assert!(heard(&window).contains(&Reply::Broadcast { token: 2, active: false }));
		}
		#[cfg(windows)]
		{
			let ordinary = std::mem::replace(
				&mut d.panes.get_mut(&8).unwrap().program,
				"mint-device.exe".to_owned(),
			);
			send(&mut d, 2, start());
			assert!(heard(&window).contains(&Reply::Broadcast { token: 2, active: false }));
			let mut env = vec![("tern_mint_sync".to_string(), "old".to_string())];
			assert!(prepare("cmd.exe", &["--debug-channel".into()], &mut env).is_none());
			let id = prepare("mint-device.exe", &["--debug-channel".into()], &mut env).unwrap();
			assert_eq!(env.len(), 1);
			assert_eq!(env[0].1, format!("{id}:{}", std::process::id()));
			d.groups.launches.insert(8, Link::Channel(id));
			send(&mut d, 2, start());
			assert!(heard(&window).contains(&Reply::Broadcast { token: 2, active: false }));
			d.panes.get_mut(&8).unwrap().program = ordinary;
		}
		let focus = |on| Request::InputLease { id: 0, action: InputAction::ViewerFocus(on) };
		d.request(1, focus(true));
		send(&mut d, 61, start());
		assert!(d.groups.includes(7));
		d.request(1, focus(false));
		assert!(heard(&window).contains(&Reply::Broadcast { token: 61, active: false }));
		assert!(!d.groups.includes(7));
		send(&mut d, 62, start());
		assert!(heard(&window).contains(&Reply::Broadcast { token: 62, active: false }));
		d.request(1, focus(true));
		send(&mut d, 3, start());
		assert!(heard(&window).contains(&Reply::Broadcast { token: 3, active: true }));
		let raw = |s: &str| Request::Input { pane: 7, bytes: s.as_bytes().to_vec().into() };
		d.request(1, raw("echo local>local.out\r"));
		send(&mut d, 3, Broadcast::Text("echo ".into()));
		send(&mut d, 3, Broadcast::Paste("peer>peer.out".into()));
		send(&mut d, 3, Broadcast::Key("Enter".into(), Mods::EMPTY));
		assert!(d.groups.includes(7));
		let before = d.panes[&8].last_input_at;
		d.request(2, Request::InputLease {
			id:     30,
			action: InputAction::Claim(vec![targets[0]]),
		});
		let grant = heard(&cli)
			.iter()
			.find_map(|r| match r {
				Reply::InputLease { id: 30, grant } => Some(*grant),
				_ => None,
			})
			.unwrap();
		assert!(heard(&window).contains(&Reply::Broadcast { token: 3, active: false }));
		send(&mut d, 4, start());
		assert!(heard(&window).contains(&Reply::Broadcast { token: 4, active: false }));
		d.request(2, Request::InputLease { id: 0, action: InputAction::Release(grant) });
		send(&mut d, 3, Broadcast::Text("stale".into()));
		send(&mut d, 5, start());
		send(&mut d, 3, Broadcast::Stop);
		assert!(d.groups.includes(7));
		send(&mut d, 5, Broadcast::Paste("ignored\n".into()));
		send(&mut d, 5, Broadcast::Key("Enter".into(), Mods::EMPTY));
		assert!(!d.groups.includes(8));
		send(&mut d, 6, start());
		d.panes.get_mut(&8).unwrap().instance += 1;
		send(&mut d, 6, Broadcast::Text("late".into()));
		assert!(!d.groups.includes(8));
		send(&mut d, 7, start());
		send(&mut d, 7, Broadcast::Stop);
		send(&mut d, 7, Broadcast::Text("late".into()));
		assert_eq!(d.panes[&8].last_input_at, before);
		send(&mut d, 8, start());
		assert!(d.groups.includes(7));
		d.note(Note::Gone(1));
		assert!(!d.groups.includes(8));
		for pane in [7, 8] {
			d.request(2, Request::Input { pane, bytes: b"exit\r".to_vec().into() });
		}
		let deadline = Instant::now() + Duration::from_secs(8);
		while Instant::now() < deadline {
			for pane in [7, 8] {
				d.pane_wrote(pane);
			}
			d.reap();
			if [7, 8].iter().all(|p| d.panes[p].exited.is_some()) {
				break;
			}
			std::thread::sleep(Duration::from_millis(15));
		}
		for (id, expected, other) in [(7, "local", "peer"), (8, "peer", "local")] {
			let path = dir.path().join(id.to_string());
			assert_eq!(d.panes[&id].exited, Some(0));
			assert_eq!(
				std::fs::read_to_string(path.join(format!("{expected}.out")))
					.unwrap()
					.trim(),
				expected
			);
			assert!(!path.join(format!("{other}.out")).exists());
		}
	}
}
