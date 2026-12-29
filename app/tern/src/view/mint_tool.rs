//! Global and project tools share the native block chooser. A file is just
//! a reference. Every new Surface instance gets its own reviewed run gate.
mod agent;
mod builder;
mod dialogs;
pub(super) mod panels;

use std::{
	path::{Component, Path, PathBuf, Prefix},
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_window::system::{DialogResult, FileFilter, OpenDialog};

use super::{
	Tern, defer,
	mint_blocks::{self, Target},
	picker,
};
use crate::mint_store::{
	projects::Identity,
	tools::{self, Builtin, Entry, Import, Inspection, Library},
};

#[derive(Clone, Debug)]
struct Context {
	target:  Target,
	project: Option<Identity>,
}

impl Context {
	fn new(app: &Tern, target: Target) -> Self {
		Self { target, project: Identity::capture(&app.session) }
	}

	fn matches(&self, app: &Tern) -> bool {
		self.target.matches(app) && Identity::capture(&app.session) == self.project
	}
}

/// Keep I/O and script hashing off the renderer. Caller and profile identity
/// are checked again before callbacks are allowed to create a new block.
fn work<T: Send + 'static>(
	app: &mut Tern,
	context: &Context,
	job: impl FnOnce() -> Result<T, String> + Send + 'static,
	finish: impl FnOnce(&mut Tern, Result<T, String>) + 'static,
) {
	if !context.matches(app) {
		return mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
	}
	let ctx = context.clone();
	let mut finish = Some(finish);
	let (tx, rx) = flume::bounded::<Result<T, String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		let Some(done) = finish.take() else { return };
		let ctx = ctx.clone();
		defer(doc, move |app| {
			if ctx.matches(app) {
				done(app, result);
			} else {
				mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
			}
		});
	});
	if let Err(error) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(job()).is_ok() {
			wake.wake();
		}
	}) {
		mint_blocks::error(app, &error.to_string());
	}
}

/// Keep display order and activation in the same list. Saved tools occupy
/// the prefix, so filtering does not change the meaning of an item index.
#[derive(Clone, Copy)]
enum Source {
	Preview,
	Builder,
	Packaged(Builtin),
	Agent,
	Browse,
	Import,
}

const SOURCES: &[Source] = &[
	Source::Preview,
	Source::Builder,
	Source::Packaged(Builtin::Report),
	Source::Agent,
	Source::Browse,
	Source::Import,
	Source::Packaged(Builtin::FirmwareLuau),
	Source::Packaged(Builtin::FirmwarePython),
	Source::Packaged(Builtin::Range),
	Source::Packaged(Builtin::Trend),
];

fn description(tool: Builtin) -> (String, String) {
	let (label, hint) = match tool {
		Builtin::Report => (tr!("mint_report.title"), tr!("mint_report.hint")),
		Builtin::FirmwareLuau => (tr!("mint_samples.firmware_luau"), tr!("mint_samples.compare")),
		Builtin::FirmwarePython => (tr!("mint_samples.firmware_python"), tr!("mint_samples.compare")),
		Builtin::Range => (tr!("mint_samples.range"), tr!("mint_samples.analyze")),
		Builtin::Trend => (tr!("mint_samples.trend"), tr!("mint_samples.chart")),
	};
	(label.into_owned(), hint.into_owned())
}

impl Source {
	fn item(self) -> picker::Item {
		use tern_icons::Icon;
		let mut group = tr!("mint_library.sources");
		let (label, detail, icon) = match self {
			Self::Preview => {
				(tr!("mint_tool.example").into_owned(), "Python".to_owned(), Icon::Wrench)
			},
			Self::Builder => (tr!("mint_builder.new").into_owned(), String::new(), Icon::Plus),
			Self::Packaged(tool) => {
				if tool != Builtin::Report {
					group = tr!("mint_samples.group");
				}
				let (label, hint) = description(tool);
				(label, hint, Icon::Wrench)
			},
			Self::Agent => {
				(tr!("mint_tool_agent.review").into_owned(), "Luau".to_owned(), Icon::Wrench)
			},
			Self::Browse => (
				tr!("mint_tool.browse").into_owned(),
				tr!("mint_tool.review").into_owned(),
				Icon::Folder,
			),
			Self::Import => (tr!("mint_library.import").into_owned(), String::new(), Icon::FolderGo),
		};
		picker::Item { label, detail, group: group.into_owned(), icon, current: false }
	}
}

