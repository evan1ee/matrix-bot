//! The briefing's section about shared lists. Other people wrote its texts, so
//! it is for a private briefing only, and never for the audio or the summary.

use chrono::NaiveDate;
use tracing::warn;

use crate::application::shared_objects::{Assigned, Audience, SharedObjectService};
use crate::domain::accounts::AccountId;
use crate::utils::html_escape;

/// Most items shown; the rest are only counted.
const MAX_SHOWN: usize = 6;

/// What is assigned to `owner`, or `None` when there is nothing to show. A
/// briefing without this section is better than none, so a failure is logged.
pub(super) async fn assigned(
    shared: &SharedObjectService,
    owner: &AccountId,
    audience: &Audience,
    today: NaiveDate,
) -> Option<Assigned> {
    match shared.assigned(owner, audience, today).await {
        Ok(found) => found.filter(|found| !found.due.is_empty() || found.others > 0),
        Err(error) => {
            warn!(%owner, ?error, "briefing: shared lists failed; omitting section");
            None
        }
    }
}

pub(super) fn append(html: &mut String, plain: &mut String, assigned: &Assigned) {
    html.push_str("<br/>🤝 <b>共享清单 · Shared lists</b><br/>");
    plain.push_str("\n🤝 共享清单 · Shared lists\n");
    for item in assigned.due.iter().take(MAX_SHOWN) {
        let text = format!("{} · {}", one_line(&item.text), one_line(&item.list));
        let (when, color) = if item.overdue {
            (format!("(已逾期 {})", item.due), "#ef4444")
        } else {
            ("(今日截止)".to_owned(), "#f59e0b")
        };
        html.push_str(&format!(
            "• {} <font color=\"{color}\">{}</font><br/>",
            html_escape(&text),
            html_escape(&when)
        ));
        plain.push_str(&format!("• {text} {when}\n"));
    }
    let mut notes = Vec::new();
    if assigned.due.len() > MAX_SHOWN {
        notes.push(format!(
            "... 还有 {} 项到期",
            assigned.due.len() - MAX_SHOWN
        ));
    }
    if assigned.others > 0 {
        notes.push(format!(
            "另有 {} 项分配给你 · more assigned to you",
            assigned.others
        ));
    }
    if !assigned.complete {
        notes.push("部分清单无法读取 · some lists could not be read".to_owned());
    }
    for note in notes {
        html.push_str(&format!("<font color=\"#888888\">{note}</font><br/>"));
        plain.push_str(&format!("{note}\n"));
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
