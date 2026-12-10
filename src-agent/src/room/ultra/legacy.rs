//! Moving a legacy secure room into `Ultra · Security` (design §14.2).
//!
//! L = `uuid5("secure-room:" + P)` is the old room's session id, N = `uuid5("ultra:security:" + P)`
//! the new one. The steps are idempotent and ordered (rename, then registry row, then markers), and
//! each checks what already happened, so a crash anywhere is resumed by the next `/ultra`.
//!
//! **Activation.** The migrator and its fixtures run in tests only. Before the release flip the
//! shipping `/security` still owns `secure-room:` rooms, so nothing calls [`migrate`] in real use;
//! R wires it into the coding daemon's `/ultra` handling.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::entry::{self, mark_path};
use super::preset_store::{compact_timestamp, now_rfc3339, take_lock, write_atomic, LOCK_WAIT};

pub const PRESET: &str = "security";
/// The status line the first room shows when an old overlay was set aside.
pub const OVERLAY_WARNING: &str = "Room-only settings from the old secure room were not carried over (models or team edits made in this room). Set models again with /model and choose \"Save for every project?\".";
/// Spoken when the old room is still answering and the user said no or nobody asked.
pub const CLOSE_OLD_ROOM: &str = "Close the old secure room and try /ultra again.";
/// Spoken when the rename fails after its retries.
pub const FILES_IN_USE: &str = "Couldn't move the old room (files in use). Close other koma windows and try /ultra again.";

/// What the migrator needs from the running system. The real host talks to the session registry and
/// the daemon sockets; tests pass fakes.
pub trait LegacyHost {
    /// The registry row of session `id`: its name, when it exists.
    fn registry_name(&self, id: &str) -> Option<String>;
    /// Re-key row `from` to `to` and set its name; the creation time is kept.
    fn rekey(&self, from: &str, to: &str, name: &str) -> Result<(), String>;
    /// The hello `kind` of a daemon answering on `id`'s socket, `None` when nothing answers.
    fn answering_kind(&self, id: &str) -> Option<String>;
    /// `koma daemon kill <id>`.
    fn stop(&self, id: &str);
    /// Whether the owner of `<dir>/session.lock` is alive.
    fn lock_owner_alive(&self, dir: &Path) -> bool {
        crate::model::session_lock::owner_alive(dir)
    }
}

/// A legacy room that still has to move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Legacy {
    pub parent: String,
    pub old: String,
    pub new: String,
}

pub fn legacy_ids(parent: &str) -> (String, String) {
    (crate::room::room_session_id(parent), crate::room::ultra_room_id(parent, PRESET))
}

/// Step 1. A legacy room exists when the registry has row L and `<bucket>/L/room.sqlite` exists and
/// the parent has no `ultra.toml`. A crash after the rename leaves N with its database and no
/// markers: that is also pending.
pub fn detect(host: &dyn LegacyHost, bucket: &Path, parent_dir: &Path, parent: &str) -> Option<Legacy> {
    if mark_path(parent_dir).exists() {
        return None;
    }
    let (old, new) = legacy_ids(parent);
    let l_db = crate::room::room_db_path(&bucket.join(&old));
    let n_db = crate::room::room_db_path(&bucket.join(&new));
    let pending = (host.registry_name(&old).is_some() && l_db.is_file()) || (n_db.is_file() && entry::read_room_meta(&n_db).is_none());
    pending.then(|| Legacy { parent: parent.to_string(), old, new })
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The old room answers and the user has not agreed to stop it: ask (§3.3).
    NeedsStop,
    Moved {
        /// `<N>/room.dropped-<ts>` when an old overlay was set aside: show the warning once.
        dropped_overlay: Option<PathBuf>,
        /// Both L and N existed: N won; tell the user.
        notice: Option<String>,
    },
}

