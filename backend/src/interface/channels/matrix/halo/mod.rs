//! What Halo, the owner's Matrix client, puts in a room beside plain messages.

#[cfg(test)]
mod bot_operations;
#[cfg(test)]
mod conformance;
pub mod index;
mod port;
mod trust;
mod wire;

pub use port::MatrixSharedRooms;
pub use wire::{decode, encode, read_object, root_kind, Decoded, RawEvent, UPDATE_EVENT_TYPE};

/// The content key of an Interactive Message: a list, ledger, card, …
const OBJECT_KEY: &str = "one.mbm.halo.interactive";
/// The content key of the notice beside an awarded badge.
const BADGE_KEY: &str = "one.mbm.halo.badge.notify";

/// Whether Halo generated the text of this event. The typed message content
/// drops unknown fields, so this reads the raw (decrypted) event.
pub(crate) fn is_halo_object(event_json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(event_json).is_ok_and(|event| {
        [OBJECT_KEY, BADGE_KEY]
            .iter()
            .any(|key| event["content"].get(key).is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST_ROOT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../contracts/channels/matrix_halo_list_root.json"
    ));
    /// The message Halo sends beside a badge it awards.
    const BADGE_NOTICE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../contracts/channels/matrix_halo_badge_notice.json"
    ));
    const TEXT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../contracts/channels/matrix_text_event.json"
    ));

    #[test]
    fn a_halo_object_is_recognised_from_the_raw_event() {
        assert!(is_halo_object(LIST_ROOT));
        assert!(!is_halo_object(TEXT));
        assert!(!is_halo_object("not json"));
    }

    #[test]
    fn a_halo_badge_notice_is_no_message_to_the_bot() {
        assert!(is_halo_object(BADGE_NOTICE));
        assert_eq!(root_kind(BADGE_NOTICE), None);
    }

    /// Only the keys that mark generated text count: matching every Halo key
    /// would silence the bot if Halo ever adds a harmless one to a message.
    #[test]
    fn another_halo_key_does_not_hide_a_message() {
        assert!(!is_halo_object(
            r#"{"content":{"msgtype":"m.text","body":"hi","one.mbm.halo.theme":{}}}"#
        ));
    }
}
