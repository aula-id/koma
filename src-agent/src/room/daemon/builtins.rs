//! A [`BuiltinHost`](crate::room::actor::BuiltinHost) over koma's host tools.
//!
//! The work lane runs `bash`, files, web, and (for Red) the browser on this
//! machine through `execute_tool`. There is no private computer and no `sec_*`
//! catalog. Chat lanes get no host tools. The room `ToolCtx` carries no
//! security daemon and no cyber lane, so the coding confirmation gate (which
//! lives in the stream loop, not in `execute_tool`) is not consulted.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use crate::dto::chat::ToolCall;
use crate::room::actor::BuiltinHost;
use crate::room::lane::{LaneKind, ToolSpec};
use crate::room::registry::HOST_HANDLERS;
use crate::tool::{all_tools, execute_tool, ToolCtx};

/// Builds the tool context of an avatar that has none yet (a minion added while the room runs).
pub type CtxFactory = Box<dyn Fn(&str) -> Arc<ToolCtx> + Send + Sync>;

pub struct CtxBuiltins {
    /// One tool context per avatar. An avatar with none uses what `factory` builds for it, or
    /// `fallback`. It is a lock because a minion added in another room appears while this room runs.
    by_avatar: RwLock<BTreeMap<String, Arc<ToolCtx>>>,
    factory: Option<CtxFactory>,
    fallback: Arc<ToolCtx>,
    chat_specs: Vec<ToolSpec>,
    work_specs: Vec<ToolSpec>,
    /// `<session>/lanes`, where each lane keeps its archive.
    lanes_dir: Option<std::path::PathBuf>,
    /// Background jobs and the working directory, per lane.
    state: super::lane_state::LaneState,
    /// The skills each lane has loaded.
    skills: super::skill_book::SkillBook,
    /// Read for a role's `skills_allow`; bound when the room starts.
    registry: std::sync::OnceLock<Arc<crate::room::registry::RegistryHandle>>,
    /// What the policy lets the lanes do with git. The models never get git in any mode, so `NO_GIT` holds.
    git: crate::room::policy::GitMode,
    /// Where each lane's tools are rooted (ultracode worktrees); unset means the session workspace.
    roots: std::sync::OnceLock<crate::room::ultra::LaneRootFn>,
    /// Whether a lane may run git in bash now (the chief, with no goal in flight). Unset: nobody may.
    git_gate: std::sync::OnceLock<crate::room::actor::GitGate>,
}

impl CtxBuiltins {
    pub fn new(
        by_avatar: BTreeMap<String, Arc<ToolCtx>>,
        fallback: Arc<ToolCtx>,
        chat_specs: Vec<ToolSpec>,
        work_specs: Vec<ToolSpec>,
    ) -> Self {
        Self {
            lanes_dir: fallback.session_dir.as_ref().map(|dir| dir.join("lanes")),
            state: Default::default(),
            skills: Default::default(),
            registry: Default::default(),
            git: Default::default(),
            roots: Default::default(),
            git_gate: Default::default(),
            by_avatar: RwLock::new(by_avatar),
            factory: None,
            fallback,
            chat_specs,
            work_specs,
        }
    }

    /// Set what the policy lets the lanes do with git.
    pub fn with_host(mut self, git: crate::room::policy::GitMode) -> Self {
        self.git = git;
        self
    }

    /// One session context for every avatar. Host specs are the compiled tool
    /// list, the same for chat and work lanes; a role's allowlist narrows it.
    pub fn from_ctx(ctx: ToolCtx) -> Self {
        ctx.plan_read_only.store(false, Ordering::Release);
        Self {
            lanes_dir: ctx.session_dir.as_ref().map(|dir| dir.join("lanes")),
            state: Default::default(),
            skills: Default::default(),
            registry: Default::default(),
            git: Default::default(),
            roots: Default::default(),
            git_gate: Default::default(),
            by_avatar: RwLock::new(BTreeMap::new()),
            factory: None,
            fallback: Arc::new(ctx),
            chat_specs: host_tool_specs(),
            work_specs: host_tool_specs(),
        }
    }

