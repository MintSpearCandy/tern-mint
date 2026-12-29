//! Controller lifecycle metadata only. Never retain a COM object, a page,
//! user-provided text or an OS identifier in a failure summary.
use std::{
	cell::Cell,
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

/// Kept with the controller even if Close pumps a late failure callback.
pub(super) struct Life {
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
		tracing::debug!(generation = self.generation, at_ms = t, code, "web view controller closed");
	}
}

/// The last interrupting WebView2 failure in one window. Clones share
/// only the affected controller's anonymous lifecycle timestamps.
#[derive(Clone)]
pub struct WebFailure {
	pub(super) life:   Rc<Life>,
	pub(super) at:     u64,
	pub(super) kind:   i32,
	pub(super) reason: Option<i32>,
	pub(super) code:   Option<i32>,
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
	fn only_numeric_runtime_metadata_survives() {
		assert_eq!(numeric_version("156.0.1.23 beta"), Some([156, 0, 1, 23]));
		for input in ["", "1.2.3", "1.2.3.4.5", "1.2.3.4/path", "file:///tmp"] {
			assert_eq!(numeric_version(input), None);
		}
	}
	#[test]
	fn failure_follows_only_its_controller_through_close() {
		let life = Rc::new(Life::new());
		let f = WebFailure {
			life:   life.clone(),
			at:     now(),
			kind:   0,
			reason: Some(3),
			code:   Some(-1073741819),
		};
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
