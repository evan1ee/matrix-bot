//! Repository for tracking Matrix message targets (todos, reminders)
//! that can be interacted with via reactions.

use crate::db::DbPool;
use crate::domain::accounts::AccountId;
pub use crate::domain::chat::BotMessageTarget;
pub use crate::infrastructure::postgres::repositories::reaction_targets::{
    copy_targets, delete_target_by_entity, get_target, record_target,
};

/// Parses entity type, ID, and title from a bot confirmation HTML reply.
pub fn parse_entity_from_reply(reply_html: &str) -> Option<(&'static str, i64, String)> {
    // 1. Todo: "Added Task <b>#(\d+)</b> for .*: <i>\"(.*?)\"</i>"
    if let Some(pos) = reply_html.find("Added Task <b>#") {
        let after_hash = &reply_html[pos + "Added Task <b>#".len()..];
        if let Some(end_b) = after_hash.find("</b>") {
            if let Ok(id) = after_hash[..end_b].trim().parse::<i64>() {
                let title = extract_title_between_quotes(after_hash);
                return Some(("todo", id, title));
            }
        }
    }

    // 2. Reminder: "Reminder #(\d+) set!.*for: <i>\"(.*?)\"</i>"
    if let Some(pos) = reply_html.find("Reminder #") {
        let after_hash = &reply_html[pos + "Reminder #".len()..];
        if let Some(end_b) = after_hash.find(" set!</b>") {
            if let Ok(id) = after_hash[..end_b].trim().parse::<i64>() {
                let title = extract_title_between_quotes(after_hash);
                return Some(("reminder", id, title));
            }
        }
    }

    None
}

fn extract_title_between_quotes(s: &str) -> String {
    if let Some(start) = s.find("<i>\"") {
        let after_start = &s[start + 4..];
        if let Some(end) = after_start.find("\"</i>") {
            return after_start[..end].to_string();
        }
    }
    String::new()
}

/// Records a message target created during an AI tool execution (such as `set_reminder` or `add_todo`).
pub async fn record_ai_tool_target(
    pool: &DbPool,
    event_id: Option<&str>,
    room_id: &str,
    owner_id: &AccountId,
    func_name: &str,
    result_str: &str,
) {
    let eid = match event_id {
        Some(id) if !id.is_empty() => id,
        _ => return,
    };
    if func_name == "set_reminder" {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(result_str) {
            if let (Some(id), Some(msg)) = (
                val.get("id").and_then(|v| v.as_i64()),
                val.get("message").and_then(|v| v.as_str()),
            ) {
                let _ = record_target(pool, eid, room_id, "reminder", id, owner_id, msg).await;
            }
        }
    } else if func_name == "add_todo" {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(result_str) {
            let title = val
                .get("title")
                .or_else(|| val.get("text"))
                .and_then(|v| v.as_str());
            if let (Some(id), Some(t)) = (val.get("id").and_then(|v| v.as_i64()), title) {
                let _ = record_target(pool, eid, room_id, "todo", id, owner_id, t).await;
            }
        }
    }
}

/// Records the targets of every tool a turn ran, against the message the turn's
/// progress names (Matrix: the person's own), in execution order.
pub async fn record_ai_tool_targets(
    pool: &DbPool,
    event_id: Option<&str>,
    room_id: &str,
    owner_id: &AccountId,
    tool_results: &[(String, String)],
) {
    for (func_name, result_str) in tool_results {
        record_ai_tool_target(pool, event_id, room_id, owner_id, func_name, result_str).await;
    }
}

/// Links the messages of one turn, so a reaction on any of them finds what the
/// turn created: the person's message, the bot's reply and, if there was one,
/// the placeholder the reply replaced.
///
/// An AI turn records its targets against the person's message (a quick answer
/// has no placeholder); a command's target is recorded against the reply.
pub async fn link_turn_targets(
    pool: &DbPool,
    user_event_id: &str,
    reply_event_id: Option<&str>,
    placeholder_event_id: Option<&str>,
) {
    if let Some(reply) = reply_event_id {
        link_targets(pool, user_event_id, reply).await;
        link_targets(pool, reply, user_event_id).await;
    }
    if let Some(placeholder) = placeholder_event_id {
        link_targets(pool, user_event_id, placeholder).await;
    }
}

