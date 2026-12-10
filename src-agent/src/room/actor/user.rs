//! The user's inputs to the swarm (`/tasks`): hold and resume, drop, retry, and the land dry run.
//!
//! These arrive as user frames only. A hold is the user's own reason: it lives in the room database
//! (`ultra_meta`), never in the budget, so `/budget` cannot clear it and resuming cannot clear a
//! budget pause. A held task starts nothing new (the stepper skips it, the admission queue keeps its
//! waiting lanes back), and a running lane is paused at its turn boundary and resumed with the task.
//! The chief chat stays live throughout.

use super::*;
use crate::room::ultra::user::{Closed, Outcome};

impl RoomActor {
    /// The swarm task `avatar`'s lane is working on, if it is a task lane (code, review or test).
    pub(super) fn swarm_task_of(&mut self, avatar: &str, kind: LaneKind) -> Option<String> {
        if kind != LaneKind::Work || self.coordinator.room_git().is_none() {
            return None;
        }
        let id = self.lanes.get(&Slot::new(avatar, kind))?.assignment_id.clone()?;
        if !self.task_of_assignment.contains_key(&id) {
            let task = self
                .coordinator
                .active_work()
                .and_then(|w| w.assignments.into_iter().find(|a| a.id == id))
                .and_then(|a| crate::room::ultra::task_of_key(&a.dispatch_key).map(|(_, t)| t.to_string()))
                .unwrap_or_default();
            self.task_of_assignment.insert(id.clone(), task);
        }
        Some(self.task_of_assignment[&id].clone()).filter(|t| !t.is_empty())
    }

    /// The status frame's swarm, with each task's spend filled in from the goal's book.
    pub(super) fn swarm_with_spend(&self) -> Option<Box<crate::room::ultra::swarm::SwarmStatus>> {
        let mut swarm = self.coordinator.swarm_status()?;
        // The goal that owns the tasks, even after it finished: a finished goal keeps its costs on screen.
        let book = self.coordinator.spend_goal().map(|goal| match self.spend.get(&goal) {
            Some(book) => book.clone(),
            None => crate::room::ledger::load(&self.shelf, &goal),
        });
        if let Some(book) = book {
            for t in swarm.tasks.iter_mut() {
                t.spend_usd = book.by_task.get(&t.id).map_or(0.0, |e| e.cost);
            }
        }
        Some(swarm)
    }

    /// Read the user's holds again from the room database.
    pub(super) fn refresh_holds(&mut self) {
        self.holds = self.coordinator.holds();
    }

    /// The user's hold keeps this request from starting: its task is held, or the whole goal is.
    pub(super) fn hold_blocks(&self, assignment: &crate::room::work::Assignment) -> bool {
        match crate::room::ultra::task_of_key(&assignment.dispatch_key) {
            Some((_, task)) => self.holds.has(task),
            None => self.holds.goal,
        }
    }

    /// Pause the running lanes whose task is held and resume the ones that are not, at their turn
    /// boundary. A lane the user paused with `/pause` stays paused.
    fn sync_holds(&mut self) {
        let user_paused: BTreeSet<String> = self.control.paused().cloned().collect();
        let slots: Vec<Slot> = self.lanes.iter().filter(|(s, l)| s.kind == LaneKind::Work && !l.ended && !l.is_chief).map(|(s, _)| s.clone()).collect();
        for slot in slots {
            let want = match self.swarm_task_of(&slot.avatar, LaneKind::Work) {
                Some(task) => self.holds.has(&task),
                None => self.holds.goal,
            };
            let Some(lane) = self.lanes.get_mut(&slot) else { continue };
            if lane.held == want {
                continue;
            }
            lane.held = want;
            if want {
                let _ = lane.inject.send(LaneInput::Pause);
            } else if !user_paused.contains(&slot.avatar) {
                let _ = lane.inject.send(LaneInput::Resume);
            }
        }
    }

    pub(super) fn on_hold_task(&mut self, task: &str, on: bool) {
        let result = self.coordinator.hold_task(task, on);
        self.finish_hold(result);
    }

    pub(super) fn on_hold_goal(&mut self, on: bool) {
        let result = self.coordinator.hold_goal(on);
        self.finish_hold(result);
    }

