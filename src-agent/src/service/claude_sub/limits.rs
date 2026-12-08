//! Plan usage windows from `rate_limit_event`, the overage guard, and the small
//! last-known file `~/.koma/plan-limits.json` (no credentials, no identity).
//!
//! The CLI emits `rate_limit_event` once per process or on change, usually after
//! the first `message_stop` of a turn (often after a tool round already detached),
//! so limits are merged into a [`LimitsStore`] that outlives rounds, and the
//! latest value is re-sent at the start of every round.
//!
//! The overage guard only stops LATER requests: the request whose event tripped
//! it has already been served and billed.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::errors::{now_unix, PlanError};
use super::wire::RateLimitInfo;
use super::{PlanLimits, PlanWindow};

/// Utilisation (0.0..=1.0, or a percentage) to a whole percent.
fn pct(util: f64) -> u8 {
    let p = if util <= 1.0 { util * 100.0 } else { util };
    p.round().clamp(0.0, 100.0) as u8
}

fn upsert(limits: &mut PlanLimits, kind: &str, util: Option<f64>, resets_at: Option<i64>, status: Option<&str>) {
    if kind.is_empty() {
        return;
    }
    let slot = match limits.windows.iter_mut().position(|w| w.kind == kind) {
        Some(i) => &mut limits.windows[i],
        None => {
            if limits.windows.len() >= 8 {
                return;
            }
            limits.windows.push(PlanWindow {
                kind: kind.to_string(),
                ..PlanWindow::default()
            });
            let last = limits.windows.len() - 1;
            &mut limits.windows[last]
        }
    };
    if let Some(u) = util {
        slot.pct = pct(u);
    }
    if let Some(t) = resets_at {
        slot.resets_at = t;
    }
    if let Some(s) = status {
        slot.status = s.to_string();
    }
}

/// Merge one `rate_limit_info` into `limits`: each event upserts the windows it
/// names (top level and `unifiedWindows`), and windows past their reset drop.
pub fn merge(limits: &mut PlanLimits, info: &RateLimitInfo, now: i64) {
    if let Some(map) = &info.unified_windows {
        for (kind, w) in map {
            upsert(limits, kind, w.utilization, w.resets_at, w.status.as_deref());
        }
    }
    if let Some(kind) = info.rate_limit_type.as_deref() {
        upsert(
            limits,
            kind,
            info.utilization,
            info.resets_at,
            info.status.as_deref(),
        );
    }
    limits.overage = info.is_using_overage.unwrap_or(false) || info.overage_in_use.unwrap_or(false);
    drop_expired(limits, now);
}

/// Remove windows whose reset time has passed.
pub fn drop_expired(limits: &mut PlanLimits, now: i64) {
    limits
        .windows
        .retain(|w| w.resets_at == 0 || w.resets_at > now);
}

/// The earliest known reset among the windows, for messages.
fn earliest_reset(limits: &PlanLimits) -> Option<i64> {
    limits
        .windows
        .iter()
        .map(|w| w.resets_at)
        .filter(|t| *t > 0)
        .min()
}

/// What one event means for the current request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// Overage in use and not allowed: kill the child, stop.
    StopOverage(PlanError),
    /// `status: "rejected"`.
    Rejected(PlanError),
}

/// Judge one event (after merging) against the overage policy.
pub fn judge(info: &RateLimitInfo, merged: &PlanLimits, allow_overage: bool) -> Verdict {
    if merged.overage && !allow_overage {
        return Verdict::StopOverage(PlanError::Overage {
            resets_at: earliest_reset(merged),
        });
    }
    let rejected = info.status.as_deref() == Some("rejected")
        || info
            .unified_windows
            .iter()
            .flatten()
            .any(|(_, w)| w.status.as_deref() == Some("rejected"));
    if rejected {
        let resets_at = info.resets_at.or_else(|| {
            info.unified_windows
                .iter()
                .flatten()
                .filter(|(_, w)| w.status.as_deref() == Some("rejected"))
                .filter_map(|(_, w)| w.resets_at)
                .min()
        });
        return Verdict::Rejected(PlanError::LimitReached { resets_at });
    }
    Verdict::Ok
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    limits: PlanLimits,
    /// Unix seconds the overage block lasts until; 0 = none.
    #[serde(default)]
    blocked_until: i64,
    /// User opt-in (`koma plan-overage allow`): keep sending Plan requests while
    /// extra usage is in use. Off by default (hard stop).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    allow_overage: bool,
}

/// Process-wide limits state, mirrored to a small file so new daemons start with
/// the last-known readout and an active overage block.
pub struct LimitsStore {
    path: Option<PathBuf>,
    state: Mutex<Persisted>,
    tx: watch::Sender<Option<PlanLimits>>,
    /// mtime of the file as last read or written: a change made by another
    /// process (`koma plan-overage ...`) is picked up on the next check.
    seen: Mutex<Option<std::time::SystemTime>>,
}

/// What the user can do about an overage block (named in the error text).
pub const OVERAGE_HELP: &str = "Run `koma plan-overage clear` to lift this block now, or \
     `koma plan-overage allow` to keep using Plan while extra usage is billed.";