#[derive(Debug)]
pub(super) struct Menu {
	context: Context,
	lib:     Library,
	visible: Vec<usize>,
}

impl Menu {
	fn for_target(context: Context, lib: Library) -> Self {
		let mut visible = lib
			.catalog
			.entries
			.iter()
			.enumerate()
			.filter_map(|(i, e)| lib.visible(e).then_some(i))
			.collect::<Vec<_>>();
		visible.sort_by_cached_key(|&i| {
			let e = &lib.catalog.entries[i];
			(e.scope.is_none(), e.group.to_lowercase(), e.title.to_lowercase())
		});
		Self { context, lib, visible }
	}

	fn scope(&self, entry: &Entry) -> String {
		if entry.scope.is_some() {
			self.lib.project.clone()
		} else {
			tr!("mint_library.global").into_owned()
		}
	}

	pub(super) fn entries(&self) -> impl Iterator<Item = picker::Item> + '_ {
		self
			.visible
			.iter()
			.map(|&i| {
				let e = &self.lib.catalog.entries[i];
				let group = if e.group.is_empty() {
					self.scope(e)
				} else {
					format!("{}    /    {}", self.scope(e), e.group)
				};
				picker::Item {
					label: e.title.clone(),
					detail: e
						.file
						.file_name()
						.unwrap_or_default()
						.to_string_lossy()
						.into_owned(),
					group,
					icon: tern_icons::Icon::Wrench,
					current: false,
				}
			})
			.chain(SOURCES.iter().copied().map(Source::item))
	}

	pub(super) fn select(self: Rc<Self>, app: &mut Tern, index: usize) {
		if !self.context.matches(app) {
			return mint_blocks::error(app, &tr!("core.commands.mint_target_changed"));
		}
		if let Some(i) = self.visible.get(index) {
			let entry = self.lib.catalog.entries[*i].clone();
			self.inspect(app, entry.file.clone(), Some(entry));
			return;
		}
		let Some(&source) = SOURCES.get(index - self.visible.len()) else {
			return;
		};
		match source {
			Source::Preview => preview(
				app,
				self.context.target,
				vec!["--example".into()],
				tr!("core.commands.new_mint_tool_block").into_owned(),
				panels::Placement::new(app, self.context.target),
				None,
			),
			Source::Builder => builder::open(app, self, None),
			Source::Packaged(tool) => self.packaged(app, tool),
			Source::Agent => agent::choose(app, self),
			Source::Browse => self.choose(app, false),
			Source::Import => self.choose(app, true),
		}
	}

	fn packaged(self: Rc<Self>, app: &mut Tern, tool: Builtin) {
		let ctx = self.context.clone();
		work(
			app,
			&ctx,
			move || {
				let file = mint_blocks::bundled(tool.name())?;
				let info = tool.inspect(&file)?;
				Ok((file, info))
			},
			move |app, result| {
				if picker::is_open(app) {
					return;
				}
				match result {
					Ok((file, info)) => dialogs::packaged(app, self, tool, file, info),
					Err(e) => mint_blocks::error(app, &e),
				}
			},
		);
	}

	fn choose(self: Rc<Self>, app: &mut Tern, import: bool) {
		dialogs::source(app, self, import)
	}

	fn from_path(self: Rc<Self>, app: &mut Tern, path: PathBuf, import: bool) {
		if local_json(&path).is_none() {
			return mint_blocks::error(app, &tr!("mint_tool.local"));
		}
		if import {
			self.import(app, path)
		} else {
			let entry = self
				.visible
				.iter()
				.map(|&i| &self.lib.catalog.entries[i])
				.find(|e| e.file == path && e.scope.is_none())
				.cloned();
			self.inspect(app, path, entry);
		}
	}

	fn inspect(self: Rc<Self>, app: &mut Tern, path: PathBuf, saved: Option<Entry>) {
		let file = path.clone();
		let cx = self.context.clone();
		work(
			app,
			&cx,
			move || tools::inspect(&file),
			move |app, info| {
				if picker::is_open(app) {
					return;
				}
				dialogs::inspect(app, self, path, saved, info);
			},
		);
	}

	fn import(self: Rc<Self>, app: &mut Tern, path: PathBuf) {
		let catalog = self.lib.catalog.clone();
		let cx = self.context.clone();
		work(
			app,
			&cx,
			move || Import::review(path, &catalog),
			move |app, result| match result {
				Ok(plan) => dialogs::import(app, self, plan),
				Err(message) => mint_blocks::error(app, &message),
			},
		);
	}
}

