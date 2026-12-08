//! The child registry: one live claude child per scope (`sess:<id>` /
//! `sub:<id>`), spawned on the daemon's main runtime, capped machine-wide, idle
//! children killed, and the dedicated 0600 Plan MCP socket.
//!
//! **Runtime (review #13).** Children, their reader/writer/waiter tasks, the MCP
//! listener and the idle reaper all run on the runtime the registry was created
//! with (`init(handle)` from the daemon's main runtime). Callers on short-lived
//! runtimes only send it work and await replies, so no reaper or reader is lost
//! when their runtime drops.
//!
//! **Caps (review #12).** At most [`super::MAX_LIVE_SESSION_CHILDREN`] live
//! session children per MACHINE: each holds an exclusive `flock` on one slot file
//! under `~/.koma/claude-sub/slots/` (released by the kernel when the process
//! dies). A full cap first evicts this daemon's least recently used idle child,
//! else the call fails with a clear message. Sub-agent children are capped per
//! daemon ([`MAX_SUBAGENT_CHILDREN`]). Idle children (no round, no activity for
//! [`super::IDLE_KILL_SECS`]) are killed; the next turn resumes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedSender;

use crate::dto::chat::{ChatMessage, Role};
use crate::dto::openrouter::ImageWireCtx;
use crate::service::StreamEvent;

use super::bin::{BinCache, BinInfo};
use super::errors::PlanError;
use super::limits::LimitsStore;
use super::mcp::{Bridge, ToolOutcome, ToolSpec};
use super::session::{
    self, child_cwd, fingerprint, message_hash, plan_delta, run_round, split_system,
    system_file_text, ChildCtl, LiveChild, Persisted, RoundEnd, SyncPoint, Synced,
};
use super::spawn::{self, PromptMode, SessionArgs, SessionStart};
use super::wire::{self, UserBlock};
use super::PlanCtx;

/// A child parked on a koma tool call (approval wait) is kept this long before
/// the reaper gives up on it (leak backstop; `end_turn` normally releases it).
pub const PARKED_IDLE: Duration = Duration::from_secs(6 * 60 * 60);

/// How long a new session waits for a machine slot (a just-ended turn on this
/// daemon becoming evictable) before the cap is reported.
const SLOT_RETRY: Duration = Duration::from_secs(2);

/// Live sub-agent children per daemon.
pub const MAX_SUBAGENT_CHILDREN: usize = 2;

/// Registry settings (paths are injectable for tests).
#[derive(Debug, Clone)]
pub struct RegistryConfig {
    /// Socket, mcp-config files and temp system-prompt files (0700).
    pub run_dir: PathBuf,
    /// Machine-wide slot lock files.
    pub slot_dir: PathBuf,
    pub max_sessions: usize,
    pub max_subagents: usize,
    pub idle: Duration,
    pub reap_every: Duration,
    /// Binary override (tests); `None` = normal lookup.
    pub bin: Option<PathBuf>,
    /// The MCP shim command: program and leading args (`--sock <path>` follows).
    pub shim: (PathBuf, Vec<String>),
    /// `~/.koma/plan-limits.json` (`None` = memory only).
    pub limits_path: Option<PathBuf>,
    pub prompt_mode: PromptMode,
    pub thinking_display: bool,
}

impl RegistryConfig {
    /// Production paths under `~/.koma`.
    pub fn default_paths() -> Option<Self> {
        let base = crate::model::store::base_dir().ok()?;
        let exe = std::env::current_exe().ok()?;
        let prompt_mode = match std::env::var("KOMA_PLAN_PROMPT_MODE").as_deref() {
            Ok("append") => PromptMode::Append,
            _ => PromptMode::Replace,
        };
        // Own 0700 dir, NOT `~/.koma/run`: the daemon admin verbs treat every
        // `run/*.sock` as a session daemon socket.
        Some(Self {
            run_dir: base.join("claude-sub"),
            slot_dir: base.join("claude-sub").join("slots"),
            max_sessions: super::MAX_LIVE_SESSION_CHILDREN,
            max_subagents: MAX_SUBAGENT_CHILDREN,
            idle: Duration::from_secs(super::IDLE_KILL_SECS),
            reap_every: Duration::from_secs(30),
            bin: None,
            shim: (exe, vec![super::shim::SUBCOMMAND.to_string()]),
            limits_path: LimitsStore::default_path(),
            prompt_mode,
            thinking_display: true,
        })
    }
}

// ─── Machine-wide slots ──────────────────────────────────────────────────────

/// One held slot; the `flock` is released when the file closes (drop or exit).
pub struct SlotGuard {
    _file: std::fs::File,
}

