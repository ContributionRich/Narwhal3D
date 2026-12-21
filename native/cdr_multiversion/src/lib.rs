//! The bundled helper's CDR v17 writer as a library, for the native host's Print: the
//! same code the `write17` helper command runs, so the same bytes.

#[allow(dead_code)]
#[path = "main.rs"]
mod helper;

pub use helper::{encode_v17, reopen};
