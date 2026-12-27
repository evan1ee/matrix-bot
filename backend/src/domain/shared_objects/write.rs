//! What the bot changes in a shared object for somebody, and what it remembers
//! of it.

use chrono::{DateTime, Duration, NaiveDate, Utc};

use super::text::writable;
use super::{
    check_ledger, check_list, EntryValue, Expense, LedgerAction, LedgerRefusal, ListAction,
    ListItem, ListRefusal, ListState, NewItem, Person, SharedObject, SharedObjectError, Split,
};

/// Equal requests this close together are one request, sent twice.
pub const SAME_REQUEST: Duration = Duration::minutes(2);
/// How long an addition can be undone.
pub const UNDO_WITHIN: Duration = Duration::hours(24);
/// Sending never takes this long, so a write still pending was interrupted.
pub const INTERRUPTED_AFTER: Duration = Duration::seconds(60);

/// A change the bot makes. Halo knows more; the bot never edits what somebody
/// wrote and never closes a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Write {
    AddItem(NewItem),
    CheckItem { item: String, checked: bool },
    RemoveItem { item: String },
    AddExpense(Expense),
    VoidExpense { expense: String },
}

/// An item for a list, without the spaces around its text.
pub fn item_to_add(
    id: String,
    text: &str,
    due: Option<NaiveDate>,
) -> Result<NewItem, SharedObjectError> {
    let due = due.map(|day| day.format("%Y-%m-%d").to_string());
    NewItem::new(id, writable(text)?, None, due)
}

/// An expense for a ledger, without the spaces around its description.
pub fn expense_to_add(
    id: String,
    payer: Person,
    amount_minor: i64,
    description: &str,
    split: Split,
) -> Result<Expense, SharedObjectError> {
    Expense::new(id, payer, amount_minor, writable(description)?, split)
}

enum Action {
    List(ListAction),
    Ledger(LedgerAction),
}

impl Write {
    pub fn kind(&self) -> WriteKind {
        match self {
            Self::AddItem(_) => WriteKind::AddItem,
            Self::CheckItem { .. } => WriteKind::CheckItem,
            Self::RemoveItem { .. } => WriteKind::RemoveItem,
            Self::AddExpense(_) => WriteKind::AddExpense,
            Self::VoidExpense { .. } => WriteKind::VoidExpense,
        }
    }

    /// The item or expense it is about.
    pub fn entry_id(&self) -> &str {
        match self {
            Self::AddItem(item) => item.id(),
            Self::CheckItem { item, .. } | Self::RemoveItem { item } => item,
            Self::AddExpense(expense) => expense.id(),
            Self::VoidExpense { expense } => expense,
        }
    }

    /// Whether Halo would accept this from `bot`, and it would change something.
    pub fn check(&self, object: &SharedObject, bot: &Person) -> Result<(), WriteRefusal> {
        match (object, self.action()) {
            (SharedObject::List(list), Action::List(action)) => {
                check_list(list, bot, &action)?;
                self.check_new(list)
            }
            (SharedObject::Ledger(ledger), Action::Ledger(action)) => {
                Ok(check_ledger(ledger, bot, &action)?)
            }
            _ => Err(WriteRefusal::WrongKind),
        }
    }

