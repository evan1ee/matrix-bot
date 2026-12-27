//! Against the SDK's mock homeserver on localhost, never a real one.

use matrix_sdk::ruma::events::{AnySyncStateEvent, AnySyncTimelineEvent, AnyTimelineEvent};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{device_id, owned_event_id, room_id, user_id};
use matrix_sdk::test_utils::mocks::{
    MatrixMockServer, RoomMessagesResponseTemplate, RoomRelationsResponseTemplate,
};
use matrix_sdk_test::event_factory::EventFactory;
use matrix_sdk_test::JoinedRoomBuilder;
use serde_json::json;
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, ResponseTemplate};

use super::*;
use crate::domain::shared_objects::{ObjectKind, SharedObject};
use crate::interface::channels::matrix::live_client::PublishedClient;

const ROOM: &str = "!room:x.org";
const ANN: &str = "@ann:x.org";
const BOB: &str = "@bob:x.org";

struct Fixture {
    server: MatrixMockServer,
    port: MatrixSharedRooms,
    _published: PublishedClient,
}

fn publish(client: Client) -> (MatrixSharedRooms, PublishedClient) {
    let handle = MatrixHandle::default();
    let published = handle.publish(client);
    (MatrixSharedRooms::new(handle), published)
}

/// The bot in one room with `members`, each with the given membership.
async fn room_with(members: &[(&str, &str)], encrypted: bool) -> Fixture {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let state = server.mock_room_state_encryption();
    match encrypted {
        true => state.encrypted().mount().await,
        false => state.plain().mount().await,
    }
    let mut room = JoinedRoomBuilder::new(room_id!("!room:x.org"));
    for (id, membership) in members {
        room = room.add_state_event(member(id, membership));
    }
    server.sync_room(&client, room).await;
    server.mock_get_members().ok(Vec::new()).mount().await;
    let (port, published) = publish(client);
    Fixture {
        server,
        port,
        _published: published,
    }
}

fn member(id: &str, membership: &str) -> Raw<AnySyncStateEvent> {
    Raw::new(&json!({
        "type": "m.room.member", "state_key": id, "sender": id, "origin_server_ts": 1,
        "event_id": format!("${}", &id[1..4]), "content": { "membership": membership },
    }))
    .unwrap()
    .cast_unchecked()
}

