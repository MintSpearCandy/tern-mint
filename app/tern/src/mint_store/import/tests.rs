use serde_json::json;

use super::*;

fn fixture(path: &Path, data: serde_json::Value) {
	fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
}

fn actions(plan: &Plan) -> Vec<Action> {
	plan.items.iter().map(|item| item.action).collect()
}

#[test]
fn manifest_preserves_pins_and_relative_paths_without_opening_resources_or_running_tasks() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profiles");
	let root = tmp.path().join("workbench.json");
	let catalog = tmp.path().join("nested/catalog.json");
	let ssh = tmp.path().join("hosts.json");
	let links = tmp.path().join("nested/endpoints.json");
	let db = tmp.path().join("nested/local.db");
	let key = tmp.path().join("synthetic-key");
	fs::create_dir_all(db.parent().unwrap()).unwrap();
	// Deliberately not parseable as a key or a database. The connection
	// helper will check them when explicitly launched, never on import.
	fs::write(&key, "fixture").unwrap();
	fs::write(&db, "fixture").unwrap();
	let pin = format!("SHA256:{}", "A".repeat(43));
	fixture(
		&root,
		json!({"projects":["missing.json"],"services":[],"tools":[],"snippets":"private.json",
		"connections":"nested/catalog.json","endpoints":"nested/endpoints.json"}),
	);
	fixture(
		&catalog,
		json!({"ssh":"hosts.json","endpoints":"nested/endpoints.json","items":[
			{"id":"port","group":"Lab/Board","type":"serial","port":"com7","baud":9600},
			{"id":"console","group":"Lab","type":"tcp","host":"::1","port":4000,"receiveMs":25},
			{"id":"desktop","group":"Lab","type":"rdp","host":"127.0.0.1"}
		]}),
	);
	fixture(
		&ssh,
		json!([{"id":"build","group":"Lab","host":"build.test","port":22,
		"user":"dev","identity":key,"fingerprint":pin,"tasks":{"fake":"synthetic-command"}}]),
	);
	fixture(
		&links,
		json!([
			{"id":"docs","group":"Lab","type":"web","url":"https://docs.test"},
			{"id":"db","group":"Lab","type":"sqlite","path":"./local.db"}
		]),
	);
	let before = fs::read(&root).unwrap();
	let open = || Plan::preview(dir.clone(), root.clone()).unwrap();
	let plan = open();
	assert_eq!(actions(&plan), [
		Action::Add,
		Action::Optional,
		Action::Add,
		Action::Add,
		Action::Skip,
		Action::Add,
		Action::Add
	]);
	assert!(!dir.exists());
	drop(plan);
	assert!(!dir.exists());
	open().apply([0, 1, 2, 3, 5, 6].into()).unwrap();
	let saved = records(&dir).unwrap();
	assert_eq!(saved.len(), 6);
	assert_eq!((saved[0].kind, saved[1].kind), (Kind::Ssh, Kind::Sftp));
	for host in &saved[..2] {
		assert_eq!(host.fingerprint, pin);
		assert_eq!(host.identity, key.to_str().unwrap());
		assert!(host.login.is_empty() && !host.remember && !host.password);
	}
	assert_eq!(saved[2].host, "COM7");
	assert_eq!(saved[2].baud, 9600);
	assert_eq!(saved[3].host, "::1");
	assert_eq!(saved[4].host, "https://docs.test/");
	assert_eq!(Path::new(&saved[5].host), db);
	assert_eq!(fs::read(&root).unwrap(), before);
	assert!(
		!fs::read_to_string(dir.join(ENTRIES))
			.unwrap()
			.contains("synthetic-command")
	);
	assert!(actions(&open()).iter().all(|a| *a == Action::Skip));
}

