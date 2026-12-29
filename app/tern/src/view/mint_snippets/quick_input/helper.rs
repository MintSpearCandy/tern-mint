//! An SSH/device helper may be authenticating or reconnecting while its
//! child PID stays the same. Only the daemon's live channel can accept a
//! command. There is deliberately no stdin fallback and no retry.
use std::time::{Duration, Instant};

use super::{
	super::dispatch::{Lease, connect_window, stopped},
	Input, Result, Tern, defer, focus_epoch, history, mint_blocks, ready, tr,
};

enum Event {
	Check(flume::Sender<bool>),
	Done(Result),
}

pub(super) fn dispatch(
	app: &mut Tern,
	action: &Input,
	value: &str,
	journal: history::Journal,
	tag: Option<u32>,
) -> Result {
	if !crate::daemon::wire::valid_input_line(value) {
		return Err(tr!("snips.invalid").into_owned());
	}
	let target = action.target.clone();
	let pane = target.pane;
	let pid = target.pid;
	let channel = app
		.session
		.pane(pane)
		.and_then(|p| p.mint_channel.as_ref())
		.map(|m| m.id.clone())
		.ok_or_else(stopped)?;
	let epoch = action.epoch;
	let window = app.session.window_key().to_owned();
	let expected = window.clone();
	let send = action.send;
	let (tx, rx) = flume::bounded(2);
	let wake = app
		.ui
		.receive(app.stage.root(), rx, move |doc, event| match event {
			Event::Check(allow) => {
				let target = target.clone();
				let expected = expected.clone();
				let channel = channel.clone();
				defer(doc, move |app| {
					app.stage.reclaim_terms(&mut app.session);
					let ok = focus_epoch(&app.ui) == epoch
						&& app.session.window_key() == expected
						&& app
							.session
							.pane(pane)
							.and_then(|p| p.mint_channel.as_ref())
							.is_some_and(|m| m.id == channel)
						&& ready(app).as_ref() == Some(&target);
					let _ = allow.try_send(ok);
				});
			},
			Event::Done(result) => {
				journal.single(send, result.is_ok(), tag);
				if let Err(message) = result {
					defer(doc, move |app| mint_blocks::error(app, &message));
				}
			},
		});
	let library = action.entry.as_ref().map(|_| action.library.clone());
	let settings = action.snapshot.clone();
	let line = value.to_owned();
	let start = Instant::now();
	stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
		let run = || -> Result {
			let (client, socket) = connect_window(&window)?;
			let lease = Lease::acquire(&socket)?;
			let mut input = client.claim_input(&[(pane, pid)]).map_err(|e| {
				if e.kind() == std::io::ErrorKind::Unsupported {
					tr!("snips.older").into_owned()
				} else {
					tr!("snips.reserve_failed").into_owned()
				}
			})?;
			if let Some(library) = library {
				library.current()?;
			}
			if let Some(settings) = settings {
				settings.current()?;
			}
			let (allow, answer) = flume::bounded(1);
			tx.send(Event::Check(allow)).map_err(|_| stopped())?;
			wake.wake();
			if !matches!(answer.recv_timeout(Duration::from_millis(700)), Ok(true))
				|| start.elapsed() > Duration::from_secs(2)
				|| lease.revoked()?
				|| input.is_revoked()
			{
				return Err(tr!("snips.blocked").into_owned());
			}
			input.send(pane, &line, send).map_err(|e| {
				if matches!(e.kind(), std::io::ErrorKind::Other | std::io::ErrorKind::InvalidInput) {
					tr!("snips.rejected").into_owned()
				} else {
					tr!("snips.uncertain").into_owned()
				}
			})
		};
		if tx.send(Event::Done(run())).is_ok() {
			wake.wake();
		}
	})
	.map_err(|_| stopped())
}
