//! A removed minion (design §6.4): the user deleted one of their own lanes while it had work here.
//! The lane gets no new work and ends at its next turn boundary; what it was doing goes back, so
//! nothing is left running under a name that no longer exists. In ultracode a code task goes back
//! to the queue (`owner = NULL`, branch and worktree kept); any other assignment is closed as
//! failed and the chief is told to hand it to someone else.

use super::*;

impl RoomActor {
    /// Whether `who` held a seat in this room that the registry no longer has. The chief and the
    /// clerk are locked members and never leave.
    fn is_gone(registry: &crate::room::registry::Registry, who: &str) -> bool {
        who != "chief" && who != "clerk" && !registry.avatars.contains_key(who)
    }

    /// On every tick: hand back the waiting work of removed minions, and tell their running lanes to stop.
    pub(super) fn retire_removed(&mut self) {
        // Only an ultra room (the one whose chief has the propose tools) lets a minion be deleted
        // mid-room; the shipping /security room keeps running exactly as it always did.
        if self.config.proposer.get().is_none() {
            return;
        }
        let registry = self.registry.current();
        let mut waiting: Vec<String> = self.admission.order().iter().map(|i| self.admission.get(*i).assignment.avatar.clone()).filter(|a| Self::is_gone(&registry, a)).collect();
        waiting.sort();
        waiting.dedup();
        for who in waiting {
            for q in self.admission.remove_for(&who) {
                self.hand_back_assignment(&who, &q.assignment.id);
            }
        }
        let slots: Vec<Slot> = self.lanes.iter().filter(|(s, l)| !l.ended && Self::is_gone(&registry, &s.avatar)).map(|(s, _)| s.clone()).collect();
        for slot in slots {
            match slot.kind {
                LaneKind::Chat => self.stop_slot(&slot),
                LaneKind::Work => {
                    if let Some(lane) = self.lanes.get_mut(&slot) {
                        if !lane.removed {
                            lane.removed = true;
                            let _ = lane.inject.send(LaneInput::Stop);
                            crate::room::heavy::cancel_lane(&crate::room::heavy::lane_key(&slot.avatar, false));
                        }
                    }
                }
            }
        }
    }

    /// A removed minion's work lane has ended: its task goes back.
    pub(super) fn hand_back_removed(&mut self, avatar: &str) {
        let Some(id) = self.assignment_lane.iter().find(|(_, a)| a.as_str() == avatar).map(|(id, _)| id.clone()) else { return };
        if self.coordinator.assignment_pending(&id) {
            self.assignment_lane.remove(&id);
        }
        self.hand_back_assignment(avatar, &id);
    }

    fn hand_back_assignment(&mut self, avatar: &str, assignment_id: &str) {
        if !self.coordinator.assignment_pending(assignment_id) {
            return;
        }
        let why = format!("{avatar} was removed; its task was handed back.");
        let task = self.coordinator.requeue_for_budget(assignment_id, &why);
        let note = match task {
            Some(task) => {
                self.emit(RoomEvent::Visible { author: "room".into(), text: format!("{task} is back in the queue ({avatar} was removed)."), audience: Audience::User });
                format!("{avatar} was removed. {task} went back to the queue; its branch is kept.")
            }
            None => format!("{avatar} was removed. Its assignment was closed as failed; hand the work to someone else."),
        };
        self.inbox.push(InboxItem::ClerkFlag { avatar: "room".to_string(), severity: "warn".to_string(), note });
        self.maybe_start_chief();
    }
}
