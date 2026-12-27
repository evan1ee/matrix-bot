use async_trait::async_trait;

use crate::application::shared_objects::Audience;
use crate::interface::channels::message::Reply;

use crate::db::Database;
use crate::interface::chat::{BotModule, CommandContext, CommandHelp};

pub mod handler;

pub struct BriefingModule;

impl Default for BriefingModule {
    fn default() -> Self {
        Self::new()
    }
}

impl BriefingModule {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl BotModule for BriefingModule {
    fn name(&self) -> &str {
        "Briefing"
    }

    fn commands(&self) -> Vec<CommandHelp> {
        vec![
            CommandHelp {
                name: "briefing".to_string(),
                usage: "!briefing / !morning".to_string(),
                description: "Generate and send your daily morning briefing snapshot immediately"
                    .to_string(),
            },
            CommandHelp {
                name: "briefing time".to_string(),
                usage: "!briefing time <HH:MM>".to_string(),
                description: "Set your daily morning briefing delivery time (e.g. 07:00)"
                    .to_string(),
            },
            CommandHelp {
                name: "briefing on/off".to_string(),
                usage: "!briefing [on|off]".to_string(),
                description: "Enable or disable automated daily morning briefings".to_string(),
            },
        ]
    }

    async fn handle_command(
        &self,
        ctx: &CommandContext,
        services: &crate::application::AppServices,
        _db: &Database,
    ) -> Option<Reply> {
        let audience = Audience::of(&ctx.room_key(), ctx.is_direct);
        handler::handle_briefing_command(services, &ctx.owner_id, &audience, &ctx.full_body)
            .await
            .map(Reply::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_module_metadata() {
        let module = BriefingModule::new();
        assert_eq!(module.name(), "Briefing");
        assert!(!module.commands().is_empty());
    }

    #[tokio::test]
    async fn a_group_is_not_told_what_is_assigned_to_its_reader() {
        use crate::application::shared_objects::test_support::{
            assigned_list, readable, services_with, FakeRooms,
        };
        use crate::domain::channels::ConversationAddress;
        use crate::domain::shared_objects::ObjectKind;

        let pool = crate::db::pool::test_pool().await;
        let rooms = std::sync::Arc::new(FakeRooms::default());
        rooms.room("!dm:x", &["@ann:x"]);
        rooms.room("!flat:x", &["@ann:x", "@bob:x"]);
        let list = assigned_list("Flat", &[("Bins", "@ann:x", Some("2026-01-01"))]);
        rooms.share("!flat:x", ObjectKind::List, readable(list, true));
        let (services, ids) = services_with(&pool, &rooms, &["ann"]).await;
        let db = Database { pool };
        for (room, shown) in [("!dm:x", true), ("!flat:x", false)] {
            let mut ctx =
                crate::interface::chat::test_support::context("briefing", "", "!briefing");
            ctx.owner_id = ids[0];
            ctx.conversation = ConversationAddress::Matrix(room.into());
            let reply = BriefingModule.handle_command(&ctx, &services, &db).await;
            let html = reply.unwrap().html_body().to_owned();
            assert_eq!(html.contains("Bins"), shown, "{room}: {html}");
        }
    }
}
