//! The seam between a running lane and the room.
//!
//! A lane reaches its tools through this. The room's own tools are handled
//! here against the coordinator and the shelf; `message_user` and `clerk_flag`
//! become actor messages; everything else is a koma built-in, run through the
//! [`BuiltinHost`]. Anything the actor must act on (start a lane, steer one,
//! show a message) is sent to the actor, because a lane cannot do those itself.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use super::message::ActorMsg;
use crate::dto::chat::ToolCall;
use crate::room::clerk::Clerk;
use crate::room::policy::checklist::WRITE_TOOLS;
use crate::room::lane::{LaneEvent, LaneKind, ToolRouter, ToolRun, ToolSpec};
use crate::room::registry::{is_host_handler, Registry};
use crate::room::shelf::Shelf;
use crate::room::work::{Caller, Coordinator};

/// Whether the lane `(avatar, kind)` may run git in bash now. Asked on every call.
pub type GitGate = std::sync::Arc<dyn Fn(&str, LaneKind) -> bool + Send + Sync>;

/// The seam to koma's built-in tools (`execute_tool`). The room runs its own
/// tools; everything else goes here. The real implementation wraps a
/// `ToolCtx`; tests use a stub.
pub trait BuiltinHost: Send + Sync {
    /// Run one built-in tool call for the named lane, returning the text fed
    /// back to the model. The avatar and kind let the host pick the right tool
    /// context (a red lane's cyber lane differs from a reviewer's).
    fn run(&self, avatar: &str, kind: LaneKind, call: &ToolCall) -> String;
    /// Like [`run`](Self::run), for a tool that also adds messages to the
    /// conversation (an image the model asked to see).
    fn run_with_messages(&self, avatar: &str, kind: LaneKind, call: &ToolCall) -> (String, Vec<crate::dto::chat::ChatMessage>) {
        (self.run(avatar, kind, call), Vec::new())
    }
    /// The built-in tools a lane of this kind may use.
    fn specs(&self, kind: LaneKind) -> Vec<ToolSpec>;
    /// Hands the host the room's registry, so it can read a role's skill scope. Called once at start.
    fn bind_registry(&self, _registry: std::sync::Arc<crate::room::registry::RegistryHandle>) {}
    /// Hands the host the function that says where each lane's tools are rooted (ultracode worktrees).
    fn bind_lane_roots(&self, _roots: crate::room::ultra::LaneRootFn) {}
    /// Hands the host the function that says whether a lane may run git in bash now (the chief, with no goal in flight).
    fn bind_git_gate(&self, _gate: GitGate) {}
    /// What a lane's system prompt says about skills: that they are found with `skill_find`, the
    /// pinned ones, and the bodies of those the lane has loaded. Empty when there are none.
    fn skills_note(&self, _avatar: &str, _kind: LaneKind) -> String {
        String::new()
    }
}

/// A built-in host that offers nothing, for lanes (and tests) with no built-ins.
pub struct NoBuiltins;

impl BuiltinHost for NoBuiltins {
    fn run(&self, _avatar: &str, _kind: LaneKind, call: &ToolCall) -> String {
        format!(
            "error: no tool '{}' is available in this room",
            call.function.name
        )
    }
    fn specs(&self, _kind: LaneKind) -> Vec<ToolSpec> {
        Vec::new()
    }
}

/// Which lane is calling, so the router knows how to route and whom to answer.
#[derive(Debug, Clone)]
pub struct LaneRef {
    pub avatar: String,
    pub kind: LaneKind,
    /// The assignment a work lane runs; `None` for a chat lane.
    pub assignment_id: Option<String>,
    pub is_chief: bool,
    pub is_clerk: bool,
}

impl LaneRef {
    fn caller(&self) -> Caller {
        match &self.assignment_id {
            Some(id) if !self.is_chief => Caller::Lane {
                avatar: self.avatar.clone(),
                assignment_id: id.clone(),
            },
            _ => Caller::Chief,
        }
    }
}

const COORDINATOR_TOOLS: &[&str] = &[
    "group_delegate",
    "group_status",
    "group_nudge",
    "group_finish",
    "group_task_complete",
    "task_retry",
];

fn is_shelf_tool(name: &str) -> bool {
    name == "get" || name == "list" || name == "put" || name.starts_with("put_") || name.starts_with("shelf_")
}

