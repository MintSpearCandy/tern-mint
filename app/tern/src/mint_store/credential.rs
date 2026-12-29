//! Store one credential through the bundled SSH helper. The desktop can ask
//! whether a credential exists, replace it or forget it. It cannot read it.
use std::{
	io::Write as _,
	os::windows::process::CommandExt as _,
	process::{Command, Stdio},
};

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use zeroize::Zeroizing;

use super::*;

const ERROR: &str = "无法管理 Windows 凭据，请重试 / Cannot manage the Windows credential";

/// Owned only by a single save job. Do not derive Debug, Clone or Serialize.
pub(crate) struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
	pub(crate) fn new(text: &str) -> Result<Self, String> {
		if !(1..=2048).contains(&text.len()) || text.contains(['\r', '\n', '\0']) {
			return Err(stencil_i18n::tr!("mint_settings.secret_invalid").into_owned());
		}
		Ok(Self(Zeroizing::new(text.as_bytes().to_vec())))
	}
}

#[derive(Clone, Copy)]
pub(super) enum Action<'a> {
	Status,
	Forget,
	Set(&'a Secret),
	Promote,
}

impl Action<'_> {
	fn command(self) -> &'static str {
		match self {
			Self::Status => "credential-status",
			Self::Forget => "credential-forget",
			Self::Set(_) => "credential-set",
			Self::Promote => "credential-promote",
		}
	}

	fn run(self, argv: &[String]) -> Result<bool, String> {
		let mut child = Command::new(&argv[0])
			.args(&argv[1..])
			.creation_flags(CREATE_NO_WINDOW)
			.stdin(if matches!(self, Self::Set(_)) {
				Stdio::piped()
			} else {
				Stdio::null()
			})
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.spawn()
			.map_err(|_| ERROR)?;
		// EOF terminates the raw UTF-8 value. No trimming, newline, shell or
		// environment variable. Always reap the child after a broken pipe.
		let sent = match self {
			Self::Set(secret) => child
				.stdin
				.take()
				.is_some_and(|mut pipe| pipe.write_all(&secret.0).is_ok()),
			_ => true,
		};
		let result = child.wait_with_output().map_err(|_| ERROR)?;
		require(sent && result.status.success(), ERROR)?;
		match (self, std::str::from_utf8(&result.stdout).map(str::trim)) {
			(Self::Forget, Ok("")) => Ok(false),
			(Self::Status | Self::Promote, Ok("missing")) => Ok(false),
			(Self::Set(_) | Self::Status | Self::Promote, Ok("saved")) => Ok(true),
			_ => Err(ERROR.into()),
		}
	}
}

impl Connection {
	pub(crate) fn can_remember(&self) -> bool {
		self.kind == Kind::Ssh && !self.interactive && (self.password || self.prompt)
	}

	pub(crate) fn has_vault_scope(&self) -> bool {
		// Unpinned v10 profiles could opt in to remembering a later login,
		// but never had a pending credential.
		self.can_remember()
			&& self.remember
			&& !self.id.is_empty()
			&& (!self.fingerprint.is_empty() || !self.credential_revision.is_empty())
	}

	fn account_matches(&self, other: &Self, port: Option<u16>) -> bool {
		self.has_vault_scope()
			&& other.can_remember()
			&& self.id == other.id
			&& self.host == other.host
			&& Some(self.port) == port
			&& self.user == other.user
			&& self.password == other.password
			&& (self.password || self.identity == other.identity)
	}

	pub(crate) fn matches_credential_target(&self, other: &Self, port: Option<u16>) -> bool {
		self.account_matches(other, port)
			&& (self.fingerprint.is_empty()
				|| self.fingerprint == other.fingerprint
				|| self.fingerprint.strip_prefix("SHA256:") == Some(other.fingerprint.as_str()))
	}

	fn same_account(&self, other: &Self) -> bool {
		other.remember && self.account_matches(other, Some(other.port))
	}

