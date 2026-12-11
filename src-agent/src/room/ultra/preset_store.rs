//! `<data>/ultra/presets/<preset>/{models.toml,minions.toml}`: the global team of one preset.
//!
//! Every write goes through one sequence (design §6.2): take the OS lock on
//! `<data>/ultra/store.lock`, re-read the target and compare its sha256 with the revision the
//! user's decision was based on (L12), apply the change and validate it strictly, then write a
//! temp file beside the target and rename it over. The lock file itself is never read or
//! written, only locked, because a Windows lock is mandatory.
//!
//! Readers never take the lock. A reader that finds a file it cannot use keeps the last good
//! registry and tries again at the next poll (see [`super::layer::UserSource`]).

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use super::layer::{models_text, parse_models, ModelsLayer};
use crate::room::registry::user_layer::{
    apply_user_layer, check_model_choice, check_remove, check_revision, check_size, check_user_draft, parse_minions,
    revision_of, StoreFile, UserLayer, UserMinion, Violation,
};
use crate::room::registry::{LaneKind, LaneModel, Registry};

/// How long a commit waits for another writer before it gives up with [`StoreError::Busy`].
pub const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(20);

/// The two files a preset keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Models,
    Minions,
    /// `<data>/ultra/budget.toml`, shared by every preset (see [`super::budget`]).
    Budget,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Models => "models.toml",
            Part::Minions => "minions.toml",
            Part::Budget => "budget.toml",
        }
    }

    fn size_rule(self) -> StoreFile {
        match self {
            Part::Models => StoreFile::Models,
            Part::Minions => StoreFile::Minions,
            Part::Budget => StoreFile::Budget,
        }
    }
}

/// What can go wrong with a read, a check or a commit.
#[derive(Debug, Clone, PartialEq)]
pub enum StoreError {
    /// Another process held the lock for the whole wait.
    Busy,
    /// The file changed after the revision the decision was based on (L12).
    Conflict,
    /// A rule refused the change; the messages are shown to the user. Nothing was written.
    Refused(Vec<String>),
    /// An I/O error. Nothing changed.
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Busy => write!(f, "Another window is saving. Try again in a moment."),
            StoreError::Conflict => write!(f, "The team changed in another window. Review and save again."),
            StoreError::Refused(why) => write!(f, "{}", why.join(" ")),
            StoreError::Io(e) => write!(f, "Couldn't save: {e}. Nothing changed."),
        }
    }
}

impl std::error::Error for StoreError {}

fn refused(v: Vec<Violation>) -> StoreError {
    StoreError::Refused(v.into_iter().map(|v| v.message).collect())
}

/// One edit of the stored team.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    SetModel { avatar: String, lane: LaneKind, choice: LaneModel },
    ClearModel { avatar: String, lane: LaneKind },
    UpsertMinion(UserMinion),
    RemoveMinion { id: String },
    /// Drop the stored models of a minion that was just removed, so they don't linger as warnings.
    ForgetModels { avatar: String },
}

impl Change {
    pub fn file(&self) -> Part {
        match self {
            Change::SetModel { .. } | Change::ClearModel { .. } | Change::ForgetModels { .. } => Part::Models,
            Change::UpsertMinion(_) | Change::RemoveMinion { .. } => Part::Minions,
        }
    }
}

/// A dry-run result: what would change, and the revision it is based on. Committing it needs that
/// revision again, so a proposal that went stale fails with [`StoreError::Conflict`].
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub change: Change,
    pub file: Part,
    pub base_revision: String,
    /// One human line per change.
    pub diff: Vec<String>,
    pub warnings: Vec<String>,
}

/// Both files as they are on disk now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub models: Option<String>,
    pub minions: Option<String>,
    pub models_revision: String,
    pub minions_revision: String,
}

/// `(mtime, len, inode)` of one file: what the 1 s poll compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStamp {
    mtime: Option<SystemTime>,
    len: u64,
    ino: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    models: Option<FileStamp>,
    minions: Option<FileStamp>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let ino = 0;
    Some(FileStamp { mtime: meta.modified().ok(), len: meta.len(), ino })
}

