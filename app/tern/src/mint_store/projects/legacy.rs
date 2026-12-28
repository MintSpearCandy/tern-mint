//! Explicit preview and selective copy of old project definitions. Read
//! only the project references of a manifest, never a service or snippet.
use serde_json::Value;

use super::*;

#[derive(Deserialize)]
struct Definition {
	session: String,
	root:    String,
	#[serde(default)]
	tasks:   Vec<Task>,
}

#[derive(Deserialize)]
struct Catalog {
	projects: Option<Vec<Value>>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Review {
	pub(crate) path: PathBuf,
	pub(crate) rows: Vec<Row>,
	digest:          [u8; 32],
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Row {
	pub(crate) source:  String,
	pub(crate) project: Option<Project>,
	pub(crate) issue:   String,
}

fn json(path: &Path, digest: &mut Sha256) -> Result<String, String> {
	require(
		path
			.extension()
			.is_some_and(|e| e.eq_ignore_ascii_case("json")),
		&tr!("projects.json"),
	)?;
	let bytes = read(path, 256 * 1024)?.ok_or_else(|| tr!("projects.missing_file"))?;
	digest.update(Sha256::digest(&bytes));
	let text = String::from_utf8(bytes).map_err(|_| err())?;
	Ok(text.trim_start_matches('\u{feff}').to_owned())
}

fn reference(root: &Path, name: &str) -> Result<PathBuf, String> {
	let rel = Path::new(name);
	require(
		!name.is_empty()
			&& safe(name)
			&& rel
				.components()
				.all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
		LOCAL,
	)?;
	Ok(root.join(rel).components().collect())
}

fn folder(base: &Path, root: &str) -> Result<PathBuf, String> {
	require(!root.trim().is_empty() && safe(root), LOCAL)?;
	let raw = Path::new(root);
	let joined = if raw.is_absolute() {
		raw.to_owned()
	} else {
		base.join(raw)
	};
	// Legacy standalone files may live below the checkout (../).
	// Collapse dots locally before probing any filesystem component.
	let mut path = PathBuf::new();
	for part in joined.components() {
		match part {
			Component::ParentDir => require(path.pop(), LOCAL)?,
			Component::CurDir => {},
			_ => path.push(part.as_os_str()),
		}
	}
	check_root(&path).map_err(|e| format!("{e} · {}", path.display()))?;
	Ok(path)
}

fn secret(task: &Task) -> bool {
	task.args.iter().any(|word| {
		let normalized = word.to_ascii_lowercase();
		[
			"password",
			"passwd",
			"authorization:",
			"bearer ",
			"--token",
			"api-key",
			"api_key",
			"secret=",
		]
		.iter()
		.any(|key| normalized.contains(key))
			|| normalized
				.split_once("://")
				.is_some_and(|(_, s)| s.split('/').next().is_some_and(|p| p.contains('@')))
	})
}

fn project(file: &Path, text: &str) -> Result<Project, String> {
	let Definition { session, root, tasks } = serde_json::from_str(text).map_err(|_| err())?;
	let root = folder(file.parent().ok_or_else(err)?, &root)?;
	require(!tasks.iter().any(secret), &tr!("projects.secret"))?;
	let p = Project {
		id: String::new(),
		name: session.clone(),
		root,
		source: Some(file.to_owned()),
		legacy_session: Some(session),
		tasks,
	};
	p.validate()?;
	Ok(p)
}

pub(crate) fn review(path: PathBuf, book: &Book) -> Result<Review, String> {
	let mut digest = Sha256::new();
	let text = json(&path, &mut digest)?;
	let catalog: Catalog = serde_json::from_str(&text).map_err(|_| err())?;
	let mut items = Vec::new();
	if let Some(refs) = catalog.projects {
		require(!refs.is_empty() && refs.len() <= 32, &tr!("projects.manifest"))?;
		let base = path.parent().ok_or_else(err)?;
		for value in refs {
			let name = value.as_str().filter(|s| safe(s)).unwrap_or_default();
			let item =
				reference(base, name).and_then(|file| project(&file, &json(&file, &mut digest)?));
			items.push((
				if name.is_empty() {
					format!("#{}", items.len() + 1)
				} else {
					name.to_owned()
				},
				item,
			));
		}
	} else {
		items.push((path.display().to_string(), project(&path, &text)));
	}
	let mut names = book
		.projects
		.iter()
		.map(|p| p.name.to_lowercase())
		.collect::<BTreeSet<_>>();
	let mut sources = BTreeSet::new();
	let mut missing = std::collections::BTreeMap::new();
	let mut rows = vec![];
	for (source, item) in items {
		let mut row = Row { source, project: None, issue: String::new() };
		match item {
			Err(message) => row.issue = message,
			Ok(mut p) => {
				let original = p.source.as_ref().ok_or_else(err)?;
				let key = original.to_string_lossy().to_lowercase();
				if !sources.insert(key.clone()) {
					row.issue = tr!("projects.repeated").into_owned();
				} else if let Some(previous) = book.projects.iter().find(|existing| {
					existing
						.source
						.as_ref()
						.is_some_and(|path| path.to_string_lossy().to_lowercase() == key)
				}) {
					row.issue = if previous.root == p.root
						&& previous.tasks == p.tasks
						&& previous.legacy_session == p.legacy_session
					{
						tr!("projects.repeated").into_owned()
					} else {
						tr!("projects.conflict", name = previous.name.as_str())
					};
				} else {
					if names.contains(&p.name.to_lowercase()) {
						let old = p.name.clone();
						let mut n = 2;
						while names.contains(&p.name.to_lowercase()) {
							p.name = format!("{old} ({n})");
							n += 1;
						}
						row.issue = tr!("projects.copy").into_owned();
					}
					if let Err(message) = p.validate() {
						row.issue = message;
					} else {
						names.insert(p.name.to_lowercase());
						for task in &p.tasks {
							let issue = missing
								.entry(task.program.clone())
								.or_insert_with(|| launch::executable(&task.program).err());
							if let Some(message) = issue {
								if !row.issue.is_empty() {
									row.issue.push(' ');
								}
								row.issue.push_str(message);
								break;
							}
						}
						row.project = Some(p);
					}
				}
			},
		}
		rows.push(row);
	}
	Ok(Review { path, rows, digest: digest.finalize().into() })
}

impl Review {
	pub(super) fn selected(&self, book: &Book, indices: &[usize]) -> Result<Book, String> {
		require(!indices.is_empty(), &tr!("projects.pick"))?;
		require(&review(self.path.clone(), book)? == self, &stale())?;
		let mut next = book.clone();
		for &index in indices {
			let mut p = self
				.rows
				.get(index)
				.and_then(|r| r.project.clone())
				.ok_or_else(stale)?;
			p.id = webdata::space_key();
			next.projects.push(p);
		}
		next.validate()?;
		Ok(next)
	}

	pub(crate) fn import(&self, book: &Book, indices: &[usize]) -> Result<Book, String> {
		let next = self.selected(book, indices)?;
		next.save(book)?;
		Ok(next)
	}
}
