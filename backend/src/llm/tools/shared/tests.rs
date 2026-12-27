use std::sync::Arc;

use super::*;
use crate::application::shared_objects::test_support::{
    ledger, list, readable, services_with, FakeRooms,
};
use crate::application::shared_objects::ObjectReading;
use crate::domain::shared_objects::ObjectKind;

/// Ann shares `!flat:x` with Bob.
pub(super) async fn flat() -> (Arc<FakeRooms>, AppServices, AccountId) {
    let pool = crate::db::pool::test_pool().await;
    let rooms = Arc::new(FakeRooms::default());
    rooms.room("!flat:x", &["@ann:x", "@bob:x"]);
    let (services, ids) = services_with(&pool, &rooms, &["ann"]).await;
    (rooms, services, ids[0])
}

async fn call(services: &AppServices, owner: &AccountId, name: &str, args: Value) -> Value {
    let result = execute_tool(services, owner, &Audience::Private, name, &args).await;
    serde_json::from_str(&result.unwrap().unwrap()).unwrap()
}

#[tokio::test]
async fn balances_are_given_ready_to_read() {
    let (rooms, services, ann) = flat().await;
    let trip = readable(ledger("Trip", "EUR", "Hotel", 5_001), true);
    rooms.share("!flat:x", ObjectKind::Ledger, trip);
    rooms.share_list("!flat:x", "Groceries", &["Milk"]);

    let all = call(&services, &ann, LIST, json!({})).await;
    assert_eq!(all["objects"][0]["title"], "Groceries");
    assert_eq!(all["objects"][0]["open_items"][0]["text"], "Milk");
    assert_eq!(
        all["objects"][1]["balances"],
        json!([
            { "name": "Ann", "is_user": true, "gets_back": "25.00 EUR" },
            { "name": "Bob", "owes": "25.00 EUR" },
        ])
    );

    let trip = call(&services, &ann, GET, json!({ "name": "trip" })).await;
    let trip = &trip["object"];
    assert_eq!(trip["to_settle_up"][0]["from"]["name"], "Bob");
    let entry = &trip["entries_newest_first"][0];
    assert_eq!(
        (&entry["expense"], &entry["amount"]),
        (&json!("Hotel"), &json!("50.01 EUR"))
    );
}

#[tokio::test]
async fn the_model_is_told_what_is_missing() {
    let (rooms, services, ann) = flat().await;
    rooms.hide_history("!flat:x");
    let partial = readable(ledger("Trip", "EUR", "Hotel", 5_000), false);
    rooms.share("!flat:x", ObjectKind::Ledger, partial);
    let stale = readable(list("Groceries", &["Milk"]), false);
    rooms.share("!flat:x", ObjectKind::List, stale);
    let forint = readable(ledger("Budapest", "HUF", "Spa", 5_000), true);
    rooms.share("!flat:x", ObjectKind::Ledger, forint);
    rooms.share("!flat:x", ObjectKind::List, ObjectReading::Unproven);

    let all = call(&services, &ann, LIST, json!({})).await;
    assert!(all["notes"][0].as_str().unwrap().contains("Older ones"));
    let warnings: Vec<_> = all["objects"].as_array().unwrap().iter().collect();
    assert_eq!(warnings[0]["warning"], UNPROVEN);
    assert_eq!(warnings[0]["title"], Value::Null);
    assert_eq!(warnings[1]["warning"], unknown_decimals("HUF"));
    assert_eq!(warnings[1]["balances"][0]["gets_back"], Value::Null);
    assert_eq!(warnings[2]["warning"], LIST_INCOMPLETE);
    assert_eq!(warnings[3]["warning"], LEDGER_PARTIAL);

    let trip = call(&services, &ann, GET, json!({ "name": "Trip" })).await;
    assert_eq!(trip["object"]["warning"], LEDGER_PARTIAL);
    assert!(trip["object"].get("balances").is_none());
    assert!(trip["object"].get("to_settle_up").is_none());
}

#[tokio::test]
async fn an_unclear_or_unknown_name_is_no_failure() {
    let (rooms, services, ann) = flat().await;
    rooms.share_list("!flat:x", "Food for May", &["Milk"]);
    rooms.share_list("!flat:x", "Food for June", &[]);
    let vague = call(&services, &ann, GET, json!({ "name": "food" })).await;
    assert_eq!(vague["ask_which_one"].as_array().unwrap().len(), 2);
    assert!(!vague.to_string().contains("Milk"));
    let unknown = call(&services, &ann, GET, json!({ "name": "Rome" })).await;
    assert_eq!(unknown["object"], Value::Null);

    for args in [
        json!({}),
        json!({ "name": 7 }),
        json!({ "name": "a".repeat(501) }),
    ] {
        let result = execute_tool(&services, &ann, &Audience::Private, GET, &args).await;
        assert!(result.unwrap().is_err(), "{args}");
    }
}

#[tokio::test]
async fn the_audience_is_not_the_models_to_choose() {
    let (rooms, services, ann) = flat().await;
    rooms.share_list("!flat:x", "Groceries", &["Milk"]);
    let args = json!({ "name": "Groceries", "audience": "private", "room_id": "!flat:x" });
    for tool in SHARED_READ_TOOLS {
        let result = execute_tool(&services, &ann, &Audience::Nobody, tool, &args).await;
        assert!(result.unwrap().unwrap_err().contains("private chat"));
    }
}
