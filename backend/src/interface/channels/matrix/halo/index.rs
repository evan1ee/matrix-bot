//! Keeps the index of shared lists and ledgers up to date while the bot syncs.
//! The index can always be rebuilt from the rooms, so a database error here is
//! logged and never holds up a message.

use chrono::{DateTime, Utc};
use matrix_sdk::sync::RoomUpdates;
use serde::Deserialize;
use tracing::warn;

use super::root_kind;
use crate::application::shared_objects::SharedObjectService;
use crate::application::AppError;
use crate::domain::shared_objects::IndexedRoot;

/// The list or ledger this event creates, if it creates one.
pub(super) fn indexed_root(room_id: &str, event_json: &str) -> Option<IndexedRoot> {
    #[derive(Deserialize)]
    struct Origin {
        event_id: String,
        origin_server_ts: i64,
    }
    let kind = root_kind(event_json)?;
    let origin: Origin = serde_json::from_str(event_json).ok()?;
    Some(IndexedRoot {
        room_id: room_id.to_owned(),
        root_event_id: origin.event_id,
        kind,
        created_ts: origin.origin_server_ts,
    })
}

/// Remembers a list or ledger that was just shared.
pub async fn record(shared: &SharedObjectService, room_id: &str, event_json: &str) {
    if let Some(root) = indexed_root(room_id, event_json) {
        log_failure(room_id, "record", shared.record_root(&root).await);
    }
}

/// Notes the rooms where a sync may have passed over a list or ledger, and
/// forgets the rooms the bot has left.
pub async fn follow_sync(shared: &SharedObjectService, rooms: &RoomUpdates, now: DateTime<Utc>) {
    for (room_id, update) in &rooms.joined {
        let timeline = &update.timeline;
        if timeline.limited || timeline.events.iter().any(|event| event.kind.is_utd()) {
            let marked = shared.mark_gap(room_id.as_str(), now).await;
            log_failure(room_id.as_str(), "mark_gap", marked);
        }
    }
    for room_id in rooms.left.keys() {
        let forgotten = shared.forget_room(room_id.as_str()).await;
        log_failure(room_id.as_str(), "forget_room", forgotten);
    }
}

fn log_failure(room_id: &str, operation: &'static str, result: Result<(), AppError>) {
    if let Err(err) = result {
        warn!(room_id, operation, error = %err, "Could not update the index of shared objects");
    }
}

#[cfg(test)]
mod tests;
