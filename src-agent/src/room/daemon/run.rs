//! `koma --daemon --kind secure` and `--kind ultra --preset <p>`: the room process.
//!
//! It takes the same session id, lock, cwd, and Main-route credentials as the
//! coding daemon, binds `run/<id>.sock`, and runs the room until a signal. It
//! does not enter the coding loop.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use tokio::sync::mpsc::unbounded_channel;

use super::assemble::RoomSession;
use super::models::ModelBook;
use super::selftest::run_secure_selftest;
use crate::app::resolve::resolve_role;
use crate::app::runtime::{
    build_client, build_startup, build_tool_ctx, install_daemon_session, install_daemon_signals,
    shutdown_runtime,
};
use crate::ipc::proto::SessionStatus;
use crate::model::app_config::ModelRole;
use crate::room::actor::{ActorMsg, BuiltinHost, RoomConfig};
use crate::room::daemon::builtins::CtxBuiltins;
use crate::room::daemon::model_client::ProviderModelClient;

pub fn run_secure_daemon(opts: crate::cli::Opts) -> Result<()> {
    run_room_daemon(opts, None)
}

/// `koma --daemon --kind ultra --preset <p>`: the ultra room process (design §7.9).
pub fn run_ultra_daemon(opts: crate::cli::Opts) -> Result<()> {
    let preset = opts.preset.clone().filter(|p| crate::room::ultra::entry::is_preset(p)).ok_or_else(|| {
        anyhow::anyhow!("`koma --daemon --kind ultra` requires `--preset casual|ultracode|security`")
    })?;
    run_room_daemon(opts, Some(preset))
}

