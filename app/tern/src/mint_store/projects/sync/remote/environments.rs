//! Named drafts live outside the checkout. They never authorize a build.
//! An entry binds to one checkout and transport, not a display name.
use super::*;

#[cfg(test)]
mod tests;

fn invalid() -> String {
	tr!("mint_env.invalid").into_owned()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
	id:          String,
	fingerprint: String,
	transport:   String,
}

impl Binding {
	fn capture(t: &Target) -> Self {
		// Include authentication mode and key selection in the digest, never
		// persist credentials, key paths, login actions or forwarding rules.
		let stamp = |e: &Connection| {
			let mut fields = serde_json::json!([
				e.id,
				e.host,
				e.port,
				e.user,
				e.fingerprint,
				e.route,
				e.jump,
				e.proxy_host,
				e.proxy_port,
				e.proxy_user,
				e.password,
				e.interactive,
				e.remember,
				e.prompt,
				e.identity
			]);
			if !e.credential_revision.is_empty()
				&& let Some(values) = fields.as_array_mut()
			{
				values.push(serde_json::json!(e.credential_revision));
			}
			fields
		};
		let e = &t.endpoint;
		// Keep existing direct and single-jump bindings byte-for-byte stable.
		let mut stamps = vec![
			stamp(e),
			t.jump
				.as_ref()
				.map(stamp)
				.unwrap_or(serde_json::Value::Null),
		];
		if let Some(outer) = &t.outer {
			stamps.push(stamp(outer));
		}
		let bytes = serde_json::Value::Array(stamps).to_string();
		Self {
			id:          e.id.clone(),
			fingerprint: e.fingerprint.clone(),
			transport:   digest(bytes.as_bytes()),
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
	pub(crate) name:    String,
	pub(crate) options: Options,
	folder:             String,
	ssh:                Binding,
}

impl Entry {
	fn validate(&self) -> Result<(), String> {
		let hex = |s: &str, n| s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit());
		require(label(&self.name) && visible(&self.name), &tr!("mint_env.bad_name"))?;
		require(
			hex(&self.folder, 64)
				&& hex(&self.ssh.id, 32)
				&& valid_pin(&self.ssh.fingerprint)
				&& hex(&self.ssh.transport, 64),
			&invalid(),
		)?;
		self.options.validate()?;
		// A warning is still required. Arbitrary program arguments cannot
		// be classified reliably. Reject common explicit credential forms.
		for s in [&self.name, &self.options.base]
			.into_iter()
			.chain(&self.options.argv)
			.chain(&self.options.artifacts)
		{
			let value = s.to_ascii_lowercase();
			require(
				!["password", "passwd", "secret", "token", "api_key", "api-key", "apikey"]
					.iter()
					.any(|flag| {
						value.match_indices(*flag).any(|(at, _)| {
							let (before, after) = value.split_at(at);
							let suffix = &after[flag.len()..];
							(before.is_empty()
								|| before.ends_with(['-', '_', ' ', '/', '.'])
								|| before.ends_with("-d")
								|| before.ends_with("-p"))
								&& (suffix.is_empty() || suffix.starts_with(['=', ':', ' ']))
						})
					})
					&& !value.contains("authorization:")
					&& !value.contains("private key-----")
					&& !value.contains("bearer ")
					&& !(value.contains("://") && value.contains('@')),
				&tr!("mint_env.secret"),
			)?;
		}
		require(
			serde_json::to_vec(self).map_err(|_| invalid())?.len() <= 64 * 1024,
			&tr!("mint_env.limit"),
		)
	}
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
	path:    PathBuf,
	home:    Directory,
	folder:  String,
	version: Option<String>,
}

impl Snapshot {
	fn capture(book: &Book, session: &Identity) -> Result<Self, String> {
		book.verify()?;
		require(!session.locked, &stale())?;
		let p = book.bound(session).ok_or_else(stale)?;
		book.verify_root(p)?;
		let file = path()?;
		let home = file.parent().ok_or_else(err)?;
		separate(&p.root, home)?;
		Self::at(home, &book.owner(p).id, p)
	}

