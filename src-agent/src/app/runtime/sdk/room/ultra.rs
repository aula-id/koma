//! `room.retire`, `room.checklist` and `room.target.set` (design §12.4). They exist only when the
//! coding daemon runs with the `/ultra` dev gate (`methods::GATED_ROUTES`); the release flip makes
//! them unconditional and bumps the contract's minor version once.
//!
//! `room.target.set` is the SDK twin of the `SetTarget` user frame. The contract says a host MUST
//! call it only on an explicit user choice with No as the default; the daemon's own hard check
//! (no code work while the slot is empty) is what holds when it does not.

use super::{bound_room_mut, id_param, object, out_of_range, Want};
use crate::app::runtime::sdk::connection::BUDGET;
use crate::app::runtime::sdk::methods::HandlerFuture;
use crate::app::runtime::sdk::protocol::{Reason, Request, RpcError};
use crate::app::runtime::sdk::Adapter;
use crate::room::policy::target::Target;
use crate::room::ultra::budget::BudgetEdit;
use crate::room::ultra::entry;
use crate::room::wire::RoomClient;
use serde_json::{json, Value};

pub fn handle_retire(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(retire(r.params, adapter))
}

pub fn handle_checklist(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(checklist(r.params, adapter))
}

pub fn handle_target_set(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(target_set(r.params, adapter))
}

pub fn handle_budget_get(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(budget_get(r.params, adapter))
}

pub fn handle_budget_propose(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(budget_propose(r.params, adapter))
}

pub fn handle_budget_goal(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(budget_goal(r.params, adapter))
}

pub fn handle_decide(r: Request, adapter: &mut Adapter) -> HandlerFuture<'_> {
    Box::pin(decide(r.params, adapter))
}

/// `room.retire{parent_session_id, next_preset?}`: delete the chat's ultra room for good (the same
/// retire as the `/preset` wipe and `koma ultra retire`) and, with `next_preset`, point the chat at
/// that preset. This cannot be undone: hosts must ask the user first, with No as the default.
async fn retire(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let map = object(params)?;
    let parent = id_param(&map, "parent_session_id")?;
    let next = match map.get("next_preset") {
        None | Some(Value::Null) => None,
        Some(Value::String(p)) if entry::is_preset(p) => Some(p.clone()),
        Some(_) => return Err(out_of_range("next_preset must be casual, ultracode or security")),
    };
    let target = (parent.clone(), next.clone());
    let room = adapter
        .blocking(move || {
            let (parent_dir, _) = crate::room::lifecycle::parent_dir_of(&target.0).map_err(|e| RpcError::reason(Reason::NotFound, e))?;
            let mark = entry::read_mark(&parent_dir).ok_or_else(|| RpcError::reason(Reason::NotFound, "this chat has no ultra room"))?;
            let room = mark.wiping.clone().unwrap_or_else(|| mark.room.clone());
            crate::app::runtime::ultra_entry::retire_request(&target.0, &room, target.1.as_deref())
                .map_err(|e| RpcError::reason(Reason::IoError, e))?;
            Ok((room, mark.preset))
        })
        .await?;
    Ok(json!({"retired": true, "room_session_id": room.0, "preset": room.1, "next_preset": next}))
}

/// `room.checklist`: the room's checklist slots (`[]` for a preset without one).
async fn checklist(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let _ = object(params)?;
    let room = bound_room_mut(adapter)?;
    let answer = room.request(Want::Checklist, &RoomClient::SdkChecklist, BUDGET).await?;
    Ok(room.scrub(answer).await)
}

/// `room.target.set{target:{kind,name?,from?}, confirm_default_branch?}`.
async fn target_set(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let map = object(params)?;
    let target: Target = match map.get("target") {
        Some(t) => serde_json::from_value(t.clone()).map_err(|_| out_of_range("target must be {kind, name?, from?}"))?,
        None => return Err(out_of_range("target is required")),
    };
    if !matches!(target.kind.as_str(), "branch" | "new" | "workspace") {
        return Err(out_of_range("target.kind must be branch, new or workspace"));
    }
    let confirm = match map.get("confirm_default_branch") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(out_of_range("confirm_default_branch must be a boolean")),
    };
    let room = bound_room_mut(adapter)?;
    let answer = room
        .request(Want::Checklist, &RoomClient::SetTarget { target, confirm_default_branch: confirm }, BUDGET)
        .await?;
    let answer = room.scrub(answer).await;
    if let Some(text) = answer.get("refused").and_then(Value::as_str) {
        return Err(RpcError::reason(Reason::TargetRefused, text.to_string()));
    }
    Ok(answer)
}

