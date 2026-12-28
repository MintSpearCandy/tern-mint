//! Exactly one staged or active transfer per session. Progress counts writes
//! accepted by the transport, not acknowledgement by the remote device.
use std::{fmt::Write as _, io, path::Path, time::Duration};

use tokio::{
	fs::File,
	io::AsyncReadExt,
	time::{Instant, sleep_until},
};

use crate::files;

enum Source {
	Bytes { data: Vec<u8>, interval: Duration, next: Option<Instant> },
	File { path: String, file: File },
}

pub struct Transfer {
	source:   Source,
	total:    u64,
	pub sent: u64,
	reported: Instant,
}

impl Transfer {
	pub fn quick(data: Vec<u8>, count: u16, interval: Duration) -> Self {
		Self {
			total:    data.len() as u64 * u64::from(count),
			sent:     0,
			reported: Instant::now(),
			source:   Source::Bytes { data, interval, next: None },
		}
	}

	pub async fn file(path: &Path) -> io::Result<Self> {
		let file = files::open(path, false).await?;
		let total = file.metadata().await?.len();
		if total == 0 {
			return Err(io::Error::new(io::ErrorKind::InvalidInput, "文件为空"));
		}
		Ok(Self {
			total,
			sent: 0,
			reported: Instant::now(),
			source: Source::File { path: path.display().to_string(), file },
		})
	}

	pub fn preview(&self) -> String {
		match &self.source {
			Source::File { path, .. } => format!("{path} · {} 字节", self.total),
			Source::Bytes { data, interval, .. } => {
				let mut preview = String::new();
				for byte in data {
					write!(preview, "{byte:02X} ").unwrap();
				}
				write!(preview, "· {} 字节", data.len()).unwrap();
				let count = self.total / data.len() as u64;
				if count > 1 {
					write!(
						preview,
						" × {count} · 间隔 {} ms · 共 {} 字节",
						interval.as_millis(),
						self.total
					)
					.unwrap();
				}
				preview
			},
		}
	}

	pub fn progress(&self) -> String {
		format!("TX {}/{} 字节", self.sent, self.total)
	}

	// Called only when the previous chunk has been fully written. Both read
	// and sleep_until may be interrupted by the input or receive branches.
	pub async fn next(&mut self) -> io::Result<Vec<u8>> {
		match &mut self.source {
			Source::File { file, .. } => {
				let mut chunk = vec![0; (self.total - self.sent).min(8192) as usize];
				let n = file.read(&mut chunk).await?;
				if n == 0 {
					return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "文件已缩短"));
				}
				chunk.truncate(n);
				Ok(chunk)
			},
			Source::Bytes { data, next, .. } => {
				if let Some(deadline) = next {
					sleep_until(*deadline).await;
				}
				Ok(data.clone())
			},
		}
	}

	pub fn advance(&mut self, n: usize) -> bool {
		self.sent += n as u64;
		if let Source::Bytes { interval, next, .. } = &mut self.source {
			*next = Some(Instant::now() + *interval);
		}
		self.sent == self.total
	}

	pub fn report_due(&mut self) -> bool {
		if self.reported.elapsed() < Duration::from_millis(500) {
			return false;
		}
		self.reported = Instant::now();
		true
	}
}

#[cfg(test)]
mod tests {
	use tokio::time::timeout;

	use super::*;

	#[tokio::test]
	async fn repeat_waits_after_the_last_partial_write_and_is_interruptible() {
		let mut job = Transfer::quick(vec![0, 255, 3], 2, Duration::from_secs(60));
		assert_eq!(job.next().await.unwrap(), [0, 255, 3]);
		assert!(!job.advance(2));
		assert!(!job.advance(1));
		assert!(timeout(Duration::from_millis(1), job.next()).await.is_err());
		assert_eq!(job.sent, 3);
	}
}
