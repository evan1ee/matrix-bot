//! Rooms without a homeserver, for the tests of everything that shows shared
//! lists and ledgers.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use sqlx::PgPool;

use super::{
    Member, ObjectReading, OutgoingOperation, PortError, RootScan, SharedRoom, SharedRoomPort,
};
use crate::application::AppServices;
use crate::domain::accounts::AccountId;
use crate::domain::channels::PlatformIdentity;
use crate::domain::shared_objects::{
    reduce_ledger, reduce_list, Expense, IndexedRoot, LedgerAction, LedgerRoot, ListMode, ListRoot,
    NewItem, ObjectKind, Operation, Person, SharedObject, Split,
};
use crate::infrastructure::postgres::repositories::identities;

#[derive(Default)]
struct State {
    /// Everyone but the bot, which is in every room.
    rooms: HashMap<String, Vec<String>>,
    /// Root and reading, in the order they were shared.
    objects: Vec<(IndexedRoot, ObjectReading)>,
    slow: Vec<String>,
    failing: Vec<String>,
    incomplete_history: Vec<String>,
    scans: Vec<String>,
    unverified: bool,
    /// What the next attempts to send get; `Accepted` when it runs out.
    answers: VecDeque<Answer>,
    /// The `op_id` of every attempt.
    attempts: Vec<String>,
    /// What reached the rooms.
    accepted: Vec<OutgoingOperation>,
    unsearchable: bool,
}

/// What becomes of an attempt to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Accepted,
    /// It reached the room, but the bot gets an error.
    AcceptedButLost,
    /// It reached the room, but the bot never hears back.
    AcceptedThenSilence,
    Failed,
    Refused,
    Silence,
}

pub(crate) const BOT: &str = "@bot:x";

#[derive(Default)]
pub(crate) struct FakeRooms(Mutex<State>);

impl FakeRooms {
    pub fn room(&self, id: &str, members: &[&str]) {
        let members = members.iter().map(|id| id.to_string()).collect();
        self.0.lock().unwrap().rooms.insert(id.to_owned(), members);
    }

    /// Shares an object in a room; later ones are newer. Returns its root id.
    pub fn share(&self, room_id: &str, kind: ObjectKind, reading: ObjectReading) -> String {
        let mut state = self.0.lock().unwrap();
        let number = state.objects.len() + 1;
        let root = IndexedRoot {
            room_id: room_id.to_owned(),
            root_event_id: format!("${number}"),
            kind,
            created_ts: number as i64,
        };
        let id = root.root_event_id.clone();
        state.objects.push((root, reading));
        id
    }

    pub fn share_list(&self, room_id: &str, title: &str, items: &[&str]) -> String {
        let reading = readable(list(title, items), true);
        self.share(room_id, ObjectKind::List, reading)
    }

    /// Changes what reading `root` gives.
    pub fn change(&self, root: &str, reading: ObjectReading) {
        let mut state = self.0.lock().unwrap();
        let object = state
            .objects
            .iter_mut()
            .find(|(known, _)| known.root_event_id == root);
        object.unwrap().1 = reading;
    }

    /// Reading `root` never ends.
    pub fn make_slow(&self, root: &str) {
        self.0.lock().unwrap().slow.push(root.to_owned());
    }

    /// Reading `root` fails.
    pub fn make_failing(&self, root: &str) {
        self.0.lock().unwrap().failing.push(root.to_owned());
    }

    pub fn hide_history(&self, room_id: &str) {
        let mut state = self.0.lock().unwrap();
        state.incomplete_history.push(room_id.to_owned());
    }

    /// What `root` is now.
    pub fn object(&self, root: &str) -> SharedObject {
        let state = self.0.lock().unwrap();
        let mut objects = state.objects.iter();
        let (_, reading) = objects.find(|(o, _)| o.root_event_id == root).unwrap();
        match reading {
            ObjectReading::Readable { object, .. } => object.clone(),
            other => panic!("not readable: {other:?}"),
        }
    }

    /// Halo no longer counts what the bot does.
    pub fn unverify_bot(&self) {
        self.0.lock().unwrap().unverified = true;
    }

