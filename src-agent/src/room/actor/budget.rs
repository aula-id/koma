//! Spend limits at work (design §3.11, §7.8): which limit applies, what happens when spend crosses
//! one, and what the `/budget` panel is told.
//!
//! The limits come from `budget.toml` (every goal, every preset) raised by this goal's own
//! `/budget +usd`. The actor keeps the file's values (`budget_file`) apart from the limits in
//! force (`budget`) so a raise for one goal never reaches the file. Spend arrives at the
//! `LaneEvent::Spent` handler, which calls [`RoomActor::watch_budget`]: that is the one place a
//! limit acts. A turn in flight finishes and can overshoot by its own cost.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::*;
use crate::room::types::AssignmentKind;
use crate::room::ultra::budget::{self, usd, BudgetFile};

/// The most a goal's raise can wait for its yes or no.
pub const GOAL_ASK_TTL: Duration = Duration::from_secs(10 * 60);

/// `budget.toml` as the daemon last read it, handed to the actor.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BudgetApply {
    pub file: BudgetFile,
    pub revision: String,
}

/// One raise of this goal's limits, waiting for its yes or no.
#[derive(Debug)]
pub(super) struct GoalAsk {
    pub id: String,
    pub delta: f64,
    pub made: Instant,
}

/// What has already been said, so each crossing speaks once and a lifted limit can speak again.
#[derive(Debug, Default)]
pub(super) struct Alerts {
    soft: bool,
    hard: bool,
    lanes: BTreeSet<String>,
    starved: Vec<String>,
}

/// A line for the status bar: soft is amber, hard is red.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Banner {
    pub tone: String,
    pub text: String,
}

/// One lane row of the panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetLane {
    pub avatar: String,
    pub display: String,
    /// `preset` or `user`.
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard: Option<f64>,
    pub spent: f64,
    #[serde(default)]
    pub tokens: u64,
    /// Some of its calls had no price: show "spend unknown", not `$0.00`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spend_unknown: bool,
    /// The chief takes no hard limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_hard: bool,
}

/// The "All of /ultra" row: the file's limits, and what this goal has cost so far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetAll {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard: Option<f64>,
    pub spent: f64,
    /// Some spend has no price, so `spent` undercounts: the total reads `$3.12 + unpriced`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpriced: bool,
}

/// Live concurrency: in force now, the preset's defaults, and the fixed ceiling.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetConcurrency {
    pub live: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_code: Option<usize>,
    pub default_live: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_parallel_code: Option<usize>,
    pub ceiling: usize,
}

/// Everything the §3.11 panel draws. `lanes` is windowed like `Hello.lineup`: the locked lineup,
/// then at most [`crate::room::hello::USER_WINDOW`] user lanes, with `lanes_total` counting all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetView {
    pub preset: String,
    pub preset_display: String,
    pub all: BudgetAll,
    pub lanes: Vec<BudgetLane>,
    pub lanes_total: usize,
    pub concurrency: BudgetConcurrency,
    /// What `/budget +usd` has added to this goal's all-of limits.
    #[serde(default)]
    pub goal_extra: f64,
    /// The revision of `budget.toml` the cells were read from; a save is based on it.
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Banner>,
}

fn soft_text(spent: f64, limit: f64) -> String {
    format!("Spend {} passed the {} soft limit. New coding is paused; the chief will check in. /budget changes the limit, /budget +5 raises it for this goal.", usd(spent), usd(limit))
}

fn hard_text(limit: f64) -> String {
    format!("Spend reached the {} hard limit. No new lanes start; running turns finish. /budget +10 to continue this goal.", usd(limit))
}

fn lane_text(who: &str, limit: f64) -> String {
    format!("{who} reached its {} limit and stops after this turn; its task goes back to the queue.", usd(limit))
}

impl RoomActor {
    /// Take a new `budget.toml` into force. Spend limits and concurrency apply at the next
    /// admission; a lowered `live_lanes` never stops a running lane.
    pub(super) fn apply_budget_file(&mut self, applied: BudgetApply) {
        self.budget_file = applied.file;
        self.budget_revision = applied.revision;
        self.refresh_limits();
    }

    /// This goal's raise from `/budget +usd`, read from the room's database once per goal.
    fn goal_extra(&mut self) -> f64 {
        let Some((goal, _, _)) = self.coordinator.active_brief() else { return 0.0 };
        if self.budget_extra.0 != goal {
            let extra = self.coordinator.store().with_tx(|c| Ok(budget::goal::extra(c, &goal))).unwrap_or(0.0);
            self.budget_extra = (goal, extra);
        }
        self.budget_extra.1
    }

