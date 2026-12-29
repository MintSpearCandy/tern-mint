//! Review a change package for the active, explicitly bound checkout.
use std::sync::Arc;

use projects::sync::{Change, Delta, Origin, Package, Preview, Ranges};

use super::*;

mod history;
mod remote;

const PAGE: usize = 24;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
	Changes,
	Repos,
	Skipped,
}

#[derive(Clone)]
struct Browser {
	ranges:  Ranges,
	ui:      Picker,
	preview: Arc<Preview>,
	chosen:  Rc<RefCell<BTreeSet<usize>>>,
}

fn row(doc: &mut Document, parent: NodeId, item: &Change, full: bool) {
	let info = node(doc, parent, Tag::Div, "pj-info");
	text(doc, info, "pj-label", &item.path);
	let mut labels = Vec::new();
	if let Some(origin) = item.origin {
		labels.push(match origin {
			Origin::Commit => tr!("mint_sync.origin_commit"),
			Origin::Disk => tr!("mint_sync.origin_disk"),
			Origin::Overlay => tr!("mint_sync.origin_overlay"),
		});
	}
	if item.staged {
		labels.push(tr!("mint_sync.staged"));
	}
	if item.modified {
		labels.push(tr!("mint_sync.modified"));
	}
	if item.untracked {
		labels.push(tr!("mint_sync.untracked"));
	}
	if item.deleted {
		labels.push(tr!("mint_sync.deleted"));
	}
	let mut summary = labels.join(" · ");
	if let Some(sha) = &item.sha256 {
		summary.push_str(&format!(" · {} B", item.bytes));
		if !full {
			summary.push_str(&format!(" · SHA-256 {}", &sha[..12]));
		}
	}
	text(doc, info, "pj-note", &summary);
	if full && let Some(sha) = &item.sha256 {
		text(doc, info, "pj-path", &format!("SHA-256 {sha}"));
	}
}

impl Picker {
	pub(super) fn sync_page(
		&self,
		doc: &mut Document,
		title: &str,
		body: impl FnOnce(&mut Document, NodeId),
	) {
		self.page(doc, title, body);
		doc.add_class(self.h.card, "pj-sync");
	}

	pub(super) fn package_button(&self, doc: &mut Document, actions: NodeId, p: &Project) {
		if self.book.bound(&self.current) != Some(p) {
			return;
		}
		let ui = self.clone();
		button(doc, actions, "pj-package", &tr!("mint_sync.title"), move |doc| ui.scan(doc));
	}

