//! Offline native command-state/planning modules (`other_commands`).
//!
//! Each sibling module owns its family-local versioned Rust session API under
//! its own namespace (for SrfPt: `other_commands::srfpt::v1`). No root `v1`
//! facade is exported here, so sibling foundations cannot collide. Production
//! runtime activation remains gated separately; nothing here registers a C
//! ABI export or production `CommandId`.

pub mod srfpt;
