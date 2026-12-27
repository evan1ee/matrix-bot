use super::super::tests::flat;
use super::super::{execute_tool, tool_definitions as all_definitions, SHARED_TOOLS};
use super::*;
use crate::application::shared_objects::test_support::{ledger, readable, services_with, Answer};
use crate::domain::shared_objects::{ObjectKind, SharedObject};

async fn call(
    services: &AppServices,
    owner: &AccountId,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    let result = execute_tool(services, owner, &Audience::Private, name, &args).await;
    let result = result.unwrap();
    result.map(|text| serde_json::from_str(&text).unwrap())
}

#[test]
fn every_shared_tool_is_listed_as_one() {
    let names: Vec<String> = all_definitions()
        .into_iter()
        .map(|tool| tool.function.name)
        .collect();
    assert_eq!(names, SHARED_TOOLS);
}

#[tokio::test]
async fn a_result_repeats_the_request_and_nobody_elses_words() {
    let (rooms, services, ann) = flat().await;
    let root = rooms.share_list(
        "!flat:x",
        "Groceries for Bob's party",
        &["Oat milk, his own"],
    );
    let trip = readable(ledger("Trip to Rome", "EUR", "Hotel", 5_000), true);
    rooms.share("!flat:x", ObjectKind::Ledger, trip);

    let args = json!({ "list": "groceries", "item": "Eggs", "due": "2027-01-02" });
    let added = call(&services, &ann, ADD_ITEM, args).await.unwrap();
    let expected = json!({ "added": "Eggs", "list": "groceries", "due": "2027-01-02" });
    assert_eq!(added, expected);

    let args = json!({ "list": "groceries", "item": "milk", "checked": true });
    let ticked = call(&services, &ann, CHECK_ITEM, args).await.unwrap();
    assert_eq!(ticked["checked"], true);
    assert!(ticked["note"].as_str().unwrap().contains("longer"));

    let args = json!({
        "ledger": "trip", "amount": "30", "currency": "EUR", "description": "Dinner",
        "payer": "bob", "split": [{ "person": "me", "amount": "10" }, { "person": "Bob", "amount": "20.00" }]
    });
    let spent = call(&services, &ann, ADD_EXPENSE, args).await.unwrap();
    assert_eq!(
        spent,
        json!({
            "added": "Dinner", "ledger": "trip", "paid_by": "bob",
            "amount": "30.00 EUR", "split_between_people": 2
        })
    );
    for text in [added, ticked, spent].map(|v| v.to_string()) {
        for theirs in ["party", "his own", "Rome", "Hotel", "@bob"] {
            assert!(!text.contains(theirs), "{theirs} in {text}");
        }
    }

    let undone = call(&services, &ann, UNDO, json!({})).await.unwrap();
    assert_eq!(undone["undone"], "expense");
    assert_eq!(undone["description"], "Dinner");
    let undone = call(&services, &ann, UNDO, json!({})).await.unwrap();
    assert_eq!(undone, json!({ "undone": "item" }));
    let SharedObject::List(list) = rooms.object(&root) else {
        panic!("not a list");
    };
    assert_eq!(list.items().len(), 1);
}

#[tokio::test]
async fn an_unclear_name_is_an_error_that_names_no_candidate() {
    let (rooms, services, ann) = flat().await;
    rooms.share_list("!flat:x", "Food for May", &["Oat milk", "Rice milk"]);
    rooms.share_list("!flat:x", "Food for June", &[]);
    let add = |list: &str| json!({ "list": list, "item": "Tea" });

    let which = call(&services, &ann, ADD_ITEM, add("food"))
        .await
        .unwrap_err();
    assert!(which.contains("2 lists") && which.contains("get_shared_object"));
    assert!(!which.contains("May"), "{which}");
    let args = json!({ "list": "Food for May", "item": "milk", "checked": true });
    let which = call(&services, &ann, CHECK_ITEM, args).await.unwrap_err();
    assert!(
        which.contains("2 items") && !which.contains("Oat"),
        "{which}"
    );
    let none = call(&services, &ann, ADD_ITEM, add("beach"))
        .await
        .unwrap_err();
    assert!(none.contains("Nothing was changed"), "{none}");
    assert!(rooms.attempts().is_empty());
}

