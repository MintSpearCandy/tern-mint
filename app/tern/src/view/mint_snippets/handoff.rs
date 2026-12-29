//! A receipt can stop only its own run. The worker remains responsible
//! for settling in-flight writes. Returning is a separate, focus-only
//! action after its final report. Never inspect, acquire or steal a lease.
use super::{dispatch::Request, *};

#[derive(Clone, Copy)]
pub(super) struct Choice {
	index: usize,
	epoch: u64,
}

#[derive(Clone, Copy)]
struct Offer {
	dialog: DialogHandle,
	owner:  NodeId,
	choice: Choice,
}

struct Controls(NodeId);
struct Rows(Vec<NodeId>);
struct ReturnButton(NodeId);

pub(super) fn invalidate(doc: &mut Document) {
	if let Some(ReturnButton(button)) = doc.take_state::<ReturnButton>(doc.root())
		&& doc.contains(button)
	{
		doc.remove(button);
	}
}

pub(super) fn offer(
	doc: &mut Document,
	details: NodeId,
	expanded: bool,
	dialog: DialogHandle,
	owner: NodeId,
	index: usize,
) {
	if !batch::can_stop(doc, owner) {
		return;
	}
	if let Some(rows) = doc.state_mut::<Rows>(owner) {
		rows.0.push(details);
	} else {
		doc.set_state(owner, Rows(vec![details]));
	}
	let choice = Choice { index, epoch: focus_epoch(doc) };
	doc.set_state(details, Offer { dialog, owner, choice });
	toggle(doc, details, expanded);
}

pub(super) fn toggle(doc: &mut Document, details: NodeId, expanded: bool) {
	if let Some(Controls(node)) = doc.take_state::<Controls>(details) {
		doc.remove(node);
	}
	let Some(&Offer { dialog, owner, choice }) = doc.state::<Offer>(details) else {
		return;
	};
	if !expanded || !batch::can_stop(doc, owner) {
		return;
	}
	let controls = part(doc, details, "ms-row");
	doc.set_state(details, Controls(controls));
	text(doc, controls, "ms-meta", &tr!("snip_handoff.scope"));
	button(
		doc,
		controls,
		dialog.body,
		"ms-stop-handoff",
		&tr!("snip_handoff.stop"),
		move |doc, p| {
			// Cancel synchronously before any queued checks can authorize the
			// following step. An old or covered control cannot choose a target.
			if p.dialog != dialog
				|| !doc.contains(controls)
				|| !doc.window_focused()
				|| doc.occluded()
				|| doc.top_layer() != Some(dialog.layer)
				|| focus_epoch(doc) != choice.epoch
				|| !batch::stop(doc, owner)
			{
				return Err(tr!("snip_handoff.changed").into_owned());
			}
			doc.set_state(owner, choice);
			Ok(())
		},
	);
}

pub(super) fn finish(doc: &mut Document, owner: NodeId) {
	if let Some(Rows(rows)) = doc.take_state::<Rows>(owner) {
		for details in rows {
			doc.take_state::<Offer>(details);
			toggle(doc, details, false);
		}
	}
}

impl Choice {
	pub(super) fn action(
		self,
		doc: &mut Document,
		dialog: DialogHandle,
		footer: NodeId,
		req: &Request,
	) {
		let Some(reply) = req.proposal.as_ref().and_then(suggest::Context::agent) else {
			return;
		};
		if focus_epoch(doc) != self.epoch {
			return;
		}
		// Keep only the identifiers necessary to navigate. No input, values,
		// lease, or foreground process snapshot is needed to return.
		let target = &req.targets[self.index];
		let (pane, key) = (target.pane, target.key());
		let library = req.library.root.clone();
		let origin = req.origin.clone();
		let position = target.position;
		let label = format!("{} {}", tr!("snip_handoff.back"), position.short());
		let back = button(doc, footer, dialog.body, "ms-return-terminal", &label, move |doc, p| {
			if p.dialog != dialog
				|| p.library.root != library
				|| p.binding.origin.as_ref() != Some(&origin)
			{
				return Err(tr!("snip_handoff.changed").into_owned());
			}
			let origin = origin.clone();
			defer(doc, move |app| {
				if !dialog.is_open(&app.ui)
					|| !app.ui.contains(footer)
					|| app.ui.top_layer() != Some(dialog.layer)
				{
					return;
				}
				app.stage.reclaim_terms(&mut app.session);
				if !app.ui.window_focused()
					|| app.ui.occluded()
					|| focus_epoch(&app.ui) != self.epoch
					|| !origin.current(app)
					|| !reply.current(app)
					|| !Target::at(app, pane)
						.is_some_and(|now| now.key() == key && now.position == position)
				{
					dialog.set_error(&mut app.ui, Some(&tr!("snip_handoff.changed")));
					return;
				}
				dialog.close(&mut app.ui);
				app.session.focus(pane);
			});
			Ok(())
		});
		position.mark(doc, back);
		doc.set_state(doc.root(), ReturnButton(back));
	}
}
