//! Reading the lists and ledgers an audience may see.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::{stream, StreamExt, TryStreamExt};
use tokio::time::{timeout_at, Instant};
use tracing::{info, warn};

use super::delivery::too_slow;
use super::people::People;
use super::port::{ObjectReading, SharedRoom};
use super::{matching, Audience, SharedObjectService};
use crate::application::AppError;
use crate::domain::accounts::AccountId;
use crate::domain::shared_objects::{
    IndexedRoot, LedgerEntry, LedgerState, ListState, ObjectKind, SharedObject,
};
use crate::infrastructure::postgres::repositories::shared_objects as repo;

/// Most lists and ledgers read for one answer, newest first.
pub const MAX_OBJECTS: usize = 10;
/// Requests to the homeserver at once.
const AT_ONCE: usize = 4;

/// How long an answer, or a part of it, may take.
#[derive(Debug, Clone, Copy)]
pub(super) struct TimeLimits {
    pub total: Duration,
    /// The part of `total` in which rooms may be searched for unknown lists;
    /// the rest is left for reading the known ones.
    pub scanning: Duration,
    /// Asking the room one thing before or after a change.
    pub checking: Duration,
    /// All attempts to send a change, and the pause between two.
    pub sending: Duration,
    pub pause: Duration,
}

impl Default for TimeLimits {
    fn default() -> Self {
        Self {
            total: Duration::from_secs(20),
            scanning: Duration::from_secs(12),
            checking: Duration::from_secs(10),
            sending: Duration::from_secs(15),
            pause: Duration::from_millis(500),
        }
    }
}

/// A list or ledger, and the room it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedObject {
    pub room_id: String,
    pub root_event_id: String,
    /// `None` for a room without a name.
    pub room_name: Option<String>,
    pub kind: ObjectKind,
    pub content: Content,
    pub people: Arc<People>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    List {
        state: ListState,
        /// False when a change to it could not be read.
        complete: bool,
    },
    Ledger(LedgerReading),
    /// Its author can't be proven, so not even its title is shown.
    Unproven,
}

/// A ledger with an unreadable entry has no balances at all, so that no
/// interface can show wrong ones by accident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerReading {
    Complete(LedgerState),
    Partial {
        title: String,
        currency: String,
        entries: Vec<LedgerEntry>,
    },
}

impl ListedObject {
    pub fn title(&self) -> Option<&str> {
        match &self.content {
            Content::List { state, .. } => Some(state.title()),
            Content::Ledger(LedgerReading::Complete(state)) => Some(state.title()),
            Content::Ledger(LedgerReading::Partial { title, .. }) => Some(title),
            Content::Unproven => None,
        }
    }
}

/// What an answer leaves out. Whoever shows the answer must say so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Omissions {
    /// A room's history could not be read to its start.
    pub older_may_be_missing: bool,
    /// There are more than [`MAX_OBJECTS`]; only the newest were read.
    pub more_not_shown: bool,
    /// How many could not be read, or not in time.
    pub unread: usize,
}

impl Omissions {
    /// What to tell the person, in plain sentences.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.unread > 0 {
            let unread = self.unread;
            notes.push(format!(
                "{unread} could not be read right now. Try again in a moment."
            ));
        }
        if self.more_not_shown {
            notes.push(format!(
                "There are more; I only look at the newest {MAX_OBJECTS}."
            ));
        }
        if self.older_may_be_missing {
            notes.push(
                "Older ones may be missing: I can only read what was shared since I joined the room."
                    .to_owned(),
            );
        }
        notes
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    pub objects: Vec<ListedObject>,
    pub omissions: Omissions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub found: Found,
    pub omissions: Omissions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    One(Box<ListedObject>),
    /// The name fits several; the person has to choose.
    Several(Vec<ListedObject>),
    /// The same answer whether it does not exist or is none of their business.
    Nothing,
}

impl SharedObjectService {
    /// The newest lists and ledgers `account` may see in front of `audience`.
    pub async fn overview(
        &self,
        account: &AccountId,
        audience: &Audience,
    ) -> Result<Overview, AppError> {
        let start = Instant::now();
        let deadline = start + self.limits.total;
        let (rooms, people) = timeout_at(deadline, self.rooms_in_scope(account, audience))
            .await
            .map_err(|_| too_slow())??;

        let scan_until = start + self.limits.scanning;
        let scanned: Vec<bool> = stream::iter(rooms.clone())
            .map(|room| {
                let service = self.clone();
                async move { service.refresh_index(&room.id, scan_until).await }
            })
            .buffer_unordered(AT_ONCE)
            .try_collect()
            .await?;

        let room_ids: Vec<String> = rooms.iter().map(|room| room.id.clone()).collect();
        let mut roots = repo::roots(&self.pool, &room_ids, MAX_OBJECTS as i64 + 1).await?;
        let more_not_shown = roots.len() > MAX_OBJECTS;
        roots.truncate(MAX_OBJECTS);

        let rooms: Vec<(SharedRoom, Arc<People>)> = rooms
            .into_iter()
            .map(|room| {
                let names = Arc::new(People::new(&room.members, &people));
                (room, names)
            })
            .collect();
        let outcomes: Vec<(IndexedRoot, Outcome)> = stream::iter(roots)
            .map(|root| {
                let service = self.clone();
                let account = *account;
                async move {
                    let outcome = service.read_one(&account, &root, deadline).await;
                    (root, outcome)
                }
            })
            .buffered(AT_ONCE)
            .collect()
            .await;

        let mut overview = Overview::default();
        overview.omissions.older_may_be_missing = scanned.contains(&false);
        overview.omissions.more_not_shown = more_not_shown;
        for (root, outcome) in outcomes {
            let content = match outcome {
                Outcome::Shown(content) => *content,
                Outcome::Gone => continue,
                Outcome::Unread => {
                    overview.omissions.unread += 1;
                    continue;
                }
            };
            // The roots came from exactly these rooms.
            let Some((room, people)) = rooms.iter().find(|(room, _)| room.id == root.room_id)
            else {
                continue;
            };
            overview.objects.push(ListedObject {
                room_id: root.room_id,
                root_event_id: root.root_event_id,
                room_name: room.name.clone(),
                kind: root.kind,
                content,
                people: people.clone(),
            });
        }
        Ok(overview)
    }

