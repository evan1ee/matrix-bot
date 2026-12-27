//! Taking back what the bot added for an account.

use std::sync::Arc;

use chrono::Utc;
use tokio::time::timeout;

use super::delivery::{too_slow, Target};
use super::people::People;
use super::port::ObjectReading;
use super::write::unreadable;
use super::{Change, Receipt, Requester, SharedObjectService};
use crate::application::AppError;
use crate::domain::shared_objects::{
    EntryValue, LoggedWrite, SharedObject, Write, WriteKind, WriteStatus, UNDO_WITHIN,
};
use crate::infrastructure::postgres::repositories::shared_object_writes as log;

impl SharedObjectService {
    /// Takes back the account's last item or expense, if it was added in the
    /// last 24 hours to a list or ledger this audience may see.
    pub async fn undo(&self, by: &Requester) -> Result<Receipt, AppError> {
        let scope = self.rooms_in_scope(&by.account, &by.audience);
        let (rooms, people) = timeout(self.limits.checking, scope)
            .await
            .map_err(|_| too_slow())??;
        let room_ids: Vec<String> = rooms.iter().map(|room| room.id.clone()).collect();
        self.settle_interrupted(&by.account, &room_ids).await?;

        let since = Utc::now() - UNDO_WITHIN;
        let last = log::last_addition(&self.pool, &by.account, &room_ids, since).await?;
        let nothing = || {
            AppError::NotFound(
                "There is nothing to undo here: I added nothing for you in the last 24 hours."
                    .into(),
            )
        };
        let last = last.ok_or_else(nothing)?;
        if last.status == WriteStatus::Pending {
            return Err(AppError::Conflict(
                "Your last addition is still being recorded. Try again in a minute.".into(),
            ));
        }
        // The rows came from exactly these rooms.
        let room = rooms.into_iter().find(|room| room.id == last.room_id);
        let room = room.ok_or_else(nothing)?;

        let reading = self.port.read(&last.room_id, &last.root_event_id);
        let reading = timeout(self.limits.checking, reading)
            .await
            .map_err(|_| too_slow())??;
        let (object, certain) = match reading {
            ObjectReading::Readable { object, complete } => (object, complete),
            ObjectReading::Unproven => return Err(unreadable()),
            ObjectReading::Gone => return self.already_gone(by, &last).await,
        };
        if matches!(object, SharedObject::Ledger(_)) && !certain {
            return Err(unreadable());
        }
        let Some((write, change)) = taking_back(&last, &object) else {
            let removed = matches!(&object,
                SharedObject::List(list) if list.was_removed(&last.entry_id));
            // Else its own addition may be among the changes it cannot read.
            if !certain && !removed {
                return Err(unreadable());
            }
            return self.already_gone(by, &last).await;
        };

        let people = People::new(&room.members, &people);
        let requested_by = people.me(by.sender.as_ref()).ok();
        let target = Target {
            room_id: &last.room_id,
            root_event_id: &last.root_event_id,
            object: &object,
        };
        self.write(&by.account, target, write, requested_by, false)
            .await?;
        Ok(Receipt {
            room_name: room.name,
            title: match &object {
                SharedObject::List(list) => list.title().to_owned(),
                SharedObject::Ledger(ledger) => ledger.title().to_owned(),
            },
            people: Arc::new(people),
            change,
            repeated: false,
            certain,
        })
    }

    /// Remembers it, so that the next undo is about the addition before it.
    async fn already_gone(&self, by: &Requester, last: &LoggedWrite) -> Result<Receipt, AppError> {
        let (root, entry) = (&last.root_event_id, &last.entry_id);
        log::mark_undone(&self.pool, &by.account, root, last.kind, entry, Utc::now()).await?;
        Err(AppError::NotFound(
            "Your last addition is already gone: somebody removed it.".into(),
        ))
    }
}

/// What takes `last` back, or `None` when it is no longer there.
fn taking_back(last: &LoggedWrite, object: &SharedObject) -> Option<(Write, Change)> {
    let id = &last.entry_id;
    match (last.kind, object) {
        (WriteKind::AddItem, SharedObject::List(list)) => {
            let item = list.items().iter().find(|item| item.id == *id)?;
            let text = item.text.clone();
            Some((
                Write::RemoveItem { item: id.clone() },
                Change::ItemRemoved { text },
            ))
        }
        (WriteKind::AddExpense, SharedObject::Ledger(ledger)) => {
            let mut entries = ledger.entries().iter().filter(|entry| !entry.voided);
            let expense = entries.find_map(|entry| match &entry.value {
                EntryValue::Expense(expense) if expense.id() == id => Some(expense.clone()),
                _ => None,
            })?;
            let currency = ledger.currency().to_owned();
            Some((
                Write::VoidExpense {
                    expense: id.clone(),
                },
                Change::ExpenseVoided { expense, currency },
            ))
        }
        _ => None,
    }
}
