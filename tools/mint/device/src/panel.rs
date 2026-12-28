use std::{
	collections::BTreeMap,
	io::{self, Write},
	time::Duration,
};

use tokio::time::timeout;

use crate::{
	Display,
	channel::{Progress, Send},
	command::{self, Command, Line},
	files::{self, Recorder},
	options::{Endpoint, Keys},
	transfer::Transfer,
	translate,
	view::Receiver,
};

#[derive(Default)]
pub struct Panel {
	pub rx:        Receiver,
	pub recording: Option<Recorder>,
	pub active:    Option<Transfer>,
	pub gui:       Option<tokio::sync::watch::Sender<Progress>>,
	pub out:       Vec<u8>,
	pending:       Option<Transfer>,
	shortcuts:     BTreeMap<String, Vec<u8>>,
	local:         bool,
	line:          Line,
	echo:          Display,
	after_cr:      bool,
}

fn note(message: impl std::fmt::Display) -> io::Result<()> {
	write!(io::stderr(), "{message}\r\n")
}

impl Panel {
	pub fn submit(&mut self, Send { job, report }: Send) {
		if self.local || !self.out.is_empty() || self.active.is_some() {
			let _ = report.send(Progress::Busy);
		} else if report.send(Progress::Running(0)).is_ok() {
			self.active = Some(job);
			self.gui = Some(report);
		}
	}

	pub fn cancel(&mut self) -> io::Result<()> {
		self.gui = None;
		self.pending = None;
		if let Some(job) = self.active.take() {
			self.out.clear();
			note(format_args!("发送停止 · {} · 已交给设备的字节无法撤回", job.progress()))?;
		}
		Ok(())
	}

	fn status(&self, target: &Endpoint) -> io::Result<()> {
		note(format_args!(
			"{target} · RX {} 字节 · {}",
			self.rx.offset,
			if self.rx.view.hex { "HEX" } else { "文本" }
		))?;
		if let Some(job) = &self.active {
			note(job.progress())?;
		}
		if let Some(rec) = &self.recording {
			note(format_args!("录制 {} · 已入队 {} 字节", rec.path.display(), rec.queued))?;
		}
		note(format_args!("本次连接有 {} 个快捷项", self.shortcuts.len()))
	}

	async fn execute(&mut self, line: String, target: &Endpoint) -> io::Result<()> {
		// Only an immediate "go" can consume a preview. A malformed command
		// must not accidentally confirm an older payload.
		let preview = self.pending.take();
		let cmd = match command::parse(&line) {
			Ok(cmd) => cmd,
			Err(msg) => return note(msg),
		};
		let job = match cmd {
			Command::Help => return note(command::HELP),
			Command::Status => return self.status(target),
			Command::Hex(hex) => {
				self.rx.view.hex = hex;
				return note(if hex { "显示 HEX" } else { "显示文本" });
			},
			Command::Time(clock) => {
				self.rx.view.clock = clock;
				return note(match clock {
					crate::view::Clock::Absolute => "接收时间 UTC",
					crate::view::Clock::Relative => "接收批次间隔 ms",
					crate::view::Clock::Off => "时间戳已关闭",
				});
			},
			Command::Save(name, data) => {
				if self.shortcuts.contains_key(name) {
					return note("已存在同名快捷项，先用 remove 删除");
				}
				if self.shortcuts.len() >= 32 {
					return note("本次连接最多 32 个快捷项");
				}
				note(format_args!("已保存 {name} · {} 字节", data.len()))?;
				self.shortcuts.insert(name.to_owned(), data);
				return Ok(());
			},
			Command::List => {
				self.status(target)?;
				for (name, data) in &self.shortcuts {
					note(format_args!("{name} · {} 字节", data.len()))?;
				}
				return Ok(());
			},
			Command::Remove(name) => {
				return note(if self.shortcuts.remove(name).is_some() {
					"已删除"
				} else {
					"找不到快捷项"
				});
			},
			Command::Record(path) => {
				if self.recording.is_some() {
					return note("正在录制或收尾，请先 stop 并等待完成");
				}
				let file = match files::open(path, true).await {
					Ok(f) => f,
					Err(e) => return note(format_args!("无法新建录制文件 · {e}")),
				};
				self.recording = Some(Recorder::start(path.to_owned(), file));
				return note(format_args!("开始录制 RX · {target} · {}", path.display()));
			},
			Command::Stop => {
				let Some(rec) = &mut self.recording else {
					return note("当前没有录制");
				};
				rec.stop();
				return note("已停止接收录制数据，正在写完文件");
			},
			Command::Cancel => {
				self.cancel()?;
				return note("已取消");
			},
			_ if self.active.is_some() => return note("发送进行中，先用 cancel 取消"),
			Command::Go => {
				let Some(job) = preview else {
					return note("请先预览发送内容");
				};
				if !self.out.is_empty() {
					return note("终端按键仍在发送，请稍后重新预览");
				}
				note(format_args!("开始发送 · {target} · {}", job.progress()))?;
				self.active = Some(job);
				return Ok(());
			},
			Command::Send(data) => Transfer::quick(data, 1, Duration::ZERO),
			Command::Run(name, count, delay) => {
				let Some(data) = self.shortcuts.get(name) else {
					return note("找不到快捷项");
				};
				Transfer::quick(data.clone(), count, delay)
			},
			Command::File(path) => match Transfer::file(path).await {
				Ok(job) => job,
				Err(e) => return note(format_args!("无法读取发送文件 · {e}")),
			},
		};
		note(format_args!("发送至 {target} · {}\r\n输入 go 确认，其他命令取消预览", job.preview()))?;
		self.pending = Some(job);
		Ok(())
	}

