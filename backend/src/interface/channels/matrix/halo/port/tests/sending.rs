//! Sending changes, against the SDK's mock homeserver.

use matrix_sdk::ruma::serde::Raw;

use super::*;
use crate::domain::shared_objects::{item_to_add, Write};

fn adding(op_id: &str, text: &str) -> OutgoingOperation {
    let item = item_to_add("new".into(), text, None).unwrap();
    OutgoingOperation {
        root_event_id: "$list".into(),
        op_id: op_id.into(),
        requested_by: Some(person(ANN)),
        write: Write::AddItem(item),
    }
}

/// `event`, as if `sender` had sent it.
fn sent_by(sender: &str, event: Raw<AnyTimelineEvent>) -> Raw<AnyTimelineEvent> {
    let mut event: Value = serde_json::from_str(event.json().get()).unwrap();
    event["sender"] = json!(sender);
    Raw::new(&event).unwrap().cast_unchecked()
}

/// The path of every attempt to send that reached the server.
async fn sent_paths(server: &MatrixMockServer) -> Vec<String> {
    let requests = server.server().received_requests().await.unwrap();
    let paths = requests.iter().map(|request| request.url.path().to_owned());
    paths.filter(|path| path.contains("/send/")).collect()
}

#[tokio::test]
async fn a_second_attempt_is_the_same_message() {
    let room = room_with(&[], false).await;
    let failing = room.server.mock_room_send().error500();
    failing.up_to_n_times(1).mount().await;
    let send = room.server.mock_room_send();
    send.ok(owned_event_id!("$sent")).mount().await;

    let operation = adding("op1", "Eggs");
    let lost = room.port.send(ROOM, &operation).await.unwrap_err();
    assert!(matches!(lost, PortError::Failed(_)), "{lost:?}");
    let sent = room.port.send(ROOM, &operation).await.unwrap();
    assert_eq!(sent, "$sent");

    let paths = sent_paths(&room.server).await;
    assert_eq!(paths.len(), 2, "one request for each attempt: {paths:?}");
    assert_eq!(paths[0], paths[1]);
    let end = "/send/one.mbm.halo.interactive.update/op1";
    assert!(paths[0].ends_with(end), "{paths:?}");
}

#[tokio::test]
async fn a_refusal_is_told_from_a_failure() {
    let room = room_with(&[], false).await;
    let forbidden = json!({ "errcode": "M_FORBIDDEN", "error": "no" });
    let forbidden = ResponseTemplate::new(403).set_body_json(forbidden);
    let send = room.server.mock_room_send();
    send.respond_with(forbidden).mount().await;
    let refused = room.port.send(ROOM, &adding("op1", "Eggs")).await;
    assert!(matches!(refused, Err(PortError::Refused(_))));
    assert_eq!(sent_paths(&room.server).await.len(), 1);

    let long = format!("a{}", "\u{301}".repeat(40)).repeat(200);
    let refused = room.port.send(ROOM, &adding("op2", &long)).await;
    assert!(matches!(refused, Err(PortError::Refused(_))));
    let refused = room.port.send("!other:x.org", &adding("op3", "Eggs")).await;
    assert!(matches!(refused, Err(PortError::Refused(_))));
    assert_eq!(sent_paths(&room.server).await.len(), 1);
}

#[tokio::test]
async fn the_bot_counts_without_encryption_or_with_a_signed_device() {
    let plain = room_with(&[], false).await;
    let bot = plain.port.client().unwrap().user_id().unwrap().to_owned();
    let writes_as = plain.port.writes_as(ROOM).await.unwrap();
    assert_eq!(writes_as, Some(person(bot.as_str())));
    assert_eq!(plain.port.writes_as("!other:x.org").await.unwrap(), None);

    // The device of this client was never signed.
    let encrypted = room_with(&[], true).await;
    assert_eq!(encrypted.port.writes_as(ROOM).await.unwrap(), None);

    // The server does not say whether the room is encrypted.
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let room = JoinedRoomBuilder::new(room_id!("!room:x.org"));
    server.sync_room(&client, room).await;
    let (port, _published) = publish(client);
    assert_eq!(port.writes_as(ROOM).await.unwrap(), None);
}

