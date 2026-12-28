//! Local change packages. Preview and export run on a blocking worker.
//! No command, filter, upload, index update or file deletion is involved.
use std::{
	collections::BTreeMap,
	ffi::OsString,
	os::windows::{ffi::OsStringExt as _, io::AsRawHandle as _},
	sync::Arc,
};

use windows_sys::Win32::Storage::FileSystem::{
	BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, GetFileInformationByHandle,
	GetFinalPathNameByHandleW,
};

use super::{checkouts::Directory, *};

pub(crate) mod remote;
mod scan;
#[cfg(test)]
mod tests;

const PACKAGES: &str = "mint-snapshots";
const MARKER: &str = ".mint-change-package";
const FILE_LIMIT: usize = 8 * LIMIT;
const TOTAL_LIMIT: usize = 64 * LIMIT;
const MAX_FILES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Repository {
	pub(crate) path: String,
	pub(crate) head: Option<String>,
	index_sha256:    Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Change {
	pub(crate) repo:      usize,
	pub(crate) path:      String,
	pub(crate) staged:    bool,
	pub(crate) modified:  bool,
	pub(crate) untracked: bool,
	pub(crate) deleted:   bool,
	pub(crate) bytes:     usize,
	pub(crate) sha256:    Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
	pub(crate) project:     Project,
	pub(crate) destination: PathBuf,
	pub(crate) repos:       Vec<Repository>,
	pub(crate) changes:     Vec<Change>,
	pub(crate) skipped:     Vec<(String, String)>,
	source:                 Directory,
	profile:                Directory,
	owner:                  String,
}

fn digest(bytes: &[u8]) -> String {
	stencil_encoding::hex::encode(&Sha256::digest(bytes))
}

fn limit() -> String {
	tr!("mint_sync.limit").into_owned()
}

fn io() -> String {
	tr!("mint_sync.read").into_owned()
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
	local(path)?;
	path.canonicalize().map_err(|_| io())
}

// Validate the actual open handle, not just the earlier directory entry.
// Keep sharing read-only until the bounded read completes.
fn checked(path: &Path, create: bool) -> Result<File, String> {
	local(path)?;
	let file = File::options()
		.read(true)
		.write(create)
		.create_new(create)
		.share_mode(FILE_SHARE_READ)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)
		.map_err(|_| io())?;
	let mut info = BY_HANDLE_FILE_INFORMATION::default();
	let mut name = vec![0u16; path.as_os_str().len() + 512];
	let handle = file.as_raw_handle();
	// SAFETY: file owns the handle and both buffers remain valid for these
	// calls.
	let (ok, len) = unsafe {
		(
			GetFileInformationByHandle(handle, &raw mut info),
			GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, 0) as usize,
		)
	};
	require(ok != 0 && len > 0 && len < name.len(), &io())?;
	require(
		info.nNumberOfLinks == 1
			&& info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
			&& PathBuf::from(OsString::from_wide(&name[..len])) == canonical(path)?,
		LOCAL,
	)?;
	Ok(file)
}

fn bytes(path: &Path, max: usize) -> Result<Vec<u8>, String> {
	let mut data = Vec::new();
	checked(path, false)?
		.take(max as u64 + 1)
		.read_to_end(&mut data)
		.map_err(|_| io())?;
	require(data.len() <= max, &limit())?;
	Ok(data)
}

fn exists(path: &Path) -> Result<bool, String> {
	match fs::symlink_metadata(path) {
		Ok(_) => Ok(true),
		Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
		Err(_) => Err(io()),
	}
}

fn put(path: &Path, data: &[u8]) -> Result<(), String> {
	{
		let mut file = checked(path, true)?;
		file
			.write_all(data)
			.and_then(|()| file.sync_all())
			.map_err(|_| io())?;
	}
	require(bytes(path, data.len())? == data, &io())
}

fn separate(root: &Path, home: &Path) -> Result<(), String> {
	let root_path = canonical(root)?;
	let home_path = canonical(home)?;
	let folded = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
	let a = folded(&root_path);
	let b = folded(&home_path);
	require(!a.starts_with(&b) && !b.starts_with(&a), &tr!("mint_sync.overlap"))?;
	for p in root.ancestors() {
		require(
			!exists(&p.join(MARKER))?
				&& !p
					.file_name()
					.is_some_and(|s| s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case(PACKAGES)),
			&tr!("mint_sync.overlap"),
		)?;
	}
	Ok(())
}

impl Preview {
	pub(crate) fn open(book: &Book, session: &Identity) -> Result<Self, String> {
		let path = path()?;
		let home = path.parent().ok_or_else(err)?;
		book.verify()?;
		let p = book.bound(session).ok_or_else(stale)?;
		require(!session.locked, &stale())?;
		book.verify_root(p)?;
		let result = Self::scan(p, &book.owner(p).id, home, &webdata::space_key())?;
		book.verify()?;
		Ok(result)
	}