	fn scan(&self, doc: &mut Document) {
		let ui = self.clone();
		defer(doc, move |app| {
			if !ui.h.is_open(&app.ui) {
				return;
			}
			if !ui.valid(app) || ui.current.locked {
				ui.h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			let (book, current) = ((*ui.book).clone(), ui.current.clone());
			job(
				&mut app.ui,
				ui.h,
				move || Preview::open(&book, &current),
				move |doc, preview| {
					Browser {
						ranges: Ranges::new(),
						ui,
						preview: Arc::new(preview),
						chosen: Rc::default(),
					}
					.show(doc, Tab::Changes, 0);
				},
			);
		});
	}
}

fn page_toggle_label(chosen: &BTreeSet<usize>, start: usize, end: usize) -> String {
	if (start..end).all(|i| chosen.contains(&i)) {
		tr!("mint_sync.clear_page").into_owned()
	} else {
		tr!("mint_sync.select_page").into_owned()
	}
}

fn toggle_page(chosen: &mut BTreeSet<usize>, start: usize, end: usize) {
	if (start..end).all(|i| chosen.contains(&i)) {
		chosen.retain(|i| !(start..end).contains(i));
	} else {
		chosen.extend(start..end);
	}
}

impl Browser {
	fn show(&self, doc: &mut Document, tab: Tab, start: usize) {
		let p = &self.preview;
		self
			.ui
			.sync_page(doc, &tr!("mint_sync.title"), |doc, body| {
				let bar = node(doc, body, Tag::Div, "pj-bar");
				self.ui.back(doc, bar, Some(&p.project));
				let ui = self.ui.clone();
				button(doc, bar, "pj-rescan", &tr!("mint_sync.rescan"), move |doc| ui.scan(doc));
				text(doc, bar, "pj-path", &p.project.root.display().to_string());
				if self.ranges.is_empty() {
					text(doc, body, "pj-note", &tr!("mint_sync.hint"));
				} else {
					text(doc, body, "pj-note", &tr!("mint_sync.ranges", n = self.ranges.len()));
				}
				let tabs = node(doc, body, Tag::Div, "pj-bar");
				let mut total = 0;
				for (mode, class, label, count) in [
					(Tab::Changes, "pj-changes", tr!("mint_sync.changes"), p.changes.len()),
					(Tab::Repos, "pj-repositories", tr!("mint_sync.repositories"), p.repos.len()),
					(Tab::Skipped, "pj-skipped", tr!("mint_sync.skipped"), p.skipped.len()),
				] {
					let next = self.clone();
					let b = button(doc, tabs, class, &format!("{label} · {count}"), move |doc| {
						next.show(doc, mode, 0)
					});
					doc.add_class(b, "pj-target");
					doc.toggle_class(b, "on", mode == tab);
					doc.set_attr(b, "aria-pressed", (mode == tab).to_string());
					if mode == tab {
						total = count;
					}
				}
				let end = total.min(start + PAGE);
				let toggle = (tab == Tab::Changes && end > start).then(|| {
					let next = self.clone();
					let label = page_toggle_label(&self.chosen.borrow(), start, end);
					button(doc, tabs, "pj-select-page ghost", &label, move |doc| {
						toggle_page(&mut next.chosen.borrow_mut(), start, end);
						next.show(doc, tab, start);
					})
				});
				let list = node(doc, body, Tag::Div, "pj-list pj-snapshot pj-scroll");
				let controls = node(doc, body, Tag::Div, "pj-bar");
				if total > PAGE {
					if start > 0 {
						let back = self.clone();
						button(doc, controls, "pj-prev", &tr!("mint_sync.prev"), move |doc| {
							back.show(doc, tab, start - PAGE)
						});
					}
					text(
						doc,
						controls,
						"pj-note",
						&format!("{} / {}", start / PAGE + 1, total.div_ceil(PAGE)),
					);
					if start + PAGE < total {
						let next = self.clone();
						button(doc, controls, "pj-next", &tr!("mint_sync.next"), move |doc| {
							next.show(doc, tab, start + PAGE)
						});
					}
				}
				let selected = text(
					doc,
					controls,
					"pj-note",
					&tr!("mint_sync.selected", n = self.chosen.borrow().len()),
				);
				if !p.changes.is_empty() || !self.ranges.is_empty() {
					let next = self.clone();
					button(doc, controls, "pj-plan accent", &tr!("mint_sync.review"), move |doc| {
						let result = if next.ranges.is_empty() {
							next.preview.plan(&next.chosen.borrow())
						} else {
							next.preview.plan_with(&next.chosen.borrow(), &next.ranges)
						};
						match result {
							Ok(plan) => next.review(doc, plan),
							Err(e) => next.ui.h.set_error(doc, Some(&e)),
						}
					});
				}
				if total == 0 {
					text(doc, list, "pj-note", &tr!("mint_sync.no_items"));
				}
				let mut repo = None;
				for i in start..end {
					match tab {
						Tab::Repos => self.repository(doc, list, i, start),
						Tab::Skipped => {
							let (path, why) = &p.skipped[i];
							let line = node(doc, list, Tag::Div, "pj-row");
							let info = node(doc, line, Tag::Div, "pj-info");
							text(doc, info, "pj-value", path);
							text(doc, info, "pj-note", why);
						},
						Tab::Changes => {
							let item = &p.changes[i];
							if repo != Some(item.repo) {
								repo = Some(item.repo);
								let r = &p.repos[item.repo];
								text(
									doc,
									list,
									"pj-label pj-repo",
									&format!(
										"{} · HEAD {}",
										r.path,
										r.head.as_ref().map_or("—", |id| &id[..12])
									),
								);
							}
							let line = node(doc, list, Tag::Div, "pj-row");
							let check = Checkbox::<()>::default()
								.checked(self.chosen.borrow().contains(&i))
								.aria_label(item.path.clone())
								.render(doc, line);
							doc.add_classes(check.root, "pj-import-check pj-pick-change");
							let chosen = self.chosen.clone();
							doc.on_action::<CheckAction>(check.root, move |doc, a| {
								let CheckAction::Changed(yes) = *a;
								let mut set = chosen.borrow_mut();
								if yes {
									set.insert(i);
								} else {
									set.remove(&i);
								}
								doc.set_text(
									doc.children(selected)[0],
									&tr!("mint_sync.selected", n = set.len()),
								);
								if let Some(toggle) = toggle {
									doc.set_text(
										doc.children(toggle)[0],
										&page_toggle_label(&set, start, end),
									);
								}
								true
							});
							row(doc, line, item, false);
						},
					}
				}
			});
	}

