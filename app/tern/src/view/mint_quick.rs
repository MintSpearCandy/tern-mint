//! Parse addresses as data only. The shared store validates every draft before
//! the picker offers either action. No process or file access while typing.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use crate::mint_store::{self, Connection, Kind};

pub(crate) fn accepts(kind: Option<Kind>, entry: &Connection) -> bool {
	kind.is_none_or(|kind| entry.kind == kind || (kind == Kind::Sftp && entry.kind == Kind::Ssh))
}

pub(crate) fn address(query: &str) -> bool {
	query.contains('@') || query.contains("://")
}

fn number<T: std::str::FromStr>(s: &str) -> Option<T> {
	if !s.bytes().all(|b| b.is_ascii_digit()) {
		return None;
	}
	s.parse().ok()
}

fn ssh_host(endpoint: &str) -> Option<(String, u16)> {
	if let Some(v6) = endpoint.strip_prefix('[') {
		let (ip, tail) = v6.split_once(']')?;
		let port = if tail.is_empty() {
			22
		} else {
			number(tail.strip_prefix(':')?)?
		};
		return Some((ip.parse::<Ipv6Addr>().ok()?.to_string(), port));
	}
	let (host, port) = match endpoint.split_once(':') {
		Some((host, port)) => (host, number(port)?),
		None => (endpoint, 22),
	};
	Some((host.to_owned(), port))
}

pub(crate) fn parse(query: &str, kind: Option<Kind>) -> Option<Connection> {
	if query.len() > 8192 || query.chars().any(|c| c.is_whitespace() || c.is_control()) {
		return None;
	}
	let (scheme, endpoint) = query.split_once("://").unwrap_or(("ssh", query));
	let mut entry = Connection::default();
	match scheme.to_ascii_lowercase().as_str() {
		"ssh" => {
			let (user, server) = endpoint.split_once('@')?;
			if user.is_empty()
				|| !user
					.chars()
					.all(|c| c.is_alphanumeric() || "._-".contains(c))
			{
				return None;
			}
			entry.kind = Kind::Ssh;
			(entry.host, entry.port) = ssh_host(server)?;
			entry.user = user.to_owned();
			entry.password = true;
			entry.keepalive = 30;
			entry.name = format!("{user}@{}", entry.host);
		},
		"http" | "https" => {
			let url = url::Url::parse(query).ok()?;
			entry.kind = Kind::Web;
			entry.host = query.to_owned();
			entry.name = url.host_str()?.to_owned();
		},
		"rdp" => {
			let (host, port) = match endpoint.split_once(':') {
				Some((host, n)) => (host, number(n)?),
				None => (endpoint, 3389),
			};
			entry.kind = Kind::Rdp;
			entry.host = host.to_owned();
			entry.port = port;
			entry.name = endpoint.to_owned();
		},
		"tcp" => {
			if endpoint.contains('%') {
				return None;
			}
			let socket = endpoint.parse::<SocketAddr>().ok()?;
			entry.kind = Kind::Tcp;
			entry.host = socket.ip().to_string();
			entry.port = socket.port();
			entry.name = socket.to_string();
		},
		"serial" => {
			let (device, baud) = match endpoint.split_once(':') {
				Some((device, n)) => (device, number(n)?),
				None => (endpoint, 115_200),
			};
			entry.kind = Kind::Serial;
			entry.host = device.to_ascii_uppercase();
			entry.baud = baud;
			entry.name.clone_from(&entry.host);
		},
		_ => return None,
	}
	if kind.is_some_and(|kind| kind != entry.kind) {
		return None;
	}
	entry.name = entry.name.chars().take(128).collect();
	mint_store::quick(entry).ok()
}

/// Keep only fields accepted by the quick-address grammar. Never inspect
/// titles, command lines, authentication results or redirected pages.
pub(crate) fn address_for_save(entry: &Connection) -> Option<String> {
	if !entry.id.is_empty() {
		return None;
	}
	let port = entry.port;
	let host = &entry.host;
	Some(match entry.kind {
		Kind::Ssh | Kind::Tcp => {
			let server = if host.contains(':') {
				format!("[{host}]")
			} else {
				host.clone()
			};
			if entry.kind == Kind::Ssh {
				format!("ssh://{}@{server}:{port}", entry.user)
			} else {
				format!("tcp://{server}:{port}")
			}
		},
		Kind::Serial => format!("serial://{host}:{}", entry.baud),
		Kind::Web => {
			let url = url::Url::parse(host).ok()?;
			if !matches!(url.scheme(), "http" | "https")
				|| !url.username().is_empty()
				|| url.password().is_some()
			{
				return None;
			}
			url.origin().ascii_serialization()
		},
		Kind::Rdp => format!("rdp://{host}:{port}"),
		_ => return None,
	})
}

pub(crate) fn draft(entry: &Connection) -> Option<Connection> {
	parse(&address_for_save(entry)?, Some(entry.kind))
}