	fn at(home: &Path, owner: &str, p: &Project) -> Result<Self, String> {
		let key = digest(&serde_json::to_vec(&(owner, &p.id)).map_err(|_| err())?);
		let path = home.join(format!("build-environments-v1-{key}.json"));
		let identity = (key, canonical(&p.root)?, Directory::capture(&p.root)?);
		let folder = digest(&serde_json::to_vec(&identity).map_err(|_| err())?);
		Ok(Self { path, home: Directory::capture(home)?, folder, version: None })
	}

	fn unchanged(&self) -> Result<(), String> {
		let raw = rollback::bytes(&self.path)?;
		require(raw.as_deref().map(digest) == self.version, &tr!("mint_env.stale"))
	}

	pub(super) fn verify(&self, book: &Book, session: &Identity) -> Result<(), String> {
		let mut current = Self::capture(book, session)?;
		current.version.clone_from(&self.version);
		require(current == *self, &stale())?;
		self.unchanged()
	}
}

#[derive(Clone)]
pub(crate) struct Library {
	pub(crate) snapshot: Snapshot,
	pub(crate) entries:  Vec<Entry>,
}

impl Library {
	pub(crate) fn open(book: &Book, session: &Identity) -> Result<Self, String> {
		Self::read(Snapshot::capture(book, session)?)
	}

	fn read(mut snapshot: Snapshot) -> Result<Self, String> {
		let raw = rollback::bytes(&snapshot.path)?;
		snapshot.version = raw.as_deref().map(digest);
		let entries = match raw {
			Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| invalid())?,
			None => Vec::new(),
		};
		let library = Self { snapshot, entries };
		library.validate().map_err(|_| invalid())?;
		Ok(library)
	}

	fn validate(&self) -> Result<(), String> {
		require(self.entries.len() <= 32, &tr!("mint_env.limit"))?;
		let mut names = BTreeSet::new();
		for e in &self.entries {
			e.validate()?;
			require(names.insert(e.name.to_lowercase()), &tr!("mint_env.bad_name"))?;
		}
		Ok(())
	}

	pub(crate) fn resolve(&self, e: &Entry, targets: &[Target]) -> Option<usize> {
		if e.folder != self.snapshot.folder {
			return None;
		}
		targets
			.iter()
			.position(|t| t.endpoint.id == e.ssh.id && Binding::capture(t) == e.ssh)
	}

	pub(crate) fn change(
		mut self,
		book: &Book,
		session: &Identity,
		index: Option<usize>,
		draft: Option<(String, Options, Target)>,
	) -> Result<Self, String> {
		self.snapshot.verify(book, session)?;
		if let Some((name, options, target)) = draft {
			require(Target::available()?.contains(&target), &tr!("mint_env.stale"))?;
			let entry = Entry {
				name,
				options,
				folder: self.snapshot.folder.clone(),
				ssh: Binding::capture(&target),
			};
			if let Some(i) = index {
				*self.entries.get_mut(i).ok_or_else(stale)? = entry;
			} else {
				self.entries.push(entry);
			}
		} else {
			let i = index.ok_or_else(stale)?;
			require(i < self.entries.len(), &stale())?;
			self.entries.remove(i);
		}
		self.commit()?;
		Ok(self)
	}

	fn commit(&mut self) -> Result<(), String> {
		self.validate()?;
		let file = &self.snapshot.path;
		let lock = file.with_extension("lock");
		local(&lock)?;
		let guard = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
			.open(lock)
			.map_err(|_| invalid())?;
		guard.try_lock().map_err(|_| stale())?;
		let data = serde_json::to_vec(&self.entries).map_err(|_| invalid())?;
		require(data.len() <= LIMIT, &tr!("mint_env.limit"))?;
		self.snapshot.unchanged()?;
		write(file, &data).map_err(|_| invalid())?;
		self.snapshot.version = Some(digest(&data));
		Ok(())
	}
}
