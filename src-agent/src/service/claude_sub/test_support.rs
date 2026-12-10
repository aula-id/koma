//! Test support for loop-level tests (run.rs, the sub-agent engine, one-shots):
//! a [`Registry`] wired to the fake claude (`testdata/fake_claude.py`) and the
//! fake MCP shim, in a private temp dir. No real claude is ever run.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::registry::{Registry, RegistryConfig};
use super::spawn::PromptMode;

pub(crate) const TESTDATA: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/src/service/claude_sub/testdata");

/// Whether `python3` (the fake's interpreter) is available.
pub(crate) fn python_ok() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Registry settings pointing at the fake claude under `dir` (slots, sockets
/// and configs all inside `dir`).
pub(crate) fn fake_config(dir: &Path) -> RegistryConfig {
    let wrapper = dir.join("claude");
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\nexec python3 {TESTDATA}/fake_claude.py \"$@\"\n"),
    )
    .expect("write fake claude wrapper");
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake claude wrapper");
    }
    RegistryConfig {
        run_dir: dir.join("run"),
        slot_dir: dir.join("slots"),
        max_sessions: 2,
        max_subagents: 2,
        idle: Duration::from_secs(600),
        reap_every: Duration::from_secs(3600),
        bin: Some(wrapper),
        shim: (
            PathBuf::from("python3"),
            vec![format!("{TESTDATA}/fake_shim.py")],
        ),
        limits_path: None,
        prompt_mode: PromptMode::Replace,
        thinking_display: true,
    }
}

/// A registry on the fake claude, its children on `handle`. `None` (skip) when
/// python3 is missing.
pub(crate) fn fake_registry(dir: &Path, handle: tokio::runtime::Handle) -> Option<Arc<Registry>> {
    if !python_ok() {
        eprintln!("skipping: python3 not available for the fake claude");
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    Some(Registry::new(fake_config(dir), handle))
}

/// The fake's JSON-lines log in `cwd` (the child's working directory).
pub(crate) fn fake_log(cwd: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(cwd.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}