/// The store of one preset.
#[derive(Debug, Clone)]
pub struct PresetStore {
    ultra_dir: PathBuf,
    preset: String,
    lock_wait: Duration,
}

/// `<data>/ultra`.
pub fn ultra_dir() -> Result<PathBuf, String> {
    crate::model::store::base_dir().map(|b| b.join("ultra")).map_err(|e| e.to_string())
}

impl PresetStore {
    /// The store of `preset` under the user's data directory.
    pub fn new(preset: &str) -> Result<Self, String> {
        Ok(Self::at(&ultra_dir()?, preset))
    }

    /// The store of `preset` under `ultra_dir` (`<data>/ultra`).
    pub fn at(ultra_dir: &Path, preset: &str) -> Self {
        Self { ultra_dir: ultra_dir.to_path_buf(), preset: preset.to_string(), lock_wait: LOCK_WAIT }
    }

    pub fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }

    pub fn preset(&self) -> &str {
        &self.preset
    }

    pub fn dir(&self) -> PathBuf {
        self.ultra_dir.join("presets").join(&self.preset)
    }

    pub fn path(&self, file: Part) -> PathBuf {
        match file {
            Part::Budget => self.ultra_dir.join(file.name()),
            _ => self.dir().join(file.name()),
        }
    }

    /// `<data>/ultra`.
    pub fn ultra_root(&self) -> &Path {
        &self.ultra_dir
    }

    pub fn lock_wait(&self) -> Duration {
        self.lock_wait
    }

    /// `(mtime, len, inode)` of `budget.toml`: what the 1 s poll compares for a budget change.
    pub fn budget_stamp(&self) -> Option<FileStamp> {
        file_stamp(&self.path(Part::Budget))
    }

    pub fn lock_path(&self) -> PathBuf {
        self.ultra_dir.join("store.lock")
    }

    pub fn stamp(&self) -> Stamp {
        Stamp { models: file_stamp(&self.path(Part::Models)), minions: file_stamp(&self.path(Part::Minions)) }
    }

    /// The bytes of one file; `None` when it does not exist. Refuses a symlink, a file another
    /// user owns (unix) and, for `models.toml`, a file over 64 KiB (L11).
    pub fn read_bytes(&self, file: Part) -> Result<Option<Vec<u8>>, String> {
        let path = self.path(file);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("reading {}: {e}", path.display())),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!("{} is not a plain file", path.display()));
        }
        check_owner(&meta, &path)?;
        check_size(file.size_rule(), meta.len() as usize)?;
        std::fs::read(&path).map(Some).map_err(|e| format!("reading {}: {e}", path.display()))
    }

    pub fn read_text(&self, file: Part) -> Result<Option<String>, String> {
        match self.read_bytes(file)? {
            None => Ok(None),
            Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| format!("{} is not UTF-8", file.name())),
        }
    }

    /// The revision of one file: sha256 of its bytes, or of nothing when it does not exist.
    pub fn revision(&self, file: Part) -> Result<String, StoreError> {
        let bytes = self.read_bytes(file).map_err(StoreError::Io)?;
        Ok(revision_of(bytes.as_deref().unwrap_or(&[])))
    }

    pub fn read(&self) -> Result<Snapshot, StoreError> {
        let models = self.read_bytes(Part::Models).map_err(StoreError::Io)?;
        let minions = self.read_bytes(Part::Minions).map_err(StoreError::Io)?;
        let text = |b: &Option<Vec<u8>>| b.as_ref().map(|b| String::from_utf8_lossy(b).into_owned());
        Ok(Snapshot {
            models_revision: revision_of(models.as_deref().unwrap_or(&[])),
            minions_revision: revision_of(minions.as_deref().unwrap_or(&[])),
            models: text(&models),
            minions: text(&minions),
        })
    }

    /// A pure dry run: validate `change` against `base` (the preset's own registry) and the
    /// files as they are now, and say what it would do. Writes nothing.
    pub fn check(
        &self,
        base: &Registry,
        change: &Change,
        route_ok: &dyn Fn(&LaneModel) -> Result<(), String>,
    ) -> Result<Proposal, StoreError> {
        let current = self.read_bytes(change.file()).map_err(StoreError::Io)?;
        let planned = self.plan(base, change, current.as_deref(), route_ok)?;
        Ok(Proposal {
            change: change.clone(),
            file: change.file(),
            base_revision: revision_of(current.as_deref().unwrap_or(&[])),
            diff: planned.diff,
            warnings: planned.warnings,
        })
    }

    /// Commit a checked proposal. `base_revision` is the revision the user decided on; it must
    /// still be the file's. Returns the file's new revision.
    pub fn commit(
        &self,
        base: &Registry,
        proposal: &Proposal,
        base_revision: &str,
        route_ok: &dyn Fn(&LaneModel) -> Result<(), String>,
    ) -> Result<String, StoreError> {
        let _lock = take_lock(&self.lock_path(), self.lock_wait)?;
        let file = proposal.file;
        let current = self.read_bytes(file).map_err(StoreError::Io)?;
        check_revision(base_revision, &revision_of(current.as_deref().unwrap_or(&[]))).map_err(|_| StoreError::Conflict)?;
        let planned = self.plan(base, &proposal.change, current.as_deref(), route_ok)?;
        check_size(file.size_rule(), planned.text.len()).map_err(|e| StoreError::Refused(vec![e]))?;
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(|e| StoreError::Io(format!("creating {}: {e}", dir.display())))?;
        sweep_tmp(&dir);
        if let Some(old) = &current {
            // The previous bytes, so a torn in-place write can be put back by hand.
            let _ = std::fs::write(dir.join(format!("{}.bak", file.name())), old);
        }
        write_atomic(&self.path(file), planned.text.as_bytes()).map_err(StoreError::Io)?;
        Ok(revision_of(planned.text.as_bytes()))
    }

    fn plan(
        &self,
        base: &Registry,
        change: &Change,
        current: Option<&[u8]>,
        route_ok: &dyn Fn(&LaneModel) -> Result<(), String>,
    ) -> Result<Planned, StoreError> {
        let mut warnings = Vec::new();
        let text = match current {
            None => None,
            Some(b) => match std::str::from_utf8(b) {
                Ok(t) => Some(t),
                Err(_) => {
                    warnings.push(format!("{} was not UTF-8 and is replaced; the old bytes are kept as {}.bak.", change.file().name(), change.file().name()));
                    None
                }
            },
        };
        match change {
            Change::SetModel { avatar, lane, choice } => {
                let with_team = self.registry_with_minions(base);
                check_model_choice(&with_team, avatar, *lane, choice, route_ok).map_err(|v| refused(vec![v]))?;
                let mut layer = self.models_layer(text, &mut warnings);
                let old = layer.lane(avatar, *lane).cloned();
                layer.set(avatar, *lane, Some(choice.clone()));
                Ok(Planned {
                    diff: vec![format!("{avatar} · {}: {} → {}", lane_name(*lane), label(old.as_ref()), label(Some(choice)))],
                    text: models_text(&self.preset, &layer),
                    warnings,
                })
            }
            Change::ClearModel { avatar, lane } => {
                let with_team = self.registry_with_minions(base);
                // The same existence and lane rules as a set; a reset has no model to route-check.
                check_model_choice(&with_team, avatar, *lane, &LaneModel::default(), &|_| Ok(())).map_err(|v| refused(vec![v]))?;
                let mut layer = self.models_layer(text, &mut warnings);
                let old = layer.lane(avatar, *lane).cloned();
                layer.set(avatar, *lane, None);
                Ok(Planned {
                    diff: vec![format!("{avatar} · {}: {} → session default", lane_name(*lane), label(old.as_ref()))],
                    text: models_text(&self.preset, &layer),
                    warnings,
                })
            }
            Change::ForgetModels { avatar } => {
                let mut layer = self.models_layer(text, &mut warnings);
                layer.set(avatar, LaneKind::Chat, None);
                layer.set(avatar, LaneKind::Work, None);
                Ok(Planned { diff: vec![format!("forget the models of {avatar}")], text: models_text(&self.preset, &layer), warnings })
            }
            Change::UpsertMinion(minion) => {
                let mut layer = self.minions_layer(text, &mut warnings);
                let mut minion = minion.clone();
                let at = layer.minions.iter().position(|m| m.id == minion.id);
                if minion.created.is_empty() {
                    minion.created = at.map(|i| layer.minions[i].created.clone()).filter(|c| !c.is_empty()).unwrap_or_else(now_rfc3339);
                }
                let verb = if at.is_some() { "edit" } else { "add" };
                let id = minion.id.clone();
                match at {
                    Some(i) => layer.minions[i] = minion,
                    None => layer.minions.push(minion),
                }
                check_user_draft(base, &layer).map_err(refused)?;
                Ok(Planned { diff: vec![format!("{verb} {id}")], text: minions_text(&self.preset, &layer), warnings })
            }
            Change::RemoveMinion { id } => {
                let mut layer = self.minions_layer(text, &mut warnings);
                check_remove(base, &layer, id).map_err(|v| refused(vec![v]))?;
                layer.minions.retain(|m| m.id != *id);
                Ok(Planned { diff: vec![format!("remove {id}")], text: minions_text(&self.preset, &layer), warnings })
            }
        }
    }

    /// An unreadable existing file is replaced, with a warning; its bytes are kept in `.bak`.
    fn models_layer(&self, text: Option<&str>, warnings: &mut Vec<String>) -> ModelsLayer {
        let Some(text) = text else { return ModelsLayer::default() };
        match parse_models(&self.preset, text) {
            Ok((layer, mut skipped)) => {
                warnings.append(&mut skipped);
                layer
            }
            Err(e) => {
                warnings.push(format!("{e}. It is replaced; the old bytes are kept as models.toml.bak."));
                ModelsLayer::default()
            }
        }
    }

    fn minions_layer(&self, text: Option<&str>, warnings: &mut Vec<String>) -> UserLayer {
        let Some(text) = text else { return UserLayer::default() };
        match parse_minions(&self.preset, text) {
            Ok(layer) => layer,
            Err(e) => {
                warnings.push(format!("{e}. It is replaced; the old bytes are kept as minions.toml.bak."));
                UserLayer::default()
            }
        }
    }

    /// `base` with the stored minions, so a model can be set for a lane the user added.
    fn registry_with_minions(&self, base: &Registry) -> Registry {
        let layer = match self.read_text(Part::Minions) {
            Ok(Some(text)) => parse_minions(&self.preset, &text).unwrap_or_default(),
            _ => UserLayer::default(),
        };
        apply_user_layer(base, &layer).0
    }
}

