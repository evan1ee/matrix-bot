//! AI and MCP tools for Halo's shared lists and expense ledgers: the reading
//! ones here, the changing ones in `write`. The audience comes from the
//! caller, never from the model.

mod write;

use serde_json::{json, Value};
use tracing::error;

use crate::application::shared_objects::{
    Audience, Content, Found, LedgerReading, ListedObject, People,
};
use crate::application::{AppError, AppServices};
use crate::domain::accounts::AccountId;
use crate::domain::shared_objects::{
    amount_text, EntryValue, LedgerEntry, LedgerState, ListItem, ListState, Person,
};
use crate::infrastructure::inference::llm::ToolDefinition;

/// Their arguments and results hold what people share, so neither is logged;
/// and an agent run, which nobody is watching, may not call them.
pub const SHARED_TOOLS: &[&str] = &[
    LIST,
    GET,
    write::ADD_ITEM,
    write::CHECK_ITEM,
    write::ADD_EXPENSE,
    write::UNDO,
];
/// The ones whose results hold other people's words. The others repeat only
/// what they were asked to do.
pub const SHARED_READ_TOOLS: &[&str] = &[LIST, GET];

const LIST: &str = "list_shared_objects";
const GET: &str = "get_shared_object";

/// Longest name to look for, in characters.
const MAX_NAME_CHARS: usize = 500;
/// Open items per list in the overview.
const OVERVIEW_ITEMS: usize = 10;
/// Newest ledger entries in one result.
const MAX_ENTRIES: usize = 50;

const WHEN: &str = "Use this only when the user asks about a list or expenses they share with \
other people. Never call it on your own initiative, for example to enrich a summary or a \
reflection. \"My todos\" and \"remind me\" are personal: use the todo and reminder tools. If it is \
unclear which one is meant, ask.";

pub fn tool_definitions() -> Vec<ToolDefinition> {
    let mut tools = vec![
        ToolDefinition::function(
            LIST,
            format!("List the to-do lists and expense ledgers the user shares with others in chat rooms, with open items and balances. {WHEN}"),
            json!({ "type": "object", "properties": {} }),
        ),
        ToolDefinition::function(
            GET,
            format!("Read one shared to-do list or expense ledger in full: items, entries, balances and who should pay whom. {WHEN}"),
            json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "The title of the list or ledger, or a part of it"
                    }
                },
                "required": ["name"]
            }),
        ),
    ];
    tools.extend(write::tool_definitions());
    tools
}

pub async fn execute_tool(
    services: &AppServices,
    owner_id: &AccountId,
    audience: &Audience,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    let result = match name {
        LIST => list(services, owner_id, audience).await,
        GET => get(services, owner_id, audience, args).await,
        _ => write::execute(services, owner_id, audience, name, args).await?,
    };
    Some(result.map(|value| value.to_string()).map_err(reason))
}

/// What the model may learn about a failure.
fn reason(err: AppError) -> String {
    match err {
        AppError::Validation(msg)
        | AppError::NotFound(msg)
        | AppError::Forbidden(msg)
        | AppError::Conflict(msg) => msg,
        AppError::Database(_) | AppError::External { .. } => {
            error!(error = ?err, "A shared list tool failed for the assistant");
            "That did not work right now. If it was a change, look at the list or ledger before \
             you repeat it."
                .to_owned()
        }
    }
}

async fn list(
    services: &AppServices,
    owner_id: &AccountId,
    audience: &Audience,
) -> Result<Value, AppError> {
    let overview = services.shared_objects.overview(owner_id, audience).await?;
    let objects: Vec<Value> = overview.objects.iter().map(summary).collect();
    Ok(json!({ "objects": objects, "notes": overview.omissions.notes() }))
}

async fn get(
    services: &AppServices,
    owner_id: &AccountId,
    audience: &Audience,
    args: &Value,
) -> Result<Value, AppError> {
    let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
    if name.chars().count() > MAX_NAME_CHARS {
        return Err("That name is too long.".into());
    }
    let shared = &services.shared_objects;
    let search = shared.find(owner_id, audience, name).await?;
    let notes = search.omissions.notes();
    Ok(match &search.found {
        Found::One(object) => json!({ "object": details(object), "notes": notes }),
        Found::Several(objects) => {
            let candidates: Vec<Value> = objects.iter().map(heading).collect();
            json!({ "ask_which_one": candidates, "notes": notes })
        }
        Found::Nothing => json!({ "object": null, "notes": notes }),
    })
}

fn heading(object: &ListedObject) -> Value {
    json!({
        "kind": object.kind.as_str(),
        "title": object.title(),
        "room": object.room_name,
    })
}

const UNPROVEN: &str = "It cannot be verified who shared this, so its content is not shown.";
const LIST_INCOMPLETE: &str = "Some changes could not be read, so this may be out of date.";
const LEDGER_PARTIAL: &str = "Some entries could not be read, so there are no balances. Do not \
work them out from the entries.";

