//! Copy reviewed commands into the unsaved draft. No terminal or script runner.
use mint_store::snippets::{
	self, Entry, Library,
	plan::{Action, Plan},
};

use super::*;

type Result<T> = std::result::Result<T, String>;

fn destination(target: &Target) -> Result<Connection> {
	let e = target.edited().map_err(|issue| issue.message)?;
	if e.kind != Kind::Ssh
		|| !mint_store::valid_host(&e.host)
		|| e.user.is_empty()
		|| e.user.len() > 255
		|| !snippets::safe(&e.user)
		|| e
			.user
			.chars()
			.any(|c| c.is_whitespace() || matches!(c, '@' | ':'))
	{
		return Err(tr!("mint_login.target").into_owned());
	}
	Ok(e)
}

// Heuristic guard only. Explicitly warn about unencrypted storage as well.
fn sensitive(value: &str) -> bool {
	let lower = value.to_lowercase();
	let s = lower.replace(['_', '-', ' '], "");
	!snippets::safe(value)
		|| [
			"password",
			"passwd",
			"passphrase",
			"passcode",
			"secret",
			"token",
			"apikey",
			"privatekey",
			"accesskey",
			"bearer",
			"authorization",
			"credential",
			"otp",
			"验证码",
			"驗證碼",
			"密码",
			"密碼",
			"口令",
			"密鑰",
			"密钥",
			"ghp",
			"githubpat",
			"sshpass",
		]
		.iter()
		.any(|word| s.contains(word))
		|| lower.contains("://") && lower.contains('@')
		|| lower.contains(" -p ")
		|| lower
			.split(|c: char| !c.is_ascii_alphanumeric())
			.any(|word| word.len() >= 32)
}

fn review(entry: &Entry, remaining: usize) -> Result<(Plan, Vec<String>)> {
	let plan = Plan::login(entry)?;
	if plan.steps.len() > remaining {
		return Err(tr!("mint_login.limit").into_owned());
	}
	let keys = plan.keys()?;
	if keys.iter().any(|k| k.starts_with("file:")) {
		return Err(tr!("mint_login.unsupported").into_owned());
	}
	if plan.steps.iter().any(|step| {
		matches!(step, Action::Input(s, _) if s.contains([';', '|', '&', '<', '>', '`']) || s.contains("$("))
	}) {
		return Err(tr!("mint_login.unsupported").into_owned());
	}
	if keys.iter().any(|k| {
		sensitive(k) || matches!(k.to_ascii_lowercase().as_str(), "pass" | "pin" | "key" | "auth")
	}) || plan.steps.iter().any(|s| match s {
		Action::Input(text, true) => sensitive(text),
		_ => true,
	}) {
		return Err(tr!("mint_login.sensitive").into_owned());
	}
	Ok((plan, keys))
}

fn snapshot(plan: &Plan, args: &[(String, String)], prompt: &str) -> Result<Vec<LoginStep>> {
	if prompt.trim().is_empty() || prompt.len() > 256 || sensitive(prompt) {
		return Err(tr!("mint_login.prompt_error").into_owned());
	}
	if args.iter().any(|(_, v)| {
		sensitive(v)
			|| !v
				.chars()
				.all(|c| c.is_alphanumeric() || " _-./:".contains(c))
	}) {
		return Err(tr!("mint_login.argument").into_owned());
	}
	plan
		.expand(args)?
		.into_iter()
		.map(|action| {
			let Action::Input(send, true) = action else {
				return Err(tr!("mint_login.unsupported").into_owned());
			};
			if sensitive(&send) || send.contains("{{") {
				return Err(tr!("mint_login.sensitive").into_owned());
			}
			Ok(LoginStep { expect: prompt.to_owned(), send, ..LoginStep::default() })
		})
		.collect()
}

#[derive(Clone)]
struct Picker {
	prefs:   Prefs,
	dialog:  DialogHandle,
	sec:     NodeId,
	library: Rc<Library>,
	target:  Rc<Connection>,
}

