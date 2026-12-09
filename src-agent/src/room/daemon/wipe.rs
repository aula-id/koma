//! The room daemon's half of the `/clear` wipe (design §8.12 steps 1-3). The coding daemon does
//! the rest (`RetireUltra`), because a daemon cannot delete the directory it is running in.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::room::actor::ActorMsg;
use crate::room::lifecycle::{self, TokenBook, WipeSummary};
use crate::room::wire::RoomServer;

/// What the wipe frames act on.
pub struct Wiper {
    session_dir: PathBuf,
    preset: String,
    room_id: String,
    /// `<bucket>/<parent>`: where `ultra.toml` lives. `None` when the parent is not known.
    parent_dir: Option<PathBuf>,
    tokens: TokenBook,
    next: Mutex<Option<String>>,
    to_actor: UnboundedSender<ActorMsg>,
}

impl Wiper {
    pub fn new(session_dir: PathBuf, preset: &str, room_id: &str, parent_dir: Option<PathBuf>, to_actor: UnboundedSender<ActorMsg>) -> Self {
        Self {
            session_dir,
            preset: preset.to_string(),
            room_id: room_id.to_string(),
            parent_dir,
            tokens: TokenBook::default(),
            next: Mutex::new(None),
            to_actor,
        }
    }

    /// `WipePreview`: read what would be lost and hand out the token.
    pub fn preview(&self, next: Option<String>) -> RoomServer {
        *self.next.lock().unwrap_or_else(|e| e.into_inner()) = next;
        let summary = lifecycle::summarize(&crate::room::room_db_path(&self.session_dir));
        summary_frame(self.tokens.mint(), summary)
    }

    /// `Wipe{token}`: steps 1-3. On success the daemon has stopped its lanes and removed its git work;
    /// the caller writes `WipeDone` and sets `shutting_down`. A refusal is a notice and nothing changed.
    pub async fn execute(&self, token: &str) -> Result<RoomServer, String> {
        if !self.tokens.redeem(token) {
            return Err("That confirmation expired. Type /clear again.".into());
        }
        let next = self.next.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // 1. the marker, in the parent dir, before anything is destroyed
        if let Some(parent) = &self.parent_dir {
            lifecycle::mark_wiping(parent, &self.preset, &self.room_id, next.as_deref())?;
        }
        // 2. stop admission, end every lane, stop the clerk: the actor drops them all when it ends
        let _ = self.to_actor.send(ActorMsg::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(10), self.to_actor.closed()).await;
        // 3. the git work, under the repo lock
        let db = crate::room::room_db_path(&self.session_dir);
        tokio::task::spawn_blocking(move || lifecycle::destroy_git(&db))
            .await
            .map_err(|_| "the wipe was interrupted".to_string())??;
        Ok(RoomServer::WipeDone { token: token.to_string() })
    }

    pub fn finish(&self, shutting_down: &Arc<AtomicBool>) {
        shutting_down.store(true, Ordering::Relaxed);
    }
}

pub fn summary_frame(token: String, s: WipeSummary) -> RoomServer {
    RoomServer::WipeSummary {
        token,
        lanes_running: s.lanes_running,
        tasks_unmerged: s.tasks_unmerged,
        files_changed: s.files_changed,
        integration_ahead: s.integration_ahead,
        shelf_items: s.shelf_items,
        lanes: s.lanes,
        empty: s.is_empty(),
        worktrees: s.worktrees,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_expired_or_unknown_confirmation_tells_the_user_to_type_clear_again() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let wiper = Wiper::new(std::env::temp_dir().join("koma-wipe-expired-test"), "casual", "room", None, tx);
        let err = wiper.execute("not-a-token").await.expect_err("an unknown token is refused");
        assert_eq!(err, "That confirmation expired. Type /clear again.");
        assert!(!err.contains("preset"));
    }
}
