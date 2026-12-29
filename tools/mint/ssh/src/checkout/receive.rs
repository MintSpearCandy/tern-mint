//! No local output until the SSH exit status and complete, ordered receipt
//! agree. The only names used for writing come from the locally hashed plan.
use std::{collections::BTreeMap, path::PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{Error, Result, plan, require};

#[cfg(windows)]
mod disk;

const BAD: &str = "Build return rejected. Check remote result.json and the reviewed hashes";
const LOCAL: &str = "Choose an unchanged local folder without links or existing run output";
const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Product {
	path:   String,
	bytes:  usize,
	sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
	run_id:          String,
	directory:       String,
	plan_sha256:     String,
	manifest_sha256: String,
	input_sha256:    String,
	exit_code:       u8,
	artifacts:       Vec<Product>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
	directory:    String,
	input_sha256: String,
}

pub(super) struct Download {
	bound:    Option<Identity>,
	root:     PathBuf,
	identity: String,
	run:      String,
	plan:     String,
	manifest: String,
	names:    Vec<String>,
	header:   Option<(Receipt, Vec<u8>)>,
	size:     usize,
	data:     Vec<u8>,
}

// Windows also treats e.g. "CON .bin" as a device. Reject ambiguous
// ancestors even when the leaves differ or one name is a file prefix.
fn validate(names: &[String]) -> Result<()> {
	require(!names.is_empty(), BAD)?;
	let mut nodes = BTreeMap::new();
	for path in names {
		require(plan::relative(path), BAD)?;
		let mut name = String::new();
		for part in path.split('/') {
			require(!part.split('.').next().unwrap().ends_with(' '), BAD)?;
			if !name.is_empty() {
				name.push('/');
			}
			name.push_str(part);
			let folder = name != *path;
			if let Some(prev) = nodes.insert(name.to_ascii_lowercase(), (name.clone(), folder)) {
				require(folder && prev == (name.clone(), true), BAD)?;
			}
		}
	}
	Ok(())
}

impl Download {
	pub(super) fn new(
		dir: &str,
		id: &str,
		run: &str,
		plan_hash: &str,
		manifest: String,
		names: Vec<String>,
	) -> Result<Self> {
		validate(&names)?;
		require(plan::text(dir) && plan::hex(id, 40), LOCAL)?;
		let d = Self {
			root: PathBuf::from(dir),
			identity: id.into(),
			run: run.into(),
			plan: plan_hash.into(),
			manifest,
			names,
			bound: None,
			header: None,
			size: 0,
			data: Vec::new(),
		};
		#[cfg(windows)]
		{
			disk::check(&d)?;
			Ok(d)
		}
		#[cfg(not(windows))]
		{
			let _ = d;
			Err(Error::Message(LOCAL))
		}
	}

	pub(super) fn destination(&self) -> PathBuf {
		self.root.join(format!("mint-build-{}", self.run))
	}

	pub(super) fn started(&self) -> bool {
		self.header.is_some()
	}

	pub(super) fn bind(&mut self, raw: &[u8]) -> Result<()> {
		require(self.bound.is_none(), BAD)?;
		self.bound = Some(serde_json::from_slice(raw).map_err(|_| Error::Message(BAD))?);
		Ok(())
	}

	pub(super) fn header(&mut self, raw: &[u8]) -> Result<()> {
		require(!self.started(), BAD)?;
		let r: Receipt = serde_json::from_slice(raw).map_err(|_| Error::Message(BAD))?;
		let remote = &r.directory;
		let bound = self.bound.as_ref().ok_or(Error::Message(BAD))?;
		require(
			r.exit_code == 0
				&& r.directory == bound.directory
				&& r.input_sha256 == bound.input_sha256
				&& r.run_id == self.run
				&& r.plan_sha256 == self.plan
				&& r.manifest_sha256 == self.manifest
				&& plan::hex(&r.input_sha256, 64)
				&& plan::text(remote)
				&& remote.starts_with('/')
				&& !remote.contains('\\')
				&& remote[1..]
					.split('/')
					.all(|p| !matches!(p, "" | "." | ".."))
				&& remote.ends_with(&format!("/mint-build-{}", self.run))
				&& r.artifacts.len() == self.names.len(),
			BAD,
		)?;
		let mut size = 0;
		for (file, name) in r.artifacts.iter().zip(&self.names) {
			require(
				file.path == *name && plan::hex(&file.sha256, 64) && file.bytes <= LIMIT - size,
				BAD,
			)?;
			size += file.bytes;
		}
		self.header = Some((r, raw.to_vec()));
		self.size = size;
		self.data = Vec::with_capacity(size);
		Ok(())
	}

	pub(super) fn push(&mut self, data: &[u8]) -> Result<()> {
		require(
			self.started() && !data.is_empty() && data.len() <= self.size - self.data.len(),
			BAD,
		)?;
		self.data.extend_from_slice(data);
		Ok(())
	}

	async fn verified(&self) -> Result<&[u8]> {
		let (receipt, raw) = self.header.as_ref().ok_or(Error::Message(BAD))?;
		require(self.size == self.data.len(), BAD)?;
		let mut tail = self.data.as_slice();
		for item in &receipt.artifacts {
			let (data, rest) = tail.split_at(item.bytes);
			let mut hash = Sha256::new();
			for chunk in data.chunks(256 * 1024) {
				hash.update(chunk);
				tokio::task::yield_now().await;
			}
			require(crate::sha256_hex(hash.finalize()) == item.sha256, BAD)?;
			tail = rest;
		}
		Ok(raw)
	}

	pub(super) async fn publish(self) -> Result<()> {
		#[cfg(windows)]
		{
			// Only this cancellable task can publish. Any outstanding filesystem
			// operation on cancellation is confined to the partial directory.
			let ready = disk::stage(&self).await?;
			tokio::task::yield_now().await;
			ready.publish()
		}
		#[cfg(not(windows))]
		Err(Error::Message(LOCAL))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn checkout_output_names() {
		let ok = |paths: &[&str]| {
			validate(&paths.iter().map(|p| p.to_string()).collect::<Vec<_>>()).is_ok()
		};
		assert!(ok(&["目录/应用.bin", "目录/a.elf"]));
		for bad in ["../bad", "c:/out", "ab:stream", "COM1 .bin", "con.txt", ".git/config", "x/y."] {
			assert!(!ok(&[bad]));
		}
		for other in ["D/b", "d/A", "d", "d/a/c"] {
			assert!(!ok(&["d/a", other]));
		}
	}
}
