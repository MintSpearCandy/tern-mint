//! Compare HEAD, stage zero and ordinary on-disk bytes. Git filters are
//! deliberately never run. Never enumerate Git's untracked files via Git.
use gix::{
	glob::pattern::Case,
	ignore::Search,
	index::entry::{Flags, Mode, Stage},
};

use super::*;

pub(super) mod history;

fn open(
	root: &Path,
	budget: &mut Budget,
	comparison: bool,
) -> Result<(gix::Repository, bool), String> {
	let git = root.join(".git");
	require(fs::symlink_metadata(&git).map_err(|_| io())?.is_dir(), &unsupported())?;
	let shallow = budget.metadata(&git, 0)?;
	// Comparisons can still show files and tip IDs, never use these
	// histories for reachability, change packages or build inputs.
	require(!shallow || comparison, &unsupported())?;
	let config = budget.read(&git.join("config"), LIMIT)?;
	let cfg = gix::config::File::from_bytes_no_includes(
		&config,
		gix::config::file::Metadata::default(),
		Default::default(),
	)
	.map_err(|_| unsupported())?;
	budget.promisor |= cfg
		.sections_by_name("remote")
		.is_some_and(|mut sections| sections.any(|s| s.contains_value_name("promisor")));
	require(
		["include", "includeIf"]
			.iter()
			.all(|s| cfg.sections_by_name(s).is_none())
			&& [
				"core.worktree",
				"core.excludesFile",
				"extensions.refStorage",
				"extensions.partialClone",
				"extensions.worktreeConfig",
			]
			.iter()
			.all(|key| cfg.raw_value(*key).is_err()),
		&unsupported(),
	)?;
	let repo = gix::open::Options::isolated()
		.strict_config(true)
		.open_path_as_is(true)
		.open(&git)
		.map_err(|_| unsupported())?
		.to_thread_local();
	require(
		canonical(repo.workdir().ok_or_else(unsupported)?)? == canonical(root)?
			&& canonical(repo.git_dir())? == canonical(&git)?,
		&unsupported(),
	)?;
	Ok((repo, shallow))
}

fn sensitive(data: &[u8]) -> bool {
	data
		.windows(b"PRIVATE KEY-----".len())
		.any(|s| s == b"PRIVATE KEY-----")
		|| data.starts_with(b"PuTTY-User-Key-File-")
}

fn unsupported() -> String {
	tr!("mint_sync.unsupported").into_owned()
}

pub(super) fn portable(name: &str) -> bool {
	plain(name)
		&& name.len() <= 128
		&& !name.starts_with(['.', ' '])
		&& !name.is_empty()
		&& name.chars().all(|c| {
			c.is_ascii_alphanumeric() || " ._+-".contains(c) || matches!(c, '\u{4e00}'..='\u{9fff}')
		})
}

fn allowed(name: &str) -> bool {
	let lower = name.to_ascii_lowercase();
	portable(name)
		&& !lower.starts_with("id_")
		&& lower != PACKAGES
		&& ![
			"credential",
			"password",
			"secret",
			"token",
			"identity",
			"passwd",
			"private_key",
			"private-key",
			"authorized_keys",
			"known_hosts",
			"kubeconfig",
			"私钥",
			"私鑰",
			"口令",
			"密码",
			"密碼",
			"凭据",
			"憑證",
			"密钥",
			"金鑰",
			"令牌",
			"证书",
		]
		.iter()
		.any(|s| lower.contains(s))
		&& !lower.split('.').any(|p| {
			matches!(
				p,
				"pem"
					| "pfx"
					| "p12"
					| "key"
					| "ppk"
					| "jks"
					| "keystore"
					| "kdbx"
					| "ovpn"
					| "env"
					| "cer"
					| "crt"
					| "der"
					| "rdp"
					| "sqlite"
					| "db"
					| "lnk"
					| "url"
					| "ssh"
			)
		})
}

fn valid(path: &str) -> bool {
	path.len() <= 512 && path.split('/').count() <= 16 && path.split('/').all(allowed)
}

fn join(prefix: &str, name: &str) -> String {
	if prefix.is_empty() {
		name.into()
	} else {
		format!("{prefix}/{name}")
	}
}

#[derive(Default)]
struct Budget {
	entries:  usize,
	bytes:    usize,
	promisor: bool,
}