#[tokio::test]
async fn only_the_bots_own_change_is_found() {
    let room = room_with(&[], false).await;
    let bot = room.port.client().unwrap().user_id().unwrap().to_owned();
    // Ann's `op1` is a copy; what she sent encrypted is not the bot's.
    let changes = vec![
        add_item(1),
        sent_by(bot.as_str(), add_item(2)),
        unreadable("$a"),
    ];
    serve_changes(&room.server, changes).await;
    let find = |op_id: &'static str| room.port.find_operation(ROOM, "$list", op_id);
    assert_eq!(find("op2").await.unwrap().as_deref(), Some("$add2"));
    assert_eq!(find("op1").await.unwrap(), None);

    let room = room_with(&[], false).await;
    let own = sent_by(bot.as_str(), unreadable("$b"));
    serve_changes(&room.server, vec![own]).await;
    let unsure = room.port.find_operation(ROOM, "$list", "op1").await;
    assert!(matches!(unsure, Err(PortError::Failed(_))));
}

/// The whole way in an encrypted room: what the bot sends is encrypted, and
/// counts by the same rules Halo has.
#[tokio::test]
async fn an_encrypted_change_of_the_bot_counts() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let bot_id = user_id!("@bot:x.org");
    let room_id = room_id!("!room:x.org");
    let bot = server.client_builder_for_crypto_end_to_end(bot_id, device_id!("BOT"));
    let bot = bot.build().await;
    server.mock_sync().ok_and_run(&bot, |_| {}).await;

    let factory = EventFactory::new().room(room_id).sender(bot_id);
    let members = vec![factory.member(bot_id).into_raw()];
    server.mock_get_members().ok(members).mount().await;
    let room = JoinedRoomBuilder::new(room_id)
        .add_state_event(factory.room_encryption())
        .add_state_event(member(bot_id.as_str(), "join"));
    server.sync_room(&bot, room).await;
    let (port, _published) = publish(bot.clone());
    assert_eq!(port.writes_as(ROOM).await.unwrap(), None);

    let encryption = bot.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    for _ in 0..2 {
        let sync = server.mock_sync();
        sync.ok_and_run(&bot, |builder| {
            builder.add_change_device(bot_id);
        })
        .await;
    }
    let writes_as = port.writes_as(ROOM).await.unwrap();
    assert_eq!(writes_as, Some(person(bot_id.as_str())));

    let send = server.mock_room_send();
    let (root, send) = send.ok_with_capture(owned_event_id!("$list"), bot_id);
    send.mock_once().mount().await;
    let bots_room = bot.get_room(room_id).unwrap();
    let sending = bots_room.send_raw("m.room.message", list_content()).await;
    sending.unwrap();
    let send = server.mock_room_send();
    let (change, send) = send.ok_with_capture(owned_event_id!("$change"), bot_id);
    send.mock_once().mount().await;
    port.send(ROOM, &adding("op1", "Eggs")).await.unwrap();

    let change = change.await.unwrap();
    let json: Value = serde_json::from_str(change.json().get()).unwrap();
    assert!(json["content"]["ciphertext"].is_string());
    assert!(!json.to_string().contains("Eggs"));
    // Where the server needs it to list the changes of an object.
    assert_eq!(json["content"]["m.relates_to"]["event_id"], "$list");

    serve_event(&server, root.await.unwrap().cast_unchecked()).await;
    serve_changes(&server, vec![change.cast_unchecked()]).await;
    let reading = port.read(ROOM, "$list").await.unwrap();
    assert_eq!(list_items(reading), (1, true));
    let found = port.find_operation(ROOM, "$list", "op1").await.unwrap();
    assert_eq!(found.as_deref(), Some("$change"));
}
