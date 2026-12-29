//! Explicit, page-local diagnostics. No driver, JavaScript, remote endpoint or
//! request access. Only a closed set of metadata can cross this boundary.
use std::{
	cell::{Cell, RefCell},
	collections::VecDeque,
	rc::{Rc, Weak},
	time::Instant,
};

use serde::{Deserialize, Serialize};
use webview2_com::{
	CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR,
	DevToolsProtocolEventReceivedEventHandler,
	Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_2},
	NavigationStartingEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler,
	WebResourceResponseReceivedEventHandler,
};
use windows::core::{HSTRING, Interface, PWSTR, Result};

const LIMIT: usize = 128;

/// One observation since the user began collecting.
#[derive(Clone, Copy, Serialize)]
pub struct WebSample {
	/// Relative time at delivery, in milliseconds.
	pub ms:    u64,
	/// Redacted response or console severity.
	pub event: WebMetric,
}

/// No strings supplied by the page.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WebMetric {
	/// HTTP response status.
	Http(u16),
	/// Static severity name from the console protocol.
	Console(&'static str),
}

fn severity(raw: &str) -> Option<&'static str> {
	#[derive(Deserialize)]
	struct Event<'a> {
		#[serde(borrow)]
		message: Message<'a>,
	}
	#[derive(Deserialize)]
	struct Message<'a> {
		level: &'a str,
	}
	let level = serde_json::from_str::<Event<'_>>(raw).ok()?.message.level;
	["log", "info", "warning", "error", "debug"]
		.into_iter()
		.find(|v| *v == level)
}

struct State {
	start:         Instant,
	events:        RefCell<VecDeque<WebSample>>,
	// A mark is the number of samples delivered so far and the time at which
	// the user placed it. Equal millisecond timestamps don't imply order.
	marks:         RefCell<Vec<(usize, u64)>>,
	evicted:       Cell<usize>,
	console_since: Cell<Option<u64>>,
	skipped:       Cell<usize>,
	live:          Cell<bool>,
	failed:        Cell<bool>,
	hooks:         RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl State {
	fn stop(&self) {
		self.live.set(false);
		let hooks = self.hooks.take();
		for remove in hooks.into_iter().rev() {
			remove();
		}
	}

	// Navigation or controller failure, unlike the user's Stop action,
	// must not leave a reviewable snapshot on the next page. This also
	// clears the degraded-source marker checked by the view's trace slot.
	fn discard(&self) {
		self.stop();
		self.events.borrow_mut().clear();
		self.marks.borrow_mut().clear();
		self.evicted.set(0);
		self.console_since.set(None);
		self.skipped.set(0);
		self.failed.set(false);
	}

	fn skip(&self) {
		if self.live.get() {
			self.skipped.set(self.skipped.get().saturating_add(1));
		}
	}

	fn push(&self, event: WebMetric) {
		if !self.live.get() {
			return;
		}
		let mut events = self.events.borrow_mut();
		if events.len() == LIMIT {
			events.pop_front();
			self.evicted.set(self.evicted.get().saturating_add(1));
			self.skip();
		}
		events.push_back(WebSample { ms: self.ms(), event });
	}

	fn ms(&self) -> u64 {
		self.start.elapsed().as_millis() as u64
	}

	fn hook(&self, remove: impl FnOnce() + 'static) {
		if self.live.get() {
			self.hooks.borrow_mut().push(Box::new(remove));
		} else {
			remove();
		}
	}
}
impl Drop for State {
	fn drop(&mut self) {
		self.stop();
	}
}

/// A single, bounded user-initiated collection. Dropping the last handle
/// or navigating (including an in-page URL change) unsubscribes it.
#[derive(Clone)]
pub struct WebTrace(Rc<State>);

/// Identity for deferred UI actions. Does not keep any listeners alive.
#[derive(Clone)]
pub struct WebTraceKey(Weak<State>);

impl WebTraceKey {
	/// Match one collection, even across restarts in the same controller.
	pub fn matches(&self, trace: &WebTrace) -> bool {
		self.0.ptr_eq(&Rc::downgrade(&trace.0))
	}
}

impl WebTrace {
	/// Marks are independent of the bounded response queue and never exported.
	pub const MAX_MARKS: usize = 8;

