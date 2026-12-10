//! What a coordinator tool call asks the rest of the room to do.
//!
//! The coordinator only decides and records. Starting lanes, steering them and
//! posting messages are the lane runner's job, so each call returns these as
//! data and the runner applies them after the transaction committed.

use super::model::Assignment;

/// Who a line in the room is for. `User` is the conversation with the user: what they said, what the
/// Chief and the specialists they spoke to said back, and the final report. `Team` is the team
/// working: dispatches, results, the work lanes, and the Chief's own steps when nobody asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    #[default]
    User,
    Team,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Start a work lane for this assignment. `goal` is the registered goal text.
    StartLane { assignment: Assignment, goal: String },
    /// Inject a steering message into the avatar's running lane (or hold it for
    /// the next turn if the lane is idle).
    Steer { avatar: String, text: String },
    /// A message every chat view should show. `nonce` makes posting idempotent,
    /// and `work_id` ties it to its work so it goes when that work ends.
    Visible { author: String, text: String, nonce: String, work_id: String, audience: Audience },
    /// Run a daemon git op off the transaction. Its journal row is already `intent`; the result
    /// comes back as `GitDone`. Dropped (and the row marked failed) while a hard checklist slot is empty.
    Git(crate::room::git::GitOp),
    /// Tell the Chief something needs it, as a clerk-style flag in its next input.
    Flag { avatar: String, severity: String, note: String },
    /// Stop the lane that runs this assignment at its turn boundary: the run was closed in the store.
    StopLane { assignment: String, avatar: String },
    /// A line for the Chief's next turn that starts no turn by itself. `nonce` makes it land once,
    /// even across a restart.
    ChiefNote { work_id: String, nonce: String, text: String },
}

impl Effect {
    /// A short, plain progress line in the room chat ("alice started map-dsm5"). The terminal draws it
    /// dim, for author `room`. `nonce` makes it post once, even across a restart.
    pub fn note(work_id: &str, nonce: String, text: String) -> Effect {
        Effect::Visible { author: "room".to_string(), text, nonce, work_id: work_id.to_string(), audience: Audience::User }
    }
}
