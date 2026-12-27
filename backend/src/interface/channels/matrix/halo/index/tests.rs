//! The real message handler and sync response, against the SDK's mock
//! homeserver on localhost.

use std::sync::{Arc, Weak};

use matrix_sdk::ruma::events::AnySyncTimelineEvent;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{room_id, RoomId};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk::Client;
use matrix_sdk_test::{JoinedRoomBuilder, LeftRoomBuilder};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::*;
use crate::application::AppServices;
use crate::config::Config;
use crate::db::Database;
use crate::domain::shared_objects::ObjectKind;
use crate::infrastructure::postgres::repositories::shared_objects as repo;
use crate::interface::channels::inbound::Inbound;
use crate::interface::channels::matrix::handler::register_handlers;
use crate::interface::chat::ModuleRegistry;

const LIST_ROOT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../contracts/channels/matrix_halo_list_root.json"
));
const BADGE_NOTICE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../contracts/channels/matrix_halo_badge_notice.json"
));

struct Bot {
    server: MatrixMockServer,
    client: Client,
    services: AppServices,
    pool: PgPool,
}

async fn bot() -> Bot {
    let pool = crate::db::pool::test_pool().await;
    crate::db::migrate::run_migrations_unlocked(&pool).await;
    let services = AppServices::new(&pool);
    let db = Database { pool: pool.clone() };
    let modules = Arc::new(ModuleRegistry::new());
    let inbound = Inbound::new(services.clone(), db.clone(), modules, Weak::new());
    let server = MatrixMockServer::new().await;
    server.mock_room_state_encryption().plain().mount().await;
    server.mock_get_members().ok(Vec::new()).mount().await;
    let client = server.client_builder().build().await;
    let config = Config::for_test();
    register_handlers(&client, &config, Arc::new(inbound), db, services.clone());
    Bot {
        server,
        client,
        services,
        pool,
    }
}

impl Bot {
    /// A sync response with these rooms, handled as the sync loop does.
    async fn sync(&self, joined: Vec<JoinedRoomBuilder>, left: Vec<LeftRoomBuilder>) {
        let mut updates = self.client.subscribe_to_all_room_updates();
        let sync = self.server.mock_sync();
        sync.ok_and_run(&self.client, |builder| {
            for room in joined {
                builder.add_joined_room(room);
            }
            for room in left {
                builder.add_left_room(room);
            }
        })
        .await;
        let updates = updates.recv().await.unwrap();
        follow_sync(&self.services.shared_objects, &updates, Utc::now()).await;
    }

    async fn roots(&self, room: &RoomId) -> Vec<IndexedRoot> {
        let rooms = [room.to_string()];
        repo::roots(&self.pool, &rooms, 10).await.unwrap()
    }

    async fn has_gap(&self, room: &RoomId) -> bool {
        let state = repo::scan_state(&self.pool, room.as_str()).await.unwrap();
        state.gap_at.is_some()
    }

    async fn messages_sent(&self) -> usize {
        let requests = self.server.server().received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.url.path().contains("/send/"))
            .count()
    }
}

/// A fixture as an event of its own.
fn event(fixture: &str, id: &str, msgtype: Option<&str>) -> Raw<AnySyncTimelineEvent> {
    let mut event: Value = serde_json::from_str(fixture).unwrap();
    event["event_id"] = json!(id);
    event["sender"] = json!("@ann:x.org");
    event["origin_server_ts"] = json!(1_700_000_000_000_i64);
    if let Some(msgtype) = msgtype {
        event["content"]["msgtype"] = json!(msgtype);
    }
    Raw::new(&event).unwrap().cast_unchecked()
}

#[tokio::test]
async fn a_list_that_arrives_is_recorded_without_an_answer() {
    let bot = bot().await;
    let room = room_id!("!room:x.org");
    let timeline = JoinedRoomBuilder::new(room)
        .add_timeline_event(event(LIST_ROOT, "$text", Some("m.text")))
        .add_timeline_event(event(LIST_ROOT, "$notice", Some("m.notice")))
        .add_timeline_event(event(BADGE_NOTICE, "$badge", None));
    bot.sync(vec![timeline], Vec::new()).await;

    let roots = bot.roots(room).await;
    let ids: Vec<_> = roots.iter().map(|r| r.root_event_id.as_str()).collect();
    assert_eq!(ids, ["$notice", "$text"]);
    assert_eq!(roots[0].kind, ObjectKind::List);
    assert_eq!(roots[0].created_ts, 1_700_000_000_000);
    assert_eq!(bot.messages_sent().await, 0);
    assert!(!bot.has_gap(room).await);
}

#[tokio::test]
async fn an_edit_of_a_list_is_not_a_new_one() {
    let bot = bot().await;
    let room = room_id!("!room:x.org");
    let mut edit: Value =
        serde_json::from_str(event(LIST_ROOT, "$edit", None).json().get()).unwrap();
    let new_content = edit["content"].clone();
    edit["content"]["m.new_content"] = new_content;
    edit["content"]["m.relates_to"] = json!({ "rel_type": "m.replace", "event_id": "$text" });
    let edit: Raw<AnySyncTimelineEvent> = Raw::new(&edit).unwrap().cast_unchecked();
    let timeline = JoinedRoomBuilder::new(room).add_timeline_event(edit);
    bot.sync(vec![timeline], Vec::new()).await;
    assert!(bot.roots(room).await.is_empty());
}

#[tokio::test]
async fn only_a_room_with_missed_messages_gets_a_gap() {
    let bot = bot().await;
    let (limited, locked, quiet) = (
        room_id!("!limited:x.org"),
        room_id!("!locked:x.org"),
        room_id!("!quiet:x.org"),
    );
    let unreadable = json!({
        "type": "m.room.encrypted", "event_id": "$secret", "sender": "@ann:x.org", "origin_server_ts": 1,
        "content": {
            "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "AwgAEnACgAkLmt6qF84IK", "device_id": "D",
            "sender_key": "IlRMeOPX2e0MurIyfWEucYBRVOEEUMrOHqn/8mLqMjA", "session_id": "S",
        },
    });
    let unreadable: Raw<AnySyncTimelineEvent> = Raw::new(&unreadable).unwrap().cast_unchecked();
    let rooms = vec![
        JoinedRoomBuilder::new(limited).set_timeline_limited(),
        JoinedRoomBuilder::new(locked).add_timeline_event(unreadable),
        JoinedRoomBuilder::new(quiet).add_timeline_event(event(LIST_ROOT, "$list", None)),
    ];
    bot.sync(rooms, Vec::new()).await;
    assert!(bot.has_gap(limited).await);
    assert!(bot.has_gap(locked).await);
    assert!(!bot.has_gap(quiet).await);
}

#[tokio::test]
async fn a_room_the_bot_leaves_is_forgotten() {
    let bot = bot().await;
    let (left, kept) = (room_id!("!left:x.org"), room_id!("!kept:x.org"));
    let list = |room| {
        JoinedRoomBuilder::new(room)
            .set_timeline_limited()
            .add_timeline_event(event(LIST_ROOT, "$list", None))
    };
    bot.sync(vec![list(left), list(kept)], Vec::new()).await;
    assert_eq!(bot.roots(left).await.len(), 1);

    bot.sync(Vec::new(), vec![LeftRoomBuilder::new(left)]).await;
    assert!(bot.roots(left).await.is_empty() && !bot.has_gap(left).await);
    assert_eq!(bot.roots(kept).await.len(), 1);
}
