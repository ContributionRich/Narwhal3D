//! Fail-closed C ABI for the shared recent-files (MRU) contract (#519).
//!
//! Delegates all MRU storage, lexical path normalization, de-duplication, existence
//! filtering, tolerant loading, and atomic saving to `narwhal_startup::recent_files`,
//! the same module used directly by `native/welcome`.

use crate::{MAX_OUTPUT_CAPACITY, MIN_OUTPUT_CAPACITY, contain, error, wire};
use narwhal_startup::recent_files::{DEFAULT_STORAGE_LIMIT, RecentFiles};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const MAX_RECENT_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_LIMIT: usize = 1000;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Add {
        store: String,
        path: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    Items {
        store: String,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        include_missing: Option<bool>,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Added { path: String },
    Items { items: Vec<String> },
}

#[derive(Serialize)]
struct Success {
    status: &'static str,
    #[serde(flatten)]
    reply: Reply,
}

fn resolve_limit(limit: Option<usize>) -> Result<usize, &'static str> {
    let value = limit.unwrap_or(DEFAULT_STORAGE_LIMIT);
    if value == 0 || value > MAX_LIMIT {
        Err("invalid_limit")
    } else {
        Ok(value)
    }
}

fn dispatch(input: &[u8]) -> Vec<u8> {
    let text = match std::str::from_utf8(input) {
        Ok(s) => s,
        Err(_) => return error("invalid_utf8"),
    };
    if let Err(code) = wire::preflight(text) {
        return error(code);
    }
    let request: Request = match serde_json::from_str(text) {
        Ok(req) => req,
        Err(err) => return error(wire::error_code(&err)),
    };
    let reply = match request {
        Request::Add { store, path, limit } => {
            if store.is_empty() {
                return error("invalid_store");
            }
            if path.is_empty() {
                return error("invalid_path");
            }
            let limit = match resolve_limit(limit) {
                Ok(n) => n,
                Err(code) => return error(code),
            };
            let mut mru = RecentFiles::new(&store, limit);
            mru.load();
            let normalized = match mru.add(Path::new(&path)) {
                Ok(p) => p,
                Err(_) => return error("io_error"),
            };
            if mru.save().is_err() {
                return error("io_error");
            }
            Reply::Added { path: normalized }
        }
        Request::Items {
            store,
            limit,
            include_missing,
        } => {
            if store.is_empty() {
                return error("invalid_store");
            }
            let limit = match resolve_limit(limit) {
                Ok(n) => n,
                Err(code) => return error(code),
            };
            let mut mru = RecentFiles::new(&store, limit);
            mru.load();
            let items = if include_missing.unwrap_or(false) {
                mru.all_items().to_vec()
            } else {
                mru.existing_items()
            };
            Reply::Items { items }
        }
    };
    serde_json::to_vec(&Success {
        status: "ok",
        reply,
    })
    .expect("closed recent-files reply schema serializes infallibly to Vec")
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_recent_files_abi() -> u32 {
    1
}

/// Submit one UTF-8 JSON recent-files request; no NUL terminator is read or written.
///
/// Follows the same descriptor validation, minimum-capacity, and overlap contract as
/// `narwhal_session_json`:
/// * `-1` if `output` is null or `capacity > MAX_OUTPUT_CAPACITY` (no dereference).
/// * `>= 0`: bytes written, or required length (`> capacity`) with NO copy.
/// * `capacity < MIN_OUTPUT_CAPACITY` (4096): never executes the request; returns
///   `output_too_small` JSON if it fits, otherwise its required length.
/// * Input and output buffers may overlap because parsing owns all request strings
///   before the final copy into `output`.
///
/// # Safety
/// Non-null `input` must address `length` readable bytes and `output` must address
/// `capacity` writable bytes for the duration of the call. The caller must prevent
/// concurrent access to these buffers. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_recent_files_json(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if output.is_null() || capacity > MAX_OUTPUT_CAPACITY {
        return -1;
    }
    let bytes = contain(|| {
        if capacity < MIN_OUTPUT_CAPACITY {
            return error("output_too_small");
        }
        if input.is_null() {
            return error("null_input");
        }
        if length > MAX_RECENT_REQUEST_BYTES {
            return error("request_too_large");
        }
        // SAFETY: caller contract plus descriptor bounds checked above.
        let slice = unsafe { std::slice::from_raw_parts(input, length) };
        dispatch(slice)
    });
    let required = bytes.len();
    if required <= capacity {
        // SAFETY: output contract; input borrow ended and `bytes` is an owned Vec.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, required);
        }
    }
    required as isize
}