	fn review(&self, doc: &mut Document, package: Package) {
		self
			.ui
			.sync_page(doc, &tr!("mint_sync.review"), |doc, body| {
				let p = &self.preview;
				text(doc, body, "pj-path", &p.project.root.display().to_string());
				if package.ranges.is_empty() {
					text(doc, body, "pj-note", &tr!("mint_sync.notice"));
				} else {
					text(doc, body, "pj-note", &tr!("mint_sync.range_hint"));
				}
				let list = node(doc, body, Tag::Div, "pj-list pj-snapshot pj-scroll");
				for (&seq, d) in &package.ranges {
					text(doc, list, "pj-label", &p.repos[seq].path);
					text(doc, list, "pj-value", &format!("{}\nHEAD · {}", history::summary(d), d.head));
				}
				for item in package.files.iter() {
					let line = node(doc, list, Tag::Div, "pj-row");
					row(doc, line, item, true);
				}
				text(
					doc,
					body,
					"pj-label",
					&tr!("mint_sync.size", n = package.files.len(), bytes = package.size),
				);
				text(doc, body, "pj-path pj-destination", &p.destination.display().to_string());
				let bar = node(doc, body, Tag::Div, "pj-bar");
				let back = self.clone();
				button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
					back.show(doc, Tab::Changes, 0)
				});
				let other = self.clone();
				let copy = package.clone();
				button(doc, bar, "pj-remote", &tr!("mint_build.title"), move |doc| {
					other.remote(doc, copy.clone())
				});
				let next = self.clone();
				button(doc, bar, "pj-export accent", &tr!("mint_sync.export"), move |doc| {
					next.save(doc, package.clone())
				});
			});
	}

	fn save(&self, doc: &mut Document, package: Package) {
		let this = self.clone();
		defer(doc, move |app| {
			let ui = this.ui;
			if !ui.h.is_open(&app.ui) {
				return;
			}
			if !ui.valid(app)
				|| ui.current.locked
				|| ui.book.bound(&ui.current) != Some(&this.preview.project)
			{
				ui.h.set_error(&mut app.ui, Some(&projects::stale()));
				return;
			}
			let count = package.files.len();
			let (book, current, size) = ((*ui.book).clone(), ui.current.clone(), package.size);
			job(
				&mut app.ui,
				ui.h,
				move || package.save(&book, &current),
				move |doc, ()| {
					ui.page(doc, &tr!("mint_sync.done"), |doc, body| {
						text(doc, body, "pj-label", &tr!("mint_sync.size", n = count, bytes = size));
						text(
							doc,
							body,
							"pj-path pj-saved",
							&this.preview.destination.display().to_string(),
						);
						ui.back(doc, body, Some(&this.preview.project));
					});
				},
			);
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn remote_build_page_selection_keeps_other_pages_and_bounds() {
		let mut chosen = BTreeSet::from([3, PAGE, PAGE + 3, PAGE * 2]);
		toggle_page(&mut chosen, PAGE, PAGE * 2);
		assert_eq!(chosen.len(), PAGE + 2);
		toggle_page(&mut chosen, PAGE, PAGE * 2);
		assert_eq!(chosen, BTreeSet::from([3, PAGE * 2]));
		toggle_page(&mut chosen, PAGE * 2, PAGE * 2 + 2);
		assert_eq!(chosen, BTreeSet::from([3, PAGE * 2, PAGE * 2 + 1]));
	}
}
