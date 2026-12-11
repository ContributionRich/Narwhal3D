//! C ABI 1 for Object Properties value and multi-selection aggregate model (#524).
//!
//! Exports:
//! - `narwhal_ui_object_properties_abi`
//! - `narwhal_ui_object_properties_call`
//!
//! Status codes:
//! - 0: OK
//! - 1: invalid descriptor / pointer / alignment / overlap / UTF-8 / JSON / op / bound
//! - 3: output buffer too short (`*out_len` receives required byte count)

use crate::object_properties::{
    aggregate_capabilities, aggregate_selection, aggregate_values, all_capabilities_json,
    capability_for_field, schema_json, validate_object_properties,
};
use serde_json::{json, Map, Value};

pub const STATUS_OK: u32 = 0;
pub const STATUS_INVALID: u32 = 1;
pub const STATUS_SHORT: u32 = 3;

pub const OP_SCHEMA: u32 = 0;
pub const OP_VALIDATE: u32 = 1;
pub const OP_CAPABILITY: u32 = 2;
pub const OP_AGGREGATE_VALUES: u32 = 3;
pub const OP_AGGREGATE: u32 = 4;
pub const OP_AGGREGATE_CAPABILITIES: u32 = 5;

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn dispatch(op: u32, input_bytes: &[u8]) -> Result<Vec<u8>, u32> {
    let response: Value = match op {
        OP_SCHEMA => {
            if !input_bytes.is_empty() {
                let text = std::str::from_utf8(input_bytes).map_err(|_| STATUS_INVALID)?;
                let parsed: Value = serde_json::from_str(text).map_err(|_| STATUS_INVALID)?;
                if !parsed.is_object() {
                    return Err(STATUS_INVALID);
                }
            }
            schema_json()
        }
        OP_VALIDATE => {
            let text = std::str::from_utf8(input_bytes).map_err(|_| STATUS_INVALID)?;
            let parsed: Value = serde_json::from_str(text).map_err(|_| STATUS_INVALID)?;
            let Some(obj) = parsed.as_object() else {
                return Err(STATUS_INVALID);
            };
            match validate_object_properties(obj) {
                Ok(()) => json!({"ok": true}),
                Err(msg) => json!({"ok": false, "error": msg}),
            }
        }
        OP_CAPABILITY => {
            let text = std::str::from_utf8(input_bytes).map_err(|_| STATUS_INVALID)?;
            let parsed: Value = serde_json::from_str(text).map_err(|_| STATUS_INVALID)?;
            let Some(obj) = parsed.as_object() else {
                return Err(STATUS_INVALID);
            };
            match obj.get("field") {
                None | Some(Value::Null) => {
                    json!({"ok": true, "capabilities": Value::Object(all_capabilities_json())})
                }
                Some(Value::String(name)) => match capability_for_field(name) {
                    Ok(cap) => json!({
                        "ok": true,
                        "available": cap.available,
                        "persistent": cap.persistent,
                        "reason": cap.reason,
                    }),
                    Err(missing) => json!({"ok": false, "key_error": missing}),
                },
                Some(_) => return Err(STATUS_INVALID),
            }
        }
        OP_AGGREGATE_VALUES => {
            let text = std::str::from_utf8(input_bytes).map_err(|_| STATUS_INVALID)?;
            let parsed: Value = serde_json::from_str(text).map_err(|_| STATUS_INVALID)?;
            let Some(arr) = parsed.get("values").and_then(Value::as_array) else {
                return Err(STATUS_INVALID);
            };
            aggregate_values(arr).to_json()
        }
        OP_AGGREGATE => {
            let text = std::str::from_utf8(input_bytes).map_err(|_| STATUS_INVALID)?;
            let parsed: Value = serde_json::from_str(text).map_err(|_| STATUS_INVALID)?;
            let Some(arr) = parsed.get("selection").and_then(Value::as_array) else {
                return Err(STATUS_INVALID);
            };
            let mut objects: Vec<Map<String, Value>> = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(obj) = item.as_object() else {
                    return Err(STATUS_INVALID);
                };
                objects.push(obj.clone());
            }
            match aggregate_selection(&objects) {
                Ok(rows) => json!({"ok": true, "rows": Value::Object(rows)}),
                Err(msg) => json!({"ok": false, "error": msg}),
            }
        }
        OP_AGGREGATE_CAPABILITIES => {
            let text = std::str::from_utf8(input_bytes).map_err(|_| STATUS_INVALID)?;
            let parsed: Value = serde_json::from_str(text).map_err(|_| STATUS_INVALID)?;
            let Some(obj) = parsed.as_object() else {
                return Err(STATUS_INVALID);
            };
            let count = if let Some(n) = obj.get("selection_len").and_then(Value::as_u64) {
                usize::try_from(n).map_err(|_| STATUS_INVALID)?
            } else if let Some(arr) = obj.get("selection").and_then(Value::as_array) {
                arr.len()
            } else {
                return Err(STATUS_INVALID);
            };
            json!({"ok": true, "capabilities": Value::Object(aggregate_capabilities(count))})
        }
        _ => return Err(STATUS_INVALID),
    };

    let bytes = serde_json::to_vec(&response).map_err(|_| STATUS_INVALID)?;
    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(STATUS_INVALID);
    }
    Ok(bytes)
}

#[no_mangle]
pub extern "C" fn narwhal_ui_object_properties_abi() -> u32 {
    1
}

/// Dispatch an Object Properties operation with UTF-8 JSON input and output buffers.
///
/// # Safety
/// - `out_len` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `input_len`, `input` must be readable for `input_len` initialized bytes.
/// - For nonzero `out_capacity`, `out_json` must be writable for `out_capacity` bytes
///   (may be uninitialized).
/// - Output buffers must not overlap each other or `input`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_object_properties_call(
    op: u32,
    input: *const u8,
    input_len: usize,
    out_json: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> u32 {
    if input_len > MAX_INPUT_BYTES
        || out_capacity > MAX_OUTPUT_BYTES
        || out_len.is_null()
        || !raw_span_is_valid(out_len, 1)
        || !raw_span_is_valid(input, input_len)
        || !raw_span_is_valid(out_json, out_capacity)
    {
        return STATUS_INVALID;
    }

    let (Some(r_in), Some(r_out), Some(r_len)) = (
        byte_range(input, input_len),
        byte_range(out_json, out_capacity),
        byte_range(out_len, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) || ranges_overlap(r_in, r_len) || ranges_overlap(r_out, r_len) {
        return STATUS_INVALID;
    }

    let input_slice = if input_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(input, input_len)
    };

    let bytes = match dispatch(op, input_slice) {
        Ok(b) => b,
        Err(code) => return code,
    };

    std::ptr::write(out_len, bytes.len());
    if bytes.len() > out_capacity {
        return STATUS_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_json, bytes.len());
    }
    STATUS_OK
}
