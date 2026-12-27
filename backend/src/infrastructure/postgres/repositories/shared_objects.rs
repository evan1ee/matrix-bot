//! `shared_objects` and `shared_object_rooms`: which rooms hold Halo lists and
//! ledgers, and whether a room's history must be read again to find them.
//!
//! Rows belong to a room, not to an account, so nothing here checks who asks.
//! Callers pass only rooms that the person asking is in now.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;

use crate::domain::shared_objects::{IndexedRoot, ObjectKind, ScanState};

struct IndexedRootRow {
    room_id: String,
    root_event_id: String,
    kind: String,
    created_ts: i64,
}

impl TryFrom<IndexedRootRow> for IndexedRoot {
    type Error = sqlx::Error;

    fn try_from(row: IndexedRootRow) -> Result<Self, Self::Error> {
        let kind = ObjectKind::from_name(&row.kind).ok_or_else(|| {
            sqlx::Error::Decode(format!("unknown shared object kind {:?}", row.kind).into())
        })?;
        Ok(Self {
            room_id: row.room_id,
            root_event_id: row.root_event_id,
            kind,
            created_ts: row.created_ts,
        })
    }
}

struct ScanStateRow {
    scanned_at: Option<DateTime<Utc>>,
    complete: bool,
    gap_at: Option<DateTime<Utc>>,
}

impl From<ScanStateRow> for ScanState {
    fn from(row: ScanStateRow) -> Self {
        Self {
            scanned_at: row.scanned_at,
            complete: row.complete,
            gap_at: row.gap_at,
        }
    }
}