	fn scan(p: &Project, owner: &str, home: &Path, id: &str) -> Result<Self, String> {
		separate(&p.root, home)?;
		let mut preview = Self {
			project:     p.clone(),
			owner:       owner.to_owned(),
			source:      Directory::capture(&p.root)?,
			profile:     Directory::capture(home)?,
			destination: home.join(PACKAGES).join(id),
			repos:       Vec::new(),
			changes:     Vec::new(),
			skipped:     Vec::new(),
		};
		scan::collect(&mut preview)?;
		Ok(preview)
	}

	pub(crate) fn plan(self: &Arc<Self>, chosen: &BTreeSet<usize>) -> Result<Package, String> {
		require(!chosen.is_empty(), &tr!("mint_sync.empty"))?;
		require(chosen.len() <= MAX_FILES, &limit())?;
		let files = chosen
			.iter()
			.map(|&i| self.changes.get(i).ok_or_else(stale))
			.collect::<Result<Vec<_>, _>>()?;
		let payload = files.iter().map(|f| f.bytes).sum::<usize>();
		require(payload <= TOTAL_LIMIT, &limit())?;
		let manifest = serde_json::to_vec_pretty(&serde_json::json!({
			"format": "mint-local-changes-v1", "project": self.owner, "checkout": self.project.id,
			"repositories": self.repos, "files": files, "payload_bytes": payload,
		}))
		.map_err(|_| err())?;
		Ok(Package {
			preview: self.clone(),
			chosen: chosen.clone(),
			size: payload + manifest.len(),
			manifest,
		})
	}
}

#[derive(Clone)]
pub(crate) struct Package {
	preview:         Arc<Preview>,
	chosen:          BTreeSet<usize>,
	manifest:        Vec<u8>,
	pub(crate) size: usize,
}

impl Package {
	pub(crate) fn save(&self, book: &Book, session: &Identity) -> Result<(), String> {
		let path = path()?;
		let home = path.parent().ok_or_else(err)?;
		let p = &self.preview.project;
		let verify = || {
			book.verify()?;
			require(!session.locked && book.bound(session) == Some(p), &stale())?;
			book.verify_root(p)
		};
		verify()?;
		self.export(home, verify)
	}

	fn export(&self, home: &Path, verify: impl Fn() -> Result<(), String>) -> Result<(), String> {
		let preview = &self.preview;
		let root = &preview.project.root;
		let dst = &preview.destination;
		let id = dst.file_name().and_then(|s| s.to_str()).ok_or_else(err)?;
		let fresh = Preview::scan(&preview.project, &preview.owner, home, id)?;
		require(fresh == **preview, &tr!("mint_sync.drift"))?;
		let mut files = Vec::new();
		for &i in &self.chosen {
			let change = &preview.changes[i];
			if let Some(hash) = &change.sha256 {
				let data = bytes(&root.join(&change.path), change.bytes)?;
				require(&digest(&data) == hash, &tr!("mint_sync.drift"))?;
				files.push((&change.path, data));
			}
		}
		verify()?;
		require(
			Directory::capture(root)? == preview.source
				&& Directory::capture(home)? == preview.profile,
			&stale(),
		)?;
		let parent = home.join(PACKAGES);
		local(&parent)?;
		if !exists(&parent)? {
			fs::create_dir(&parent).map_err(|_| io())?;
		}
		local(&parent)?;
		fs::create_dir(dst).map_err(|_| tr!("mint_sync.occupied").into_owned())?;
		// A package is complete only when the manifest is present. Never remove
		// anything on failure, even if a different writer occupies a path.
		self
			.populate(files)
			.map_err(|_| tr!("mint_sync.partial", path = dst.to_string_lossy().as_ref()))
	}

	fn populate(&self, files: Vec<(&String, Vec<u8>)>) -> Result<(), String> {
		let dst = &self.preview.destination;
		let directory = Directory::capture(dst)?;
		put(&dst.join(MARKER), &[])?;
		let mut dirs = BTreeSet::new();
		for (relative, data) in files {
			let mut folder = dst.clone();
			let path = Path::new("files").join(relative);
			for component in path.parent().ok_or_else(err)?.components() {
				folder.push(component);
				if dirs.insert(folder.clone()) {
					local(&folder)?;
					fs::create_dir(&folder).map_err(|_| io())?;
				}
			}
			require(Directory::capture(dst)? == directory, &stale())?;
			put(&dst.join(path), &data)?;
		}
		require(Directory::capture(dst)? == directory, &stale())?;
		let mut temp = NamedTempFile::new_in(dst).map_err(|_| io())?;
		temp.write_all(&self.manifest).map_err(|_| io())?;
		temp.as_file().sync_all().map_err(|_| io())?;
		require(Directory::capture(dst)? == directory, &stale())?;
		temp
			.persist_noclobber(dst.join("manifest.json"))
			.map_err(|_| io())?;
		Ok(())
	}
}
