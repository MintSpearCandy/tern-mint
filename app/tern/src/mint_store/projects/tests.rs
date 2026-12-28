//! Disposable definitions and inert placeholder executables. No user
//! project, network, system program, shell, or WSL distribution is used.
use serde_json::json;

use super::*;

fn write_json(dir: &Path, name: &str, value: &serde_json::Value) -> PathBuf {
	let path = dir.join(name);
	fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
	path
}
fn specimen(root: &Path) -> (PathBuf, PathBuf) {
	let checkout = root.join("local folder");
	fs::create_dir(&checkout).unwrap();
	let exe = root.join("tool name.exe");
	fs::write(&exe, b"not a program").unwrap();
	(checkout, exe)
}
fn identity(id: u64, name: &str) -> Identity {
	Identity { id, name: name.to_owned(), key: webdata::space_key(), locked: false }
}

#[test]
fn mint_projects_exact_arguments_changed_executable_and_missing_directory() {
	let tmp = tempfile::tempdir().unwrap();
	let (dir, exe) = specimen(tmp.path());
	let task = Task {
		name:    "build".to_owned(),
		program: exe.to_string_lossy().into_owned(),
		args:    ["", "x & y", "\"quoted\"", "a b", "$HOME", "%USERNAME%", r"C:\dir\", "中文"]
			.map(String::from)
			.to_vec(),
	};
	let plan = Launch::prepare(&dir, &task).unwrap();
	let request = plan.encode().unwrap();
	assert_eq!(Launch::unpack(&dir, &request).unwrap().args, task.args);
	assert!(Launch::unpack(tmp.path(), &request).is_err());
	assert!(Launch::unpack(&dir, &[]).is_err());
	fs::write(&exe, b"changed program image").unwrap();
	assert!(Launch::unpack(&dir, &request).is_err());
	let verified = Launch::prepare(&dir, &task).unwrap().encode().unwrap();
	fs::remove_dir(&dir).unwrap();
	assert!(Launch::unpack(&dir, &verified).is_err(), "never fall back to home");
}

#[test]
fn mint_projects_wsl_requires_a_named_distribution_and_direct_argv() {
	let valid = Task {
		name:    "test".into(),
		program: "wsl.exe".into(),
		args:    ["-d", "Example", "--exec", "/usr/bin/echo", "a b", "; who"]
			.map(String::from)
			.to_vec(),
	};
	assert!(valid.validate().is_ok());
	for bad in [
		vec!["--install"],
		vec!["-d", "Example", "-c", "echo"],
		vec!["-d", "-u", "--exec", "echo"],
		vec!["-d", "Example", "--exec", "a\nb"],
	] {
		let task = Task { args: bad.into_iter().map(String::from).collect(), ..valid.clone() };
		assert!(task.validate().is_err());
	}
	for unsafe_path in [
		"..\\app.exe",
		"tool.cmd",
		r"\\invalid\share\tool.exe",
		r"C:\aux.exe",
		r"C:\folder\exe:app.exe",
	] {
		assert!(
			Task { program: unsafe_path.into(), ..valid.clone() }
				.validate()
				.is_err()
		);
	}
}

#[test]
fn mint_projects_only_import_reviewed_rows_and_detect_changed_definitions() {
	let tmp = tempfile::tempdir().unwrap();
	let base = tmp.path();
	let (dir, exe) = specimen(base);
	let config = base.join("catalog");
	fs::create_dir(&config).unwrap();
	let source = json!({"root":"../local folder","session":"Sample","services":["missing.json"],"tasks":[{"name":"check","program":exe,"args":["a b","$HOME"]}]});
	let first = write_json(&config, "one.json", &source);
	write_json(&config, "two.json", &source);
	let manifest = write_json(
		base,
		"index.json",
		&json!({"projects":["catalog/one.json","catalog/missing.json","catalog/two.json","catalog/one.json","../other.json"],"services":["missing.json"],"tools":[{}],"connections":"missing.json","endpoints":"missing.json","snippets":"missing.json"}),
	);
	let before = fs::read(&first).unwrap();
	let book = Book::default();
	let preview = legacy::review(manifest.clone(), &book).unwrap();
	assert_eq!(preview.rows.len(), 5);
	assert_eq!(preview.rows[0].project.as_ref().unwrap().root, dir);
	assert!(preview.rows[1].project.is_none());
	assert_eq!(preview.rows[2].project.as_ref().unwrap().name, "Sample (2)");
	assert!(preview.rows[3].project.is_none() && preview.rows[4].project.is_none());
	assert!(preview.selected(&book, &[]).is_err());
	assert!(preview.selected(&book, &[1]).is_err());
	let imported = preview.selected(&book, &[0]).unwrap();
	assert_eq!(imported.projects.len(), 1);
	assert!(imported.bindings.is_empty());
	assert_eq!(imported.projects[0].source.as_ref(), Some(&first));
	assert_eq!(imported.projects[0].tasks[0].args, ["a b", "$HOME"]);
	assert!(
		legacy::review(manifest, &imported).unwrap().rows[0]
			.project
			.is_none()
	);
	assert_eq!(before, fs::read(&first).unwrap());
	write_json(
		&config,
		"one.json",
		&json!({"root":"../local folder","session":"Sample","tasks":[]}),
	);
	assert!(preview.selected(&book, &[0]).is_err());
	assert!(
		legacy::review(first, &imported).unwrap().rows[0]
			.project
			.is_none()
	);
}

#[test]
fn mint_projects_refuse_secret_arguments_invalid_and_duplicate_tasks() {
	let tmp = tempfile::tempdir().unwrap();
	let source = tmp.path();
	for tasks in [
		json!([{"name":"a","program":"test.exe","args":["--password","synthetic"]}]),
		json!([{"name":"a","program":"test.exe","args":"--arg"}]),
		json!([{"name":"a","program":"test.exe","args":[]},{"name":"A","program":"bin.exe"}]),
		json!([{"name":"a","program":"test.exe","shell":true}]),
	] {
		let path =
			write_json(source, "test.json", &json!({"root":".","session":"Sample","tasks":tasks}));
		assert!(
			legacy::review(path, &Book::default()).unwrap().rows[0]
				.project
				.is_none()
		);
	}
}

#[test]
fn mint_projects_sessions_are_bound_by_identity_and_writes_are_conditional() {
	let tmp = tempfile::tempdir().unwrap();
	let path = tmp.path().join("catalog.json");
	let project = Project::create(tmp.path().to_owned());
	let session = identity(42, "same");
	let mut book = Book {
		projects:  vec![project.clone()],
		checkouts: vec![],
		bindings:  vec![Binding {
			checkout: None,
			session:  session.id,
			key:      session.key.clone(),
			project:  project.id.clone(),
		}],
	};
	assert_eq!(book.bound(&session), Some(&project));
	assert!(book.bound(&identity(42, "same")).is_none());
	assert!(
		book
			.bound(&Identity { id: 43, ..session.clone() })
			.is_none()
	);
	assert_eq!(book.bound(&Identity { name: "renamed".into(), ..session }), Some(&project));
	book.save_at(&Book::default(), &path).unwrap();
	let original = book.clone();
	book.projects[0].name = "new".to_owned();
	book.save_at(&original, &path).unwrap();
	assert_eq!(Book::read_at(&path.with_extension("bak")).unwrap(), original);
	assert!(original.save_at(&Book::default(), &path).is_err());
	assert_eq!(Book::read_at(&path).unwrap(), book);
	fs::write(&path, b"broken").unwrap();
	assert!(book.save_at(&original, &path).is_err());
	assert_eq!(fs::read(&path).unwrap(), b"broken");
}

#[test]
fn mint_projects_checkout_sessions_do_not_share_tasks_or_trust() {
	let tmp = tempfile::tempdir().unwrap();
	let (dir, exe) = specimen(tmp.path());
	let mut base = Project::create(dir);
	base.source = Some(tmp.path().join("legacy.json"));
	base.legacy_session = Some("old".into());
	base.tasks.push(Task {
		name:    "original".into(),
		program: exe.to_str().unwrap().into(),
		args:    vec![],
	});
	let mut book = Book { projects: vec![base.clone()], ..Default::default() };
	let one = identity(5, "one");
	let two = identity(6, "one");
	book.bindings.push(book.binding(&base, &one).unwrap());
	book.bindings.push(book.binding(&base, &two).unwrap());
	let legacy = serde_json::to_value(&book).unwrap();
	assert!(legacy.get("checkouts").is_none());
	assert!(legacy["bindings"][0].get("checkout").is_none());
	let second = Project::create(tmp.path().join("another"));
	fs::create_dir(&second.root).unwrap();
	let notes =
		MapNotes { wsl: "Distro:/work/source".into(), remote: "host:/build/folder 1".into() };
	let book = book
		.add_or_edit(&base, second.clone(), notes.clone())
		.unwrap();
	assert_eq!(book.bound(&one), Some(&base));
	let mut changed = book.reassign(&second, &one).unwrap();
	assert_eq!(changed.bound(&two), Some(&base));
	assert_eq!(changed.owner(changed.bound(&one).unwrap()), &base);
	assert_eq!(changed.notes(&second), notes);
	let renamed = Identity { name: "renamed".into(), ..one.clone() };
	assert_eq!(changed.bound(&renamed), Some(&second));
	assert!(
		changed
			.reassign(&base, &identity(one.id, "renamed"))
			.is_err()
	);
	assert!(
		changed
			.reassign(&base, &Identity { locked: true, ..one.clone() })
			.is_err()
	);
	let mut edited = second.clone();
	edited.tasks.push(Task {
		name:    "local".into(),
		program: "local.exe".into(),
		args:    vec![],
	});
	assert!(changed.edit_copy(&edited).unwrap());
	assert_eq!(changed.bound(&one), Some(&edited));
	assert_eq!(changed.bound(&two), Some(&base));
	assert_eq!(changed.bindings[0].project, base.id);
	let path = tmp.path().join("catalog.json");
	changed.save_at(&Book::default(), &path).unwrap();
	assert_eq!(Book::read_at(&path).unwrap(), changed);
	assert!(book.save_at(&book, &path).is_err());
	assert_eq!(Book::read_at(&path).unwrap(), changed);
	changed.bindings[0].project = second.id;
	assert!(changed.validate().is_err());
}

#[test]
fn mint_projects_checkout_rejects_replacements_and_foreign_scopes() {
	let tmp = tempfile::tempdir().unwrap();
	let (dir, _) = specimen(tmp.path());
	let base = Project::create(dir);
	let other = Project::create(tmp.path().join("other"));
	fs::create_dir(&other.root).unwrap();
	let mut book = Book { projects: vec![base.clone(), other.clone()], ..Default::default() };
	let session = identity(12, "one");
	book.bindings.push(book.binding(&base, &session).unwrap());
	let copy = Project::create(tmp.path().join("branch"));
	fs::create_dir(&copy.root).unwrap();
	let add = |p| book.add_or_edit(&base, p, MapNotes::default());
	assert!(add(Project::create(base.root.clone())).is_err());
	assert!(add(Project { legacy_session: Some("inherited".into()), ..copy.clone() }).is_err());
	assert!(add(Project { source: Some(tmp.path().join("project.json")), ..copy.clone() }).is_err());
	for note in [
		"https://example.invalid",
		"name@host:/work",
		"unit:/work/../outside",
		"unit:/work\nline",
		"unit:/work?key=value",
	] {
		assert!(
			book
				.add_or_edit(&base, copy.clone(), MapNotes {
					remote: note.into(),
					..MapNotes::default()
				})
				.is_err()
		);
	}
	let book = add(copy.clone()).unwrap();
	assert!(book.reassign(&other, &session).is_err());
	let mut invalid = book.reassign(&copy, &session).unwrap();
	invalid.bindings[0].project = other.id.clone();
	assert!(invalid.validate().is_err());
	fs::rename(&copy.root, tmp.path().join("moved")).unwrap();
	fs::create_dir(&copy.root).unwrap();
	assert!(book.verify_root(&copy).is_err());
	assert!(book.reassign(&copy, &session).is_err());
	assert!(
		book
			.add_or_edit(
				&base,
				Project { name: "replacement".into(), ..Project::create(copy.root.clone()) },
				MapNotes::default()
			)
			.is_err()
	);
	assert_eq!(book.bound(&session), Some(&base));
}

fn rollback_pair(dir: &Path) -> (Book, Book) {
	let project = Project::create(dir.to_owned());
	let mut plain = Book { projects: vec![project.clone()], ..Default::default() };
	plain
		.bindings
		.push(plain.binding(&project, &identity(78, "session")).unwrap());
	let extended = plain
		.add_or_edit(&project, project.clone(), MapNotes {
			wsl:    "Demo:/path".into(),
			remote: String::new(),
		})
		.unwrap();
	(plain, extended)
}

#[test]
fn mint_projects_rollback_preserves_original_bytes_across_edits_and_conflicts() {
	let tmp = tempfile::tempdir().unwrap();
	let file = tmp.path().join(CATALOG);
	let snapshot = file.with_extension("pre-checkouts.json");
	let (before, after) = rollback_pair(tmp.path());
	let original = format!("  {}\r\n", serde_json::to_string_pretty(&before).unwrap()).into_bytes();
	fs::write(&file, &original).unwrap();
	after.save_at(&before, &file).unwrap();
	assert_eq!(fs::read(&snapshot).unwrap(), original);
	let mut changed = after.clone();
	changed.projects[0].name = "renamed".into();
	changed.save_at(&after, &file).unwrap();
	assert_eq!(Book::read_at(&file.with_extension("bak")).unwrap(), after);
	assert_eq!(fs::read(&snapshot).unwrap(), original);
	let other = serde_json::to_vec(&before).unwrap();
	fs::write(&file, &other).unwrap();
	let digest = stencil_encoding::hex::encode(&Sha256::digest(&other));
	let alternate = file.with_extension(format!("pre-checkouts-{digest}.json"));
	after.save_at(&before, &file).unwrap();
	assert_eq!(fs::read(&snapshot).unwrap(), original);
	assert_eq!(fs::read(&alternate).unwrap(), other);
	fs::write(&file, &other).unwrap();
	fs::write(&alternate, b"occupied").unwrap();
	assert!(after.save_at(&before, &file).is_err());
	assert_eq!(fs::read(&file).unwrap(), other);
	assert_eq!(fs::read(&alternate).unwrap(), b"occupied");
	assert_eq!(fs::read(&snapshot).unwrap(), original);
}

#[test]
fn mint_projects_rollback_rejects_stale_and_corrupt_data_and_skips_extended_keys() {
	let tmp = tempfile::tempdir().unwrap();
	let file = tmp.path().join(CATALOG);
	let snapshot = file.with_extension("pre-checkouts.json");
	let (before, after) = rollback_pair(tmp.path());
	for data in [b"{broken".to_vec(), serde_json::to_vec(&Book::default()).unwrap()] {
		fs::write(&file, &data).unwrap();
		assert!(after.save_at(&before, &file).is_err());
		assert_eq!(fs::read(&file).unwrap(), data);
		assert!(!snapshot.exists());
	}
	for binding in [true, false] {
		let mut raw = json!(before);
		if binding {
			raw["bindings"][0]["checkout"] = json!(null);
		} else {
			raw["checkouts"] = json!([]);
		}
		fs::write(&file, serde_json::to_vec(&raw).unwrap()).unwrap();
		after.save_at(&before, &file).unwrap();
		assert!(!snapshot.exists());
	}
}

#[test]
fn mint_projects_rollback_refuses_aliases_and_retries_after_an_interrupted_save() {
	let tmp = tempfile::tempdir().unwrap();
	let file = tmp.path().join(CATALOG);
	let snapshot = file.with_extension("pre-checkouts.json");
	let (before, after) = rollback_pair(tmp.path());
	let original = serde_json::to_vec(&before).unwrap();
	fs::write(&file, &original).unwrap();
	let other = tmp.path().join("unrelated");
	fs::write(&other, b"untouched").unwrap();
	fs::hard_link(&other, &snapshot).unwrap();
	assert!(after.save_at(&before, &file).is_err());
	assert_eq!(fs::read(&other).unwrap(), b"untouched");
	fs::remove_file(&snapshot).unwrap();
	let rolling = file.with_extension("bak");
	fs::create_dir(&rolling).unwrap();
	assert!(after.save_at(&before, &file).is_err());
	assert_eq!(fs::read(&file).unwrap(), original);
	assert_eq!(fs::read(&snapshot).unwrap(), original);
	fs::remove_dir(&rolling).unwrap();
	after.save_at(&before, &file).unwrap();
	assert_eq!(Book::read_at(&file).unwrap(), after);
	assert_eq!(fs::read(&snapshot).unwrap(), original);
}
