//! Real synthetic histories only. No ambient Git hooks, attributes, filters,
//! identities, remotes, templates or credential helpers.
use std::process::{Command, Stdio};

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
	let mut cmd = Command::new("git.exe");
	cmd.current_dir(dir)
		.env_clear()
		.env("PATH", env::var_os("PATH").unwrap_or_default())
		.env("SYSTEMROOT", env::var_os("SYSTEMROOT").unwrap_or_default())
		.env("HOME", dir.parent().unwrap())
		.env("GIT_CONFIG_NOSYSTEM", "1")
		// Two independent fixture runs can model the same original HEAD.
		.env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
		.env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
		.env("GIT_CONFIG_GLOBAL", "NUL")
		.env("GIT_ALLOW_PROTOCOL", "")
		.env("GIT_TERMINAL_PROMPT", "0")
		.args([
			"-c",
			"core.autocrlf=false",
			"-c",
			"user.name=Fixture",
			"-c",
			"user.email=fixture@example.invalid",
			"-c",
			"core.hooksPath=no-hooks",
			"-c",
			"commit.gpgSign=false",
		])
		.args(args)
		.stdin(Stdio::null());
	let output = cmd.output().unwrap();
	assert!(output.status.success(), "fixture Git command failed: {args:?}");
	String::from_utf8(output.stdout).unwrap().trim().into()
}

fn checkout() -> (tempfile::TempDir, Project, PathBuf) {
	let tmp = tempfile::tempdir().unwrap();
	let home = tmp.path().join("profile");
	let root = tmp.path().join("checkout");
	fs::create_dir(&home).unwrap();
	for name in ["", "Components/core", "Libs/core"] {
		let dir = root.join(name);
		fs::create_dir_all(&dir).unwrap();
		git(&dir, &["init", "--template=", "-q", "-b", "main"]);
		fs::write(dir.join("file.txt"), b"base\n").unwrap();
		fs::write(dir.join("removed"), b"old").unwrap();
		git(&dir, &["add", "--", "file.txt", "removed"]);
		git(&dir, &["commit", "-qm", "base"]);
	}
	(tmp, Project::create(root), home)
}

fn audit(p: &Project) -> Vec<Vec<u8>> {
	["", "Components/core", "Libs/core"]
		.into_iter()
		.flat_map(|name| {
			let root = p.root.join(name);
			[".git/refs/heads/main", ".git/HEAD", ".git/index", "file.txt"]
				.map(|s| fs::read(root.join(s)).unwrap())
		})
		.collect()
}

fn change(dir: &Path, name: &str, bytes: &[u8]) {
	fs::write(dir.join(name), bytes).unwrap();
	git(dir, &["add", "-f", "--", name]);
	git(dir, &["commit", "-qm", "unpublished subject"]);
}

