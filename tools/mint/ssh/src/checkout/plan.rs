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
	manifest_sha256: String,
	base:            String,
	run_id:          String,
	argv:            Vec<String>,
	artifacts:       Vec<String>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Repository {
	path:         String,
	head:         String,
	#[serde(deserialize_with = "Option::deserialize")]
	index_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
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

fn hex(s: &str, n: usize) -> bool {
	s.len() == n
		&& s
			.bytes()
			.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn text(s: &str) -> bool {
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

fn relative(s: &str) -> bool {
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

pub(in crate::checkout) fn load(path: &str, hash: &str) -> Result<Batch> {
	let path = Path::new(path);
	require(hex(hash, 64) && path.file_name().is_some_and(|s| s == "build.json"), BAD)?;
	let root = tree::local_root(path.parent().ok_or(Error::Message(BAD))?)?;
	let bytes = read(&root, "build.json", 65536)?;
	require(digest(&bytes) == hash, "Build plan changed. Review the snapshot again")?;
	let plan: Plan = serde_json::from_slice(&bytes).map_err(|_| Error::Message(BAD))?;
	let mut unique = BTreeSet::new();
	require(
		plan.format == "mint-remote-build-v1"
			&& base(&plan.base)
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
	require(
		m.format == "mint-local-changes-v1"
			&& [&m.project, &m.checkout]
				.into_iter()
				.all(|s| !s.is_empty() && s.len() <= 4096 && text(s))
			&& (1..=32).contains(&m.repositories.len())
			&& (1..=128).contains(&m.files.len())
			&& m.payload_bytes <= 64 * LIMIT,
		PACKAGE,
	)?;
	unique.clear();
	for repo in &m.repositories {
		require(
			(repo.path == "." || selected(&repo.path))
				&& unique.insert(repo.path.to_ascii_lowercase())
				&& (hex(&repo.head, 40) || hex(&repo.head, 64))
				&& repo.index_sha256.as_ref().is_none_or(|s| hex(s, 64)),
			PACKAGE,
		)?;
	}
	unique.clear();
	let mut files = Vec::new();
	let mut remaining = m.payload_bytes;
	for f in &m.files {
		require(
			selected(&f.path)
				&& unique.insert(f.path.to_ascii_lowercase())
				&& owner(&m.repositories, &f.path) == Some(f.repo)
				&& (f.staged || f.modified || f.untracked)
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
		files.push(data);
	}
	require(remaining == 0, PACKAGE)?;
	let mut metadata = hash.as_bytes().to_vec();
	metadata.extend((bytes.len() as u32).to_be_bytes());
	metadata.extend((manifest.len() as u32).to_be_bytes());
	metadata.extend(bytes);
	metadata.extend(manifest);
	Ok(Batch { metadata, files, run_id: plan.run_id })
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
	});
	assert_eq!(owner(&repos, "Components/core/x"), Some(1));
	assert_eq!(owner(&repos, "Libs/core/x"), Some(2));
	assert_eq!(owner(&repos, "Components/core2/x"), Some(0));
}
