//! Who owes what: shares of an expense, and the payments that settle a ledger.
//!
//! Integers only. Every client must reach the same numbers, so both the odd
//! unit of an equal split and a tie between two debts go by user id.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use super::Person;

const MAX_PEOPLE: usize = 50;
/// Far beyond any shared bill, and 500 of them are far from `i64::MAX`.
const MAX_AMOUNT_MINOR: i64 = 1_000_000_000_000;

/// How an expense is shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Split {
    /// Evenly between these people.
    Equal(Vec<Person>),
    /// Exact minor units for each person. A share may be zero.
    Amounts(BTreeMap<Person, i64>),
}

/// `from` pays `to`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub from: Person,
    pub to: Person,
    pub amount_minor: i64,
}

pub(super) fn is_amount(amount_minor: i64) -> bool {
    (1..=MAX_AMOUNT_MINOR).contains(&amount_minor)
}

/// What each person owes of `amount_minor`, or `None` when Halo would not
/// accept the amount or the split. What does not divide evenly goes one unit at
/// a time to the first people by id.
pub fn shares(amount_minor: i64, split: &Split) -> Option<BTreeMap<Person, i64>> {
    if !is_amount(amount_minor) {
        return None;
    }
    match split {
        Split::Equal(people) => {
            if !(1..=MAX_PEOPLE).contains(&people.len()) {
                return None;
            }
            let count = i64::try_from(people.len()).ok()?;
            let (base, remainder) = (amount_minor / count, amount_minor % count);
            let mut sorted = people.clone();
            sorted.sort();
            let shares: BTreeMap<_, _> = sorted
                .into_iter()
                .zip(0_i64..)
                .map(|(person, n)| (person, base + i64::from(n < remainder)))
                .collect();
            // Fewer shares than people: someone was named twice.
            (shares.len() == people.len()).then_some(shares)
        }
        Split::Amounts(shares) => {
            let valid = (1..=MAX_PEOPLE).contains(&shares.len())
                && shares
                    .values()
                    .all(|share| (0..=MAX_AMOUNT_MINOR).contains(share))
                && shares.values().sum::<i64>() == amount_minor;
            valid.then(|| shares.clone())
        }
    }
}

