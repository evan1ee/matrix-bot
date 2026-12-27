//! `!shared`: the lists and expense ledgers people keep in their Halo rooms.
//! It never uses the AI.

mod write;

use async_trait::async_trait;

use crate::application::shared_objects::{
    Audience, Content, Found, LedgerReading, ListedObject, Omissions, Overview, People, Search,
};
use crate::application::{AppError, AppServices};
use crate::db::Database;
use crate::domain::shared_objects::{
    amount_text, EntryValue, LedgerEntry, LedgerState, ListItem, ListState, ObjectKind,
};
use crate::interface::channels::message::Reply;
use crate::interface::chat::{error_reply, BotModule, CommandContext, CommandHelp};
use crate::utils::html::html_escape;

/// Longest text after `!shared`, in characters.
const MAX_ARGS: usize = 500;
/// Open items, or balances, shown per object in the overview.
const OVERVIEW_LINES: usize = 5;
/// Most bytes of HTML in one answer. A Matrix event holds 64 KiB, which has to
/// fit the text twice, encrypted.
const MAX_HTML_BYTES: usize = 12_000;

const USAGE: &str = "Use <code>!shared</code> for the lists and ledgers you share, or \
                     <code>!shared show &lt;name&gt;</code> for one of them. To change one:\
                     <br/>• <code>!shared add &lt;list&gt;: &lt;item&gt;</code>\
                     <br/>• <code>!shared done &lt;list&gt;: &lt;item&gt;</code>\
                     <br/>• <code>!shared spent &lt;ledger&gt;: &lt;amount&gt; &lt;what&gt;</code>\
                     <br/>• <code>!shared undo</code>\
                     <br/>Put a name in quotes if it has a colon in it.";

#[derive(Default)]
pub struct SharedModule;

impl SharedModule {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl BotModule for SharedModule {
    fn name(&self) -> &str {
        "Shared Lists"
    }

    fn commands(&self) -> Vec<CommandHelp> {
        let help = |name: &str, usage: &str, description: &str| CommandHelp {
            name: name.to_owned(),
            usage: usage.to_owned(),
            description: description.to_owned(),
        };
        vec![
            help(
                "shared",
                "!shared",
                "Show the Halo lists and expenses you share with others",
            ),
            help(
                "shared show",
                "!shared show <name>",
                "Show one shared list or ledger in full",
            ),
            help(
                "shared add",
                "!shared add <list>: <item>",
                "Add an item to a shared list",
            ),
            help(
                "shared done",
                "!shared done <list>: <item>",
                "Tick an item on a shared list",
            ),
            help(
                "shared spent",
                "!shared spent <ledger>: <amount> <what>",
                "Record an expense you paid, split evenly with everybody in the room",
            ),
            help(
                "shared undo",
                "!shared undo",
                "Take back the last item or expense I added for you",
            ),
        ]
    }

