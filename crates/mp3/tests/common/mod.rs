//! What the tests and the examples share.
#![allow(dead_code)]

pub mod compare;
pub mod ffmpeg;
pub mod frames;
pub mod signal;
pub mod writer;

/// One of how many samples is in the references of `tests/data`.
pub const STEP: usize = 37;
