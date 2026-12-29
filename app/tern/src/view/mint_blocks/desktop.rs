//! One-way composition from an explicitly opted-in local RDP host. No
//! SetParent (it joins the input queues), messages, input, or pixel buffers.
use std::{
	cell::RefCell,
	os::windows::io::{AsRawHandle as _, OwnedHandle},
	path::Path,
	ptr,
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_math::Rect;
use stencil_platform::Host;
use stencil_ui::{Document, NativeHole, NativeLayer, NativeView, NodeId, Tag};
use windows_sys::{
	Win32::{
		Foundation::{HWND, RECT, SIZE, STILL_ACTIVE},
		Graphics::Dwm::{
			DWM_THUMBNAIL_PROPERTIES, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_VISIBLE,
			DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
			DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
			DwmUpdateThumbnailProperties,
		},
		System::{SystemInformation::GetTickCount64, Threading::GetExitCodeProcess},
		UI::{
			Input::KeyboardAndMouse::IsWindowEnabled,
			WindowsAndMessaging::{
				FindWindowW, GetPropW, GetWindowRect, GetWindowThreadProcessId, IsChild, IsIconic,
				IsWindowVisible,
			},
		},
	},
	core::w,
};

use super::Tern;

struct Launch {
	pane:       u64,
	instance:   u64,
	seek_after: f64,
	recheck:    f64,
	exe:        String,
	name:       String,
	source:     Option<Source>,
}
struct Source {
	process: Option<OwnedHandle>,
	pid:     u32,
	window:  HWND,
}
type State = Rc<RefCell<Desktop>>;
#[derive(Default)]
struct Desktop {
	launches: Vec<Launch>,
	panel:    Option<Panel>,
	layers:   Vec<NativeLayer>,
	holes:    Vec<NativeHole>,
}
struct Panel {
	locale:  u64,
	pane:    u64,
	viewer:  HWND,
	overlay: NodeId,
	slot:    NodeId,
	thumb:   Option<Thumbnail>,
}
struct Slot;
impl NativeView for Slot {
	fn kind(&self) -> &'static str {
		"rdp-preview"
	}
}

pub(super) fn remember(app: &mut Tern, exe: String, name: String) {
	let Some(p) = app.session.focused() else {
		return;
	};
	let root = app.ui.root();
	let state = app.ui.state::<State>(root).cloned().unwrap_or_default();
	state.borrow_mut().launches.push(Launch {
		pane: p.id,
		instance: p.handoff_instance(),
		seek_after: 0.0,
		recheck: 0.0,
		exe,
		name,
		source: None,
	});
	app.ui.set_state(root, state);
}

pub(in crate::view) fn pause(doc: &Document) {
	if let Some(state) = doc.state::<State>(doc.root()) {
		let mut desktop = state.borrow_mut();
		if let Some(panel) = &mut desktop.panel {
			panel.thumb = None;
		}
		for l in &mut desktop.launches {
			l.seek_after = 0.0;
		}
	}
}

// Restrict discovery to the exact child started here. The caption only
// locates the top-level window; never accept it as identity or permission.
fn owns(hwnd: HWND, pid: u32) -> bool {
	let mut id = 0;
	// SAFETY: borrowed HWND; stale handles fail, id is writable.
	unsafe { GetWindowThreadProcessId(hwnd, &mut id) != 0 && id == pid }
}

// Windows boot ticks cross the process boundary. UI scheduling stays on
// document time. The source STA drops its opt-in at the same deadline.
fn remaining(pulse: u64, tick: u64) -> Option<u64> {
	const LIMIT_MS: u64 = 1200;
	let elapsed = tick.checked_sub(pulse)?;
	(pulse != 0 && elapsed < LIMIT_MS).then(|| LIMIT_MS - elapsed)
}

impl Launch {
	// A directly launched terminal starts at instance zero. Only replacement
	// or reattachment installs a snapshot generation. Keep the original OS
	// process open for querying so even a recycled PID cannot inherit it.
	fn observe(&mut self, instance: u64, pid: Option<u32>) -> bool {
		if self.instance != instance {
			return false;
		}
		let Some(pid) = pid else { return true };
		if let Some(source) = &self.source {
			return pid == source.pid;
		}
		let process = crate::mint_store::peer::verified(pid, Path::new(&self.exe));
		self.source = Some(Source { process, pid, window: ptr::null_mut() });
		true
	}