/// The payments that bring every balance to zero: the largest debt goes to the
/// largest credit until none are left; between equals, the first id goes first.
///
/// Heaps, because the people come from room events and there can be thousands.
pub fn settle_up(balances: &BTreeMap<Person, i64>) -> Vec<Transfer> {
    let mut creditors = BinaryHeap::new();
    let mut debtors = BinaryHeap::new();
    for (person, &balance) in balances {
        match balance {
            1.. => creditors.push((balance, Reverse(person))),
            0 => {}
            _ => debtors.push((-balance, Reverse(person))),
        }
    }

    let mut transfers = Vec::new();
    while let (Some((credit, to)), Some((debt, from))) = (creditors.pop(), debtors.pop()) {
        let amount_minor = credit.min(debt);
        transfers.push(Transfer {
            from: from.0.clone(),
            to: to.0.clone(),
            amount_minor,
        });
        if credit > amount_minor {
            creditors.push((credit - amount_minor, to));
        }
        if debt > amount_minor {
            debtors.push((debt - amount_minor, from));
        }
    }
    transfers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str) -> Person {
        Person::parse(&format!("@{name}:x.org")).unwrap()
    }

    fn people(count: usize) -> Vec<Person> {
        (0..count).map(|n| person(&format!("p{n:02}"))).collect()
    }

    fn amounts(of: &[(&str, i64)]) -> BTreeMap<Person, i64> {
        of.iter().map(|(name, n)| (person(name), *n)).collect()
    }

    fn equal(names: &[&str]) -> Split {
        Split::Equal(names.iter().map(|name| person(name)).collect())
    }

    fn payments(balances: &[(&str, i64)]) -> Vec<(String, String, i64)> {
        let name = |p: &Person| p.as_str()[1..].replace(":x.org", "");
        settle_up(&amounts(balances))
            .iter()
            .map(|t| (name(&t.from), name(&t.to), t.amount_minor))
            .collect()
    }

    fn pays(from: &str, to: &str, amount: i64) -> (String, String, i64) {
        (from.into(), to.into(), amount)
    }

    #[test]
    fn the_remainder_goes_to_the_first_people_by_id() {
        // Neither the order they are named in nor the alphabet's: B sorts before a.
        assert_eq!(
            shares(101, &equal(&["carol", "ann", "Bob"])),
            Some(amounts(&[("Bob", 34), ("ann", 34), ("carol", 33)]))
        );
        assert_eq!(
            shares(1, &equal(&["bob", "ann"])),
            Some(amounts(&[("ann", 1), ("bob", 0)]))
        );
        assert_eq!(
            shares(90, &equal(&["ann", "bob", "carol"])),
            Some(amounts(&[("ann", 30), ("bob", 30), ("carol", 30)]))
        );
    }

    #[test]
    fn an_equal_split_names_1_to_50_different_people() {
        assert!(shares(100, &Split::Equal(people(1))).is_some());
        assert!(shares(100, &Split::Equal(people(50))).is_some());
        assert_eq!(shares(100, &Split::Equal(people(0))), None);
        assert_eq!(shares(100, &Split::Equal(people(51))), None);
        assert_eq!(shares(100, &equal(&["ann", "bob", "ann"])), None);
    }

    #[test]
    fn exact_shares_add_up_to_the_amount() {
        let split = |of: &[(&str, i64)]| Split::Amounts(amounts(of));
        let valid = [("ann", 0), ("bob", 90)];
        assert_eq!(shares(90, &split(&valid)), Some(amounts(&valid)));
        for wrong in [
            &[("ann", 40), ("bob", 49)][..],
            &[("ann", 40), ("bob", 51)],
            // Adds up, but a share is below zero.
            &[("ann", 100), ("bob", -10)],
            &[],
        ] {
            assert_eq!(shares(90, &split(wrong)), None, "{wrong:?}");
        }
    }

    #[test]
    fn exact_shares_are_for_at_most_50_people() {
        let split = |count| Split::Amounts(people(count).into_iter().map(|p| (p, 1)).collect());
        assert!(shares(50, &split(50)).is_some());
        assert_eq!(shares(51, &split(51)), None);
    }

    #[test]
    fn enormous_shares_are_refused_without_overflow() {
        let split = Split::Amounts(amounts(&[("ann", i64::MAX), ("bob", i64::MAX)]));
        assert_eq!(shares(90, &split), None);
    }

    #[test]
    fn an_amount_is_1_to_a_trillion() {
        let split = equal(&["ann"]);
        assert!(shares(1, &split).is_some());
        assert!(shares(1_000_000_000_000, &split).is_some());
        for amount in [0, -5, 1_000_000_000_001] {
            assert_eq!(shares(amount, &split), None, "{amount}");
        }
    }

    #[test]
    fn the_largest_debt_goes_to_the_largest_credit() {
        assert_eq!(
            payments(&[("ann", 50), ("bob", 70), ("carol", -90), ("dan", -30)]),
            [
                pays("carol", "bob", 70),
                pays("dan", "ann", 30),
                pays("carol", "ann", 20),
            ]
        );
    }

    #[test]
    fn equal_debts_and_credits_go_by_id() {
        assert_eq!(
            payments(&[("ann", 30), ("bob", 30), ("carol", -30), ("Dan", -30)]),
            [pays("Dan", "ann", 30), pays("carol", "bob", 30)]
        );
    }

    #[test]
    fn what_is_left_competes_again_for_the_next_payment() {
        // After 40 from carol, ann's remaining 20 ties with bob and goes first.
        assert_eq!(
            payments(&[("ann", 60), ("bob", 20), ("carol", -40), ("dan", -40)]),
            [
                pays("carol", "ann", 40),
                pays("dan", "ann", 20),
                pays("dan", "bob", 20),
            ]
        );
    }

    #[test]
    fn a_settled_ledger_needs_no_payments() {
        assert_eq!(payments(&[]), []);
        assert_eq!(payments(&[("ann", 0)]), []);
    }
}
