use super::*;

#[test]
fn mint_report_receiver_checks_shipped_definition_and_script() {
	let root = tempfile::tempdir().unwrap();
	let file = root.path().join("report.json");
	let script = root.path().join("mint_report.py");
	fs::write(&file, include_bytes!("../../../../../tools/mint/blocks/report.json")).unwrap();
	fs::write(&script, include_bytes!("../../../../../tools/mint/blocks/mint_report.py")).unwrap();
	let report = Builtin::Report.inspect(&file).unwrap();
	assert_eq!(inspect(&file).unwrap(), report);
	assert_eq!(report.actions.len(), 1);
	assert_eq!(report.actions[0].1, "Python   mint_report.py");
	fs::write(&script, "print(42)").unwrap();
	assert!(Builtin::Report.inspect(&file).is_err());
	assert_ne!(inspect(&file).unwrap().stamp, report.stamp);
	fs::write(&file, r#"{"version":1,"title":"Similar","fields":[],"actions":[{"label":"Run","command":"echo","args":[]}]}"#).unwrap();
	assert!(inspect(&file).is_ok());
	assert!(Builtin::Report.inspect(&file).is_err());
}

#[test]
fn bundled_samples_match_one_action_and_reject_substitutions() {
	for (choice, name, luau) in [
		(Builtin::FirmwareLuau, "detail.luau", true),
		(Builtin::FirmwarePython, "detail.py", false),
		(Builtin::Range, "sandbox.luau", true),
		(Builtin::Trend, "interactive.py", false),
	] {
		let root = tempfile::tempdir().unwrap();
		let file = root.path().join(choice.name());
		let script = root.path().join(name);
		let (_, definition, body) = choice.files();
		fs::write(&file, definition).unwrap();
		assert!(choice.inspect(&file).is_err());
		fs::write(&script, body).unwrap();
		let approved = choice.inspect(&file).unwrap();
		assert_eq!(approved, inspect(&file).unwrap());
		assert_eq!(approved.single_luau, luau);
		assert_eq!(approved.actions.len(), 1);
		assert!(approved.actions[0].1.contains(name));
		assert!(Builtin::Report.inspect(&file).is_err());
		fs::write(&script, "return 42").unwrap();
		assert!(choice.inspect(&file).is_err());
		assert_ne!(approved.stamp, inspect(&file).unwrap().stamp);
		fs::write(&script, body).unwrap();
		fs::write(&file, [definition, b" "].concat()).unwrap();
		assert!(inspect(&file).is_ok());
		assert!(choice.inspect(&file).is_err());
	}
}

#[test]
fn mint_tool_agent_reference_is_opaque_scoped_and_versioned() {
	let root = tempfile::tempdir().unwrap();
	let file = root.path().join("fixture.json");
	let script = root.path().join("check.luau");
	fs::write(&script, "return 'body'").unwrap();
	fs::write(&file,r#"{"version":1,"title":"Private","actions":[{"label":"Check","luau":"check.luau","args":["private-value"]}],"fields":[]}"#).unwrap();
	let review = inspect(&file).unwrap();
	let entry = Entry::new(file.clone(), &review, None);
	let mut lib = Library {
		current: None,
		project: String::new(),
		catalog: Catalog { entries: vec![entry.clone()] },
	};
	let raw = lib.reference(&entry, &review).unwrap();
	assert_eq!(lib.suggested(&raw), Some(&entry));
	let mut msg: Value = serde_json::from_str(&raw).unwrap();
	assert_eq!(msg.as_object().unwrap().len(), 2);
	assert_eq!(msg["v"], 1);
	let token = msg["tool"].as_str().unwrap().to_owned();
	assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
	for field in ["args", "path", "command", "action", "allow_run", "target", "scope"] {
		msg[field] = serde_json::json!("unexpected");
		assert!(lib.suggested(&msg.to_string()).is_none());
		msg.as_object_mut().unwrap().remove(field);
	}
	assert!(
		lib.suggested(&format!(r#"{{"tool":"{token}","v":1,"v":1}}"#))
			.is_none()
	);
	msg["v"] = 2.into();
	assert!(lib.suggested(&msg.to_string()).is_none());
	let scope = Scope { id: "project".into(), root: root.path().to_owned() };
	lib.current = Some(scope.clone());
	assert!(lib.suggested(&raw).is_none());
	assert!(lib.reference(&entry, &review).is_none());
	let project = Entry::new(file.clone(), &review, Some(scope));
	lib.catalog.entries.push(project.clone());
	let other = lib.reference(&project, &review).unwrap();
	assert_ne!(raw, other);
	assert_eq!(lib.suggested(&other), Some(&project));
	lib.current = None;
	assert!(lib.suggested(&other).is_none());
	fs::write(script, "return 'changed'").unwrap();
	let changed = inspect(&file).unwrap();
	assert!(lib.reference(&entry, &changed).is_none());
	lib.catalog.entries[0].stamp = changed.stamp;
	assert!(lib.suggested(&raw).is_none());
}

#[test]
fn mint_tool_agent_grants_cannot_cover_commands_python_or_sibling_actions() {
	let root = tempfile::tempdir().unwrap();
	let file = definition(root.path(), "fixture.json");
	fs::write(root.path().join("check.luau"), "return 'body'").unwrap();
	let mut doc: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
	let sandbox = serde_json::json!({"label":"A","luau":"check.luau","args":[]});
	let python = doc["actions"][0].clone();
	let command = serde_json::json!({"label":"B","command":"echo","args":[]});
	for actions in [vec![python], vec![command.clone()], vec![sandbox.clone(), command], vec![
		sandbox.clone(),
		sandbox,
	]] {
		doc["actions"] = actions.into();
		fs::write(&file, doc.to_string()).unwrap();
		let review = inspect(&file).unwrap();
		let entry = Entry::new(file.clone(), &review, None);
		let lib = Library {
			current: None,
			project: String::new(),
			catalog: Catalog { entries: vec![entry.clone()] },
		};
		assert!(lib.reference(&entry, &review).is_none());
	}
}

#[test]
fn mint_tool_luau_review_tracks_exact_source() {
	let tmp = tempfile::tempdir().unwrap();
	let file = tmp.path().join("tool.json");
	let script = tmp.path().join("ui.luau");
	let raw = r#"{"version":1,"title":"Tool","actions":[{"luau":"ui.luau","label":"Check","args":[]}],"fields":[]}"#;
	fs::write(&file, raw).unwrap();
	assert!(inspect(&file).is_err());
	fs::write(&script, "while true do end").unwrap();
	let first = inspect(&file).unwrap();
	assert!(first.actions[0].1.contains("Luau"));
	fs::write(&script, "return 'ok'").unwrap();
	assert_ne!(first.stamp, inspect(&file).unwrap().stamp);
	for bad in [
		raw.replace("ui.luau", "../ui.luau"),
		raw.replace("\"luau\":", "\"command\":\"git\",\"luau\":"),
	] {
		fs::write(&file, bad).unwrap();
		assert!(inspect(&file).is_err());
	}
	fs::write(&file, raw).unwrap();
	fs::write(&script, vec![b'a'; 65537]).unwrap();
	assert!(inspect(&file).is_err());
}

fn definition(dir: &Path, tool: &str) -> PathBuf {
	let p = dir.join(tool);
	fs::write(dir.join("count.py"), b"pass\n").unwrap();
	fs::write(&p,br#"{"version":1,"title":"Example","actions":[{"python":"count.py","label":"Show","args":["$form.path"]}],"fields":[{"id":"path","label":"Path","choices":["file name","test"]}]}"#).unwrap();
	p
}

#[test]
fn mint_tool_layout_survives_an_edited_copy_and_rejects_untrusted_props() {
	let dir = tempfile::tempdir().unwrap();
	let source = definition(dir.path(), "tool.json");
	let mut raw: Value = json(&fs::read(&source).unwrap()).unwrap();
	raw["layout"] = "pairs".into();
	raw["density"] = "compact".into();
	raw["fields"][0]["group"] = "Input".into();
	fs::write(&source, raw.to_string()).unwrap();
	let stamp = inspect(&source).unwrap().stamp;
	let mut draft = builder::Draft::load(Some((source.clone(), stamp))).unwrap();
	draft.def.title = "Copy".into();
	let plan = draft.preview().unwrap();
	assert_eq!(plan.review.form, Some(Form { paired: true, compact: true, groups: 1 }));
	plan.save().unwrap();
	let copy: Value = json(&fs::read(&plan.file).unwrap()).unwrap();
	raw["title"] = "Copy".into();
	assert_eq!(raw, copy);
	for bad in [Value::Null, "body{}".into(), serde_json::json!({"pairs":null})] {
		let mut invalid = raw.clone();
		invalid["layout"] = bad;
		assert!(inspect_bytes(&source, invalid.to_string().as_bytes()).is_err());
	}
	raw["fields"][0]["group"] = "x".repeat(49).into();
	assert!(inspect_bytes(&source, raw.to_string().as_bytes()).is_err());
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

#[test]
fn authoring_does_not_publish_before_confirmation_or_adopt_existing_paths() {
	use builder::Draft;
	let tmp = tempfile::tempdir().unwrap();
	let path = tmp.path().join("tool demo.json");
	let mut d = Draft::load(None).unwrap();
	d.def.title = "Run checks".into();
	d.path = path.display().to_string();
	d.def.fields.push(Field {
		id:      "name".into(),
		label:   "Name".into(),
		group:   String::new(),
		choices: vec!["two words".into(), "other".into()],
	});
	d.def.actions[0] = Spec {
		label:   "One".into(),
		command: Some("mint-nonexistent".into()),
		python:  None,
		luau:    None,
		args:    vec!["--name".into(), "$form.name".into()],
	};
	let plan = d.preview().unwrap();
	assert_eq!(plan.sample, vec![r#"["--name","two words"]"#]);
	assert!(!path.exists());
	fs::write(&path, b"concurrent").unwrap();
	assert!(plan.save().is_err());
	assert!(d.preview().is_err());
	d.replace = true;
	assert!(d.preview().is_err());
	assert_eq!(fs::read(&path).unwrap(), b"concurrent");
	fs::remove_file(&path).unwrap();
	plan.save().unwrap();
	assert_eq!(inspect(&path).unwrap(), plan.review);
	assert!(!fs::read_to_string(&path).unwrap().contains("python"));
	assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn edits_default_to_a_copy_and_only_replace_the_reviewed_source() {
	let tmp = tempfile::tempdir().unwrap();
	let path = definition(tmp.path(), "tool.json");
	let stamp = inspect(&path).unwrap().stamp;
	let mut d = builder::Draft::load(Some((path.clone(), stamp.clone()))).unwrap();
	d.def.title = "Edited".into();
	let copy = d.preview().unwrap();
	assert_ne!(copy.file, path);
	copy.save().unwrap();
	assert_eq!(inspect(&path).unwrap().stamp, stamp);
	assert_eq!(inspect(&copy.file).unwrap().title, "Edited");
	d.replace = true;
	let original = d.preview().unwrap();
	assert_eq!(original.file, path);
	original.save().unwrap();
	assert_eq!(inspect(&path).unwrap().title, "Edited");
	assert!(original.save().is_err());
	assert!(builder::Draft::load(Some((path, stamp))).is_err());
}

#[test]
fn changed_program_or_json_invalidates_both_copy_and_replace() {
	let tmp = tempfile::tempdir().unwrap();
	let path = definition(tmp.path(), "source.json");
	let mut d = builder::Draft::load(Some((path.clone(), inspect(&path).unwrap().stamp))).unwrap();
	let copy = d.preview().unwrap();
	d.replace = true;
	let replace = d.preview().unwrap();
	let raw = fs::read(&path).unwrap();
	fs::write(tmp.path().join("count.py"), b"raise RuntimeError").unwrap();
	for p in [&copy, &replace] {
		assert!(p.save().is_err())
	}
	assert_eq!(fs::read(&path).unwrap(), raw);
	fs::write(tmp.path().join("count.py"), b"pass\n").unwrap();
	fs::write(&path, b"external edit").unwrap();
	for p in [&copy, &replace] {
		assert!(p.save().is_err())
	}
	assert!(!copy.file.exists());
	assert_eq!(fs::read(&path).unwrap(), b"external edit");
	assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}

#[test]
fn reject_linked_overwrites_and_recheck_new_script_during_save() {
	let tmp = tempfile::tempdir().unwrap();
	let path = definition(tmp.path(), "tool.json");
	let mut d = builder::Draft::load(Some((path.clone(), inspect(&path).unwrap().stamp))).unwrap();
	d.replace = true;
	let script = tmp.path().join("second.py");
	fs::write(&script, b"pass").unwrap();
	d.def.actions[0].python = Some("second.py".into());
	let original = fs::read(&path).unwrap();
	let plan = d.preview().unwrap();
	fs::write(&script, b"pass # edited").unwrap();
	assert!(plan.save().is_err());
	let plan = d.preview().unwrap();
	let alias = tmp.path().join("linked.json");
	fs::hard_link(&path, &alias).unwrap();
	assert!(plan.save().is_err());
	assert_eq!(fs::read(&path).unwrap(), original);
	assert_eq!(fs::read(&alias).unwrap(), original);
}
