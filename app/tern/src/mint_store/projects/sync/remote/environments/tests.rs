use super::*;

fn target() -> Target {
	Target {
		endpoint: Connection {
			id: "a".repeat(32),
			name: "Test".into(),
			kind: Kind::Ssh,
			user: "builder".into(),
			host: "127.0.0.1".into(),
			port: 22,
			identity: "not-a-real-key".into(),
			fingerprint: format!("SHA256:{}", "A".repeat(43)),
			note: "never-copy-note".into(),
			..Connection::default()
		},
		jump:     None,
		outer:    None,
	}
}

fn fixture() -> (tempfile::TempDir, Project, Library) {
	let tmp = tempfile::tempdir().unwrap();
	let home = tmp.path().join("profile");
	let root = tmp.path().join("checkout");
	fs::create_dir(&home).unwrap();
	fs::create_dir(&root).unwrap();
	let p = Project::create(root);
	let mut library = Library::read(Snapshot::at(&home, "owner", &p).unwrap()).unwrap();
	library.entries.push(Entry {
		name:    "Debug".into(),
		folder:  library.snapshot.folder.clone(),
		ssh:     Binding::capture(&target()),
		options: Options {
			base:      "/srv/a b".into(),
			argv:      vec!["make".into(), "".into(), " x ".into(), "$a && b".into(), "".into()],
			artifacts: vec!["z/a".into(), "a/b".into()],
		},
	});
	(tmp, p, library)
}

#[test]
fn named_drafts_are_exact_local_and_optimistic() {
	let (_tmp, _p, mut lib) = fixture();
	assert!(!lib.snapshot.path.exists());
	let mut competing = lib.clone();
	lib.commit().unwrap();
	assert!(competing.commit().is_err());
	let data = fs::read_to_string(&lib.snapshot.path).unwrap();
	for omitted in ["not-a-real-key", "never-copy-note", "builder", "127.0.0.1"] {
		assert!(!data.contains(omitted));
	}
	let loaded = Library::read(lib.snapshot.clone()).unwrap();
	assert_eq!(loaded.entries, lib.entries);
	fs::write(&lib.snapshot.path, "[bad").unwrap();
	assert!(lib.snapshot.unchanged().is_err());
	assert!(Library::read(lib.snapshot.clone()).is_err());
	lib.entries.clear();
	assert!(lib.commit().is_err());
	assert_eq!(fs::read_to_string(&lib.snapshot.path).unwrap(), "[bad");
}

#[test]
fn stale_checkout_and_replaced_directories_cannot_supply_a_target() {
	let (tmp, mut p, mut lib) = fixture();
	let home = tmp.path().join("profile");
	lib.commit().unwrap();
	let read =
		|owner: &str, p: &Project| Library::read(Snapshot::at(&home, owner, p).unwrap()).unwrap();
	assert!(read("other", &p).entries.is_empty());
	let mut same = p.clone();
	same.id = "b".repeat(32);
	assert!(read("owner", &same).entries.is_empty());
	p.name = "renamed display".into();
	assert_eq!(read("owner", &p).entries, lib.entries);
	let old = p.root.clone();
	p.root = tmp.path().join("moved");
	fs::rename(&old, &p.root).unwrap();
	let moved = read("owner", &p);
	assert_eq!(moved.resolve(&moved.entries[0], &[target()]), None);
	fs::create_dir(&old).unwrap();
	p.root = old;
	let mut replaced = read("owner", &p);
	assert_eq!(replaced.resolve(&replaced.entries[0], &[target()]), None);
	replaced.entries.clear();
	replaced.commit().unwrap();
	assert!(read("owner", &p).entries.is_empty());
}

#[test]
fn only_the_same_pinned_transport_resolves() {
	let (_tmp, _p, lib) = fixture();
	let e = &lib.entries[0];
	let mut t = target();
	t.endpoint.name = "renamed".into();
	assert_eq!(lib.resolve(e, &[t]), Some(0));
	assert_eq!(lib.resolve(e, &[]), None);
	for edit in [
		(|h: &mut Connection| h.user = "other".into()) as fn(&mut Connection),
		|h| h.id = "c".repeat(32),
		|h| h.fingerprint = format!("SHA256:{}", "B".repeat(43)),
		|h| h.host = "localhost".into(),
		|h| h.port = 2200,
		|h| h.route = "http".into(),
		|h| h.proxy_user = "relay".into(),
		|h| h.identity = "other-key".into(),
		|h| h.password = true,
	] {
		let mut other = target();
		edit(&mut other.endpoint);
		assert_eq!(lib.resolve(e, &[other]), None);
	}
	let mut via = target();
	via.endpoint.route = "jump".into();
	via.jump = Some(target().endpoint);
	let before = Binding::capture(&via);
	via.jump.as_mut().unwrap().port = 2200;
	assert_ne!(Binding::capture(&via), before);
	via.outer = Some(target().endpoint);
	let before = Binding::capture(&via);
	via.outer.as_mut().unwrap().user = "other".into();
	assert_ne!(Binding::capture(&via), before);
}

#[test]
fn duplicate_or_sensitive_drafts_are_not_saved() {
	let (_tmp, _p, mut lib) = fixture();
	let mut second = lib.entries[0].clone();
	second.name = "debug".into();
	lib.entries.push(second);
	assert!(lib.commit().is_err());
	lib.entries.pop();
	for arg in ["--password", "TOKEN=fixture", "https://user@host", "--api-key"] {
		lib.entries[0].options.argv[1] = arg.into();
		assert!(lib.commit().is_err());
	}
	assert!(!lib.snapshot.path.exists());
}
