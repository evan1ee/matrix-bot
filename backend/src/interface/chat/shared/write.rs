//! `!shared add`, `done`, `spent` and `undo`.

use super::{which_one, Lines};
use crate::application::shared_objects::{
    Audience, Change, NewExpense, People, Receipt, Requester, SharedObjectService, SplitWith,
    Written,
};
use crate::application::AppError;
use crate::domain::finance::money::looks_like_currency;
use crate::domain::shared_objects::{amount_text, Expense, ObjectKind, Person};
use crate::interface::chat::CommandContext;
use crate::utils::html::html_escape;

const UNDO: &str = "<code>!shared undo</code> takes it back.";

/// The answer to `verb`, or `None` when it is no such command or incomplete.
/// Only an answer about a change that was made starts with ✅.
pub(super) async fn respond(
    ctx: &CommandContext,
    shared: &SharedObjectService,
    audience: Audience,
    verb: &str,
    rest: &str,
) -> Result<Option<String>, AppError> {
    let by = Requester {
        account: ctx.owner_id,
        audience,
        sender: ctx.sender_mxid().and_then(|id| Person::parse(id).ok()),
    };
    if verb == "undo" && rest.is_empty() {
        return Ok(Some(receipt(&shared.undo(&by).await?)));
    }
    let Some((name, what)) = name_and_rest(rest) else {
        return Ok(None);
    };
    let (kind, written) = match verb {
        "add" => (
            ObjectKind::List,
            shared.add_item(&by, name, what, None).await?,
        ),
        "done" => (
            ObjectKind::List,
            shared.check_item(&by, name, what, true).await?,
        ),
        "spent" => {
            let Some((amount, description)) = amount_and_rest(what) else {
                return Ok(None);
            };
            let expense = NewExpense {
                amount,
                description,
                payer: None,
                split: SplitWith::Everyone,
                allow_duplicate: false,
            };
            (
                ObjectKind::Ledger,
                shared.add_expense(&by, name, &expense).await?,
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(answer(name, kind, &written)))
}

/// Parts `Groceries: Milk` at the first colon, or after the quotes around a
/// name that has one itself: `"Trip: Rome": Milk`. Neither part is empty.
fn name_and_rest(text: &str) -> Option<(&str, &str)> {
    const COLONS: [char; 2] = [':', '：'];
    let quoted = || {
        let mut chars = text.chars();
        let ends: &[char] = match chars.next()? {
            '"' => &['"'],
            '“' | '„' => &['”', '“'],
            _ => return None,
        };
        let (name, rest) = chars.as_str().split_once(ends)?;
        Some((name, rest.trim_start().strip_prefix(COLONS)?))
    };
    let (name, rest) = quoted().or_else(|| text.split_once(COLONS))?;
    let (name, rest) = (name.trim(), rest.trim());
    (!name.is_empty() && !rest.is_empty()).then_some((name, rest))
}

/// Parts `20.50 Dinner`, `€20 Dinner`, `20 EUR Dinner` or `EUR 20 Dinner` into
/// the amount as typed and what it was for. The ledger decides whether the
/// currency is right.
fn amount_and_rest(text: &str) -> Option<(String, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let has_digit = |word: &str| word.contains(|c: char| c.is_ascii_digit());
    let is_currency = |word: &str| {
        looks_like_currency(word) || (word.chars().count() == 1 && "€£¥₹₩$".contains(word))
    };
    let length = match words.as_slice() {
        [amount, unit, _, ..] if has_digit(amount) && is_currency(unit) => 2,
        [amount, _, ..] if has_digit(amount) => 1,
        [unit, amount, _, ..] if is_currency(unit) && has_digit(amount) => 2,
        _ => return None,
    };
    Some((words[..length].join(" "), words[length..].join(" ")))
}

fn answer(name: &str, kind: ObjectKind, written: &Written) -> String {
    let mut lines = Lines::default();
    match written {
        Written::Done(done) => return receipt(done),
        Written::WhichObject(objects) => {
            which_one(objects, &mut lines);
        }
        Written::WhichItem(texts) => {
            lines.push("Several items fit that. Which one do you mean?");
            lines.push_all(texts, |text| format!("• {}", html_escape(text)));
        }
        Written::NoSuchObject(omissions) => {
            let kind = match kind {
                ObjectKind::List => "list",
                ObjectKind::Ledger => "ledger",
            };
            lines.push(&format!(
                "I found no shared {kind} called “{}”, so nothing was changed.",
                html_escape(name)
            ));
            return lines.finish(omissions);
        }
    }
    lines.push("Nothing was changed yet.");
    lines.0
}

fn receipt(receipt: &Receipt) -> String {
    let mut lines = Lines::default();
    let room = receipt.room_name.as_deref();
    let place = format!(
        "<b>{}</b>{}",
        html_escape(&receipt.title),
        room.map(|room| format!(" · {}", html_escape(room)))
            .unwrap_or_default()
    );
    if receipt.repeated {
        lines.push("ℹ️ I did this a moment ago, so I did not do it twice:");
    }
    // What was done before is no new success.
    let mark = if receipt.repeated { "•" } else { "✅" };
    let people = &receipt.people;
    match &receipt.change {
        Change::ItemAdded { text, due } => {
            let due = due.as_ref().map(|due| format!(" · due {due}"));
            lines.push(&format!(
                "{mark} Added “{}”{} to {place}",
                html_escape(text),
                due.unwrap_or_default()
            ));
            lines.push(UNDO);
        }
        Change::ItemChecked { text, checked } => {
            let done = if *checked { "Ticked" } else { "Unticked" };
            lines.push(&format!("{mark} {done} “{}” on {place}", html_escape(text)));
        }
        Change::ItemRemoved { text } => {
            lines.push(&format!(
                "{mark} Removed “{}” from {place}",
                html_escape(text)
            ));
        }
        Change::ExpenseAdded { expense, currency } => {
            let what = expense_line(expense, currency, people);
            lines.push(&format!("{mark} Added {what} to {place}"));
            lines.push("Split between:");
            let shares: Vec<(&Person, &i64)> = expense.shares().iter().collect();
            lines.push_all(&shares, |(person, share)| {
                let name = html_escape(people.name(person));
                match amount_text(**share, currency) {
                    Some(share) => format!("• {name}: {share}"),
                    None => format!("• {name}"),
                }
            });
            lines.push(UNDO);
        }
        Change::ExpenseVoided { expense, currency } => {
            let what = expense_line(expense, currency, people);
            lines.push(&format!("{mark} Took back {what} in {place}"));
        }
    }
    if !receipt.certain {
        lines.push(
            "⚠️ I couldn't read every change to this list. If it was closed, Halo ignores mine, so \
             please look there.",
        );
    }
    lines.0
}

fn expense_line(expense: &Expense, currency: &str, people: &People) -> String {
    let amount = amount_text(expense.amount_minor(), currency)
        .map(|amount| format!(" · {amount}"))
        .unwrap_or_default();
    format!(
        "“{}”{amount} · paid by {}",
        html_escape(expense.description()),
        html_escape(people.name(expense.payer()))
    )
}

#[cfg(test)]
mod tests;
