//! A helper belongs to its launch, never to a mutable connection name.
use super::Tern;

pub(super) fn kind(app: &Tern) -> Option<&'static str> {
	let pane = app.session.focused()?;
	let launch = pane.mint_channel.as_ref()?;
	(pane.error.is_none() && pane.exited.is_none()).then_some(launch.kind)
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
