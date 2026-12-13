//! Offline native command-state/planning modules.
//!
//! Each sibling owns its family-local versioned Rust session namespace.
//! No root facade, production CommandId or C ABI route is registered here.
//! Production activation requires separately qualified host integration.
pub mod edgesrf;
pub mod mode_swaps;
pub mod plane;
pub mod planarsrf;
pub mod selected_modes;
pub mod srfpt;
