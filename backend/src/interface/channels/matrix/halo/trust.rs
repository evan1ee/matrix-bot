//! Whether the sender of an event is proven, as Halo decides it. Without this
//! a homeserver could write somebody else's expenses.

use std::collections::BTreeSet;
use std::pin::pin;

use futures_util::{FutureExt, StreamExt};
use matrix_sdk::deserialized_responses::{EncryptionInfo, VerificationLevel, VerificationState};
use matrix_sdk::ruma::OwnedUserId;
use matrix_sdk::{EncryptionState, Room};
use matrix_sdk_crypto::IdentityState;

/// Whether an event that says it is from `sender` counts. `encryption` is
/// `None` for an event that was not encrypted, and `changed` holds the members
/// whose identity changed without anybody accepting the new one.
pub(super) fn counts(
    encryption: Option<&EncryptionInfo>,
    room: &EncryptionState,
    sender: &str,
    changed: &BTreeSet<OwnedUserId>,
) -> bool {
    let Some(info) = encryption else {
        // In an encrypted room, or one that may be, anybody could have put it there.
        return matches!(room, EncryptionState::NotEncrypted);
    };
    let signed_by_its_owner = matches!(
        info.verification_state,
        VerificationState::Verified
            | VerificationState::Unverified(VerificationLevel::UnverifiedIdentity)
    );
    signed_by_its_owner && info.sender == sender && !changed.iter().any(|person| person == sender)
}

/// The members whose identity is not the one the bot first saw. A changed
/// identity may be a new phone, or a homeserver posing as them.
pub(super) async fn changed_identities(room: &Room) -> matrix_sdk::Result<BTreeSet<OwnedUserId>> {
    let changes = pin!(room.subscribe_to_identity_status_changes().await?);
    // The stream starts with the state now, without waiting; silence means that
    // there is nothing to report.
    let now = changes.into_future().map(|(first, _)| first).now_or_never();
    Ok(now
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter(|change| {
            matches!(
                change.changed_to,
                IdentityState::PinViolation | IdentityState::VerificationViolation
            )
        })
        .map(|change| change.user_id)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::deserialized_responses::{AlgorithmInfo, DeviceLinkProblem};

    const ANN: &str = "@ann:x.org";

    fn encrypted(verification_state: VerificationState) -> EncryptionInfo {
        EncryptionInfo {
            sender: OwnedUserId::try_from(ANN).unwrap(),
            sender_device: None,
            forwarder: None,
            algorithm_info: AlgorithmInfo::OlmV1Curve25519AesSha2 {
                curve25519_public_key_base64: String::new(),
            },
            verification_state,
        }
    }

    fn from_ann(state: VerificationState) -> bool {
        let info = encrypted(state);
        counts(
            Some(&info),
            &EncryptionState::Encrypted,
            ANN,
            &BTreeSet::new(),
        )
    }

    // Spec §6.3, row by row.

    #[test]
    fn a_device_its_sender_signed_counts() {
        assert!(from_ann(VerificationState::Verified));
        assert!(from_ann(VerificationState::Unverified(
            VerificationLevel::UnverifiedIdentity
        )));
    }

    #[test]
    fn any_doubt_about_the_device_does_not_count() {
        for level in [
            VerificationLevel::UnsignedDevice,
            VerificationLevel::None(DeviceLinkProblem::MissingDevice),
            // A key from a backup.
            VerificationLevel::None(DeviceLinkProblem::InsecureSource),
            VerificationLevel::MismatchedSender,
            VerificationLevel::VerificationViolation,
        ] {
            assert!(
                !from_ann(VerificationState::Unverified(level.clone())),
                "{level:?}"
            );
        }
    }

    #[test]
    fn an_event_encrypted_by_somebody_else_does_not_count() {
        let info = encrypted(VerificationState::Verified);
        let room = EncryptionState::Encrypted;
        assert!(!counts(Some(&info), &room, "@bob:x.org", &BTreeSet::new()));
    }

    #[test]
    fn a_changed_identity_does_not_count_until_accepted() {
        let info = encrypted(VerificationState::Verified);
        let changed = |id: &str| BTreeSet::from([OwnedUserId::try_from(id).unwrap()]);
        let room = EncryptionState::Encrypted;
        assert!(!counts(Some(&info), &room, ANN, &changed(ANN)));
        assert!(counts(Some(&info), &room, ANN, &changed("@bob:x.org")));
    }

    #[test]
    fn an_unencrypted_event_counts_only_where_nothing_is_encrypted() {
        let plain = |room| counts(None, &room, ANN, &BTreeSet::new());
        assert!(plain(EncryptionState::NotEncrypted));
        assert!(!plain(EncryptionState::Encrypted));
        assert!(!plain(EncryptionState::Unknown));
    }
}
