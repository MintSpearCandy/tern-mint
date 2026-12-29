//! Windows Mint launches whose authorization ends with the live process.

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

// These sequences are deliberately different. The panel launcher used
// PowerShell and the native block chooser uses mint_blocks::surface.
const PANEL: &[&str] = &[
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
const TOOL: &[&str] = &[
	"run",
	"--offline",
	"--no-config",
	"--no-project",
	"--no-python-downloads",
	"--python",
	">=3.11",
	"python",
	"-I",
	"-B",
	"-X",
	"utf8",
];
const PYTHON: &[&str] = &["-I", "-B", "-X", "utf8"];

fn after<'a>(args: &'a [String], prefix: &[&str]) -> Option<&'a [String]> {
	let (head, tail) = args.split_at_checked(prefix.len())?;
	(head == prefix).then_some(tail)
}

/// Only the local launcher pipe. In particular, a toolbox command has no
/// profile argument, so don't infer a profile from the executable path.
fn profile(socket: &Path) -> Option<&str> {
	let pipe = socket.to_str()?.strip_prefix(r"\\.\pipe\ternmint-S-")?;
	["-user-", "-admin-"].into_iter().find_map(|level| {
		let (sid, name) = pipe.split_once(level)?;
		(sid
			.split('-')
			.all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
			&& (1..=40).contains(&name.len())
			&& name.as_bytes()[0].is_ascii_alphanumeric()
			&& name
				.bytes()
				.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')))
		.then_some(name)
	})
}

// Lexical checks only. The old kit and any referenced files can be gone.
// Don't resolve paths, access network shares or read tools during restore.
fn disk(file: &str) -> bool {
	let path = Path::new(file);
	matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
		&& path.is_absolute()
		&& path.file_name().is_some()
		&& !file.ends_with(['/', '\\'])
		&& !file[2..].contains(':')
		&& !file.chars().any(char::is_control)
		&& !file.split(['/', '\\']).any(|v| matches!(v, "." | ".."))
}

fn executable(file: &str, name: &str) -> bool {
	disk(file)
		&& Path::new(file)
			.file_name()
			.is_some_and(|s| s.eq_ignore_ascii_case(name))
}

fn json(file: &str) -> bool {
	disk(file)
		&& Path::new(file)
			.extension()
			.is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

fn stamp(value: &str) -> bool {
	value.len() == 64
		&& value
			.bytes()
			.all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn launched_from_kit(path: &Path, cwd: &str) -> bool {
	path.parent().and_then(Path::parent) == Some(dunce::simplified(Path::new(cwd)))
}

fn retired_panel(profile: &str, program: &str, args: &[String], cwd: &str) -> bool {
	let Some([script, tail @ ..]) = after(args, PANEL) else {
		return false;
	};
	if !executable(program, "uv.exe") || !disk(script) {
		return false;
	}
	let path = Path::new(script);
	let common = if path.ends_with("tools/mint/blocks/workbench.py") {
		tail
	} else if path.ends_with("tools/mint/blocks/mint_panel.py") && launched_from_kit(path, cwd) {
		let [key, view, rest @ ..] = tail else {
			return false;
		};
		if key != "--view"
			|| !matches!(
				view.as_str(),
				"projects"
					| "services"
					| "connections"
					| "endpoints"
					| "tools"
					| "snippets"
					| "terminals"
			) {
			return false;
		}
		rest
	} else {
		return false;
	};
	let [flag, name, exe, binary, rest @ ..] = common else {
		return false;
	};
	flag == "--profile"
		&& name == profile
		&& exe == "--executable"
		&& executable(binary, "tern.exe")
		&& (rest.is_empty() || matches!(rest, [key, file] if key == "--config" && json(file)))
}

fn retired_toolbox(program: &str, args: &[String], cwd: &str) -> bool {
	let Some([script, scope, file, expected, digest, action, index, rest @ ..]) =
		after(args, PYTHON)
	else {
		return false;
	};
	let path = Path::new(script);
	executable(program, "python.exe")
		&& disk(script)
		&& path.ends_with("tools/mint/blocks/mint_toolbox.py")
		&& launched_from_kit(path, cwd)
		&& matches!(scope.as_str(), "--global" | "--project")
		&& json(file)
		&& expected == "--expected"
		&& stamp(digest)
		&& action == "--action"
		&& matches!(index.as_bytes(), [b'0'..=b'5'])
		&& (rest.is_empty() || rest == ["--allow-run"])
}

fn native_tool(program: &str, args: &[String]) -> bool {
	let Some([script, tail @ ..]) = after(args, TOOL) else {
		return false;
	};
	if !executable(program, "uv.exe")
		|| !disk(script)
		|| !Path::new(script).ends_with("tools/mint/blocks/mint_tool.py")
	{
		return false;
	}
	// Only the current stamped form and bundled example carry a locale.
	// Prior launch shapes retain the exact same expiry behavior.
	let (tail, localized) = match tail {
		[base @ .., flag, tag]
			if flag == "--ui-language" && matches!(tag.as_str(), "en" | "zh-Hans" | "zh-Hant") =>
		{
			(base, true)
		},
		_ => (tail, false),
	};
	match tail {
		[example] => example == "--example",
		// The original native chooser accepted a local file without a stamp.
		[local, file] => !localized && local == "--local" && json(file),
		[local, file, key, digest, rest @ ..] => {
			local == "--local"
				&& json(file)
				&& key == "--source-stamp"
				&& stamp(digest)
				&& (rest.is_empty()
					|| rest == ["--read-only"]
					|| rest == ["--project"]
					|| rest == ["--read-only", "--project"])
		},
		_ => false,
	}
}

pub(super) fn notice(
	socket: &Path,
	pane: &super::PaneState,
) -> Option<std::borrow::Cow<'static, str>> {
	use stencil_i18n::tr;
	if pane.args == ["--mint-expired-rejoin"] && executable(&pane.program, "mint-ssh.exe") {
		return Some(tr!("daemon.server_persist.mint_rejoin_expired"));
	}
	if !pane.resume.is_empty() || pane.acp_session.is_some() || pane.omp_session_file.is_some() {
		return None;
	}
	let (program, args) = (&pane.program, &pane.args);
	if expired_route(program, args) {
		return Some(tr!("daemon.server_persist.mint_route_expired"));
	}
	let profile = profile(socket)?;
	if retired_panel(profile, program, args, &pane.cwd) {
		Some(tr!("daemon.server_persist.mint_panel_retired"))
	} else if retired_toolbox(program, args, &pane.cwd) || native_tool(program, args) {
		Some(tr!("daemon.server_persist.mint_tool_expired"))
	} else {
		None
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn first_route_does_not_replay_after_restore() {
		let program = r"C:\Tern Mint\mint-ssh.exe";
		for (mode, action) in [
			("--first-route", "shell"),
			("--first-route", "files"),
			("--first-route-skip-login", "shell"),
		] {
			let mut argv = [program, mode, "--expected-sha256", "hash", "catalog", "id", action]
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

	const PIPE: &str = r"\\.\pipe\ternmint-S-1-5-21-1-2-3-1000-user-mint-010";
	const UV: &str = r"C:\bin\uv.exe";
	const KIT: &str = r"C:\旧 kit\tools\mint";
	const JSON: &str = r"D:\files\本地 工具.JSON";
	const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

	fn pane(program: &str, prefix: &[&str], tail: &[&str]) -> super::super::PaneState {
		use crate::daemon::server::{
			Daemon, Store, channel,
			tests::{fed_pane, written},
		};
		let (_channel, notes) = channel().unwrap();
		let mut daemon = Daemon::new(Path::new(PIPE), Store::new(None), notes);
		fed_pane(&mut daemon, 1, "");
		written(&mut daemon, 1, b"previous output\r\n");
		let mut pane = Daemon::snapshot_pane(1, &daemon.panes[&1], 4096);
		pane.cwd = KIT.into();
		pane.program = program.into();
		pane.args = prefix.iter().chain(tail).map(|s| (*s).to_owned()).collect();
		pane
	}

	#[test]
	fn mint_rejoin_authorization_never_survives_the_process() {
		let program = r"C:\Mint\mint-ssh.exe";
		for choice in ["--skip-login", "--run-login"] {
			let mut cmd = [program, choice, "--expected-sha256", HASH, JSON, "test", "shell"]
				.map(str::to_owned)
				.to_vec();
			let first = crate::mint_channel::Launch::attach(&mut cmd).unwrap();
			assert_eq!(cmd[1], "--files-channel");
			assert_eq!(cmd[3], choice);
			assert_eq!(first.kind, "files");
			let mut saved = pane(program, &[], &[]);
			saved.args = crate::mint_channel::forget(program, cmd[1..].to_vec());
			assert_eq!(saved.args, ["--mint-expired-rejoin"]);
			assert!(notice(Path::new(PIPE), &saved).is_some());
			saved.program = UV.into();
			assert!(notice(Path::new(PIPE), &saved).is_none());
		}
	}

	#[test]
	fn retired_panels_require_the_exact_view_and_matching_mint_profile() {
		let socket = Path::new(PIPE);
		let mut p = pane(UV, PANEL, &[
			r"C:\旧 kit\tools\mint\blocks\workbench.py",
			"--profile",
			"mint-010",
			"--executable",
			r"C:\Old kit\target\release\tern.exe",
		]);
		assert!(notice(socket, &p).is_some());
		p.args.extend(["--config".to_owned(), JSON.to_owned()]);
		assert!(notice(socket, &p).is_some());
		p.args[11] = r"C:\旧 kit\tools\mint\blocks\mint_panel.py".into();
		assert!(notice(socket, &p).is_none()); // no --view
		p.args.splice(12..12, ["--view".into(), "tools".into()]);
		for view in
			["projects", "services", "connections", "endpoints", "tools", "snippets", "terminals"]
		{
			p.args[13] = view.into();
			assert!(notice(socket, &p).is_some());
			let mut plain = p.clone();
			plain.args.truncate(18);
			assert!(notice(socket, &plain).is_some());
		}
		for bad in [
			r"\\.\pipe\ternmint-S-1-user-other",
			r"\\.\pipe\ternmint-S-ab-admin-mint-010",
			r"\\.\pipe\tern-mint-010",
		] {
			assert!(notice(Path::new(bad), &p).is_none());
		}
		assert!(notice(Path::new(r"\\.\pipe\ternmint-S-1-admin-mint-010"), &p).is_some());
		for (at, value) in [
			(1, "--offline"),
			(11, r"C:\Projects\mint_panel.py"),
			(11, r"C:\旧 kit\tools\mint\blocks\workbench.py"),
			(13, "shell"),
			(13, "Tools"),
			(15, ""),
			(17, "tern.exe"),
			(19, "relative.json"),
			(19, r"C:\dir\..\other.json"),
			(19, r"\\host\dir\a.json"),
		] {
			let mut bad = p.clone();
			bad.args[at] = value.into();
			assert!(notice(socket, &bad).is_none(), "{value}");
		}
		p.cwd = r"C:\Projects".into();
		assert!(notice(socket, &p).is_none());
		p.cwd = KIT.into();
		p.program = "uv.exe".into();
		assert!(notice(socket, &p).is_none());
		p.program = r"C:\bin\python.exe".into();
		assert!(notice(socket, &p).is_none());
		p.program = UV.into();
		p.args.push("--other".into());
		assert!(notice(socket, &p).is_none());
		p.args.truncate(7);
		assert!(notice(socket, &p).is_none());
	}

	#[test]
	fn old_toolbox_requires_kit_directory_scope_stamp_and_action() {
		let socket = Path::new(PIPE);
		let mut p = pane(r"C:\bin\python.exe", PYTHON, &[
			r"C:\旧 kit\tools\mint\blocks\mint_toolbox.py",
			"--global",
			JSON,
			"--expected",
			HASH,
			"--action",
			"0",
		]);
		assert!(notice(socket, &p).is_some());
		p.args[5] = "--project".into();
		p.args[10] = "5".into();
		p.args.push("--allow-run".into());
		assert!(notice(socket, &p).is_some());
		assert!(notice(Path::new("daemon.sock"), &p).is_none());
		for (at, value) in [
			(0, "-i"),
			(4, r"C:\Projects\mint_toolbox.py"),
			(5, "--other"),
			(6, "relative.json"),
			(8, "changed"),
			(10, "6"),
			(11, "--run"),
		] {
			let mut bad = p.clone();
			bad.args[at] = value.into();
			assert!(notice(socket, &bad).is_none(), "{value}");
		}
		p.cwd = r"D:\unrelated".into();
		assert!(notice(socket, &p).is_none());
	}

	#[test]
	fn native_tools_require_the_original_or_reviewed_argument_order() {
		let socket = Path::new(PIPE);
		let mut p = pane(UV, TOOL, &[r"C:\新 kit\tools\mint\blocks\mint_tool.py", "--example"]);
		let message = notice(socket, &p).unwrap();
		let localized = |source: &super::super::PaneState, tag: &str| {
			let mut copy = source.clone();
			copy.args.extend(["--ui-language".into(), tag.into()]);
			copy
		};
		assert_eq!(notice(socket, &localized(&p, "zh-Hant")).unwrap(), message);
		p.args.pop();
		p.args.extend(["--local".into(), JSON.into()]);
		assert_eq!(notice(socket, &p).unwrap(), message);
		assert!(notice(socket, &localized(&p, "en")).is_none());
		p.args.extend(["--source-stamp".into(), HASH.into()]);
		for flags in [&[][..], &["--read-only"], &["--project"], &["--read-only", "--project"]] {
			let mut valid = p.clone();
			valid.args.extend(flags.iter().map(|s| (*s).to_owned()));
			assert_eq!(notice(socket, &valid).unwrap(), message);
			for tag in ["en", "zh-Hans", "zh-Hant"] {
				let launch = localized(&valid, tag);
				assert_eq!(notice(socket, &launch).unwrap(), message);
				assert!(notice(socket, &localized(&launch, tag)).is_none());
			}
			assert!(notice(socket, &localized(&valid, "zh-Hant --project")).is_none());
		}
		for (at, value) in [
			(4, "--no-config"),
			(12, r"C:\Projects\mint_tool.py"),
			(14, r"C:tool.json"),
			(14, r"C:\tool.cmd"),
			(16, "bad"),
		] {
			let mut bad = p.clone();
			bad.args[at] = value.into();
			assert!(notice(socket, &bad).is_none(), "{value}");
		}
		p.args.extend(["--project".into(), "--read-only".into()]);
		assert!(notice(socket, &p).is_none());
		assert!(notice(socket, &localized(&p, "zh-Hans")).is_none());
	}

	#[test]
	fn explicit_resume_records_and_shell_history_are_not_mint_launches() {
		let socket = Path::new(PIPE);
		let mut p = pane(UV, TOOL, &[r"C:\kit\tools\mint\blocks\mint_tool.py", "--example"]);
		let screen = p.screen.clone();
		assert!(!screen.is_empty() && notice(socket, &p).is_some());
		assert_eq!(p.screen, screen);
		p.acp_session = Some("other".into());
		assert!(notice(socket, &p).is_none());
		p.acp_session = None;
		p.omp_session_file = Some("other".into());
		assert!(notice(socket, &p).is_none());
		p.omp_session_file = None;
		p.resume.push(crate::daemon::wire::ResumeRecord {
			pid:           1,
			argv:          vec!["other".into()],
			cwd:           None,
			process_cwd:   None,
			first_process: true,
			ancestors:     vec![],
			user:          "test".into(),
			started:       None,
			exited_at_ms:  None,
		});
		assert!(notice(socket, &p).is_none());
		p.resume.clear();
		p.command = Some(p.args.join(" "));
		p.program = "pwsh.exe".into();
		p.args.clear();
		assert!(notice(socket, &p).is_none());
	}
}