    /// Whether the list does not already say so.
    fn check_new(&self, list: &ListState) -> Result<(), WriteRefusal> {
        let has = |test: &dyn Fn(&ListItem) -> bool| list.items().iter().any(test);
        match self {
            Self::AddItem(new) => {
                let text = plain(new.text());
                match has(&|item| !item.is_checked() && plain(&item.text) == text) {
                    true => Err(WriteRefusal::AlreadyListed),
                    false => Ok(()),
                }
            }
            Self::CheckItem { item: id, checked } => {
                match has(&|item| item.id == *id && item.is_checked() == *checked) {
                    true if *checked => Err(WriteRefusal::AlreadyDone),
                    true => Err(WriteRefusal::NotDone),
                    false => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    fn action(&self) -> Action {
        match self.clone() {
            Self::AddItem(item) => Action::List(ListAction::Add(item)),
            Self::CheckItem { item, checked } => Action::List(ListAction::Check { item, checked }),
            Self::RemoveItem { item } => Action::List(ListAction::Remove { item }),
            Self::AddExpense(expense) => Action::Ledger(LedgerAction::AddExpense(expense)),
            Self::VoidExpense { expense } => Action::Ledger(LedgerAction::VoidExpense(expense)),
        }
    }

    /// `object` as Halo shows it once `sender` did this.
    #[cfg(test)]
    pub fn done_to(&self, object: &SharedObject, sender: &Person) -> SharedObject {
        let mut object = object.clone();
        match (&mut object, self.action()) {
            (SharedObject::List(list), Action::List(action)) => list.carry_out(sender, action),
            (SharedObject::Ledger(ledger), Action::Ledger(action)) => {
                ledger.carry_out(sender, action);
            }
            _ => {}
        }
        object
    }

    /// What makes two requests the same, whatever ids they were given.
    pub fn essence(&self) -> Vec<String> {
        let mut essence = vec![self.kind().as_str().to_owned()];
        match self {
            Self::AddItem(item) => {
                essence.push(plain(item.text()));
                essence.extend(item.due().map(str::to_owned));
            }
            Self::CheckItem { item, checked } => {
                essence.extend([item.clone(), checked.to_string()]);
            }
            Self::RemoveItem { item } => essence.push(item.clone()),
            Self::AddExpense(expense) => {
                essence.extend([
                    expense.payer().as_str().to_owned(),
                    plain(expense.description()),
                ]);
                // They add up to the amount.
                let shares = expense.shares().iter();
                essence
                    .extend(shares.map(|(person, share)| format!("{share} {}", person.as_str())));
            }
            Self::VoidExpense { expense } => essence.push(expense.clone()),
        }
        essence
    }
}

/// How a text compares: neither case nor spacing makes a difference.
pub fn plain(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// Why nothing is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WriteRefusal {
    #[error(transparent)]
    List(#[from] ListRefusal),
    #[error(transparent)]
    Ledger(#[from] LedgerRefusal),
    #[error("it is already on the list")]
    AlreadyListed,
    #[error("it is already done")]
    AlreadyDone,
    #[error("it is not done yet")]
    NotDone,
    #[error("a list has no expenses and a ledger no items")]
    WrongKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    AddItem,
    CheckItem,
    RemoveItem,
    AddExpense,
    VoidExpense,
}

impl WriteKind {
    /// Halo's name for it, which is also the stored one.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AddItem => "item.add",
            Self::CheckItem => "item.check",
            Self::RemoveItem => "item.remove",
            Self::AddExpense => "expense.add",
            Self::VoidExpense => "expense.void",
        }
    }

    /// The kind stored under `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::AddItem,
            Self::CheckItem,
            Self::RemoveItem,
            Self::AddExpense,
            Self::VoidExpense,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == name)
    }

    /// The kind this one takes back.
    pub fn undoes(self) -> Option<Self> {
        match self {
            Self::RemoveItem => Some(Self::AddItem),
            Self::VoidExpense => Some(Self::AddExpense),
            Self::AddItem | Self::CheckItem | Self::AddExpense => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStatus {
    /// Being sent, or interrupted while it was.
    Pending,
    Sent,
    Failed,
}

impl WriteStatus {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sent => "sent",
            Self::Failed => "failed",
        }
    }

    /// The status stored under `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Pending, Self::Sent, Self::Failed]
            .into_iter()
            .find(|status| status.as_str() == name)
    }
}

/// A write as the log remembers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedWrite {
    pub id: i64,
    pub room_id: String,
    pub root_event_id: String,
    pub op_id: String,
    pub kind: WriteKind,
    pub entry_id: String,
    pub status: WriteStatus,
    pub created_at: DateTime<Utc>,
}

impl LoggedWrite {
    /// Whether what it did still stands in `object`, so that the same request
    /// again asks for nothing new. An entry `object` does not know may only be
    /// too recent for it.
    pub fn stands_in(&self, object: &SharedObject) -> bool {
        match (self.kind, object) {
            (WriteKind::AddItem, SharedObject::List(list)) => !list.was_removed(&self.entry_id),
            (WriteKind::AddExpense, SharedObject::Ledger(ledger)) => {
                !ledger.entries().iter().any(|entry| {
                    entry.voided
                        && matches!(&entry.value, EntryValue::Expense(e) if e.id() == self.entry_id)
                })
            }
            // Ticking twice does no harm, and the item was looked at just now.
            (WriteKind::CheckItem, _) => false,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{reduce_ledger, reduce_list, LedgerRoot, ListMode, ListRoot, Operation};
    use super::*;

    fn person(id: &str) -> Person {
        Person::parse(id).unwrap()
    }

    fn done<A>(n: i64, sender: &str, action: A) -> Operation<A> {
        Operation {
            event_id: format!("${n}"),
            sender: person(sender),
            timestamp: n,
            op_id: format!("op{n}"),
            counts: true,
            action: Some(action),
        }
    }

    /// Ann's list with "Milk" (`milk`), after `actions` of hers.
    fn list(actions: Vec<ListAction>) -> SharedObject {
        let milk = NewItem::new("milk".into(), "Milk".into(), None, None).unwrap();
        let root = ListRoot::new("Food".into(), ListMode::Todo, vec![milk]).unwrap();
        let ops = (1..).zip(actions).map(|(n, a)| done(n, "@ann:x", a));
        SharedObject::List(reduce_list(root, person("@ann:x"), ops.collect()))
    }

    fn ledger(actions: Vec<LedgerAction>) -> SharedObject {
        let root = LedgerRoot::new("Trip".into(), "EUR".into()).unwrap();
        let ops = (1..).zip(actions).map(|(n, a)| done(n, "@bot:x", a));
        SharedObject::Ledger(reduce_ledger(root, person("@ann:x"), ops.collect()))
    }

    fn item(id: &str, text: &str) -> Write {
        Write::AddItem(item_to_add(id.into(), text, None).unwrap())
    }

    fn expense(id: &str, what: &str, amount: i64, between: &[&str]) -> Write {
        let split = Split::Equal(between.iter().map(|id| person(id)).collect());
        let expense = expense_to_add(id.into(), person("@ann:x"), amount, what, split);
        Write::AddExpense(expense.unwrap())
    }

    fn check(write: &Write, object: &SharedObject) -> Result<(), WriteRefusal> {
        write.check(object, &person("@bot:x"))
    }

    #[test]
    fn what_changes_nothing_is_refused() {
        let tick = |checked| Write::CheckItem {
            item: "milk".into(),
            checked,
        };
        let open = list(vec![]);
        assert_eq!(check(&item("a", "Eggs"), &open), Ok(()));
        let again = check(&item("a", "  mILK "), &open);
        assert_eq!(again, Err(WriteRefusal::AlreadyListed));
        assert_eq!(check(&tick(true), &open), Ok(()));
        assert_eq!(check(&tick(false), &open), Err(WriteRefusal::NotDone));

        let ticked = list(vec![ListAction::Check {
            item: "milk".into(),
            checked: true,
        }]);
        assert_eq!(check(&tick(true), &ticked), Err(WriteRefusal::AlreadyDone));
        assert_eq!(check(&tick(false), &ticked), Ok(()));
        // The milk that was bought last week is no reason not to buy more.
        assert_eq!(check(&item("a", "Milk"), &ticked), Ok(()));
    }

    #[test]
    fn what_halo_would_ignore_is_refused() {
        let closed = list(vec![ListAction::Close]);
        let refused = check(&item("a", "Eggs"), &closed);
        assert_eq!(refused, Err(ListRefusal::Closed.into()));

        // Ann's, not the bot's.
        let remove = Write::RemoveItem {
            item: "milk".into(),
        };
        let refused = check(&remove, &list(vec![]));
        assert_eq!(refused, Err(ListRefusal::NotAllowed.into()));

        let dinner = expense("e", "Dinner", 100, &["@ann:x"]);
        assert_eq!(check(&dinner, &ledger(vec![])), Ok(()));
        assert_eq!(check(&dinner, &closed), Err(WriteRefusal::WrongKind));
        let void = Write::VoidExpense {
            expense: "e".into(),
        };
        let refused = check(&void, &ledger(vec![]));
        assert_eq!(refused, Err(LedgerRefusal::NoSuchEntry.into()));
    }

    #[test]
    fn text_is_trimmed_and_must_be_visible_in_every_client() {
        let eggs = item_to_add("a".into(), " Eggs\n", None).unwrap();
        assert_eq!(eggs.text(), "Eggs");
        for blank in ["", "  ", "\u{200b}", "\u{feff}", "\u{2060} \u{200d}"] {
            let refused = item_to_add("a".into(), blank, None);
            assert_eq!(refused, Err(SharedObjectError::Text), "{blank:?}");
        }
        // A joiner inside a text is part of it.
        assert!(item_to_add("a".into(), "👨\u{200d}👩\u{200d}👧", None).is_ok());
    }

    #[test]
    fn equal_requests_have_one_essence() {
        let same = |a: &Write, b: &Write| a.essence() == b.essence();
        assert!(same(&item("a", "Oat milk"), &item("b", " oat  MILK")));
        assert!(!same(&item("a", "Milk"), &item("b", "Eggs")));
        let day = NaiveDate::from_ymd_opt(2027, 1, 2);
        let dated = item_to_add("b".into(), "Milk", day).unwrap();
        assert!(!same(&item("a", "Milk"), &Write::AddItem(dated)));

        let both = ["@ann:x", "@bob:x"];
        let coffee = expense("a", "Coffee", 400, &both);
        let exact = Split::Amounts(both.iter().map(|id| (person(id), 200)).collect());
        let written_out = expense_to_add("b".into(), person("@ann:x"), 400, "coffee", exact);
        assert!(same(&coffee, &Write::AddExpense(written_out.unwrap())));
        for other in [
            expense("b", "Coffee", 402, &both),
            expense("b", "Coffee", 400, &["@ann:x"]),
            expense("b", "Tea", 400, &both),
        ] {
            assert!(!same(&coffee, &other), "{other:?}");
        }
    }

    #[test]
    fn a_write_stands_until_somebody_takes_it_back() {
        let logged = |kind, entry: &str| LoggedWrite {
            id: 1,
            room_id: "!a:x".into(),
            root_event_id: "$1".into(),
            op_id: "op".into(),
            kind,
            entry_id: entry.into(),
            status: WriteStatus::Sent,
            created_at: Utc::now(),
        };
        let milk = logged(WriteKind::AddItem, "milk");
        assert!(milk.stands_in(&list(vec![])));
        assert!(!milk.stands_in(&list(vec![ListAction::Remove {
            item: "milk".into()
        }])));
        assert!(logged(WriteKind::AddItem, "new").stands_in(&list(vec![])));

        let Write::AddExpense(dinner) = expense("e", "Dinner", 100, &["@ann:x"]) else {
            panic!("not an expense");
        };
        let added = LedgerAction::AddExpense(dinner);
        let voided = LedgerAction::VoidExpense("e".into());
        let entry = logged(WriteKind::AddExpense, "e");
        assert!(entry.stands_in(&ledger(vec![added.clone()])));
        assert!(!entry.stands_in(&ledger(vec![added, voided])));
    }

    #[test]
    fn stored_names_come_back() {
        for name in [
            "item.add",
            "item.check",
            "item.remove",
            "expense.add",
            "expense.void",
        ] {
            assert_eq!(WriteKind::from_name(name).unwrap().as_str(), name);
        }
        for name in ["pending", "sent", "failed"] {
            assert_eq!(WriteStatus::from_name(name).unwrap().as_str(), name);
        }
        assert_eq!(WriteKind::from_name("list.close"), None);
        assert_eq!(WriteStatus::from_name(""), None);
    }
}