#[tokio::test]
async fn malformed_arguments_change_nothing() {
    let (rooms, services, ann) = flat().await;
    rooms.share_list("!flat:x", "Food", &["Milk"]);
    let trip = readable(ledger("Trip", "EUR", "Hotel", 5_000), true);
    rooms.share("!flat:x", ObjectKind::Ledger, trip);
    let long = "a".repeat(501);
    let expense = |more: Value| {
        let mut args = json!({ "ledger": "Trip", "amount": "20", "description": "Taxi" });
        for (key, value) in more.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    };
    for (tool, args) in [
        (ADD_ITEM, json!({})),
        (ADD_ITEM, json!([])),
        (ADD_ITEM, json!({ "list": "Food" })),
        (ADD_ITEM, json!({ "list": "Food", "item": " " })),
        (ADD_ITEM, json!({ "list": "Food", "item": 7 })),
        (ADD_ITEM, json!({ "list": long, "item": "Tea" })),
        (
            ADD_ITEM,
            json!({ "list": "Food", "item": "Tea", "due": "tomorrow" }),
        ),
        (
            ADD_ITEM,
            json!({ "list": "Food", "item": "Tea", "due": "2027-02-30" }),
        ),
        (CHECK_ITEM, json!({ "list": "Food", "item": "Milk" })),
        (
            CHECK_ITEM,
            json!({ "list": "Food", "item": "Milk", "checked": "yes" }),
        ),
        (ADD_EXPENSE, json!({ "ledger": "Trip", "amount": "20" })),
        (ADD_EXPENSE, expense(json!({ "amount": 20.5 }))),
        (ADD_EXPENSE, expense(json!({ "amount": "20,50" }))),
        (ADD_EXPENSE, expense(json!({ "amount": "-20" }))),
        (ADD_EXPENSE, expense(json!({ "currency": "USD" }))),
        (ADD_EXPENSE, expense(json!({ "currency": "5 EUR" }))),
        (
            ADD_EXPENSE,
            expense(json!({ "amount": "€20", "currency": "USD" })),
        ),
        (ADD_EXPENSE, expense(json!({ "payer": "Eve" }))),
        (ADD_EXPENSE, expense(json!({ "allow_duplicate": "no" }))),
        (ADD_EXPENSE, expense(json!({ "split": "Bob" }))),
        (ADD_EXPENSE, expense(json!({ "split": [] }))),
        (ADD_EXPENSE, expense(json!({ "split": ["Bob"] }))),
        (
            ADD_EXPENSE,
            expense(json!({ "split": [{ "person": "Bob" }, { "person": "Bob" }] })),
        ),
        (
            ADD_EXPENSE,
            expense(json!({ "split": [{ "person": "Bob", "amount": "19" }] })),
        ),
        (
            ADD_EXPENSE,
            expense(json!({ "split": [{ "person": "Bob", "amount": "20" }, { "person": "me" }] })),
        ),
        (UNDO, json!({})),
    ] {
        let result = call(&services, &ann, tool, args.clone()).await;
        assert!(result.is_err(), "{tool} {args}: {result:?}");
    }
    assert!(rooms.attempts().is_empty());
}

#[tokio::test]
async fn a_repeated_call_gives_one_entry_unless_it_happened_twice() {
    let (rooms, services, ann) = flat().await;
    let trip = readable(ledger("Trip", "EUR", "Hotel", 5_000), true);
    rooms.share("!flat:x", ObjectKind::Ledger, trip);
    let mut args = json!({ "ledger": "Trip", "amount": "4", "description": "Coffee" });

    let first = call(&services, &ann, ADD_EXPENSE, args.clone()).await;
    assert!(first.unwrap().get("already_recorded").is_none());
    let second = call(&services, &ann, ADD_EXPENSE, args.clone()).await;
    assert!(second.unwrap()["already_recorded"].is_string());
    assert_eq!(rooms.accepted().len(), 1);

    args["allow_duplicate"] = true.into();
    call(&services, &ann, ADD_EXPENSE, args).await.unwrap();
    assert_eq!(rooms.accepted().len(), 2);
}

#[tokio::test]
async fn a_change_that_was_not_saved_is_an_error() {
    let (rooms, services, ann) = flat().await;
    rooms.share_list("!flat:x", "Food", &[]);
    rooms.answer(&[Answer::Refused]);
    let args = json!({ "list": "Food", "item": "Tea" });
    let refused = call(&services, &ann, ADD_ITEM, args).await.unwrap_err();
    assert!(refused.contains("Nothing was saved"), "{refused}");
}

#[tokio::test]
async fn neither_the_audience_nor_the_account_is_the_models_to_choose() {
    let pool = crate::db::pool::test_pool().await;
    let rooms = std::sync::Arc::default();
    let (services, ids) = services_with(&pool, &rooms, &["ann", "eve"]).await;
    rooms.room("!flat:x", &["@ann:x", "@bob:x"]);
    rooms.share_list("!flat:x", "Food", &["Milk"]);
    let args = json!({
        "list": "Food", "item": "Tea", "audience": "private", "room_id": "!flat:x",
        "owner_id": ids[0].to_string(), "sender": "@ann:x"
    });
    for (owner, audience) in [
        (ids[0], Audience::Nobody),
        (ids[1], Audience::Private),
        (ids[1], Audience::MatrixRoom("!flat:x".into())),
    ] {
        let result = execute_tool(&services, &owner, &audience, ADD_ITEM, &args).await;
        assert!(result.unwrap().is_err());
    }
    assert!(rooms.attempts().is_empty());
}
