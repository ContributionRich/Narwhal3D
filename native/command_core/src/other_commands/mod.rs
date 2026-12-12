//! Offline native command-state and planning foundations for command families
//! outside the C ABI session engine.
//!
//! Each child module owns its own versioned Rust-only contract (`v1`). None of
//! these modules allocate a production `CommandId`, modify `engine.rs` /
//! `protocol.rs`, or activate host runtime dispatch.

pub mod mode_swaps;
