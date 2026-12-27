//! `shared_object_writes`: what the bot added to Halo's lists and ledgers for
//! an account. Never a text, an amount or a name.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor};

use crate::domain::accounts::AccountId;
use crate::domain::shared_objects::{LoggedWrite, WriteKind, WriteStatus};

/// A write that is about to be sent.
#[derive(Debug, Clone, Copy)]
pub struct NewWrite<'a> {
    pub room_id: &'a str,
    pub root_event_id: &'a str,
    pub op_id: &'a str,
    pub kind: WriteKind,
    pub entry_id: &'a str,
    pub fingerprint: &'a str,
    pub at: DateTime<Utc>,
}

struct WriteRow {
    id: i64,
    room_id: String,
    root_event_id: String,
    op_id: String,
    op: String,
    entry_id: String,
    status: String,
    created_at: DateTime<Utc>,
}

impl TryFrom<WriteRow> for LoggedWrite {
    type Error = sqlx::Error;

    fn try_from(row: WriteRow) -> Result<Self, Self::Error> {
        let unknown =
            |what: &str, name: &str| sqlx::Error::Decode(format!("unknown {what} {name:?}").into());
        let kind = WriteKind::from_name(&row.op).ok_or_else(|| unknown("operation", &row.op))?;
        let status = WriteStatus::from_name(&row.status)
            .ok_or_else(|| unknown("write status", &row.status))?;
        Ok(Self {
            id: row.id,
            room_id: row.room_id,
            root_event_id: row.root_event_id,
            op_id: row.op_id,
            kind,
            entry_id: row.entry_id,
            status,
            created_at: row.created_at,
        })
    }
}

/// Lets one write at a time decide whether it repeats another, per account and
/// object, until the transaction ends.
pub async fn lock(
    conn: &mut PgConnection,
    owner: &AccountId,
    root_event_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("shared_object_writes:{owner}:{root_event_id}"))
        .execute(conn)
        .await?;
    Ok(())
}

/// The newest equal write since `since` that may have taken effect: neither
/// failed nor undone.
pub async fn find_same(
    conn: impl PgExecutor<'_>,
    owner: &AccountId,
    fingerprint: &str,
    since: DateTime<Utc>,
) -> Result<Option<LoggedWrite>, sqlx::Error> {
    sqlx::query_as!(
        WriteRow,
        "SELECT id, room_id, root_event_id, op_id, op, entry_id, status, created_at \
         FROM shared_object_writes \
         WHERE owner_id = $1 AND fingerprint = $2 AND created_at >= $3 \
           AND status <> 'failed' AND undone_at IS NULL \
         ORDER BY created_at DESC, id DESC LIMIT 1",
        owner.as_uuid(),
        fingerprint,
        since
    )
    .fetch_optional(conn)
    .await?
    .map(LoggedWrite::try_from)
    .transpose()
}

/// Logs a write as pending.
pub async fn insert(
    conn: impl PgExecutor<'_>,
    owner: &AccountId,
    write: NewWrite<'_>,
) -> Result<LoggedWrite, sqlx::Error> {
    sqlx::query_as!(
        WriteRow,
        "INSERT INTO shared_object_writes \
           (owner_id, room_id, root_event_id, op_id, op, entry_id, fingerprint, status, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8) \
         RETURNING id, room_id, root_event_id, op_id, op, entry_id, status, created_at",
        owner.as_uuid(),
        write.room_id,
        write.root_event_id,
        write.op_id,
        write.kind.as_str(),
        write.entry_id,
        write.fingerprint,
        write.at
    )
    .fetch_one(conn)
    .await?
    .try_into()
}

