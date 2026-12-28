//! A helper belongs to its launch, never to a mutable connection name.
use super::Tern;

pub(super) fn kind(app: &Tern) -> Option<&'static str> {
	let pane = app.session.focused()?;
	let launch = pane.mint_channel.as_ref()?;
	(pane.error.is_none() && pane.exited.is_none()).then_some(launch.kind)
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

pub(crate) fn focused(app: &Tern, kind: &str) -> Option<String> {
	let pane = app.session.focused()?;
	let channel = pane.mint_channel.as_ref()?;
	(channel.kind == kind && pane.error.is_none() && pane.exited.is_none())
		.then(|| channel.id.clone())
}
