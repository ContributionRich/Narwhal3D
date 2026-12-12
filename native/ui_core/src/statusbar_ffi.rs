//! Stateless UTF-8 JSON C ABI 1 for the status bar model, rendering, layout, and click decisions (#370).
//!
//! Exports:
//! - `narwhal_ui_statusbar_abi` -> `1`
//! - `narwhal_ui_statusbar_eval` -> stateless two-pass JSON evaluation
//!
//! Operations (`op`):
//! - `0`: static model metadata (`panes`, `alignments`, `coord_field_width`, `coordinate_placeholder`,
//!   `screenshot_state`, `unit_options`, `tolerances`, `unimplemented`, `units_per_char`,
//!   `right_click_menus`). Input may be empty or `{}`.
//! - `1`: render + active state for one pane (`{"pane_id", "state"}`).
//! - `2`: compact coordinates (`{"coordinates"}`).
//! - `3`: full status bar cell layout (`{"state", "coordinate_slot_w", "units_per_char", "unimplemented"?}`).
//! - `4`: left-click decision (`{"pane_id", "osnap_has_session", "osnap_panel_visible", "layer_name", "unimplemented"?}`).
//! - `5`: right-click decision (`{"pane_id"}`).
//! - `6`: context-menu decision (`{"pane_id"}`).
//! - `7`: layer name resolution (`{"layer_names", "selected_layer_indices"}`).
//! - `8`: unit selector decision (`{"unit", "has_active_command", "current_unit"}`).
//! - `9`: tolerance selector decision (`{"value", "has_active_command"}`).
//! - `10`: tolerance readout & log formatting (`{"value"}`).
//!
//! Status codes:
//! - `0`: OK (output written, `*required == bytes.len()`)
//! - `1`: bad descriptor / null or unaligned pointer / overlap / unknown op (nothing written)
//! - `2`: invalid UTF-8 or JSON schema
//! - `3`: output buffer too short (`*required` set to needed length) or input/capacity exceeds `MAX_BYTES`

use crate::statusbar::{
    compact_coordinates, decide_choose_tolerance, decide_choose_units, decide_click,
    decide_context_menu, decide_right_click, format_tolerance_readout, is_pane_active,
    layout_cells, lookup_pane, model_json, parse_coords, render_pane, resolve_layer_name,
    STATUSBAR_UNIMPLEMENTED,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::mem::{align_of, size_of};

pub const OP_MODEL: u32 = 0;
pub const OP_RENDER_PANE: u32 = 1;
pub const OP_COMPACT_COORDS: u32 = 2;
pub const OP_LAYOUT_CELLS: u32 = 3;
pub const OP_CLICK: u32 = 4;
pub const OP_RIGHT_CLICK: u32 = 5;
pub const OP_CONTEXT_MENU: u32 = 6;
pub const OP_RESOLVE_LAYER: u32 = 7;
pub const OP_CHOOSE_UNITS: u32 = 8;
pub const OP_CHOOSE_TOLERANCE: u32 = 9;
pub const OP_FORMAT_TOLERANCE: u32 = 10;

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

fn default_unimplemented() -> BTreeSet<String> {
    STATUSBAR_UNIMPLEMENTED
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn parse_unimplemented(obj: &Map<String, Value>) -> Result<BTreeSet<String>, u32> {
    match obj.get("unimplemented") {
        None | Some(Value::Null) => Ok(default_unimplemented()),
        Some(Value::Array(arr)) => {
            let mut out = BTreeSet::new();
            for item in arr {
                let s = item.as_str().ok_or(STATUS_BAD_SCHEMA)?;
                out.insert(s.to_string());
            }
            Ok(out)
        }
        _ => Err(STATUS_BAD_SCHEMA),
    }
}

fn dispatch(op: u32, input: &[u8]) -> Result<Vec<u8>, u32> {
    let reply = match op {
        OP_MODEL => {
            if !input.is_empty() {
                let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
                if !v.is_object() {
                    return Err(STATUS_BAD_SCHEMA);
                }
            }
            model_json()
        }
        OP_RENDER_PANE => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let pane_id = obj
                .get("pane_id")
                .and_then(Value::as_str)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let state = match obj.get("state") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(m)) => m.clone(),
                _ => return Err(STATUS_BAD_SCHEMA),
            };
            match lookup_pane(pane_id) {
                Ok(pane) => {
                    let text = render_pane(pane, &state).map_err(|_| STATUS_BAD_SCHEMA)?;
                    let active = is_pane_active(pane, &state);
                    json!({
                        "ok": true,
                        "text": text,
                        "active": active,
                    })
                }
                Err(msg) => json!({
                    "ok": false,
                    "error": "unknown_pane",
                    "message": msg,
                }),
            }
        }
        OP_COMPACT_COORDS => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let coords = parse_coords(obj.get("coordinates")).map_err(|_| STATUS_BAD_SCHEMA)?;
            json!({
                "ok": true,
                "text": compact_coordinates(coords),
            })
        }
        OP_LAYOUT_CELLS => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let state = match obj.get("state") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(m)) => m.clone(),
                _ => return Err(STATUS_BAD_SCHEMA),
            };
            let coordinate_slot_w = obj
                .get("coordinate_slot_w")
                .and_then(Value::as_f64)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let units_per_char = obj
                .get("units_per_char")
                .and_then(Value::as_f64)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let unimplemented = parse_unimplemented(obj)?;
            let cells = layout_cells(&state, coordinate_slot_w, units_per_char, &unimplemented)
                .map_err(|_| STATUS_BAD_SCHEMA)?;
            json!({
                "ok": true,
                "cells": cells,
            })
        }
        OP_CLICK => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let pane_id = obj
                .get("pane_id")
                .and_then(Value::as_str)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let osnap_has_session = obj
                .get("osnap_has_session")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let osnap_panel_visible = obj
                .get("osnap_panel_visible")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let layer_name = match obj.get("layer_name") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                _ => return Err(STATUS_BAD_SCHEMA),
            };
            let unimplemented = parse_unimplemented(obj)?;
            decide_click(
                pane_id,
                osnap_has_session,
                osnap_panel_visible,
                layer_name,
                &unimplemented,
            )
        }
        OP_RIGHT_CLICK => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let pane_id = obj
                .get("pane_id")
                .and_then(Value::as_str)
                .ok_or(STATUS_BAD_SCHEMA)?;
            decide_right_click(pane_id)
        }
        OP_CONTEXT_MENU => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let pane_id = obj
                .get("pane_id")
                .and_then(Value::as_str)
                .ok_or(STATUS_BAD_SCHEMA)?;
            decide_context_menu(pane_id)
        }
        OP_RESOLVE_LAYER => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let names_arr = obj
                .get("layer_names")
                .and_then(Value::as_array)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let mut names = Vec::with_capacity(names_arr.len());
            for item in names_arr {
                let s = item.as_str().ok_or(STATUS_BAD_SCHEMA)?;
                if !s.is_empty() {
                    names.push(s.to_string());
                }
            }
            let idxs_arr = obj
                .get("selected_layer_indices")
                .and_then(Value::as_array)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let mut idxs = Vec::with_capacity(idxs_arr.len());
            for item in idxs_arr {
                if item.is_null() {
                    continue;
                }
                let i = item.as_i64().ok_or(STATUS_BAD_SCHEMA)?;
                idxs.push(i);
            }
            json!({
                "ok": true,
                "layer": resolve_layer_name(&names, &idxs),
            })
        }
        OP_CHOOSE_UNITS => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let unit = obj
                .get("unit")
                .and_then(Value::as_str)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let has_active_command = obj
                .get("has_active_command")
                .and_then(Value::as_bool)
                .ok_or(STATUS_BAD_SCHEMA)?;
            let current_unit = match obj.get("current_unit") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                _ => return Err(STATUS_BAD_SCHEMA),
            };
            decide_choose_units(unit, has_active_command, current_unit)
        }
        OP_CHOOSE_TOLERANCE => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let has_active_command = obj
                .get("has_active_command")
                .and_then(Value::as_bool)
                .ok_or(STATUS_BAD_SCHEMA)?;
            decide_choose_tolerance(obj.get("value"), has_active_command)
        }
        OP_FORMAT_TOLERANCE => {
            let v: Value = serde_json::from_slice(input).map_err(|_| STATUS_BAD_SCHEMA)?;
            let obj = v.as_object().ok_or(STATUS_BAD_SCHEMA)?;
            let value = obj
                .get("value")
                .and_then(Value::as_f64)
                .ok_or(STATUS_BAD_SCHEMA)?;
            format_tolerance_readout(value).map_err(|_| STATUS_BAD_SCHEMA)?
        }
        _ => return Err(STATUS_BAD_ARG),
    };
    serde_json::to_vec(&reply).map_err(|_| STATUS_BAD_SCHEMA)
}

