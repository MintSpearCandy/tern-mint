//! A reference selects an exact saved definition within one library.
//! It is a revision identifier, never an authorization or a target selector.
use super::{
	plan::{Action, Plan},
	*,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
	v:      u8,
	action: String,
	args:   Vec<(String, String)>,
}

pub(crate) enum Preview {
	Text(String),
	Steps { plan: Plan, expanded: Vec<Action> },
}

pub(crate) struct Proposal {
	pub index:   usize,
	pub args:    Vec<(String, String)>,
	pub preview: Preview,
	pub tag:     u32,
}

fn invalid() -> String {
	tr!("action_ref.invalid").into_owned()
}

fn id(root: &str, entry: &Entry) -> [u8; 32] {
	let mut h = Sha256::new();
	let domain = if entry.reference {
		"mint.snippet.steps/v2"
	} else {
		"mint.snippet/v1"
	};
	for part in [domain, root, &entry.group, &entry.name, &entry.text, &entry.origin] {
		h.update((part.len() as u64).to_be_bytes());
		h.update(part.as_bytes());
	}
	h.finalize().into()
}

fn tag(hash: [u8; 32]) -> u32 {
	u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]])
}

fn parameters(entry: &Entry) -> Result<(Vec<String>, Option<Plan>)> {
	if entry.name.is_empty() {
		return Err(invalid());
	}
	let (names, plan) = if entry.reference {
		let plan = Plan::suggested(entry)?;
		let names = plan.keys().map_err(|_| invalid())?;
		(names, Some(plan))
	} else {
		(entry.params()?, None)
	};
	if names.iter().any(|s| s.starts_with("file:")) {
		return Err(invalid());
	}
	Ok((names, plan))
}

impl Entry {
	pub(crate) fn can_suggest_steps(&self) -> bool {
		self.reference && parameters(self).is_ok()
	}
}

impl Library {
	pub(crate) fn action_tag(&self, entry: &Entry) -> Option<u32> {
		parameters(entry).ok()?;
		self
			.rows
			.contains(entry)
			.then(|| tag(id(&self.root, entry)))
	}

	pub(crate) fn template(&self, entry: &Entry) -> Result<String> {
		if !self.rows.contains(entry) {
			return Err(tr!("action_ref.save").into_owned());
		}
		let (names, _) = parameters(entry)?;
		let args = names.into_iter().map(|k| (k, String::new())).collect();
		let action = stencil_encoding::hex::encode(&id(&self.root, entry));
		let v = if entry.reference { 2 } else { 1 };
		serde_json::to_string(&Envelope { v, action, args }).map_err(|_| invalid())
	}

	/// Only a live, rechecked chat reply can suggest multiple steps.
	pub(crate) fn resolve(&self, raw: &str) -> Result<Proposal> {
		self.resolve_request(raw, false)
	}

	pub(crate) fn resolve_agent(&self, raw: &str) -> Result<Proposal> {
		self.resolve_request(raw, true)
	}