/// The room has the write, as `event_id`.
pub async fn mark_sent(
    conn: impl PgExecutor<'_>,
    id: i64,
    event_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE shared_object_writes SET status = 'sent', event_id = $2 WHERE id = $1",
        id,
        event_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The room does not have the write.
pub async fn mark_failed(conn: impl PgExecutor<'_>, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE shared_object_writes SET status = 'failed' WHERE id = $1 AND status = 'pending'",
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The entry a write of `kind` added is no longer there.
pub async fn mark_undone(
    conn: impl PgExecutor<'_>,
    owner: &AccountId,
    root_event_id: &str,
    kind: WriteKind,
    entry_id: &str,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE shared_object_writes SET undone_at = $5 \
         WHERE owner_id = $1 AND root_event_id = $2 AND op = $3 AND entry_id = $4 \
           AND undone_at IS NULL",
        owner.as_uuid(),
        root_event_id,
        kind.as_str(),
        entry_id,
        at
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes in these rooms that have been pending since before `before`.
pub async fn interrupted(
    conn: impl PgExecutor<'_>,
    owner: &AccountId,
    room_ids: &[String],
    before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<LoggedWrite>, sqlx::Error> {
    sqlx::query_as!(
        WriteRow,
        "SELECT id, room_id, root_event_id, op_id, op, entry_id, status, created_at \
         FROM shared_object_writes \
         WHERE owner_id = $1 AND room_id = ANY($2) AND status = 'pending' AND created_at < $3 \
         ORDER BY created_at DESC, id DESC LIMIT $4",
        owner.as_uuid(),
        room_ids,
        before,
        limit
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(LoggedWrite::try_from)
    .collect()
}

/// The account's newest item or expense in these rooms that is not undone. It
/// may still be pending.
pub async fn last_addition(
    conn: impl PgExecutor<'_>,
    owner: &AccountId,
    room_ids: &[String],
    since: DateTime<Utc>,
) -> Result<Option<LoggedWrite>, sqlx::Error> {
    sqlx::query_as!(
        WriteRow,
        "SELECT id, room_id, root_event_id, op_id, op, entry_id, status, created_at \
         FROM shared_object_writes \
         WHERE owner_id = $1 AND room_id = ANY($2) AND created_at >= $3 \
           AND op IN ('item.add', 'expense.add') \
           AND status <> 'failed' AND undone_at IS NULL \
         ORDER BY created_at DESC, id DESC LIMIT 1",
        owner.as_uuid(),
        room_ids,
        since
    )
    .fetch_optional(conn)
    .await?
    .map(LoggedWrite::try_from)
    .transpose()
}

pub async fn purge(conn: impl PgExecutor<'_>, before: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let purged = sqlx::query!(
        "DELETE FROM shared_object_writes WHERE created_at < $1",
        before
    )
    .execute(conn)
    .await?;
    Ok(purged.rows_affected())
}

/// Test-only: every row as text, oldest first.
#[cfg(test)]
pub async fn dump(conn: impl PgExecutor<'_>) -> Vec<String> {
    sqlx::query_scalar!(r#"SELECT w::text AS "row!" FROM shared_object_writes w ORDER BY id"#)
        .fetch_all(conn)
        .await
        .unwrap()
}

/// Test-only: status and whether undone of every row, oldest first.
#[cfg(test)]
pub async fn outcomes(conn: impl PgExecutor<'_>) -> Vec<(String, String, bool)> {
    let rows = sqlx::query!(
        r#"SELECT op, status, undone_at IS NOT NULL AS "undone!" FROM shared_object_writes ORDER BY id"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    rows.into_iter()
        .map(|row| (row.op, row.status, row.undone))
        .collect()
}

/// Test-only: makes every write `seconds` older.
#[cfg(test)]
pub async fn age(conn: impl PgExecutor<'_>, seconds: i64) {
    sqlx::query!(
        "UPDATE shared_object_writes SET created_at = created_at - $1 * INTERVAL '1 second'",
        seconds as f64
    )
    .execute(conn)
    .await
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::time::now_at_storage_precision;
    use chrono::Duration;

    const ROOM: &str = "!a:x";

    async fn pool_with(names: &[&str]) -> (sqlx::PgPool, Vec<AccountId>) {
        let pool = crate::db::pool::test_pool().await;
        crate::db::migrate::run_migrations_unlocked(&pool).await;
        crate::db::pool::seed_accounts(&pool, names).await;
        let ids = names.iter().map(|name| AccountId::from_seed(name));
        (pool, ids.collect())
    }

    /// An item added to a list in `room_id`; `op_id` also names the entry.
    fn item<'a>(room_id: &'a str, op_id: &'a str, at: DateTime<Utc>) -> NewWrite<'a> {
        NewWrite {
            room_id,
            root_event_id: "$list",
            op_id,
            kind: WriteKind::AddItem,
            entry_id: op_id,
            fingerprint: "same",
            at,
        }
    }

    #[tokio::test]
    async fn a_write_comes_back_as_logged() {
        let (pool, owners) = pool_with(&["ann"]).await;
        let now = now_at_storage_precision();
        let logged = insert(&pool, &owners[0], item(ROOM, "op1", now))
            .await
            .unwrap();
        let expected = LoggedWrite {
            id: logged.id,
            room_id: ROOM.into(),
            root_event_id: "$list".into(),
            op_id: "op1".into(),
            kind: WriteKind::AddItem,
            entry_id: "op1".into(),
            status: WriteStatus::Pending,
            created_at: now,
        };
        assert_eq!(logged, expected);

        let again = insert(&pool, &owners[0], item(ROOM, "op1", now)).await;
        assert!(again
            .unwrap_err()
            .into_database_error()
            .unwrap()
            .is_unique_violation());
    }

    #[tokio::test]
    async fn only_a_recent_write_that_may_count_is_the_same() {
        let (pool, owners) = pool_with(&["ann", "bob"]).await;
        let now = now_at_storage_precision();
        let ann = &owners[0];
        let since = now - Duration::minutes(2);
        let same = || async {
            let found = find_same(&pool, ann, "same", since).await.unwrap();
            found.map(|write| (write.op_id, write.status))
        };

        let old = now - Duration::minutes(3);
        insert(&pool, ann, item(ROOM, "old", old)).await.unwrap();
        insert(&pool, &owners[1], item(ROOM, "bobs", now))
            .await
            .unwrap();
        assert_eq!(same().await, None);

        let first = insert(&pool, ann, item(ROOM, "first", now)).await.unwrap();
        assert_eq!(same().await, Some(("first".into(), WriteStatus::Pending)));
        mark_sent(&pool, first.id, "$event").await.unwrap();
        assert_eq!(same().await, Some(("first".into(), WriteStatus::Sent)));
        // What was sent cannot fail any more.
        mark_failed(&pool, first.id).await.unwrap();
        assert_eq!(same().await, Some(("first".into(), WriteStatus::Sent)));

        mark_undone(&pool, ann, "$list", WriteKind::AddItem, "first", now)
            .await
            .unwrap();
        assert_eq!(same().await, None);
        let second = insert(&pool, ann, item(ROOM, "second", now)).await.unwrap();
        mark_failed(&pool, second.id).await.unwrap();
        assert_eq!(same().await, None);
    }

    #[tokio::test]
    async fn the_last_addition_is_the_accounts_own_in_the_given_rooms() {
        let (pool, owners) = pool_with(&["ann", "bob"]).await;
        let now = now_at_storage_precision();
        let ago = |minutes| now - Duration::minutes(minutes);
        let (ann, bob) = (&owners[0], &owners[1]);
        for (owner, write) in [
            (ann, item("!b:x", "elsewhere", ago(1))),
            (ann, item(ROOM, "older", ago(9))),
            (ann, item(ROOM, "newer", ago(5))),
            (bob, item(ROOM, "bobs", ago(2))),
            (
                ann,
                NewWrite {
                    kind: WriteKind::CheckItem,
                    ..item(ROOM, "tick", ago(3))
                },
            ),
        ] {
            insert(&pool, owner, write).await.unwrap();
        }
        let last = |rooms: &'static [&'static str], since| {
            let rooms: Vec<String> = rooms.iter().map(|id| id.to_string()).collect();
            let pool = &pool;
            async move {
                let found = last_addition(pool, ann, &rooms, since).await.unwrap();
                found.map(|write| write.op_id)
            }
        };
        assert_eq!(last(&[ROOM], ago(60)).await.as_deref(), Some("newer"));
        let both = last(&[ROOM, "!b:x"], ago(60)).await;
        assert_eq!(both.as_deref(), Some("elsewhere"));
        assert_eq!(last(&[ROOM], ago(4)).await, None);
        assert_eq!(last(&[], ago(60)).await, None);
    }

    #[tokio::test]
    async fn only_an_old_pending_write_was_interrupted() {
        let (pool, owners) = pool_with(&["ann", "bob"]).await;
        let now = now_at_storage_precision();
        let ann = &owners[0];
        let old = now - Duration::minutes(5);
        insert(&pool, ann, item(ROOM, "old", old)).await.unwrap();
        insert(&pool, ann, item(ROOM, "new", now)).await.unwrap();
        insert(&pool, ann, item("!b:x", "far", old)).await.unwrap();
        insert(&pool, &owners[1], item(ROOM, "bobs", old))
            .await
            .unwrap();
        let sent = insert(&pool, ann, item(ROOM, "sent", old)).await.unwrap();
        mark_sent(&pool, sent.id, "$1").await.unwrap();

        let before = now - Duration::minutes(1);
        let found = interrupted(&pool, ann, &[ROOM.to_owned()], before, 10)
            .await
            .unwrap();
        let ids: Vec<_> = found.iter().map(|write| write.op_id.as_str()).collect();
        assert_eq!(ids, ["old"]);
    }

    #[tokio::test]
    async fn purging_removes_only_what_is_older() {
        let (pool, owners) = pool_with(&["ann"]).await;
        let now = now_at_storage_precision();
        for (op_id, days) in [("old", 31), ("new", 29)] {
            let at = now - Duration::days(days);
            insert(&pool, &owners[0], item(ROOM, op_id, at))
                .await
                .unwrap();
        }
        assert_eq!(purge(&pool, now - Duration::days(30)).await.unwrap(), 1);
        assert!(dump(&pool).await[0].contains("new"));
    }
}
