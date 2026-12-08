//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, RwLock};

use serde_json::json;

use super::*;
use crate::dto::chat::{FunctionCall, ToolCall};
use crate::room::lane::LaneKind;
use crate::tool::ToolCtx;

fn ctx_for(root: &std::path::Path) -> ToolCtx {
    ToolCtx {
        plan_read_only: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        workspace: root.to_path_buf(),
        workspaces: vec![root.to_path_buf()],
        dir_cache: Arc::new(RwLock::new(crate::tool::DirCache::default())),
        memory_dir: None,
        worktrees_dir: None,
        download_dir: None,
        scratch_dir: None,
        internet_mode: crate::model::settings::InternetMode::default(),
        ssh_key: None,
        skill_registry: None,
        active_skill_names: None,
        active_skill_dirs: Vec::new(),
        skill_scope: None,
        skill_rank: None,
        mcp_manager: None,
        bash_saving: false,
        bash_log_dir: None,
        session_dir: None,
        allow_scratch: true,
        sdlc_assess: false,
        sdlc_active_node_id: None,
        search_engine: None,
        call_track: crate::tool::CallTrack::new(),
    }
}

fn bash(command: &str, background: bool) -> ToolCall {
    ToolCall {
        id: "c-bash".into(),
        kind: "function".into(),
        function: FunctionCall {
            name: "bash".into(),
            arguments: json!({ "command": command, "run_in_background": background }).to_string(),
        },
    }
}

fn run_bash(builtins: &CtxBuiltins, kind: LaneKind, command: &str, background: bool) -> String {
    builtins.run("red", kind, &bash(command, background))
}

// builtins.rs:201: the exact refusal text every git path returns.
#[test]
fn no_git_text_is_pinned() {
    assert_eq!(NO_GIT, "error: git is not available in the secure room");
}

// builtins.rs:255-262: background bash refuses git as a command word (regex `(?:^|[\s;&|(])git\b`, after trim), before any job starts.
#[test]
fn background_bash_refuses_git_as_a_command_word() {
    let root = std::env::temp_dir().join(format!("koma-parity-bg-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    let blocked = [
        "git status",
        "   git status   ",
        "cd /tmp && git status",
        "echo $(git log)",
        "ls; git log",
        "true|git push",
        "(git diff)",
        "echo hi &&git status",
        "git",
        "echo x\ngit status",
    ];
    for command in blocked {
        assert_eq!(run_bash(&b, LaneKind::Work, command, true), NO_GIT, "background {command:?}");
    }
}

// builtins.rs:273 via tool/shell.rs:697-707: foreground bash uses the same regex and the shell tool's message is mapped to NO_GIT.
#[test]
fn foreground_bash_refuses_git_with_the_same_regex() {
    let root = std::env::temp_dir().join(format!("koma-parity-fg-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    let blocked = ["git status", "cd /tmp && git status", "echo $(git log)", "ls; git log", "(git diff)", "git"];
    for command in blocked {
        assert_eq!(run_bash(&b, LaneKind::Work, command, false), NO_GIT, "foreground {command:?}");
    }
}

// builtins.rs:255-262 + tool/shell.rs:697: words that merely contain or are preceded by a non-separator char are allowed. Foreground runs real harmless commands.
#[cfg(unix)]
#[test]
fn git_lookalikes_are_not_refused() {
    let root = std::env::temp_dir().join(format!("koma-parity-ok-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    for (command, word) in [("echo gitignore", "gitignore"), ("echo mygit", "mygit"), ("echo 'git'", "git"), ("echo github", "github")] {
        let out = run_bash(&b, LaneKind::Work, command, false);
        assert!(!out.contains(NO_GIT), "{command:?} must not be refused: {out}");
        assert!(out.contains(word), "{command:?} runs: {out}");
    }
}

// builtins.rs:255-262 NOTE: a path-qualified git (`/usr/bin/git`) is not caught, since `/` is not in the boundary class. Pinned as allowed to start.
#[cfg(unix)]
#[test]
fn background_path_qualified_git_is_not_caught() {
    let root = std::env::temp_dir().join(format!("koma-parity-path-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    // NOTE: this starts a job rather than refusing; the regex does not see a git after `/`.
    let started = run_bash(&b, LaneKind::Work, "/usr/bin/git --version", true);
    assert_ne!(started, NO_GIT, "{started}");
    assert!(started.contains("bash-1"), "{started}");
}

// builtins.rs:272-274 NOTE: foreground results containing the substring `git_operator` are replaced by NO_GIT, whatever produced them.
#[cfg(unix)]
#[test]
fn foreground_output_mentioning_git_operator_becomes_no_git() {
    let root = std::env::temp_dir().join(format!("koma-parity-out-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    assert_eq!(run_bash(&b, LaneKind::Work, "echo git_operator", false), NO_GIT);
}

// builtins.rs:255-262 NOTE: the background path has no output check, so the same word in a background job is not replaced.
#[cfg(unix)]
#[test]
fn background_job_mentioning_git_operator_is_not_replaced() {
    let root = std::env::temp_dir().join(format!("koma-parity-bgout-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    let started = run_bash(&b, LaneKind::Work, "echo git_operator", true);
    assert_ne!(started, NO_GIT, "{started}");
    assert!(started.contains("bash-1"), "{started}");
}

// builtins.rs:201, 255-274: the refusal is the same on every lane kind and for the chief, since `run` does not check the role.
#[test]
fn git_refusal_is_the_same_on_chat_and_work_lanes() {
    let root = std::env::temp_dir().join(format!("koma-parity-lanes-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    // A fresh host per lane: the shared call tracker refuses an identical repeated call.
    for (avatar, kind) in [("chief", LaneKind::Chat), ("red", LaneKind::Work), ("clerk", LaneKind::Work)] {
        let b = CtxBuiltins::from_ctx(ctx_for(&root));
        let call = bash("git status", false);
        assert_eq!(b.run(avatar, kind, &call), NO_GIT, "{avatar} {kind:?}");
    }
}
