use super::{parse, ultra_help};

#[test]
fn run_current_drss_and_extension_flags() {
    let run = parse(
        [
            "koma",
            "--session",
            "existing",
            "run",
            "--status",
            "--short-send",
            "off",
            "--max-tokens",
            "0",
            "--context-window-limit",
            "1000000",
            "--context-model-alias",
            "model-alias",
            "--extension",
            "run.koma.one",
            "--extension",
            "run.koma.two",
            "--extension",
            "run.koma.one",
            "--unload-extension",
            "run.koma.old",
        ]
        .into_iter()
        .map(String::from),
    )
    .run
    .unwrap();
    assert!(run.error.is_none(), "{:?}", run.error);
    assert_eq!(run.session.as_deref(), Some("existing"));
    assert!(run.status);
    assert_eq!(run.short_send, Some(false));
    assert_eq!(run.max_tokens, Some(0));
    assert_eq!(run.context_window_limit, Some(1_000_000));
    assert_eq!(run.context_model_alias.as_deref(), Some("model-alias"));
    assert_eq!(run.extensions, vec!["run.koma.one", "run.koma.two"]);
    assert_eq!(run.unload_extensions, vec!["run.koma.old"]);
}

#[test]
fn run_rejects_invalid_and_retired_setup_flags() {
    for args in [
        vec!["--short-send", "maybe"],
        vec!["--context-window-limit", "-1"],
        vec!["--max-tokens", "wrong"],
        vec!["--extension"],
        vec!["--mode", "made-up"],
        vec!["--short-send-engage-n", "80"],
        vec!["--mode", "yolo", "--security", "off"],
        vec![
            "--extension",
            "run.koma.one",
            "--unload-extension",
            "run.koma.one",
        ],
    ] {
        let run = parse(
            ["koma", "run"]
                .into_iter()
                .chain(args.iter().copied())
                .map(String::from),
        )
        .run
        .unwrap();
        assert!(
            run.error.is_some(),
            "invalid args silently accepted: {args:?}"
        );
    }
}

#[test]
fn run_flags_before_verb_and_prompt_flag_literals_are_not_misparsed() {
    let run = parse(
        [
            "koma",
            "--short-send",
            "on",
            "run",
            "--prompt",
            "--extension",
        ]
        .into_iter()
        .map(String::from),
    )
    .run
    .unwrap();
    assert!(run.error.is_none());
    assert_eq!(run.short_send, Some(true));
    assert_eq!(run.prompt.as_deref(), Some("--extension"));
    assert!(run.extensions.is_empty());
}

#[test]
fn bare_remote_opens_saved_host_picker() {
    let opts = parse(["koma", "remote"].into_iter().map(String::from));
    assert!(opts.remote_picker);
    assert!(opts.remote_target.is_none());
}

#[test]
fn remote_target_uses_direct_remote_entry() {
    let opts = parse(
        ["koma", "remote", "alice@example.test"]
            .into_iter()
            .map(String::from),
    );
    assert!(!opts.remote_picker);
    assert_eq!(opts.remote_target.as_deref(), Some("alice@example.test"));
}

#[test]
fn lsp_status_subcommand() {
    let opts = parse(["koma", "lsp", "status"].into_iter().map(String::from));
    match opts.lsp {
        Some(crate::lsp::LspCli::Status) => {}
        other => panic!("expected Status, got {other:?}"),
    }
}

#[test]
fn lsp_install_all_force() {
    let opts = parse(
        ["koma", "lsp", "install", "--all", "--force"]
            .into_iter()
            .map(String::from),
    );
    match opts.lsp {
        Some(crate::lsp::LspCli::Install {
            id: None,
            all: true,
            force: true,
        }) => {}
        other => panic!("expected install --all --force, got {other:?}"),
    }
}