/// Best-effort: the reply is already out, and a lost link only means that a
/// reaction there is resolved by its text instead.
async fn link_targets(pool: &DbPool, from: &str, to: &str) {
    if let Err(err) = copy_targets(pool, from, to).await {
        tracing::warn!(from, to, error = %err, "Could not link reaction targets");
    }
}

/// Dynamically resolves an untracked target message in the room by inspecting relations,
/// decrypting encrypted events if needed, and correlating with recent reminders or todos.
pub async fn resolve_untracked_target(
    room: &matrix_sdk::Room,
    target_event_id: &str,
    pool: &DbPool,
    owner_id: &AccountId,
) -> Option<BotMessageTarget> {
    use matrix_sdk::ruma::events::{
        room::message::{MessageType, SyncRoomMessageEvent},
        AnySyncMessageLikeEvent, AnySyncTimelineEvent,
    };
    use tracing::{info, warn};

    let eid = matrix_sdk::ruma::EventId::parse(target_event_id).ok()?;
    let timeline_event = match room.event(&eid, None).await {
        Ok(ev) => ev,
        Err(err) => {
            warn!(
                "resolve_untracked_target: failed fetching event {}: {:?}",
                target_event_id, err
            );
            return None;
        }
    };

    let any_event = match timeline_event.raw().deserialize() {
        Ok(AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomEncrypted(_))) => {
            // The match arm above just established this is `m.room.encrypted`;
            // ruma has no checked cast from the `Any*` enum to that one type.
            match room
                .decrypt_event(timeline_event.raw().cast_ref_unchecked(), None)
                .await
            {
                Ok(decrypted) => match decrypted.raw().deserialize() {
                    Ok(ev) => ev,
                    Err(err) => {
                        warn!(
                            "resolve_untracked_target: failed deserializing decrypted {}: {:?}",
                            target_event_id, err
                        );
                        return None;
                    }
                },
                Err(err) => {
                    warn!(
                        "resolve_untracked_target: failed decrypting {}: {:?}",
                        target_event_id, err
                    );
                    return None;
                }
            }
        }
        Ok(ev) => ev,
        Err(err) => {
            warn!(
                "resolve_untracked_target: failed deserializing event {}: {:?}",
                target_event_id, err
            );
            return None;
        }
    };

    let room_id_str = room.room_id().as_str();

    // 1. Check if the event is a replacement (edit) or rich reply relating to an already-tracked event
    let body = match any_event {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
            SyncRoomMessageEvent::Original(ref msg),
        )) => {
            if let Some(ref relates_to) = msg.content.relates_to {
                let parent_id = match relates_to {
                    matrix_sdk::ruma::events::room::message::Relation::Replacement(rep) => {
                        Some(rep.event_id.as_str())
                    }
                    matrix_sdk::ruma::events::room::message::Relation::Reply(reply) => {
                        Some(reply.in_reply_to.event_id.as_str())
                    }
                    _ => None,
                };
                if let Some(pid) = parent_id {
                    if let Ok(Some(parent_target)) = get_target(pool, pid).await {
                        let _ = record_target(
                            pool,
                            target_event_id,
                            room_id_str,
                            &parent_target.entity_type,
                            parent_target.entity_id,
                            &parent_target.owner_id,
                            &parent_target.title,
                        )
                        .await;
                        info!(
                            "Resolved untracked event {} via related parent target {}",
                            target_event_id, pid
                        );
                        return Some(parent_target);
                    }
                }
            }

            // Matching by text is a guess, so it is made only for the bot's
            // own messages: someone else mentioning a task names nothing.
            if msg.sender != room.own_user_id() {
                return None;
            }

            match msg.content.msgtype {
                MessageType::Text(ref t) => {
                    let f = t
                        .formatted
                        .as_ref()
                        .map(|x| x.body.as_str())
                        .unwrap_or_default();
                    format!("{}\n{}", t.body, f)
                }
                MessageType::Notice(ref n) => {
                    let f = n
                        .formatted
                        .as_ref()
                        .map(|x| x.body.as_str())
                        .unwrap_or_default();
                    format!("{}\n{}", n.body, f)
                }
                _ => return None,
            }
        }
        _ => return None,
    };

    let lower = body.to_lowercase();

    // 2. Reminder detection
    if lower.contains("reminder") || lower.contains("提醒") {
        if let Ok(mut reminders) =
            crate::infrastructure::postgres::repositories::reminders::list_user_reminders(
                pool, owner_id, None, None, 15, 0,
            )
            .await
        {
            reminders.sort_by_key(|r| {
                if r.status == crate::domain::reminders::ReminderStatus::Pending {
                    0
                } else {
                    1
                }
            });
            match match_by_text(&body, &reminders, |r| &r.message) {
                TextMatch::One(rem) => {
                    let target = BotMessageTarget {
                        event_id: target_event_id.to_string(),
                        room_id: room_id_str.to_string(),
                        entity_type: "reminder".to_string(),
                        entity_id: rem.id,
                        owner_id: *owner_id,
                        title: rem.message.clone(),
                    };
                    return Some(remember(pool, target).await);
                }
                TextMatch::Ambiguous => return None,
                TextMatch::None => {}
            }
        }
    }

    // 3. Todo task detection
    if lower.contains("task") || lower.contains("todo") || lower.contains("待办") {
        if let Ok(mut todos) = crate::infrastructure::postgres::repositories::todos::list_all_user(
            pool, owner_id, None, None, 15, 0,
        )
        .await
        {
            todos.sort_by_key(|t| if !t.completed { 0 } else { 1 });
            if let TextMatch::One(todo) = match_by_text(&body, &todos, |t| &t.text) {
                let target = BotMessageTarget {
                    event_id: target_event_id.to_string(),
                    room_id: room_id_str.to_string(),
                    entity_type: "todo".to_string(),
                    entity_id: todo.id,
                    owner_id: *owner_id,
                    title: todo.text.clone(),
                };
                return Some(remember(pool, target).await);
            }
        }
    }

    None
}

