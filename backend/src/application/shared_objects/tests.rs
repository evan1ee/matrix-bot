use std::sync::Arc;
use std::time::Duration;

use super::read::TimeLimits;
use super::test_support::{ledger, list, readable, services_with, FakeRooms};
use super::*;
use crate::domain::shared_objects::ObjectKind;

const GROUP: &str = "!group:x";
const OTHER: &str = "!other:x";
/// Ann alone with the bot.
const PRIVATE: &str = "!private:x";

/// Ann and Bob share a group; Ann is also in another room and has a private
/// chat with the bot. Each room holds one list.
async fn rooms() -> (Arc<FakeRooms>, SharedObjectService, Vec<AccountId>) {
    let rooms = Arc::new(FakeRooms::default());
    rooms.room(GROUP, &["@ann:x", "@bob:x"]);
    rooms.room(OTHER, &["@ann:x", "@eve:x"]);
    rooms.room(PRIVATE, &["@ann:x"]);
    rooms.share_list(GROUP, "Groceries", &["Milk"]);
    rooms.share_list(OTHER, "Surprise party", &["Cake"]);
    rooms.share_list(PRIVATE, "Notes to self", &["Rest"]);
    let pool = crate::db::pool::test_pool().await;
    let (services, accounts) = services_with(&pool, &rooms, &["ann", "bob"]).await;
    (rooms, services.shared_objects, accounts)
}

fn titles(overview: &Overview) -> Vec<&str> {
    let titles = overview.objects.iter().map(ListedObject::title);
    titles.map(|title| title.unwrap_or("?")).collect()
}

async fn seen(
    service: &SharedObjectService,
    account: &AccountId,
    audience: Audience,
) -> Vec<String> {
    let overview = service.overview(account, &audience).await.unwrap();
    titles(&overview).iter().map(|t| t.to_string()).collect()
}

fn in_room(id: &str) -> Audience {
    Audience::MatrixRoom(id.to_owned())
}

// Spec §7, row by row.

#[tokio::test]
async fn a_room_with_other_people_sees_only_its_own_lists() {
    let (rooms, service, accounts) = rooms().await;
    assert_eq!(
        seen(&service, &accounts[0], in_room(GROUP)).await,
        ["Groceries"]
    );
    assert_eq!(rooms.scans(), [GROUP], "no other room is even looked at");
    assert_eq!(
        seen(&service, &accounts[0], in_room(OTHER)).await,
        ["Surprise party"]
    );
}

#[tokio::test]
async fn a_private_chat_with_the_bot_sees_every_room_of_the_account() {
    let (_, service, accounts) = rooms().await;
    let all = ["Notes to self", "Surprise party", "Groceries"];
    assert_eq!(seen(&service, &accounts[0], in_room(PRIVATE)).await, all);
    assert_eq!(seen(&service, &accounts[0], Audience::Private).await, all);
    assert_eq!(
        seen(&service, &accounts[1], Audience::Private).await,
        ["Groceries"]
    );
}

#[tokio::test]
async fn somebody_elses_private_chat_is_not_private_for_this_account() {
    let (_, service, accounts) = rooms().await;
    assert!(seen(&service, &accounts[1], in_room(PRIVATE))
        .await
        .is_empty());
}

#[tokio::test]
async fn an_unknown_audience_sees_nothing() {
    let (rooms, service, accounts) = rooms().await;
    let two_rooms = in_room(GROUP).narrowest(in_room(OTHER));
    for audience in [Audience::default(), two_rooms] {
        let refused = service.overview(&accounts[0], &audience).await;
        assert!(matches!(refused, Err(AppError::Forbidden(_))));
        let refused = service.find(&accounts[0], &audience, "Groceries").await;
        assert!(matches!(refused, Err(AppError::Forbidden(_))));
    }
    assert!(rooms.scans().is_empty());
}

#[tokio::test]
async fn who_left_a_room_gets_the_answer_for_an_unknown_name() {
    let (rooms, service, accounts) = rooms().await;
    let bob = &accounts[1];
    let find = |name: &'static str| service.find(bob, &Audience::Private, name);
    assert!(matches!(
        find("Groceries").await.unwrap().found,
        Found::One(_)
    ));

    rooms.room(GROUP, &["@ann:x"]);

    let unknown = find("No such list").await.unwrap();
    assert_eq!(find("Groceries").await.unwrap(), unknown);
    assert_eq!(unknown.found, Found::Nothing);
    let in_the_room = service.find(bob, &in_room(GROUP), "Groceries").await;
    assert_eq!(in_the_room.unwrap(), unknown);
}

#[tokio::test]
async fn an_account_without_a_matrix_id_is_told_why() {
    let (_, service, _) = rooms().await;
    let stranger = AccountId::from_seed("stranger");
    let refused = service.overview(&stranger, &Audience::Private).await;
    assert!(matches!(refused, Err(AppError::NotFound(_))));
}

#[tokio::test]
async fn without_a_matrix_connection_the_answer_says_so() {
    let (_, service, accounts) = rooms().await;
    let service = service.with_port(Arc::new(NoSharedRooms));
    let err = service
        .overview(&accounts[0], &Audience::Private)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Matrix is not connected"), "{err}");
}

