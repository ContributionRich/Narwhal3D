//! Family-local offline command-state foundations.
//!
//! Each sibling module owns one command family's versioned Rust-only session
//! contract. These modules are NOT wired into the catalog, the C ABI or the host
//! runtime: they plan and validate command state so a later, separately qualified
//! activation can consume them. Nothing here mutates a document or allocates a
//! production command ID.

pub mod tube;
