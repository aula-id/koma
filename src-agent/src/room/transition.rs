//! Pure state transitions for assignments and batches.
//!
//! Ported from the Orpheus reconciler (`reconcileGroupWork`). Nothing here
//! touches storage or time: callers pass in what they observed and apply the
//! result, so every rule is testable in isolation.

use sha2::{Digest, Sha256};

use super::types::{AssignmentStatus, Outcome, WorkStatus};

/// State of the lane run behind an assignment, as observed by the reconciler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneRunState {
    Running,
    WaitingInput,
    WaitingTakeover,
    Completed,
    Failed,
    Cancelled,
}

impl LaneRunState {
    fn is_terminal(self) -> bool {
        matches!(
            self,
            LaneRunState::Completed | LaneRunState::Failed | LaneRunState::Cancelled
        )
    }
}

/// What the reconciler saw for one pending assignment.
#[derive(Debug, Clone, Copy, Default)]
pub struct Observation {
    /// `None` when the run no longer exists.
    pub run: Option<LaneRunState>,
    /// The lane's work could not be proven stopped (a tool still running, an
    /// interrupt not acknowledged). Treated as uncertain, never as success.
    pub unsettled: bool,
    /// The assignment waits in the admission queue: it has no lane yet and is
    /// not ended. It keeps its status until a slot frees.
    pub queued: bool,
}

/// Next status for an assignment given what was observed.
///
/// A specialist only *submits* a result; the reconciler turns `Submitted`
/// into `Completed`, `Uncertain` or `Failed` once the run has actually ended.
pub fn derive_assignment_status(
    current: AssignmentStatus,
    outcome: Option<Outcome>,
    has_result: bool,
    seen: Observation,
) -> AssignmentStatus {
    if !current.is_pending() {
        return current;
    }
    if seen.queued && seen.run.is_none() {
        return current;
    }
    let ended = seen.run.is_none_or(LaneRunState::is_terminal);
    if ended {
        if seen.unsettled {
            return AssignmentStatus::Uncertain;
        }
        return match seen.run {
            Some(LaneRunState::Completed) if has_result => match outcome {
                Some(Outcome::Passed) => AssignmentStatus::Completed,
                Some(Outcome::Uncertain) => AssignmentStatus::Uncertain,
                _ => AssignmentStatus::Failed,
            },
            Some(LaneRunState::Cancelled) => AssignmentStatus::Cancelled,
            _ => AssignmentStatus::Failed,
        };
    }
    if current == AssignmentStatus::Submitted {
        return current;
    }
    match seen.run {
        Some(LaneRunState::WaitingInput) => AssignmentStatus::WaitingInput,
        Some(LaneRunState::WaitingTakeover) => AssignmentStatus::WaitingTakeover,
        _ => AssignmentStatus::Running,
    }
}

/// Where a batch of assignments stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchState {
    /// Nothing dispatched yet.
    Empty,
    /// Work is running and nothing needs attention: only a slow check-in is due.
    Healthy,
    /// Settled, or something failed / is waiting: the Chief should be woken.
    NeedsChief,
}

pub fn classify_batch(statuses: &[AssignmentStatus]) -> BatchState {
    if statuses.is_empty() {
        return BatchState::Empty;
    }
    let any_pending = statuses.iter().any(|s| s.is_pending());
    let any_attention = statuses.iter().any(|s| s.needs_attention());
    if any_pending && !any_attention {
        BatchState::Healthy
    } else {
        BatchState::NeedsChief
    }
}

/// A work item is cancelled when its room is archived or any assignment was
/// cancelled. `None` means it stays as it is.
pub fn work_status_after_sync(
    room_archived: bool,
    statuses: &[AssignmentStatus],
) -> Option<WorkStatus> {
    if room_archived || statuses.contains(&AssignmentStatus::Cancelled) {
        Some(WorkStatus::Cancelled)
    } else {
        None
    }
}

/// What a preset knows about its tasks that the assignment statuses do not show. Only a preset with
/// tasks (ultracode) fills it; for every other preset it is empty and the batch reads as before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskSignals {
    /// Tasks that wait for the Chief: `(task id, phase, retry epoch)`. A new block, or a block after a
    /// retry, is a new entry, so the Chief is woken once for it.
    pub waiting: Vec<(String, String, String)>,
    /// A task is testing or merging, or a git operation is open: the work goes on without the Chief.
    pub busy: bool,
}

/// [`classify_batch`] with what the tasks add. A batch whose assignments all settled is not settled
/// while a task is still being tested or merged; and a task that waits for the Chief wakes it even
/// when no assignment is left to speak.
pub fn classify_with_tasks(statuses: &[AssignmentStatus], signals: &TaskSignals) -> BatchState {
    let state = classify_batch(statuses);
    let any_attention = statuses.iter().any(|s| s.needs_attention());
    match state {
        BatchState::Empty if !signals.waiting.is_empty() => BatchState::NeedsChief,
        BatchState::NeedsChief if signals.busy && !any_attention && signals.waiting.is_empty() => BatchState::Healthy,
        other => other,
    }
}