/// Records a resolved target so the next reaction on the message finds it.
async fn remember(pool: &DbPool, target: BotMessageTarget) -> BotMessageTarget {
    let _ = record_target(
        pool,
        &target.event_id,
        &target.room_id,
        &target.entity_type,
        target.entity_id,
        &target.owner_id,
        &target.title,
    )
    .await;
    tracing::info!(
        "Resolved untracked {} #{} for event {}",
        target.entity_type,
        target.entity_id,
        target.event_id
    );
    target
}

#[derive(Debug, PartialEq, Eq)]
enum TextMatch<'a, T> {
    None,
    One(&'a T),
    /// The message names different items, so none can be picked.
    Ambiguous,
}

/// The item whose text `body` contains. Items with the same text (a recurring
/// series) count as one, and the first of them wins.
fn match_by_text<'a, T>(body: &str, items: &'a [T], text: impl Fn(&T) -> &str) -> TextMatch<'a, T> {
    let body = body.to_lowercase();
    let mut found = items.iter().filter(|item| {
        let text = text(item).to_lowercase();
        !text.is_empty() && body.contains(&text)
    });
    let Some(first) = found.next() else {
        return TextMatch::None;
    };
    let first_text = text(first).to_lowercase();
    if found.all(|item| text(item).to_lowercase() == first_text) {
        TextMatch::One(first)
    } else {
        TextMatch::Ambiguous
    }
}

