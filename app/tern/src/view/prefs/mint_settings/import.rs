//! Review a local catalog before adding any profiles. The dialog owns the
//! preview; dismissing it discards the selection and any late file result.
use std::cell::RefCell;

use stencil_kit::{CheckAction, Checkbox, DialogSize};
use stencil_window::system::FileFilter;

use super::*;
use crate::mint_store::import::{self as legacy, Action, Plan};

#[derive(Default)]
struct Review {
	plan:   Option<Plan>,
	chosen: BTreeSet<usize>,
	path:   String,
	saving: bool,
}

#[derive(Clone)]
struct Editor {
	prefs:  Prefs,
	dialog: DialogHandle,
	state:  Rc<RefCell<Review>>,
}

pub(super) fn open(doc: &mut Document, prefs: Prefs) {
	let state = Rc::new(RefCell::new(Review::default()));
	let review = state.clone();
	let saving = state.clone();
	let dialog = Dialog::new(tr!("mint_import.title"))
		.size(DialogSize::Lg)
		.cancel(tr!("mint_settings.cancel"))
		.on_escape(move |_| saving.borrow().saving)
		.on_close(move |doc| with_model(doc, prefs, |m| m.mint.dialog = None))
		.primary(tr!("mint_import.confirm"), move |doc| {
			if let Some(dialog) = with_model(doc, prefs, |m| m.mint.dialog) {
				Editor { prefs, dialog, state: review.clone() }.confirm(doc);
			}
		})
		.open(doc, prefs.root());
	with_model(doc, prefs, |m| m.mint.dialog = Some(dialog));
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../../../styles/mint-import.css");
	doc.add_class(dialog.layer, "tn-mint-import-dialog");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	if let Some(primary) = dialog.primary {
		doc.add_class(primary, "tn-mint-import-confirm");
	}
	Editor { prefs, dialog, state }.choose(doc);
}

impl Editor {
	fn active(&self, doc: &Document) -> bool {
		self.dialog.is_open(doc)
			&& with_model(doc, self.prefs, |m| m.mint.dialog) == Some(self.dialog)
	}

	fn choose(&self, doc: &mut Document) {
		self.state.borrow_mut().plan = None;
		self.state.borrow_mut().chosen.clear();
		self.dialog.set_error(doc, None);
		self.dialog.set_primary_enabled(doc, false);
		self
			.dialog
			.set_subtitle(doc, Some(&tr!("mint_import.guide")));
		self.dialog.set_body(doc, |doc, body| {
			let bar = part(doc, body, "tn-mint-import-source");
			let hint = tr!("mint_import.path");
			let input = text_input(doc, bar, "tn-mint-import-path", &hint, &self.state.borrow().path);
			doc.set_attr(input, "placeholder", hint.into_owned());
			let editor = self.clone();
			button(doc, bar, "tn-mint-import-browse", &tr!("mint_settings.browse"), move |doc| {
				editor.browse(doc, input)
			});
			let editor = self.clone();
			button(doc, bar, "tn-mint-import-preview", &tr!("mint_import.preview"), move |doc| {
				editor.read(doc, input)
			});
			let editor = self.clone();
			doc.on_event(input, EventKind::KeyDown, move |doc, ev| {
				if ev.key == Some(Key::Enter) && ev.mods == Default::default() {
					ev.prevent();
					ev.stop();
					editor.read(doc, input);
				}
			});
			caption(doc, body, "tn-mint-import-note", &tr!("mint_import.safe"));
		});
	}

	fn browse(&self, doc: &mut Document, input: NodeId) {
		let editor = self.clone();
		defer(doc, move |app| {
			let dialog = OpenDialog {
				title: Some(tr!("mint_import.title").into_owned()),
				filters: vec![FileFilter {
					name:       "JSON".to_owned(),
					extensions: vec!["json".into()],
				}],
				..Default::default()
			};
			app.system
				.open_dialog_then(dialog, move |app: &mut Tern, result| {
					if let DialogResult::Open { files, .. } = result
						&& let Some(path) = files.first()
						&& app.ui.contains(input)
						&& editor.active(&app.ui)
					{
						app.ui.set_input_value(input, &path.to_string_lossy());
						editor.read(&mut app.ui, input);
						app.render();
					}
				});
		});
	}