#[test]
fn mint_sync_compare_tracking_and_disk_are_independent() {
	use compare::{Difference, Status};
	let (_tmp, a, home) = checkout();
	let (_other, mut b, _) = checkout();
	b.name = "Second".into();
	let book = Book { projects: vec![a.clone()], ..Book::default() }
		.add_or_edit(&a, b.clone(), MapNotes::default())
		.unwrap();
	let read = || compare::inspect(&book, [&a, &b], &home).unwrap();
	let root = &a.root;
	let view = read();
	assert_eq!(view.changes.total, 0);
	assert_eq!(view.rows["."].sides[0].as_ref().unwrap().tracking.status, Status::Unconfigured);
	// The mapped destination differs from the remote's own name. The
	// push destination and default origin ref must be irrelevant.
	git(root, &["config", "branch.main.remote", "lab"]);
	git(root, &["config", "branch.main.merge", "refs/heads/release"]);
	git(root, &["config", "branch.main.pushRemote", "origin"]);
	git(root, &["config", "remote.lab.url", "invalid-placeholder"]);
	git(root, &["config", "remote.lab.fetch", "+refs/heads/*:refs/remotes/review/*"]);
	git(root, &["config", "--add", "remote.lab.fetch", "^refs/heads/release"]);
	let status = || read().rows["."].sides[0].as_ref().unwrap().tracking.status;
	assert_eq!(status(), Status::Missing);
	let target = "refs/remotes/review/release";
	git(root, &["update-ref", target, "HEAD"]);
	assert_eq!(status(), Status::Counts { ahead: 0, behind: 0 });
	let base = git(root, &["rev-parse", "HEAD"]);
	let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
	let next = git(root, &["commit-tree", &tree, "-p", &base, "-m", "upstream"]);
	git(root, &["update-ref", target, &next]);
	assert_eq!(status(), Status::Counts { ahead: 0, behind: 1 });
	change(root, "file.txt", b"committed locally");
	git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
	git(root, &["pack-refs", "--include=refs/remotes/*"]);
	let packed = root.join(".git/packed-refs");
	let saved = fs::read(&packed).unwrap();
	git(&b.root, &["checkout", "--detach", "-q"]);
	fs::write(b.root.join("Components/core/file.txt"), b"disk only").unwrap();
	fs::write(a.root.join("Components/core/id_omitted"), b"sample").unwrap();
	fs::write(b.root.join("Components/core/extra.c"), b"local").unwrap();
	let untouched = [audit(&a), audit(&b)];
	let result = read();
	assert_eq!(fs::read(&packed).unwrap(), saved);
	assert_eq!([audit(&a), audit(&b)], untouched);
	let [left, right] = &result.rows["."].sides;
	let left = left.as_ref().unwrap();
	assert_eq!(left.tracked, 0);
	assert_eq!(left.tracking.status, Status::Counts { ahead: 1, behind: 1 });
	assert_eq!(left.tracking.upstream.as_deref(), Some("review/release"));
	assert!(left.tracking.excluded);
	assert_eq!(right.as_ref().unwrap().tracking.status, Status::Detached);
	assert_eq!(result.changes.total, 3);
	for (path, kind) in [
		("file.txt", Difference::Bytes),
		("Components/core/file.txt", Difference::Bytes),
		("Components/core/extra.c", Difference::OnlyB),
	] {
		assert!(
			result
				.changes
				.files
				.iter()
				.any(|f| f.path == path && f.kind == kind)
		);
	}
	git(root, &["update-ref", target, &base]);
	assert_eq!(status(), Status::Counts { ahead: 1, behind: 0 });
	git(root, &["branch", "paired", &base]);
	git(root, &["config", "branch.main.remote", "."]);
	git(root, &["config", "branch.main.merge", "refs/heads/paired"]);
	assert_eq!(status(), Status::Counts { ahead: 1, behind: 0 });
	git(root, &["config", "--add", "branch.main.merge", "refs/heads/other"]);
	assert_eq!(status(), Status::Unknown);
}

