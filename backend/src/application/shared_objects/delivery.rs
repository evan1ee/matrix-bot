//! Sending a change to its room exactly once, as far as that can be known.
//!
//! The change is logged before it is sent, so a repeated request is noticed
//! and an interrupted one can be looked up in the room later.

use chrono::Utc;
use tokio::time::{sleep, timeout, timeout_at, Instant};
use tracing::{info, warn};
use uuid::Uuid;

use super::port::{OutgoingOperation, PortError};
use super::SharedObjectService;
use crate::application::AppError;
use crate::domain::accounts::AccountId;
use crate::domain::shared_objects::{
    LoggedWrite, Person, SharedObject, Write, WriteStatus, INTERRUPTED_AFTER, SAME_REQUEST,
};
use crate::infrastructure::postgres::repositories::shared_object_writes as log;
use crate::utils::secure::sha256_hex;

const ATTEMPTS: u32 = 3;
/// Most interrupted writes looked up before a new one.
const MAX_INTERRUPTED: i64 = 5;

/// An object as it was read just now, and where it is.
#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub room_id: &'a str,
    pub root_event_id: &'a str,
    pub object: &'a SharedObject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Delivery {
    Sent,
    /// An equal request did it a moment ago.
    Repeated,
}

impl SharedObjectService {
    /// Makes `write`, unless Halo would ignore it or the same request came a
    /// moment ago. An error says whether something may have been saved.
    pub(super) async fn write(
        &self,
        account: &AccountId,
        target: Target<'_>,
        write: Write,
        requested_by: Option<Person>,
        allow_duplicate: bool,
    ) -> Result<Delivery, AppError> {
        let started = Instant::now();
        let bot = timeout(self.limits.checking, self.port.writes_as(target.room_id))
            .await
            .map_err(|_| too_slow())??
            .ok_or_else(|| {
                AppError::Conflict(
                    "Nothing was changed: my Matrix device is not verified, so Halo would ignore \
                     what I write in that room."
                        .into(),
                )
            })?;
        self.settle_interrupted(account, &[target.room_id.to_owned()])
            .await?;
        write.check(target.object, &bot)?;

        let Some(logged) = self
            .reserve(account, target, &write, allow_duplicate)
            .await?
        else {
            info!(%account, room_id = target.room_id, root_event_id = target.root_event_id,
                op = write.kind().as_str(), outcome = "repeated", "Changed a shared object");
            return Ok(Delivery::Repeated);
        };
        let operation = OutgoingOperation {
            root_event_id: target.root_event_id.to_owned(),
            op_id: logged.op_id.clone(),
            requested_by,
            write,
        };
        let sent = self.send(account, &logged, &operation).await;
        info!(%account, room_id = target.room_id, root_event_id = target.root_event_id,
            op = logged.kind.as_str(), outcome = if sent.is_ok() { "sent" } else { "unconfirmed" },
            elapsed_ms = started.elapsed().as_millis() as u64, "Changed a shared object");
        sent.map(|()| Delivery::Sent)
    }

    /// Logs the write as pending; `None` if an equal one was already sent.
    async fn reserve(
        &self,
        account: &AccountId,
        target: Target<'_>,
        write: &Write,
        allow_duplicate: bool,
    ) -> Result<Option<LoggedWrite>, AppError> {
        let fingerprint = fingerprint(account, target.root_event_id, write);
        let op_id = Uuid::new_v4().simple().to_string();
        let mut tx = self.pool.begin().await?;
        log::lock(&mut tx, account, target.root_event_id).await?;
        let now = Utc::now();
        if !allow_duplicate {
            let same = log::find_same(&mut *tx, account, &fingerprint, now - SAME_REQUEST).await?;
            match same {
                Some(same) if same.status == WriteStatus::Pending => {
                    return Err(AppError::Conflict(
                        "This is already being recorded. Look again in a minute.".into(),
                    ));
                }
                Some(same) if same.stands_in(target.object) => return Ok(None),
                _ => {}
            }
        }
        let new = log::NewWrite {
            room_id: target.room_id,
            root_event_id: target.root_event_id,
            op_id: &op_id,
            kind: write.kind(),
            entry_id: write.entry_id(),
            fingerprint: &fingerprint,
            at: now,
        };
        let logged = log::insert(&mut *tx, account, new).await?;
        tx.commit().await?;
        Ok(Some(logged))
    }

