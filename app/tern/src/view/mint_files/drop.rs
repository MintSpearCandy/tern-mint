//! Dropping a selection only prepares a review. Neither pane exports native
//! paths.
use std::{collections::VecDeque, path::PathBuf};

use stencil_ui::{DropOp, EventKind, PointerButton};

use super::{Browser, Document, NodeId, Preview, Qos, Side, Tern, defer, update};
use crate::view::files::drag;

#[derive(Clone, Copy, PartialEq)]
struct Target {
	panel:  NodeId,
	local:  u64,
	remote: u64,
	ticket: u64,
}

impl Target {
	fn current(self, app: &Tern, b: &Browser) -> bool {
		b.active(app)
			&& app.ui.contains(self.panel)
			&& app.ui.layer_allows(self.panel)
			&& app.ui.state::<Self>(self.panel) == Some(&self)
			&& self.ticket == b.ticket
			&& b.local_seq == self.local
			&& self.remote == b.serial
			&& b.job.is_none()
			&& !b.loading
			&& b.preview.is_none()
			&& b.detail.is_none()
			&& b.client.is_some()
	}
}

pub(super) fn sync(doc: &mut Document, panel: NodeId, b: &Browser) {
	let target = Target { panel, local: b.local_seq, remote: b.serial, ticket: b.ticket };
	if b.job.is_none()
		&& b.client.is_some()
		&& !b.loading
		&& b.preview.is_none()
		&& b.detail.is_none()
		&& b.remote_page.revision != 0
	{
		if doc.state::<Target>(panel) != Some(&target) {
			doc.set_state(panel, target);
		}
	} else if doc.take_state::<Target>(panel).is_some() {
		doc.remove_class(panel, "mf-drop");
	}
}

struct Pair {
	local:  NodeId,
	remote: NodeId,
}
struct Press(Target);

/// The UI captures the press until release. Do not export the local path
/// as drag data: a neighboring terminal must never receive this gesture.
pub(super) fn arm(
	doc: &mut Document,
	row: NodeId,
	key: &str,
	side: Side,
	index: usize,
	generation: u64,
) {
	doc.on_event(row, EventKind::PointerDown, move |doc, ev| {
		let pair = doc.ancestors(row).find_map(|node| {
			doc.state::<Pair>(node).map(|p| {
				if side == Side::Local {
					p.remote
				} else {
					p.local
				}
			})
		});
		if ev.button == PointerButton::Primary
			&& !ev.mods.secondary
			&& let Some(target) = pair.and_then(|panel| doc.state::<Target>(panel)).copied()
		{
			doc.set_state(row, Press(target));
		}
	});
	let key = key.to_owned();
	for kind in [EventKind::PointerMove, EventKind::PointerUp, EventKind::PointerCancel] {
		let key = key.clone();
		doc.on_event(row, kind, move |doc, ev| {
			let Some(&Press(target)) = doc.state::<Press>(row) else {
				return;
			};
			let over = doc
				.hit_test(ev.x, ev.y)
				.is_some_and(|hit| doc.inclusive_ancestors(hit).any(|n| n == target.panel));
			doc.toggle_class(target.panel, "mf-drop", kind == EventKind::PointerMove && over);
			if kind == EventKind::PointerMove {
				return;
			}
			doc.take_state::<Press>(row);
			if kind == EventKind::PointerUp && over && ev.button == PointerButton::Primary {
				let key = key.clone();
				defer(doc, move |app| {
					update(app, &key, |app, b| {
						if target.current(app, b) && app.ui.contains(row) {
							b.act(app, super::Action::Drag(side, index, generation));
						}
					})
				});
			}
		});
	}
}

pub(super) fn attach(doc: &mut Document, root: NodeId, local: NodeId, panel: NodeId, key: &str) {
	doc.set_state(root, Pair { local, remote: panel });
	for kind in [EventKind::DragEnter, EventKind::DragOver] {
		doc.on_event(panel, kind, move |doc, ev| {
			if ev.kinds.files == 0 {
				return;
			}
			ev.stop();
			let ok = ev.kinds.files == 1
				&& ev.allowed.contains(DropOp::Copy)
				&& matches!(drag::source(doc, ev), Some(drag::Source::Outside))
				&& doc.state::<Target>(panel).is_some();
			ev.set_drop_operation(ok.then_some(DropOp::Copy));
			doc.toggle_class(panel, "mf-drop", ok);
		});
	}
	doc.on_event(panel, EventKind::DragLeave, move |doc, _| doc.remove_class(panel, "mf-drop"));
	let key = key.to_owned();
	doc.on_event(panel, EventKind::Drop, move |doc, ev| {
		doc.remove_class(panel, "mf-drop");
		ev.stop();
		if ev.drop_operation() != Some(DropOp::Copy)
			|| !matches!(drag::source(doc, ev), Some(drag::Source::Outside))
		{
			return;
		}
		let Some(target) = doc.state::<Target>(panel).copied() else {
			return;
		};
		let Some([file]) = ev.data.as_ref().map(|data| data.files.as_slice()) else {
			return;
		};
		let path = file.clone();
		let key = key.clone();
		defer(doc, move |app| update(app, &key, |app, b| review(app, b, target, path)));
	});
}

fn review(app: &mut Tern, b: &mut Browser, target: Target, path: PathBuf) {
	if !target.current(app, b) {
		return;
	}
	b.ticket += 1;
	let remote = b.remote.clone();
	inspect(app, b, stencil_i18n::tr!("mint_files.drop_invalid").into_owned(), move || {
		Some(VecDeque::from([Preview::dropped(&path, &remote)?]))
	});
}

/// A row click, drag or retry can only prepare a preview. Discard late
/// metadata when its owner, selection or either directory has changed.
pub(super) fn inspect(
	app: &mut Tern,
	b: &mut Browser,
	failure: String,
	read: impl FnOnce() -> Option<VecDeque<Preview>> + Send + 'static,
) {
	let Some(root) = b.view.as_ref().map(|v| v.root) else {
		return;
	};
	if !b.upload_stamp {
		b.message(stencil_i18n::tr!("mint_files.update_helper"), true);
		return;
	}
	let ticket = (b.ticket, b.local_seq, b.serial);
	let key = b.key.clone();
	let (tx, rx) = flume::bounded::<Option<VecDeque<Preview>>>(1);
	let wake = app.ui.receive(root, rx, move |doc, result| {
		let failure = failure.clone();
		let key = key.clone();
		defer(doc, move |app| {
			update(app, &key, |app, b| {
				if ticket == (b.ticket, b.local_seq, b.serial)
					&& b.view.as_ref().is_some_and(|v| v.root == root)
					&& b.active(app)
					&& b.job.is_none()
					&& !b.loading
					&& b.client.is_some()
					&& b.preview.is_none()
				{
					if let Some(mut files) = result {
						b.preview = files.pop_front();
						b.pending = files;
					} else {
						b.message(failure, true);
					}
				}
			})
		});
	});
	if stencil_thread::blocking::run(Qos::User, move || {
		if tx.send(read()).is_ok() {
			wake.wake();
		}
	})
	.is_err()
	{
		b.message(stencil_i18n::tr!("mint_files.source_changed"), true);
	}
}
