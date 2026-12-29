//! A native SSH pane owns its controls, login and retry. File and port
//! actions never resolve their destination from tab order or shell titles.
use stencil_i18n::tr;
use stencil_ui::{Document, NodeId};

use super::{Tern, defer, mint_channels, mint_files};
use crate::{
	mint_channel::{
		Client, Launch,
		login::{Failure, Phase},
	},
	session::Pane,
};

mod header;
mod prompt;
mod retry;

pub(super) use header::render as header;
pub(super) use prompt::{focus, render as card};
pub(super) use retry::intercept;

pub(super) fn sync(app: &mut Tern) {
	// The daemon supplies the PTY child pid once its mirror is attached.
	// An earlier child with the same pane id is never a valid peer.
	for idx in 0..app.session.panes.len() {
		let p = &app.session.panes[idx];
		let Some(c) = &p.mint_channel else { continue };
		let Some(login) = &c.login else { continue };
		if p.restart_id.is_some() {
			continue;
		}
		let id = p.id;
		if p.error.is_some() || p.exited.is_some() {
			if login.client.is_some() || (!login.ready() && !matches!(login.phase, Phase::Failed(_))) {
				let login = app.session.panes[idx]
					.mint_channel
					.as_mut()
					.unwrap()
					.login
					.as_mut()
					.unwrap();
				login.drain();
				if !login.ready() && !matches!(login.phase, Phase::Failed(_)) {
					login.fail(Failure::Session);
				}
				login.client = None;
			}
			continue;
		}
		if !login.needs_client() {
			continue;
		}
		let Some(pid) = app.session.local_child_pid(p) else {
			continue;
		};
		let launch = c.id.clone();
		let owner = app.stage.root();
		let login = app.session.panes[idx]
			.mint_channel
			.as_mut()
			.unwrap()
			.login
			.as_mut()
			.unwrap();
		if let Some(first) = login.first.clone()
			&& !login.watching
		{
			login.watching = true;
			let key = launch.clone();
			defer(&mut app.ui, move |app| {
				if mint_channels::launched(app, "files").as_deref() == Some(&key) {
					super::mint_trust::watch(app, first);
				}
			});
		}
		match Client::authentication(&launch, pid) {
			Ok(client) => {
				client.watch(&mut app.ui, owner, move |doc| {
					let launch = launch.clone();
					defer(doc, move |app| pump(app, id, &launch));
				});
				login.client = Some(client);
			},
			Err(_) => login.fail(Failure::Session),
		}
	}
}

fn pump(app: &mut Tern, id: u64, launch: &str) {
	let Some(channel) = app
		.session
		.pane_mut(id)
		.and_then(|p| p.mint_channel.as_mut())
		.filter(|c| c.id == launch)
	else {
		return;
	};
	let Some(login) = &mut channel.login else {
		return;
	};
	if !login.drain() {
		return;
	}
	let files = !channel.shell && login.ready();
	app.render();
	if files
		&& app.session.focus_id() == Some(id)
		&& mint_channels::focused(app, "files").as_deref() == Some(launch)
	{
		mint_files::after_login(app);
	}
}

#[derive(Clone)]
struct Owner {
	pane:   u64,
	launch: String,
}

impl Owner {
	fn new(id: u64, channel: &Launch) -> Self {
		Self { pane: id, launch: channel.id.clone() }
	}

	fn matches(&self, app: &Tern) -> bool {
		let s = &app.session;
		!s.is_locked(s.space)
			&& s.pane_space(self.pane) == Some(s.space)
			&& s.pane(self.pane).is_some_and(|p| {
				p.restart_id.is_none() && p.mint_channel.as_ref().is_some_and(|c| c.id == self.launch)
			})
			&& s.tab().is_some_and(|t| t.root.contains(self.pane))
	}

	fn select(&self, app: &mut Tern) -> bool {
		if !self.matches(app) {
			return false;
		}
		if app.session.focus_id() != Some(self.pane) {
			app.session.focus(self.pane);
			app.render();
		}
		app.session.focus_id() == Some(self.pane)
	}
}

fn status(
	c: &Launch,
	ended: bool,
	restarting: bool,
) -> (&'static str, std::borrow::Cow<'static, str>) {
	if restarting {
		return ("pending", tr!("mint_ssh.connecting"));
	}
	if let Some(Phase::Failed(reason)) = c.login.as_ref().map(|l| &l.phase) {
		return match reason {
			Failure::Cancelled => ("offline", tr!("mint_ssh.cancelled")),
			Failure::Auth => ("failed", tr!("mint_ssh.rejected")),
			Failure::Host => ("failed", tr!("mint_ssh.host_error")),
			Failure::Key => ("failed", tr!("mint_ssh.key_error")),
			Failure::Network => ("failed", tr!("mint_ssh.network_error")),
			Failure::Session => ("failed", tr!("mint_ssh.failed")),
		};
	}
	if ended {
		return ("offline", tr!("mint_ssh.closed"));
	}
	match c.login.as_ref().map(|l| &l.phase) {
		None if c.kind == "debug" => ("online", tr!("mint_ssh.device")),
		None => ("pending", tr!("mint_ssh.terminal")),
		Some(Phase::Starting | Phase::Connecting) => ("pending", tr!("mint_ssh.connecting")),
		Some(Phase::Host) => ("pending", tr!("mint_ssh.checking")),
		Some(Phase::Prompt(_)) => ("pending", tr!("mint_ssh.pending")),
		Some(Phase::Authenticating) => ("pending", tr!("mint_ssh.verifying")),
		Some(Phase::Shell) => ("pending", tr!("mint_ssh.shell")),
		Some(Phase::Ready { .. }) => ("online", tr!("mint_ssh.online")),
		Some(Phase::Failed(_)) => unreachable!(),
	}
}
