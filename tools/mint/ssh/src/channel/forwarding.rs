//! An authenticated shell's independent management pipe. A closed dialog
//! drops its lease. Loss of its pinned GUI ends all temporary listeners.
use std::{io, time::Duration};

use serde_json::{Value, json};
use tokio::{
	io::{AsyncBufReadExt, AsyncReadExt, BufReader},
	sync::{mpsc, oneshot},
	time::sleep,
};

use super::{Launch, MAX_LINE, pipe::Pipe, write};
use crate::{Host, forward::live::Change};

pub(crate) struct Control {
	pipe:   Pipe,
	target: Value,
}

pub(crate) struct Input {
	pub change: Change,
	pub reply:  oneshot::Sender<Value>,
	owner:      std::sync::Arc<super::pipe::Gui>,
}

impl Input {
	pub(crate) fn authorized(&self) -> bool {
		self.owner.alive() && !self.reply.is_closed()
	}
}

impl Control {
	pub(crate) fn owner(&self) -> impl Fn() -> bool + use<> {
		let gui = self.pipe.gui.clone();
		move || gui.alive()
	}

	pub(crate) fn open(launch: &Launch<'_>, host: &Host) -> Option<Self> {
		Some(Self {
			pipe:   launch.forwarding().ok()?,
			target: json!({"host":host.host,"port":host.port,"user":host.user}),
		})
	}

	pub(crate) async fn run(mut self, tx: mpsc::Sender<Input>) {
		let gui = self.pipe.gui.clone();
		tokio::select! {
			_ = self.listen(tx) => {},
			_ = async {
				while gui.alive() {
					sleep(Duration::from_secs(2)).await;
				}
			} => {},
		}
	}

	async fn listen(&mut self, tx: mpsc::Sender<Input>) {
		let pipe = &mut self.pipe;
		while pipe.gui.alive() {
			if pipe.accept().await.is_err() {
				return;
			}
			let _ = serve(pipe, &self.target, &tx).await;
			if pipe.server.disconnect().is_err() {
				return;
			}
		}
	}
}

async fn serve(pipe: &mut Pipe, target: &Value, tx: &mpsc::Sender<Input>) -> io::Result<()> {
	let (input, mut output) = tokio::io::split(&mut pipe.server);
	let mut reader = BufReader::new(input);
	let mut change = Change::List;
	let mut line = Vec::new();
	loop {
		if !pipe.gui.alive() {
			return Ok(());
		}
		let (reply, rx) = oneshot::channel();
		tx.send(Input { change, reply, owner: pipe.gui.clone() })
			.await
			.map_err(|_| io::ErrorKind::BrokenPipe)?;
		let mut snapshot = rx.await.map_err(|_| io::ErrorKind::BrokenPipe)?;
		snapshot["target"] = target.clone();
		write(&mut output, snapshot).await?;
		line.clear();
		(&mut reader)
			.take(MAX_LINE)
			.read_until(b'\n', &mut line)
			.await?;
		if line.last() != Some(&b'\n') {
			return Ok(());
		}
		change = serde_json::from_slice(&line)?;
	}
}