    /// The skills this avatar's role may see. Everything when the role names none.
    fn skill_scope(&self, avatar: &str) -> crate::model::skill::search::Scope {
        let allow = self
            .registry
            .get()
            .and_then(|r| r.current().role_of(avatar).map(|role| role.skills_allow.clone()))
            .unwrap_or_default();
        crate::model::skill::search::Scope::new(&allow)
    }

    fn lane_skill_dir(&self, avatar: &str, kind: LaneKind) -> Option<std::path::PathBuf> {
        self.lanes_dir.as_ref().map(|root| crate::room::lane::lane_dir(root, avatar, kind))
    }

    /// `skill_find`, `skill_load` and `skill_unload` for one lane. A coding session keeps a loaded body
    /// in its session tail; a lane keeps the loaded names in its directory and the body comes back in
    /// this result and again in the lane's system prompt on every later run.
    fn skill_call(&self, avatar: &str, kind: LaneKind, lane: &str, mut ctx: ToolCtx, call: &ToolCall) -> String {
        use crate::tool::skill::SKILL_LOAD_PREFIX;
        let dir = self.lane_skill_dir(avatar, kind);
        let active = self.skills.active(lane, dir.as_deref());
        ctx.skill_scope = Some(self.skill_scope(avatar));
        ctx.active_skill_names = Some(active);
        let name = call.function.name.as_str();
        let args: serde_json::Value = serde_json::from_str(&crate::dto::chat::sanitize_tool_arguments(&call.function.arguments))
            .unwrap_or_else(|_| serde_json::json!({}));
        let wanted = args.get("name").and_then(serde_json::Value::as_str).unwrap_or("").trim().to_lowercase();
        match name {
            "skill_unload" => {
                if self.skills.unload(lane, dir.as_deref(), &wanted) {
                    format!("unloaded skill '{wanted}'.")
                } else {
                    format!("skill '{wanted}' was not loaded.")
                }
            }
            "skill_load" => {
                let result = execute_tool(&ctx, call);
                let Some(rest) = result.strip_prefix(SKILL_LOAD_PREFIX) else { return result };
                let (loaded, body) = rest.split_once('\n').unwrap_or((rest, ""));
                self.skills.load(lane, dir.as_deref(), loaded);
                let where_from = ctx
                    .skill_registry
                    .as_ref()
                    .and_then(|r| r.get(loaded))
                    .and_then(|s| s.skill_dir.clone())
                    .map(|d| format!("\nskill_dir: {} (read companion files with `read`)", d.display()))
                    .unwrap_or_default();
                format!("loaded skill '{loaded}'.{where_from}\n\n# Skill: {loaded}\n{body}")
            }
            _ => execute_tool(&ctx, call),
        }
    }

    /// Build the tool context of an avatar that has none yet with `factory`, once, the first time
    /// a lane of it asks.
    pub fn with_ctx_factory(mut self, factory: CtxFactory) -> Self {
        self.factory = Some(factory);
        self
    }

    /// Give `avatar` its own tool context (or replace it).
    pub fn set_ctx(&self, avatar: &str, ctx: Arc<ToolCtx>) {
        self.by_avatar.write().unwrap_or_else(|e| e.into_inner()).insert(avatar.to_string(), ctx);
    }

    /// Forget a removed avatar's context.
    pub fn drop_ctx(&self, avatar: &str) {
        self.by_avatar.write().unwrap_or_else(|e| e.into_inner()).remove(avatar);
    }

    /// The avatar's tool context: its own, else one the factory builds and remembers, else the
    /// room's.
    fn ctx_for(&self, avatar: &str) -> Arc<ToolCtx> {
        if let Some(ctx) = self.by_avatar.read().unwrap_or_else(|e| e.into_inner()).get(avatar) {
            return Arc::clone(ctx);
        }
        let Some(factory) = &self.factory else { return Arc::clone(&self.fallback) };
        let built = factory(avatar);
        let mut map = self.by_avatar.write().unwrap_or_else(|e| e.into_inner());
        Arc::clone(map.entry(avatar.to_string()).or_insert(built))
    }

