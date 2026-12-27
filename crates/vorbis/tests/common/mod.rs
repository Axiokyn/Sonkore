//! What the tests and the examples share.
#![allow(dead_code)]

pub mod compare;
pub mod ffmpeg;
pub mod ogg;
pub mod signal;
pub mod writer;

/// One of how many samples is in the references of `tests/data`.
pub const STEP: usize = 37;

/// The random streams that have a reference there, and how many packets with
/// sound each one has.
pub const SEEDS: std::ops::Range<u64> = 0..24;
pub const PACKETS: usize = 8;
