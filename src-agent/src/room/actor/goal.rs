//! The goal overlay and git init: what the user's frames do and what the chief's proposals open.
//!
//! Only a user's yes (`SetGoal`, `GitInit`) with the token this room minted writes the target slot or
//! runs `git init`. The chief's tools open an overlay and write nothing.

use super::*;
use crate::room::ultra::goal::{CleanupProgress, GoalDraft, Pending};

/// How many times a failed cleanup op is tried again before the user is asked to confirm again.
const CLEANUP_TRIES: u32 = 3;

/// Where a new goal over a previous one has got to.
pub(super) struct NewGoalRun {
    /// The goal overlay's token ("" when a restart resumes the run).
    token: String,
    stage: Stage,
    tries: u32,
}

/// The goal proposal the user has been shown and has not answered: its token and the draft behind it.
pub(super) struct OpenGoal {
    token: String,
    draft: GoalDraft,
}

enum Stage {
    /// Every lane was told to stop; wait until each task has really ended.
    Quiesce(Vec<AbortHandle>),
    /// The cleanup ops are journaled; wait for each repo.
    Cleaning,
}

impl RoomActor {
    /// Show the goal overlay for `draft`, with a fresh token. A new overlay replaces the old one, and the
    /// chief hears when its own proposal was replaced.
    fn open_goal_overlay(&mut self, draft: GoalDraft) {
        let replaced = self.open_goal.take().filter(|open| self.goal_tokens.peek(&open.token).is_some());
        self.goal_tokens.drop_goals();
        let mut preview = self.coordinator.goal_preview(&draft);
        let stored = GoalDraft { branch: preview.branch.clone(), ..draft };
        preview.token = self.goal_tokens.mint(Pending::Goal(stored.clone()));
        self.coordinator.save_goal_draft(&stored);
        if let Some(old) = replaced {
            if old.draft.by_chief && stored.by_chief && old.draft != stored {
                self.tell_chief_of("your goal proposal was replaced by a newer one; only the newer one is open.".to_string());
            }
        }
        self.open_goal = Some(OpenGoal { token: preview.token.clone(), draft: stored });
        self.emit(RoomEvent::GoalProposal(Box::new(preview)));
    }

    /// An open proposal is shown again, fresh from git with its same token: a terminal that connects
    /// later, or closed its panel, gets it.
    pub(super) fn resend_goal_overlay(&mut self) {
        self.sweep_goal_overlay();
        let Some(open) = self.open_goal.as_ref() else { return };
        let (token, draft) = (open.token.clone(), open.draft.clone());
        let mut preview = self.coordinator.goal_preview(&draft);
        preview.token = token;
        self.emit(RoomEvent::GoalProposal(Box::new(preview)));
    }

    /// The open proposal ran out of time: the terminal closes it and the chief is told.
    pub(super) fn sweep_goal_overlay(&mut self) {
        if self.open_goal.as_ref().is_some_and(|open| self.goal_tokens.peek(&open.token).is_none()) {
            self.expire_open_goal();
        }
    }

    fn expire_open_goal(&mut self) {
        let Some(open) = self.open_goal.take() else { return };
        self.emit(RoomEvent::GoalProposalClosed { token: open.token, outcome: "expired".to_string() });
        if open.draft.by_chief {
            self.tell_chief_of("your goal proposal ran out of time before the user answered. Propose it again if it is still wanted.".to_string());
        }
    }

    /// The goal was set or cleared: a proposal made for the old state no longer holds.
    pub(super) fn invalidate_goal_overlay(&mut self) {
        self.close_land_offer();
        self.goal_tokens.drop_goals();
        self.coordinator.forget_goal_draft();
        if let Some(open) = self.open_goal.take() {
            self.emit(RoomEvent::GoalProposalClosed { token: open.token, outcome: "expired".to_string() });
        }
    }

    /// `/target`: the overlay, filled from the goal now in the slot.
    pub(super) fn on_ask_goal(&mut self) {
        let draft = self.coordinator.goal_draft_now();
        self.open_goal_overlay(draft);
    }

    /// The overlay's own edits: a fresh preview.
    pub(super) fn on_goal_draft(&mut self, branch: String, scope: Vec<String>) {
        self.open_goal_overlay(GoalDraft { branch, scope, reason: String::new(), by_chief: false });
    }

    /// The chief's `propose_goal` passed its checks.
    pub(super) fn on_propose_goal(&mut self, mut draft: GoalDraft) {
        draft.by_chief = true;
        self.open_goal_overlay(draft);
    }

