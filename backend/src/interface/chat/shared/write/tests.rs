use super::super::tests::{assert_has, chat, Chat};
use super::super::{OVERVIEW_LINES, USAGE};
use super::*;
use crate::application::shared_objects::test_support::{ledger, list, readable, Answer};
use crate::application::shared_objects::ObjectReading;
use crate::domain::channels::{Channel, ConversationAddress, PlatformIdentity, PlatformUserId};
use crate::domain::shared_objects::SharedObject;

/// Ann shares a list with "Milk" and a ledger with Bob, and writes from their
/// room. Returns the roots of both.
async fn flat() -> (Chat, String, String) {
    let chat = chat().await;
    let groceries = chat.rooms.share_list("!flat:x", "Groceries", &["Milk"]);
    let trip = readable(ledger("Trip", "EUR", "Hotel", 5_000), true);
    let trip = chat.rooms.share("!flat:x", ObjectKind::Ledger, trip);
    (chat, groceries, trip)
}

fn items(chat: &Chat, root: &str) -> Vec<(String, bool)> {
    let SharedObject::List(list) = chat.rooms.object(root) else {
        panic!("not a list");
    };
    let items = list.items().iter();
    items.map(|i| (i.text.clone(), i.is_checked())).collect()
}

#[test]
fn a_name_ends_at_the_first_colon_or_its_quotes() {
    for (text, name, rest) in [
        ("Food: Milk", "Food", "Milk"),
        ("Food:at 10:30", "Food", "at 10:30"),
        ("食物：牛奶", "食物", "牛奶"),
        ("\"Trip: Rome\" : Map", "Trip: Rome", "Map"),
        ("“Trip: Rome”: Map", "Trip: Rome", "Map"),
        ("„Trip: Rome“: Map", "Trip: Rome", "Map"),
        // Not a quoted name, only one that starts with a quote.
        ("\"Best\" food: Milk", "\"Best\" food", "Milk"),
        ("\"Food: Milk", "\"Food", "Milk"),
    ] {
        assert_eq!(name_and_rest(text), Some((name, rest)), "{text}");
    }
    for text in [
        "",
        "Food",
        "Food:",
        ": Milk",
        " : ",
        "\"\": Milk",
        "\"Food\":",
    ] {
        assert_eq!(name_and_rest(text), None, "{text}");
    }
}

#[test]
fn an_amount_may_have_its_currency_beside_it() {
    for (text, amount, what) in [
        ("20 Dinner", "20", "Dinner"),
        ("20.50  Dinner  for two", "20.50", "Dinner for two"),
        ("€20 Dinner", "€20", "Dinner"),
        ("20€ Dinner", "20€", "Dinner"),
        ("20 € Dinner", "20 €", "Dinner"),
        ("20 EUR Dinner", "20 EUR", "Dinner"),
        ("eur 20 Dinner", "eur 20", "Dinner"),
        ("20 BBQ", "20", "BBQ"),
        ("20 new shoes", "20", "new shoes"),
        ("-5 Dinner", "-5", "Dinner"),
    ] {
        let expected = Some((amount.to_owned(), what.to_owned()));
        assert_eq!(amount_and_rest(text), expected, "{text}");
    }
    for text in ["", "20", "Dinner", "Dinner 20", "EUR 20", "for 20 people"] {
        assert_eq!(amount_and_rest(text), None, "{text}");
    }
}

#[tokio::test]
async fn an_item_is_added_ticked_and_an_addition_taken_back() {
    let (chat, groceries, _) = flat().await;
    let html = chat.say("add groceries: Eggs & ham").await;
    assert_has(
        &html,
        &[
            "✅ Added “Eggs &amp; ham” to <b>Groceries</b> · Room !flat:x",
            "!shared undo",
        ],
    );
    let html = chat.say("done Groceries: milk").await;
    assert_has(&html, &["✅ Ticked “Milk” on <b>Groceries</b>"]);
    let expected = [("Milk".to_owned(), true), ("Eggs & ham".to_owned(), false)];
    assert_eq!(items(&chat, &groceries), expected);

    // Not the tick, which is no addition.
    let html = chat.say("undo").await;
    assert_has(
        &html,
        &["✅ Removed “Eggs &amp; ham” from <b>Groceries</b>"],
    );
    assert_eq!(items(&chat, &groceries), expected[..1]);
}

#[tokio::test]
async fn an_expense_names_the_amount_the_payer_and_every_share() {
    let (chat, _, trip) = flat().await;
    let html = chat.say("spent trip: €20.01 Dinner").await;
    assert!(html.starts_with("✅"), "{html}");
    assert_has(
        &html,
        &[
            "Added “Dinner” · 20.01 EUR · paid by Ann to <b>Trip</b> · Room !flat:x",
            "• Ann: 10.01 EUR",
            "• Bob: 10.00 EUR",
            "!shared undo",
        ],
    );
    let accepted = chat.rooms.accepted();
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].requested_by, Person::parse("@ann:x").ok());

    // Sent twice by mistake.
    let html = chat.say("spent trip: 20.01 dinner").await;
    assert!(!html.contains('✅'), "{html}");
    assert_has(&html, &["did not do it twice", "20.01 EUR"]);
    assert_eq!(chat.rooms.accepted().len(), 1);

    let html = chat.say("undo").await;
    assert_has(&html, &["✅ Took back “Dinner” · 20.01 EUR"]);
    let SharedObject::Ledger(state) = chat.rooms.object(&trip) else {
        panic!("not a ledger");
    };
    assert_eq!(state.balances().values().max(), Some(&2_500));
}

