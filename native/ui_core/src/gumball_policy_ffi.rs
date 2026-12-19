//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Stateless UTF-8 JSON C ABI 1 for Gumball policy (#381).
//!
//! Exports:
//! - `narwhal_ui_gumball_policy_abi` -> `1`
//! - `narwhal_ui_gumball_policy_eval` -> stateless two-pass JSON evaluation
//!
//! Operations (`op`):
//! - `0`: static tables (`implemented_modes`, `extrude_modes`, `alignments`,
//!   `numeric_prompts`, `copyable_kinds`, `menu_entries`, `menu_keys`,
//!   `snappy_modes`, `tooltips`, `alt_hold_ms`, `double_click_seconds`).
//! - `1`: mode query (`{"mode", "kind"?}`) -> `{"implemented", "not_implemented_message", "snappy_applies"}`.
//! - `2`: numeric query (`{"mode", "axis"?}`) -> `{"kind", "prompt", "not_available_message"}`.
//! - `3`: alignment query (`{"name"?, "reason"?}`) -> `{"canonical", "implemented", "not_implemented_message"}`.
//! - `4`: copy availability (`{"kind"}`) -> `{"available", "not_available_message"}`.
//! - `5`: toggle copy (`{"was_on"}`) -> `{"copy_on"}`.
//! - `6`: alt release ends copy (`{"held_ms"?, "hold_ms"?}`) -> `{"ends_copy"}`.
//! - `7`: relocate math (`{"action": "origin"|"offset"|"is_relocated"|"drag_delta", ...}`).
//! - `8`: menu query (`{"key"}`) -> `{"entry", "implemented", "not_implemented_message"}`.
//! - `9`: menu rows (`{"enabled", "snappy", "alignment", "drag_strength", "is_relocated", "autoreset", "rotate_view_around"}`) -> `{"rows"}`.
//! - `10`: menu action plan (`{"key", "is_relocated"?}`).
//! - `11`: tooltip (`{"kind"}`) -> `{"lines"}`.
//! - `12`: drag label (`{"kind", "axis"?, "amount"}`) -> `{"label"}`.
//! - `13`: double-click step (`{"last_time", "last_key"?, "key"?, "now", "window_seconds"?}`).
//! - `14`: relocate messages (`{"step": "begin"|"commit", ...}`).
//!
//! Status codes:
//! - `0`: OK (`*required_out == written_bytes`)
//! - `1`: bad descriptor / null or unaligned pointer / overlap / unknown op / input or capacity exceeds `MAX_BYTES` (nothing written)
//! - `2`: invalid UTF-8 or JSON schema
//! - `3`: output buffer too short (`*required_out` set to needed length)

use crate::gumball_policy::{
    alignment_is_implemented, alignment_not_implemented_message, alt_release_ends_copy,
    canonical_alignment, copy_is_available, copy_not_available_message, double_click_step,
    drag_label, is_relocated, menu_action_plan, menu_entry, menu_is_implemented,
    menu_not_implemented_message, menu_rows, mode_is_implemented, mode_not_implemented_message,
    numeric_kind, numeric_not_available_message, numeric_prompt, relocate_begin_prompt,
    relocate_commit_message, relocate_drag_delta, relocate_offset, relocated_origin,
    snappy_applies, tables_json, toggle_copy, tooltip, MenuRowState, ALT_HOLD_MS,
    DOUBLE_CLICK_SECONDS,
};
use serde_json::{json, Map, Value};
use std::mem::{align_of, size_of};

pub const OP_TABLES: u32 = 0;
pub const OP_MODE_QUERY: u32 = 1;
pub const OP_NUMERIC_QUERY: u32 = 2;
pub const OP_ALIGNMENT_QUERY: u32 = 3;
pub const OP_COPY_AVAILABILITY: u32 = 4;
pub const OP_TOGGLE_COPY: u32 = 5;
pub const OP_ALT_RELEASE_ENDS_COPY: u32 = 6;
pub const OP_RELOCATE_MATH: u32 = 7;
pub const OP_MENU_QUERY: u32 = 8;
pub const OP_MENU_ROWS: u32 = 9;
pub const OP_MENU_ACTION: u32 = 10;
pub const OP_TOOLTIP: u32 = 11;
pub const OP_DRAG_LABEL: u32 = 12;
pub const OP_DOUBLE_CLICK_STEP: u32 = 13;
pub const OP_RELOCATE_MESSAGE: u32 = 14;

