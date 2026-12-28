//! Per-observer draft and frozen review. Changing the service, running
//! instance or acknowledged sequence removes the entire draft subtree.
use services::{Input, InputState};

use super::*;

const MAX: usize = 65536;
const PAGE: usize = 128;

#[derive(Clone, Copy, Default)]
enum Mode {
	#[default]
	Text,
	Lf,
	Crlf,
	Hex,
}
impl Mode {
	fn name(self) -> &'static str {
		match self {
			Self::Text => "UTF-8",
			Self::Lf => "UTF-8 + LF",
			Self::Crlf => "UTF-8 + CRLF",
			Self::Hex => "HEX",
		}
	}

	fn parse(self, text: &str) -> Result<Vec<u8>, String> {
		let too_long = || tr!("mint_services.input_limit").into_owned();
		let mut data = Vec::new();
		if matches!(self, Self::Hex) {
			if text.len() > 4 * MAX {
				return Err(too_long());
			}
			let invalid = || tr!("mint_services.input_hex").into_owned();
			for token in text.split_ascii_whitespace() {
				if token.len() % 2 != 0 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
					return Err(invalid());
				}
				if data.len() + token.len() / 2 > MAX {
					return Err(too_long());
				}
				for pair in token.as_bytes().chunks_exact(2) {
					let nibble = |v: u8| (v as char).to_digit(16).unwrap() as u8;
					data.push(nibble(pair[0]) << 4 | nibble(pair[1]));
				}
			}
		} else {
			if text.len() > MAX {
				return Err(too_long());
			}
			data.extend_from_slice(text.as_bytes());
			match self {
				Self::Lf => data.push(b'\n'),
				Self::Crlf => data.extend_from_slice(b"\r\n"),
				Self::Text | Self::Hex => {},
			}
		}
		if data.is_empty() || data.len() > MAX {
			return Err(too_long());
		}
		Ok(data)
	}
}

fn outcome(state: InputState, written: u32) -> String {
	match state {
		InputState::Ready if written > 0 => {
			format!("{} {written} B", tr!("mint_services.input_written"))
		},
		InputState::Ready => tr!("mint_services.input_ready").into_owned(),
		InputState::Busy => tr!("mint_services.input_busy").into_owned(),
		InputState::Partial => format!("{} · {written} B", tr!("mint_services.input_partial")),
		InputState::Eof => tr!("mint_services.input_closed").into_owned(),
		InputState::Failed => format!("{} · {written} B", tr!("mint_services.input_failed")),
	}
}

pub(super) fn caption(input: &Input) -> String {
	format!("#{} · {}", &input.run[..8], outcome(input.state, input.written))
}

impl Watch {
	pub(super) fn close_input(&self, doc: &mut Document) {
		clear(doc, self.dock);
		doc.add_class(self.dock, "ms-hidden");
	}

	fn reveal_input(&self, doc: &mut Document) {
		let page = self.page;
		doc.after_layout(page, move |doc| doc.set_scroll(page, 0., doc.max_scroll(page)[1]));
	}

	fn valid(&self, app: &Tern, ticket: &Input) -> bool {
		self.panel.current(app)
			&& app.ui.contains(self.page)
			&& app.ui.visible(self.page)
			&& !self.panel.busy.get()
			&& !self.sending.get()
			&& ticket.writable()
			&& self.last.borrow().as_ref().is_some_and(|s| {
				s.input.as_ref() == Some(ticket) && s.active.as_ref() == Some(&self.item.spec)
			})
	}