#[test]
fn run_inline_prompt_once_timeout() {
    let opts = parse(
        [
            "koma",
            "run",
            "--name",
            "cg-10400",
            "--prompt",
            "hello",
            "--once",
            "--timeout",
            "30",
            "--workdir",
            "/tmp",
        ]
        .into_iter()
        .map(String::from),
    );
    let run = opts.run.expect("run cli");
    assert_eq!(run.name.as_deref(), Some("cg-10400"));
    assert_eq!(run.prompt.as_deref(), Some("hello"));
    assert!(run.prompt_file.is_none());
    assert!(run.once);
    assert_eq!(run.timeout_sec, 30);
    assert_eq!(run.workdir.as_deref(), Some("/tmp"));
}

#[test]
fn run_prompt_file_flag() {
    let opts = parse(
        [
            "koma",
            "run",
            "--prompt-file",
            "/tmp/p.txt",
            "--session",
            "abc",
        ]
        .into_iter()
        .map(String::from),
    );
    let run = opts.run.expect("run cli");
    assert_eq!(run.prompt_file.as_deref(), Some("/tmp/p.txt"));
    assert!(run.prompt.is_none());
    assert_eq!(run.session.as_deref(), Some("abc"));
    assert!(!run.once);
    assert_eq!(run.timeout_sec, 14_400);
}

#[test]
fn run_model_effort_mode_security_flags() {
    let opts = parse(
        [
            "koma",
            "run",
            "--prompt",
            "go",
            "--model",
            "laguna-s-2.1",
            "--effort",
            "off",
            "--mode",
            "yolo",
            "--once",
        ]
        .into_iter()
        .map(String::from),
    );
    let run = opts.run.expect("run cli");
    assert_eq!(run.model.as_deref(), Some("laguna-s-2.1"));
    assert_eq!(run.effort.as_deref(), Some("off"));
    assert_eq!(run.mode.as_deref(), Some("yolo"));
    assert!(run.once);
}

#[test]
fn run_system_and_system_file_flags() {
    let inline = parse(
        [
            "koma",
            "run",
            "--prompt",
            "go",
            "--system",
            "task_dir is the desk",
        ]
        .into_iter()
        .map(String::from),
    );
    let run = inline.run.expect("run cli");
    assert_eq!(run.system.as_deref(), Some("task_dir is the desk"));
    assert!(run.system_file.is_none());

    let file = parse(
        [
            "koma",
            "run",
            "--prompt-file",
            "/tmp/p.txt",
            "--system-file",
            "/tmp/sys.txt",
        ]
        .into_iter()
        .map(String::from),
    );
    let run = file.run.expect("run cli");
    assert_eq!(run.system_file.as_deref(), Some("/tmp/sys.txt"));
    assert!(run.system.is_none());
}

#[test]
fn run_system_and_system_file_are_exclusive() {
    let opts = parse(
        [
            "koma",
            "run",
            "--prompt",
            "go",
            "--system",
            "a",
            "--system-file",
            "/tmp/s.txt",
        ]
        .into_iter()
        .map(String::from),
    );
    let run = opts.run.expect("run cli");
    assert!(run.error.as_deref().unwrap().contains("--system"));
}

#[test]
fn run_max_tokens_flag() {
    let opts = parse(
        ["koma", "run", "--prompt", "go", "--max-tokens", "8192"]
            .into_iter()
            .map(String::from),
    );
    let run = opts.run.expect("run cli");
    assert_eq!(run.max_tokens, Some(8192));
}

#[test]
fn run_security_flag_is_rejected() {
    let opts = parse(
        ["koma", "run", "--prompt", "x", "--security", "off"]
            .into_iter()
            .map(String::from),
    );
    let run = opts.run.expect("run cli");
    assert!(run.error.as_deref().unwrap().contains("--security"));
}

#[test]
fn parse_on_off_tokens() {
    assert_eq!(crate::cli::parse_on_off("ON"), Some(true));
    assert_eq!(crate::cli::parse_on_off("false"), Some(false));
    assert_eq!(crate::cli::parse_on_off("maybe"), None);
}

#[test]
fn unknown_positional_is_not_default_launch() {
    let opts = parse(["koma", "docker"].into_iter().map(String::from));
    assert_eq!(opts.unknown_command.as_deref(), Some("docker"));
    assert!(!opts.doctor);
    assert!(opts.run.is_none());
}

