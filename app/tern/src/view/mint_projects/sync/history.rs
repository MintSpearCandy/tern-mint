//! The ancestor picker is local, per checkout and per review. No host is
//! contacted and a range never becomes part of a saved build environment.
use super::*;

impl Browser {
	fn read_history<T: Send + 'static>(
		&self,
		doc: &mut Document,
		read: impl FnOnce(&Preview) -> Result<T, String> + Send + 'static,
		done: impl FnOnce(&mut Document, T) + 'static,
	) {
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
			let book = (*ui.book).clone();
			job(
				&mut app.ui,
				ui.h,
				move || {
					book.verify()?;
					book.verify_root(&this.preview.project)?;
					let result = read(&this.preview)?;
					book.verify()?;
					Ok(result)
				},
				done,
			)
		});
	}

	pub(super) fn repository(&self, doc: &mut Document, list: NodeId, seq: usize, start: usize) {
		let item = &self.preview.repos[seq];
		let line = node(doc, list, Tag::Div, "pj-row");
		let info = node(doc, line, Tag::Div, "pj-info");
		text(doc, info, "pj-label", &item.path);
		text(doc, info, "pj-note", &format!("HEAD · {}", item.head.as_deref().unwrap_or("—")));
		if let Some(d) = self.ranges.get(&seq) {
			text(doc, info, "pj-value", &summary(d));
			let mut next = self.clone();
			next.ranges.remove(&seq);
			button(
				doc,
				line,
				&format!("pj-reset-range pj-reset-range-{seq}"),
				&tr!("mint_sync.reset_range"),
				move |doc| next.show(doc, Tab::Repos, start),
			);
		} else if item.head.is_some() {
			let next = self.clone();
			button(
				doc,
				line,
				&format!("pj-history pj-history-{seq}"),
				&tr!("mint_sync.older"),
				move |doc| {
					let ui = next.clone();
					next.read_history(
						doc,
						move |p| p.ancestors(seq),
						move |doc, items| {
							ui.bases(doc, seq, start, items);
						},
					);
				},
			);
		}
	}

	fn bases(&self, doc: &mut Document, seq: usize, start: usize, items: Vec<String>) {
		let repo = &self.preview.repos[seq];
		self
			.ui
			.sync_page(doc, &tr!("mint_sync.older"), |doc, body| {
				text(doc, body, "pj-path", &self.preview.project.root.display().to_string());
				text(
					doc,
					body,
					"pj-label",
					&format!("{} · HEAD {}", repo.path, repo.head.as_deref().unwrap_or("—")),
				);
				text(doc, body, "pj-note", &tr!("mint_sync.ancestor_hint"));
				let list = node(doc, body, Tag::Div, "pj-list pj-snapshot pj-scroll");
				for (i, id) in items.iter().enumerate() {
					let n = i + 1;
					let line = node(doc, list, Tag::Div, "pj-row");
					let info = node(doc, line, Tag::Div, "pj-info");
					text(doc, info, "pj-label", &tr!("mint_sync.previous", n = n));
					text(doc, info, "pj-path", id);
					let next = self.clone();
					let base = id.clone();
					let items = items.clone();
					button(
						doc,
						line,
						&format!("pj-ancestor pj-ancestor-{n}"),
						&tr!("mint_sync.compare"),
						move |doc| {
							let (ui, id, back) = (next.clone(), base.clone(), items.clone());
							next.read_history(
								doc,
								move |p| p.delta(seq, n, &id),
								move |doc, delta| ui.net(doc, seq, start, back, Arc::new(delta)),
							);
						},
					);
				}
				let back = self.clone();
				button(doc, body, "pj-back ghost", &tr!("projects.back"), move |doc| {
					back.show(doc, Tab::Repos, start)
				});
			});
	}

	fn net(
		&self,
		doc: &mut Document,
		seq: usize,
		start: usize,
		items: Vec<String>,
		delta: Arc<Delta>,
	) {
		self.ui.sync_page(doc, &tr!("mint_sync.net"), |doc, body| {
			text(doc, body, "pj-label", &self.preview.repos[seq].path);
			text(doc, body, "pj-path", &format!("{}\nHEAD · {}", summary(&delta), delta.head));
			text(doc, body, "pj-note", &tr!("mint_sync.range_hint"));
			let list = node(doc, body, Tag::Div, "pj-list pj-snapshot pj-scroll");
			for item in &delta.files {
				let line = node(doc, list, Tag::Div, "pj-row");
				row(doc, line, item, true);
			}
			let bar = node(doc, body, Tag::Div, "pj-bar pj-commit");
			let back = self.clone();
			button(doc, bar, "pj-back ghost", &tr!("projects.back"), move |doc| {
				back.bases(doc, seq, start, items.clone())
			});
			let mut next = self.clone();
			next.ranges.insert(seq, delta);
			button(doc, bar, "pj-include-range accent", &tr!("mint_sync.include_range"), move |doc| {
				next.show(doc, Tab::Repos, start)
			});
		});
	}
}

pub(super) fn summary(d: &Delta) -> String {
	format!("{} · {}", tr!("mint_sync.previous", n = d.commits), d.base)
}
