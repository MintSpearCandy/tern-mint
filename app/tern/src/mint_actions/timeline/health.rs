//! Independent of timeline truncation. Only observed intervals enter the
//! summary. No event payloads, absolute clock times, or target identities.
use std::{
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
	User,
	Context,
	Closed,
}

#[derive(Clone, Default)]
pub(crate) struct Peak {
	pub count:   usize,
	pub longest: Duration,
	pub step:    usize,
	pub target:  usize,
}

impl Peak {
	pub fn add(&mut self, step: usize, target: usize, time: Duration) {
		if self.count == 0 || time > self.longest {
			self.longest = time;
			self.step = step;
			self.target = target;
		}
		self.count += 1;
	}
}

// Only the final UI event owns the ticket. Its receipt survives the dialog
// and can prove either an actual callback or a dropped event. It contains
// neither an execution result nor a way to signal the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
	Handled(Duration),
	Dropped,
}

pub(crate) struct Ticket {
	sent:    Instant,
	outcome: Arc<OnceLock<Delivery>>,
}

impl Ticket {
	pub fn arrived(self) {
		let _ = self.outcome.set(Delivery::Handled(self.sent.elapsed()));
	}
}
impl Drop for Ticket {
	fn drop(&mut self) {
		let _ = self.outcome.set(Delivery::Dropped);
	}
}

#[derive(Clone, Default)]
pub(crate) struct Health {
	final_event:    Option<Arc<OnceLock<Delivery>>>,
	pub frames:     u32,
	pub report_gap: Option<Duration>,
	pub worker:     Option<Duration>,
	pub queue:      Peak,
	pub check:      Peak,
	pub reply:      Peak,
	pub unanswered: Peak,
	pub write:      Peak,
	pub held:       Option<Duration>,
	pub stop:       Option<(Cause, Duration)>,
}

impl Health {
	pub fn ticket(&mut self) -> Ticket {
		let outcome = Arc::new(OnceLock::new());
		self.final_event = Some(outcome.clone());
		Ticket { sent: Instant::now(), outcome }
	}

	pub fn delivery(&self) -> Option<Delivery> {
		self.final_event.as_ref()?.get().copied()
	}

	pub fn gate(
		&mut self,
		step: usize,
		target: usize,
		sent: Instant,
		began: Instant,
		ended: Instant,
		received: Instant,
	) {
		self.queue.add(step, target, began.duration_since(sent));
		self.check.add(step, target, ended.duration_since(began));
		self.reply.add(step, target, received.duration_since(ended));
	}

	pub fn returned(&mut self, stop: Option<(Cause, Instant)>, returned: Instant) {
		if let Some((cause, when)) = stop
			&& let Some(elapsed) = returned.checked_duration_since(when)
		{
			self.stop = Some((cause, elapsed));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn terminal_notification_only_claims_what_the_ui_observed() {
		let mut h = Health::default();
		let queued = h.ticket();
		let earlier = h.clone();
		assert_eq!(earlier.delivery(), None);
		drop(queued);
		assert_eq!(earlier.delivery(), Some(Delivery::Dropped));
		let mut other = Health::default();
		let ready = other.ticket();
		let journal = other.clone();
		ready.arrived();
		assert!(matches!(journal.delivery(), Some(Delivery::Handled(_))));
		assert_eq!(earlier.delivery(), Some(Delivery::Dropped));
	}
	#[test]
	fn independent_peaks_keep_the_original_review_ordinals() {
		let mut h = Health::default();
		let t = Instant::now();
		let ms = Duration::from_millis;
		h.gate(1, 3, t, t + ms(10), t + ms(12), t + ms(15));
		h.gate(2, 1, t, t + ms(1), t + ms(9), t + ms(10));
		for _ in 0..510 {
			h.gate(3, 2, t, t, t, t);
		}
		assert_eq!(
			(h.queue.count, h.queue.step, h.queue.target, h.queue.longest),
			(512, 1, 3, ms(10))
		);
		assert_eq!((h.check.step, h.check.target, h.check.longest), (2, 1, ms(8)));
		assert_eq!(h.reply.longest, ms(3));
		assert_eq!(h.unanswered.count, 0);
		assert_eq!(h.write.count, 0);
	}

	#[test]
	fn a_late_stop_cannot_change_a_returned_worker() {
		let mut h = Health::default();
		let t = Instant::now();
		let delta = Duration::from_millis(20);
		h.returned(Some((Cause::Closed, t + delta)), t);
		assert_eq!(h.stop, None);
		h.returned(Some((Cause::User, t)), t + delta);
		assert_eq!(h.stop, Some((Cause::User, delta)));
	}
}