    fn ctx(&self, avatar: &str) -> ToolCtx {
        (*self.ctx_for(avatar)).clone()
    }

    /// The avatar's tool context for one lane: rooted where the engine says (asked now, never
    /// cached), then moved to the lane's own `cd` when that stays inside the root. A lane that
    /// needs a worktree that is not there gets no workspace at all, so files and bash refuse.
    fn scoped(&self, avatar: &str, kind: LaneKind, lane: &str) -> ToolCtx {
        use crate::room::ultra::LaneRoot;
        let mut ctx = self.ctx(avatar);
        let root = self.roots.get().map_or(LaneRoot::Primary, |f| f(avatar, kind));
        match &root {
            LaneRoot::Primary => {}
            LaneRoot::Worktree(path) => {
                ctx.workspace = path.clone();
                ctx.workspaces = vec![path.clone()];
            }
            LaneRoot::Denied => {
                ctx.workspace = std::path::PathBuf::new();
                ctx.workspaces = Vec::new();
            }
        }
        if let Some(cwd) = self.state.cwd(lane) {
            let inside = match &root {
                LaneRoot::Primary => true,
                LaneRoot::Worktree(path) => cwd.starts_with(path),
                LaneRoot::Denied => false,
            };
            if inside {
                ctx.workspace = cwd;
            }
        }
        ctx
    }
}

/// Compiled schemas for [`HOST_HANDLERS`], in that order. A name the binary
/// does not implement is omitted, so the allowlist cannot advertise a ghost.
pub fn host_tool_specs() -> Vec<ToolSpec> {
    let tools = all_tools();
    HOST_HANDLERS
        .iter()
        .filter_map(|name| {
            let tool = tools.iter().find(|t| t.name() == *name)?;
            Some(ToolSpec {
                name: (*name).to_string(),
                description: tool.description().to_string(),
                parameters: tool.parameters(),
            })
        })
        .collect()
}

impl CtxBuiltins {
    /// `load_image`: read an image the user pointed at (or one already in this
    /// lane's `images/`), keep a copy in the lane's own directory, and attach it
    /// to a user turn so the model sees it on its next step. `attach: false`
    /// asks for numeric inspection only, as in the coding chat.
    fn load_image(&self, avatar: &str, kind: LaneKind, call: &ToolCall) -> (String, Vec<crate::dto::chat::ChatMessage>) {
        use crate::tool::internet::{image_inspection, load_image};
        let fail = |message: String| (format!("error: {message}"), Vec::new());
        let Some(root) = &self.lanes_dir else { return fail("this room keeps no lane directory to hold the image".into()) };
        let lane_dir = crate::room::lane::lane_dir(root, avatar, kind);
        let lane = format!("{avatar}.{}", if kind == LaneKind::Chat { "chat" } else { "work" });
        let args: serde_json::Value = serde_json::from_str(&crate::dto::chat::sanitize_tool_arguments(&call.function.arguments))
            .unwrap_or_else(|_| serde_json::json!({}));
        let mut ctx = self.ctx(avatar);
        if let Some(cwd) = self.state.cwd(&lane) {
            ctx.workspace = cwd;
        }
        // The lane's directory is its "session": `image_n` and its images/ live there.
        ctx.session_dir = Some(lane_dir.clone());
        let (path, bytes) = match load_image::read_validated_image_from_args(&ctx, &args) {
            Ok(found) => found,
            Err(e) => return fail(e.to_string()),
        };
        let (name, bytes, metadata) = if load_image::inspection_requested(&args) {
            let mut inspection = match image_inspection::inspect(&bytes, &args) {
                Ok(value) => value,
                Err(e) => return fail(e.to_string()),
            };
            inspection.metadata["source"]["path"] = path.to_string_lossy().to_string().into();
            match inspection.png {
                Some(png) => ("image-inspection.png".to_string(), png, Some(inspection.metadata)),
                None => return (inspection.metadata.to_string(), Vec::new()),
            }
        } else {
            let basename = path.file_name().and_then(|v| v.to_str()).unwrap_or("image.png").to_string();
            (basename, bytes, None)
        };
        let (attachment, marker) = match crate::model::attachment::ingest_image_bytes(&lane_dir.join("images"), &name, &bytes) {
            Ok(done) => done,
            Err(e) => return fail(format!("failed to keep the image: {e}")),
        };
        let shown = path.file_stem().and_then(|v| v.to_str()).unwrap_or("image").to_string();
        let result = match metadata {
            Some(mut metadata) => {
                metadata["image_n"] = attachment.marker_n.into();
                metadata.to_string()
            }
            None => format!("image loaded: {shown} → {marker}\n{}", path.display()),
        };
        let mut message = crate::dto::chat::ChatMessage::new(crate::dto::chat::Role::User, format!("[Image loaded: {shown}]"));
        message.attachments = vec![attachment];
        (result, vec![message])
    }
}