/// The most cells one `room.budget.propose` edits.
const MAX_EDITS: usize = 64;

/// `room.budget.get`: the budget view (limits, spend, concurrency, `goal_extra`, `revision`, banner).
async fn budget_get(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let _ = object(params)?;
    let room = bound_room_mut(adapter)?;
    let answer = room.request(Want::Budget, &RoomClient::GetBudget, BUDGET).await?;
    refused_or(room.scrub(answer).await)
}

/// `room.budget.propose{edits}`: ask what saving `edits` for every project would do. Writes nothing:
/// the proposal is committed only by `room.decide` with `yes: true`.
async fn budget_propose(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let map = object(params)?;
    let edits: Vec<BudgetEdit> = match map.get("edits") {
        Some(list @ Value::Array(items)) if !items.is_empty() && items.len() <= MAX_EDITS => {
            serde_json::from_value(list.clone()).map_err(|e| out_of_range(format!("edits: {e}")))?
        }
        _ => return Err(out_of_range("edits must be a list of 1 to 64 cells")),
    };
    let room = bound_room_mut(adapter)?;
    let answer = room.request(Want::Proposal, &RoomClient::ProposeBudget { edits }, BUDGET).await?;
    refused_or(room.scrub(answer).await)
}

/// `room.budget.goal{delta}`: ask to raise this goal's limits by `delta` USD (this goal only).
async fn budget_goal(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let map = object(params)?;
    let delta = match map.get("delta").and_then(Value::as_f64) {
        Some(d) if d.is_finite() && d > 0.0 && d <= 1_000_000.0 => d,
        _ => return Err(out_of_range("delta must be a number of USD above 0 and at most 1000000")),
    };
    let room = bound_room_mut(adapter)?;
    let answer = room.request(Want::Proposal, &RoomClient::GoalBudget { delta }, BUDGET).await?;
    refused_or(room.scrub(answer).await)
}

/// `room.decide{id, yes, base_revision}`: answer a proposal. A host MUST send `yes: true` only after
/// its user confirmed (No is the default). Single use: a repeat answers `expired`.
async fn decide(params: Value, adapter: &mut Adapter) -> Result<Value, RpcError> {
    let map = object(params)?;
    let id = match map.get("id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() && id.len() <= 64 => id.to_string(),
        _ => return Err(out_of_range("id must be a proposal id")),
    };
    let yes = match map.get("yes") {
        Some(Value::Bool(b)) => *b,
        _ => return Err(out_of_range("yes must be a boolean")),
    };
    let base_revision = match map.get("base_revision").and_then(Value::as_str) {
        Some(r) if r.len() <= 128 => r.to_string(),
        _ => return Err(out_of_range("base_revision must be the revision the proposal carried")),
    };
    let room = bound_room_mut(adapter)?;
    let answer = room.request(Want::Decided(id.clone()), &RoomClient::Decide { id, yes, base_revision }, BUDGET).await?;
    Ok(room.scrub(answer).await)
}

/// A room that answers with a notice refused the request: its text is the message.
fn refused_or(answer: Value) -> Result<Value, RpcError> {
    match answer.get("refused").and_then(Value::as_str) {
        Some(text) => Err(RpcError::reason(Reason::ProposalRefused, text.to_string())),
        None => Ok(answer),
    }
}

#[cfg(test)]
mod tests {
    use crate::app::runtime::sdk::methods::{features_with, find_with, methods_with, ROUTES};

    #[test]
    fn the_gated_methods_are_not_routed_listed_or_advertised_without_the_gate() {
        for method in ["room.retire", "room.checklist", "room.target.set", "room.budget.get", "room.budget.propose", "room.budget.goal", "room.decide"] {
            assert!(find_with(method, false).is_none(), "{method} is unknown without the gate");
            assert!(find_with(method, true).is_some(), "{method} exists under the gate");
            assert!(!methods_with(false).contains(&method));
            assert!(methods_with(true).contains(&method));
        }
        // Without the gate the table is exactly the shipping one.
        assert_eq!(methods_with(false), ROUTES.iter().map(|r| r.method).collect::<Vec<_>>());
        assert!(!features_with(false).contains(&"presets") && features_with(true).contains(&"presets"));
        assert!(features_with(true).contains(&"checklist") && features_with(true).contains(&"budget") && features_with(true).contains(&"proposals"));
        assert!(!features_with(false).contains(&"budget") && !features_with(false).contains(&"proposals"));
    }
}
