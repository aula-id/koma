//! One live claude child per scope: its process control, the persistent stdout
//! reader, the history sync cursor, and the round runner.
//!
//! **Persistent reader (review #1).** Each child has one stdout reader task for
//! its whole life. It always drains: events go to the round attached at the
//! moment (if any); rate limits are merged into the [`LimitsStore`] even between
//! rounds (the CLI emits them after the first `message_stop`, often after a tool
//! round has detached), and the full `assistant` frames and tool inputs that
//! arrive while koma waits on a human approval are consumed and dropped.
//!
//! **History sync.** The child owns the API history; koma never replays it. The
//! transport keeps a chain of per-message hashes ([`message_hash`]: full content,
//! streaming FNV-1a, no allocation) of what it has already sent. On each call the
//! incoming chain must extend the synced one; the delta is classified by
//! [`plan_delta`]. After an interrupt, the interrupted assistant/tool range may
//! disappear from koma's history (`Conversation::history` strips tool groups
//! without all results): that is an allowed divergence (review #2), answered with
//! `--resume` and a short "cancelled" note, not a reseed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::dto::chat::{ChatMessage, Role};
use crate::dto::openrouter::ImageWireCtx;
use crate::service::StreamEvent;

use super::errors::{self, PlanError, StderrRing};
use super::limits::{LimitsStore, Verdict};
use super::map::{MapOut, Mapper};
use super::mcp::{read_capped_line, Bridge, Content, ToolOutcome};
use super::spawn::kill_group;
use super::wire::{self, UserBlock};

/// Cap on one stdout line. Larger lines (huge `user` echoes of tool results) are
/// skipped; koma never needs them.
pub const LINE_CAP: usize = 8 * 1024 * 1024;

/// Grace after a text `message_stop` before `Done` is sent without `result`.
pub const RESULT_GRACE: Duration = Duration::from_secs(5);

/// Per-session state file (no credentials).
pub const STATE_FILE: &str = "claude-sub.json";

/// Per-session system-prompt file.
pub const SYSTEM_FILE: &str = "claude-sub-system.md";

/// Note sent when the interrupted range was dropped from koma's history.
pub const CANCELLED_NOTE: &str =
    "[koma: the previous turn was interrupted; any tool calls from it were cancelled and did not run.]";

/// Note sent on resume when the delta carries results of tool calls the old
/// child issued. koma kept those results, so they are the real outcomes: never
/// "cancelled and did not run" (a side-effecting tool would run twice).
pub const RESUMED_NOTE: &str =
    "[koma: the claude process was restarted. The earlier tool results in this message are the real outcomes of those calls: a call whose result shows output did run, and a refused call says so. Do not repeat calls that ran.]";

/// The line added to the system-prompt head about the tool prefix (review #4).
pub const TOOL_PREFIX_NOTE: &str = "\n\n# Tool names\nThe tools named in these instructions are served through MCP: each one is called as `mcp__koma__<name>` (for example `read_file` is `mcp__koma__read_file`). Use those exact names; there are no other tools.";

// ─── Hashing ─────────────────────────────────────────────────────────────────

/// Streaming FNV-1a 64.
#[derive(Clone, Copy)]
pub struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        for x in b {
            self.0 ^= *x as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self
    }

    /// Length-prefixed field, so field boundaries cannot alias.
    pub fn field(&mut self, s: &str) -> &mut Self {
        self.bytes(&(s.len() as u64).to_le_bytes()).bytes(s.as_bytes())
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// Full-content hash of one message (role, content, tool calls, tool call id,
/// attachments). Display-only fields (reasoning) are excluded. Cache it per
/// message at commit time; it is stable across processes.
pub fn message_hash(m: &ChatMessage) -> u64 {
    let mut h = Fnv::default();
    let role = match m.role {
        Role::System => "s",
        Role::User => "u",
        Role::Assistant => "a",
        Role::Tool => "t",
    };
    h.field(role).field(&m.content);
    h.field(m.tool_call_id.as_deref().unwrap_or(""));
    for c in m.tool_calls.iter().flatten() {
        h.field(&c.id).field(&c.function.name).field(&c.function.arguments);
    }
    for a in &m.attachments {
        h.field(&a.rel_path);
    }
    h.finish()
}

/// Hash of a chain prefix (persisted as `synced_hash`).
pub fn chain_hash(chain: &[u64]) -> u64 {
    let mut h = Fnv::default();
    for x in chain {
        h.bytes(&x.to_le_bytes());
    }
    h.finish()
}

/// Write `bytes` to `path` atomically with mode 0600.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
    }
    std::fs::rename(&tmp, path)
}