    fn finish_hold(&mut self, result: crate::room::ultra::user::TaskActionResult) {
        self.refresh_holds();
        self.sync_holds();
        self.emit(RoomEvent::TaskAction(result));
        self.admit();
        self.emit_status();
    }

    pub(super) fn on_drop_task(&mut self, task: &str, reason: &str) {
        let out = self.coordinator.drop_task(task, reason);
        self.finish_removal(out);
    }

    pub(super) fn on_drop_goal(&mut self, reason: &str) {
        let out = self.coordinator.drop_goal(reason);
        self.finish_removal(out);
    }

    pub(super) fn on_retry_task(&mut self, task: &str, note: &str) {
        let out = self.coordinator.retry_task(task, note);
        self.finish_removal(out);
    }

    /// The run of `assignment` was closed in the store: stop its lane at its turn boundary.
    pub(super) fn stop_closed(&mut self, assignment: &str, avatar: &str) {
        self.assignment_lane.remove(assignment);
        if let Some(lane) = self.lanes.get_mut(&Slot::new(avatar, LaneKind::Work)).filter(|l| !l.ended && l.assignment_id.as_deref() == Some(assignment)) {
            let _ = lane.inject.send(LaneInput::Stop);
            crate::room::heavy::cancel_lane(&crate::room::heavy::lane_key(avatar, false));
        }
    }

    /// A drop or a retry settled in the database: stop the lanes it closed at their turn boundary,
    /// answer the client, and wake the chief once when the user dropped something.
    fn finish_removal(&mut self, out: Outcome) {
        self.refresh_holds();
        for Closed { assignment, avatar } in &out.closed {
            self.stop_closed(assignment, avatar);
        }
        // A request that was still waiting for a slot has nothing to start any more.
        self.purge_unpending();
        self.emit(RoomEvent::TaskAction(out.result));
        if let Some(text) = out.tell_chief {
            self.tell_chief_of(text);
        }
        self.admit();
        self.emit_status();
    }

    /// The chief's `propose_land` passed its checks: the terminal opens the land overlay (No highlighted).
    /// A second offer replaces the first. Nothing lands until the user's yes.
    pub(super) fn on_propose_land(&mut self, summary: String) {
        let (refusal, key) = self.coordinator.land_offer_state();
        if refusal.is_some() {
            return;
        }
        self.close_land_offer();
        let token = new_land_token();
        self.chief_land_offer = Some(LandOffer { token: token.clone(), summary: summary.clone(), key });
        self.emit(RoomEvent::LandOffer { summary, token });
    }

    /// An open offer is shown again with its same token (a terminal that reconnects gets it).
    pub(super) fn resend_land_offer(&mut self) {
        self.sweep_land_offer();
        if let Some(o) = &self.chief_land_offer {
            self.emit(RoomEvent::LandOffer { summary: o.summary.clone(), token: o.token.clone() });
        }
    }

    /// The offer closes when the goal stops being landable or its tasks changed (new task, retry, drop, land).
    pub(super) fn sweep_land_offer(&mut self) {
        let Some(o) = &self.chief_land_offer else { return };
        let (refusal, key) = self.coordinator.land_offer_state();
        if refusal.is_some() || key != o.key {
            self.close_land_offer();
        }
    }

    pub(super) fn close_land_offer(&mut self) {
        if let Some(o) = self.chief_land_offer.take() {
            self.emit(RoomEvent::LandOfferClosed { token: o.token });
        }
    }

    /// The user's No on the offer: the chief learns it on its next turn (a note, not a wake).
    pub(super) fn on_land_offer_no(&mut self, token: &str) {
        if self.chief_land_offer.as_ref().is_some_and(|o| o.token == token) {
            self.chief_land_offer = None;
            self.inbox.push(InboxItem::Note { text: "the user kept the work on the integration branch; /land is there later.".to_string() });
        }
    }

    /// `/tasks` land: what `/land` would do. A token is kept when it would, for the yes that follows.
    pub(super) fn on_land_dry_run(&mut self) {
        match self.coordinator.land_dry_run() {
            Ok(mut dry) => {
                if dry.would_land {
                    let token = new_land_token();
                    self.land_offer = Some((token.clone(), dry.default_branch, std::time::Instant::now()));
                    dry.token = token;
                }
                self.emit(RoomEvent::LandDryRun(dry));
            }
            Err(text) => self.emit(RoomEvent::Notice(text)),
        }
    }
}