	pub(crate) fn same_vault(&self, other: &Self) -> bool {
		self.same_account(other) && self.fingerprint == other.fingerprint
	}

	/// Forgetting an existing credential does not open a session. A moved
	/// key file must not block that action, but every other edit still goes
	/// through the normal resource checks.
	pub(super) fn only_forgets(&self, edited: &Self) -> bool {
		if !self.has_vault_scope() || edited.remember {
			return false;
		}
		let mut restored = edited.clone();
		restored.remember = true;
		restored
			.credential_revision
			.clone_from(&self.credential_revision);
		restored == *self
	}

	fn pins_account(&self, other: &Self) -> bool {
		self.same_account(other) && self.fingerprint.is_empty() && !other.fingerprint.is_empty()
	}

	/// Never take a token from a draft or a duplicate. Only a matching
	/// persisted row under the store lock can retain its credential.
	pub(super) fn bind_revision(
		&mut self,
		previous: Option<&Self>,
		replacing: bool,
	) -> Result<(), String> {
		self.credential_revision.clear();
		if replacing {
			require(self.can_remember() && self.remember, STALE)?;
			self.credential_revision = format!("{:032x}", crate::random().ok_or(IO)?);
		} else if let Some(old) = previous
			&& (old.same_vault(self) || old.pins_account(self))
		{
			self
				.credential_revision
				.clone_from(&old.credential_revision);
		}
		Ok(())
	}
}

impl Store {
	pub(super) fn update_credential(
		&self,
		previous: Option<&Connection>,
		edited: &Connection,
		secret: Option<&Secret>,
	) -> Result<(), String> {
		if let Some(secret) = secret {
			self.credential(edited, Action::Set(secret))?;
		} else if previous.is_some_and(|old| old.pins_account(edited)) {
			// Direct confirmation and first-route confirmation share this path.
			// The helper only migrates the matching pending entry. A pinned
			// credential, if already present, always wins.
			self.credential(edited, Action::Promote)?;
			return Ok(());
		}
		if let Some(old) = previous
			&& old.has_vault_scope()
			&& !old.same_vault(edited)
			&& let Err(error) = self.credential(old, Action::Forget)
		{
			// The caller restores the old profile after a failed edit.
			if secret.is_some() {
				self.credential(edited, Action::Forget)?;
			}
			return Err(error);
		}
		Ok(())
	}

