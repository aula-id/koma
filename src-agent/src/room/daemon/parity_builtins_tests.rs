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

// A path-qualified git (`/usr/bin/git`) is refused in the background too.
#[cfg(unix)]
#[test]
fn background_path_qualified_git_is_caught() {
    let root = std::env::temp_dir().join(format!("koma-parity-path-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    assert_eq!(run_bash(&b, LaneKind::Work, "/usr/bin/git --version", true), NO_GIT);
}

// Output that merely mentions `git_operator` is passed through; only a real git refusal becomes NO_GIT.
#[cfg(unix)]
#[test]
fn foreground_output_mentioning_git_operator_is_not_replaced() {
    let root = std::env::temp_dir().join(format!("koma-parity-out-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("mkdir");
    let b = CtxBuiltins::from_ctx(ctx_for(&root));
    let out = run_bash(&b, LaneKind::Work, "echo git_operator", false);
    assert_ne!(out, NO_GIT);
    assert!(out.contains("git_operator"), "{out}");
}

// The same word in a background job is not replaced either.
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

// ---- the chief's git (ultracode) ----

fn git_repo(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("koma-chief-git-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    for args in [&["init", "-q", "-b", "main"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]] {
        let out = std::process::Command::new("git").args(args).current_dir(&root).output().expect("git");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    root
}

/// A host with a git gate that opens for the chief's chat lane while `open` holds.
fn gated(root: &std::path::Path, open: &Arc<std::sync::atomic::AtomicBool>) -> CtxBuiltins {
    let b = CtxBuiltins::from_ctx(ctx_for(root));
    let open = Arc::clone(open);
    b.bind_git_gate(Arc::new(move |avatar, kind| avatar == "chief" && kind == LaneKind::Chat && open.load(std::sync::atomic::Ordering::Acquire)));
    b
}

#[test]
fn chief_chat_may_run_git_only_with_no_goal_in_flight() {
    let root = git_repo("gate");
    let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
    // No goal in flight: the chief's chat lane runs git, in the foreground and as a background job.
    let out = gated(&root, &open).run("chief", LaneKind::Chat, &bash("git status", false));
    assert!(out.contains("On branch main") && out.contains("exit code: 0"), "{out}");
    let log = gated(&root, &open).run("chief", LaneKind::Chat, &bash("git log --oneline", false));
    assert!(log.contains("one"), "{log}");
    let started = gated(&root, &open).run("chief", LaneKind::Chat, &bash("git status", true));
    assert!(started.contains("On branch main"), "{started}");
    // Nobody else: not a coder, not the chief's work lane, not the clerk.
    for (avatar, kind) in [("coder-alice", LaneKind::Chat), ("coder-alice", LaneKind::Work), ("chief", LaneKind::Work), ("clerk", LaneKind::Work)] {
        assert_eq!(gated(&root, &open).run(avatar, kind, &bash("git status", false)), NO_GIT, "{avatar} {kind:?}");
        assert_eq!(gated(&root, &open).run(avatar, kind, &bash("git status", true)), NO_GIT, "{avatar} {kind:?} background");
    }
    // A goal in flight closes it for the chief too.
    open.store(false, std::sync::atomic::Ordering::Release);
    assert_eq!(gated(&root, &open).run("chief", LaneKind::Chat, &bash("git status", false)), NO_GIT);
    assert_eq!(gated(&root, &open).run("chief", LaneKind::Chat, &bash("git status", true)), NO_GIT);
    // And a host with no gate at all (every other room) never lets git through.
    let plain = CtxBuiltins::from_ctx(ctx_for(&root));
    assert_eq!(plain.run("chief", LaneKind::Chat, &bash("git status", false)), NO_GIT);
}

#[test]
fn nobody_runs_git_init_from_bash() {
    let root = git_repo("init");
    let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).expect("mkdir");
    for command in ["git clone . sub", "git init sub", "git -C sub init", "cd sub && git init", "/usr/bin/git init", "echo hi; git  init", "\"git\" init", "git -c core.x=1 init"] {
        for background in [false, true] {
            let out = gated(&root, &open).run("chief", LaneKind::Chat, &bash(command, background));
            assert_eq!(out, super::NO_GIT_INIT, "{command:?} background={background}");
        }
        // Every other lane gets the room's own refusal.
        assert_eq!(gated(&root, &open).run("coder-alice", LaneKind::Work, &bash(command, false)), NO_GIT, "{command:?}");
    }
    assert!(!sub.join(".git").exists(), "no git init ran");
    // Other git words, even `init` as an argument, are not an init.
    assert!(!super::invokes_git_init("git commit -m init"));
    assert!(!super::invokes_git_init("git status && echo init"));
    assert!(super::invokes_git_init("git init"));
    let ok = gated(&root, &open).run("chief", LaneKind::Chat, &bash("git commit --allow-empty -q -m init", false));
    assert!(!ok.contains("needs the user's yes"), "{ok}");
}

fn chief(root: &std::path::Path, command: &str) -> String {
    let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
    gated(root, &open).run("chief", LaneKind::Chat, &bash(command, false))
}

fn git_out(root: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").args(args).current_dir(root).output().expect("git");
    String::from_utf8_lossy(&out.stdout).to_string()
}

// The chief's git goes through git_operator: destructive commands are refused, as in normal chat.
#[test]
fn chief_git_refuses_destructive_commands() {
    let root = git_repo("destructive");
    git_out(&root, &["branch", "side"]);
    for command in ["git push --force origin main", "git reset --hard HEAD~1", "git clean -fdx", "git branch -D side", "git checkout -f main"] {
        assert_eq!(chief(&root, command), super::GIT_DESTRUCTIVE, "{command}");
    }
    assert!(git_out(&root, &["branch"]).contains("side"));
    // Not a plain command: no pipes, lists, substitutions or redirects.
    for command in ["git status; rm -rf x", "git status && git clean -fd", "echo $(git log)", "git log | cat", "cd / && git status", "git status > f"] {
        assert_eq!(chief(&root, command), super::GIT_PLAIN_ONLY, "{command}");
    }
}

#[test]
fn chief_git_refuses_the_rooms_own_branches_and_worktrees() {
    let root = git_repo("roomstate");
    git_out(&root, &["branch", "ultra/abcd1234/x"]);
    for command in ["git branch -d ultra/abcd1234/x", "git update-ref -d refs/heads/ultra/abcd1234/x", "git checkout ultra/abcd1234/x", "git push origin :ultra/abcd1234/x", "git worktree remove ultra-abcd1234", "git log refs/heads/ultra/abcd1234/x"] {
        assert_eq!(chief(&root, command), super::GIT_ROOM_STATE, "{command}");
    }
    assert!(git_out(&root, &["branch"]).contains("ultra/abcd1234/x"));
    assert!(!chief(&root, "git branch").contains("error:"));
}

#[test]
fn chief_git_refuses_clone_and_init_and_still_commits() {
    let root = git_repo("clone");
    for command in ["git clone . copy", "git init copy"] {
        assert_eq!(chief(&root, command), super::NO_GIT_INIT, "{command}");
    }
    assert!(!root.join("copy").exists());
    let out = chief(&root, "git -c user.name=t -c user.email=t@t commit --allow-empty -m two");
    assert!(out.contains("must be the git subcommand"), "{out}");
    git_out(&root, &["config", "user.name", "t"]);
    git_out(&root, &["config", "user.email", "t@t"]);
    let out = chief(&root, "git commit --allow-empty -q -m 'two words'");
    assert!(out.contains("exit code: 0"), "{out}");
    assert!(git_out(&root, &["log", "--format=%s", "-1"]).contains("two words"));
}
