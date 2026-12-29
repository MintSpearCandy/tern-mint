//! A controller can start its next load before the old completion arrives.
//! Keep the opaque navigation ID only for the duration of the current load.
use std::cell::Cell;

use webview2_com::Microsoft::Web::WebView2::Win32::{
	COREWEBVIEW2_WEB_ERROR_STATUS, COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
	COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
	ICoreWebView2NavigationCompletedEventArgs, ICoreWebView2NavigationCompletedEventArgs2,
};
use windows::core::{BOOL, Interface};

use super::{WebViewEvent, WebViewId};

#[derive(Default)]
pub(super) struct Navigation(Cell<Option<u64>>);

impl Navigation {
	/// Don't keep the old load active after a start with no readable ID.
	pub(super) fn forget(&self) {
		self.0.set(None);
	}

	pub(super) fn start(&self, id: u64, redirect: bool) -> Option<WebViewEvent> {
		// Redirects continue the same load. Even a late redirect from a
		// superseded load must never claim the controller again.
		if redirect || self.0.get() == Some(id) {
			return None;
		}
		self.0.set(Some(id));
		Some(WebViewEvent::Progress(0.1))
	}

	pub(super) fn content(&self, id: u64) -> Option<WebViewEvent> {
		(self.0.get() == Some(id)).then_some(WebViewEvent::Progress(0.5))
	}

	pub(super) fn finish(
		&self,
		id: u64,
		outcome: impl FnOnce() -> Option<WebViewEvent>,
		history: impl FnOnce() -> Option<WebViewEvent>,
		mut emit: impl FnMut(WebViewEvent),
	) {
		// Both COM reads and dispatch can run window code. Check again
		// before each report and never clear a successor's identity.
		let current = || self.0.get() == Some(id);
		if !current() {
			return;
		}
		for event in outcome().into_iter().chain([WebViewEvent::Progress(1.0)]) {
			if !current() {
				return;
			}
			emit(event);
		}
		if !current() {
			return;
		}
		let history = history();
		if current() {
			self.forget();
			if let Some(event) = history {
				emit(event);
			}
		}
	}
}

/// If the result is unreadable, end progress without claiming a paint.
pub(super) fn outcome(
	id: WebViewId,
	args: &ICoreWebView2NavigationCompletedEventArgs,
) -> Option<WebViewEvent> {
	let mut success = BOOL::default();
	let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
	// SAFETY: plain reads on the event arguments during their callback.
	unsafe {
		args.IsSuccess(&mut success).ok()?;
		args.WebErrorStatus(&mut status).ok()?;
	}
	let mut http = 0;
	if status == COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN
		&& let Ok(args) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()
	{
		// SAFETY: a plain read on a newer runtime's optional interface.
		let _ = unsafe { args.HttpStatusCode(&mut http) };
	}
	let event = result(success.as_bool(), status, http);
	if matches!(event, Some(WebViewEvent::Failed(_))) {
		tracing::debug!(id = id.0, status = status.0, "web view navigation failed to load");
	}
	event
}

fn result(success: bool, status: COREWEBVIEW2_WEB_ERROR_STATUS, http: i32) -> Option<WebViewEvent> {
	if status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
		|| status == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
	{
		// Explicit Stop or a response that became a download. Neither
		// means that the page standing in for this one can be removed.
		None
	} else if success || http >= 400 {
		// WebView2 has no first-paint event. Loading stands in for it,
		// including a server's own HTTP error page.
		Some(WebViewEvent::Painted)
	} else {
		Some(WebViewEvent::Failed(stencil_i18n::tr!(
			"webview.windows_load_failed",
			status = status.0,
		)))
	}
}

#[cfg(test)]
mod tests {
	use WebViewEvent::{Failed, History, Painted, Progress};
	use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT;

	use super::*;

	fn events(nav: &Navigation, id: u64, outcome: Option<WebViewEvent>) -> Vec<WebViewEvent> {
		let mut events = vec![];
		nav.finish(
			id,
			|| outcome,
			|| Some(History { back: true, forward: false }),
			|event| events.push(event),
		);
		events
	}

	#[test]
	fn webview_navigation_reload_replaces_even_the_same_address() {
		let nav = Navigation::default();
		assert_eq!(nav.start(9, false), Some(Progress(0.1)));
		assert_eq!(nav.start(0, false), Some(Progress(0.1)));
		assert_eq!(nav.start(9, true), None);
		assert_eq!(nav.content(9), None);
		for stale in [None, Some(Painted), Some(Failed("old".into()))] {
			assert!(events(&nav, 9, stale).is_empty());
		}
		assert_eq!(nav.content(0), Some(Progress(0.5)));
		assert_eq!(nav.start(0, true), None);
		assert_eq!(events(&nav, 0, result(true, COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, 200)), [
			Painted,
			Progress(1.0),
			History { back: true, forward: false }
		]);
		assert_eq!(nav.content(0), None);
		assert!(events(&nav, 0, Some(Painted)).is_empty());
	}

	#[test]
	fn webview_navigation_stop_without_a_successor_does_not_paint() {
		for status in [
			COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
			COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
		] {
			let nav = Navigation::default();
			assert_eq!(nav.start(1, false), Some(Progress(0.1)));
			assert_eq!(events(&nav, 1, result(false, status, 0)), [Progress(1.0), History {
				back:    true,
				forward: false,
			}]);
			assert_eq!(nav.content(1), None);
		}
	}

	#[test]
	fn webview_navigation_http_page_and_network_failure_end_differently() {
		let nav = Navigation::default();
		assert_eq!(nav.start(1, false), Some(Progress(0.1)));
		assert!(matches!(
			events(&nav, 1, result(false, COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, 404)).as_slice(),
			[Painted, Progress(1.0), History { .. }]
		));
		assert_eq!(nav.start(2, false), Some(Progress(0.1)));
		assert!(matches!(
			events(&nav, 2, result(false, COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, 0)).as_slice(),
			[Failed(_), Progress(1.0), History { .. }]
		));
	}

	#[test]
	fn webview_navigation_controllers_do_not_share_loads() {
		let a = Navigation::default();
		let b = Navigation::default();
		assert_eq!(a.start(1, false), Some(Progress(0.1)));
		assert_eq!(b.start(1, false), Some(Progress(0.1)));
		a.forget();
		assert_eq!(a.content(1), None);
		assert!(events(&a, 1, Some(Painted)).is_empty());
		assert_eq!(b.content(1), Some(Progress(0.5)));
		// Missing status data for a known ID still ends its progress.
		assert!(matches!(events(&b, 1, None).as_slice(), [Progress(1.0), History { .. }]));
	}

	#[test]
	fn webview_navigation_dispatch_can_start_another_load() {
		let nav = Navigation::default();
		assert_eq!(nav.start(1, false), Some(Progress(0.1)));
		let mut events = vec![];
		nav.finish(
			1,
			|| Some(Painted),
			|| panic!("stale history"),
			|event| {
				events.push(event);
				assert_eq!(nav.start(2, false), Some(Progress(0.1)));
			},
		);
		assert_eq!(events, [Painted]);
		assert_eq!(nav.content(2), Some(Progress(0.5)));
		nav.finish(
			2,
			|| None,
			|| {
				assert_eq!(nav.start(3, false), Some(Progress(0.1)));
				Some(History { back: true, forward: false })
			},
			|event| events.push(event),
		);
		assert_eq!(events, [Painted, Progress(1.0)]);
		assert_eq!(nav.content(3), Some(Progress(0.5)));
	}
}
