mod history;

use super::*;

// Minimal unborn, independent repositories. No Git process, home directory,
// credentials, system configuration or real checkout required.
fn fixture() -> (tempfile::TempDir, Project, PathBuf) {
	let tmp = tempfile::tempdir().unwrap();
	let home = tmp.path().join("profile");
	let root = tmp.path().join("checkout");
	fs::create_dir(&home).unwrap();
	for name in ["Libs/core", "Components/core"] {
		let dir = root.join(name);
		let git = dir.join(".git");
		fs::create_dir_all(git.join("refs/heads")).unwrap();
		fs::create_dir_all(git.join("objects")).unwrap();
		fs::create_dir_all(git.join("info")).unwrap();
		fs::write(git.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
		fs::write(git.join("config"), b"[core]\nrepositoryformatversion = 0\nbare = false\n")
			.unwrap();
		fs::write(git.join("info/exclude"), b"cache/\n").unwrap();
		fs::write(dir.join("a.c"), name).unwrap();
		fs::write(dir.join(".gitignore"), b"*.o\n").unwrap();
		fs::write(dir.join("a.o"), b"ignore").unwrap();
		fs::write(dir.join("id_test"), b"dummy").unwrap();
		fs::write(dir.join("example.pem.old"), b"dummy").unwrap();
		fs::create_dir(dir.join("cache")).unwrap();
		fs::write(dir.join("cache/ignore"), b"ignore").unwrap();
	}
	(tmp, Project::create(root), home)
}

#[test]
fn mint_sync_ancestry_shallow_comparison_keeps_packages_blocked() {
	let (_tmp, a, home) = fixture();
	let (_other, mut b, _) = fixture();
	b.name = "Second".into();
	let book = Book { projects: vec![a.clone()], ..Book::default() }
		.add_or_edit(&a, b.clone(), MapNotes::default())
		.unwrap();
	let marker = b.root.join("Libs/core/.git/shallow");
	fs::write(&marker, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n").unwrap();
	let view = compare::inspect(&book, [&a, &b], &home).unwrap();
	let row = &view.rows["Libs/core"];
	assert_eq!(row.sides[1].as_ref().unwrap().tracking.status, compare::Status::Shallow);
	assert_eq!(row.relation, None);
	assert_eq!(view.shared.len(), 2);
	assert!(Preview::scan(&b, "fixture", &home, "only").is_err());
}

#[test]
fn mint_sync_shared_matches_only_scanned_paths_in_the_same_repository() {
	use compare::{Baseline, Outcome};
	let (_tmp, a, home) = fixture();
	let (_other, mut b, _) = fixture();
	b.name = "Second".into();
	let book = Book { projects: vec![a.clone()], ..Book::default() }
		.add_or_edit(&a, b.clone(), MapNotes::default())
		.unwrap();
	let read = |pair| compare::inspect(&book, pair, &home).unwrap();
	fs::write(b.root.join("Libs/core/a.c"), "other").unwrap();
	let view = read([&a, &b]);
	assert_eq!(view.changes.total, 1);
	assert_eq!(view.shared.len(), 2);
	let first = &view.shared[0];
	assert_eq!(first.repo, "Libs/core");
	assert_eq!(first.path, "Libs/core/a.c");
	assert_eq!(first.result, Outcome::Different);
	assert!(first.edits.iter().all(|e| e.untracked));
	assert_eq!(view.rows[&first.repo].baseline(), Baseline::Unborn);
	assert_eq!(view.shared[1].repo, "Components/core");
	assert_eq!(view.shared[1].result, Outcome::EqualBytes);
	assert!(view.skipped.iter().all(|&n| n > 0));
	fs::write(a.root.join("Libs/core/.gitignore"), b"*.c\n*.o\n").unwrap();
	let later = read([&b, &a]);
	assert_eq!(later.shared.len(), 1);
	assert_eq!(later.shared[0].repo, "Components/core");
	assert_eq!(later.rows["Libs/core"].overlap, 0);
	assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
}

#[test]
fn mint_sync_independent_checkouts_inside_a_primary_repo() {
	let (_tmp, p, home) = fixture();
	let git = p.root.join(".git");
	fs::create_dir_all(git.join("refs/heads")).unwrap();
	fs::create_dir_all(git.join("objects")).unwrap();
	fs::write(git.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
	fs::write(git.join("config"), b"[core]\nrepositoryformatversion = 0\nbare = false\n").unwrap();
	fs::write(p.root.join("main.c"), b"main").unwrap();
	let component = p.root.join("Libs/core");
	fs::write(component.join("板卡 驱动.c"), b"source").unwrap();
	fs::write(component.join("密码.txt"), b"omit").unwrap();
	let view = Arc::new(Preview::scan(&p, "fixture", &home, "unique").unwrap());
	assert_eq!(view.repos.len(), 3);
	assert_eq!(view.changes.len(), 4);
	let row = view
		.changes
		.iter()
		.position(|c| c.path == "Libs/core/板卡 驱动.c")
		.unwrap();
	assert_eq!(view.repos[view.changes[row].repo].path, "Libs/core");
	assert!(
		view
			.skipped
			.iter()
			.any(|(path, _)| path.ends_with("/密码.txt"))
	);
	let package = view.plan(&BTreeSet::from([row])).unwrap();
	package.export(&home, || Ok(())).unwrap();
	assert_eq!(fs::read(view.destination.join("files/Libs/core/板卡 驱动.c")).unwrap(), b"source");
	assert!(!view.destination.join("files/main.c").exists());

	fs::write(p.root.join(".gitignore"), b"Components/\n").unwrap();
	let later = Preview::scan(&p, "fixture", &home, "fresh").unwrap();
	assert_eq!(later.repos.len(), 2);
	assert!(
		later
			.changes
			.iter()
			.all(|c| !c.path.starts_with("Components/"))
	);
	fs::create_dir_all(p.root.join("External")).unwrap();
	fs::write(p.root.join("External/.git"), b"gitdir: ../.git").unwrap();
	assert!(Preview::scan(&p, "fixture", &home, "blocked").is_err());
}

#[test]
fn mint_sync_same_name_repos_and_explicit_selection() {
	let (_tmp, p, home) = fixture();
	let view = Arc::new(Preview::scan(&p, "fixture", &home, "unique").unwrap());
	assert_eq!(view.repos.len(), 2);
	assert_eq!(view.changes.len(), 2);
	assert_eq!(view.skipped.len(), 10);
	assert!(view.changes.iter().all(|item| item.untracked));
	assert!(view.plan(&BTreeSet::new()).is_err());
	let package = view.plan(&BTreeSet::from([0])).unwrap();
	assert!(!home.join(PACKAGES).exists());
	package.export(&home, || Ok(())).unwrap();
	let data = fs::read(view.destination.join("files/Components/core/a.c")).unwrap();
	assert_eq!(data, b"Components/core");
	assert!(!view.destination.join("files/Libs").exists());
	let manifest = fs::read(view.destination.join("manifest.json")).unwrap();
	assert_eq!(data.len() + manifest.len(), package.size);
	assert_eq!(
		serde_json::from_slice::<serde_json::Value>(&manifest).unwrap()["files"][0]["sha256"],
		digest(&data)
	);
	assert!(package.export(&home, || Ok(())).is_err());
	assert_eq!(manifest, fs::read(view.destination.join("manifest.json")).unwrap());
}

#[test]
fn mint_sync_stale_bytes_links_and_incomplete_repositories_fail_closed() {
	let (_tmp, p, home) = fixture();
	let view = Arc::new(Preview::scan(&p, "fixture", &home, "unique").unwrap());
	let package = view.plan(&BTreeSet::from([0])).unwrap();
	let file = p.root.join("Components/core/a.c");
	fs::write(&file, b"Components/edit").unwrap();
	assert!(package.export(&home, || Ok(())).is_err());
	assert!(!view.destination.exists());
	let alias = p.root.join("Components/core/alias.c");
	fs::hard_link(&file, &alias).unwrap();
	assert!(Preview::scan(&p, "fixture", &home, "unique").is_err());
	fs::remove_file(alias).unwrap();
	fs::write(p.root.join("Libs/core/.git/index"), b"broken").unwrap();
	assert!(Preview::scan(&p, "fixture", &home, "unique").is_err());
	assert!(!home.join(PACKAGES).exists());
}

#[test]
fn mint_sync_excludes_profiles_gitfiles_and_past_packages() {
	let (_tmp, p, home) = fixture();
	let nested = p.root.join("profile");
	fs::create_dir(&nested).unwrap();
	assert!(Preview::scan(&p, "fixture", &nested, "id").is_err());
	assert!(separate(&nested, &p.root).is_err());
	fs::write(nested.join(MARKER), b"").unwrap();
	assert!(Preview::scan(&p, "fixture", &home, "id").is_err());
	fs::remove_file(nested.join(MARKER)).unwrap();
	fs::write(nested.join(".git"), b"gitdir: ../Libs/core/.git\n").unwrap();
	assert!(Preview::scan(&p, "fixture", &home, "id").is_err());
}