	fn resolve_request(&self, raw: &str, from_agent: bool) -> Result<Proposal> {
		if raw.len() > 4096 || !safe(raw) {
			return Err(invalid());
		}
		let Envelope { v, action, args } = serde_json::from_str(raw).map_err(|_| invalid())?;
		if v == 2 && !from_agent {
			return Err(tr!("step_ref.chat").into_owned());
		}
		if !matches!(v, 1 | 2) || action.len() != 64 || args.len() > 8 {
			return Err(invalid());
		}
		let (index, entry) = self
			.rows
			.iter()
			.enumerate()
			.find(|(_, e)| {
				e.reference == (v == 2)
					&& !e.name.is_empty()
					&& stencil_encoding::hex::encode(&id(&self.root, e)) == action
			})
			.ok_or_else(|| tr!("action_ref.stale").into_owned())?;
		// Reject file placeholders before expanding even the first input.
		let (keys, plan) = parameters(entry)?;
		if !keys.iter().eq(args.iter().map(|(k, _)| k)) {
			return Err(invalid());
		}
		let preview = match plan {
			None => Preview::Text(entry.expand(&args)?),
			Some(plan) => {
				let expanded = plan.expand(&args).map_err(|_| invalid())?;
				Preview::Steps { plan, expanded }
			},
		};
		Ok(Proposal { index, args, preview, tag: tag(id(&self.root, entry)) })
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn library() -> Library {
		Library {
			root: String::new(),
			rows: vec![Entry {
				name: "Probe".into(),
				group: "Lab".into(),
				text: "echo {{port}} {{mode}} {{port}}".into(),
				..Default::default()
			}],
		}
	}

	fn saved_steps() -> Library {
		let mut lib = library();
		lib.rows[0].reference = true;
		lib.rows[0].text = r#"{"name":"Probe","steps":[{"op":"send","text":"echo {{port}}","enter":true},{"op":"wait","ms":50},{"op":"snippet","name":"read"}],"snippets":{"read":"read {{port}}"}}"#.into();
		lib
	}

	#[test]
	fn saved_steps_are_scoped_to_the_live_reply_and_cannot_choose_where_to_send() {
		let lib = saved_steps();
		let row = &lib.rows[0];
		let template = lib.template(row).unwrap();
		assert!(row.can_suggest_steps());
		assert!(template.contains(r#""v":2"#));
		assert!(!template.contains("echo"));
		assert!(!template.contains("Probe"));
		assert!(lib.resolve_agent(&template).is_err());
		let raw = template.replace(r#""port","""#, r#""port","COM4""#);
		assert!(lib.resolve(&raw).is_err());
		for bad in [
			raw.replace(r#""v":2"#, r#""v":1"#),
			raw.replace(r#""v":2"#, r#""v":3"#),
			raw.replace("COM4", r#"hello\nworld"#),
			raw.replace("COM4", "    "),
			raw.replacen('{', r#"{"targets":[1],"#, 1),
			raw.replacen('{', r#"{"enter":false,"#, 1),
			raw.replace(r#""port","COM4""#, r#""file:port","COM4""#),
		] {
			assert!(lib.resolve_agent(&bad).is_err());
		}
		let parsed = lib.resolve_agent(&raw).unwrap();
		assert_eq!(Some(parsed.tag), lib.action_tag(row));
		let Preview::Steps { plan, expanded } = parsed.preview else {
			panic!("expected steps")
		};
		assert_eq!(expanded, [
			Action::Input("echo COM4".into(), true),
			Action::Wait(50),
			Action::Input("read COM4".into(), false)
		]);
		assert_eq!(plan.expand(&parsed.args).unwrap(), expanded);
		assert!(plan.session.is_none() && plan.script().is_none());
		let mut edited = saved_steps();
		edited.rows[0].text = edited.rows[0].text.replace("50", "60");
		assert!(edited.resolve_agent(&raw).is_err());
		let mut other = saved_steps();
		other.root = "other".into();
		assert!(other.resolve_agent(&raw).is_err());
	}

	#[test]
	fn agent_steps_reject_linked_code_files_capture_targets_and_invalid_waits() {
		let mut lib = saved_steps();
		for definition in [
			r#"{"name":"Probe","session":"Other","steps":[{"op":"send","text":"ok"}]}"#,
			r#"{"name":"Probe","luau":"probe.luau"}"#,
			r#"{"name":"Probe","steps":[{"op":"send","text":"{{file:input}}"}]}"#,
			r#"{"name":"Probe","steps":[{"op":"send","text":"ok"},{"op":"capture"}]}"#,
			r#"{"name":"Probe","steps":[{"op":"wait","ms":500}]}"#,
			r#"{"name":"Probe","steps":[{"op":"send","text":"ok"},{"op":"wait","ms":30001}]}"#,
			"SHA256 0000000000000000000000000000000000000000000000000000000000000000",
		] {
			lib.rows[0].text = definition.into();
			let row = &lib.rows[0];
			assert!(!row.can_suggest_steps());
			assert!(lib.template(row).is_err());
			let action = stencil_encoding::hex::encode(&id(&lib.root, row));
			let raw = serde_json::to_string(&Envelope { v: 2, action, args: vec![] }).unwrap();
			assert!(lib.resolve_agent(&raw).is_err());
		}
	}

	#[test]
	fn saved_action_uses_exact_scope_content_and_parameter_order() {
		let lib = library();
		let raw = lib.template(&lib.rows[0]).unwrap();
		assert!(!raw.contains("echo"));
		assert!(!raw.contains("Lab"));
		assert!(lib.resolve(&raw).is_err());
		let raw = raw
			.replace(r#""port","""#, r#""port","COM9""#)
			.replace(r#""mode","""#, r#""mode","{{port}}""#);
		let p = lib.resolve(&raw).unwrap();
		assert_eq!(p.index, 0);
		assert!(matches!(p.preview, Preview::Text(ref s) if s == "echo COM9 {{port}} COM9"));
		assert_eq!(lib.action_tag(&lib.rows[0]), Some(p.tag));
		let mut other = library();
		other.root = "project".into();
		assert!(other.resolve(&raw).is_err());
		for field in ["name", "group", "origin", "text"] {
			let mut other = library();
			let e = &mut other.rows[0];
			match field {
				"name" => &mut e.name,
				"group" => &mut e.group,
				"origin" => &mut e.origin,
				_ => &mut e.text,
			}
			.push('x');
			assert!(other.resolve(&raw).is_err());
		}
		for bad in [
			raw.replace("\"mode\"", "\"port\""),
			raw.replace("COM9", r"COM9\r"),
			raw.replace("COM9", r"COM9\u202e"),
			raw.replace("COM9", &"x".repeat(2050)),
			raw.replacen('{', r#"{"target":9,"#, 1),
			raw.replacen('{', r#"{"send":true,"#, 1),
			raw.replacen('{', r#"{"v":1,"#, 1),
			raw.replace("\"v\":1", "\"v\":2"),
			raw.replace(r#",["mode","{{port}}"]"#, ""),
		] {
			assert!(lib.resolve(&bad).is_err());
		}
	}

	#[test]
	fn no_drafts_scripts_unsaved_edits_or_file_io() {
		let mut lib = library();
		lib.rows[0].text = "echo ready".into();
		let raw = lib.template(&lib.rows[0]).unwrap();
		assert!(
			matches!(lib.resolve(&raw).unwrap().preview, Preview::Text(ref s) if s == "echo ready")
		);
		lib.rows[0].reference = true;
		assert!(lib.resolve(&raw).is_err());
		assert!(lib.template(&lib.rows[0]).is_err());
		lib.rows[0].reference = false;
		let mut draft = lib.rows[0].clone();
		draft.name.clear();
		assert!(lib.template(&draft).is_err());
		lib.rows.push(draft);
		assert!(lib.template(&lib.rows[1]).is_err());
		let e = &mut lib.rows[0];
		e.text = "read {{file:path}}".into();
		let action = stencil_encoding::hex::encode(&id("", e));
		assert!(lib.template(&lib.rows[0]).is_err());
		let raw = serde_json::to_string(&Envelope {
			v: 1,
			action,
			args: vec![("file:path".into(), "unused".into())],
		})
		.unwrap();
		assert!(lib.resolve(&raw).is_err());
	}
}
