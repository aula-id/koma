//! One-shot calls on "ClaudeAI (Plan)": compaction, the Safeguard/TAC
//! classifier, and the other `complete*` callers that resolved to a Plan route.
//!
//! One short-lived `claude -p` child per call (argv from
//! [`super::spawn::oneshot_argv`]: no tools, no MCP servers, nothing persisted,
//! the system prompt through a 0600 file). The prompt goes on stdin. stdout is
//! read line by line (stream-json) with a 4 MB total cap; the same `system/init`
//! safety check, rate-limit merge and error classification as the session
//! transport apply.
//!
//! **Runtime (review #13).** The child and its reader run on the registry's
//! runtime (the daemon's main one), never on a caller's short-lived runtime. The
//! caller awaits a reply; dropping that future (a timeout) aborts the task, which
//! kills the child's whole process group.
//!
//! **Caps.** At most [`MAX_ONESHOTS`] one-shot children per daemon; more wait.
//! Background roles (awareness, skill ranking, the advisory prompt classifier)
//! never get here: they skip a Plan route (review #14).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

use crate::dto::chat::{ChatMessage, Role};

use super::errors::{self, PlanError, StderrRing};
use super::limits::Verdict;
use super::map::{MapOut, Mapper};
use super::mcp::read_capped_line;
use super::registry::Registry;
use super::spawn::{self, OneshotArgs};
use super::wire;

/// One-shot children per daemon.
pub const MAX_ONESHOTS: usize = 3;

/// Total stdout bytes read from one one-shot child.
pub const STDOUT_CAP: usize = 4 * 1024 * 1024;

/// Hard deadline of one call when the caller sets none.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);

/// Scope used to look up the registry for one-shot calls (tests route it).
pub const ONESHOT_SCOPE: &str = "oneshot:";

/// One one-shot request.
#[derive(Debug, Clone, Default)]
pub struct OneshotReq {
    pub model: String,
    pub effort: String,
    /// System prompt text (goes to a 0600 file, never argv).
    pub system: String,
    /// The user prompt (stdin).
    pub prompt: String,
    /// `--json-schema` object, for structured output.
    pub json_schema: Option<Value>,
}

/// What the CLI answered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OneshotOut {
    /// The streamed text (or `result` text when nothing streamed).
    pub text: String,
    /// `result.structured_output` (with `--json-schema`).
    pub structured: Option<Value>,
}

fn semaphore() -> &'static Arc<tokio::sync::Semaphore> {
    static SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_ONESHOTS)))
}

/// Split koma messages into (system prompt, stdin prompt). System messages are
/// joined; the rest is one message verbatim, or a role-tagged transcript.
pub fn render(messages: &[ChatMessage]) -> (String, String) {
    let system = messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.replace(crate::dto::chat::CACHE_SPLIT_MARK, "\n\n"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let body: Vec<&ChatMessage> = messages.iter().filter(|m| m.role != Role::System).collect();
    let prompt = match body.as_slice() {
        [only] if only.role == Role::User => only.content.clone(),
        _ => {
            let mut out = String::new();
            for m in body {
                let tag = match m.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                    Role::Tool => "tool_result",
                    Role::System => continue,
                };
                out.push_str(&format!("<{tag}>\n{}\n", m.content.trim()));
                for c in m.tool_calls.iter().flatten() {
                    out.push_str(&format!(
                        "[tool call {}({})]\n",
                        c.function.name, c.function.arguments
                    ));
                }
                out.push_str(&format!("</{tag}>\n\n"));
            }
            out
        }
    };
    (system, prompt)
}

/// Kills the child's process group when the task holding it ends or is aborted.
struct GroupGuard(u32);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        spawn::kill_group(self.0);
    }
}

/// Aborts the spawned task when the caller's future is dropped.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run one one-shot call. Errors are user-facing strings (the same messages as
/// the session transport).
pub async fn run(req: OneshotReq) -> Result<OneshotOut, String> {
    if !crate::service::claude_sub::SUPPORTED {
        return Err(super::UNSUPPORTED_OS.to_string());
    }
    let Some(reg) = super::registry_for(ONESHOT_SCOPE) else {
        return Err("ClaudeAI (Plan) could not start its process registry.".into());
    };
    run_on(reg, req, DEFAULT_TIMEOUT).await
}

/// [`run`] on an explicit registry with a deadline (tests use a fake claude).
pub async fn run_on(reg: Arc<Registry>, req: OneshotReq, deadline: Duration) -> Result<OneshotOut, String> {
    if let Some(e) = reg.limits().blocked() {
        return Err(e.to_string());
    }
    let task = reg.handle().spawn({
        let reg = reg.clone();
        async move {
            let _permit = semaphore().clone().acquire_owned().await.ok();
            match tokio::time::timeout(deadline, run_child(&reg, req)).await {
                Ok(r) => r,
                Err(_) => Err("ClaudeAI (Plan): the claude CLI did not answer in time.".into()),
            }
        }
    });
    let _abort = AbortOnDrop(task.abort_handle());
    match task.await {
        Ok(r) => r,
        Err(e) if e.is_cancelled() => Err("ClaudeAI (Plan) one-shot was cancelled.".into()),
        Err(e) => Err(format!("ClaudeAI (Plan) one-shot failed: {e}")),
    }
}