impl Budget {
	fn children(&mut self, dir: &Path) -> Result<Vec<(String, fs::Metadata)>, String> {
		local(dir)?;
		let mut entries = BTreeMap::new();
		for item in fs::read_dir(dir).map_err(|_| io())? {
			self.entries += 1;
			require(self.entries <= 100_000, &limit())?;
			let item = item.map_err(|_| io())?;
			let name = item.file_name().into_string().map_err(|_| unsupported())?;
			require(safe(&name) && plain(&name), &unsupported())?;
			let old = entries.insert(name.to_lowercase(), (name, item.metadata().map_err(|_| io())?));
			require(old.is_none(), &unsupported())?;
		}
		Ok(entries.into_values().collect())
	}

	fn read(&mut self, path: &Path, max: usize) -> Result<Vec<u8>, String> {
		let data = bytes(path, max)?;
		self.bytes += data.len();
		require(self.bytes <= 256 * LIMIT, &limit())?;
		Ok(data)
	}

	// Preflight the metadata namespace before opening the repository. No
	// gitfiles, linked worktrees, external object stores or split indexes.
	fn metadata(&mut self, dir: &Path, depth: usize) -> Result<bool, String> {
		require(depth < 32, &limit())?;
		let mut shallow = false;
		for (name, meta) in self.children(dir)? {
			require(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, &unsupported())?;
			let path = dir.join(&name);
			if meta.is_dir() {
				require(depth != 0 || !name.eq_ignore_ascii_case("shallow"), &unsupported())?;
				self.metadata(&path, depth + 1)?;
			} else {
				let key = name.to_ascii_lowercase();
				self.promisor |= key.ends_with(".promisor");
				if key == "shallow" {
					require(depth == 0, &unsupported())?;
					shallow = true;
				}
				require(
					meta.is_file()
						&& !matches!(
							key.as_str(),
							"alternates"
								| "http-alternates"
								| "commondir"
								| "gitdir"
								| "config.worktree"
								| "index.lock"
						)
						&& !key.starts_with("sharedindex."),
					&unsupported(),
				)?;
				// Metadata may be redirected through hard links as well.
				drop(checked(&path, false)?);
			}
		}
		Ok(shallow)
	}
}

type Blob = (gix::ObjectId, Mode);

#[derive(Default)]
struct Tracked {
	head:  Option<Blob>,
	index: Option<Blob>,
}

#[derive(Default)]
struct Tree {
	files:  BTreeMap<String, Tracked>,
	folded: BTreeMap<String, String>,
	dirs:   BTreeSet<String>,
}

impl Tree {
	fn load(&mut self, index: &gix::index::File, head: bool) -> Result<(), String> {
		index.verify_entries().map_err(|_| unsupported())?;
		require(index.entries().len() <= 50_000, &limit())?;
		for entry in index.entries() {
			require(entry.stage() == Stage::Unconflicted, &tr!("mint_sync.conflict"))?;
			require(
				(entry.mode == Mode::FILE || entry.mode == Mode::FILE_EXECUTABLE)
					&& !entry
						.flags
						.intersects(Flags::SKIP_WORKTREE | Flags::INTENT_TO_ADD),
				&unsupported(),
			)?;
			let path = std::str::from_utf8(entry.path(index)).map_err(|_| unsupported())?;
			require(
				safe(path)
					&& path.len() <= 4096
					&& !path.contains('\\')
					&& path
						.split('/')
						.all(|s| plain(s) && !s.is_empty() && !s.eq_ignore_ascii_case(".git")),
				&unsupported(),
			)?;
			for prefix in path
				.match_indices('/')
				.map(|(i, _)| &path[..i])
				.chain([path])
			{
				let actual = self
					.folded
					.entry(prefix.to_lowercase())
					.or_insert_with(|| prefix.into());
				require(actual == prefix, &unsupported())?;
				if prefix != path {
					self.dirs.insert(prefix.into());
				}
			}
			let file = self.files.entry(path.into()).or_default();
			let slot = if head {
				&mut file.head
			} else {
				&mut file.index
			};
			*slot = Some((entry.id, entry.mode));
		}
		Ok(())
	}

	fn omit(&mut self, path: &str) {
		self.files.remove(path);
		if self.dirs.contains(path) {
			let prefix = format!("{path}/");
			let keys = self
				.files
				.range(prefix.clone()..)
				.take_while(|(p, _)| p.starts_with(&prefix))
				.map(|(p, _)| p.clone())
				.collect::<Vec<_>>();
			for key in keys {
				self.files.remove(&key);
			}
		}
	}
}

