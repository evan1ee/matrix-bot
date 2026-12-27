use std::sync::Arc;

use super::*;
use crate::application::shared_objects::test_support::{
    ledger, list, readable, services_with, FakeRooms,
};
use crate::application::shared_objects::{ObjectReading, MAX_OBJECTS};
use crate::config::Config;
use crate::domain::accounts::AccountId;
use crate::domain::channels::ConversationAddress;
use crate::interface::channels::matrix::modules::build_modules;
use crate::interface::chat::test_support::context;

pub(super) struct Chat {
    pub rooms: Arc<FakeRooms>,
    services: AppServices,
    ann: AccountId,
    db: Database,
}

/// Ann's private chat with the bot is `!room:a`; she shares `!flat:x` with Bob.
pub(super) async fn chat() -> Chat {
    let pool = crate::db::pool::test_pool().await;
    let rooms = Arc::new(FakeRooms::default());
    rooms.room("!room:a", &["@ann:x"]);
    rooms.room("!flat:x", &["@ann:x", "@bob:x"]);
    let (services, ids) = services_with(&pool, &rooms, &["ann"]).await;
    Chat {
        rooms,
        services,
        ann: ids[0],
        db: Database { pool },
    }
}

impl Chat {
    pub fn context(&self, args: &str) -> CommandContext {
        let mut ctx = context("shared", args, &format!("!shared {args}"));
        ctx.owner_id = self.ann;
        ctx
    }

    pub async fn answer(&self, ctx: &CommandContext) -> String {
        let reply = SharedModule::new();
        let reply = reply.handle_command(ctx, &self.services, &self.db).await;
        reply.unwrap().html_body().to_owned()
    }

    pub async fn say(&self, args: &str) -> String {
        self.answer(&self.context(args)).await
    }
}

pub(super) fn assert_has(html: &str, parts: &[&str]) {
    for part in parts {
        assert!(html.contains(part), "no {part:?} in {html}");
    }
}

#[tokio::test]
async fn open_items_and_balances_are_shown_at_a_glance() {
    let chat = chat().await;
    let items = ["Milk", "Eggs", "Bread", "Tea", "Salt", "Rice", "Oil"];
    chat.rooms.share_list("!flat:x", "Groceries", &items);
    let trip = readable(ledger("Trip", "EUR", "Hotel", 5_001), true);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, trip);

    let html = chat.say("").await;
    assert_has(
        &html,
        &[
            "Groceries</b> · Room !flat:x",
            "7 of 7 open",
            "☐ Salt",
            "… and 2 more",
        ],
    );
    assert_has(&html, &["Ann gets back 25.00 EUR", "Bob owes 25.00 EUR"]);
    assert!(!html.contains("Rice") && !html.contains("Hotel"), "{html}");
}

#[tokio::test]
async fn one_object_is_shown_in_full() {
    let chat = chat().await;
    let items: Vec<String> = (1..=8).map(|n| format!("Item {n}")).collect();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    chat.rooms.share_list("!flat:x", "Groceries", &items);
    let trip = readable(ledger("Trip", "EUR", "Hotel", 5_000), true);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, trip);

    assert_has(&chat.say("show groceries").await, &["Item 1", "Item 8"]);
    let trip = chat.say("show Trip").await;
    assert_has(
        &trip,
        &["Bob pays Ann 25.00 EUR", "Hotel · 50.00 EUR · paid by Ann"],
    );
}

#[tokio::test]
async fn text_from_a_room_cannot_become_html() {
    let chat = chat().await;
    let evil = "<img src=x>";
    chat.rooms.share_list("!flat:x", evil, &[evil]);
    let trip = readable(ledger("<b>Trip", "EUR", evil, 100), true);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, trip);
    let unknown = format!("show {evil} no such thing");
    for args in ["", "show <img src=x>", "show <b>trip", unknown.as_str()] {
        let html = chat.say(args).await;
        assert!(
            !html.contains("<img") && !html.contains("<b>Trip"),
            "{html}"
        );
        assert!(html.contains("&lt;"), "{html}");
    }
}