    /// Recompute the limits in force from the file and this goal's raise.
    pub(super) fn refresh_limits(&mut self) {
        let registry = self.registry.current();
        let extra = self.goal_extra();
        self.budget = self.budget_file.limits_for(&registry.preset.id, extra);
        let wanted = self.budget_file.admission_for(&registry.preset);
        let policy = self.coordinator.policy();
        self.limits = admission::bounded_for_policy(wanted, policy.serial_code_unless_confined(), policy.confines_writes(&registry)).0;
    }

    /// The avatars that get nothing new to do: all of them at the all-of hard limit, else the ones
    /// at their own hard limit. The chief's chat is never among them (it is not dispatched).
    pub(super) fn budget_blocked(&mut self) -> HashSet<String> {
        if self.budget.is_empty() {
            return HashSet::new();
        }
        let spend = self.spend_view();
        if self.budget.all_hard.is_some_and(|h| spend.total_usd >= h) {
            return self.registry.current().all_avatars().map(|a| a.id.clone()).collect();
        }
        self.budget.lane_hard.iter().filter(|(who, h)| spend.by_avatar.get(*who).copied().unwrap_or(0.0) >= **h).map(|(who, _)| who.clone()).collect()
    }

    /// The enforcement point. Called when spend arrives and on every tick: says each crossing once,
    /// marks a lane at its hard limit to stop after its turn, and wakes the chief when work is left
    /// with nobody allowed to take it.
    pub(super) fn watch_budget(&mut self) {
        // A new goal has its own raise.
        let before = self.budget_extra.1;
        if self.goal_extra() != before {
            self.refresh_limits();
        }
        if self.budget.is_empty() {
            if self.alerts.soft || self.alerts.hard || !self.alerts.lanes.is_empty() || !self.alerts.starved.is_empty() {
                self.alerts = Alerts::default();
                self.emit_status();
            }
            return;
        }
        let spend = self.spend_view();
        let registry = self.registry.current();
        let soft = self.budget.all_soft.filter(|s| spend.total_usd >= *s);
        let hard = self.budget.all_hard.filter(|h| spend.total_usd >= *h);
        let mut changed = false;
        if soft.is_some() != self.alerts.soft {
            self.alerts.soft = soft.is_some();
            changed = true;
            if let Some(limit) = soft {
                // The chief wakes once per crossing; the banner stays until the user acts.
                self.inbox.push(InboxItem::ClerkFlag { avatar: "room".to_string(), severity: "warn".to_string(), note: soft_text(spend.total_usd, limit) });
                self.maybe_start_chief();
            }
        }
        if hard.is_some() != self.alerts.hard {
            self.alerts.hard = hard.is_some();
            changed = true;
        }
        // Lanes at their own hard limit: the turn in flight finishes, then the lane ends.
        let over: Vec<(String, f64)> = self
            .budget
            .lane_hard
            .iter()
            .filter(|(who, h)| spend.by_avatar.get(*who).copied().unwrap_or(0.0) >= **h && who.as_str() != "chief")
            .map(|(who, h)| (who.clone(), *h))
            .collect();
        for who in self.alerts.lanes.clone() {
            if !over.iter().any(|(o, _)| *o == who) {
                self.alerts.lanes.remove(&who);
                changed = true;
            }
        }
        for (who, limit) in over {
            let Some(lane) = self.lanes.get_mut(&Slot::new(&who, LaneKind::Work)).filter(|l| !l.ended) else { continue };
            if self.alerts.lanes.insert(who.clone()) {
                lane.budget_stop = true;
                let _ = lane.inject.send(LaneInput::Stop);
                crate::room::heavy::cancel_lane(&crate::room::heavy::lane_key(&who, false));
                let text = lane_text(registry.display_of(&who), limit);
                self.emit(RoomEvent::Visible { author: "room".into(), text, audience: Audience::User });
                changed = true;
            }
        }
        changed |= self.watch_starved(&spend, hard.is_some());
        if changed {
            self.emit_status();
        }
    }

