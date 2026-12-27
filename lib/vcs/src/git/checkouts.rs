//! Bounded discovery below a folder, independent of tree expansion and
//! parent ignore rules. Call on a worker. No Git command runs during discovery.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use super::GitRepo;

/// A partial result is useful, but must not be presented as a complete list.
#[derive(Default)]
pub struct Checkouts {
	/// Absolute worktree roots in path order, including the folder itself.
	pub roots:      Vec<PathBuf>,
	/// An inaccessible directory, broken marker or scan limit prevented a full
	/// scan.
	pub incomplete: bool,
}

const MAX_DIRS: usize = 25_000;
const MAX_ROOTS: usize = 128;
const MAX_ENTRIES: usize = 500_000;

fn excluded(name: &std::ffi::OsStr) -> bool {
	[".git", ".repo", "node_modules", ".venv", "__pycache__", "target"]
		.iter()
		.any(|skip| name.eq_ignore_ascii_case(skip))
}

fn descend(entry: &fs::DirEntry) -> io::Result<bool> {
	if !entry.file_type()?.is_dir() || excluded(&entry.file_name()) {
		return Ok(false);
	}
	#[cfg(windows)]
	{
		use std::os::windows::fs::MetadataExt;
		// Junctions and other reparse points may lead outside the chosen tree.
		if entry.metadata()?.file_attributes() & 0x400 != 0 {
			return Ok(false);
		}
	}
	Ok(true)
}

/// Find Git worktrees in an explicitly chosen local folder. Returning
/// `true` from `cancelled` abandons the scan rather than publishing stale
/// roots.
///
/// # Errors
/// The starting folder could not be resolved or read.
pub fn discover(folder: &Path, cancelled: impl Fn() -> bool) -> io::Result<Option<Checkouts>> {
	let start = std::path::absolute(folder)?;
	let mut found = Checkouts::default();
	let mut pending = vec![start.clone()];
	let mut dirs = 1;
	let mut entries = 0;
	'walk: while let Some(dir) = pending.pop() {
		if cancelled() {
			return Ok(None);
		}
		let listing = match fs::read_dir(&dir) {
			Ok(listing) => listing,
			Err(err) if dir == start => return Err(err),
			Err(_) => {
				found.incomplete = true;
				continue;
			},
		};
		for entry in listing {
			entries += 1;
			if entries > MAX_ENTRIES {
				found.incomplete = true;
				break 'walk;
			}
			if entries % 128 == 0 && cancelled() {
				return Ok(None);
			}
			let Ok(entry) = entry else {
				found.incomplete = true;
				continue;
			};
			let name = entry.file_name();
			if name == ".git" || (cfg!(windows) && name.eq_ignore_ascii_case(".git")) {
				match GitRepo::discover(&dir) {
					Ok(Some(repo)) if repo.root() == dir => {
						if found.roots.len() == MAX_ROOTS {
							found.incomplete = true;
							break 'walk;
						}
						found.roots.push(dir.clone());
					},
					_ => found.incomplete = true,
				}
				continue;
			}
			match descend(&entry) {
				Ok(true) if dirs < MAX_DIRS => {
					dirs += 1;
					pending.push(entry.path());
				},
				Ok(false) => {},
				_ => found.incomplete = true,
			}
		}
	}
	found.roots.sort_unstable();
	found.roots.dedup();
	Ok(Some(found))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn init(root: &Path) {
		let git = root.join(".git");
		fs::create_dir_all(&git).unwrap();
		fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
	}

	fn scan(root: &Path) -> Checkouts {
		discover(root, || false).unwrap().unwrap()
	}

	#[test]
	fn includes_ignored_nested_roots_but_never_an_ancestor_or_cache() {
		let tmp = tempfile::tempdir().unwrap();
		let parent = tmp.path();
		let root = parent.join("project");
		let a = root.join("Libs/core");
		let b = root.join("Components/core");
		init(parent);
		init(&a);
		init(&b);
		init(&root.join("target/dependency"));
		init(&root.join(".repo/repo"));
		assert_eq!(scan(&root).roots, [b.clone(), a.clone()]);
		init(&root);
		fs::write(root.join(".gitignore"), "/Libs/\n").unwrap();
		let found = scan(&root);
		assert!(!found.incomplete);
		assert_eq!(found.roots, [root, b, a]);
	}

	#[test]
	fn gitfile_and_broken_marker_inside_a_checkout() {
		let tmp = tempfile::tempdir().unwrap();
		let root = tmp.path();
		init(root);
		let linked = root.join("linked");
		fs::create_dir(&linked).unwrap();
		fs::create_dir_all(root.join(".git/modules/linked")).unwrap();
		fs::write(root.join(".git/modules/linked/HEAD"), "ref: refs/heads/main\n").unwrap();
		fs::write(linked.join(".git"), "gitdir: ../.git/modules/linked\n").unwrap();
		fs::create_dir_all(root.join("broken/.git")).unwrap();
		let found = scan(root);
		assert!(found.incomplete);
		assert_eq!(found.roots, [root.to_owned(), linked]);
	}

	#[test]
	fn cancellation_and_missing_folders_are_not_empty_successes() {
		let tmp = tempfile::tempdir().unwrap();
		assert!(discover(tmp.path(), || true).unwrap().is_none());
		assert!(discover(&tmp.path().join("missing"), || false).is_err());
	}
}