	pub(super) fn open_input(self: &Rc<Self>, app: &mut Tern, ticket: &Input) {
		if !self.valid(app, ticket) || !app.ui.children(self.dock).is_empty() {
			return;
		}
		let doc = &mut app.ui;
		self.panel.message(doc, "");
		doc.remove_class(self.dock, "ms-hidden");
		let target = format!(
			"{} · {} · PID {} · #{}",
			self.item.spec.name,
			self
				.item
				.spec
				.program
				.file_name()
				.unwrap_or_default()
				.to_string_lossy(),
			self
				.last
				.borrow()
				.as_ref()
				.and_then(|s| s.pid)
				.unwrap_or_default(),
			ticket.run
		);
		text(doc, self.dock, "ms-label", &target);
		let form = part(doc, self.dock, "ms-compose");
		let modes = doc.mount_component::<Segmented>(
			form,
			Segmented::default()
				.class("mode-seg sm ms-encoding")
				.option("text", "UTF-8")
				.option("lf", "+ LF")
				.option("crlf", "+ CRLF")
				.option("hex", "HEX")
				.value("text"),
		);
		doc.set_attr(modes, "aria-label", tr!("mint_services.input_format").into_owned());
		let draft = field(doc, form, "ms-input-text", &tr!("mint_services.input_open"), "");
		doc.set_attr(draft, "placeholder", tr!("mint_services.input_hint").into_owned());
		let warning = text(doc, form, "ms-muted", &tr!("mint_services.input_privacy"));
		let row = part(doc, form, "ms-logbar");
		let preview = part(doc, self.dock, "ms-preview");
		doc.add_class(preview, "ms-hidden");
		let editor = Rc::new(Composer {
			watch: self.clone(),
			ticket: ticket.clone(),
			mode: Cell::default(),
			form,
			draft,
			warning,
			preview,
		});
		let c = editor.clone();
		doc.on_action::<SegmentedAction>(modes, move |doc, action| {
			let SegmentedAction::Select(value) = action;
			c.mode.set(match value.as_str() {
				"lf" => Mode::Lf,
				"crlf" => Mode::Crlf,
				"hex" => Mode::Hex,
				_ => Mode::Text,
			});
			doc.set_attr(
				c.draft,
				"placeholder",
				if value == "hex" {
					"00 7F FF 0A".to_owned()
				} else {
					tr!("mint_services.input_hint").into_owned()
				},
			);
			true
		});
		let c = editor.clone();
		button(doc, row, "ms-eof", &tr!("mint_services.input_eof"), None, move |app| {
			c.review(app, true)
		});
		let watch = self.clone();
		button(doc, row, "ms-dismiss", &tr!("mint_services.input_dismiss"), None, move |app| {
			watch.close_input(&mut app.ui)
		});
		let b = button(
			doc,
			row,
			"ms-preview-send",
			&tr!("mint_services.input_preview"),
			None,
			move |app| editor.review(app, false),
		);
		doc.add_class(b, "accent");
		doc.focus(draft);
		self.reveal_input(doc);
	}
}

struct Composer {
	watch:   Rc<Watch>,
	ticket:  Input,
	mode:    Cell<Mode>,
	form:    NodeId,
	draft:   NodeId,
	warning: NodeId,
	preview: NodeId,
}

impl Composer {
	fn review(self: &Rc<Self>, app: &mut Tern, eof: bool) {
		if !self.watch.valid(app, &self.ticket) {
			return;
		}
		let doc = &mut app.ui;
		let mode = self.mode.get();
		let data = if eof {
			None
		} else {
			match mode.parse(doc.input_value(self.draft)) {
				Ok(bytes) => Some(bytes),
				Err(why) => {
					doc.set_text(self.warning, &why);
					doc.add_class(self.warning, "ms-error");
					return;
				},
			}
		};
		doc.add_class(self.form, "ms-hidden");
		clear(doc, self.preview);
		doc.remove_class(self.preview, "ms-hidden");
		let data = Rc::new(data);
		if let Some(bytes) = data.as_ref() {
			let n = bytes.len();
			let info = format!(
				"{} · {n} B · {} {}",
				mode.name(),
				tr!("mint_services.input_chunks"),
				n.div_ceil(4096)
			);
			text(doc, self.preview, "ms-label", &info);
			let page = part(doc, self.preview, "ms-bytes");
			let row = part(doc, self.preview, "ms-logbar");
			let nav = Rc::new(Cell::new(0usize));
			let total = n.div_ceil(PAGE);
			let count = text(doc, row, "ms-caption", &format!("1 / {total}"));
			doc.set_text(page, &render(bytes, 0));
			if total > 1 {
				for next in [false, true] {
					let nav = nav.clone();
					let copy = data.clone();
					let (label, icon) = if next {
						(tr!("mint_services.input_next"), Icon::ArrowRight)
					} else {
						(tr!("mint_services.input_prev"), Icon::ArrowLeft)
					};
					button(
						doc,
						row,
						if next { "ms-next" } else { "ms-prev" },
						&label,
						Some(icon),
						move |app| {
							let i = if next {
								(nav.get() + 1).min(total - 1)
							} else {
								nav.get().saturating_sub(1)
							};
							nav.set(i);
							app.ui
								.set_text(page, &render(copy.as_ref().as_ref().unwrap(), i));
							app.ui.set_scroll(page, 0., 0.);
							app.ui.set_text(count, &format!("{} / {total}", i + 1));
						},
					);
				}
			}
		} else {
			text(doc, self.preview, "ms-muted", &tr!("mint_services.input_eof_hint"));
		}
		let row = part(doc, self.preview, "ms-logbar");
		let c = self.clone();
		button(doc, row, "ms-back-input", &tr!("mint_services.input_back"), None, move |app| {
			clear(&mut app.ui, c.preview);
			app.ui.add_class(c.preview, "ms-hidden");
			app.ui.remove_class(c.form, "ms-hidden");
			app.ui.focus(c.draft);
			c.watch.reveal_input(&mut app.ui);
		});
		let c = self.clone();
		let label = if eof {
			tr!("mint_services.input_eof")
		} else {
			tr!("mint_services.input_send")
		};
		let armed = Rc::new(Cell::new(false));
		let ready = armed.clone();
		let b = button(doc, row, "ms-confirm-input", &label, None, move |app| {
			if !ready.get() || !c.watch.valid(app, &c.ticket) {
				return;
			}
			if let Some(bytes) = data.as_ref()
				&& mode.parse(app.ui.input_value(c.draft)).as_ref().ok() != Some(bytes)
			{
				c.watch.close_input(&mut app.ui);
				return;
			}
			c.send(app, data.as_ref().clone());
		});
		// Do not let the second half of a double-click on Preview commit.
		doc.set_attr(b, "disabled", true);
		doc.after_for(b, 350., move |doc| {
			armed.set(true);
			doc.remove_attr(b, "disabled");
		});
		self.watch.reveal_input(doc);
	}

