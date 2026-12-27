//! What a room shows while the bot works on an answer: a typing notice, then,
//! if the answer takes a while, a placeholder that is edited into it.

mod task;
#[cfg(test)]
mod tests;
mod throttle;
mod typing;

use std::sync::Arc;
use std::time::Duration;

use matrix_sdk::ruma::{EventId, OwnedEventId};
use matrix_sdk::Room;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tracing::error;

pub use task::Finished;
use task::{Finish, StageSink, StageText};
pub use throttle::StreamThrottler;
pub use typing::TypingGuard;

/// How long an answer may take before a placeholder is posted. An answer that
/// replaces one is an edited message, and clients label it so.
pub const PLACEHOLDER_DELAY: Duration = Duration::from_secs(5);

/// Lightweight handle that allows worker subsystems (like AI tool execution)
/// to publish interim stage progress into the in-place status message.
#[derive(Clone, Default)]
pub struct StageReporter {
    latest: Option<watch::Sender<Option<StageText>>>,
    /// The message the person sent. What a turn creates is recorded against it,
    /// because a quick answer has no placeholder to record against.
    asked_in: Option<OwnedEventId>,
    /// The streaming buffer behind `ProgressSink::push_delta`. Shared by clones
    /// so every holder of this reporter feeds the same edit cadence.
    stream: Arc<tokio::sync::Mutex<Option<StreamThrottler>>>,
    /// Counts `report` calls, so a test can prove an operation sent no edit.
    #[cfg(test)]
    reports: Arc<std::sync::atomic::AtomicUsize>,
}

impl std::fmt::Debug for StageReporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageReporter")
            .field("asked_in", &self.asked_in)
            .finish_non_exhaustive()
    }
}

impl StageReporter {
    pub fn noop() -> Self {
        Self::default()
    }

    /// Makes `plain_text` the newest progress. It is shown only if the
    /// placeholder is, or once it is.
    pub async fn report(&self, plain_text: &str, html_text: &str) {
        #[cfg(test)]
        self.reports
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(latest) = &self.latest {
            latest.send_replace(Some(StageText::new(plain_text, html_text)));
        }
    }

    pub async fn report_stage(&self, text: &str) {
        let html = format!("⏳ <i>{}</i>", crate::utils::html::html_escape(text));
        self.report(text, &html).await;
    }

    pub async fn report_tool_call(&self, tool_name: &str) {
        let label = tool_to_stage_label(tool_name);
        self.report_stage(label).await;
    }

    /// Creates a throttled streaming buffer for in-place token replacement.
    pub fn throttler(&self) -> StreamThrottler {
        // A clone with its own empty buffer: the throttler must not hold the
        // buffer that holds it (an `Arc` cycle that would never be freed).
        StreamThrottler::new(Self {
            stream: Arc::default(),
            ..self.clone()
        })
    }
}

#[async_trait::async_trait]
impl crate::llm::progress::ProgressSink for StageReporter {
    async fn report_stage(&self, text: &str) {
        StageReporter::report_stage(self, text).await;
    }

    async fn report_tool_call(&self, tool_name: &str) {
        StageReporter::report_tool_call(self, tool_name).await;
    }

    async fn push_delta(&self, delta: &str) {
        let mut stream = self.stream.lock().await;
        stream
            .get_or_insert_with(|| self.throttler())
            .push_delta(delta)
            .await;
    }

    /// Marks the end of one streamed reply. Matrix discards the buffer without
    /// sending it: the next stage or the final reply replaces the message anyway,
    /// and an extra edit would cost a homeserver request per streamed round.
    async fn flush(&self) {
        self.stream.lock().await.take();
    }

    /// Drops the segment like `flush`, sending nothing: the fallback's text
    /// starts a fresh buffer and replaces the partial one on its next edit.
    async fn retract_segment(&self) {
        self.stream.lock().await.take();
    }

    /// The person's own message, not the placeholder: see `asked_in`.
    fn message_ref(&self) -> Option<String> {
        self.asked_in.as_ref().map(|id| id.to_string())
    }
}

/// The message a turn shows in a Matrix room: at most one placeholder, edited
/// as the work advances and finally replaced by the answer, or just the answer
/// if it is ready before the placeholder is due.
///
/// Dropping it unfinished stops the turn's updates.
pub struct StageIndicator {
    latest: watch::Sender<Option<StageText>>,
    finish: Option<oneshot::Sender<Finish>>,
    asked_in: OwnedEventId,
    task: JoinHandle<()>,
}

impl StageIndicator {
    /// Posts the placeholder at once, for work that is known to be slow.
    /// `asked_in` is the message being answered.
    pub fn start(room: &Room, asked_in: &EventId, plain: &str, html: &str) -> Self {
        Self::start_after(room, asked_in, Duration::ZERO, plain, html)
    }

    /// Posts the placeholder only if the answer takes longer than `delay`.
    pub fn start_after(
        room: &Room,
        asked_in: &EventId,
        delay: Duration,
        plain: &str,
        html: &str,
    ) -> Self {
        Self::with_sink(room.clone(), asked_in, delay, StageText::new(plain, html))
    }

    fn with_sink(
        sink: impl StageSink,
        asked_in: &EventId,
        delay: Duration,
        first: StageText,
    ) -> Self {
        let (latest, progress) = watch::channel(None);
        let (finish, finished) = oneshot::channel();
        Self {
            latest,
            finish: Some(finish),
            asked_in: asked_in.to_owned(),
            task: tokio::spawn(task::run(sink, delay, first, progress, finished)),
        }
    }

    /// Produces a cloneable reporter handle for subroutines.
    pub fn reporter(&self) -> StageReporter {
        StageReporter {
            latest: Some(self.latest.clone()),
            asked_in: Some(self.asked_in.clone()),
            ..StageReporter::default()
        }
    }

    /// Shows the answer: over the placeholder if there is one, else as a new
    /// message. Waits for a send already in flight.
    pub async fn finish_with_reply(mut self, plain_text: &str, html_reply: &str) -> Finished {
        let (done, outcome) = oneshot::channel();
        let text = StageText::new(plain_text, html_reply);
        if let Some(finish) = self.finish.take() {
            // A closed channel shows up as a missing outcome just below.
            let _ = finish.send(Finish { text, done });
        }
        outcome.await.unwrap_or_else(|_| {
            error!("A turn's message task ended before its answer was sent");
            Finished::default()
        })
    }

    /// Shows an error where the answer would have been.
    pub async fn cancel_with_error(self, plain_error: &str, html_error: &str) {
        self.finish_with_reply(plain_error, html_error).await;
    }
}

impl Drop for StageIndicator {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Maps function call tool names to friendly localized stage labels.
pub fn tool_to_stage_label(tool_name: &str) -> &'static str {
    match tool_name {
        "record_finance_entry" | "create_recurring_bill" => "⚡ 正在记录支出...",
        "set_reminder" | "create_reminder" => "⚡ 正在设定提醒...",
        "add_todo" | "complete_todo" => "⚡ 正在更新待办事项...",
        "list_shared_objects" | "get_shared_object" => "🤝 正在读取共享清单...",
        "add_shared_list_item"
        | "check_shared_list_item"
        | "add_shared_expense"
        | "undo_shared_change" => "🤝 正在更新共享清单...",
        "search_web" => "🌐 正在联网搜索验证...",
        "log_habit" => "🔥 正在打卡记录习惯...",
        "log_footprint" => "📍 正在记录足迹...",
        "create_bookmark" => "🔖 正在保存书签...",
        _ => "⚡ 正在执行操作...",
    }
}
