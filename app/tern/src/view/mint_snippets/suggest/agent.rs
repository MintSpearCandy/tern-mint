//! Read one explicitly chosen chat reply. An agent supplies data only.
//! No clipboard, prompt submission, transcript export or persistent observer.
use stencil_term::{
	SurfaceId,
	status::State,
	surface::{
		Document as Transcript, EpochId, Kind, Node,
		part::{self, Chat},
	},
};

use super::*;

/// Keep a revision stamp in the approval, never the transcript or a live
/// handle. Composer changes outside the transcript don't change the answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) struct Agent {
	pub(in crate::view::mint_snippets) revision: Revision,
	position: Position,
}

// Remember replies by revision across layout changes. An individual
// approval must also match the position shown when it was presented.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view::mint_snippets) struct Revision {
	pane:       u64,
	instance:   u64,
	surface:    SurfaceId,
	transcript: EpochId,
}

impl Agent {
	pub(in crate::view) fn label(self) -> String {
		format!("Agent {}", self.position.short())
	}

	pub(in crate::view) fn available(app: &Tern) -> Vec<Self> {
		app.session
			.panes
			.iter()
			.filter_map(|pane| Self::read(app, pane.id, None).map(|v| v.0))
			.collect()
	}

	pub(in crate::view) fn selected_reply(self, app: &Tern) -> Option<&str> {
		reply(self.current_doc(app)?)
	}

	fn read(app: &Tern, id: u64, layout: Option<Position>) -> Option<(Self, &Transcript)> {
		let s = &app.session;
		let p = s.pane(id)?;
		if !s.window_focused
			|| s.broadcasting()
			|| s.focus_id() == Some(id)
			|| s.pane_space(id) != Some(s.space)
			|| p.plugin.is_some()
			|| p.mint_tool.is_some()
			|| p.mint_reports.is_some()
			|| p.error.is_some()
			|| p.waking
			|| p.agent.pending
			|| p.agent.prompt.is_some()
			|| p.agent.error.is_some()
			|| p.tmux.is_some()
			|| p.dir.host.is_some()
			|| !matches!(p.state(), Some(State::Idle | State::Done))
		{
			return None;
		}
		let surface = p.term.as_ref()?.screen().surfaces().live()?;
		let doc = surface.doc();
		if !surface.chat() || doc.has_blocking_overlay() {
			return None;
		}
		let agent = Self {
			position: layout.or_else(|| Position::at(s, id))?,
			revision: Revision {
				pane:       id,
				instance:   p.snippet_instance()?,
				surface:    surface.key(),
				transcript: doc.subtree_epoch(doc.get("main")?),
			},
		};
		Some((agent, doc))
	}

	fn current_doc(self, app: &Tern) -> Option<&Transcript> {
		let (now, doc) = Self::read(app, self.revision.pane, None)?;
		(now == self).then_some(doc)
	}

	// Screen-only deliveries can occur while the grid holds a pane's
	// terminal. Never treat that temporary loan as a closed chat.
	pub(in crate::view::mint_snippets) fn current_screen(
		self,
		app: &mut Tern,
		change: reactive::Change,
	) -> bool {
		if app
			.session
			.pane(self.revision.pane)
			.is_some_and(|p| p.term.is_none())
		{
			app.stage.reclaim_terms(&mut app.session);
		}
		// Output-only presentations never move a pane. Avoid allocating a
		// tab list for every output frame from an unrelated terminal. Full
		// renders and every write gate still recompute the actual position.
		let layout = (change == reactive::Change::Screens).then_some(self.position);
		Self::read(app, self.revision.pane, layout).is_some_and(|(now, _)| now == self)
	}

	pub(in crate::view) fn current(self, app: &Tern) -> bool {
		self.current_doc(app).is_some()
	}
}

fn visible(node: &Node) -> bool {
	!part::live(node)
		&& ["stream", "hidden"].iter().all(|&k| {
			node
				.props()
				.get(k)
				.is_none_or(|v| v.as_bool() == Some(false))
		})
}

