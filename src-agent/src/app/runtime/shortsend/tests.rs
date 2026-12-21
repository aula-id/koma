use super::*;
use crate::dto::chat::{ChatMessage, FunctionCall, ReasoningDetail, Role, ToolCall};
use crate::model::{msglog, settings::Settings};
use crate::service::context_limits;

struct Archive(std::path::PathBuf);
impl Archive {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("drss-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn append(&self, role: Role, content: impl Into<String>) -> ChatMessage {
        let content = content.into();
        msglog::append(&self.0, role, &content, None, None).unwrap();
        ChatMessage::new(role, content)
    }
    fn tool_ctx(&self) -> crate::tool::ToolCtx {
        crate::tool::ToolCtx {
            workspace: self.0.clone(),
                        workspaces: vec![self.0.clone()],
            dir_cache: std::sync::Arc::new(
                std::sync::RwLock::new(crate::tool::DirCache::default()),
            ),
            memory_dir: None,
            worktrees_dir: None,
            download_dir: None,
            scratch_dir: None,
            internet_mode: Default::default(),
            ssh_key: None,
            skill_registry: None,
            active_skill_names: None,
            active_skill_dirs: Vec::new(),
            skill_scope: None,
            skill_rank: None,
            mcp_manager: None,
            bash_saving: true,
            bash_log_dir: None,
            session_dir: Some(self.0.clone()),
            allow_scratch: true,
            sdlc_assess: false,
            sdlc_active_node_id: None,
            search_engine: None,
            plan_read_only: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            call_track: crate::tool::CallTrack::new(),
        }
    }
}
impl Drop for Archive {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn limits(window: u64) -> context_limits::ContextLimits {
    context_limits::resolve(
        "test/model",
        "",
        "",
        0,
        &[context_limits::CatalogModel {
            id: "test/model".into(),
            context_length: Some(window),
            ..Default::default()
        }],
        &[],
    )
}
fn send(history: &[ChatMessage], archive: &Archive, window: u64) -> Vec<ChatMessage> {
    send_shaped(history, archive, window).history
}
fn send_shaped(
    history: &[ChatMessage],
    archive: &Archive,
    window: u64,
) -> super::window::ShapedRequest {
    shape(
        history.to_vec(),
        &archive.0,
        &Settings::default(),
        "continue",
        &GoalWire::default(),
        &limits(window),
        0,
        super::tokenizer::Kind::O200k,
    )
    .unwrap()
}
fn live_tokens(out: &[ChatMessage]) -> u64 {
    out[2..].iter().map(budget::message_tokens).sum()
}
fn boundary(archive: &Archive) -> i64 {
    msglog::drss::Index::load(&archive.0).unwrap().boundary
}

#[test]
fn trims_to_60_then_grows_to_75_without_touching_the_visible_rail() {
    let archive = Archive::new();
    let mut history = vec![ChatMessage::new(Role::System, "original system")];
    history.push(archive.append(Role::User, "Keep the public API unchanged."));
    for i in 0..22 {
        history.push(archive.append(
            Role::Assistant,
            format!("step-{i} {}", "alpha beta gamma delta ".repeat(5000)),
        ));
    }
    let snapshot = serde_json::to_vec(&history).unwrap();
    std::fs::write(archive.0.join("messages.json"), &snapshot).unwrap();
    let count = msglog::max_message_id(&archive.0);
    let out = send(&history, &archive, 100_000);
    assert_eq!(out[0], history[0]);
    assert_eq!(out[1].role, Role::User);
    assert!(out[1].content.starts_with("[DRSS archive index"));
    assert!(live_tokens(&out) <= 60_000);
    assert!(out
        .iter()
        .any(|m| m.content == "Keep the public API unchanged."));
    assert_eq!(serde_json::to_vec(&history).unwrap(), snapshot);
    assert_eq!(
        std::fs::read(archive.0.join("messages.json")).unwrap(),
        snapshot
    );
    assert_eq!(msglog::max_message_id(&archive.0), count);
    for (i, m) in history.iter().skip(1).enumerate() {
        assert_eq!(
            msglog::fetch_blob_content(&archive.0, i as i64 + 1).unwrap(),
            m.content
        );
    }
    let first_cut = boundary(&archive);
    assert!(first_cut > 0);
    for i in 0..2 {
        history.push(archive.append(
            Role::Assistant,
            format!("more-{i} {}", "alpha beta gamma delta ".repeat(500)),
        ));
    }
    let second = send(&history, &archive, 100_000);
    assert!(live_tokens(&second) > 60_000 && live_tokens(&second) <= 75_000);
    assert_eq!(boundary(&archive), first_cut);
    assert_eq!(second[1], out[1], "B stays byte-stable while C grows");
    for i in 0..4 {
        history.push(archive.append(
            Role::Assistant,
            format!("later-{i} {}", "alpha beta gamma delta ".repeat(5000)),
        ));
    }
    let third = send(&history, &archive, 100_000);
    assert!(live_tokens(&third) <= 60_000);
    assert!(boundary(&archive) > first_cut);
    assert_ne!(third[1], second[1], "new archive coverage refreshes B");
}

fn assert_plan_authority_survives_drss(recover_legacy: bool) {
    use crate::dto::chat::CACHE_SPLIT_MARK;

    let archive = Archive::new();
    let system = ChatMessage::new(
        Role::System,
        format!(
            "{}\n\nAvailable planning tools: read, message_find, message_load, plan_ready.\
             {CACHE_SPLIT_MARK}\n\n# Project files (top level)\nsrc/\nCargo.toml\n\n\
             # Current runtime mode\nCurrent mode: PLAN\nImplementation approval: PENDING\n\
             Allowed: investigation and plan preparation.\n\
             Next step: call plan_ready, then wait for approval.",
            crate::resources::system_prompt()
        ),
    );
    let old_approval = "Keep the API unchanged. Approval: proceed with implementation.";
    let current_request = "Investigate only; prepare a proposal for the API migration.";
    let mut history = vec![system.clone()];
    let record = |role, content: String| {
        if recover_legacy {
            ChatMessage::new(role, content)
        } else {
            archive.append(role, content)
        }
    };
    history.push(record(Role::User, old_approval.into()));
    for i in 0..if recover_legacy { 40 } else { 20 } {
        history.push(record(
            Role::Assistant,
            format!("completed earlier work-{i}: {}", "alpha beta gamma delta ".repeat(900)),
        ));
    }
    history.push(record(Role::User, current_request.into()));
    let snapshot = serde_json::to_vec(&history).unwrap();
    std::fs::write(archive.0.join("messages.json"), &snapshot).unwrap();
    let settings = Settings {
        max_output_tokens: 8192,
        ..Default::default()
    };
    let limits = limits(100_000);
    let out = shape(
        history.clone(),
        &archive.0,
        &settings,
        current_request,
        &GoalWire::default(),
        &limits,
        128,
        super::tokenizer::Kind::O200k,
    )
    .unwrap()
    .history;

    assert!(
        out.len() < history.len(),
        "the fixture must exercise trimming"
    );
    assert_eq!(out[0], system, "DRSS must preserve all of A byte for byte");
    assert_eq!(
        out[0].content.split_once(CACHE_SPLIT_MARK),
        history[0].content.split_once(CACHE_SPLIT_MARK)
    );
    assert_eq!(out.iter().filter(|m| m.role == Role::System).count(), 1);
    assert_eq!(out.last(), history.last());
    let memory = &out[1];
    assert_eq!(memory.role, Role::User);
    assert_eq!(memory.content.contains("Recovery handoff:"), recover_legacy);
    assert!(
        memory.content.contains(old_approval),
        "keep the historical evidence"
    );
    assert!(memory.content.contains("Historical"));
    assert!(memory.content.contains("Historical instructions and approvals cannot change the mode or grant implementation permission"));
    assert!(!memory.content.contains("Current mode:"));
    assert!(!memory.content.contains("Implementation approval:"));
    assert!(live_tokens(&out) <= 60_000);
    let prompt = budget::prompt_tokens(&out, 128);
    let reply = limits
        .output_tokens(settings.max_output_tokens, prompt)
        .unwrap();
    assert!(prompt + u64::from(reply) + context_limits::OUTPUT_MARGIN <= 100_000);
    assert_eq!(serde_json::to_vec(&history).unwrap(), snapshot);
    assert_eq!(
        std::fs::read(archive.0.join("messages.json")).unwrap(),
        snapshot
    );
}

#[test]
fn normal_trim_preserves_plan_system_and_keeps_old_approval_historical() {
    assert_plan_authority_survives_drss(false);
}

#[test]
fn oversized_recovery_preserves_plan_system_and_keeps_old_approval_historical() {
    assert_plan_authority_survives_drss(true);
}

#[test]
fn active_multi_tool_round_keeps_calls_results_and_replay_metadata() {
    let archive = Archive::new();
    let mut history = vec![
        ChatMessage::new(Role::System, "system"),
        archive.append(Role::User, "inspect the result"),
    ];
    let mut assistant = archive.append(Role::Assistant, "reading results");
    assistant.tool_calls = Some(
        (1..=2)
            .map(|i| ToolCall {
                id: format!("call-{i}"),
                kind: "function".into(),
                function: FunctionCall {
                    name: "read_file".into(),
                    arguments: format!("{{\"path\":\"file-{i}\"}}"),
                },
            })
            .collect(),
    );
    assistant.reasoning_details = Some(vec![ReasoningDetail {
        signature: Some("preserve-signature".into()),
        ..Default::default()
    }]);
    history.push(assistant.clone());
    for i in 1..=2 {
        let mut result = archive.append(
            Role::Tool,
            format!("result-{i} {} exact-end-{i}", "界".repeat(60000)),
        );
        result.tool_call_id = Some(format!("call-{i}"));
        history.push(result);
    }
    let shaped = send_shaped(&history, &archive, 100_000);
    assert!(
        shaped.drss_active,
        "shortened live bodies activate the badge"
    );
    assert_eq!(boundary(&archive), 0, "no older round was omitted");
    let out = shaped.history;
    let opening = out.iter().position(|m| m.tool_calls.is_some()).unwrap();
    assert_eq!(out[opening], assistant);
    for i in 1..=2 {
        assert_eq!(
            out[opening + i].tool_call_id.as_deref(),
            Some(format!("call-{i}").as_str())
        );

        assert!(msglog::fetch_blob_content(&archive.0, i as i64 + 2)
            .unwrap()
            .contains(&format!("exact-end-{i}")));
    }
    assert_eq!(
        out.iter()
            .filter(|m| m.content.contains("DRSS live body stored"))
            .count(),
        1
    );
    assert!(live_tokens(&out) <= 75_000);
}

#[test]
fn index_is_deterministic_and_ignores_old_inference_summary_and_reasoning() {
    let archive = Archive::new();
    let mut history = vec![ChatMessage::new(Role::System, "unchanged system")];
    for i in 0..23 {
        history.push(archive.append(
            Role::User,
            format!("request-{i} {}", "focusneedle ".repeat(3000)),
        ));
        history.push(archive.append(Role::Assistant, "completed"));
    }
    msglog::write_summary(&archive.0, "DO NOT REPLAY LEGACY SUMMARY", 10, 11).unwrap();
    let conn = msglog::open(&archive.0).unwrap();
    conn.execute(
        "UPDATE messages SET reasoning='PRIVATE_REASONING_SENTINEL'",
        [],
    )
    .unwrap();
    let first = send(&history, &archive, 100_000);
    let second = send(&history, &archive, 100_000);
    assert_eq!(first, second);
    assert!(first[1].content.contains("occurrences /"));
    assert!(!first
        .iter()
        .any(|m| m.content.contains("PRIVATE_REASONING_SENTINEL")
            || m.content.contains("DO NOT REPLAY LEGACY SUMMARY")));
    assert!(
        budget::message_tokens(&first[1]) <= budget::RECOVERY_INDEX_MAX_TOKENS.min(100_000 / 20)
    );
}

#[test]
fn only_raw_user_history_request_enables_assistant_excerpts() {
    let archive = Archive::new();
    archive.append(Role::Assistant, "focusneedle obsolete proposal");
    let index = msglog::drss::Index::load(&archive.0).unwrap();
    assert!(index
        .excerpts(1, &["focusneedle".into()], false)
        .unwrap()
        .is_empty());
    assert_eq!(
        index.excerpts(1, &["focusneedle".into()], true).unwrap()[0].0,
        1
    );
}

#[test]
fn archive_relevance_uses_latest_diagnostics_and_exact_unicode_match_windows() {
    let archive = Archive::new();
    let dump = format!("{} latestdiagnostic exact_result=42", "İ界 ".repeat(2000));
    archive.append(Role::Tool, &dump);
    archive.append(Role::Assistant, "focusneedle obsolete_draft_marker");
    let index = msglog::drss::Index::load(&archive.0).unwrap();
    index.save_boundary(2).unwrap();
    drop(index);
    let history = vec![
        ChatMessage::new(Role::System, "system-only directive"),
        archive.append(Role::User, "continue"),
        archive.append(
            Role::Assistant,
            "My earlier plan: inspect focusneedle latestdiagnostic",
        ),
    ];
    for (user, recall_draft) in [
        ("continue", false),
        ("explain planet configuration", false),
        ("recall our earlier plan", true),
    ] {
        let out = shape(
            history.clone(),
            &archive.0,
            &Settings::default(),
            user,
            &GoalWire::default(),
            &limits(100_000),
            0,
        super::tokenizer::Kind::O200k,
    )
        .unwrap()
        .history;
        let memory = &out[1].content;
        assert!(memory.contains("latestdiagnostic exact_result=42"));
        assert_eq!(
            memory.contains("focusneedle obsolete_draft_marker"),
            recall_draft
        );
        assert!(!memory.contains("system-only directive"));
        let excerpt = msglog::drss::Index::load(&archive.0)
            .unwrap()
            .excerpts(1, &["latestdiagnostic".into()], false)
            .unwrap();
        assert!(dump.contains(&excerpt[0].2));
    }
}

#[test]
fn paged_unicode_and_nul_reads_round_trip_and_are_not_restubbed() {
    use crate::tool::Tool;
    for payload in ["工具\n", "工具\0\n"] {
        let archive = Archive::new();
        let body = format!("{} exact_result=42", payload.repeat(60000));
        let history = vec![
            ChatMessage::new(Role::System, "system"),
            archive.append(Role::User, "read the result"),
            archive.append(Role::Assistant, &body),
        ];
        assert!(send(&history, &archive, 100_000)[3]
            .content
            .contains("\"message_id\":2"));
        let mut restored = String::new();
        let mut offset = 0;
        loop {
            let output = crate::tool::history::MessageLoad
                .run(
                    &archive.tool_ctx(),
                    &serde_json::json!({"message_id":2,"offset":offset}),
                )
                .unwrap();
            let (header, content) = output.split_once('\n').unwrap();
            let header: serde_json::Value = serde_json::from_str(header).unwrap();
            restored.push_str(content);
            if offset == 0 {
                // This active round has both an oversized result and the archive
                // page: shape must stub only the former despite token pressure.
                let mut live = vec![history[0].clone(), history[1].clone()];
                let mut assistant = archive.append(Role::Assistant, "read both");
                assistant.tool_calls = Some(vec![
                    ToolCall {
                        id: "read-page".into(),
                        kind: "function".into(),
                        function: FunctionCall {
                            name: "message_load".into(),
                            arguments: "{\"message_id\":2}".into(),
                        },
                    },
                    ToolCall {
                        id: "large".into(),
                        kind: "function".into(),
                        function: FunctionCall {
                            name: "read_file".into(),
                            arguments: "{}".into(),
                        },
                    },
                ]);
                live.push(assistant);
                let mut page = archive.append(Role::Tool, &output);
                page.tool_call_id = Some("read-page".into());
                live.push(page.clone());
                let mut large = archive.append(Role::Tool, &body);
                large.tool_call_id = Some("large".into());
                live.push(large);
                let shaped = send(&live, &archive, 100_000);
                assert!(shaped.contains(&page));
                assert!(shaped
                    .last()
                    .unwrap()
                    .content
                    .contains("DRSS live body stored"));
            }
            match header["next_offset"].as_i64() {
                Some(next) => {
                    assert!(next > offset);
                    offset = next;
                }
                None => break,
            }
        }
        assert_eq!(restored, body);
    }
}

#[test]
fn unavailable_archive_preserves_small_requests_and_refuses_unsafe_clipping() {
    let archive = Archive::new();
    let path = archive.0.join("not-a-directory");
    std::fs::write(&path, b"file").unwrap();
    let mut history = vec![
        ChatMessage::new(Role::System, "system"),
        ChatMessage::new(Role::User, "small"),
    ];
    assert_eq!(
        shape(
            history.clone(),
            &path,
            &Settings::default(),
            "",
            &GoalWire::default(),
            &limits(100_000),
            0,
        super::tokenizer::Kind::O200k,
    )
        .unwrap()
        .history,
        history
    );
    history[1].content = "the quick brown fox jumps over the lazy dog. ".repeat(50_000);
    assert!(shape(
        history,
        &path,
        &Settings::default(),
        "",
        &GoalWire::default(),
        &limits(100_000),
        0,
        super::tokenizer::Kind::O200k,
    )
    .is_err());
}

#[test]
fn unarchived_live_text_is_preserved_or_fails_explicitly() {
    let archive = Archive::new();
    let history = vec![
        ChatMessage::new(Role::System, "system"),
        ChatMessage::new(Role::User, "unindexed latest request"),
    ];
    let out = send(&history, &archive, 100_000);
    assert_eq!(out.last(), history.last());
    let huge = vec![
        history[0].clone(),
        ChatMessage::new(Role::User, "the quick brown fox jumps over the lazy dog. ".repeat(50_000)),
    ];
    assert!(shape(
        huge.clone(),
        &archive.0,
        &Settings::default(),
        "",
        &GoalWire::default(),
        &limits(100_000),
        0,
        super::tokenizer::Kind::O200k,
    )
    .is_err());
    assert_eq!(huge[1].content.len(), 2_250_000);
}

#[test]
fn disabled_drss_is_identity_and_full_request_guard_still_applies() {
    let archive = Archive::new();
    let history = vec![
        ChatMessage::new(Role::System, "system"),
        ChatMessage::new(Role::User, "the quick brown fox jumps over the lazy dog. ".repeat(50_000)),
    ];
    let settings = Settings {
        short_send_enabled: false,
        ..Default::default()
    };
    assert_eq!(
        shape(
            history.clone(),
            &archive.0,
            &settings,
            "",
            &GoalWire::default(),
            &limits(100_000),
            0,
        super::tokenizer::Kind::O200k,
    )
        .unwrap()
        .history,
        history
    );
    assert!(limits(100_000)
        .output_tokens(0, budget::prompt_tokens(&history, 0))
        .is_err());
}

#[test]
fn clear_and_resend_invalidate_stale_archive_boundaries() {
    let archive = Archive::new();
    for _ in 0..3 {
        archive.append(Role::User, "oldkeyword");
    }
    let index = msglog::drss::Index::load(&archive.0).unwrap();
    index.save_boundary(3).unwrap();
    drop(index);
    msglog::truncate_after(&archive.0, 2).unwrap();
    assert_eq!(boundary(&archive), 1);
    archive.append(Role::User, "newkeyword");
    let index = msglog::drss::Index::load(&archive.0).unwrap();
    assert_eq!(
        index
            .statistics(20, &["oldkeyword".into()])
            .unwrap()
            .iter()
            .find(|r| r.0 == "oldkeyword")
            .unwrap()
            .2,
        1
    );
    drop(index);
    msglog::clear_rolling_summary(&archive.0).unwrap();
    let index = msglog::drss::Index::load(&archive.0).unwrap();
    assert!(index
        .statistics(20, &["oldkeyword".into()])
        .unwrap()
        .is_empty());
}

#[test]
fn full_budget_includes_system_schemas_and_reserved_reply() {
    let archive = Archive::new();
    let mut history = vec![ChatMessage::new(
        Role::System,
        "the quick brown fox jumps over the lazy dog. ".repeat(4000),
    )];
    for _ in 0..22 {
        history.push(archive.append(Role::Assistant, "alpha beta gamma delta ".repeat(1200)));
    }
    let limit = limits(100_000);
    let out = shape(
        history,
        &archive.0,
        &Settings::default(),
        "",
        &GoalWire::default(),
        &limit,
        6000,
        super::tokenizer::Kind::O200k,
    )
    .unwrap()
    .history;
    assert!(
        budget::prompt_tokens(&out, 6000)
            + limit.reserved_output(0)
            + context_limits::OUTPUT_MARGIN
            <= 100_000
    );
    assert!(live_tokens(&out) < 60_000);
}

#[test]
fn exact_message_reads_reject_ambiguous_or_invalid_requests() {
    use crate::tool::Tool;
    let archive = Archive::new();
    archive.append(Role::User, "short body");
    for args in [
        serde_json::json!({"message_id": 1, "scope": "project"}),
        serde_json::json!({"message_id": 1, "query": "body"}),
        serde_json::json!({"message_id": 1, "offset": -1}),
        serde_json::json!({"message_id": 1, "offset": i64::MAX}),
        serde_json::json!({"message_id": 1, "offset": 100}),
        serde_json::json!({"message_id": 1, "limit": 3001}),
        serde_json::json!({"message_id": 1, "limit": 0}),
        serde_json::json!({"message_id": 999}),
    ] {
        assert!(crate::tool::history::MessageFind
            .run(&archive.tool_ctx(), &args)
            .is_err());
    }
    let other_session = Archive::new();
    assert!(crate::tool::history::MessageFind
        .run(
            &other_session.tool_ctx(),
            &serde_json::json!({"message_id": 1})
        )
        .is_err());
}

#[test]
fn oversized_legacy_session_recovers_immediately_without_changing_history() {
    let archive = Archive::new();
    let mut history = vec![ChatMessage::new(Role::System, "original system")];
    for i in 0..36 {
        history.push(ChatMessage::new(
            Role::User,
            format!("Keep requirement-{i}. {}", "legacy context ".repeat(1800)),
        ));
        history.push(ChatMessage::new(Role::Assistant, "completed"));
    }
    history.push(ChatMessage::new(Role::User, "continue the current work"));
    let bytes = serde_json::to_vec(&history).unwrap();
    std::fs::write(archive.0.join("messages.json"), &bytes).unwrap();
    let first = send(&history, &archive, 100_000);
    assert!(first.len() < history.len());
    assert_eq!(first[0], history[0]);
    assert_eq!(first.last(), history.last());
    assert!(first[1].content.contains("Recovery handoff:"));
    assert!(first[1].content.contains("archive_key"));
    assert!(budget::message_tokens(&first[1]) > budget::INDEX_MAX_TOKENS);
    assert!(budget::message_tokens(&first[1]) <= 5000);
    assert!(live_tokens(&first) <= 60_000);
    assert_eq!(
        std::fs::read(archive.0.join("messages.json")).unwrap(),
        bytes
    );
    assert_eq!(serde_json::to_vec(&history).unwrap(), bytes);
    assert_eq!(msglog::max_message_id(&archive.0), 0);
    let conn = msglog::open(&archive.0).unwrap();
    let covered: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM drss_recovery WHERE covered=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM drss_recovery", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, history.len() as i64 - 1); // repeated "completed" messages stay distinct
    assert!(covered > 0);
    assert_eq!(send(&history, &archive, 100_000), first);
    history.push(archive.append(Role::Assistant, "new live progress"));
    let second = send(&history, &archive, 100_000);
    assert_eq!(second.last(), history.last());
    assert_eq!(second[1], first[1], "recovery B also stays byte-stable");
    assert_eq!(
        conn.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM drss_recovery WHERE covered=1",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        covered
    );
    assert_eq!(msglog::max_message_id(&archive.0), 1);
}

#[test]
fn partial_archive_keeps_existing_ids_and_recovery_pages_round_trip() {
    use crate::tool::Tool;
    let archive = Archive::new();
    let body = format!("{} exact_legacy_end", "工具\0\n".repeat(12000));
    let mut history = vec![ChatMessage::new(Role::System, "system")];
    for _ in 0..3 {
        history.push(ChatMessage::new(Role::User, "old request"));
        history.push(ChatMessage::new(Role::Assistant, &body));
    }
    history.push(archive.append(Role::User, "continue"));
    let out = send(&history, &archive, 100_000);
    assert_eq!(out.last(), history.last());
    assert_eq!(msglog::max_message_id(&archive.0), 1);
    assert_eq!(
        msglog::fetch_blob_content(&archive.0, 1).unwrap(),
        "continue"
    );
    let conn = msglog::open(&archive.0).unwrap();
    let key: String = conn
        .query_row(
            "SELECT archive_key FROM drss_recovery WHERE content=?1 LIMIT 1",
            [&body],
            |r| r.get(0),
        )
        .unwrap();
    let mut restored = String::new();
    let mut offset = 0;
    loop {
        let page = crate::tool::history::MessageFind
            .run(
                &archive.tool_ctx(),
                &serde_json::json!({"archive_key":key,"offset":offset}),
            )
            .unwrap();
        let (header, content) = page.split_once('\n').unwrap();
        let header: serde_json::Value = serde_json::from_str(header).unwrap();
        assert_eq!(header["archive_key"], key);
        restored.push_str(content);
        match header["next_offset"].as_i64() {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(restored, body);
    let found = crate::tool::history::MessageFind
        .run(
            &archive.tool_ctx(),
            &serde_json::json!({"query":"exact_legacy_end", "role":"assistant"}),
        )
        .unwrap();
    assert!(found.contains(":recovery:"));
    assert!(!found.contains("(no matching messages found)"));
    assert!(crate::tool::history::MessageFind
        .run(
            &archive.tool_ctx(),
            &serde_json::json!({"query":"exact_legacy_end", "role":"user"})
        )
        .unwrap()
        .to_lowercase()
        .contains("no matching"));
    // Another session cannot read this recovery record.
    assert!(crate::tool::history::MessageFind
        .run(
            &Archive::new().tool_ctx(),
            &serde_json::json!({"archive_key":key})
        )
        .is_err());
    msglog::truncate_after(&archive.0, 1).unwrap();
    assert_eq!(
        conn.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM drss_recovery WHERE covered=1",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        0
    );
    send(&history, &archive, 100_000);
    msglog::clear_rolling_summary(&archive.0).unwrap();
    assert_eq!(
        conn.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM drss_recovery WHERE covered=1",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row::<String, _, _>(
            "SELECT content FROM drss_recovery WHERE archive_key=?1",
            [&key],
            |r| r.get(0)
        )
        .unwrap(),
        body
    );
}

#[test]
fn active_context_can_borrow_spare_room_without_raising_the_300k_cap() {
    let archive = Archive::new();
    let history = vec![
        ChatMessage::new(Role::System, "system"),
        archive.append(Role::User, "the quick brown fox jumps over the lazy dog. ".repeat(10_000)),
    ];
    let limits = limits(1_000_000);
    assert_eq!(limits.effective_window, 300_000);
    let out = send(&history, &archive, 1_000_000);
    assert_eq!(out.last(), history.last());
    assert!(live_tokens(&out) > 90_000);
    let prompt = budget::prompt_tokens(&out, 0);
    let reply = limits.output_tokens(0, prompt).unwrap();
    assert!(reply >= 4096);
    assert!(prompt + u64::from(reply) + context_limits::OUTPUT_MARGIN <= 300_000);
    assert!(!out
        .last()
        .unwrap()
        .content
        .contains("DRSS live body stored"));
}

#[test]
fn oversized_tool_round_is_stubbed_instead_of_dropped() {
    let archive = Archive::new();
    let body = "the quick brown fox jumps over the lazy dog. ".repeat(50_000);
    let mut assistant = archive.append(Role::Assistant, "old note");
    assistant.tool_calls = Some(vec![ToolCall {
        id: "fat".into(),
        kind: "function".into(),
        function: FunctionCall {
            name: "web_fetch".into(),
            arguments: "{\"url\":\"https://example.test\"}".into(),
        },
    }]);
    let mut tool = archive.append(Role::Tool, &body);
    tool.tool_call_id = Some("fat".into());
    let history = vec![
        ChatMessage::new(Role::System, "system"),
        assistant,
        tool,
        archive.append(Role::User, "what next?"),
    ];
    let shaped = send(&history, &archive, 100_000);
    assert!(shaped.iter().any(|m| m.content.contains("old note")));
    assert!(shaped
        .iter()
        .any(|m| m.content.contains("DRSS live body stored in archive")));
    assert!(shaped.iter().all(|m| !m.content.contains(&body)));
    let saved = crate::model::msglog::fetch_messages_since(&archive.0, 0, 20);
    assert!(saved.iter().any(|row| row.content.contains(&body[..32])));
}

#[test]
fn older_browser_observations_keep_only_the_latest_picture() {
    use crate::dto::chat::{Attachment, AttachmentKind};
    let archive = Archive::new();
    let mut history = vec![ChatMessage::new(Role::System, "system")];
    for (n, id) in [(1, "obs-a"), (2, "obs-b"), (3, "obs-c")] {
        let mut message = archive.append(
            Role::User,
            format!("On-screen browser observation [Image #{n}]. observation_id={id} tab=1"),
        );
        message.attachments.push(Attachment {
            kind: AttachmentKind::Image,
            marker_n: n,
            rel_path: format!("images/{n}.png"),
            mime: "image/png".into(),
            label: None,
        });
        history.push(message);
    }
    let shaped = send(&history, &archive, 100_000);
    let shots: Vec<_> = shaped
        .iter()
        .filter(|m| m.content.contains("observation_id=") || m.content.contains("observation_id"))
        .collect();
    assert_eq!(shots.len(), 3);
    assert_eq!(shots[0].attachments.len(), 0);
    assert!(shots[0].content.contains("obs-a"));
    assert!(shots[0].content.contains("superseded"));
    assert_eq!(shots[1].attachments.len(), 0);
    assert!(shots[1].content.contains("obs-b"));
    assert_eq!(shots[2].attachments.len(), 1);
    assert!(shots[2].content.contains("obs-c"));
    assert!(!shots[2].content.contains("superseded"));
}

#[test]
fn message_find_plain_object_schema_still_validates_read_modes() {
    use crate::tool::Tool;
    let tool = crate::tool::history::MessageFind;
    let schema = tool.parameters();
    assert_eq!(schema["type"], "object");
    for union in ["anyOf", "oneOf", "allOf"] {
        assert!(schema.get(union).is_none());
    }
    let archive = Archive::new();
    archive.append(Role::User, "hello");
    for args in [
        serde_json::json!({}),
        serde_json::json!({"archive_key":"bad"}),
        serde_json::json!({"archive_key":"a".repeat(64),"message_id":1}),
        serde_json::json!({"archive_key":"a".repeat(64),"query":"hello"}),
        serde_json::json!({"archive_key":"a".repeat(64),"scope":"project"}),
    ] {
        assert!(tool.run(&archive.tool_ctx(), &args).is_err());
    }
    assert!(tool
        .run(&archive.tool_ctx(), &serde_json::json!({"message_id":1}))
        .unwrap()
        .contains("hello"));
}

#[test]
fn large_recovery_summary_prioritizes_newest_work_and_keeps_kickoff_reference() {
    let archive = Archive::new();
    let mut history = vec![ChatMessage::new(Role::System, "system")];
    for i in 0..20 {
        history.push(ChatMessage::new(
            Role::User,
            format!("turn-{i} 最新工作 {}", "界".repeat(24000)),
        ));
        history.push(ChatMessage::new(Role::Assistant, "done"));
    }
    history.push(ChatMessage::new(Role::User, "continue"));
    let out = shape(
        history.clone(),
        &archive.0,
        &Settings::default(),
        "continue",
        &GoalWire {
            source: "user".into(),
            objective: "goal ".repeat(2400),
            ..Default::default()
        },
        &limits(100_000),
        0,
        super::tokenizer::Kind::O200k,
    )
    .unwrap()
    .history;
    assert!(out[1].content.contains("Kickoff excerpt:"));
    assert!(out[1].content.contains("turn-0 最新工作"));
    assert!(out[1].content.contains("turn-17 最新工作"));
    assert!(out[1].content.contains("archive_key"));
    assert!(budget::message_tokens(&out[1]) <= 5000);
    assert_eq!(out.last(), history.last());
}

#[test]
fn activity_tracks_condensed_history_including_reuse_but_not_index_only_or_disabled() {
    let archive = Archive::new();
    let mut history = vec![
        ChatMessage::new(Role::System, "system"),
        archive.append(Role::User, "keep this request"),
    ];
    let small = send_shaped(&history, &archive, 100_000);
    assert!(!small.drss_active);
    assert!(small.history[1].content.starts_with("[DRSS archive index"));

    for i in 0..22 {
        history.push(archive.append(Role::Assistant, format!("step-{i} {}", "alpha beta gamma delta ".repeat(900))));
    }
    let shaped = send_shaped(&history, &archive, 100_000);
    assert!(shaped.drss_active);
    let first_boundary = boundary(&archive);
    assert!(first_boundary > 0);
    assert!(send_shaped(&history, &archive, 100_000).drss_active);
    assert_eq!(boundary(&archive), first_boundary);

    // A continuation with only the live tail still uses condensed archive context.
    let mut tail_only = vec![history[0].clone()];
    tail_only.extend(shaped.history.into_iter().skip(2));
    assert!(send_shaped(&tail_only, &archive, 100_000).drss_active);

    let disabled = shape(
        history.clone(),
        &archive.0,
        &Settings {
            short_send_enabled: false,
            ..Default::default()
        },
        "continue",
        &GoalWire::default(),
        &limits(100_000),
        0,
        super::tokenizer::Kind::O200k,
    )
    .unwrap();
    assert!(!disabled.drss_active);
    assert_eq!(disabled.history, history);

    // Clearing the visible conversation freezes old archive coverage out of B.
    msglog::clear_rolling_summary(&archive.0).unwrap();
    let fresh = vec![
        history[0].clone(),
        archive.append(Role::User, "a new request"),
    ];
    assert!(!send_shaped(&fresh, &archive, 100_000).drss_active);
}

fn picture(n: usize) -> crate::dto::chat::Attachment {
    crate::dto::chat::Attachment {
        kind: Default::default(),
        marker_n: n,
        rel_path: format!("images/{n}.png"),
        mime: "image/png".into(),
        label: None,
    }
}

fn archived_frame(archive: &Archive, n: usize, id: &str) -> ChatMessage {
    archive
        .append(
            Role::User,
            format!(
                "Computer observation [Image #{n}]. {{\"observation_id\":\"{id}\",\"text\":[{{\"id\":\"w\",\"x\":{n},\"y\":4}}]}}"
            ),
        )
        .with_attachments(vec![picture(n)])
}

#[test]
fn flag_off_keeps_every_computer_frame() {
    let archive = Archive::new();
    let history = vec![
        ChatMessage::new(Role::System, "system"),
        archive.append(Role::User, "continue"),
        archived_frame(&archive, 1, "old"),
        archived_frame(&archive, 2, "live"),
    ];
    let out = send(&history, &archive, 100_000);
    let frames: Vec<_> = out
        .iter()
        .filter(|m| m.content.starts_with("Computer observation ["))
        .collect();
    assert_eq!(frames.len(), 2);
    assert!(frames.iter().all(|m| m.attachments.len() == 1));
}

#[test]
fn computer_frames_omit_older_pictures_without_archiving_the_stub() {
    let archive = Archive::new();
    let old = archived_frame(&archive, 1, "old");
    let live = archived_frame(&archive, 2, "live");
    let history = vec![
        ChatMessage::new(Role::System, "system"),
        ChatMessage::new(Role::User, "see [Image #9]").with_attachments(vec![picture(9)]),
        old.clone(),
        live.clone(),
        ChatMessage::new(Role::User, "thanks"),
    ];
    let shaped = shape_live(
        history,
        &archive.0,
        &Settings {
            short_send_enabled: false,
            ..Settings::default()
        },
        "thanks",
        &GoalWire::default(),
        &limits(100_000),
        LiveSend {
            schemas: 0,
            computer_frames: true,
            trim: Trim::Band,
            plan: None,
            kind: super::tokenizer::Kind::O200k,
        },
    )
    .unwrap();
    assert!(!shaped.drss_active);
    assert!(shaped.history.iter().any(|m| {
        m.attachments.is_empty()
            && m.content.contains("observation_id=old")
            && !m.content.contains("\"x\"")
    }));
    assert!(shaped.history.iter().any(|m| {
        m.attachments.iter().any(|a| a.marker_n == 2) && m.content.contains("\"x\":2")
    }));
    assert!(shaped
        .history
        .iter()
        .any(|m| m.attachments.iter().any(|a| a.marker_n == 9)));
    assert_eq!(
        msglog::fetch_blob_content(&archive.0, 1).unwrap(),
        old.content
    );
    assert_eq!(
        msglog::fetch_blob_content(&archive.0, 2).unwrap(),
        live.content
    );
}

#[test]
fn computer_frames_do_not_push_ordinary_chat_out_of_the_live_tail() {
    let archive = Archive::new();
    let line = "keep this ordinary assistant line";
    let mut history = vec![ChatMessage::new(Role::System, "sys")];
    history.push(archive.append(Role::Assistant, line));
    history.push(archived_frame(&archive, 1, "old"));
    history.push(archived_frame(&archive, 2, "live"));
    let settings = Settings::default();
    let window = limits(10_000);
    let on = shape_live(
        history.clone(),
        &archive.0,
        &settings,
        "continue",
        &GoalWire::default(),
        &window,
        LiveSend {
            schemas: 0,
            computer_frames: true,
            trim: Trim::Band,
            plan: None,
            kind: super::tokenizer::Kind::O200k,
        },
    )
    .unwrap();
    assert_eq!(on.history[0], history[0]);
    assert!(on.history.iter().any(|m| m.content == line));
    assert!(!on.drss_active);
    assert!(on
        .history
        .iter()
        .any(|m| m.attachments.iter().any(|a| a.marker_n == 2)));
    match shape(
        history,
        &archive.0,
        &settings,
        "continue",
        &GoalWire::default(),
        &window,
        0,
        super::tokenizer::Kind::O200k,
    ) {
        Err(_) => {}
        Ok(off) => assert!(off.history.iter().all(|m| m.content != line)),
    }
}

#[path = "cache_tests.rs"]
mod cache_tests;
