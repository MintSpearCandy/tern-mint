//! Rendezvous between a window, the WebView2 callback and the PNG worker.
//! A newer request for the same view supersedes even an already decoded
//! frame waiting for WM_WEBVIEW. Never retain a controller or a window here.

use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::{WebViewEvent, WebViewId, WebViewSnapshot};

#[derive(Default)]
pub(super) struct Stills(Arc<Mutex<Vec<Pending>>>);

struct Pending {
	id:      WebViewId,
	request: Arc<()>,
	result:  Option<Result<WebViewSnapshot, ()>>,
}

/// The callback and decoder may outlive both the view and the window.
#[derive(Clone)]
pub(super) struct Ticket {
	pub id:  WebViewId,
	request: Arc<()>,
	queue:   Weak<Mutex<Vec<Pending>>>,
}

impl Stills {
	pub fn begin(&self, id: WebViewId) -> Ticket {
		let request = Arc::new(());
		let pending = Pending { id, request: Arc::clone(&request), result: None };
		let mut queue = self.0.lock();
		if let Some(slot) = queue.iter_mut().find(|slot| slot.id == id) {
			*slot = pending;
		} else {
			queue.push(pending);
		}
		Ticket { id, request, queue: Arc::downgrade(&self.0) }
	}

	/// A navigation can change the pixels before CapturePreview completes.
	/// Fail closed if we can't associate the result with the departing page.
	pub fn interrupt(&self, id: WebViewId) -> bool {
		let mut queue = self.0.lock();
		let Some(slot) = queue
			.iter_mut()
			.find(|slot| slot.id == id && slot.result.is_none())
		else {
			return false;
		};
		slot.result = Some(Err(()));
		true
	}

	pub fn forget(&self, id: WebViewId) {
		self.0.lock().retain(|slot| slot.id != id);
	}

	pub fn clear(&self) {
		self.0.lock().clear();
	}

	/// Remove just one result. Dispatch can retire or replace other requests.
	pub fn take(&self) -> Option<(WebViewId, WebViewEvent)> {
		let mut queue = self.0.lock();
		let index = queue.iter().position(|slot| slot.result.is_some())?;
		let slot = queue.swap_remove(index);
		let event = match slot.result? {
			Ok(still) => WebViewEvent::Snapshot(still),
			Err(()) => WebViewEvent::SnapshotFailed,
		};
		Some((slot.id, event))
	}
}

impl Ticket {
	fn pending(&self, slot: &Pending) -> bool {
		Arc::ptr_eq(&slot.request, &self.request) && slot.result.is_none()
	}

	pub fn current(&self) -> bool {
		self
			.queue
			.upgrade()
			.is_some_and(|queue| queue.lock().iter().any(|slot| self.pending(slot)))
	}

	/// The first outcome for this exact request wins. Only it needs a wakeup.
	pub fn finish(&self, still: Option<WebViewSnapshot>) -> bool {
		let Some(queue) = self.queue.upgrade() else {
			return false;
		};
		let mut queue = queue.lock();
		let Some(slot) = queue.iter_mut().find(|slot| self.pending(slot)) else {
			return false;
		};
		slot.result = Some(still.ok_or(()));
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn frame(n: u8) -> WebViewSnapshot {
		WebViewSnapshot { width: 1, height: 1, rgba: vec![n; 4] }
	}

	#[test]
	fn newest_capture_wins_before_and_after_decode() {
		let queue = Stills::default();
		let id = WebViewId(1);
		let first = queue.begin(id);
		let second = queue.begin(id);
		assert!(!first.current());
		assert!(!first.finish(Some(frame(1))));
		assert!(second.finish(Some(frame(2))));
		let third = queue.begin(id);
		assert!(queue.take().is_none());
		assert!(!second.finish(None));
		assert!(third.finish(Some(frame(3))));
		assert!(!third.finish(None));
		let Some((view, WebViewEvent::Snapshot(still))) = queue.take() else {
			panic!()
		};
		assert_eq!(view, id);
		assert_eq!(still.rgba, [3; 4]);
		assert!(!third.finish(Some(frame(4))));
		assert!(queue.take().is_none());
	}

	#[test]
	fn failures_interruptions_and_retries_are_scoped_to_one_view() {
		let queue = Stills::default();
		let a = WebViewId(1);
		let b = WebViewId(2);
		let old = queue.begin(a);
		let other = queue.begin(b);
		assert!(queue.interrupt(a));
		assert!(!queue.interrupt(a));
		assert!(!old.finish(Some(frame(1))));
		assert!(matches!(queue.take(), Some((id, WebViewEvent::SnapshotFailed)) if id == a));
		let retry = queue.begin(a);
		assert!(retry.finish(None));
		assert!(!retry.finish(Some(frame(2))));
		assert!(matches!(queue.take(), Some((id, WebViewEvent::SnapshotFailed)) if id == a));
		assert!(other.current());
		assert!(other.finish(Some(frame(3))));
		assert!(!queue.interrupt(b));
		assert!(matches!(queue.take(), Some((id, WebViewEvent::Snapshot(_))) if id == b));
		assert!(queue.take().is_none());
	}

	#[test]
	fn destruction_invalidates_decoders_and_already_queued_frames() {
		let queue = Stills::default();
		let id = WebViewId(1);
		let old = queue.begin(id);
		queue.forget(id);
		let new = queue.begin(id);
		assert!(!old.finish(None));
		assert!(new.finish(Some(frame(2))));
		queue.forget(id);
		assert!(queue.take().is_none());
		let pending = queue.begin(id);
		queue.clear();
		assert!(!pending.current());
		let late = queue.begin(id);
		drop(queue);
		assert!(!late.finish(Some(frame(3))));
	}
}
