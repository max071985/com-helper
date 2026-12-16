//! Core of COM Board Diff: the script language and its runner, the log diff engine,
//! serial port I/O, workflow storage and the GitHub Releases updater.
//!
//! Everything here is UI-free and deterministic where it can be (the runner takes an
//! injectable clock), so the behaviour is pinned by the golden specs in `tests/golden`,
//! which were produced by the original Python implementation.

pub mod conditions;
pub mod diff;
pub mod workflow;
pub mod pyjson;
pub mod pyregex;
pub mod pytext;
pub mod seqmatch;
pub mod updater;
pub mod autobaud;
pub mod serial;
pub mod session;
pub mod dto;
pub mod demo;

pub use session::{ReevalJob, ReevalOutcome, Session};
