//! Admission: how many work lanes run at once, and who waits.
//!
//! Defined lanes are unlimited; running lanes are bounded. A lane the
//! coordinator asks to start goes into an [`AdmissionQueue`] and is started
//! when a slot is free. Waiting is a state, never a refusal: a queued request
//! has no lane yet, so the reconciler is told (`Observation::queued`) not to
//! read the missing lane as an ended one, and the queued avatar counts as busy.
//!
//! Everything here is pure: the actor counts what runs and asks.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::room::lane::UserImage;
use crate::room::registry::preset::{PresetMeta, LIVE_LANES_CEILING};
use crate::room::work::Assignment;

/// How many work lanes may run at once. The clerk and chat lanes never count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionLimits {
    /// Running work lanes, within `1..=LIVE_LANES_CEILING`.
    pub live_lanes: usize,
    /// Running code lanes, within `1..=live_lanes`. `None` is no extra limit.
    pub parallel_code: Option<usize>,
    /// Keep one live slot for review and test, so code cannot fill the room.
    pub reserve_review: bool,
}

impl Default for AdmissionLimits {
    /// The ceiling and nothing else: every lane starts at once, as in the
    /// security room.
    fn default() -> Self {
        Self { live_lanes: LIVE_LANES_CEILING as usize, parallel_code: None, reserve_review: false }
    }
}

impl AdmissionLimits {
    /// The manifest's `[limits]`, clamped to the ceiling. Ultracode reserves a
    /// review/test slot.
    pub fn from_preset(meta: &PresetMeta) -> Self {
        Self {
            live_lanes: meta.limits.max_live_lanes as usize,
            parallel_code: meta.limits.max_parallel_code.map(|p| p as usize),
            reserve_review: meta.id == "ultracode",
        }
        .clamped()
    }

    /// Keep the values inside what the room is tested for. `/budget` cannot
    /// raise the ceiling.
    pub fn clamped(mut self) -> Self {
        self.live_lanes = self.live_lanes.clamp(1, LIVE_LANES_CEILING as usize);
        self.parallel_code = self.parallel_code.map(|p| p.clamp(1, self.live_lanes));
        self
    }
}

/// A policy that keeps code lanes apart only by path confinement (casual) may
/// not run more than one code lane when its registry does not confine. Returns
/// the limits to use and whether `parallel_code` was lowered to hold that.
pub fn bounded_for_policy(limits: AdmissionLimits, serial_unless_confined: bool, confines: bool) -> (AdmissionLimits, bool) {
    if !serial_unless_confined || confines || limits.parallel_code == Some(1) {
        return (limits, false);
    }
    (AdmissionLimits { parallel_code: Some(1), ..limits }, true)
}

/// What is running now, as counted by the actor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Running {
    pub work: usize,
    pub code: usize,
}

/// Why a request is not admitted yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Wait {
    Live { running: usize, limit: usize },
    /// The last live slot is kept for review and test, so code waits though a slot looks free.
    Reserved { running: usize, limit: usize },
    Coding { running: usize, limit: usize },
    Budget,
    /// The avatar's previous work lane is still live.
    Lane,
    /// The user holds its task, or the whole goal. Apart from the budget: neither clears the other.
    Held,
}

impl Wait {
    pub fn text(&self) -> String {
        match self {
            Wait::Live { running, limit } => format!("live lanes {running}/{limit}"),
            Wait::Reserved { .. } => "live lane kept for review and test".to_string(),
            Wait::Coding { running, limit } => format!("coding lanes {running}/{limit}"),
            Wait::Budget => "budget".to_string(),
            Wait::Lane => "its previous lane".to_string(),
            Wait::Held => "held by you".to_string(),
        }
    }
}

/// Why a request waits, first reason first: the user's hold, the slots, the budget, the avatar's previous lane.
/// The hold and the budget are independent inputs, so lifting one never shows or hides the other.
pub fn wait_reason(limits: &AdmissionLimits, running: Running, code: bool, held: bool, over_budget: bool, lane_live: bool) -> Option<Wait> {
    if held {
        return Some(Wait::Held);
    }
    if let Some(wait) = slot_wait(limits, running, code) {
        return Some(wait);
    }
    if over_budget {
        return Some(Wait::Budget);
    }
    lane_live.then_some(Wait::Lane)
}

