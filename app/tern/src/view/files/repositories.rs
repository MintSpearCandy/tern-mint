//! The local Files folder's repository menu. Only opening or pinning a folder
//! starts automatic discovery. A shell changing directory must not start scans.

use std::{
	collections::{BTreeMap, BTreeSet},
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_git::repos::Place;
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_vcs::{
	WorktreeSummary,
	git::{GitRepo, checkouts},
};
use tern_icons::Icon;

use super::{Tern, ops};
use crate::{
	session::hosts,
	view::git::{self, pathpick},
};

#[derive(Default)]
pub(super) struct State {
	folder:   Option<PathBuf>,
	reading:  Option<Arc<()>>,
	snapshot: Snapshot,
	// Keep approvals when switching between pinned tabs in this window.
	known:    BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

#[derive(Default)]
struct Snapshot {
	rows:       Vec<(PathBuf, Option<WorktreeSummary>)>,
	incomplete: bool,
}

fn folder(app: &Tern) -> Option<&Path> {
	let key = &app.session.files.root()?.key;
	(key.host == hosts::LOCAL).then_some(key.path.as_path())
}

pub(super) fn follow(app: &mut Tern) {
	let here = folder(app);
	if app.tree.repositories.folder.as_deref() == here && here.is_some() {
		return;
	}
	if app.tree.repositories.folder.is_some() {
		pathpick::cancel_local(&mut app.ui, app.tree.root);
		app.tree.repositories.reading = None;
		app.tree.repositories.folder = None;
		app.tree.repositories.snapshot = Snapshot::default();
	}
	if let Some(tab) = app.session.tab()
		&& let Some(key) = app.session.files.pins.get(&tab.id)
		&& key.host == hosts::LOCAL
		&& key.path.parent().is_some()
		&& folder(app) == Some(key.path.as_path())
	{
		start(app, false);
	}
}

fn start(app: &mut Tern, notify: bool) {
	let Some(dir) = folder(app).map(Path::to_owned) else {
		return;
	};
	let state = &mut app.tree.repositories;
	state.folder = Some(dir.clone());
	let token = Arc::new(());
	let live = Arc::downgrade(&token);
	state.reading = Some(token);
	let result = pathpick::read_local(
		&mut app.ui,
		app.tree.root,
		move || {
			let cancelled = || live.strong_count() == 0;
			let result = checkouts::discover(&dir, cancelled).map(|found| {
				let found = found?;
				let mut rows = Vec::new();
				for path in found.roots {
					if cancelled() {
						return None;
					}
					let summary = GitRepo::discover(&path)
						.ok()
						.flatten()
						.filter(|repo| repo.root() == path)
						.and_then(|repo| repo.summary().ok());
					rows.push((path, summary));
				}
				Some(Snapshot { rows, incomplete: found.incomplete })
			});
			(dir, result, notify)
		},
		|app, _, (dir, result, notify)| {
			let state = &mut app.tree.repositories;
			state.reading = None;
			if state.folder.as_ref() != Some(&dir) {
				return;
			}
			match result {
				Ok(Some(snapshot)) => {
					let known = state
						.known
						.entry(dir.clone())
						.or_insert_with(|| snapshot.rows.iter().map(|(path, _)| path.clone()).collect());
					let new = snapshot
						.rows
						.iter()
						.filter(|(path, _)| !known.contains(path))
						.count();
					state.snapshot = snapshot;
					if notify || new > 0 {
						let (label, count) = if new > 0 {
							(tr!("git.checkouts.new"), new)
						} else {
							(tr!("git.checkouts.title"), state.snapshot.rows.len())
						};
						stencil_kit::toast(
							&mut app.ui,
							&format!("{label} · {count}"),
							&dir.to_string_lossy(),
						);
					}
				},
				Ok(None) => {},
				Err(err) => {
					state.snapshot = Snapshot { incomplete: true, ..Snapshot::default() };
					ops::toast(app, &tr!("git.checkouts.incomplete"), &err.to_string(), true, false);
				},
			}
		},
	);
	if let Err(err) = result {
		app.tree.repositories.reading = None;
		app.tree.repositories.snapshot.incomplete = true;
		ops::toast(app, &tr!("git.checkouts.incomplete"), &err.to_string(), true, false);
	}
}

fn description(status: &WorktreeSummary) -> String {
	use std::fmt::Write as _;
	let mut text = status.branch.clone().unwrap_or_else(|| {
		status
			.commit
			.as_deref()
			.unwrap_or_default()
			.chars()
			.take(8)
			.collect()
	});
	for (label, count) in [
		("S", status.staged),
		("M", status.modified),
		("?", status.untracked),
		("!", status.conflicted),
	] {
		if count > 0 {
			let _ = write!(text, " {label}{count}");
		}
	}
	text
}

pub(super) fn menu(app: &Tern) -> Option<MenuItem> {
	let dir = folder(app)?;
	let state = &app.tree.repositories;
	if state.folder.as_deref() != Some(dir) {
		return Some(
			MenuItem::new(tr!("git.checkouts.scan"))
				.lead(Icon::Branch)
				.on_click(|doc| crate::view::defer(doc, |app| start(app, true))),
		);
	}
	if state.reading.is_some() {
		return Some(
			MenuItem::new(tr!("git.checkouts.scanning"))
				.lead(Icon::Branch)
				.disabled(true),
		);
	}
	let mut items = Vec::new();
	let mut pending = Vec::new();
	for (path, status) in &state.snapshot.rows {
		let label = if path == dir {
			path
				.file_name()
				.unwrap_or(path.as_os_str())
				.to_string_lossy()
		} else {
			path.strip_prefix(dir).unwrap_or(path).to_string_lossy()
		};
		let detail = status
			.as_ref()
			.map_or_else(|| tr!("git.checkouts.unavailable").into_owned(), description);
		let item = MenuItem::new(label.into_owned())
			.sub(detail)
			.disabled(status.is_none());
		if !state
			.known
			.get(dir)
			.is_some_and(|known| known.contains(path))
		{
			pending.push(item.disabled(true));
			continue;
		}
		let target = Place::local(path.clone());
		let active =
			git::block_for(app, &target).is_some_and(|id| app.session.focus_id() == Some(id));
		items.push(item.checked(active).on_click(move |doc| {
			let target = target.clone();
			crate::view::defer(doc, move |app| {
				if let Some(id) = git::block_for(app, &target) {
					app.session.focus(id);
				} else {
					app.session.open_git(target);
				}
				app.render();
			});
		}));
	}
	if !pending.is_empty() {
		items.push(MenuItem::section(tr!("git.checkouts.new")));
		items.extend(pending);
		let folder = dir.to_owned();
		items.push(MenuItem::new(tr!("git.checkouts.accept")).on_click(move |doc| {
			let folder = folder.clone();
			crate::view::defer(doc, move |app| {
				let state = &mut app.tree.repositories;
				if state.folder.as_ref() == Some(&folder) {
					state
						.known
						.entry(folder)
						.or_default()
						.extend(state.snapshot.rows.iter().map(|(p, _)| p.clone()));
				}
			});
		}));
	}
	if state.snapshot.incomplete {
		items.push(MenuItem::new(tr!("git.checkouts.incomplete")).disabled(true));
	} else if items.is_empty() {
		items.push(MenuItem::new(tr!("git.checkouts.empty")).disabled(true));
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(tr!("files_carly.explorer.refresh"))
			.lead(Icon::Refresh)
			.on_click(|doc| crate::view::defer(doc, |app| start(app, true))),
	);
	Some(MenuItem::submenu(tr!("git.checkouts.title"), items).lead(Icon::Branch))
}