	/// Identify this particular collection.
	pub fn key(&self) -> WebTraceKey {
		WebTraceKey(Rc::downgrade(&self.0))
	}

	/// Time at which the console listener became available, relative to start.
	pub fn console_since(&self) -> Option<u64> {
		self.0.console_since.get()
	}

	/// Insert a local boundary. Returns its one-based number if accepted.
	pub fn mark(&self) -> Option<usize> {
		let mut marks = self.0.marks.borrow_mut();
		if !self.active() || marks.len() >= Self::MAX_MARKS {
			return None;
		}
		let offset = self
			.0
			.evicted
			.get()
			.saturating_add(self.0.events.borrow().len());
		marks.push((offset, self.0.ms()));
		Some(marks.len())
	}

	/// For each mark, the index of its first retained event (possibly the
	/// end of the snapshot) and its time in milliseconds since trace start.
	/// Consecutive empty sections keep their own marks.
	pub fn marks(&self) -> Vec<(usize, u64)> {
		let lost = self.0.evicted.get();
		self
			.0
			.marks
			.borrow()
			.iter()
			.map(|&(n, ms)| (n.saturating_sub(lost), ms))
			.collect()
	}

	/// Ends collection, retaining the snapshot.
	pub fn stop(&self) {
		self.0.stop();
	}

	/// True until stopped or detached.
	pub fn active(&self) -> bool {
		self.0.live.get()
	}

	/// One or both event sources could not be enabled.
	pub fn failed(&self) -> bool {
		self.0.failed.get()
	}

	/// Oldest first, and the count of discarded events.
	pub fn snapshot(&self) -> (Vec<WebSample>, usize) {
		(self.0.events.borrow().iter().copied().collect(), self.0.skipped.get())
	}

	fn empty() -> Self {
		Self(Rc::new(State {
			start:         Instant::now(),
			events:        RefCell::default(),
			marks:         RefCell::default(),
			evicted:       Cell::default(),
			console_since: Cell::default(),
			skipped:       Cell::default(),
			live:          Cell::new(true),
			failed:        Cell::default(),
			hooks:         RefCell::default(),
		}))
	}

	/// A controller was unavailable for this request.
	pub fn unavailable() -> Self {
		let trace = Self::empty();
		trace.0.failed.set(true);
		trace.stop();
		trace
	}

	pub(super) fn start(web: &ICoreWebView2) -> Self {
		let trace = Self::empty();
		if trace.bind(web).is_err() {
			trace.0.failed.set(true);
			trace.stop();
		}
		trace
	}

