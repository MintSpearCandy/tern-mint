//! Volatile proof of the exact saved SSH launch in this window. Rebuild
//! from the profile each time, never run anything from a terminated PTY.
use super::*;

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Ticket {
	/// The user's original display label, never a terminal-reported title.
	pub(crate) label: String,
	id:               String,
	revision:         String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Review {
	pub(crate) entry: Connection,
	pub(crate) jumps: Vec<Connection>,
	ticket:           Ticket,
	keys:             (Option<String>, serde_json::Value),
}

fn revision(
	host: &serde_json::Value,
	keys: &(Option<String>, serde_json::Value),
	entry: &Connection,
	hops: &[Connection],
) -> Result<String, String> {
	// Profile credential revisions are local proof, never helper arguments.
	let revisions: Vec<_> = std::iter::once(entry)
		.chain(hops)
		.map(|item| &item.credential_revision)
		.collect();
	Ok(digest(&serde_json::to_vec(&(host, &keys.0, &keys.1, revisions)).map_err(|_| IO)?))
}

pub(super) fn public_key(entry: &Connection) -> Result<Option<String>, String> {
	if entry.password {
		return Ok(None);
	}
	let bytes = read(Path::new(&entry.identity), 65536)?.ok_or(KEY)?;
	let pem = std::str::from_utf8(&bytes).map_err(|_| KEY)?;
	Ok(Some(PublicKey::from_private(pem).map_err(|_| KEY)?.fingerprint()))
}

/// An SFTP launch is never a ticket to open a shell. It must still bind
/// the target and jump keys, chain and credential revision for a retry.
pub(crate) struct Files {
	entry: Connection,
	route: RouteProof,
	key:   Option<String>,
}

impl Files {
	pub(crate) fn capture(entry: &Connection) -> Result<Self, String> {
		let store = Store::open(profile()?)?;
		store.ensure_current(entry)?;
		require(
			matches!(entry.kind, Kind::Ssh | Kind::Sftp) && valid_pin(&entry.fingerprint),
			STALE,
		)?;
		Ok(Self {
			entry: entry.clone(),
			route: RouteProof::capture(&store, entry)?,
			key:   public_key(entry)?,
		})
	}

	pub(crate) fn label(&self) -> &str {
		&self.entry.name
	}

	pub(crate) fn prepare(&self) -> Result<Vec<String>, String> {
		let store = Store::open(profile()?)?;
		let entry = &self.entry;
		store.ensure_current(entry)?;
		require(
			RouteProof::capture(&store, entry)? == self.route && public_key(entry)? == self.key,
			STALE,
		)?;
		let mut args = store.prepare(entry, &env::current_exe().map_err(|_| IO)?)?;
		require(args.pop().as_deref() == Some("shell"), STALE)?;
		args.push("files".into());
		Ok(args)
	}
}

impl Ticket {
	pub(crate) fn pinned(entry: &Connection) -> Result<Self, String> {
		Ok(Self::capture(&Store::open(profile()?)?, entry)?.0.ticket)
	}

	fn capture(store: &Store, entry: &Connection) -> Result<(Review, serde_json::Value), String> {
		require(
			entry.kind == Kind::Ssh && !entry.id.is_empty() && valid_pin(&entry.fingerprint),
			STALE,
		)?;
		store.ensure_current(entry)?;
		let host = store.launch_host(entry, false)?;
		let route = RouteProof::capture(store, entry)?;
		// The wire catalog includes auth, route and optional automation. An
		// identity file can be replaced without changing its path, so bind
		// the public half of every key as well.
		// Keep the original null / single fingerprint representation for
		// direct and single-hop launches. Only a chain needs an array.
		let keys = match route.keys.as_slice() {
			[] => serde_json::Value::Null,
			[key] => serde_json::json!(key),
			keys => serde_json::json!(keys),
		};
		let keys = (public_key(entry)?, keys);
		let revision = revision(&host, &keys, entry, &route.hops)?;
		let mut chars = entry.name.chars().filter(|&c| !matches!(c, '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'));
		let mut label: String = chars.by_ref().take(40).collect();
		if chars.next().is_some() {
			label.push('…');
		}
		let ticket = Self { id: entry.id.clone(), revision, label };
		Ok((Review { entry: entry.clone(), jumps: route.hops, ticket, keys }, host))
	}

	pub(crate) fn start(entry: &Connection) -> Result<(Vec<String>, Self), String> {
		let store = Store::open(profile()?)?;
		let (review, host) = Self::capture(&store, entry)?;
		let args =
			store.catalog(entry, client(&env::current_exe().map_err(|_| IO)?)?, host, "shell")?;
		Ok((args, review.ticket))
	}

	fn resolve(&self, store: &Store) -> Result<(Review, serde_json::Value), String> {
		let e = store.rows.iter().find(|e| e.id == self.id).ok_or(STALE)?;
		let (review, host) = Self::capture(store, e)?;
		require(review.ticket == *self, STALE)?;
		Ok((review, host))
	}

	pub(crate) fn review(&self) -> Result<Review, String> {
		self
			.resolve(&Store::open(profile()?)?)
			.map(|(review, _)| review)
	}
}

impl Review {
	/// Only a fresh, explicit review can amend the original saved profile.
	/// It changes the next launch. It never writes to the current shell.
	pub(crate) fn save_forwards(&self, rules: Vec<Forward>) -> Result<Ticket, String> {
		self.persist(&mut Store::open(profile()?)?, rules)
	}

	fn persist(&self, store: &mut Store, rules: Vec<Forward>) -> Result<Ticket, String> {
		let (current, _) = self.ticket.resolve(store)?;
		require(current == *self && rules != self.entry.forwards, STALE)?;
		let mut edited = self.entry.clone();
		edited.forwards = rules;
		// Keep the identity and jump keys bound to the original review. A key
		// file replaced during the write must still invalidate a future retry.
		let mut ticket = self.ticket.clone();
		ticket.revision =
			revision(&store.launch_host(&edited, false)?, &self.keys, &edited, &self.jumps)?;
		store.save_locked(Some(&self.entry), edited)?;
		Ok(ticket)
	}

	pub(crate) fn prepare(&self, login: bool) -> Result<Vec<String>, String> {
		let store = Store::open(profile()?)?;
		let (review, host) = self.ticket.resolve(&store)?;
		require(review == *self && (!login || !self.entry.login.is_empty()), STALE)?;
		let mut args = store.catalog(
			&self.entry,
			client(&env::current_exe().map_err(|_| IO)?)?,
			host,
			"shell",
		)?;
		// Only valid with a freshly attached GUI channel. Old helpers reject
		// the flag before authentication rather than running login by default.
		args.insert(1, if login { "--run-login" } else { "--skip-login" }.into());
		Ok(args)
	}
}
