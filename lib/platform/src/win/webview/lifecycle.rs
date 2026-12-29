//! Controller lifecycle metadata only. Never retain a COM object, a page,
//! user-provided text or an OS identifier in a failure summary.
use std::{
	cell::{Cell, RefCell},
	fmt,
	rc::Rc,
	sync::{
		LazyLock,
		atomic::{AtomicU64, Ordering},
	},
	time::Instant,
};

use super::{ICoreWebView2Environment, PWSTR, take_pwstr};

/// Milliseconds from the first controller request, independent of wall time.
pub(super) fn now() -> u64 {
	static START: LazyLock<Instant> = LazyLock::new(Instant::now);
	START.elapsed().as_millis() as u64
}

pub(super) fn numeric_version(value: &str) -> Option<[u32; 4]> {
	let mut parts = value.split_ascii_whitespace().next()?.split('.');
	let mut version = [0; 4];
	for n in &mut version {
		*n = parts.next()?.parse().ok()?;
	}
	parts.next().is_none().then_some(version)
}

pub(super) fn version_label(version: Option<[u32; 4]>) -> String {
	show(version.map(|[a, b, c, d]| format!("{a}.{b}.{c}.{d}")))
}

fn show(n: Option<impl fmt::Display>) -> String {
	n.map_or_else(|| "unknown".to_owned(), |v| v.to_string())
}

/// Ordered host observations, not a browser history. The engine can send
/// callbacks from overlapping navigations. Do not pair starts with completions
/// or infer successful loads or paints from these markers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
	NavStart,
	Content,
	NavEnd,
	Show,
	Hide,
	Bounds,
	Preview,
	PreviewReady,
	PreviewError,
}

const KEEP: usize = 12;

/// Collect only typed markers. No page identifiers, geometry or resource names.
/// The cursor gives a stable order even for callbacks in the same millisecond.
#[derive(Clone, Copy, Default)]
struct Recent {
	tail:    [Option<(u64, Step)>; KEEP],
	next:    usize,
	dropped: u64,
}

impl Recent {
	fn push(&mut self, at: u64, step: Step) {
		// Resizing and closing can animate the host rect every frame. Keep
		// the last change in each uninterrupted burst as one observation.
		if step == Step::Bounds {
			let previous = (self.next + KEEP - 1) % KEEP;
			if let Some((last, Step::Bounds)) = &mut self.tail[previous] {
				*last = at;
				return;
			}
		}
		if self.tail[self.next].replace((at, step)).is_some() {
			self.dropped = self.dropped.saturating_add(1);
		}
		self.next = (self.next + 1) % KEEP;
	}

	fn events(&self) -> impl Iterator<Item = (u64, Step)> + '_ {
		self.tail[self.next..]
			.iter()
			.chain(&self.tail[..self.next])
			.flatten()
			.copied()
	}
}

impl fmt::Display for Recent {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "omitted={} recent_ms=[", self.dropped)?;
		for (i, (at, step)) in self.events().enumerate() {
			if i > 0 {
				f.write_str(",")?;
			}
			write!(f, "{at}@{step:?}")?;
		}
		f.write_str("]")
	}
}

/// Kept with the controller even if Close pumps a late failure callback.
pub(super) struct Life {
	activity:       Cell<Activity>,
	recent:         Cell<Recent>,
	pub generation: u64,
	pub created:    u64,
	version:        Cell<Option<[u32; 4]>>,
	attached:       Cell<Option<u64>>,
	retired:        Cell<Option<(u64, &'static str)>>,
	closing:        Cell<Option<u64>>,
	closed:         Cell<Option<(u64, i32)>>,
}

impl Life {
	pub fn new() -> Self {
		static NEXT: AtomicU64 = AtomicU64::new(1);
		Self {
			activity:   Cell::default(),
			recent:     Cell::default(),
			generation: NEXT.fetch_add(1, Ordering::Relaxed),
			created:    now(),
			version:    Cell::default(),
			attached:   Cell::default(),
			retired:    Cell::default(),
			closing:    Cell::default(),
			closed:     Cell::default(),
		}
	}

	pub fn runtime(&self, env: &ICoreWebView2Environment) {
		let mut text = PWSTR::null();
		// SAFETY: the environment allocates the string; take_pwstr frees it.
		let result = unsafe { env.BrowserVersionString(&raw mut text) };
		let version = take_pwstr(text);
		if result.is_ok() {
			self.version.set(numeric_version(&version));
		}
	}

	pub fn version(&self) -> String {
		version_label(self.version.get())
	}

	pub fn attach(&self) -> u64 {
		let t = now();
		self.attached.set(Some(t));
		t
	}

	pub fn retired(&self) -> bool {
		self.retired.get().is_some()
	}

	fn mark(&self, at: u64, step: Step) {
		let mut recent = self.recent.get();
		recent.push(at, step);
		self.recent.set(recent);
	}

	pub fn observe(&self, step: Step) {
		self.mark(now(), step);
	}