/// Independent status-bar ABI version.
#[no_mangle]
pub extern "C" fn narwhal_ui_statusbar_abi() -> u32 {
    1
}

/// Stateless, deterministic two-pass status-bar evaluation.
///
/// # Safety
/// - `required` must be non-null, aligned for `usize`, and writable for one `usize`.
/// - When `input_len > 0`, `input` must be readable for `input_len` bytes.
/// - When `capacity > 0`, `output` must be writable for `capacity` bytes (may be uninitialized).
/// - `input`, `output`, and `required` byte ranges must not overlap; overlapping ranges
///   are rejected with `STATUS_BAD_ARG` (1) before any memory reads or writes occur.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_statusbar_eval(
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    // 1. Validate descriptors, alignment, bounds, and ALL overlaps strictly before
    //    any memory read or write.
    if required.is_null()
        || !(required as usize).is_multiple_of(align_of::<usize>())
        || (input_len != 0 && input.is_null())
        || (capacity != 0 && output.is_null())
        || op > OP_FORMAT_TOLERANCE
    {
        return STATUS_BAD_ARG;
    }
    let Some(req_range) = byte_range(required as usize, size_of::<usize>()) else {
        return STATUS_BAD_ARG;
    };
    let Some(in_range) = byte_range(input as usize, input_len) else {
        return STATUS_BAD_ARG;
    };
    let Some(out_range) = byte_range(output as usize, capacity) else {
        return STATUS_BAD_ARG;
    };
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, req_range)
        || ranges_overlap(out_range, req_range)
    {
        return STATUS_BAD_ARG;
    }
    if input_len > MAX_BYTES || capacity > MAX_BYTES {
        return STATUS_SHORT;
    }

    // 2. Initialize required output via ptr::write (safe for MaybeUninit callers).
    unsafe {
        std::ptr::write(required, 0);
    }

    // 3. Read input slice and evaluate.
    let in_slice = if input_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(input, input_len) }
    };
    let bytes = match dispatch(op, in_slice) {
        Ok(b) => b,
        Err(status) => return status,
    };

    unsafe {
        std::ptr::write(required, bytes.len());
    }
    if output.is_null() || capacity < bytes.len() {
        return STATUS_SHORT;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    }
    STATUS_OK
}