	fn read(&self, doc: &mut Document, input: NodeId) {
		let path = doc.input_value(input).trim().to_owned();
		self.state.borrow_mut().path = path.clone();
		self.dialog.set_error(doc, None);
		let editor = self.clone();
		background(
			doc,
			self.dialog.body,
			move || legacy::preview(path.into()),
			move |doc, result| {
				if !editor.active(doc) || !doc.contains(input) {
					return;
				}
				match result {
					Ok(plan) => editor.review(doc, plan),
					Err(message) => {
						editor.dialog.set_error(doc, Some(&message));
						doc.focus(input);
					},
				}
			},
		);
	}

	fn count(&self, doc: &mut Document) {
		let state = self.state.borrow();
		let Some(plan) = &state.plan else {
			return;
		};
		let count = state.chosen.len();
		let totals = tr!("mint_import.count", count = count, skipped = plan.items.len() - count);
		self.dialog.set_subtitle(doc, Some(&totals));
		self.dialog.set_primary_enabled(doc, count > 0);
	}

	fn review(&self, doc: &mut Document, plan: Plan) {
		self.dialog.set_body(doc, |doc, body| {
			let bar = part(doc, body, "tn-mint-import-source");
			caption(doc, bar, "tn-mint-import-file", &self.state.borrow().path);
			let editor = self.clone();
			button(doc, bar, "tn-mint-import-change", &tr!("mint_import.change"), move |doc| {
				editor.choose(doc)
			});
			caption(doc, body, "tn-mint-import-note", &tr!("mint_import.notice"));
			let list = part(doc, body, "tn-mint-import-list");
			for (index, item) in plan.items.iter().enumerate() {
				let title = if item.title.is_empty() {
					&item.source
				} else {
					&item.title
				};
				let row = part(doc, list, "tn-mint-import-row");
				if item.action == Action::Skip {
					doc.add_class(row, "tn-mint-import-skipped");
					caption(doc, row, "tn-mint-import-skip", &tr!("mint_import.skip"));
				} else {
					let selected = item.action == Action::Add;
					if selected {
						self.state.borrow_mut().chosen.insert(index);
					}
					let check = Checkbox::<()>::default()
						.checked(selected)
						.aria_label(format!("{title} · {} · {}", item.detail, item.message))
						.render(doc, row);
					doc.add_class(check.root, "tn-mint-import-check");
					if item.action == Action::Copy {
						doc.add_class(check.root, "tn-mint-import-copy");
					}
					let editor = self.clone();
					doc.on_action::<CheckAction>(check.root, move |doc, act| {
						let CheckAction::Changed(on) = *act;
						if on {
							editor.state.borrow_mut().chosen.insert(index);
						} else {
							editor.state.borrow_mut().chosen.remove(&index);
						}
						editor.count(doc);
						true
					});
				}
				let info = part(doc, row, "tn-mint-import-info");
				let head = part(doc, info, "tn-mint-import-head");
				caption(doc, head, "tn-mint-import-name", title);
				if !item.title.is_empty() {
					caption(doc, head, "tn-mint-import-origin", &item.source);
				}
				caption(doc, info, "tn-mint-import-detail", &item.detail);
				if item.action == Action::Copy {
					doc.add_class(row, "tn-mint-import-conflict");
				}
				caption(doc, info, "tn-mint-import-message", &item.message);
			}
		});
		self.state.borrow_mut().plan = Some(plan);
		self.count(doc);
		doc.scroll_to(self.dialog.body, 0., 0., ScrollBehavior::Instant);
	}

	fn confirm(&self, doc: &mut Document) {
		let mut state = self.state.borrow_mut();
		if state.saving || state.chosen.is_empty() {
			return;
		}
		let Some(plan) = state.plan.take() else {
			return;
		};
		let chosen = std::mem::take(&mut state.chosen);
		state.saving = true;
		drop(state);
		self.dialog.set_busy(doc, true);
		let editor = self.clone();
		background(
			doc,
			self.dialog.card,
			move || plan.confirm(chosen),
			move |doc, result| {
				if !editor.active(doc) {
					return;
				}
				editor.state.borrow_mut().saving = false;
				editor.dialog.set_busy(doc, false);
				match result {
					Ok(()) => {
						with_model(doc, editor.prefs, |model| {
							model.mint.dialog = None;
							model.mint.browser = Browser::default();
						});
						editor.dialog.close(doc);
						show(doc, editor.prefs, Screen::List);
					},
					Err(message) => {
						editor.choose(doc);
						editor.dialog.set_error(doc, Some(&message));
					},
				}
			},
		);
	}
}