fn run_room_daemon(opts: crate::cli::Opts, preset: Option<String>) -> Result<()> {
    if opts.daemon_selftest {
        let (name, result) = match &preset {
            None => ("secure-daemon-selftest", run_secure_selftest()),
            Some(p) => ("ultra-daemon-selftest", super::selftest::run_ultra_selftest(p)),
        };
        match result {
            Ok(()) => {
                match &preset {
                    Some(p) => println!("koma {name}: OK ({p})"),
                    None => println!("koma {name}: OK"),
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("koma {name}: FAIL: {e}");
                std::process::exit(1);
            }
        }
    }

    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let session_id = opts.session.clone().ok_or_else(|| {
        anyhow::anyhow!("`koma --daemon --kind {}` requires `--session <id>`", if preset.is_some() { "ultra" } else { "secure" })
    })?;

    let (rt, handle, mut state, mut client) = build_startup(&opts)?;
    install_daemon_session(&mut state, &mut client, &handle, &session_id);

    let opened = state
        .rest
        .fg()
        .session
        .as_ref()
        .map(|s| (s.path.clone(), s.settings.clone()));
    let Some((session_dir, settings)) = opened else {
        let status = state.rest.fg().status.clone();
        shutdown_runtime(&mut state, rt);
        bail!("room daemon: session did not open ({status})");
    };

    // The room is its own session beside the chat it was opened from. It uses that chat's settings,
    // so the model picked there is the one the room starts with.
    let usage_pwd_hash = state.rest.fg().session.as_ref().map(|s| s.pwd_hash.clone()).unwrap_or_default();
    let settings = inherited_settings(&usage_pwd_hash, &session_id).unwrap_or(settings);
    if let Ok(Some(row)) = crate::model::session_registry::get(&session_id) {
        if row.name.trim().is_empty() {
            let name = match &preset {
                Some(p) => format!("ultra · {}", display_of(p)),
                None => "secure room".to_string(),
            };
            let _ = crate::model::session_registry::set_name(&session_id, &name);
        }
    }

    let route =
        resolve_role(&state.rest.config, &settings, ModelRole::Main).filter(|r| r.is_usable());
    let Some(route) = route else {
        shutdown_runtime(&mut state, rt);
        bail!("room daemon: this session has no usable Main route");
    };
    // An ultra room never runs a lane on ClaudeAI (Plan): with the chat on Plan and nothing else
    // configured, it does not open.
    let ultra_route = preset.as_ref().map(|_| {
        Arc::new(crate::room::ultra::layer::RouteInfo::from_config(
            &state.rest.config,
            &settings,
            crate::service::claude_sub::main_is_plan(&state.rest.config, &settings),
        ))
    });
    if let Some(route) = &ultra_route {
        if let Err(refusal) = route.default_route() {
            shutdown_runtime(&mut state, rt);
            bail!("{refusal}");
        }
    }
    let client = match client {
        Some(c) => c,
        None => build_client(),
    };

    let context_window =
        (settings.context_window_limit > 0).then_some(settings.context_window_limit);
    let model = Arc::new(
        ProviderModelClient::new(
            client,
            route,
            state.rest.config.clone(),
            settings.clone(),
            settings.max_output_tokens,
            context_window,
        )
        .with_usage(session_id.clone(), usage_pwd_hash.clone()),
    );
    let idx = state.rest.foreground;
    let mut tool_ctx = build_tool_ctx(&state, idx);
    // The room reads the same skill folders the chat does; each role sees its own `skills_allow` of them.
    tool_ctx.skill_registry = Some(crate::model::skill::SkillRegistry::load(
        Some(&tool_ctx.workspace),
        &state.rest.config.extra_skill_roots,
    ));
    tool_ctx.active_skill_names = None;
    // The proof check may read only where the lanes may work.
    let mut oracle_roots = tool_ctx.workspaces.clone();
    if !tool_ctx.workspace.as_os_str().is_empty() && !oracle_roots.contains(&tool_ctx.workspace) {
        oracle_roots.push(tool_ctx.workspace.clone());
    }
    let tool_ctx_workspace = tool_ctx.workspace.clone();
    let builtins: Arc<dyn BuiltinHost> = Arc::new(CtxBuiltins::from_ctx(tool_ctx));
    let parent_id = std::env::var("KOMA_ROOM_PARENT").ok().filter(|p| !p.is_empty() && *p != session_id);

    let shutting_down = install_daemon_signals(&handle);
    let pid_path = crate::model::store::daemon_pid_path(&session_id).ok();
    if pid_path.is_some() {
        let _ = crate::model::store::write_daemon_pid(&session_id);
    }

    let probe = session_status(&state, &session_id, preset.as_deref());
    let sock_path = crate::model::store::daemon_sock_path(&session_id)?;
    let (session, serve) = {
        let _enter = handle.enter();
        let config = room_config(preset.as_deref(), oracle_roots, tool_ctx_workspace, &session_id, &usage_pwd_hash);
        // The chief's propose tools plug in once the model book exists (an ultra room only).
        let proposer_slot = config.proposer.clone();
        let opened = match (&preset, &ultra_route) {
            (Some(p), Some(route)) => crate::room::ultra::preset_store::PresetStore::new(p)
                .map_err(|e| e.to_string())
                .and_then(|store| RoomSession::open_ultra(&session_dir, p, store, Arc::clone(route), model, builtins, config)),
            _ => {
                // The shipping secure room: the template and the session overlay, as before.
                let template = crate::room::registry::template_dir();
                RoomSession::open_with_template(&session_dir, model, builtins, config, template)
            }
        };
        let session = match opened {
            Ok(session) => session,
            Err(e) => {
                drop(_enter);
                shutdown_runtime(&mut state, rt);
                if let Some(path) = &pid_path {
                    let _ = std::fs::remove_file(path);
                }
                return Err(anyhow::anyhow!(e));
            }
        };
        let listener = match crate::ipc::server::bind(&sock_path) {
            Ok(listener) => listener,
            Err(e) => {
                drop(_enter);
                shutdown_runtime(&mut state, rt);
                if let Some(path) = &pid_path {
                    let _ = std::fs::remove_file(path);
                }
                return Err(e.into());
            }
        };
        let mut session = session;
        let (dummy_tx, dummy_rx) = unbounded_channel();
        drop(dummy_tx);
        let events = std::mem::replace(&mut session.room.events, dummy_rx);
        let to_actor = session.room.to_actor.clone();
        let stage = Arc::new(super::stage::Staging::new(&session_dir));
        let serve = if let Some(p) = &preset {
            let book = match ModelBook::ultra_with_proposer(&state.rest.config, &settings, Arc::clone(&session.registry), &proposer_slot) {
                Ok(book) => book,
                Err(e) => {
                    drop(_enter);
                    shutdown_runtime(&mut state, rt);
                    return Err(anyhow::anyhow!(e));
                }
            };
            // The remembered preset and the room's own record, written only now that the open worked.
            let parent_dir = parent_id.as_ref().and_then(|parent| crate::model::store::session_dir(&usage_pwd_hash, parent).ok());
            let _ = crate::room::ultra::entry::write_room_meta(&crate::room::room_db_path(&session_dir), p, parent_id.as_deref().unwrap_or(""));
            if let Some(dir) = &parent_dir {
                if let Err(e) = crate::room::ultra::entry::write_mark(dir, p, &session_id) {
                    eprintln!("room daemon: could not remember the preset: {e}");
                }
            }
            let wiper = Arc::new(super::wipe::Wiper::new(session_dir.clone(), p, &session_id, parent_dir, to_actor.clone()));
            tokio::spawn(super::serve::run_ultra(listener, to_actor, events, probe, Arc::clone(&shutting_down), book, stage, wiper))
        } else {
            let book = Arc::new(ModelBook::new(
                &state.rest.config,
                &settings,
                Arc::clone(&session.registry),
                crate::room::registry::overlay_dir_for(&session_dir),
            ));
            tokio::spawn(super::serve::run(listener, to_actor, events, probe, Arc::clone(&shutting_down), book, stage))
        };
        (session, serve)
    };
    while !shutting_down.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
    }
    serve.abort();
    let _ = session.room.to_actor.send(ActorMsg::Shutdown);
    drop(session);

    shutdown_runtime(&mut state, rt);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&sock_path);
    if let Some(path) = pid_path {
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

/// The room's config. A preset whose git runs in the daemon (ultracode) is told where: the repo the
/// workspace sits in (the top level, as the folder may be a subfolder of it), the first 8 characters of
/// the room id, and the chat's worktrees folder. Outside a git repository the room still opens, with
/// the repos found below the folder or none; `put_plan` and `/land` then say plainly that ultracode needs one.
pub(super) fn room_config(
    preset: Option<&str>,
    oracle_roots: Vec<std::path::PathBuf>,
    workspace: std::path::PathBuf,
    room_id: &str,
    pwd_hash: &str,
) -> RoomConfig {
    let git = preset.filter(|p| daemon_git(p)).and_then(|_| room_git(&workspace, room_id, pwd_hash));
    RoomConfig { oracle_roots, workspace: Some(workspace), git, ..RoomConfig::default() }
}

/// Whether the preset's manifest runs git in the daemon (`host.git = "daemon"`).
fn daemon_git(preset: &str) -> bool {
    let tree = crate::room::registry::source::embedded_tree(preset);
    !tree.is_empty()
        && crate::room::registry::load::build_base(preset, &tree).is_ok_and(|reg| reg.preset.host.git == "daemon")
}

/// Where the room's git runs. Always `Some` for an ultracode room (`None` only when the worktrees folder
/// cannot be made), even with no repo in it: the room then says so when a plan or a land needs one.
/// Opened inside a repo the room has the one repo `.` (the top level, as the folder may be a subfolder of
/// it); otherwise the repos below the folder, up to two levels down.
fn room_git(workspace: &std::path::Path, room_id: &str, pwd_hash: &str) -> Option<crate::room::git::RoomGit> {
    // The room session's bucket, pinned where the room was first created from the chat's folder, so the
    // worktrees sit beside the chat's.
    let pwd_hash = if pwd_hash.is_empty() { crate::model::store::pwd_hash(workspace) } else { pwd_hash.to_string() };
    let worktrees_dir = match crate::model::store::worktrees_dir(&pwd_hash) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("room daemon: no worktrees folder for this repository: {e}");
            return None;
        }
    };
    let room8: String = room_id.chars().take(8).collect();
    // Any failure to read git goes to the start log, so "no repository" is never the only clue when the folder is one.
    let top = match crate::gitx::run_ok(workspace, &["rev-parse", "--show-toplevel"]) {
        Ok(top) if !top.trim().is_empty() => Some(top.trim().to_string()),
        Ok(_) => None,
        Err(e) => {
            if crate::gitx::is_repo(workspace) {
                eprintln!("room daemon: could not read the repository at {}: {e}", workspace.display());
            }
            None
        }
    };
    let mut room = crate::room::git::RoomGit::empty(workspace.to_path_buf(), room8, worktrees_dir);
    if let Some(top) = top {
        return Some(room.with_repo(crate::room::git::DOT, std::path::PathBuf::from(top)));
    }
    let found = crate::room::git::discover::discover_repos(workspace);
    if found.truncated {
        eprintln!("room daemon: stopped looking for repositories below {}: too many folders", workspace.display());
    }
    for (id, path) in found.repos {
        room = room.with_repo(&id, path);
    }
    Some(room)
}