fn clear(doc: &mut Document, node: NodeId) {
	for child in doc.children(node).to_vec() {
		doc.remove(child);
	}
}

fn read<T: Send + 'static>(
	doc: &mut Document,
	owner: NodeId,
	dialog: DialogHandle,
	task: impl FnOnce() -> Result<T> + Send + 'static,
	done: impl Fn(&mut Document, T) + 'static,
) {
	if doc.attr(owner, "disabled").is_some() {
		return;
	}
	let (tx, rx) = flume::bounded(1);
	let wake = doc.receive(owner, rx, move |doc, r: Result<T>| {
		if !dialog.is_open(doc) {
			return;
		}
		doc.remove_attr(owner, "disabled");
		match r {
			Ok(value) => done(doc, value),
			Err(message) => dialog.set_error(doc, Some(&message)),
		}
	});
	if let Err(e) = stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		if tx.send(task()).is_ok() {
			wake.wake();
		}
	}) {
		dialog.set_error(doc, Some(&e.to_string()));
	} else {
		doc.set_attr(owner, "disabled", true);
	}
}

pub(super) fn open(doc: &mut Document, prefs: Prefs, sec: NodeId) {
	let Some((dialog, result)) = with_model(doc, prefs, |m| {
		let Screen::Edit(d) = &m.mint.screen else {
			return None;
		};
		Some((m.mint.dialog?, destination(&d.current)))
	}) else {
		return;
	};
	let target = match result {
		Ok(entry) => Rc::new(entry),
		Err(e) => {
			dialog.set_error(doc, Some(&e));
			return;
		},
	};
	let Ok(nodes) = doc.query_all_in(sec, ".tn-mint-login-library") else {
		return;
	};
	let Some(&owner) = nodes.first() else { return };
	read(
		doc,
		owner,
		dialog,
		|| Library::open(String::new()),
		move |doc, library| {
			if let Ok(forms) = doc.query_all_in(dialog.body, ".tn-mint-form") {
				for form in forms {
					doc.add_class(form, "tn-mint-reviewing");
				}
			}
			if let Some(save) = dialog.primary {
				doc.set_attr(save, "disabled", true);
			}
			Picker { prefs, dialog, sec, library: Rc::new(library), target: target.clone() }.list(doc);
		},
	);
}

fn title(e: &Entry) -> String {
	if e.group.is_empty() {
		e.name.clone()
	} else {
		format!("{} / {}", e.group, e.name)
	}
}

impl Picker {
	fn frame(&self, doc: &mut Document, index: Option<usize>) -> NodeId {
		self.dialog.set_error(doc, None);
		clear(doc, self.sec);
		let root = part(doc, self.sec, "tn-mint-snap");
		let header = part(doc, root, "tn-mint-rule-actions");
		let me = self.clone();
		button(doc, header, "tn-mint-snap-back", &tr!("mint_login.back"), move |doc| {
			if index.is_some() {
				me.list(doc)
			} else {
				rebuild(doc, me.prefs, "tn-mint-login-library")
			}
		});
		caption(doc, header, "tn-mint-label", &tr!("mint_login.source"));
		caption(doc, root, "tn-mint-snap-target", &self.target.summary());
		if let Some(i) = index {
			let entry = &self.library.rows[i];
			caption(doc, root, "tn-mint-snap-name", &title(entry));
			caption(doc, root, "tn-mint-help", &entry.origin);
		}
		doc.scroll_to(self.dialog.body, 0., 0., ScrollBehavior::Instant);
		doc.scroll_to(self.sec, 0., 0., ScrollBehavior::Instant);
		root
	}