    /// What the next attempts to send get.
    pub fn answer(&self, answers: &[Answer]) {
        self.0.lock().unwrap().answers.extend(answers);
    }

    /// Nobody can tell whether a change is in a room.
    pub fn make_unsearchable(&self, yes: bool) {
        self.0.lock().unwrap().unsearchable = yes;
    }

    /// The `op_id` of every attempt to send so far.
    pub fn attempts(&self) -> Vec<String> {
        self.0.lock().unwrap().attempts.clone()
    }

    /// The changes that reached the rooms.
    pub fn accepted(&self) -> Vec<OutgoingOperation> {
        self.0.lock().unwrap().accepted.clone()
    }

    /// The rooms searched so far.
    pub fn scans(&self) -> Vec<String> {
        self.0.lock().unwrap().scans.clone()
    }
}

#[async_trait]
impl SharedRoomPort for FakeRooms {
    async fn shared_rooms(&self, people: &[Person]) -> Result<Vec<SharedRoom>, PortError> {
        let mut ids: Vec<String> = self.0.lock().unwrap().rooms.keys().cloned().collect();
        ids.sort();
        let mut rooms = Vec::new();
        for id in ids {
            rooms.extend(self.shared_room(&id, people).await?);
        }
        Ok(rooms)
    }

    async fn shared_room(
        &self,
        room_id: &str,
        people: &[Person],
    ) -> Result<Option<SharedRoom>, PortError> {
        let state = self.0.lock().unwrap();
        let Some(ids) = state.rooms.get(room_id) else {
            return Ok(None);
        };
        let member = |id: &String| Member {
            person: Person::parse(id).unwrap(),
            display_name: Some(id[1..2].to_uppercase() + id[2..].split(':').next().unwrap()),
        };
        let members: Vec<Member> = ids.iter().map(member).collect();
        let is_shared = members.iter().any(|m| people.contains(&m.person));
        Ok(is_shared.then(|| SharedRoom {
            id: room_id.to_owned(),
            name: Some(format!("Room {room_id}")),
            only_us: members.len() == 1,
            members,
        }))
    }

    async fn scan(&self, room_id: &str, _: Duration) -> Result<RootScan, PortError> {
        let mut state = self.0.lock().unwrap();
        state.scans.push(room_id.to_owned());
        let roots = state.objects.iter().map(|(root, _)| root);
        Ok(RootScan {
            roots: roots
                .filter(|root| root.room_id == room_id)
                .cloned()
                .collect(),
            complete: !state.incomplete_history.iter().any(|id| id == room_id),
        })
    }

    async fn read(&self, room_id: &str, root: &str) -> Result<ObjectReading, PortError> {
        let (slow, failing, reading) = {
            let state = self.0.lock().unwrap();
            let object = state
                .objects
                .iter()
                .find(|(known, _)| known.root_event_id == root && known.room_id == room_id);
            (
                state.slow.iter().any(|id| id == root),
                state.failing.iter().any(|id| id == root),
                object.unwrap().1.clone(),
            )
        };
        if slow {
            std::future::pending::<()>().await;
        }
        if failing {
            return Err(PortError::Failed(anyhow::anyhow!("no answer")));
        }
        Ok(reading)
    }

    async fn writes_as(&self, _: &str) -> Result<Option<Person>, PortError> {
        let verified = !self.0.lock().unwrap().unverified;
        Ok(verified.then(|| person(BOT)))
    }

    async fn send(&self, _: &str, operation: &OutgoingOperation) -> Result<String, PortError> {
        let answer = {
            let mut state = self.0.lock().unwrap();
            state.attempts.push(operation.op_id.clone());
            let answer = state.answers.pop_front().unwrap_or(Answer::Accepted);
            use Answer::{Accepted, AcceptedButLost, AcceptedThenSilence};
            let arrives = matches!(answer, Accepted | AcceptedButLost | AcceptedThenSilence);
            let known = state.accepted.iter().any(|o| o.op_id == operation.op_id);
            if arrives && !known {
                state.accepted.push(operation.clone());
                let root = &operation.root_event_id;
                let mut objects = state.objects.iter_mut();
                let (_, reading) = objects.find(|(o, _)| o.root_event_id == *root).unwrap();
                if let ObjectReading::Readable { object, .. } = reading {
                    *object = operation.write.done_to(object, &person(BOT));
                }
            }
            answer
        };
        match answer {
            Answer::Accepted => Ok(format!("$sent-{}", operation.op_id)),
            Answer::AcceptedThenSilence | Answer::Silence => std::future::pending().await,
            Answer::AcceptedButLost | Answer::Failed => {
                Err(PortError::Failed(anyhow::anyhow!("no answer")))
            }
            Answer::Refused => Err(PortError::Refused(anyhow::anyhow!("forbidden"))),
        }
    }