	pub fn can_copy(&self) -> bool {
		!self.local && self.active.is_none() && self.gui.is_none() && self.pending.is_none()
	}

	// Copied keys never reach the local command parser.
	pub fn copy(&mut self, input: &[u8], keys: &Keys) -> io::Result<()> {
		let mut echo = Vec::new();
		translate(keys, input, &mut self.after_cr, &mut self.out, &mut echo);
		if !echo.is_empty() {
			self.echo.show(&echo)?;
		}
		Ok(())
	}

	pub async fn keys(
		&mut self,
		mut input: &[u8],
		keys: &Keys,
		target: &Endpoint,
	) -> io::Result<bool> {
		if self.gui.is_some() {
			if input.contains(&0x1d) {
				return Ok(true);
			}
			note("\r\n调试面板正在发送，按键未发送 · Ctrl+] 断开")?;
			return Ok(false);
		}
		let mut echo = Vec::new();
		while !input.is_empty() {
			if !self.local {
				let n = if keys.debug {
					input
						.iter()
						.position(|b| *b == command::KEY)
						.unwrap_or(input.len())
				} else {
					input.len()
				};
				let quit = translate(keys, &input[..n], &mut self.after_cr, &mut self.out, &mut echo);
				if !echo.is_empty() {
					self.echo.show(&echo)?;
					echo.clear();
				}
				if quit || n == input.len() {
					return Ok(quit);
				}
				input = &input[n + 1..];
				self.local = true;
				self.after_cr = false;
				note(format_args!("\r\n本地调试 · {target}\r\n{}", command::HELP))?;
				write!(io::stderr(), "调试> ")?;
				continue;
			}
			let b = input[0];
			input = &input[1..];
			if b == b'\n' && self.after_cr {
				self.after_cr = false;
				continue;
			}
			self.after_cr = b == b'\r';
			match b {
				0x1d => return Ok(true),
				command::KEY => {
					self.line = Line::default();
					self.pending = None;
					if self.active.is_some() {
						note("\r\n发送期间保持本地调试 · Ctrl+C 取消发送")?;
					} else {
						self.local = false;
						note("\r\n返回终端")?;
						continue;
					}
				},
				3 => {
					self.line = Line::default();
					self.cancel()?;
					note("\r\n已取消")?;
				},
				b'\r' | b'\n' => {
					note("")?;
					match std::mem::take(&mut self.line).finish() {
						Ok(line) => self.execute(line, target).await?,
						Err(msg) => {
							self.pending = None;
							note(msg)?;
						},
					}
				},
				_ => {
					echo.extend_from_slice(self.line.push(b));
					if input.is_empty() || input[0].is_ascii_control() {
						self.echo.push(&echo, &mut io::stderr())?;
						echo.clear();
					}
					continue;
				},
			}
			write!(io::stderr(), "调试> ")?;
		}
		Ok(false)
	}

	pub fn advance(&mut self, n: usize) -> io::Result<()> {
		self.out.drain(..n);
		if let Some(job) = &mut self.active {
			if job.advance(n) {
				if let Some(report) = self.gui.take() {
					let _ = report.send(Progress::Complete(job.sent));
				} else {
					note(format_args!("\r\n发送完成 · {}", job.progress()))?;
				}
				self.active = None;
			} else if job.report_due() {
				if let Some(report) = &self.gui {
					let _ = report.send(Progress::Running(job.sent));
				} else {
					note(format_args!("\r\n{}", job.progress()))?;
				}
			}
		}
		Ok(())
	}

	pub async fn recorded(recording: &mut Option<Recorder>) -> io::Result<()> {
		let rec = recording.as_mut().unwrap();
		match (&mut rec.task).await {
			Ok((n, Ok(()))) if rec.truncated => {
				note(format_args!("\r\n仅保留前 {n} 字节 · {}", rec.path.display()))?
			},
			Ok((n, Ok(()))) => {
				note(format_args!("\r\n录制写入完成 · {n} 字节 · {}", rec.path.display()))?
			},
			Ok((n, Err(e))) => note(format_args!("\r\n录制写入失败 · 已完整写入 {n} 字节 · {e}"))?,
			Err(_) => note("\r\n录制中断，请核对文件")?,
		}
		*recording = None;
		Ok(())
	}

	pub async fn close(&mut self) -> io::Result<()> {
		self.cancel()?;
		if let Some(rec) = &mut self.recording {
			rec.stop();
			match timeout(Duration::from_secs(3), Self::recorded(&mut self.recording)).await {
				Ok(result) => result?,
				Err(_) => {
					self.recording.take().unwrap().task.abort();
					note("\r\n录制收尾超时，文件可能不完整")?;
				},
			}
		}
		Ok(())
	}
}
