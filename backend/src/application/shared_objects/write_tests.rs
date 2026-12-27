//! Adding, ticking and undoing over rooms that lose answers.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use sqlx::PgPool;

use super::read::TimeLimits;
use super::test_support::{ledger, list, readable, services_with, Answer, FakeRooms};
use super::*;
use crate::application::AppServices;
use crate::domain::shared_objects::{
    reduce_ledger, Expense, LedgerAction, LedgerRoot, LedgerState, ListState, ObjectKind,
    Operation, SharedObject, Split, Write,
};
use crate::infrastructure::postgres::repositories::shared_object_writes::{age, dump, outcomes};

const GROUP: &str = "!group:x";
const OTHER: &str = "!other:x";

struct Fixture {
    services: AppServices,
    rooms: Arc<FakeRooms>,
    service: SharedObjectService,
    pool: PgPool,
    accounts: Vec<AccountId>,
    list: String,
    ledger: String,
}

/// Ann and Bob share a list with "Milk" and a ledger with a dinner of 30 EUR
/// that Ann paid. Ann and Eve share another room.
async fn fixture() -> Fixture {
    let rooms = Arc::new(FakeRooms::default());
    rooms.room(GROUP, &["@ann:x", "@bob:x"]);
    rooms.room(OTHER, &["@ann:x", "@eve:x"]);
    let shopping = rooms.share_list(GROUP, "Groceries", &["Milk"]);
    let trip = readable(ledger("Trip", "EUR", "Dinner", 3000), true);
    let trip = rooms.share(GROUP, ObjectKind::Ledger, trip);
    let pool = crate::db::pool::test_pool_sized(4).await;
    let (services, accounts) = services_with(&pool, &rooms, &["ann", "bob"]).await;
    let mut service = services.shared_objects.clone();
    service.limits = TimeLimits {
        pause: Duration::from_millis(1),
        ..TimeLimits::default()
    };
    Fixture {
        services,
        rooms,
        service,
        pool,
        accounts,
        list: shopping,
        ledger: trip,
    }
}

fn in_room(id: &str) -> Audience {
    Audience::MatrixRoom(id.to_owned())
}

fn person(id: &str) -> Person {
    Person::parse(id).unwrap()
}

impl Fixture {
    fn ann(&self) -> Requester {
        Requester {
            account: self.accounts[0],
            audience: in_room(GROUP),
            sender: Some(person("@ann:x")),
        }
    }

    async fn add(&self, text: &str) -> Result<Written, AppError> {
        self.service
            .add_item(&self.ann(), "groceries", text, None)
            .await
    }

    async fn spend(&self, expense: &NewExpense) -> Result<Written, AppError> {
        self.service.add_expense(&self.ann(), "trip", expense).await
    }

    fn items(&self) -> Vec<String> {
        let state: ListState = match self.rooms.object(&self.list) {
            SharedObject::List(state) => state,
            SharedObject::Ledger(_) => panic!("not a list"),
        };
        state.items().iter().map(|item| item.text.clone()).collect()
    }

    fn trip(&self) -> LedgerState {
        match self.rooms.object(&self.ledger) {
            SharedObject::Ledger(state) => state,
            SharedObject::List(_) => panic!("not a ledger"),
        }
    }

    async fn log(&self) -> Vec<(String, String, bool)> {
        outcomes(&self.pool).await
    }

    /// Lets a request get as far as its first attempt to send, and no further.
    async fn crash_while_sending(&self, request: impl Future<Output = Result<Written, AppError>>) {
        let before = self.rooms.attempts().len();
        let sending = async {
            while self.rooms.attempts().len() == before {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            done = request => panic!("not interrupted: {done:?}"),
            () = sending => {}
        }
    }
}

fn coffee() -> NewExpense {
    NewExpense {
        amount: "4".into(),
        description: "Coffee".into(),
        payer: None,
        split: SplitWith::Everyone,
        allow_duplicate: false,
    }
}

fn receipt(written: Result<Written, AppError>) -> Receipt {
    match written.unwrap() {
        Written::Done(receipt) => *receipt,
        other => panic!("nothing was done: {other:?}"),
    }
}

fn refusal<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
    match result.unwrap_err() {
        AppError::Conflict(why) | AppError::Validation(why) | AppError::NotFound(why) => why,
        other => panic!("not a refusal: {other:?}"),
    }
}