/// The slot rules, without the budget. `code` is a request that writes code.
pub fn slot_wait(limits: &AdmissionLimits, running: Running, code: bool) -> Option<Wait> {
    if running.work >= limits.live_lanes {
        return Some(Wait::Live { running: running.work, limit: limits.live_lanes });
    }
    if code {
        if let Some(p) = limits.parallel_code {
            if running.code >= p {
                return Some(Wait::Coding { running: running.code, limit: p });
            }
        }
        if limits.reserve_review && limits.live_lanes >= 2 && running.work >= limits.live_lanes - 1 {
            return Some(Wait::Reserved { running: running.work, limit: limits.live_lanes });
        }
    }
    None
}

// ---- the shared gauge ----

/// What the admission rules look like right now, published by the actor for readers that cannot
/// ask it (the chief's `group_status` runs in the coordinator, which never sees the actor). It can
/// lag the actor by one message; readers say "at this moment".
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdmissionView {
    /// Whether the actor has published at all; an unpublished view says nothing.
    pub published: bool,
    pub live_lanes: usize,
    pub running_work: usize,
    /// `None` is no extra limit on coding lanes.
    pub parallel_code: Option<usize>,
    pub running_code: usize,
    /// Assignment id to the reason it has not started.
    pub waiting: BTreeMap<String, Wait>,
}

/// The gauge the actor writes and the coordinator reads. Locked only to copy out or replace.
pub type SharedAdmission = Arc<Mutex<AdmissionView>>;

/// The limits and counts the terminal shows (`coding 1/1 · live 2/3`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdmissionGauge {
    pub live: usize,
    pub running: usize,
    /// `None` is no extra limit on coding lanes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding: Option<usize>,
    pub running_code: usize,
}

impl AdmissionGauge {
    pub fn of(limits: &AdmissionLimits, running: Running) -> Self {
        Self { live: limits.live_lanes, running: running.work, coding: limits.parallel_code, running_code: running.code }
    }
}

impl AdmissionView {
    pub fn new(limits: &AdmissionLimits, running: Running, waiting: BTreeMap<String, Wait>) -> Self {
        Self { published: true, live_lanes: limits.live_lanes, running_work: running.work, parallel_code: limits.parallel_code, running_code: running.code, waiting }
    }

    /// One line for the terminal: `coding 1/1 · live 2/3`. Empty when coding has no limit.
    pub fn line(&self) -> String {
        match self.parallel_code {
            Some(p) => format!("coding {}/{p} · live {}/{}", self.running_code, self.running_work, self.live_lanes),
            None => format!("live {}/{}", self.running_work, self.live_lanes),
        }
    }
}

impl Wait {
    /// A sentence for the chief: why this request waits and what clears it.
    pub fn sentence(&self, view: &AdmissionView) -> String {
        match self {
            Wait::Coding { limit, .. } => format!(
                "Waiting: only {limit} coding assignment{} run{} at once in this room and {} taken; this one starts when it ends. The user can raise coding lanes with /budget (coders edit the checked-out folder, so more than 1 needs owned_paths on each code assignment).",
                if *limit == 1 { "" } else { "s" },
                if *limit == 1 { "s" } else { "" },
                if *limit == 1 { "it is" } else { "they are" },
            ),
            Wait::Live { limit, .. } => format!("Waiting for a free live lane ({}/{limit} running).", view.running_work),
            Wait::Reserved { .. } => "Waiting: the last live lane is kept free for review and test; this code assignment starts when a lane ends.".to_string(),
            Wait::Budget => "Waiting: the goal budget is reached; the user can raise it with /budget.".to_string(),
            Wait::Held => "Held by the user.".to_string(),
            Wait::Lane => "Waiting for its previous lane to finish.".to_string(),
        }
    }
}

// ---- spend limits ----

