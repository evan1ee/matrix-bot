//! Reads shared lists and ledgers from their rooms and sends changes to them,
//! over the client of the current sync generation.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use futures_util::{stream, StreamExt, TryStreamExt};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::deserialized_responses::{EncryptionInfo, TimelineEvent};
use matrix_sdk::room::{IncludeRelations, MessagesOptions, RelationsOptions};
use matrix_sdk::ruma::api::client::membership::joined_members;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::relation::RelationType;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedUserId, RoomId, TransactionId, UInt, UserId};
use matrix_sdk::{Client, EncryptionState, Room, RoomMemberships, RoomState};
use serde_json::Value;
use tokio::time::{timeout, timeout_at, Instant};
use tracing::warn;

use super::index::indexed_root;
use super::{decode, encode, read_object, trust, Decoded, RawEvent, UPDATE_EVENT_TYPE};
use crate::application::shared_objects::{
    Member, ObjectReading, OutgoingOperation, PortError, RootScan, SharedRoom, SharedRoomPort,
};
use crate::domain::shared_objects::Person;
use crate::interface::channels::matrix::live_client::MatrixHandle;
use crate::interface::channels::matrix::rooms::{is_joined_member, room_display_name};

/// One request; the caller has a limit for the whole answer.
const REQUEST_TIME: Duration = Duration::from_secs(10);
const PAGE: u32 = 100;
/// Most pages of changes read for one object.
const MAX_CHANGE_PAGES: usize = 20;
/// Most messages searched for lists and ledgers in one go.
const MAX_SCANNED_EVENTS: usize = 2_000;
/// Rooms asked for their members at once.
const ROOMS_AT_ONCE: usize = 8;

pub struct MatrixSharedRooms {
    matrix: MatrixHandle,
}

impl MatrixSharedRooms {
    pub fn new(matrix: MatrixHandle) -> Self {
        Self { matrix }
    }

    fn client(&self) -> Result<Client, PortError> {
        self.matrix.current().ok_or(PortError::NotConnected)
    }

    /// A room the bot has joined.
    fn joined_room(&self, room_id: &str) -> Result<Option<Room>, PortError> {
        let client = self.client()?;
        let room = <&RoomId>::try_from(room_id)
            .ok()
            .and_then(|id| client.get_room(id));
        Ok(room.filter(|room| room.state() == RoomState::Joined && !room.is_space()))
    }
}

#[async_trait]
impl SharedRoomPort for MatrixSharedRooms {
    async fn shared_rooms(&self, people: &[Person]) -> Result<Vec<SharedRoom>, PortError> {
        let rooms = self.client()?.joined_rooms();
        let people = Arc::new(people.to_vec());
        let shared: Vec<Option<SharedRoom>> = stream::iter(rooms)
            .filter(|room| std::future::ready(!room.is_space()))
            .map(|room| {
                let people = people.clone();
                async move {
                    // What the bot knows is enough to rule a room out, not to let it in.
                    match any_known_member(&room, &people).await {
                        true => describe(&room, &people).await,
                        false => Ok(None),
                    }
                }
            })
            .buffer_unordered(ROOMS_AT_ONCE)
            .try_collect()
            .await?;
        Ok(shared.into_iter().flatten().collect())
    }

    async fn shared_room(
        &self,
        room_id: &str,
        people: &[Person],
    ) -> Result<Option<SharedRoom>, PortError> {
        match self.joined_room(room_id)? {
            Some(room) => describe(&room, people).await,
            None => Ok(None),
        }
    }

    async fn scan(&self, room_id: &str, time: Duration) -> Result<RootScan, PortError> {
        let deadline = Instant::now() + time;
        let Some(room) = self.joined_room(room_id)? else {
            return Err(PortError::Failed(anyhow!("not in this room")));
        };
        let mut scan = RootScan::default();
        let mut all_readable = true;
        let mut from: Option<String> = None;
        let mut seen = 0;
        while seen < MAX_SCANNED_EVENTS {
            let mut options = MessagesOptions::backward().from(from.as_deref());
            options.limit = UInt::from(PAGE);
            let page = match timeout_at(deadline, room.messages(options)).await {
                Ok(Ok(page)) => page,
                Ok(Err(err)) if from.is_none() => return Err(failed(err)),
                Ok(Err(err)) => {
                    warn!(room_id, error = %err, "Stopped searching a room early");
                    return Ok(scan);
                }
                Err(_) => return Ok(scan),
            };
            seen += page.chunk.len();
            for event in &page.chunk {
                if event.kind.is_utd() {
                    all_readable = false;
                }
                scan.roots
                    .extend(indexed_root(room_id, event.raw().json().get()));
            }
            // A server at the start of the room gives no token, or the same one again.
            if page.end.is_none() || page.end == from {
                scan.complete = all_readable;
                break;
            }
            from = page.end;
        }
        Ok(scan)
    }

