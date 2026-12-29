//! Only a failed, empty-stdout jump probe may supply this one-line code.
//! Never display the helper's stderr, including text from older versions.
use stencil_i18n::tr;

fn decode(bytes: &[u8], hops: usize) -> Option<(&str, &str)> {
	if bytes.len() > 64 {
		return None;
	}
	let line = std::str::from_utf8(bytes).ok()?.strip_suffix('\n')?;
	let (site, reason) = line
		.strip_suffix('\r')
		.unwrap_or(line)
		.strip_prefix("MINT-SSH/1 ")?
		.split_once(' ')?;
	match (hops, site, reason) {
		(1 | 2, "target", "target")
		| (2, "first", "next")
		| (1, "jump", "forward" | "connect")
		| (2, "second", "forward")
		| (2, "first", "connect")
		| (
			1,
			"jump",
			"key" | "identity" | "pin" | "handshake" | "password" | "method" | "interrupted",
		)
		| (
			2,
			"first" | "second",
			"key" | "identity" | "pin" | "handshake" | "password" | "method" | "interrupted",
		) => Some((site, reason)),
		_ => None,
	}
}

pub(super) fn message(bytes: &[u8], hops: usize) -> Option<String> {
	let (site, reason) = decode(bytes, hops)?;
	let reason = match reason {
		"connect" => tr!("mint_probe.connect"),
		"handshake" => tr!("mint_probe.handshake"),
		"pin" => tr!("mint_probe.pin"),
		"identity" => tr!("mint_probe.identity"),
		"key" => tr!("mint_probe.key"),
		"interrupted" => tr!("mint_probe.interrupted"),
		"password" => tr!("mint_probe.password"),
		"method" => tr!("mint_probe.method"),
		"next" => tr!("mint_probe.next"),
		"forward" => tr!("mint_probe.forward"),
		"target" => tr!("mint_probe.target"),
		_ => return None,
	};
	let label = tr!("mint_settings.jump");
	Some(match site {
		"jump" => format!("{label} · {reason}"),
		"first" => format!("{label} 1/2 · {reason}"),
		"second" => format!("{label} 2/2 · {reason}"),
		"target" => reason.into_owned(),
		_ => return None,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn jump_probe_codes_require_one_complete_line_and_matching_topology() {
		assert_eq!(decode(b"MINT-SSH/1 first next\n", 2), Some(("first", "next")));
		assert_eq!(decode(b"MINT-SSH/1 second pin\r\n", 2), Some(("second", "pin")));
		assert_eq!(decode(b"MINT-SSH/1 jump connect\n", 1), Some(("jump", "connect")));
		assert_eq!(decode(b"MINT-SSH/1 target target\n", 2), Some(("target", "target")));
		assert!(decode(b"MINT-SSH/1 second pin\n", 1).is_none());
		for invalid in [
			"MINT-SSH/1 second pin extra\n",
			"MINT-SSH/1 first pin",
			"MINT-SSH/1 first pin\nmore\n",
			"MINT-SSH/1 second next\n",
			"MINT-SSH/1 target key\n",
			"MINT-SSH/1 first forward\n",
			"MINT-SSH/2 first key\n",
			"MINT-SSH/1 jump pin\n",
			"host key\n",
		] {
			assert!(decode(invalid.as_bytes(), 2).is_none());
		}
	}
}
