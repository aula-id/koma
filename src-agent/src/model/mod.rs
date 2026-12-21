//! Domain model for the agent: sessions, conversations, settings, and storage.
//!
//! Module map:
//! - `agent_def`    — agent definitions (frontmatter `.md`): load / merge / persist.
//! - `attachment`   — image-attachment ingest core (copy into images/, mime sniff).
//! - `conversation` — in-memory chat history + compaction helpers.
//! - `session`      — a single named session (id, path, settings, conversation).
//! - `settings`     — per-session `Settings` persisted to `settings.json`.
//! - `store`        — filesystem session registry (list / create / rename).
//! - `session_registry` — SQLite index of sessions keyed by working-dir hash.
//! - `memory`       — reads the optional `MEMORY.md` from a session directory.
//! - `msglog`       — per-session append-only SQLite log of every chat message.

pub mod agent_def;
pub mod app_config;
pub mod attachment;
pub mod context_window;
pub mod conversation;
pub mod ext_workspace;
pub mod help_knowledge;
/// `/etc/koma/gui.conf`, read by the GUI and by `koma doctor` on Linux.
#[cfg(any(feature = "gui", target_os = "linux", test))]
pub mod linux_window;
pub mod memory;
pub mod msglog;
pub mod notifications;
/// Windows-only process liveness/termination helpers (phase B2), shared by
/// `session_lock` and `app::runtime::manage`. Absent on unix (which uses `kill(2)`).
#[cfg(windows)]
pub mod proc_win;
/// Usage-card memory and token folding. Production callers are the GUI
/// (`feature = "gui"`). Headless `koma` does not link this module.
#[cfg(any(feature = "gui", test))]
pub mod procmem;
pub mod screenshot_catalog;
pub mod sdlc;
pub(crate) mod secret_box;
/// Process and host memory readings for the linker scan budget.
#[cfg(feature = "linker")]
pub mod selfmem;
pub mod session;
pub mod session_lock;
pub mod session_registry;
pub mod settings;
pub mod skill;
pub(crate) mod slash;
pub mod store;
pub mod usage;
pub mod web_search;
#[cfg(windows)]
pub(crate) mod win_acl;