/// What the server says about who is in the room right now.
async fn joined_now(server: &MatrixMockServer, ids: &[&str]) {
    let joined: serde_json::Map<String, Value> = ids
        .iter()
        .map(|id| (id.to_string(), json!({ "display_name": id[1..4] })))
        .collect();
    Mock::given(method("GET"))
        .and(path_regex("/joined_members$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "joined": joined })))
        .mount(server.server())
        .await;
}

fn person(id: &str) -> Person {
    Person::parse(id).unwrap()
}

fn event(id: &str, event_type: &str, content: Value) -> Raw<AnyTimelineEvent> {
    Raw::new(&json!({
        "event_id": id, "type": event_type, "sender": ANN, "room_id": ROOM,
        "origin_server_ts": 1_700_000_000_000_i64, "content": content,
    }))
    .unwrap()
    .cast_unchecked()
}

fn list_content() -> Value {
    json!({
        "msgtype": "m.text", "body": "List",
        "one.mbm.halo.interactive": {
            "v": 1, "kind": "organize.list",
            "data": { "title": "Groceries", "mode": "todo", "items": [] },
        },
    })
}

fn list_root(id: &str) -> Raw<AnyTimelineEvent> {
    event(id, "m.room.message", list_content())
}

/// Adds an item named after `n` to the list `$list`.
fn add_item(n: usize) -> Raw<AnyTimelineEvent> {
    let content = json!({
        "m.relates_to": { "rel_type": "m.reference", "event_id": "$list" },
        "one.mbm.halo.interactive": {
            "v": 1, "kind": "organize.list", "op": "item.add", "op_id": format!("op{n}"),
            "data": { "item": { "id": format!("i{n}"), "text": format!("Item {n}") } },
        },
    });
    event(
        &format!("$add{n}"),
        "one.mbm.halo.interactive.update",
        content,
    )
}

fn unreadable(id: &str) -> Raw<AnyTimelineEvent> {
    let content = json!({
        "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "AwgAEnACgAkLmt6qF84IK", "device_id": "D",
        "sender_key": "IlRMeOPX2e0MurIyfWEucYBRVOEEUMrOHqn/8mLqMjA", "session_id": "S",
        "m.relates_to": { "rel_type": "m.reference", "event_id": "$list" },
    });
    event(id, "m.room.encrypted", content)
}

async fn serve_event(server: &MatrixMockServer, event: Raw<AnyTimelineEvent>) {
    let event = TimelineEvent::from_plaintext(event.cast_unchecked::<AnySyncTimelineEvent>());
    let mock = server.mock_room_event().match_event_id();
    let mock = mock.expect_any_access_token();
    mock.ok(event).mount().await;
}

async fn serve_changes(server: &MatrixMockServer, changes: Vec<Raw<AnyTimelineEvent>>) {
    let page = RoomRelationsResponseTemplate::default().events(changes);
    let mock = server.mock_room_relations().expect_any_access_token();
    mock.ok(page).mount().await;
}

fn list_items(reading: ObjectReading) -> (usize, bool) {
    match reading {
        ObjectReading::Readable {
            object: SharedObject::List(list),
            complete,
        } => (list.items().len(), complete),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn without_a_client_nothing_is_connected() {
    let port = MatrixSharedRooms::new(MatrixHandle::default());
    let people = [person(ANN)];
    let not_connected = |err| matches!(err, PortError::NotConnected);
    assert!(not_connected(port.shared_rooms(&people).await.unwrap_err()));
    assert!(not_connected(
        port.shared_room(ROOM, &people).await.unwrap_err()
    ));
    let time = Duration::from_secs(1);
    assert!(not_connected(port.scan(ROOM, time).await.unwrap_err()));
    assert!(not_connected(port.read(ROOM, "$list").await.unwrap_err()));
}

#[tokio::test]
async fn the_servers_member_list_decides_not_the_bots_memory() {
    let room = room_with(&[(ANN, "join"), (BOB, "join")], false).await;
    let bot = room.port.client().unwrap().user_id().unwrap().to_owned();
    joined_now(&room.server, &[bot.as_str(), BOB]).await;

    let for_bob = room.port.shared_room(ROOM, &[person(BOB)]).await.unwrap();
    let for_bob = for_bob.unwrap();
    assert_eq!(for_bob.id, ROOM);
    let bob = Member {
        person: person(BOB),
        display_name: Some("bob".into()),
    };
    assert_eq!(for_bob.members, [bob]);

    // The bot still remembers Ann as a member.
    let ann = [person(ANN)];
    assert_eq!(room.port.shared_room(ROOM, &ann).await.unwrap(), None);
    assert!(room.port.shared_rooms(&ann).await.unwrap().is_empty());
    let bob = [person(BOB)];
    assert_eq!(room.port.shared_rooms(&bob).await.unwrap(), [for_bob]);
    let unknown = room.port.shared_room("!other:x.org", &bob).await.unwrap();
    assert_eq!(unknown, None);
}

#[tokio::test]
async fn a_chat_is_private_only_without_anybody_else() {
    for (others, joined, private) in [
        (vec![(ANN, "join")], vec![ANN], true),
        (vec![(ANN, "join"), (BOB, "leave")], vec![ANN], true),
        (vec![(ANN, "join"), (BOB, "invite")], vec![ANN], false),
        (vec![(ANN, "join"), (BOB, "join")], vec![ANN, BOB], false),
    ] {
        let room = room_with(&others, false).await;
        let bot = room.port.client().unwrap().user_id().unwrap().to_owned();
        joined_now(&room.server, &[vec![bot.as_str()], joined].concat()).await;
        let found = room.port.shared_room(ROOM, &[person(ANN)]).await.unwrap();
        assert_eq!(found.unwrap().only_us, private, "{others:?}");
    }
}

#[tokio::test]
async fn every_page_of_changes_is_read() {
    let room = room_with(&[], false).await;
    serve_event(&room.server, list_root("$list")).await;
    let last = RoomRelationsResponseTemplate::default().events(vec![add_item(2)]);
    let relations = room.server.mock_room_relations().match_from("page2");
    relations.ok(last).expect(1).mount().await;
    let first = RoomRelationsResponseTemplate::default()
        .events(vec![add_item(1)])
        .prev_batch("wrong way")
        .next_batch("page2");
    let relations = room
        .server
        .mock_room_relations()
        .match_target_event(owned_event_id!("$list"))
        .match_subrequest(IncludeRelations::RelationsOfType(RelationType::Reference));
    relations.ok(first).expect(1).mount().await;

    let reading = room.port.read(ROOM, "$list").await.unwrap();
    assert_eq!(list_items(reading), (2, true));
}

#[tokio::test]
async fn too_many_changes_make_an_object_incomplete() {
    let room = room_with(&[], false).await;
    serve_event(&room.server, list_root("$list")).await;
    let endless = RoomRelationsResponseTemplate::default()
        .events(vec![add_item(1)])
        .next_batch("more");
    let relations = room.server.mock_room_relations().ok(endless);
    relations.expect(MAX_CHANGE_PAGES as u64).mount().await;

    let reading = room.port.read(ROOM, "$list").await.unwrap();
    assert_eq!(list_items(reading), (1, false));
}

#[tokio::test]
async fn an_unreadable_change_makes_an_object_incomplete() {
    let room = room_with(&[], false).await;
    serve_event(&room.server, list_root("$list")).await;
    serve_changes(&room.server, vec![add_item(1), unreadable("$secret")]).await;

    let reading = room.port.read(ROOM, "$list").await.unwrap();
    assert_eq!(list_items(reading), (1, false));
}

#[tokio::test]
async fn an_unproven_root_shows_nothing() {
    let room = room_with(&[], true).await;
    serve_event(&room.server, list_root("$list")).await;
    serve_event(&room.server, unreadable("$secret")).await;
    serve_changes(&room.server, Vec::new()).await;
    for root in ["$list", "$secret"] {
        let reading = room.port.read(ROOM, root).await.unwrap();
        assert_eq!(reading, ObjectReading::Unproven, "{root}");
    }
}

#[tokio::test]
async fn what_is_no_list_any_more_is_gone() {
    let room = room_with(&[], false).await;
    let mut deleted: Value = serde_json::from_str(list_root("$deleted").json().get()).unwrap();
    deleted["unsigned"] = json!({ "redacted_because": {} });
    let deleted = Raw::new(&deleted).unwrap().cast_unchecked();
    let text = json!({ "msgtype": "m.text", "body": "hi" });
    for event in [
        deleted,
        event("$text", "m.room.message", text),
        add_item(1),
        // Looks like a list to the index, but no Halo client shows it.
        event("$broken", "m.room.message", {
            let mut content = list_content();
            content["one.mbm.halo.interactive"]["data"]["title"] = json!("");
            content
        }),
    ] {
        serve_event(&room.server, event).await;
    }
    let not_found =
        ResponseTemplate::new(404).set_body_json(json!({ "errcode": "M_NOT_FOUND", "error": "?" }));
    let missing = Mock::given(path_regex("missing$")).respond_with(not_found);
    missing.mount(room.server.server()).await;
    for root in ["$deleted", "$text", "$add1", "$broken", "$missing", "no id"] {
        let reading = room.port.read(ROOM, root).await.unwrap();
        assert_eq!(reading, ObjectReading::Gone, "{root}");
    }
}

fn history(events: Vec<Raw<AnyTimelineEvent>>) -> RoomMessagesResponseTemplate {
    RoomMessagesResponseTemplate::default().events(events)
}

fn found(scan: &RootScan) -> Vec<&str> {
    scan.roots
        .iter()
        .map(|r| r.root_event_id.as_str())
        .collect()
}

#[tokio::test]
async fn a_scan_reads_back_to_the_start_of_the_room() {
    let room = room_with(&[], false).await;
    let older = room.server.mock_room_messages().match_from("older");
    older.ok(history(vec![list_root("$old")])).mount().await;
    let newest = history(vec![list_root("$new"), add_item(1)]).end_token("older");
    room.server.mock_room_messages().ok(newest).mount().await;

    let scan = room.port.scan(ROOM, REQUEST_TIME).await.unwrap();
    assert_eq!(found(&scan), ["$new", "$old"]);
    assert!(scan.complete);
    let root = &scan.roots[0];
    assert_eq!((root.room_id.as_str(), root.kind), (ROOM, ObjectKind::List));
    assert_eq!(root.created_ts, 1_700_000_000_000);
}

#[tokio::test]
async fn a_scan_that_cannot_read_a_message_is_incomplete() {
    let room = room_with(&[], false).await;
    let events = vec![unreadable("$secret"), list_root("$list")];
    let messages = room.server.mock_room_messages().ok(history(events));
    messages.mount().await;

    let scan = room.port.scan(ROOM, REQUEST_TIME).await.unwrap();
    assert_eq!((found(&scan), scan.complete), (vec!["$list"], false));
}

#[tokio::test]
async fn a_scan_stops_at_its_limits_with_what_it_found() {
    let room = room_with(&[], false).await;
    let slow = history(Vec::new()).with_delay(Duration::from_secs(30));
    let older = room.server.mock_room_messages().match_from("older");
    older.ok(slow).mount().await;
    let newest = history(vec![list_root("$new")]).end_token("older");
    room.server.mock_room_messages().ok(newest).mount().await;
    let scan = room.port.scan(ROOM, Duration::from_secs(2)).await.unwrap();
    assert_eq!((found(&scan), scan.complete), (vec!["$new"], false));

    let room = room_with(&[], false).await;
    let text = json!({ "msgtype": "m.text", "body": "hi" });
    let chunk: Vec<_> = (0..PAGE)
        .map(|n| event(&format!("$text{n}"), "m.room.message", text.clone()))
        .collect();
    let pages = MAX_SCANNED_EVENTS / PAGE as usize;
    let turns = std::sync::atomic::AtomicUsize::new(0);
    let messages = room.server.mock_room_messages();
    let endless = messages.respond_with(move |_: &wiremock::Request| {
        let turn = turns.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let end = format!("page{turn}");
        ResponseTemplate::new(200)
            .set_body_json(json!({ "start": "s", "end": end, "chunk": chunk }))
    });
    endless.expect(pages as u64).mount().await;
    let scan = room.port.scan(ROOM, Duration::from_secs(60)).await.unwrap();
    assert!(!scan.complete);
}

/// The whole way in an encrypted room: a list counts when a signed device sent
/// it, and stops counting when the sender's identity changes.
#[tokio::test]
async fn an_encrypted_list_counts_while_its_senders_identity_stays() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let bot_id = user_id!("@bot:x.org");
    let ann_id = user_id!("@ann:x.org");
    let room_id = room_id!("!room:x.org");
    let bot = server.client_builder_for_crypto_end_to_end(bot_id, device_id!("BOT"));
    let bot = bot.build().await;
    let ann = server.client_builder_for_crypto_end_to_end(ann_id, device_id!("PHONE"));
    let ann = ann.build().await;
    server.exchange_e2ee_identities(&bot, &ann).await;
    ann.encryption()
        .bootstrap_cross_signing(None)
        .await
        .unwrap();

    let factory = EventFactory::new().room(room_id).sender(ann_id);
    let members = [bot_id, ann_id].map(|id| factory.member(id).into_raw());
    server.mock_get_members().ok(members.to_vec()).mount().await;
    for client in [&bot, &ann] {
        let mut room = JoinedRoomBuilder::new(room_id).add_state_event(factory.room_encryption());
        for id in [bot_id, ann_id] {
            room = room.add_state_event(member(id.as_str(), "join"));
        }
        let sync = server.mock_sync();
        sync.ok_and_run(client, |builder| {
            builder.add_change_device(ann_id);
            builder.add_joined_room(room);
        })
        .await;
    }

    let send = server.mock_room_send();
    let (sent, send) = send.ok_with_capture(owned_event_id!("$list"), ann_id);
    send.mock_once().mount().await;
    let keys = Arc::default();
    let sending_keys = server
        .capture_put_to_device_traffic(ann_id, Arc::clone(&keys))
        .await;
    let room = ann.get_room(room_id).unwrap();
    let result = room.send_raw("m.room.message", list_content()).await;
    result.unwrap();
    drop(sending_keys);
    server
        .sync_back_pending_to_device_messages(keys, &bot)
        .await;
    let sent = sent.await.unwrap();
    assert!(sent.json().get().contains("ciphertext"));
    serve_event(&server, sent.cast_unchecked()).await;
    serve_changes(&server, Vec::new()).await;

    let bots_room = bot.get_room(room_id).unwrap();
    let (port, _published) = publish(bot.clone());
    let changed = trust::changed_identities(&bots_room).await.unwrap();
    assert!(
        changed.is_empty(),
        "a quiet room must not block: {changed:?}"
    );
    let reading = port.read(ROOM, "$list").await.unwrap();
    assert_eq!(list_items(reading), (0, true));

    let laptop = device_id!("LAPTOP");
    let ann = server.set_up_new_device_for_encryption(&ann, laptop, vec![&bot]);
    let ann = ann.await;
    ann.encryption()
        .bootstrap_cross_signing(None)
        .await
        .unwrap();
    for _ in 0..2 {
        let sync = server.mock_sync();
        sync.ok_and_run(&bot, |builder| {
            builder.add_change_device(ann_id);
        })
        .await;
    }
    let changed = trust::changed_identities(&bots_room).await.unwrap();
    assert_eq!(changed, BTreeSet::from([ann_id.to_owned()]));
    let reading = port.read(ROOM, "$list").await.unwrap();
    assert_eq!(reading, ObjectReading::Unproven);
}

mod sending;