    /// The list or ledger called `name`, among those [`Self::overview`] shows.
    pub async fn find(
        &self,
        account: &AccountId,
        audience: &Audience,
        name: &str,
    ) -> Result<Search, AppError> {
        self.search(account, audience, name, None).await
    }

    /// [`Self::find`] among the objects of one `kind`, or of both.
    pub(super) async fn search(
        &self,
        account: &AccountId,
        audience: &Audience,
        name: &str,
        kind: Option<ObjectKind>,
    ) -> Result<Search, AppError> {
        if name.trim().is_empty() {
            return Err("Say which list or ledger you mean.".into());
        }
        let Overview {
            mut objects,
            omissions,
        } = self.overview(account, audience).await?;
        objects.retain(|object| kind.is_none_or(|kind| object.kind == kind));
        let titles: Vec<Option<&str>> = objects.iter().map(ListedObject::title).collect();
        let found = match matching::matches(name, &titles).as_slice() {
            [] => Found::Nothing,
            [one] => Found::One(Box::new(objects.swap_remove(*one))),
            several => Found::Several(several.iter().map(|at| objects[*at].clone()).collect()),
        };
        Ok(Search { found, omissions })
    }

    /// Searches the room's history if its index may be missing something.
    /// Returns whether the index can be trusted to know every object.
    async fn refresh_index(&self, room_id: &str, until: Instant) -> Result<bool, AppError> {
        let started_at = Utc::now();
        let state = repo::scan_state(&self.pool, room_id).await?;
        if !state.needs_scan(started_at) {
            return Ok(state.complete);
        }
        let time = until.saturating_duration_since(Instant::now());
        if time.is_zero() {
            return Ok(false);
        }
        let scan = match timeout_at(until, self.port.scan(room_id, time)).await {
            Ok(Ok(scan)) => scan,
            Ok(Err(err)) => {
                warn!(room_id, error = ?err, "Could not search a room for shared objects");
                return Ok(false);
            }
            Err(_) => {
                warn!(room_id, "Searching a room for shared objects took too long");
                return Ok(false);
            }
        };
        for root in &scan.roots {
            repo::record_root(&self.pool, root).await?;
        }
        repo::finish_scan(&self.pool, room_id, started_at, scan.complete).await?;
        info!(
            room_id,
            found = scan.roots.len(),
            complete = scan.complete,
            "Searched a room for shared objects"
        );
        Ok(scan.complete)
    }

    async fn read_one(
        &self,
        account: &AccountId,
        root: &IndexedRoot,
        deadline: Instant,
    ) -> Outcome {
        let started = Instant::now();
        let reading =
            timeout_at(deadline, self.port.read(&root.room_id, &root.root_event_id)).await;
        let (outcome, label) = match reading {
            Ok(Ok(ObjectReading::Readable { object, complete })) => (
                Outcome::Shown(Box::new(Content::new(object, complete))),
                if complete { "complete" } else { "incomplete" },
            ),
            Ok(Ok(ObjectReading::Unproven)) => {
                (Outcome::Shown(Box::new(Content::Unproven)), "unproven")
            }
            Ok(Ok(ObjectReading::Gone)) => {
                let forgotten =
                    repo::forget_root(&self.pool, &root.room_id, &root.root_event_id).await;
                if let Err(err) = forgotten {
                    warn!(room_id = %root.room_id, error = %err, "Could not forget a deleted shared object");
                }
                (Outcome::Gone, "gone")
            }
            Ok(Err(err)) => {
                warn!(room_id = %root.room_id, error = ?err, "Could not read a shared object");
                (Outcome::Unread, "failed")
            }
            Err(_) => (Outcome::Unread, "timed out"),
        };
        // Never a title, a text, an amount or a name.
        info!(
            %account,
            room_id = %root.room_id,
            root_event_id = %root.root_event_id,
            outcome = label,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Read a shared object"
        );
        outcome
    }
}

enum Outcome {
    Shown(Box<Content>),
    Gone,
    Unread,
}

impl Content {
    fn new(object: SharedObject, complete: bool) -> Self {
        match object {
            SharedObject::List(state) => Self::List { state, complete },
            SharedObject::Ledger(state) if complete => Self::Ledger(LedgerReading::Complete(state)),
            SharedObject::Ledger(state) => Self::Ledger(LedgerReading::Partial {
                title: state.title().to_owned(),
                currency: state.currency().to_owned(),
                entries: state.entries().to_vec(),
            }),
        }
    }
}
