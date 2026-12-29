//! One authenticated side channel per local SSH process. The shell's text is
//! never parsed as a password request. The only outbound secret is a reply to
//! the one outstanding challenge, and is neither serializable session state
//! nor terminal input.
use std::{
	os::windows::process::CommandExt,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	sync::OnceLock,
};

use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{Client, INVALID};

static GUI: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Older standalone installations use terminal authentication. Only probe
/// our bundled program, on the connection preparation worker, never an
/// executable named by a profile or an incoming terminal command.
pub(crate) fn negotiate() {
	GUI.get_or_init(|| {
		let exe = std::env::current_exe().ok()?;
		let file = crate::mint_store::bundled(&exe, "ssh", "mint-ssh.exe").ok()?;
		let reply = Command::new(&file)
			.arg("--gui-login-version")
			.creation_flags(0x0800_0000)
			.stdin(Stdio::null())
			.stderr(Stdio::null())
			.output()
			.ok()?;
		(reply.status.success() && reply.stdout.trim_ascii() == b"1").then_some(file)
	});
}

pub(super) fn supported(program: &str) -> bool {
	GUI.get().and_then(Option::as_deref) == Some(Path::new(program))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
	Password,
	Passphrase,
	Jump,
	Proxy,
	Interactive,
	Dynamic,
}

pub(crate) struct Prompt {
	pub(crate) id:       u64,
	pub(crate) kind:     Kind,
	pub(crate) attempt:  u64,
	pub(crate) remember: bool,
	pub(crate) endpoint: String,
	pub(crate) label:    String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
	Cancelled,
	Auth,
	Host,
	Key,
	Network,
	Session,
}

pub(crate) enum Phase {
	Starting,
	Connecting,
	Host,
	Authenticating,
	Prompt(Prompt),
	Shell,
	Ready { input: bool },
	Failed(Failure),
}

pub(crate) struct Login {
	pub(crate) phase:     Phase,
	pub(crate) endpoint:  String,
	pub(crate) revision:  u64,
	pub(crate) quick_pin: Option<String>,
	pub(crate) files:     Option<std::sync::Arc<crate::mint_store::rejoin::Files>>,
	pub(crate) first:     Option<std::sync::Arc<crate::mint_store::FirstRoute>>,
	pub(crate) watching:  bool,
	pub(crate) client:    Option<Client>,
	last_id:              u64,
	started:              bool,
}

fn display(s: &str, limit: usize) -> String {
	s.chars().filter(|&c| !c.is_control() && !matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')).take(limit).collect()
}

fn endpoint(v: &Value) -> Option<String> {
	let mut host = display(v["host"].as_str()?, 255);
	let user = display(v["user"].as_str().unwrap_or_default(), 128);
	let port = u16::try_from(v["port"].as_u64()?).ok()?;
	if host.is_empty() || port == 0 {
		return None;
	}
	if host.contains(':') && !host.starts_with('[') {
		host = format!("[{host}]");
	}
	Some(if user.is_empty() {
		format!("{host}:{port}")
	} else {
		format!("{user}@{host}:{port}")
	})
}

pub(crate) fn valid_secret(s: &str) -> bool {
	!s.is_empty() && s.len() <= 2048 && !s.contains(['\n', '\r', '\0'])
}

pub(crate) fn valid_for(kind: Kind, secret: &str) -> bool {
	match kind {
		Kind::Dynamic => valid_dynamic(secret),
		Kind::Interactive => valid_secret(secret) && secret.len() <= 1024,
		Kind::Proxy => {
			valid_secret(secret) && secret.len() <= 255 && !secret.chars().any(char::is_control)
		},
		_ => valid_secret(secret),
	}
}

fn valid_dynamic(secret: &str) -> bool {
	(12..=128).contains(&secret.len()) && secret.bytes().all(|b| b.is_ascii_graphic())
}

fn encode(
	id: u64,
	secret: &str,
	remember: bool,
	dynamic: bool,
) -> Result<Zeroizing<Vec<u8>>, String> {
	#[derive(serde::Serialize)]
	struct Answer<'a> {
		op:       &'static str,
		id:       u64,
		secret:   &'a str,
		remember: bool,
	}
	let valid = if dynamic {
		secret.is_empty() || valid_dynamic(secret)
	} else {
		valid_secret(secret)
	};
	if id == 0 || !valid {
		return Err(INVALID.into());
	}
	// Reserve for the longest JSON escape and the newline. Do not leave
	// earlier copies in the allocator or construct a Value containing it.
	let mut line = Zeroizing::new(Vec::with_capacity(secret.len() * 6 + 128));
	serde_json::to_writer(&mut *line, &Answer { op: "answer", id, secret, remember })
		.map_err(|_| INVALID)?;
	Ok(line)
}

impl Login {
	pub(super) fn new(args: &[String]) -> Self {
		let quick_pin = match args {
			[flag, _, _, _, pin] if flag == "--quick-shell" => Some(pin.clone()),
			_ => None,
		};
		Self {
			phase: Phase::Starting,
			endpoint: String::new(),
			revision: 0,
			client: None,
			quick_pin,
			last_id: 0,
			started: false,
			files: None,
			first: None,
			watching: false,
		}
	}

	pub(crate) fn ready(&self) -> bool {
		matches!(self.phase, Phase::Ready { .. })
	}

	pub(crate) fn needs_client(&self) -> bool {
		self.client.is_none() && matches!(self.phase, Phase::Starting)
	}

	pub(crate) fn invalidate(&mut self) {
		self.files = None;
		self.first = None;
		self.quick_pin = None;
		self.fail(Failure::Session);
	}