// ─── Persisted cursor ────────────────────────────────────────────────────────

/// `<session dir>/claude-sub.json`. No credentials.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Persisted {
    pub session_id: String,
    pub synced_len: usize,
    pub synced_hash: u64,
    pub fingerprint: String,
}

impl Persisted {
    pub fn load(dir: &Path) -> Option<Self> {
        let bytes = std::fs::read(dir.join(STATE_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_private(&dir.join(STATE_FILE), &bytes);
        }
    }
}

/// What the transport has already sent for a scope.
#[derive(Debug, Default, Clone)]
pub struct Synced {
    pub hashes: Vec<u64>,
    pub roles: Vec<Role>,
    /// From disk after a daemon restart (the in-memory chain is gone).
    pub persisted: Option<(usize, u64)>,
}

/// Where the incoming history joins what was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPoint {
    /// The delta starts at this index of the non-system chain. `dropped` = the
    /// interrupted assistant/tool tail was removed (allowed divergence).
    Prefix { at: usize, dropped: bool },
    /// The history was rewritten: reseed.
    Diverged,
}

impl Synced {
    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty() && self.persisted.is_none()
    }

    pub fn set(&mut self, chain: &[u64], roles: &[Role]) {
        self.hashes = chain.to_vec();
        self.roles = roles.to_vec();
        self.persisted = None;
    }

    pub fn clear(&mut self) {
        *self = Synced::default();
    }

    /// Find the sync point of `chain`. `allow_drop`: an interrupt happened, so a
    /// removed tail made only of assistant/tool messages is accepted.
    pub fn sync_point(&self, chain: &[u64], allow_drop: bool) -> SyncPoint {
        if let Some((len, hash)) = self.persisted {
            if self.hashes.is_empty() {
                return if chain.len() >= len && chain_hash(&chain[..len]) == hash {
                    SyncPoint::Prefix {
                        at: len,
                        dropped: false,
                    }
                } else {
                    SyncPoint::Diverged
                };
            }
        }
        let common = self
            .hashes
            .iter()
            .zip(chain)
            .take_while(|(a, b)| a == b)
            .count();
        if common == self.hashes.len() {
            return SyncPoint::Prefix {
                at: common,
                dropped: false,
            };
        }
        let tail_ok = self.roles[common..]
            .iter()
            .all(|r| matches!(r, Role::Assistant | Role::Tool));
        if allow_drop && tail_ok {
            SyncPoint::Prefix {
                at: common,
                dropped: true,
            }
        } else {
            SyncPoint::Diverged
        }
    }
}

// ─── Delta classification ────────────────────────────────────────────────────

/// What one call sends to the child.
#[derive(Debug, Default, PartialEq)]
pub struct DeltaPlan {
    /// Results for tool calls the bridge is waiting on.
    pub deliveries: Vec<(String, ToolOutcome)>,
    /// Content for one stdin user frame (may be empty).
    pub user: Vec<UserBlock>,
    /// Tool results folded in as text (their call is unknown to the bridge:
    /// issued by an earlier child). Those calls ran.
    pub folded: usize,
}

impl DeltaPlan {
    /// Append text: onto the last delivery when this call continues a tool
    /// round, else into the user frame.
    pub fn push_text(&mut self, text: String) {
        if let Some((_, o)) = self.deliveries.last_mut() {
            o.content.push(Content::Text(text));
        } else {
            self.user.push(UserBlock::Text(text));
        }
    }

