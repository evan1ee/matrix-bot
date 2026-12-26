use std::sync::Mutex;

use matrix_sdk::ruma::events::room::message::{ReplacementMetadata, RoomMessageEventContent};
use matrix_sdk::ruma::{event_id, EventId};
use tokio::time::{advance, sleep};

use super::*;
use crate::llm::progress::ProgressSink;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sent {
    Post(String),
    Edit(String, String),
}

/// Records what would reach the room, in order.
#[derive(Clone, Default)]
struct Recorder {
    sent: Arc<Mutex<Vec<Sent>>>,
    /// How long one send takes.
    latency: Duration,
    /// The first post fails.
    first_post_fails: bool,
}

impl Recorder {
    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    fn record(&self, sent: Sent) -> usize {
        let mut all = self.sent.lock().unwrap();
        all.push(sent);
        all.len()
    }
}

#[async_trait::async_trait]
impl StageSink for Recorder {
    async fn post(&self, text: &StageText) -> Option<OwnedEventId> {
        let n = self.record(Sent::Post(text.plain.clone()));
        sleep(self.latency).await;
        if self.first_post_fails && n == 1 {
            return None;
        }
        Some(EventId::parse(format!("$post{n}")).unwrap())
    }

    async fn edit(&self, target: &EventId, text: &StageText) -> Option<OwnedEventId> {
        let n = self.record(Sent::Edit(target.to_string(), text.plain.clone()));
        sleep(self.latency).await;
        Some(EventId::parse(format!("$edit{n}")).unwrap())
    }
}

fn post(text: &str) -> Sent {
    Sent::Post(text.into())
}

fn edit(target: &str, text: &str) -> Sent {
    Sent::Edit(target.into(), text.into())
}

fn indicator(room: &Recorder) -> StageIndicator {
    StageIndicator::with_sink(
        room.clone(),
        event_id!("$question"),
        PLACEHOLDER_DELAY,
        StageText::new("Thinking", "Thinking"),
    )
}

fn id(raw: &str) -> Option<OwnedEventId> {
    Some(EventId::parse(raw).unwrap())
}

#[tokio::test(start_paused = true)]
async fn a_quick_answer_is_one_message_that_was_never_edited() {
    let room = Recorder::default();
    let stage = indicator(&room);
    sleep(Duration::from_secs(2)).await;

    let finished = stage.finish_with_reply("Answer", "Answer").await;

    assert_eq!(room.sent(), [post("Answer")]);
    assert_eq!(finished.sent, id("$post1"));
    assert_eq!(finished.placeholder, None);
    sleep(Duration::from_secs(60)).await;
    assert_eq!(room.sent().len(), 1, "no late placeholder");
}

#[tokio::test(start_paused = true)]
async fn a_slow_answer_replaces_its_placeholder() {
    let room = Recorder::default();
    let stage = indicator(&room);
    sleep(Duration::from_secs(20)).await;

    let finished = stage.finish_with_reply("Answer", "Answer").await;

    assert_eq!(room.sent(), [post("Thinking"), edit("$post1", "Answer")]);
    assert_eq!(finished.sent, id("$edit2"));
    assert_eq!(finished.placeholder, id("$post1"));
}

#[tokio::test(start_paused = true)]
async fn early_progress_is_not_sent_but_shows_in_the_placeholder() {
    let room = Recorder::default();
    let stage = indicator(&room);
    let reporter = stage.reporter();
    sleep(Duration::from_secs(1)).await;
    reporter.report("Searching", "Searching").await;
    sleep(Duration::from_secs(1)).await;
    reporter.report("Reading", "Reading").await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(room.sent(), []);

    sleep(Duration::from_secs(3)).await;
    assert_eq!(room.sent(), [post("Reading")]);

    reporter.report("Writing", "Writing").await;
    sleep(Duration::from_millis(10)).await;
    assert_eq!(room.sent(), [post("Reading"), edit("$post1", "Writing")]);
}

/// The answer lands while the placeholder is on its way: it must wait and
/// replace it, not appear as a second message.
#[tokio::test(start_paused = true)]
async fn an_answer_during_the_placeholder_send_replaces_it() {
    let room = Recorder {
        latency: Duration::from_secs(3),
        ..Recorder::default()
    };
    let stage = indicator(&room);
    sleep(Duration::from_secs(6)).await;
    assert_eq!(room.sent(), [post("Thinking")], "still in flight");

    let finished = stage.finish_with_reply("Answer", "Answer").await;

    assert_eq!(room.sent(), [post("Thinking"), edit("$post1", "Answer")]);
    assert_eq!(finished.placeholder, id("$post1"));
}

/// Both are ready in the same instant: the answer wins and stays unedited.
#[tokio::test(start_paused = true)]
async fn an_answer_at_the_deadline_needs_no_placeholder() {
    let room = Recorder::default();
    let stage = indicator(&room);
    tokio::task::yield_now().await;
    let answer = stage.finish_with_reply("Answer", "Answer");
    tokio::pin!(answer);
    // Hands the answer over without letting the task run, then lets the
    // deadline pass, so the task wakes to both at once.
    assert!(futures_util::poll!(answer.as_mut()).is_pending());
    advance(PLACEHOLDER_DELAY).await;
    answer.await;

    assert_eq!(room.sent(), [post("Answer")]);
}