	fn send(&self, app: &mut Tern, data: Option<Vec<u8>>) {
		let watch = self.watch.clone();
		let entry = watch.item.clone();
		let ticket = self.ticket.clone();
		let run = ticket.run.clone();
		watch.sending.set(true);
		watch.close_input(&mut app.ui);
		watch
			.panel
			.message(&mut app.ui, &tr!("mint_services.input_busy"));
		if !background(
			&mut app.ui,
			watch.page,
			move || services::submit(&entry, &ticket, data.as_deref()),
			move |app, result| {
				watch.sending.set(false);
				if watch.panel.busy.get()
					|| watch
						.last
						.borrow()
						.as_ref()
						.and_then(|s| s.input.as_ref())
						.is_some_and(|i| i.run != run)
				{
					return;
				}
				let confirmed = matches!(result, Ok((InputState::Ready | InputState::Eof, _)));
				let message = match result {
					Ok((state, written)) => outcome(state, written),
					Err(why) => why,
				};
				watch
					.panel
					.message(&mut app.ui, &format!("#{} · {message}", &run[..8]));
				app.ui
					.toggle_class(watch.panel.notice, "ms-confirmed", confirmed);
			},
		) {
			self.watch.sending.set(false);
			self
				.watch
				.panel
				.message(&mut app.ui, &tr!("mint_services.io"));
		}
	}
}

// Escape controls and invisible text. HEX is authoritative if a multibyte
// character spans two pages. No per-byte DOM or multi-megabyte layout.
fn render(bytes: &[u8], page: usize) -> String {
	use std::fmt::Write as _;
	let start = page * PAGE;
	let bytes = &bytes[start..bytes.len().min(start + PAGE)];
	let mut output = format!("{:?}", String::from_utf8_lossy(bytes));
	for (i, row) in bytes.chunks(16).enumerate() {
		let _ = write!(output, "\n{:04X}  ", start + i * 16);
		for b in row {
			let _ = write!(output, "{b:02X} ");
		}
	}
	output
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn stdin_exact_bytes_and_preview() {
		assert_eq!(Mode::Text.parse("中\n").unwrap(), "中\n".as_bytes());
		assert_eq!(Mode::Crlf.parse("a").unwrap(), b"a\r\n");
		assert_eq!(Mode::Lf.parse("").unwrap(), b"\n");
		assert_eq!(Mode::Hex.parse("00FF 0a\t21").unwrap(), b"\x00\xff\n!");
		for bad in ["", "A", "00 FF Z0", "0x01", "0 1", "１２"] {
			assert!(Mode::Hex.parse(bad).is_err());
		}
		assert!(Mode::Text.parse(&"a".repeat(MAX + 1)).is_err());
		let mut bytes = vec![0; PAGE];
		bytes.extend_from_slice(b"\x1b\xff");
		let page = render(&bytes, 1);
		assert!(page.contains("0080  1B FF") && !page.contains('\x1b'));
	}
}
