//! Offline native command-state/planning modules.
//!
//! Each sibling owns its family-local versioned Rust session namespace.
//! No root facade or production CommandId is registered here. `mode_plan` is the one
//! activated route: `nc_mode_plan` drives `mode_swaps` and `selected_modes` (#729, #730).
//! Every other module still requires separately qualified host integration.
pub mod edgesrf;
pub mod history_commands;
pub mod mode_plan;
pub mod mode_swaps;
pub mod planarsrf;
pub mod plane;
pub mod selected_modes;
pub mod srfpt;
pub mod tube;