    /// Every attempt has the same id, and Halo counts an id once, so sending
    /// again never does it twice.
    async fn send(
        &self,
        account: &AccountId,
        logged: &LoggedWrite,
        operation: &OutgoingOperation,
    ) -> Result<(), AppError> {
        let deadline = Instant::now() + self.limits.sending;
        let mut refused = false;
        for attempt in 1..=ATTEMPTS {
            let until = deadline.min(Instant::now() + self.limits.sending / ATTEMPTS);
            let answer = timeout_at(until, self.port.send(&logged.room_id, operation)).await;
            let problem = match answer {
                Ok(Ok(event_id)) => return self.settle(account, logged, Some(event_id)).await,
                Ok(Err(err)) => {
                    refused = matches!(err, PortError::Refused(_));
                    anyhow::Error::from(err)
                }
                Err(_) => anyhow::anyhow!("no answer in time"),
            };
            warn!(room_id = %logged.room_id, attempt, error = ?problem,
                "Could not send a change to a shared object");
            if refused || Instant::now() >= deadline {
                break;
            }
            if attempt < ATTEMPTS {
                sleep(self.limits.pause).await;
            }
        }
        // Perhaps only the answer was lost.
        match self.look_up(account, logged).await {
            Ok(true) => Ok(()),
            Ok(false) if refused => Err(AppError::Conflict(
                "Nothing was saved: the room did not accept it. Either I may not write there, or \
                 it is too long."
                    .into(),
            )),
            Ok(false) => Err(AppError::Conflict(
                "Matrix did not answer, so this was probably not saved. Please check in Halo \
                 before you try again."
                    .into(),
            )),
            Err(err) => {
                warn!(room_id = %logged.room_id, error = ?err,
                    "Could not find out whether a change to a shared object was saved");
                Err(AppError::Conflict(
                    "Matrix did not answer, so I don't know whether this was saved. Please check \
                     in Halo before you try again."
                        .into(),
                ))
            }
        }
    }

    /// Finds out what became of writes that a crash or a lost connection
    /// interrupted.
    pub(super) async fn settle_interrupted(
        &self,
        account: &AccountId,
        room_ids: &[String],
    ) -> Result<(), AppError> {
        let before = Utc::now() - INTERRUPTED_AFTER;
        let interrupted =
            log::interrupted(&self.pool, account, room_ids, before, MAX_INTERRUPTED).await?;
        let look_up = async {
            for logged in &interrupted {
                if let Err(err) = self.look_up(account, logged).await {
                    warn!(room_id = %logged.room_id, error = ?err,
                        "Could not look up an interrupted change to a shared object");
                }
            }
        };
        // What there was no time for stays pending until the next change.
        if timeout(self.limits.checking, look_up).await.is_err() {
            warn!("Looking up interrupted changes to shared objects took too long");
        }
        Ok(())
    }

    /// Whether the room has this write, which is then no longer pending.
    async fn look_up(&self, account: &AccountId, logged: &LoggedWrite) -> Result<bool, AppError> {
        let search =
            self.port
                .find_operation(&logged.room_id, &logged.root_event_id, &logged.op_id);
        let event_id = timeout(self.limits.checking, search)
            .await
            .map_err(|_| too_slow())??;
        let found = event_id.is_some();
        self.settle(account, logged, event_id).await?;
        Ok(found)
    }

    /// Records that a write is in the room as `event_id`, or is not in it.
    async fn settle(
        &self,
        account: &AccountId,
        logged: &LoggedWrite,
        event_id: Option<String>,
    ) -> Result<(), AppError> {
        let Some(event_id) = event_id else {
            return Ok(log::mark_failed(&self.pool, logged.id).await?);
        };
        let mut tx = self.pool.begin().await?;
        log::mark_sent(&mut *tx, logged.id, &event_id).await?;
        if let Some(added) = logged.kind.undoes() {
            let (root, entry) = (&logged.root_event_id, &logged.entry_id);
            log::mark_undone(&mut *tx, account, root, added, entry, Utc::now()).await?;
        }
        Ok(tx.commit().await?)
    }
}

/// Equal for equal requests of one account. A hash, because the log must not
/// repeat what is in the room.
fn fingerprint(account: &AccountId, root_event_id: &str, write: &Write) -> String {
    let parts = (account.to_string(), root_event_id, write.essence());
    let parts = serde_json::json!([parts.0, parts.1, parts.2]);
    sha256_hex(parts.to_string().as_bytes())
}

pub(super) fn too_slow() -> AppError {
    AppError::Conflict("Matrix took too long to answer. Try again in a moment.".into())
}