    async fn find_operation(
        &self,
        _: &str,
        _: &str,
        op_id: &str,
    ) -> Result<Option<String>, PortError> {
        let state = self.0.lock().unwrap();
        if state.unsearchable {
            return Err(PortError::Failed(anyhow::anyhow!("no answer")));
        }
        let found = state.accepted.iter().any(|o| o.op_id == op_id);
        Ok(found.then(|| format!("$sent-{op_id}")))
    }
}

/// Services over `rooms`, with an account per name in `accounts` that holds the
/// Matrix id `@<name>:x`.
pub(crate) async fn services_with(
    pool: &PgPool,
    rooms: &Arc<FakeRooms>,
    accounts: &[&str],
) -> (AppServices, Vec<AccountId>) {
    crate::db::migrate::run_migrations_unlocked(pool).await;
    let mut ids = Vec::new();
    for name in accounts {
        let account = AccountId::from_seed(name);
        crate::db::pool::seed_account(pool, &account).await;
        let identity = PlatformIdentity::matrix(&format!("@{name}:x")).unwrap();
        assert!(identities::bind(pool, &account, &identity).await.unwrap());
        ids.push(account);
    }
    let services = AppServices::new(pool).with_shared_rooms(rooms.clone());
    (services, ids)
}

pub(crate) fn readable(object: SharedObject, complete: bool) -> ObjectReading {
    ObjectReading::Readable { object, complete }
}

fn person(id: &str) -> Person {
    Person::parse(id).unwrap()
}

/// A list `@ann:x` started, with open items.
pub(crate) fn list(title: &str, items: &[&str]) -> SharedObject {
    let items = items
        .iter()
        .enumerate()
        .map(|(n, text)| NewItem::new(format!("i{n}"), text.to_string(), None, None).unwrap());
    let root = ListRoot::new(title.to_owned(), ListMode::Todo, items.collect()).unwrap();
    SharedObject::List(reduce_list(root, person("@ann:x"), Vec::new()))
}

/// A list `@ann:x` started, with open items: text, whose it is, when it is due.
pub(crate) fn assigned_list(title: &str, items: &[(&str, &str, Option<&str>)]) -> SharedObject {
    let items = items.iter().enumerate().map(|(n, (text, who, due))| {
        let due = due.map(str::to_owned);
        NewItem::new(format!("i{n}"), text.to_string(), Some(person(who)), due).unwrap()
    });
    let root = ListRoot::new(title.to_owned(), ListMode::Todo, items.collect()).unwrap();
    SharedObject::List(reduce_list(root, person("@ann:x"), Vec::new()))
}

/// A ledger in which `@ann:x` paid `amount_minor`, split with `@bob:x`.
pub(crate) fn ledger(title: &str, currency: &str, what: &str, amount_minor: i64) -> SharedObject {
    let root = LedgerRoot::new(title.to_owned(), currency.to_owned()).unwrap();
    let split = Split::Equal(vec![person("@ann:x"), person("@bob:x")]);
    let expense = Expense::new(
        "e1".into(),
        person("@ann:x"),
        amount_minor,
        what.to_owned(),
        split,
    );
    let operation = Operation {
        event_id: "$op".into(),
        sender: person("@ann:x"),
        timestamp: 1,
        op_id: "op1".into(),
        counts: true,
        action: Some(LedgerAction::AddExpense(expense.unwrap())),
    };
    SharedObject::Ledger(reduce_ledger(root, person("@ann:x"), vec![operation]))
}