	fn bind(&self, web: &ICoreWebView2) -> Result<()> {
		let s = &self.0;
		macro_rules! listen {
			($target:expr, $handler:ident, $add:ident, $remove:ident, $callback:expr) => {{
				let target = $target.clone();
				let mut token = 0;
				let handler = $handler::create(Box::new($callback));
				// SAFETY: live controller on its STA. The matching unsubscription
				// owns the exact source and token, and runs on that same thread.
				unsafe { target.$add(&handler, &mut token) }?;
				s.hook(move || {
					// SAFETY: exact source/token pair, retained on the owning STA.
					let _ = unsafe { target.$remove(token) };
				});
			}};
		}
		macro_rules! end_on {
			($handler:ident, $add:ident, $remove:ident) => {{
				let state = Rc::downgrade(s);
				listen!(web, $handler, $add, $remove, move |_, _| {
					if let Some(s) = state.upgrade() {
						s.discard();
					}
					Ok(())
				});
			}};
		}
		end_on!(NavigationStartingEventHandler, add_NavigationStarting, remove_NavigationStarting);
		end_on!(SourceChangedEventHandler, add_SourceChanged, remove_SourceChanged);
		end_on!(ProcessFailedEventHandler, add_ProcessFailed, remove_ProcessFailed);
		let responses = web.cast::<ICoreWebView2_2>()?;
		let state = Rc::downgrade(s);
		listen!(
			responses,
			WebResourceResponseReceivedEventHandler,
			add_WebResourceResponseReceived,
			remove_WebResourceResponseReceived,
			move |_, args| {
				if let (Some(s), Some(a)) = (state.upgrade(), args) {
					if !s.live.get() {
						return Ok(());
					}
					let mut code = 0;
					// SAFETY: callback arguments are live until return. Never
					// request content.
					if unsafe { a.Response().and_then(|r| r.StatusCode(&mut code)) }.is_ok()
						&& (100..=599).contains(&code)
					{
						s.push(WebMetric::Http(code as u16));
					} else {
						s.skip();
					}
				}
				Ok(())
			}
		);
		// Console.enable may replay history. Only subscribe after its reply.
		// Never toggle Runtime or Network, both in use by the separate driver.
		let state = Rc::downgrade(s);
		let target = web.clone();
		let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, _| {
			if let Some(s) = state.upgrade()
				&& s.live.get()
			{
				let ready = result.is_ok() && console(&s, &target).is_ok();
				// Subscribing may re-enter the controller and retire this trace.
				if s.live.get() {
					if ready {
						s.console_since.set(Some(s.ms()));
					} else {
						s.failed.set(true);
					}
				}
			}
			Ok(())
		}));
		// SAFETY: this thread owns the live view and the completion runs here.
		unsafe {
			web.CallDevToolsProtocolMethod(
				&HSTRING::from("Console.enable"),
				&HSTRING::from("{}"),
				&done,
			)
		}?;
		let target = web.clone();
		s.hook(move || {
			let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
			// SAFETY: same STA. A closed controller can reject cleanup.
			let _ = unsafe {
				target.CallDevToolsProtocolMethod(
					&HSTRING::from("Console.disable"),
					&HSTRING::from("{}"),
					&done,
				)
			};
		});
		Ok(())
	}
}

