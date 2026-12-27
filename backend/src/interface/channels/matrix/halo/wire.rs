//! Reads Halo's events into shared objects, as its `InteractiveCodec` does, and
//! writes the bot's own changes the same way.
//!
//! A value of the wrong type is malformed, never converted and never taken for
//! a missing one: read as missing, an operation could pass for a new object.

use serde_json::{json, Map, Value};
use unicode_segmentation::UnicodeSegmentation;

use super::OBJECT_KEY;
use crate::application::shared_objects::OutgoingOperation;
use crate::domain::shared_objects::{
    reduce_ledger, reduce_list, Expense, LedgerAction, LedgerRoot, ListAction, ListMode, ListRoot,
    NewItem, ObjectKind, Operation, Person, Settlement, SharedObject, Split, Write,
};

pub const UPDATE_EVENT_TYPE: &str = "one.mbm.halo.interactive.update";
const LIST: &str = "organize.list";
const LEDGER: &str = "manage.ledger";
/// The only version of both formats so far.
const VERSION: i64 = 1;
const MAX_CONTENT_BYTES: usize = 16 * 1024;
const MAX_OP_ID_CHARACTERS: usize = 64;
const MAX_EVENT_ID_BYTES: usize = 255;

/// An event as the room holds it, decrypted.
#[derive(Debug, Clone, Copy)]
pub struct RawEvent<'a> {
    pub event_id: &'a str,
    pub event_type: &'a str,
    pub sender: &'a str,
    /// The server's time in milliseconds.
    pub timestamp: i64,
    pub content: &'a Value,
    pub redacted: bool,
    /// False when nobody can prove who sent it.
    pub counts: bool,
}

/// What one event says about a list or a ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    ListRoot(ListRoot),
    LedgerRoot(LedgerRoot),
    /// `root` is the event id of the list it changes.
    ListOperation {
        root: String,
        operation: Operation<ListAction>,
    },
    LedgerOperation {
        root: String,
        operation: Operation<LedgerAction>,
    },
}

/// `None` for anything that is no list or ledger event, or is malformed. An
/// operation Halo cannot carry out is still one, because it uses up its id.
pub fn decode(event: &RawEvent<'_>) -> Option<Decoded> {
    let envelope = Envelope::read(event.event_type, event.content)?;
    let data = envelope.data;
    match (envelope.part, envelope.kind) {
        (Part::Root, ObjectKind::List) => list_root(data).map(Decoded::ListRoot),
        (Part::Root, ObjectKind::Ledger) => ledger_root(data).map(Decoded::LedgerRoot),
        (Part::Operation { root, op, op_id }, ObjectKind::List) => Some(Decoded::ListOperation {
            root: root.to_owned(),
            operation: operation(event, op_id, list_action(op, data))?,
        }),
        (Part::Operation { root, op, op_id }, ObjectKind::Ledger) => {
            Some(Decoded::LedgerOperation {
                root: root.to_owned(),
                operation: operation(event, op_id, ledger_action(op, data))?,
            })
        }
    }
}

/// The object `root` created, after what `events` did to it. The events may be
/// in any order and include others. `None` when `root` created no list or
/// ledger, was deleted, or came from someone who can't be proven.
pub fn read_object(root: &RawEvent<'_>, events: &[RawEvent<'_>]) -> Option<SharedObject> {
    if root.redacted || !root.counts {
        return None;
    }
    let creator = Person::parse(root.sender).ok()?;
    let decoded = events.iter().filter_map(decode);
    match decode(root)? {
        Decoded::ListRoot(list) => {
            let operations = decoded.filter_map(|event| match event {
                Decoded::ListOperation {
                    root: of,
                    operation,
                } if of == root.event_id => Some(operation),
                _ => None,
            });
            let state = reduce_list(list, creator, operations.collect());
            Some(SharedObject::List(state))
        }
        Decoded::LedgerRoot(ledger) => {
            let operations = decoded.filter_map(|event| match event {
                Decoded::LedgerOperation {
                    root: of,
                    operation,
                } if of == root.event_id => Some(operation),
                _ => None,
            });
            let state = reduce_ledger(ledger, creator, operations.collect());
            Some(SharedObject::Ledger(state))
        }
        Decoded::ListOperation { .. } | Decoded::LedgerOperation { .. } => None,
    }
}