    /// The user's yes. The draft is checked against git again before the slot changes.
    pub(super) fn on_set_goal(&mut self, token: String, confirm_default_branch: bool) {
        let Some(Pending::Goal(draft)) = self.goal_tokens.redeem(&token) else {
            if self.open_goal.as_ref().is_some_and(|open| open.token == token) {
                self.expire_open_goal();
            } else {
                self.emit(RoomEvent::GoalProposalClosed { token, outcome: "expired".to_string() });
            }
            self.emit(RoomEvent::Notice("That confirm ran out. Ask again to see it fresh.".to_string()));
            return;
        };
        self.open_goal = None;
        if self.new_goal.is_some() {
            self.emit(RoomEvent::GoalProposalClosed { token, outcome: "refused".to_string() });
            self.emit(RoomEvent::Notice("The previous goal is still being cleaned up. Wait a moment.".to_string()));
            return;
        }
        // A previous goal left things behind: the same yes cleans them up, then sets this goal.
        let preview = self.coordinator.goal_preview(&draft);
        if preview.refusal.is_empty() && preview.cleanup.is_some() {
            match self.coordinator.new_goal_begin(&draft, confirm_default_branch) {
                Ok(()) => self.start_new_goal(token),
                Err(text) => {
                    self.emit(RoomEvent::GoalProposalClosed { token, outcome: "refused".to_string() });
                    self.emit(RoomEvent::Notice(text));
                }
            }
            return;
        }
        match self.coordinator.set_goal(&draft, confirm_default_branch) {
            Ok(goal) => {
                let shorts = self.coordinator.room_now().map(|r| goal.scope.iter().map(|id| r.short(id)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                self.invalidate_goal_overlay();
                self.emit_checklist();
                self.emit(RoomEvent::GoalProposalClosed { token, outcome: "set".to_string() });
                self.tell_chief_of(format!("user confirmed the goal: branch {} in {shorts}. Team work is open now.", goal.branch));
            }
            Err(text) => {
                self.emit(RoomEvent::GoalProposalClosed { token, outcome: "refused".to_string() });
                self.emit(RoomEvent::Notice(text));
            }
        }
    }

    /// No, Esc or Enter. Nothing changes; the chief hears it when it asked.
    pub(super) fn on_goal_decline(&mut self, token: String) {
        let by_chief = match self.goal_tokens.redeem(&token) {
            Some(Pending::Goal(draft)) => draft.by_chief,
            _ => false,
        };
        if self.open_goal.as_ref().is_some_and(|open| open.token == token) {
            self.open_goal = None;
            self.coordinator.forget_goal_draft();
        }
        self.emit(RoomEvent::GoalProposalClosed { token, outcome: "declined".to_string() });
        if by_chief {
            self.tell_chief_of("user declined the goal. Nothing changed; keep working on your own, or ask what they want.".to_string());
        }
    }

    /// The chief emptied the slot (it passed the lock check): stop what has not started.
    pub(super) fn on_clear_goal_by_chief(&mut self, reason: String) {
        let started: BTreeSet<String> = self.assignment_lane.keys().cloned().collect();
        self.coordinator.cancel_queued_code(&|id| started.contains(id));
        self.purge_unpending();
        self.invalidate_goal_overlay();
        self.emit_checklist();
        self.emit(RoomEvent::Visible { author: "chief".to_string(), text: format!("The goal was cleared: {reason}"), audience: Audience::User });
    }

    /// The chief asked for a `git init`: the overlay, default No.
    pub(super) fn on_propose_git_init(&mut self, dir: String, reason: String) {
        let Some(root) = self.coordinator.room_now().map(|r| r.root) else {
            self.emit(RoomEvent::Notice(crate::room::ultra::NO_REPOS.to_string()));
            return;
        };
        let path = if dir == "." { root } else { root.join(&dir) };
        let token = self.goal_tokens.mint(Pending::GitInit { dir: dir.clone(), path: path.clone() });
        self.emit(RoomEvent::GitInitProposal { token, dir, path: path.to_string_lossy().into_owned(), reason });
    }

    /// The answer to a git-init overlay. Yes runs `git init` off the actor's thread, then looks for repos again.
    pub(super) fn on_git_init(&mut self, token: String, yes: bool) {
        let Some(Pending::GitInit { dir, path }) = self.goal_tokens.redeem(&token) else {
            self.emit(RoomEvent::Notice("That confirm ran out. Ask again to see it fresh.".to_string()));
            return;
        };
        if !yes {
            self.tell_chief_of(format!("user declined git init in {dir}"));
            return;
        }
        let coordinator = Arc::clone(&self.coordinator);
        let back = self.to_actor.clone();
        let out = self.out.clone();
        tokio::task::spawn_blocking(move || {
            // Never inside a repo, whatever the overlay said a minute ago.
            let text = if crate::gitx::is_repo(&path) {
                format!("git init in {dir} did not run: it is a git repository already.")
            } else {
                match crate::gitx::run_ok(&path, &["init"]).and_then(|_| coordinator.rediscover()) {
                    Ok(_) => {
                        let _ = out.send(RoomEvent::Notice(format!("Started a git repository in {dir}.")));
                        format!("user ran git init in {dir}; repo {dir} has no commits yet: make a first commit before it can be in a goal.")
                    }
                    Err(e) => format!("git init in {dir} failed: {e}"),
                }
            };
            let _ = back.send(ActorMsg::TellChief(text));
        });
    }

    // ---- a new goal over a previous one ----

    /// Stage 2: stop every lane, the chief's turn included, and forget what was queued for them.
    fn start_new_goal(&mut self, token: String) {
        let handles: Vec<AbortHandle> = self.lanes.values().map(|l| l.abort.clone()).collect();
        let slots: Vec<Slot> = self.lanes.keys().cloned().collect();
        for slot in slots {
            self.halt_slot(&slot);
        }
        let working = self.working_keys();
        self.clerk.lock().unwrap_or_else(|e| e.into_inner()).stop(working);
        self.admission.retain(|_| false);
        let _ = self.inbox.drain();
        self.assignment_lane.clear();
        self.chief_busy = false;
        self.new_goal = Some(NewGoalRun { token, stage: Stage::Quiesce(handles), tries: 0 });
        self.emit(RoomEvent::Visible { author: "room".to_string(), text: "Cleaning up the previous goal before the new one starts.".to_string(), audience: Audience::User });
        self.advance_new_goal();
        self.emit_status();
    }

    /// A restart found a new goal half way: pick it up at the cleanup.
    pub(super) fn resume_new_goal(&mut self) {
        if self.coordinator.room_git().is_none() || self.new_goal.is_some() || self.coordinator.pending_new_goal().is_none() {
            return;
        }
        self.new_goal = Some(NewGoalRun { token: String::new(), stage: Stage::Cleaning, tries: 0 });
        let fx = self.coordinator.new_goal_cleanup_effects(false);
        self.apply_effects(fx);
        self.advance_new_goal();
    }

    /// Move the run on as far as it can go now. Called on every tick and after every git result.
    pub(super) fn advance_new_goal(&mut self) {
        let Some(run) = self.new_goal.as_mut() else { return };
        if let Stage::Quiesce(handles) = &run.stage {
            if !handles.iter().all(|h| h.is_finished()) {
                return;
            }
            run.stage = Stage::Cleaning;
            // Every lane is over: a stopped work lane no longer needs its row.
            self.lanes.clear();
            let fx = self.coordinator.new_goal_cleanup_effects(false);
            self.apply_effects(fx);
        }
        match self.coordinator.new_goal_progress() {
            CleanupProgress::Waiting => {}
            CleanupProgress::Done => self.finish_new_goal(),
            CleanupProgress::Failed(failed) => {
                let Some(run) = self.new_goal.as_mut() else { return };
                if run.tries < CLEANUP_TRIES {
                    run.tries += 1;
                    let fx = self.coordinator.new_goal_cleanup_effects(true);
                    self.apply_effects(fx);
                    return;
                }
                let why = failed.first().map(|(_, e)| e.clone()).unwrap_or_default();
                let token = std::mem::take(&mut run.token);
                self.new_goal = None;
                // Give the new goal up: the team is not held, and a restart does not resume the cleanup unasked.
                self.coordinator.new_goal_abandon();
                self.refresh_holds();
                if !token.is_empty() {
                    self.emit(RoomEvent::GoalProposalClosed { token, outcome: "refused".to_string() });
                }
                self.emit(RoomEvent::Notice(format!(
                    "The previous goal could not be cleaned up: {why}. Nothing was changed and the team can work. Confirm the new goal again to try once more."
                )));
                self.emit_status();
            }
        }
    }

    /// Stages 4 to 7: the shelf and the lanes' conversations go, then the tables reset and the new goal
    /// fills the slot. The tables go last: a crash before it resumes the whole thing.
    fn finish_new_goal(&mut self) {
        let Some(run) = self.new_goal.take() else { return };
        let _ = self.shelf.wipe();
        if let Some(dir) = &self.lanes_dir {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let _ = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
            }
        }
        let goal = match self.coordinator.new_goal_reset() {
            Ok(goal) => goal,
            Err(text) => {
                if !run.token.is_empty() {
                    self.emit(RoomEvent::GoalProposalClosed { token: run.token, outcome: "refused".to_string() });
                }
                self.emit(RoomEvent::Notice(text));
                return;
            }
        };
        self.spend.clear();
        self.spend_dirty.clear();
        self.budget_extra = (String::new(), 0.0);
        self.digest = Digest::new();
        self.timeline = Timeline::new();
        self.reconciler = Reconciler::new();
        self.task_of_assignment.clear();
        self.goal_ask = None;
        self.land_offer = None;
        self.lanes.clear();
        self.refresh_holds();
        self.invalidate_goal_overlay();
        let shorts = self.coordinator.room_now().map(|r| goal.scope.iter().map(|id| r.short(id)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        self.emit(RoomEvent::Visible {
            author: "room".to_string(),
            text: format!("\u{2014} new goal: {} in {shorts} \u{b7} the previous goal was cleaned up \u{2014}", goal.branch),
            audience: Audience::User,
        });
        self.emit_checklist();
        if !run.token.is_empty() {
            self.emit(RoomEvent::GoalProposalClosed { token: run.token, outcome: "set".to_string() });
        }
        self.tell_chief_of(format!("user confirmed a new goal: branch {} in {shorts}. The previous goal was cleaned up; you start fresh.", goal.branch));
        self.emit_status();
    }
}
