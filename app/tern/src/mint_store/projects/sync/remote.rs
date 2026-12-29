//! Review a single Linux build against saved SSH endpoints. Only the
//! terminal helper connects. No executable command is stored in a session.
use super::*;
use crate::mint_store::Jumps;

pub(crate) mod environments;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
	pub(crate) endpoint: Connection,
	pub(crate) jump:     Option<Connection>,
	pub(crate) outer:    Option<Connection>,
}

impl Target {
	fn capture(index: &Jumps<'_>, endpoint: &Connection) -> Option<Self> {
		if endpoint.kind != Kind::Ssh || endpoint.fingerprint.is_empty() {
			return None;
		}
		let hops = index.route(endpoint).ok()?;
		Some(Self {
			endpoint: endpoint.clone(),
			jump:     hops.first().copied().cloned(),
			outer:    hops.get(1).copied().cloned(),
		})
	}

	pub(crate) fn available() -> Result<Vec<Self>, String> {
		let rows = crate::mint_store::load()?;
		let index = Jumps::new(&rows);
		let mut hosts = rows
			.iter()
			.filter_map(|e| Self::capture(&index, e))
			.collect::<Vec<_>>();
		hosts
			.sort_by_cached_key(|e| (e.endpoint.group.to_lowercase(), e.endpoint.name.to_lowercase()));
		Ok(hosts)
	}

	fn resolve(&self, store: &Store) -> Result<serde_json::Value, String> {
		let e = &self.endpoint;
		store.ensure_current(e)?;
		require(Self::capture(&Jumps::new(&store.rows), e).as_ref() == Some(self), &stale())?;
		// Use the same saved transport as SFTP, without shell actions.
		store.launch_host(e, true)
	}
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
	pub(crate) base:      String,
	pub(crate) argv:      Vec<String>,
	pub(crate) artifacts: Vec<String>,
}

