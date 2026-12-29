//! Compare two explicitly chosen checkouts without using the active session.
use projects::sync::compare::{
	self, Baseline, Difference, Edit, Outcome, Relation, Report, Status, Tracking,
};

const PAGE: usize = 24;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
	Repos,
	Files,
	Shared,
}

impl Picker {
	pub(super) fn choose_side(
		&self,
		doc: &mut Document,
		base: &Project,
		target: Option<Identity>,
		first: Option<&Project>,
	) {
		self.sync_page(doc, &tr!("checkout.compare"), |doc, body| {
			let bar = node(doc, body, Tag::Div, "pj-bar");
			let (ui, b, t) = (self.clone(), base.clone(), target.clone());
			let second = first.is_some();
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				if second {
					ui.choose_side(doc, &b, t.clone(), None)
				} else {
					ui.copies(doc, &b, t.clone())
				}
			});
			text(doc, bar, "pj-label", &base.name);
			if let Some(p) = first {
				self.side_label(doc, body, "A", p);
				text(doc, body, "pj-label", &tr!("checkout.choose_b"));
			} else {
				text(doc, body, "pj-label", &tr!("checkout.choose_a"));
			}
			let list = node(doc, body, Tag::Div, "pj-list pj-scroll");
			let owner = Rc::new(base.clone());
			let chosen = first.cloned().map(Rc::new);
			for p in self.book.copies(base).filter(|p| Some(*p) != first) {
				let row = node(doc, list, Tag::Button, "pj-project pj-side");
				let info = node(doc, row, Tag::Div, "pj-info");
				text(doc, info, "pj-label", &self.copy_name(p));
				text(doc, info, "pj-path", &p.root.display().to_string());
				let (ui, b, t, a, item) =
					(self.clone(), owner.clone(), target.clone(), chosen.clone(), p.clone());
				doc.on_event(row, EventKind::Click, move |doc, _| {
					if let Some(a) = &a {
						Comparison {
							ui:     ui.clone(),
							target: t.clone(),
							pair:   [(**a).clone(), item.clone()],
						}
						.scan(doc, Tab::Repos);
					} else {
						ui.choose_side(doc, &b, t.clone(), Some(&item));
					}
				});
			}
			text(doc, body, "pj-note", &tr!("checkout.local_scan"));
		});
	}

	fn side_label(&self, doc: &mut Document, body: NodeId, side: &str, p: &Project) {
		text(doc, body, "pj-path", &format!("{side}   {} · {}", self.copy_name(p), p.root.display()));
	}
}

#[derive(Clone)]
struct Comparison {
	ui:     Picker,
	target: Option<Identity>,
	pair:   [Project; 2],
}

impl Comparison {
	fn scan(&self, doc: &mut Document, tab: Tab) {
		// Replace previous results before starting, including for a failed
		// refresh.
		self.show(doc, None, tab, 0);
		let (book, [a, b], next) = ((*self.ui.book).clone(), self.pair.clone(), self.clone());
		job(
			doc,
			self.ui.h,
			move || compare::open(&book, [&a, &b]),
			move |doc, data| {
				next.show(doc, Some(Rc::new(data)), tab, 0);
			},
		);
	}

