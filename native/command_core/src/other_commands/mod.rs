//! Offline native command-state/planning modules (`other_commands`).
//!
//! Each sibling module owns its family-local versioned Rust session API and
//! immutable plan/validation logic. Production runtime activation remains gated
//! separately; nothing here registers a C ABI export or production `CommandId`.

pub mod selected_modes;