/// Which kind of object this event creates, without checking its contents or
/// its sender: enough to remember where to look, not to show anything.
pub fn root_kind(event_json: &str) -> Option<ObjectKind> {
    let event: Value = serde_json::from_str(event_json).ok()?;
    let envelope = Envelope::read(event.get("type")?.as_str()?, event.get("content")?)?;
    matches!(envelope.part, Part::Root).then_some(envelope.kind)
}

/// The content of the [`UPDATE_EVENT_TYPE`] event that makes this change, or
/// `None` when it is larger than Halo reads.
pub fn encode(operation: &OutgoingOperation) -> Option<Value> {
    let (kind, data) = match &operation.write {
        Write::AddItem(item) => (LIST, json!({ "item": item_json(item) })),
        Write::CheckItem { item, checked } => (LIST, json!({ "item": item, "checked": checked })),
        Write::RemoveItem { item } => (LIST, json!({ "item": item })),
        Write::AddExpense(expense) => (LEDGER, json!({ "expense": expense_json(expense) })),
        Write::VoidExpense { expense } => (LEDGER, json!({ "expense": expense })),
    };
    let mut object = json!({
        "kind": kind,
        "v": VERSION,
        "op": operation.write.kind().as_str(),
        "op_id": operation.op_id,
        "data": data,
    });
    if let Some(person) = &operation.requested_by {
        // The bot's word, not proof. Halo ignores fields it does not know.
        object["via"] = json!({ "requested_by": person.as_str() });
    }
    let content = json!({
        "m.relates_to": { "rel_type": "m.reference", "event_id": operation.root_event_id },
        OBJECT_KEY: object,
    });
    is_small_enough(&content).then_some(content)
}

fn item_json(item: &NewItem) -> Value {
    let mut json = json!({ "id": item.id(), "text": item.text() });
    // What is not set is left out, as in Halo.
    if let Some(person) = item.assignee() {
        json["assignee"] = person.as_str().into();
    }
    if let Some(due) = item.due() {
        json["due"] = due.into();
    }
    json
}

fn expense_json(expense: &Expense) -> Value {
    let split = match expense.split() {
        Split::Equal(people) => {
            let between: Vec<&str> = people.iter().map(Person::as_str).collect();
            json!({ "type": "equal", "between": between })
        }
        Split::Amounts(shares) => {
            let shares: Map<String, Value> = shares
                .iter()
                .map(|(person, share)| (person.as_str().to_owned(), json!(share)))
                .collect();
            json!({ "type": "amounts", "shares": shares })
        }
    };
    json!({
        "id": expense.id(),
        "payer": expense.payer().as_str(),
        "amount_minor": expense.amount_minor(),
        "description": expense.description(),
        "split": split,
    })
}

/// Halo ignores larger events.
fn is_small_enough(content: &Value) -> bool {
    serde_json::to_vec(content).is_ok_and(|json| json.len() <= MAX_CONTENT_BYTES)
}

/// The part every kind of object shares.
struct Envelope<'a> {
    kind: ObjectKind,
    part: Part<'a>,
    data: &'a Value,
}

enum Part<'a> {
    Root,
    Operation {
        root: &'a str,
        op: &'a str,
        op_id: &'a str,
    },
}

