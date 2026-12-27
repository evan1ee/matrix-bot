//! Who will read what a turn answers, for the tools that show other people's
//! content.

use super::context::LlmTurnContext;
use crate::application::shared_objects::Audience;

/// The audience of a turn whose messages are kept in the conversation of
/// `thread_room`. Later turns of that conversation read them again, so an
/// answer may only hold what both its reader and that room may see.
pub async fn of_turn(ctx: &LlmTurnContext<'_>, thread_room: &str) -> Audience {
    if !ctx.on_web {
        let answer = Audience::of(ctx.room_id, ctx.is_direct);
        return answer.narrowest(Audience::of(thread_room, ctx.is_direct));
    }
    // Only the signed-in person reads a web answer, whatever room its tools
    // deliver to; but the thread may be one a group carries on.
    let rooms = &ctx.services.rooms;
    let own = rooms.is_own_destination(ctx.owner_id, thread_room).await;
    Audience::Private.narrowest(Audience::of(thread_room, own))
}

#[cfg(test)]
mod tests;
