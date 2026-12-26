//! The one task that owns a turn's message in the room.
//!
//! It alone decides between "post a placeholder, then edit it" and "post the
//! answer once", so the two can never both happen however close the answer
//! lands to the deadline, and no lock is held while a send is in flight.

use std::time::Duration;

use matrix_sdk::ruma::events::room::message::{ReplacementMetadata, RoomMessageEventContent};
use matrix_sdk::ruma::{EventId, OwnedEventId};
use matrix_sdk::Room;
use tokio::sync::{oneshot, watch};
use tracing::warn;

/// A message in the two forms Matrix sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StageText {
    pub plain: String,
    pub html: String,
}

impl StageText {
    pub fn new(plain: &str, html: &str) -> Self {
        Self {
            plain: plain.to_owned(),
            html: html.to_owned(),
        }
    }
}

/// Sends the turn's message: a room, or a recorder in tests.
#[async_trait::async_trait]
pub(crate) trait StageSink: Send + Sync + 'static {
    /// Sends a new message.
    async fn post(&self, text: &StageText) -> Option<OwnedEventId>;
    /// Replaces `target` (`m.replace`); returns the id of the edit event.
    async fn edit(&self, target: &EventId, text: &StageText) -> Option<OwnedEventId>;
}

impl StageText {
    fn content(&self) -> RoomMessageEventContent {
        RoomMessageEventContent::text_html(&self.plain, &self.html)
    }
}

#[async_trait::async_trait]
impl StageSink for Room {
    async fn post(&self, text: &StageText) -> Option<OwnedEventId> {
        send(self, text.content(), "post").await
    }

    async fn edit(&self, target: &EventId, text: &StageText) -> Option<OwnedEventId> {
        let metadata = ReplacementMetadata::new(target.to_owned(), None);
        send(self, text.content().make_replacement(metadata), "edit").await
    }
}

async fn send(
    room: &Room,
    content: RoomMessageEventContent,
    operation: &'static str,
) -> Option<OwnedEventId> {
    match room.send(content).await {
        Ok(sent) => Some(sent.response.event_id),
        Err(err) => {
            warn!(room_id = %room.room_id(), operation, error = ?err, "Could not send a turn's message");
            None
        }
    }
}

/// Which messages a finished turn left in the room.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Finished {
    /// The event that carries the answer: a new message or an edit.
    pub sent: Option<OwnedEventId>,
    /// The placeholder the answer replaced, if one was posted.
    pub placeholder: Option<OwnedEventId>,
}

pub(super) struct Finish {
    pub text: StageText,
    pub done: oneshot::Sender<Finished>,
}

/// Runs until the answer is sent, or the turn is dropped (`finish` closes).
///
/// `latest` holds the newest progress text. It is shown only once the
/// placeholder exists; texts that arrive while a send is in flight collapse
/// into the last one.
pub(super) async fn run(
    sink: impl StageSink,
    delay: Duration,
    first: StageText,
    mut latest: watch::Receiver<Option<StageText>>,
    mut finish: oneshot::Receiver<Finish>,
) {
    let mut placeholder: Option<OwnedEventId> = None;
    let mut attempted = false;
    let deadline = tokio::time::sleep(delay);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            // The answer goes first: one that is ready at the deadline needs
            // no placeholder.
            biased;
            finished = &mut finish => {
                let Ok(Finish { text, done }) = finished else {
                    return;
                };
                let sent = match &placeholder {
                    Some(target) => sink.edit(target, &text).await,
                    None => sink.post(&text).await,
                };
                // Nobody waiting any more: the answer is in the room anyway.
                let _ = done.send(Finished { sent, placeholder });
                return;
            }
            () = &mut deadline, if !attempted => {
                attempted = true;
                let text = latest.borrow_and_update().clone();
                placeholder = sink.post(text.as_ref().unwrap_or(&first)).await;
            }
            Ok(()) = latest.changed(), if attempted => {
                let text = latest.borrow_and_update().clone();
                if let (Some(target), Some(text)) = (&placeholder, text) {
                    sink.edit(target, &text).await;
                }
            }
        }
    }
}