async fn run_child(reg: &Arc<Registry>, req: OneshotReq) -> Result<OneshotOut, String> {
    let bin = reg.bin_info().await.map_err(|e| e.to_string())?;
    let dir = reg.run_dir().to_path_buf();
    let sys_path = dir.join(format!(
        "claude-sub-{}-os{}.md",
        std::process::id(),
        reg.next_seq()
    ));
    super::session::write_private(&sys_path, req.system.as_bytes()).map_err(|e| {
        format!("ClaudeAI (Plan) could not write its system prompt file: {}", e.kind())
    })?;
    struct RmFile(std::path::PathBuf);
    impl Drop for RmFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _rm = RmFile(sys_path.clone());
    let argv = spawn::oneshot_argv(&OneshotArgs {
        model: req.model.clone(),
        effort: req.effort.clone(),
        system_prompt_file: sys_path,
        json_schema: req.json_schema.as_ref().map(|v| v.to_string()),
    });
    let mut child = spawn::spawn(&bin.path, &argv, &dir)
        .map_err(|e| format!("ClaudeAI (Plan) could not start the claude CLI: {}", e.kind()))?;
    let _group = GroupGuard(child.id().unwrap_or(0));

    // stdin: the prompt, then EOF.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = req.prompt.into_bytes();
        tokio::spawn(async move {
            let _ = stdin.write_all(&prompt).await;
            let _ = stdin.shutdown().await;
        });
    }
    // stderr: bounded ring (redacted on the way out).
    let ring = Arc::new(std::sync::Mutex::new(StderrRing::default()));
    let err_task = child.stderr.take().map(|mut stderr| {
        let ring = ring.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut r) = ring.lock() {
                    r.push(&buf[..n]);
                }
            }
        })
    });

    let mut out = OneshotOut::default();
    // `Some(Ok)` = a successful `result`; `Some(Err)` = a user-facing error.
    let mut outcome: Option<Result<(), String>> = None;
    let mut signed_out = false;
    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::with_capacity(64 * 1024, stdout);
        let mut mapper = Mapper::new(true);
        let mut line = Vec::with_capacity(16 * 1024);
        let mut total = 0usize;
        let no_tools = |_: &str| None::<String>;
        loop {
            line.clear();
            match read_capped_line(&mut reader, &mut line, super::session::LINE_CAP).await {
                Ok(None) | Err(_) => break,
                Ok(Some(false)) => continue,
                Ok(Some(true)) => {}
            }
            total += line.len();
            if total > STDOUT_CAP {
                outcome = Some(Err(PlanError::Api {
                    detail: "the claude CLI answered with more than 4 MB".into(),
                }
                .to_string()));
                break;
            }
            let mut result_line = false;
            for o in mapper.feed(&line, &no_tools) {
                match o {
                    MapOut::Ev(crate::service::StreamEvent::Token(t)) => out.text.push_str(&t),
                    MapOut::Ev(crate::service::StreamEvent::Error(e)) => {
                        outcome.get_or_insert(Err(e));
                    }
                    MapOut::Fatal(e) => {
                        signed_out |= matches!(e, PlanError::Detect(_));
                        outcome.get_or_insert(Err(e.to_string()));
                    }
                    MapOut::Limits(info) => {
                        let (_, verdict) = reg.limits().apply(&info);
                        match verdict {
                            Verdict::Ok => {}
                            Verdict::StopOverage(e) | Verdict::Rejected(e) => {
                                outcome.get_or_insert(Err(e.to_string()));
                            }
                        }
                    }
                    MapOut::ContextWindow(n) => super::record_context_window(&req.model, n),
                    MapOut::TurnOver => result_line = true,
                    _ => {}
                }
            }
            if result_line {
                // The verdict / final text rides the `result` line. The serde
                // type declares no credential or cost field.
                if let Ok(r) = serde_json::from_slice::<wire::ResultLine>(&line) {
                    out.structured = r.structured_output;
                    if out.text.trim().is_empty() && !r.is_error {
                        if let Some(Value::String(s)) = r.result {
                            out.text = s;
                        }
                    }
                }
                outcome.get_or_insert(Ok(()));
                break;
            }
            if outcome.as_ref().is_some_and(|r| r.is_err()) {
                break;
            }
        }
    }
    match outcome {
        Some(Ok(())) => Ok(out),
        Some(Err(e)) => {
            if signed_out {
                reg.invalidate_bin();
            }
            Err(e)
        }
        None => {
            // EOF without a result: classify from stderr.
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
            if let Some(t) = err_task {
                let _ = tokio::time::timeout(Duration::from_millis(500), t).await;
            }
            let err = ring
                .lock()
                .map(|r| errors::from_exit(&r))
                .unwrap_or(PlanError::Crashed {
                    detail: String::new(),
                });
            Err(err.to_string())
        }
    }
}

/// `complete` / `complete_with`: the answer text (or the structured JSON).
pub async fn complete(model: &str, effort: &str, messages: &[ChatMessage], json_mode: bool) -> Result<String, String> {
    let (system, mut prompt) = render(messages);
    if json_mode {
        prompt.push_str("\n\nAnswer with one JSON object only, no prose and no code fence.");
    }
    let out = run(OneshotReq {
        model: model.to_string(),
        effort: effort.to_string(),
        system,
        prompt,
        json_schema: None,
    })
    .await?;
    Ok(out.text)
}

/// The Safeguard/TAC verdict schema (`{allow, reason}`).
pub fn verdict_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["allow", "reason"],
        "properties": {
            "allow": {"type": "boolean"},
            "reason": {"type": "string"}
        }
    })
}

/// `classify_with`: the verdict as JSON text (structured output when the CLI
/// gave one, else the answer text for `parse_verdict` to try).
pub async fn classify(model: &str, messages: &[ChatMessage]) -> Result<String, String> {
    let (system, prompt) = render(messages);
    let out = run(OneshotReq {
        model: model.to_string(),
        effort: String::new(),
        system,
        prompt,
        json_schema: Some(verdict_schema()),
    })
    .await?;
    Ok(match out.structured {
        Some(v) => v.to_string(),
        None => out.text,
    })
}