struct Work<'a> {
	comparison: Option<&'a mut compare::Snapshot>,
	plan:       &'a mut Preview,
	budget:     Budget,
}

pub(super) fn collect<'a>(
	plan: &'a mut Preview,
	comparison: Option<&'a mut compare::Snapshot>,
) -> Result<(), String> {
	let root = plan.project.root.clone();
	let mut work = Work { plan, comparison, budget: Budget::default() };
	work.discover(&root, "")?;
	plan
		.changes
		.sort_by(|a, b| (a.repo, &a.path).cmp(&(b.repo, &b.path)));
	plan.skipped.sort();
	Ok(())
}

impl Work<'_> {
	fn skip(&mut self, path: &str, reason: &str) {
		self.plan.skipped.push((path.to_owned(), reason.to_owned()));
	}

	fn discover(&mut self, root: &Path, prefix: &str) -> Result<(), String> {
		require(!exists(&root.join(MARKER))?, &tr!("mint_sync.overlap"))?;
		if exists(&root.join(".git"))? {
			require(self.plan.repos.len() < 32, &limit())?;
			let label = if prefix.is_empty() { "." } else { prefix };
			return self
				.repository(root, prefix)
				.map_err(|e| format!("{label} · {e}"));
		}
		for (name, meta) in self.budget.children(root)? {
			let relative = join(prefix, &name);
			if !valid(&relative) || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
				self.skip(&relative, &tr!("mint_sync.unsafe"));
			} else if meta.is_dir() {
				self.discover(&root.join(name), &relative)?;
			} else {
				self.skip(&relative, &tr!("mint_sync.outside"));
			}
		}
		Ok(())
	}

	fn repository(&mut self, root: &Path, prefix: &str) -> Result<(), String> {
		let (repo, shallow) = open(root, &mut self.budget, self.comparison.is_some())?;
		let git = root.join(".git");
		let case = if repo
			.config_snapshot()
			.boolean("core.ignoreCase")
			.unwrap_or(false)
		{
			Case::Fold
		} else {
			Case::Sensitive
		};
		let head = repo
			.head()
			.map_err(|_| unsupported())?
			.try_into_peeled_id()
			.map_err(|_| unsupported())?
			.map(|id| id.to_string());
		let mut tree = Tree::default();
		if head.is_some() {
			let id = repo.head_tree_id().map_err(|_| unsupported())?;
			let old = repo.index_from_tree(&id).map_err(|_| unsupported())?;
			tree.load(&old, true)?;
		}
		let index = git.join("index");
		let index_sha256 = if exists(&index)? {
			let data = self.budget.read(&index, 16 * LIMIT)?;
			let current = repo.open_index().map_err(|_| unsupported())?;
			require(current.checksum().is_some(), &unsupported())?;
			current.verify_integrity().map_err(|_| unsupported())?;
			tree.load(&current, false)?;
			Some(digest(&data))
		} else {
			require(head.is_none(), &unsupported())?;
			None
		};
		let seq = self.plan.repos.len();
		let hash = repo.object_hash();
		if let Some(snapshot) = self.comparison.as_deref_mut() {
			let ordinary = !shallow && history::ordinary(&repo, &mut Budget::default()).is_ok();
			snapshot.repository(repo, head.as_deref(), shallow, ordinary);
		}
		self.plan.repos.push(Repository {
			path: if prefix.is_empty() {
				".".into()
			} else {
				prefix.into()
			},
			head,
			index_sha256,
		});
		let mut search = Search::default();
		let exclude = git.join("info/exclude");
		if exists(&exclude)? {
			search
				.add_patterns_buffer(
					&self.budget.read(&exclude, LIMIT)?,
					exclude,
					None,
					Default::default(),
				)
				.map_err(|_| unsupported())?;
		}
		let mut state = State { root, prefix, seq, case, hash, tree };
		self.walk(&mut state, "", &search, false)?;
		for (name, t) in state.tree.files {
			let path = join(prefix, &name);
			if !valid(&path) {
				self.skip(&path, &tr!("mint_sync.unsafe"));
			} else {
				self.plan.changes.push(Change {
					repo: seq,
					origin: None,
					mode_change: t.head.map_or(Mode::FILE, |e| e.1)
						!= t.index.map_or(Mode::FILE, |e| e.1),
					path,
					staged: t.index != t.head,
					modified: t.index.is_some(),
					untracked: false,
					deleted: true,
					bytes: 0,
					sha256: None,
				});
			}
		}
		require(!exists(&git.join("index.lock"))? && self.plan.changes.len() <= 4096, &limit())
	}

	fn walk(
		&mut self,
		state: &mut State<'_>,
		folder: &str,
		inherited: &Search,
		ignored: bool,
	) -> Result<(), String> {
		let dir = state.root.join(folder);
		local(&dir)?;
		require(!exists(&dir.join(MARKER))?, &tr!("mint_sync.overlap"))?;
		require(folder.is_empty() || !exists(&dir.join(".git"))?, &unsupported())?;
		let ignore = dir.join(".gitignore");
		let mut extended;
		let rules = if exists(&ignore)? {
			extended = inherited.clone();
			extended
				.add_patterns_buffer(
					&self.budget.read(&ignore, LIMIT)?,
					ignore,
					Some(state.root),
					Default::default(),
				)
				.map_err(|_| unsupported())?;
			&extended
		} else {
			inherited
		};
		for (name, meta) in self.budget.children(&dir)? {
			if name.eq_ignore_ascii_case(".git") {
				continue;
			}
			let rel = join(folder, &name);
			let path = join(state.prefix, &rel);
			require(
				state
					.tree
					.folded
					.get(&rel.to_lowercase())
					.is_none_or(|s| s == &rel),
				&unsupported(),
			)?;
			if !valid(&path) || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
				state.tree.omit(&rel);
				self.skip(&path, &tr!("mint_sync.unsafe"));
				continue;
			}
			let ignored = ignored
				|| rules
					.pattern_matching_relative_path(
						gix::bstr::BStr::new(rel.as_bytes()),
						Some(meta.is_dir()),
						state.case,
					)
					.is_some_and(|m| !m.pattern.is_negative());
			if meta.is_dir() {
				if ignored && !state.tree.dirs.contains(&rel) {
					// An ignored directory may have replaced a tracked file.
					// Do not report an excluded path as a confirmed deletion.
					if self.comparison.is_some() {
						state.tree.omit(&rel);
					}
					self.skip(&path, &tr!("mint_sync.ignored"));
				} else if exists(&dir.join(&name).join(".git"))? {
					// A parent checkout and its sibling component checkouts may be
					// nested on disk. Never assign the same tracked path to two
					// repositories, descend through an ignored tree, or follow
					// gitfiles into an external metadata store.
					require(
						!ignored && !state.tree.folded.contains_key(&rel.to_lowercase()),
						&unsupported(),
					)?;
					self.discover(&dir.join(&name), &path)?;
				} else {
					self.walk(state, &rel, rules, ignored)?;
				}
				continue;
			}
			let t = state.tree.files.remove(&rel).unwrap_or_default();
			if ignored && t.index.is_none() {
				self.skip(&path, &tr!("mint_sync.ignored"));
				continue;
			}
			if !meta.is_file() || meta.len() > FILE_LIMIT as u64 {
				self.skip(&path, &tr!("mint_sync.large"));
				continue;
			}
			let data = self.budget.read(&dir.join(name), FILE_LIMIT)?;
			if sensitive(&data) {
				self.skip(&path, &tr!("mint_sync.unsafe"));
				continue;
			}
			if let Some(snapshot) = self.comparison.as_deref_mut() {
				snapshot.file(state.seq, &path, &data)?;
			}
			let staged = t.head != t.index;
			let blob = gix::objs::compute_hash(state.hash, gix::objs::Kind::Blob, &data)
				.map_err(|_| unsupported())?;
			let modified = t.index.is_some_and(|(oid, _)| oid != blob);
			if staged || modified || t.index.is_none() {
				self.plan.changes.push(Change {
					repo: state.seq,
					origin: None,
					mode_change: t.head.map_or(Mode::FILE, |e| e.1)
						!= t.index.map_or(Mode::FILE, |e| e.1),
					path,
					staged,
					modified,
					untracked: t.index.is_none(),
					deleted: false,
					bytes: data.len(),
					sha256: Some(digest(&data)),
				});
			}
		}
		Ok(())
	}
}

struct State<'a> {
	root:   &'a Path,
	prefix: &'a str,
	seq:    usize,
	case:   Case,
	hash:   gix::hash::Kind,
	tree:   Tree,
}