/// Attempts to record a target if the reply message indicates an entity was created.
pub async fn try_record_from_reply(
    pool: &DbPool,
    event_id: &str,
    room_id: &str,
    owner_id: &AccountId,
    reply_html: &str,
) {
    if let Some((entity_type, entity_id, title)) = parse_entity_from_reply(reply_html) {
        let _ = record_target(
            pool,
            event_id,
            room_id,
            entity_type,
            entity_id,
            owner_id,
            &title,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup_pool() -> DbPool {
        let pool = crate::db::pool::test_pool().await;
        crate::db::migrate::run_migrations_unlocked(&pool).await;
        pool
    }

    async fn ensure_account(pool: &DbPool, owner: &AccountId) {
        crate::db::pool::seed_account(pool, owner).await;
    }

    #[test]
    fn text_matching_never_guesses() {
        let items = ["buy milk".to_string(), "call mum".to_string()];
        let find = |body: &str| match_by_text(body, &items, |s| s.as_str());

        assert_eq!(find("Task: Buy Milk"), TextMatch::One(&items[0]));
        // The only open item is not picked unless the message names it.
        assert_eq!(
            match_by_text("a task for later", &items[..1], |s| s.as_str()),
            TextMatch::None
        );
        assert_eq!(find("tasks: buy milk, call mum"), TextMatch::Ambiguous);
    }

    #[test]
    fn repeats_of_one_text_resolve_to_the_first() {
        let items = [(1, "water plants"), (2, "water plants")];
        assert_eq!(
            match_by_text("reminder: water plants", &items, |i| i.1),
            TextMatch::One(&items[0])
        );
    }

    #[test]
    fn test_parse_todo_reply() {
        let reply = "✅ Added Task <b>#42</b> for Alice: <i>\"Buy groceries\"</i> [Med]";
        let parsed = parse_entity_from_reply(reply);
        assert_eq!(parsed, Some(("todo", 42, "Buy groceries".to_string())));
    }

    #[test]
    fn test_parse_reminder_reply() {
        let reply = "⏱️ <b>Reminder #10 set!</b> I will remind you in <b>10 minutes</b> for: <i>\"Call doctor\"</i>";
        let parsed = parse_entity_from_reply(reply);
        assert_eq!(parsed, Some(("reminder", 10, "Call doctor".to_string())));
    }

    #[tokio::test]
    async fn test_crud_target() {
        let pool = setup_pool().await;
        let owner = AccountId::from_seed("alice");
        ensure_account(&pool, &owner).await;

        record_target(
            &pool,
            "$event123",
            "!room:x",
            "todo",
            1,
            &owner,
            "Test task",
        )
        .await
        .unwrap();

        let target = get_target(&pool, "$event123").await.unwrap().unwrap();
        assert_eq!(target.event_id, "$event123");
        assert_eq!(target.room_id, "!room:x");
        assert_eq!(target.entity_type, "todo");
        assert_eq!(target.entity_id, 1);
        assert_eq!(target.owner_id, owner);
        assert_eq!(target.title, "Test task");

        // Try update via record_target ON CONFLICT
        record_target(
            &pool,
            "$event123",
            "!room:x",
            "todo",
            1,
            &owner,
            "Updated task",
        )
        .await
        .unwrap();

        let target2 = get_target(&pool, "$event123").await.unwrap().unwrap();
        assert_eq!(target2.title, "Updated task");

        // Delete by entity
        let deleted = delete_target_by_entity(&pool, "todo", 1).await.unwrap();
        assert_eq!(deleted, 1);
        assert!(get_target(&pool, "$event123").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_record_ai_tool_target() {
        let pool = setup_pool().await;
        let owner = AccountId::from_seed("bob");
        ensure_account(&pool, &owner).await;

        // 1. AI creates reminder
        let rem_json = r#"{"id":12,"message":"Have my hair cut","room_id":"!room:x"}"#;
        record_ai_tool_target(
            &pool,
            Some("$rem_ev"),
            "!room:x",
            &owner,
            "set_reminder",
            rem_json,
        )
        .await;

        let rem_target = get_target(&pool, "$rem_ev").await.unwrap().unwrap();
        assert_eq!(rem_target.entity_type, "reminder");
        assert_eq!(rem_target.entity_id, 12);
        assert_eq!(rem_target.title, "Have my hair cut");
        assert_eq!(rem_target.owner_id, owner);

        // 2. AI creates todo
        let todo_json = r#"{"id":42,"title":"Buy groceries","room_id":"!room:x"}"#;
        record_ai_tool_target(
            &pool,
            Some("$todo_ev"),
            "!room:x",
            &owner,
            "add_todo",
            todo_json,
        )
        .await;

        let todo_target = get_target(&pool, "$todo_ev").await.unwrap().unwrap();
        assert_eq!(todo_target.entity_type, "todo");
        assert_eq!(todo_target.entity_id, 42);
        assert_eq!(todo_target.title, "Buy groceries");
        assert_eq!(todo_target.owner_id, owner);
    }

    #[tokio::test]
    async fn test_copy_targets_and_link_turn() {
        let pool = setup_pool().await;
        let owner = AccountId::from_seed("bob");
        ensure_account(&pool, &owner).await;

        record_target(
            &pool,
            "$placeholder",
            "!room:x",
            "reminder",
            12,
            &owner,
            "Have my hair cut",
        )
        .await
        .unwrap();

        // Copy to edit/reply event ID
        let copied = copy_targets(&pool, "$placeholder", "$edit_reply")
            .await
            .unwrap();
        assert_eq!(copied, 1);

        let edit_target = get_target(&pool, "$edit_reply").await.unwrap().unwrap();
        assert_eq!(edit_target.entity_type, "reminder");
        assert_eq!(edit_target.entity_id, 12);
        assert_eq!(edit_target.title, "Have my hair cut");
        assert_eq!(edit_target.owner_id, owner);

        // A command's target sits on the reply; the person's message gets it too.
        link_turn_targets(&pool, "$user_prompt", Some("$edit_reply"), None).await;
        let user_target = get_target(&pool, "$user_prompt").await.unwrap().unwrap();
        assert_eq!(user_target.entity_type, "reminder");
        assert_eq!(user_target.entity_id, 12);
        assert_eq!(user_target.owner_id, owner);
    }

    /// The AI tools of a turn are recorded before anything is sent, so the only
    /// message they can name is the person's.
    #[tokio::test]
    async fn what_an_ai_turn_created_is_found_from_every_message_of_the_turn() {
        let pool = setup_pool().await;
        let owner = AccountId::from_seed("bob");
        ensure_account(&pool, &owner).await;
        for (question, reply, placeholder) in [
            ("$q_quick", "$a_quick", None),
            ("$q_slow", "$a_slow", Some("$p_slow")),
        ] {
            record_ai_tool_targets(
                &pool,
                Some(question),
                "!room:x",
                &owner,
                &[(
                    "add_todo".to_string(),
                    r#"{"id":42,"title":"Buy groceries"}"#.to_string(),
                )],
            )
            .await;

            link_turn_targets(&pool, question, Some(reply), placeholder).await;

            for event in [Some(question), Some(reply), placeholder]
                .into_iter()
                .flatten()
            {
                let target = get_target(&pool, event).await.unwrap();
                assert_eq!(target.map(|t| t.entity_id), Some(42), "{event}");
            }
        }
    }

    #[tokio::test]
    async fn a_turn_that_created_nothing_links_nothing() {
        let pool = setup_pool().await;
        link_turn_targets(&pool, "$q", Some("$a"), Some("$p")).await;
        for event in ["$q", "$a", "$p"] {
            assert!(get_target(&pool, event).await.unwrap().is_none());
        }
    }
}