    /// Put text in FRONT of the user frame (or the last delivery).
    pub fn prepend_text(&mut self, text: String) {
        if let Some((_, o)) = self.deliveries.last_mut() {
            o.content.push(Content::Text(text));
        } else {
            self.user.insert(0, UserBlock::Text(text));
        }
    }
}

fn images(m: &ChatMessage, image_ctx: Option<&ImageWireCtx>) -> (Vec<(String, String)>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for att in m.attachments.iter().filter(|a| a.is_image()) {
        let url = image_ctx
            .filter(|c| c.model_takes_images)
            .and_then(|c| crate::dto::openrouter::request::data_url_for(&c.session_dir, att));
        match url.as_deref().and_then(wire::split_data_url) {
            Some(pair) => out.push(pair),
            None => skipped += 1,
        }
    }
    (out, skipped)
}

fn strip_marks(s: &str) -> String {
    s.replace(crate::dto::chat::CACHE_SPLIT_MARK, "")
}

/// Whether a koma tool result reports a failed, denied or blocked call (design
/// A3: such a result goes back as `isError: true`). koma stores tool results as
/// plain text with no status field, so this reads the stable prefixes its tool
/// dispatch writes: `error: ...`, `denied by user`, `blocked...`, the harness /
/// SDLC gate refusals, `<tool> rejected: ...`, and the approval-rejected JSON.
pub fn tool_result_is_error(content: &str) -> bool {
    let head: String = content.trim_start().chars().take(160).collect::<String>().to_lowercase();
    const PREFIXES: [&str; 6] = [
        "error:",
        "error -",
        "denied by user",
        "blocked:",
        "blocked by ",
        "sdlc bash gate:",
    ];
    if PREFIXES.iter().any(|p| head.starts_with(p)) {
        return true;
    }
    let first_line = head.lines().next().unwrap_or("");
    // `mission_verify: human_gate 'x' DENIED by user ...`, `plan_ready rejected: ...`
    if first_line.contains("denied by user") {
        return true;
    }
    if let Some((word, _)) = first_line.split_once(" rejected:") {
        if !word.is_empty() && !word.contains(' ') {
            return true;
        }
    }
    head.starts_with('{') && head.contains("\"approval_rejected\"")
}

/// Classify the delta (non-system messages after the sync point):
/// - `Assistant`: skipped (it came from the child);
/// - `Tool` the bridge knows: delivered (with its images);
/// - `Tool` with an unknown id (after a respawn, or text-harvested): folded as
///   text into the user frame / last delivery;
/// - `User`: the stdin frame (text + images). A user message that follows tool
///   results in the same delta (a screenshot, a mid-turn note) rides as extra
///   content on the last tool result, because the CLI is mid-turn.
pub fn plan_delta(
    delta: &[ChatMessage],
    knows: &dyn Fn(&str) -> bool,
    image_ctx: Option<&ImageWireCtx>,
) -> DeltaPlan {
    let mut plan = DeltaPlan::default();
    let mut folded: Vec<String> = Vec::new();
    for m in delta {
        match m.role {
            Role::System | Role::Assistant => {}
            Role::Tool => {
                let id = m.tool_call_id.clone().unwrap_or_default();
                if !id.is_empty() && knows(&id) {
                    let mut content = vec![Content::Text(m.content.clone())];
                    let (imgs, _) = images(m, image_ctx);
                    content.extend(imgs.into_iter().map(|(mime, data)| Content::Image { mime, data }));
                    plan.deliveries.push((
                        id,
                        ToolOutcome {
                            content,
                            is_error: tool_result_is_error(&m.content),
                        },
                    ));
                } else {
                    folded.push(format!(
                        "[Result of an earlier tool call{}]\n{}",
                        if id.is_empty() { String::new() } else { format!(" {id}") },
                        m.content
                    ));
                }
            }
            Role::User => {
                let text = strip_marks(&m.content);
                let (imgs, skipped) = images(m, image_ctx);
                let mut blocks: Vec<UserBlock> = Vec::new();
                if !text.trim().is_empty() {
                    blocks.push(UserBlock::Text(text));
                }
                if skipped > 0 {
                    blocks.push(UserBlock::Text(format!(
                        "[{skipped} attached image(s) could not be sent]"
                    )));
                }
                blocks.extend(imgs.into_iter().map(|(mime, data)| UserBlock::Image { mime, data }));
                if let Some((_, o)) = plan.deliveries.last_mut() {
                    for b in blocks {
                        o.content.push(match b {
                            UserBlock::Text(t) => Content::Text(t),
                            UserBlock::Image { mime, data } => Content::Image { mime, data },
                        });
                    }
                } else {
                    plan.user.extend(blocks);
                }
            }
        }
    }
    plan.folded = folded.len();
    if !folded.is_empty() {
        let text = folded.join("\n\n");
        if plan.deliveries.is_empty() {
            plan.user.insert(0, UserBlock::Text(text));
        } else {
            plan.push_text(text);
        }
    }
    plan
}