	pub(crate) fn fail(&mut self, reason: Failure) {
		self.phase = Phase::Failed(reason);
		self.client = None;
		self.revision += 1;
	}

	fn event(&mut self, v: &Value) -> Option<Phase> {
		let event = v["event"].as_str()?;
		if event == "failed" {
			return Some(Phase::Failed(match v["reason"].as_str()? {
				"cancelled" => Failure::Cancelled,
				"auth" => Failure::Auth,
				"host" => Failure::Host,
				"key" => Failure::Key,
				"network" => Failure::Network,
				_ => Failure::Session,
			}));
		}
		if matches!(self.phase, Phase::Prompt(_) | Phase::Ready { .. } | Phase::Failed(_)) {
			return None;
		}
		if !self.started {
			if event != "start" || v["version"] != 1 {
				return None;
			}
			self.endpoint = endpoint(v)?;
			self.started = true;
			return Some(Phase::Connecting);
		}
		match event {
			"stage" => Some(match v["stage"].as_str()? {
				"connecting" => Phase::Connecting,
				"host" => Phase::Host,
				"auth" => Phase::Authenticating,
				"shell" => Phase::Shell,
				_ => return None,
			}),
			"prompt" => {
				let id = v["id"].as_u64()?;
				let attempt = v["attempt"].as_u64()?;
				if id <= self.last_id || attempt == 0 {
					return None;
				}
				let kind = match v["kind"].as_str()? {
					"password" => Kind::Password,
					"passphrase" => Kind::Passphrase,
					"jump" => Kind::Jump,
					"proxy" => Kind::Proxy,
					"interactive" => Kind::Interactive,
					"dynamic" => Kind::Dynamic,
					_ => return None,
				};
				let remember =
					v["remember"].as_bool()? && matches!(kind, Kind::Password | Kind::Passphrase);
				let endpoint = endpoint(v)?;
				let label = display(v["label"].as_str().unwrap_or_default(), 200);
				self.last_id = id;
				Some(Phase::Prompt(Prompt { id, attempt, kind, remember, endpoint, label }))
			},
			"ready" => Some(Phase::Ready { input: v["input"].as_bool()? }),
			_ => None,
		}
	}

	pub(crate) fn drain(&mut self) -> bool {
		let before = self.revision;
		while let Some(client) = self.client.as_ref() {
			match client.try_recv() {
				Ok(None) => break,
				Ok(Some(v)) => {
					let phase = self.event(&v).unwrap_or(Phase::Failed(Failure::Session));
					if matches!(phase, Phase::Ready { .. } | Phase::Failed(_)) {
						self.client = None;
					}
					self.phase = phase;
					self.revision += 1;
				},
				Err(_) if matches!(self.phase, Phase::Failed(Failure::Cancelled)) => self.client = None,
				Err(_) => self.fail(Failure::Session),
			}
		}
		self.revision != before
	}

	pub(crate) fn answer(&mut self, id: u64, reply: Option<(&str, bool)>) -> bool {
		let Phase::Prompt(prompt) = &self.phase else {
			return false;
		};
		if prompt.id != id {
			return false;
		}
		let Some(client) = &self.client else {
			return false;
		};
		let result = match reply {
			Some((secret, remember)) => {
				let Ok(packet) =
					encode(id, secret, remember && prompt.remember, prompt.kind == Kind::Dynamic)
				else {
					return false;
				};
				client.enqueue(packet)
			},
			None => client.send(json!({"op":"cancel","id":id})),
		};
		if reply.is_none() {
			// Keep the pipe alive for the queued cancellation. The worker
			// exits on either the explicit response or a closed endpoint.
			self.phase = Phase::Failed(Failure::Cancelled);
		} else if result.is_err() {
			self.fail(Failure::Session);
		} else {
			self.phase = Phase::Authenticating;
		}
		self.revision += 1;
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn only_a_bound_challenge_can_accept_an_answer() {
		let mut state = Login::new(&[]);
		let start = json!({"event":"start","version":1,"user":"user","host":"::1","port":22});
		let prompt = json!({"event":"prompt","id":1,"kind":"jump","attempt":1,"remember":true,"label":"\u{202e}jump\n","user":"a","host":"hop","port":22});
		assert!(state.event(&prompt).is_none());
		assert!(
			state
				.event(&json!({"event":"ready","input":true}))
				.is_none()
		);
		state.phase = state.event(&start).unwrap();
		assert_eq!(state.endpoint, "user@[::1]:22");
		assert!(state.event(&start).is_none());
		state.phase = state.event(&prompt).unwrap();
		assert!(
			matches!(&state.phase,Phase::Prompt(p) if !p.remember && p.label=="jump" && p.endpoint=="a@hop:22")
		);
		assert!(
			state
				.event(&json!({"event":"ready","input":true}))
				.is_none()
		);
		assert!(!state.answer(2, Some(("other", true))));
		state.phase = Phase::Authenticating;
		assert!(state.event(&prompt).is_none());
		assert!(matches!(
			state.event(&json!({"event":"ready","input":false})),
			Some(Phase::Ready { input: false })
		));
	}

	#[test]
	fn replies_are_single_bounded_json_records() {
		for invalid in ["", "\r", "a\nb", "embedded\0"] {
			assert!(encode(1, invalid, false, false).is_err());
		}
		assert!(encode(1, &"a".repeat(2049), false, false).is_err());
		let secret = "\" \t秘钥 ".repeat(120);
		let frame = encode(3, &secret, false, false).unwrap();
		assert!(!frame.contains(&b'\n'));
		let event: Value = serde_json::from_slice(&frame).unwrap();
		assert_eq!(event, json!({"op":"answer","id":3,"secret":secret,"remember":false}));
	}
}
