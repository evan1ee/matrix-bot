//! A shared expense ledger, as Halo's `LedgerModule` reads it.
//!
//! Entries are never edited, only voided, and a voided entry stays visible.

use std::collections::BTreeMap;

use super::balance::is_amount;
use super::text::{valid_entry_id, valid_text};
use super::{in_order, settle_up, shares, Operation, Person, SharedObjectError, Split, Transfer};

/// Voided entries count too.
const MAX_ENTRIES: usize = 500;

/// The message that creates a ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRoot {
    title: String,
    currency: String,
}

impl LedgerRoot {
    /// `currency` only has to look like an ISO 4217 code, as in Halo.
    pub fn new(title: String, currency: String) -> Result<Self, SharedObjectError> {
        valid_text(&title)?;
        if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(SharedObjectError::Currency);
        }
        Ok(Self { title, currency })
    }
}

/// Something `payer` paid for the people in the split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expense {
    id: String,
    payer: Person,
    amount_minor: i64,
    description: String,
    split: Split,
    shares: BTreeMap<Person, i64>,
}

impl Expense {
    pub fn new(
        id: String,
        payer: Person,
        amount_minor: i64,
        description: String,
        split: Split,
    ) -> Result<Self, SharedObjectError> {
        valid_entry_id(&id)?;
        valid_amount(amount_minor)?;
        valid_text(&description)?;
        let shares = shares(amount_minor, &split).ok_or(SharedObjectError::Split)?;
        Ok(Self {
            id,
            payer,
            amount_minor,
            description,
            split,
            shares,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn payer(&self) -> &Person {
        &self.payer
    }

    pub fn amount_minor(&self) -> i64 {
        self.amount_minor
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn split(&self) -> &Split {
        &self.split
    }

    /// What each person owes of it.
    pub fn shares(&self) -> &BTreeMap<Person, i64> {
        &self.shares
    }
}

/// `from` paid `to` back, outside Halo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settlement {
    id: String,
    from: Person,
    to: Person,
    amount_minor: i64,
}

impl Settlement {
    pub fn new(
        id: String,
        from: Person,
        to: Person,
        amount_minor: i64,
    ) -> Result<Self, SharedObjectError> {
        valid_entry_id(&id)?;
        valid_amount(amount_minor)?;
        if from == to {
            return Err(SharedObjectError::SamePerson);
        }
        Ok(Self {
            id,
            from,
            to,
            amount_minor,
        })
    }

    pub fn from(&self) -> &Person {
        &self.from
    }

    pub fn to(&self) -> &Person {
        &self.to
    }
}

/// One change to a ledger. A void carries the id of its entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerAction {
    AddExpense(Expense),
    AddSettlement(Settlement),
    VoidExpense(String),
    VoidSettlement(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryValue {
    Expense(Expense),
    Settlement(Settlement),
}

impl EntryValue {
    /// An expense and a settlement may have the same id.
    pub fn id(&self) -> &str {
        match self {
            Self::Expense(expense) => &expense.id,
            Self::Settlement(settlement) => &settlement.id,
        }
    }

    pub fn amount_minor(&self) -> i64 {
        match self {
            Self::Expense(expense) => expense.amount_minor,
            Self::Settlement(settlement) => settlement.amount_minor,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    pub value: EntryValue,
    /// Who recorded it, not necessarily who paid.
    pub added_by: Person,
    pub voided: bool,
}

/// A ledger after its operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerState {
    title: String,
    currency: String,
    creator: Person,
    entries: Vec<LedgerEntry>,
    balances: BTreeMap<Person, i64>,
}

impl LedgerState {
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }

    pub fn creator(&self) -> &Person {
        &self.creator
    }

    /// Every entry in the order it was added, voided ones included.
    pub fn entries(&self) -> &[LedgerEntry] {
        &self.entries
    }

    /// Above zero is owed money, below zero owes it. Who is even is left out,
    /// and the sum is always zero.
    pub fn balances(&self) -> &BTreeMap<Person, i64> {
        &self.balances
    }

    /// Who pays whom to bring every balance to zero.
    pub fn settle_up(&self) -> Vec<Transfer> {
        settle_up(&self.balances)
    }

    /// Does what `sender` asks, or nothing if Halo would refuse it.
    pub(super) fn carry_out(&mut self, sender: &Person, action: LedgerAction) {
        if check_ledger(self, sender, &action).is_ok() {
            apply(self, sender.clone(), action);
        }
    }

    fn position(&self, action: &LedgerAction) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| match (&entry.value, action) {
                (EntryValue::Expense(a), LedgerAction::AddExpense(b)) => a.id == b.id,
                (EntryValue::Settlement(a), LedgerAction::AddSettlement(b)) => a.id == b.id,
                (EntryValue::Expense(a), LedgerAction::VoidExpense(id)) => a.id == *id,
                (EntryValue::Settlement(a), LedgerAction::VoidSettlement(id)) => a.id == *id,
                _ => false,
            })
    }

    fn add(&mut self, value: EntryValue, added_by: Person) {
        self.count(&value, 1);
        self.entries.push(LedgerEntry {
            value,
            added_by,
            voided: false,
        });
    }

    fn void(&mut self, position: usize) {
        let entry = &mut self.entries[position];
        entry.voided = true;
        let value = entry.value.clone();
        self.count(&value, -1);
    }

    /// Adds an entry to the balances, or takes it out again with a `sign` of -1.
    fn count(&mut self, value: &EntryValue, sign: i64) {
        match value {
            EntryValue::Expense(expense) => {
                self.owe(&expense.payer, sign * expense.amount_minor);
                for (person, share) in &expense.shares {
                    self.owe(person, -sign * share);
                }
            }
            EntryValue::Settlement(settlement) => {
                self.owe(&settlement.from, sign * settlement.amount_minor);
                self.owe(&settlement.to, -sign * settlement.amount_minor);
            }
        }
    }

    /// Changes what `person` is owed.
    fn owe(&mut self, person: &Person, amount: i64) {
        let balance = self.balances.entry(person.clone()).or_default();
        *balance += amount;
        if *balance == 0 {
            self.balances.remove(person);
        }
    }
}

/// Why an action leaves a ledger as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LedgerRefusal {
    #[error("the ledger is full")]
    Full,
    #[error("this entry id was used before")]
    IdUsed,
    #[error("there is no such entry")]
    NoSuchEntry,
    #[error("the entry is already voided")]
    AlreadyVoided,
    #[error("only the two people involved can record a settlement")]
    NotInvolved,
    #[error("only the ledger's creator or who added the entry may void it")]
    NotAllowed,
}

/// The ledger `creator` started with `root`, after everything done to it.
pub fn reduce_ledger(
    root: LedgerRoot,
    creator: Person,
    ops: Vec<Operation<LedgerAction>>,
) -> LedgerState {
    let mut state = LedgerState {
        title: root.title,
        currency: root.currency,
        creator,
        entries: Vec::new(),
        balances: BTreeMap::new(),
    };
    for op in in_order(ops) {
        if let Some(action) = op.action {
            state.carry_out(&op.sender, action);
        }
    }
    state
}

/// Whether Halo would accept `action` from `sender`. Anyone may add an expense,
/// also one that somebody else paid.
pub fn check_ledger(
    state: &LedgerState,
    sender: &Person,
    action: &LedgerAction,
) -> Result<(), LedgerRefusal> {
    let entry = state.position(action).map(|at| &state.entries[at]);
    match action {
        LedgerAction::AddExpense(_) | LedgerAction::AddSettlement(_) => {
            if entry.is_some() {
                return Err(LedgerRefusal::IdUsed);
            }
            if state.entries.len() >= MAX_ENTRIES {
                return Err(LedgerRefusal::Full);
            }
            match action {
                LedgerAction::AddSettlement(s) if *sender != s.from && *sender != s.to => {
                    Err(LedgerRefusal::NotInvolved)
                }
                _ => Ok(()),
            }
        }
        LedgerAction::VoidExpense(_) | LedgerAction::VoidSettlement(_) => {
            let entry = entry.ok_or(LedgerRefusal::NoSuchEntry)?;
            if *sender != entry.added_by && *sender != state.creator {
                Err(LedgerRefusal::NotAllowed)
            } else if entry.voided {
                Err(LedgerRefusal::AlreadyVoided)
            } else {
                Ok(())
            }
        }
    }
}

/// Carries out an action `check_ledger` accepted.
fn apply(state: &mut LedgerState, sender: Person, action: LedgerAction) {
    let position = state.position(&action);
    match action {
        LedgerAction::AddExpense(expense) => state.add(EntryValue::Expense(expense), sender),
        LedgerAction::AddSettlement(settlement) => {
            state.add(EntryValue::Settlement(settlement), sender);
        }
        LedgerAction::VoidExpense(_) | LedgerAction::VoidSettlement(_) => {
            if let Some(position) = position {
                state.void(position);
            }
        }
    }
}

fn valid_amount(amount_minor: i64) -> Result<(), SharedObjectError> {
    is_amount(amount_minor)
        .then_some(())
        .ok_or(SharedObjectError::Amount)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRILLION: i64 = 1_000_000_000_000;

    fn person(name: &str) -> Person {
        Person::parse(&format!("@{name}:x.org")).unwrap()
    }

    fn equal(names: &[&str]) -> Split {
        Split::Equal(names.iter().map(|name| person(name)).collect())
    }

    /// `payer` paid `amount` for ann, bob and carol.
    fn expense(id: &str, payer: &str, amount: i64) -> LedgerAction {
        let split = equal(&["ann", "bob", "carol"]);
        LedgerAction::AddExpense(
            Expense::new(id.into(), person(payer), amount, "Dinner".into(), split).unwrap(),
        )
    }

    fn settlement(id: &str, from: &str, to: &str, amount: i64) -> LedgerAction {
        LedgerAction::AddSettlement(
            Settlement::new(id.into(), person(from), person(to), amount).unwrap(),
        )
    }

    fn void_expense(id: &str) -> LedgerAction {
        LedgerAction::VoidExpense(id.into())
    }

    fn void_settlement(id: &str) -> LedgerAction {
        LedgerAction::VoidSettlement(id.into())
    }

    /// Ann's ledger, after these actions in this order.
    fn ledger(actions: &[(&str, LedgerAction)]) -> LedgerState {
        let root = LedgerRoot::new("Trip".into(), "EUR".into()).unwrap();
        let ops = actions
            .iter()
            .zip(1_i64..)
            .map(|((sender, action), n)| Operation {
                event_id: format!("${n}"),
                sender: person(sender),
                timestamp: n,
                op_id: n.to_string(),
                counts: true,
                action: Some(action.clone()),
            });
        reduce_ledger(root, person("ann"), ops.collect())
    }

    fn balances(state: &LedgerState) -> Vec<(&str, i64)> {
        assert_eq!(state.balances().values().sum::<i64>(), 0);
        state
            .balances()
            .iter()
            .map(|(person, balance)| (&person.as_str()[1..person.as_str().len() - 6], *balance))
            .collect()
    }

    /// What `sender` is told, having checked that the ledger stays as it was.
    fn refusal(
        before: &[(&str, LedgerAction)],
        sender: &str,
        action: LedgerAction,
    ) -> LedgerRefusal {
        let state = ledger(before);
        let refusal = check_ledger(&state, &person(sender), &action).unwrap_err();
        let mut after = before.to_vec();
        after.push((sender, action));
        assert_eq!(ledger(&after), state);
        refusal
    }

    #[test]
    fn a_ledger_has_a_title_and_a_currency() {
        let state = ledger(&[]);
        assert_eq!((state.title(), state.currency()), ("Trip", "EUR"));
        assert_eq!(state.creator(), &person("ann"));
        assert!(state.entries().is_empty());
        assert!(state.settle_up().is_empty());

        let root = |title: &str, currency: &str| LedgerRoot::new(title.into(), currency.into());
        assert_eq!(root(" ", "EUR"), Err(SharedObjectError::Text));
        for currency in ["eur", "EU", "EURO", "E1R", "", "Ü1"] {
            assert_eq!(root("Trip", currency), Err(SharedObjectError::Currency));
        }
    }

    #[test]
    fn an_expense_must_be_valid() {
        let new = |id: &str, amount, text: &str, split| {
            Expense::new(id.into(), person("ann"), amount, text.into(), split).map(|_| ())
        };
        let split = || equal(&["ann", "bob"]);
        assert_eq!(new("a1", 1, " Taxi ", split()), Ok(()));
        assert_eq!(new("a1", TRILLION, "Taxi", split()), Ok(()));
        assert_eq!(
            new("A1", 1, "Taxi", split()),
            Err(SharedObjectError::EntryId)
        );
        assert_eq!(new("a1", 1, " ", split()), Err(SharedObjectError::Text));
        assert_eq!(
            new("a1", 1, "Taxi", equal(&[])),
            Err(SharedObjectError::Split)
        );
        for amount in [0, -5, TRILLION + 1] {
            assert_eq!(
                new("a1", amount, "Taxi", split()),
                Err(SharedObjectError::Amount)
            );
        }
    }

    #[test]
    fn a_settlement_must_be_valid() {
        let new = |id: &str, to, amount| {
            Settlement::new(id.into(), person("ann"), person(to), amount).map(|_| ())
        };
        assert_eq!(new("s1", "bob", TRILLION), Ok(()));
        assert_eq!(new("", "bob", 1), Err(SharedObjectError::EntryId));
        assert_eq!(new("s1", "ann", 1), Err(SharedObjectError::SamePerson));
        for amount in [0, -5, TRILLION + 1] {
            assert_eq!(new("s1", "bob", amount), Err(SharedObjectError::Amount));
        }
    }

    #[test]
    fn the_payer_is_owed_what_the_others_share() {
        let state = ledger(&[("ann", expense("a1", "ann", 100))]);
        assert_eq!(
            balances(&state),
            [("ann", 66), ("bob", -33), ("carol", -33)]
        );
    }

    #[test]
    fn a_payer_may_be_outside_the_split_and_someone_else_may_record_it() {
        let state = ledger(&[("bob", expense("a1", "dan", 90))]);
        assert_eq!(
            balances(&state),
            [("ann", -30), ("bob", -30), ("carol", -30), ("dan", 90)]
        );
        assert_eq!(state.entries()[0].added_by, person("bob"));
    }

    #[test]
    fn a_settlement_pays_a_debt_back() {
        let state = ledger(&[
            ("ann", expense("a1", "ann", 90)),
            ("bob", settlement("s1", "bob", "ann", 30)),
        ]);
        // Bob is even, so he is left out.
        assert_eq!(balances(&state), [("ann", 30), ("carol", -30)]);
        assert_eq!(
            state.settle_up(),
            [Transfer {
                from: person("carol"),
                to: person("ann"),
                amount_minor: 30
            }]
        );
    }

    #[test]
    fn only_the_two_people_record_a_settlement() {
        let paid = || settlement("s1", "bob", "carol", 30);
        for sender in ["bob", "carol"] {
            assert_eq!(ledger(&[(sender, paid())]).entries().len(), 1);
        }
        // Not even the ledger's creator.
        assert_eq!(refusal(&[], "ann", paid()), LedgerRefusal::NotInvolved);
    }

    #[test]
    fn an_expense_and_a_settlement_can_share_an_id() {
        let before = [
            ("ann", expense("x", "ann", 90)),
            ("bob", settlement("x", "bob", "ann", 30)),
        ];
        assert_eq!(ledger(&before).entries().len(), 2);

        let voided = |action| {
            let mut actions = before.to_vec();
            actions.push(("ann", action));
            let state = ledger(&actions);
            [state.entries()[0].voided, state.entries()[1].voided]
        };
        assert_eq!(voided(void_expense("x")), [true, false]);
        assert_eq!(voided(void_settlement("x")), [false, true]);
    }

    #[test]
    fn an_id_is_used_once_even_after_a_void() {
        let mut before = vec![
            ("ann", expense("x", "ann", 90)),
            ("ann", settlement("y", "ann", "bob", 5)),
        ];
        let again = || expense("x", "bob", 10);
        let paid_again = || settlement("y", "bob", "ann", 10);
        assert_eq!(refusal(&before, "bob", again()), LedgerRefusal::IdUsed);
        assert_eq!(refusal(&before, "bob", paid_again()), LedgerRefusal::IdUsed);
        before.push(("ann", void_expense("x")));
        before.push(("ann", void_settlement("y")));
        assert_eq!(refusal(&before, "bob", again()), LedgerRefusal::IdUsed);
        assert_eq!(refusal(&before, "bob", paid_again()), LedgerRefusal::IdUsed);
    }

    #[test]
    fn a_void_takes_an_entry_out_of_the_balances_but_keeps_it() {
        let mut actions = vec![
            ("bob", expense("a1", "ann", 100)),
            ("bob", expense("a2", "carol", 50)),
            ("bob", settlement("s1", "bob", "ann", 7)),
        ];
        let kept = ledger(&actions[1..2]);
        actions.push(("bob", void_expense("a1")));
        actions.push(("bob", void_settlement("s1")));
        let state = ledger(&actions);
        assert_eq!(balances(&state), balances(&kept));
        let voided: Vec<_> = state.entries().iter().map(|entry| entry.voided).collect();
        assert_eq!(voided, [true, false, true]);
    }

    #[test]
    fn whoever_added_an_entry_or_created_the_ledger_voids_it() {
        // Carol paid, but bob recorded it.
        let before = [("bob", expense("a1", "carol", 90))];
        for sender in ["ann", "bob"] {
            let actions = [before[0].clone(), (sender, void_expense("a1"))];
            assert!(ledger(&actions).entries()[0].voided, "{sender}");
        }
        assert_eq!(
            refusal(&before, "carol", void_expense("a1")),
            LedgerRefusal::NotAllowed
        );
    }

    #[test]
    fn an_entry_is_voided_once() {
        let before = [
            ("ann", expense("a1", "ann", 90)),
            ("ann", void_expense("a1")),
        ];
        assert_eq!(
            refusal(&before, "ann", void_expense("a1")),
            LedgerRefusal::AlreadyVoided
        );
        assert_eq!(
            refusal(&before, "ann", void_expense("a2")),
            LedgerRefusal::NoSuchEntry
        );
        // An expense's id does not name a settlement.
        assert_eq!(
            refusal(&before, "ann", void_settlement("a1")),
            LedgerRefusal::NoSuchEntry
        );
    }

    #[test]
    fn a_ledger_holds_500_entries_voided_ones_included() {
        let mut actions: Vec<_> = (0..499)
            .map(|n| ("ann", expense(&format!("e{n}"), "ann", TRILLION)))
            .collect();
        actions.push(("ann", settlement("s1", "ann", "bob", 1)));
        actions.push(("ann", void_expense("e0")));
        let state = ledger(&actions);
        assert_eq!(state.entries().len(), 500);
        assert_eq!(balances(&state).len(), 3);
        for action in [expense("new", "ann", 1), settlement("new", "ann", "bob", 1)] {
            assert_eq!(refusal(&actions, "ann", action), LedgerRefusal::Full);
        }
        // Voiding still works.
        assert_eq!(
            check_ledger(&state, &person("ann"), &void_expense("e1")),
            Ok(())
        );
    }

    #[test]
    fn an_entry_that_cannot_be_read_changes_nothing() {
        let root = LedgerRoot::new("Trip".into(), "EUR".into()).unwrap();
        let unreadable = Operation {
            event_id: "$1".into(),
            sender: person("ann"),
            timestamp: 1,
            op_id: "1".into(),
            counts: true,
            action: None,
        };
        assert_eq!(
            reduce_ledger(root, person("ann"), vec![unreadable]),
            ledger(&[])
        );
    }
}
