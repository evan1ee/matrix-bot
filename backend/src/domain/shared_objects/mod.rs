//! Shared objects: the to-do lists and expense ledgers people keep in a Halo
//! chat room.
//!
//! The room's events are the only source of truth, and Halo decides what they
//! mean. These rules must reach the same state as Halo from the same events,
//! so where a rule looks odd (`2027-02-31` is a date), it is Halo's.

mod balance;
mod currency;
mod index;
mod ledger;
mod list;
mod operation;
mod text;
mod write;

pub use balance::{settle_up, shares, Split, Transfer};
pub use currency::{amount_text, decimals, parse_ledger_amount, LedgerAmountError};
pub use index::{IndexedRoot, ScanState};
pub use ledger::{
    check_ledger, reduce_ledger, EntryValue, Expense, LedgerAction, LedgerEntry, LedgerRefusal,
    LedgerRoot, LedgerState, Settlement,
};
pub use list::{
    check_list, reduce_list, ListAction, ListItem, ListMode, ListRefusal, ListRoot, ListState,
    NewItem,
};
pub use operation::{in_order, Operation};
pub use text::{is_due_date, is_entry_id, is_readable_text};
pub use write::{
    expense_to_add, item_to_add, plain, LoggedWrite, Write, WriteKind, WriteRefusal, WriteStatus,
    INTERRUPTED_AFTER, SAME_REQUEST, UNDO_WITHIN,
};

/// Longest Matrix user id the spec allows, in bytes.
const PERSON_MAX_BYTES: usize = 255;

/// Why a value cannot be part of a shared object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SharedObjectError {
    #[error("not a Matrix user id")]
    Person,
    #[error("an id must be 1 to 16 lowercase letters or digits")]
    EntryId,
    #[error("a text must have 1 to 200 characters")]
    Text,
    #[error("a due date must be written YYYY-MM-DD")]
    DueDate,
    #[error("a list holds at most 100 items")]
    TooManyItems,
    #[error("two items have the same id")]
    RepeatedItem,
    #[error("a currency must be three capital letters")]
    Currency,
    #[error("an amount must be 1 to 1,000,000,000,000 minor units")]
    Amount,
    #[error("a split needs 1 to 50 different people whose shares add up to the amount")]
    Split,
    #[error("nobody can pay themselves back")]
    SamePerson,
}

/// What Halo's rooms can share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    List,
    Ledger,
}

impl ObjectKind {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Ledger => "ledger",
        }
    }

    /// The kind stored under `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::List, Self::Ledger]
            .into_iter()
            .find(|kind| kind.as_str() == name)
    }
}

/// A shared object after everything done to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedObject {
    List(ListState),
    Ledger(LedgerState),
}

impl SharedObject {
    pub fn kind(&self) -> ObjectKind {
        match self {
            Self::List(_) => ObjectKind::List,
            Self::Ledger(_) => ObjectKind::Ledger,
        }
    }
}

/// Someone who takes part in a shared object: a Matrix user id Halo accepts.
///
/// Stricter than `PlatformUserId`, which would count people Halo ignores.
/// Ordered by bytes, because an equal split gives its remainder in that order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Person(String);

impl Person {
    pub fn parse(raw: &str) -> Result<Self, SharedObjectError> {
        let valid = raw.len() <= PERSON_MAX_BYTES
            && !raw.contains(char::is_whitespace)
            && raw
                .strip_prefix('@')
                .and_then(|body| body.split_once(':'))
                .is_some_and(|(name, server)| !name.is_empty() && !server.is_empty());
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(SharedObjectError::Person)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_a_complete_matrix_user_id() {
        for id in ["@ann:x.org", "@ann:x.org:8448", "@a:b", "@Ünal:x.org"] {
            assert_eq!(Person::parse(id).unwrap().as_str(), id);
        }
        for id in [
            "",
            "ann",
            "@ann",
            "ann:x.org",
            "@:x.org",
            "@ann:",
            "@ann :x.org",
            "@ann:x.org\n",
            "@ann\u{a0}b:x.org",
        ] {
            assert_eq!(Person::parse(id), Err(SharedObjectError::Person), "{id:?}");
        }
    }

    #[test]
    fn a_persons_id_is_limited_in_bytes() {
        let id = |bytes: usize| format!("@{}:x.org", "a".repeat(bytes - "@:x.org".len()));
        assert!(Person::parse(&id(255)).is_ok());
        assert!(Person::parse(&id(256)).is_err());
        // 134 characters, but 260 bytes.
        assert!(Person::parse(&format!("@{}a:x.org", "ü".repeat(126))).is_err());
    }

    #[test]
    fn people_are_ordered_by_bytes() {
        let mut ids: Vec<_> = ["@b:x.org", "@a:x.org", "@B:x.org", "@a:X.org", "@é:x.org"]
            .map(|id| Person::parse(id).unwrap())
            .into();
        ids.sort();
        let ids: Vec<_> = ids.iter().map(Person::as_str).collect();
        assert_eq!(
            ids,
            ["@B:x.org", "@a:X.org", "@a:x.org", "@b:x.org", "@é:x.org"]
        );
    }
}
