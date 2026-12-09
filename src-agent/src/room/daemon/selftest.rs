//! In-process room-daemon selftests (secure and ultra). A temp session, a scripted model, one
//! user line, one Chief reply. It does not touch the user's home or the network.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::future::BoxFuture;

use crate::room::actor::{ActorMsg, NoBuiltins, RoomConfig, RoomEvent};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};

use super::assemble::RoomSession;

struct Scripted {
    text: String,
}

impl ModelClient for Scripted {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let text = self.text.clone();
        Box::pin(async move {
            ModelReply {
                text,
                ..Default::default()
            }
        })
    }
}

pub fn run_secure_selftest() -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(answer_once())
}

/// The same check for an ultra room of `preset`: its own temp session and temp store, a scripted
/// model, one line in and one Chief line out. CI runs it for every preset under the dev gate.
pub fn run_ultra_selftest(preset: &str) -> Result<(), String> {
    if !crate::room::ultra::entry::is_preset(preset) {
        return Err(format!("unknown preset '{preset}'"));
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(answer_once_ultra(preset))
}

async fn answer_once_ultra(preset: &str) -> Result<(), String> {
    use crate::room::ultra::{layer::RouteInfo, preset_store::PresetStore};
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let root = std::env::temp_dir().join(format!("koma-ultra-selftest-{preset}-{}-{nanos}", std::process::id()));
    let dir = root.join("session");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let store = PresetStore::at(&root.join("ultra"), preset);
    let route = Arc::new(RouteInfo::default());
    let model = Arc::new(Scripted { text: "Hello, I am the Chief.".into() });
    let result = async {
        let mut session = RoomSession::open_ultra(&dir, preset, store, route, model, Arc::new(NoBuiltins), RoomConfig::default())?;
        if session.room.to_actor.send(ActorMsg::User("hi".into())).is_err() {
            return Err("the room was already closed".to_string());
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let answered = loop {
            match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
                Ok(Some(RoomEvent::Chief(text))) if text.contains("Chief") => break true,
                Ok(Some(_)) => continue,
                _ => break false,
            }
        };
        let _ = session.room.to_actor.send(ActorMsg::Shutdown);
        drop(session);
        if answered { Ok(()) } else { Err("the room never answered".to_string()) }
    }
    .await;
    let result = match result {
        Ok(()) if preset == "ultracode" => two_repo_pass(&root).await,
        other => other,
    };
    let _ = std::fs::remove_dir_all(&root);
    result
}

/// The ultracode two-repo pass: a folder that is not a repo with two small repos below it. The room
/// is told the goal in plain words (a draft over both), shows the proposal, and the user's yes fills the slot.
async fn two_repo_pass(root: &std::path::Path) -> Result<(), String> {
    use crate::room::git::RoomGit;
    use crate::room::ultra::{layer::RouteInfo, preset_store::PresetStore};
    let folder = root.join("two-repos");
    let mut git_room = RoomGit::empty(folder.clone(), "selftest".into(), root.join("worktrees"));
    for id in ["alpha", "beta"] {
        let dir = folder.join(id);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@t"], &["config", "user.name", "t"], &["config", "commit.gpgsign", "false"]] {
            run_git(&dir, args)?;
        }
        std::fs::write(dir.join("README.md"), "hi\n").map_err(|e| e.to_string())?;
        run_git(&dir, &["add", "."])?;
        run_git(&dir, &["commit", "-q", "-m", "one"])?;
        git_room = git_room.with_repo(id, dir);
    }
    let dir = root.join("session-two");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let store = PresetStore::at(&root.join("ultra-two"), "ultracode");
    let config = RoomConfig { git: Some(git_room), workspace: Some(folder), ..RoomConfig::default() };
    let model = Arc::new(Scripted { text: "Hello, I am the Chief.".into() });
    let mut session = RoomSession::open_ultra(&dir, "ultracode", store, Arc::new(RouteInfo::default()), model, Arc::new(NoBuiltins), config)?;
    let outcome = async {
        let send = |m: ActorMsg| session.room.to_actor.send(m).map_err(|_| "the room was already closed".to_string());
        send(ActorMsg::GoalDraft { branch: "feat/x".into(), scope: vec!["alpha".into(), "beta".into()] })?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut token = None;
        while token.is_none() {
            match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
                Ok(Some(RoomEvent::GoalProposal(p))) if p.refusal.is_empty() => token = Some(p.token),
                Ok(Some(RoomEvent::GoalProposal(p))) => return Err(format!("the goal was refused: {}", p.refusal)),
                Ok(Some(_)) => continue,
                _ => return Err("no goal proposal for two repos".to_string()),
            }
        }
        send(ActorMsg::SetGoal { token: token.unwrap_or_default(), confirm_default_branch: false })?;
        loop {
            match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
                Ok(Some(RoomEvent::GoalProposalClosed { outcome, .. })) if outcome == "set" => return Ok(()),
                Ok(Some(RoomEvent::GoalProposalClosed { outcome, .. })) => return Err(format!("the goal ended as {outcome}")),
                Ok(Some(_)) => continue,
                _ => return Err("the two-repo goal was never set".to_string()),
            }
        }
    }
    .await;
    let _ = session.room.to_actor.send(ActorMsg::Shutdown);
    drop(session);
    outcome
}

fn run_git(dir: &std::path::Path, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())) }
}

async fn answer_once() -> Result<(), String> {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "koma-secure-selftest-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let model = Arc::new(Scripted {
        text: "Hello, I am the Chief.".into(),
    });
    let mut session = RoomSession::open(&dir, model, Arc::new(NoBuiltins), RoomConfig::default())?;
    if session
        .room
        .to_actor
        .send(ActorMsg::User("hi".into()))
        .is_err()
    {
        let _ = std::fs::remove_dir_all(&dir);
        return Err("the room was already closed".into());
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let answered = loop {
        match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
            Ok(Some(RoomEvent::Chief(text))) if text.contains("Chief") => break true,
            Ok(Some(_)) => continue,
            _ => break false,
        }
    };
    let _ = session.room.to_actor.send(ActorMsg::Shutdown);
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
    if answered {
        Ok(())
    } else {
        Err("the room never answered".into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_ultracode_selftest_includes_the_two_repo_pass_and_every_preset_passes() {
        for preset in ["casual", "ultracode", "security"] {
            super::run_ultra_selftest(preset).unwrap_or_else(|e| panic!("{preset}: {e}"));
        }
    }
}
