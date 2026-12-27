//! What the service needs from the rooms themselves. `application/` knows no
//! Matrix SDK, so the Matrix adapter implements this.

use std::time::Duration;

use async_trait::async_trait;

use crate::application::AppError;
use crate::domain::shared_objects::{IndexedRoot, Person, SharedObject};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub person: Person,
    /// What they call themselves. Nothing stops two people using one name.
    pub display_name: Option<String>,
}

/// A room the bot and the person asking are both in now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedRoom {
    pub id: String,
    pub name: Option<String>,
    /// Whether only the bot and the person asking are in it, or invited to it.
    pub only_us: bool,
    pub members: Vec<Member>,
}

/// The lists and ledgers found in a room's history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootScan {
    pub roots: Vec<IndexedRoot>,
    /// Whether every message back to the start of the room could be read.
    pub complete: bool,
}

/// One list or ledger, read from its room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectReading {
    Readable {
        object: SharedObject,
        /// False when a change to it may be missing.
        complete: bool,
    },
    /// Nobody can prove who sent its first message, so its content may be forged.
    Unproven,
    /// It was deleted, or is none after all.
    Gone,
}

#[derive(Debug, thiserror::Error)]
pub enum PortError {
    #[error("Matrix is not connected")]
    NotConnected,
    #[error("the Matrix request failed")]
    Failed(#[source] anyhow::Error),
}

impl From<PortError> for AppError {
    fn from(err: PortError) -> Self {
        match err {
            PortError::NotConnected => {
                Self::Conflict("Matrix is not connected right now. Try again in a moment.".into())
            }
            PortError::Failed(source) => Self::External {
                service: "matrix",
                source,
            },
        }
    }
}

/// Reads the rooms live: every answer is about now, not about a cache.
#[async_trait]
pub trait SharedRoomPort: Send + Sync {
    /// The rooms that the bot and at least one of `people` have joined.
    async fn shared_rooms(&self, people: &[Person]) -> Result<Vec<SharedRoom>, PortError>;

    /// One room under the same rule; `None` also when there is no such room.
    async fn shared_room(
        &self,
        room_id: &str,
        people: &[Person],
    ) -> Result<Option<SharedRoom>, PortError>;

    /// Looks through the room's history, newest first, for at most `time`.
    /// What it found by then is the answer.
    async fn scan(&self, room_id: &str, time: Duration) -> Result<RootScan, PortError>;

    async fn read(&self, room_id: &str, root_event_id: &str) -> Result<ObjectReading, PortError>;
}

/// Stands in where no Matrix client runs, such as the command line.
pub struct NoSharedRooms;

#[async_trait]
impl SharedRoomPort for NoSharedRooms {
    async fn shared_rooms(&self, _: &[Person]) -> Result<Vec<SharedRoom>, PortError> {
        Err(PortError::NotConnected)
    }

    async fn shared_room(&self, _: &str, _: &[Person]) -> Result<Option<SharedRoom>, PortError> {
        Err(PortError::NotConnected)
    }

    async fn scan(&self, _: &str, _: Duration) -> Result<RootScan, PortError> {
        Err(PortError::NotConnected)
    }

    async fn read(&self, _: &str, _: &str) -> Result<ObjectReading, PortError> {
        Err(PortError::NotConnected)
    }
}
