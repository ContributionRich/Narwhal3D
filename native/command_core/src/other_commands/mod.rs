//! #other_commands
//!!
//!! Sibling modules for commands beyond the core catalog.
//!!
//! ## V1
//!
//!! Module-private SrfPt V1 session and versioned API types.
//!!
//!! These are Rust-only APIs not exported to the C ABI or host.

//! Re-exported V1 types from `srfpt`, accessible as `other_commands::v1::...`.
pub use crate::other_commands::srfpt::{
    InputV1, EventV1, StepV1, ErrorV1, OutcomeV1, PlanV1,
    ServiceRequestV1, ServiceReplyV1, Session,
};

mod srfpt;

/// Version-1 SrfPt session types, accessible as `other_commands::v1::...`.
///
/// This module re-exports the types from `srfpt` so callers can write
pub mod v1 {
    /// Re-exported session type.
    pub use crate::other_commands::srfpt::Session;
    /// Re-exported input type.
    pub use crate::other_commands::srfpt::InputV1;
    /// Re-exported event type.
    pub use crate::other_commands::srfpt::EventV1;
    /// Re-exported step type.
    pub use crate::other_commands::srfpt::StepV1;
    /// Re-exported error type.
    pub use crate::other_commands::srfpt::ErrorV1;
    /// Re-exported outcome type.
    pub use crate::other_commands::srfpt::OutcomeV1;
    /// Re-exported plan type.
    pub use crate::other_commands::srfpt::PlanV1;
    /// Re-exported service request type.
    pub use crate::other_commands::srfpt::ServiceRequestV1;
    /// Re-exported service reply type.
    pub use crate::other_commands::srfpt::ServiceReplyV1;
}