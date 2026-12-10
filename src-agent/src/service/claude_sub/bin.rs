//! The claude binary the transport spawns: located and checked by
//! [`super::detect`], cached for a few minutes so a turn does not pay for
//! `--version` + `auth status` every time. A failed check is not cached.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::detect::{self, DetectError, Detected};

/// How long a successful detect is trusted.
const TTL: Duration = Duration::from_secs(300);

/// A usable binary for spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinInfo {
    pub path: PathBuf,
    pub version: (u32, u32, u32),
}

impl BinInfo {
    pub fn version_string(&self) -> String {
        format!("{}.{}.{}", self.version.0, self.version.1, self.version.2)
    }
}

impl From<&Detected> for BinInfo {
    fn from(d: &Detected) -> Self {
        Self {
            path: d.bin.clone(),
            version: d.version,
        }
    }
}

/// Cache of the last successful detect, keyed by the binary override in force.
#[derive(Default)]
pub struct BinCache {
    slot: Mutex<Option<(Option<PathBuf>, Instant, BinInfo)>>,
}

impl BinCache {
    /// Resolve the binary: `over` (tests / registry config) or the normal lookup,
    /// then the full detect (version + signed-in plan), cached for [`TTL`].
    pub async fn resolve(&self, over: Option<&PathBuf>) -> Result<BinInfo, DetectError> {
        if !crate::service::claude_sub::SUPPORTED {
            return Err(DetectError::Unsupported);
        }
        if let Ok(slot) = self.slot.lock() {
            if let Some((key, at, info)) = slot.as_ref() {
                if key.as_ref() == over && at.elapsed() < TTL {
                    return Ok(info.clone());
                }
            }
        }
        let bin = match over {
            Some(p) => p.clone(),
            None => detect::locate_binary().ok_or(DetectError::NotFound)?,
        };
        let detected = detect::detect_with(&bin).await?;
        let info = BinInfo::from(&detected);
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some((over.cloned(), Instant::now(), info.clone()));
        }
        Ok(info)
    }

    /// Forget the cached result (after an auth failure, so the next call re-checks).
    pub fn invalidate(&self) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = None;
        }
    }
}
