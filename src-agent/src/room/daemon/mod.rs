//! Bridging the room to the live daemon: the real model and tool seams, and
//! the room daemon kind (`koma --daemon --kind ultra`).

pub mod assemble;
pub mod builtins;
pub mod fallback;
mod lane_state;
mod skill_book;
pub mod model_client;
pub mod models;
mod run;
mod selftest;
mod serve;
pub mod stage;
pub mod wipe;

#[cfg(test)]
#[path = "host_test.rs"]
mod host_test;
#[cfg(test)]
#[path = "wire_test.rs"]
mod wire_test;

#[allow(unused_imports)]
pub use assemble::{RoomSession, TICK_MS};
#[allow(unused_imports)]
pub use builtins::CtxBuiltins;
#[allow(unused_imports)]
pub use model_client::ProviderModelClient;
pub use run::run_ultra_daemon;