/// Tern ACP puts replies directly under main. Do not search backward for
/// a usable snippet, concatenate blocks, or descend into tools or thoughts.
fn reply(doc: &Transcript) -> Option<&str> {
	let main = doc.get("main")?;
	let last = doc.get(main.children().last()?)?;
	if !visible(main)
		|| !visible(last)
		|| part::chat(last) != Some(Chat::Reply)
		|| !matches!(last.kind(), Kind::Col | Kind::Message)
		|| last.children().len() > 32
	{
		return None;
	}
	let mut result = None;
	for node in doc.children(last) {
		if !visible(node) {
			return None;
		}
		if part::chat(node) == Some(Chat::Thought)
			|| matches!(node.role(), Some("omp.turn.usage" | "omp.turn.status"))
		{
			continue;
		}
		if result.is_some()
			|| part::chat(node).is_some()
			|| !matches!(node.kind(), Kind::Md | Kind::Text | Kind::Code)
			|| !node.children().is_empty()
			|| node.props().contains_key("spans")
			|| node.role() == Some("omp.assistant.abort")
		{
			return None;
		}
		let raw = node.text();
		if raw.len() > 4128 {
			return None;
		}
		let trimmed = raw.trim_matches([' ', '\t', '\n', '\r']);
		let line = if let Some(fence) = trimmed.strip_prefix("```json\n") {
			fence.strip_suffix("\n```")?
		} else {
			trimmed
		};
		if line.len() > 4096
			|| !line.starts_with('{')
			|| !line.ends_with('}')
			|| line.contains(['\n', '\r'])
		{
			return None;
		}
		result = Some(line);
	}
	result
}