pub const MAX_BYTES: usize = 1024 * 1024;

pub const STATUS_OK: u32 = 0;
pub const STATUS_BAD_ARG: u32 = 1;
pub const STATUS_BAD_SCHEMA: u32 = 2;
pub const STATUS_SHORT: u32 = 3;

#[inline]
fn byte_range(ptr: usize, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((ptr, ptr));
    }
    let end = ptr.checked_add(len)?;
    Some((ptr, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn parse_vec3(v: &Value) -> Result<[f64; 3], u32> {
    let arr = v.as_array().ok_or(STATUS_BAD_SCHEMA)?;
    if arr.len() != 3 {
        return Err(STATUS_BAD_SCHEMA);
    }
    let mut out = [0.0; 3];
    for (idx, item) in arr.iter().enumerate() {
        let num = item.as_f64().ok_or(STATUS_BAD_SCHEMA)?;
        if !num.is_finite() {
            return Err(STATUS_BAD_SCHEMA);
        }
        if let Some(slot) = out.get_mut(idx) {
            *slot = num;
        }
    }
    Ok(out)
}

fn parse_opt_vec3(obj: &Map<String, Value>, key: &str) -> Result<Option<[f64; 3]>, u32> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(parse_vec3(v)?)),
    }
}

fn parse_obj(input: &[u8]) -> Result<Map<String, Value>, u32> {
    let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
    v.as_object().cloned().ok_or(STATUS_BAD_SCHEMA)
}

fn req_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, u32> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or(STATUS_BAD_SCHEMA)
}

fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, u32> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or(STATUS_BAD_SCHEMA),
    }
}

fn req_bool(obj: &Map<String, Value>, key: &str) -> Result<bool, u32> {
    obj.get(key)
        .and_then(Value::as_bool)
        .ok_or(STATUS_BAD_SCHEMA)
}

fn req_f64(obj: &Map<String, Value>, key: &str) -> Result<f64, u32> {
    let v = obj
        .get(key)
        .and_then(Value::as_f64)
        .ok_or(STATUS_BAD_SCHEMA)?;
    if !v.is_finite() {
        return Err(STATUS_BAD_SCHEMA);
    }
    Ok(v)
}

fn opt_i64(obj: &Map<String, Value>, key: &str) -> Result<Option<i64>, u32> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or(STATUS_BAD_SCHEMA),
    }
}

