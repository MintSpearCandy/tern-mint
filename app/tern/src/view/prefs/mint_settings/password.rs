//! An SSH editor may keep one protected native field alive across tabs.
//! The draft contains only the status of a previous credential, never its
//! contents or a copy of a partially typed password.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
	Unstored,
	Checking,
	Saved,
	Unavailable,
}

fn find(doc: &Document, h: DialogHandle, selector: &str) -> Option<NodeId> {
	doc.contains(h.body)
		.then(|| doc.query_all_in(h.body, selector).ok()?.first().copied())?
}

fn field(doc: &Document, h: DialogHandle) -> Option<NodeId> {
	find(doc, h, ".tn-mint-secret")
}

pub(super) fn invalid(doc: &mut Document, h: DialogHandle, message: &str) {
	if let Some(input) = field(doc, h) {
		doc.set_attr(input, "data-invalid-secret", true);
	}
	h.set_error(doc, Some(message));
}

fn edited(doc: &mut Document, h: DialogHandle, input: NodeId) {
	if doc.attr(input, "data-invalid-secret").is_some() {
		doc.remove_attr(input, "data-invalid-secret");
		h.set_error(doc, None);
	}
}

pub(super) fn clear(doc: &mut Document, h: DialogHandle) {
	if let Some(input) = field(doc, h) {
		edited(doc, h, input);
		doc.set_input_value(input, "");
		doc.remove_attr(input, "data-reenter");
	}
}

pub(super) fn read(doc: &Document, h: DialogHandle) -> Result<Option<mint_store::Secret>, String> {
	let Some(input) = field(doc, h) else {
		return Ok(None);
	};
	if doc.attr(input, "data-reenter").is_some() {
		return Err(tr!("mint_settings.secret_reenter").into_owned());
	}
	let text = doc.input_value(input);
	if text.is_empty() {
		Ok(None)
	} else {
		mint_store::Secret::new(text).map(Some)
	}
}

pub(super) fn check(doc: &mut Document, prefs: Prefs, h: DialogHandle) {
	let Some(entry) = with_model(doc, prefs, |m| {
		let Screen::Edit(draft) = &mut m.mint.screen else {
			return None;
		};
		let entry = draft.previous.as_ref().filter(|v| v.has_vault_scope())?;
		draft.vault = Status::Checking;
		Some(entry.clone())
	}) else {
		return;
	};
	// Only one status request per dialog. Rebuilding the basic tab while a
	// helper is reading the previous account must not schedule a second job.
	// The status request holds the profile lock. Keep the rest of the form
	// editable, but never race an immediate save against our own request.
	h.set_primary_enabled(doc, false);
	let probe = part(doc, h.card, "tn-mint-secret-hidden");
	refresh(doc, prefs, h);
	background(
		doc,
		probe,
		move || mint_store::credential_saved(&entry),
		move |doc, result| {
			if !h.is_open(doc) || with_model(doc, prefs, |m| m.mint.dialog) != Some(h) {
				return;
			}
			with_model(doc, prefs, |m| {
				if let Screen::Edit(draft) = &mut m.mint.screen {
					draft.vault = match result {
						Ok(true) => Status::Saved,
						Ok(false) => Status::Unstored,
						Err(_) => Status::Unavailable,
					};
				}
			});
			h.set_primary_enabled(doc, true);
			refresh(doc, prefs, h);
		},
	);
}

pub(super) fn identity_changed(doc: &mut Document, prefs: Prefs) {
	let Some(h) = with_model(doc, prefs, |m| m.mint.dialog) else {
		return;
	};
	if let Some(input) = field(doc, h)
		&& !doc.input_value(input).is_empty()
	{
		// Do not quietly send a new value to a different login or key.
		doc.set_input_value(input, "");
		doc.set_attr(input, "data-reenter", true);
	}
	refresh(doc, prefs, h);
}

/// Move the native input itself. A protocol or authentication change
/// discards it together with the rest of the retired dialog body.
pub(super) fn take(doc: &mut Document, h: DialogHandle, target: &Target) -> Option<NodeId> {
	let input = field(doc, h)?;
	if !target.value.can_remember()
		|| doc.has_class(input, "tn-mint-account-password") != target.value.password
	{
		clear(doc, h);
		return None;
	}
	doc.detach(input);
	Some(input)
}

pub(super) fn restore(
	doc: &mut Document,
	prefs: Prefs,
	h: DialogHandle,
	retained: Option<NodeId>,
	target: &Target,
) {
	let Some(slot) = find(doc, h, ".tn-mint-secret-slot") else {
		if let Some(input) = retained {
			doc.set_attr(input, "hidden", true);
			doc.add_class(input, "tn-mint-secret-hidden");
			doc.append(h.body, input);
		}
		return;
	};
	if let Some(input) = retained {
		doc.remove_attr(input, "hidden");
		doc.remove_class(input, "tn-mint-secret-hidden");
		doc.append(slot, input);
	} else {
		let password = target.value.password;
		let label = if password {
			tr!("mint_settings.login_password")
		} else {
			tr!("mint_settings.passphrase")
		};
		let input = text_input(doc, slot, "tn-mint-secret", &label, "");
		doc.set_attr(input, "type", "password");
		doc.set_secret(input, true);
		doc.toggle_class(input, "tn-mint-account-password", password);
		doc.on_event(input, EventKind::Input, move |doc, _| {
			edited(doc, h, input);
			let filled = !doc.input_value(input).is_empty();
			if filled {
				doc.remove_attr(input, "data-reenter");
			}
			// No layout changes, IPC or status reads per password character.
			if doc.has_class(input, "tn-mint-filled") != filled {
				doc.toggle_class(input, "tn-mint-filled", filled);
				refresh(doc, prefs, h);
			}
		});
	}
	refresh(doc, prefs, h);
}