/// What a lane is told when it asks for git. The room keeps git out on purpose.
const NO_GIT: &str = "error: git is not available in the secure room";

/// What the chief is told when it asks for `git init` or `git clone`: only the user's yes runs it.
const NO_GIT_INIT: &str = "error: only the user's Yes on the git-init overlay creates a repo (call propose_git_init)";

/// What the chief is told when its git command is not one plain `git <command>`.
const GIT_PLAIN_ONLY: &str = "error: run git as one plain command, like: git status";

/// What the chief is told when git would touch the room's own branches or worktrees.
const GIT_ROOM_STATE: &str = "error: the room's own ultra branches and worktrees are off limits";

/// What the chief is told when git needs a destructive confirmation it cannot give.
const GIT_DESTRUCTIVE: &str = "error: destructive git is not allowed here";

/// Whether the command line runs `git init` or `git clone`: the word `git`, then `init` as a later word (past any global options).
pub(crate) fn invokes_git_init(command: &str) -> bool {
    let unquote = |w: &str| w.trim_matches(|c| c == '"' || c == '\'').to_string();
    let words: Vec<String> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '`'))
        .filter(|w| !w.is_empty())
        .map(unquote)
        .collect();
    words.iter().enumerate().any(|(i, w)| {
        let program = w.rsplit(['/', '\\']).next().unwrap_or(w);
        if program != "git" && program != "git.exe" {
            return false;
        }
        // The subcommand is the first word that is not an option (or the value of one that takes a value).
        let mut rest = words[i + 1..].iter();
        while let Some(a) = rest.next() {
            match a.as_str() {
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                    rest.next();
                }
                a if a.starts_with('-') => {}
                a => return a == "init" || a == "clone",
            }
        }
        false
    })
}

/// The words of one plain `git <subcommand> ...` command line, or `None` when it is anything more
/// (a pipe, a list, a substitution, a redirect, an escape, an unclosed quote, or a program other than git).
fn plain_git_args(command: &str) -> Option<Vec<String>> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    for c in command.trim().chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if matches!(c, '$' | '`' | '\\') => return None,
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() && c != '\n' => {
                if started {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None if matches!(c, ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '$' | '\\' | '\n') => return None,
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        words.push(cur);
    }
    let program = words.first()?.rsplit(['/', '\\']).next()?.to_string();
    if program != "git" && program != "git.exe" {
        return None;
    }
    Some(words.split_off(1))
}

/// Whether a git argument names one of the room's own branches (`ultra/<room>/...`) or worktrees (`ultra-*`).
fn touches_room_state(args: &[String]) -> bool {
    args.iter().any(|a| {
        let a = a.to_ascii_lowercase();
        let bytes = a.as_bytes();
        let branch = a.match_indices("ultra/").any(|(i, _)| i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
        branch || a.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).any(|part| part.starts_with("ultra-"))
    })
}