// ─── Live child ──────────────────────────────────────────────────────────────

/// Control signals from the reader to the round runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ctl {
    /// A text message stopped; `Done` comes with `result` or after the grace.
    Stopped,
    /// The round is over (`Done` or `Error` was forwarded).
    Finished,
    /// The child exited before its first `system/init` (nothing forwarded): the
    /// runner may retry (failed `--resume`, rejected flag).
    EarlyExit,
}

/// The round currently attached to a child.
pub struct Round {
    pub tx: mpsc::UnboundedSender<StreamEvent>,
    pub ctl: mpsc::UnboundedSender<Ctl>,
}

/// State shared by the reader task and the transport.
pub struct Shared {
    pub round: Option<Round>,
    pub mapper: Mapper,
    pub alive: bool,
    pub init_seen: bool,
    /// Killed by an interrupt / guard: the next call resumes and allows the
    /// interrupted tail to vanish.
    pub interrupted: bool,
    /// An error found between rounds (e.g. overage), reported on the next call.
    pub pending_error: Option<String>,
    /// The model alias the child was spawned with (context-window cache key).
    pub alias: String,
    pub last_activity: Instant,
}

/// Process control for one child. Cheap to share; [`ChildCtl::interrupt`] is
/// synchronous so it can run from `Drop` and from `SessionRuntime::interrupt`.
pub struct ChildCtl {
    pub pid: u32,
    pub shared: Mutex<Shared>,
    pub bridge: Arc<Bridge>,
    pub stderr: Mutex<StderrRing>,
    reaped: AtomicBool,
}

impl ChildCtl {
    pub fn new(pid: u32, bridge: Arc<Bridge>, alias: String, oneshot: bool) -> Arc<Self> {
        Arc::new(Self {
            pid,
            shared: Mutex::new(Shared {
                round: None,
                mapper: Mapper::new(oneshot),
                alive: true,
                init_seen: false,
                interrupted: false,
                pending_error: None,
                alias,
                last_activity: Instant::now(),
            }),
            bridge,
            stderr: Mutex::new(StderrRing::default()),
            reaped: AtomicBool::new(false),
        })
    }

    /// SIGKILL the process group (unless the leader was already reaped and the
    /// group cleaned).
    pub fn kill(&self) {
        if !self.reaped.load(Ordering::SeqCst) {
            kill_group(self.pid);
        }
        if let Ok(mut s) = self.shared.lock() {
            s.alive = false;
        }
    }

    /// Kill for an interrupt: fail every parked call, detach the round, and mark
    /// the scope resumable with an allowed dropped tail.
    pub fn interrupt(&self, reason: &str) {
        self.kill();
        if let Ok(mut s) = self.shared.lock() {
            s.interrupted = true;
            s.round = None;
        }
        self.bridge.fail_all(reason);
    }

    pub fn alive(&self) -> bool {
        self.shared.lock().map(|s| s.alive).unwrap_or(false)
    }

    pub fn was_interrupted(&self) -> bool {
        self.shared.lock().map(|s| s.interrupted).unwrap_or(false)
    }

