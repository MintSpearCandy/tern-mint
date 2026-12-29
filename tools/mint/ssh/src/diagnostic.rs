//! The desktop opts into a single non-localized diagnostic on the error
//! stream of a failed jump probe. Never serialize an arbitrary error.
use super::{Error, TARGET};

pub(super) const CONNECT: &str = "无法连接，请检查跳板地址、端口和网络";
pub(super) const CONNECT_TIMEOUT: &str = "连接超时，请检查网络和跳板端口";
pub(super) const HANDSHAKE: &str = "SSH 握手失败，请检查端口和 SSH 服务";
pub(super) const HANDSHAKE_TIMEOUT: &str = "SSH 握手超时，请检查网络和 SSH 服务";
pub(super) const PIN: &str = "主机密钥未通过核对 (host key)，请通过可信渠道核实指纹";
pub(super) const KEY_FILE: &str = "无法读取跳板私钥，请使用无口令的 Ed25519 私钥";
pub(super) const KEY_KIND: &str = "跳板仅支持 Ed25519 私钥";
pub(super) const KEY_AUTH: &str = "公钥认证未通过，请核对跳板账号和公钥授权";
pub(super) const KEY_TIMEOUT: &str = "公钥认证超时，请检查网络和 SSH 服务";
pub(super) const KEY_LOST: &str = "公钥认证中断，请检查连接后手动重连";
pub(super) const PASSWORD: &str = "密码认证未通过，请核对跳板账号和密码后手动重连";
pub(super) const PASSWORD_METHOD: &str = "服务器未提供密码登录，请核对跳板认证方式";
pub(super) const PARTIAL: &str = "需要额外认证，请核对跳板登录策略";
pub(super) const PASSWORD_TIMEOUT: &str = "密码验证超时，请检查网络和 SSH 服务";
pub(super) const PASSWORD_LOST: &str = "密码验证中断，请检查连接后手动重连";
pub(super) const NEXT: &str = "无法转发至跳板 2/2，请检查转发权限和下一跳地址、端口";
pub(super) const NEXT_TIMEOUT: &str = "转发至跳板 2/2 超时，请检查下一跳网络和端口";
pub(super) const DEST: &str = "无法转发至目标主机，请检查转发权限和目标地址、端口";
pub(super) const DEST_TIMEOUT: &str = "转发至目标主机超时，请检查目标网络和端口";
pub(super) const TARGET_PIN: &str = "未取得主机指纹，请检查目标地址、端口和 SSH 服务";
pub(super) const TARGET_TIMEOUT: &str = "获取主机指纹超时，请检查目标 SSH 服务";

pub(super) fn for_probe(error: Error) -> Error {
	let Error::Stage(role, reason) = error else {
		return error;
	};
	let site = match role {
		"SSH 跳板" => "jump",
		"SSH 跳板 1/2" => "first",
		"SSH 跳板 2/2" => "second",
		TARGET => "target",
		_ => return error,
	};
	let code = match reason {
		CONNECT | CONNECT_TIMEOUT => "connect",
		HANDSHAKE | HANDSHAKE_TIMEOUT => "handshake",
		PIN => "pin",
		KEY_FILE | KEY_KIND => "identity",
		KEY_AUTH => "key",
		KEY_TIMEOUT | KEY_LOST | PASSWORD_TIMEOUT | PASSWORD_LOST => "interrupted",
		PASSWORD => "password",
		PASSWORD_METHOD | PARTIAL => "method",
		NEXT | NEXT_TIMEOUT => "next",
		DEST | DEST_TIMEOUT => "forward",
		TARGET_PIN | TARGET_TIMEOUT => "target",
		_ => return error,
	};
	Error::Probe(site, code)
}

#[test]
fn only_known_probe_errors_are_encoded() {
	let code = for_probe(Error::Stage("SSH 跳板 2/2", PIN));
	assert_eq!(code.to_string(), "MINT-SSH/1 second pin");
	let other = Error::Io(std::io::Error::other("untrusted"));
	let hidden = other.at("SSH 跳板");
	assert!(!hidden.to_string().contains("untrusted"));
	assert!(matches!(for_probe(hidden), Error::Stage(..)));
	assert!(matches!(for_probe(Error::Stage("unknown", PIN)), Error::Stage(..)));
	assert!(matches!(for_probe(Error::Message(PIN)), Error::Message(..)));
	assert!(matches!(for_probe(Error::Stage(TARGET, TARGET_PIN)), Error::Probe("target", "target")));
}