struct Planned {
    diff: Vec<String>,
    text: String,
    warnings: Vec<String>,
}

fn lane_name(lane: LaneKind) -> &'static str {
    match lane {
        LaneKind::Chat => "chat",
        LaneKind::Work => "work",
    }
}

fn label(model: Option<&LaneModel>) -> String {
    match model {
        None => "session default".into(),
        Some(m) => {
            let mut parts = vec![m.model.clone().unwrap_or_else(|| "session model".into())];
            if let Some(p) = m.provider.as_deref().filter(|p| !p.is_empty()) {
                parts.push(format!("on {p}"));
            }
            if let Some(e) = m.effort.as_deref().filter(|e| !e.is_empty()) {
                parts.push(e.to_string());
            }
            parts.join(" ")
        }
    }
}

/// The canonical `minions.toml`.
pub fn minions_text(preset_id: &str, layer: &UserLayer) -> String {
    let mut list = Vec::new();
    for m in &layer.minions {
        let mut t = toml::Table::new();
        t.insert("id".into(), m.id.clone().into());
        t.insert("kind".into(), m.kind.clone().into());
        for (key, value) in [("display", &m.display), ("alias", &m.alias), ("focus", &m.focus), ("brief", &m.brief)] {
            if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
                t.insert(key.into(), v.to_string().into());
            }
        }
        for (key, value) in [("tools", &m.tools), ("shelf", &m.shelf)] {
            if let Some(v) = value {
                t.insert(key.into(), toml::Value::Array(v.iter().map(|s| s.clone().into()).collect()));
            }
        }
        if !m.created.is_empty() {
            t.insert("created".into(), m.created.clone().into());
        }
        list.push(toml::Value::Table(t));
    }
    let mut body = toml::Table::new();
    if !list.is_empty() {
        body.insert("minion".into(), toml::Value::Array(list));
    }
    format!("{}{}", super::layer::header(preset_id, "/minion"), toml::to_string(&body).unwrap_or_default())
}

