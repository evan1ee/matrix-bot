//! Where an answer will be read, which decides what it may contain.

use crate::domain::channels::ConversationAddress;

/// Who will see an answer. The default shows nothing, so a caller that forgets
/// to say exposes less, not more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Audience {
    /// People who may not see any shared object, or nobody knows who.
    #[default]
    Nobody,
    /// Only the account's owner.
    Private,
    /// Everyone in a Matrix room. It may still be the owner's private chat with
    /// the bot; only the live member list can tell.
    MatrixRoom(String),
}

/// The conversation of an MCP client, which only its token's owner reads.
const MCP: &str = "mcp";

impl Audience {
    /// The audience of a conversation in its storage form. `direct` says that
    /// the message arrived in a one-to-one chat; it is not believed for Matrix.
    pub fn of(conversation: &str, direct: bool) -> Self {
        // Not `parse_storage`: it does not know room ids without a server part.
        if conversation.starts_with('!') {
            return Self::MatrixRoom(conversation.to_owned());
        }
        match ConversationAddress::parse_storage(conversation) {
            Ok(ConversationAddress::Web) => Self::Private,
            Ok(_) if direct => Self::Private,
            Err(_) if conversation == MCP => Self::Private,
            _ => Self::Nobody,
        }
    }

    /// What may be shown when an answer is read in both places.
    pub fn narrowest(self, other: Self) -> Self {
        match (self, other) {
            (Self::Private, other) | (other, Self::Private) => other,
            (Self::MatrixRoom(a), Self::MatrixRoom(b)) if a == b => Self::MatrixRoom(a),
            _ => Self::Nobody,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str) -> Audience {
        Audience::MatrixRoom(id.to_owned())
    }

    #[test]
    fn a_conversation_decides_its_audience() {
        for direct in [false, true] {
            assert_eq!(Audience::of("web", direct), Audience::Private);
            assert_eq!(Audience::of("mcp", direct), Audience::Private);
            assert_eq!(Audience::of("!a:x.org", direct), room("!a:x.org"));
            assert_eq!(Audience::of("!no-server", direct), room("!no-server"));
            for unknown in ["", "slack:1", "discord:", "agent"] {
                assert_eq!(Audience::of(unknown, direct), Audience::Nobody);
            }
        }
        for other in ["discord:12", "telegram:-100", "email:a@x.org"] {
            assert_eq!(Audience::of(other, true), Audience::Private);
            assert_eq!(Audience::of(other, false), Audience::Nobody);
        }
    }

    #[test]
    fn the_narrower_audience_wins_in_either_order() {
        let all = [Audience::Nobody, Audience::Private, room("!a:x")];
        for a in &all {
            assert_eq!(a.clone().narrowest(a.clone()), *a);
            for b in &all {
                let both = a.clone().narrowest(b.clone());
                assert_eq!(both, b.clone().narrowest(a.clone()));
            }
        }
        assert_eq!(Audience::Private.narrowest(room("!a:x")), room("!a:x"));
        assert_eq!(room("!a:x").narrowest(Audience::Nobody), Audience::Nobody);
        assert_eq!(room("!a:x").narrowest(room("!b:x")), Audience::Nobody);
        assert_eq!(Audience::default(), Audience::Nobody);
    }
}
