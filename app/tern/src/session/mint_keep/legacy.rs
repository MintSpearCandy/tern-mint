//! The script saved only the three IDs of an exited marker. They are not
//! per-process ownership records. Require the actual marker as well, then
//! preview each live pane separately and bind the choice to this snapshot.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
	session: u64,
	tab:     u64,
	block:   u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
	marker:         Marker,
	tab:            u64,
	pub(crate) cwd: PathBuf,
	target:         Option<Destination>,
}

fn mismatch() -> String {
	tr!("mint_keep.legacy_invalid").into_owned()
}

impl Shelf {
	fn marker(&self, s: &Session) -> Result<Option<Marker>, String> {
		let path = self.path.with_file_name("retained-session.json");
		let mut matches = s
			.spaces
			.iter()
			.filter(|sp| host_of(sp.id) == LOCAL && sp.name.eq_ignore_ascii_case(LEGACY));
		let first = matches.next();
		let Some(bytes) = mint_store::read(&path, 4096).map_err(|_| mismatch())? else {
			return if first.is_some() {
				Err(mismatch())
			} else {
				Ok(None)
			};
		};
		let m: Marker = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
			.map_err(|_| mismatch())?;
		let space = first.ok_or_else(mismatch)?;
		if matches.next().is_some()
			|| space.name != LEGACY
			|| space.id != m.session
			|| space.key.is_empty()
		{
			return Err(mismatch());
		}
		if space.locked {
			return Err(tr!("mint_keep.locked").into_owned());
		}
		let tab = s
			.tab_of(m.block)
			.and_then(|i| s.tabs.get(i))
			.ok_or_else(mismatch)?;
		let p = s.pane(m.block).ok_or_else(mismatch)?;
		if tab.id != m.tab
			|| tab.space != m.session
			|| tab.root.leaves() != [m.block]
			|| host_of(m.block) != LOCAL
			|| host_of(m.tab) != LOCAL
			|| !p.body.is_program()
			|| p.plugin.is_some()
			|| p.hibernated
			|| p.exited != Some(0)
			|| !(self.kept)(s, m.block)
			|| p.agent.command.as_deref() != Some("cmd.exe /d /c echo Mint-Retained")
			|| Some(dunce::simplified(&p.dir.path)) != path.parent().map(dunce::simplified)
		{
			return Err(mismatch());
		}
		Ok(Some(m))
	}

	fn origin(
		&self,
		s: &Session,
		m: &Marker,
		pane: u64,
		target: Option<Destination>,
	) -> Result<(Ticket, Origin), String> {
		let tab = s
			.tab_of(pane)
			.and_then(|i| s.tabs.get(i))
			.ok_or_else(stale)?;
		let p = s.pane(pane).ok_or_else(stale)?;
		// Retain gives each terminal a separate regular tab. Never move
		// dependent panes, a pinned file browser or the marker itself.
		if tab.space != m.session
			|| tab.id == m.tab
			|| tab.root.leaves() != [pane]
			|| !tab.pips.is_empty()
			|| !p.body.is_program()
			|| p.plugin.is_some()
		{
			return Err(stale());
		}
		let ticket = self.ticket(s, pane)?;
		Ok((ticket, Origin { marker: m.clone(), tab: tab.id, cwd: p.dir.path.clone(), target }))
	}

	pub(crate) fn legacy(&self, s: &Session) -> Result<(Vec<(Ticket, Origin)>, usize), String> {
		let Some(m) = self.marker(s)? else {
			return Ok((Vec::new(), 0));
		};
		let target = self.area(s, &self.read()?)?.map(Destination::from);
		let mut items = Vec::new();
		let mut skipped = 0;
		for tab in s
			.tabs
			.iter()
			.filter(|t| t.space == m.session && t.id != m.tab)
		{
			for pane in tab.root.leaves() {
				match self.origin(s, &m, pane, target.clone()) {
					Ok(row) => items.push(row),
					Err(_) => skipped += 1,
				}
			}
		}
		Ok((items, skipped))
	}

	pub(crate) fn verify(
		&self,
		s: &Session,
		ticket: &Ticket,
		origin: &Origin,
	) -> Result<(), String> {
		self.verify_in(s, &self.read()?, ticket, origin)
	}

	pub(super) fn verify_in(
		&self,
		s: &Session,
		binding: &Binding,
		ticket: &Ticket,
		origin: &Origin,
	) -> Result<(), String> {
		let m = self.marker(s)?.ok_or_else(mismatch)?;
		let target = self.area(s, binding)?.map(Destination::from);
		let (current, source) = self.origin(s, &m, ticket.pane, target)?;
		if current != *ticket || source != *origin {
			return Err(stale());
		}
		Ok(())
	}

	pub(crate) fn migrate(
		&self,
		s: &mut Session,
		ticket: &Ticket,
		origin: &Origin,
	) -> Result<(), String> {
		self.store(s, ticket, Some(origin))
	}
}
