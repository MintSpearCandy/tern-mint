//! Self-reports from the reviewed tool actor, not execution authority.
//! Only the native launcher assigns this observer to a pane. Ordinary
//! surfaces, restored panes and restarted programs have no observer.
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use stencil_term::{
	Surfaces,
	surface::{EpochId, SurfaceMode},
};

use super::{
	Action, Journal, Outcome, Run, RunId, Source, Tally,
	timeline::{Phase, health::Progress},
};

#[derive(Debug, PartialEq, Eq)]
struct Notice {
	sequence: u32,
	id:       RunId,
	action:   Action,
	source:   Source,
	result:   Option<Outcome>,
}

fn decimal<T: std::str::FromStr + std::fmt::Display>(s: &str) -> Option<T> {
	let n = s.parse::<T>().ok()?;
	(n.to_string() == s).then_some(n)
}

fn hex(s: &str, width: usize) -> bool {
	s.len() == width
		&& s
			.bytes()
			.all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

impl Notice {
	fn parse(role: &str, expected: Option<&str>) -> Option<Self> {
		if role.len() > 128 {
			return None;
		}
		let mut fields = role.strip_prefix("mint.r1.")?.split('.');
		let stamp = fields.next()?;
		if !hex(stamp, 64) || expected.is_some_and(|s| s != stamp) {
			return None;
		}
		let revision = u32::from_str_radix(&stamp[..8], 16).ok()?;
		let sequence = decimal::<u32>(fields.next()?)?;
		let token = fields.next()?;
		let slot = decimal::<u8>(fields.next()?)?;
		if sequence == 0 || !hex(token, 12) || !(1..=6).contains(&slot) {
			return None;
		}
		let id = RunId(u64::from_str_radix(token, 16).ok()?);
		let source = match fields.next()? {
			"p" => Source::PythonTool,
			"l" => Source::LuauTool,
			"c" => Source::Tool,
			_ => return None,
		};
		let state = fields.next()?;
		let code = decimal::<i64>(fields.next()?)?;
		let result = match (state, code) {
			("running", 0) => None,
			("exit", n) if (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&n) => {
				Some(Outcome::Exited(n))
			},
			("cancel", 0) => Some(Outcome::Cancelled),
			("timeout", 0) => Some(Outcome::TimedOut),
			("protocol", 0) if matches!(source, Source::PythonTool | Source::LuauTool) => {
				Some(Outcome::Protocol)
			},
			("denied", 0) => Some(Outcome::NotStarted),
			_ => return None,
		};
		if fields.next().is_some() {
			return None;
		}
		Some(Self { sequence, id, action: Action::Program { revision, slot }, source, result })
	}
}

// A companion is data supplied by this same tool, never a host observation.
// Reject accidental cross-run reuse, including an old cancellation paired
// with a later success. Neither the digest nor these counts grant authority.
fn progress(role: &str, report: &str) -> Option<Progress> {
	if report.len() > 100 {
		return None;
	}
	let (tag, fields) = report.strip_prefix("mint.q1.")?.split_once('.')?;
	if tag != stencil_encoding::hex::encode(&Sha256::digest(role.as_bytes())) {
		return None;
	}
	Progress::parse(fields)
}

pub(crate) struct Observer {
	pub journal: Journal,
	expected:    Option<String>,
	instance:    Option<u64>,
	epoch:       Option<EpochId>,
	sequence:    u32,
	pending:     Option<Run>,
	completed:   Option<(RunId, Action)>,
	retired:     bool,
}

impl Observer {
	pub fn new(journal: Journal, expected: Option<String>) -> Self {
		Self {
			journal,
			expected,
			instance: None,
			epoch: None,
			sequence: 0,
			pending: None,
			completed: None,
			retired: false,
		}
	}

	pub fn retire(&mut self) {
		self.retired = true;
		if let Some(mut prev) = self.pending.take() {
			prev.timeline.mark(Phase::Detached);
		}
	}

	pub fn detached(&mut self) {
		if self.epoch.is_some() {
			self.retire();
		}
	}

	pub fn observe(&mut self, instance: u64, surfaces: &Surfaces, sample: (Duration, bool)) {
		if self.retired {
			return;
		}
		let Some(surface) = surfaces.live() else {
			self.detached();
			return;
		};
		let doc = surface.doc();
		let epoch = doc.epoch();
		if self.instance.is_some_and(|v| v != instance)
			|| self.epoch.is_some_and(|v| v.instance() != epoch.instance())
			|| surfaces.app() != Some("mint-tools")
			|| surface.id() != "tool"
			|| surface.mode() != SurfaceMode::Screen
			|| !surface.listens()
		{
			self.retire();
			return;
		}
		if self.epoch == Some(epoch) {
			return;
		}
		self.epoch = Some(epoch);
		self.instance = Some(instance);
		// Only typed roles in the dock. Never traverse the main region,
		// which contains arguments, labels and child output.
		if let Some(row) = doc.get("dock").and_then(|dock| doc.children(dock).next())
			&& let Some(role) = row.prop("role").and_then(serde_json::Value::as_str)
			&& let Some(notice) = Notice::parse(role, self.expected.as_deref())
		{
			self.accept(notice, sample, || progress(role, doc.children(row).nth(1)?.role()?));
		}
	}

	/// Called only on an explicit request from Snippets. No result is
	/// harvested on a frame tick, and a matching receipt never grants input.
	pub fn proposal(&self, instance: u64, surfaces: &Surfaces) -> Option<(RunId, String)> {
		let (id, action) = self.completed?;
		let live = surfaces.live()?;
		let doc = live.doc();
		if self.retired
			|| self.instance != Some(instance)
			|| self.epoch != Some(doc.epoch())
			|| surfaces.app() != Some("mint-tools")
			|| live.id() != "tool"
			|| !live.listens()
			|| live.mode() != SurfaceMode::Screen
		{
			return None;
		}
		let row = doc.children(doc.get("dock")?).next()?;
		let report = Notice::parse(row.role()?, self.expected.as_deref())?;
		if report.sequence != self.sequence
			|| report.id != id
			|| report.action != action
			|| !matches!(report.source, Source::PythonTool | Source::LuauTool)
			|| report.result != Some(Outcome::Exited(0))
		{
			return None;
		}
		let section = doc
			.children(doc.get("main")?)
			.take(12)
			.find(|n| n.role() == Some("mint.proposal"))?;
		let payload = doc
			.children(section)
			.take(2)
			.find(|n| n.role() == Some("mint.envelope"))?
			.text();
		(payload.len() <= 4096).then(|| (id, payload.to_owned()))
	}

	#[cfg(test)]
	fn receive(&mut self, notice: Notice) {
		self.accept(notice, (Duration::ZERO, false), || None);
	}

	fn accept(
		&mut self,
		notice: Notice,
		sample: (Duration, bool),
		companion: impl FnOnce() -> Option<Progress>,
	) {
		if self.retired || notice.sequence < self.sequence {
			return;
		}
		// A denial is a pre-launch report only. Once we saw the process
		// running it cannot become safe to assume that nothing happened.
		if notice.sequence == self.sequence && notice.result == Some(Outcome::NotStarted) {
			return;
		}
		if notice.sequence > self.sequence {
			// A fast process can finish in the first frame. A newer sequence
			// never supplies a missing exit status for an earlier invocation.
			if let Some(mut prev) = self.pending.take() {
				prev.timeline.mark(Phase::Replaced);
			}
			let skipped = notice.sequence - self.sequence - 1;
			self.sequence = notice.sequence;
			self.completed = None;
			let mut run = self.journal.run(notice.id, notice.source, notice.action, 0);
			run.timeline.skipped = skipped;
			self.pending = Some(run);
		}
		let Some(pending) = self.pending.as_mut().filter(|run| {
			run.id() == notice.id
				&& run.report.action == notice.action
				&& run.report.source == notice.source
		}) else {
			return;
		};
		pending.timeline.health.pump.sample(sample.0, sample.1);
		let Some(result) = notice.result else {
			pending.timeline.mark(Phase::Running);
			return;
		};
		if matches!(notice.source, Source::PythonTool | Source::LuauTool)
			&& result != Outcome::NotStarted
		{
			pending.timeline.health.progress =
				companion().filter(|q| !matches!(result, Outcome::Exited(_)) || q.waited);
		}
		if let Some(run) = self.pending.take() {
			if matches!(notice.source, Source::PythonTool | Source::LuauTool)
				&& result == Outcome::Exited(0)
			{
				self.completed = Some((notice.id, notice.action));
			}
			run.finish(result, None, Tally::default());
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::mint_actions::{Fault, Window};

	fn notice(s: &str) -> Notice {
		Notice::parse(&format!("mint.r1.{}.{}", "a".repeat(64), s), None).unwrap()
	}

	#[test]
	fn counters_are_bound_to_one_matched_terminal_receipt() {
		use sha2::Digest as _;
		let role = format!("mint.r1.{}.1.123456abcdef.1.p.cancel.0", "a".repeat(64));
		let digest = stencil_encoding::hex::encode(&Sha256::digest(role.as_bytes()));
		let companion = format!("mint.q1.{digest}.6.4.1.0.0");
		assert!(progress(&role.replace("cancel", "exit"), &companion).is_none());
		assert!(progress(&role.replace("abcdef", "abcdee"), &companion).is_none());
		let journal = Journal::new(Window::default(), "");
		let mut observer = Observer::new(journal.clone(), None);
		let sample = (Duration::from_millis(7), true);
		observer.accept(notice("1.123456abcdef.1.p.running.0"), sample, || panic!());
		observer.accept(notice("1.123456abcdef.2.p.cancel.0"), sample, || panic!());
		observer.accept(Notice::parse(&role, None).unwrap(), sample, || progress(&role, &companion));
		observer.accept(notice("1.123456abcdef.1.p.exit.0"), sample, || panic!());
		let rows = journal.list();
		assert_eq!(rows[0].summary.result, Outcome::Cancelled);
		let health = &rows[0].timeline.health;
		assert_eq!(health.pump.samples, 2);
		assert_eq!(health.pump.backlogged, 2);
		assert_eq!(health.progress.unwrap().overwritten, 4);
		assert!(observer.completed.is_none());
	}

	#[test]
	fn missing_tool_reports_do_not_create_fake_timing_or_exit() {
		let journal = Journal::new(Window::default(), "");
		let mut observer = Observer::new(journal.clone(), None);
		observer.receive(notice("1.123456abcdef.1.l.running.0"));
		observer.receive(notice("4.abcdef123456.2.p.exit.0"));
		observer.receive(notice("1.123456abcdef.1.l.exit.0"));
		let rows = journal.list();
		assert_eq!(rows.len(), 2);
		assert_eq!(rows[0].timeline.skipped, 2);
		assert_eq!(rows[0].timeline.duration(), None);
		assert_eq!(rows[1].summary.result, Outcome::Fault(Fault::Unknown));
		assert_eq!(rows[1].timeline.points().last().unwrap().phase, Phase::Replaced);
		observer.receive(notice("5.123456abcdef.1.l.running.0"));
		observer.retire();
		assert_eq!(journal.list()[0].timeline.points().last().unwrap().phase, Phase::Detached);
	}

	#[test]
	fn protocol_failure_cannot_authorize_a_later_success_for_the_same_run() {
		let journal = Journal::new(Window::default(), "");
		let mut owner = Observer::new(journal.clone(), None);
		owner.receive(notice("1.123456abcdef.1.p.running.0"));
		owner.receive(notice("1.123456abcdef.2.p.running.0"));
		owner.receive(notice("1.123456abcdef.1.l.running.0"));
		owner.receive(notice("1.123456abcdef.1.p.running.0"));
		owner.receive(notice("1.123456abcdef.1.p.protocol.0"));
		owner.receive(notice("1.123456abcdef.1.p.exit.0"));
		assert_eq!(journal.list().len(), 1);
		assert_eq!(journal.list()[0].summary.result, Outcome::Protocol);
		assert_eq!(journal.list()[0].timeline.health.frames, 2);
		assert!(owner.completed.is_none());
		owner.receive(notice("2.123456abcdff.1.l.protocol.0"));
		assert_eq!(journal.list()[0].summary.result, Outcome::Protocol);
	}

	#[test]
	fn mint_tool_luau_source() {
		assert_eq!(notice("1.123456abcdef.1.l.exit.0").source, Source::LuauTool);
	}

	fn screen(app: &str, role: &str) -> stencil_term::Screen {
		use serde_json::json;
		let mut screen = stencil_term::Screen::with_config(90, 30, stencil_term::Config {
			surfaces: true,
			..Default::default()
		});
		for (verb, body) in [
			("q", json!({"q":"hello","v":[1],"app":app})),
			("o", json!({"id":"tool","mode":"screen","listen":true})),
			(
				"f",
				json!({"sf":"tool","s":1,"ops":[
					["add","main","tool",null,{"id":"main","k":"col"}],
					["add","dock","tool",null,{"id":"dock","k":"col"}],
						  ["add","suggest","main",null,{"id":"suggest","k":"section","p":{"role":"mint.proposal"}}],
						  ["add","value","suggest",null,{"id":"value","k":"code","p":{"role":"mint.envelope","text":"selected"}}],
					["add","controls","dock",null,{"id":"controls","k":"row","p":{"role":role}}]
				]}),
			),
		] {
			screen.feed(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
		}
		screen
	}

	#[test]
	fn queue_data_needs_the_same_tool_surface_and_cannot_override_the_outcome() {
		use serde_json::json;
		use sha2::Digest as _;
		let stamp = "a".repeat(64);
		let role = format!("mint.r1.{stamp}.2.123456abcdef.1.p.exit.0");
		let digest = stencil_encoding::hex::encode(&Sha256::digest(role.as_bytes()));
		for (extra, valid) in [
			(format!("mint.q1.{digest}.5.4.0.8.1"), true),
			(format!("mint.q1.{digest}.5.4.0.8.0"), false),
			(format!("mint.q1.{digest}.5.6.0.8.1"), false),
			("mint.close".into(), false),
		] {
			let mut surface = screen("mint-tools", &role);
			let body = json!({"sf":"tool","s":2,"ops":[
				["add","run","controls",null,{"id":"run","k":"button"}],
				["add","end","controls",null,{"id":"end","k":"row","p":{"role":extra}}]
			]});
			surface.feed(format!("\x1b_tsp;f;{body}\x1b\\").as_bytes());
			let journal = Journal::new(Window::default(), "");
			let mut observer = Observer::new(journal.clone(), Some(stamp.clone()));
			observer.observe(1, surface.surfaces(), (Duration::ZERO, false));
			observer.observe(1, surface.surfaces(), (Duration::from_secs(1), true));
			let rows = journal.list();
			assert_eq!(rows.len(), 1);
			assert_eq!(rows[0].summary.result, Outcome::Exited(0));
			let health = &rows[0].timeline.health;
			assert_eq!((health.pump.samples, health.pump.backlogged), (1, 0));
			assert_eq!(health.progress.is_some(), valid);
		}
	}

	#[test]
	fn proposals_are_available_only_from_a_successful_live_reviewed_run() {
		let stamp = "b".repeat(64);
		for (report, valid) in [
			("p.exit.0", true),
			("l.exit.0", true),
			("l.cancel.0", false),
			("p.protocol.0", false),
			("l.protocol.0", false),
			("c.exit.0", false),
			("p.exit.1", false),
			("p.cancel.0", false),
			("p.running.0", false),
		] {
			let role = format!("mint.r1.{stamp}.1.abcdefabcdef.1.{report}");
			let test = screen("mint-tools", &role);
			let mut observer = Observer::new(Journal::new(Window::default(), ""), Some(stamp.clone()));
			assert!(observer.proposal(1, test.surfaces()).is_none());
			observer.observe(1, test.surfaces(), (Duration::ZERO, false));
			assert_eq!(
				observer.proposal(1, test.surfaces()).map(|p| p.1),
				valid.then(|| "selected".to_owned())
			);
			assert!(observer.proposal(2, test.surfaces()).is_none());
			observer.detached();
			assert!(observer.proposal(1, test.surfaces()).is_none());
		}
	}

	#[test]
	fn only_the_original_live_tool_can_report_its_own_child_exit() {
		let journal = Journal::new(Window::default(), "");
		let stamp = "b".repeat(64);
		let role = format!("mint.r1.{stamp}.1.abcdefabcdef.1.p.exit.0");
		let unrelated = screen("other", &role);
		let correct = screen("mint-tools", &role);
		let mut observer = Observer::new(journal.clone(), Some(stamp.clone()));
		observer.observe(1, unrelated.surfaces(), (Duration::ZERO, false));
		observer.observe(1, correct.surfaces(), (Duration::ZERO, false));
		assert!(journal.list().is_empty());
		let mut observer = Observer::new(journal.clone(), Some(stamp.clone()));
		observer.observe(1, correct.surfaces(), (Duration::ZERO, false));
		observer.observe(1, correct.surfaces(), (Duration::ZERO, false));
		let rows = journal.list();
		assert_eq!(rows.len(), 1);
		assert_eq!(rows[0].summary.source, Source::PythonTool);
		assert_eq!(rows[0].summary.result, Outcome::Exited(0));
		let mut observer = Observer::new(journal.clone(), Some(stamp));
		let started = screen("mint-tools", &role.replace("exit", "running"));
		observer.observe(1, started.surfaces(), (Duration::ZERO, false));
		observer.observe(2, correct.surfaces(), (Duration::ZERO, false));
		assert_eq!(journal.list()[0].summary.result, Outcome::Fault(Fault::Unknown));
	}
	#[test]
	fn reject_wrong_revisions_and_arbitrary_text() {
		let stamp = "a".repeat(64);
		let parse = |s: &str| Notice::parse(&format!("mint.r1.{stamp}.{s}"), Some(&stamp));
		for value in [
			"0.123456789abc.1.c.exit.0",
			"1.0123456789ab.7.p.exit.0",
			"1.0123456789ab.1.p.exit.1.private",
			"1.0123456789ab.1.p.exit.+0",
			"1.0123456789ab.1.p.cancel.1",
			"1.0123456789ab.1.c.protocol.0",
			"1.0123456789ab.1.l.protocol.1",
			"1.0123456789ab.1.p.dispatched.0",
			"1.0123456789ab.1.s.exit.0",
			"1.0123456789ab.1.p.exit.4294967296",
		] {
			assert!(parse(value).is_none());
		}
		let role = format!("mint.r1.{stamp}.1.0123456789ab.1.p.exit.0");
		assert!(Notice::parse(&role, Some(&"b".repeat(64))).is_none());
	}

	#[test]
	fn ignore_replayed_frames_and_never_credit_another_action() {
		let journal = Journal::new(Window::default(), "project");
		let mut owner = Observer::new(journal.clone(), None);
		owner.receive(notice("1.123456abcdef.1.c.running.0"));
		owner.receive(notice("1.123456abcdef.1.c.denied.0"));
		owner.receive(notice("1.123456abcdee.1.c.exit.0"));
		owner.receive(notice("1.123456abcdef.2.c.exit.0"));
		assert!(journal.list().is_empty());
		owner.receive(notice("2.123456abcdff.2.p.exit.7"));
		owner.receive(notice("1.123456abcdef.1.c.exit.0"));
		owner.receive(notice("2.123456abcdff.2.p.exit.0"));
		let rows = journal.list();
		assert_eq!(rows.len(), 2);
		assert_eq!(rows[1].summary.result, Outcome::Fault(Fault::Unknown));
		assert_eq!(rows[0].summary.result, Outcome::Exited(7));
		assert_eq!(rows[0].summary.source, Source::PythonTool);
		journal.clear();
		owner.receive(notice("2.123456abcdff.2.p.exit.7"));
		assert!(journal.list().is_empty());
		owner.receive(notice("3.123456abcdff.1.p.running.0"));
		owner.retire();
		owner.receive(notice("3.123456abcdff.1.p.exit.0"));
		assert_eq!(journal.list()[0].summary.result, Outcome::Fault(Fault::Unknown));
	}
}
