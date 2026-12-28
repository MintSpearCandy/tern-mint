//! Explicit, page-local diagnostics. No driver, JavaScript, remote endpoint or
//! request access. Only a closed set of metadata can cross this boundary.
use std::{
	cell::{Cell, RefCell},
	collections::VecDeque,
	rc::Rc,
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
	start:   Instant,
	events:  RefCell<VecDeque<WebSample>>,
	skipped: Cell<usize>,
	live:    Cell<bool>,
	failed:  Cell<bool>,
	hooks:   RefCell<Vec<Box<dyn FnOnce()>>>,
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
			self.skip();
		}
		events.push_back(WebSample { ms: self.start.elapsed().as_millis() as u64, event });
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
impl WebTrace {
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
			start:   Instant::now(),
			events:  RefCell::default(),
			skipped: Cell::default(),
			live:    Cell::new(true),
			failed:  Cell::default(),
			hooks:   RefCell::default(),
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
				&& (result.is_err() || console(&s, &target).is_err())
			{
				s.failed.set(true);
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
		trace.0.failed.set(true);
		trace.0.skip();
		trace.0.discard();
		trace.0.skip();
		trace.0.push(WebMetric::Http(200));
		assert!(!trace.active() && !trace.failed());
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