    async fn handle_command(
        &self,
        ctx: &CommandContext,
        services: &AppServices,
        _db: &Database,
    ) -> Option<Reply> {
        if ctx.command != "shared" {
            return None;
        }
        Some(match respond(ctx, services).await {
            Ok(html) => Reply::html(html),
            Err(err) => error_reply(err),
        })
    }
}

async fn respond(ctx: &CommandContext, services: &AppServices) -> Result<String, AppError> {
    let args = ctx.raw_args.trim();
    if args.chars().count() > MAX_ARGS {
        return Err(AppError::Validation(format!(
            "Please keep it under {MAX_ARGS} characters."
        )));
    }
    let shared = &services.shared_objects;
    let audience = Audience::of(&ctx.room_key(), ctx.is_direct);
    let (verb, name) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    match verb.to_lowercase().as_str() {
        "" => Ok(overview(&shared.overview(&ctx.owner_id, &audience).await?)),
        "show" if !name.trim().is_empty() => {
            let name = name.trim();
            let search = shared.find(&ctx.owner_id, &audience, name).await?;
            Ok(search_result(name, &search))
        }
        verb => {
            let answer = write::respond(ctx, shared, audience, verb, name.trim()).await?;
            Ok(answer.unwrap_or_else(|| USAGE.to_owned()))
        }
    }
}

fn overview(overview: &Overview) -> String {
    let mut lines = Lines::default();
    lines.push("<b>🤝 Shared lists and ledgers</b>");
    if overview.objects.is_empty() && overview.omissions.unread == 0 {
        lines.push("Nothing is shared here yet. Lists and expenses you start in Halo appear here.");
    }
    lines.push_all(&overview.objects, |object| summary(object).join("<br/>"));
    lines.finish(&overview.omissions)
}

fn search_result(name: &str, search: &Search) -> String {
    let mut lines = Lines::default();
    match &search.found {
        Found::One(object) => {
            lines.push(&heading(object));
            details(object, &mut lines);
        }
        Found::Several(objects) => which_one(objects, &mut lines),
        Found::Nothing => lines.push(&format!(
            "I found no shared list or ledger called “{}”.",
            html_escape(name)
        )),
    }
    lines.finish(&search.omissions)
}

fn which_one(objects: &[ListedObject], lines: &mut Lines) {
    lines.push("Several fit that name. Which one do you mean?");
    lines.push_all(objects, |object| format!("• {}", heading(object)));
}

/// An answer that stays short enough to send.
#[derive(Default)]
struct Lines(String);

impl Lines {
    fn push(&mut self, html: &str) {
        if !self.0.is_empty() {
            self.0.push_str("<br/>");
        }
        self.0.push_str(html);
    }

    /// Adds a line per item, and says how many did not fit.
    fn push_all<T>(&mut self, items: &[T], html: impl Fn(&T) -> String) {
        for (at, item) in items.iter().enumerate() {
            let html = html(item);
            if self.0.len() + html.len() > MAX_HTML_BYTES {
                self.push(&format!("… and {} more", items.len() - at));
                return;
            }
            self.push(&html);
        }
    }

