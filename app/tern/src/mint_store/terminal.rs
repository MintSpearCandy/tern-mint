//! Local connection profiles use the existing one-shot task envelope.
//! Only Windows paths are resolved here. Linux paths are argv for wsl.exe.
use stencil_i18n::tr;

use super::{
	projects::{Launch, Task},
	*,
};

pub(crate) const MAX_TERMINAL_ARGS: usize = 64;

impl Kind {
	pub(crate) fn local_terminal(self) -> bool {
		matches!(self, Self::Shell | Self::Wsl | Self::Cli)
	}
}

pub(super) fn linux_path(s: &str) -> bool {
	s.starts_with('/')
		&& !s.starts_with("//")
		&& !s.contains('\\')
		&& s.len() <= 4096
		&& !s.split('/').any(|segment| matches!(segment, "." | ".."))
		&& snippets::safe(s)
}

impl Connection {
	/// Pure format checks only. Listing a library must not resolve any paths.
	pub(super) fn terminal_task(&self) -> Result<Task, String> {
		let invalid = tr!("mint_local.invalid");
		require(
			self.args.len() <= MAX_TERMINAL_ARGS
				&& self.args.iter().all(|s| snippets::safe(s))
				&& snippets::safe(&self.host)
				&& snippets::safe(&self.cwd)
				&& self.cwd.len() <= 4096,
			&invalid,
		)?;
		if self.kind != Kind::Wsl && !self.cwd.is_empty() {
			disk_letter(Path::new(&self.cwd))?;
		}
		let (program, args) = match self.kind {
			Kind::Shell => {
				let switches: &[&str] = match self.host.as_str() {
					"cmd.exe" => &["/D"],
					"powershell.exe" | "pwsh.exe" => &["-NoLogo", "-NoProfile"],
					_ => return Err(invalid.into_owned()),
				};
				(self.host.clone(), switches.iter().map(|s| s.to_string()).collect())
			},
			Kind::Cli => {
				let file = Path::new(&self.host);
				disk_letter(file)?;
				require(
					!file
						.file_name()
						.is_some_and(|s| s.eq_ignore_ascii_case("wsl.exe")),
					&tr!("mint_local.cli_hint"),
				)?;
				(self.host.clone(), self.args.clone())
			},
			Kind::Wsl => {
				require(
					label(&self.distro)
						&& !self.distro.starts_with('-')
						&& !self.distro.contains(['/', '\\', ':', '"'])
						&& snippets::safe(&self.distro)
						&& linux_path(&self.host)
						&& !self.host.ends_with('/')
						&& linux_path(&self.cwd),
					&tr!("mint_local.linux_hint"),
				)?;
				let mut args = vec![
					"--distribution".into(),
					self.distro.clone(),
					"--cd".into(),
					self.cwd.clone(),
					"--exec".into(),
					self.host.clone(),
				];
				args.extend(self.args.iter().cloned());
				("wsl.exe".to_owned(), args)
			},
			_ => return Err(invalid.into_owned()),
		};
		let task = Task { name: "terminal".into(), program, args };
		task.validate()?;
		Ok(task)
	}

