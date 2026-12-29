//! A reference selects an exact, saved text snippet within one library.
//! It is a revision identifier, never an authorization or a target selector.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
	v:      u8,
	action: String,
	args:   Vec<(String, String)>,
}

pub(crate) struct Proposal {
	pub index: usize,
	pub args:  Vec<(String, String)>,
	pub text:  String,
	pub tag:   u32,
}

fn invalid() -> String {
	tr!("action_ref.invalid").into_owned()
}

fn id(root: &str, entry: &Entry) -> [u8; 32] {
	let mut h = Sha256::new();
	for part in ["mint.snippet/v1", root, &entry.group, &entry.name, &entry.text, &entry.origin] {
		h.update((part.len() as u64).to_be_bytes());
		h.update(part.as_bytes());
	}
	h.finalize().into()
}

fn tag(hash: [u8; 32]) -> u32 {
	u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]])
}

fn parameters(entry: &Entry) -> Result<Vec<String>> {
	if entry.name.is_empty() || entry.reference {
		return Err(invalid());
	}
	let names = entry.params()?;
	if names.iter().any(|s| s.starts_with("file:")) {
		return Err(invalid());
	}
	Ok(names)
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
		let args = parameters(entry)?
			.into_iter()
			.map(|k| (k, String::new()))
			.collect();
		let action = stencil_encoding::hex::encode(&id(&self.root, entry));
		serde_json::to_string(&Envelope { v: 1, action, args }).map_err(|_| invalid())
	}

	/// Match parameter names exactly once, in template order. Expand only after
	/// checking that the template cannot involve files, plans or linked code.
	pub(crate) fn resolve(&self, raw: &str) -> Result<Proposal> {
		if raw.len() > 4096 || !safe(raw) {
			return Err(invalid());
		}
		let Envelope { v, action, args } = serde_json::from_str(raw).map_err(|_| invalid())?;
		if v != 1 || action.len() != 64 || args.len() > 8 {
			return Err(invalid());
		}
		let (index, entry) = self
			.rows
			.iter()
			.enumerate()
			.find(|(_, e)| {
				!e.reference
					&& !e.name.is_empty()
					&& stencil_encoding::hex::encode(&id(&self.root, e)) == action
			})
			.ok_or_else(|| tr!("action_ref.stale").into_owned())?;
		let keys = parameters(entry)?;
		if !keys.iter().eq(args.iter().map(|(k, _)| k)) {
			return Err(invalid());
		}
		let text = entry.expand(&args)?;
		Ok(Proposal { index, args, text, tag: tag(id(&self.root, entry)) })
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
		assert_eq!(p.text, "echo COM9 {{port}} COM9");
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
		assert_eq!(lib.resolve(&raw).unwrap().text, "echo ready");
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
