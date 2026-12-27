//! Adding to shared lists and ledgers, and ticking items, for an account.

use std::sync::Arc;

use chrono::NaiveDate;
use uuid::Uuid;

use super::delivery::{Delivery, Target};
use super::people::People;
use super::SharedObjectService;
use super::{matching, Audience, Content, Found, LedgerReading, ListedObject, Omissions};
use crate::application::AppError;
use crate::domain::accounts::AccountId;
use crate::domain::shared_objects::{
    expense_to_add, item_to_add, parse_ledger_amount, plain, Expense, LedgerAmountError,
    ObjectKind, Person, SharedObject, SharedObjectError, Split, Write, WriteRefusal,
};

/// Who asks for a change, and who will read the answer.
#[derive(Debug, Clone)]
pub struct Requester {
    pub account: AccountId,
    pub audience: Audience,
    /// The Matrix id they wrote with; `None` when they wrote from elsewhere.
    /// It must come from the authenticated context, never from a model.
    pub sender: Option<Person>,
}

/// An expense in the words of the person asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewExpense {
    /// As typed, such as `20.50` or `€20`.
    pub amount: String,
    pub description: String,
    /// `None` is the person asking.
    pub payer: Option<String>,
    pub split: SplitWith,
    /// Records it although the same one was recorded a moment ago.
    pub allow_duplicate: bool,
}

/// Whom an expense is split with, by the names people use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitWith {
    /// Evenly between everybody in the room but the bot.
    Everyone,
    Evenly(Vec<String>),
    /// Each person's own amount, as typed. Together they are the whole.
    Amounts(Vec<(String, String)>),
}

/// What came of a request. A question means that nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    Done(Box<Receipt>),
    /// The name fits several lists or ledgers.
    WhichObject(Vec<ListedObject>),
    /// The name fits several items; these are their texts.
    WhichItem(Vec<String>),
    /// No list or ledger of the right kind is called that.
    NoSuchObject(Omissions),
}

/// What was recorded, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    /// `None` for a room without a name.
    pub room_name: Option<String>,
    pub title: String,
    pub people: Arc<People>,
    pub change: Change,
    /// The same request came a moment ago, and this is what it did.
    pub repeated: bool,
    /// False when changes to the list could not be read: if it was closed in
    /// one of them, Halo ignores this.
    pub certain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    ItemAdded { text: String, due: Option<String> },
    ItemChecked { text: String, checked: bool },
    ItemRemoved { text: String },
    ExpenseAdded { expense: Expense, currency: String },
    ExpenseVoided { expense: Expense, currency: String },
}

impl SharedObjectService {
    /// Adds `text` to the list called `list`.
    pub async fn add_item(
        &self,
        by: &Requester,
        list: &str,
        text: &str,
        due: Option<NaiveDate>,
    ) -> Result<Written, AppError> {
        let item = item_to_add(entry_id(), text, due)?;
        let listed = match self.named(by, list, ObjectKind::List).await? {
            Ok(listed) => listed,
            Err(question) => return Ok(question),
        };
        let change = Change::ItemAdded {
            text: item.text().to_owned(),
            due: item.due().map(str::to_owned),
        };
        self.carry_out(by, listed, Write::AddItem(item), change, false)
            .await
    }

    /// Ticks the open item called `item`, or unticks a ticked one.
    pub async fn check_item(
        &self,
        by: &Requester,
        list: &str,
        item: &str,
        checked: bool,
    ) -> Result<Written, AppError> {
        if item.trim().is_empty() {
            return Err("Say which item you mean.".into());
        }
        let listed = match self.named(by, list, ObjectKind::List).await? {
            Ok(listed) => listed,
            Err(question) => return Ok(question),
        };
        let Content::List { state, .. } = &listed.content else {
            return Err(unreadable());
        };
        // By name first: "milk" that is already done must not become "oat milk".
        let texts: Vec<Option<&str>> = state.items().iter().map(|i| Some(&*i.text)).collect();
        let mut found = matching::matches(item, &texts);
        let would_change = |at: &usize| state.items()[*at].is_checked() != checked;
        if found.iter().any(would_change) {
            found.retain(would_change);
        }
        // Nobody could say which of two equal ones they mean.
        let first = found.first().map(|at| plain(&state.items()[*at].text));
        if found
            .iter()
            .all(|at| Some(plain(&state.items()[*at].text)) == first)
        {
            found.truncate(1);
        }
        let item = match found.as_slice() {
            [] => {
                return Err(AppError::NotFound(
                    "There is no such item on that list.".into(),
                ))
            }
            [one] => &state.items()[*one],
            several => {
                let texts = several.iter().map(|at| state.items()[*at].text.clone());
                return Ok(Written::WhichItem(texts.collect()));
            }
        };
        let write = Write::CheckItem {
            item: item.id.clone(),
            checked,
        };
        let text = item.text.clone();
        let change = Change::ItemChecked { text, checked };
        self.carry_out(by, listed, write, change, false).await
    }

