//! One stable row per selected terminal. Only counts and step outcomes are
//! retained. A failed transport is never evidence that a write did not arrive.
use super::{DialogHandle, Document, EventKind, NodeId, Tag, Target, handoff, part, text, tr};
pub(super) use crate::mint_actions::Fault;

#[derive(Default)]
struct Progress {
	accepted: usize,
	captured: usize,
	fault:    Option<Fault>,
}

impl Progress {
	fn record(&mut self, outcome: Result<Option<usize>, Fault>) {
		match outcome {
			Ok(None) => self.accepted += 1,
			Ok(Some(_)) => self.captured += 1,
			Err(fault) => self.fault = Some(fault),
		}
	}

	// A new run can only include terminals for which no attempt to submit
	// input was made. Even a declined write requires manual investigation.
	fn untouched(&self) -> bool {
		self.accepted == 0 && matches!(self.fault, None | Some(Fault::Blocked))
	}

	fn label(&self, ended: bool) -> String {
		match self.fault {
			Some(Fault::Blocked) => tr!("snips.check_failed"),
			Some(Fault::Rejected) => tr!("snips.declined"),
			Some(Fault::Unknown) => tr!("snips.unknown"),
			None if self.accepted != 0 => tr!("snips.sent"),
			None if self.captured != 0 => tr!("snips.captured"),
			None if ended => tr!("snips.skipped"),
			None => tr!("snips.queued"),
		}
		.into_owned()
	}
}

pub(super) struct Row {
	identity: String,
	button:   NodeId,
	label:    NodeId,
	count:    NodeId,
	detail:   NodeId,
	details:  NodeId,
	total:    usize,
	progress: Progress,
	history:  String,
}

impl Row {
	pub fn new(
		doc: &mut Document,
		log: NodeId,
		target: &Target,
		order: usize,
		total: usize,
	) -> Self {
		let button = doc.create(Tag::Button);
		for class in ["btn", "sm", "ghost", "ms-receipt"] {
			doc.add_class(button, class);
		}
		doc.set_attr(button, "aria-expanded", "false");
		doc.set_attr(button, "data-target", target.pane.to_string());
		target.position.mark(doc, button);
		doc.set_attr(button, "data-order", order.to_string());
		let number = super::target_number(order);
		let identity = format!("{number} · {}", target.position.label());
		doc.set_attr(button, "title", format!("{number} · {}", target.summary()));
		doc.append(log, button);
		text(doc, button, "ms-r-number", &number);
		text(doc, button, "ms-r-position", &target.position.short());
		if !target.title.is_empty() {
			text(doc, button, "ms-r-name", &target.title);
		}
		let progress = Progress::default();
		let status = part(doc, button, "ms-r-status");
		let label = doc.append_text(status, &progress.label(false));
		doc.set_attr(
			button,
			"aria-label",
			format!("{identity} · {} · 0/{total}", progress.label(false)),
		);
		let tally = part(doc, button, "ms-r-count");
		let count = doc.append_text(tally, &format!("0/{total}"));
		let details = part(doc, log, "ms-r-detail");
		doc.add_class(details, "ms-collapsed");
		let detail = doc.append_text(details, &tr!("snips.no_steps"));
		doc.on_event(button, EventKind::Click, move |doc, event| {
			event.stop();
			let expand = doc
				.attr(button, "aria-expanded")
				.and_then(|a| a.text())
				.as_deref()
				!= Some("true");
			doc.set_attr(button, "aria-expanded", expand.to_string());
			doc.toggle_class(details, "ms-collapsed", !expand);
			handoff::toggle(doc, details, expand);
		});
		Self {
			identity,
			button,
			label,
			count,
			detail,
			details,
			total,
			progress,
			history: String::new(),
		}
	}

	fn refresh(&self, doc: &mut Document, ended: bool) {
		let status = self.progress.label(ended);
		let count = self.progress.accepted + self.progress.captured;
		let count = format!("{count}/{}", self.total);
		doc.set_text(self.label, &status);
		doc.set_text(self.count, &count);
		doc.set_attr(self.button, "aria-label", format!("{} · {status} · {count}", self.identity));
	}

	pub fn record(
		&mut self,
		doc: &mut Document,
		step: usize,
		outcome: Result<Option<usize>, Fault>,
	) {
		self.progress.record(outcome);
		self.refresh(doc, false);
		if outcome.is_err() {
			doc.add_class(self.button, "ms-r-alert");
		}
		let detail = match outcome {
			Ok(Some(n)) => format!("{} · {n}", tr!("snips.captured")),
			Ok(None) => tr!("snips.sent").into_owned(),
			Err(_) => self.progress.label(false),
		};
		if !self.history.is_empty() {
			self.history.push('\n');
		}
		self
			.history
			.push_str(&format!("{} {} · {detail}", tr!("snips.step"), step + 1));
		doc.set_text(self.detail, &self.history);
	}

	pub fn offer(&self, doc: &mut Document, dialog: DialogHandle, owner: NodeId, index: usize) {
		if self.progress.accepted == 1 {
			let expanded = doc
				.attr(self.button, "aria-expanded")
				.and_then(|a| a.text())
				.as_deref()
				== Some("true");
			handoff::offer(doc, self.details, expanded, dialog, owner, index);
		}
	}

	pub fn finish(&self, doc: &mut Document) -> bool {
		self.refresh(doc, true);
		self.progress.untouched()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mint_receipt_mixed_captures_do_not_mask_a_write() {
		let mut row = Progress::default();
		assert!(row.untouched());
		row.record(Ok(Some(124)));
		assert!(row.untouched());
		row.record(Ok(None));
		row.record(Ok(Some(0)));
		row.record(Err(Fault::Blocked));
		assert!(!row.untouched());
		assert_eq!((row.accepted, row.captured), (1, 2));
	}

	#[test]
	fn mint_receipt_never_reoffers_a_submitted_write() {
		for fault in [Fault::Rejected, Fault::Unknown] {
			let mut row = Progress::default();
			row.record(Err(fault));
			assert!(!row.untouched());
		}
	}

	#[test]
	fn mint_receipt_selection_preserves_order_after_partial_dispatch() {
		let mut rows: [Progress; 5] = Default::default();
		rows[0].record(Ok(None));
		rows[1].record(Err(Fault::Unknown));
		rows[2].record(Ok(Some(64)));
		rows[3].record(Err(Fault::Blocked));
		let selection: Vec<_> = rows
			.iter()
			.enumerate()
			.filter_map(|(n, row)| row.untouched().then_some(n))
			.collect();
		assert_eq!(selection, [2, 3, 4]);
	}
}
