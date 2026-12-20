//! Host-neutral Smart Patch UI layer.
//!
//! The application's own UI layer renders the popup chrome and sends
//! [`controller::Command`] values; this crate owns the popup state machine,
//! settings persistence and the latest-only preview worker.  It has no
//! windowing, GPU or egui dependency of its own.

pub mod controller;
pub mod persist;
pub mod preview;
