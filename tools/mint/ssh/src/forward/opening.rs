//! A direct-tcpip open has no SSH cancellation message. Once sent it must
//! be polled through confirmation, even if its listener is gone and a file
//! lease is the only thing keeping the transport alive.
use std::net::SocketAddr;

use futures_util::{StreamExt, stream::FuturesUnordered};
use russh::{ChannelStream, client};
use tokio::sync::{OwnedSemaphorePermit, mpsc, oneshot};

use super::{MAX_CONNECTIONS, Pinned, Result};

type Stream = (ChannelStream<client::Msg>, OwnedSemaphorePermit);

pub(crate) struct Open {
	host:  String,
	port:  u16,
	peer:  SocketAddr,
	slot:  OwnedSemaphorePermit,
	reply: oneshot::Sender<Stream>,
}

impl Open {
	pub(super) async fn request(
		queue: &mpsc::Sender<Self>,
		host: String,
		port: u16,
		peer: SocketAddr,
		slot: OwnedSemaphorePermit,
	) -> Option<Stream> {
		let (reply, rx) = oneshot::channel();
		queue
			.try_send(Self { host, port, peer, slot, reply })
			.ok()?;
		rx.await.ok()
	}

	async fn finish(self, session: &client::Handle<Pinned>) {
		if self.reply.is_closed() {
			return;
		}
		let Ok(channel) = session
			.channel_open_direct_tcpip(
				self.host,
				self.port.into(),
				self.peer.ip().to_string(),
				self.peer.port().into(),
			)
			.await
		else {
			return;
		};
		if self.reply.is_closed() {
			let _ = channel.close().await;
		} else {
			// Convert before sending so a dropped reply owns a closing stream.
			let _ = self.reply.send((channel.into_stream(), self.slot));
		}
	}
}

/// Each pending open holds a slot from the same 64-slot pool as live
/// relays. An unresponsive server can exhaust that pool but cannot grow it.
pub(crate) async fn managed<F: Future<Output = Result<u8>>>(
	session: &client::Handle<Pinned>,
	start: impl FnOnce(mpsc::Sender<Open>) -> F,
) -> Result<u8> {
	let (tx, mut rx) = mpsc::channel(MAX_CONNECTIONS);
	let shell = start(tx);
	tokio::pin!(shell);
	let mut pending = FuturesUnordered::new();
	loop {
		tokio::select! {
			result = &mut shell => return result,
			Some(open) = rx.recv() => pending.push(open.finish(session)),
			_ = pending.next(), if !pending.is_empty() => {},
		}
	}
}
