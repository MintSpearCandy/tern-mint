//! Freeze exactly the reviewed snapshot before connecting. Never walk the
//! source checkout or include unlisted files from the package.
use std::{collections::BTreeSet, path::Path};

use serde::Deserialize;

use super::{Batch, Error, Result, require};
use crate::{inventory_digest as digest, tree};

const BAD: &str = "Invalid remote build plan";
const PACKAGE: &str = "Invalid or incomplete local change package";
const LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
	format:          String,
	#[serde(default, deserialize_with = "present")]
	upload_bytes:    Option<u64>,
	#[serde(default, deserialize_with = "present")]
	compare_disk:    Option<bool>,
	manifest_sha256: String,
	base:            String,
	run_id:          String,
	argv:            Vec<String>,
	artifacts:       Vec<String>,
}

impl Plan {
	fn verified(&self) -> Result<bool> {
		match (self.format.as_str(), self.upload_bytes) {
			("mint-remote-build-v1", None) => Ok(false),
			("mint-remote-build-verified-v1", Some(n)) if n <= 64 * LIMIT => Ok(true),
			_ => Err(Error::Message(BAD)),
		}
	}
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
	format:        String,
	project:       String,
	checkout:      String,
	repositories:  Vec<Repository>,
	files:         Vec<Change>,
	payload_bytes: u64,
}