/// Try to take one of `max` slot locks under `dir`.
pub fn try_slot(dir: &Path, max: usize) -> Option<SlotGuard> {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        for i in 0..max {
            let Ok(file) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(dir.join(format!("slot-{i}.lock")))
            else {
                continue;
            };
            // SAFETY: flock on an fd we own.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return Some(SlotGuard { _file: file });
            }
        }
        None
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = max;
        None
    }
}

/// How many slots are held machine-wide (for doctor).
#[allow(dead_code)] // Contract for U4/U5/U8.
pub fn slots_in_use(dir: &Path, max: usize) -> usize {
    let mut held = Vec::new();
    while let Some(g) = try_slot(dir, max) {
        held.push(g);
    }
    max - held.len()
}

// ─── Request ─────────────────────────────────────────────────────────────────

/// One Plan request, as `stream_complete_plan` hands it over.
pub struct PlanRequest {
    pub ctx: PlanCtx,
    pub model: String,
    pub effort: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    pub image_ctx: Option<ImageWireCtx>,
}

#[derive(Default)]
struct ScopeState {
    child: Option<LiveChild>,
    session_id: Option<String>,
    synced: Synced,
    loaded: bool,
    interrupted: bool,
    mode_hash: Option<u64>,
    /// [`PlanCtx::context_key`] last sent with `<koma-context>`.
    context_key: Option<u64>,
}

/// The registry. Use [`global`] in the daemon; tests build their own.
pub struct Registry {
    cfg: RegistryConfig,
    handle: Handle,
    bins: BinCache,
    limits: Arc<LimitsStore>,
    scopes: Mutex<HashMap<String, Arc<tokio::sync::Mutex<ScopeState>>>>,
    live: Arc<Mutex<HashMap<String, Arc<ChildCtl>>>>,
    tokens: Arc<Mutex<HashMap<String, Weak<Bridge>>>>,
    listener: tokio::sync::OnceCell<PathBuf>,
    stop: Arc<tokio::sync::Notify>,
    seq: AtomicU64,
    thinking_display: AtomicBool,
    /// Tests: hold every spawn task here (signalling it entered) so a test can
    /// drop the caller while it awaits the spawn.
    #[cfg(test)]
    spawn_gate: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
}

fn random_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn wrap(tag: &str, text: &str) -> String {
    format!("<{tag}>\n{}\n</{tag}>", text.trim())
}

/// Index where the trailing new turn starts (after the last assistant message).
fn trailing_turn_start(msgs: &[&ChatMessage]) -> usize {
    msgs.iter()
        .rposition(|m| m.role == Role::Assistant)
        .map(|i| i + 1)
        .unwrap_or(0)
}