/// Idempotency key for a Chief wake. The same assignment states always give
/// the same nonce, so the Chief is never woken twice for one state.
pub fn wake_nonce(work_id: &str, assignments: &[(&str, AssignmentStatus)]) -> String {
    wake_nonce_with(work_id, assignments, &[])
}

/// [`wake_nonce`] with the tasks that wait for the Chief. With none it is the same key as before, so
/// a room without tasks (and a restart across this change) keeps its recorded wakes.
pub fn wake_nonce_with(work_id: &str, assignments: &[(&str, AssignmentStatus)], waiting: &[(String, String, String)]) -> String {
    let listing: Vec<(&str, &str)> = assignments
        .iter()
        .map(|(id, status)| (*id, status_name(*status)))
        .collect();
    let mut json = serde_json::to_string(&listing).unwrap_or_default();
    if !waiting.is_empty() {
        json.push_str(&serde_json::to_string(waiting).unwrap_or_default());
    }
    let digest = Sha256::digest(json.as_bytes());
    format!("group-wake:{work_id}:{digest:x}")
}

/// Idempotency key for a slow check-in: at most one per `window_ms` bucket.
pub fn checkin_nonce(work_id: &str, now_ms: u64, window_ms: u64) -> String {
    let bucket = now_ms / window_ms.max(1);
    format!("group-checkin:{work_id}:{bucket}")
}