	/// Record the host's requested state, not the browser's visibility API.
	pub fn visibility(&self, visible: bool) {
		let mut state = self.activity.get();
		if state.visibility.is_none_or(|(_, value)| value != visible) {
			let at = now();
			self.mark(at, if visible { Step::Show } else { Step::Hide });
			state.visibility = Some((at, visible));
			self.activity.set(state);
		}
	}

	pub fn capture(&self) -> u64 {
		let mut state = self.activity.get();
		let serial = state.capture.map_or(1, |c| c.serial.wrapping_add(1));
		let requested = now();
		self.mark(requested, Step::Preview);
		state.capture = Some(Capture { serial, requested, completed: None });
		self.activity.set(state);
		serial
	}

	pub fn captured(&self, serial: u64, result: i32) {
		let mut state = self.activity.get();
		if let Some(capture) = &mut state.capture
			&& capture.serial == serial
			&& capture.completed.is_none()
		{
			let at = now();
			self.mark(
				at,
				if result < 0 {
					Step::PreviewError
				} else {
					Step::PreviewReady
				},
			);
			capture.completed = Some((at, result));
			self.activity.set(state);
		}
	}

	pub fn failure(
		self: &Rc<Self>,
		kind: i32,
		reason: Option<i32>,
		code: Option<i32>,
	) -> WebFailure {
		WebFailure {
			life: self.clone(),
			activity: self.activity.get(),
			recent: self.recent.get(),
			at: now(),
			kind,
			reason,
			code,
		}
	}

	pub fn retire(&self, source: &'static str) {
		if self.retired.get().is_none() {
			let t = now();
			self.retired.set(Some((t, source)));
			tracing::debug!(
				generation = self.generation,
				at_ms = t,
				source,
				"web view controller retired"
			);
		}
	}

	pub fn closing(&self) {
		let t = now();
		self.closing.set(Some(t));
		tracing::debug!(generation = self.generation, at_ms = t, "web view controller closing");
	}

