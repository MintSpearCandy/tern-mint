//! Explicit retention moves an existing local PTY, never a command or a
//! snapshot. A dedicated, initially empty session needs no marker process.
//! The script's legacy area is read-only until a specific move is confirmed.

use std::{path::PathBuf, time::SystemTime};

use serde::{Deserialize, Serialize};
use stencil_i18n::tr;

use super::{
	Session, Space,
	hosts::{LOCAL, host_of, native},
	webdata,
};
use crate::mint_store;

const NAME: &str = "Mint-Kept";
pub(crate) const LEGACY: &str = "Mint-Retained";

mod legacy;
pub(crate) use legacy::Origin;

pub(crate) fn reserved(name: &str) -> bool {
	name.eq_ignore_ascii_case(NAME) || name.eq_ignore_ascii_case(LEGACY)
}

/// Transient origin for the close review. Never persist a command or replay it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
	Terminal,
	Task,
	Build,
	Service([u8; 16]),
}

impl Purpose {
	pub(crate) fn service(name: &str) -> Self {
		use sha2::{Digest as _, Sha256};
		let hash = Sha256::digest(name.to_ascii_lowercase());
		let mut key = [0; 16];
		key.copy_from_slice(&hash[..16]);
		Self::Service(key)
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Process {
	pid:     u32,
	started: SystemTime,
}

fn live(s: &Session, pane: u64) -> Option<Process> {
	if !s.local_settled() || host_of(pane) != LOCAL {
		return None;
	}
	// A locally spawned fallback shell has no daemon to keep it.
	let pid = s.client_of(pane)?.local_child_pid(native(pane))?;
	if s.local_child_pid(s.pane(pane)?)? != pid {
		return None;
	}
	let started = stencil_os::process::started(pid)?;
	stencil_os::process::alive(pid).then_some(Process { pid, started })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Destination {
	pub(crate) id:   u64,
	pub(crate) name: String,
	key:             String,
}

impl From<&Space> for Destination {
	fn from(area: &Space) -> Self {
		Self { id: area.id, name: area.name.clone(), key: area.key.clone() }
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
	pub(crate) pane:   u64,
	pub(crate) source: Destination,
	process:           Process,
}

impl Ticket {
	pub(crate) const fn pid(&self) -> u32 {
		self.process.pid
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Held {
	pane:    u64,
	process: Process,
	awake:   bool,
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
	space: u64,
	key:   String,
	held:  Vec<Held>,
}

impl Binding {
	fn owns(&self, area: &Space) -> bool {
		self.space == area.id && !self.key.is_empty() && self.key == area.key
	}

	fn record(&self, ticket: &Ticket) -> Option<&Held> {
		self
			.held
			.iter()
			.find(|h| h.pane == ticket.pane && h.process == ticket.process)
	}
}

pub(crate) struct List {
	pub(crate) entries:     Vec<Ticket>,
	pub(crate) unavailable: usize,
}

pub(crate) struct Shelf {
	path:  PathBuf,
	probe: fn(&Session, u64) -> Option<Process>,
	kept:  fn(&Session, u64) -> bool,
}

fn stale() -> String {
	tr!("mint_keep.stale").into_owned()
}
fn invalid() -> String {
	tr!("mint_keep.invalid").into_owned()
}

fn blocked(s: &Session, id: u64) -> bool {
	if s
		.pane(id)
		.is_none_or(|p| p.end_on_success || p.is_workplane())
	{
		return true;
	}
	let Some(tab) = s.tab_of(id).and_then(|index| s.tabs.get(index)) else {
		return true;
	};
	!tab.root.leaves().contains(&id)
		|| tab.pips.iter().any(|pip| pip.owner == id)
		|| !tab.sheets.is_empty()
		|| tab.glimpse.is_some()
}

impl Shelf {
	pub(crate) fn current(s: &Session) -> Result<Self, String> {
		if !s.window_key().is_empty() || s.current_host() != LOCAL || !s.local_settled() {
			return Err(tr!("mint_keep.local").into_owned());
		}
		let dir = mint_store::profile()?;
		let path = dir.parent().ok_or_else(invalid)?.join("mint-kept.json");
		Ok(Self { path, probe: live, kept: Session::keeps_open })
	}

	fn read(&self) -> Result<Binding, String> {
		let Some(data) = mint_store::read(&self.path, 1 << 20)? else {
			return Ok(Binding::default());
		};
		let b: Binding = serde_json::from_slice(&data).map_err(|_| invalid())?;
		let mut seen = std::collections::BTreeSet::new();
		if b.key.is_empty() || b.held.iter().any(|h| !seen.insert(h.pane)) {
			return Err(invalid());
		}
		Ok(b)
	}

	fn save(&self, b: &Binding) -> Result<(), String> {
		mint_store::write(&self.path, &serde_json::to_vec(b).map_err(|_| invalid())?)
	}

	fn area<'a>(&self, s: &'a Session, b: &Binding) -> Result<Option<&'a Space>, String> {
		let mut matches = s.spaces.iter().filter(|sp| {
			host_of(sp.id) == LOCAL && (sp.name.eq_ignore_ascii_case(NAME) || b.owns(sp))
		});
		let Some(area) = matches.next() else {
			return Ok(None);
		};
		if matches.next().is_some() || !b.owns(area) || !area.name.eq_ignore_ascii_case(NAME) {
			return Err(tr!("mint_keep.collision").into_owned());
		}
		Ok(Some(area))
	}

	fn ticket(&self, s: &Session, pane: u64) -> Result<Ticket, String> {
		let area = s
			.pane_space(pane)
			.and_then(|id| s.space_of(id))
			.ok_or_else(stale)?;
		if host_of(pane) != LOCAL || host_of(area.id) != LOCAL || !s.window_key().is_empty() {
			return Err(tr!("mint_keep.local").into_owned());
		}
		if area.locked {
			return Err(tr!("mint_keep.locked").into_owned());
		}
		if blocked(s, pane) {
			return Err(tr!("mint_keep.dependents").into_owned());
		}
		let process = (self.probe)(s, pane).ok_or_else(|| tr!("mint_keep.live"))?;
		Ok(Ticket { pane, source: area.into(), process })
	}

	pub(crate) fn capture(&self, s: &Session, pane: u64) -> Result<Ticket, String> {
		let ticket = self.ticket(s, pane)?;
		let b = self.read()?;
		let dedicated =
			reserved(&ticket.source.name) || s.space_of(ticket.source.id).is_some_and(|sp| b.owns(sp));
		if dedicated
			&& (self.area(s, &b)?.is_none_or(|sp| sp.id != ticket.source.id)
				|| b.record(&ticket).is_none())
		{
			return Err(invalid());
		}
		Ok(ticket)
	}

	pub(crate) fn list(&self, s: &Session) -> Result<List, String> {
		let b = self.read()?;
		let Some(area) = self.area(s, &b)? else {
			return Ok(List { entries: Vec::new(), unavailable: b.held.len() });
		};
		if area.locked {
			return Err(tr!("mint_keep.locked").into_owned());
		}
		let mut list = List { entries: Vec::new(), unavailable: 0 };
		for held in &b.held {
			if s.pane_space(held.pane) != Some(area.id) {
				continue;
			}
			match self.ticket(s, held.pane) {
				Ok(ticket) if held.process == ticket.process => list.entries.push(ticket),
				_ => list.unavailable += 1,
			}
		}
		Ok(list)
	}

	pub(crate) fn retain(&self, s: &mut Session, ticket: &Ticket) -> Result<(), String> {
		if &self.capture(s, ticket.pane)? != ticket {
			return Err(stale());
		}
		if reserved(&ticket.source.name) {
			return Err(tr!("mint_keep.already").into_owned());
		}
		self.store(s, ticket, None)
	}

	fn store(
		&self,
		s: &mut Session,
		ticket: &Ticket,
		origin: Option<&Origin>,
	) -> Result<(), String> {
		let mut b = self.read()?;
		if let Some(origin) = origin {
			self.verify_in(s, &b, ticket, origin)?;
		}
		let new_area = match self.area(s, &b)? {
			Some(area) if area.locked => return Err(tr!("mint_keep.locked").into_owned()),
			Some(_) => None,
			None => {
				b = Binding { space: s.id_on(LOCAL), key: webdata::space_key(), held: Vec::new() };
				Some(Space {
					id:         b.space,
					shared_tab: None,
					name:       NAME.to_owned(),
					key:        b.key.clone(),
					locked:     false,
					protected:  Vec::new(),
					folded:     false,
					note:       None,
					park:       Default::default(),
				})
			},
		};
		b.held
			.retain(|h| h.pane != ticket.pane && s.pane_space(h.pane) == Some(b.space));
		let awake = s.pane(ticket.pane).ok_or_else(stale)?.keep_awake;
		b.held
			.push(Held { pane: ticket.pane, process: ticket.process, awake });
		// Metadata first. Membership also requires the exact live process in
		// this session, so an interrupted move cannot claim the source pane.
		self.save(&b)?;
		if let Some(origin) = origin {
			if self.read()? != b {
				return Err(stale());
			}
			self.verify_in(s, &b, ticket, origin)?;
		} else if self.ticket(s, ticket.pane)? != *ticket {
			return Err(stale());
		}
		if let Some(area) = new_area {
			s.spaces.push(area);
		}
		if !s.move_pane_to_space(ticket.pane, b.space) {
			return Err(stale());
		}
		if !awake && let Some(client) = s.client_of(ticket.pane) {
			client.set_keep_awake(native(ticket.pane), true);
		}
		Ok(())
	}

	pub(crate) fn transfer(
		&self,
		s: &mut Session,
		ticket: &Ticket,
		dest: &Destination,
	) -> Result<(), String> {
		let current = self.capture(s, ticket.pane)?;
		if current != *ticket || !destinations(s, ticket).contains(dest) {
			return Err(stale());
		}
		let mut b = self.read()?;
		if s.space_of(dest.id).is_some_and(|sp| b.owns(sp)) {
			return Err(invalid());
		}
		let restore = if reserved(&ticket.source.name) {
			let awake = b.record(ticket).ok_or_else(stale)?.awake;
			b.held.retain(|h| h.pane != ticket.pane);
			Some(awake)
		} else {
			None
		};
		if self.ticket(s, ticket.pane)? != *ticket || !s.move_pane_to_space(ticket.pane, dest.id) {
			return Err(stale());
		}
		if let Some(awake) = restore {
			if !awake && let Some(client) = s.client_of(ticket.pane) {
				client.set_keep_awake(native(ticket.pane), false);
			}
			// A stale entry is inert outside the dedicated session. Never
			// undo a successful move or retry it on a metadata write error.
			self.save(&b).map_err(|_| tr!("mint_keep.cleanup"))?;
		}
		s.focus(ticket.pane);
		Ok(())
	}
}

pub(crate) fn destinations(s: &Session, ticket: &Ticket) -> Vec<Destination> {
	s.spaces
		.iter()
		.filter(|sp| {
			host_of(sp.id) == LOCAL && sp.id != ticket.source.id && !sp.locked && !reserved(&sp.name)
		})
		.map(Destination::from)
		.collect()
}

/// Closing a whole session also ends its parked cards. Include them in
/// confirmation even if they can no longer be retrieved from the shelf.
#[derive(PartialEq, Eq)]
pub(crate) struct Impact {
	pane:     u64,
	current:  Option<Process>,
	verified: Option<Ticket>,
}

impl Impact {
	pub(crate) fn label(&self) -> String {
		self
			.current
			.map_or_else(|| format!("#{}", self.pane), |p| format!("#{} · PID {}", self.pane, p.pid))
	}
}

pub(crate) fn impact(s: &Session, ids: &[u64]) -> Vec<Impact> {
	let shelf = Shelf::current(s).ok();
	let binding = shelf.as_ref().and_then(|sh| sh.read().ok());
	ids.iter()
		.filter_map(|&pane| {
			let area = s.pane_space(pane).and_then(|id| s.space_of(id))?;
			if host_of(area.id) != LOCAL
				|| !(area.name.eq_ignore_ascii_case(NAME)
					|| binding.as_ref().is_some_and(|b| b.owns(area)))
			{
				return None;
			}
			let current = live(s, pane);
			let verified = shelf.as_ref().and_then(|sh| {
				let b = binding.as_ref()?;
				if sh.area(s, b).ok()??.id != area.id {
					return None;
				}
				let t = sh.ticket(s, pane).ok()?;
				b.record(&t).map(|_| t)
			});
			Some(Impact { pane, current, verified })
		})
		.collect()
}

/// Only retire a confirmed binding when its pane is really gone. A
/// cancelled save or a window detaching may leave the terminal alive.
pub(crate) fn forget_closed(s: &Session, held: &[Impact]) {
	let Ok(shelf) = Shelf::current(s) else {
		return;
	};
	let Ok(mut binding) = shelf.read() else {
		return;
	};
	let count = binding.held.len();
	binding.held.retain(|h| {
		!held.iter().any(|i| {
			i.verified.as_ref().is_some_and(|t| {
				t.pane == h.pane
					&& t.process == h.process
					&& t.source.key == binding.key
					&& s.pane(t.pane).is_none()
			})
		})
	});
	if binding.held.len() != count && shelf.save(&binding).is_err() {
		tracing::warn!("could not prune closed Mint terminal records");
	}
}

#[cfg(test)]
mod tests;