#[test]
fn mint_sync_compare_registered_checkouts_without_writes() {
	use compare::Baseline;
	let (_tmp, a, home) = checkout();
	let (_other, mut b, _) = checkout();
	b.name = "Maintenance".into();
	let original = Book { projects: vec![a.clone()], ..Book::default() };
	let book = original
		.add_or_edit(&a, b.clone(), MapNotes::default())
		.unwrap();
	let read = || compare::inspect(&book, [&a, &b], &home);
	assert!(compare::inspect(&book, [&a, &a], &home).is_err());
	let mut forged = b.clone();
	forged.root = a.root.clone();
	assert!(compare::inspect(&book, [&a, &forged], &home).is_err());
	let cross = Book { projects: vec![a.clone(), b.clone()], ..Book::default() };
	assert!(compare::inspect(&cross, [&a, &b], &home).is_err());
	let before = read().unwrap();
	assert_eq!(before.rows.len(), 3);
	assert!(before.rows.values().all(|r| r.baseline() == Baseline::Same));
	let path = "Components/core";
	let first = a.root.join(path);
	let second = b.root.join(path);
	fs::write(first.join("file.txt"), b"edit").unwrap();
	fs::write(second.join("file.txt"), b"staged").unwrap();
	git(&second, &["add", "file.txt"]);
	fs::write(second.join("file.txt"), b"another edit").unwrap();
	fs::write(second.join("notes.c"), b"local").unwrap();
	change(&b.root.join("Libs/core"), "file.txt", b"other baseline");
	for (root, folder) in
		[(&a.root, "Extra/core"), (&b.root, "Third/core"), (&a.root, "NoHead"), (&b.root, "NoHead")]
	{
		let dir = root.join(folder);
		fs::create_dir_all(&dir).unwrap();
		git(&dir, &["init", "--template=", "-q", "-b", "main"]);
	}
	let untouched = [audit(&a), audit(&b)];
	let report = read().unwrap();
	assert_eq!([audit(&a), audit(&b)], untouched);
	assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
	assert_eq!(report.rows.len(), 6);
	assert_eq!(report.rows["."].baseline(), Baseline::Same);
	assert_eq!(report.rows["Extra/core"].baseline(), Baseline::OnlyA);
	assert_eq!(report.rows["Third/core"].baseline(), Baseline::OnlyB);
	assert_eq!(report.rows["Libs/core"].baseline(), Baseline::Different);
	assert_eq!(report.rows["NoHead"].baseline(), Baseline::Unborn);
	let row = &report.rows[path];
	assert_eq!(row.baseline(), Baseline::Same);
	assert_eq!(row.overlap, 1);
	assert_eq!(row.example.as_deref(), Some("Components/core/file.txt"));
	let sides = row.sides.each_ref().map(|side| {
		let s = side.as_ref().unwrap();
		(s.tracked, s.untracked)
	});
	assert_eq!(sides, [(1, 0), (1, 1)]);
	let nested = Project::create(first);
	let overlap = original
		.add_or_edit(&a, nested.clone(), MapNotes::default())
		.unwrap();
	assert!(compare::inspect(&overlap, [&a, &nested], &home).is_err());
	let empty = Project::create(home.with_file_name("empty"));
	fs::create_dir(&empty.root).unwrap();
	let three = book
		.add_or_edit(&a, empty.clone(), MapNotes::default())
		.unwrap();
	let left = compare::inspect(&three, [&a, &empty], &home).unwrap();
	assert_eq!(left.rows.len(), 5);
	assert!(left.rows.values().all(|r| r.baseline() == Baseline::OnlyA));
	assert!(Preview::scan(&empty, "fixture", &home, "none").is_err());
	let moved = b.root.with_file_name("previous");
	fs::rename(&b.root, moved).unwrap();
	fs::create_dir(&b.root).unwrap();
	assert!(read().is_err());
}