	fn viewer(&mut self, pid: u32, now: f64) -> Result<(HWND, HWND, u64), &'static str> {
		let source = self.source.as_mut().ok_or("starting")?;
		let process = source.process.as_ref().ok_or("identity")?;
		if source.window.is_null() {
			if now < self.seek_after {
				return Err("waiting");
			}
			self.seek_after = now + 500.0;
			let title: Vec<u16> = format!("{} (#{pid})", self.name)
				.encode_utf16()
				.chain([0])
				.collect();
			// SAFETY: title is terminated and lives across the lookup.
			let window = unsafe { FindWindowW(ptr::null(), title.as_ptr()) };
			if !owns(window, pid) {
				return Err("waiting");
			}
			source.window = window;
		}
		let window = source.window;
		let mut code = 0;
		let mut cloak = 0u32;
		// SAFETY: query-only handle pinned for this instance, correctly sized
		// outputs. The published handle is opaque and is never dereferenced.
		let (child, due) = unsafe {
			if pid != source.pid
				|| GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
				|| code != STILL_ACTIVE as u32
				|| !owns(window, pid)
			{
				return Err("closed");
			}
			let child = GetPropW(window, w!("Tern.Mint.Rdp.Viewer.1"));
			if child.is_null() {
				return Err("off");
			}
			let pulse = GetPropW(window, w!("Tern.Mint.Rdp.Pulse.1")) as usize as u64;
			let due = remaining(pulse, GetTickCount64()).ok_or("expired")?;
			if IsWindowVisible(window) == 0
				|| IsWindowEnabled(window) == 0
				|| IsIconic(window) != 0
				|| DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&raw mut cloak).cast(), 4) < 0
				|| cloak != 0
			{
				return Err("hidden");
			}
			(child, due)
		};
		// SAFETY: these read-only ancestry/visibility queries reject stale
		// handles.
		(owns(child, pid)
			&& unsafe {
				IsChild(window, child) != 0
					&& IsWindowVisible(child) != 0
					&& IsWindowEnabled(child) != 0
			})
		.then_some((window, child, due))
		.ok_or("viewer")
	}
}

fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let id = doc.create(Tag::Div);
	doc.add_class(id, class);
	doc.append(parent, id);
	id
}