// ---- lock -----------------------------------------------------------------------------------

/// Held while a commit runs; dropping it releases the lock.
#[derive(Debug)]
pub struct StoreLock {
    _file: File,
}

/// Take the exclusive lock on `path`, polling for up to `wait`. The file is created owner-only and
/// never removed, so every writer locks the same inode. Its content is never read or written.
pub fn take_lock(path: &Path, wait: Duration) -> Result<StoreLock, StoreError> {
    let open = || -> std::io::Result<File> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.is_file() {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the lock path is not a plain file"));
            }
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        options.open(path)
    };
    let file = open().map_err(|e| StoreError::Io(format!("opening the store lock: {e}")))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(StoreLock { _file: file }),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => std::thread::sleep(LOCK_POLL),
            Err(TryLockError::WouldBlock) => return Err(StoreError::Busy),
            Err(TryLockError::Error(e)) => return Err(StoreError::Io(format!("locking the store: {e}"))),
        }
    }
}

// ---- write ----------------------------------------------------------------------------------

static NONCE: AtomicU64 = AtomicU64::new(0);

/// Temp files a crashed writer left: removed by the next lock holder.
pub(super) fn sweep_tmp(dir: &Path) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if (name.starts_with("models.toml.tmp-") || name.starts_with("minions.toml.tmp-") || name.starts_with("budget.toml.tmp-")) && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Write `bytes` to a temp file beside `path`, fsync it, and rename it over `path`. On Windows the
/// rename is tried first, five times with backoff (Rust's rename replaces an existing file there);
/// only if every try fails is the file written in place and its hash verified.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("the store file has no folder")?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{name}.tmp-{}-{nonce}", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    file.write_all(bytes).and_then(|()| file.sync_all()).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("writing {}: {e}", tmp.display())
    })?;
    drop(file);
    let mut last = None;
    for attempt in 0..5u64 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => {
                sync_dir(dir);
                return Ok(());
            }
            Err(e) => {
                last = Some(e);
                if !cfg!(windows) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40 * (attempt + 1)));
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    let err = last.map(|e| e.to_string()).unwrap_or_default();
    if cfg!(windows) {
        return write_in_place(path, bytes);
    }
    Err(format!("replacing {}: {err}", path.display()))
}

