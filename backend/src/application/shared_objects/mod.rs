//! Halo's shared lists and expense ledgers: who may see which, reading them and
//! adding to them. The rooms are the source of truth; only an index and a log
//! of the bot's own changes are stored here, neither with any content.

mod assigned;
mod audience;
mod delivery;
mod matching;
mod people;
mod port;
mod read;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod undo;
mod write;
#[cfg(test)]
mod write_tests;

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tracing::warn;

pub use assigned::{Assigned, DueItem};
pub use audience::Audience;
pub use people::{People, WhoError};
pub use port::{
    Member, NoSharedRooms, ObjectReading, OutgoingOperation, PortError, RootScan, SharedRoom,
    SharedRoomPort,
};
pub use read::{
    Content, Found, LedgerReading, ListedObject, Omissions, Overview, Search, MAX_OBJECTS,
};
pub use write::{Change, NewExpense, Receipt, Requester, SplitWith, Written};

use self::read::TimeLimits;
use crate::application::identity::IdentityService;
use crate::application::AppError;
use crate::domain::accounts::AccountId;
use crate::domain::channels::Channel;
use crate::domain::shared_objects::{IndexedRoot, Person};
use crate::infrastructure::postgres::repositories::{
    shared_object_writes as log, shared_objects as repo,
};

#[derive(Clone)]
pub struct SharedObjectService {
    pool: PgPool,
    identity: IdentityService,
    port: Arc<dyn SharedRoomPort>,
    limits: TimeLimits,
}

impl SharedObjectService {
    /// Without a port every question is answered with "Matrix is not connected".
    pub fn new(pool: PgPool, identity: IdentityService) -> Self {
        Self {
            pool,
            identity,
            port: Arc::new(NoSharedRooms),
            limits: TimeLimits::default(),
        }
    }

    pub fn with_port(mut self, port: Arc<dyn SharedRoomPort>) -> Self {
        self.port = port;
        self
    }

    /// Remembers a list or ledger that just arrived.
    pub async fn record_root(&self, root: &IndexedRoot) -> Result<(), AppError> {
        Ok(repo::record_root(&self.pool, root).await?)
    }

    /// Remembers that messages of the room were missed at `at`, so that the
    /// next question searches its history.
    pub async fn mark_gap(&self, room_id: &str, at: DateTime<Utc>) -> Result<(), AppError> {
        Ok(repo::mark_gap(&self.pool, room_id, at).await?)
    }

    /// Forgets a room the bot is no longer in.
    pub async fn forget_room(&self, room_id: &str) -> Result<(), AppError> {
        Ok(repo::forget_room(&self.pool, room_id).await?)
    }

    /// Forgets what was changed more than `older_than` ago.
    pub async fn purge_writes(&self, older_than: Duration) -> Result<u64, AppError> {
        Ok(log::purge(&self.pool, Utc::now() - older_than).await?)
    }

    /// The rooms whose lists `audience` may see, and the account's Matrix ids.
    /// This is the only place that decides it.
    async fn rooms_in_scope(
        &self,
        account: &AccountId,
        audience: &Audience,
    ) -> Result<(Vec<SharedRoom>, Vec<Person>), AppError> {
        if *audience == Audience::Nobody {
            return Err(AppError::Forbidden(
                "I only show shared lists in a private chat with me, or in the Matrix room they belong to."
                    .into(),
            ));
        }
        let people = self.linked_people(account).await?;
        if people.is_empty() {
            return Err(AppError::NotFound(
                "Shared lists live in Matrix rooms, and your account has no Matrix identity linked."
                    .into(),
            ));
        }
        let rooms = match audience {
            Audience::Nobody => Vec::new(),
            Audience::Private => self.port.shared_rooms(&people).await?,
            Audience::MatrixRoom(id) => match self.port.shared_room(id, &people).await? {
                None => Vec::new(),
                Some(room) if room.only_us => self.port.shared_rooms(&people).await?,
                Some(room) => vec![room],
            },
        };
        Ok((rooms, people))
    }

    async fn linked_people(&self, account: &AccountId) -> Result<Vec<Person>, AppError> {
        let ids = self.identity.user_ids(account, Channel::Matrix).await?;
        Ok(ids
            .iter()
            .filter_map(|id| {
                let person = Person::parse(id);
                if person.is_err() {
                    warn!(%account, "A linked Matrix id is malformed, ignoring it");
                }
                person.ok()
            })
            .collect())
    }
}