/// Settings supplies a revalidated library, never a command line or an
/// execution grant.
pub(super) fn open_library(app: &mut Tern, target: Target, lib: Library, index: Option<usize>) {
	let menu = Rc::new(Menu::for_target(Context::new(app, target), lib));
	if let Some(i) = index {
		if !menu.visible.contains(&i) {
			return mint_blocks::error(app, &tr!("mint_library.changed"));
		}
		let entry = menu.lib.catalog.entries[i].clone();
		menu.inspect(app, entry.file.clone(), Some(entry));
	} else {
		builder::open(app, menu, None);
	}
}

pub(super) fn open(app: &mut Tern, target: Target) {
	let ctx = Context::new(app, target);
	let identity = ctx.project.clone();
	work(
		app,
		&ctx.clone(),
		move || Library::load(identity.as_ref()),
		move |app, result| {
			if picker::is_open(app) {
				return;
			}
			match result {
				Ok(lib) => picker::tools(app, Rc::new(Menu::for_target(ctx, lib))),
				Err(message) => mint_blocks::error(app, &message),
			}
		},
	);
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

fn preview(
	app: &mut Tern,
	target: Target,
	mut args: Vec<String>,
	title: String,
	placement: panels::Placement,
	review: Option<(&str, String)>,
) {
	// Surface runs out of process. Snapshot the window's resolved locale
	// once, without exposing settings or changing the tool's own argv.
	let locale = stencil_i18n::active_locale();
	let language = match (locale.language(), locale.script(), locale.region()) {
		("zh", Some("Hant"), _) | ("zh", None, Some("TW" | "HK" | "MO")) => "zh-Hant",
		("zh", ..) => "zh-Hans",
		_ => "en",
	};
	args.extend(["--ui-language".into(), language.into()]);
	match mint_blocks::surface("mint_tool.py", args) {
		Ok(argv) => {
			let (scope, stamp) = review.map_or(("", None), |(root, stamp)| (root, Some(stamp)));
			let journal = crate::mint_actions::Journal::for_scope(&mut app.ui, scope);
			let observer = crate::mint_actions::Observer::new(journal, stamp);
			placement.open(app, target, argv, title, observer);
		},
		Err(message) => mint_blocks::error(app, &message),
	}
}

fn launch(
	app: &mut Tern,
	menu: Rc<Menu>,
	entry: Entry,
	read_only: bool,
	placement: panels::Placement,
	approval: Option<agent::Approval>,
) {
	let ctx = menu.context.clone();
	let lib = menu.lib.clone();
	let binding = ctx.project.clone();
	let suggested = approval.is_some();
	work(
		app,
		&ctx.clone(),
		move || {
			lib.check(binding.as_ref())?;
			if !lib.visible(&entry) {
				return Err(tr!("mint_library.changed").into_owned());
			}
			let review = tools::inspect(&entry.file)?;
			if review.stamp != entry.stamp || (suggested && lib.reference(&entry, &review).is_none()) {
				return Err(tr!("mint_library.changed").into_owned());
			}
			// Resolve the same canonical scope used by the snippet library on
			// this worker. An invalid project must never fall back to global.
			let scope = entry
				.scope
				.as_ref()
				.map(|scope| crate::mint_store::snippets::project(scope.root()))
				.transpose()?
				.unwrap_or_default();
			Ok((entry, scope))
		},
		move |app, result| {
			if let Some(approval) = approval
				&& !approval.finish(app, result.is_ok())
			{
				return;
			}
			match result {
				Ok((entry, scope)) => {
					let Some(path) = local_json(&entry.file) else {
						return mint_blocks::error(app, &tr!("mint_tool.local"));
					};
					let mut args = vec![
						"--local".into(),
						path.to_string(),
						"--source-stamp".into(),
						entry.stamp.clone(),
					];
					if read_only {
						args.push("--read-only".into())
					}
					if entry.scope.is_some() {
						args.push("--project".into());
					}
					preview(app, ctx.target, args, entry.title, placement, Some((&scope, entry.stamp)))
				},
				Err(e) => mint_blocks::error(app, &e),
			}
		},
	)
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