impl CtxBuiltins {
    /// Runs the chief's git command through `git_operator`, the tool normal chat uses: its destructive
    /// guard and SSH key apply. A destructive command is refused, since the chief has no way to confirm it.
    ///
    /// The rule that only the user's Yes creates a repo rests on this git gate plus these text checks
    /// (`git init`/`git clone` refused, one plain command only). It is not a sandbox: a program the chief
    /// is allowed to run can still make a repo some other way.
    fn chief_git(&self, ctx: &ToolCtx, command: &str, timeout_ms: u64) -> String {
        let Some(args) = plain_git_args(command) else { return GIT_PLAIN_ONLY.into() };
        if touches_room_state(&args) {
            return GIT_ROOM_STATE.into();
        }
        if ctx.workspace.as_os_str().is_empty() {
            return "error: no writable workspace root; cannot run bash".into();
        }
        let input = serde_json::json!({ "args": args, "timeout_ms": timeout_ms });
        match crate::tool::Tool::run(&crate::tool::git_operator::GitOperator, ctx, &input) {
            Ok(out) if out.starts_with("error: destructive operation detected") => GIT_DESTRUCTIVE.into(),
            Ok(out) => out,
            Err(e) => format!("error: {e}"),
        }
    }

    /// Whether this lane may run `command`, which runs git: only the chief's chat lane, with no goal in
    /// flight, and never `git init` (only the user's yes runs it).
    fn git_allowed(&self, avatar: &str, kind: LaneKind, command: &str) -> bool {
        self.git_gate.get().is_some_and(|gate| gate(avatar, kind)) && !invokes_git_init(command)
    }

    /// What a lane is told when its git command is refused.
    fn git_refusal(&self, avatar: &str, kind: LaneKind, command: &str) -> &'static str {
        if invokes_git_init(command) && self.git_gate.get().is_some_and(|gate| gate(avatar, kind)) {
            NO_GIT_INIT
        } else {
            NO_GIT
        }
    }
}

impl BuiltinHost for CtxBuiltins {
    fn run_with_messages(&self, avatar: &str, kind: LaneKind, call: &ToolCall) -> (String, Vec<crate::dto::chat::ChatMessage>) {
        if crate::tool::policy::is_denied(&call.function.name) {
            return (crate::tool::policy::refusal(&call.function.name), Vec::new());
        }
        if call.function.name == "load_image" {
            return self.load_image(avatar, kind, call);
        }
        (self.run(avatar, kind, call), Vec::new())
    }