#[tokio::test(start_paused = true)]
async fn progress_that_arrives_during_a_send_collapses_into_the_newest() {
    let room = Recorder {
        latency: Duration::from_secs(1),
        ..Recorder::default()
    };
    let stage = indicator(&room);
    let reporter = stage.reporter();
    sleep(Duration::from_millis(5_500)).await;
    for text in ["one", "two", "three"] {
        reporter.report(text, text).await;
    }
    sleep(Duration::from_secs(5)).await;

    assert_eq!(room.sent(), [post("Thinking"), edit("$post1", "three")]);
}

#[tokio::test(start_paused = true)]
async fn a_quick_failure_is_one_message() {
    let room = Recorder::default();
    let stage = indicator(&room);
    sleep(Duration::from_secs(1)).await;
    stage.cancel_with_error("Failed", "Failed").await;
    assert_eq!(room.sent(), [post("Failed")]);
}

#[tokio::test(start_paused = true)]
async fn a_placeholder_that_failed_does_not_lose_the_answer() {
    let room = Recorder {
        first_post_fails: true,
        ..Recorder::default()
    };
    let stage = indicator(&room);
    let reporter = stage.reporter();
    sleep(Duration::from_secs(6)).await;
    reporter.report("Reading", "Reading").await;
    sleep(Duration::from_secs(1)).await;

    let finished = stage.finish_with_reply("Answer", "Answer").await;

    assert_eq!(room.sent(), [post("Thinking"), post("Answer")]);
    assert_eq!(finished.sent, id("$post2"));
    assert_eq!(finished.placeholder, None);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_turn_posts_nothing_later() {
    let room = Recorder::default();
    let stage = indicator(&room);
    let reporter = stage.reporter();
    sleep(Duration::from_secs(1)).await;
    drop(stage);
    reporter.report("Reading", "Reading").await;
    sleep(Duration::from_secs(60)).await;
    assert_eq!(room.sent(), []);
}

#[tokio::test(start_paused = true)]
async fn slow_work_can_post_its_placeholder_at_once() {
    let room = Recorder::default();
    let stage = StageIndicator::with_sink(
        room.clone(),
        event_id!("$voice"),
        Duration::ZERO,
        StageText::new("Listening", "Listening"),
    );
    sleep(Duration::from_millis(10)).await;
    assert_eq!(room.sent(), [post("Listening")]);
    stage.finish_with_reply("Answer", "Answer").await;
    assert_eq!(room.sent().last(), Some(&edit("$post1", "Answer")));
}

#[tokio::test(start_paused = true)]
async fn what_a_turn_creates_is_recorded_against_the_question() {
    let stage = indicator(&Recorder::default());
    assert_eq!(stage.reporter().message_ref().as_deref(), Some("$question"));
    assert_eq!(StageReporter::noop().message_ref(), None);
}

#[test]
fn test_tool_to_stage_label_mappings() {
    assert_eq!(
        tool_to_stage_label("record_finance_entry"),
        "⚡ 正在记录支出..."
    );
    assert_eq!(tool_to_stage_label("set_reminder"), "⚡ 正在设定提醒...");
    assert_eq!(tool_to_stage_label("search_web"), "🌐 正在联网搜索验证...");
    assert_eq!(tool_to_stage_label("add_todo"), "⚡ 正在更新待办事项...");
    assert_eq!(tool_to_stage_label("unknown_tool"), "⚡ 正在执行操作...");
}

#[test]
fn test_stage_replacement_content_construction() {
    let target_id = EventId::parse("$stage_event:example.org").unwrap();
    let metadata = ReplacementMetadata::new(target_id.clone(), None);
    let content = RoomMessageEventContent::text_html("Listening...", "<i>Listening...</i>")
        .make_replacement(metadata);

    assert!(content.relates_to.is_some());
}

#[tokio::test]
async fn flush_ends_a_streamed_reply_without_sending_an_edit() {
    let reporter = StageReporter::noop();
    reporter.push_delta("Hello").await;
    reporter.flush().await;
    assert_eq!(
        reporter.reports.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert!(reporter.stream.lock().await.is_none());
}

#[tokio::test]
async fn the_reporter_streams_through_the_progress_sink_and_starts_fresh_after_a_flush() {
    let reporter = StageReporter::noop();
    let sink: &dyn ProgressSink = &reporter;
    sink.push_delta("Hello").await;
    assert_eq!(
        reporter
            .stream
            .lock()
            .await
            .as_ref()
            .map(|t| t.accumulated().to_string()),
        Some("Hello".to_string())
    );
    sink.flush().await;
    assert!(reporter.stream.lock().await.is_none());
    assert_eq!(sink.message_ref(), None);
}

#[tokio::test]
async fn a_retracted_segment_is_not_carried_into_the_fallback_text() {
    let reporter = StageReporter::noop();
    let sink: &dyn ProgressSink = &reporter;
    sink.push_delta("partial").await;
    sink.retract_segment().await;
    sink.push_delta("Full answer").await;
    assert_eq!(
        reporter
            .stream
            .lock()
            .await
            .as_ref()
            .map(|t| t.accumulated().to_string()),
        Some("Full answer".to_string())
    );
    assert_eq!(
        reporter.reports.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[tokio::test]
async fn test_stream_throttler_accumulation() {
    let reporter = StageReporter::noop();
    let mut throttler = reporter
        .throttler()
        .with_interval(Duration::from_millis(50));
    assert_eq!(throttler.accumulated(), "");

    throttler.push_delta("Hello").await;
    throttler
        .push_delta(" world! This is a longer stream test.")
        .await;
    assert!(throttler.accumulated().contains("Hello world!"));

    throttler.flush().await;
    assert_eq!(
        throttler.accumulated(),
        "Hello world! This is a longer stream test."
    );
}