impl Registry {
    pub fn new(cfg: RegistryConfig, handle: Handle) -> Arc<Self> {
        let limits = Arc::new(LimitsStore::new(cfg.limits_path.clone()));
        let thinking = cfg.thinking_display;
        let reg = Arc::new(Self {
            cfg,
            handle,
            bins: BinCache::default(),
            limits,
            scopes: Mutex::new(HashMap::new()),
            live: Arc::new(Mutex::new(HashMap::new())),
            tokens: Arc::new(Mutex::new(HashMap::new())),
            listener: tokio::sync::OnceCell::new(),
            stop: Arc::new(tokio::sync::Notify::new()),
            seq: AtomicU64::new(1),
            thinking_display: AtomicBool::new(thinking),
            #[cfg(test)]
            spawn_gate: Mutex::new(None),
        });
        let weak = Arc::downgrade(&reg);
        let every = reg.cfg.reap_every;
        let stop = reg.stop.clone();
        reg.handle.spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(every) => {}
                    _ = stop.notified() => break,
                }
                let Some(reg) = weak.upgrade() else { break };
                reg.reap();
            }
        });
        reg
    }

    pub fn limits(&self) -> &Arc<LimitsStore> {
        &self.limits
    }

    /// The runtime children are spawned on (the daemon's main runtime).
    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// The checked claude binary (cached detect).
    pub async fn bin_info(&self) -> Result<BinInfo, super::detect::DetectError> {
        self.bins.resolve(self.cfg.bin.as_ref()).await
    }

    /// Forget the cached detect (after a sign-in failure).
    pub fn invalidate_bin(&self) {
        self.bins.invalidate();
    }

    /// The private 0700 directory for sockets, configs and temp prompt files.
    pub fn run_dir(&self) -> &Path {
        &self.cfg.run_dir
    }

    /// A fresh sequence number for temp file names.
    pub fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }

    fn scope_state(&self, scope: &str) -> Arc<tokio::sync::Mutex<ScopeState>> {
        let mut map = match self.scopes.lock() {
            Ok(m) => m,
            Err(p) => p.into_inner(),
        };
        map.entry(scope.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(ScopeState::default())))
            .clone()
    }

    /// Tests: every later spawn task notifies `entered`, then waits for `release`.
    #[cfg(test)]
    pub fn gate_spawns(&self, entered: Arc<tokio::sync::Notify>, release: Arc<tokio::sync::Notify>) {
        if let Ok(mut g) = self.spawn_gate.lock() {
            *g = Some((entered, release));
        }
    }

    /// Registered MCP tokens (tests: every one belongs to a live child).
    #[cfg(test)]
    pub fn token_count(&self) -> usize {
        self.tokens.lock().map(|t| t.len()).unwrap_or(0)
    }

    /// Live children of this daemon.
    pub fn live_children(&self) -> usize {
        self.live
            .lock()
            .map(|m| m.values().filter(|c| c.alive()).count())
            .unwrap_or(0)
    }

    /// Kill the scope's child for an interrupt. Parked calls fail; the next turn
    /// resumes and accepts the dropped interrupted tail.
    pub fn interrupt(&self, scope: &str) {
        let ctl = self.live.lock().ok().and_then(|m| m.get(scope).cloned());
        if let Some(ctl) = ctl {
            ctl.interrupt("koma interrupted the turn; this tool call was cancelled.");
        }
    }

    /// Answer every parked call of the scope with an error (stale calls when koma
    /// ends a turn without delivering results, review #15).
    pub fn fail_all(&self, scope: &str, reason: &str) {
        let ctl = self.live.lock().ok().and_then(|m| m.get(scope).cloned());
        if let Some(ctl) = ctl {
            ctl.bridge.fail_all(reason);
        }
    }

    /// koma ended the scope's turn. If the CLI still waits on parked tool calls,
    /// kill it (parked calls get an error; the next turn resumes with the
    /// cancelled note) rather than let it continue a turn koma will never read.
    pub fn end_turn(&self, scope: &str) {
        let ctl = self.live.lock().ok().and_then(|m| m.get(scope).cloned());
        if let Some(ctl) = ctl {
            if ctl.bridge.has_open_calls() {
                ctl.interrupt("koma ended the turn; this tool call was not run.");
            }
        }
    }

    /// Deliver one result to the scope's bridge outside a stream call.
    pub fn deliver(&self, scope: &str, id: &str, outcome: ToolOutcome) -> bool {
        let ctl = self.live.lock().ok().and_then(|m| m.get(scope).cloned());
        ctl.is_some_and(|c| c.bridge.deliver(id, outcome))
    }

    /// Replace the scope's advertised tools (sends `list_changed`).
    pub fn set_tools(&self, scope: &str, tools: Vec<ToolSpec>) {
        let ctl = self.live.lock().ok().and_then(|m| m.get(scope).cloned());
        if let Some(c) = ctl {
            c.bridge.set_tools(tools);
        }
    }

    /// Session closed or deleted: kill its child and forget the scope.
    pub fn close(&self, scope: &str) {
        let ctl = self.live.lock().ok().and_then(|mut m| m.remove(scope));
        if let Some(ctl) = ctl {
            ctl.kill();
            ctl.bridge.fail_all("The koma session was closed.");
        }
        if let Ok(mut m) = self.scopes.lock() {
            m.remove(scope);
        }
    }

    /// Daemon shutdown: kill every child, stop the listener and reaper.
    pub fn shutdown(&self) {
        let all: Vec<Arc<ChildCtl>> = self
            .live
            .lock()
            .map(|mut m| m.drain().map(|(_, c)| c).collect())
            .unwrap_or_default();
        for c in all {
            c.kill();
            c.bridge.fail_all("koma is shutting down.");
        }
        if let Ok(mut m) = self.scopes.lock() {
            m.clear();
        }
        self.stop.notify_waiters();
        if let Some(p) = self.listener.get() {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Kill idle children (no round, no activity for the idle timeout).
    ///
    /// A child parked on `tools/call` (koma is waiting on a human approval, or
    /// running a long tool) is NOT idle: killing it would make the approved
    /// tool's result arrive at a resumed child that was told its calls were
    /// cancelled. `end_turn` / `interrupt` release stale parked calls, so a
    /// parked child is only reaped after [`PARKED_IDLE`] as a leak backstop.
    pub(super) fn reap(&self) {
        let scopes: Vec<Arc<tokio::sync::Mutex<ScopeState>>> = self
            .scopes
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        for s in scopes {
            let Ok(mut st) = s.try_lock() else { continue };
            let idle = st.child.as_ref().is_some_and(|c| {
                if c.ctl.bridge.has_open_calls() {
                    c.ctl.idle_for(self.cfg.idle.max(PARKED_IDLE))
                } else {
                    c.ctl.idle_for(self.cfg.idle)
                }
            });
            if idle {
                if st.child.as_ref().is_some_and(|c| c.ctl.bridge.has_open_calls()) {
                    st.interrupted = true;
                }
                st.child = None;
            }
        }
    }

    /// A machine slot for a new session child. A full cap first evicts this
    /// daemon's least recently used idle child (its flock is released on drop).
    /// A turn that has just ended can still look busy for a moment (its round
    /// detaching, its scope lock held), so the attempt is retried briefly before
    /// the cap is reported.
    async fn take_session_slot(&self, scope: &str) -> Result<SlotGuard, PlanError> {
        let deadline = Instant::now() + SLOT_RETRY;
        loop {
            if let Some(slot) = try_slot(&self.cfg.slot_dir, self.cfg.max_sessions) {
                return Ok(slot);
            }
            if self.evict_idle_session(scope) {
                if let Some(slot) = try_slot(&self.cfg.slot_dir, self.cfg.max_sessions) {
                    return Ok(slot);
                }
            }
            if Instant::now() >= deadline {
                return Err(PlanError::Busy {
                    max: self.cfg.max_sessions,
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Evict this daemon's least recently used idle session child (cap reached).
    fn evict_idle_session(&self, except: &str) -> bool {
        let scopes: Vec<(String, Arc<tokio::sync::Mutex<ScopeState>>)> = self
            .scopes
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let mut best: Option<(Instant, Arc<tokio::sync::Mutex<ScopeState>>)> = None;
        for (scope, s) in scopes {
            if scope == except || !scope.starts_with("sess:") {
                continue;
            }
            let Ok(st) = s.try_lock() else { continue };
            let Some(c) = &st.child else { continue };
            if c.ctl.busy() || c.ctl.bridge.has_open_calls() {
                continue;
            }
            let at = c
                .ctl
                .shared
                .lock()
                .map(|x| x.last_activity)
                .unwrap_or_else(|_| Instant::now());
            drop(st);
            if best.as_ref().is_none_or(|(b, _)| at < *b) {
                best = Some((at, s));
            }
        }
        let Some((_, s)) = best else { return false };
        let Ok(mut st) = s.try_lock() else {
            return false;
        };
        st.child = None;
        true
    }

    async fn ensure_listener(self: &Arc<Self>) -> Result<PathBuf, PlanError> {
        let reg = self.clone();
        self.listener
            .get_or_try_init(|| async move {
                let path = reg
                    .cfg
                    .run_dir
                    .join(format!("plan-mcp-{}.sock", std::process::id()));
                let tokens = reg.tokens.clone();
                let stop = reg.stop.clone();
                let p = path.clone();
                reg.handle
                    .spawn(async move { bind_and_serve(p, tokens, stop) })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
                    .map(|_| path)
            })
            .await
            .cloned()
            .map_err(|e| PlanError::Crashed {
                detail: format!("could not open koma's tool bridge socket: {e}"),
            })
    }

    /// The entry: run one request on the scope's child.
    pub async fn stream(self: &Arc<Self>, req: PlanRequest, tx: UnboundedSender<StreamEvent>) {
        if let Some(e) = self.limits.blocked() {
            let _ = tx.send(StreamEvent::Error(e.to_string()));
            return;
        }
        let bin = match self.bins.resolve(self.cfg.bin.as_ref()).await {
            Ok(b) => b,
            Err(e) => {
                let _ = tx.send(StreamEvent::Error(e.to_string()));
                return;
            }
        };
        let scope_arc = self.scope_state(&req.ctx.scope);
        let mut st = scope_arc.lock().await;
        self.stream_locked(&mut st, &bin, req, &tx).await;
    }

    async fn stream_locked(
        self: &Arc<Self>,
        st: &mut ScopeState,
        bin: &BinInfo,
        req: PlanRequest,
        tx: &UnboundedSender<StreamEvent>,
    ) {
        let scope = req.ctx.scope.clone();
        let persist_dir = req.ctx.session_dir.clone();
        if !st.loaded {
            st.loaded = true;
            if let Some(p) = persist_dir.as_deref().and_then(Persisted::load) {
                if !p.session_id.is_empty() {
                    st.session_id = Some(p.session_id);
                    st.synced.persisted = Some((p.synced_len, p.synced_hash));
                }
            }
        }
        let (head, sys_tail) = split_system(&req.messages);
        let volatile = if req.ctx.volatile.trim().is_empty() {
            sys_tail
        } else {
            req.ctx.volatile.clone()
        };
        let msgs: Vec<&ChatMessage> = req
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .collect();
        let chain: Vec<u64> = if req.ctx.chain.len() == msgs.len() {
            req.ctx.chain.clone()
        } else {
            msgs.iter().map(|m| message_hash(m)).collect()
        };
        let roles: Vec<Role> = msgs.iter().map(|m| m.role).collect();
        let cwd = child_cwd(req.ctx.cwd.as_ref(), persist_dir.as_ref());
        let fp = fingerprint(&req.model, &req.effort, &head, &cwd, &bin.version_string());
        let mode_hash = {
            let mut h = session::Fnv::default();
            h.field(&req.ctx.mode_note);
            h.finish()
        };

        let mut force_reseed = false;
        for _attempt in 0..3 {
            // Retire a dead or stale child; remember an interrupt.
            if let Some(c) = &st.child {
                if c.ctl.was_interrupted() {
                    st.interrupted = true;
                }
                if !c.ctl.alive() || c.fingerprint != fp {
                    st.child = None;
                }
            }
            let allow_drop = st.interrupted || req.ctx.interrupted;
            // After an interrupt the CLI may hold a tool_use without a result, or
            // koma may have dropped the interrupted range: say so on resume.
            let was_interrupted = allow_drop;
            let sp = if force_reseed {
                SyncPoint::Diverged
            } else {
                st.synced.sync_point(&chain, allow_drop)
            };
            let resumable = persist_dir.is_some() && st.session_id.is_some() && !st.synced.is_empty();
            // (fresh conversation?, delta start, start mode, dropped tail)
            let (fresh, from, start, dropped) = match (sp, st.child.is_some()) {
                (SyncPoint::Prefix { at, dropped }, true) => (false, at, None, dropped),
                (SyncPoint::Prefix { at, dropped }, false) if resumable => (
                    false,
                    at,
                    st.session_id.clone().map(SessionStart::Resume),
                    dropped,
                ),
                _ => {
                    let start = if persist_dir.is_some() {
                        SessionStart::New(crate::model::app_config::new_uuid())
                    } else {
                        SessionStart::Ephemeral
                    };
                    (true, trailing_turn_start(&msgs), Some(start), false)
                }
            };
            if let Some(start) = start {
                st.child = None;
                if fresh {
                    st.synced.clear();
                }
                match self
                    .spawn_child(&scope, &req, bin, &head, &cwd, &fp, start.clone())
                    .await
                {
                    Ok(child) => {
                        st.session_id = match &start {
                            SessionStart::New(id) | SessionStart::Resume(id) => Some(id.clone()),
                            SessionStart::Ephemeral => None,
                        };
                        st.child = Some(child);
                    }
                    Err(e) => {
                        let _ = tx.send(StreamEvent::Error(e.to_string()));
                        return;
                    }
                }
            }
            let Some(child) = st.child.as_mut() else {
                let _ = tx.send(StreamEvent::Error("internal error: no claude child".into()));
                return;
            };

            // Keep the served tool set current (`list_changed` when it moved).
            child.ctl.bridge.set_tools(req.tools.clone());
            // Classify the delta.
            let bridge = child.ctl.bridge.clone();
            let knows = |id: &str| !fresh && bridge.knows(id);
            let delta: Vec<ChatMessage> = msgs[from.min(msgs.len())..]
                .iter()
                .map(|m| (*m).clone())
                .collect();
            let mut plan = plan_delta(&delta, &knows, req.image_ctx.as_ref());
            drop(delta);
            if !fresh
                && !dropped
                && !was_interrupted
                && plan.deliveries.is_empty()
                && plan.user.is_empty()
                && !bridge.has_open_calls()
            {
                // Nothing new since the last request and nothing parked: koma is
                // regenerating the last answer (resend after dropping it). The
                // child already answered, so start a new conversation from koma's
                // history instead of nudging it with an empty "continue".
                st.child = None;
                force_reseed = true;
                continue;
            }
            if plan.deliveries.is_empty() && !child.fresh && bridge.has_open_calls() {
                // koma moved on without answering the parked calls (deny-all,
                // step limit, an intercept): a frame now would queue behind them.
                // Kill and resume instead; the CLI gets the cancelled note.
                st.child = None;
                st.interrupted = true;
                continue;
            }

            // Prefix texts, newest-most-important last: context, mode, seed, note.
            let mut lead: Vec<String> = Vec::new();
            let mode_changed = st.mode_hash != Some(mode_hash);
            // A skill / extension context activated mid-session (bounded: only
            // when its hash moved, never on ordinary turns).
            let context_changed = st.context_key.is_some_and(|k| k != req.ctx.context_key);
            if (child.fresh || mode_changed || context_changed) && !volatile.trim().is_empty() {
                lead.push(wrap("koma-context", &volatile));
            }
            if (child.fresh || mode_changed) && !req.ctx.mode_note.trim().is_empty() {
                lead.push(wrap("koma-mode", &req.ctx.mode_note));
            }
            if fresh {
                let prior: Vec<ChatMessage> = msgs[..from.min(msgs.len())]
                    .iter()
                    .map(|m| (*m).clone())
                    .collect();
                if let Some(seed) = super::seed::build(&prior, super::seed::SEED_CAP) {
                    lead.push(seed);
                }
            }
            if dropped || (was_interrupted && !fresh) {
                // Results folded in from before the restart came from calls that
                // DID run: never tell the model they were cancelled (it would run
                // a side-effecting tool twice).
                lead.push(if plan.folded > 0 && !dropped {
                    session::RESUMED_NOTE.to_string()
                } else {
                    session::CANCELLED_NOTE.to_string()
                });
            }
            if plan.deliveries.is_empty() {
                for t in lead.into_iter().rev() {
                    plan.prepend_text(t);
                }
                if plan.user.is_empty() {
                    plan.user.push(UserBlock::Text("Continue.".into()));
                }
            } else {
                for t in lead {
                    plan.push_text(t);
                }
            }
            let frame = (!plan.user.is_empty()).then(|| wire::user_frame(&plan.user));
            child.fresh = false;
            st.mode_hash = Some(mode_hash);
            st.context_key = Some(req.ctx.context_key);
            st.synced.set(&chain, &roles);
            st.interrupted = false;
            if let (Some(dir), Some(sid)) = (&persist_dir, &st.session_id) {
                Persisted {
                    session_id: sid.clone(),
                    synced_len: chain.len(),
                    synced_hash: session::chain_hash(&chain),
                    fingerprint: fp.clone(),
                }
                .save(dir);
            }

            let limits = self.limits.latest();
            let Some(child) = st.child.as_ref() else { return };
            let end = run_round(child, plan.deliveries, frame, limits, tx).await;
            match end {
                RoundEnd::Finished => return,
                RoundEnd::Cancelled => {
                    st.interrupted = true;
                    st.child = None;
                    return;
                }
                RoundEnd::EarlyExit => {
                    let stderr = child
                        .ctl
                        .stderr
                        .lock()
                        .map(|r| r.text())
                        .unwrap_or_default();
                    let was_resume = !fresh;
                    st.child = None;
                    st.synced.clear();
                    if stderr.contains("thinking-display")
                        && self.thinking_display.swap(false, Ordering::SeqCst)
                    {
                        // A future CLI rejected the hidden flag: retry without it.
                        continue;
                    }
                    if was_resume && !force_reseed {
                        // `--resume` failed: reseed a new conversation.
                        force_reseed = true;
                        continue;
                    }
                    st.session_id = None;
                    // Re-check the CLI (version, sign-in) on the next call.
                    self.bins.invalidate();
                    let mut ring = super::errors::StderrRing::default();
                    ring.push(stderr.as_bytes());
                    let err = super::errors::from_exit(&ring);
                    let _ = tx.send(StreamEvent::Error(err.to_string()));
                    return;
                }
            }
        }
        let _ = tx.send(StreamEvent::Error(
            "The claude CLI could not start a session.".into(),
        ));
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_child(
        self: &Arc<Self>,
        scope: &str,
        req: &PlanRequest,
        bin: &BinInfo,
        head: &str,
        cwd: &Path,
        fp: &str,
        start: SessionStart,
    ) -> Result<LiveChild, PlanError> {
        // Runs its closures if this future returns early or is dropped mid-spawn
        // (an abort while awaiting the listener or the spawn task): the token,
        // prompt and MCP config files and the machine slot never outlive it.
        let mut on_drop = Cleanup::default();
        // Caps.
        if scope.starts_with("sub:") {
            let subs = self
                .live
                .lock()
                .map(|m| {
                    m.iter()
                        .filter(|(k, c)| k.starts_with("sub:") && c.alive())
                        .count()
                })
                .unwrap_or(0);
            if subs >= self.cfg.max_subagents {
                return Err(PlanError::Busy {
                    max: self.cfg.max_subagents,
                });
            }
        } else {
            let slot = self.take_session_slot(scope).await?;
            on_drop.push(Box::new(move || drop(slot)));
        }
        let sock = self.ensure_listener().await?;
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();

        // System prompt file (never argv, review #3).
        let sys_path = match &req.ctx.session_dir {
            Some(d) => d.join(session::SYSTEM_FILE),
            None => self.cfg.run_dir.join(format!("claude-sub-{pid}-{seq}.md")),
        };
        session::write_private(&sys_path, system_file_text(head).as_bytes()).map_err(|e| {
            PlanError::Crashed {
                detail: format!("could not write the system prompt file: {}", e.kind()),
            }
        })?;
        if req.ctx.session_dir.is_none() {
            let p = sys_path.clone();
            on_drop.push(Box::new(move || {
                let _ = std::fs::remove_file(p);
            }));
        }

        // Bridge + token + mcp config (0600; the token rides the config's env).
        let bridge = Bridge::new();
        bridge.set_tools(req.tools.clone());
        let token = random_token();
        if let Ok(mut t) = self.tokens.lock() {
            t.insert(token.clone(), Arc::downgrade(&bridge));
        }
        {
            let tokens = self.tokens.clone();
            let token = token.clone();
            on_drop.push(Box::new(move || {
                if let Ok(mut t) = tokens.lock() {
                    t.remove(&token);
                }
            }));
        }
        let mut shim_args = self.cfg.shim.1.clone();
        shim_args.push("--sock".into());
        shim_args.push(sock.to_string_lossy().into_owned());
        let config = serde_json::json!({
            "mcpServers": {
                "koma": {
                    "type": "stdio",
                    "command": self.cfg.shim.0.to_string_lossy(),
                    "args": shim_args,
                    "env": { super::shim::TOKEN_ENV: token },
                }
            }
        });
        let cfg_path = self.cfg.run_dir.join(format!("plan-mcp-{pid}-{seq}.json"));
        session::write_private(&cfg_path, config.to_string().as_bytes()).map_err(|e| {
            PlanError::Crashed {
                detail: format!("could not write the MCP config: {}", e.kind()),
            }
        })?;
        {
            let p = cfg_path.clone();
            on_drop.push(Box::new(move || {
                let _ = std::fs::remove_file(p);
            }));
        }

        let args = SessionArgs {
            model: req.model.clone(),
            effort: req.effort.clone(),
            mcp_config: cfg_path,
            system_prompt_file: sys_path,
            prompt_mode: self.cfg.prompt_mode,
            start,
            thinking_display: self.thinking_display.load(Ordering::SeqCst),
        };
        let argv = spawn::session_argv(&args);
        let program = bin.path.clone();
        let cwd = cwd.to_path_buf();
        let limits = self.limits.clone();
        let alias = req.model.clone();
        let spawn_bridge = bridge.clone();
        #[cfg(test)]
        let gate = self.spawn_gate.lock().ok().and_then(|g| g.clone());
        let spawned = self
            .handle
            .spawn(async move {
                #[cfg(test)]
                if let Some((entered, release)) = gate {
                    entered.notify_one();
                    release.notified().await;
                }
                let child = spawn::spawn(&program, &argv, &cwd)?;
                let pid = child.id().unwrap_or(0);
                let ctl = ChildCtl::new(pid, spawn_bridge, alias, false);
                let stdin = session::start_tasks(child, ctl.clone(), limits);
                Ok::<_, std::io::Error>((ctl, stdin))
            })
            .await;
        let (ctl, stdin) = match spawned {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => {
                return Err(PlanError::Crashed {
                    detail: format!("could not start the claude CLI: {}", e.kind()),
                });
            }
            Err(e) => {
                return Err(PlanError::Crashed {
                    detail: format!("could not start the claude CLI: {e}"),
                });
            }
        };
        if let Ok(mut m) = self.live.lock() {
            m.insert(scope.to_string(), ctl.clone());
        }
        {
            let live = self.live.clone();
            let scope = scope.to_string();
            let mine = ctl.clone();
            on_drop.push(Box::new(move || {
                if let Ok(mut m) = live.lock() {
                    if m.get(&scope).is_some_and(|c| Arc::ptr_eq(c, &mine)) {
                        m.remove(&scope);
                    }
                }
            }));
        }
        Ok(LiveChild {
            ctl,
            stdin,
            fingerprint: fp.to_string(),
            fresh: true,
            on_drop: on_drop.disarm(),
        })
    }
}

/// Bind the 0600 Plan socket and spawn its accept loop (on the current runtime).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn bind_and_serve(
    path: PathBuf,
    tokens: Arc<Mutex<HashMap<String, Weak<Bridge>>>>,
    stop: Arc<tokio::sync::Notify>,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&path);
    if let Some(dir) = path.parent() {
        sweep_stale(dir);
    }
    let listener = tokio::net::UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                a = listener.accept() => a,
                _ = stop.notified() => break,
            };
            let Ok((stream, _)) = accepted else { continue };
            let tokens = tokens.clone();
            tokio::spawn(handle_conn(stream, tokens));
        }
    });
    Ok(())
}

/// Remove sockets, mcp configs (dead tokens) and temp prompts left by daemons
/// that are gone. Names carry the owning pid: `plan-mcp-<pid>[-<seq>].*`,
/// `claude-sub-<pid>-<seq>.md`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn sweep_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let me = std::process::id();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let rest = name
            .strip_prefix("plan-mcp-")
            .or_else(|| name.strip_prefix("claude-sub-"));
        let Some(rest) = rest else { continue };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let Ok(pid) = digits.parse::<u32>() else { continue };
        let alive = pid == me || super::pid_alive(i64::from(pid));
        if !alive {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn bind_and_serve(
    _path: PathBuf,
    _tokens: Arc<Mutex<HashMap<String, Weak<Bridge>>>>,
    _stop: Arc<tokio::sync::Notify>,
) -> Result<(), String> {
    Err(super::UNSUPPORTED_OS.to_string())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn handle_conn(
    stream: tokio::net::UnixStream,
    tokens: Arc<Mutex<HashMap<String, Weak<Bridge>>>>,
) {
    use tokio::io::{AsyncWriteExt, BufReader};
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let mut line = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_secs(10),
        super::mcp::read_capped_line(&mut reader, &mut line, 4096),
    )
    .await;
    let reply = |ok: bool, err: Option<String>| {
        let mut v = serde_json::to_vec(&super::shim::HelloReply { ok, error: err }).unwrap_or_default();
        v.push(b'\n');
        v
    };
    let bridge = match read {
        Ok(Ok(Some(true))) => match super::shim::check_hello(&line) {
            Ok(token) => {
                let found = tokens.lock().ok().and_then(|t| {
                    t.iter()
                        .find(|(k, _)| super::shim::token_eq(k, &token))
                        .and_then(|(_, b)| b.upgrade())
                });
                match found {
                    Some(b) => Ok(b),
                    None => Err("unknown or expired plan-mcp token".to_string()),
                }
            }
            Err(e) => Err(e),
        },
        _ => Err("no plan-mcp hello".to_string()),
    };
    match bridge {
        Ok(bridge) => {
            if w.write_all(&reply(true, None)).await.is_err() {
                return;
            }
            super::mcp::serve(reader, w, bridge).await;
        }
        Err(e) => {
            let _ = w.write_all(&reply(false, Some(e))).await;
        }
    }
}

// ─── Global instance ─────────────────────────────────────────────────────────

static GLOBAL: OnceLock<Arc<Registry>> = OnceLock::new();

/// Create the daemon's registry on its MAIN runtime. Call once at daemon start
/// (later calls return the existing one).
pub fn init(handle: Handle) -> Option<&'static Arc<Registry>> {
    if let Some(r) = GLOBAL.get() {
        return Some(r);
    }
    let cfg = RegistryConfig::default_paths()?;
    let _ = GLOBAL.set(Registry::new(cfg, handle));
    GLOBAL.get()
}

/// The daemon's registry; created lazily on the current runtime if `init` was
/// not called (the main chat stream task runs on the main runtime).
#[cfg_attr(test, allow(dead_code))] // Test builds route scopes to fake registries.
pub fn global() -> Option<&'static Arc<Registry>> {
    GLOBAL
        .get()
        .or_else(|| Handle::try_current().ok().and_then(init))
}

/// The registry if it exists (never creates one).
pub fn existing() -> Option<&'static Arc<Registry>> {
    GLOBAL.get()
}

/// Cleanup closures that run on drop unless [`Cleanup::disarm`] hands them on
/// (to the [`LiveChild`] that then owns them).
#[derive(Default)]
pub(crate) struct Cleanup(Vec<Box<dyn FnOnce() + Send + Sync>>);

impl Cleanup {
    pub(crate) fn push(&mut self, f: Box<dyn FnOnce() + Send + Sync>) {
        self.0.push(f);
    }

    pub(crate) fn disarm(mut self) -> Vec<Box<dyn FnOnce() + Send + Sync>> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for f in self.0.drain(..) {
            f();
        }
    }
}