#[tokio::test]
async fn what_is_missing_is_said() {
    let chat = chat().await;
    chat.rooms.hide_history("!flat:x");
    let partial = readable(ledger("Trip", "EUR", "Hotel", 5_000), false);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, partial);
    let stale = readable(list("Groceries", &["Milk"]), false);
    chat.rooms.share("!flat:x", ObjectKind::List, stale);
    let unproven = ObjectReading::Unproven;
    chat.rooms.share("!flat:x", ObjectKind::List, unproven);
    let broken = chat.rooms.share_list("!flat:x", "Broken", &[]);
    chat.rooms.make_failing(&broken);

    let html = chat.say("").await;
    let notices = [
        LEDGER_PARTIAL,
        LIST_INCOMPLETE,
        UNPROVEN,
        "1 could not be read",
        "since I joined",
    ];
    assert_has(&html, &notices);
    assert!(!html.contains("owes 25"), "{html}");

    let trip = chat.say("show trip").await;
    assert_has(&trip, &[LEDGER_PARTIAL, "Hotel · 50.00 EUR"]);
    assert!(
        !trip.contains("gets back") && !trip.contains("pays"),
        "{trip}"
    );

    for n in 0..MAX_OBJECTS {
        chat.rooms.share_list("!flat:x", &format!("List {n}"), &[]);
    }
    // The next question finds them, as a missed sync would have been noted.
    chat.services
        .shared_objects
        .mark_gap("!flat:x", chrono::Utc::now())
        .await
        .unwrap();
    assert_has(&chat.say("").await, &["only look at the newest 10"]);
}

#[tokio::test]
async fn a_currency_without_agreed_decimals_has_no_amounts() {
    let chat = chat().await;
    let trip = readable(ledger("Trip", "HUF", "Hotel", 5_000), true);
    chat.rooms.share("!flat:x", ObjectKind::Ledger, trip);
    for args in ["", "show trip"] {
        let html = chat.say(args).await;
        assert_has(&html, &["amounts in HUF"]);
        assert!(!html.contains("50") && !html.contains("25"), "{html}");
    }
    assert_has(&chat.say("show trip").await, &["Hotel · paid by Ann"]);
}

#[tokio::test]
async fn a_huge_list_still_fits_in_a_message() {
    let chat = chat().await;
    let items: Vec<String> = (0..100)
        .map(|n| format!("{n}{}", "&".repeat(190)))
        .collect();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    chat.rooms.share_list("!flat:x", "Huge", &items);
    let html = chat.say("show huge").await;
    assert!(html.len() < MAX_HTML_BYTES + 1_000, "{}", html.len());
    assert_has(&html, &["… and "]);
}

#[tokio::test]
async fn a_wrong_command_gets_help_and_a_vague_name_a_question() {
    let chat = chat().await;
    chat.rooms.share_list("!flat:x", "Food for May", &[]);
    chat.rooms.share_list("!flat:x", "Food for June", &[]);
    for args in ["show", "show  ", "delete all"] {
        assert_eq!(chat.say(args).await, USAGE);
    }
    let html = chat.say("show food").await;
    assert_has(&html, &["Which one", "Food for May", "Food for June"]);
    let long = format!("show {}", "a".repeat(MAX_ARGS));
    assert_has(&chat.say(&long).await, &["under 500 characters"]);
}

#[tokio::test]
async fn a_group_elsewhere_is_told_nothing() {
    let chat = chat().await;
    chat.rooms.share_list("!flat:x", "Groceries", &["Milk"]);
    let mut ctx = chat.context("");
    ctx.is_direct = false;
    ctx.conversation = ConversationAddress::parse_storage("discord:12").unwrap();
    let html = chat.answer(&ctx).await;
    assert_has(&html, &["private chat"]);
    assert!(!html.contains("Groceries"), "{html}");
}

/// Dispatched like a real message, in a private chat, where the assistant
/// answers whatever no other module claims.
#[tokio::test]
async fn it_never_asks_the_ai() {
    let ai = wiremock::MockServer::start().await;
    let mut config = Config::for_test();
    config.ai = crate::llm::test_support::test_config(ai.uri());
    let modules = build_modules(&config).await;
    let chat = chat().await;
    chat.rooms.share_list("!flat:x", "Groceries", &["Milk"]);
    for args in [
        "",
        "show groceries",
        "show nothing",
        "add",
        "undo",
        "what do I need?",
    ] {
        let ctx = chat.context(args);
        let reply = modules.dispatch(&ctx, &chat.services, &chat.db).await;
        assert!(!reply.unwrap().is_ai, "{args:?}");
    }
    assert!(ai.received_requests().await.unwrap().is_empty());
}