    async fn read(&self, room_id: &str, root: &str) -> Result<ObjectReading, PortError> {
        let Some(room) = self.joined_room(room_id)? else {
            return Err(PortError::Failed(anyhow!("not in this room")));
        };
        let Ok(root_id) = EventId::parse(root) else {
            return Ok(ObjectReading::Gone);
        };
        let root = match timeout(REQUEST_TIME, room.event(&root_id, None)).await {
            Ok(Ok(event)) => event,
            Ok(Err(err)) if err.client_api_error_kind() == Some(&ErrorKind::NotFound) => {
                return Ok(ObjectReading::Gone);
            }
            Ok(Err(err)) => return Err(failed(err)),
            Err(_) => return Err(too_slow()),
        };
        if root.kind.is_utd() {
            return Ok(ObjectReading::Unproven);
        }
        let Some(root) = Fetched::new(&root) else {
            return Ok(ObjectReading::Gone);
        };
        let is_root = |event: &Fetched| {
            matches!(
                decode(&event.as_raw(true)),
                Some(Decoded::ListRoot(_) | Decoded::LedgerRoot(_))
            )
        };
        if root.redacted || !is_root(&root) {
            return Ok(ObjectReading::Gone);
        }

        let changes = changes_to(&room, root_id).await?;
        let proof = Proof::of(&room).await?;
        if !proof.covers(&root) {
            return Ok(ObjectReading::Unproven);
        }
        let events: Vec<RawEvent<'_>> = changes
            .events
            .iter()
            .map(|event| event.as_raw(proof.covers(event)))
            .collect();
        Ok(match read_object(&root.as_raw(true), &events) {
            Some(object) => ObjectReading::Readable {
                object,
                complete: changes.all_pages && changes.unreadable_from.is_empty(),
            },
            None => ObjectReading::Gone,
        })
    }

    async fn writes_as(&self, room_id: &str) -> Result<Option<Person>, PortError> {
        let Some(room) = self.joined_room(room_id)? else {
            return Ok(None);
        };
        // The same rule the reader has: nothing counts without knowing.
        let encryption = limited(room.latest_encryption_state())
            .await
            .unwrap_or(EncryptionState::Unknown);
        let counts = match encryption {
            EncryptionState::NotEncrypted => true,
            EncryptionState::Unknown => false,
            _ => {
                let device = room.client().encryption().get_own_device().await;
                let device = device.map_err(failed)?;
                device.is_some_and(|device| device.is_cross_signed_by_owner())
            }
        };
        let bot = Person::parse(room.own_user_id().as_str()).map_err(failed)?;
        Ok(counts.then_some(bot))
    }

    async fn send(
        &self,
        room_id: &str,
        operation: &OutgoingOperation,
    ) -> Result<String, PortError> {
        let refused = |why: &'static str| PortError::Refused(anyhow!(why));
        let room = self
            .joined_room(room_id)?
            .ok_or_else(|| refused("not in this room"))?;
        let content = encode(operation).ok_or_else(|| refused("larger than Halo reads"))?;
        let id = <&TransactionId>::from(operation.op_id.as_str());
        // The caller tries again itself, with a limit for all attempts.
        let once = RequestConfig::new().disable_retry().timeout(REQUEST_TIME);
        let sending = room
            .send_raw(UPDATE_EVENT_TYPE, content)
            .with_transaction_id(id)
            .with_request_config(once);
        match timeout(REQUEST_TIME, sending).await {
            Ok(Ok(sent)) => Ok(sent.response.event_id.to_string()),
            Ok(Err(err)) => match err.client_api_error_kind() {
                Some(ErrorKind::Forbidden | ErrorKind::TooLarge) => {
                    Err(PortError::Refused(err.into()))
                }
                _ => Err(failed(err)),
            },
            Err(_) => Err(too_slow()),
        }
    }

    async fn find_operation(
        &self,
        room_id: &str,
        root_event_id: &str,
        op_id: &str,
    ) -> Result<Option<String>, PortError> {
        let Some(room) = self.joined_room(room_id)? else {
            return Err(PortError::Failed(anyhow!("not in this room")));
        };
        let root = EventId::parse(root_event_id).map_err(failed)?;
        let bot = room.own_user_id().as_str();
        let changes = changes_to(&room, root).await?;
        let mut own = changes.events.iter().filter(|event| event.sender == bot);
        let found = own.find(|event| match decode(&event.as_raw(true)) {
            Some(Decoded::ListOperation { operation, .. }) => operation.op_id == op_id,
            Some(Decoded::LedgerOperation { operation, .. }) => operation.op_id == op_id,
            _ => false,
        });
        match found {
            Some(event) => Ok(Some(event.event_id.clone())),
            // Somebody else's unreadable message is not the one looked for.
            None if changes.all_pages && !changes.unreadable_from.contains(bot) => Ok(None),
            None => Err(PortError::Failed(anyhow!("not every change can be read"))),
        }
    }
}

/// Everything that refers to an object, as far as it can be read.
struct Changes {
    events: Vec<Fetched>,
    /// Who sent something that cannot be decrypted.
    unreadable_from: BTreeSet<String>,
    /// False when there were too many to read them all.
    all_pages: bool,
}