    fn run(&self, avatar: &str, kind: LaneKind, call: &ToolCall) -> String {
        let name = call.function.name.as_str();
        // `bash_output`, `bash_kill`, the lane's skill and background-job paths
        // do not reach `execute_tool`, so the list is asked here too.
        if crate::tool::policy::is_denied(name) {
            return crate::tool::policy::refusal(name);
        }
        if name == "load_image" {
            return self.load_image(avatar, kind, call).0;
        }
        if name.starts_with("sec_") || !HOST_HANDLERS.contains(&name) {
            return format!("error: tool '{name}' is not available to this lane");
        }
        let lane = format!("{avatar}.{}", if kind == LaneKind::Chat { "chat" } else { "work" });
        let args: serde_json::Value = serde_json::from_str(&crate::dto::chat::sanitize_tool_arguments(&call.function.arguments))
            .unwrap_or_else(|_| serde_json::json!({}));
        // The lane's own view of the session context: where it has `cd`'d to, and
        // its own archive for recalling history and keeping a checklist.
        let mut ctx = self.scoped(avatar, kind, &lane);
        let lane_dir = self.lanes_dir.as_ref().map(|root| crate::room::lane::lane_dir(root, avatar, kind));
        match name {
            "skill_find" | "skill_load" | "skill_unload" => return self.skill_call(avatar, kind, &lane, ctx, call),
            "message_find" | "message_load" => {
                if let Some(dir) = lane_dir {
                    ctx.session_dir = Some(dir);
                }
            }
            "checklist" => {
                if let Some(dir) = lane_dir {
                    ctx.memory_dir = Some(dir);
                }
            }
            "bash" if args.get("run_in_background").and_then(serde_json::Value::as_bool).unwrap_or(false) => {
                let command = args.get("command").and_then(serde_json::Value::as_str).unwrap_or("").trim();
                if command.is_empty() {
                    return "error: bash requires a non-empty 'command'".into();
                }
                if ctx.workspaces.is_empty() || ctx.workspace.as_os_str().is_empty() {
                    return "error: no writable workspace root; cannot run bash".into();
                }
                // `bash` refuses git, and the secure room has no git tool: a background job must refuse it too.
                if crate::tool::shell::invokes_git(command) && !self.git_allowed(avatar, kind, command) {
                    return self.git_refusal(avatar, kind, command).into();
                }
                if crate::tool::shell::invokes_git(command) {
                    // Git is not a background job: it runs now, through `git_operator`.
                    return self.chief_git(&ctx, command, 120_000);
                }
                // The limiter and the watchdog cannot follow a detached job: refuse it, the lane runs it in the foreground.
                if cfg!(unix) && crate::room::heavy::is_heavy(command) {
                    return HEAVY_BACKGROUND.into();
                }
                return self.state.start(&lane, command, ctx.workspace.clone());
            }
            "bash_output" => return self.state.output(&lane, &args),
            "bash_kill" => return self.state.kill(&lane, &args),
            "cd" => return self.state.apply_cd(&lane, execute_tool(&ctx, call)),
            _ => {}
        }
        // The shell tool would refuse git by pointing at its git tool, which the room
        // does not have. Refuse here with the room's own text, from the same detector,
        // so ordinary output that merely mentions the tool is never rewritten.
        if let Some(command) = (name == "bash").then(|| args.get("command").and_then(serde_json::Value::as_str)).flatten().filter(|c| crate::tool::shell::invokes_git(c)) {
            if !self.git_allowed(avatar, kind, command) {
                return self.git_refusal(avatar, kind, command).into();
            }
            let timeout_ms = args.get("timeout_ms").and_then(serde_json::Value::as_u64).unwrap_or(120_000);
            return self.chief_git(&ctx, command, timeout_ms);
        }
        if name == "bash" {
            if let Some(out) = heavy_bash(&ctx, &lane, &args, call) {
                return out;
            }
        }
        execute_tool(&ctx, call)
    }

    fn bind_registry(&self, registry: Arc<crate::room::registry::RegistryHandle>) {
        let _ = self.registry.set(registry);
    }

    fn bind_lane_roots(&self, roots: crate::room::ultra::LaneRootFn) {
        let _ = self.roots.set(roots);
    }

    fn bind_git_gate(&self, gate: crate::room::actor::GitGate) {
        let _ = self.git_gate.set(gate);
    }

    fn skills_note(&self, avatar: &str, kind: LaneKind) -> String {
        let Some(reg) = self.fallback.skill_registry.as_ref().filter(|r| !r.is_empty()) else { return String::new() };
        let scope = self.skill_scope(avatar);
        let lane = format!("{avatar}.{}", if kind == LaneKind::Chat { "chat" } else { "work" });
        let dir = self.lane_skill_dir(avatar, kind);
        let mut out = String::from(
            "# Skills\nSkills are saved step-by-step playbooks. They are not listed here. Before specialised work, call skill_find with what you need, then skill_load the one that fits (skip it if its body is already below). skill_unload when done.",
        );
        let pinned = reg.pinned(&scope, crate::model::skill::PINNED_MAX);
        if !pinned.is_empty() {
            out.push_str("\nPinned skills (load directly):");
            for d in pinned {
                out.push_str(&format!("\n- {}: {}", d.name, d.description));
            }
        }
        for name in self.skills.active(&lane, dir.as_deref()) {
            // A skill that is gone, or no longer in this role's scope, drops out here.
            let Some(def) = reg.get(&name).filter(|d| scope.allows(&d.name)) else { continue };
            let body = std::fs::read_to_string(&def.file_path).ok().and_then(|raw| crate::model::agent_def::split_frontmatter(&raw).ok().map(|(_, b)| b.trim().to_string())).unwrap_or_else(|| def.body.clone());
            out.push_str(&format!("\n\n# Skill: {name}\n{body}"));
        }
        out
    }