pub(super) fn choices(doc: &mut Document, p: &Panel, anchor: NodeId) {
	let Some(origin) = p.binding.origin.clone().filter(|o| !o.from_tool()) else {
		return;
	};
	let dialog = p.dialog;
	defer(doc, move |app| {
		if !app.ui.contains(anchor) || !dialog.is_open(&app.ui) {
			return;
		}
		app.stage.reclaim_terms(&mut app.session);
		if !origin.current(app) {
			return;
		}
		let agents = Agent::available(app);
		let doc = &mut app.ui;
		let body = dialog.body;
		if agents.is_empty() {
			text(doc, body, "ms-meta", &tr!("agent_review.empty"));
			return;
		}
		text(doc, body, "ms-title", &tr!("agent_review.title"));
		text(doc, body, "ms-meta", &tr!("agent_review.hint"));
		let list = part(doc, body, "ms-results");
		for agent in agents {
			let origin = origin.clone();
			let label = agent.label();
			let id = button(doc, list, body, "ms-agent", &label, move |doc, _| {
				let origin = origin.clone();
				defer(doc, move |app| {
					if !app.ui.contains(anchor) || !dialog.is_open(&app.ui) {
						return;
					}
					app.stage.reclaim_terms(&mut app.session);
					let Some(transcript) = agent.current_doc(app).filter(|_| origin.current(app)) else {
						dialog.set_error(&mut app.ui, Some(&tr!("agent_review.changed")));
						return;
					};
					let Some(raw) = reply(transcript).map(str::to_owned) else {
						dialog.set_error(&mut app.ui, Some(&tr!("agent_review.invalid")));
						return;
					};
					app.ui.with_node_state::<Panel, _>(body, |doc, p| {
						if let Err(e) = review(doc, p, &raw, Source::Agent(agent)) {
							dialog.set_error(doc, Some(&e));
						}
					});
				});
				Ok(())
			});
			agent.position.mark(doc, id);
			doc.set_attr(id, "title", agent.position.label());
		}
	});
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};
	use stencil_term::{Config, Screen};

	use super::*;

	fn frame(last: Value) -> Screen {
		let mut screen = Screen::with_config(90, 30, Config { surfaces: true, ..Default::default() });
		let earlier = json!({"id":"previous","k":"col","p":{"chatPart":"reply"},"c":[{"id":"old","k":"text","p":{"text":"{}"}}]});
		for (verb, body) in [
			("q", json!({"q":"hello","v":[1],"app":"agent"})),
			("o", json!({"id":"chat","mode":"inline","chat":true,"listen":true})),
			(
				"f",
				json!({"sf":"chat","s":1,"ops":[
					["add","main","chat",null,{"id":"main","k":"col","c":[earlier,last]}],
					["add","dock","chat",null,{"id":"dock","k":"col"}]
				]}),
			),
		] {
			screen.feed(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
		}
		screen
	}

	fn answer(last: Value) -> Option<String> {
		let screen = frame(last);
		let surface = screen.surfaces().live().expect("live chat");
		assert!(surface.chat());
		reply(surface.doc()).map(str::to_owned)
	}

	#[test]
	fn suggestion_expiry_tracks_restored_text_but_ignores_dock_changes() {
		let mut screen = frame(
			json!({"id":"r","k":"col","p":{"chatPart":"reply"},"c":[{"id":"out","k":"md","p":{"text":"{}"}}]}),
		);
		let stamp = |screen: &Screen| {
			let doc = screen.surfaces().live().unwrap().doc();
			doc.subtree_epoch(doc.get("main").unwrap())
		};
		let before = stamp(&screen);
		for (seq, op) in [
			(2, json!(["add","draft","dock",null,{"id":"draft","k":"text","p":{"text":"draft"}}])),
			(3, json!(["set","out",{"text":"changed"}])),
			(4, json!(["set","out",{"text":"{}"}])),
		] {
			let body = json!({"sf":"chat","s":seq,"ops":[op]});
			screen.feed(format!("\x1b_tsp;f;{body}\x1b\\").as_bytes());
			assert_eq!(stamp(&screen) == before, seq == 2);
		}
		let doc = screen.surfaces().live().unwrap().doc();
		assert!(doc.get("draft").is_some());
		assert_eq!(reply(doc), Some("{}"));
	}

	#[test]
	fn agent_review_uses_one_visible_answer_and_skips_only_chat_chrome() {
		let row = json!({"id":"r","k":"col","p":{"role":"omp.assistant"},"c":[
			{"id":"why","k":"text","p":{"chatPart":"thought","text":"ignored"}},
			{"id":"out","k":"md","p":{"text":"```json\n{\"v\":1}\n```"}},
			{"id":"footer","k":"row","p":{"role":"omp.turn.usage"}}
		]});
		assert_eq!(answer(row).as_deref(), Some(r#"{"v":1}"#));
	}

	#[test]
	fn agent_review_never_scans_back_from_pending_hidden_or_mixed_content() {
		let sample = json!({"id":"r","k":"col","p":{"chatPart":"reply"},"c":[{"id":"out","k":"md","p":{"text":"{}"}}]});
		assert_eq!(answer(sample.clone()).as_deref(), Some("{}"));
		for (key, value) in [
			("hidden", json!(true)),
			("stream", json!(true)),
			("live", json!(true)),
			("chatPart", json!("prompt")),
		] {
			for ptr in ["/p", "/c/0/p"] {
				let mut row = sample.clone();
				row.pointer_mut(ptr).unwrap()[key] = value.clone();
				assert!(answer(row).is_none(), "{key} {ptr}");
			}
		}
		for v in ["{}\n{}", "try {}", " ```json\n{}\n``` or {}"] {
			let mut row = sample.clone();
			row["c"][0]["p"]["text"] = json!(v);
			assert!(answer(row).is_none());
		}
		let mut mixed = sample;
		mixed["c"]
			.as_array_mut()
			.unwrap()
			.push(json!({"id":"second","k":"text","p":{"text":"{}"}}));
		assert!(answer(mixed).is_none());
	}
}