/// Spend limits in USD. Every field is empty by default, so nothing fires
/// until a limit is set (`/budget`, a later milestone).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BudgetLimits {
    pub all_soft: Option<f64>,
    pub all_hard: Option<f64>,
    pub lane_soft: BTreeMap<String, f64>,
    pub lane_hard: BTreeMap<String, f64>,
}

/// Priced spend so far in the active goal. Unpriced models report 0 here, so a
/// USD limit can never fire for them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpendView {
    pub total_usd: f64,
    pub by_avatar: BTreeMap<String, f64>,
}

impl BudgetLimits {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether spend stops this request from starting. All-of hard stops every
    /// lane; all-of soft stops new code; a lane's hard limit stops that avatar.
    pub fn blocks(&self, spend: &SpendView, avatar: &str, code: bool) -> bool {
        if self.all_hard.is_some_and(|h| spend.total_usd >= h) {
            return true;
        }
        if code && self.all_soft.is_some_and(|s| spend.total_usd >= s) {
            return true;
        }
        let own = spend.by_avatar.get(avatar).copied().unwrap_or(0.0);
        self.lane_hard.get(avatar).is_some_and(|h| own >= *h)
    }
}

// ---- the queue ----

/// A lane waiting for a slot, with everything needed to start it later.
#[derive(Debug, Clone)]
pub struct Queued {
    pub assignment: Assignment,
    pub goal: String,
    /// The kind writes code (a policy decision), so it counts against `parallel_code`.
    pub code: bool,
    /// Started again after the room was re-entered.
    pub resuming: bool,
    pub images: Vec<UserImage>,
    /// Steers that arrived while it waited, delivered with its first turn.
    pub steers: Vec<String>,
}

/// The in-memory queue. A restart rebuilds it from the dispatched assignments.
#[derive(Debug, Default)]
pub struct AdmissionQueue {
    items: Vec<Queued>,
}