    fn specs(&self, kind: LaneKind) -> Vec<ToolSpec> {
        let mut specs = match kind {
            LaneKind::Chat => self.chat_specs.clone(),
            LaneKind::Work => self.work_specs.clone(),
        };
        let denied = crate::tool::policy::current();
        specs.retain(|s| !denied.iter().any(|p| crate::tool::policy::glob_match(p, &s.name)));
        specs
    }
}

/// The timeout of a heavy command the model gave none for: a cold build takes far longer than the
/// 120 s a plain command gets.
#[cfg(unix)]
const HEAVY_TIMEOUT_MS: u64 = 30 * 60 * 1000;
/// How much of a heavy command's output is kept for the tee log (the model's share is trimmed after).
#[cfg(unix)]
const HEAVY_KEEP: usize = 8 * 1024 * 1024;

/// What a lane is told when it starts a heavy command in the background.
const HEAVY_BACKGROUND: &str = "error: a build or test run cannot run in the background in this room: builds share the machine's \
    build slots and the memory watchdog, which only watch a foreground command. Run it again without run_in_background \
    (pass timeout_ms if it needs more than 30 minutes).";

/// A lane's foreground `bash` that is heavy (a build or a test run) goes through the machine-wide
/// limiter: it waits for a build slot, runs niced and is killed if it outgrows its memory budget.
/// It is held to the same rules as the plain tool (the deny list, the Plan restriction, the output
/// trimming and the tee log). `None` when the command is not heavy, or this platform has no limiter,
/// so the plain tool runs it.
fn heavy_bash(ctx: &ToolCtx, lane: &str, args: &serde_json::Value, call: &ToolCall) -> Option<String> {
    #[cfg(not(unix))]
    {
        let _ = (ctx, lane, args, call);
        None
    }
    #[cfg(unix)]
    {
        use crate::tool::shell::{finalize_output, OutputOpts, ShellExit};
        let command = args.get("command").and_then(serde_json::Value::as_str)?;
        if ctx.workspaces.is_empty() || ctx.workspace.as_os_str().is_empty() || !crate::room::heavy::is_heavy(command) {
            return None;
        }
        if crate::tool::policy::is_denied(&call.function.name) {
            return Some(crate::tool::policy::refusal(&call.function.name));
        }
        if let Some(blocked) = crate::tool::plan_refusal(ctx, call, args) {
            return Some(blocked);
        }
        let timeout_ms = args.get("timeout_ms").and_then(serde_json::Value::as_u64).unwrap_or(HEAVY_TIMEOUT_MS);
        let ran = match crate::room::git::testrun::run_heavy_with(command, &ctx.workspace, std::time::Duration::from_millis(timeout_ms), Some(lane), HEAVY_KEEP) {
            Ok(ran) => ran,
            Err(e) => return Some(format!("error: {e}")),
        };
        let raw = match (&ran.killed, ran.timed_out) {
            (Some(_), _) => ran.output.clone(),
            (None, true) => format!("command timed out after {timeout_ms}ms\n{}", ran.output),
            (None, false) => ran.output.clone(),
        };
        let exit = if ran.killed.is_some() || ran.timed_out { ShellExit::Early } else { ShellExit::Code(ran.exit_code) };
        let opts = OutputOpts { saving: ctx.bash_saving, log_dir: ctx.bash_log_dir.clone() };
        let text = finalize_output(command, raw, exit, &opts);
        Some(crate::tool::output::finish_tool_output(ctx, &call.function.name, args, text))
    }
}

#[cfg(test)]
#[path = "parity_builtins_tests.rs"]
mod parity_builtins_tests;