/// The settings of the chat session this room was opened from (`KOMA_ROOM_PARENT`), when it exists.
fn inherited_settings(pwd_hash: &str, own_id: &str) -> Option<crate::model::settings::Settings> {
    let parent = std::env::var("KOMA_ROOM_PARENT").ok().filter(|p| !p.is_empty() && p != own_id)?;
    let dir = crate::model::store::session_dir(pwd_hash, &parent).ok()?;
    crate::model::session::Session::load(&dir).ok().map(|s| s.settings)
}

/// The display name of an embedded preset (`Casual`), falling back to the id.
fn display_of(preset: &str) -> String {
    crate::room::registry::load::build_base(preset, &crate::room::registry::source::embedded_tree(preset))
        .map(|r| r.preset.display)
        .unwrap_or_else(|_| preset.to_string())
}

fn session_status(state: &crate::app::state::AppState, session_id: &str, preset: Option<&str>) -> SessionStatus {
    let rt = state.rest.fg();
    let name = rt.session.as_ref().map(|s| s.name.clone()).unwrap_or_default();
    let pwd = rt.session.as_ref().map(|_| rt.effective_cwd().display().to_string()).unwrap_or_default();
    SessionStatus {
        session_id: session_id.to_string(),
        name: if preset.is_some() { "ultra".to_string() } else if name.is_empty() { "secure".to_string() } else { name },
        pwd,
        working: false,
    }
}

#[cfg(test)]
#[path = "run_git_test.rs"]
mod run_git_test;