#[tokio::test]
async fn a_refusal_says_why_and_never_looks_like_a_success() {
    let (chat, groceries, _) = flat().await;
    chat.rooms
        .share_list("!flat:x", "Food for May", &["Tea", "Oat milk", "Rice milk"]);
    chat.rooms.share_list("!flat:x", "Food for June", &[]);
    let forint = readable(ledger("Budapest", "HUF", "Spa", 5_000), true);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, forint);
    let partial = readable(ledger("Paris", "EUR", "Tour", 5_000), false);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, partial);
    let done = readable(list("Old", &["Tent"]), true);
    let ObjectReading::Readable {
        object: SharedObject::List(old),
        ..
    } = done
    else {
        panic!("not a list");
    };
    let old = readable(SharedObject::List(old.closed()), true);
    chat.rooms.share("!flat:x", ObjectKind::List, old);

    let long = "a".repeat(201);
    let long = format!("add groceries: {long}");
    for (args, why) in [
        ("add groceries: MILK", "already on the list"),
        (long.as_str(), "1 to 200 characters"),
        ("add food: Salt", "Which one"),
        ("add beach: Salt", "no shared list called “beach”"),
        ("add trip: Salt", "no shared list called “trip”"),
        ("add old: Salt", "closed"),
        ("done food for may: milk", "Rice milk"),
        ("done groceries: Salt", "⚠️"),
        (
            "spent groceries: 20 Salt",
            "no shared ledger called “groceries”",
        ),
        ("spent trip: 20 USD Taxi", "This ledger is in EUR"),
        ("spent trip: 20,50 Taxi", "after a point"),
        ("spent trip: 0 Taxi", "greater than zero"),
        ("spent budapest: 20 Bath", "HUF"),
        ("spent paris: 20 Lunch", "can&#x27;t read all"),
        ("undo", "nothing to undo"),
    ] {
        let html = chat.say(args).await;
        assert!(!html.contains('✅'), "{args}: {html}");
        let html = html.replace("&#39;", "&#x27;");
        assert!(html.contains(why), "{args}: {html}");
    }
    assert!(chat.rooms.attempts().is_empty());
    assert_eq!(items(&chat, &groceries).len(), 1);

    chat.say("done groceries: milk").await;
    let html = chat.say("done groceries: milk").await;
    assert_has(&html, &["already done"]);
    assert!(!html.contains('✅'), "{html}");
}

#[tokio::test]
async fn a_change_that_did_not_arrive_is_no_success() {
    let (chat, groceries, _) = flat().await;
    chat.rooms.answer(&[Answer::Refused]);
    let html = chat.say("add groceries: Eggs").await;
    assert_has(&html, &["⚠️", "Nothing was saved"]);
    assert!(!html.contains('✅'), "{html}");

    chat.rooms.unverify_bot();
    let html = chat.say("add groceries: Eggs").await;
    assert_has(&html, &["⚠️", "not verified"]);
    assert_eq!(items(&chat, &groceries).len(), 1);
}

#[tokio::test]
async fn a_list_read_in_part_is_changed_with_a_warning() {
    let (chat, groceries, _) = flat().await;
    let stale = readable(chat.rooms.object(&groceries), false);
    chat.rooms.change(&groceries, stale);
    let html = chat.say("add groceries: Eggs").await;
    assert!(html.starts_with('✅'), "{html}");
    assert_has(&html, &["couldn't read every change"]);
}

#[tokio::test]
async fn what_is_incomplete_gets_help() {
    let (chat, ..) = flat().await;
    for args in [
        "add",
        "add groceries",
        "add groceries:",
        "add : Milk",
        "done groceries",
        "spent trip: Taxi",
        "spent trip: 20",
        "undo everything",
        "paid trip: 20 Taxi",
    ] {
        assert_eq!(chat.say(args).await, USAGE, "{args}");
    }
    assert!(chat.rooms.attempts().is_empty());
}

#[tokio::test]
async fn a_name_from_a_room_cannot_become_html() {
    let chat = chat().await;
    let evil = "<img src=x>";
    let texts = vec![evil; OVERVIEW_LINES];
    let texts: Vec<String> = texts
        .iter()
        .enumerate()
        .map(|(n, text)| format!("{text}{n}"))
        .collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    chat.rooms.share_list("!flat:x", evil, &texts);
    for args in [
        "add <img: <b>Tea",
        "done <img: <img",
        "done <img: <img src=x>1",
        "add <i>: x",
    ] {
        let html = chat.say(args).await;
        assert!(html.contains("&lt;"), "{html}");
        for tag in ["<img", "<b>Tea", "<i>"] {
            assert!(!html.contains(tag), "{html}");
        }
    }
}

/// Where the owner writes decides what they reach, for changes too.
#[tokio::test]
async fn a_group_elsewhere_changes_nothing() {
    let (chat, groceries, _) = flat().await;
    let telegram = PlatformUserId::parse(Channel::Telegram, "42").unwrap();
    let telegram = PlatformIdentity::new(Channel::Telegram, telegram, None);
    for args in ["add groceries: Eggs", "undo"] {
        let mut ctx = chat.context(args);
        ctx.sender = telegram.clone();
        ctx.conversation = ConversationAddress::parse_storage("telegram:-100").unwrap();
        ctx.is_direct = false;
        assert_has(&chat.answer(&ctx).await, &["private chat"]);
    }
    assert_eq!(items(&chat, &groceries).len(), 1);

    // In a private chat there, the account's only Matrix id pays.
    let mut ctx = chat.context("spent trip: 4 Coffee");
    ctx.sender = telegram;
    ctx.conversation = ConversationAddress::parse_storage("telegram:42").unwrap();
    assert_has(&chat.answer(&ctx).await, &["✅", "paid by Ann"]);
}