fn status_name(status: AssignmentStatus) -> &'static str {
    match status {
        AssignmentStatus::Queued => "queued",
        AssignmentStatus::Running => "running",
        AssignmentStatus::Submitted => "submitted",
        AssignmentStatus::WaitingInput => "waiting_input",
        AssignmentStatus::WaitingTakeover => "waiting_takeover",
        AssignmentStatus::Completed => "completed",
        AssignmentStatus::Failed => "failed",
        AssignmentStatus::Cancelled => "cancelled",
        AssignmentStatus::Uncertain => "uncertain",
        AssignmentStatus::Superseded => "superseded",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AssignmentStatus as S;

    fn seen(run: Option<LaneRunState>, unsettled: bool) -> Observation {
        Observation { run, unsettled, queued: false }
    }

    #[test]
    fn a_live_run_keeps_the_assignment_running() {
        let d = |cur, run| derive_assignment_status(cur, None, false, seen(Some(run), false));
        assert_eq!(d(S::Queued, LaneRunState::Running), S::Running);
        assert_eq!(d(S::Running, LaneRunState::WaitingInput), S::WaitingInput);
        assert_eq!(d(S::Running, LaneRunState::WaitingTakeover), S::WaitingTakeover);
        assert_eq!(d(S::WaitingInput, LaneRunState::Running), S::Running);
    }

    #[test]
    fn a_submitted_result_waits_for_the_run_to_end() {
        let live = seen(Some(LaneRunState::Running), false);
        assert_eq!(
            derive_assignment_status(S::Submitted, Some(Outcome::Passed), true, live),
            S::Submitted
        );
        let done = seen(Some(LaneRunState::Completed), false);
        assert_eq!(
            derive_assignment_status(S::Submitted, Some(Outcome::Passed), true, done),
            S::Completed
        );
    }

    #[test]
    fn ended_runs_resolve_by_outcome() {
        let done = seen(Some(LaneRunState::Completed), false);
        let d = |outcome, has_result| derive_assignment_status(S::Submitted, outcome, has_result, done);
        assert_eq!(d(Some(Outcome::Passed), true), S::Completed);
        assert_eq!(d(Some(Outcome::Uncertain), true), S::Uncertain);
        assert_eq!(d(Some(Outcome::Failed), true), S::Failed);
        assert_eq!(d(None, true), S::Failed);
        assert_eq!(d(Some(Outcome::Passed), false), S::Failed, "no submitted result");
    }

    #[test]
    fn cancelled_failed_and_vanished_runs() {
        let d = |run| derive_assignment_status(S::Running, None, false, seen(run, false));
        assert_eq!(d(Some(LaneRunState::Cancelled)), S::Cancelled);
        assert_eq!(d(Some(LaneRunState::Failed)), S::Failed);
        assert_eq!(d(None), S::Failed);
    }

    #[test]
    fn work_that_cannot_be_proven_stopped_is_uncertain_not_success() {
        for run in [Some(LaneRunState::Completed), Some(LaneRunState::Cancelled), Some(LaneRunState::Failed), None] {
            assert_eq!(
                derive_assignment_status(S::Submitted, Some(Outcome::Passed), true, seen(run, true)),
                S::Uncertain
            );
        }
    }

    #[test]
    fn a_queued_assignment_keeps_its_status_and_is_never_failed_for_lack_of_a_lane() {
        let waiting = Observation { run: None, unsettled: false, queued: true };
        for cur in [S::Queued, S::Running, S::WaitingInput] {
            assert_eq!(derive_assignment_status(cur, None, false, waiting), cur);
        }
        // Without the flag the same observation reads as an ended run.
        assert_eq!(derive_assignment_status(S::Queued, None, false, Observation::default()), S::Failed);
        // A lane that exists wins over the flag.
        let live = Observation { run: Some(LaneRunState::Running), unsettled: false, queued: true };
        assert_eq!(derive_assignment_status(S::Queued, None, false, live), S::Running);
    }

    #[test]
    fn settled_assignments_never_change() {
        for cur in [S::Completed, S::Failed, S::Cancelled, S::Uncertain, S::Superseded] {
            assert_eq!(derive_assignment_status(cur, None, false, seen(None, false)), cur);
        }
    }

    #[test]
    fn batches_classify_for_wake_versus_check_in() {
        assert_eq!(classify_batch(&[]), BatchState::Empty);
        assert_eq!(classify_batch(&[S::Running, S::Queued]), BatchState::Healthy);
        assert_eq!(classify_batch(&[S::Running, S::Completed]), BatchState::Healthy);
        assert_eq!(classify_batch(&[S::Completed, S::Completed]), BatchState::NeedsChief, "settled");
        assert_eq!(classify_batch(&[S::Running, S::Failed]), BatchState::NeedsChief);
        assert_eq!(classify_batch(&[S::Running, S::Uncertain]), BatchState::NeedsChief);
        assert_eq!(classify_batch(&[S::Running, S::WaitingInput]), BatchState::NeedsChief);
    }

    #[test]
    fn archived_rooms_and_cancelled_assignments_cancel_the_work() {
        assert_eq!(work_status_after_sync(true, &[S::Running]), Some(WorkStatus::Cancelled));
        assert_eq!(work_status_after_sync(false, &[S::Running, S::Cancelled]), Some(WorkStatus::Cancelled));
        assert_eq!(work_status_after_sync(false, &[S::Running, S::Failed]), None);
    }

    #[test]
    fn wake_nonce_is_stable_for_a_state_and_changes_with_it() {
        let a = wake_nonce("w1", &[("a1", S::Running), ("a2", S::Completed)]);
        assert_eq!(a, wake_nonce("w1", &[("a1", S::Running), ("a2", S::Completed)]));
        assert_ne!(a, wake_nonce("w1", &[("a1", S::Completed), ("a2", S::Completed)]));
        assert_ne!(a, wake_nonce("w2", &[("a1", S::Running), ("a2", S::Completed)]));
        assert!(a.starts_with("group-wake:w1:"));
    }

    #[test]
    fn check_in_nonce_changes_only_across_windows() {
        let w = 180_000;
        assert_eq!(checkin_nonce("w1", 1_000, w), checkin_nonce("w1", 179_999, w));
        assert_ne!(checkin_nonce("w1", 179_999, w), checkin_nonce("w1", 180_000, w));
        assert_eq!(checkin_nonce("w1", 5, 0), "group-checkin:w1:5", "zero window does not divide by zero");
    }

    fn signals(waiting: &[(&str, &str, &str)], busy: bool) -> TaskSignals {
        TaskSignals { waiting: waiting.iter().map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())).collect(), busy }
    }

    #[test]
    fn without_task_signals_a_batch_classifies_as_before() {
        let none = TaskSignals::default();
        for statuses in [vec![], vec![S::Running], vec![S::Completed], vec![S::Running, S::Failed]] {
            assert_eq!(classify_with_tasks(&statuses, &none), classify_batch(&statuses));
        }
    }

    #[test]
    fn a_settled_batch_is_not_settled_while_a_task_is_testing_or_merging() {
        let busy = signals(&[], true);
        assert_eq!(classify_with_tasks(&[S::Completed, S::Completed], &busy), BatchState::Healthy);
        // A failed assignment still needs the Chief, busy or not.
        assert_eq!(classify_with_tasks(&[S::Completed, S::Failed], &busy), BatchState::NeedsChief);
    }

    #[test]
    fn a_waiting_task_wakes_the_chief_even_with_no_assignment_left() {
        let blocked = signals(&[("t1", "blocked", "0.0")], true);
        assert_eq!(classify_with_tasks(&[], &blocked), BatchState::NeedsChief);
        assert_eq!(classify_with_tasks(&[S::Completed], &blocked), BatchState::NeedsChief, "busy does not hide a blocked task");
        assert_eq!(classify_with_tasks(&[S::Running], &blocked), BatchState::Healthy, "a running lane keeps it a check-in until it settles");
    }

    #[test]
    fn the_wake_nonce_names_each_new_block_once() {
        let a = [("a1", S::Completed)];
        let plain = wake_nonce("w1", &a);
        assert_eq!(plain, wake_nonce_with("w1", &a, &[]), "no waiting task: the old key");
        let one = vec![("t1".to_string(), "blocked".to_string(), "0.0".to_string())];
        let retried = vec![("t1".to_string(), "blocked".to_string(), "0.1".to_string())];
        assert_ne!(plain, wake_nonce_with("w1", &a, &one));
        assert_eq!(wake_nonce_with("w1", &a, &one), wake_nonce_with("w1", &a, &one));
        assert_ne!(wake_nonce_with("w1", &a, &one), wake_nonce_with("w1", &a, &retried), "a block after a retry wakes again");
    }
}
