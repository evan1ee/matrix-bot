//! What the bot remembers about where shared objects are. Never their content.

use chrono::{DateTime, Duration, Utc};

use super::ObjectKind;

/// How long an answer from an incomplete scan is good enough.
const INCOMPLETE_SCAN_LASTS: Duration = Duration::hours(1);

/// The message that started a list or ledger, and the room it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedRoot {
    pub room_id: String,
    pub root_event_id: String,
    pub kind: ObjectKind,
    /// The root's `origin_server_ts`, in milliseconds.
    pub created_ts: i64,
}

/// What is known about a room's history. The default is a room never scanned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanState {
    /// When the last scan started. Not when it ended: messages missed while it
    /// ran must still count as missed after it.
    pub scanned_at: Option<DateTime<Utc>>,
    /// Whether that scan reached the start of the room.
    pub complete: bool,
    /// When the bot last missed messages.
    pub gap_at: Option<DateTime<Utc>>,
}

impl ScanState {
    /// Whether the room's history must be read before its index can be trusted.
    pub fn needs_scan(&self, now: DateTime<Utc>) -> bool {
        let Some(scanned_at) = self.scanned_at else {
            return true;
        };
        self.gap_at.is_some_and(|gap_at| gap_at >= scanned_at)
            || (!self.complete && now - scanned_at > INCOMPLETE_SCAN_LASTS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::minutes(minute)
    }

    fn scanned(complete: bool, gap_at: Option<DateTime<Utc>>) -> ScanState {
        ScanState {
            scanned_at: Some(at(100)),
            complete,
            gap_at,
        }
    }

    #[test]
    fn a_room_never_scanned_needs_a_scan() {
        assert!(ScanState::default().needs_scan(at(0)));
        let only_a_gap = ScanState {
            gap_at: Some(at(5)),
            ..ScanState::default()
        };
        assert!(only_a_gap.needs_scan(at(6)));
    }

    #[test]
    fn a_complete_scan_lasts_until_messages_are_missed() {
        assert!(!scanned(true, None).needs_scan(at(1_000_000)));
        assert!(!scanned(true, Some(at(99))).needs_scan(at(101)));
        // The scan may have read past the gap already, or not: it cannot tell.
        assert!(scanned(true, Some(at(100))).needs_scan(at(101)));
        assert!(scanned(true, Some(at(101))).needs_scan(at(102)));
    }

    #[test]
    fn an_incomplete_scan_lasts_an_hour() {
        assert!(!scanned(false, None).needs_scan(at(101)));
        assert!(!scanned(false, None).needs_scan(at(160)));
        assert!(scanned(false, None).needs_scan(at(160) + Duration::microseconds(1)));
        assert!(scanned(false, Some(at(101))).needs_scan(at(102)));
    }
}
