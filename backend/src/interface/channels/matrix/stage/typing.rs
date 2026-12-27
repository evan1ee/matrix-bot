//! The "typing…" notice a room shows while the bot works on an answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use matrix_sdk::Room;
use tokio::task::JoinHandle;

/// A background task that keeps the Matrix room typing notification alive
/// by continuously pulsing `room.typing_notice(true)` until stopped.
pub struct TypingGuard {
    active: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    room: Room,
}

impl TypingGuard {
    /// Spawns a background heartbeat pulsing `typing_notice(true)` every 3 seconds.
    pub fn start(room: Room) -> Self {
        let active = Arc::new(AtomicBool::new(true));
        let active_clone = active.clone();
        let room_clone = room.clone();

        let handle = tokio::spawn(async move {
            let _ = room_clone.typing_notice(true).await;

            while active_clone.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_secs(3)).await;
                if !active_clone.load(Ordering::Relaxed) {
                    break;
                }
                let _ = room_clone.typing_notice(true).await;
            }
        });

        Self {
            active,
            handle: Some(handle),
            room,
        }
    }

    /// Stops the typing heartbeat and clears the typing notice in the room.
    pub async fn stop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        let _ = self.room.typing_notice(false).await;
    }
}

impl Drop for TypingGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        let room = self.room.clone();
        tokio::spawn(async move {
            let _ = room.typing_notice(false).await;
        });
    }
}
