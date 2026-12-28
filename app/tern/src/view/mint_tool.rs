//! Choose the bundled example or a trusted local definition. The Surface
//! previews the selected command and only starts it on a separate Run action.

use std::path::{Component, Path, Prefix};

use stencil_i18n::tr;
use stencil_window::system::{DialogResult, FileFilter, OpenDialog};

use super::{
	Tern,
	mint_blocks::{self, Target},
};

pub(super) fn select(app: &mut Tern, target: Target, index: usize) {
	match index {
		0 => preview(app, target, vec!["--example".into()]),
		1 => choose(app, target),
		_ => {},
	}
}

fn local_json(path: &Path) -> Option<&str> {
	let Component::Prefix(prefix) = path.components().next()? else {
		return None;
	};
	if !matches!(prefix.kind(), Prefix::Disk(_))
		|| !path.is_absolute()
		|| !path.extension()?.eq_ignore_ascii_case("json")
	{
		return None;
	}
	path.to_str()
}

fn choose(app: &mut Tern, target: Target) {
	let dialog = OpenDialog {
		title: Some(tr!("mint_tool.local").into_owned()),
		filters: vec![FileFilter { name: "JSON".into(), extensions: vec!["json".into()] }],
		..OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| {
			let DialogResult::Open { files, .. } = result else {
				return;
			};
			let [path] = files.as_slice() else { return };
			if let Some(path) = local_json(path) {
				preview(app, target, vec!["--local".into(), path.to_owned()]);
			} else {
				mint_blocks::error(app, &tr!("mint_tool.local"));
			}
		});
}

fn preview(app: &mut Tern, target: Target, args: Vec<String>) {
	match mint_blocks::surface("mint_tool.py", args) {
		Ok(argv) => target.launch(app, argv, tr!("core.commands.new_mint_tool_block").into_owned()),
		Err(message) => mint_blocks::error(app, &message),
	}
}

#[cfg(all(test, windows))]
mod tests {
	use super::*;

	#[test]
	fn require_absolute_disk_json_without_changing_the_path() {
		let path = r"C:\My Tools\报告 & notes.JSON";
		assert_eq!(local_json(Path::new(path)), Some(path));
		for path in
			[r"C:tool.json", r"\\server\share\tool.json", r"\\.\pipe\tool.json", r"C:\file.cmd"]
		{
			assert_eq!(local_json(Path::new(path)), None);
		}
	}
}
