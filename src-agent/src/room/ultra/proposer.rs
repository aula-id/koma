//! The chief's way to suggest a save: `propose_minion` and `propose_model` (design §3.7).
//!
//! A proposal is only ever a question for the user. These types carry it from the tool the
//! chief calls to the user's card; the one place that can write is the user's `Decide` on the
//! room socket, which commits through the store.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

/// One open save, as the card shows it. It is what the wire sends as `Proposal`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProposalNote {
    pub id: String,
    /// `minion`, `remove` or `model`.
    pub what: String,
    pub title: String,
    pub body: String,
    /// What was proposed. A minion proposal carries the full brief here; only one proposal is open
    /// at a time, and it is dropped when the card closes.
    pub draft: Value,
    pub warnings: Vec<String>,
    pub base_revision: String,
}

/// A new proposal and the ones it replaced (only one is open at a time).
#[derive(Debug, Clone, PartialEq)]
pub struct Proposed {
    pub note: ProposalNote,
    pub replaced: Vec<String>,
}

/// What the chief's two tools call. The `Err` is the text the chief gets back so it can repair
/// the draft; neither method writes anything.
pub trait Proposer: Send + Sync {
    fn propose_minion(&self, draft: &Value) -> Result<Proposed, String>;
    fn propose_model(&self, avatar: &str, lane: &str, choice: &str) -> Result<Proposed, String>;
}

/// Where the daemon plugs the proposer in once its model book exists. Empty in a room that has no
/// proposals (the shipping `/security` room), where the chief is offered neither tool.
#[derive(Clone, Default)]
pub struct ProposerSlot(Arc<OnceLock<Arc<dyn Proposer>>>);

impl ProposerSlot {
    pub fn set(&self, proposer: Arc<dyn Proposer>) {
        let _ = self.0.set(proposer);
    }

    pub fn get(&self) -> Option<&Arc<dyn Proposer>> {
        self.0.get()
    }
}

impl std::fmt::Debug for ProposerSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProposerSlot({})", if self.0.get().is_some() { "set" } else { "empty" })
    }
}

/// The two tools, as the model sees them.
pub fn tool_specs() -> Vec<crate::room::lane::ToolSpec> {
    use crate::room::lane::ToolSpec;
    vec![
        ToolSpec {
            name: "propose_minion".into(),
            description: "Suggest a new minion (or an edit to one the user added) for the user to save for every project. \
                You cannot save anything: the user sees your suggestion with its full brief and answers yes or no. \
                `id` is the kind's prefix plus a name, for example coder-mia. `brief` is the user's notes for that lane; \
                it ends up in the lane's system prompt, so write only what the user asked for. `tools` and `shelf` can \
                only narrow what the kind already has. `chat_model` and `work_model` are model ids from /model. If it \
                returns an error, fix the draft and call it again."
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "The kind's prefix plus a lowercase name, such as coder-mia."},
                    "kind": {"type": "string", "description": "The kind of lane, such as coder."},
                    "display": {"type": "string", "description": "Optional display name, at most 32 characters."},
                    "alias": {"type": "string", "description": "Optional 1-3 letter tag."},
                    "brief": {"type": "string", "description": "The user's notes for this lane."},
                    "tools": {"type": "array", "items": {"type": "string"}, "description": "Optional: keep only these of the kind's tools."},
                    "shelf": {"type": "array", "items": {"type": "string"}, "description": "Optional: keep only these shelf tools."},
                    "chat_model": {"type": "string", "description": "Optional model id for the chat lane."},
                    "work_model": {"type": "string", "description": "Optional model id for the work lane."}
                },
                "required": ["id", "kind"]
            }),
        },
        ToolSpec {
            name: "propose_model".into(),
            description: "Suggest a model for one lane of one minion, for the user to save for every project. You cannot save \
                anything: the user answers yes or no. `avatar` is the minion's id, `lane` is chat or work, `model` is an id \
                from /model (empty for the session default)."
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "avatar": {"type": "string"},
                    "lane": {"type": "string", "enum": ["chat", "work"]},
                    "model": {"type": "string"}
                },
                "required": ["avatar", "lane"]
            }),
        },
    ]
}

/// The tool names a chief gets from a proposer.
pub const TOOL_NAMES: &[&str] = &["propose_minion", "propose_model"];
