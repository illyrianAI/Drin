//! Measurement helpers for RAM/CPU work: a peak-tracking global allocator, a serialised measuring
//! guard, RSS readout and deterministic synthetic documents.
//!
//! Linking this crate (even as a dev-dependency) installs the tracking allocator for that binary, so memory
//! tests must live in a test binary that only contains measured tests (counters are process-wide).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // measurement tool: not product code, aborting on a broken setup is right

pub mod data;
pub mod mem;

pub use mem::{measure, rss_bytes, serial, Stats, MB};
