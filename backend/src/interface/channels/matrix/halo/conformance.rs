//! Halo's own test cases, run through our reader and rules.
//!
//! Every case is compared. What Halo reads as another kind of object must give
//! nothing here, and a kind, field or origin this file does not know fails.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{read_object, root_kind, RawEvent};
use crate::domain::shared_objects::{
    EntryValue, LedgerEntry, LedgerState, ListItem, ListMode, ListState, ObjectKind, SharedObject,
};

const CASES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../contracts/halo/interactive_v1.json"
));

/// Objects that are none of the bot's business.
const OTHER_KINDS: [&str; 4] = ["wheel", "card", "dice", "coinNotice"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Case {
    name: String,
    events: Vec<Event>,
    /// By the event id of the object's root.
    expected: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Event {
    #[serde(rename = "eventID")]
    event_id: String,
    r#type: String,
    sender: String,
    timestamp: i64,
    content: Value,
    #[serde(default)]
    redacted: bool,
    #[serde(default)]
    origin: Origin,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Origin {
    #[default]
    Proven,
    /// From a room without encryption, where everything counts.
    Clear,
    Unproven,
}

impl Event {
    fn raw(&self) -> RawEvent<'_> {
        RawEvent {
            event_id: &self.event_id,
            event_type: &self.r#type,
            sender: &self.sender,
            timestamp: self.timestamp,
            content: &self.content,
            redacted: self.redacted,
            counts: self.origin != Origin::Unproven,
        }
    }

    fn root_kind(&self) -> Option<ObjectKind> {
        root_kind(&json!({ "type": self.r#type, "content": self.content }).to_string())
    }
}

/// An object the way Halo's file writes it.
fn as_halo_writes(object: &SharedObject) -> Value {
    match object {
        SharedObject::List(list) => list_json(list),
        SharedObject::Ledger(ledger) => ledger_json(ledger),
    }
}

fn list_json(list: &ListState) -> Value {
    json!({
        "kind": "list",
        "title": list.title(),
        "mode": match list.mode() {
            ListMode::Checklist => "checklist",
            ListMode::Todo => "todo",
        },
        "creator": list.creator().as_str(),
        "closed": list.is_closed(),
        "items": list.items().iter().map(item_json).collect::<Vec<_>>(),
    })
}

fn item_json(item: &ListItem) -> Value {
    let mut json = json!({
        "id": item.id,
        "text": item.text,
        "creator": item.creator.as_str(),
        "checked": item.is_checked(),
    });
    // Halo leaves out what is not set.
    let optional = [
        ("checkedBy", item.checked_by.as_ref().map(|p| p.as_str())),
        ("assignee", item.assignee.as_ref().map(|p| p.as_str())),
        ("due", item.due.as_deref()),
    ];
    for (key, value) in optional {
        if let Some(value) = value {
            json[key] = value.into();
        }
    }
    json
}

fn ledger_json(ledger: &LedgerState) -> Value {
    let balances: Map<_, _> = ledger
        .balances()
        .iter()
        .map(|(person, balance)| (person.as_str().to_owned(), json!(balance)))
        .collect();
    let transfers: Vec<_> = ledger
        .settle_up()
        .iter()
        .map(|t| format!("{} > {} {}", t.from.as_str(), t.to.as_str(), t.amount_minor))
        .collect();
    json!({
        "kind": "ledger",
        "title": ledger.title(),
        "currency": ledger.currency(),
        "creator": ledger.creator().as_str(),
        "entries": ledger.entries().iter().map(entry_json).collect::<Vec<_>>(),
        "balances": balances,
        "transfers": transfers,
    })
}

fn entry_json(entry: &LedgerEntry) -> Value {
    let (prefix, text) = match &entry.value {
        EntryValue::Expense(expense) => ("e", expense.description().to_owned()),
        EntryValue::Settlement(paid) => (
            "s",
            format!("{} > {}", paid.from().as_str(), paid.to().as_str()),
        ),
    };
    json!({
        "id": format!("{prefix}:{}", entry.value.id()),
        "text": text,
        "amount": entry.value.amount_minor(),
        "addedBy": entry.added_by.as_str(),
        "voided": entry.voided,
    })
}

#[test]
fn every_case_reads_as_in_halo() {
    let cases: Vec<Case> = serde_json::from_str(CASES).unwrap();
    let (lists, ledgers) = run(&cases);
    assert!(lists > 0 && ledgers > 0, "{lists} lists, {ledgers} ledgers");
}

/// Compares what every case expects with what we read, and returns how many
/// lists and ledgers that were.
pub(super) fn run(cases: &[Case]) -> (usize, usize) {
    let (mut lists, mut ledgers) = (0, 0);
    for case in cases {
        let events: Vec<_> = case.events.iter().map(Event::raw).collect();
        let mut read = BTreeMap::new();
        for (event, raw) in case.events.iter().zip(&events) {
            let Some(object) = read_object(raw, &events) else {
                continue;
            };
            let kind = match object {
                SharedObject::List(_) => ObjectKind::List,
                SharedObject::Ledger(_) => ObjectKind::Ledger,
            };
            assert_eq!(event.root_kind(), Some(kind), "{}", case.name);
            read.insert(event.event_id.clone(), as_halo_writes(&object));
        }

        let mut expected = case.expected.clone();
        expected.retain(|_, object| match object["kind"].as_str() {
            Some("list") => {
                lists += 1;
                true
            }
            Some("ledger") => {
                ledgers += 1;
                true
            }
            Some(kind) if OTHER_KINDS.contains(&kind) => false,
            kind => panic!("{}: unknown kind {kind:?}", case.name),
        });
        assert_eq!(read, expected, "{}", case.name);
    }
    (lists, ledgers)
}