fn console(s: &Rc<State>, web: &ICoreWebView2) -> Result<()> {
	// SAFETY: same live view and STA as the enable completion.
	let receiver =
		unsafe { web.GetDevToolsProtocolEventReceiver(&HSTRING::from("Console.messageAdded")) }?;
	let state = Rc::downgrade(s);
	let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
		let (Some(s), Some(args)) = (state.upgrade(), args) else {
			return Ok(());
		};
		if !s.live.get() {
			return Ok(());
		}
		let mut raw = PWSTR::null();
		// SAFETY: WebView2 returns a NUL-terminated COM allocation. Its guard
		// frees it on every path. Never log the payload or JSON errors.
		unsafe { args.ParameterObjectAsJson(&raw mut raw) }?;
		let guard = CoTaskMemPWSTR::from(raw);
		// SAFETY: non-null, terminated wide string kept live by guard.
		if raw.is_null() || unsafe { raw.len() } > 16384 {
			s.skip();
			return Ok(());
		}
		if let Some(level) = severity(&guard.to_string()) {
			s.push(WebMetric::Console(level));
		} else {
			s.skip();
		}
		Ok(())
	}));
	let mut token = 0;
	// SAFETY: receiver and removal stay on the owning STA.
	unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) }?;
	s.hook(move || {
		// SAFETY: only this STA holds the registered receiver and token.
		let _ = unsafe { receiver.remove_DevToolsProtocolEventReceived(token) };
	});
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn web_trace_marks_use_insertion_order_and_ignore_dropped_inputs() {
		let trace = WebTrace::empty();
		trace.0.skip();
		trace.0.push(WebMetric::Http(401));
		assert_eq!(trace.mark(), Some(1));
		assert_eq!(trace.mark(), Some(2));
		trace.0.push(WebMetric::Http(503));
		assert_eq!(trace.mark(), Some(3));
		let indices = || {
			trace
				.marks()
				.into_iter()
				.map(|(i, _)| i)
				.collect::<Vec<_>>()
		};
		assert_eq!(indices(), [1, 1, 2]);
		for _ in 0..LIMIT - 1 {
			trace.0.push(WebMetric::Http(200));
		}
		assert_eq!(indices(), [0, 0, 1]);
		let (samples, skipped) = trace.snapshot();
		assert_eq!((samples.len(), skipped), (LIMIT, 2));
		assert!(matches!(samples[0].event, WebMetric::Http(503)));
		trace.0.push(WebMetric::Http(200));
		assert_eq!(indices(), [0, 0, 0]);
	}

	#[test]
	fn web_trace_marks_are_local_and_stop_with_the_recording() {
		let trace = WebTrace::empty();
		let key = trace.key();
		assert!(key.matches(&trace.clone()));
		assert!(!key.matches(&WebTrace::empty()));
		assert!(WebTrace::unavailable().mark().is_none());
		trace.0.push(WebMetric::Http(202));
		let before = serde_json::to_vec(&trace.snapshot().0).unwrap();
		for n in 1..=WebTrace::MAX_MARKS {
			assert_eq!(trace.mark(), Some(n));
		}
		assert_eq!(trace.mark(), None);
		assert_eq!(trace.snapshot().1, 0);
		assert_eq!(serde_json::to_vec(&trace.snapshot().0).unwrap(), before);
		drop(trace);
		assert!(key.0.upgrade().is_none());

		let trace = WebTrace::empty();
		trace.0.console_since.set(Some(13));
		assert_eq!(trace.mark(), Some(1));
		trace.stop();
		assert_eq!(trace.mark(), None);
		assert_eq!(trace.marks().len(), 1);
		assert_eq!(trace.console_since(), Some(13));
	}
	#[test]
	fn web_trace_bound_and_stop() {
		let trace = WebTrace::empty();
		for code in 200..400 {
			trace.0.push(WebMetric::Http(code));
		}
		trace.stop();
		trace.0.push(WebMetric::Console("error"));
		let (events, dropped) = trace.snapshot();
		assert_eq!((events.len(), dropped), (128, 72));
		assert!(matches!(events[0].event, WebMetric::Http(272)));
		assert!(matches!(events[127].event, WebMetric::Http(399)));
	}
	#[test]
	fn web_trace_discards_degraded_source_on_navigation() {
		let trace = WebTrace::empty();
		trace.0.push(WebMetric::Http(204));
		assert_eq!(trace.mark(), Some(1));
		trace.0.failed.set(true);
		trace.0.skip();
		trace.0.discard();
		trace.0.skip();
		trace.0.push(WebMetric::Http(200));
		assert!(!trace.active() && !trace.failed());
		assert!(trace.marks().is_empty());
		assert_eq!(trace.mark(), None);
		let (events, dropped) = trace.snapshot();
		assert!(events.is_empty());
		assert_eq!(dropped, 0);
	}
	#[test]
	fn web_trace_never_exports_page_data() {
		let level = severity(
			r#"{"message":{"text":"SECRET","level":"error","url":"secret","args":["cookie"]}}"#,
		)
		.unwrap();
		assert_eq!(
			serde_json::to_string(&WebSample { ms: 13, event: WebMetric::Console(level) }).unwrap(),
			r#"{"ms":13,"event":{"console":"error"}}"#
		);
		assert!(severity(r#"{"message":{"level":"SECRET"}}"#).is_none());
		assert!(severity(r#"{"message":{"level":"log","level":"error"}}"#).is_none());
	}
}