    /// No round attached and nothing happened for `idle`.
    pub fn idle_for(&self, idle: Duration) -> bool {
        self.shared
            .lock()
            .map(|s| s.round.is_none() && s.last_activity.elapsed() >= idle)
            .unwrap_or(false)
    }

    pub fn busy(&self) -> bool {
        self.shared.lock().map(|s| s.round.is_some()).unwrap_or(false)
    }

    fn mark_reaped(&self) {
        self.reaped.store(true, Ordering::SeqCst);
    }
}

/// A spawned child: its control plus the stdin writer and owned files.
pub struct LiveChild {
    pub ctl: Arc<ChildCtl>,
    pub stdin: mpsc::Sender<Vec<u8>>,
    pub fingerprint: String,
    /// The first user frame has not been written yet.
    pub fresh: bool,
    /// Called on drop (token unregistration, temp files, machine slot).
    pub on_drop: Vec<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for LiveChild {
    fn drop(&mut self) {
        self.ctl.kill();
        self.ctl.bridge.fail_all("The claude CLI session for this koma session was closed.");
        for f in self.on_drop.drain(..) {
            f();
        }
    }
}

/// Start the reader, stderr, writer and waiter tasks for `child`. MUST run on the
/// runtime that owns the child (the registry actor's).
pub fn start_tasks(
    mut child: tokio::process::Child,
    ctl: Arc<ChildCtl>,
    limits: Arc<LimitsStore>,
) -> mpsc::Sender<Vec<u8>> {
    let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(8);
    if let Some(mut stdin) = child.stdin.take() {
        tokio::spawn(async move {
            while let Some(frame) = stdin_rx.recv().await {
                if stdin.write_all(&frame).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
            // Dropping stdin closes it: the CLI exits after its current turn.
        });
    }
    let (err_done_tx, err_done_rx) = tokio::sync::oneshot::channel::<()>();
    if let Some(mut stderr) = child.stderr.take() {
        let ctl = ctl.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut ring) = ctl.stderr.lock() {
                            ring.push(&buf[..n]);
                        }
                    }
                }
            }
            let _ = err_done_tx.send(());
        });
    } else {
        let _ = err_done_tx.send(());
    }
    if let Some(stdout) = child.stdout.take() {
        let ctl = ctl.clone();
        tokio::spawn(read_loop(stdout, ctl, limits, err_done_rx));
    }
    let waiter_ctl = ctl;
    tokio::spawn(async move {
        let _ = child.wait().await;
        // Clean up anything left in the group (the MCP shim) BEFORE the pgid can
        // be reused, then never signal it again.
        kill_group(waiter_ctl.pid);
        waiter_ctl.mark_reaped();
        if let Ok(mut s) = waiter_ctl.shared.lock() {
            s.alive = false;
        }
    });
    stdin_tx
}

async fn read_loop(
    stdout: tokio::process::ChildStdout,
    ctl: Arc<ChildCtl>,
    limits: Arc<LimitsStore>,
    err_done: tokio::sync::oneshot::Receiver<()>,
) {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);
    loop {
        buf.clear();
        match read_capped_line(&mut reader, &mut buf, LINE_CAP).await {
            Ok(None) | Err(_) => break,
            Ok(Some(false)) => continue,
            Ok(Some(true)) => {}
        }
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let outs = {
            let Ok(mut s) = ctl.shared.lock() else { break };
            s.last_activity = Instant::now();
            let bridge = ctl.bridge.clone();
            let names = move |w: &str| bridge.koma_name(w);
            s.mapper.feed(&buf, &names)
        };
        for o in outs {
            apply(&ctl, &limits, o);
        }
        if buf.capacity() > 256 * 1024 {
            buf = Vec::with_capacity(16 * 1024);
        }
    }
    // EOF: let stderr drain briefly so the classification sees the reason.
    let _ = tokio::time::timeout(Duration::from_millis(500), err_done).await;
    let round = {
        let Ok(mut s) = ctl.shared.lock() else { return };
        s.alive = false;
        let early = !s.init_seen;
        s.round.take().map(|r| (r, early))
    };
    if let Some((round, early)) = round {
        if early {
            let _ = round.ctl.send(Ctl::EarlyExit);
        } else {
            let err = ctl
                .stderr
                .lock()
                .map(|r| errors::from_exit(&r))
                .unwrap_or(PlanError::Crashed {
                    detail: String::new(),
                });
            let _ = round.tx.send(StreamEvent::Error(err.to_string()));
            let _ = round.ctl.send(Ctl::Finished);
        }
    }
    ctl.bridge.fail_all("The claude CLI stopped.");
}