impl<'a> Envelope<'a> {
    fn read(event_type: &str, content: &'a Value) -> Option<Self> {
        let object = content.get(OBJECT_KEY)?;
        let kind = match object.get("kind")?.as_str()? {
            LIST => ObjectKind::List,
            LEDGER => ObjectKind::Ledger,
            _ => return None,
        };
        let data = object.get("data").filter(|data| data.is_object())?;
        if whole_number(object.get("v")?)? != VERSION || !is_small_enough(content) {
            return None;
        }

        let relation = |key| content.get("m.relates_to")?.get(key)?.as_str();
        // An edit holds whatever its editor wrote; alone it could pass for a root.
        if relation("rel_type") == Some("m.replace") {
            return None;
        }
        let reference = (relation("rel_type") == Some("m.reference"))
            .then(|| relation("event_id"))
            .flatten()
            .filter(|id| is_event_id(id));
        let op = optional_text(object, "op")?;
        let op_id = optional_text(object, "op_id")?;
        let msgtype = content.get("msgtype").and_then(Value::as_str);

        let part = match (event_type, reference) {
            ("m.room.message", None) => {
                let is_text = matches!(msgtype, Some("m.text" | "m.notice"));
                (is_text && op.is_none()).then_some(Part::Root)?
            }
            ("m.room.message" | UPDATE_EVENT_TYPE, Some(root)) => Part::Operation {
                root,
                op: op.filter(|op| !op.is_empty())?,
                op_id: op_id.filter(|id| is_op_id(id))?,
            },
            _ => return None,
        };
        Some(Self { kind, part, data })
    }
}

fn operation<A>(event: &RawEvent<'_>, op_id: &str, action: Option<A>) -> Option<Operation<A>> {
    Some(Operation {
        event_id: event.event_id.to_owned(),
        sender: Person::parse(event.sender).ok()?,
        timestamp: event.timestamp,
        op_id: op_id.to_owned(),
        counts: event.counts && !event.redacted,
        action,
    })
}

fn list_root(data: &Value) -> Option<ListRoot> {
    let mode = match data.get("mode")?.as_str()? {
        "checklist" => ListMode::Checklist,
        "todo" => ListMode::Todo,
        _ => return None,
    };
    let items = data.get("items")?.as_array()?;
    let items = items.iter().map(new_item).collect::<Option<_>>()?;
    ListRoot::new(text(data, "title")?, mode, items).ok()
}

fn list_action(op: &str, data: &Value) -> Option<ListAction> {
    let item = || text(data, "item");
    Some(match op {
        "item.add" => ListAction::Add(new_item(data.get("item")?)?),
        "item.check" => ListAction::Check {
            item: item()?,
            checked: data.get("checked")?.as_bool()?,
        },
        "item.edit" => ListAction::Edit {
            item: item()?,
            text: text(data, "text")?,
        },
        "item.remove" => ListAction::Remove { item: item()? },
        "item.assign" => ListAction::Assign {
            item: item()?,
            assignee: optional_person(data, "assignee")?,
        },
        "item.due" => ListAction::Due {
            item: item()?,
            due: optional_text(data, "due")?.map(str::to_owned),
        },
        "list.close" => ListAction::Close,
        "list.reopen" => ListAction::Reopen,
        _ => return None,
    })
}

fn new_item(item: &Value) -> Option<NewItem> {
    let due = optional_text(item, "due")?.map(str::to_owned);
    let assignee = optional_person(item, "assignee")?;
    NewItem::new(text(item, "id")?, text(item, "text")?, assignee, due).ok()
}

fn ledger_root(data: &Value) -> Option<LedgerRoot> {
    LedgerRoot::new(text(data, "title")?, text(data, "currency")?).ok()
}