fn mtime(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// How long an overage block lasts when no window reports a reset time.
const DEFAULT_BLOCK_SECS: i64 = 3600;

impl LimitsStore {
    /// A store mirrored at `path` (`None` = memory only, for tests).
    pub fn new(path: Option<PathBuf>) -> Self {
        let mut state: Persisted = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        drop_expired(&mut state.limits, now_unix());
        let initial = (!state.limits.windows.is_empty()).then(|| state.limits.clone());
        let (tx, _rx) = watch::channel(initial);
        let seen = path.as_deref().and_then(mtime);
        Self {
            path,
            state: Mutex::new(state),
            tx,
            seen: Mutex::new(seen),
        }
    }

    /// Re-read the policy fields (block, opt-in) when another process changed
    /// the file. One `stat` per check; the readout in memory is kept.
    fn refresh(&self) {
        let Some(path) = &self.path else { return };
        let now = mtime(path);
        let Ok(mut seen) = self.seen.lock() else { return };
        if *seen == now {
            return;
        }
        *seen = now;
        let disk: Persisted = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Ok(mut s) = self.state.lock() {
            s.blocked_until = disk.blocked_until;
            s.allow_overage = disk.allow_overage;
        }
    }

    /// Lift an active overage block now (the next overage event blocks again).
    pub fn clear_block(&self) {
        self.refresh();
        if let Ok(mut s) = self.state.lock() {
            s.blocked_until = 0;
        }
        self.save();
    }

    /// The active block's end (unix seconds), if any.
    pub fn blocked_until(&self) -> Option<i64> {
        self.refresh();
        let s = self.state.lock().ok()?;
        (s.blocked_until > now_unix()).then_some(s.blocked_until)
    }

    /// `~/.koma/plan-limits.json`.
    pub fn default_path() -> Option<PathBuf> {
        crate::model::store::base_dir()
            .ok()
            .map(|d| d.join("plan-limits.json"))
    }

    /// Persisted opt-in; `true` also lifts an active block.
    pub fn set_allow_overage(&self, allow: bool) {
        self.refresh();
        if let Ok(mut s) = self.state.lock() {
            s.allow_overage = allow;
            if allow {
                s.blocked_until = 0;
            }
        }
        self.save();
    }

    pub fn allow_overage(&self) -> bool {
        self.refresh();
        self.state.lock().map(|s| s.allow_overage).unwrap_or(false)
    }

    /// The latest known readout (expired windows dropped).
    pub fn latest(&self) -> Option<PlanLimits> {
        let mut s = self.state.lock().ok()?;
        drop_expired(&mut s.limits, now_unix());
        (!s.limits.windows.is_empty() || s.limits.overage).then(|| s.limits.clone())
    }

    /// Watch the readout (U4/U6 may subscribe to update sessions between rounds).
    #[allow(dead_code)] // Contract for U4/U5/U8.
    pub fn subscribe(&self) -> watch::Receiver<Option<PlanLimits>> {
        self.tx.subscribe()
    }

    /// The active overage block, if any.
    pub fn blocked(&self) -> Option<PlanError> {
        self.refresh();
        let s = self.state.lock().ok()?;
        if s.allow_overage {
            return None;
        }
        let now = now_unix();
        (s.blocked_until > now).then(|| PlanError::Overage {
            resets_at: Some(s.blocked_until),
        })
    }

    /// Merge one event, publish it, persist, and judge it.
    pub fn apply(&self, info: &RateLimitInfo) -> (PlanLimits, Verdict) {
        let now = now_unix();
        self.refresh();
        let (merged, verdict) = {
            let Ok(mut s) = self.state.lock() else {
                return (PlanLimits::default(), Verdict::Ok);
            };
            merge(&mut s.limits, info, now);
            let allow = s.allow_overage;
            let verdict = judge(info, &s.limits, allow);
            if let Verdict::StopOverage(PlanError::Overage { resets_at }) = &verdict {
                s.blocked_until = resets_at
                    .filter(|t| *t > now)
                    .unwrap_or(now + DEFAULT_BLOCK_SECS);
            }
            (s.limits.clone(), verdict)
        };
        self.tx.send_replace(Some(merged.clone()));
        self.save();
        (merged, verdict)
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(bytes) = self.state.lock().map(|s| serde_json::to_vec(&*s)) else {
            return;
        };
        let Ok(bytes) = bytes else { return };
        let _ = super::session::write_private(path, &bytes);
        if let Ok(mut seen) = self.seen.lock() {
            *seen = mtime(path);
        }
    }
}

/// `koma plan-overage [status|allow|stop|clear]`: the user's way out of (or into)
/// the overage hard stop. Writes `~/.koma/plan-limits.json`; a running daemon
/// picks the change up on its next Plan request. Prints no identity.
pub fn cli(args: &[String]) -> anyhow::Result<()> {
    let store = LimitsStore::new(LimitsStore::default_path());
    let line = run_cli(&store, args.first().map(String::as_str).unwrap_or("status"))?;
    println!("{line}");
    Ok(())
}

/// The CLI verb on a given store (tests use a temp file).
pub fn run_cli(store: &LimitsStore, verb: &str) -> anyhow::Result<String> {
    match verb {
        "allow" => {
            store.set_allow_overage(true);
            Ok("ClaudeAI (Plan): requests continue while extra usage is in use (it is billed). \
                Undo with `koma plan-overage stop`."
                .into())
        }
        "stop" => {
            store.set_allow_overage(false);
            Ok("ClaudeAI (Plan): requests stop when extra usage starts (default).".into())
        }
        "clear" => {
            store.clear_block();
            Ok("ClaudeAI (Plan): overage block lifted. The next extra-usage event stops \
                requests again."
                .into())
        }
        "status" => {
            let policy = if store.allow_overage() {
                "continue on extra usage (`koma plan-overage stop` to restore the hard stop)"
            } else {
                "stop on extra usage (default)"
            };
            let block = match store.blocked_until() {
                Some(t) if !store.allow_overage() => format!(
                    "blocked; lifts {} (`koma plan-overage clear` to lift now)",
                    super::errors::resets_in(t, now_unix())
                ),
                _ => "not blocked".into(),
            };
            Ok(format!("ClaudeAI (Plan) overage: {policy}; {block}."))
        }
        other => anyhow::bail!(
            "unknown plan-overage action '{other}' (use status, allow, stop or clear)"
        ),
    }
}
