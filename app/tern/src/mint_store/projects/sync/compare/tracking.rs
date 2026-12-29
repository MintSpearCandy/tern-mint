//! Only repository-local configuration and locally stored tracking refs.
//! No remote discovery, URL expansion, fetch, or inference from branch names.
use gix::{
	ObjectId,
	bstr::{BStr, ByteSlice},
	objs::Kind,
};

use super::*;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Status {
	#[default]
	Unknown,
	Shallow,
	Detached,
	Unborn,
	Unconfigured,
	Missing,
	Counts {
		ahead:  usize,
		behind: usize,
	},
}

#[derive(Default, Debug)]
pub(crate) struct Tracking {
	pub(crate) branch:   Option<String>,
	pub(crate) upstream: Option<String>,
	pub(crate) excluded: bool,
	pub(crate) status:   Status,
}

fn valid_ref(name: &str) -> bool {
	name.starts_with("refs/")
		&& name.len() <= 256
		&& safe(name)
		&& !name.contains('\\')
		&& !name.contains("@{")
		&& !name.contains("..")
		&& name
			.split('/')
			.all(|s| !s.is_empty() && plain(s) && !s.starts_with('.') && !s.ends_with(".lock"))
}

// Git's upstream query uses the first matching positive destination.
// Negative fetch specs may prevent its refresh; make that visible.
fn map(merge: &str, specs: &[gix::bstr::BString]) -> Option<(String, bool)> {
	let mut name = None;
	let mut excluded = false;
	if specs.len() > 128 {
		return None;
	}
	for raw in specs {
		let spec = gix::refspec::parse(raw.as_bstr(), gix::refspec::parse::Operation::Fetch).ok()?;
		let Some(src) = spec.source() else { continue };
		let src = src.to_str().ok()?;
		let subset = if let Some((prefix, suffix)) = src.split_once('*') {
			let Some(value) = merge
				.strip_prefix(prefix)
				.and_then(|s| s.strip_suffix(suffix))
			else {
				continue;
			};
			value
		} else if src == merge {
			""
		} else {
			continue;
		};
		if raw.starts_with(b"^") {
			excluded = true;
		} else if name.is_none()
			&& let Some(dst) = spec.destination()
		{
			name = Some(dst.to_str().ok()?.replace('*', subset));
		}
	}
	Some((name?, excluded))
}

#[derive(Default)]
pub(super) struct Budget {
	commits: usize,
	bytes:   usize,
}

impl Budget {
	pub(super) fn parents(&mut self, repo: &gix::Repository, id: ObjectId) -> Option<Vec<ObjectId>> {
		if self.commits >= 16384 || self.bytes >= 64 * LIMIT {
			return None;
		}
		let header = repo.find_header(id).ok()?;
		if header.kind() != Kind::Commit || header.size() > LIMIT as u64 {
			return None;
		}
		self.bytes += header.size() as usize;
		self.commits += 1;
		if self.bytes > 64 * LIMIT {
			return None;
		}
		let obj = repo.find_object(id).ok()?;
		if obj.kind != Kind::Commit
			|| obj.data.len() as u64 != header.size()
			|| gix::objs::compute_hash(id.kind(), Kind::Commit, &obj.data).ok()? != id
		{
			return None;
		}
		let commit = obj.try_into_commit().ok()?;
		let decoded = commit.decode().ok()?;
		if decoded.parents.len() > 64 {
			return None;
		}
		decoded
			.parents
			.iter()
			.map(|p| ObjectId::from_hex(p).ok())
			.collect()
	}

	pub(super) fn read(&mut self, repo: &gix::Repository, expected: Option<&str>) -> Tracking {
		let mut info = Tracking::default();
		info.status = self.resolve(repo, expected, &mut info).unwrap_or_default();
		info
	}

	fn resolve(
		&mut self,
		repo: &gix::Repository,
		expected: Option<&str>,
		info: &mut Tracking,
	) -> Option<Status> {
		let head = repo.head().ok()?;
		if head.id().map(|id| id.detach().to_string()).as_deref() != expected {
			return None;
		}
		if head.is_detached() {
			return Some(Status::Detached);
		}
		let full = head.referent_name()?.as_bstr().to_str().ok()?;
		if !valid_ref(full) {
			return None;
		}
		let branch = full.strip_prefix("refs/heads/")?;
		info.branch = Some(branch.into());
		if head.is_unborn() {
			return Some(Status::Unborn);
		}
		let local = head.id()?.detach();
		let config = repo.config_snapshot();
		let cfg = config.plumbing();
		let sub = Some(BStr::new(branch.as_bytes()));
		let merges = cfg.strings_by("branch", sub, "merge").unwrap_or_default();
		let remotes = cfg.strings_by("branch", sub, "remote").unwrap_or_default();
		if merges.is_empty() && remotes.is_empty() {
			return Some(Status::Unconfigured);
		}
		let ([merge], [remote]) = (merges.as_slice(), remotes.as_slice()) else {
			return None;
		};
		let merge = merge.to_str().ok()?;
		if remote.is_empty() || !valid_ref(merge) || !merge.starts_with("refs/heads/") {
			return None;
		}
		let (name, excluded) = if remote.as_slice() == b"." {
			(merge.to_owned(), false)
		} else {
			let specs = cfg.strings_by("remote", Some(remote.as_bstr()), "fetch")?;
			map(merge, &specs)?
		};
		if !valid_ref(&name)
			|| !(name.starts_with("refs/remotes/") || name.starts_with("refs/heads/"))
		{
			return None;
		}
		info.excluded = excluded;
		info.upstream = Some(
			name
				.strip_prefix("refs/remotes/")
				.unwrap_or(&name)
				.to_owned(),
		);
		let Some(reference) = repo.try_find_reference(name.as_str()).ok()? else {
			return Some(Status::Missing);
		};
		if reference.name().as_bstr().to_str().ok()? != name {
			return None;
		}
		let upstream = reference.try_id()?.detach();
		let mut remaining = 8192usize;
		let (ahead, behind) = graph::distance(local, upstream, |id| {
			remaining = remaining.checked_sub(1)?;
			self.parents(repo, id)
		})?;
		Some(Status::Counts { ahead, behind })
	}
}

#[cfg(test)]
mod tests {
	use super::map;
	#[test]
	fn mint_sync_fetch_order_and_exclusions() {
		let map_to = |values: &[&str]| {
			map("refs/heads/release", &values.iter().map(|v| (*v).into()).collect::<Vec<_>>())
		};
		let a = "+refs/heads/*:refs/remotes/prod/*";
		let b = "refs/heads/release:refs/remotes/review/stable";
		let no = "^refs/heads/re*";
		assert_eq!(map_to(&[no, a, b]), Some(("refs/remotes/prod/release".into(), true)));
		assert_eq!(map_to(&[b, a]), Some(("refs/remotes/review/stable".into(), false)));
		assert_eq!(map_to(&[no]), None);
		assert_eq!(map_to(&["refs/heads/main:refs/remotes/origin/main"]), None);
	}
}
