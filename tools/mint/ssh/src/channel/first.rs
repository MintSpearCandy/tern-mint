//! The optional first routed login waits inside russh's signed host-key
//! callback. Only an explicit desktop decision can release that same exchange.
use std::{
	fs::File,
	io::{IsTerminal, Read},
	os::windows::fs::OpenOptionsExt,
	path::Path,
	time::Duration,
};

use russh::client;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
	io::{AsyncBufReadExt, AsyncReadExt, BufReader},
	sync::oneshot,
	time::timeout,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

use super::{Launch, write};
use crate::{
	Error, Host, Pinned, Result, config, forward, inventory_digest, network_limit, parse, prompt,
	require, route, vault,
};

pub(crate) type Challenge = oneshot::Sender<(String, oneshot::Sender<()>)>;

pub(crate) struct Verified {
	pub host:    Host,
	pub session: client::Handle<Pinned>,
	pub gate:    forward::Gate,
	pub binding: Option<vault::Binding>,
}

const UNAVAILABLE: Error =
	Error::Stage(crate::TARGET, "首次核对未取得主机指纹，请检查目标端口和 SSH 服务");
const CANCELLED: Error = Error::Message("已取消首次路由验证");
const CHANGED: &str = "连接信息已更改，请重新核对";

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "lowercase", deny_unknown_fields)]
enum Response {
	Saved { digest: String },
	Cancel,
}

async fn response(stream: impl tokio::io::AsyncRead + Unpin) -> Result<String> {
	let mut line = Vec::new();
	BufReader::new(stream.take(512))
		.read_until(b'\n', &mut line)
		.await
		.map_err(|_| CANCELLED)?;
	if line.last() != Some(&b'\n') {
		return Err(CANCELLED);
	}
	match serde_json::from_slice(&line).map_err(|_| CANCELLED)? {
		Response::Saved { digest } => Ok(digest),
		Response::Cancel => Err(CANCELLED),
	}
}

fn snapshot(path: &Path, max: usize) -> Result<(File, Vec<u8>)> {
	let file = File::options()
		.read(true)
		.share_mode(FILE_SHARE_READ)
		.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
		.open(path)?;
	let mut data = Vec::new();
	(&file).take(max as u64 + 1).read_to_end(&mut data)?;
	require(data.len() <= max, CHANGED)?;
	Ok((file, data))
}

fn compare(old: &[u8], new: &[u8], pin: &str, digest: &str) -> Result<Host> {
	require(inventory_digest(new) == digest, CHANGED)?;
	let mut original: Value = serde_json::from_slice(old).map_err(|_| Error::Message(CHANGED))?;
	let current: Value = serde_json::from_slice(new).map_err(|_| Error::Message(CHANGED))?;
	original[0]["fingerprint"] = json!(pin);
	require(original == current, CHANGED)?;
	let mut hosts = parse(new, None)?;
	require(hosts.len() == 1 && hosts[0].fingerprint == pin, CHANGED)?;
	Ok(hosts.remove(0))
}

pub(crate) async fn confirm(
	h: &Host,
	path: &str,
	original: &[u8],
	launch: &Launch<'_>,
	login: &crate::Login,
) -> Result<Verified> {
	require(
		std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
		"首次路由验证需要交互式终端",
	)?;
	let source = Path::new(path);
	let name = format!("shell-{}.json", h.id);
	require(source.is_absolute() && source.file_name() == Some(name.as_ref()), CHANGED)?;
	let mut pipe = launch.trust()?;
	login.stage("connecting").await?;
	let connected = timeout(Duration::from_secs(20), pipe.accept_once())
		.await
		.map_err(|_| Error::Message("桌面验证连接超时"))??;
	require(connected, "无法核实桌面进程")?;
	let limit = network_limit(h.timeout, 15);
	let gate = forward::Gate::default();
	let (request, challenge) = oneshot::channel();
	let handler =
		Pinned { pin: String::new(), gate: gate.clone(), challenge: Some(request) };
	// Before the signed challenge no desktop data is legal, including an
	// unsolicited approval. A disconnected GUI also ends the password prompt.
	let mode = if login.gui() {
		prompt::Mode::Gui(login)
	} else {
		prompt::Mode::FirstRoute
	};
	let socket = tokio::select! {
		biased;
		_ = pipe.server.read_u8() => return Err(CANCELLED),
		result = route::dial(h, mode, limit) => result?,
	};
	let connecting = client::connect_stream(config(h), socket, handler);
	tokio::pin!(connecting);
	let (pin, accept) = tokio::select! {
		biased;
		_ = pipe.server.read_u8() => return Err(CANCELLED),
		_ = &mut connecting => return Err(UNAVAILABLE),
		result = timeout(limit, challenge) => result.map_err(|_| Error::Stage(crate::TARGET, "首次核对时握手超时，请检查网络和 SSH 服务"))?
			.map_err(|_| UNAVAILABLE)?,
	};
	require(pipe.gui.alive() && snapshot(source, original.len())?.1 == original, CHANGED)?;
	if login.gui() {
		login.stage("host").await?;
	} else {
		println!("正在验证目标主机，请在 Tern Mint 中核对指纹。");
	}
	write(
		&mut pipe.server,
		json!({
			"event":"verified","version":1,"id":h.id,"host":h.host,"port":h.port,
			"user":h.user,"fingerprint":pin,
		}),
	)
	.await?;
	let digest = if login.gui() {
		response(&mut pipe.server).await?
	} else {
		timeout(Duration::from_secs(120), response(&mut pipe.server))
			.await
			.map_err(|_| Error::Message("桌面确认超时"))??
	};
	let (catalog, data) = snapshot(source, original.len() + 512)?;
	let host = compare(original, &data, &pin, &digest)?;
	let binding = if host.remember {
		Some(vault::Binding::new(&host, path, data, &catalog, false)?)
	} else {
		None
	};
	require(pipe.gui.alive(), "桌面验证已中断")?;
	accept.send(()).map_err(|_| CANCELLED)?;
	let session = timeout(limit, connecting)
		.await
		.map_err(|_| Error::Stage(crate::TARGET, "首次核对时握手超时，请检查网络和 SSH 服务"))?
		.map_err(|_| Error::Stage(crate::TARGET, "首次核对后握手失败，请检查连接后手动重连"))?;
	launch.verify()?;
	Ok(Verified { host, session, gate, binding })
}

#[tokio::test]
async fn approval_requires_one_complete_bounded_saved_response() {
	for rejected in [
		"{\"event\":\"cancel\"}\n".to_owned(),
		"{\"event\":\"saved\"}\n".into(),
		"{\"event\":\"saved\",\"digest\":\"x\"}".into(),
		"{\"event\":\"saved\",\"digest\":\"x\",\"trust\":true}\n".into(),
		format!("{}{{\"event\":\"saved\",\"digest\":\"x\"}}\n", " ".repeat(512)),
	] {
		assert!(response(rejected.as_bytes()).await.is_err());
	}
}