fn same_host(a: &str, b: &str) -> bool {
	let (a, b) = (a.trim_end_matches('.'), b.trim_end_matches('.'));
	a.eq_ignore_ascii_case(b)
		|| matches!((a.parse::<IpAddr>(), b.parse::<IpAddr>()), (Ok(a), Ok(b)) if a.to_canonical() == b.to_canonical())
}

pub(crate) fn same_server(entry: &Connection, saved: &Connection) -> bool {
	entry.kind == Kind::Ssh
		&& matches!(saved.kind, Kind::Ssh | Kind::Sftp)
		&& entry.port == saved.port
		&& same_host(&entry.host, &saved.host)
}

pub(crate) fn matches(entry: &Connection, saved: &Connection) -> bool {
	entry.kind == saved.kind
		&& match entry.kind {
			Kind::Ssh => entry.user == saved.user && same_server(entry, saved),
			Kind::Tcp | Kind::Rdp => entry.port == saved.port && same_host(&entry.host, &saved.host),
			Kind::Serial => entry.host == saved.host && entry.baud == saved.baud,
			Kind::Web => entry.host == saved.host,
			_ => false,
		}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn quick_save_rebuilds_only_the_address_and_login_name() {
		let mut entry = parse("ssh://alice@[::1]:2202", None).unwrap();
		let expected = entry.clone();
		entry.name = "temporary title".into();
		entry.remember = true;
		entry.fingerprint = "temporary pin".into();
		entry.identity = "key".into();
		entry.note = "text".into();
		entry.login.push(Default::default());
		entry.forwards.push(Default::default());
		entry.args = vec!["command".into()];
		entry.jump = "other".into();
		entry.route = "jump".into();
		assert_eq!(draft(&entry).unwrap(), expected);
		entry.id = "stored".into();
		assert!(draft(&entry).is_none());
	}

	#[test]
	fn quick_save_discards_page_tokens_and_device_state() {
		let web = parse("http://[::1]:8080/once?token=private#fragment", None).unwrap();
		assert_eq!(draft(&web).unwrap().host, "http://[::1]:8080");
		for value in ["tcp://[::1]:1234", "serial://COM12:9600", "rdp://lab.invalid:3389"] {
			let mut entry = parse(value, None).unwrap();
			let expected = entry.clone();
			entry.echo = true;
			entry.receive_ms = 123;
			assert_eq!(draft(&entry).unwrap(), expected);
		}
	}

	#[test]
	fn rdp_addresses_use_the_desktop_port_without_credentials() {
		let entry = parse("rdp://lab.invalid", Some(Kind::Rdp)).unwrap();
		assert_eq!(entry.port, 3389);
		assert!(matches(&entry, &parse("rdp://LAB.invalid:3389", None).unwrap()));
		assert!(parse("rdp://lab.invalid", Some(Kind::Tcp)).is_none());
		for target in
			["user@lab", "user:pass@lab", "lab/path", "lab:0", "lab:65536", "lab?arg", "[::1]"]
		{
			assert!(parse(&format!("rdp://{target}"), None).is_none());
		}
	}

	#[test]
	fn addresses_are_typed_and_scoped() {
		let ssh = parse("ssh://alice@[::1]:2202", Some(Kind::Ssh)).unwrap();
		assert_eq!((&*ssh.user, &*ssh.host, ssh.port), ("alice", "::1", 2202));
		assert!(ssh.password && ssh.id.is_empty() && ssh.fingerprint.is_empty());
		assert_eq!(parse("alice@host", None).unwrap().port, 22);
		assert_eq!(parse("serial://com3", None).unwrap().baud, 115200);
		assert_eq!(
			parse("serial://COM3:9600", Some(Kind::Serial))
				.unwrap()
				.baud,
			9600
		);
		assert_eq!(parse("tcp://[::1]:8080", None).unwrap().host, "::1");
		assert_eq!(
			parse("https://example.org/a?q=1#demo", None).unwrap().host,
			"https://example.org/a?q=1#demo"
		);
		assert!(parse("https://example.org", Some(Kind::Tcp)).is_none());
		assert!(parse("alice@host", Some(Kind::Sftp)).is_none());
	}

	#[test]
	fn credentials_commands_and_ambiguous_addresses_do_not_launch() {
		for s in [
			"ssh://alice:pass@host",
			"alice%3Apass@host",
			"alice@host pwd",
			"alice@host;pwd",
			"alice@host:0",
			"u@h:65536",
			"alice@host/path",
			"u@h?cmd=x",
			"a@b@host",
			"a@::1",
			"https://alice:pass@host/",
			"http://alice@host",
			"file:///C:/test",
			"tcp://example.org:22",
			"tcp://127.0.0.1:0",
			"tcp://[fe80::1%2]:22",
			"serial://COM0",
			"serial://COM3:1",
			"serial://COM3:+9600",
		] {
			assert!(parse(s, None).is_none(), "{s}");
		}
	}
}