fn row(op: &str, status: &str, undone: bool) -> (String, String, bool) {
    (op.into(), status.into(), undone)
}

#[tokio::test]
async fn an_item_is_added_for_who_asked() {
    let f = fixture().await;
    let due = NaiveDate::from_ymd_opt(2027, 1, 2);
    let added = f.service.add_item(&f.ann(), "groc", " Eggs ", due).await;

    let receipt = receipt(added);
    assert_eq!(receipt.title, "Groceries");
    assert_eq!(receipt.room_name.as_deref(), Some("Room !group:x"));
    assert!(receipt.certain && !receipt.repeated);
    let change = Change::ItemAdded {
        text: "Eggs".into(),
        due: Some("2027-01-02".into()),
    };
    assert_eq!(receipt.change, change);
    assert_eq!(f.items(), ["Milk", "Eggs"]);
    let sent = &f.rooms.accepted()[0];
    assert_eq!(sent.root_event_id, f.list);
    assert_eq!(sent.requested_by, Some(person("@ann:x")));
    assert_eq!(f.log().await, [row("item.add", "sent", false)]);
}

#[tokio::test]
async fn an_item_is_ticked_and_unticked_by_name() {
    let f = fixture().await;
    let state = readable(
        list("Groceries", &["Oat milk", "Milk", "Eggs", "Egg cups"]),
        true,
    );
    f.rooms.change(&f.list, state);
    let check = |item: &'static str, checked| {
        let f = &f;
        async move {
            f.service
                .check_item(&f.ann(), "Groceries", item, checked)
                .await
        }
    };

    let ticked = receipt(check("milk", true).await);
    let change = Change::ItemChecked {
        text: "Milk".into(),
        checked: true,
    };
    assert_eq!(ticked.change, change);
    // Asked again, it is not taken for another item with "milk" in it.
    assert!(refusal(check("milk", true).await).contains("already done"));
    let ticked = receipt(check("oat", true).await);
    assert!(matches!(ticked.change, Change::ItemChecked { text, .. } if text == "Oat milk"));

    let which = check("egg", true).await.unwrap();
    let both = vec!["Eggs".to_owned(), "Egg cups".to_owned()];
    assert_eq!(which, Written::WhichItem(both));
    assert!(refusal(check("eggs", false).await).contains("not done yet"));
    assert!(refusal(check("bread", true).await).contains("no such item"));
    assert!(refusal(check(" ", true).await).contains("which item"));

    // Of two with one name, the one that is still open.
    let twins = readable(list("Groceries", &["Eggs", "Eggs"]), true);
    f.rooms.change(&f.list, twins);
    receipt(check("eggs", true).await);
    receipt(check("eggs", true).await);
    assert!(refusal(check("bread", true).await).contains("no such item"));

    f.rooms
        .change(&f.list, readable(list("Groceries", &["Eggs"]), true));
    // On, off and on again within two minutes is three changes, not one.
    receipt(check("eggs", true).await);
    receipt(check("eggs", false).await);
    assert!(!receipt(check("eggs", true).await).repeated);
}

#[tokio::test]
async fn an_expense_is_split_between_everybody_unless_told_otherwise() {
    let f = fixture().await;
    let done = receipt(f.spend(&coffee()).await);
    let Change::ExpenseAdded { expense, currency } = done.change else {
        panic!("not an expense");
    };
    assert_eq!((expense.amount_minor(), currency.as_str()), (400, "EUR"));
    assert_eq!(expense.payer(), &person("@ann:x"));
    let both = vec![person("@ann:x"), person("@bob:x")];
    assert_eq!(expense.split(), &Split::Equal(both));
    // Dinner left 15.00 to Ann, the coffee another 2.00.
    assert_eq!(f.trip().balances()[&person("@ann:x")], 1700);

    let exact = NewExpense {
        amount: "10 EUR".into(),
        description: "Tickets".into(),
        payer: Some("bob".into()),
        split: SplitWith::Amounts(vec![("me".into(), "7".into()), ("Bob".into(), "3".into())]),
        allow_duplicate: false,
    };
    receipt(f.spend(&exact).await);
    assert_eq!(f.trip().balances()[&person("@ann:x")], 1000);
}

