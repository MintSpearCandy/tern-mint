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
		projects: vec![project.clone()],
		bindings: vec![Binding {
			session: session.id,
			key:     session.key.clone(),
			project: project.id.clone(),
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