#[test]
fn mint_sync_strict_verification_is_explicit_per_review_and_requires_an_ordinary_range() {
	use remote::{Options, Review, Target};
	let (_tmp, p, home) = checkout();
	let target = Target { endpoint: Connection::default(), jump: None, outer: None };
	let draft = |package: &Package| {
		Review::new(package, &target, Options {
			base:      "/srv/base".into(),
			argv:      vec!["make".into()],
			artifacts: vec![],
		})
		.unwrap()
	};
	let base = git(&p.root, &["rev-parse", "HEAD"]);
	change(&p.root, "file.txt", b"committed");
	fs::write(p.root.join("file.txt"), b"disk").unwrap();
	let scan = || Arc::new(Preview::scan(&p, "fixture", &home, "test").unwrap());
	let view = scan();
	let selected = BTreeSet::from([0]);
	let ordinary = view.plan(&selected).unwrap();
	assert!(draft(&ordinary).verification(true).is_err());
	let with_range = |v: &Arc<Preview>| {
		let ranges = Ranges::from([(0, Arc::new(v.delta(0, 1, &base).unwrap()))]);
		v.plan_with(&selected, &ranges).unwrap()
	};
	let package = with_range(&view);
	let first = draft(&package);
	assert_eq!(first.verified_upload(), None);
	let strict = first.clone().verification(true).unwrap();
	assert_eq!(strict.verified_upload(), Some(4));
	let checked = first
		.clone()
		.compare_disk(true)
		.unwrap()
		.verification(true)
		.unwrap();
	assert!(checked.compares_disk());
	assert_eq!(checked.verified_upload(), Some(4));
	assert_eq!(checked.run_id, first.run_id);
	assert_eq!(checked.manifest, first.manifest);
	assert!(!draft(&package).compares_disk());
	let unchecked = checked.compare_disk(false).unwrap();
	assert!(!unchecked.compares_disk());
	assert_eq!(unchecked.verified_upload(), Some(4));
	let committed = view.plan_with(&BTreeSet::new(), &package.ranges).unwrap();
	assert_eq!(
		draft(&committed)
			.verification(true)
			.unwrap()
			.verified_upload(),
		Some(0)
	);
	assert_eq!(first.manifest, strict.manifest);
	assert_eq!(first.run_id, strict.run_id);
	assert_eq!(strict.verification(false).unwrap().verified_upload(), None);
	assert_eq!(draft(&package).verified_upload(), None);
	git(&p.root, &["config", "remote.fixture.promisor", "true"]);
	assert!(package.export(&home, || Ok(())).is_err());
	assert!(draft(&with_range(&scan())).verification(true).is_err());
	assert!(!view.destination.exists());
}

#[test]
fn mint_sync_commit_only_and_disk_overlay_revalidate_and_preserve_all_sources() {
	let (_tmp, p, home) = checkout();
	let part = p.root.join("Components/core");
	let base = git(&p.root, &["rev-parse", "HEAD"]);
	change(&p.root, "file.txt", b"intermediate only");
	git(&p.root, &["rm", "--", "removed"]);
	change(&p.root, "file.txt", b"committed\r\n");
	change(&part, "file.txt", b"child HEAD");
	fs::write(p.root.join("file.txt"), b"staged only").unwrap();
	git(&p.root, &["add", "--", "file.txt"]);
	fs::write(p.root.join("file.txt"), b"selected disk").unwrap();
	fs::write(part.join("file.txt"), b"unselected disk").unwrap();
	let before = audit(&p);
	let scan = |id: &str| Arc::new(Preview::scan(&p, "fixture", &home, id).unwrap());
	let a = scan("first");
	assert_eq!(a.repos.len(), 3);
	assert_eq!(a.ancestors(0).unwrap()[1], base);
	assert!(a.delta(0, 1, &base).is_err());
	assert!(a.delta(0, 2, "HEAD~2").is_err());
	let child = a
		.repos
		.iter()
		.position(|r| r.path == "Components/core")
		.unwrap();
	let mut ranges = Ranges::new();
	ranges.insert(0, Arc::new(a.delta(0, 2, &base).unwrap()));
	ranges.insert(child, Arc::new(a.delta(child, 1, &a.ancestors(child).unwrap()[0]).unwrap()));
	let package = a.plan_with(&BTreeSet::new(), &ranges).unwrap();
	assert_eq!(package.files.len(), 3);
	package.export(&home, || Ok(())).unwrap();
	assert_eq!(fs::read(a.destination.join("files/file.txt")).unwrap(), b"committed\r\n");
	assert_eq!(
		fs::read(a.destination.join("files/Components/core/file.txt")).unwrap(),
		b"child HEAD"
	);
	assert!(!a.destination.join("files/Libs").exists());
	assert!(!a.destination.join("files/removed").exists());
	let b = scan("second");
	let i = b.changes.iter().position(|f| f.path == "file.txt").unwrap();
	let selected = BTreeSet::from([i]);
	let old = b.plan(&selected).unwrap();
	let m: serde_json::Value = serde_json::from_slice(&old.manifest).unwrap();
	assert_eq!(m["format"], "mint-local-changes-v1");
	assert!(m["files"][0].get("origin").is_none());
	let overlay = b.plan_with(&selected, &ranges).unwrap();
	let m: serde_json::Value = serde_json::from_slice(&overlay.manifest).unwrap();
	assert_eq!(m["format"], "mint-local-changes-v2");
	assert_eq!(m["repositories"][0]["base"], base);
	assert_eq!(m["repositories"][0]["commits"], 2);
	assert_eq!(m["files"][0]["origin"], "overlay");
	assert!(!m.to_string().contains("unpublished"));
	overlay.export(&home, || Ok(())).unwrap();
	assert_eq!(fs::read(b.destination.join("files/file.txt")).unwrap(), b"selected disk");
	assert_eq!(
		fs::read(b.destination.join("files/Components/core/file.txt")).unwrap(),
		b"child HEAD"
	);
	assert_eq!(audit(&p), before);
	let c = scan("drift");
	let stale = c.plan_with(&selected, &ranges).unwrap();
	git(&part, &["commit", "--allow-empty", "-qm", "new head"]);
	assert!(stale.export(&home, || Ok(())).is_err());
	assert!(!c.destination.exists());
	assert!(c.ancestors(child).is_err());
}

