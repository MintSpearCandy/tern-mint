//! Cold restore of tabs created by the retired Windows Mint launcher.

use std::path::Path;

/// The first-route handshake belongs to a live GUI. Its one-shot terminal
/// has no restart command, even if its connection has since been saved.
pub(super) fn expired_route(program: &str, args: &[String]) -> bool {
	let exe = Path::new(program);
	exe.is_absolute()
		&& exe
			.file_name()
			.is_some_and(|s| s.eq_ignore_ascii_case("mint-ssh.exe"))
		&& args == ["--mint-expired-route"]
}

/// Match only the direct command emitted by the old launcher in this
/// profile. Never inspect command history, follow a path or read a catalog.
pub(super) fn retired_panel(socket: &Path, program: &str, args: &[String]) -> bool {
	let uv = Path::new(program);
	if !uv.is_absolute()
		|| !uv
			.file_name()
			.is_some_and(|s| s.eq_ignore_ascii_case("uv.exe"))
	{
		return false;
	}
	let Some(pipe) = socket
		.to_str()
		.and_then(|s| s.strip_prefix(r"\\.\pipe\ternmint-S-"))
	else {
		return false;
	};
	let prefix = [
		"run",
		"--quiet",
		"--offline",
		"--no-project",
		"--no-config",
		"--no-python-downloads",
		"python",
		"-I",
		"-B",
		"-X",
		"utf8",
	];
	let Some([panel, flag, name, exe, binary, rest @ ..]) = args.get(prefix.len()..) else {
		return false;
	};
	let Some(sid) = pipe.strip_suffix(name.as_str()).and_then(|s| {
		s.strip_suffix("-user-")
			.or_else(|| s.strip_suffix("-admin-"))
	}) else {
		return false;
	};
	args[..prefix.len()] == prefix
		&& !name.is_empty()
		&& sid
			.split('-')
			.all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
		&& Path::new(panel).is_absolute()
		&& Path::new(panel).ends_with("tools/mint/blocks/workbench.py")
		&& flag == "--profile"
		&& exe == "--executable"
		&& Path::new(binary).is_absolute()
		&& Path::new(binary).ends_with("tern.exe")
		&& (rest.is_empty()
			|| matches!(rest, [key, file] if key == "--config" && Path::new(file).is_absolute()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn first_route_does_not_replay_after_restore() {
		let program = r"C:\Tern Mint\mint-ssh.exe";
		for action in ["shell", "files"] {
			let mut argv =
				[program, "--first-route", "--expected-sha256", "hash", "catalog", "id", action]
					.map(str::to_owned)
					.to_vec();
			let without_ipc = crate::mint_channel::forget(program, argv[1..].to_vec());
			assert!(expired_route(program, &without_ipc));
			crate::mint_channel::Launch::attach(&mut argv).unwrap();
			let args = crate::mint_channel::forget(program, argv[1..].to_vec());
			assert!(expired_route(program, &args));
			assert!(!expired_route(program, &[]));
			assert!(!expired_route(r"C:\other.exe", &args));
			assert!(!expired_route(program, &argv[1..]));
		}
	}

	#[test]
	fn retired_panel_only_matches_legacy_direct_launch_in_its_profile() {
		let socket = Path::new(r"\\.\pipe\ternmint-S-1-5-21-1-2-3-1000-user-mint-010");
		let uv = r"C:\bin\uv.exe";
		let mut args: Vec<_> = [
			"run",
			"--quiet",
			"--offline",
			"--no-project",
			"--no-config",
			"--no-python-downloads",
			"python",
			"-I",
			"-B",
			"-X",
			"utf8",
			r"C:\Old kit\tools\mint\blocks\workbench.py",
			"--profile",
			"mint-010",
			"--executable",
			r"C:\Old kit\target\release\tern.exe",
		]
		.into_iter()
		.map(String::from)
		.collect();
		assert!(retired_panel(socket, uv, &args));
		args.extend(["--config".to_owned(), r"C:\Private\workbench.json".to_owned()]);
		assert!(retired_panel(socket, uv, &args));
		assert!(!retired_panel(socket, r"C:\bin\python.exe", &args));
		assert!(!retired_panel(socket, uv, &args[..17]));
		assert!(!retired_panel(socket, uv, &args[..8]));
		assert!(!retired_panel(Path::new(r"\\.\pipe\ternmint-S-1-user-desktop"), uv, &args));
		assert!(retired_panel(Path::new(r"\\.\pipe\ternmint-S-1-admin-mint-010"), uv, &args));
		args[11] = r"C:\Old kit\tools\mint\blocks\mint_panel.py".to_owned();
		assert!(!retired_panel(socket, uv, &args));
		args[11] = r"C:\Projects\workbench.py".to_owned();
		assert!(!retired_panel(socket, uv, &args));
	}
}