/// Steps 2-6. `stop_confirmed` is the user's yes to stopping a live old daemon. `ts` is
/// `YYYYMMDDTHHMMSS` (UTC); `ultra_dir` is `<data>/ultra`, for the ledger.
pub fn migrate(
    host: &dyn LegacyHost,
    bucket: &Path,
    parent_dir: &Path,
    legacy: &Legacy,
    stop_confirmed: bool,
    ts: &str,
    ultra_dir: Option<&Path>,
) -> Result<Outcome, String> {
    let l_dir = bucket.join(&legacy.old);
    let n_dir = bucket.join(&legacy.new);
    let mut notice = None;

    // Step 2: the old room must not be live.
    if l_dir.exists() {
        if host.answering_kind(&legacy.old).is_some() {
            if !stop_confirmed {
                return Ok(Outcome::NeedsStop);
            }
            host.stop(&legacy.old);
        }
        let started = std::time::Instant::now();
        while host.lock_owner_alive(&l_dir) {
            if started.elapsed() >= Duration::from_secs(10) {
                return Err(CLOSE_OLD_ROOM.into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    // Step 3: rename L to N inside the one bucket. N wins when both exist.
    if l_dir.exists() && n_dir.exists() {
        notice = Some("Both an old and a new Ultra room existed for this chat. The new one was kept.".to_string());
    } else if l_dir.exists() {
        rename_with_retry(&l_dir, &n_dir)?;
    }

    // Step 4: re-key the registry row, keeping its creation time.
    if host.registry_name(&legacy.old).is_some() {
        host.rekey(&legacy.old, &legacy.new, "ultra · Security")?;
    }

    // Step 5: the per-session overlay is moved aside, not deleted.
    let overlay = n_dir.join("room");
    let dropped = if overlay.is_dir() {
        let to = n_dir.join(format!("room.dropped-{ts}"));
        std::fs::rename(&overlay, &to).map_err(|e| format!("setting the old room's settings aside: {e}"))?;
        Some(to)
    } else {
        None
    };

    // Step 6: markers. `ultra_meta` first, so a crash before `ultra.toml` is still pending.
    entry::write_room_meta(&crate::room::room_db_path(&n_dir), PRESET, &legacy.parent)?;
    entry::write_mark(parent_dir, PRESET, &legacy.new)?;
    if let Some(ultra) = ultra_dir {
        record(ultra, &legacy.parent, &legacy.new, dropped.as_deref())?;
    }
    Ok(Outcome::Moved { dropped_overlay: dropped, notice })
}

fn rename_with_retry(from: &Path, to: &Path) -> Result<(), String> {
    let attempts = if cfg!(windows) { 5 } else { 1 };
    for attempt in 0..attempts {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if attempt + 1 < attempts => std::thread::sleep(Duration::from_millis(200 * (attempt as u64 + 1))),
            Err(_) => return Err(FILES_IN_USE.into()),
        }
    }
    Err(FILES_IN_USE.into())
}

/// `<data>/ultra/migrations.toml`: `[legacy.<parent>]` says this parent has been moved.
fn record(ultra: &Path, parent: &str, room: &str, dropped: Option<&Path>) -> Result<(), String> {
    std::fs::create_dir_all(ultra).map_err(|e| e.to_string())?;
    let _lock = take_lock(&ultra.join("store.lock"), LOCK_WAIT).map_err(|e| e.to_string())?;
    let path = ultra.join("migrations.toml");
    let mut doc: toml::Table = std::fs::read_to_string(&path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
    let mut legacy = doc.remove("legacy").and_then(|v| v.try_into::<toml::Table>().ok()).unwrap_or_default();
    let mut entry = toml::Table::new();
    entry.insert("room".into(), room.to_string().into());
    entry.insert("at".into(), now_rfc3339().into());
    if let Some(d) = dropped {
        entry.insert("overlay_kept".into(), d.to_string_lossy().into_owned().into());
    }
    legacy.insert(parent.to_string(), toml::Value::Table(entry));
    doc.insert("legacy".into(), toml::Value::Table(legacy));
    let text = format!("# managed by koma\n{}", toml::to_string(&doc).map_err(|e| e.to_string())?);
    write_atomic(&path, text.as_bytes())
}

/// The timestamp for `room.dropped-<ts>`.
pub fn timestamp() -> String {
    compact_timestamp()
}

/// The real host: the session registry and the daemon commands.
pub struct SystemHost;

impl LegacyHost for SystemHost {
    fn registry_name(&self, id: &str) -> Option<String> {
        crate::model::session_registry::get(id).ok().flatten().map(|r| r.name)
    }

    fn rekey(&self, from: &str, to: &str, name: &str) -> Result<(), String> {
        crate::model::session_registry::rekey(from, to, name).map_err(|e| e.to_string())
    }

    fn answering_kind(&self, id: &str) -> Option<String> {
        crate::app::runtime::daemon_alive(id).then(|| "secure".to_string())
    }

    fn stop(&self, id: &str) {
        crate::app::runtime::stop_daemon_quiet(id);
    }
}

#[cfg(test)]
#[path = "legacy_tests.rs"]
mod tests;