#[test]
fn mint_sync_ancestor_cannot_own_a_child_checkout_or_change_modes() {
	let (_tmp, p, home) = checkout();
	let root = &p.root;
	let id = git(root, &["rev-parse", "HEAD:file.txt"]);
	// The parent tracked a child path only in the proposed baseline.
	git(root, &[
		"update-index",
		"--add",
		"--cacheinfo",
		&format!("100644,{id},Components/core/old.txt"),
	]);
	git(root, &["commit", "-qm", "ambiguous"]);
	git(root, &["update-index", "--force-remove", "--", "Components/core/old.txt"]);
	git(root, &["commit", "-qm", "separate"]);
	let scan = || Preview::scan(&p, "fixture", &home, "none").unwrap();
	let preview = scan();
	let base = preview.ancestors(0).unwrap();
	assert!(preview.delta(0, 1, &base[0]).is_err());
	assert!(preview.delta(0, 2, &base[1]).is_err()); // empty net effect
	git(root, &["update-index", "--chmod=+x", "--", "file.txt"]);
	git(root, &["commit", "-qm", "mode"]);
	let preview = scan();
	assert!(
		preview
			.delta(0, 1, &preview.ancestors(0).unwrap()[0])
			.is_err()
	);
	assert!(!home.join(PACKAGES).exists());
}

#[test]
fn mint_sync_unsafe_or_ignored_committed_content_rejects_the_whole_range() {
	let (_tmp, p, home) = checkout();
	let root = &p.root;
	let scan = || Preview::scan(&p, "fixture", &home, "none").unwrap();
	let denied = || {
		let preview = scan();
		let base = preview.ancestors(0).unwrap();
		assert!(preview.delta(0, 1, &base[0]).is_err());
	};
	change(root, ".hidden", b"fixture");
	denied();
	change(root, "secret.txt", b"fixture");
	denied();
	change(root, ".gitignore", b"output/\n");
	fs::create_dir(root.join("output")).unwrap();
	change(root, "output/ignored", b"fixture");
	denied();
	fs::write(root.join(".gitignore"), b"").unwrap();
	denied();
	change(root, "visible.txt", b"-----BEGIN PRIVATE KEY-----");
	fs::write(root.join("visible.txt"), "clean").unwrap();
	denied();
	change(root, "tip", b"version https://git-lfs.github.com/spec/v1\n");
	denied();
	fs::create_dir_all(root.join(".git/refs/replace")).unwrap();
	assert!(scan().ancestors(0).is_err());
	assert!(!home.join(PACKAGES).exists());
}
