//! A login belongs to one foreground launch. Only an acknowledged GUI request
//! can supply a GUI secret. Losing that channel must never fall back to stdin.
use std::process::ExitCode;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

use crate::{Error, Host, Result};

pub(crate) const CANCELLED: Error = Error::Message("已取消 SSH 登录");

pub(crate) struct Answer {
	pub secret:   Zeroizing<String>,
	pub remember: bool,
}

pub(crate) struct Prompt<'a> {
	pub kind:     &'static str,
	pub host:     &'a str,
	pub user:     &'a str,
	pub port:     u16,
	pub label:    &'a str,
	pub attempt:  u8,
	pub remember: bool,
}

impl<'a> Prompt<'a> {
	pub fn target(h: &'a Host, kind: &'static str, attempt: u8, label: &'a str) -> Self {
		Self {
			kind,
			host: &h.host,
			user: &h.user,
			port: h.port,
			label,
			attempt,
			remember: h.remember,
		}
	}
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Notice {
	pub event: Value,
	pub ack:   oneshot::Sender<Option<Answer>>,
}

#[derive(Default)]
pub(crate) struct Login(pub Option<mpsc::Sender<Notice>>);

impl Login {
	pub fn gui(&self) -> bool {
		self.0.is_some()
	}

	async fn send(&self, event: Value) -> Result<Option<Answer>> {
		let (ack, response) = oneshot::channel();
		self
			.0
			.as_ref()
			.ok_or(CANCELLED)?
			.send(Notice { event, ack })
			.await
			.map_err(|_| CANCELLED)?;
		response.await.map_err(|_| CANCELLED)
	}

	pub async fn stage(&self, stage: &'static str) -> Result<()> {
		if self.gui() {
			self.send(json!({"event":"stage", "stage":stage})).await?;
		}
		Ok(())
	}

	pub async fn prompt(&self, p: Prompt<'_>) -> Result<Answer> {
		self
			.send(json!({
				"event": "prompt", "kind":p.kind, "host":p.host, "port":p.port, "user":p.user,
				"label":p.label, "attempt":p.attempt, "remember":p.remember,
			}))
			.await?
			.ok_or(CANCELLED)
	}

	pub async fn ready(&self, input: bool) -> Result<()> {
		if self.gui() {
			self.send(json!({"event":"ready","input":input})).await?;
		}
		Ok(())
	}
}

pub(crate) async fn run(
	h: &Host,
	address: Option<&str>,
	work: impl AsyncFnOnce(&Login) -> Result<ExitCode>,
) -> Result<ExitCode> {
	if let Some(address) = address {
		#[cfg(windows)]
		return crate::channel::login::serve(h, address, work).await;
		#[cfg(not(windows))]
		{
			let _ = (h, address);
			return Err(Error::Message("当前系统不支持 SSH 登录对话框"));
		}
	}
	work(&Login::default()).await
}
