//! A helper belongs to its launch, never to a mutable connection name.
use super::Tern;

pub(crate) fn focused(app: &Tern, kind: &str) -> Option<String> {
	let pane = app.session.focused()?;
	let channel = pane.mint_channel.as_ref()?;
	(channel.kind == kind && pane.error.is_none() && pane.exited.is_none())
		.then(|| channel.id.clone())
}
