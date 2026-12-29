//! A pane-local sheet keeps other splits usable. Repaint, terminal output
//! and focus changes do not recreate the field. Each challenge does.
use stencil_ui::{EventKind, Key, ui};
use tern_icons::Icon;

use super::*;
use crate::mint_channel::login::{self, Kind, Prompt};

struct CardMemo;

pub(in crate::view) fn render(
	doc: &mut Document,
	host: NodeId,
	pane: &Pane,
	c: &Launch,
	ended: bool,
) {
	let Some(login) = &c.login else { return };
	let restarting = pane.restart_id.is_some();
	let key = (c.id.clone(), login.revision, ended, restarting, stencil_i18n::revision());
	doc.memo::<CardMemo, _>(host, key, |doc, _| {
		patch(doc, host, pane.id, c, login, ended, restarting);
	});
}

fn patch(
	doc: &mut Document,
	host: NodeId,
	pane_id: u64,
	c: &Launch,
	login: &login::Login,
	ended: bool,
	restarting: bool,
) {
	if let Some(field) = field(doc, host) {
		doc.set_input_value(field, "");
	}
	let owner = Owner::new(pane_id, c);
	let question = match &login.phase {
		Phase::Prompt(p) if !ended && !restarting => Some(p),
		_ => None,
	};
	let failed = ended || matches!(login.phase, Phase::Failed(_));
	let (_, caption) = status(c, ended, restarting);
	let retry = ended && !restarting && retry::can_retry(c);
	let mut input = NodeId::default();
	let mut submit = NodeId::default();
	let mut cancel = NodeId::default();
	let mut remember = NodeId::default();
	let mut hint = NodeId::default();
	let mut card = NodeId::default();
	let retry_owner = owner.clone();
	let connect = tr!("mint_ssh.login");
	let endpoint = if login.endpoint.is_empty() {
		c.title.as_str()
	} else {
		login.endpoint.as_str()
	};
	ui!(patch doc,host=>
		<div class="tn-card-host" class:tn-conn-open={question.is_some() || failed}>
			for p in question.into_iter(), key=(p.id, c.id.clone(), stencil_i18n::revision()){
				<div class="tn-conn-sheet" role="dialog" aria-label={label(p).as_ref()} ref={&mut card}>
					<div class="tn-conn-heading"><span class="tn-conn-icon"><i:key-round/></span><div class="tn-conn-who">
						<span class="tn-conn-caption">{label(p)}</span>
						<span class="tn-conn-detail" title={p.endpoint.as_str()}>{p.endpoint.as_str()}</span>
					</div></div>
					if !p.label.is_empty() {
						<span class="tn-conn-question">{p.label.as_str()}</span>
					}
					if p.attempt>1 && !matches!(p.kind,Kind::Interactive) {
						<span class="tn-conn-rejected">{tr!("mint_ssh.again")}</span>
					}
					<input class="tn-conn-password" ref={&mut input} type="password" data-role="mint-ssh-password"
						placeholder={tr!("mint_ssh.placeholder")} aria-label={label(p).as_ref()} autocomplete="off" spellcheck="false"/>
					<span class="tn-conn-hint" ref={&mut hint} role="alert"/>
					if p.remember {
						<div class="tn-conn-remember">
							<span>{tr!("mint_ssh.remember")}</span>
							<span ref={&mut remember}/>
						</div>
					}
					<div class="tn-conn-buttons">
						<button class="btn sm ghost" ref={&mut cancel} data-role="mint-ssh-cancel">
							{if p.kind==Kind::Dynamic {tr!("mint_ssh.skip")}else{tr!("stage.ask.cancel")}}
						</button>
						<button class="btn sm accent" ref={&mut submit} data-role="mint-ssh-submit">
							{if p.kind==Kind::Dynamic {tr!("mint_ssh.enable")}else{connect.clone()}}
						</button>
					</div>
				</div>
			}
			if failed {
				<div class="tn-conn-sheet tn-conn-result" role="status" ref={&mut card}>
					<div class="tn-conn-heading"><span class="tn-conn-icon"><i:lock/></span><div class="tn-conn-who">
						<span class="tn-conn-caption">{caption.as_ref()}</span>
						<span class="tn-conn-detail" title={endpoint}>{endpoint}</span>
					</div></div>
					if retry {
						<button class="btn sm accent" data-role="mint-ssh-retry"
							on:click={move |doc,ev|{ ev.stop(); try_again(doc,retry_owner.clone()); }}>
							<i:refresh/>{tr!("mint_ssh.retry")}
						</button>
					}
				</div>
			}
		</div>
	);
	let Some(p) = question else { return };
	doc.set_secret(input, true);
	let switch = p.remember.then(|| {
		let toggle = stencil_kit::prefs::switch_frame(doc, remember, true, &tr!("mint_ssh.remember"));
		doc.set_attr(toggle, "data-role", "mint-ssh-remember");
		doc.on_event(toggle, EventKind::Click, move |doc, _| {
			let checked = !doc.has_class(toggle, "on");
			doc.toggle_class(toggle, "on", checked);
			doc.set_attr(toggle, "aria-checked", checked.to_string());
		});
		toggle
	});
	doc.on_event(input, EventKind::Input, move |doc, _| {
		doc.remove_class(hint, "show");
	});
	let form = Form { owner, id: p.id, input, hint, switch, kind: p.kind };
	for (node, answer) in [(submit, true), (cancel, false)] {
		let form = form.clone();
		doc.on_event(node, EventKind::Click, move |doc, ev| {
			ev.stop();
			form.respond(doc, answer);
		});
	}
	doc.on_event(card, EventKind::KeyDown, move |doc, ev| {
		if ev.mods != Default::default() {
			return;
		}
		let answer = match ev.key {
			Some(Key::Enter) if doc.focused() == Some(input) => true,
			Some(Key::Escape) => false,
			_ => return,
		};
		ev.stop();
		ev.prevent();
		form.respond(doc, answer);
	});
}

