//! The queue's dispatch half. The security room's review queue and report
//! hand-over live in its policy; this keeps the old path.

#[allow(unused_imports)]
pub(super) use crate::room::policy::security::dispatch::{report_dispatch, review_queue};

#[cfg(test)]
#[path = "parity_dispatch_tests.rs"]
mod parity_dispatch_tests;
