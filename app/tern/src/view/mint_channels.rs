//! A helper belongs to its launch, never to a mutable connection name.
use super::Tern;
use crate::mint_channel::login::Phase;

/// Scripted input and broadcast require the authenticated *current* process.
/// A shell prompt, SSH greeting or tab title is not proof of that state.
pub(in crate::view) fn input_ready(app: &Tern, id: u64) -> bool {
	let s = &app.session;
	let Some(p) = s.pane(id) else { return false };
	if s.pane_space(id) != Some(s.space)
		|| s.is_locked(s.space)
		|| !p.body.is_program()
		|| p.term.is_none()
		|| p.hibernated
		|| p.waking
		|| p.error.is_some()
		|| p.exited.is_some()
		|| p.restart_id.is_some()
	{
		return false;
	}
	match &p.mint_channel {
		None => true,
		Some(c) if c.kind == "debug" => true,
		Some(c) => {
			c.shell
				&& c
					.login
					.as_ref()
					.is_some_and(|login| matches!(login.phase, Phase::Ready { input: true }))
		},
	}
}

pub(super) fn kind(app: &Tern) -> Option<&'static str> {
	let pane = app.session.focused()?;
	let launch = pane.mint_channel.as_ref()?;
	(pane.error.is_none()
		&& pane.exited.is_none()
		&& pane.restart_id.is_none()
		&& launch.login.as_ref().is_none_or(|l| l.ready())
		&& !app.session.is_locked(app.session.space))
	.then_some(launch.kind)
}

pub(super) fn quick_address(app: &Tern) -> Option<&str> {
	let pane = app.session.focused()?;
	let address = pane.mint_channel.as_ref()?.quick_address.as_deref()?;
	if pane.error.is_some() || pane.exited.is_some() || app.session.is_locked(app.session.space) {
		return None;
	}
	Some(address)
}

pub(super) fn save_quick(app: &mut Tern) {
	if let Some(address) = quick_address(app)
		&& let Some(entry) = super::mint::quick::parse(address, None)
	{
		super::prefs::draft_mint(app, entry);
	}
}

pub(super) fn inspect(app: &mut Tern) {
	if let Some(id) = focused(app, "debug") {
		super::mint_debug::open(app, &id);
	}
}

pub(crate) fn focused(app: &Tern, expected: &str) -> Option<String> {
	if kind(app)? != expected {
		return None;
	}
	launched(app, expected)
}

pub(super) fn launched(app: &Tern, kind: &str) -> Option<String> {
	let pane = app.session.focused()?;
	let channel = pane.mint_channel.as_ref()?;
	(channel.kind == kind && pane.error.is_none() && pane.exited.is_none())
		.then(|| channel.id.clone())
}