fn dispatch(op: u32, input: &[u8]) -> Result<Vec<u8>, u32> {
    let reply = match op {
        OP_TABLES => {
            if !input.is_empty() {
                let _ = parse_obj(input)?;
            }
            tables_json()
        }
        OP_MODE_QUERY => {
            let obj = parse_obj(input)?;
            let mode = req_str(&obj, "mode")?;
            let kind = opt_str(&obj, "kind")?;
            json!({
                "implemented": mode_is_implemented(mode),
                "not_implemented_message": mode_not_implemented_message(mode, kind),
                "snappy_applies": snappy_applies(mode),
            })
        }
        OP_NUMERIC_QUERY => {
            let obj = parse_obj(input)?;
            let mode = req_str(&obj, "mode")?;
            let axis = opt_i64(&obj, "axis")?;
            json!({
                "kind": numeric_kind(mode),
                "prompt": numeric_prompt(mode, axis),
                "not_available_message": numeric_not_available_message(mode),
            })
        }
        OP_ALIGNMENT_QUERY => {
            let obj = parse_obj(input)?;
            let name = opt_str(&obj, "name")?;
            let reason = opt_str(&obj, "reason")?;
            json!({
                "canonical": canonical_alignment(name),
                "implemented": alignment_is_implemented(name),
                "not_implemented_message": alignment_not_implemented_message(name, reason),
            })
        }
        OP_COPY_AVAILABILITY => {
            let obj = parse_obj(input)?;
            let kind = req_str(&obj, "kind")?;
            json!({
                "available": copy_is_available(kind),
                "not_available_message": copy_not_available_message(kind),
            })
        }
        OP_TOGGLE_COPY => {
            let obj = parse_obj(input)?;
            let was_on = req_bool(&obj, "was_on")?;
            json!({
                "copy_on": toggle_copy(was_on),
            })
        }
        OP_ALT_RELEASE_ENDS_COPY => {
            let obj = parse_obj(input)?;
            let held_ms = match obj.get("held_ms") {
                Some(Value::Number(n)) => n.as_f64(),
                Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            let hold_ms = match obj.get("hold_ms") {
                None | Some(Value::Null) => ALT_HOLD_MS,
                Some(Value::Number(n)) => n.as_f64().ok_or(STATUS_BAD_SCHEMA)?,
                Some(Value::String(s)) => s.trim().parse::<f64>().map_err(|_| STATUS_BAD_SCHEMA)?,
                _ => return Err(STATUS_BAD_SCHEMA),
            };
            json!({
                "ends_copy": alt_release_ends_copy(held_ms, hold_ms),
            })
        }
        OP_RELOCATE_MATH => {
            let obj = parse_obj(input)?;
            let action = req_str(&obj, "action")?;
            match action {
                "origin" => {
                    let default_origin =
                        parse_vec3(obj.get("default_origin").ok_or(STATUS_BAD_SCHEMA)?)?;
                    let offset = parse_opt_vec3(&obj, "offset")?;
                    json!({ "origin": relocated_origin(default_origin, offset) })
                }
                "offset" => {
                    let current_offset = parse_opt_vec3(&obj, "current_offset")?;
                    let delta = parse_vec3(obj.get("delta").ok_or(STATUS_BAD_SCHEMA)?)?;
                    json!({ "offset": relocate_offset(current_offset, delta) })
                }
                "is_relocated" => {
                    let offset = parse_opt_vec3(&obj, "offset")?;
                    json!({ "relocated": is_relocated(offset) })
                }
                "drag_delta" => {
                    let kind = req_str(&obj, "kind")?;
                    let axis_dir = parse_opt_vec3(&obj, "axis_dir")?;
                    let start_world = parse_vec3(obj.get("start_world").ok_or(STATUS_BAD_SCHEMA)?)?;
                    let cursor_world =
                        parse_vec3(obj.get("cursor_world").ok_or(STATUS_BAD_SCHEMA)?)?;
                    json!({
                        "delta": relocate_drag_delta(kind, axis_dir, start_world, cursor_world)
                    })
                }
                _ => return Err(STATUS_BAD_SCHEMA),
            }
        }
        OP_MENU_QUERY => {
            let obj = parse_obj(input)?;
            let key = req_str(&obj, "key")?;
            let entry = menu_entry(key).map(|e| json!([e.label, e.key, e.implemented]));
            json!({
                "entry": entry,
                "implemented": menu_is_implemented(key),
                "not_implemented_message": menu_not_implemented_message(key),
            })
        }
        OP_MENU_ROWS => {
            let obj = parse_obj(input)?;
            let state = MenuRowState {
                enabled: req_bool(&obj, "enabled")?,
                snappy: req_bool(&obj, "snappy")?,
                alignment: req_str(&obj, "alignment")?,
                drag_strength: req_f64(&obj, "drag_strength")?,
                is_relocated: req_bool(&obj, "is_relocated")?,
                autoreset: req_bool(&obj, "autoreset")?,
                rotate_view_around: req_bool(&obj, "rotate_view_around")?,
            };
            let rows: Vec<Value> = menu_rows(&state)
                .into_iter()
                .map(|r| {
                    json!({
                        "label": r.label,
                        "key": r.key,
                        "implemented": r.implemented,
                        "text": r.text,
                        "separator_after": r.separator_after,
                    })
                })
                .collect();
            json!({ "rows": rows })
        }
        OP_MENU_ACTION => {
            let obj = parse_obj(input)?;
            let key = req_str(&obj, "key")?;
            let is_relocated_now = obj
                .get("is_relocated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            menu_action_plan(key, is_relocated_now)
        }
        OP_TOOLTIP => {
            let obj = parse_obj(input)?;
            let kind = req_str(&obj, "kind")?;
            json!({ "lines": tooltip(kind) })
        }
        OP_DRAG_LABEL => {
            let obj = parse_obj(input)?;
            let kind = req_str(&obj, "kind")?;
            let axis = opt_i64(&obj, "axis")?;
            let amount = req_f64(&obj, "amount")?;
            json!({ "label": drag_label(kind, axis, amount) })
        }
        OP_DOUBLE_CLICK_STEP => {
            let obj = parse_obj(input)?;
            let last_time = req_f64(&obj, "last_time")?;
            let now = req_f64(&obj, "now")?;
            let window_seconds = match obj.get("window_seconds") {
                None | Some(Value::Null) => DOUBLE_CLICK_SECONDS,
                Some(v) => {
                    let w = v.as_f64().ok_or(STATUS_BAD_SCHEMA)?;
                    if !w.is_finite() || w < 0.0 {
                        return Err(STATUS_BAD_SCHEMA);
                    }
                    w
                }
            };
            let last_key = obj.get("last_key").filter(|v| !v.is_null());
            let key = obj.get("key").filter(|v| !v.is_null());
            let Some(out) = double_click_step(last_time, last_key, key, now, window_seconds) else {
                return Err(STATUS_BAD_SCHEMA);
            };
            json!({
                "is_double_click": out.is_double_click,
                "new_last_time": out.new_last_time,
                "new_last_key": out.new_last_key,
            })
        }
        OP_RELOCATE_MESSAGE => {
            let obj = parse_obj(input)?;
            let step = req_str(&obj, "step")?;
            match step {
                "begin" => {
                    let kind = req_str(&obj, "kind")?;
                    let label = opt_str(&obj, "label")?;
                    json!({ "prompt": relocate_begin_prompt(kind, label) })
                }
                "commit" => {
                    let kind = req_str(&obj, "kind")?;
                    let axis = opt_i64(&obj, "axis")?;
                    let offset = parse_opt_vec3(&obj, "offset")?.unwrap_or([0.0, 0.0, 0.0]);
                    let angle_rad = obj.get("angle_rad").and_then(Value::as_f64).unwrap_or(0.0);
                    if !angle_rad.is_finite() {
                        return Err(STATUS_BAD_SCHEMA);
                    }
                    json!({ "message": relocate_commit_message(kind, axis, offset, angle_rad) })
                }
                _ => return Err(STATUS_BAD_SCHEMA),
            }
        }
        _ => return Err(STATUS_BAD_ARG),
    };
    serde_json::to_vec(&reply).map_err(|_| STATUS_BAD_SCHEMA)
}

#[no_mangle]
pub extern "C" fn narwhal_ui_gumball_policy_abi() -> u32 {
    1
}

/// Evaluate a stateless Gumball policy query encoded as UTF-8 JSON.
///
/// # Safety
/// - `required_out` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `input_len`, `input` must be readable for `input_len` initialized bytes.
/// - For nonzero `output_capacity`, `output` must be writable for `output_capacity` bytes.
/// - Output buffers must not overlap `input` or `required_out`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_gumball_policy_eval(
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_capacity: usize,
    required_out: *mut usize,
) -> u32 {
    if required_out.is_null()
        || !(required_out as usize).is_multiple_of(align_of::<usize>())
        || input_len > MAX_BYTES
        || output_capacity > MAX_BYTES
        || (input_len > 0 && input.is_null())
        || (output_capacity > 0 && output.is_null())
    {
        return STATUS_BAD_ARG;
    }

    let (Some(in_range), Some(out_range), Some(req_range)) = (
        byte_range(input as usize, input_len),
        byte_range(output as usize, output_capacity),
        byte_range(required_out as usize, size_of::<usize>()),
    ) else {
        return STATUS_BAD_ARG;
    };
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, req_range)
        || ranges_overlap(out_range, req_range)
    {
        return STATUS_BAD_ARG;
    }

    let in_slice = if input_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(input, input_len)
    };
    let bytes = match dispatch(op, in_slice) {
        Ok(b) => b,
        Err(status) => return status,
    };
    *required_out = bytes.len();
    if bytes.len() > output_capacity {
        return STATUS_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    }
    STATUS_OK
}