fn summary(object: &ListedObject) -> Value {
    let mut value = heading(object);
    match &object.content {
        Content::Unproven => value["warning"] = UNPROVEN.into(),
        Content::List { state, complete } => {
            list_facts(&mut value, state, *complete);
            let open = state.items().iter().filter(|item| !item.is_checked());
            let open: Vec<Value> = open
                .take(OVERVIEW_ITEMS)
                .map(|item| item_view(item, &object.people))
                .collect();
            value["open_items"] = open.into();
        }
        Content::Ledger(LedgerReading::Complete(state)) => {
            balances(&mut value, state, &object.people);
        }
        Content::Ledger(LedgerReading::Partial { .. }) => value["warning"] = LEDGER_PARTIAL.into(),
    }
    value
}

fn details(object: &ListedObject) -> Value {
    let people = &object.people;
    let mut value = heading(object);
    match &object.content {
        Content::Unproven => value["warning"] = UNPROVEN.into(),
        Content::List { state, complete } => {
            list_facts(&mut value, state, *complete);
            let items = state.items().iter().map(|item| item_view(item, people));
            value["items"] = items.collect::<Vec<_>>().into();
        }
        Content::Ledger(LedgerReading::Complete(state)) => {
            balances(&mut value, state, people);
            let transfers = state.settle_up().into_iter().map(|transfer| {
                json!({
                    "from": person(people, &transfer.from),
                    "to": person(people, &transfer.to),
                    "amount": amount_text(transfer.amount_minor, state.currency()),
                })
            });
            value["to_settle_up"] = transfers.collect::<Vec<_>>().into();
            entries(&mut value, state.entries(), state.currency(), people);
        }
        Content::Ledger(LedgerReading::Partial {
            currency,
            entries: known,
            ..
        }) => {
            value["warning"] = LEDGER_PARTIAL.into();
            entries(&mut value, known, currency, people);
        }
    }
    value
}

/// A name, marked when it is the person asking.
fn person(people: &People, who: &Person) -> Value {
    let name = people.name(who);
    if people.is_asking(who) {
        json!({ "name": name, "is_user": true })
    } else {
        json!({ "name": name })
    }
}

fn list_facts(value: &mut Value, state: &ListState, complete: bool) {
    let items = state.items();
    value["item_count"] = items.len().into();
    value["open_count"] = items.iter().filter(|i| !i.is_checked()).count().into();
    value["closed"] = state.is_closed().into();
    if !complete {
        value["warning"] = LIST_INCOMPLETE.into();
    }
}

fn item_view(item: &ListItem, people: &People) -> Value {
    let mut value = json!({ "text": item.text, "done": item.is_checked() });
    if let Some(assignee) = &item.assignee {
        value["assignee"] = person(people, assignee);
    }
    if let Some(due) = &item.due {
        value["due"] = due.as_str().into();
    }
    value
}

/// Each amount is null for a currency whose decimals apps disagree about.
fn balances(value: &mut Value, state: &LedgerState, people: &People) {
    let currency = state.currency();
    value["currency"] = currency.into();
    if amount_text(0, currency).is_none() {
        value["warning"] = unknown_decimals(currency).into();
    }
    let all = state
        .balances()
        .iter()
        .filter(|(_, balance)| **balance != 0);
    let all = all.map(|(who, balance)| {
        let mut view = person(people, who);
        let side = if *balance > 0 { "gets_back" } else { "owes" };
        let amount = balance.checked_abs().and_then(|b| amount_text(b, currency));
        view[side] = amount.into();
        view
    });
    value["balances"] = all.collect::<Vec<_>>().into();
}

fn unknown_decimals(currency: &str) -> String {
    format!("Amounts in {currency} are left out, because apps disagree about its decimals.")
}

fn entries(value: &mut Value, all: &[LedgerEntry], currency: &str, people: &People) {
    value["currency"] = currency.into();
    let valid: Vec<&LedgerEntry> = all.iter().rev().filter(|entry| !entry.voided).collect();
    let views = valid.iter().take(MAX_ENTRIES).map(|entry| {
        let amount = amount_text(entry.value.amount_minor(), currency);
        match &entry.value {
            EntryValue::Expense(expense) => json!({
                "expense": expense.description(),
                "amount": amount,
                "paid_by": person(people, expense.payer()),
            }),
            EntryValue::Settlement(settlement) => json!({
                "repayment_from": person(people, settlement.from()),
                "to": person(people, settlement.to()),
                "amount": amount,
            }),
        }
    });
    value["entries_newest_first"] = views.collect::<Vec<_>>().into();
    value["older_entries_left_out"] = valid.len().saturating_sub(MAX_ENTRIES).into();
}

#[cfg(test)]
mod tests;
