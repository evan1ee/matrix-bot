//! The items on shared lists that are somebody's to do.

use std::time::Duration;

use chrono::NaiveDate;
use tokio::time::timeout;

use super::delivery::too_slow;
use super::read::TimeLimits;
use super::{Audience, Content, SharedObjectService};
use crate::application::AppError;
use crate::domain::accounts::AccountId;

/// Longest that asking for them may take, and how much of it goes into reading
/// the lists and into searching rooms. What was read by then counts.
const WITHIN: Duration = Duration::from_secs(10);
const READING: Duration = Duration::from_secs(8);
const SCANNING: Duration = Duration::from_secs(5);

/// The open items assigned to one account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assigned {
    /// Due today or before, the oldest first.
    pub due: Vec<DueItem>,
    /// How many have a later date or none.
    pub others: usize,
    /// Whether every list could be read in full.
    pub complete: bool,
}

/// Its texts were written by the people in the room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueItem {
    pub text: String,
    pub list: String,
    /// `YYYY-MM-DD`.
    pub due: String,
    pub overdue: bool,
}

impl SharedObjectService {
    /// What is assigned to the account on lists that are not closed, or `None`
    /// when others would read the answer or the account has no Matrix id.
    pub async fn assigned(
        &self,
        account: &AccountId,
        audience: &Audience,
        today: NaiveDate,
    ) -> Result<Option<Assigned>, AppError> {
        let quick = Self {
            limits: TimeLimits {
                total: READING,
                scanning: SCANNING,
                ..self.limits
            },
            ..self.clone()
        };
        timeout(WITHIN, quick.collect_assigned(account, audience, today))
            .await
            .map_err(|_| too_slow())?
    }

    async fn collect_assigned(
        &self,
        account: &AccountId,
        audience: &Audience,
        today: NaiveDate,
    ) -> Result<Option<Assigned>, AppError> {
        let people = self.linked_people(account).await?;
        if people.is_empty() {
            return Ok(None);
        }
        let private = match audience {
            Audience::Nobody => false,
            Audience::Private => true,
            Audience::MatrixRoom(id) => {
                let room = self.port.shared_room(id, &people).await?;
                room.is_some_and(|room| room.only_us)
            }
        };
        if !private {
            return Ok(None);
        }

        let overview = self.overview(account, audience).await?;
        let mut assigned = Assigned {
            complete: overview.omissions.unread == 0 && !overview.omissions.more_not_shown,
            ..Assigned::default()
        };
        for object in &overview.objects {
            let Content::List { state, complete } = &object.content else {
                continue;
            };
            assigned.complete &= complete;
            if state.is_closed() {
                continue;
            }
            for item in state.items().iter().filter(|item| !item.is_checked()) {
                if !item
                    .assignee
                    .as_ref()
                    .is_some_and(|who| people.contains(who))
                {
                    continue;
                }
                match &item.due {
                    Some(due) if item.is_due_by(today) => assigned.due.push(DueItem {
                        text: item.text.clone(),
                        list: state.title().to_owned(),
                        due: due.clone(),
                        overdue: !item.is_due_on(today),
                    }),
                    _ => assigned.others += 1,
                }
            }
        }
        assigned.due.sort_by(|a, b| a.due.cmp(&b.due));
        Ok(Some(assigned))
    }
}
