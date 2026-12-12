//! Session families that are not yet part of the production command catalog.
//!
//! Each submodule is a self-contained, offline, versioned Rust contract
//! (`v1`) with its own typed plan/admission logic. Nothing here allocates a
//! production command ID, sets an executor, or claims host dispatch; see the
//! module rustdoc of each family for its activation boundary.

pub mod planarsrf;