async fn changes_to(room: &Room, root: OwnedEventId) -> Result<Changes, PortError> {
    let mut changes = Changes {
        events: Vec::new(),
        unreadable_from: BTreeSet::new(),
        all_pages: false,
    };
    let mut from = None;
    for _ in 0..MAX_CHANGE_PAGES {
        let options = RelationsOptions {
            from: from.take(),
            limit: Some(UInt::from(PAGE)),
            // The relation stays outside the ciphertext, so the server can
            // select it; the type of an encrypted event is not.
            include_relations: IncludeRelations::RelationsOfType(RelationType::Reference),
            ..RelationsOptions::default()
        };
        let page = limited(room.relations(root.clone(), options)).await?;
        for event in &page.chunk {
            if event.kind.is_utd() {
                let sender = event.sender().map(|id| id.to_string());
                changes.unreadable_from.insert(sender.unwrap_or_default());
            } else {
                changes.events.extend(Fetched::new(event));
            }
        }
        // Despite its documentation, `prev_batch_token` is not the way on.
        match page.next_batch_token {
            Some(token) => from = Some(token),
            None => {
                changes.all_pages = true;
                break;
            }
        }
    }
    Ok(changes)
}

/// What decides whose events count in a room.
struct Proof {
    encryption: EncryptionState,
    changed: BTreeSet<OwnedUserId>,
}

impl Proof {
    async fn of(room: &Room) -> Result<Self, PortError> {
        // Not knowing is an answer: then nothing unencrypted counts.
        let encryption = limited(room.latest_encryption_state())
            .await
            .unwrap_or(EncryptionState::Unknown);
        Ok(Self {
            encryption,
            changed: limited(trust::changed_identities(room)).await?,
        })
    }

    fn covers(&self, event: &Fetched) -> bool {
        let info = event.encryption.as_deref();
        trust::counts(info, &self.encryption, &event.sender, &self.changed)
    }
}

/// An event, decrypted, with what the reader needs from it.
struct Fetched {
    event_id: String,
    event_type: String,
    sender: String,
    timestamp: i64,
    content: Value,
    redacted: bool,
    encryption: Option<Arc<EncryptionInfo>>,
}

impl Fetched {
    fn new(event: &TimelineEvent) -> Option<Self> {
        let mut json: Value = serde_json::from_str(event.raw().json().get()).ok()?;
        let text = |key: &str| json[key].as_str().map(str::to_owned);
        Some(Self {
            event_id: text("event_id")?,
            event_type: text("type")?,
            sender: text("sender")?,
            timestamp: json["origin_server_ts"].as_i64()?,
            redacted: json["unsigned"].get("redacted_because").is_some(),
            content: json["content"].take(),
            encryption: event.encryption_info().cloned(),
        })
    }

    fn as_raw(&self, counts: bool) -> RawEvent<'_> {
        RawEvent {
            event_id: &self.event_id,
            event_type: &self.event_type,
            sender: &self.sender,
            timestamp: self.timestamp,
            content: &self.content,
            redacted: self.redacted,
            counts,
        }
    }
}

async fn any_known_member(room: &Room, people: &[Person]) -> bool {
    for person in people {
        if let Ok(id) = <&UserId>::try_from(person.as_str()) {
            if is_joined_member(room, id).await {
                return true;
            }
        }
    }
    false
}

/// The room, if one of `people` is in it according to the server right now.
async fn describe(room: &Room, people: &[Person]) -> Result<Option<SharedRoom>, PortError> {
    let bot = room.own_user_id();
    let request = joined_members::v3::Request::new(room.room_id().to_owned());
    let client = room.client();
    let joined = match timeout(REQUEST_TIME, client.send(request)).await {
        Ok(Ok(response)) => response.joined,
        // The bot was removed a moment ago.
        Ok(Err(err)) if err.client_api_error_kind() == Some(&ErrorKind::Forbidden) => {
            return Ok(None);
        }
        Ok(Err(err)) => return Err(failed(err)),
        Err(_) => return Err(too_slow()),
    };
    let members: Vec<Member> = joined
        .into_iter()
        .filter(|(id, _)| id != bot)
        .filter_map(|(id, member)| {
            Some(Member {
                person: Person::parse(id.as_str()).ok()?,
                display_name: member.display_name,
            })
        })
        .collect();
    if !members.iter().any(|m| people.contains(&m.person)) {
        return Ok(None);
    }
    // Who is invited can read along as soon as they join.
    let invited = limited(room.members(RoomMemberships::INVITE)).await;
    let only_us = members.len() == 1 && invited.is_ok_and(|invited| invited.is_empty());
    Ok(Some(SharedRoom {
        id: room.room_id().to_string(),
        name: room_display_name(room, bot, only_us).await,
        only_us,
        members,
    }))
}

async fn limited<T>(request: impl Future<Output = matrix_sdk::Result<T>>) -> Result<T, PortError> {
    match timeout(REQUEST_TIME, request).await {
        Ok(result) => result.map_err(failed),
        Err(_) => Err(too_slow()),
    }
}

fn failed(err: impl Into<anyhow::Error>) -> PortError {
    PortError::Failed(err.into())
}

fn too_slow() -> PortError {
    PortError::Failed(anyhow!("the homeserver did not answer in time"))
}

#[cfg(test)]
mod tests;