#[test]
fn same_name_and_edited_origins_require_explicit_copies_and_do_not_overwrite_local_rows() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profile");
	let source = tmp.path().join("items.json");
	let open = || Plan::preview(dir.clone(), source.clone()).unwrap();
	let write = |port: u16| {
		fixture(
			&source,
			json!({"items":[{"id":"dev","group":"Lab","type":"tcp","host":"127.0.0.1","port":port}]}),
		)
	};
	let local = Store::open(dir.clone())
		.unwrap()
		.save(None, Connection {
			name: "DEV".into(),
			group: "lab".into(),
			kind: Kind::Tcp,
			host: "127.0.0.1".into(),
			port: 1234,
			..Default::default()
		})
		.unwrap();
	write(6543);
	assert_eq!(actions(&open()), [Action::Copy]);
	assert!(open().apply(BTreeSet::new()).is_err());
	assert_eq!(records(&dir).unwrap(), [local.clone()]);
	open().apply([0].into()).unwrap();
	let original = records(&dir).unwrap().remove(1);
	assert_eq!(original.name, "dev (2)");
	assert_eq!(actions(&open()), [Action::Skip]);
	let edited = Store::open(dir.clone())
		.unwrap()
		.save(Some(&original), Connection {
			name: "renamed".into(),
			group: "new".into(),
			port: 7000,
			..original.clone()
		})
		.unwrap();
	write(9000);
	assert_eq!(actions(&open()), [Action::Copy]);
	open().apply([0].into()).unwrap();
	assert_eq!(actions(&open()), [Action::Skip]);
	let all = records(&dir).unwrap();
	assert_eq!(&all[..2], &[local, edited]);
	assert_eq!(all[2].port, 9000);
}

#[test]
fn missing_reference_or_invalid_secret_fields_do_not_hide_other_records_or_leak_values() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profile");
	let root = tmp.path().join("root.json");
	let links = tmp.path().join("links.json");
	fixture(&root, json!({"connections":"missing.json","endpoints":"links.json"}));
	fixture(
		&links,
		json!([
			{"id":"one","group":"Lab","type":"web","url":"https://user:FIXTURE_9f76@site.test"},
			{"id":"two","group":"Lab","type":"web","url":"https://site.test/?token=FIXTURE_9f76"},
			{"id":"three","group":"Lab","type":"web","url":"http://127.1"},
			{"id":"four","group":"Lab","type":"web","url":"https://good.test","password":"FIXTURE_9f76"},
			{"id":"five","group":"Lab","type":"sqlite","path":"../private.db"},
			{"id":"six","group":"Lab","type":"web","url":"https://ok.test"}
		]),
	);
	let plan = Plan::preview(dir.clone(), root).unwrap();
	assert_eq!(actions(&plan), [
		Action::Skip,
		Action::Skip,
		Action::Skip,
		Action::Skip,
		Action::Skip,
		Action::Skip,
		Action::Add
	]);
	for row in &plan.items {
		assert!(!format!("{}{}{}", row.title, row.detail, row.message).contains("FIXTURE_9f76"));
	}
	plan.apply([6].into()).unwrap();
	assert_eq!(records(&dir).unwrap()[0].host, "https://ok.test/");
}

#[test]
fn changed_sources_concurrent_edits_and_invalid_selections_cannot_partially_apply() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profile");
	let root = tmp.path().join("root.json");
	let links = tmp.path().join("links.json");
	fixture(&root, json!({"endpoints":"links.json"}));
	fixture(&links, json!([{"id":"site","group":"Lab","type":"web","url":"https://site.test"}]));
	let open = || Plan::preview(dir.clone(), root.clone()).unwrap();
	let stale = open();
	fs::write(&links, format!("{} ", fs::read_to_string(&links).unwrap())).unwrap();
	assert!(stale.apply([0].into()).is_err());
	assert!(!dir.exists());
	let stale = open();
	let old = Store::open(dir.clone())
		.unwrap()
		.save(None, Connection {
			name: "dev".into(),
			group: "Lab".into(),
			kind: Kind::Serial,
			host: "COM2".into(),
			baud: 9600,
			..Default::default()
		})
		.unwrap();
	assert!(stale.apply([0].into()).is_err());
	assert!(open().apply([0, 50].into()).is_err());
	assert_eq!(records(&dir).unwrap(), [old]);
}

