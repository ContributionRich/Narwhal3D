//! The portable-math override helpers live in `src/portable_fixtures.rs` (compiled
//! into the crate's own unit tests too); integration tests share that one file.
#[path = "../../src/portable_fixtures.rs"]
mod fixtures;
#[allow(unused_imports)]
pub use fixtures::*;