	pub fn closed(&self, code: i32) {
		let t = now();
		self.closed.set(Some((t, code)));
		tracing::debug!(generation = self.generation, at_ms = t, code, activity = %self.recent.get(), "web view controller closed");
	}
}

/// Freeze activity at the callback. Later UI updates or completion of a
/// previous capture must not change the evidence for that interruption.
#[derive(Clone, Copy, Default)]
struct Activity {
	visibility: Option<(u64, bool)>,
	capture:    Option<Capture>,
}

#[derive(Clone, Copy)]
struct Capture {
	serial:    u64,
	requested: u64,
	completed: Option<(u64, i32)>,
}

/// The last interrupting WebView2 failure in one window. Clones share
/// only the affected controller's anonymous lifecycle timestamps.
#[derive(Clone)]
pub struct WebFailure {
	activity:          Activity,
	recent:            Recent,
	pub(super) life:   Rc<Life>,
	pub(super) at:     u64,
	pub(super) kind:   i32,
	pub(super) reason: Option<i32>,
	pub(super) code:   Option<i32>,
}

impl WebFailure {
	/// Close can pump a delayed ProcessFailed callback. Trace it, but
	/// never replace a live page's interruption with a retired one's.
	pub(super) fn publish(self, latest: &RefCell<Option<Self>>) -> bool {
		if self.life.retired() {
			return false;
		}
		latest.replace(Some(self));
		true
	}
}

impl fmt::Display for WebFailure {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let life = &self.life;
		let role = match self.kind {
			0 => "browser_exit",
			1 => "renderer_exit",
			2 => "renderer_unresponsive",
			3 => "frame_renderer_exit",
			4 => "utility_exit",
			5 => "sandbox_helper_exit",
			6 => "gpu_exit",
			7 => "ppapi_plugin_exit",
			8 => "ppapi_broker_exit",
			_ => "other",
		};
		let reason = match self.reason {
			Some(0) => "unexpected",
			Some(1) => "unresponsive",
			Some(2) => "terminated",
			Some(3) => "crashed",
			Some(4) => "launch_failed",
			Some(5) => "out_of_memory",
			Some(6) => "profile_deleted",
			_ => "unknown",
		};
		let exit = show(self.code.map(|n| format!("0x{n:08x}")));
		write!(
			f,
			"WebView2 runtime={} generation={} created_ms={} attached_ms={} failed_ms={} \
			 kind={}({role}) reason={}({reason}) exit={exit}",
			life.version(),
			life.generation,
			life.created,
			show(life.attached.get()),
			self.at,
			self.kind,
			show(self.reason)
		)?;
		write!(f, " {}", self.recent)?;
		if let Some((at, visible)) = self.activity.visibility {
			write!(f, " host_visible={visible} visibility_ms={at}")?;
		}
		if let Some(capture) = self.activity.capture {
			write!(f, " capture_ms={}", capture.requested)?;
			if let Some((at, code)) = capture.completed {
				write!(f, " captured_ms={at} capture_hr=0x{code:08x}")?;
			}
		}
		if let Some((at, source)) = life.retired.get() {
			write!(f, " retired_ms={at} source={source}")?;
		}
		if let Some(t) = life.closing.get() {
			write!(f, " closing_ms={t}")?;
		}
		if let Some((t, code)) = life.closed.get() {
			write!(f, " closed_ms={t} close_hr=0x{code:08x}")?;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn events_keep_ties_in_order_and_disclose_omitted_callbacks() {
		let mut r = Recent::default();
		for _ in 0..(2 * KEEP + 1) {
			r.push(3, Step::NavStart);
		}
		r.push(4, Step::NavStart);
		r.push(4, Step::Content);
		r.push(4, Step::NavEnd);
		assert_eq!(r.dropped, KEEP as u64 + 4);
		let events: Vec<_> = r.events().collect();
		assert_eq!(events.len(), KEEP);
		assert!(events[..KEEP - 3].iter().all(|&e| e == (3, Step::NavStart)));
		assert_eq!(&events[KEEP - 3..], &[
			(4, Step::NavStart),
			(4, Step::Content),
			(4, Step::NavEnd)
		]);
	}

	#[test]
	fn resize_bursts_keep_final_time_and_do_not_erase_navigation() {
		let mut r = Recent::default();
		r.push(1, Step::NavStart);
		for at in 2..100 {
			r.push(at, Step::Bounds);
		}
		r.push(100, Step::Hide);
		r.push(100, Step::Bounds);
		r.push(101, Step::Bounds);
		assert_eq!(r.dropped, 0);
		assert_eq!(r.events().collect::<Vec<_>>(), [
			(1, Step::NavStart),
			(99, Step::Bounds),
			(100, Step::Hide),
			(101, Step::Bounds),
		]);
		// The last slot wraps back to a cursor at zero.
		for _ in 4..KEEP - 1 {
			r.push(102, Step::Content);
		}
		r.push(103, Step::Bounds);
		r.push(104, Step::Bounds);
		assert_eq!(r.dropped, 0);
		assert_eq!(r.events().last(), Some((104, Step::Bounds)));
	}

	#[test]
	fn failed_controller_freezes_its_own_steps_before_late_callbacks() {
		let life = Rc::new(Life::new());
		life.visibility(true);
		life.visibility(true);
		life.observe(Step::NavStart);
		let old = life.capture();
		let current = life.capture();
		life.captured(old, 0);
		life.captured(current, -1);
		life.captured(current, 0);
		life.visibility(false);
		let fault = life.failure(0, None, None);
		life.observe(Step::NavEnd);
		life.visibility(true);
		let actual: Vec<_> = fault.recent.events().map(|(_, e)| e).collect();
		assert_eq!(actual, [
			Step::Show,
			Step::NavStart,
			Step::Preview,
			Step::Preview,
			Step::PreviewError,
			Step::Hide
		]);
		assert!(fault.recent.events().all(|(at, _)| at <= fault.at));
		assert_eq!(fault.activity.capture.unwrap().completed.unwrap().1, -1);
		assert!(Life::new().recent.get().events().next().is_none());
	}

	#[test]
	fn last_capture_and_visibility_are_frozen_when_the_event_arrives() {
		let life = Rc::new(Life::new());
		assert!(
			!life
				.failure(0, None, None)
				.to_string()
				.contains("host_visible")
		);
		life.visibility(true);
		let a = life.capture();
		let b = life.capture();
		life.captured(a, 0);
		let pending = life.failure(0, None, None);
		life.visibility(false);
		life.captured(b, -1);
		let summary = pending.to_string();
		assert!(summary.contains("host_visible=true") && summary.contains("capture_ms="));
		assert!(!summary.contains("captured_ms="));
		let next = life.failure(0, None, None).to_string();
		assert!(next.contains("host_visible=false") && next.contains("capture_hr=0xffffffff"));
	}
	#[test]
	fn delayed_failure_during_close_cannot_replace_another_controllers_report() {
		let latest = RefCell::default();
		let old = Rc::new(Life::new());
		let live = Rc::new(Life::new());
		old.retire("view");
		assert!(live.failure(0, Some(3), Some(-1073741819)).publish(&latest));
		old.closing();
		assert!(!old.failure(0, None, None).publish(&latest));
		assert_eq!(latest.borrow().as_ref().unwrap().life.generation, live.generation);
	}
	#[test]
	fn only_numeric_runtime_metadata_survives() {
		assert_eq!(numeric_version("156.0.1.23 beta"), Some([156, 0, 1, 23]));
		for input in ["", "1.2.3", "1.2.3.4.5", "1.2.3.4/path", "file:///tmp"] {
			assert_eq!(numeric_version(input), None);
		}
	}
	#[test]
	fn failure_follows_only_its_controller_through_close() {
		let life = Rc::new(Life::new());
		let f = life.failure(0, Some(3), Some(-1073741819));
		let next = Life::new();
		assert_ne!(life.generation, next.generation);
		next.retire("window");
		let s = f.to_string();
		assert!(s.contains("reason=3(crashed) exit=0xc0000005"));
		assert!(!s.contains("source="));
		life.retire("view");
		life.retire("orphan");
		life.closing();
		life.closed(0);
		assert!(f.to_string().contains("source=view closing_ms="));
		let old = WebFailure { reason: None, code: None, ..f };
		assert!(
			old.to_string()
				.contains("reason=unknown(unknown) exit=unknown")
		);
	}
}