    /// Tasks left with nobody allowed to take them wake the chief once per change.
    fn watch_starved(&mut self, spend: &SpendView, all_hard: bool) -> bool {
        let registry = self.registry.current();
        // Only hard limits starve: a soft pause already woke the chief.
        let hard_only = BudgetLimits { all_soft: None, lane_soft: Default::default(), ..self.budget.clone() };
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for i in self.admission.order() {
            let q = self.admission.get(i);
            if hard_only.blocks(spend, &q.assignment.avatar, q.code) {
                ids.insert(crate::room::ultra::task_of_key(&q.assignment.dispatch_key).map_or_else(|| q.assignment.avatar.clone(), |(_, t)| t.to_string()));
            }
        }
        if self.coordinator.room_git().is_some() {
            let coders: Vec<String> = self
                .coordinator
                .policy()
                .roles_for(AssignmentKind::Code, &registry)
                .iter()
                .flat_map(|role| registry.avatars.values().filter(move |a| &a.role == role).map(|a| a.id.clone()))
                .collect();
            let blocked = |who: &str| all_hard || hard_only.lane_hard.get(who).is_some_and(|h| spend.by_avatar.get(who).copied().unwrap_or(0.0) >= *h);
            if !coders.is_empty() && coders.iter().all(|c| blocked(c)) {
                let tasks = self.coordinator.store().with_tx(crate::room::ultra::store::all_tasks).unwrap_or_default();
                for t in tasks.into_iter().filter(|t| t.owner.is_none() && t.phase == crate::room::ultra::store::phase::QUEUED) {
                    ids.insert(t.id);
                }
            }
        }
        let now: Vec<String> = ids.into_iter().collect();
        if now == self.alerts.starved {
            return false;
        }
        if !now.is_empty() {
            let note = format!("tasks are waiting on budget: {}. /budget changes a limit, /budget +5 raises this goal's.", now.join(", "));
            self.inbox.push(InboxItem::ClerkFlag { avatar: "room".to_string(), severity: "warn".to_string(), note });
            self.maybe_start_chief();
        }
        self.alerts.starved = now;
        true
    }

    /// The lane at its hard limit has ended: its task goes back to the queue, branch and worktree
    /// kept, and the assignment is closed as failed (never cancelled: a cancelled assignment
    /// cancels the whole goal).
    pub(super) fn requeue_stopped(&mut self, avatar: &str) {
        let Some(id) = self.assignment_lane.iter().find(|(_, a)| a.as_str() == avatar).map(|(id, _)| id.clone()) else { return };
        if !self.coordinator.assignment_pending(&id) {
            return;
        }
        let who = self.registry.current().display_of(avatar).to_string();
        let limit = self.budget.lane_hard.get(avatar).copied().map_or_else(String::new, usd);
        let why = format!("{who} reached its {limit} limit and stopped; the task went back to the queue.");
        let task = self.coordinator.requeue_for_budget(&id, &why);
        self.assignment_lane.remove(&id);
        if let Some(task) = task {
            self.emit(RoomEvent::Visible { author: "room".into(), text: format!("{task} is back in the queue ({who} is at its limit)."), audience: Audience::User });
        }
    }

    // ---- /budget +usd ----

    /// `/budget +5`: ask, never apply. With no all-of limit there is nothing to raise.
    pub(super) fn on_goal_budget(&mut self, delta: f64) {
        if !delta.is_finite() || delta <= 0.0 {
            return self.emit(RoomEvent::Notice("Raise by more than $0, for example /budget +5.".into()));
        }
        let extra = self.goal_extra();
        let Some(limit) = self.budget_file.all.hard.or(self.budget_file.all.soft) else {
            return self.emit(RoomEvent::Notice("This goal has no spend limit.".into()));
        };
        if self.coordinator.active_brief().is_none() {
            return self.emit(RoomEvent::Notice("No goal yet, so there is nothing to raise. Tell the chief what to build first.".into()));
        }
        let id = format!("gb-{:x}", now_ms());
        let to = limit + extra + delta;
        let body = "Only this goal's limits go up. Nothing is saved for other goals or projects.".to_string();
        self.goal_ask = Some(GoalAsk { id: id.clone(), delta, made: Instant::now() });
        self.emit(RoomEvent::GoalAsk { id, title: format!("Raise this goal's limit to {}?", usd(to)), body, base_revision: self.budget_revision.clone() });
    }

    /// Another proposal opened: the goal's raise is closed unanswered (nothing is applied).
    pub(super) fn on_drop_goal_ask(&mut self) {
        if let Some(ask) = self.goal_ask.take() {
            self.emit(RoomEvent::GoalClosed { id: ask.id, outcome: "replaced".into() });
        }
    }