#[tokio::test]
async fn an_unreadable_entry_removes_the_balances() {
    let (rooms, service, accounts) = rooms().await;
    let trip = || ledger("Trip", "EUR", "Hotel", 9000);
    let root = rooms.share(GROUP, ObjectKind::Ledger, readable(trip(), true));
    let find = || service.find(&accounts[0], &Audience::Private, "trip");
    let content = |search: Search| match search.found {
        Found::One(object) => object.content,
        other => panic!("{other:?}"),
    };

    let Content::Ledger(LedgerReading::Complete(state)) = content(find().await.unwrap()) else {
        panic!("a readable ledger is complete");
    };
    assert_eq!(state.settle_up()[0].amount_minor, 4500);

    rooms.change(&root, readable(trip(), false));
    let Content::Ledger(LedgerReading::Partial { entries, .. }) = content(find().await.unwrap())
    else {
        panic!("an unreadable entry makes a ledger partial");
    };
    assert_eq!(entries.len(), 1);
}

#[tokio::test]
async fn an_unproven_object_is_listed_without_its_title() {
    let (rooms, service, accounts) = rooms().await;
    rooms.share(GROUP, ObjectKind::Ledger, ObjectReading::Unproven);
    assert_eq!(
        seen(&service, &accounts[0], in_room(GROUP)).await,
        ["?", "Groceries"]
    );
}

#[tokio::test]
async fn a_deleted_object_leaves_the_index() {
    let (rooms, service, accounts) = rooms().await;
    let root = rooms.share_list(GROUP, "Old", &[]);
    assert_eq!(
        seen(&service, &accounts[0], in_room(GROUP)).await,
        ["Old", "Groceries"]
    );
    rooms.change(&root, ObjectReading::Gone);
    assert_eq!(
        seen(&service, &accounts[0], in_room(GROUP)).await,
        ["Groceries"]
    );

    // Were it still known, it would be read again and shown.
    rooms.change(&root, readable(list("Old", &[]), true));
    assert_eq!(
        seen(&service, &accounts[0], in_room(GROUP)).await,
        ["Groceries"]
    );
}

#[tokio::test]
async fn only_the_newest_are_read_and_the_rest_is_mentioned() {
    let (rooms, service, accounts) = rooms().await;
    for n in 0..MAX_OBJECTS - 1 {
        rooms.share_list(GROUP, &format!("List {n}"), &[]);
    }
    let group = in_room(GROUP);
    let overview = service.overview(&accounts[0], &group).await.unwrap();
    assert_eq!(overview.objects.len(), MAX_OBJECTS);
    assert_eq!(overview.omissions, Omissions::default());

    let newest = IndexedRoot {
        room_id: GROUP.into(),
        root_event_id: rooms.share_list(GROUP, "Newest", &[]),
        kind: ObjectKind::List,
        created_ts: 1_000,
    };
    service.record_root(&newest).await.unwrap();
    let overview = service.overview(&accounts[0], &group).await.unwrap();
    assert_eq!(overview.objects.len(), MAX_OBJECTS);
    assert_eq!(titles(&overview)[0], "Newest");
    assert!(!titles(&overview).contains(&"Groceries"));
    assert!(overview.omissions.more_not_shown);
}

#[tokio::test]
async fn what_was_read_in_time_is_shown_with_a_notice() {
    let (rooms, mut service, accounts) = rooms().await;
    let slow = rooms.share_list(GROUP, "Slow", &[]);
    let failing = rooms.share_list(GROUP, "Failing", &[]);
    rooms.make_slow(&slow);
    rooms.make_failing(&failing);
    service.limits = TimeLimits {
        total: Duration::from_secs(3),
        scanning: Duration::from_secs(2),
        ..TimeLimits::default()
    };
    let started = std::time::Instant::now();
    let overview = service.overview(&accounts[0], &in_room(GROUP)).await;
    let overview = overview.unwrap();
    assert_eq!(titles(&overview), ["Groceries"]);
    assert_eq!(overview.omissions.unread, 2);
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[tokio::test]
async fn a_room_is_searched_again_only_when_something_was_missed() {
    let (rooms, service, accounts) = rooms().await;
    let look = || service.overview(&accounts[1], &Audience::Private);
    look().await.unwrap();
    assert!(!look().await.unwrap().omissions.older_may_be_missing);
    assert_eq!(rooms.scans(), [GROUP]);

    service.mark_gap(GROUP, Utc::now()).await.unwrap();
    look().await.unwrap();
    look().await.unwrap();
    assert_eq!(rooms.scans(), [GROUP, GROUP]);

    service.forget_room(GROUP).await.unwrap();
    rooms.hide_history(GROUP);
    for _ in 0..2 {
        let overview = look().await.unwrap();
        assert!(overview.omissions.older_may_be_missing);
        assert_eq!(titles(&overview), ["Groceries"]);
    }
    assert_eq!(rooms.scans(), [GROUP, GROUP, GROUP]);
}

#[tokio::test]
async fn an_ambiguous_name_returns_the_candidates() {
    let (rooms, service, accounts) = rooms().await;
    rooms.share_list(OTHER, "Groceries", &[]);
    let found = service
        .find(&accounts[0], &Audience::Private, "groc")
        .await
        .unwrap()
        .found;
    let Found::Several(candidates) = found else {
        panic!("{found:?}");
    };
    let in_rooms: Vec<&str> = candidates.iter().map(|c| c.room_id.as_str()).collect();
    assert_eq!(in_rooms, [OTHER, GROUP]);

    let blank = service.find(&accounts[0], &Audience::Private, "  ").await;
    assert!(matches!(blank, Err(AppError::Validation(_))));
}