/// Per-lane router. Built by the actor for each lane it starts.
pub struct RoomToolRouter {
    lane: LaneRef,
    coordinator: Arc<Coordinator>,
    shelf: Arc<Shelf>,
    clerk: Arc<Mutex<Clerk>>,
    registry: Arc<Registry>,
    builtins: Arc<dyn BuiltinHost>,
    shelf_allow: Vec<String>,
    tools: Vec<ToolSpec>,
    to_actor: UnboundedSender<ActorMsg>,
    /// The chief's proposal tools. Empty in a room that has none.
    proposer: crate::room::ultra::proposer::ProposerSlot,
}

impl RoomToolRouter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lane: LaneRef,
        coordinator: Arc<Coordinator>,
        shelf: Arc<Shelf>,
        clerk: Arc<Mutex<Clerk>>,
        registry: Arc<Registry>,
        builtins: Arc<dyn BuiltinHost>,
        to_actor: UnboundedSender<ActorMsg>,
    ) -> Self {
        let role = registry.role_of(&lane.avatar);
        // A user lane can only narrow its role: its allowlists intersect the role's, never add.
        let avatar = registry.avatar(&lane.avatar);
        let shelf_allow: Vec<String> = role
            .map(|r| r.shelf_allow.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|n| avatar.and_then(|a| a.shelf_allow.as_ref()).is_none_or(|set| set.contains(n)))
            .collect();
        let role_tools: Vec<_> = role
            .map(|r| r.tools.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|t| avatar.and_then(|a| a.tool_allow.as_ref()).is_none_or(|set| set.contains(&t.name)))
            .collect();
        // Host tools are offered to any lane of a role whose allowlist grants
        // them, chat and work alike. The compiled spec (real schema) wins over
        // the toml stub, and only names this role's allowlist granted.
        let host_allowed: BTreeSet<String> = role_tools
            .iter()
            .filter(|t| is_host_handler(&t.handler))
            .map(|t| t.name.clone())
            .collect();
        let mut tools: Vec<ToolSpec> = role_tools
            .iter()
            .filter(|t| !is_host_handler(&t.handler))
            .map(|t| ToolSpec {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: t.schema.clone(),
            })
            .collect();
        for name in &shelf_allow {
            tools.push(shelf_spec(name));
        }
        for spec in builtins.specs(lane.kind) {
            if spec.name.starts_with("sec_") || !host_allowed.contains(&spec.name) {
                continue;
            }
            if tools.iter().any(|t| t.name == spec.name) {
                continue;
            }
            tools.push(spec);
        }
        Self {
            lane,
            coordinator,
            shelf,
            clerk,
            registry,
            builtins,
            shelf_allow,
            tools,
            to_actor,
            proposer: Default::default(),
        }
    }

    /// Offer the chief the list and propose tools once the slot holds a proposer.
    pub fn with_proposer(mut self, proposer: crate::room::ultra::proposer::ProposerSlot) -> Self {
        self.proposer = proposer;
        self
    }

    /// The chief's proposal tools, when this room has them.
    fn proposals(&self) -> Option<&Arc<dyn crate::room::ultra::proposer::Proposer>> {
        if self.lane.is_chief { self.proposer.get() } else { None }
    }

    /// The chief's proposal and list tools. `propose_*` only ever propose: they validate the draft
    /// with the store's own rules, tell the user, and return; the list tools only read. Nothing is
    /// written until the user's Decide.
    fn run_propose(&self, proposer: &Arc<dyn crate::room::ultra::proposer::Proposer>, name: &str, args: &Value) -> ToolRun {
        let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let outcome = match name {
            "list_models" => return Self::listed(proposer.list_models()),
            "list_minions" => {
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                return Self::listed(proposer.list_minions(offset));
            }
            "read_minion_brief" => return Self::listed(proposer.read_minion_brief(&text("id"))),
            "propose_minion" => proposer.propose_minion(args),
            "propose_remove_minion" => proposer.propose_remove_minion(&text("id")),
            _ => proposer.propose_model(&text("avatar"), &text("lane"), &text("model")),
        };
        match outcome {
            Ok(proposed) => {
                let note = if proposed.shown {
                    "The user now sees your suggestion and decides. Nothing is saved yet; wait for their answer."
                } else {
                    "Your suggestion is queued behind another card the user is answering. It comes up next. Nothing is saved yet; wait for their answer."
                };
                if proposed.shown {
                    self.tell_actor(ActorMsg::Proposal { note: proposed.note, replaced: proposed.replaced });
                }
                ToolRun { result: json!({ "ok": true, "note": note }).to_string(), ..Default::default() }
            }
            Err(why) => ToolRun { result: format!("error: {why}"), ..Default::default() },
        }
    }

    fn listed(listing: Result<String, String>) -> ToolRun {
        ToolRun { result: listing.unwrap_or_else(|why| format!("error: {why}")), ..Default::default() }
    }

    fn tell_actor(&self, msg: ActorMsg) {
        let _ = self.to_actor.send(msg);
    }

    fn args_of(call: &ToolCall) -> Value {
        let sanitized = crate::dto::chat::sanitize_tool_arguments(&call.function.arguments);
        serde_json::from_str(&sanitized).unwrap_or_else(|_| json!({}))
    }

    fn run_coordinator(&self, name: &str, args: &Value) -> ToolRun {
        let outcome = self.coordinator.call(&self.lane.caller(), name, args);
        let mut events = Vec::new();
        if !outcome.effects.is_empty() {
            self.tell_actor(ActorMsg::Effects(outcome.effects.clone()));
        }
        // A probe/review/report that just submitted: mark the lane submitted.
        if name == "group_task_complete" && outcome.value.get("ok") == Some(&Value::Bool(true)) {
            if let Some(note) = outcome.value.get("note").and_then(Value::as_str) {
                if note.starts_with("Result recorded") {
                    events.push(LaneEvent::Submitted);
                }
            }
        }
        ToolRun {
            result: outcome.value.to_string(),
            events,
            ..Default::default()
        }
    }

    /// The chief's plan. It is checked, recorded and turned into the swarm's first ops in one step.
    fn run_put_plan(&self, args: &Value) -> ToolRun {
        if !self.lane.is_chief || !self.shelf_allow.iter().any(|a| a == "put_plan") {
            return ToolRun { result: "error: put_plan is not available to this lane".to_string(), ..Default::default() };
        }
        let outcome = self.coordinator.put_plan(args);
        if !outcome.effects.is_empty() {
            self.tell_actor(ActorMsg::Effects(outcome.effects.clone()));
        }
        ToolRun { result: outcome.value.to_string(), ..Default::default() }
    }

    fn run_shelf(&self, name: &str, args: &Value) -> ToolRun {
        if name.starts_with("put_") {
            if let Some(id) = &self.lane.assignment_id {
                if let Some(refusal) = self.coordinator.pre_publish(&self.lane.avatar, id, name, args) {
                    return ToolRun { result: format!("error: {refusal}"), ..Default::default() };
                }
            }
        }
        // A note is signed by the lane that posts it, whatever the model wrote in `author`.
        let signed;
        let args = if name == "shelf_put" {
            let mut with_author = args.clone();
            if let Some(map) = with_author.as_object_mut() {
                map.insert("author".into(), self.lane.avatar.clone().into());
                // Whether the caller is the chief is the daemon's word, never the model's.
                map.insert(crate::room::shelf::AS_CHIEF.into(), self.lane.is_chief.into());
            }
            signed = with_author;
            &signed
        } else {
            args
        };
        if let Some(run) = self.run_progress(name, args) {
            return run;
        }
        match self.shelf.call_as(&self.shelf_allow, name, args) {
            Ok(mut value) => {
                if name == "shelf_find" {
                    self.add_progress_hits(&mut value, args);
                }
                let mut events = Vec::new();
                if name.starts_with("put_") || name == "put" {
                    if let Some(rev) = value.get("revision").and_then(Value::as_i64) {
                        if let Some(key) = value.get("key").and_then(Value::as_str) {
                            events.push(LaneEvent::Published {
                                key: key.to_string(),
                                revision: rev,
                            });
                        }
                    }
                    // A probe's claim/evidence is offered to the review queue at once.
                    if let Some(id) = &self.lane.assignment_id {
                        self.coordinator
                            .on_publish(&self.lane.avatar, id, name, args);
                    }
                }
                ToolRun {
                    result: value.to_string(),
                    events,
                    ..Default::default()
                }
            }
            Err(e) => ToolRun {
                result: format!("error: {}", e.0),
                events: Vec::new(),
                ..Default::default()
            },
        }
    }

    /// `shelf_get` of a `progress/<task>` key: the timeline is built from the room's records, not read from the shelf.
    fn run_progress(&self, name: &str, args: &Value) -> Option<ToolRun> {
        if name != "shelf_get" || !self.shelf_allow.iter().any(|a| a == name) {
            return None;
        }
        let id = args.get("key").and_then(Value::as_str).and_then(crate::room::ultra::progress::id_of)?;
        let result = match self.coordinator.progress_text(id) {
            Some(text) => json!({ "type": "progress", "key": format!("{}{id}", crate::room::ultra::progress::PREFIX), "title": id, "body": text }).to_string(),
            None => format!("error: There is no progress for task {id}."),
        };
        Some(ToolRun { result, ..Default::default() })
    }

    /// Add the tasks a `shelf_find` query matches to its results (never when a note kind is asked for).
    fn add_progress_hits(&self, value: &mut Value, args: &Value) {
        if args.get("kind").and_then(Value::as_str).is_some() {
            return;
        }
        let query = args.get("query").and_then(Value::as_str).unwrap_or("");
        let limit = args.get("limit").and_then(Value::as_u64).map_or(8, |n| (n as usize).clamp(1, 20));
        let hits = self.coordinator.progress_hits(query);
        let Some(map) = value.as_object_mut() else { return };
        let total = map.get("count").and_then(Value::as_u64).unwrap_or(0) as usize + hits.len();
        if let Some(notes) = map.get_mut("notes").and_then(Value::as_array_mut) {
            let room = limit.saturating_sub(notes.len());
            notes.extend(hits.into_iter().take(room));
        }
        map.insert("more".into(), (total > limit).into());
        map.insert("count".into(), total.into());
    }

    fn run_clerk_flag(&self, args: &Value) -> ToolRun {
        let now = now_ms();
        let mut clerk = self.clerk.lock().unwrap_or_else(|e| e.into_inner());
        match clerk.flag(&self.registry, &self.shelf, args, now) {
            Ok((value, item)) => {
                drop(clerk);
                self.tell_actor(ActorMsg::Flag(item));
                let (severity, note) = (
                    args.get("severity")
                        .and_then(Value::as_str)
                        .unwrap_or("info")
                        .to_string(),
                    args.get("note")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                );
                ToolRun {
                    result: value.to_string(),
                    events: vec![LaneEvent::Flag { severity, note }],
                    ..Default::default()
                }
            }
            Err(e) => ToolRun {
                result: format!("error: {e}"),
                events: Vec::new(),
                ..Default::default()
            },
        }
    }

    /// The Chief stops a specialist: the lanes are cut off now, not asked to stop.
    fn run_room_stop(&self, args: &Value) -> ToolRun {
        let Some(avatar) = args.get("avatar").and_then(Value::as_str).filter(|a| !a.trim().is_empty() && *a != "chief") else {
            return ToolRun { result: "error: room_stop needs the avatar to stop, such as \"red\"".to_string(), ..Default::default() };
        };
        if self.registry.avatar(avatar).is_none() {
            return ToolRun { result: format!("error: no specialist called {avatar}"), ..Default::default() };
        }
        self.tell_actor(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: avatar.to_string() }));
        ToolRun { result: json!({ "ok": true, "stopped": avatar, "note": "Its lanes are cut off now. Tell the user what you stopped and why." }).to_string(), ..Default::default() }
    }

    /// The Chief asks the user for the target branch. It writes nothing: the actor opens the card and
    /// the user's answer reaches the Chief as its next input.
    fn run_ask_target(&self, args: &Value) -> ToolRun {
        if !self.lane.is_chief {
            return ToolRun { result: "error: only the Chief may ask for the target branch".to_string(), ..Default::default() };
        }
        let reason = args.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if reason.is_empty() {
            return ToolRun { result: "error: ask_target_branch needs a reason".to_string(), ..Default::default() };
        }
        self.tell_actor(ActorMsg::AskTarget { reason, by_chief: true });
        ToolRun { result: json!({ "ok": true, "note": "asked the user; wait for their answer" }).to_string(), ..Default::default() }
    }

    /// The Chief proposes a goal: the repos and the one branch name. It writes nothing: the user sees the
    /// overlay and answers y or n, and the answer reaches the Chief as its next input.
    fn run_propose_goal(&self, args: &Value) -> ToolRun {
        let fail = |text: String| ToolRun { result: format!("error: {text}"), ..Default::default() };
        if !self.lane.is_chief {
            return fail("only the Chief may propose a goal".to_string());
        }
        let Some(room) = self.coordinator.room_now() else { return fail(crate::room::ultra::NO_REPOS.to_string()) };
        if room.repos.is_empty() {
            return fail(crate::room::ultra::NO_REPOS.to_string());
        }
        let names: Vec<String> = args.get("repos").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let branch = args.get("branch").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let reason = args.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if names.is_empty() {
            return fail("propose_goal needs at least one repo".to_string());
        }
        if branch.is_empty() {
            return fail("propose_goal needs a branch name".to_string());
        }
        let scope = match crate::room::ultra::goal::resolve_repos(&room, &names) {
            Ok(scope) => scope,
            Err(e) => return fail(e),
        };
        if let Some(locked) = self.coordinator.goal_locked() {
            return fail(locked);
        }
        self.tell_actor(ActorMsg::ProposeGoal { draft: crate::room::ultra::goal::GoalDraft { branch, scope, reason, by_chief: true } });
        ToolRun {
            result: json!({ "ok": true, "note": "The user sees the goal and answers y or n. Wait for their answer; it arrives as your next input." }).to_string(),
            ..Default::default()
        }
    }

    /// The Chief empties the goal. Allowed whenever no goal work is in flight; nothing is cleaned.
    fn run_clear_goal(&self, args: &Value) -> ToolRun {
        if !self.lane.is_chief {
            return ToolRun { result: "error: only the Chief may clear the goal".to_string(), ..Default::default() };
        }
        let reason = args.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if reason.is_empty() {
            return ToolRun { result: "error: clear_goal needs a reason".to_string(), ..Default::default() };
        }
        match self.coordinator.clear_goal_by_chief() {
            Ok(()) => {
                self.tell_actor(ActorMsg::ClearGoalByChief { reason });
                ToolRun { result: json!({ "ok": true, "note": "The goal is cleared. Nothing was cleaned up: the old goal's worktrees and tasks stay until a new goal is confirmed." }).to_string(), ..Default::default() }
            }
            Err(e) => ToolRun { result: format!("error: {e}"), ..Default::default() },
        }
    }

    /// The Chief offers the land of a finished goal. It lands nothing: the user sees the land overlay (No
    /// highlighted) and only their yes lands. Refused unless the goal is landable.
    fn run_propose_land(&self, args: &Value) -> ToolRun {
        let fail = |text: String| ToolRun { result: format!("error: {text}"), ..Default::default() };
        if !self.lane.is_chief {
            return fail("only the Chief may offer a land".to_string());
        }
        if let Some(why) = self.coordinator.land_offer_refusal() {
            return fail(why);
        }
        let summary: String = args.get("summary").and_then(Value::as_str).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect();
        self.tell_actor(ActorMsg::ProposeLand { summary });
        ToolRun {
            result: json!({ "ok": true, "note": "The user sees the land offer and answers yes or no (No is the default). Nothing is landed until they say yes. If they say no you get a short note; do not offer again unless they ask or the work changes." }).to_string(),
            ..Default::default()
        }
    }

    /// The Chief suggests `git init` in a folder. Only the user's yes runs it, never the Chief.
    fn run_propose_git_init(&self, args: &Value) -> ToolRun {
        let fail = |text: String| ToolRun { result: format!("error: {text}"), ..Default::default() };
        if !self.lane.is_chief {
            return fail("only the Chief may propose git init".to_string());
        }
        let Some(room) = self.coordinator.room_now() else { return fail(crate::room::ultra::NO_REPOS.to_string()) };
        let raw = args.get("dir").and_then(Value::as_str).unwrap_or("").trim();
        let reason = args.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if raw.is_empty() || reason.is_empty() {
            return fail("propose_git_init needs a dir and a reason".to_string());
        }
        let dir = if raw == "." { ".".to_string() } else { match crate::room::policy::paths::normalize(raw, Some(&room.root)) {
            Ok(d) => d,
            Err(e) => return fail(e),
        } };
        let path = if dir == "." { room.root.clone() } else { room.root.join(&dir) };
        if !path.is_dir() {
            return fail(format!("{dir} is not a folder here"));
        }
        if dir != "." && dir.split('/').count() > crate::room::git::discover::MAX_DEPTH {
            return fail(format!("{dir} is too deep: repos are looked for at most {} folders down", crate::room::git::discover::MAX_DEPTH));
        }
        if crate::gitx::is_repo(&path) {
            return fail(format!("{dir} is a git repository already, or inside one"));
        }
        // A folder that holds a repo (the root, when repos sit below it) or sits inside one is never a place to init.
        let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let here = canon(&path);
        if room.repos.values().any(|env| {
            let repo = canon(&env.repo);
            repo.starts_with(&here) || here.starts_with(&repo)
        }) {
            return fail(format!("{dir} holds a git repository or is inside one: pick a folder with no repo in it"));
        }
        self.tell_actor(ActorMsg::ProposeGitInit { dir, reason });
        ToolRun {
            result: json!({ "ok": true, "note": "The user sees the git init and answers y or n. Wait for their answer; it arrives as your next input." }).to_string(),
            ..Default::default()
        }
    }

    fn run_message_user(&self, args: &Value) -> ToolRun {
        match args.get("text").and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => {
                self.tell_actor(ActorMsg::MessageUser {
                    from: self.lane.avatar.clone(),
                    text: text.to_string(),
                });
                ToolRun {
                    result: json!({ "ok": true }).to_string(),
                    events: Vec::new(),
                    ..Default::default()
                }
            }
            _ => ToolRun {
                result: "error: message_user needs non-empty text".to_string(),
                events: Vec::new(),
                ..Default::default()
            },
        }
    }
}

