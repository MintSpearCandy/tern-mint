//! A versioned one-shot request on the existing Spawn wire. This is not
//! a valid Win32 executable path, including on pre-feature daemons. Only
//! the daemon consumes the envelope; no shell parses or expands its contents.
use super::*;

pub(crate) const TASK_PROGRAM: &str = "Mint:ProjectTask:v1";

pub(super) fn executable(program: &str) -> Result<PathBuf, String> {
	let path = Path::new(program);
	let missing = || tr!("projects.not_found", program = program);
	if path.is_absolute() {
		valid_path(path)?;
		local(path)?;
		return path.is_file().then(|| path.to_owned()).ok_or_else(missing);
	}
	// Never search a project's working directory, relative entries, links
	// or remote drives. Resolve wsl.exe from Windows itself.
	let system = env::var_os("SystemRoot").map(|p| PathBuf::from(p).join("System32"));
	let search = env::var_os("PATH").unwrap_or_default();
	system
		.into_iter()
		.chain(env::split_paths(&search).filter(|_| !program.eq_ignore_ascii_case("wsl.exe")))
		.filter(|dir| dir.is_absolute())
		.map(|dir| dir.join(program))
		.find(|p| valid_path(p).is_ok() && local(p).is_ok() && p.is_file())
		.ok_or_else(missing)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Launch {
	pub(crate) root: PathBuf,
	pub(crate) exe:  PathBuf,
	pub(crate) args: Vec<String>,
	created:         u64,
	stamp:           (u64, u64, u64),
}

impl Launch {
	pub(crate) fn prepare(root: &Path, task: &Task) -> Result<Self, String> {
		task.validate()?;
		check_root(root)?;
		let exe = executable(&task.program)?;
		let dir = fs::metadata(root).map_err(|_| stale())?;
		let file = fs::metadata(&exe).map_err(|_| stale())?;
		Ok(Self {
			root: root.to_owned(),
			exe,
			args: task.args.clone(),
			created: dir.creation_time(),
			stamp: (file.creation_time(), file.last_write_time(), file.len()),
		})
	}

	pub(crate) fn encode(&self) -> Result<Vec<String>, String> {
		Ok(vec![serde_json::to_string(self).map_err(|_| err())?])
	}

	pub(crate) fn unpack(cwd: &Path, args: &[String]) -> Result<Self, String> {
		let [message] = args else {
			return Err(err());
		};
		let plan: Self = serde_json::from_str(message).map_err(|_| err())?;
		require(cwd == plan.root && plan.exe.is_absolute(), &stale())?;
		let task = Task {
			name:    "task".into(),
			program: plan.exe.to_str().ok_or_else(err)?.into(),
			args:    plan.args.clone(),
		};
		require(Self::prepare(cwd, &task)? == plan, &stale())?;
		Ok(plan)
	}
}
