use super::*;

fn endpoint(id: &str) -> Connection {
	Connection {
		id: id.repeat(32),
		name: "Test".into(),
		user: "dev".into(),
		host: "127.0.0.1".into(),
		port: 22,
		kind: Kind::Ssh,
		fingerprint: format!("SHA256:{}", "A".repeat(43)),
		password: true,
		..Connection::default()
	}
}

#[test]
fn replacing_a_saved_password_invalidates_rejoin_without_exposing_a_token() {
	let root = tempfile::tempdir().unwrap();
	let mut store = Store::open(root.path().to_owned()).unwrap();
	let mut entry = endpoint("a");
	entry.remember = true;
	entry.credential_revision = "1".repeat(32);
	store.rows.push(entry.clone());
	let (review, before) = Ticket::capture(&store, &entry).unwrap();
	store.rows[0].credential_revision = "2".repeat(32);
	assert_eq!(store.launch_host(&store.rows[0], false).unwrap(), before);
	assert!(review.ticket.resolve(&store).is_err());
}

#[test]
fn mint_rejoin_requires_a_saved_pinned_shell_and_an_unchanged_transport() {
	let root = tempfile::tempdir().unwrap();
	let mut store = Store::open(root.path().to_owned()).unwrap();
	let mut entry = endpoint("a");
	entry
		.login
		.push(LoginStep { send: "hello".into(), ..Default::default() });
	store.rows.push(entry.clone());
	let (review, _) = Ticket::capture(&store, &entry).unwrap();
	assert!(review.ticket.resolve(&store).is_ok());
	assert!(
		!root
			.path()
			.join(format!("shell-{}.json", entry.id))
			.exists()
	);
	for edit in [
		(|e: &mut Connection| e.id.clear()) as fn(&mut Connection),
		|e| e.id = "c".repeat(32),
		|e| e.kind = Kind::Sftp,
		|e| e.fingerprint.clear(),
		|e| e.fingerprint = format!("SHA256:{}", "B".repeat(42) + "A"),
		|e| e.host = "localhost".into(),
		|e| e.user = "someone".into(),
		|e| e.port = 23,
		|e| e.interactive = true,
		|e| e.remember = true,
		|e| e.login.clear(),
		|e| e.login[0].send = "other".into(),
		|e| {
			e.forwards.push(Forward {
				direction: "local".into(),
				listen:    2211,
				host:      "127.0.0.1".into(),
				port:      22,
			})
		},
		|e| {
			e.route = "http".into();
			e.proxy_host = "127.0.0.1".into();
			e.proxy_port = 8080;
		},
	] {
		store.rows[0] = entry.clone();
		edit(&mut store.rows[0]);
		assert!(review.ticket.resolve(&store).is_err());
	}
	store.rows.clear();
	assert!(review.ticket.resolve(&store).is_err());
}

#[test]
fn mint_rejoin_binds_three_public_keys_even_when_paths_stay_put() {
	let root = tempfile::tempdir().unwrap();
	let mut store = Store::open(root.path().to_owned()).unwrap();
	let mut target = endpoint("a");
	let mut gateway = endpoint("b");
	let key =
		|file: &str| fs::write(file, PrivateKey::ed25519("fixture").unwrap().to_openssh()).unwrap();
	let mut outer = endpoint("c");
	for entry in [&mut target, &mut gateway, &mut outer] {
		entry.password = false;
		entry.identity = root.path().join(&entry.id).to_str().unwrap().into();
		key(&entry.identity);
	}
	target.route = "jump".into();
	target.jump = gateway.id.clone();
	gateway.route = "jump".into();
	gateway.jump = outer.id.clone();
	store.rows = vec![target.clone(), gateway.clone(), outer.clone()];
	let (first, _) = Ticket::capture(&store, &target).unwrap();
	key(&outer.identity);
	assert!(first.ticket.resolve(&store).is_err());
	let (original, _) = Ticket::capture(&store, &target).unwrap();
	assert!(original.ticket.resolve(&store).is_ok());
	store.rows[1].user = "other".into();
	assert!(original.ticket.resolve(&store).is_err());
	store.rows[1] = gateway.clone();
	key(&gateway.identity);
	assert!(original.ticket.resolve(&store).is_err());
	let (changed, _) = Ticket::capture(&store, &target).unwrap();
	key(&target.identity);
	assert!(changed.ticket.resolve(&store).is_err());
}

#[test]
fn saving_session_rules_only_updates_the_reviewed_profile_and_renews_its_ticket() {
	let root = tempfile::tempdir().unwrap();
	let mut store = Store::open(root.path().to_owned()).unwrap();
	let mut saved = endpoint("a");
	saved
		.login
		.push(LoginStep { send: "echo example".into(), ..Default::default() });
	saved.normalize();
	store.rows.push(saved.clone());
	let (first, _) = Ticket::capture(&store, &saved).unwrap();
	let rule = Forward {
		direction: "local".into(),
		listen:    8110,
		host:      "localhost".into(),
		port:      1200,
	};
	let dynamic = Forward { direction: "dynamic".into(), listen: 8111, ..Default::default() };
	assert!(first.persist(&mut store, vec![]).is_err());
	assert!(
		first
			.persist(&mut store, vec![rule.clone(), rule.clone()])
			.is_err()
	);
	assert!(store.rows == [saved.clone()]);
	let ticket = first
		.persist(&mut store, vec![rule.clone(), dynamic.clone()])
		.unwrap();
	assert!(first.ticket.resolve(&store).is_err());
	assert!(first.persist(&mut store, vec![rule.clone()]).is_err());
	drop(store);
	let mut reopened = Store::open(root.path().to_owned()).unwrap();
	let (again, host) = ticket.resolve(&reopened).unwrap();
	saved.forwards = vec![rule, dynamic];
	assert!(again.entry == saved);
	assert!(host["forwards"] == serde_json::json!(&saved.forwards));
	reopened.rows[0].group = "changed".into();
	assert!(again.persist(&mut reopened, vec![]).is_err());
	assert_eq!(reopened.rows[0].forwards, saved.forwards);
}