	fn list(&self, doc: &mut Document) {
		let root = self.frame(doc, None);
		let label = tr!("mint_login.search");
		let input = text_input(doc, root, "tn-mint-snap-search", &label, "");
		doc.set_attr(input, "placeholder", label.into_owned());
		let list = part(doc, root, "tn-mint-snap-list");
		let me = self.clone();
		let render = move |doc: &mut Document| {
			clear(doc, list);
			let query = stencil_i18n::search_key(doc.input_value(input).trim());
			let mut rows = Vec::new();
			for (i, e) in me.library.rows.iter().enumerate() {
				if e.name.is_empty() {
					continue;
				}
				let name = title(e);
				let key = stencil_i18n::search_key(&name);
				if !query.split_whitespace().all(|w| key.contains(w)) {
					continue;
				}
				let pick = me.clone();
				let node = button(doc, list, "tn-mint-snap-row", &name, move |doc| pick.edit(doc, i));
				rows.push((node, i));
			}
			if let Some(&(node, _)) = rows.first() {
				doc.add_class(node, "on");
			} else {
				caption(doc, list, "tn-mint-help", &tr!("mint_login.empty"));
			}
			doc.set_state(list, (rows, 0usize));
		};
		render(doc);
		doc.on_event(input, EventKind::Input, move |doc, _| render(doc));
		let me = self.clone();
		doc.on_event(input, EventKind::KeyDown, move |doc, e| {
			if let Some(k @ (Key::Up | Key::Down | Key::Enter)) = e.key
				&& e.mods == Default::default()
			{
				e.prevent();
				e.stop();
				let mut choose = None;
				doc.with_node_state::<(Vec<(NodeId, usize)>, usize), _>(list, |doc, (rows, active)| {
					let n = rows.len();
					if n == 0 {
						return;
					}
					if k == Key::Enter {
						choose = Some(rows[*active].1);
						return;
					}
					doc.remove_class(rows[*active].0, "on");
					*active = (*active + if k == Key::Down { 1 } else { n - 1 }) % n;
					doc.add_class(rows[*active].0, "on");
					doc.scroll_into_view_within(rows[*active].0, me.dialog.body, ScrollBlock::Nearest);
				});
				if let Some(i) = choose {
					me.edit(doc, i)
				}
			}
		});
		doc.focus(input);
	}