impl ToolRouter for RoomToolRouter {
    fn advertised(&self) -> Vec<ToolSpec> {
        let denied = crate::tool::policy::current();
        let mut tools = self.tools.clone();
        tools.retain(|t| !denied.iter().any(|p| crate::tool::policy::glob_match(p, &t.name)));
        if self.proposals().is_some() {
            tools.extend(crate::room::ultra::proposer::tool_specs());
        }
        tools
    }

    fn run(&self, call: &ToolCall) -> ToolRun {
        let name = call.function.name.as_str();
        // The hard deny list covers the room's own tools (shelf, coordinator)
        // as well as the host's.
        if crate::tool::policy::is_denied(name) {
            return ToolRun {
                result: crate::tool::policy::refusal(name),
                events: Vec::new(),
                ..Default::default()
            };
        }
        if crate::room::ultra::proposer::TOOL_NAMES.contains(&name) {
            let args = Self::args_of(call);
            return match self.proposals() {
                Some(proposer) => self.run_propose(proposer, name, &args),
                None => ToolRun { result: format!("error: tool '{name}' is not available to this lane"), ..Default::default() },
            };
        }
        // Only tools this lane was offered may run; a forged name is refused.
        if !self.tools.iter().any(|t| t.name == name) {
            return ToolRun {
                result: format!("error: tool '{name}' is not available to this lane"),
                events: Vec::new(),
                ..Default::default()
            };
        }
        let args = Self::args_of(call);
        // Gate 6: with a hard checklist slot empty, no lane but the Chief may change files or run
        // commands. Asked on every call, so a lane built before the slot was set stays correct.
        // What the lane's own assignment is (read-only, owned paths) is asked first, on every call too.
        if !self.lane.is_chief && WRITE_TOOLS.contains(&name) {
            let own = self.lane.assignment_id.as_deref().and_then(|id| self.coordinator.lane_write_refusal(id, name, &args));
            let chat = || (self.lane.kind == LaneKind::Chat).then(|| self.coordinator.chat_lane_refusal()).flatten();
            if let Some(refusal) = own.or_else(|| self.coordinator.chat_write_refusal()).or_else(chat) {
                return ToolRun { result: refusal, events: Vec::new(), ..Default::default() };
            }
        }
        if COORDINATOR_TOOLS.contains(&name) {
            self.run_coordinator(name, &args)
        } else if name == "ask_target_branch" {
            self.run_ask_target(&args)
        } else if name == "propose_goal" {
            self.run_propose_goal(&args)
        } else if name == "clear_goal" {
            self.run_clear_goal(&args)
        } else if name == "propose_land" {
            self.run_propose_land(&args)
        } else if name == "propose_git_init" {
            self.run_propose_git_init(&args)
        } else if name == "message_user" {
            self.run_message_user(&args)
        } else if name == "room_stop" {
            self.run_room_stop(&args)
        } else if name == "clerk_flag" {
            self.run_clerk_flag(&args)
        } else if name == "put_plan" {
            self.run_put_plan(&args)
        } else if is_shelf_tool(name) {
            self.run_shelf(name, &args)
        } else {
            let (result, messages) = self.builtins.run_with_messages(&self.lane.avatar, self.lane.kind, call);
            ToolRun { result, events: Vec::new(), messages }
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn str_param(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

/// The three team-note tools. Notes are short and looked up on demand, never put into a prompt.
fn note_spec(name: &str) -> Option<ToolSpec> {
    let kinds = crate::room::shelf::NOTE_KINDS;
    let (description, parameters) = match name {
        "shelf_put" => (
            "Post a short note to the room's shared shelf so the other lanes can reuse it: a pattern (a way of doing something here), a contract (an interface others rely on), a decision, or a gotcha. Give key to revise one of your notes instead of posting a new one.",
            json!({ "type": "object", "required": ["kind", "title", "body"], "additionalProperties": false, "properties": {
                "kind": { "type": "string", "enum": kinds, "description": "pattern, contract, decision or gotcha" },
                "title": { "type": "string", "maxLength": 120, "description": "One line that says what the note is about" },
                "body": { "type": "string", "maxLength": 1500, "description": "The note itself: short, concrete, with the how" },
                "files": { "type": "array", "maxItems": 8, "items": { "type": "string" }, "description": "Files the note refers to" },
                "key": { "type": "string", "description": "An existing note key (kb/...) to revise" }
            } }),
        ),
        "shelf_find" => (
            "Search the room's shared shelf by text and kind: short notes (type note) and the reports of finished investigations (type report, keys results/...). Returns compact results (type, key, title, short snippet); open one with shelf_get. Do this before writing a helper or an endpoint, and before scouting something the team may already have mapped. In an ultracode room a task's story is there too (type progress, keys progress/<task>).",
            json!({ "type": "object", "additionalProperties": false, "properties": {
                "query": { "type": "string", "description": "Words to look for in titles, bodies and file names" },
                "kind": { "type": "string", "enum": kinds, "description": "Only this kind" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "At most this many results (default 8)" }
            } }),
        ),
        "shelf_get" => (
            "Read one shelf note or investigation report in full by its key (kb/... or results/...), or a task's timeline (progress/<task>, read-only).",
            json!({ "type": "object", "required": ["key"], "additionalProperties": false, "properties": { "key": { "type": "string", "description": "A key from shelf_find" } } }),
        ),
        _ => return None,
    };
    Some(ToolSpec { name: name.to_string(), description: description.to_string(), parameters })
}

/// A minimal schema for a shelf tool, so the model can call it. The daemon's
/// catalogue can replace these with richer schemas later.
fn shelf_spec(name: &str) -> ToolSpec {
    // A typed put has its own fields; the model fills the tool from this schema.
    if let Some((description, parameters)) = name.strip_prefix("put_").and_then(crate::room::shelf::typed_tool) {
        return ToolSpec { name: name.to_string(), description, parameters };
    }
    if let Some(spec) = note_spec(name) {
        return spec;
    }
    let (description, required): (&str, &[&str]) = match name {
        "get" => ("Read a shelf item by key.", &["key"]),
        "list" => ("List shelf keys under an optional prefix.", &[]),
        "put" => (
            "Write a free-form shelf item under results/, skills/ or notes/.",
            &["key", "content", "expected_revision"],
        ),
        _ => ("Publish a typed gate record to the shelf.", &["key"]),
    };
    let mut properties = serde_json::Map::new();
    properties.insert("key".into(), str_param("Shelf key"));
    if name == "list" {
        properties.insert("prefix".into(), str_param("Key prefix"));
    }
    if name == "put" {
        properties.insert("content".into(), str_param("Item text"));
        properties.insert("expected_revision".into(), json!({ "type": "integer" }));
    }
    ToolSpec {
        name: name.to_string(),
        description: description.to_string(),
        parameters: json!({ "type": "object", "properties": properties, "required": required }),
    }
}