	fn show(&self, doc: &mut Document, data: Option<Rc<Report>>, tab: Tab, start: usize) {
		let [a, b] = &self.pair;
		let base = self.ui.book.owner(a);
		self
			.ui
			.sync_page(doc, &tr!("checkout.compare"), |doc, body| {
				let bar = node(doc, body, Tag::Div, "pj-bar");
				let (ui, t, owner) = (self.ui.clone(), self.target.clone(), base.clone());
				button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
					ui.copies(doc, &owner, t.clone())
				});
				let (ui, t, owner) = (self.ui.clone(), self.target.clone(), base.clone());
				button(doc, bar, "pj-reselect", &tr!("checkout.reselect"), move |doc| {
					ui.choose_side(doc, &owner, t.clone(), None)
				});
				let next = self.clone();
				button(doc, bar, "pj-compare-refresh", &tr!("mint_sync.rescan"), move |doc| {
					next.scan(doc, tab)
				});
				let header = node(doc, body, Tag::Div, "pj-lines");
				self.ui.side_label(doc, header, "A", a);
				self.ui.side_label(doc, header, "B", b);
				let scope = match tab {
					Tab::Repos => tr!("checkout.snapshot"),
					Tab::Files => tr!("checkout.disk_scope"),
					Tab::Shared => tr!("checkout.shared_scope"),
				};
				text(doc, header, "pj-note", &scope);
				let Some(data) = data else { return };
				let [left, right] = data.skipped;
				text(
					doc,
					header,
					"pj-note pj-exclusions",
					&tr!("checkout.excluded", left = left, right = right),
				);
				let tabs = node(doc, body, Tag::Div, "pj-bar");
				for (target, class, label, n) in [
					(Tab::Repos, "pj-basis", tr!("checkout.commits"), data.rows.len()),
					(Tab::Files, "pj-bytes", tr!("checkout.disk"), data.changes.total),
					(Tab::Shared, "pj-shared", tr!("checkout.shared"), data.shared.len()),
				] {
					let (next, view) = (self.clone(), data.clone());
					let button = button(doc, tabs, class, &format!("{label} · {n}"), move |doc| {
						next.show(doc, Some(view.clone()), target, 0)
					});
					let selected = tab == target;
					doc.add_class(button, "pj-target");
					doc.toggle_class(button, "on", selected);
					doc.set_attr(button, "aria-pressed", selected.to_string());
				}
				let list = node(doc, body, Tag::Div, "pj-list pj-scroll pj-snapshot");
				let shown = match tab {
					Tab::Shared => Some(shared(doc, list, &data, start)),
					Tab::Files => Some(files(doc, list, &data, start)),
					Tab::Repos => None,
				};
				if let Some(shown) = shown {
					self.pages(doc, body, &data, tab, start, shown);
					return;
				}
				if data.rows.is_empty() {
					text(doc, list, "pj-note", &tr!("mint_sync.none"));
				}
				for (path, row) in &data.rows {
					let (class, label) = baseline(row.baseline());
					let line = node(doc, list, Tag::Div, "pj-row pj-comparison");
					doc.add_class(line, class);
					let info = node(doc, line, Tag::Div, "pj-info");
					text(doc, info, "pj-label", &format!("{path}  ·  {label}"));
					if let Some(relation) = row.relation {
						let (class, detail) = match relation {
							Relation::AContainsB => ("pj-in-a", tr!("checkout.in_a")),
							Relation::BContainsA => ("pj-in-b", tr!("checkout.in_b")),
							Relation::Fork => ("pj-fork", tr!("checkout.fork")),
							Relation::Separate => ("pj-separate", tr!("checkout.separate")),
							Relation::Unknown => ("pj-incomplete", tr!("checkout.incomplete")),
						};
						let line = text(doc, info, "pj-value pj-ancestry", &detail);
						doc.add_class(line, class);
					}
					for (name, side) in ["A", "B"].into_iter().zip(&row.sides) {
						if let Some(side) = side {
							let head = side.head.as_deref().map_or("—", |h| &h[..12]);
							let summary =
								tr!("checkout.edits", tracked = side.tracked, new = side.untracked);
							text(doc, info, "pj-path", &format!("{name}   {head}  ·  {summary}"));
							tracking(doc, info, &side.tracking);
						}
					}
					if let Some(path) = row.example.as_deref() {
						text(
							doc,
							info,
							"pj-value pj-overlap",
							&tr!("checkout.both", n = row.overlap, path = path),
						);
					}
				}
			});
	}

	fn pages(
		&self,
		doc: &mut Document,
		body: NodeId,
		report: &Rc<Report>,
		tab: Tab,
		start: usize,
		shown: usize,
	) {
		if shown <= PAGE {
			return;
		}
		let bar = node(doc, body, Tag::Div, "pj-bar");
		if start > 0 {
			let (next, view) = (self.clone(), report.clone());
			button(doc, bar, "pj-prev", &tr!("mint_sync.prev"), move |doc| {
				next.show(doc, Some(view.clone()), tab, start - PAGE)
			});
		}
		text(doc, bar, "pj-note", &format!("{} / {}", start / PAGE + 1, shown.div_ceil(PAGE)));
		if start + PAGE < shown {
			let (next, view) = (self.clone(), report.clone());
			button(doc, bar, "pj-next", &tr!("mint_sync.next"), move |doc| {
				next.show(doc, Some(view.clone()), tab, start + PAGE)
			});
		}
	}
}

fn baseline(value: Baseline) -> (&'static str, std::borrow::Cow<'static, str>) {
	match value {
		Baseline::OnlyA => ("pj-only-a", tr!("checkout.only_a")),
		Baseline::OnlyB => ("pj-only-b", tr!("checkout.only_b")),
		Baseline::Same => ("pj-same", tr!("checkout.same")),
		Baseline::Different => ("pj-diverged", tr!("checkout.different")),
		Baseline::Unborn => ("pj-unborn", tr!("checkout.no_base")),
	}
}