fn ledger_action(op: &str, data: &Value) -> Option<LedgerAction> {
    Some(match op {
        "expense.add" => {
            let expense = data.get("expense")?;
            LedgerAction::AddExpense(
                Expense::new(
                    text(expense, "id")?,
                    person(expense.get("payer")?)?,
                    whole_number(expense.get("amount_minor")?)?,
                    text(expense, "description")?,
                    split(expense.get("split")?)?,
                )
                .ok()?,
            )
        }
        "settle.add" => {
            let settlement = data.get("settlement")?;
            LedgerAction::AddSettlement(
                Settlement::new(
                    text(settlement, "id")?,
                    person(settlement.get("from")?)?,
                    person(settlement.get("to")?)?,
                    whole_number(settlement.get("amount_minor")?)?,
                )
                .ok()?,
            )
        }
        "expense.void" => LedgerAction::VoidExpense(voided_id(data)?),
        "settle.void" => LedgerAction::VoidSettlement(voided_id(data)?),
        _ => return None,
    })
}

/// Either key names the entry; the operation says which kind of entry it is.
fn voided_id(data: &Value) -> Option<String> {
    let id = match optional_text(data, "expense")? {
        Some(id) => id,
        None => optional_text(data, "settlement")??,
    };
    Some(id.to_owned())
}

fn split(split: &Value) -> Option<Split> {
    match split.get("type")?.as_str()? {
        "equal" => {
            let between = split.get("between")?.as_array()?;
            let people = between.iter().map(person).collect::<Option<_>>()?;
            Some(Split::Equal(people))
        }
        "amounts" => {
            let shares = split.get("shares")?.as_object()?;
            let shares = shares
                .iter()
                .map(|(id, share)| Some((Person::parse(id).ok()?, whole_number(share)?)))
                .collect::<Option<_>>()?;
            Some(Split::Amounts(shares))
        }
        _ => None,
    }
}

fn text(object: &Value, key: &str) -> Option<String> {
    object.get(key)?.as_str().map(str::to_owned)
}

/// The inner `None` is an absent or `null` field, the outer one the wrong type.
fn optional_text<'a>(object: &'a Value, key: &str) -> Option<Option<&'a str>> {
    match object.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(value) => value.as_str().map(Some),
    }
}

fn person(id: &Value) -> Option<Person> {
    Person::parse(id.as_str()?).ok()
}

fn optional_person(object: &Value, key: &str) -> Option<Option<Person>> {
    match optional_text(object, key)? {
        None => Some(None),
        Some(id) => Person::parse(id).ok().map(Some),
    }
}

/// Halo also accepts a whole number written as `90.0` or `9e1`. One beyond an
/// `i64` becomes its largest value, which no field allows.
fn whole_number(number: &Value) -> Option<i64> {
    number.as_i64().or_else(|| {
        number
            .as_f64()
            .filter(|n| n.fract() == 0.0)
            .map(|n| n as i64)
    })
}

fn is_event_id(id: &str) -> bool {
    id.len() <= MAX_EVENT_ID_BYTES
        && !id.contains(char::is_whitespace)
        && id.strip_prefix('$').is_some_and(|rest| !rest.is_empty())
}