/// The Windows fallback: write over the file, then read it back and compare hashes. Not
/// crash-atomic; readers keep the last good registry over a torn file and `.bak` restores it.
pub fn write_in_place(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))?;
    let back = std::fs::read(path).map_err(|e| format!("verifying {}: {e}", path.display()))?;
    if revision_of(&back) != revision_of(bytes) {
        return Err(format!("{} did not hold what was written", path.display()));
    }
    Ok(())
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

#[cfg(unix)]
fn check_owner(meta: &std::fs::Metadata, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let running_as = unsafe { libc::geteuid() };
    let home = dirs::home_dir().and_then(|h| std::fs::metadata(h).ok()).map(|m| m.uid());
    if meta.uid() == running_as || Some(meta.uid()) == home {
        Ok(())
    } else {
        Err(format!("{} is not owned by the current user", path.display()))
    }
}

#[cfg(not(unix))]
fn check_owner(_meta: &std::fs::Metadata, _path: &Path) -> Result<(), String> {
    Ok(())
}

// ---- time -----------------------------------------------------------------------------------

fn civil(secs: u64) -> (i64, i64, i64, u64, u64, u64) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `2026-12-09T10:00:00Z`.
pub fn now_rfc3339() -> String {
    let (y, m, d, h, mi, s) = civil(now_secs());
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// `20261209T100000Z`: a timestamp for file names (no colon, valid on Windows).
pub fn compact_timestamp() -> String {
    let (y, m, d, h, mi, s) = civil(now_secs());
    format!("{y:04}{m:02}{d:02}T{h:02}{mi:02}{s:02}Z")
}