fn send_ev(ctl: &ChildCtl, ev: StreamEvent) {
    if let Ok(s) = ctl.shared.lock() {
        if let Some(r) = &s.round {
            let _ = r.tx.send(ev);
        }
    }
}

fn finish(ctl: &ChildCtl) {
    if let Ok(mut s) = ctl.shared.lock() {
        if let Some(r) = s.round.take() {
            let _ = r.ctl.send(Ctl::Finished);
        }
    }
}

/// Stop the child for `err`: kill it, then report on the round or keep it for
/// the next call.
fn fatal(ctl: &ChildCtl, err: PlanError) {
    ctl.kill();
    let msg = err.to_string();
    let round = ctl.shared.lock().ok().and_then(|mut s| {
        let r = s.round.take();
        if r.is_none() {
            s.pending_error = Some(msg.clone());
        }
        r
    });
    if let Some(r) = round {
        let _ = r.tx.send(StreamEvent::Error(msg));
        let _ = r.ctl.send(Ctl::Finished);
    }
    ctl.bridge.fail_all("The claude CLI session was stopped.");
}

fn apply(ctl: &ChildCtl, limits: &LimitsStore, o: MapOut) {
    match o {
        MapOut::Ev(ev) => send_ev(ctl, ev),
        MapOut::ToolRound(calls) => {
            ctl.bridge.reopen();
            ctl.bridge.expect(&calls);
        }
        MapOut::TextStopped => {
            if let Ok(s) = ctl.shared.lock() {
                if let Some(r) = &s.round {
                    let _ = r.ctl.send(Ctl::Stopped);
                }
            }
        }
        MapOut::Finished => finish(ctl),
        MapOut::Fatal(err) => fatal(ctl, err),
        MapOut::Limits(info) => {
            let (merged, verdict) = limits.apply(&info);
            send_ev(ctl, StreamEvent::PlanLimits(merged));
            match verdict {
                Verdict::Ok => {}
                Verdict::StopOverage(e) => fatal(ctl, e),
                Verdict::Rejected(e) => {
                    send_ev(ctl, StreamEvent::Error(e.to_string()));
                    if let Ok(mut s) = ctl.shared.lock() {
                        s.mapper.mark_finished_early();
                    }
                    finish(ctl);
                }
            }
        }
        MapOut::ContextWindow(n) => {
            if let Ok(s) = ctl.shared.lock() {
                super::record_context_window(&s.alias, n);
            }
        }
        MapOut::Init => {
            if let Ok(mut s) = ctl.shared.lock() {
                s.init_seen = true;
            }
        }
        MapOut::TurnOver => {}
    }
}

/// Kills the child if the round future is dropped mid-round (interrupt/abort).
pub struct RoundGuard {
    ctl: Arc<ChildCtl>,
    armed: bool,
}