/// 1 to 64 of what a person sees as one character.
fn is_op_id(id: &str) -> bool {
    !id.is_empty() && id.graphemes(true).nth(MAX_OP_ID_CHARACTERS).is_none()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ANN: &str = "@ann:x.org";

    fn event<'a>(event_type: &'a str, content: &'a Value) -> RawEvent<'a> {
        RawEvent {
            event_id: "$event",
            event_type,
            sender: ANN,
            timestamp: 1,
            content,
            redacted: false,
            counts: true,
        }
    }

    fn root(kind: &str, data: Value) -> Value {
        json!({ "msgtype": "m.text", "body": "…",
            OBJECT_KEY: { "kind": kind, "v": 1, "data": data } })
    }

    fn list() -> Value {
        root(
            "organize.list",
            json!({ "title": "Groceries", "mode": "todo", "items": [] }),
        )
    }

    fn update(kind: &str, op: &str, data: Value) -> Value {
        json!({ "m.relates_to": { "rel_type": "m.reference", "event_id": "$root" },
            OBJECT_KEY: { "kind": kind, "v": 1, "op": op, "op_id": "1", "data": data } })
    }

    fn is_root(content: &Value) -> bool {
        matches!(
            decode(&event("m.room.message", content)),
            Some(Decoded::ListRoot(_))
        )
    }

    fn ledger_does(op: &str, data: Value) -> Option<LedgerAction> {
        let content = update("manage.ledger", op, data);
        match decode(&event(UPDATE_EVENT_TYPE, &content)) {
            Some(Decoded::LedgerOperation { operation, .. }) => operation.action,
            other => panic!("not a ledger operation: {other:?}"),
        }
    }

    fn expense(amount: Value) -> Value {
        json!({ "expense": { "id": "a1", "payer": ANN, "amount_minor": amount,
            "description": "Dinner", "split": { "type": "equal", "between": [ANN] } } })
    }

    #[test]
    fn a_whole_number_may_be_written_with_a_decimal_point() {
        let amount = |json: &str| {
            let data = expense(serde_json::from_str(json).unwrap());
            match ledger_does("expense.add", data)? {
                LedgerAction::AddExpense(expense) => expense.shares().values().next().copied(),
                other => panic!("not an expense: {other:?}"),
            }
        };
        for json in ["90", "90.0", "9e1"] {
            assert_eq!(amount(json), Some(90), "{json}");
        }
        for json in [
            "90.5",
            "true",
            "\"90\"",
            "null",
            "[90]",
            "1e30",
            "18446744073709551615",
        ] {
            assert_eq!(amount(json), None, "{json}");
        }
    }

    #[test]
    fn a_version_is_a_whole_number() {
        let with_version = |v: Value| {
            let mut content = list();
            content[OBJECT_KEY]["v"] = v;
            is_root(&content)
        };
        assert!(with_version(json!(1)));
        assert!(with_version(json!(1.0)));
        for v in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(true),
            json!("1"),
            json!(2),
        ] {
            assert!(!with_version(v.clone()), "{v}");
        }
    }

    #[test]
    fn content_is_at_most_16_kib() {
        let with_size = |bytes: usize| {
            let mut content = list();
            let missing = bytes - serde_json::to_vec(&content).unwrap().len();
            content["body"] = json!(format!("…{}", "a".repeat(missing)));
            is_root(&content)
        };
        assert!(with_size(16 * 1024));
        assert!(!with_size(16 * 1024 + 1));
    }

    #[test]
    fn a_wrong_first_key_of_a_void_is_not_skipped() {
        let void = |data| ledger_does("expense.void", data);
        let voids_a1 = Some(LedgerAction::VoidExpense("a1".into()));
        assert_eq!(void(json!({ "expense": "a1", "settlement": 5 })), voids_a1);
        assert_eq!(
            void(json!({ "expense": null, "settlement": "a1" })),
            voids_a1
        );
        assert_eq!(void(json!({ "expense": 5, "settlement": "a1" })), None);
        assert_eq!(void(json!({})), None);
    }

    #[test]
    fn an_unreadable_operation_is_still_one() {
        assert_eq!(ledger_does("expense.add", json!({})), None);
        assert_eq!(ledger_does("expense.dance", json!({})), None);
        // An array holds the right values, but is no object.
        assert_eq!(
            ledger_does(
                "settle.add",
                json!({ "settlement": ["s1", ANN, "@b:x", 5] })
            ),
            None
        );
    }

    // Halo's file tests most of the shared rules with dice, which are nothing to
    // us either way, so they are repeated here with lists and ledgers.

    #[test]
    fn a_root_is_a_text_or_a_notice_without_an_operation() {
        let with = |key: &str, value: Value| {
            let mut content = list();
            content[key] = value;
            is_root(&content)
        };
        assert!(with("msgtype", json!("m.text")));
        assert!(with("msgtype", json!("m.notice")));
        assert!(!with("msgtype", json!("m.image")));
        assert!(!with("msgtype", Value::Null));

        let with_op = |key: &str, value: Value| {
            let mut content = list();
            content[OBJECT_KEY][key] = value;
            is_root(&content)
        };
        assert!(with_op("op", Value::Null));
        for op in [json!("list.close"), json!(""), json!(5)] {
            assert!(!with_op("op", op.clone()), "{op}");
        }
        assert!(!with_op("op_id", json!(5)));
    }

    #[test]
    fn an_operation_needs_a_name_and_an_object() {
        let with = |key: &str, value: Value| {
            let mut content = update("organize.list", "list.close", json!({}));
            content[OBJECT_KEY][key] = value;
            decode(&event(UPDATE_EVENT_TYPE, &content)).is_some()
        };
        assert!(with("op", json!("list.close")));
        assert!(!with("op", json!("")));
        assert!(!with("op", Value::Null));
        for data in [json!([]), json!("x"), Value::Null] {
            assert!(!with("data", data.clone()), "{data}");
        }
    }

    #[test]
    fn a_ledger_takes_only_its_own_operations() {
        let ledger = root(
            "manage.ledger",
            json!({ "title": "Trip", "currency": "EUR" }),
        );
        let ledger = event("m.room.message", &ledger);
        let mine = update("manage.ledger", "expense.add", expense(json!(90)));
        let entries = |root_id: &str| {
            let root = RawEvent {
                event_id: root_id,
                ..ledger
            };
            match read_object(&root, &[event(UPDATE_EVENT_TYPE, &mine)]) {
                Some(SharedObject::Ledger(ledger)) => ledger.entries().len(),
                other => panic!("not a ledger: {other:?}"),
            }
        };
        assert_eq!(entries("$root"), 1);
        assert_eq!(entries("$other"), 0);
    }

    #[test]
    fn an_update_that_names_no_event_changes_nothing() {
        let valid = update("organize.list", "list.close", json!({}));
        assert!(decode(&event(UPDATE_EVENT_TYPE, &valid)).is_some());
        // Neither is it a root, though a message like this would be one.
        assert_eq!(decode(&event(UPDATE_EVENT_TYPE, &list())), None);
        assert_eq!(decode(&event("m.sticker", &list())), None);
        let long = format!("${}", "a".repeat(255));
        for id in ["root", "$", "", "$a b", long.as_str()] {
            let mut content = valid.clone();
            content["m.relates_to"]["event_id"] = json!(id);
            assert_eq!(decode(&event(UPDATE_EVENT_TYPE, &content)), None, "{id:?}");
        }
    }

    #[test]
    fn a_sender_who_is_no_person_starts_and_changes_nothing() {
        let content = list();
        let nobody = RawEvent {
            sender: "ann",
            ..event("m.room.message", &content)
        };
        assert_eq!(read_object(&nobody, &[]), None);
        let content = update("organize.list", "list.close", json!({}));
        let nobody = RawEvent {
            sender: "ann",
            ..event(UPDATE_EVENT_TYPE, &content)
        };
        assert_eq!(decode(&nobody), None);
    }

    #[test]
    fn an_operation_is_no_object() {
        let content = update("organize.list", "list.close", json!({}));
        assert_eq!(read_object(&event(UPDATE_EVENT_TYPE, &content), &[]), None);
    }

    #[test]
    fn the_kind_of_a_root_needs_no_valid_contents() {
        let kind = |event_type: &str, content: &Value| {
            root_kind(&json!({ "type": event_type, "content": content }).to_string())
        };
        assert_eq!(kind("m.room.message", &list()), Some(ObjectKind::List));
        let empty = root("manage.ledger", json!({}));
        assert_eq!(kind("m.room.message", &empty), Some(ObjectKind::Ledger));
        let wheel = root("play.wheel", json!({}));
        assert_eq!(kind("m.room.message", &wheel), None);
        let close = update("organize.list", "list.close", json!({}));
        assert_eq!(kind(UPDATE_EVENT_TYPE, &close), None);
        assert_eq!(kind("m.room.message", &json!({})), None);
        assert_eq!(root_kind("not json"), None);
    }
}
