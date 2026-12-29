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
	Suggestion,
	Closed,
	Revoked,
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

/// One local UI pump per newly observed, matching tool report. Background
/// parsing and the render pass are outside this interval.
#[derive(Clone, Copy, Default)]
pub(crate) struct Pump {
	pub samples:    u32,
	pub backlogged: u32,
	pub longest:    Duration,
}

impl Pump {
	pub fn sample(&mut self, elapsed: Duration, backlogged: bool) {
		self.samples = self.samples.saturating_add(1);
		self.backlogged = self.backlogged.saturating_add(u32::from(backlogged));
		self.longest = self.longest.max(elapsed);
	}
}

/// Untrusted, optional final counters for the RPC progress slot only.
/// No setter connects these to the run outcome, cancellation or permissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
	pub writes:      u8,
	pub overwritten: u8,
	pub pending:     bool,
	pub peak_ms:     Option<u32>,
	pub waited:      bool,
}

impl Progress {
	pub fn parse(fields: &str) -> Option<Self> {
		let number = |s: &str| s.parse::<u8>().ok().filter(|n| n.to_string() == s);
		let bit = |s: &str| match s {
			"0" => Some(false),
			"1" => Some(true),
			_ => None,
		};
		let mut parts = fields.split('.');
		let writes = number(parts.next()?)?;
		let overwritten = number(parts.next()?)?;
		let pending = bit(parts.next()?)?;
		let peak_ms = match parts.next()? {
			"-" => None,
			n => Some(n.parse::<u32>().ok().filter(|v| v.to_string() == n)?),
		};
		let waited = bit(parts.next()?)?;
		// At most 128 requests including hello. Every write was sampled,
		// overwritten before sampling or still unread at termination.
		let read = writes
			.checked_sub(overwritten)?
			.checked_sub(u8::from(pending))?;
		if parts.next().is_some()
			|| writes >= 128
			|| (read > 0) != peak_ms.is_some()
			|| (writes > 0 && read == 0 && !pending)
		{
			return None;
		}
		Some(Self { writes, overwritten, pending, peak_ms, waited })
	}
}

#[derive(Clone, Default)]
pub(crate) struct Health {
	pub pump:       Pump,
	pub progress:   Option<Progress>,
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
	fn queue_reports_separate_zero_unknown_and_unread() {
		assert_eq!(Progress::parse("0.0.0.-.1").unwrap().peak_ms, None);
		assert_eq!(Progress::parse("1.0.0.0.1").unwrap().peak_ms, Some(0));
		let stopped = Progress::parse("127.126.1.-.0").unwrap();
		assert!(stopped.pending && !stopped.waited);
		for bad in [
			"",
			"128.0.0.1.1",
			"0.1.0.-.0",
			"1.1.0.-.0",
			"1.0.1.0.1",
			"1.0.0.-.1",
			"1.0.0.3.1.extra",
			"0.0.0.-.2",
			"1.0.0.+2.0",
		] {
			assert_eq!(Progress::parse(bad), None);
		}
	}

	#[test]
	fn pump_peak_only_counts_matched_reports() {
		let mut h = Health::default();
		assert_eq!(h.pump.samples, 0);
		assert_eq!(h.progress, None);
		h.pump.sample(Duration::ZERO, false);
		h.pump.sample(Duration::from_millis(2), true);
		h.pump.sample(Duration::from_millis(1), false);
		assert_eq!((h.pump.samples, h.pump.backlogged), (3, 1));
		assert_eq!(h.pump.longest, Duration::from_millis(2));
	}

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
	fn takeover_latency_counts_only_a_revocation_observed_before_return() {
		let t = Instant::now();
		let mut health = Health::default();
		let delay = Duration::from_micros(25);
		health.returned(Some((Cause::Revoked, t + delay)), t);
		assert!(health.stop.is_none());
		health.returned(Some((Cause::Revoked, t)), t + delay);
		assert_eq!(health.stop, Some((Cause::Revoked, delay)));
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