#[tokio::test]
async fn an_unclear_expense_is_not_recorded() {
    let f = fixture().await;
    let with = |change: &dyn Fn(&mut NewExpense)| {
        let mut expense = coffee();
        change(&mut expense);
        expense
    };
    let twice = vec![("Ann".into(), "2".into()), ("@ann:x".into(), "2".into())];
    for (expense, why) in [
        (with(&|e| e.amount = "$4".into()), "in EUR"),
        (with(&|e| e.amount = "20,50".into()), "after a point"),
        (with(&|e| e.payer = Some("Eve".into())), "not in this room"),
        (
            with(&|e| e.split = SplitWith::Evenly(vec!["Eve".into()])),
            "not in this room",
        ),
        (
            with(&|e| e.split = SplitWith::Evenly(vec!["Bob".into(), "bob".into()])),
            "different people",
        ),
        (
            with(&|e| e.split = SplitWith::Amounts(twice.clone())),
            "named twice",
        ),
        (
            with(&|e| e.split = SplitWith::Amounts(vec![("Bob".into(), "3".into())])),
            "add up",
        ),
        (with(&|e| e.description = " ".into()), "1 to 200"),
    ] {
        let refused = refusal(f.spend(&expense).await);
        assert!(refused.contains(why), "{refused}");
    }
    assert!(f.rooms.attempts().is_empty());

    f.rooms.change(
        &f.ledger,
        readable(ledger("Trip", "HUF", "Dinner", 3000), true),
    );
    assert!(refusal(f.spend(&coffee()).await).contains("decimals"));
}

#[tokio::test]
async fn an_unclear_name_changes_nothing() {
    let f = fixture().await;
    f.rooms.share_list(GROUP, "Groceries for Sunday", &[]);
    let ann = f.ann();
    let add = |name: &'static str| f.service.add_item(&ann, name, "Eggs", None);

    let Written::WhichObject(which) = add("grocer").await.unwrap() else {
        panic!("not asked which");
    };
    assert_eq!(which.len(), 2);
    // A ledger is no place for an item, and Eve's room is none of the group's.
    f.rooms.share_list(OTHER, "Surprise", &[]);
    for name in ["Trip", "Surprise", "Nothing"] {
        let nothing = add(name).await.unwrap();
        assert!(matches!(nothing, Written::NoSuchObject(_)), "{name}");
    }
    assert!(f.rooms.attempts().is_empty());
}

#[tokio::test]
async fn an_unverified_bot_writes_nothing() {
    let f = fixture().await;
    f.rooms.unverify_bot();
    assert!(refusal(f.add("Eggs").await).contains("not verified"));
    assert!(f.rooms.attempts().is_empty() && f.log().await.is_empty());
}