fn remember(doc: &mut Document, prefs: Prefs, enabled: bool) {
	let Some(h) = with_model(doc, prefs, |m| {
		if let Screen::Edit(draft) = &mut m.mint.screen {
			draft.current.value.remember = enabled;
		}
		m.mint.dialog
	}) else {
		return;
	};
	if !enabled {
		clear(doc, h);
	}
	refresh(doc, prefs, h);
}

fn option(
	doc: &mut Document,
	parent: NodeId,
	label: &str,
	setting: &str,
	enabled: bool,
) -> (NodeId, NodeId) {
	let item = part(doc, parent, "tn-mint-item");
	let heading = part(doc, item, "tn-mint-toggle");
	caption(doc, heading, "tn-mint-label", label);
	let options = part(doc, heading, "tn-mint-secret-options");
	caption(doc, options, "tn-mint-label", setting);
	let toggle = kit::switch_frame(doc, options, enabled, setting);
	(item, toggle)
}

pub(super) fn identity(
	doc: &mut Document,
	prefs: Prefs,
	parent: NodeId,
	label: &str,
	prompt: bool,
) -> NodeId {
	let (item, toggle) = option(doc, parent, label, &tr!("mint_settings.prompt"), prompt);
	doc.add_class(toggle, "tn-mint-prompt");
	doc.set_attr(toggle, "title", tr!("mint_settings.prompt_hint").into_owned());
	doc.on_event(toggle, EventKind::Click, move |doc, _| {
		with_model(doc, prefs, |m| {
			if let Screen::Edit(draft) = &mut m.mint.screen {
				draft.current.value.prompt = !prompt;
			}
		});
		rebuild(doc, prefs, "tn-mint-prompt");
	});
	part(doc, item, "tn-mint-field")
}

pub(super) fn row(doc: &mut Document, prefs: Prefs, parent: NodeId, password: bool) {
	let label = if password {
		tr!("mint_settings.login_password")
	} else {
		tr!("mint_settings.passphrase")
	};
	let (item, toggle) = option(doc, parent, &label, &tr!("mint_settings.remember"), false);
	doc.add_class(toggle, "tn-mint-remember");
	doc.on_event(toggle, EventKind::Click, move |doc, _| {
		remember(doc, prefs, !doc.has_class(toggle, "on"));
	});
	let slot = part(doc, item, "tn-mint-field");
	doc.add_class(slot, "tn-mint-secret-slot");
	let hint = part(doc, item, "tn-mint-help");
	doc.add_class(hint, "tn-mint-secret-hint");
	doc.set_attr(hint, "role", "status");
}

fn refresh(doc: &mut Document, prefs: Prefs, h: DialogHandle) {
	let (Some(input), Some(toggle), Some(help)) =
		(field(doc, h), find(doc, h, ".tn-mint-remember"), find(doc, h, ".tn-mint-secret-hint"))
	else {
		return;
	};
	let Some((status, keep, pending, same)) = with_model(doc, prefs, |m| {
		let Screen::Edit(draft) = &m.mint.screen else {
			return None;
		};
		let target = &draft.current;
		let same = draft
			.previous
			.as_ref()
			.is_some_and(|old| old.matches_credential_target(&target.value, port(&target.port)));
		Some((draft.vault, target.value.remember, target.value.fingerprint.is_empty(), same))
	}) else {
		return;
	};
	let entered = !doc.input_value(input).is_empty();
	let reenter = doc.attr(input, "data-reenter").is_some();
	let enabled = keep || entered || reenter;
	let saved = status == Status::Saved;
	let retaining = saved && same && enabled;
	doc.toggle_class(input, "tn-mint-filled", entered);
	doc.toggle_class(toggle, "on", enabled);
	doc.set_attr(toggle, "aria-checked", enabled.to_string());
	let placeholder = if retaining {
		tr!("mint_settings.keep_secret")
	} else {
		tr!("mint_settings.set_secret")
	};
	doc.set_attr(input, "placeholder", placeholder.into_owned());
	let hint = if reenter {
		tr!("mint_settings.secret_reenter")
	} else if entered {
		tr!("mint_settings.secret_write")
	} else if status == Status::Checking {
		tr!("mint_settings.vault_check")
	} else if saved && !same {
		tr!("mint_settings.secret_changed")
	} else if saved && !enabled {
		tr!("mint_settings.forgetting")
	} else if retaining && pending {
		tr!("mint_settings.vault_pending")
	} else if retaining {
		tr!("mint_settings.vault_saved")
	} else if status == Status::Unavailable {
		tr!("mint_settings.vault_unavailable")
	} else if enabled {
		tr!("mint_settings.remember_hint")
	} else {
		tr!("mint_settings.ask_each_time")
	};
	doc.set_text(help, &hint);
	match (retaining, find(doc, h, ".tn-mint-forget")) {
		(true, None) => {
			let slot = doc.parent(input).unwrap();
			let forget =
				button(doc, slot, "tn-mint-forget", &tr!("mint_settings.forget"), move |doc| {
					remember(doc, prefs, false);
					doc.focus(input);
				});
			doc.add_class(forget, "quiet");
			doc.set_attr(forget, "aria-label", tr!("mint_settings.clear_credential").into_owned());
		},
		(false, Some(button)) => doc.remove(button),
		_ => {},
	}
}