#[test]
fn bare_koma_has_no_unknown_command() {
    let opts = parse(["koma"].into_iter().map(String::from));
    assert!(opts.unknown_command.is_none());
    assert!(!opts.legacy_tui);
}

#[test]
fn legacy_prefix_selects_the_current_terminal() {
    let bare = parse(["koma", "legacy"].into_iter().map(String::from));
    assert!(bare.legacy_tui);
    assert!(bare.unknown_command.is_none());
    assert!(!bare.resume);
    assert!(!bare.local);

    let agents = parse(["koma", "legacy", "agents"].into_iter().map(String::from));
    assert!(agents.legacy_tui);
    assert!(agents.resume);
    assert!(agents.unknown_command.is_none());

    let alone = parse(["koma", "legacy", "alone"].into_iter().map(String::from));
    assert!(alone.legacy_tui);
    assert!(alone.local);

    let flagged = parse(["koma", "legacy", "--resume"].into_iter().map(String::from));
    assert!(flagged.legacy_tui);
    assert!(flagged.resume);
}

#[test]
fn legacy_prefix_does_not_swallow_daemon_management() {
    let opts = parse(
        ["koma", "legacy", "daemon", "status"]
            .into_iter()
            .map(String::from),
    );
    assert!(opts.legacy_tui);
    assert!(matches!(
        opts.subcommand,
        Some(super::DaemonCli::Run(super::DaemonSub::Status))
    ));
    assert!(opts.unknown_command.is_none());
}

#[test]
fn launcher_install_is_a_known_verb() {
    let opts = parse(["koma", "launcher-install"].into_iter().map(String::from));
    assert!(opts.launcher_install);
    assert!(opts.unknown_command.is_none());
}

#[test]
fn known_doctor_not_unknown() {
    let opts = parse(["koma", "doctor"].into_iter().map(String::from));
    assert!(opts.doctor);
    assert!(opts.unknown_command.is_none());
}

#[test]
fn session_flag_value_is_not_unknown_command() {
    // Regression: unknown-command routing must not treat `--session <id>`'s value
    // as a positional verb — that broke `koma --daemon --session <uuid>` spawn.
    let opts = parse(
        [
            "koma",
            "--daemon",
            "--session",
            "7d59eb3c-59e2-4ffc-a3a5-2f15e54918d6",
        ]
        .into_iter()
        .map(String::from),
    );
    assert!(opts.daemon);
    assert_eq!(
        opts.session.as_deref(),
        Some("7d59eb3c-59e2-4ffc-a3a5-2f15e54918d6")
    );
    assert!(opts.unknown_command.is_none());
}

#[test]
fn kind_secure_is_not_a_positional_verb() {
    let opts = parse(
        [
            "koma",
            "--daemon",
            "--kind",
            "secure",
            "--session",
            "abc-123",
        ]
        .into_iter()
        .map(String::from),
    );
    assert!(opts.daemon);
    assert_eq!(opts.kind.as_deref(), Some("secure"));
    assert_eq!(opts.session.as_deref(), Some("abc-123"));
    assert!(opts.unknown_command.is_none());
}

#[test]
fn kind_ultra_takes_its_preset_without_a_positional_verb() {
    let opts = parse(
        ["koma", "--daemon", "--session", "abc-123", "--kind", "ultra", "--preset", "casual"]
            .into_iter()
            .map(String::from),
    );
    assert!(opts.daemon);
    assert_eq!((opts.kind.as_deref(), opts.preset.as_deref()), (Some("ultra"), Some("casual")));
    assert!(opts.unknown_command.is_none(), "the preset value is not a verb");
}

/// Without `KOMA_ULTRA_DEV=1` (the test process has none), `koma ultra …` is an unknown verb and
/// `--help` says nothing about it.
#[test]
fn koma_ultra_is_unknown_without_the_dev_gate() {
    assert!(!crate::room::ultra::entry::dev_gate());
    let opts = parse(["koma", "ultra", "list"].into_iter().map(String::from));
    assert!(opts.room.is_none());
    assert_eq!(opts.unknown_command.as_deref(), Some("ultra"));
    assert_eq!(ultra_help(false), "");
    assert!(ultra_help(true).contains("koma ultra"));
}

