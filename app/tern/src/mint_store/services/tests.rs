use serde_json::json;

use super::*;

fn example(dir: &Path) -> Spec {
	let program = dir.join("test tool.exe");
	fs::write(&program, b"fixture, never execute").unwrap();
	Spec {
		name: "api".into(),
		program,
		args: vec!["with spaces".into(), "".into(), "&".into()],
		cwd: dir.to_path_buf(),
		port: Some(3000),
		log: "preview".into(),
	}
}

#[test]
fn mint_session_service_review_is_read_only_and_rejects_drift() {
	let root = tempfile::tempdir().unwrap();
	let dir = root.path();
	let mut spec = example(dir);
	spec.port = None;
	let entry = Entry { spec, source: None };
	update(dir, None, Some(entry.clone())).unwrap();
	let snap = runtime::snapshot(dir, &entry, false).unwrap();
	let review = |e: &Entry, s: &Snapshot| runtime::session_plan_at(dir, e, s);
	let first = review(&entry, &snap).unwrap();
	assert_eq!(first.args, entry.spec.args);
	assert_eq!(first.root, dir);
	assert!(!current(dir, &entry.spec.name).exists());
	let mut changed = snap.clone();
	changed.state = State::Running;
	assert!(review(&entry, &changed).is_err());
	fs::write(&entry.spec.program, b"changed").unwrap();
	assert_ne!(first, review(&entry, &snap).unwrap());
	let mut edited = entry.clone();
	edited.spec.args.push("extra".into());
	update(dir, Some(&entry), Some(edited.clone())).unwrap();
	assert!(review(&entry, &snap).is_err());
	let mut wsl = edited.clone();
	wsl.spec.program = dir.join("wsl.exe");
	fs::write(&wsl.spec.program, b"fixture").unwrap();
	update(dir, Some(&edited), Some(wsl.clone())).unwrap();
	assert!(review(&wsl, &snap).is_err());
}

