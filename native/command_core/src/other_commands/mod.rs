//! Offline V1 command-family session modules local to `command_core`.
//!
//! Each module here provides a bounded, pure-Rust, versioned admission/planning
//! foundation (`v1::Session`). Production runtime activation and Python
//! retirement remain explicitly gated until host integration is qualified.

pub mod history_commands;