#[test]
fn host_arrays_preserve_authentication_and_refuse_conflicting_pins() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profile");
	let hosts = tmp.path().join("hosts.json");
	let pin = format!("SHA256:{}", "A".repeat(43));
	let mut other = pin.clone();
	other.replace_range(7..8, "B");
	let entry = |id: &str, fingerprint: &str| {
		json!({"id":id,"group":"Hosts","user":"tester","host":"same.test",
		"port":22,"auth":"interactive","fingerprint":fingerprint})
	};
	fixture(
		&hosts,
		json!([
			entry("dev", &pin),
			entry("duplicate", &pin),
			entry("other", &other),
			entry("invalid", "")
		]),
	);
	let plan = Plan::preview(dir.clone(), hosts).unwrap();
	assert_eq!(actions(&plan), [Action::Add, Action::Skip, Action::Skip, Action::Skip]);
	plan.apply([0].into()).unwrap();
	let host = records(&dir).unwrap().remove(0);
	assert!(host.password && host.interactive && !host.remember);
	assert_eq!(host.fingerprint, pin);
}

#[test]
fn different_logins_for_one_host_remain_separate() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profile");
	let hosts = tmp.path().join("hosts.json");
	let entry = |id: &str, auth: &str| {
		json!({"id":id,"group":"Hosts","user":"tester","host":"same.test",
		"port":22,"auth":auth,"fingerprint":format!("SHA256:{}", "A".repeat(43))})
	};
	fixture(
		&hosts,
		json!([
			entry("first", "interactive"),
			entry("second", "password"),
			entry("same", "password")
		]),
	);
	let plan = Plan::preview(dir.clone(), hosts.clone()).unwrap();
	assert_eq!(actions(&plan), [Action::Add, Action::Add, Action::Skip]);
	plan.apply([0, 1].into()).unwrap();
	let plan = Plan::preview(dir, hosts).unwrap();
	assert_eq!(actions(&plan), [Action::Skip, Action::Skip, Action::Skip]);
}

#[test]
fn catalog_references_cannot_escape_the_selected_folder() {
	let tmp = tempfile::tempdir().unwrap();
	let root = tmp.path().join("root.json");
	for path in [
		"../site.json",
		r"\\invalid\share\site.json",
		"D:site.json",
		"other.txt",
		"catalog.json:ads.json",
		"COM1.json",
	] {
		fixture(&root, json!({"endpoints":path}));
		let plan = Plan::preview(tmp.path().join("profile"), root.clone()).unwrap();
		assert_eq!(actions(&plan), [Action::Skip]);
		assert_eq!(plan.files.len(), 1);
	}
}

#[test]
fn a_missing_key_on_confirmation_does_not_publish_other_selected_rows() {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("profile");
	let host = tmp.path().join("hosts.json");
	let key = tmp.path().join("key");
	fs::write(&key, "fixture").unwrap();
	let user = json!({"id":"build","group":"Team","host":"host.test","user":"dev","port":22,
		"identity":key, "prompt":true, "fingerprint":format!("SHA256:{}","A".repeat(43))});
	let mut scripted = user.clone();
	scripted["login"] = json!([{"send":"synthetic-command"}]);
	fixture(
		&host,
		json!([{"id":"docs","type":"Web","group":"Team","url":"https://example.test"},user,scripted]),
	);
	let plan = Plan::preview(dir.clone(), host).unwrap();
	assert_eq!(actions(&plan), [Action::Add, Action::Add, Action::Skip]);
	fs::remove_file(key).unwrap();
	assert!(plan.apply([0, 1].into()).is_err());
	assert!(!dir.join(ENTRIES).exists());
}