/// Remembers a list or ledger. An event never changes, so one that is already
/// known, because both a sync and a scan saw it, is left as it is.
pub async fn record_root(conn: impl PgExecutor<'_>, root: &IndexedRoot) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO shared_objects (room_id, root_event_id, kind, created_ts) \
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        root.room_id,
        root.root_event_id,
        root.kind.as_str(),
        root.created_ts
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The newest `limit` lists and ledgers in `room_ids`, newest first.
pub async fn roots(
    conn: impl PgExecutor<'_>,
    room_ids: &[String],
    limit: i64,
) -> Result<Vec<IndexedRoot>, sqlx::Error> {
    sqlx::query_as!(
        IndexedRootRow,
        "SELECT room_id, root_event_id, kind, created_ts FROM shared_objects \
         WHERE room_id = ANY($1) \
         ORDER BY created_ts DESC, room_id, root_event_id LIMIT $2",
        room_ids,
        limit
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(IndexedRoot::try_from)
    .collect()
}

/// Forgets one list or ledger, because its root was deleted in the room.
pub async fn forget_root(
    conn: impl PgExecutor<'_>,
    room_id: &str,
    root_event_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM shared_objects WHERE room_id = $1 AND root_event_id = $2",
        room_id,
        root_event_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Forgets a room the bot left: its lists and ledgers, and that it was scanned.
/// One statement, so a room is never "scanned" with its index already gone.
pub async fn forget_room(conn: impl PgExecutor<'_>, room_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH forgotten AS (DELETE FROM shared_objects WHERE room_id = $1) \
         DELETE FROM shared_object_rooms WHERE room_id = $1",
        room_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// What is known about the room's history; the default for an unknown room.
pub async fn scan_state(
    conn: impl PgExecutor<'_>,
    room_id: &str,
) -> Result<ScanState, sqlx::Error> {
    let row = sqlx::query_as!(
        ScanStateRow,
        "SELECT scanned_at, complete, gap_at FROM shared_object_rooms WHERE room_id = $1",
        room_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(ScanState::from).unwrap_or_default())
}

/// Records a scan that began at `started_at`. Of two overlapping scans the one
/// that started last counts, whichever ends last. `gap_at` is left alone.
pub async fn finish_scan(
    conn: impl PgExecutor<'_>,
    room_id: &str,
    started_at: DateTime<Utc>,
    complete: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO shared_object_rooms AS known (room_id, scanned_at, complete) \
         VALUES ($1, $2, $3) \
         ON CONFLICT (room_id) DO UPDATE \
         SET scanned_at = excluded.scanned_at, complete = excluded.complete \
         WHERE known.scanned_at IS NULL OR known.scanned_at <= excluded.scanned_at",
        room_id,
        started_at,
        complete
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Records that messages of the room were missed at `at`. The latest gap wins.
pub async fn mark_gap(
    conn: impl PgExecutor<'_>,
    room_id: &str,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    // GREATEST ignores NULL, so the first gap of a scanned room is kept too.
    sqlx::query!(
        "INSERT INTO shared_object_rooms AS known (room_id, gap_at) VALUES ($1, $2) \
         ON CONFLICT (room_id) DO UPDATE \
         SET gap_at = GREATEST(known.gap_at, excluded.gap_at)",
        room_id,
        at
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::time::now_at_storage_precision;
    use chrono::Duration;

    async fn pool() -> sqlx::PgPool {
        let pool = crate::db::pool::test_pool().await;
        crate::db::migrate::run_migrations_unlocked(&pool).await;
        pool
    }

    fn root(room_id: &str, root_event_id: &str, kind: ObjectKind, created_ts: i64) -> IndexedRoot {
        IndexedRoot {
            room_id: room_id.to_owned(),
            root_event_id: root_event_id.to_owned(),
            kind,
            created_ts,
        }
    }

    async fn recorded(pool: &sqlx::PgPool, roots: &[IndexedRoot]) {
        for root in roots {
            record_root(pool, root).await.unwrap();
        }
    }

    async fn ids(pool: &sqlx::PgPool, room_ids: &[&str], limit: i64) -> Vec<String> {
        let room_ids: Vec<String> = room_ids.iter().map(|id| id.to_string()).collect();
        roots(pool, &room_ids, limit)
            .await
            .unwrap()
            .into_iter()
            .map(|root| root.root_event_id)
            .collect()
    }

    #[tokio::test]
    async fn both_kinds_come_back_as_recorded() {
        let pool = pool().await;
        let list = root("!a:x", "$list", ObjectKind::List, 1_700_000_000_001);
        let ledger = root("!a:x", "$ledger", ObjectKind::Ledger, 1_700_000_000_000);
        recorded(&pool, &[list.clone(), ledger.clone()]).await;

        let found = roots(&pool, &["!a:x".to_owned()], 10).await.unwrap();

        assert_eq!(found, [list, ledger]);
    }

    #[tokio::test]
    async fn recording_a_root_twice_keeps_one() {
        let pool = pool().await;
        let list = root("!a:x", "$1", ObjectKind::List, 5);
        recorded(&pool, &[list.clone(), list.clone()]).await;

        assert_eq!(
            roots(&pool, &["!a:x".to_owned()], 10).await.unwrap(),
            [list]
        );
    }

    #[tokio::test]
    async fn only_the_rooms_asked_for_are_searched() {
        let pool = pool().await;
        recorded(
            &pool,
            &[
                root("!a:x", "$a", ObjectKind::List, 1),
                root("!b:x", "$b", ObjectKind::List, 2),
                root("!c:x", "$c", ObjectKind::List, 3),
            ],
        )
        .await;

        assert_eq!(ids(&pool, &["!a:x", "!b:x"], 10).await, ["$b", "$a"]);
        assert!(ids(&pool, &["!other:x"], 10).await.is_empty());
        assert!(ids(&pool, &[], 10).await.is_empty());
    }

    #[tokio::test]
    async fn the_limit_keeps_the_newest_across_rooms() {
        let pool = pool().await;
        recorded(
            &pool,
            &[
                root("!a:x", "$old", ObjectKind::List, 1),
                root("!b:x", "$new", ObjectKind::Ledger, 9),
                // Same moment: ordered by id, so the cut is always the same one.
                root("!a:x", "$tie2", ObjectKind::List, 5),
                root("!a:x", "$tie1", ObjectKind::List, 5),
            ],
        )
        .await;

        assert_eq!(ids(&pool, &["!a:x", "!b:x"], 2).await, ["$new", "$tie1"]);
    }

    #[tokio::test]
    async fn forgetting_a_root_leaves_the_others() {
        let pool = pool().await;
        recorded(
            &pool,
            &[
                root("!a:x", "$1", ObjectKind::List, 1),
                root("!a:x", "$2", ObjectKind::List, 2),
                root("!b:x", "$1", ObjectKind::List, 3),
            ],
        )
        .await;

        forget_root(&pool, "!a:x", "$1").await.unwrap();
        forget_root(&pool, "!a:x", "$unknown").await.unwrap();

        assert_eq!(ids(&pool, &["!a:x", "!b:x"], 10).await, ["$1", "$2"]);
        assert_eq!(ids(&pool, &["!a:x"], 10).await, ["$2"]);
    }

    #[tokio::test]
    async fn forgetting_a_room_forgets_its_scan_too() {
        let pool = pool().await;
        let now = now_at_storage_precision();
        for room in ["!a:x", "!b:x"] {
            recorded(&pool, &[root(room, "$1", ObjectKind::List, 1)]).await;
            finish_scan(&pool, room, now, true).await.unwrap();
        }

        forget_room(&pool, "!a:x").await.unwrap();

        assert!(ids(&pool, &["!a:x"], 10).await.is_empty());
        let forgotten = scan_state(&pool, "!a:x").await.unwrap();
        assert_eq!(forgotten, ScanState::default());
        assert_eq!(ids(&pool, &["!b:x"], 10).await, ["$1"]);
        assert!(scan_state(&pool, "!b:x").await.unwrap().complete);
    }

    #[tokio::test]
    async fn a_finished_scan_is_remembered() {
        let pool = pool().await;
        let now = now_at_storage_precision();
        assert!(scan_state(&pool, "!a:x").await.unwrap().needs_scan(now));

        finish_scan(&pool, "!a:x", now, true).await.unwrap();

        let state = scan_state(&pool, "!a:x").await.unwrap();
        let expected = ScanState {
            scanned_at: Some(now),
            complete: true,
            gap_at: None,
        };
        assert_eq!(state, expected);
        assert!(!state.needs_scan(now));
    }

    #[tokio::test]
    async fn a_gap_during_a_scan_is_not_lost() {
        let pool = pool().await;
        let started = now_at_storage_precision();
        let gap = started + Duration::seconds(3);
        for (room, scanned_before) in [("!new:x", false), ("!known:x", true)] {
            if scanned_before {
                let earlier = started - Duration::days(1);
                finish_scan(&pool, room, earlier, true).await.unwrap();
            }
            mark_gap(&pool, room, gap).await.unwrap();
            finish_scan(&pool, room, started, true).await.unwrap();

            let state = scan_state(&pool, room).await.unwrap();
            assert_eq!(state.scanned_at, Some(started), "{room}");
            assert_eq!(state.gap_at, Some(gap), "{room}");
            assert!(state.needs_scan(gap), "{room}");
        }
    }

    #[tokio::test]
    async fn a_scan_started_after_a_gap_covers_it() {
        let pool = pool().await;
        let gap = now_at_storage_precision();
        mark_gap(&pool, "!a:x", gap).await.unwrap();
        let started = gap + Duration::seconds(1);
        finish_scan(&pool, "!a:x", started, true).await.unwrap();

        assert!(!scan_state(&pool, "!a:x").await.unwrap().needs_scan(started));
    }

    #[tokio::test]
    async fn an_older_scan_ending_later_does_not_replace_a_newer_one() {
        let pool = pool().await;
        let older = now_at_storage_precision();
        let newer = older + Duration::seconds(5);
        finish_scan(&pool, "!a:x", newer, false).await.unwrap();
        finish_scan(&pool, "!a:x", older, true).await.unwrap();

        let state = scan_state(&pool, "!a:x").await.unwrap();
        assert_eq!((state.scanned_at, state.complete), (Some(newer), false));
    }

    #[tokio::test]
    async fn the_latest_gap_wins_and_keeps_the_scan() {
        let pool = pool().await;
        let scanned = now_at_storage_precision();
        let later = scanned + Duration::seconds(9);
        finish_scan(&pool, "!a:x", scanned, true).await.unwrap();
        mark_gap(&pool, "!a:x", later).await.unwrap();
        mark_gap(&pool, "!a:x", scanned).await.unwrap();

        let expected = ScanState {
            scanned_at: Some(scanned),
            complete: true,
            gap_at: Some(later),
        };
        assert_eq!(scan_state(&pool, "!a:x").await.unwrap(), expected);
    }

    #[tokio::test]
    async fn the_schema_refuses_an_unknown_kind() {
        let pool = pool().await;
        let refused = sqlx::query!(
            "INSERT INTO shared_objects (room_id, root_event_id, kind, created_ts) \
             VALUES ('!a:x', '$1', 'poll', 1)"
        )
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(refused.into_database_error().unwrap().is_check_violation());
    }
}