#[test]
fn koma_ultra_verbs_parse_for_the_gate() {
    use crate::room::cli::RoomCli;
    let args = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(RoomCli::parse_ultra(&args(&["list"])), RoomCli::List);
    assert_eq!(
        RoomCli::parse_ultra(&args(&["retire", "--parent", "p1", "--to", "casual"])),
        RoomCli::Retire { parent: "p1".into(), to: Some("casual".into()) }
    );
    assert!(matches!(RoomCli::parse_ultra(&args(&["retire"])), RoomCli::Usage(_)));
    assert!(matches!(RoomCli::parse_ultra(&args(&["retire", "--parent", "../x"])), RoomCli::Usage(_)));
    assert!(matches!(RoomCli::parse_ultra(&args(&["retire", "--parent", "p", "--to", "nope"])), RoomCli::Usage(_)));
    assert!(matches!(RoomCli::parse_ultra(&args(&["trajectory", "--width", "80"])), RoomCli::Trajectory(_)));
}

#[test]
fn daemon_session_only_flags_no_positional_verb() {
    let opts = parse(
        ["koma", "--session", "abc-123", "--daemon"]
            .into_iter()
            .map(String::from),
    );
    assert!(opts.daemon);
    assert_eq!(opts.session.as_deref(), Some("abc-123"));
    assert!(opts.unknown_command.is_none());
    assert!(!opts.resume);
}

fn mcp(args: &[&str]) -> Option<crate::app::mcp::cli::McpCli> {
    let argv = std::iter::once("koma")
        .chain(std::iter::once("mcp"))
        .chain(args.iter().copied())
        .map(String::from);
    parse(argv).mcp
}

#[test]
fn mcp_add_keeps_server_flags_after_double_dash() {
    use crate::app::mcp::cli::{McpCli, McpScope};
    let got = mcp(&[
        "add", "fs", "--scope", "project", "-e", "A=1", "--", "npx", "-y", "srv", "--local",
        "--daemon",
    ]);
    match got {
        Some(McpCli::Add {
            name,
            scope,
            env,
            target,
            ..
        }) => {
            assert_eq!(name, "fs");
            assert_eq!(scope, McpScope::Project);
            assert_eq!(env, vec!["A=1"]);
            assert_eq!(target, vec!["npx", "-y", "srv", "--local", "--daemon"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn mcp_parse_verbs_and_flags() {
    use crate::app::mcp::cli::{McpCli, McpScope};
    assert_eq!(mcp(&["list", "--json"]), Some(McpCli::List { json: true }));
    assert_eq!(
        mcp(&["get", "fs"]),
        Some(McpCli::Get { name: "fs".into() })
    );
    assert_eq!(
        mcp(&["remove", "fs", "--scope=project"]),
        Some(McpCli::Remove {
            name: "fs".into(),
            scope: McpScope::Project
        })
    );
    assert_eq!(
        mcp(&["approve", "--all", "--revoke"]),
        Some(McpCli::Approve {
            name: None,
            all: true,
            revoke: true
        })
    );
    assert_eq!(
        mcp(&["add-json", "x", "{\"command\":\"a\"}"]),
        Some(McpCli::AddJson {
            name: "x".into(),
            scope: McpScope::User,
            json: "{\"command\":\"a\"}".into()
        })
    );
    // Positional target without `--`, bad scope, missing target, unknown flag.
    assert!(matches!(
        mcp(&["add", "h", "https://x/mcp"]),
        Some(McpCli::Add { target, .. }) if target == vec!["https://x/mcp"]
    ));
    assert_eq!(mcp(&["add", "h"]), Some(McpCli::Usage));
    assert_eq!(mcp(&["remove", "h", "--scope", "local"]), Some(McpCli::Usage));
    assert_eq!(mcp(&["list", "--bogus"]), Some(McpCli::Usage));
    assert_eq!(mcp(&[]), Some(McpCli::Usage));
}