impl RoundGuard {
    pub fn new(ctl: Arc<ChildCtl>) -> Self {
        Self { ctl, armed: true }
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RoundGuard {
    fn drop(&mut self) {
        if self.armed {
            self.ctl.interrupt("koma interrupted the turn; this tool call was cancelled.");
        }
    }
}

/// How a round ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoundEnd {
    /// `Done` or `Error` was forwarded.
    Finished,
    /// The receiver went away (koma dropped the stream): the child was killed.
    Cancelled,
    /// The child exited before `system/init`; nothing was forwarded.
    EarlyExit,
}

/// Attach a round, deliver results, write the frame, and wait for the end.
/// The caller already holds the scope lock.
pub async fn run_round(
    child: &LiveChild,
    deliveries: Vec<(String, ToolOutcome)>,
    frame: Option<Vec<u8>>,
    limits: Option<super::PlanLimits>,
    tx: &mpsc::UnboundedSender<StreamEvent>,
) -> RoundEnd {
    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
    {
        let Ok(mut s) = child.ctl.shared.lock() else {
            let _ = tx.send(StreamEvent::Error("internal error (lock)".into()));
            return RoundEnd::Finished;
        };
        if let Some(err) = s.pending_error.take() {
            let _ = tx.send(StreamEvent::Error(err));
            return RoundEnd::Finished;
        }
        if !s.alive {
            drop(s);
            return RoundEnd::EarlyExit;
        }
        s.round = Some(Round {
            tx: tx.clone(),
            ctl: ctl_tx,
        });
        s.last_activity = Instant::now();
    }
    let mut guard = RoundGuard::new(child.ctl.clone());
    if let Some(l) = limits {
        let _ = tx.send(StreamEvent::PlanLimits(l));
    }
    child.ctl.bridge.reopen();
    let partial = !deliveries.is_empty();
    for (id, outcome) in deliveries {
        child.ctl.bridge.deliver(&id, outcome);
    }
    if partial {
        // koma answered this round; any call it did not answer would otherwise
        // keep the CLI waiting for days (review #15).
        for id in child.ctl.bridge.open_ids() {
            child
                .ctl
                .bridge
                .deliver(&id, ToolOutcome::error("koma did not run this tool call."));
        }
    }
    if let Some(frame) = frame {
        if child.stdin.send(frame).await.is_err() {
            // The writer is gone: the reader reports the exit.
        }
    }
    let mut grace: Option<tokio::time::Instant> = None;
    let end = loop {
        let sleep = async {
            match grace {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            c = ctl_rx.recv() => match c {
                Some(Ctl::Stopped) => grace = Some(tokio::time::Instant::now() + RESULT_GRACE),
                Some(Ctl::Finished) | None => break RoundEnd::Finished,
                Some(Ctl::EarlyExit) => break RoundEnd::EarlyExit,
            },
            _ = sleep => {
                let detached = child.ctl.shared.lock().ok().and_then(|mut s| {
                    s.mapper.mark_finished_early();
                    s.round.take()
                });
                if detached.is_some() {
                    let _ = tx.send(StreamEvent::Done);
                }
                break RoundEnd::Finished;
            }
            _ = tx.closed() => break RoundEnd::Cancelled,
        }
    };
    if end != RoundEnd::Cancelled {
        guard.disarm();
    }
    // Cancelled: the guard kills the child and fails parked calls on drop.
    drop(guard);
    end
}

/// Split koma's System message into (cached head, volatile tail).
pub fn split_system(messages: &[ChatMessage]) -> (String, String) {
    let Some(sys) = messages.iter().find(|m| m.role == Role::System) else {
        return (String::new(), String::new());
    };
    match sys.content.split_once(crate::dto::chat::CACHE_SPLIT_MARK) {
        Some((head, tail)) => (head.to_string(), tail.trim().to_string()),
        None => (sys.content.clone(), String::new()),
    }
}

/// The system-prompt file text: koma's head plus the tool-prefix line.
pub fn system_file_text(head: &str) -> String {
    let mut s = String::with_capacity(head.len() + TOOL_PREFIX_NOTE.len());
    s.push_str(head.trim_end());
    s.push_str(TOOL_PREFIX_NOTE);
    s
}

/// Fingerprint of everything that needs a respawn when it changes.
pub fn fingerprint(model: &str, effort: &str, head: &str, cwd: &Path, version: &str) -> String {
    let mut h = Fnv::default();
    h.field(model)
        .field(effort)
        .field(head)
        .field(&cwd.to_string_lossy())
        .field(version);
    format!("{:016x}", h.finish())
}

/// Resolve the child's working directory.
pub fn child_cwd(cwd: Option<&PathBuf>, session_dir: Option<&PathBuf>) -> PathBuf {
    cwd.filter(|p| p.is_dir())
        .or(session_dir.filter(|p| p.is_dir()))
        .cloned()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
}