fn files(doc: &mut Document, list: NodeId, report: &Report, start: usize) -> usize {
	let changes = &report.changes;
	let shown = changes.files.len();
	if changes.total == 0 {
		text(doc, list, "pj-note", &tr!("checkout.no_difference"));
	}
	if changes.total > shown {
		text(doc, list, "pj-note", &tr!("checkout.first_files", n = shown));
	}
	for file in changes.files.iter().skip(start).take(PAGE) {
		let (class, label) = match file.kind {
			Difference::Bytes => ("pj-content", tr!("checkout.bytes")),
			Difference::OnlyA => ("pj-file-a", tr!("checkout.only_a")),
			Difference::OnlyB => ("pj-file-b", tr!("checkout.only_b")),
		};
		let row = node(doc, list, Tag::Div, "pj-row pj-file");
		doc.add_class(row, class);
		let info = node(doc, row, Tag::Div, "pj-info");
		text(doc, info, "pj-label", &file.path);
		text(doc, info, "pj-note", &format!("{label} · {}", file.repo));
	}
	shown
}

fn edit(side: Edit) -> String {
	let mut labels = Vec::new();
	if side.staged {
		labels.push(tr!("mint_sync.staged"));
	}
	if side.modified {
		labels.push(tr!("mint_sync.modified"));
	}
	if side.untracked {
		labels.push(tr!("mint_sync.untracked"));
	}
	if side.mode {
		labels.push(tr!("checkout.mode"));
	}
	labels.join(" + ")
}

fn shared(doc: &mut Document, list: NodeId, report: &Report, start: usize) -> usize {
	if report.shared.is_empty() {
		text(doc, list, "pj-note pj-no-shared", &tr!("checkout.no_shared"));
	}
	for item in report.shared.iter().skip(start).take(PAGE) {
		let (class, outcome) = match item.result {
			Outcome::DeletedA => ("pj-deleted-a", tr!("checkout.deleted_a")),
			Outcome::DeletedB => ("pj-deleted-b", tr!("checkout.deleted_b")),
			Outcome::Different => ("pj-different", tr!("checkout.bytes")),
			Outcome::BothDeleted => ("pj-deleted-both", tr!("checkout.deleted_both")),
			Outcome::EqualBytes => ("pj-equal", tr!("checkout.equal_bytes")),
			Outcome::Unknown => ("pj-unverified", tr!("checkout.unverified")),
		};
		let row = node(doc, list, Tag::Div, "pj-row pj-shared-file");
		doc.add_class(row, class);
		let info = node(doc, row, Tag::Div, "pj-info");
		let (_, head) = baseline(report.rows[&item.repo].baseline());
		let [a, b] = item.edits.map(edit);
		text(doc, info, "pj-label", &item.path);
		text(doc, info, "pj-value", &format!("{outcome} · {head} · {}", item.repo));
		text(doc, info, "pj-note", &format!("A   {a}   ·   B   {b}"));
	}
	report.shared.len()
}

fn tracking(doc: &mut Document, info: NodeId, track: &Tracking) {
	let (class, label) = match track.status {
		Status::Shallow => ("pj-shallow", tr!("checkout.shallow").into_owned()),
		Status::Detached => ("pj-detached", tr!("checkout.detached").into_owned()),
		Status::Unborn => ("pj-new", tr!("checkout.no_base").into_owned()),
		Status::Unknown => ("pj-unknown", tr!("checkout.unknown").into_owned()),
		Status::Missing => ("pj-missing", tr!("checkout.unavailable").into_owned()),
		Status::Unconfigured => ("pj-unconfigured", tr!("checkout.unconfigured").into_owned()),
		Status::Counts { ahead: 0, behind: 0 } => ("pj-even", tr!("checkout.even").into_owned()),
		Status::Counts { ahead, behind: 0 } => ("pj-ahead", tr!("checkout.ahead", n = ahead)),
		Status::Counts { ahead: 0, behind } => ("pj-behind", tr!("checkout.behind", n = behind)),
		Status::Counts { ahead, behind } => {
			("pj-split", tr!("checkout.split", ahead = ahead, behind = behind))
		},
	};
	let mut line = track.branch.clone().unwrap_or_default();
	if let Some(name) = &track.upstream {
		line.push_str(&format!(" ↔ {name}"));
	}
	if !line.is_empty() {
		line.push_str(" · ");
	}
	line.push_str(&label);
	if track.excluded {
		line.push_str(&format!(" · {}", tr!("checkout.no_fetch")));
	}
	let status = text(doc, info, "pj-path pj-tracking", &line);
	doc.add_class(status, class);
}