pub(in crate::view) fn sync(app: &mut Tern, host: &Host) {
	let root = app.ui.root();
	let Some(state) = app.ui.state::<State>(root).cloned() else {
		return;
	};
	let mut d = state.borrow_mut();
	let s = &app.session;
	d.launches.retain_mut(|l| {
		s.pane(l.pane).is_some_and(|p| {
			let pid = if l.source.is_none() {
				s.local_child_pid(p)
			} else {
				None
			};
			p.alive() && l.observe(p.handoff_instance(), pid)
		})
	});
	let offer = (|| {
		if !s.window_focused || app.ui.occluded() || s.broadcasting() {
			return Err("paused");
		}
		let p = s.focused().ok_or("unfocused")?;
		let l = d
			.launches
			.iter_mut()
			.find(|l| l.pane == p.id)
			.ok_or("inactive")?;
		if p.snippet_instance() != Some(l.instance) || p.shows_chat() {
			return Err("suspended");
		}
		let parent = app.stage.pane_root(p.id).ok_or("mounting")?;
		let body = app
			.ui
			.children(parent)
			.iter()
			.copied()
			.find(|&id| app.ui.has_class(id, "tn-body"))
			.ok_or("layout")?;
		let (window, viewer, remaining_ms) =
			l.viewer(s.local_child_pid(p).ok_or("starting")?, app.ui.now)?;
		// A still desktop may have no other reason to render. Keep one
		// deadline even when many ordinary frames see the same pulse.
		let now = app.ui.now;
		if l.recheck <= now {
			l.recheck = now + remaining_ms as f64;
			app.ui.wake_at(l.recheck);
		}
		Ok((p.id, window, viewer, body))
	})();
	let doc = &mut app.ui;
	// Diagnostics through the existing control inspector reveal no window
	// handles, command lines, addresses or session content.
	if d.launches.is_empty() {
		doc.remove_attr(app.stage.root(), "data-rdp-host");
	} else {
		doc.set_attr(
			app.stage.root(),
			"data-rdp-host",
			offer.as_ref().err().copied().unwrap_or("offered"),
		);
	}
	let desired = offer.ok();
	if let Some(panel) = &d.panel
		&& desired.is_none_or(|(id, _, v, b)| {
			panel.pane != id
				|| panel.viewer != v
				|| !doc.contains(panel.overlay)
				|| doc.parent(panel.overlay) != Some(b)
		}) {
		let panel = d.panel.take().unwrap();
		if doc.contains(panel.overlay) {
			doc.remove(panel.overlay);
		}
	}
	if d.launches.is_empty() {
		doc.take_state::<State>(root);
		return;
	}
	let Some((pane, window, viewer, body)) = desired else {
		return;
	};
	let Desktop { panel, layers, holes, .. } = &mut *d;
	let panel = panel.get_or_insert_with(|| {
		let overlay = part(doc, body, "tn-rdp-preview");
		let header = part(doc, overlay, "tn-rdp-label");
		doc.append_text(header, &tr!("core.mint.rdp_preview"));
		let slot = part(doc, overlay, "tn-rdp-screen");
		doc.native_slot_or_embed(slot, || Box::new(Slot));
		Panel { locale: stencil_i18n::revision(), pane, viewer, overlay, slot, thumb: None }
	});
	let dest = host.hwnd().get() as HWND;
	let scale = host.scale() as f32;
	let clipped = (|| {
		// SAFETY: borrowed destination valid during this host callback.
		if doc.top_layer().is_some() || unsafe { IsIconic(dest) != 0 } {
			return None;
		}
		doc.native_layers(layers, holes);
		let layer = layers.iter().find(|l| l.node == panel.slot)?;
		if layer.occluded() || layer.moving || layer.transform.is_some() || layer.alpha < 1.0 {
			return None;
		}
		let r = layer.clip.unwrap_or(layer.rect?);
		if layers
			.iter()
			.any(|other| other.node != panel.slot && other.rect.is_some_and(|o| overlap(o, r)))
		{
			return None;
		}
		let frame = frame(r, scale)?;
		if holes[layer.holes.clone()]
			.iter()
			.any(|hole| overlap(hole.rect, r))
		{
			return None;
		}
		Some(frame)
	})();
	let Some(area) = clipped else {
		panel.thumb = None;
		doc.remove_attr(panel.slot, "data-preview");
		return;
	};
	let updated = (|| {
		if panel.thumb.is_none() {
			panel.thumb = Some(Thumbnail::new(dest, window)?);
		}
		panel.thumb.as_mut()?.update(window, viewer, area)
	})()
	.is_some();
	if !updated {
		panel.thumb = None;
	}
	let label = if updated { "live" } else { "unavailable" };
	let locale = stencil_i18n::revision();
	if panel.locale != locale
		|| doc
			.attr(panel.slot, "data-preview")
			.and_then(|a| a.text())
			.as_deref()
			!= Some(label)
	{
		panel.locale = locale;
		doc.set_attr(panel.slot, "data-preview", label);
		let header = doc.children(panel.overlay)[0];
		let text = if updated {
			tr!("core.mint.rdp_preview")
		} else {
			tr!("core.mint.rdp_unavailable")
		};
		doc.set_text(doc.children(header)[0], &text);
	}
}

