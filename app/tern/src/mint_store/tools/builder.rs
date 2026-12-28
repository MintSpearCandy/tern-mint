//! A definition can only replace the file explicitly opened in this editor.
//! Every other destination is create-only, even after the system save dialog.
use std::os::windows::io::AsRawHandle as _;

use windows_sys::Win32::Storage::FileSystem::{
	BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, GetFileInformationByHandle,
};

use super::*;

#[derive(Clone)]
pub(crate) struct Draft {
	pub def:     Definition,
	pub path:    String,
	pub replace: bool,
	source:      Option<(PathBuf, String)>,
}

#[derive(Clone)]
pub(crate) struct Plan {
	pub file:    PathBuf,
	pub review:  Inspection,
	pub sample:  Vec<String>,
	pub replace: bool,
	source:      Option<(PathBuf, String)>,
	raw:         Vec<u8>,
}

fn io() -> String {
	tr!("mint_builder.io").into_owned()
}

impl Spec {
	pub(crate) fn blank() -> Self {
		Self { command: Some(String::new()), ..Self::default() }
	}
}

impl Draft {
	pub(crate) fn load(source: Option<(PathBuf, String)>) -> Result<Self, String> {
		let (def, path) = if let Some((file, stamp)) = &source {
			filename(file, "json")?;
			let raw = bytes(file, JSON_LIMIT)?;
			require(inspect_bytes(file, &raw)?.stamp == *stamp, &stale())?;
			let copy = file.with_file_name(format!(
				"{}-copy.json",
				file.file_stem().ok_or(LOCAL)?.to_string_lossy()
			));
			(json(&raw)?, copy.to_string_lossy().into_owned())
		} else {
			(
				Definition { version: 1, actions: vec![Spec::blank()], ..Definition::default() },
				String::new(),
			)
		};
		Ok(Self { def, path, replace: false, source })
	}

	pub(crate) fn original(&self) -> Option<&Path> {
		self.source.as_ref().map(|(p, _)| p.as_path())
	}

	pub(crate) fn target(&self) -> &Path {
		if self.replace
			&& let Some(file) = self.original()
		{
			return file;
		}
		Path::new(self.path.trim().trim_matches('"'))
	}

	pub(crate) fn preview(&self) -> Result<Plan, String> {
		require(short(&self.def.title), &tr!("mint_builder.title"))?;
		let file = self.target().to_owned();
		filename(&file, "json").map_err(|_| tr!("mint_builder.path").into_owned())?;
		local(&file)?;
		require(file.parent().is_some_and(Path::is_dir), &io())?;
		if let Some((p, stamp)) = &self.source {
			require(inspect(p)?.stamp == *stamp, &stale())?;
		}
		if self.replace {
			require(self.original() == Some(&file), &stale())?;
		} else {
			require(!file.try_exists().map_err(|_| io())?, &tr!("mint_builder.exists"))?;
		}
		let mut raw = serde_json::to_vec_pretty(&self.def).map_err(|_| invalid())?;
		raw.push(b'\n');
		require(raw.len() <= JSON_LIMIT, &tr!("mint_builder.size"))?;
		let review = inspect_bytes(&file, &raw)?;
		let sample = self
			.def
			.actions
			.iter()
			.map(|action| {
				let args: Vec<_> = action
					.args
					.iter()
					.map(|a| {
						a.strip_prefix("$form.")
							.and_then(|id| self.def.fields.iter().find(|f| f.id == id))
							.and_then(|f| f.choices.first())
							.unwrap_or(a)
					})
					.collect();
				serde_json::to_string(&args).unwrap_or_default()
			})
			.collect();
		Ok(Plan { file, review, sample, source: self.source.clone(), replace: self.replace, raw })
	}
}

// A replacement must not silently split a hard-link set.
fn single_link(file: &File) -> Result<(), String> {
	let mut info = BY_HANDLE_FILE_INFORMATION::default();
	// SAFETY: the handle remains open and info is writable for this call.
	let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
	require(ok != 0 && info.nNumberOfLinks == 1, &stale())?;
	Ok(())
}

impl Plan {
	pub(crate) fn save(&self) -> Result<(), String> {
		let parent = self.file.parent().ok_or_else(io)?;
		local(&self.file)?;
		let mut temp = NamedTempFile::new_in(parent).map_err(|_| io())?;
		temp.write_all(&self.raw).map_err(|_| io())?;
		temp.as_file().sync_all().map_err(|_| io())?;
		// Windows requires closing the destination before MoveFileEx. Serialize
		// editors in this process across that final close-and-replace pair.
		static PUBLISH: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
		let _publish = PUBLISH.lock();
		let mut guard = None;
		if let Some((file, stamp)) = &self.source {
			local(file)?;
			let mut f = File::options()
				.read(true)
				.share_mode(FILE_SHARE_READ)
				.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
				.open(file)
				.map_err(|_| stale())?;
			f.try_lock().map_err(|_| stale())?;
			let meta = f.metadata().map_err(|_| io())?;
			require(
				meta.is_file()
					&& meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
					&& meta.len() <= JSON_LIMIT as u64,
				&stale(),
			)?;
			let mut raw = Vec::new();
			f.read_to_end(&mut raw).map_err(|_| io())?;
			require(inspect_bytes(file, &raw)?.stamp == *stamp, &stale())?;
			guard = Some(f);
		}
		require(inspect_bytes(&self.file, &self.raw)? == self.review, &stale())?;
		local(&self.file)?;
		if self.replace {
			require(
				self
					.source
					.as_ref()
					.is_some_and(|(file, _)| *file == self.file),
				&stale(),
			)?;
			single_link(guard.as_ref().ok_or_else(stale)?)?;
			drop(guard);
			temp.persist(&self.file).map_err(|_| io())?;
		} else {
			temp.persist_noclobber(&self.file).map_err(|e| {
				if e.error.kind() == ErrorKind::AlreadyExists {
					tr!("mint_builder.exists").into_owned()
				} else {
					io()
				}
			})?;
		}
		Ok(())
	}
}
