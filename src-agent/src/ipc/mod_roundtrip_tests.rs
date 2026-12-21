#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Serde round-trip coverage for the wire protocol.
//!
//! Asserts that at least one of each [`proto::ClientRequest`] variant and each
//! [`proto::DaemonFrame`] event kind (Snapshot / Delta / Ack / Error) survives
//! a `serde_json` encode->decode unchanged. This both proves the types are
//! wire-stable and gives the otherwise-dead scaffolding a real use.

use super::proto::*;

/// Encode -> decode through JSON and assert structural equality.
fn roundtrip<T>(value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + std::fmt::Debug + PartialEq,
{
    let json = serde_json::to_string(value).expect("serialize");
    let back: T = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(value, &back, "round-trip mismatch for {value:?}");
}

fn sample_session_snapshot() -> SessionSnapshot {
    use crate::dto::chat::{ChatMessage, Role};
    SessionSnapshot {
        turn: None,
        id: "11111111-1111-4111-8111-111111111111".to_string(),
        name: "demo".to_string(),
        cwd: "/work/demo".to_string(),
        messages: vec![ChatMessage::new(Role::User, "hi")],
        // Index-aligned with `messages`; a populated entry proves the
        // display-only reasoning side-channel survives the round-trip.
        committed_reasoning: vec![Some("pondering".to_string())],
        messages_base: 0,
        messages_total: 0,
        history_epoch: 0,
        streaming: Some("partial".to_string()),
        stream_reasoning: "thinking".to_string(),
        tokens_in: 100,
        tokens_out: 42,
        cost: 0.0012,
        tokens_cached: 16,
        context_usage: Some(crate::service::context_limits::ContextUsage {
            prompt_tokens: 100,
            effective_window: 128_000,
            estimated: false,
            cached_tokens: Some(16),
            drss_active: true,
        }),
        plan_limits: None,
        ultra: None,
        main_is_plan: false,
        waiting: true,
        awaiting_approval: false,
        approval_reason: None,
        pending_tool_calls: vec![crate::dto::chat::ToolCall {
            id: "call_1".to_string(),
            kind: "function".to_string(),
            function: crate::dto::chat::FunctionCall {
                name: "bash".to_string(),
                arguments: r#"{"command":"ls"}"#.to_string(),
            },
        }],
        tool_idx: 0,
        working: true,
        finished_unseen: false,
        subagents: vec![SubAgentSnapshot {
            id: 1,
            name: "explorer".to_string(),
            label: "scan the repo".to_string(),
            status: "running".to_string(),
            detached: false,
            blocking: false,
            steps: 3,
            transcript: vec!["scanned src/".to_string()],
            messages: vec![ChatMessage::new(Role::User, "scan")],
            live_text: "streaming report…".to_string(),
            latest: "streaming report…".to_string(),
            committed_reasoning: Vec::new(),
            messages_base: 0,
        }],
        pending_subagents: vec![PendingSubagentSnapshot {
            id: 2,
            agent_name: "reviewer".to_string(),
            prompt: "review the diff".to_string(),
        }],
        // Non-empty so the round-trip proves the projected model id survives
        // serialize -> deserialize (an empty string would alias the default).
        model_routes: Vec::new(),
        resolved_model_id: "anthropic/claude-sonnet-4-5".to_string(),
        effort: "medium".to_string(),
        status: "folding...".to_string(),
        loaded_skill_names: vec!["review".to_string()],
        pending_steer: Vec::new(),
        pending_steer_attachments: Vec::new(),
        bash_jobs: vec![],
        file_changes: vec![],
        plan_todos: vec![
            PlanTodoSnapshot {
                content: "wire the PLAN section".to_string(),
                status: crate::app::mode::todo::TodoStatus::InProgress,
                locked: false,
                node_id: Some("n1".to_string()),
            },
            // Exercise the locked-rail path too so the round-trip proves the
            // new field survives serialize -> deserialize non-default.
            PlanTodoSnapshot {
                content: "serve plan to user".to_string(),
                status: crate::app::mode::todo::TodoStatus::Pending,
                locked: true,
                node_id: None,
            },
        ],
        // SDLC fields: exercise non-default values so the round-trip proves
        // all five survive serialize -> deserialize (None would alias default).
        sdlc_phase: Some("execute".to_string()),
        sdlc_goal: Some("ship the SDLC isolation feature".to_string()),
        sdlc_branch: Some("sdlc/isolation".to_string()),
        sdlc_open: Some(5),
        sdlc_sealed: Some(3),
    }
}

fn sample_global_snapshot() -> GlobalSnapshot {
    GlobalSnapshot {
        input: "type here".to_string(),
        cursor: 4,
        scroll: 0,
        follow: true,
        status: "ready".to_string(),
        work_elapsed_ms: Some(1500),
        // Non-default theme/accent so the round-trip proves a Light, non-green
        // daemon's palette tokens survive serialize -> deserialize (a Dark/green
        // pair would alias the struct default and hide a dropped field).
        theme: "light".to_string(),
        accent: "cyan".to_string(),
        // Non-default palette so the round-trip proves it survives (de)serialize.
        palette: "light".to_string(),
        // Use a populated stage-2 payload (KeyInput) so a full mode projection
        // gets round-trip coverage, not just the unit/struct-light variants.
        mode: ModeSnapshot::KeyInput(KeyInputSnapshot {
            editing: false,

            results: Vec::new(),
            step: 1,
            field: 0,
            endpoint: "https://openrouter.ai/api/v1".to_string(),
            api_key: "sk-test".to_string(),
            model: "openai/gpt-4o-mini".to_string(),
            query: "gpt".to_string(),
            result_sel: 2,
            first_run: true,
            from_picker: false,
        }),
        toast_session: Some("s".into()),
        toast_event_id: Some("notification-id".into()),
        toast: Some(("info".to_string(), "saved".to_string())),
        models_cache: None,
        models_cache_endpoint: None,
        models_cache_failed: None,
        // GUI config catalogue projections default to empty here (their round-trip
        // is exercised via the config-setter paths, not this global-snapshot sample).
        providers: Vec::new(),
        config_models: Vec::new(),
        main_configured: None,
        session_models: Vec::new(),
        mcp_servers: Vec::new(),
        mcp_project: None,
        oauth_conn_uuids: Vec::new(),
        ultra_presets: Vec::new(),
        // Non-default sub-agent viewer + `$` panel state so the round-trip proves
        // these stage-3 global flags survive serialize -> deserialize.
        agent_viewer: Some(1),
        agent_viewer_scroll: 7,
        agent_viewer_follow: false,
        subagents_open: true,
        subagent_sel: 2,
        // Non-default `@`/`/` picker selection index so the round-trip proves
        // `palette_sel` survives serialize -> deserialize (0 would alias the default).
        palette_sel: 3,
        pending_steer_sel: 1,
        pending_steer_focus: true,
        // A staged attachment + a populated `@`-file palette so the round-trip
        // proves both new global projections survive serialize -> deserialize.
        pending_attachments: vec![crate::dto::chat::Attachment {
            kind: crate::dto::chat::AttachmentKind::Image,
            marker_n: 1,
            rel_path: "images/01-shot.png".to_string(),
            mime: "image/png".to_string(),
            label: None,
        }],
        file_palette: Some(vec!["src/main.rs".to_string(), "src/lib.rs".to_string()]),
        command_palette: vec![("/help".to_string(), "Show help".to_string())],
        agent_mode: "auto".to_string(),
        sdlc_phase: None,
        sdlc_goal: None,
        sdlc_branch: None,
        sdlc_open: None,
        sdlc_sealed: None,
        latest_version: None,
        current_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

fn sample_snapshot() -> StateSnapshot {
    StateSnapshot {
        foreground_id: Some("11111111-1111-4111-8111-111111111111".to_string()),
        sessions: vec![sample_session_snapshot()],
        global: sample_global_snapshot(),
    }
}

#[test]
fn client_request_variants_roundtrip() {
    let variants = vec![
        ClientRequest::Attach {
            foreground_id: Some("abc".to_string()),
            cwd: Some("/home/u/project".to_string()),
            sync: None,
        },
        ClientRequest::Detach,
        ClientRequest::ListSessions,
        ClientRequest::Resync,
        ClientRequest::SwitchForeground {
            session_id: "abc".to_string(),
        },
        ClientRequest::SubmitInput {
            text: "hello world".to_string(),
        },
        ClientRequest::Shell {
            cmd: "ls -la".to_string(),
        },
        ClientRequest::SendKey(KeyWire {
            code: KeyCodeWire::Char('x'),
            mods: key_mods::CONTROL,
        }),
        ClientRequest::Paste {
            text: "/home/u/shot.png".to_string(),
        },
        ClientRequest::ReplaceInput {
            text: "draft line".to_string(),
            cursor: 5,
        },
        ClientRequest::ApproveTool {
            approve: true,
            call_id: Some("call-1".into()),
        },
        ClientRequest::PlanDecision {
            decision: "compact".to_string(),
        },
        ClientRequest::NewSession {
            name: Some("scratch".to_string()),
            working_dir: Some("/tmp/x".to_string()),
        },
        ClientRequest::QuitSession {
            session_id: "abc".to_string(),
        },
        ClientRequest::ListSkills {
            request_id: "skills-1".to_string(),
            session_epoch: 7,
            workspace: String::new(),
        },
        ClientRequest::GetSkillDetail {
            skill_id: "opaque".to_string(),
            generation: "generation".to_string(),
            request_id: "detail-1".to_string(),
            session_epoch: 7,
            tab_id: "skill:opaque".to_string(),
        },
        ClientRequest::ReadSkillFile {
            skill_id: "opaque".to_string(),
            generation: "generation".to_string(),
            path: "reference.md".to_string(),
            request_id: "file-1".to_string(),
            session_epoch: 7,
            tab_id: "skill:opaque".to_string(),
        },
        ClientRequest::SetSkillsLoaded {
            names: vec!["review".to_string()],
            loaded: true,
            request_id: "load-1".to_string(),
            session_epoch: 7,
            tab_id: String::new(),
        },
        ClientRequest::ReloadSkills {
            names: vec!["review".to_string()],
            request_id: "reload-1".to_string(),
            session_epoch: 7,
            tab_id: "skill:opaque".to_string(),
        },
        ClientRequest::UpdateSkill {
            skill_id: "opaque".to_string(),
            generation: "generation".to_string(),
            name: "review".to_string(),
            description: "Review".to_string(),
            triggers: String::new(),
            allowed_tools: vec![],
            instruction: "Updated body".to_string(),
            reload_after_save: true,
            target_session_id: Some("chat-one".to_string()),
            request_id: "save-reload-1".to_string(),
            session_epoch: 7,
            tab_id: "skill:opaque".to_string(),
        },
        ClientRequest::InstallSkillZip {
            target: "project".to_string(),
            name: "packaged".to_string(),
            data_b64: "UEsDBA==".to_string(),
            request_id: "upload-1".to_string(),
            session_epoch: 7,
            tab_id: "upload-skill".to_string(),
        },
        ClientRequest::InstallSkillZipPath {
            target: "global".to_string(),
            name: "packaged".to_string(),
            path: "/tmp/skill-upload/upload-1.zip".to_string(),
            request_id: "upload-1".to_string(),
            session_epoch: 7,
            tab_id: "upload-skill".to_string(),
        },
        ClientRequest::DownloadSkillZip {
            skill_id: "opaque".to_string(),
            generation: "generation".to_string(),
            save_path: "/tmp/review.zip".to_string(),
            request_id: "download-1".to_string(),
            session_epoch: 7,
            tab_id: "skill:opaque".to_string(),
        },
        ClientRequest::DuplicateSkills {
            target: "global".to_string(),
            items: vec![crate::model::skill::SkillDuplicateInput {
                skill_id: "opaque".to_string(),
                generation: "generation".to_string(),
                name: "review".to_string(),
                destination_name: "review-copy".to_string(),
            }],
            request_id: "duplicate-1".to_string(),
            session_epoch: 7,
            tab_id: "duplicate-dialog".to_string(),
        },
        ClientRequest::DeleteSkills {
            items: vec![crate::model::skill::SkillIdentityInput {
                skill_id: "opaque".to_string(),
                generation: "generation".to_string(),
                name: "review".to_string(),
            }],
            request_id: "delete-1".to_string(),
            session_epoch: 7,
            tab_id: "delete-dialog".to_string(),
        },
        ClientRequest::SetExtraSkillRoots {
            roots: vec!["/opt/shared-skills".to_string()],
            request_id: "roots-1".to_string(),
            session_epoch: 7,
            tab_id: "settings-skills".to_string(),
        },
        ClientRequest::QuitDaemon,
    ];
    for v in &variants {
        roundtrip(v);
    }
}

#[test]
fn daemon_frame_event_kinds_roundtrip() {
    let frames = vec![
        DaemonFrame {
            seq: 1,
            event: DaemonEvent::Snapshot(Box::new(sample_snapshot())),
        },
        DaemonFrame {
            seq: 2,
            event: DaemonEvent::Delta(StateDelta::TokenAppended {
                session_id: "abc".to_string(),
                text: "tok".to_string(),
            }),
        },
        DaemonFrame {
            seq: 3,
            event: DaemonEvent::Ack,
        },
        DaemonFrame {
            seq: 4,
            event: DaemonEvent::Error("boom".to_string()),
        },
        DaemonFrame {
            seq: 5,
            event: DaemonEvent::SkillValues {
                request_id: "skills-1".to_string(),
                session_epoch: 7,
                skills: Vec::new(),
                loaded_skill_names: vec!["review".to_string()],
                error: None,
            },
        },
        DaemonFrame {
            seq: 6,
            event: DaemonEvent::SkillDetailValues {
                request_id: "detail-1".to_string(),
                session_epoch: 7,
                tab_id: "skill:opaque".to_string(),
                detail: None,
                file_path: None,
                file_content: None,
                error: Some("stale".to_string()),
            },
        },
        DaemonFrame {
            seq: 7,
            event: DaemonEvent::SkillOp {
                request_id: "load-1".to_string(),
                session_epoch: 7,
                tab_id: String::new(),
                operation: "load".to_string(),
                outcomes: vec![crate::model::skill::SkillItemOutcome {
                    name: "review".to_string(),
                    status: "success".to_string(),
                    error: None,
                }],
                loaded_skill_names: vec!["review".to_string()],
            },
        },
    ];
    for f in &frames {
        roundtrip(f);
    }
}

#[test]
fn state_delta_variants_roundtrip() {
    let deltas = vec![
        StateDelta::TokenAppended {
            session_id: "s".to_string(),
            text: "t".to_string(),
        },
        StateDelta::ReasoningAppended {
            session_id: "s".to_string(),
            text: "r".to_string(),
        },
        StateDelta::StatusChanged {
            session_id: Some("s".to_string()),
            text: "working".to_string(),
        },
        StateDelta::StatusChanged {
            session_id: None,
            text: "global".to_string(),
        },
        StateDelta::InputChanged {
            text: "hi".to_string(),
            cursor: 2,
        },
        StateDelta::ScrollChanged {
            scroll: 7,
            follow: false,
        },
        StateDelta::SessionStatusChanged {
            session_id: "s".to_string(),
            working: false,
            finished_unseen: true,
        },
        StateDelta::ForegroundChanged {
            session_id: "s".to_string(),
        },
        StateDelta::SessionAdded(Box::new(sample_session_snapshot())),
        StateDelta::Toast {
            session: Some("s".into()),
            id: Some("notification-id".into()),
            kind: "error".to_string(),
            text: "nope".to_string(),
        },
    ];
    for d in &deltas {
        roundtrip(d);
    }
}

#[test]
fn keywire_roundtrips_through_crossterm() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    // A mapped key with modifiers survives KeyEvent -> KeyWire -> JSON ->
    // KeyWire -> KeyEvent exactly.
    let ev = KeyEvent::new(
        KeyCode::Char('a'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    let wire = KeyWire::from(ev);
    let json = serde_json::to_string(&wire).expect("serialize");
    let back: KeyWire = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(wire, back);
    let rebuilt = back.to_key_event();
    assert_eq!(rebuilt.code, KeyCode::Char('a'));
    assert!(rebuilt.modifiers.contains(KeyModifiers::CONTROL));
    assert!(rebuilt.modifiers.contains(KeyModifiers::SHIFT));
}

#[test]
fn stream_event_wire_projects_and_skips() {
    use crate::service::StreamEvent;
    // A turn-relevant event projects and round-trips.
    let done = StreamEventWire::from_event(&StreamEvent::Done).expect("Done projects");
    roundtrip(&done);
    let usage = StreamEventWire::from_event(&StreamEvent::Usage {
        prompt_tokens: 10,
        completion_tokens: 5,
        cached_tokens: 2,
        cost: 0.5,
    })
    .expect("Usage projects");
    roundtrip(&usage);
    // A client-local UI event is intentionally NOT transferable.
    assert!(
        StreamEventWire::from_event(&StreamEvent::EndpointsError {
            model_id: "m".to_string(),
            error: "x".to_string(),
        })
        .is_none(),
        "endpoint events must not cross the wire"
    );
}

#[test]
fn max_frame_bytes_is_64_mib() {
    assert_eq!(MAX_FRAME_BYTES, 64 * 1024 * 1024);
}

/// Each stage-3 `ModeSnapshot` payload (the secondary full-screen views + the
/// last filled stubs) survives serialize -> deserialize, so a remote client
/// reconstructs the same screen the daemon projected.
#[test]
fn mode_snapshot_stage3_variants_roundtrip() {
    use crate::model::usage::{ModelCostRange, RangeTotals, RoleSplit, SpendBucket, UsageData};

    // Usage: nav tokens + a populated ledger projection (both views' fields).
    let usage = ModeSnapshot::Usage(Box::new(UsageSnapshot {
        session_totals: None,
        view: "global".to_string(),
        range: "week".to_string(),
        metric: "tokens".to_string(),
        data: UsageData {
            totals: RangeTotals {
                cost: 1.25,
                tokens_in: 1000,
                tokens_cached: 100,
                tokens_out: 400,
                calls: 7,
            },
            top_models: vec![ModelCostRange {
                model_id: "openai/gpt-4o".to_string(),
                total_cost: 1.0,
                tokens_in: 800,
                tokens_cached: 80,
                tokens_out: 300,
                call_count: 5,
            }],
            role_split: RoleSplit {
                main_cost: 0.9,
                main_calls: 4,
                sub_cost: 0.35,
                sub_calls: 3,
            },
            heatmap_buckets: vec![SpendBucket {
                bucket_epoch: 1_700_000_000,
                cost: 0.5,
                tokens: 600,
            }],
            session_models: vec![],
            session_hourly: vec![],
            session_calls: 7,
        },
    }));
    roundtrip(&usage);

    // MessageRewind: newest-first entries + cursor.
    roundtrip(&ModeSnapshot::MessageRewind(RewindSnapshot {
        entries: vec![
            RewindEntrySnapshot {
                vec_index: 4,
                content: "latest".to_string(),
            },
            RewindEntrySnapshot {
                vec_index: 2,
                content: "earlier".to_string(),
            },
        ],
        selected: 1,
    }));

    // Effort: options + cursor + note.
    roundtrip(&ModeSnapshot::Effort(EffortSnapshot {
        options: vec!["default".to_string(), "high".to_string()],
        selected: 1,
        note: "model supports effort".to_string(),
    }));

    // Model command: role_pick submode + options + cursor + note.
    roundtrip(&ModeSnapshot::Model(Box::new(ModelCmdSnapshot {
        query: String::new(),
        filtered_indices: Vec::new(),
        from_roles: false,
        sub: "role_pick".to_string(),
        role: Some("main".to_string()),
        agent_name: None,
        options: vec![
            (None, "(inherit global)".to_string()),
            (
                Some("uuid-1".to_string()),
                "gpt-4o — openai/gpt-4o @ OpenAI".to_string(),
            ),
        ],
        cursor: 1,
        note: "pick a model for the main role".to_string(),
        lines: vec![],
    })));

    // Model command: help submode.
    roundtrip(&ModeSnapshot::Model(Box::new(ModelCmdSnapshot {
        query: String::new(),
        filtered_indices: Vec::new(),
        from_roles: false,
        sub: "help".to_string(),
        role: None,
        agent_name: None,
        options: vec![],
        cursor: 0,
        note: String::new(),
        lines: vec![
            "Usage: /model [role|agent]".to_string(),
            "  role  — pick a model for a role".to_string(),
            "  agent — pick a model for an agent".to_string(),
        ],
    })));

    // Model command: agent_pick submode.
    roundtrip(&ModeSnapshot::Model(Box::new(ModelCmdSnapshot {
        query: String::new(),
        filtered_indices: Vec::new(),
        from_roles: false,
        sub: "agent_pick".to_string(),
        role: None,
        agent_name: Some("explore".to_string()),
        options: vec![
            (None, "(inherit main)".to_string()),
            (
                Some("uuid-2".to_string()),
                "fast — gpt-4o-mini @ OpenAI".to_string(),
            ),
        ],
        cursor: 1,
        note: "pick a model for this agent".to_string(),
        lines: vec![],
    })));

    // SessionPicker: metadata list + query + filtered subset + cursor.
    roundtrip(&ModeSnapshot::SessionPicker(PickerSnapshot {
        query: "auth".to_string(),
        all: vec![SessionMetaSnapshot {
            id: "11111111-1111-4111-8111-111111111111".to_string(),
            name: "auth-refactor".to_string(),
            modified_secs: 1_700_000_500,
            message_count: 12,
            locked: false,
        }],
        filtered_idx: vec![0],
        selected: 0,
    }));

    // Agents: the largest payload — list + drafts + overlays + keyless catalogue.
    let agents = ModeSnapshot::Agents(Box::new(AgentsSnapshot {
        agents: vec![crate::ipc::proto::AgentEntry {
            name: "explore".to_string(),
            description: "scout the codebase".to_string(),
            ..crate::ipc::proto::AgentEntry::default()
        }],
        list_sel: 0,
        in_detail: true,
        mode: "edit".to_string(),
        field: "prompt".to_string(),
        editing: false,
        create_scope: "session".to_string(),
        draft_name: "explore".to_string(),
        draft_description: "scout the codebase".to_string(),
        draft_conditions: String::new(),
        draft_model_uuid: Some("model-uuid".to_string()),
        draft_model_legacy: None,
        draft_tools: "read, grep".to_string(),
        draft_body: "You are a scout.".to_string(),
        tool_picker: Some(ToolPickerSnapshot {
            options: vec!["read".to_string(), "grep".to_string()],
            checked: vec![true, false],
            cursor: 0,
            filter: String::new(),
        }),
        model_picker: Some(AgentModelPickerSnapshot {
            options: vec![(None, "(inherit main)".to_string())],
            cursor: 0,
        }),
        editor: Some((
            "prompt".to_string(),
            TextEditorSnapshot {
                lines: vec!["You are a scout.".to_string()],
                row: 0,
                col: 3,
                scroll: 0,
            },
        )),
        editor_clear_confirm: false,
        catalogue_models: vec![CatalogueModelSnapshot {
            uuid: "model-uuid".to_string(),
            name: "GPT-4o".to_string(),
            model_id: "openai/gpt-4o".to_string(),
            provider_uuid: "prov-uuid".to_string(),
        }],
        catalogue_providers: vec![CatalogueProviderSnapshot {
            uuid: "prov-uuid".to_string(),
            name: "OpenRouter".to_string(),
            endpoint: "https://openrouter.ai/api/v1".to_string(),
        }],
    }));
    roundtrip(&agents);
}

/// The `/settings` OAuth submenu's connect-flow projection ([`OAuthFlowSnapshot`])
/// and one connection draft ([`OAuthDraftSnapshot`], with its `status` field) —
/// every flow-state variant survives the wire round-trip.
#[test]
fn oauth_flow_and_draft_snapshot_roundtrip() {
    roundtrip(&OAuthFlowSnapshot {
        kind: "idle".to_string(),
        ..Default::default()
    });
    roundtrip(&OAuthFlowSnapshot {
        kind: "starting".to_string(),
        ..Default::default()
    });
    roundtrip(&OAuthFlowSnapshot {
        kind: "pick".to_string(),
        cursor: 2,
        ..Default::default()
    });
    roundtrip(&OAuthFlowSnapshot {
        kind: "codex_wait".to_string(),
        url: "https://auth.openai.com/oauth/authorize?...".to_string(),
        frame: 3,
        copied: true,
        ..Default::default()
    });
    roundtrip(&OAuthFlowSnapshot {
        kind: "codex_paste".to_string(),
        input: "eyJhbGciOi...".to_string(),
        ..Default::default()
    });
    roundtrip(&OAuthFlowSnapshot {
        kind: "kilo_wait".to_string(),
        url: "https://kilo.ai/device".to_string(),
        user_code: "ABCD-1234".to_string(),
        frame: 7,
        copied: true,
        ..Default::default()
    });
    roundtrip(&OAuthFlowSnapshot {
        kind: "failed".to_string(),
        error: "device login denied".to_string(),
        ..Default::default()
    });

    roundtrip(&OAuthDraftSnapshot {
        uuid: "11111111-1111-4111-8111-111111111111".to_string(),
        label: "codex (dev@example.com)".to_string(),
        provider: "codex".to_string(),
        key: "sk-fake".to_string(),
        status: "renews in 3d".to_string(),
    });
}

// ─── SDLC mode isolation projection tests ──────────────────────────────────
//
// These prove the snapshot projection mode-gates SDLC and Plan fields:
//   • SDLC fields only appear when agent_mode == Sdlc
//   • Plan todos only appear when agent_mode == Plan
//   • Cross-session rails never leak (session B's projection is independent)

use crate::app::state::AgentMode;
use crate::model::conversation::Conversation;
use crate::model::session::Session;
use crate::model::settings::Settings;

struct ProjectionFixture {
    state: crate::app::state::AppState,
    roots: Vec<std::path::PathBuf>,
}

impl std::ops::Deref for ProjectionFixture {
    type Target = crate::app::state::AppState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl std::ops::DerefMut for ProjectionFixture {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl Drop for ProjectionFixture {
    fn drop(&mut self) {
        for root in &self.roots {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

fn projection_session(
    tag: &str,
    goal: &str,
    open: usize,
    sealed: usize,
) -> (Session, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "koma-ipc-projection-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mission = serde_json::json!({
        "contract_version": 2,
        "id": format!("mission-{tag}"),
        "goal": goal,
        "non_goals": [],
        "acceptance": ["projection is authoritative"],
        "lane": "standard",
        "verify_plan": [],
        "human_gates": [],
        "human_gates_approved": [],
        "risks": [],
        "worktree_name": null,
        "branch": null,
        "worktree_path": null,
        "target_worktree_path": null,
        "target_branch": null,
        "target_head": null,
        "rationale": "test fixture",
        "phase": "execute",
        "approved": false,
        "hash": "fixture",
        "graph_hash": null,
        "needs_reapproval": false,
        "amendment_note": null
    });
    std::fs::write(
        root.join("mission.json"),
        serde_json::to_vec_pretty(&mission).unwrap(),
    )
    .unwrap();
    let conn = crate::model::msglog::open(&root).unwrap();
    crate::model::sdlc::graph::ensure_tables(&conn).unwrap();
    for i in 0..open {
        conn.execute(
            "INSERT INTO sdlc_nodes (id, title, status, notes, verify_bit, updated_at, owned_paths) VALUES (?1, ?2, 'pending', '', 0, 1, '[]')",
            rusqlite::params![format!("{tag}-open-{i}"), format!("{tag} open {i}")],
        )
        .unwrap();
    }
    for i in 0..sealed {
        conn.execute(
            "INSERT INTO sdlc_nodes (id, title, status, notes, verify_bit, updated_at, owned_paths) VALUES (?1, ?2, 'done', '', 1, 1, '[]')",
            rusqlite::params![format!("{tag}-sealed-{i}"), format!("{tag} sealed {i}")],
        )
        .unwrap();
    }
    drop(conn);
    let session = Session::new(
        format!("session-{tag}"),
        root.clone(),
        "pwd".into(),
        Settings::default(),
        Conversation::from_messages(vec![]),
    );
    (session, root)
}

/// Build two genuinely persisted sessions. Mission goal and L2 graph counts
/// are read by projection from each session's artifacts, never runtime caches.
fn build_two_session_state(
    mode_a: AgentMode,
    sdlc_phase_a: Option<&str>,
    mode_b: AgentMode,
) -> ProjectionFixture {
    let (session_a, root_a) = projection_session("a", "goal-a", 5, 3);
    let (session_b, root_b) = projection_session("b", "goal-b", 1, 1);
    let mut rest = crate::app::state::AppStateRest::default();
    rest.sessions[0].id = "session-a".to_string();
    rest.sessions[0].session = Some(session_a);
    rest.sessions[0].agent_mode = mode_a;
    rest.sessions[0].sdlc_phase = sdlc_phase_a.map(str::to_string);
    rest.sessions[0].sdlc_branch = Some("sdlc/feat-a".to_string());
    rest.sessions[0].plan_todos = vec![crate::app::mode::todo::TodoItem {
        content: "step 1".to_string(),
        status: crate::app::mode::todo::TodoStatus::Completed,
        priority: crate::app::mode::todo::TodoPriority::Medium,
        locked: false,
        node_id: None,
    }];
    let mut rt_b = crate::app::state::SessionRuntime::new();
    rt_b.id = "session-b".to_string();
    rt_b.session = Some(session_b);
    rt_b.agent_mode = mode_b;
    rt_b.sdlc_phase = Some("prepare".into());
    rt_b.sdlc_branch = Some("sdlc/feat-b".into());
    rest.sessions.push(rt_b);
    rest.foreground = 0;
    ProjectionFixture {
        state: crate::app::state::AppState { rest },
        roots: vec![root_a, root_b],
    }
}

#[test]
fn sdlc_to_auto_clears_sdlc_in_projection() {
    let state = build_two_session_state(AgentMode::Sdlc, Some("execute"), AgentMode::Auto);
    // Project session A (SDLC mode): SDLC fields should be present.
    let snap = crate::ipc::snapshot::projection::build_snapshot(&state);
    let session_a = &snap.sessions[0];
    assert_eq!(session_a.sdlc_phase.as_deref(), Some("execute"));
    assert_eq!(session_a.sdlc_branch.as_deref(), Some("sdlc/feat-a"));
    assert_eq!(session_a.sdlc_goal.as_deref(), Some("goal-a"));
    assert_eq!(session_a.sdlc_open, Some(5));
    assert_eq!(session_a.sdlc_sealed, Some(3));

    // Now change session A to Auto mode — SDLC fields must clear.
    let mut state2 = state;
    state2.rest.sessions[0].agent_mode = AgentMode::Auto;
    let snap2 = crate::ipc::snapshot::projection::build_snapshot(&state2);
    let session_a2 = &snap2.sessions[0];
    assert!(
        session_a2.sdlc_phase.is_none(),
        "SDLC phase cleared when mode=auto"
    );
    assert!(
        session_a2.sdlc_goal.is_none(),
        "SDLC goal cleared when mode=auto"
    );
    assert!(
        session_a2.sdlc_branch.is_none(),
        "SDLC branch cleared when mode=auto"
    );
    assert!(
        session_a2.sdlc_open.is_none(),
        "SDLC open cleared when mode=auto"
    );
    assert!(
        session_a2.sdlc_sealed.is_none(),
        "SDLC sealed cleared when mode=auto"
    );
}

#[test]
fn sdlc_to_plan_clears_sdlc_and_preserves_plan() {
    let mut state = build_two_session_state(AgentMode::Sdlc, Some("assess"), AgentMode::Auto);
    // Session A starts in SDLC
    let snap = crate::ipc::snapshot::projection::build_snapshot(&state);
    assert!(snap.sessions[0].sdlc_phase.is_some());
    // Fixture seeds plan_todos on the runtime; SDLC now projects them (graph mirror).
    assert_eq!(
        snap.sessions[0].plan_todos.len(),
        1,
        "SDLC mode projects plan_todos (graph checklist mirror)"
    );

    // Switch session A to Plan mode
    state.rest.sessions[0].agent_mode = AgentMode::Plan;
    let snap2 = crate::ipc::snapshot::projection::build_snapshot(&state);
    let sa = &snap2.sessions[0];
    assert!(sa.sdlc_phase.is_none(), "SDLC phase cleared when mode=plan");
    assert!(sa.sdlc_goal.is_none(), "SDLC goal cleared when mode=plan");
    assert_eq!(sa.plan_todos.len(), 1, "Plan todos projected in plan mode");
    assert_eq!(sa.plan_todos[0].content, "step 1");
}

#[test]
fn plan_to_auto_projects_session_todos_and_no_sdlc_leak() {
    let mut state = build_two_session_state(AgentMode::Plan, None, AgentMode::Auto);
    // Session A in Plan mode — plan todos present, SDLC clear
    let snap = crate::ipc::snapshot::projection::build_snapshot(&state);
    assert_eq!(snap.sessions[0].plan_todos.len(), 1);
    assert!(snap.sessions[0].sdlc_phase.is_none());

    // Switch session A to Auto — SDLC stays clear; session checklist still
    // projects (locked Plan rails are filtered). `set_agent_mode` restores
    // memory/TODO.md into the runtime mirror; this fixture keeps the
    // unlocked row to assert Auto Explore can show session todos.
    state.rest.sessions[0].agent_mode = AgentMode::Auto;
    let snap2 = crate::ipc::snapshot::projection::build_snapshot(&state);
    assert_eq!(
        snap2.sessions[0].plan_todos.len(),
        1,
        "session checklist still projects in Auto"
    );
    assert_eq!(snap2.sessions[0].plan_todos[0].content, "step 1");
    assert!(snap2.sessions[0].sdlc_phase.is_none());

    // Locked Plan rails must not appear in Auto even if the runtime mirror
    // still holds them (set_agent_mode drops the file; this is the projection backstop).
    state.rest.sessions[0]
        .plan_todos
        .push(crate::app::mode::todo::TodoItem {
            content: "serve plan to user".to_string(),
            status: crate::app::mode::todo::TodoStatus::Pending,
            priority: crate::app::mode::todo::TodoPriority::Low,
            locked: true,
            node_id: None,
        });
    let snap3 = crate::ipc::snapshot::projection::build_snapshot(&state);
    assert_eq!(snap3.sessions[0].plan_todos.len(), 1);
    assert_eq!(snap3.sessions[0].plan_todos[0].content, "step 1");
}

#[test]
fn cross_session_no_rail_leakage() {
    let mut state = build_two_session_state(AgentMode::Sdlc, Some("execute"), AgentMode::Sdlc);
    let snap = crate::ipc::snapshot::projection::build_snapshot(&state);
    let sa = &snap.sessions[0];
    let sb = &snap.sessions[1];
    assert_eq!(sa.sdlc_goal.as_deref(), Some("goal-a"));
    assert_eq!(sa.sdlc_open, Some(5));
    assert_eq!(sa.sdlc_sealed, Some(3));
    assert!(sb.sdlc_phase.is_none());
    assert!(sb.sdlc_goal.is_none());
    assert!(sb.sdlc_branch.is_none());
    assert!(sb.sdlc_open.is_none());
    assert!(sb.sdlc_sealed.is_none());
    assert!(sb.plan_todos.is_empty());

    state.rest.foreground = 1;
    let snap = crate::ipc::snapshot::projection::build_snapshot(&state);
    let sa = &snap.sessions[0];
    let sb = &snap.sessions[1];
    assert!(sa.sdlc_phase.is_none());
    assert!(sa.sdlc_goal.is_none());
    assert_eq!(sb.sdlc_phase.as_deref(), Some("prepare"));
    assert_eq!(sb.sdlc_goal.as_deref(), Some("goal-b"));
    assert_eq!(sb.sdlc_branch.as_deref(), Some("sdlc/feat-b"));
    assert_eq!(sb.sdlc_open, Some(1));
    assert_eq!(sb.sdlc_sealed, Some(1));
}

#[test]
fn context_usage_legacy_snapshots_remain_readable() {
    let session = sample_session_snapshot();

    let mut old_wire = serde_json::to_value(&session).unwrap();
    old_wire["context_usage"]
        .as_object_mut()
        .unwrap()
        .remove("drss_active");
    old_wire["context_usage"]
        .as_object_mut()
        .unwrap()
        .remove("cached_tokens");
    let old_usage: SessionSnapshot = serde_json::from_value(old_wire.clone()).unwrap();
    assert!(!old_usage.context_usage.unwrap().drss_active);
    assert!(old_usage.context_usage.unwrap().cached_tokens.is_none());
    old_wire.as_object_mut().unwrap().remove("context_usage");
    let legacy: SessionSnapshot = serde_json::from_value(old_wire).unwrap();
    assert!(legacy.context_usage.is_none());
    assert_eq!(legacy.tokens_in, session.tokens_in);
}

#[test]
fn context_usage_only_changes_trigger_client_refresh() {
    let prev = sample_snapshot();
    let mut next = prev.clone();
    next.sessions[0].context_usage.as_mut().unwrap().estimated = true;
    assert!(super::snapshot::diff(&prev, &next, None, None).needs_full);
    next = prev.clone();
    next.sessions[0]
        .context_usage
        .as_mut()
        .unwrap()
        .effective_window = 300_000;
    assert!(super::snapshot::diff(&prev, &next, None, None).needs_full);
    next = prev.clone();
    next.sessions[0].context_usage.as_mut().unwrap().drss_active = false;
    assert!(super::snapshot::diff(&prev, &next, None, None).needs_full);
    next = prev.clone();
    next.sessions[0]
        .context_usage
        .as_mut()
        .unwrap()
        .cached_tokens = Some(0);
    assert!(super::snapshot::diff(&prev, &next, None, None).needs_full);
    assert!(!super::snapshot::diff(&prev, &prev, None, None).needs_full);
}

#[test]
fn menu_exit_defaults_for_old_replies_and_roundtrips_new_replies() {
    let old: DaemonEvent =
        serde_json::from_str(r#"{"MenuResult":{"request_id":"old","error":null}}"#).unwrap();
    assert!(matches!(old, DaemonEvent::MenuResult { exit: false, .. }));
    let exit = DaemonEvent::MenuResult {
        request_id: "quit".into(),
        error: None,
        exit: true,
    };
    let bytes = serde_json::to_vec(&exit).unwrap();
    assert_eq!(serde_json::from_slice::<DaemonEvent>(&bytes).unwrap(), exit);
}

#[test]
fn turn_contract_wire_defaults_and_roundtrips() {
    let hello: DaemonEvent = serde_json::from_str(r#"{"Hello":{"version":"old"}}"#).unwrap();
    assert!(matches!(hello, DaemonEvent::Hello { protocol: 0, capabilities, .. } if capabilities.is_empty()));
    let hello = DaemonEvent::Hello {
        version: "fingerprint".into(), protocol: IPC_PROTOCOL_VERSION,
        capabilities: vec!["submit_turn".into(), "interrupt_turn".into(), "session_policy".into()],
    };
    assert_eq!(serde_json::from_str::<DaemonEvent>(&serde_json::to_string(&hello).unwrap()).unwrap(), hello);
    for request in [
        ClientRequest::SubmitTurn { request_id: "submit".into(), text: "hello".into() },
        ClientRequest::SubmitTurnWithAttachments { request_id: "owned".into(), text: "hello".into(), attachments: vec![TurnAttachmentInput::ImageFile { path: "/tmp/a.png".into() }] },
        ClientRequest::EnqueueFollowUp { request_id: "queue".into(), text: "next".into(), attachments: vec![TurnAttachmentInput::PastedText { text: "body".into(), name: Some("notes.txt".into()) }] },
        ClientRequest::InterruptAndSubmit { request_id: "replace".into(), turn_id: "logical".into(), text: "instead".into(), attachments: vec![] },
        ClientRequest::InterruptTurn { request_id: "stop".into(), turn_id: "logical".into() },
        ClientRequest::SetSessionPolicy { request_id: "policy".into(), plan: PlanPolicy::Forbid, approval: ApprovalPolicy::Reject },
    ] {
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(serde_json::from_value::<ClientRequest>(value).unwrap(), request);
    }
    let policy: ClientRequest = serde_json::from_str(r#"{"SetSessionPolicy":{"request_id":"p"}}"#).unwrap();
    assert!(matches!(policy, ClientRequest::SetSessionPolicy { plan: PlanPolicy::Allow, approval: ApprovalPolicy::Default, .. }));
    for state in [TurnState::Running, TurnState::Finished, TurnState::Interrupted, TurnState::Failed] {
        let record = TurnRecord { id: "logical".into(), state, error: None };
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["state"].as_str().unwrap(), format!("{state:?}").to_lowercase());
        assert_eq!(serde_json::from_value::<TurnRecord>(value).unwrap(), record);
    }
    for disposition in [TurnDisposition::Started, TurnDisposition::Queued, TurnDisposition::Rejected, TurnDisposition::Interrupted] {
        let result = DaemonEvent::TurnResult { request_id: "r".into(), disposition, turn_id: Some("logical".into()), reason: None };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["TurnResult"]["disposition"].as_str().unwrap(), format!("{disposition:?}").to_lowercase());
        assert_eq!(serde_json::from_value::<DaemonEvent>(value).unwrap(), result);
    }
    for variant in ["SubmitTurnWithAttachments", "EnqueueFollowUp", "InterruptAndSubmit"] {
        let value = serde_json::json!({ variant: {"request_id":"r", "text":"hello", "turn_id":"logical"} });
        let request: ClientRequest = serde_json::from_value(value).unwrap();
        assert!(match &request {
            ClientRequest::SubmitTurnWithAttachments { attachments, .. }
            | ClientRequest::EnqueueFollowUp { attachments, .. }
            | ClientRequest::InterruptAndSubmit { attachments, .. } => attachments.is_empty(),
            _ => false,
        });
        roundtrip(&request);
    }
    for (attachment, kind) in [
        (TurnAttachmentInput::ImageFile { path: "/tmp/a.png".into() }, "image_file"),
        (TurnAttachmentInput::PastedText { text: "body".into(), name: None }, "pasted_text"),
    ] {
        assert_eq!(serde_json::to_value(&attachment).unwrap()["kind"], kind);
        roundtrip(&attachment);
    }
    for interrupted_turn_id in [None, Some("old".into())] {
        roundtrip(&DaemonEvent::InterruptAndSubmitResult {
            request_id: "replace".into(), interrupted_turn_id,
            disposition: TurnDisposition::Rejected, turn_id: None, reason: Some("failed".into()),
        });
    }
    assert_eq!(serde_json::from_str::<ClientRequest>(r#"{"SubmitTurn":{"request_id":"old","text":"hi"}}"#).unwrap(),
        ClientRequest::SubmitTurn { request_id: "old".into(), text: "hi".into() });
    assert_eq!(serde_json::from_str::<ClientRequest>(r#"{"SubmitInput":{"text":"hi"}}"#).unwrap(),
        ClientRequest::SubmitInput { text: "hi".into() });
    let old = serde_json::to_value(sample_session_snapshot()).unwrap();
    assert!(old.get("turn").is_none());
    let old: SessionSnapshot = serde_json::from_value(old).unwrap();
    assert!(old.turn.is_none());
    assert!(serde_json::to_value(RunState::default()).unwrap().get("turn").is_none());
}

#[test]
fn turn_projection_changes_force_full_snapshot() {
    let mut fixture = build_two_session_state(AgentMode::Auto, None, AgentMode::Auto);
    let before = crate::ipc::snapshot::build_snapshot(&fixture.state);
    let id = fixture.state.rest.sessions[0].begin_turn();
    let running = crate::ipc::snapshot::build_snapshot(&fixture.state);
    assert_eq!(running.sessions[0].turn.as_ref().unwrap().id, id);
    assert!(crate::ipc::snapshot::diff(&before, &running, None, None).needs_full);
    fixture.state.rest.sessions[0].complete_turn(TurnState::Finished, None);
    let finished = crate::ipc::snapshot::build_snapshot(&fixture.state);
    assert_eq!(finished.sessions[0].turn.as_ref().unwrap().state, TurnState::Finished);
    assert_eq!(finished.sessions[0].turn.as_ref().unwrap().id, id);
    assert!(crate::ipc::snapshot::diff(&running, &finished, None, None).needs_full);

}

fn progress_diff(prev: &StateSnapshot, next: &StateSnapshot) -> super::snapshot::DiffResult {
    super::snapshot::diff_for_client(prev, next, None, None, super::snapshot::DiffOpts { progress_deltas: true, session_patch: false, history_window: true })
}

#[test]
fn appended_history_and_counters_become_one_progress_delta() {
    use crate::dto::chat::{ChatMessage, Role};
    let prev = sample_snapshot();
    let mut next = prev.clone();
    let reply = ChatMessage::new(Role::Assistant, "done");
    next.sessions[0].messages.push(reply.clone());
    next.sessions[0].tokens_out += 10;
    next.sessions[0].cost += 0.5;
    assert!(super::snapshot::diff(&prev, &next, None, None).needs_full);
    let result = progress_diff(&prev, &next);
    assert!(!result.needs_full);
    let [StateDelta::SessionProgress { session_id, from_index, messages, tokens_out, cost, .. }] = result.deltas.as_slice() else {
        panic!("expected one SessionProgress, got {:?}", result.deltas);
    };
    assert_eq!(session_id, &next.sessions[0].id);
    assert_eq!(*from_index, prev.sessions[0].messages.len());
    assert_eq!(messages, &vec![reply]);
    assert_eq!(*tokens_out, next.sessions[0].tokens_out);
    assert_eq!(*cost, next.sessions[0].cost);
}

#[test]
fn stream_start_and_end_ride_progress_and_plain_tokens_stay_small() {
    use crate::dto::chat::{ChatMessage, Role};
    let mut idle = sample_snapshot();
    idle.sessions[0].streaming = None;
    idle.sessions[0].stream_reasoning.clear();
    let mut started = idle.clone();
    started.sessions[0].streaming = Some(String::new());
    assert!(super::snapshot::diff(&idle, &started, None, None).needs_full);
    assert!(matches!(progress_diff(&idle, &started).deltas.as_slice(),
        [StateDelta::SessionProgress { from_index, messages, streaming: Some(s), .. }] if *from_index == 1 && messages.is_empty() && s.is_empty()));

    let mut streamed = started.clone();
    streamed.sessions[0].streaming = Some("partial".into());
    assert!(matches!(progress_diff(&started, &streamed).deltas.as_slice(),
        [StateDelta::TokenAppended { text, .. }] if text == "partial"));

    let mut committed = streamed.clone();
    committed.sessions[0].streaming = None;
    committed.sessions[0].messages.push(ChatMessage::new(Role::Assistant, "partial"));
    let result = progress_diff(&streamed, &committed);
    assert!(!result.needs_full);
    assert!(matches!(result.deltas.as_slice(),
        [StateDelta::SessionProgress { streaming: None, messages, .. }] if messages.len() == 1));
}

#[test]
fn replaced_history_and_structural_changes_still_resync_progress_clients() {
    use crate::dto::chat::{ChatMessage, Role};
    let mut prev = sample_snapshot();
    prev.sessions[0].messages.push(ChatMessage::new(Role::Assistant, "one"));
    let mut rewound = prev.clone();
    rewound.sessions[0].messages.truncate(1);
    assert!(progress_diff(&prev, &rewound).needs_full);
    let mut edited_last = prev.clone();
    edited_last.sessions[0].messages[1].content = "changed".into();
    assert!(progress_diff(&prev, &edited_last).needs_full);
    let mut compacted = prev.clone();
    compacted.sessions[0].messages[0].content = "[summary]".into();
    compacted.sessions[0].messages.push(ChatMessage::new(Role::User, "next"));
    assert!(progress_diff(&prev, &compacted).needs_full);
    let mut approval = prev.clone();
    approval.sessions[0].awaiting_approval = !approval.sessions[0].awaiting_approval;
    approval.sessions[0].messages.push(ChatMessage::new(Role::User, "next"));
    assert!(progress_diff(&prev, &approval).needs_full);
    let mut reasoning_only = prev.clone();
    reasoning_only.sessions[0].committed_reasoning = vec![None, Some("late".into())];
    assert!(progress_diff(&prev, &reasoning_only).needs_full);
    assert!(progress_diff(&prev, &prev).deltas.is_empty());
}

#[test]
fn progress_delta_and_opt_in_roundtrip() {
    use crate::dto::chat::{ChatMessage, Role};
    roundtrip(&ClientRequest::SetProgressDeltas { enabled: true });
    let session = sample_session_snapshot();
    roundtrip(&DaemonEvent::Delta(StateDelta::SessionProgress {
        session_id: session.id.clone(),
        from_index: 3,
        messages: vec![ChatMessage::new(Role::Tool, "result")],
        streaming: None,
        stream_reasoning: String::new(),
        turn: Some(TurnRecord { id: "t".into(), state: TurnState::Running, error: None }),
        tokens_in: 1,
        tokens_out: 2,
        tokens_cached: 0,
        cost: 0.25,
        context_usage: session.context_usage,
    }));
}

// ─── session_patch clients: lean projection + SessionPatch / SubagentToken / GlobalPatch ──

fn patch_opts(session_patch: bool) -> super::snapshot::DiffOpts {
    super::snapshot::DiffOpts { progress_deltas: true, session_patch, history_window: true }
}

/// The sample snapshot with no viewer / panel open and one attached sub-agent.
fn patch_base() -> StateSnapshot {
    let mut snap = sample_snapshot();
    snap.global.agent_viewer = None;
    snap.global.subagents_open = false;
    snap
}

fn lean(mut snap: StateSnapshot) -> StateSnapshot {
    super::snapshot::lean_for_client(&mut snap);
    snap
}

/// Diff `prev` -> `next` as a `session_patch` client (lean baselines) and as a plain one.
fn both(prev: &StateSnapshot, next: &StateSnapshot) -> (super::snapshot::DiffResult, super::snapshot::DiffResult) {
    let patched = super::snapshot::diff_for_client(&lean(prev.clone()), &lean(next.clone()), None, None, patch_opts(true));
    let plain = super::snapshot::diff_for_client(prev, next, None, None, patch_opts(false));
    (patched, plain)
}

fn only_session_patch(result: &super::snapshot::DiffResult) -> &SessionPatch {
    assert!(!result.needs_full, "unexpected full: {result:?}");
    match result.deltas.as_slice() {
        [StateDelta::SessionPatch(p)] => p,
        other => panic!("expected one SessionPatch, got {other:?}"),
    }
}

#[test]
fn client_sync_and_patch_deltas_roundtrip() {
    roundtrip(&ClientRequest::Attach { foreground_id: None, cwd: None, sync: None });
    roundtrip(&ClientRequest::Attach {
        foreground_id: Some("a".into()),
        cwd: None,
        sync: Some(ClientSync { progress_deltas: true, session_patch: true, history_window: None }),
    });
    let old: ClientRequest = serde_json::from_str(r#"{"Attach":{"foreground_id":null,"cwd":"/w"}}"#).unwrap();
    assert_eq!(old, ClientRequest::Attach { foreground_id: None, cwd: Some("/w".into()), sync: None });
    let json = serde_json::to_value(ClientRequest::Attach { foreground_id: None, cwd: None, sync: None }).unwrap();
    assert!(json["Attach"].get("sync").is_none());
    let partial: ClientRequest = serde_json::from_str(r#"{"Attach":{"foreground_id":null,"cwd":null,"sync":{"session_patch":true}}}"#).unwrap();
    assert_eq!(partial, ClientRequest::Attach {
        foreground_id: None,
        cwd: None,
        sync: Some(ClientSync { progress_deltas: false, session_patch: true, history_window: None }),
    });

    let agent = sample_session_snapshot().subagents[0].clone();
    let json = serde_json::to_value(&agent).unwrap();
    assert!(json.get("messages_base").is_none(), "{json}");
    let mut cut = agent.clone();
    cut.messages_base = 7;
    assert_eq!(serde_json::to_value(&cut).unwrap()["messages_base"], 7);
    roundtrip(&cut);

    let session = sample_session_snapshot();
    roundtrip(&DaemonEvent::Delta(StateDelta::SessionPatch(Box::new(SessionPatch {
        session_id: session.id.clone(),
        name: session.name.clone(),
        cwd: session.cwd.clone(),
        waiting: true,
        awaiting_approval: true,
        approval_reason: Some("why".into()),
        pending_tool_calls: session.pending_tool_calls.clone(),
        tool_idx: 1,
        subagents: Some(vec![agent.clone()]),
        subagent_bodies: vec![SubagentBody {
            id: 1,
            messages_base: 3,
            messages: agent.messages.clone(),
            committed_reasoning: vec![Some("r".into())],
        }],
        pending_subagents: session.pending_subagents.clone(),
        plan_todos: session.plan_todos.clone(),
        sdlc_open: Some(2),
        ..SessionPatch::default()
    }))));
    roundtrip(&DaemonEvent::Delta(StateDelta::SessionPatch(Box::default())));
    roundtrip(&DaemonEvent::Delta(StateDelta::SubagentToken { session_id: "s".into(), id: 2, text: "tok".into() }));
    roundtrip(&DaemonEvent::Delta(StateDelta::GlobalPatch(Box::new(GlobalPatch::of(&sample_global_snapshot())))));
    let json = serde_json::to_value(StateDelta::GlobalPatch(Box::default())).unwrap();
    assert!(json.get("GlobalPatch").is_some(), "{json}");
    let json = serde_json::to_value(StateDelta::SessionPatch(Box::default())).unwrap();
    assert!(json["SessionPatch"].get("subagents").is_none(), "{json}");
}

#[test]
fn lean_projection_keeps_only_the_viewed_body() {
    let mut snap = patch_base();
    let mut second = snap.sessions[0].subagents[0].clone();
    second.id = 2;
    second.live_text = "x".repeat(1000);
    snap.sessions[0].subagents.push(second);
    snap.global.agent_viewer = Some(1);
    let shaped = lean(snap.clone());
    let [a, b] = shaped.sessions[0].subagents.as_slice() else { panic!() };
    assert!(a.messages.is_empty() && a.transcript.is_empty() && a.committed_reasoning.is_empty());
    assert_eq!(a.live_text, snap.sessions[0].subagents[0].live_text);
    assert_eq!(b.messages, snap.sessions[0].subagents[1].messages, "viewed body kept");
    assert!(b.transcript.is_empty());
    assert_eq!(b.live_text.len(), 1000);
    // A non-foreground session has no viewed agent.
    let mut other = snap.clone();
    other.foreground_id = Some("elsewhere".into());
    assert!(lean(other).sessions[0].subagents.iter().all(|a| a.messages.is_empty()));
    // Head cut is on a char boundary.
    let mut wide = patch_base();
    wide.sessions[0].subagents[0].live_text = "é".repeat(400);
    assert_eq!(lean(wide).sessions[0].subagents[0].live_text.chars().count(), 256);
}

#[test]
fn non_viewed_agent_tokens_patch_inside_the_head_and_go_silent_past_it() {
    let mut prev = patch_base();
    prev.sessions[0].subagents[0].live_text = "a".repeat(10);
    let mut next = prev.clone();
    next.sessions[0].subagents[0].live_text = "a".repeat(100);
    let (patched, plain) = both(&prev, &next);
    let patch = only_session_patch(&patched);
    let rows = patch.subagents.as_ref().expect("rows");
    assert_eq!(rows[0].live_text.len(), 100);
    assert!(rows[0].messages.is_empty() && rows[0].transcript.is_empty());
    assert!(patch.subagent_bodies.is_empty());
    assert!(plain.needs_full);

    prev.sessions[0].subagents[0].live_text = "b".repeat(300);
    next.sessions[0].subagents[0].live_text = "b".repeat(5000);
    let (patched, plain) = both(&prev, &next);
    assert_eq!(patched, super::snapshot::DiffResult::default(), "no frame at all");
    assert!(plain.needs_full);
}

#[test]
fn viewed_agent_append_is_a_subagent_token() {
    let mut prev = patch_base();
    prev.global.agent_viewer = Some(0);
    let mut next = prev.clone();
    next.sessions[0].subagents[0].live_text.push_str(" more");
    let (patched, plain) = both(&prev, &next);
    assert!(!patched.needs_full);
    assert!(matches!(patched.deltas.as_slice(),
        [StateDelta::SubagentToken { session_id, id: 1, text }] if text == " more" && session_id == &next.sessions[0].id));
    assert!(plain.needs_full);
}

#[test]
fn tool_steps_and_approval_are_session_patches() {
    use crate::dto::chat::{FunctionCall, ToolCall};
    let mut idle = patch_base();
    idle.sessions[0].pending_tool_calls.clear();
    idle.sessions[0].tool_idx = 0;
    let call = |id: &str| ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: FunctionCall { name: "read".into(), arguments: "{}".into() },
    };
    let mut set = idle.clone();
    set.sessions[0].pending_tool_calls = vec![call("a"), call("b")];
    let mut bumped = set.clone();
    bumped.sessions[0].tool_idx = 1;
    let cleared = idle.clone();
    for (prev, next, idx) in [(&idle, &set, 0), (&set, &bumped, 1), (&bumped, &cleared, 0)] {
        let (patched, plain) = both(prev, next);
        let patch = only_session_patch(&patched);
        assert_eq!(patch.pending_tool_calls, next.sessions[0].pending_tool_calls);
        assert_eq!(patch.tool_idx, idx);
        assert!(patch.subagents.is_none() && patch.subagent_bodies.is_empty());
        assert!(plain.needs_full);
    }

    let mut asking = idle.clone();
    asking.sessions[0].awaiting_approval = true;
    let mut reason = asking.clone();
    reason.sessions[0].approval_reason = Some("writes outside the workspace".into());
    for (prev, next) in [(&idle, &asking), (&asking, &reason)] {
        let (patched, plain) = both(prev, next);
        let patch = only_session_patch(&patched);
        assert_eq!(patch.awaiting_approval, next.sessions[0].awaiting_approval);
        assert_eq!(patch.approval_reason, next.sessions[0].approval_reason);
        assert!(plain.needs_full);
    }

    // Fields not diffed for plain clients still patch a patch client.
    let mut planned = idle.clone();
    planned.sessions[0].plan_todos.clear();
    planned.sessions[0].sdlc_open = Some(9);
    planned.sessions[0].waiting = !planned.sessions[0].waiting;
    let (patched, plain) = both(&idle, &planned);
    let patch = only_session_patch(&patched);
    assert!(patch.plan_todos.is_empty() && patch.sdlc_open == Some(9));
    assert!(plain.deltas.is_empty() && !plain.needs_full, "unchanged for plain clients");
}

#[test]
fn palette_typing_is_a_global_patch() {
    let prev = patch_base();
    let mut sel = prev.clone();
    sel.global.palette_sel += 1;
    let mut commands = prev.clone();
    commands.global.command_palette = vec![("/model".into(), "Pick a model".into())];
    let mut files = prev.clone();
    files.global.file_palette = Some(vec!["a.rs".into()]);
    for next in [&sel, &commands, &files] {
        let (patched, plain) = both(&prev, next);
        assert!(!patched.needs_full);
        let [StateDelta::GlobalPatch(g)] = patched.deltas.as_slice() else {
            panic!("expected one GlobalPatch, got {:?}", patched.deltas);
        };
        assert_eq!(**g, GlobalPatch::of(&next.global));
        assert!(plain.needs_full);
    }
}

#[test]
fn opening_the_viewer_sends_a_cut_body() {
    use crate::dto::chat::{ChatMessage, Role};
    let mut prev = patch_base();
    let agent = &mut prev.sessions[0].subagents[0];
    agent.messages = (0..500).map(|i| ChatMessage::new(Role::Assistant, format!("{i:04}{}", "m".repeat(4092)))).collect();
    agent.committed_reasoning = (0..500).map(|i| (i % 2 == 0).then(|| "r".to_string())).collect();
    agent.live_text = "L".repeat(100 * 1024);
    let mut next = prev.clone();
    next.global.agent_viewer = Some(0);
    let (patched, plain) = both(&prev, &next);
    assert!(plain.needs_full);
    assert!(!patched.needs_full);
    let [StateDelta::GlobalPatch(g), StateDelta::SessionPatch(p)] = patched.deltas.as_slice() else {
        panic!("expected GlobalPatch then SessionPatch, got {:?}", patched.deltas.len());
    };
    assert_eq!(g.agent_viewer, Some(0));
    let [body] = p.subagent_bodies.as_slice() else { panic!("one body") };
    assert_eq!(body.id, 1);
    assert!(body.messages.len() <= super::snapshot::lean::VIEWED_AGENT_MESSAGES);
    let bytes: usize = body.messages.iter().map(|m| m.content.len()).sum();
    assert!(bytes <= super::snapshot::lean::VIEWED_AGENT_BYTES, "{bytes}");
    assert_eq!(body.messages_base + body.messages.len(), 500);
    assert_eq!(body.messages_base, 460);
    assert_eq!(body.messages[0].content[..4], *"0460");
    assert_eq!(body.committed_reasoning.len(), body.messages.len());
    assert_eq!(body.committed_reasoning[0], Some("r".into()));
    // The row's live text is the 64 KiB tail; it carried the 256-char head before.
    let rows = p.subagents.as_ref().expect("rows changed: live text head -> tail");
    assert_eq!(rows[0].live_text.len(), super::snapshot::lean::VIEWED_AGENT_LIVE_BYTES);
    assert!(rows[0].messages.is_empty());

    // A full snapshot for the same client is cut the same way; the baseline is not.
    let base = lean(next.clone());
    let mut wire = base.clone();
    super::snapshot::trim_for_wire(&mut wire);
    let a = &wire.sessions[0].subagents[0];
    assert_eq!((a.messages_base, a.messages.len()), (460, 40));
    assert_eq!(a.live_text.len(), super::snapshot::lean::VIEWED_AGENT_LIVE_BYTES);
    assert_eq!(base.sessions[0].subagents[0].messages.len(), 500);

    // Closing the viewer drops the body (an empty one rides along).
    let (patched, _) = both(&next, &prev);
    let [StateDelta::GlobalPatch(_), StateDelta::SessionPatch(p)] = patched.deltas.as_slice() else {
        panic!("expected GlobalPatch then SessionPatch");
    };
    assert!(matches!(p.subagent_bodies.as_slice(), [b] if b.messages.is_empty()));
}

#[test]
fn oversized_single_message_still_ships_one() {
    use crate::dto::chat::{ChatMessage, Role};
    let mut snap = patch_base();
    snap.global.agent_viewer = Some(0);
    snap.sessions[0].subagents[0].messages = vec![
        ChatMessage::new(Role::User, "small"),
        ChatMessage::new(Role::Assistant, "x".repeat(400 * 1024)),
    ];
    let mut wire = lean(snap);
    super::snapshot::trim_for_wire(&mut wire);
    let a = &wire.sessions[0].subagents[0];
    assert_eq!((a.messages_base, a.messages.len()), (1, 1));
}

#[test]
fn rewind_and_structural_changes_still_resync_patch_clients() {
    use crate::dto::chat::{ChatMessage, Role};
    let mut prev = patch_base();
    prev.sessions[0].messages.push(ChatMessage::new(Role::Assistant, "one"));
    let mut rewound = prev.clone();
    rewound.sessions[0].messages.truncate(1);
    let (patched, plain) = both(&prev, &rewound);
    assert!(patched.needs_full && plain.needs_full);
    let mut themed = prev.clone();
    themed.global.theme = "dark".into();
    themed.global.palette_sel += 1;
    let (patched, _) = both(&prev, &themed);
    assert!(patched.needs_full);
    let mut added = prev.clone();
    added.sessions.push(sample_session_snapshot());
    added.sessions[1].id = "other".into();
    assert!(both(&prev, &added).0.needs_full);
    // Unchanged: nothing for anyone.
    let (patched, plain) = both(&prev, &prev);
    assert_eq!(patched, super::snapshot::DiffResult::default());
    assert_eq!(plain, super::snapshot::DiffResult::default());
}

#[test]
fn patch_precedes_progress_in_one_tick() {
    use crate::dto::chat::{ChatMessage, Role};
    let prev = patch_base();
    let mut next = prev.clone();
    next.sessions[0].tool_idx += 1;
    next.sessions[0].messages.push(ChatMessage::new(Role::Tool, "out"));
    next.global.palette_sel += 1;
    let (patched, _) = both(&prev, &next);
    assert!(matches!(patched.deltas.as_slice(),
        [StateDelta::GlobalPatch(_), StateDelta::SessionPatch(_), StateDelta::SessionProgress { .. }]),
        "{:?}", patched.deltas);
}

// ─── history_window clients: tail window, GetHistory paging, history epochs ──

#[test]
fn history_window_wire_shapes_roundtrip() {
    use crate::dto::chat::{ChatMessage, Role};
    let attach = ClientRequest::Attach {
        foreground_id: None,
        cwd: None,
        sync: Some(ClientSync {
            progress_deltas: true,
            session_patch: true,
            history_window: Some(HistoryWindow { tail_messages: 120, tail_bytes: 2 << 20 }),
        }),
    };
    roundtrip(&attach);
    let json = serde_json::to_value(&attach).unwrap();
    assert_eq!(json["Attach"]["sync"]["history_window"], serde_json::json!({"tail_messages": 120, "tail_bytes": 2097152}));
    // No window: the key is absent, so older daemons see the same Attach as before.
    let plain = serde_json::to_value(ClientSync { progress_deltas: true, session_patch: true, history_window: None }).unwrap();
    assert!(plain.get("history_window").is_none());

    let get = ClientRequest::GetHistory {
        request_id: "h1".into(),
        session_id: "s".into(),
        before: Some(380),
        after: None,
        max_messages: 200,
        max_bytes: 1 << 20,
    };
    roundtrip(&get);
    assert_eq!(serde_json::to_value(&get).unwrap(), serde_json::json!({"GetHistory": {
        "request_id": "h1", "session_id": "s", "before": 380, "after": null,
        "max_messages": 200, "max_bytes": 1048576}}));
    // `before` / `after` may be omitted.
    let omitted: ClientRequest = serde_json::from_str(r#"{"GetHistory":{"request_id":"h","session_id":"s","after":5,"max_messages":1,"max_bytes":1}}"#).unwrap();
    assert!(matches!(omitted, ClientRequest::GetHistory { before: None, after: Some(5), .. }));

    let page = DaemonEvent::HistoryPage {
        request_id: "h1".into(),
        session_id: "s".into(),
        from_index: 180,
        total: 500,
        history_epoch: 1_765_000_000_000_001,
        messages: vec![ChatMessage::new(Role::User, "old")],
    };
    roundtrip(&page);
    let v = serde_json::to_value(&page).unwrap();
    assert_eq!(v["HistoryPage"]["from_index"], 180);
    assert_eq!(v["HistoryPage"]["total"], 500);
    assert_eq!(v["HistoryPage"]["history_epoch"], 1_765_000_000_000_001u64);
}

#[test]
fn session_snapshot_window_fields_are_skipped_when_zero() {
    let plain = sample_session_snapshot();
    let v = serde_json::to_value(&plain).unwrap();
    for key in ["messages_base", "messages_total", "history_epoch"] {
        assert!(v.get(key).is_none(), "{key} must be absent when zero");
    }
    let mut windowed = plain.clone();
    windowed.messages_base = 7;
    windowed.messages_total = 8;
    windowed.history_epoch = 42;
    roundtrip(&windowed);
    let v = serde_json::to_value(&windowed).unwrap();
    assert_eq!((v["messages_base"].as_u64(), v["messages_total"].as_u64(), v["history_epoch"].as_u64()), (Some(7), Some(8), Some(42)));
    // An older daemon's snapshot (no fields) decodes as zeros.
    let back: SessionSnapshot = serde_json::from_value(serde_json::to_value(&plain).unwrap()).unwrap();
    assert_eq!((back.messages_base, back.messages_total, back.history_epoch), (0, 0, 0));
}

fn msgs(spec: &str, size: usize) -> Vec<crate::dto::chat::ChatMessage> {
    use crate::dto::chat::{ChatMessage, Role};
    spec.chars()
        .map(|c| {
            let role = match c {
                'u' => Role::User,
                'a' => Role::Assistant,
                't' => Role::Tool,
                _ => Role::System,
            };
            ChatMessage::new(role, "x".repeat(size))
        })
        .collect()
}

#[test]
fn tail_window_selector_limits_and_tool_rule() {
    use super::snapshot::window::tail_start;
    let w = |m, b| HistoryWindow { tail_messages: m, tail_bytes: b };
    // Message limit.
    let h = msgs("suauauauau", 10);
    assert_eq!(tail_start(&h, w(4, 1 << 20)), 6);
    // Byte limit (clamped to at least 64 KiB): 30 KiB messages, 2 fit.
    let big = msgs("uauauau", 30 * 1024);
    assert_eq!(tail_start(&big, w(100, 1)), 5);
    // At least one message, even when it alone exceeds the budget.
    let huge = msgs("ua", 1 << 20);
    assert_eq!(tail_start(&huge, w(100, 64 * 1024)), 1);
    // Zero messages asked: clamped to one.
    assert_eq!(tail_start(&h, w(0, 1 << 20)), 9);
    // Never opens on a tool result: moved forward past it.
    let tools = msgs("uattau", 10);
    assert_eq!(tail_start(&tools, w(3, 1 << 20)), 4);
    // Only tool results in the window: extended back to the call instead.
    let trailing = msgs("uattt", 10);
    assert_eq!(tail_start(&trailing, w(1, 1 << 20)), 1);
    // Everything fits; empty history.
    assert_eq!(tail_start(&h, w(100, 1 << 20)), 0);
    assert_eq!(tail_start(&[], w(1, 1)), 0);
}

#[test]
fn history_page_selector_limits_edges_and_tool_rule() {
    use super::snapshot::window::page_range;
    let h = msgs("suauauauau", 10);
    // before: the range ending at i.
    assert_eq!(page_range(&h, Some(6), None, 3, 1 << 20), 3..6);
    assert_eq!(page_range(&h, Some(6), None, 100, 1 << 20), 0..6);
    assert_eq!(page_range(&h, Some(0), None, 10, 1 << 20), 0..0);
    assert_eq!(page_range(&h, Some(10), None, 2, 1 << 20), 8..10);
    assert_eq!(page_range(&h, Some(99), None, 2, 1 << 20), 8..10);
    // after: the range starting at i.
    assert_eq!(page_range(&h, None, Some(2), 3, 1 << 20), 2..5);
    assert_eq!(page_range(&h, None, Some(0), 2, 1 << 20), 0..2);
    assert_eq!(page_range(&h, None, Some(10), 2, 1 << 20), 10..10);
    assert_eq!(page_range(&h, None, Some(8), 100, 1 << 20), 8..10);
    // Byte limit; a single message over max_bytes still comes back alone.
    assert_eq!(page_range(&h, Some(10), None, 100, 25), 8..10);
    assert_eq!(page_range(&h, Some(10), None, 100, 1), 9..10);
    assert_eq!(page_range(&h, None, Some(3), 100, 0), 3..4);
    // Never starts on a tool result when an earlier non-tool message exists.
    let t = msgs("uatttau", 10);
    assert_eq!(page_range(&t, Some(5), None, 2, 1 << 20), 1..5);
    assert_eq!(page_range(&t, None, Some(3), 2, 1 << 20), 1..5);
    let only_tools = msgs("tt", 10);
    assert_eq!(page_range(&only_tools, Some(2), None, 1, 1 << 20), 1..2);
    // Limits are clamped.
    let long = msgs(&"ua".repeat(1500), 1);
    assert_eq!(page_range(&long, Some(3000), None, usize::MAX, usize::MAX).len(), 2000);
    let wide = msgs("uau", 3 << 20);
    assert_eq!(page_range(&wide, Some(3), None, 100, usize::MAX), 2..3);
}

#[test]
fn diff_reports_rewritten_sessions_only_for_history_rewrites() {
    use crate::dto::chat::{ChatMessage, Role};
    let mut prev = sample_snapshot();
    prev.sessions[0].messages.push(ChatMessage::new(Role::Assistant, "one"));
    prev.sessions[0].committed_reasoning = vec![None, None];
    let id = prev.sessions[0].id.clone();
    let opts = super::snapshot::DiffOpts { progress_deltas: true, session_patch: true, history_window: true };
    let run = |next: &StateSnapshot| super::snapshot::diff_for_client(&prev, next, None, None, opts);
    let plain = |next: &StateSnapshot| super::snapshot::diff(&prev, next, None, None);

    let mut rewound = prev.clone();
    rewound.sessions[0].messages.truncate(1);
    rewound.sessions[0].committed_reasoning.truncate(1);
    assert_eq!(run(&rewound).rewritten, vec![id.clone()]);
    // Without `history_window` the scan is skipped.
    assert!(plain(&rewound).rewritten.is_empty());

    let mut edited = prev.clone();
    edited.sessions[0].messages[1].content = "changed".into();
    assert_eq!(run(&edited).rewritten, vec![id.clone()]);

    let mut reasoning = prev.clone();
    reasoning.sessions[0].committed_reasoning[1] = Some("late".into());
    assert_eq!(run(&reasoning).rewritten, vec![id.clone()]);

    // A rewrite together with another structural change is still reported.
    let mut themed_rewind = rewound.clone();
    themed_rewind.global.theme = "other".into();
    assert_eq!(run(&themed_rewind).rewritten, vec![id.clone()]);

    // An in-place system-prompt rewrite is not a history rewrite (still a full snapshot).
    let mut sys_prev = prev.clone();
    sys_prev.sessions[0].messages.insert(0, ChatMessage::new(Role::System, "prompt v1"));
    sys_prev.sessions[0].committed_reasoning.insert(0, None);
    let mut sys_next = sys_prev.clone();
    sys_next.sessions[0].messages[0].content = "prompt v2".into();
    let r = super::snapshot::diff_for_client(&sys_prev, &sys_next, None, None, opts);
    assert!(r.needs_full && r.rewritten.is_empty());
    // ...but a change below the system message still is one.
    let mut sys_edit = sys_next.clone();
    sys_edit.sessions[0].messages[1].content = "changed".into();
    let r = super::snapshot::diff_for_client(&sys_prev, &sys_edit, None, None, opts);
    assert_eq!(r.rewritten, vec![id.clone()]);

    let mut appended = prev.clone();
    appended.sessions[0].messages.push(ChatMessage::new(Role::User, "two"));
    appended.sessions[0].committed_reasoning.push(None);
    let r = run(&appended);
    assert!(!r.needs_full && r.rewritten.is_empty());
    // Even a plain client's full snapshot for an append is not a rewrite.
    let r = plain(&appended);
    assert!(r.needs_full && r.rewritten.is_empty());

    let mut patched = prev.clone();
    patched.sessions[0].tool_idx += 1;
    patched.sessions[0].awaiting_approval = !patched.sessions[0].awaiting_approval;
    assert!(run(&patched).rewritten.is_empty());
    assert!(plain(&patched).rewritten.is_empty());

    let mut themed = prev.clone();
    themed.global.theme = "other".into();
    let r = run(&themed);
    assert!(r.needs_full && r.rewritten.is_empty());
}

#[test]
fn window_snapshot_cuts_only_the_wire_copy() {
    use super::snapshot::window::window_snapshot;
    let mut snap = sample_snapshot();
    snap.sessions[0].messages = msgs("suatau", 10);
    snap.sessions[0].committed_reasoning = (0..6).map(|i| Some(format!("r{i}"))).collect();
    let before = snap.clone();
    let wire = window_snapshot(&mut snap, HistoryWindow { tail_messages: 3, tail_bytes: 1 << 20 }, |_| 9);
    assert_eq!(snap, before, "the baseline keeps its full history");
    let s = &wire.sessions[0];
    // The 3-message tail starts on the tool result at 3, so it moves forward to 4.
    assert_eq!((s.messages_base, s.messages_total, s.history_epoch), (4, 6, 9));
    assert_eq!(s.messages, before.sessions[0].messages[4..]);
    assert_eq!(s.committed_reasoning, before.sessions[0].committed_reasoning[4..]);
    let mut rest = wire.sessions[0].clone();
    rest.messages = before.sessions[0].messages.clone();
    rest.committed_reasoning = before.sessions[0].committed_reasoning.clone();
    rest.messages_base = 0;
    rest.messages_total = 0;
    rest.history_epoch = 0;
    assert_eq!(rest, before.sessions[0], "every other field is copied unchanged");
}

#[test]
fn lean_zeroes_steps_of_hidden_agents_unless_panel_open() {
    let mut prev = patch_base();
    prev.sessions[0].subagents[0].steps = 1;
    let mut next = prev.clone();
    next.sessions[0].subagents[0].steps = 2;
    let closed = super::snapshot::diff_for_client(&lean(prev.clone()), &lean(next.clone()), None, None, patch_opts(true));
    assert!(!closed.needs_full && closed.deltas.is_empty(), "{closed:?}");
    prev.global.subagents_open = true;
    next.global.subagents_open = true;
    let open = super::snapshot::diff_for_client(&lean(prev), &lean(next), None, None, patch_opts(true));
    assert!(!open.deltas.is_empty(), "{open:?}");
}

// ─── plan limits (ClaudeAI Plan readout) ────────────────────────────────────

fn sample_plan_limits() -> crate::service::claude_sub::PlanLimits {
    use crate::service::claude_sub::{PlanLimits, PlanWindow};
    PlanLimits {
        windows: vec![
            PlanWindow { kind: "five_hour".into(), pct: 12, resets_at: 1_900_000_000, status: "allowed".into() },
            PlanWindow { kind: "seven_day".into(), pct: 62, resets_at: 1_900_500_000, status: "allowed_warning".into() },
        ],
        overage: false,
    }
}

#[test]
fn plan_limits_absent_from_the_wire_when_none_and_roundtrip_when_set() {
    let plain = sample_session_snapshot();
    let v = serde_json::to_value(&plain).unwrap();
    assert!(v.get("plan_limits").is_none(), "plan_limits must be absent when None");
    // An older daemon's snapshot (no field) decodes as None.
    let back: SessionSnapshot = serde_json::from_value(v).unwrap();
    assert!(back.plan_limits.is_none());

    let mut plan = plain.clone();
    plan.plan_limits = Some(sample_plan_limits());
    roundtrip(&plan);
    let v = serde_json::to_value(&plan).unwrap();
    assert_eq!(v["plan_limits"]["windows"][0]["kind"], "five_hour");
    assert_eq!(v["plan_limits"]["windows"][1]["pct"], 62);
    assert_eq!(v["plan_limits"]["overage"], false);
    let decoded: SessionSnapshot = serde_json::from_value(v).unwrap();
    assert_eq!(decoded.plan_limits, plan.plan_limits);

    // The patch carries it the same way: absent when None, present when set.
    let patch = SessionPatch { session_id: "s".into(), ..Default::default() };
    assert!(serde_json::to_value(&patch).unwrap().get("plan_limits").is_none());
    let patch = SessionPatch { plan_limits: Some(sample_plan_limits()), ..patch };
    roundtrip(&StateDelta::SessionPatch(Box::new(patch)));
}

#[test]
fn plan_limits_change_patches_or_resyncs() {
    let idle = patch_base();
    let mut week = idle.clone();
    let mut only_week = sample_plan_limits();
    only_week.windows.remove(0);
    week.sessions[0].plan_limits = Some(only_week.clone());
    let mut both_windows = week.clone();
    both_windows.sessions[0].plan_limits = Some(sample_plan_limits());
    let cleared = idle.clone();
    for (prev, next) in [(&idle, &week), (&week, &both_windows), (&both_windows, &cleared)] {
        let (patched, plain) = both(prev, next);
        let patch = only_session_patch(&patched);
        assert_eq!(patch.plan_limits, next.sessions[0].plan_limits);
        assert!(plain.needs_full, "a plain client resyncs on a limits change");
    }
    // Unchanged limits produce nothing.
    let (patched, plain) = both(&week, &week.clone());
    assert!(patched.deltas.is_empty() && !patched.needs_full);
    assert!(plain.deltas.is_empty() && !plain.needs_full);
}