fn try_again(doc: &mut Document, owner: Owner) {
	defer(doc, move |app| {
		if owner.select(app) {
			retry::intercept(app, owner.pane);
		}
	});
}

fn label(prompt: &Prompt) -> std::borrow::Cow<'static, str> {
	match prompt.kind {
		Kind::Password => tr!("mint_ssh.password"),
		Kind::Passphrase => tr!("mint_ssh.passphrase"),
		Kind::Jump => tr!("mint_ssh.jump"),
		Kind::Proxy => tr!("mint_ssh.proxy"),
		Kind::Dynamic => tr!("mint_ssh.dynamic"),
		Kind::Interactive => tr!("mint_ssh.interactive"),
	}
}

fn field(doc: &Document, root: NodeId) -> Option<NodeId> {
	doc.query_all_in(root, ".tn-conn-password")
		.ok()?
		.first()
		.copied()
}

pub(in crate::view) fn focus(app: &mut Tern, id: u64) -> bool {
	let Some(channel) = app.session.pane(id).and_then(|p| p.mint_channel.as_ref()) else {
		return false;
	};
	let Some(login) = &channel.login else {
		return false;
	};
	if login.ready() {
		return false;
	}
	if matches!(login.phase, Phase::Prompt(_))
		&& !app.session.is_locked(app.session.space)
		&& let Some(root) = app.stage.pane_root(id)
		&& let Some(input) = field(&app.ui, root)
		&& app.ui.layer_allows(input)
	{
		// Stage reconciliation also runs on terminal output. Once focus
		// has reached this card, leave Tab, Shift+Tab and Space to the
		// native switch and buttons.
		if app
			.ui
			.parent(input)
			.is_none_or(|sheet| app.ui.focused_within(sheet).is_none())
		{
			app.ui.focus(input);
		}
		return true;
	}
	false
}

#[derive(Clone)]
struct Form {
	owner:  Owner,
	id:     u64,
	input:  NodeId,
	hint:   NodeId,
	switch: Option<NodeId>,
	kind:   Kind,
}

impl Form {
	fn respond(&self, doc: &mut Document, answer: bool) {
		// Defer only the node handle, not a password. Never send an answer
		// after switching panes, locking, replacing the process or typing
		// through a different dialog.
		let form = self.clone();
		defer(doc, move |app| {
			if !form.owner.matches(app)
				|| app.session.focus_id() != Some(form.owner.pane)
				|| !app.session.window_focused
				|| !app.ui.window_focused()
				|| !app.ui.contains(form.input)
				|| !app.ui.visible(form.input)
				|| !app.ui.layer_allows(form.input)
			{
				return;
			}
			let Some(login) = app
				.session
				.pane_mut(form.owner.pane)
				.and_then(|p| p.mint_channel.as_mut())
				.and_then(|c| c.login.as_mut())
			else {
				return;
			};
			if !matches!(&login.phase, Phase::Prompt(p) if p.id == form.id) {
				return;
			}
			let remember = form.switch.is_some_and(|n| app.ui.has_class(n, "on"));
			let response = if answer {
				let value = app.ui.input_value(form.input);
				if !login::valid_for(form.kind, value) {
					let msg = if form.kind == Kind::Dynamic {
						tr!("mint_ssh.invalid_dynamic")
					} else {
						tr!("mint_ssh.invalid")
					};
					app.ui.set_text(form.hint, msg.as_ref());
					app.ui.add_class(form.hint, "show");
					app.ui.focus(form.input);
					return;
				}
				Some((value, remember))
			} else if form.kind == Kind::Dynamic {
				Some(("", false))
			} else {
				None
			};
			if login.answer(form.id, response) {
				app.ui.set_input_value(form.input, "");
				app.render();
			}
		});
	}
}
