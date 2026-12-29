//! Compare two explicitly chosen checkouts without using the active session.
use projects::sync::compare::{self, Baseline, Report};

use super::*;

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
						.scan(doc);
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
	fn scan(&self, doc: &mut Document) {
		// Replace previous results before starting, including for a failed
		// refresh.
		self.show(doc, None);
		let (book, [a, b], next) = ((*self.ui.book).clone(), self.pair.clone(), self.clone());
		job(
			doc,
			self.ui.h,
			move || compare::open(&book, [&a, &b]),
			move |doc, data| {
				next.show(doc, Some(data));
			},
		);
	}

	fn show(&self, doc: &mut Document, data: Option<Report>) {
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
					next.scan(doc)
				});
				let header = node(doc, body, Tag::Div, "pj-lines");
				self.ui.side_label(doc, header, "A", a);
				self.ui.side_label(doc, header, "B", b);
				text(doc, header, "pj-note", &tr!("checkout.snapshot"));
				let Some(data) = data else { return };
				let [left, right] = data.skipped;
				text(
					doc,
					header,
					"pj-note pj-exclusions",
					&tr!("checkout.excluded", left = left, right = right),
				);
				let list = node(doc, body, Tag::Div, "pj-list pj-scroll pj-snapshot");
				if data.rows.is_empty() {
					text(doc, list, "pj-note", &tr!("mint_sync.none"));
				}
				for (path, row) in data.rows {
					let (class, label) = match row.baseline() {
						Baseline::OnlyA => ("pj-only-a", tr!("checkout.only_a")),
						Baseline::OnlyB => ("pj-only-b", tr!("checkout.only_b")),
						Baseline::Same => ("pj-same", tr!("checkout.same")),
						Baseline::Different => ("pj-diverged", tr!("checkout.different")),
						Baseline::Unborn => ("pj-unborn", tr!("checkout.no_base")),
					};
					let line = node(doc, list, Tag::Div, "pj-row pj-comparison");
					doc.add_class(line, class);
					let info = node(doc, line, Tag::Div, "pj-info");
					text(doc, info, "pj-label", &format!("{path}  ·  {label}"));
					for (name, side) in ["A", "B"].into_iter().zip(row.sides) {
						if let Some(side) = side {
							let head = side.head.as_deref().map_or("—", |h| &h[..12]);
							let summary =
								tr!("checkout.edits", tracked = side.tracked, new = side.untracked);
							text(doc, info, "pj-path", &format!("{name}   {head}  ·  {summary}"));
						}
					}
					if let Some(path) = row.example {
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
}