#[tokio::test]
async fn what_halo_would_ignore_is_not_sent() {
    let f = fixture().await;
    assert!(refusal(f.add("milk").await).contains("already on the list"));

    let texts: Vec<String> = (0..100).map(|n| format!("Item {n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    f.rooms
        .change(&f.list, readable(list("Groceries", &texts), true));
    assert!(refusal(f.add("Eggs").await).contains("full"));

    f.rooms
        .change(&f.list, readable(closed(list("Groceries", &[])), true));
    assert!(refusal(f.add("Eggs").await).contains("closed"));

    f.rooms.change(&f.ledger, readable(full_ledger(), true));
    assert!(refusal(f.spend(&coffee()).await).contains("full"));
    assert!(f.rooms.attempts().is_empty() && f.log().await.is_empty());
}

#[tokio::test]
async fn a_ledger_that_cannot_be_read_in_full_is_left_alone() {
    let f = fixture().await;
    let partial = readable(ledger("Trip", "EUR", "Dinner", 3000), false);
    f.rooms.change(&f.ledger, partial);
    assert!(refusal(f.spend(&coffee()).await).contains("can't read all"));

    // A list has no sums to get wrong; the answer says what is not certain.
    let partial = readable(list("Groceries", &["Milk"]), false);
    f.rooms.change(&f.list, partial);
    assert!(!receipt(f.add("Eggs").await).certain);
}

#[tokio::test]
async fn a_lost_answer_does_not_lose_or_repeat_the_change() {
    let f = fixture().await;
    f.rooms.answer(&[Answer::Failed, Answer::AcceptedButLost]);
    receipt(f.spend(&coffee()).await);
    assert_eq!(f.trip().entries().len(), 2);
    let attempts = f.rooms.attempts();
    assert_eq!(attempts.len(), 3);
    assert!(attempts.iter().all(|op_id| *op_id == attempts[0]));

    // Not one answer arrives, but the room has it.
    f.rooms.answer(&[Answer::AcceptedButLost; 3]);
    receipt(f.add("Eggs").await);
    assert_eq!(f.items(), ["Milk", "Eggs"]);
    let sent = [
        row("expense.add", "sent", false),
        row("item.add", "sent", false),
    ];
    assert_eq!(f.log().await, sent);
}

#[tokio::test]
async fn what_did_not_arrive_is_reported_and_can_be_asked_again() {
    let f = fixture().await;
    f.rooms.answer(&[Answer::Failed; 3]);
    assert!(refusal(f.spend(&coffee()).await).contains("probably not saved"));
    assert_eq!(f.rooms.attempts().len(), 3);

    f.rooms.answer(&[Answer::Refused]);
    assert!(refusal(f.spend(&coffee()).await).contains("did not accept"));
    assert_eq!(f.rooms.attempts().len(), 4, "a refusal is final");

    assert!(!receipt(f.spend(&coffee()).await).repeated);
    let failed = row("expense.add", "failed", false);
    let sent = row("expense.add", "sent", false);
    assert_eq!(f.log().await, [failed.clone(), failed, sent]);
}

#[tokio::test]
async fn an_unknown_outcome_is_not_called_a_failure() {
    let f = fixture().await;
    f.rooms.answer(&[Answer::AcceptedButLost; 3]);
    f.rooms.make_unsearchable(true);
    assert!(refusal(f.spend(&coffee()).await).contains("don't know"));
    assert!(refusal(f.spend(&coffee()).await).contains("already being recorded"));

    age(&f.pool, 61).await;
    f.rooms.make_unsearchable(false);
    assert!(receipt(f.spend(&coffee()).await).repeated);
    assert_eq!(f.trip().entries().len(), 2);
}

#[tokio::test]
async fn a_slow_homeserver_gets_a_limited_time() {
    let mut f = fixture().await;
    f.service.limits.sending = Duration::from_millis(300);
    f.rooms.answer(&[Answer::Silence; 3]);
    assert!(refusal(f.spend(&coffee()).await).contains("probably not saved"));
    assert!((1..=3).contains(&f.rooms.attempts().len()));
}

#[tokio::test]
async fn the_same_request_twice_is_done_once() {
    let f = fixture().await;
    let expense = coffee();
    let (one, two) = tokio::join!(f.spend(&expense), f.spend(&expense));
    // The second hears of the first, or that it is still on its way.
    let done = [&one, &two].map(|r| matches!(r, Ok(Written::Done(r)) if !r.repeated));
    assert_eq!(done.iter().filter(|done| **done).count(), 1);
    for other in [one, two].into_iter().filter(Result::is_err) {
        assert!(refusal(other).contains("already being recorded"));
    }
    assert!(receipt(f.spend(&expense).await).repeated);
    assert_eq!(f.trip().entries().len(), 2);

    let twice = NewExpense {
        allow_duplicate: true,
        ..coffee()
    };
    assert!(!receipt(f.spend(&twice).await).repeated);
    assert_eq!(f.trip().entries().len(), 3);
    // Tomorrow's coffee is another one.
    age(&f.pool, 121).await;
    assert!(!receipt(f.spend(&expense).await).repeated);
}

#[tokio::test]
async fn a_crash_before_sending_is_found_out_later() {
    let f = fixture().await;
    f.rooms.answer(&[Answer::Silence]);
    f.crash_while_sending(f.spend(&coffee())).await;
    assert_eq!(f.log().await, [row("expense.add", "pending", false)]);
    assert!(refusal(f.spend(&coffee()).await).contains("already being recorded"));
    let undone = f.service.undo(&f.ann()).await;
    assert!(refusal(undone).contains("still being recorded"));

    age(&f.pool, 61).await;
    assert!(!receipt(f.spend(&coffee()).await).repeated);
    let log = [
        row("expense.add", "failed", false),
        row("expense.add", "sent", false),
    ];
    assert_eq!(f.log().await, log);
    assert_eq!(f.trip().entries().len(), 2);
}

#[tokio::test]
async fn a_crash_after_sending_is_found_out_later() {
    let f = fixture().await;
    f.rooms.answer(&[Answer::AcceptedThenSilence]);
    f.crash_while_sending(f.spend(&coffee())).await;
    age(&f.pool, 61).await;
    assert!(receipt(f.spend(&coffee()).await).repeated);
    assert_eq!(f.log().await, [row("expense.add", "sent", false)]);

    // An undo can find it out, too.
    f.rooms.answer(&[Answer::AcceptedThenSilence]);
    f.crash_while_sending(f.add("Eggs")).await;
    age(&f.pool, 61).await;
    let undone = f.service.undo(&f.ann()).await.unwrap();
    let eggs = Change::ItemRemoved {
        text: "Eggs".into(),
    };
    assert_eq!(undone.change, eggs);
}

#[tokio::test]
async fn undo_takes_back_the_last_addition_and_then_the_one_before() {
    let f = fixture().await;
    receipt(f.add("Eggs").await);
    receipt(f.spend(&coffee()).await);
    receipt(
        f.service
            .check_item(&f.ann(), "Groceries", "Milk", true)
            .await,
    );

    let undone = f.service.undo(&f.ann()).await.unwrap();
    assert!(
        matches!(&undone.change, Change::ExpenseVoided { expense, currency }
        if expense.description() == "Coffee" && currency == "EUR")
    );
    assert_eq!(undone.title, "Trip");
    assert_eq!(f.trip().balances()[&person("@ann:x")], 1500);

    let undone = f.service.undo(&f.ann()).await.unwrap();
    assert!(matches!(undone.change, Change::ItemRemoved { text } if text == "Eggs"));
    assert_eq!(f.items(), ["Milk"]);
    // Ann's own milk is not the bot's to remove.
    let nothing = f.service.undo(&f.ann()).await;
    assert!(refusal(nothing).contains("nothing to undo"));

    // What was undone is not what is asked for now.
    assert!(!receipt(f.add("Eggs").await).repeated);
    assert!(!receipt(f.spend(&coffee()).await).repeated);
}

#[tokio::test]
async fn an_entry_somebody_removed_is_passed_over_once() {
    let f = fixture().await;
    receipt(f.add("Bread").await);
    receipt(f.add("Eggs").await);
    let eggs = f.rooms.accepted()[1].write.entry_id().to_owned();
    let remove = Write::RemoveItem { item: eggs };
    let without = remove.done_to(&f.rooms.object(&f.list), &person("@ann:x"));
    f.rooms.change(&f.list, readable(without, true));

    // Asked for again, it is wanted again.
    assert!(!receipt(f.add("Eggs").await).repeated);
    f.service.undo(&f.ann()).await.unwrap();

    let gone = f.service.undo(&f.ann()).await;
    assert!(refusal(gone).contains("already gone"));
    let undone = f.service.undo(&f.ann()).await.unwrap();
    assert!(matches!(undone.change, Change::ItemRemoved { text } if text == "Bread"));
}

#[tokio::test]
async fn an_undo_stays_within_its_room_its_day_and_its_account() {
    let f = fixture().await;
    let list = f.rooms.share_list(OTHER, "Surprise", &[]);
    receipt(f.add("Eggs").await);
    let elsewhere = Requester {
        audience: in_room(OTHER),
        ..f.ann()
    };
    let cake = f.service.add_item(&elsewhere, "Surprise", "Cake", None);
    receipt(cake.await);

    let bob = Requester {
        account: f.accounts[1],
        audience: Audience::Private,
        sender: None,
    };
    assert!(refusal(f.service.undo(&bob).await).contains("nothing to undo"));

    // The cake is newer, but the group must not hear of it.
    let undone = f.service.undo(&f.ann()).await.unwrap();
    assert!(matches!(undone.change, Change::ItemRemoved { text } if text == "Eggs"));
    assert!(refusal(f.service.undo(&f.ann()).await).contains("nothing to undo"));
    assert!(matches!(f.rooms.object(&list), SharedObject::List(l) if l.items().len() == 1));

    age(&f.pool, 24 * 3600 + 1).await;
    let too_late = f.service.undo(&elsewhere).await;
    assert!(refusal(too_late).contains("nothing to undo"));
}

#[tokio::test]
async fn an_undo_that_cannot_happen_says_why() {
    let f = fixture().await;
    receipt(f.add("Eggs").await);
    f.rooms.answer(&[Answer::Failed; 3]);
    let lost = f.service.undo(&f.ann()).await;
    assert!(refusal(lost).contains("probably not saved"));
    assert_eq!(f.items(), ["Milk", "Eggs"]);

    let before = f.rooms.object(&f.list);
    f.rooms.change(&f.list, readable(closed(before), true));
    assert!(refusal(f.service.undo(&f.ann()).await).contains("closed"));

    f.rooms.change(&f.list, ObjectReading::Unproven);
    assert!(refusal(f.service.undo(&f.ann()).await).contains("can't read all"));
    f.rooms.change(&f.list, ObjectReading::Gone);
    assert!(refusal(f.service.undo(&f.ann()).await).contains("already gone"));
}

#[tokio::test]
async fn an_addition_that_cannot_be_read_is_not_taken_for_a_removed_one() {
    let f = fixture().await;
    let before = f.rooms.object(&f.list);
    receipt(f.add("Eggs").await);
    let after = f.rooms.object(&f.list);

    f.rooms.change(&f.list, readable(before, false));
    assert!(refusal(f.service.undo(&f.ann()).await).contains("can't read all"));

    // It is still the last addition once it can be read.
    f.rooms.change(&f.list, readable(after, true));
    let undone = f.service.undo(&f.ann()).await.unwrap();
    assert!(matches!(undone.change, Change::ItemRemoved { text } if text == "Eggs"));
}

#[tokio::test]
async fn the_log_follows_a_merge_and_holds_no_content() {
    let f = fixture().await;
    receipt(f.add("Eggs").await);
    let expense = NewExpense {
        amount: "98765432.11".into(),
        ..coffee()
    };
    receipt(f.spend(&expense).await);
    let rows = dump(&f.pool).await.join("\n").to_lowercase();
    for content in [
        "egg",
        "coffee",
        "98765432",
        "groceries",
        "trip",
        "ann",
        "bob",
    ] {
        assert!(!rows.contains(content), "{content} in {rows}");
    }

    let (ann, bob) = (f.accounts[0], f.accounts[1]);
    f.services.accounts.merge(&ann, &bob).await.unwrap();
    let merged = Requester {
        account: bob,
        audience: in_room(GROUP),
        sender: Some(person("@ann:x")),
    };
    let undone = f.service.undo(&merged).await.unwrap();
    assert!(matches!(undone.change, Change::ExpenseVoided { .. }));
}

#[tokio::test]
async fn old_writes_are_forgotten() {
    let f = fixture().await;
    receipt(f.add("Eggs").await);
    let month = Duration::from_secs(30 * 86_400);
    assert_eq!(f.service.purge_writes(month).await.unwrap(), 0);
    age(&f.pool, 30 * 86_400 + 60).await;
    assert_eq!(f.service.purge_writes(month).await.unwrap(), 1);
}

fn closed(object: SharedObject) -> SharedObject {
    match object {
        SharedObject::List(state) => SharedObject::List(state.closed()),
        SharedObject::Ledger(_) => panic!("a ledger can't be closed"),
    }
}

fn full_ledger() -> SharedObject {
    let add = |n: i64| {
        let split = Split::Equal(vec![person("@ann:x")]);
        let expense = Expense::new(format!("e{n}"), person("@ann:x"), 1, "Tea".into(), split);
        Operation {
            event_id: format!("${n}"),
            sender: person("@ann:x"),
            timestamp: n,
            op_id: format!("op{n}"),
            counts: true,
            action: Some(LedgerAction::AddExpense(expense.unwrap())),
        }
    };
    let root = LedgerRoot::new("Trip".into(), "EUR".into()).unwrap();
    let state = reduce_ledger(root, person("@ann:x"), (0..500).map(add).collect());
    SharedObject::Ledger(state)
}