    /// The answer to a [`RoomEvent::GoalAsk`]. Single use: whatever the answer, a second one finds nothing.
    pub(super) fn on_goal_decide(&mut self, id: &str, yes: bool, base_revision: &str) {
        let Some(ask) = self.goal_ask.take().filter(|a| a.id == id) else {
            return self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "expired".into() });
        };
        if !yes {
            return self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "discarded".into() });
        }
        if ask.made.elapsed() >= GOAL_ASK_TTL {
            return self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "expired".into() });
        }
        if base_revision != self.budget_revision {
            return self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "stale".into() });
        }
        let Some((goal, _, _)) = self.coordinator.active_brief() else {
            return self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "failed".into() });
        };
        match self.coordinator.store().with_tx(|c| budget::goal::raise(c, &goal, ask.delta)) {
            Ok(total) => {
                self.budget_extra = (goal, total);
                self.refresh_limits();
                self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "saved".into() });
                self.admit();
                self.watch_budget();
                self.emit_status();
                self.emit_budget();
            }
            Err(_) => self.emit(RoomEvent::GoalClosed { id: id.to_string(), outcome: "failed".into() }),
        }
    }

    // ---- what the panel and the header read ----

    /// The goal's priced spend without touching the books (for the read-only paths).
    pub(super) fn spend_peek(&self) -> SpendView {
        let Some((goal, _, _)) = self.coordinator.active_brief() else { return SpendView::default() };
        let loaded;
        let book = match self.spend.get(&goal) {
            Some(book) => book,
            None => {
                loaded = crate::room::ledger::load(&self.shelf, &goal);
                &loaded
            }
        };
        SpendView { total_usd: book.total().cost, by_avatar: book.by_avatar.iter().map(|(who, e)| (who.clone(), e.cost)).collect() }
    }

    pub(super) fn banner(&self, spend: &SpendView) -> Option<Banner> {
        let registry = self.registry.current();
        if let Some(h) = self.budget.all_hard.filter(|h| spend.total_usd >= *h) {
            return Some(Banner { tone: "hard".into(), text: hard_text(h) });
        }
        if let Some(s) = self.budget.all_soft.filter(|s| spend.total_usd >= *s) {
            return Some(Banner { tone: "soft".into(), text: soft_text(spend.total_usd, s) });
        }
        self.budget
            .lane_hard
            .iter()
            .find(|(who, h)| who.as_str() != "chief" && spend.by_avatar.get(*who).copied().unwrap_or(0.0) >= **h)
            .map(|(who, h)| Banner { tone: "hard".into(), text: lane_text(registry.display_of(who), *h) })
    }

    pub(super) fn emit_budget(&self) {
        let view = self.budget_view();
        self.emit(RoomEvent::Budget(view));
    }

    pub(super) fn budget_view(&self) -> BudgetView {
        let registry = self.registry.current();
        let meta = &registry.preset;
        let spend = self.spend_peek();
        let book = self.coordinator.active_brief().map(|(goal, _, _)| match self.spend.get(&goal) {
            Some(book) => book.clone(),
            None => crate::room::ledger::load(&self.shelf, &goal),
        });
        let total = book.as_ref().map(|b| b.total()).unwrap_or_default();
        let caps = self.budget_file.lanes.get(&meta.id);
        let row = |id: &str, origin: &str| {
            let own = book.as_ref().and_then(|b| b.by_avatar.get(id)).copied().unwrap_or_default();
            let cap = caps.and_then(|c| c.get(id)).copied().unwrap_or_default();
            BudgetLane {
                avatar: id.to_string(),
                display: registry.display_of(id).to_string(),
                origin: origin.to_string(),
                soft: cap.soft,
                hard: cap.hard,
                spent: own.cost,
                tokens: own.tokens(),
                spend_unknown: own.unknown(),
                no_hard: id == "chief",
            }
        };
        let locked: Vec<&String> = meta.lineup.iter().filter(|id| registry.avatar(id).is_some()).collect();
        let mut lanes: Vec<BudgetLane> = locked.iter().map(|id| row(id, "preset")).collect();
        let users: Vec<&str> = registry
            .avatars
            .values()
            .filter(|a| a.origin == crate::room::registry::Origin::User)
            .map(|a| a.id.as_str())
            .collect();
        let total_lanes = lanes.len() + users.len();
        lanes.extend(users.into_iter().take(crate::room::hello::USER_WINDOW).map(|id| row(id, "user")));
        let defaults = AdmissionLimits::from_preset(meta);
        BudgetView {
            preset: meta.id.clone(),
            preset_display: meta.display.clone(),
            all: BudgetAll { soft: self.budget_file.all.soft, hard: self.budget_file.all.hard, spent: total.cost, unpriced: total.unknown() },
            lanes,
            lanes_total: total_lanes,
            concurrency: BudgetConcurrency {
                live: self.limits.live_lanes,
                parallel_code: self.limits.parallel_code,
                default_live: defaults.live_lanes,
                default_parallel_code: defaults.parallel_code,
                ceiling: crate::room::registry::preset::LIVE_LANES_CEILING as usize,
            },
            goal_extra: self.budget_extra.1,
            revision: self.budget_revision.clone(),
            banner: self.banner(&spend),
        }
    }

    /// The effective limits and the banner, for the header.
    pub(super) fn spend_limits(&self) -> (Option<f64>, Option<f64>, Option<Banner>) {
        if self.budget.is_empty() {
            return (None, None, None);
        }
        let spend = self.spend_peek();
        (self.budget.all_soft, self.budget.all_hard, self.banner(&spend))
    }
}