	pub(crate) fn terminal_plan(&self) -> Result<Launch, String> {
		let mut task = self.terminal_task()?;
		let system = || {
			env::var_os("SystemRoot")
				.map(|root| PathBuf::from(root).join("System32"))
				.ok_or_else(|| tr!("mint_local.invalid").into_owned())
		};
		// Do not search a profile's working directory. Only PowerShell 7
		// uses the existing restricted executable search on the user's PATH.
		if self.kind == Kind::Shell && self.host != "pwsh.exe" {
			let exe = if self.host == "cmd.exe" {
				system()?.join("cmd.exe")
			} else {
				system()?.join(r"WindowsPowerShell\v1.0\powershell.exe")
			};
			task.program = exe.to_str().ok_or(LOCAL)?.to_owned();
		}
		let root = if self.kind == Kind::Wsl {
			system()?
		} else if self.cwd.is_empty() {
			crate::session::home_dir()
		} else {
			PathBuf::from(&self.cwd)
		};
		Launch::prepare(&root, &task)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn wsl_keeps_posix_paths_and_argv_out_of_windows_resolution() {
		let connection = Connection {
			kind: Kind::Wsl,
			distro: "Example VM".into(),
			host: "/usr/bin/printf".into(),
			cwd: "/home/a b".into(),
			args: vec!["$(false)".into(), String::new(), "a & b".into()],
			..Default::default()
		};
		let task = connection.terminal_task().unwrap();
		assert_eq!(task.program, "wsl.exe");
		assert_eq!(task.args, [
			"--distribution",
			"Example VM",
			"--cd",
			"/home/a b",
			"--exec",
			"/usr/bin/printf",
			"$(false)",
			"",
			"a & b"
		]);
		for bad in ["", "//host/share", "C:/windows", "/a/../tmp", "/a\\b", "relative"] {
			let mut entry = connection.clone();
			entry.cwd = bad.into();
			assert!(entry.terminal_task().is_err());
			let mut task = task.clone();
			task.args[3] = bad.into();
			assert!(task.validate().is_err());
		}
		for bad in ["--install", "", "a\nb"] {
			let mut entry = connection.clone();
			entry.distro = bad.into();
			assert!(entry.terminal_task().is_err());
		}
	}

	#[test]
	fn local_v9_preserves_v8_and_rechecks_the_selected_executable() {
		let temp = tempfile::tempdir().unwrap();
		let dir = temp.path();
		let cwd = dir.join("QA folder");
		fs::create_dir(&cwd).unwrap();
		let exe = dir.join("demo.exe");
		fs::write(&exe, b"inert").unwrap();
		let old = Connection {
			id: "a".repeat(32),
			name: "TCP".into(),
			group: "Demo".into(),
			kind: Kind::Tcp,
			host: "127.0.0.1".into(),
			port: 1736,
			receive_ms: 275,
			..Default::default()
		};
		let bytes = serde_json::to_vec(&[old.clone()]).unwrap();
		write(&dir.join("entries-v8.json"), &bytes).unwrap();
		write(&dir.join("groups-v8.json"), br#"["Demo"]"#).unwrap();
		let db = Store::open(dir.to_owned()).unwrap();
		assert_eq!(db.rows, vec![old]);
		assert_eq!(explicit_groups(dir).unwrap(), ["Demo"]);
		assert!(!dir.join(ENTRIES).exists());
		let entry = Connection {
			name: "CLI".into(),
			kind: Kind::Cli,
			host: exe.display().to_string(),
			cwd: cwd.display().to_string(),
			args: vec!["a \"q\"".into(), "".into(), "$x & dir".into()],
			..Default::default()
		};
		let saved = db.save(None, entry.clone()).unwrap();
		let plan = saved.terminal_plan().unwrap();
		let message = plan.encode().unwrap();
		assert_eq!(Launch::unpack(&cwd, &message).unwrap().args, entry.args);
		assert_eq!(records(dir).unwrap()[1], saved);
		assert_eq!(fs::read(dir.join("entries-v8.json")).unwrap(), bytes);
		assert_eq!(fs::read(dir.join("groups-v8.json")).unwrap(), br#"["Demo"]"#);
		fs::write(&exe, b"changed file").unwrap();
		assert!(Launch::unpack(&cwd, &message).is_err());
		fs::remove_dir(&cwd).unwrap();
		assert!(saved.terminal_plan().is_err());
		assert_eq!(records(dir).unwrap().len(), 2);
		for bad in [
			"demo.exe",
			r"\\host\share\a.exe",
			r"C:\x\..\a.exe",
			r"C:\tools\a.cmd",
			r"C:\tools\wsl.exe",
		] {
			assert!(
				Connection { host: bad.into(), ..entry.clone() }
					.terminal_task()
					.is_err()
			);
		}
	}
}
