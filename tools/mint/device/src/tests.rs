use tokio::net::TcpListener;

use super::*;

fn options(s: &str) -> io::Result<(Endpoint, Keys)> {
	options::parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
}

#[test]
fn accepts_only_literal_endpoints_and_applicable_options() {
	for invalid in [
		"tcp localhost 22",
		"tcp 127.0.0.1 0",
		"tcp fe80::1%1 80",
		"tcp ::1 65536",
		"tcp ::1 22 --frame 8N1",
		"tcp ::1 22 --echo --echo",
		"tcp ::1 22 --enter lf --enter cr",
		"serial COM0 9600",
		"serial COM01 9600",
		"serial COM10000 9600",
		"serial COM1 49",
		"serial COM1 4000001",
		"serial COM1 9600 --frame 8N3",
		"serial COM1 9600 --flow none",
		"serial COM1 9600 --backspace bad",
		r"serial \\.\COM1 9600",
	] {
		assert!(options(invalid).is_err(), "{invalid}");
	}
	let (tcp, keys) = options("tcp ::1 65535").unwrap();
	assert!(matches!(tcp, Endpoint::Tcp(addr) if addr.is_ipv6() && addr.port() == 65535));
	assert_eq!((keys.enter, keys.backspace, keys.echo), (&b"\r"[..], 127, false));
	let (serial, keys) = options("serial com9999 4000000").unwrap();
	let Endpoint::Serial(port) = serial else {
		panic!()
	};
	assert_eq!(
		(&*port.name, port.baud, port.frame, port.flow),
		("COM9999", 4000000, *b"8N1", options::Flow::None)
	);
	assert_eq!((keys.enter, keys.backspace, keys.echo), (&b"\r"[..], 8, false));
}

#[test]
fn maps_line_endings_across_reads_and_keeps_control_keys() {
	let (_, keys) = options("tcp 127.0.0.1 80 --enter crlf --backspace bs --echo").unwrap();
	let mut wire = vec![];
	let mut echo = vec![];
	let mut cr = false;
	assert!(!translate(&keys, b"a\x03\x1b[A\x7f\r", &mut cr, &mut wire, &mut echo));
	assert!(translate(&keys, b"\nb\x1ddrop", &mut cr, &mut wire, &mut echo));
	assert_eq!(wire, b"a\x03\x1b[A\x08\r\nb");
	assert_eq!(echo, b"a\x03\x1b[A\x08 \x08\r\nb");
}

#[test]
fn split_utf8_and_terminal_sequences_survive_every_packet_boundary() {
	let text = "\x1b[32m就绪 🚀\x1b[0m\r\n".as_bytes();
	for size in 1..=text.len() {
		let mut output = vec![];
		let mut decoder = Display::default();
		for chunk in text.chunks(size) {
			decoder.push(chunk, &mut output).unwrap();
			assert!(str::from_utf8(&output).is_ok());
		}
		assert_eq!(output, text);
	}
	let mut output = vec![];
	Display::default().push(b"a\xffb", &mut output).unwrap();
	assert_eq!(output, "a�b".as_bytes());
}

#[tokio::test]
async fn loopback_disconnect_drops_tail_and_releases_socket() {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let endpoint = Endpoint::Tcp(listener.local_addr().unwrap());
	let (_, keys) = options("tcp 127.0.0.1 80 --enter lf").unwrap();
	let test = async {
		let (mut keyboard, mut input) = tokio::io::duplex(128);
		for (typed, expected) in
			[(&b"one\x08\r\x1dignored"[..], &b"one\x7f\n"[..]), (&b"two\x1d"[..], &b"two"[..])]
		{
			let session = open(&endpoint).await.unwrap();
			let (mut peer, _) = listener.accept().await.unwrap();
			keyboard.write_all(typed).await.unwrap();
			assert!(
				bridge(session, &mut input, &keys, &endpoint, &mut None)
					.await
					.unwrap()
					.is_some()
			);
			let mut received = vec![];
			peer.read_to_end(&mut received).await.unwrap();
			assert_eq!(received, expected);
		}
		let session = open(&endpoint).await.unwrap();
		let (mut peer, _) = listener.accept().await.unwrap();
		peer.shutdown().await.unwrap();
		assert!(
			bridge(session, &mut input, &keys, &endpoint, &mut None)
				.await
				.unwrap()
				.is_some()
		);
		assert_eq!(peer.read(&mut [0; 1]).await.unwrap(), 0);
	};
	timeout(Duration::from_secs(5), test).await.unwrap();
}