	/// A separate one-host snapshot leaves an in-flight trust dialog alone.
	/// No automation, proxies, key contents or dependencies on the source
	/// file. Status and removal still work after a key has moved.
	pub(super) fn credential(&self, e: &Connection, action: Action<'_>) -> Result<bool, String> {
		require(e.has_vault_scope() && valid_id(&e.id), STALE)?;
		let exe = env::current_exe().map_err(|_| IO)?;
		let mut host = transport(e);
		host["remember"] = true.into();
		let argv = self.catalog(e, client(&exe)?, host, action.command())?;
		let result = action.run(&argv);
		// A successful forget can also have deleted its own snapshot.
		let _ = fs::remove_file(&argv[3]);
		result
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn account() -> Connection {
		Connection {
			id: "c".repeat(32),
			name: "Device".into(),
			host: "localhost".into(),
			port: 22,
			user: "tester".into(),
			password: true,
			remember: true,
			..Connection::default()
		}
	}

	#[test]
	fn pending_can_only_be_bound_to_the_same_account_and_never_a_duplicate() {
		let mut pending = account();
		assert!(!pending.has_vault_scope());
		pending.bind_revision(None, true).unwrap();
		assert!(pending.has_vault_scope());
		assert!(transport(&pending).get("remember").is_none());
		let mut pinned =
			Connection { fingerprint: format!("SHA256:{}", "A".repeat(43)), ..pending.clone() };
		assert!(pending.pins_account(&pinned));
		pinned.bind_revision(Some(&pending), false).unwrap();
		assert_eq!(pinned.credential_revision, pending.credential_revision);
		let envelope = transport(&pinned);
		assert_eq!(envelope["remember"], true);
		assert!(envelope.get("credential_revision").is_none());
		for mut changed in [
			Connection { user: "other".into(), ..pinned.clone() },
			Connection { host: "other.example".into(), ..pinned.clone() },
			Connection { port: 2222, ..pinned.clone() },
			Connection { id: "d".repeat(32), ..pinned.clone() },
			Connection { remember: false, ..pinned.clone() },
			Connection { password: false, prompt: true, ..pinned.clone() },
		] {
			assert!(!pending.pins_account(&changed));
			changed.bind_revision(Some(&pending), false).unwrap();
			assert!(changed.credential_revision.is_empty());
		}
		pinned.bind_revision(None, false).unwrap();
		assert!(pinned.credential_revision.is_empty());
	}

	#[test]
	fn changing_a_key_path_or_account_cannot_reuse_a_passphrase() {
		let mut key = Connection {
			password: false,
			prompt: true,
			identity: r"C:\Keys\device".into(),
			..account()
		};
		key.normalize();
		key.bind_revision(None, true).unwrap();
		let mut edited = Connection { identity: r"C:\Keys\second".into(), ..key.clone() };
		assert!(!key.same_vault(&edited));
		edited.bind_revision(Some(&key), false).unwrap();
		assert!(!edited.has_vault_scope());
		key.prompt = false;
		key.normalize();
		assert!(!key.remember && key.bind_revision(None, true).is_err());
	}

	#[test]
	fn refusing_an_unencrypted_key_does_not_create_a_vault_entry() {
		let root = tempfile::tempdir().unwrap();
		let file = root.path().join("plain");
		fs::write(&file, PrivateKey::ed25519("test").unwrap().to_openssh()).unwrap();
		let mut store = Store::open(root.path().to_owned()).unwrap();
		let key = Connection {
			password: false,
			prompt: true,
			identity: file.to_str().unwrap().into(),
			..account()
		};
		assert!(!key.check_key().unwrap());
		let test_value = Secret::new("test").unwrap();
		assert!(store.save_with_secret(None, key, Some(test_value)).is_err());
		assert!(store.rows.is_empty() && !root.path().join(ENTRIES).exists());
	}

	#[test]
	fn a_missing_key_allows_forget_but_does_not_bypass_other_edits() {
		let root = tempfile::tempdir().unwrap();
		let mut entry = Connection {
			password: false,
			prompt: true,
			identity: root.path().join("missing").to_str().unwrap().into(),
			..account()
		};
		entry.bind_revision(None, true).unwrap();
		let mut edit = Connection { remember: false, ..entry.clone() };
		assert!(entry.only_forgets(&edit));
		edit.user = "changed".into();
		assert!(!entry.only_forgets(&edit) && edit.check_resources().is_err());
	}

	#[test]
	fn a_failed_credential_write_restores_the_profile_and_invalidates_the_launch() {
		let root = tempfile::tempdir().unwrap();
		let mut store = Store::open(root.path().to_owned()).unwrap();
		let previous = store
			.save_locked(None, Connection { remember: false, ..account() })
			.unwrap();
		let shell = root.path().join(format!("shell-{}.json", previous.id));
		fs::write(&shell, "[]").unwrap();
		fs::create_dir(root.path().join(format!("credential-{}.json", previous.id))).unwrap();
		let update = Connection { remember: true, name: "Renamed".into(), ..previous.clone() };
		assert!(
			store
				.save_with_secret(Some(&previous), update, Some(Secret::new("test").unwrap()))
				.is_err()
		);
		assert_eq!(store.rows, [previous]);
		assert_eq!(records(root.path()).unwrap(), store.rows);
		assert!(!shell.exists());
	}

	#[test]
	fn changing_the_pending_profile_while_confirming_trust_cannot_promote_it() {
		let root = tempfile::tempdir().unwrap();
		let mut pending = account();
		pending.bind_revision(None, true).unwrap();
		pending.normalize();
		let dir = root.path().to_owned();
		let pin = format!("SHA256:{}", "A".repeat(43));
		let mut changed = pending.clone();
		changed.bind_revision(Some(&pending), true).unwrap();
		write(&dir.join(ENTRIES), &serde_json::to_vec(&[&changed]).unwrap()).unwrap();
		let store = Store::open(dir.clone()).unwrap();
		assert_eq!(store.trust(&pending, pin.clone()).unwrap_err(), STALE);
		assert_eq!(records(&dir).unwrap(), [changed.clone()]);

		// Simulate the vault management copy being unavailable. Both failed
		// approval and failed removal must leave this profile recoverable.
		fs::create_dir(dir.join(format!("credential-{}.json", changed.id))).unwrap();
		assert!(
			Store::open(dir.clone())
				.unwrap()
				.trust(&changed, pin)
				.is_err()
		);
		assert_eq!(records(&dir).unwrap(), [changed.clone()]);
		assert!(Store::open(dir.clone()).unwrap().delete(&changed).is_err());
		assert_eq!(records(&dir).unwrap(), [changed]);
	}

	#[test]
	fn changing_a_jump_hosts_vault_does_not_extend_trust_to_its_dependents() {
		let root = tempfile::tempdir().unwrap();
		let mut store = Store::open(root.path().to_owned()).unwrap();
		let gateway = store
			.save_locked(None, Connection {
				remember: false,
				fingerprint: format!("SHA256:{}", "A".repeat(43)),
				..account()
			})
			.unwrap();
		let target = store
			.save_locked(None, Connection {
				name: "DUT".into(),
				route: "jump".into(),
				jump: gateway.id.clone(),
				port: 2222,
				..account()
			})
			.unwrap();
		let before = store.launch_host(&target, false).unwrap();
		let update = Connection { remember: true, ..gateway.clone() };
		store.save_locked(Some(&gateway), update).unwrap();
		assert_eq!(before, store.launch_host(&target, false).unwrap());
		assert!(before["jump"].get("remember").is_none());
	}

	#[test]
	fn secret_bytes_are_verbatim_and_limited_before_launch() {
		let text = "界 ".repeat(512);
		assert_eq!(Secret::new(&text).unwrap().0.as_slice(), text.as_bytes());
		for bad in ["", "\n", "\r", "\0", &format!("{text} ")] {
			assert!(Secret::new(bad).is_err());
		}
	}

	#[test]
	fn v11_preserves_old_profiles_and_groups_without_importing_a_pending_secret() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path();
		let mut row = account();
		row.group = "Boards".into();
		row.normalize();
		let source = serde_json::to_vec(&[&row]).unwrap();
		let groups = br#"["Boards","Empty"]"#;
		write(&dir.join("entries-v10.json"), &source).unwrap();
		write(&dir.join("groups-v10.json"), groups).unwrap();
		let open = || Store::open(dir.to_owned()).unwrap();
		let previous = open().rows.remove(0);
		assert!(previous.remember && !previous.has_vault_scope());
		assert_eq!(explicit_groups(dir).unwrap(), ["Boards", "Empty"]);
		let updated = Connection { name: "Updated".into(), ..previous.clone() };
		open().save(Some(&previous), updated.clone()).unwrap();
		open().create_group("More").unwrap();
		assert_eq!(open().rows, [updated]);
		assert_eq!(explicit_groups(dir).unwrap(), ["Boards", "Empty", "More"]);
		assert_eq!(fs::read(dir.join("entries-v10.json")).unwrap(), source);
		assert_eq!(fs::read(dir.join("groups-v10.json")).unwrap(), groups);
	}
}