// Omission is allowed, explicit null is not. An older manifest cannot
// smuggle fields that the worker would reject only after authentication.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
	d: D,
) -> std::result::Result<Option<T>, D::Error> {
	T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Repository {
	path:         String,
	head:         String,
	#[serde(deserialize_with = "Option::deserialize")]
	index_sha256: Option<String>,
	#[serde(default, deserialize_with = "present")]
	base:         Option<String>,
	#[serde(default, deserialize_with = "present")]
	commits:      Option<u8>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Origin {
	Commit,
	Overlay,
	Disk,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
	#[serde(default, deserialize_with = "present")]
	origin:    Option<Origin>,
	repo:      usize,
	path:      String,
	staged:    bool,
	modified:  bool,
	untracked: bool,
	deleted:   bool,
	bytes:     u64,
	#[serde(deserialize_with = "Option::deserialize")]
	sha256:    Option<String>,
}

pub(super) fn hex(s: &str, n: usize) -> bool {
	s.len() == n
		&& s
			.bytes()
			.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn text(s: &str) -> bool {
	!s.chars().any(|c|c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
}

fn base(s: &str) -> bool {
	s.starts_with('/')
		&& s.len() <= 1024
		&& text(s)
		&& !s.contains(['\\', ':'])
		&& s[1..].split('/').all(|p| {
			!matches!(p, "" | "." | "..") && !p.eq_ignore_ascii_case(".git") && p.len() <= 255
		})
}

pub(super) fn relative(s: &str) -> bool {
	s.len() <= 512
		&& s.split('/').count() <= 16
		&& s.split('/').all(|p| {
			let lower = p.to_ascii_lowercase();
			let stem = lower.split('.').next().unwrap();
			!p.is_empty()
				&& p.len() <= 128
				&& !p.starts_with(['.', ' '])
				&& !p.ends_with(['.', ' '])
				&& p.chars().all(|c| {
					c.is_ascii_alphanumeric()
						|| " ._+-".contains(c)
						|| matches!(c, '\u{4e00}'..='\u{9fff}')
				})
				&& !matches!(stem, "aux" | "nul" | "con" | "prn")
				&& !["com", "lpt"].iter().any(|prefix| {
					stem
						.strip_prefix(prefix)
						.is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
				})
		})
}

fn selected(s: &str) -> bool {
	relative(s)
		&& s.split('/').all(|p| {
			let s = p.to_ascii_lowercase();
			!s.starts_with("id_")
				&& s != "mint-snapshots"
				&& ![
					"credential",
					"password",
					"secret",
					"token",
					"identity",
					"passwd",
					"private_key",
					"private-key",
					"authorized_keys",
					"known_hosts",
					"kubeconfig",
					"私钥",
					"私鑰",
					"口令",
					"密码",
					"密碼",
					"凭据",
					"憑證",
					"密钥",
					"金鑰",
					"令牌",
					"证书",
				]
				.iter()
				.any(|k| s.contains(k))
				&& !s.split('.').any(|part| {
					matches!(
						part,
						"pem"
							| "pfx"
							| "p12"
							| "key"
							| "ppk"
							| "jks"
							| "keystore"
							| "kdbx"
							| "ovpn"
							| "env"
							| "cer"
							| "crt"
							| "der"
							| "rdp"
							| "sqlite"
							| "db"
							| "lnk"
							| "url"
							| "ssh"
					)
				})
		})
}

fn owner(repos: &[Repository], path: &str) -> Option<usize> {
	repos
		.iter()
		.enumerate()
		.filter(|(_, r)| {
			r.path == "."
				|| path
					.strip_prefix(&r.path)
					.is_some_and(|rest| rest.starts_with('/'))
		})
		.max_by_key(|(_, r)| if r.path == "." { 0 } else { r.path.len() })
		.map(|(n, _)| n)
}

fn read(root: &Path, relative: &str, limit: u64) -> Result<Vec<u8>> {
	let mut file = root.to_owned();
	let mut parts = relative.split('/').peekable();
	while let Some(part) = parts.next() {
		file.push(part);
		tree::plain(&file, parts.peek().is_some())?;
	}
	tree::bounded(tree::open_file(&file, root)?, limit)
}

pub(in crate::checkout) fn load(
	path: &str,
	hash: &str,
	destination: Option<(&str, &str)>,
) -> Result<Batch> {
	let path = Path::new(path);
	require(hex(hash, 64) && path.file_name().is_some_and(|s| s == "build.json"), BAD)?;
	let root = tree::local_root(path.parent().ok_or(Error::Message(BAD))?)?;
	let bytes = read(&root, "build.json", 65536)?;
	require(digest(&bytes) == hash, "Build plan changed. Review the snapshot again")?;
	let plan: Plan = serde_json::from_slice(&bytes).map_err(|_| Error::Message(BAD))?;
	require(plan.compare_disk != Some(false), BAD)?;
	let verified = plan.verified()?;
	let mut unique = BTreeSet::new();
	require(
		base(&plan.base)
			&& hex(&plan.run_id, 32)
			&& (1..=64).contains(&plan.argv.len())
			&& !plan.argv[0].trim().is_empty()
			&& plan.argv.iter().all(|a| a.len() <= 4096 && text(a))
			&& plan.artifacts.len() <= 16
			&& plan
				.artifacts
				.iter()
				.all(|s| relative(s) && unique.insert(s.to_ascii_lowercase())),
		BAD,
	)?;
	read(&root, ".mint-change-package", 0)?;
	let manifest = read(&root, "manifest.json", LIMIT)?;
	require(
		digest(&manifest) == plan.manifest_sha256,
		"Manifest changed. Review the snapshot again",
	)?;
	let m: Manifest = serde_json::from_slice(&manifest).map_err(|_| Error::Message(PACKAGE))?;
	let extended = m.format == "mint-local-changes-v2";
	require(
		(extended || (!verified && m.format == "mint-local-changes-v1"))
			&& [&m.project, &m.checkout]
				.into_iter()
				.all(|s| !s.is_empty() && s.len() <= 4096 && text(s))
			&& (1..=32).contains(&m.repositories.len())
			&& (1..=128).contains(&m.files.len())
			&& m.payload_bytes <= 64 * LIMIT,
		PACKAGE,
	)?;
	unique.clear();
	let mut pending = BTreeSet::new();
	for (i, repo) in m.repositories.iter().enumerate() {
		if let (Some(base), Some(1..=32)) = (&repo.base, repo.commits) {
			require(extended && hex(base, repo.head.len()) && base != &repo.head, PACKAGE)?;
			pending.insert(i);
		} else {
			require(repo.base.is_none() && repo.commits.is_none(), PACKAGE)?;
		}
		require(!extended || repo.index_sha256.is_none(), PACKAGE)?;
		require(
			(repo.path == "." || selected(&repo.path))
				&& unique.insert(repo.path.to_ascii_lowercase())
				&& (hex(&repo.head, 40) || hex(&repo.head, 64))
				&& repo.index_sha256.as_ref().is_none_or(|s| hex(s, 64)),
			PACKAGE,
		)?;
	}
	require(extended != pending.is_empty(), PACKAGE)?;
	unique.clear();
	let mut files = Vec::new();
	let mut remaining = m.payload_bytes;
	for f in &m.files {
		require(f.origin.is_some() == extended, PACKAGE)?;
		if matches!(f.origin, Some(Origin::Commit | Origin::Overlay)) {
			require(m.repositories.get(f.repo).is_some_and(|r| r.base.is_some()), PACKAGE)?;
			pending.remove(&f.repo);
		}
		require(
			selected(&f.path)
				&& unique.insert(f.path.to_ascii_lowercase())
				&& owner(&m.repositories, &f.path) == Some(f.repo)
				&& ((f.staged || f.modified || f.untracked) != (f.origin == Some(Origin::Commit)))
				&& !(f.modified && f.untracked),
			PACKAGE,
		)?;
		if f.deleted {
			require(!f.untracked && f.bytes == 0 && f.sha256.is_none(), PACKAGE)?;
			continue;
		}
		require(f.bytes <= remaining.min(8 * LIMIT), PACKAGE)?;
		let data = read(&root, &format!("files/{}", f.path), f.bytes)?;
		require(
			data.len() as u64 == f.bytes && f.sha256.as_ref() == Some(&digest(&data)),
			"Snapshot file changed. Review the package again",
		)?;
		require(
			!data
				.windows(b"PRIVATE KEY-----".len())
				.any(|s| s == b"PRIVATE KEY-----")
				&& !data.starts_with(b"PuTTY-User-Key-File-"),
			"Refusing private key material",
		)?;
		remaining -= f.bytes;
		// Always recheck the complete local snapshot. A verified build
		// materializes commit bytes directly from the host object store.
		if !verified || f.origin != Some(Origin::Commit) {
			files.push(data);
		}
	}
	require(remaining == 0 && pending.is_empty(), PACKAGE)?;
	if let Some(upload) = plan.upload_bytes {
		require(files.iter().map(|f| f.len() as u64).sum::<u64>() == upload, PACKAGE)?;
	}
	let mut metadata = hash.as_bytes().to_vec();
	metadata.extend((bytes.len() as u32).to_be_bytes());
	metadata.extend((manifest.len() as u32).to_be_bytes());
	metadata.extend(bytes);
	metadata.extend(manifest);
	let receive = destination
		.map(|(dir, id)| {
			super::receive::Download::new(
				dir,
				id,
				&plan.run_id,
				hash,
				plan.manifest_sha256,
				plan.artifacts,
			)
		})
		.transpose()?;
	Ok(Batch { metadata, files, run_id: plan.run_id, receive, verified })
}

#[test]
fn checkout_verified_upload_is_bound_to_ordered_disk_edits() {
	use std::fs;

	use serde_json::json;
	let dir = tempfile::tempdir().unwrap();
	let root = dir.path();
	fs::create_dir(root.join("files")).unwrap();
	fs::write(root.join(".mint-change-package"), []).unwrap();
	let mut files = vec![];
	for (name, origin, data) in [("a", "overlay", "abc"), ("b", "commit", "xy"), ("c", "disk", "d")]
	{
		fs::write(root.join("files").join(name), data).unwrap();
		files.push(json!({
			"origin":origin, "path":name, "repo":0, "modified":origin != "commit",
			"staged":false, "untracked":false, "deleted":false, "bytes":data.len(),
			"sha256": digest(data.as_bytes())
		}));
	}
	let manifest = serde_json::to_vec(&json!({
		"format":"mint-local-changes-v2", "project":"fixture", "checkout":"one", "payload_bytes":6,
		"repositories":[{"path":".", "head":"a".repeat(40), "base":"b".repeat(40),
			"commits":1, "index_sha256":null}], "files":files
	}))
	.unwrap();
	fs::write(root.join("manifest.json"), &manifest).unwrap();
	let plan = json!({
		"format":"mint-remote-build-verified-v1", "run_id":"a".repeat(32), "base":"/srv/fixture",
		"argv":["make"], "artifacts":[], "manifest_sha256":digest(&manifest), "upload_bytes":4
	});
	let read = |cfg: &serde_json::Value| {
		let path = root.join("build.json");
		let raw = serde_json::to_vec(cfg).unwrap();
		fs::write(&path, &raw).unwrap();
		load(path.to_str().unwrap(), &digest(&raw), None)
	};
	let strict = read(&plan).unwrap();
	assert!(strict.verified);
	assert_eq!(strict.files, [b"abc".to_vec(), b"d".to_vec()]);
	for bad in [json!(null), json!(6), json!(false)] {
		let mut cfg = plan.clone();
		cfg["upload_bytes"] = bad;
		assert!(read(&cfg).is_err());
	}
	let mut cfg = plan.clone();
	cfg["format"] = "mint-remote-build-v1".into();
	assert!(read(&cfg).is_err());
	cfg.as_object_mut().unwrap().remove("upload_bytes");
	let plain = read(&cfg).unwrap();
	assert!(!plain.verified);
	assert_eq!(plain.files, [b"abc".to_vec(), b"xy".to_vec(), b"d".to_vec()]);
	for mut checked in [plan.clone(), cfg] {
		for bad in [json!(null), json!(false), json!(1), json!("true")] {
			checked["compare_disk"] = bad;
			assert!(read(&checked).is_err());
		}
		checked["compare_disk"] = true.into();
		let batch = read(&checked).unwrap();
		let raw = serde_json::to_vec(&checked).unwrap();
		assert_eq!(&batch.metadata[72..72 + raw.len()], raw);
		assert_eq!(&batch.metadata[..64], digest(&raw).as_bytes());
	}
	fs::write(root.join("files/b"), "zz").unwrap();
	assert!(read(&plan).is_err());
}

#[test]
fn checkout_paths_and_longest_repository_owner() {
	for path in [
		"",
		"a//b",
		"../x",
		"a/.git/HEAD",
		"x\\ads",
		"x:doc",
		"aux",
		"a/secret.json",
		"a/id_file",
		"dir/.env",
	] {
		assert!(!selected(path));
	}
	assert!(selected("Components/core/源文件.c"));
	assert!(base("/srv/build trees/demo"));
	for path in ["/", "/tmp//a", "/tmp/.git", "/tmp/..", "x", "/x/y\n"] {
		assert!(!base(path));
	}
	let repos = [".", "Components/core", "Libs/core"].map(|s| Repository {
		path:         s.into(),
		head:         String::new(),
		index_sha256: None,
		base:         None,
		commits:      None,
	});
	assert_eq!(owner(&repos, "Components/core/x"), Some(1));
	assert_eq!(owner(&repos, "Libs/core/x"), Some(2));
	assert_eq!(owner(&repos, "Components/core2/x"), Some(0));
}