	fn edit(&self, doc: &mut Document, i: usize) {
		let body = self.frame(doc, Some(i));
		let (plan, keys) = match review(&self.library.rows[i], MAX_ROWS - self.target.login.len()) {
			Err(e) => {
				caption(doc, body, "tn-mint-help", &e);
				return;
			},
			Ok(p) => p,
		};
		caption(doc, body, "tn-mint-help", &tr!("mint_login.note"));
		for step in &plan.steps {
			if let Action::Input(text, _) = step {
				caption(doc, body, "tn-mint-snap-code", text);
			}
		}
		let mut fields = Vec::new();
		for key in keys {
			caption(doc, body, "tn-mint-label", &key);
			let field = text_input(doc, body, "tn-mint-snap-param", &key, "");
			fields.push((key, field));
		}
		let wait = tr!("mint_login.prompt");
		caption(doc, body, "tn-mint-label", &wait);
		let prompt = text_input(doc, body, "tn-mint-snap-prompt", &wait, "");
		doc.focus(fields.first().map_or(prompt, |(_, n)| *n));
		let me = self.clone();
		let preview = part(doc, body, "tn-mint-rule-actions");
		let output = part(doc, body, "tn-mint-snap-output");
		for field in fields.iter().map(|(_, n)| *n).chain([prompt]) {
			doc.on_event(field, EventKind::Input, move |doc, _| clear(doc, output));
		}
		let fields = Rc::new(fields);
		button(doc, preview, "tn-mint-snap-preview", &tr!("mint_login.preview"), move |doc| {
			clear(doc, output);
			me.dialog.set_error(doc, None);
			let fields = fields.clone();
			let values = move |doc: &Document| {
				fields
					.iter()
					.map(|(k, n)| (k.clone(), doc.input_value(*n).to_owned()))
					.collect::<Vec<_>>()
			};
			let args = values(doc);
			let expected = doc.input_value(prompt).to_owned();
			let steps = match snapshot(&plan, &args, &expected) {
				Ok(steps) => steps,
				Err(e) => {
					me.dialog.set_error(doc, Some(&e));
					return;
				},
			};
			caption(doc, output, "tn-mint-snap-target", &me.target.summary());
			caption(doc, output, "tn-mint-help", &tr!("mint_login.confirm"));
			for (n, step) in steps.iter().enumerate() {
				caption(
					doc,
					output,
					"tn-mint-snap-code",
					&format!("{}. {} → {}", me.target.login.len() + n + 1, step.expect, step.send),
				);
			}
			let pick = me.clone();
			let row = part(doc, output, "tn-mint-rule-actions");
			let append =
				button(doc, row, "tn-mint-snap-append", &tr!("mint_login.append"), move |doc| {
					if args != values(doc) || expected != doc.input_value(prompt) {
						return;
					}
					let lib = (*pick.library).clone();
					let pick = pick.clone();
					let steps = steps.clone();
					read(
						doc,
						row,
						pick.dialog,
						move || lib.current(),
						move |doc, ()| {
							let updated = with_model(doc, pick.prefs, |m| {
								let Screen::Edit(d) = &mut m.mint.screen else {
									return false;
								};
								if m.mint.dialog != Some(pick.dialog)
									|| destination(&d.current).as_ref() != Ok(&*pick.target)
								{
									return false;
								}
								d.current.value.login.extend(steps.clone());
								true
							});
							if updated {
								rebuild(
									doc,
									pick.prefs,
									&format!("tn-mint-login-send-{}", pick.target.login.len()),
								);
							} else {
								pick.dialog.set_error(doc, Some(&tr!("snips.changed")));
							}
						},
					);
				});
			doc.add_class(append, "accent");
			doc.focus(append);
			doc.scroll_into_view_within(append, me.dialog.body, ScrollBlock::Nearest);
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	fn sample(text: &str) -> Entry {
		Entry {
			name: "build".into(),
			text: text.into(),
			reference: text.starts_with('{'),
			..Entry::default()
		}
	}
	#[test]
	fn login_copies_only_literal_enter_commands_after_parameter_review() {
		let row = sample(
			r#"{"name":"build","snippets":{"where":"pwd"},"steps":[{"op":"send","text":"cd {{dir}}","enter":true},{"op":"snippet","name":"where","enter":true}]}"#,
		);
		assert!(review(&row, 1).is_err());
		let (plan, keys) = review(&row, 2).unwrap();
		assert_eq!(keys, ["dir"]);
		let args = [("dir".into(), "build".into())];
		let steps = snapshot(&plan, &args, "$ ").unwrap();
		assert_eq!(steps[0].send, "cd build");
		assert_eq!(steps[1].send, "pwd");
		assert!(
			steps
				.iter()
				.all(|step| step.expect == "$ " && !step.regex && !step.optional)
		);
		for bad in ["", "Password:", "\r", "OTP:"] {
			assert!(snapshot(&plan, &args, bad).is_err());
		}
		for bad in ["x; whoami", "secret", "$(whoami)", "{{token}}"] {
			assert!(snapshot(&plan, &[("dir".into(), bad.into())], "$").is_err());
		}
	}
	#[test]
	fn login_rejects_unsafe_or_ambiguous_sources_without_resolving_them() {
		for bad in [
			"cat {{file:name}}",
			"echo {{pin}}",
			"pwd; whoami",
			"echo $(date)",
			"echo {{password}}",
			"set API_KEY=example",
			r#"{"name":"build","luau":"does-not-exist.luau"}"#,
			r#"{"name":"build","steps":[{"op":"capture"}]}"#,
			r#"{"name":"build","steps":[{"op":"send","text":"foo"}]}"#,
			r#"{"name":"build","session":"A","steps":[{"op":"send","text":"foo","enter":true}]}"#,
		] {
			assert!(review(&sample(bad), 8).is_err());
		}
		let mut target = Target::blank(Kind::Ssh);
		assert!(destination(&target).is_err());
		target.value.user = "dev".into();
		target.value.host = "lab.invalid".into();
		assert_eq!(destination(&target).unwrap().port, 22);
	}
}
