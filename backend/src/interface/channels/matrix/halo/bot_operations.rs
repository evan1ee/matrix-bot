//! What the bot sends, and that Halo's rules read it as intended.
//!
//! `contracts/halo/bot_operations.json` has the shape of Halo's own test cases,
//! so that Halo can run them too.

use serde_json::{json, Value};

use super::conformance::{run, Case};
use super::{encode, UPDATE_EVENT_TYPE};
use crate::application::shared_objects::OutgoingOperation;
use crate::domain::shared_objects::{
    expense_to_add, item_to_add, Expense, NewItem, Person, Split, Write,
};

const CASES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../contracts/halo/bot_operations.json"
));

fn person(id: &str) -> Person {
    Person::parse(id).unwrap()
}

fn item(id: &str, text: &str, due: Option<&str>) -> NewItem {
    let due = due.map(|day| day.parse().unwrap());
    item_to_add(id.into(), text, due).unwrap()
}

fn expense(id: &str, amount: i64, what: &str, split: Split) -> Expense {
    expense_to_add(id.into(), person("@ann:x.org"), amount, what, split).unwrap()
}

/// The changes in the file, in its order. `None` in the end: from an account
/// with several people in the room.
fn writes() -> Vec<(Write, Option<&'static str>)> {
    let (ann, bob) = ("@ann:x.org", "@bob:x.org");
    let both = Split::Equal(vec![person(ann), person(bob)]);
    let exact = Split::Amounts([(person(ann), 1), (person(bob), 998)].into());
    let check = |checked| Write::CheckItem {
        item: "milk".into(),
        checked,
    };
    vec![
        (Write::AddItem(item("b1", "Eggs", None)), Some(ann)),
        (
            Write::AddItem(item("b2", "Käse 🧀", Some("2027-01-02"))),
            Some(bob),
        ),
        (check(true), Some(ann)),
        (check(false), None),
        (check(true), Some(bob)),
        (Write::RemoveItem { item: "b1".into() }, Some(ann)),
        (
            Write::AddExpense(expense("e1", 1001, "Dinner", both.clone())),
            Some(ann),
        ),
        (
            Write::AddExpense(expense("e2", 999, "Tickets", exact)),
            Some(bob),
        ),
        (
            Write::AddExpense(expense("e3", 400, "Coffee", both)),
            Some(ann),
        ),
        (
            Write::VoidExpense {
                expense: "e3".into(),
            },
            Some(ann),
        ),
    ]
}

#[test]
fn the_bot_sends_exactly_what_the_file_says() {
    let cases: Value = serde_json::from_str(CASES).unwrap();
    let mut sent = Vec::new();
    for case in cases.as_array().unwrap() {
        for event in case["events"].as_array().unwrap() {
            if event["sender"] == "@bot:x.org" {
                assert_eq!(event["type"], UPDATE_EVENT_TYPE);
                sent.push(event["content"].clone());
            }
        }
    }
    let ours: Vec<Value> = (1..)
        .zip(writes())
        .map(|(n, (write, requested_by))| {
            let is_list = write.kind().as_str().starts_with("item");
            let operation = OutgoingOperation {
                root_event_id: if is_list { "$list" } else { "$ledger" }.into(),
                op_id: format!("op{n}"),
                requested_by: requested_by.map(person),
                write,
            };
            encode(&operation).unwrap()
        })
        .collect();
    assert_eq!(ours, sent);
}

#[test]
fn halos_rules_read_it_as_intended() {
    let cases: Vec<Case> = serde_json::from_str(CASES).unwrap();
    assert_eq!(run(&cases), (1, 1));
}

#[test]
fn what_halo_would_not_read_is_not_sent() {
    // One character to a person, 81 bytes to a server.
    let text = format!("a{}", "\u{301}".repeat(40)).repeat(200);
    let write = |text: &str| OutgoingOperation {
        root_event_id: "$list".into(),
        op_id: "op".into(),
        requested_by: None,
        write: Write::AddItem(item("a", text, None)),
    };
    assert_eq!(encode(&write(&text)), None);
    let content = encode(&write(&text[..81 * 190])).unwrap();
    assert_eq!(content["one.mbm.halo.interactive"].get("via"), None);
    assert_eq!(
        content["m.relates_to"],
        json!({ "rel_type": "m.reference", "event_id": "$list" })
    );
}
