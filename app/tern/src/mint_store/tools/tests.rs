use super::*;

fn definition(dir: &Path, tool: &str) -> PathBuf {
	let p = dir.join(tool);
	fs::write(dir.join("count.py"), b"pass\n").unwrap();
	fs::write(&p,br#"{"version":1,"title":"Example","actions":[{"python":"count.py","label":"Show","args":["$form.path"]}],"fields":[{"id":"path","label":"Path","choices":["file name","test"]}]}"#).unwrap();
	p
}

#[test]
fn content_stamp_uses_the_reviewed_bytes_in_script_order() {
	let tmp = tempfile::tempdir().unwrap();
	let file = definition(tmp.path(), "test.json");
	let first = inspect(&file).unwrap();
	assert_eq!(first.title, "Example");
	assert!(first.actions[0].1.contains("count.py"));
	let mut input = Sha256::digest(fs::read(&file).unwrap()).to_vec();
	input.extend_from_slice(&Sha256::digest(b"pass\n"));
	assert_eq!(first.stamp, stencil_encoding::hex::encode(&Sha256::digest(&input)));
	fs::write(tmp.path().join("count.py"), b"pass # changed\n").unwrap();
	assert_ne!(first.stamp, inspect(&file).unwrap().stamp);
	fs::remove_file(tmp.path().join("count.py")).unwrap();
	assert!(inspect(&file).is_err());
}

#[test]
fn reject_escaped_scripts_ambiguous_programs_and_broken_fields() {
	let tmp = tempfile::tempdir().unwrap();
	let file = definition(tmp.path(), "test.json");
	let raw = fs::read_to_string(&file).unwrap();
	for malformed in [
		raw.replace("count.py", "../count.py"),
		raw.replace("$form.path", "$form.missing"),
		raw.replace("\"python\":", "\"command\":\"git\",\"python\":"),
		raw.replace("Example", "a\\u202eb"),
		raw.replace("\"version\":1", "\"version\":1,\"version\":1"),
		raw.replace("\"file name\"", "\"test\""),
	] {
		fs::write(&file, malformed).unwrap();
		assert!(inspect(&file).is_err());
	}
}

#[test]
fn catalog_is_compare_and_swap_and_never_modifies_files() {
	let tmp = tempfile::tempdir().unwrap();
	let file = definition(tmp.path(), "tool.json");
	let original = fs::read(&file).unwrap();
	let e = Entry::new(file.clone(), &inspect(&file).unwrap(), None);
	let empty = Catalog::default();
	let mut one = Catalog { entries: vec![e.clone()] };
	let dir = tmp.path().join("catalog");
	empty.replace_in(&dir, one.clone()).unwrap();
	assert!(empty.replace_in(&dir, empty.clone()).is_err());
	assert_eq!(Catalog::read_in(&dir).unwrap(), one);
	one.entries.push(e.clone());
	assert!(one.validate().is_err());
	one.entries[1].scope = Some(Scope { id: "alpha".into(), root: tmp.path().to_owned() });
	assert!(one.validate().is_ok());
	let old = Catalog::read_in(&dir).unwrap();
	old.replace_in(&dir, one.clone()).unwrap();
	let current = Library { catalog: one.clone(), current: None, project: String::new() };
	assert!(current.visible(&one.entries[0]));
	assert!(!current.visible(&one.entries[1]));
	one.replace_in(&dir, empty).unwrap();
	assert_eq!(fs::read(&file).unwrap(), original);
}

#[test]
fn legacy_import_uses_local_files_only_and_keeps_conflicts_separate() {
	let tmp = tempfile::tempdir().unwrap();
	let first = definition(tmp.path(), "one.json");
	let second = definition(tmp.path(), "two.json");
	let manifest = tmp.path().join("manifest.json");
	let data = serde_json::json!({"tools":[
		{"scope":"global","group":"Checks","file":"one.json"},
		{"scope":"global","group":"Checks","file":"two.json"},
		{"scope":"global","group":"Other","file":"one.json"},
		{"scope":"global","group":"Checks","file":"../other.json"},
		{"scope":"global","group":"Checks","file":"absent.json"}
	]});
	fs::write(&manifest, data.to_string()).unwrap();
	let review = Import::review(manifest.clone(), &Catalog::default()).unwrap();
	let good = review
		.rows
		.iter()
		.filter_map(|i| i.entry.clone())
		.collect::<Vec<_>>();
	assert_eq!(good.len(), 2);
	assert_eq!(good[0].file, first);
	assert_eq!(good[1].file, second);
	assert_ne!(good[0].title, good[1].title);
	let existing = Catalog { entries: good };
	assert!(
		Import::review(manifest, &existing)
			.unwrap()
			.rows
			.iter()
			.all(|i| i.entry.is_none())
	);
}

#[test]
fn session_name_without_a_matching_source_and_root_cannot_bind_a_tool() {
	let tmp = tempfile::tempdir().unwrap();
	let mut p = Project::create(tmp.path().to_path_buf());
	p.legacy_session = Some("lab".into());
	p.source = Some(tmp.path().join("lab.json"));
	let mut book = Book::default();
	book.projects.push(p.clone());
	assert_eq!(
		Scope::from(project_scope("lab", std::slice::from_ref(&p), &book).unwrap()),
		Scope::from(&p)
	);
	assert!(project_scope("lab", &[p.clone(), p.clone()], &book).is_err());
	book.projects[0].source = Some(tmp.path().join("other.json"));
	assert!(project_scope("lab", std::slice::from_ref(&p), &book).is_err());
	book.projects[0].source = p.source.clone();
	book.projects[0].root.push("other");
	assert!(project_scope("lab", &[p], &book).is_err());
}