#[test]
fn imports_only_the_reviewed_reference_and_never_executes() {
	let root = tempfile::tempdir().unwrap();
	let base = root.path();
	let dir = base.join("services");
	let manifest = base.join("desk.json");
	let definition = base.join("preview.json");
	let mut spec = example(base);
	spec.cwd = PathBuf::from(".");
	let source = serde_json::to_vec(&spec).unwrap();
	fs::write(&definition, &source).unwrap();
	fs::write(
		&manifest,
		br#"{"projects":["absent.json"],"services":["preview.json","missing.json"]}"#,
	)
	.unwrap();
	let review = preview_at(&dir, manifest.clone()).unwrap();
	assert_eq!(review.rows.len(), 2);
	assert!(review.rows[0].result.is_ok());
	assert!(review.rows[1].result.is_err());
	assert!(!dir.exists());
	fs::write(&definition, [source.clone(), vec![b' ']].concat()).unwrap();
	assert!(import_at(&dir, &review, 0).is_err());
	fs::write(&definition, &source).unwrap();
	fs::write(&manifest, br#"{"services":["preview.json"]}"#).unwrap();
	assert!(import_at(&dir, &review, 0).is_err());
	fs::create_dir(&dir).unwrap();
	let review = preview_at(&dir, manifest).unwrap();
	let rows = import_at(&dir, &review, 0).unwrap();
	assert_eq!(rows[0].spec.cwd, base);
	assert_eq!(rows[0].spec.args, spec.args);
	assert_eq!(rows[0].source.as_ref(), Some(&definition));
	assert_eq!(fs::read(&definition).unwrap(), source);
	assert!(import_at(&dir, &review, 0).is_err());
	assert!(!current(&dir, "api").exists());
	assert!(!dir.join("native").exists());
}

#[test]
fn case_collisions_and_unsafe_references_cannot_win_by_order() {
	let root = tempfile::tempdir().unwrap();
	let base = root.path();
	let dir = base.join("services");
	let mut spec = example(base);
	fs::write(base.join("a.json"), serde_json::to_vec(&spec).unwrap()).unwrap();
	spec.name = "API".into();
	fs::write(base.join("b.json"), serde_json::to_vec(&spec).unwrap()).unwrap();
	let path = base.join("project.json");
	fs::write(&path, br#"{"root":".","services":["a.json","b.json","../no.json"]}"#).unwrap();
	let plan = preview_at(&dir, path).unwrap();
	assert!(plan.rows.iter().all(|r| r.result.is_err()));
	assert!(!dir.exists());
}

#[test]
fn reject_stale_edits_and_suspicious_definition_fields() {
	let root = tempfile::tempdir().unwrap();
	let base = root.path();
	let spec = example(base);
	let old = Entry { spec: spec.clone(), source: None };
	update(base, None, Some(old.clone())).unwrap();
	let mut changed = old.clone();
	changed.spec.args.push("different".into());
	update(base, Some(&old), Some(changed.clone())).unwrap();
	assert!(update(base, Some(&old), None).is_err());
	assert_eq!(library(base).unwrap(), [changed]);
	for word in ["--token", "--password=demo", "hello\nworld", "https://user:pass@local"] {
		assert!(
			Spec { args: vec![word.into()], ..spec.clone() }
				.check()
				.is_err()
		);
	}
	assert!(
		Spec { name: "../api".into(), ..spec.clone() }
			.check()
			.is_err()
	);
	assert!(
		Spec { program: "run.cmd".into(), ..spec.clone() }
			.check()
			.is_err()
	);
	assert!(Spec { port: Some(0), ..spec }.check().is_err());
}

#[test]
fn bounded_log_and_exit_code_are_read_without_a_live_worker() {
	let root = tempfile::tempdir().unwrap();
	let dir = root.path();
	let entry = Entry { spec: example(dir), source: None };
	let run = "a".repeat(32);
	let path = current(dir, "api");
	let job = path.parent().unwrap().join(&run);
	fs::create_dir_all(&job).unwrap();
	let mut record = json!({"Name":"api","Run":run,"Source":definition(dir,"api"),
		"Program":entry.spec.program,"Cwd":dir,"Arguments":[],"Log":"preview","Port":null,
		"Worker":2147483644,"WorkerTime":1,"ProcessId":2147483640,"ProcessTime":2});
	fs::write(job.join("started.json"), serde_json::to_vec(&record).unwrap()).unwrap();
	fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
	fs::write(job.join("exit"), "17").unwrap();
	fs::write(job.join("service-preview.out.log"), format!("{}\x1bnewest", "a".repeat(64000)))
		.unwrap();
	fs::write(job.join("service-preview.err.log"), "partial").unwrap();
	let snap = runtime::snapshot(dir, &entry, true).unwrap();
	assert_eq!(snap.state, State::Exited(17));
	assert!(
		snap.stdout.len() <= 16384
			&& snap.stdout.ends_with("newest")
			&& !snap.stdout.contains('\x1b')
	);
	assert_eq!(snap.stderr, "partial");
	fs::write(job.join("service-preview.out.log.1"), b"old\rline\r\n\xe4").unwrap();
	fs::write(job.join("service-preview.out.log"), b"\xb8\xad\x1bno newline").unwrap();
	fs::write(job.join("service-preview.err.log.1"), vec![b'a'; 20000]).unwrap();
	fs::write(job.join("incomplete"), b"").unwrap();
	let tail = runtime::snapshot(dir, &entry, true).unwrap();
	assert_eq!(tail.stdout, "old\nline\n中no newline");
	assert_eq!(tail.stderr.len(), 8192);
	assert!(tail.stderr.ends_with("partial") && tail.incomplete);
	fs::write(job.join("started.json"), b"{}").unwrap();
	assert_eq!(runtime::snapshot(dir, &entry, false).unwrap().state, State::Stale);
	fs::write(job.join("started.json"), serde_json::to_vec(&record).unwrap()).unwrap();
	fs::remove_file(job.join("exit")).unwrap();
	assert_eq!(runtime::snapshot(dir, &entry, false).unwrap().state, State::Interrupted);
	fs::write(job.join("stop"), b"").unwrap();
	assert_eq!(runtime::snapshot(dir, &entry, false).unwrap().state, State::Stopped);
	fs::write(job.join("failure"), b"fault").unwrap();
	assert_eq!(runtime::snapshot(dir, &entry, false).unwrap().state, State::Failed);
	record["Source"] = json!(dir.join("other.json"));
	assert!(runtime::record(dir, "api", &serde_json::to_vec(&record).unwrap()).is_err());
	record["Run"] = json!("../outside");
	assert!(runtime::record(dir, "api", &serde_json::to_vec(&record).unwrap()).is_err());
}