    /// Adds an expense to the ledger called `ledger`.
    pub async fn add_expense(
        &self,
        by: &Requester,
        ledger: &str,
        new: &NewExpense,
    ) -> Result<Written, AppError> {
        let listed = match self.named(by, ledger, ObjectKind::Ledger).await? {
            Ok(listed) => listed,
            Err(question) => return Ok(question),
        };
        let Content::Ledger(LedgerReading::Complete(state)) = &listed.content else {
            return Err(unreadable());
        };
        let currency = state.currency().to_owned();
        let (people, sender) = (&listed.people, by.sender.as_ref());
        let amount = parse_ledger_amount(&new.amount, &currency)?;
        let payer = match &new.payer {
            Some(name) => people.find(name, sender)?,
            None => people.me(sender)?,
        };
        let split = split(&new.split, people, sender, &currency)?;
        let expense = expense_to_add(entry_id(), payer, amount, &new.description, split)?;
        let change = Change::ExpenseAdded {
            expense: expense.clone(),
            currency,
        };
        let write = Write::AddExpense(expense);
        self.carry_out(by, listed, write, change, new.allow_duplicate)
            .await
    }

    /// The one object of this kind that `name` means, or what to ask instead.
    async fn named(
        &self,
        by: &Requester,
        name: &str,
        kind: ObjectKind,
    ) -> Result<Result<ListedObject, Written>, AppError> {
        let search = self
            .search(&by.account, &by.audience, name, Some(kind))
            .await?;
        Ok(match search.found {
            Found::One(listed) => Ok(*listed),
            Found::Several(several) => Err(Written::WhichObject(several)),
            Found::Nothing => Err(Written::NoSuchObject(search.omissions)),
        })
    }

    async fn carry_out(
        &self,
        by: &Requester,
        listed: ListedObject,
        write: Write,
        change: Change,
        allow_duplicate: bool,
    ) -> Result<Written, AppError> {
        let title = listed.title().unwrap_or_default().to_owned();
        let (object, certain) = match listed.content {
            Content::List { state, complete } => (SharedObject::List(state), complete),
            Content::Ledger(LedgerReading::Complete(state)) => (SharedObject::Ledger(state), true),
            Content::Ledger(LedgerReading::Partial { .. }) | Content::Unproven => {
                return Err(unreadable())
            }
        };
        let target = Target {
            room_id: &listed.room_id,
            root_event_id: &listed.root_event_id,
            object: &object,
        };
        // Whom it is for, as far as that is one person.
        let requested_by = listed.people.me(by.sender.as_ref()).ok();
        let delivery = self
            .write(&by.account, target, write, requested_by, allow_duplicate)
            .await?;
        Ok(Written::Done(Box::new(Receipt {
            room_name: listed.room_name,
            title,
            people: listed.people,
            change,
            repeated: delivery == Delivery::Repeated,
            certain,
        })))
    }
}

fn split(
    with: &SplitWith,
    people: &People,
    sender: Option<&Person>,
    currency: &str,
) -> Result<Split, AppError> {
    Ok(match with {
        SplitWith::Everyone => Split::Equal(people.everyone()),
        SplitWith::Evenly(names) => {
            let found = names.iter().map(|name| people.find(name, sender));
            Split::Equal(found.collect::<Result<_, _>>()?)
        }
        SplitWith::Amounts(amounts) => {
            let shares = amounts
                .iter()
                .map(|(name, amount)| {
                    let person = people.find(name, sender)?;
                    Ok((person, parse_ledger_amount(amount, currency)?))
                })
                .collect::<Result<std::collections::BTreeMap<_, _>, AppError>>()?;
            if shares.len() < amounts.len() {
                return Err("Somebody is named twice in the split.".into());
            }
            Split::Amounts(shares)
        }
    })
}

/// 16 of `[a-z0-9]`, as Halo wants it, with 60 random bits.
fn entry_id() -> String {
    let mut id = Uuid::new_v4().simple().to_string();
    id.truncate(16);
    id
}

pub(super) fn unreadable() -> AppError {
    AppError::Conflict("I can't read all of it, so I don't change it. Please do it in Halo.".into())
}

impl From<LedgerAmountError> for AppError {
    fn from(err: LedgerAmountError) -> Self {
        Self::Validation(format!("{err}."))
    }
}

impl From<SharedObjectError> for AppError {
    fn from(err: SharedObjectError) -> Self {
        Self::Validation(format!("I can't add that: {err}."))
    }
}

impl From<WriteRefusal> for AppError {
    fn from(err: WriteRefusal) -> Self {
        Self::Conflict(format!("Nothing was changed: {err}."))
    }
}