fn overlap(a: Rect, b: Rect) -> bool {
	a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

type Area = [i32; 4];
fn frame(r: Rect, scale: f32) -> Option<Area> {
	let a = [
		(r.x * scale).ceil() as i32,
		(r.y * scale).ceil() as i32,
		((r.x + r.w) * scale).floor() as i32,
		((r.y + r.h) * scale).floor() as i32,
	];
	(a[0] >= 0 && a[1] >= 0 && a[2] - a[0] >= 64 && a[3] - a[1] >= 48).then_some(a)
}
fn fit([x, y, r, b]: Area, [left, top, right, bottom]: Area) -> Area {
	let (w, h) = (r - x, b - y);
	let (sw, sh) = (right - left, bottom - top);
	let k = (f64::from(w) / f64::from(sw)).min(f64::from(h) / f64::from(sh));
	let dw = (f64::from(sw) * k).floor() as i32;
	let dh = (f64::from(sh) * k).floor() as i32;
	let x = x + (w - dw) / 2;
	let y = y + (h - dh) / 2;
	[x, y, x + dw, y + dh]
}
fn raw([left, top, right, bottom]: Area) -> RECT {
	RECT { left, top, right, bottom }
}

struct Thumbnail {
	handle: isize,
	last:   Option<(Area, Area)>,
}
impl Drop for Thumbnail {
	fn drop(&mut self) {
		// SAFETY: one registration, owned exclusively until drop.
		unsafe {
			DwmUnregisterThumbnail(self.handle);
		}
	}
}
impl Thumbnail {
	fn new(dest: HWND, source: HWND) -> Option<Self> {
		let mut handle = 0;
		// SAFETY: these are top-level HWNDs, the destination belongs to this
		// process. DWM starts invisible; never show an uncropped frame.
		(unsafe { DwmRegisterThumbnail(dest, source, &mut handle) } >= 0)
			.then(|| Self { handle, last: None })
	}

	fn update(&mut self, window: HWND, viewer: HWND, area: Area) -> Option<()> {
		let mut size = SIZE::default();
		let mut parent = RECT::default();
		let mut view = RECT::default();
		let matches = |p: RECT, s: SIZE| p.right - p.left == s.cx && p.bottom - p.top == s.cy;
		// SAFETY: all three outputs are correctly sized. No synchronous call
		// to the ActiveX window procedure and no cross-process input queues.
		unsafe {
			if DwmQueryThumbnailSourceSize(self.handle, &mut size) < 0
				|| GetWindowRect(window, &mut parent) == 0
				|| GetWindowRect(viewer, &mut view) == 0
			{
				return None;
			}
			if !matches(parent, size)
				&& (DwmGetWindowAttribute(
					window,
					DWMWA_EXTENDED_FRAME_BOUNDS as u32,
					(&raw mut parent).cast(),
					size_of::<RECT>() as u32,
				) < 0
					|| !matches(parent, size))
			{
				return None;
			}
		}
		let src = [
			view.left - parent.left,
			view.top - parent.top,
			view.right - parent.left,
			view.bottom - parent.top,
		];
		if src[0] < 0
			|| src[1] <= 0
			|| src[2] > size.cx
			|| src[3] > size.cy
			|| src[2] <= src[0]
			|| src[3] <= src[1]
		{
			return None;
		}
		let dst = fit(area, src);
		if self.last == Some((src, dst)) {
			return Some(());
		}
		let props = DWM_THUMBNAIL_PROPERTIES {
			dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE,
			rcDestination: raw(dst),
			rcSource: raw(src),
			fVisible: 1,
			..Default::default()
		};
		// SAFETY: self owns the live registration; properties are copied.
		if unsafe { DwmUpdateThumbnailProperties(self.handle, &props) } < 0 {
			return None;
		}
		self.last = Some((src, dst));
		Some(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn preview_needs_a_recent_monotonic_pulse() {
		assert_eq!(remaining(0, 0), None);
		assert_eq!(remaining(1, 0), None);
		assert_eq!(remaining(u64::MAX, 1), None);
		let tick = u64::from(u32::MAX) + 999;
		assert_eq!(remaining(tick, tick), Some(1200));
		assert_eq!(remaining(tick, tick + 1199), Some(1));
		assert_eq!(remaining(tick, tick + 1200), None);
		assert_eq!(remaining(1, u64::MAX), None);
	}

	#[test]
	fn destination_is_inside_the_clip_at_fractional_dpi() {
		let clip = Rect { x: 1.2, y: 30.5, w: 364.5, h: 630.0 };
		for scale in [1.0, 1.25, 1.5, 2.0] {
			let area = frame(clip, scale).unwrap();
			for source in [[0, 28, 1280, 828], [0, 40, 960, 600], [8, 34, 608, 1200]] {
				let [l, t, r, b] = fit(area, source);
				assert!(l as f32 >= clip.x * scale && t as f32 >= clip.y * scale);
				assert!(r as f32 <= (clip.x + clip.w) * scale && b as f32 <= (clip.y + clip.h) * scale);
				let ratio = (source[2] - source[0]) as f32 / (source[3] - source[1]) as f32;
				assert!(((r - l) as f32 / (b - t) as f32 - ratio).abs() < 0.015);
			}
		}
		assert!(frame(Rect { w: 20.0, ..clip }, 2.0).is_none());
		assert!(frame(Rect { x: -2.0, ..clip }, 1.5).is_none());
	}
	#[test]
	fn a_replacement_never_inherits_the_offer() {
		let mut l = Launch {
			pane:       7,
			instance:   0,
			seek_after: 0.0,
			recheck:    0.0,
			exe:        String::new(),
			name:       String::new(),
			source:     None,
		};
		assert!(l.observe(0, None));
		assert!(!l.observe(12, None));
		l.instance = 12;
		assert!(l.observe(12, None));
		assert!(!l.observe(0, None));
		assert!(!l.observe(13, None));
	}
}
