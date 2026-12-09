//! An ultracode room opened the way `run.rs` opens it (`room_config` then `RoomSession::open_ultra`)
//! records where its git runs. Nothing injects the environment.

use std::sync::Arc;

use futures_util::future::BoxFuture;

use super::super::assemble::RoomSession;
use super::room_config;
use crate::room::actor::NoBuiltins;
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};
use crate::room::ultra::fixtures::*;
use crate::room::ultra::tests::repo;

struct Mute;
impl ModelClient for Mute {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        Box::pin(async { ModelReply::default() })
    }
}

async fn open(tmp: &Tmp, preset: &str, workspace: std::path::PathBuf, room_id: &str) -> (RoomSession, std::path::PathBuf, crate::room::actor::RoomConfig) {
    let dir = tmp.path().join(room_id);
    std::fs::create_dir_all(&dir).unwrap();
    let config = room_config(Some(preset), vec![workspace.clone()], workspace, room_id, "pwdhash0123");
    let kept = config.clone();
    let session = RoomSession::open_ultra(&dir, preset, store(tmp, preset), route(false), Arc::new(Mute), Arc::new(NoBuiltins), config).expect("open");
    (session, dir, kept)
}

#[tokio::test]
async fn an_ultracode_room_opened_from_a_subfolder_records_the_repo_top_level_and_its_ids() {
    let tmp = Tmp::new("run-git");
    let top = repo("run-git");
    let sub = top.join("src");
    let (session, dir, _) = open(&tmp, "ultracode", sub, "abcdef0123456789").await;
    let conn = rusqlite::Connection::open(crate::room::room_db_path(&dir)).unwrap();
    let env = crate::room::ultra::env_of(&conn).expect("env recorded");
    assert_eq!(env.repo.canonicalize().unwrap(), top.canonicalize().unwrap());
    assert_eq!(env.room8, "abcdef01");
    assert_eq!(env.worktrees_dir, crate::model::store::worktrees_dir("pwdhash0123").unwrap());
    // the lifecycle wipe reads the same record
    assert_eq!(crate::room::lifecycle::destroy_git(&crate::room::room_db_path(&dir)).unwrap(), 0);
    drop(session);
}

#[tokio::test]
async fn an_ultracode_room_in_a_plain_folder_opens_and_says_it_needs_a_git_repository() {
    let tmp = Tmp::new("run-nogit");
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let (session, dir, config) = open(&tmp, "ultracode", plain, "abcdef0123456789").await;
    assert!(config.git.is_none());
    let conn = rusqlite::Connection::open(crate::room::room_db_path(&dir)).unwrap();
    assert!(crate::room::ultra::env_of(&conn).is_none());
    let coordinator = crate::room::work::Coordinator::new(
        crate::room::work::WorkStore::open(&crate::room::room_db_path(&dir)).unwrap(),
        Arc::new(crate::room::shelf::Shelf::open(&crate::room::room_db_path(&dir)).unwrap()),
        Arc::clone(&session.registry),
    );
    let said = coordinator.land_prompt().unwrap_err();
    assert!(said.contains("not a git repository") && said.contains("Open koma inside"), "{said}");
    assert!(!said.contains("bind") && !said.contains("reconnect"), "{said}");
}

#[tokio::test]
async fn a_repo_with_nothing_integrated_says_nothing_is_integrated_not_a_repo_error() {
    let tmp = Tmp::new("run-land");
    let top = repo("run-land");
    let (session, dir, config) = open(&tmp, "ultracode", top, "abcdef0123456789").await;
    let coordinator = crate::room::work::Coordinator::new(
        crate::room::work::WorkStore::open(&crate::room::room_db_path(&dir)).unwrap(),
        Arc::new(crate::room::shelf::Shelf::open(&crate::room::room_db_path(&dir)).unwrap()),
        Arc::clone(&session.registry),
    )
    .with_policy(crate::room::policy::resolve(&session.registry.current().preset.workflow).unwrap())
    .with_git_env(config.git);
    let said = coordinator.land_prompt().unwrap_err();
    assert!(said.starts_with("Nothing is integrated yet"), "{said}");
}

#[tokio::test]
async fn a_reopen_keeps_the_first_recorded_repo_and_one_without_git_still_finds_it() {
    let tmp = Tmp::new("run-keep");
    let first = repo("run-keep-a");
    let (session, dir, config) = open(&tmp, "ultracode", first.clone(), "abcdef0123456789").await;
    let recorded = config.git.clone().expect("env");
    drop(session);
    let coordinator = |env: Option<crate::room::git::GitEnv>| {
        let registry = Arc::new(crate::room::registry::RegistryHandle::embedded_preset("ultracode").unwrap());
        crate::room::work::Coordinator::new(
            crate::room::work::WorkStore::open(&crate::room::room_db_path(&dir)).unwrap(),
            Arc::new(crate::room::shelf::Shelf::open(&crate::room::room_db_path(&dir)).unwrap()),
            Arc::clone(&registry),
        )
        .with_policy(crate::room::policy::resolve(&registry.current().preset.workflow).unwrap())
        .with_git_env(env)
    };
    // Another top level on a later open: the room keeps the first, so its worktrees and branches stay wipeable.
    let other = crate::room::git::GitEnv { repo: repo("run-keep-b"), ..recorded.clone() };
    assert_eq!(coordinator(Some(other)).git_env(), Some(&recorded));
    // A later open that could not read git still finds where the work is.
    assert_eq!(coordinator(None).git_env(), Some(&recorded));
    let conn = rusqlite::Connection::open(crate::room::room_db_path(&dir)).unwrap();
    assert_eq!(crate::room::ultra::env_of(&conn), Some(recorded));
}