    fn finish(mut self, omissions: &Omissions) -> String {
        for note in omissions.notes() {
            self.push(&format!("ℹ️ {note}"));
        }
        self.0
    }
}

/// The title and the room, safe to show.
fn heading(object: &ListedObject) -> String {
    let icon = match object.kind {
        ObjectKind::List => "📋",
        ObjectKind::Ledger => "💶",
    };
    let title = object.title().map_or_else(
        || match object.kind {
            ObjectKind::List => "A list".to_owned(),
            ObjectKind::Ledger => "A ledger".to_owned(),
        },
        |title| format!("<b>{}</b>", html_escape(title)),
    );
    match &object.room_name {
        Some(room) => format!("{icon} {title} · {}", html_escape(room)),
        None => format!("{icon} {title}"),
    }
}

const UNPROVEN: &str = "🔒 I can't verify who shared this, so I don't show it.";
const LIST_INCOMPLETE: &str = "⚠️ I couldn't read some changes, so this may be out of date.";
const LEDGER_PARTIAL: &str = "⚠️ I couldn't read some entries, so I can't work out who owes what.";

fn unknown_decimals(currency: &str) -> String {
    format!(
        "ℹ️ I leave out amounts in {}, because apps disagree about its decimals.",
        html_escape(currency)
    )
}

/// A few lines about an object: what is open, or who owes what.
fn summary(object: &ListedObject) -> Vec<String> {
    let mut lines = vec![heading(object)];
    match &object.content {
        Content::Unproven => lines.push(UNPROVEN.to_owned()),
        Content::List { state, complete } => {
            let open: Vec<&ListItem> = state.items().iter().filter(|i| !i.is_checked()).collect();
            lines.push(progress(state, open.len()));
            let shown = open.iter().take(OVERVIEW_LINES);
            lines.extend(shown.map(|item| item_line(item, &object.people)));
            if open.len() > OVERVIEW_LINES {
                lines.push(format!("… and {} more", open.len() - OVERVIEW_LINES));
            }
            if !complete {
                lines.push(LIST_INCOMPLETE.to_owned());
            }
        }
        Content::Ledger(LedgerReading::Complete(state)) => {
            let balances = balance_lines(state, &object.people);
            lines.extend(balances.iter().take(OVERVIEW_LINES).cloned());
            if balances.len() > OVERVIEW_LINES {
                lines.push(format!("… and {} more", balances.len() - OVERVIEW_LINES));
            }
        }
        Content::Ledger(LedgerReading::Partial { .. }) => lines.push(LEDGER_PARTIAL.to_owned()),
    }
    lines
}

/// Everything in an object, below its heading.
fn details(object: &ListedObject, lines: &mut Lines) {
    let people = &object.people;
    match &object.content {
        Content::Unproven => lines.push(UNPROVEN),
        Content::List { state, complete } => {
            if !complete {
                lines.push(LIST_INCOMPLETE);
            }
            let open = state.items().iter().filter(|i| !i.is_checked()).count();
            lines.push(&progress(state, open));
            lines.push_all(state.items(), |item| item_line(item, people));
        }
        Content::Ledger(LedgerReading::Complete(state)) => {
            lines.push_all(&balance_lines(state, people), String::clone);
            let transfers = state.settle_up();
            let amounts: Vec<_> = transfers
                .iter()
                .filter_map(|t| Some((t, amount_text(t.amount_minor, state.currency())?)))
                .collect();
            if !amounts.is_empty() {
                lines.push("<b>To settle up</b>");
                lines.push_all(&amounts, |(transfer, amount)| {
                    format!(
                        "• {} pays {} {amount}",
                        html_escape(people.name(&transfer.from)),
                        html_escape(people.name(&transfer.to))
                    )
                });
            }
            entries(state.entries(), state.currency(), people, lines);
        }
        Content::Ledger(LedgerReading::Partial {
            currency,
            entries: known,
            ..
        }) => {
            lines.push(LEDGER_PARTIAL);
            if amount_text(0, currency).is_none() {
                lines.push(&unknown_decimals(currency));
            }
            entries(known, currency, people, lines);
        }
    }
}

fn progress(state: &ListState, open: usize) -> String {
    let closed = if state.is_closed() { " · closed" } else { "" };
    match state.items().len() {
        0 => format!("Empty{closed}"),
        all => format!("{open} of {all} open{closed}"),
    }
}

fn item_line(item: &ListItem, people: &People) -> String {
    let tick = if item.is_checked() { "☑" } else { "☐" };
    let mut line = format!("{tick} {}", html_escape(&item.text));
    if let Some(person) = &item.assignee {
        line.push_str(&format!(" · {}", html_escape(people.name(person))));
    }
    if let Some(due) = &item.due {
        line.push_str(&format!(" · due {}", html_escape(due)));
    }
    line
}

fn balance_lines(state: &LedgerState, people: &People) -> Vec<String> {
    let currency = state.currency();
    if amount_text(0, currency).is_none() {
        return vec![unknown_decimals(currency)];
    }
    let lines: Vec<String> = state
        .balances()
        .iter()
        .filter(|(_, balance)| **balance != 0)
        .filter_map(|(person, balance)| {
            let amount = amount_text(balance.checked_abs()?, currency)?;
            let does = if *balance > 0 { "gets back" } else { "owes" };
            Some(format!(
                "• {} {does} {amount}",
                html_escape(people.name(person))
            ))
        })
        .collect();
    if lines.is_empty() {
        return vec!["All settled up.".to_owned()];
    }
    lines
}

/// The entries that count, newest first.
fn entries(entries: &[LedgerEntry], currency: &str, people: &People, lines: &mut Lines) {
    let valid: Vec<&LedgerEntry> = entries.iter().rev().filter(|e| !e.voided).collect();
    if valid.is_empty() {
        lines.push("No entries yet.");
        return;
    }
    lines.push("<b>Entries</b>");
    lines.push_all(&valid, |entry| {
        let amount = amount_text(entry.value.amount_minor(), currency)
            .map(|amount| format!(" · {amount}"))
            .unwrap_or_default();
        match &entry.value {
            EntryValue::Expense(expense) => format!(
                "• {}{amount} · paid by {}",
                html_escape(expense.description()),
                html_escape(people.name(expense.payer()))
            ),
            EntryValue::Settlement(settlement) => format!(
                "• {} paid {} back{amount}",
                html_escape(people.name(settlement.from())),
                html_escape(people.name(settlement.to()))
            ),
        }
    });
}

#[cfg(test)]
mod tests;