// Reject invisible direction/format controls before a literal argument
// appears on the confirmation screen. The helper repeats these checks.
fn visible(s: &str) -> bool {
	!s.chars().any(|c|c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
}

fn clean_path(path: &str, absolute: bool) -> bool {
	let relative = if absolute {
		let Some(path) = path.strip_prefix('/') else {
			return false;
		};
		path
	} else {
		path
	};
	visible(relative)
		&& path.trim() == path
		&& !relative.contains(['\\', ':'])
		&& relative.split('/').all(|part| {
			part.len() <= 255 && !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git")
		})
		&& (absolute
			|| (relative.split('/').count() <= 16 && relative.split('/').all(scan::portable)))
}

impl Options {
	pub(crate) fn validate(&self) -> Result<(), String> {
		require(
			self.base.len() <= 1024 && clean_path(&self.base, true),
			&tr!("mint_build.bad_base"),
		)?;
		require(
			(1..=64).contains(&self.argv.len())
				&& !self.argv[0].trim().is_empty()
				&& self.argv[0] == self.argv[0].trim()
				&& self.argv.iter().all(|a| a.len() <= 4096 && visible(a)),
			&tr!("mint_build.bad_args"),
		)?;
		let mut seen = BTreeSet::new();
		require(
			self.artifacts.len() <= 16
				&& self.artifacts.iter().all(|p| {
					p.len() <= 512 && clean_path(p, false) && seen.insert(p.to_ascii_lowercase())
				}),
			&tr!("mint_build.bad_files"),
		)
	}
}

// Keep the exact bytes behind the confirmation instead of reconstructing
// inputs from UI controls after the user has reviewed them.
#[derive(Clone)]
pub(crate) struct Review {
	pub(crate) target:      Target,
	pub(crate) options:     Options,
	pub(crate) run_id:      String,
	pub(crate) manifest:    String,
	pub(crate) environment: Option<environments::Snapshot>,
	receive:                Option<(PathBuf, Directory)>,
	verified_upload:        Option<usize>,
	compare_disk:           bool,
	plan:                   Vec<u8>,
	package:                Package,
}

impl Review {
	pub(crate) fn new(package: &Package, target: &Target, options: Options) -> Result<Self, String> {
		options.validate()?;
		let p = &package.preview;
		require(
			(1..=32).contains(&p.repos.len())
				&& p.repos.iter().all(|r| r.head.is_some())
				&& package.manifest.len() <= LIMIT,
			&tr!("mint_build.bad_repos"),
		)?;
		let run_id = format!("{:032x}", crate::random().ok_or_else(err)?);
		let manifest = digest(&package.manifest);
		Self {
			target: target.clone(),
			options,
			run_id,
			manifest,
			environment: None,
			receive: None,
			verified_upload: None,
			compare_disk: false,
			plan: Vec::new(),
			package: package.clone(),
		}
		.verification(false)
	}

	pub(crate) fn verified_upload(&self) -> Option<usize> {
		self.verified_upload
	}

	pub(crate) fn compares_disk(&self) -> bool {
		self.compare_disk
	}

	pub(crate) fn compare_disk(mut self, enabled: bool) -> Result<Self, String> {
		self.compare_disk = enabled;
		let verified = self.verified_upload.is_some();
		self.verification(verified)
	}

	// A per-review decision, never a saved build preference. Bind the
	// transport subset and the full local package to the same plan digest.
	pub(crate) fn verification(mut self, enabled: bool) -> Result<Self, String> {
		let mut plan = serde_json::json!({
			"format":"mint-remote-build-v1", "run_id":self.run_id, "manifest_sha256":self.manifest,
			"base":self.options.base,"argv":self.options.argv,"artifacts":self.options.artifacts,
		});
		if self.compare_disk {
			plan["compare_disk"] = true.into();
		}
		self.verified_upload = if enabled {
			require(!self.package.ranges.is_empty(), &tr!("mint_build.bad_repos"))?;
			require(
				self.package.ranges.values().all(|d| !d.promisor),
				&tr!("mint_sync.range_blocked"),
			)?;
			let upload = self
				.package
				.files
				.iter()
				.filter(|f| matches!(f.origin, Some(Origin::Disk | Origin::Overlay)))
				.map(|f| f.bytes)
				.sum::<usize>();
			plan["format"] = "mint-remote-build-verified-v1".into();
			plan["upload_bytes"] = upload.into();
			Some(upload)
		} else {
			None
		};
		self.plan = serde_json::to_vec(&plan).map_err(|_| err())?;
		require(self.plan.len() <= 64 * 1024, &tr!("mint_build.bad_args"))?;
		Ok(self)
	}

	// The chosen directory is local-only: it is never part of Options, the
	// remote plan or a reusable environment.
	pub(crate) fn folder(&self) -> Option<&Path> {
		self.receive.as_ref().map(|(path, _)| path.as_path())
	}

	pub(crate) fn receive(mut self, root: Option<PathBuf>) -> Result<Self, String> {
		self.receive = if let Some(root) = root {
			require(!self.options.artifacts.is_empty(), &tr!("mint_build.bad_files"))?;
			Some(self.destination(&root)?)
		} else {
			None
		};
		Ok(self)
	}

	fn destination(&self, root: &Path) -> Result<(PathBuf, Directory), String> {
		let bad = tr!("mint_build.bad_destination");
		let root = PathBuf::from(root.to_str().ok_or(LOCAL)?.replace('/', "\\"));
		let identity = Directory::capture(&root).map_err(|_| bad.to_string())?;
		let actual = root.canonicalize().map_err(|_| bad.to_string())?;
		let path = dunce::simplified(&actual);
		let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
		let current = lower(path);
		require(
			current == lower(&root)
				&& path.to_str().is_some_and(visible)
				&& !current.starts_with(lower(&self.package.preview.project.root))
				&& !current.starts_with(lower(profile()?.parent().ok_or(LOCAL)?))
				&& !current
					.iter()
					.any(|s| matches!(s.to_str(), Some(".git" | ".ssh" | ".gnupg"))),
			&bad,
		)?;
		for name in
			[format!("mint-build-{}", self.run_id), format!(".mint-build-{}.partial", self.run_id)]
		{
			require(!exists(&path.join(name))?, &bad)?;
		}
		Ok((path.to_owned(), identity))
	}

	/// Blocking worker. Check the endpoint both sides of a potentially long
	/// local export and use the regular fingerprint-bound catalog location
	/// for Windows Credential Manager. The helper checks both SHA-256 digests.
	pub(crate) fn prepare(self, book: &Book, session: &Identity) -> Result<Vec<String>, String> {
		if let Some(snapshot) = &self.environment {
			snapshot.verify(book, session)?;
		}
		if let Some((dir, expected)) = &self.receive {
			require(self.destination(dir)?.1 == *expected, &tr!("mint_build.bad_destination"))?;
		}
		let exe = client(&env::current_exe().map_err(|_| io())?)?;
		let host = self.target.resolve(&Store::open(profile()?)?)?;
		self.package.save(book, session)?;
		let p = &self.package.preview;
		let path = p.destination.join("build.json");
		require(
			bytes(&p.destination.join("manifest.json"), LIMIT)? == self.package.manifest,
			&stale(),
		)?;
		put(&path, &self.plan)?;
		book.verify()?;
		book.verify_root(&p.project)?;
		if let Some(snapshot) = &self.environment {
			snapshot.verify(book, session)?;
		}
		let store = Store::open(profile()?)?;
		require(self.target.resolve(&store)? == host, &stale())?;
		let e = &self.target.endpoint;
		let mut args = store.catalog(e, exe, host, "build-checkout")?;
		let program = args.remove(0);
		args.push(
			dunce::simplified(&path)
				.to_str()
				.ok_or_else(err)?
				.to_owned(),
		);
		args.push(digest(&self.plan));
		if let Some((dir, id)) = &self.receive {
			args.extend(["--receive".into(), dir.to_str().ok_or(LOCAL)?.to_owned(), id.build_stamp()]);
		}
		Launch::prepare(&p.project.root, &Task { name: "build".into(), program, args })?.encode()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn remote_build_paths_and_arguments_are_not_shell_words() {
		let mut options = Options {
			base:      "/srv/board ref".into(),
			argv:      vec!["ninja".into(), "-C".into(), "out dir".into(), "$name;true".into()],
			artifacts: vec!["out dir/板.bin".into()],
		};
		assert!(options.validate().is_ok());
		for part in [
			"",
			"/",
			"//x",
			"x",
			"/x//b",
			"/x/../y",
			"/x/./y",
			"/x/.Git/a",
			"/x\\y",
			"/line\n",
			"/a:b",
		] {
			options.base = part.into();
			assert!(options.validate().is_err(), "{part}");
		}
		options.base = "/opt/ref".into();
		for part in ["", "/abs", "../y", "x//b", "./y", ".Git/a", "x\\y", "x\u{202e}y"] {
			options.artifacts = vec![part.into()];
			assert!(options.validate().is_err(), "{part}");
		}
		options.artifacts = vec!["out".into(), "OUT".into()];
		assert!(options.validate().is_err());
		options.artifacts.clear();
		for argv in [vec![], vec!["".into()], vec!["a".into(), "x\ny".into()], vec!["a".into(); 65]] {
			options.argv = argv;
			assert!(options.validate().is_err());
		}
	}
	#[test]
	fn remote_build_excludes_non_ssh_and_missing_pins() {
		let mut e = Connection { kind: Kind::Ssh, ..Connection::default() };
		assert!(Target::capture(&Jumps::new(&[]), &e).is_none());
		e.fingerprint = "present".into();
		assert!(Target::capture(&Jumps::new(&[]), &e).is_some());
		e.route = "jump".into();
		assert!(Target::capture(&Jumps::new(&[]), &e).is_none());
		e.route.clear();
		e.kind = Kind::Sftp;
		assert!(Target::capture(&Jumps::new(&[]), &e).is_none());
	}
}
