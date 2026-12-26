//! Paces streamed text so a homeserver is not sent one edit per token.

use std::time::Duration;

use super::StageReporter;

/// Buffers and throttles streaming token edits (`m.replace`) to a Matrix room.
///
/// Enforces a minimum interval (default 800ms) and character threshold between
/// message edits, protecting against homeserver (Synapse) HTTP 429 rate limits
/// while delivering a smooth typewriter animation in Element X.
pub struct StreamThrottler {
    reporter: StageReporter,
    accumulated: String,
    last_sent_at: std::time::Instant,
    last_sent_len: usize,
    min_interval: Duration,
    min_chars: usize,
}

impl StreamThrottler {
    pub fn new(reporter: StageReporter) -> Self {
        Self {
            reporter,
            accumulated: String::new(),
            last_sent_at: std::time::Instant::now(),
            last_sent_len: 0,
            min_interval: Duration::from_millis(800),
            min_chars: 15,
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.min_interval = interval;
        self
    }

    pub async fn push_delta(&mut self, delta: &str) {
        self.accumulated.push_str(delta);
        let new_chars = self.accumulated.len().saturating_sub(self.last_sent_len);

        if self.last_sent_at.elapsed() >= self.min_interval && new_chars >= self.min_chars {
            self.flush().await;
        }
    }

    pub async fn flush(&mut self) {
        if self.accumulated.is_empty() {
            return;
        }
        self.last_sent_at = std::time::Instant::now();
        self.last_sent_len = self.accumulated.len();

        let plain = format!("{} ...", self.accumulated);
        let html = format!("{} ▍", crate::utils::html::html_escape(&self.accumulated));
        self.reporter.report(&plain, &html).await;
    }

    pub fn accumulated(&self) -> &str {
        &self.accumulated
    }
}