impl AdmissionQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, assignment_id: &str) -> bool {
        self.items.iter().any(|q| q.assignment.id == assignment_id)
    }

    pub fn contains_avatar(&self, avatar: &str) -> bool {
        self.items.iter().any(|q| q.assignment.avatar == avatar)
    }

    /// The avatars with a request waiting, for the `busy` set.
    pub fn avatars(&self) -> impl Iterator<Item = &str> {
        self.items.iter().map(|q| q.assignment.avatar.as_str())
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.items.iter().map(|q| q.assignment.id.as_str())
    }

    /// Queue a request. `false` when that assignment already waits.
    pub fn push(&mut self, q: Queued) -> bool {
        if self.contains(&q.assignment.id) {
            return false;
        }
        self.items.push(q);
        true
    }

    pub fn for_avatar(&self, avatar: &str) -> Option<&Queued> {
        self.items.iter().find(|q| q.assignment.avatar == avatar)
    }

    /// Hold a steer for the avatar's waiting request. `false` when none waits.
    pub fn steer(&mut self, avatar: &str, text: &str) -> bool {
        match self.items.iter_mut().find(|q| q.assignment.avatar == avatar) {
            Some(q) => {
                q.steers.push(text.to_string());
                true
            }
            None => false,
        }
    }

    /// Remove every request for `avatar` (or all of them for `"all"`).
    pub fn remove_for(&mut self, who: &str) -> Vec<Queued> {
        let (gone, kept): (Vec<Queued>, Vec<Queued>) =
            std::mem::take(&mut self.items).into_iter().partition(|q| who == "all" || q.assignment.avatar == who);
        self.items = kept;
        gone
    }

    /// Drop every waiting request `keep` rejects.
    pub fn retain(&mut self, keep: impl Fn(&Queued) -> bool) {
        self.items.retain(|q| keep(q));
    }

    /// Indices in the order they should be tried: review and test (anything
    /// that does not write code) first, then code, each oldest first.
    pub fn order(&self) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.items.len()).collect();
        idx.sort_by_key(|i| (self.items[*i].code, *i));
        idx
    }

    pub fn get(&self, index: usize) -> &Queued {
        &self.items[index]
    }

    pub fn take(&mut self, index: usize) -> Queued {
        self.items.remove(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::types::{AssignmentKind, AssignmentStatus};

    fn queued(id: &str, avatar: &str, code: bool) -> Queued {
        Queued {
            assignment: Assignment {
                id: id.into(),
                work_id: "w".into(),
                dispatch_key: "d".into(),
                avatar: avatar.into(),
                kind: if code { AssignmentKind::Execution } else { AssignmentKind::Investigation },
                prompt: "p".into(),
                reviews_id: None,
                status: AssignmentStatus::Queued,
                result: None,
                outcome: None,
                references: Vec::new(),
            },
            goal: "g".into(),
            code,
            resuming: false,
            images: Vec::new(),
            steers: Vec::new(),
        }
    }

    fn limits(live: usize, code: Option<usize>, reserve: bool) -> AdmissionLimits {
        AdmissionLimits { live_lanes: live, parallel_code: code, reserve_review: reserve }
    }

    #[test]
    fn live_lanes_bound_running_work() {
        let l = limits(5, None, false);
        assert_eq!(slot_wait(&l, Running { work: 4, code: 0 }, false), None);
        assert_eq!(slot_wait(&l, Running { work: 5, code: 0 }, false), Some(Wait::Live { running: 5, limit: 5 }));
        assert_eq!(slot_wait(&l, Running { work: 5, code: 0 }, false).unwrap().text(), "live lanes 5/5");
    }

    #[test]
    fn parallel_code_bounds_only_code() {
        let l = limits(5, Some(3), false);
        let r = Running { work: 3, code: 3 };
        assert_eq!(slot_wait(&l, r, true).unwrap().text(), "coding lanes 3/3");
        assert_eq!(slot_wait(&l, r, false), None);
    }

    #[test]
    fn ultracode_keeps_one_slot_for_review() {
        let l = limits(3, Some(3), true);
        assert_eq!(slot_wait(&l, Running { work: 1, code: 1 }, true), None);
        assert!(slot_wait(&l, Running { work: 2, code: 2 }, true).is_some());
        assert_eq!(slot_wait(&l, Running { work: 2, code: 2 }, false), None);
        // One live lane has nothing to reserve.
        assert_eq!(slot_wait(&limits(1, None, true), Running::default(), true), None);
    }

    #[test]
    fn an_unconfined_serial_policy_never_runs_two_code_lanes() {
        let wide = limits(5, Some(3), false);
        assert_eq!(bounded_for_policy(wide, true, false), (limits(5, Some(1), false), true));
        assert_eq!(bounded_for_policy(limits(5, None, false), true, false), (limits(5, Some(1), false), true));
        // Confined, or a policy that never needed it (security), keeps what was asked.
        assert_eq!(bounded_for_policy(wide, true, true), (wide, false));
        assert_eq!(bounded_for_policy(limits(5, None, false), false, false), (limits(5, None, false), false));
    }

    #[test]
    fn limits_stay_inside_the_ceiling() {
        let l = limits(40, Some(99), false).clamped();
        assert_eq!((l.live_lanes, l.parallel_code), (16, Some(16)));
        assert_eq!(limits(0, None, false).clamped().live_lanes, 1);
        assert_eq!(AdmissionLimits::default().live_lanes, 16);
    }

    #[test]
    fn review_and_test_outrank_code_and_each_class_is_fifo() {
        let mut q = AdmissionQueue::new();
        q.push(queued("1", "a", true));
        q.push(queued("2", "b", false));
        q.push(queued("3", "c", true));
        q.push(queued("4", "d", false));
        let ids: Vec<&str> = q.order().into_iter().map(|i| q.get(i).assignment.id.as_str()).collect();
        assert_eq!(ids, ["2", "4", "1", "3"]);
    }

    #[test]
    fn queue_tracks_ids_and_avatars_and_refuses_a_duplicate() {
        let mut q = AdmissionQueue::new();
        assert!(q.push(queued("1", "a", false)));
        assert!(!q.push(queued("1", "a", false)));
        assert!(q.contains("1") && q.contains_avatar("a") && !q.contains("2"));
        assert!(q.steer("a", "hurry") && !q.steer("z", "x"));
        assert_eq!(q.for_avatar("a").unwrap().steers, ["hurry"]);
        q.push(queued("2", "b", false));
        assert_eq!(q.remove_for("a").len(), 1);
        assert!(q.remove_for("b").len() == 1 && q.is_empty());
        q.push(queued("3", "c", true));
        q.push(queued("4", "d", false));
        q.retain(|x| x.assignment.id != "3");
        assert!(!q.contains("3") && q.contains("4"));
    }

    #[test]
    fn no_limits_never_block_and_each_limit_acts_as_documented() {
        let spend = SpendView { total_usd: 10.0, by_avatar: [("a".to_string(), 3.0)].into() };
        assert!(BudgetLimits::default().is_empty());
        assert!(!BudgetLimits::default().blocks(&spend, "a", true));
        let soft = BudgetLimits { all_soft: Some(10.0), ..Default::default() };
        assert!(soft.blocks(&spend, "a", true) && !soft.blocks(&spend, "a", false));
        let hard = BudgetLimits { all_hard: Some(10.0), ..Default::default() };
        assert!(hard.blocks(&spend, "a", false));
        let lane = BudgetLimits { lane_hard: [("a".to_string(), 3.0)].into(), lane_soft: [("b".to_string(), 0.0)].into(), ..Default::default() };
        assert!(lane.blocks(&spend, "a", false) && !lane.blocks(&spend, "b", true));
        // An unpriced model reports no USD, so a limit cannot fire for it.
        let unpriced = SpendView::default();
        assert!(!hard.blocks(&unpriced, "a", true) && !soft.blocks(&unpriced, "a", true));
    }

    #[test]
    fn a_wait_has_a_sentence_for_the_chief() {
        let view = AdmissionView::new(&limits(3, Some(1), false), Running { work: 2, code: 1 }, BTreeMap::new());
        let coding = Wait::Coding { running: 1, limit: 1 }.sentence(&view);
        assert!(coding.contains("only 1 coding assignment runs at once") && coding.contains("/budget") && coding.contains("owned_paths"), "{coding}");
        assert!(Wait::Coding { running: 2, limit: 2 }.sentence(&view).contains("only 2 coding assignments run at once"));
        assert_eq!(Wait::Live { running: 2, limit: 3 }.sentence(&view), "Waiting for a free live lane (2/3 running).");
        assert!(Wait::Budget.sentence(&view).contains("goal budget"));
        assert_eq!(Wait::Held.sentence(&view), "Held by the user.");
        assert_eq!(Wait::Lane.sentence(&view), "Waiting for its previous lane to finish.");
        assert!(Wait::Reserved { running: 4, limit: 5 }.sentence(&view).contains("review and test"));
    }

    #[test]
    fn the_review_slot_reserve_is_not_a_live_wait() {
        let l = limits(5, None, true);
        let w = slot_wait(&l, Running { work: 4, code: 1 }, true).unwrap();
        assert_eq!(w, Wait::Reserved { running: 4, limit: 5 });
        assert_eq!(w.text(), "live lane kept for review and test");
        assert_eq!(slot_wait(&l, Running { work: 4, code: 0 }, false), None, "review and test still take it");
    }

    #[test]
    fn the_view_is_built_from_limits_and_counts() {
        let view = AdmissionView::new(&limits(3, Some(1), false), Running { work: 2, code: 1 }, [("a1".to_string(), Wait::Held)].into());
        assert!(view.published);
        assert_eq!((view.live_lanes, view.running_work, view.parallel_code, view.running_code), (3, 2, Some(1), 1));
        assert_eq!(view.line(), "coding 1/1 \u{b7} live 2/3");
        assert_eq!(AdmissionView::new(&limits(5, None, false), Running { work: 1, code: 0 }, BTreeMap::new()).line(), "live 1/5");
        assert!(!AdmissionView::default().published);
    }
}
