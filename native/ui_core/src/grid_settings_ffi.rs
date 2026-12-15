//! Additive Document Properties > Grid settings C ABI 1 (#521).
//!
//! Exports:
//! - `narwhal_ui_grid_settings_abi`
//! - `narwhal_ui_grid_settings_create`
//! - `narwhal_ui_grid_settings_destroy`
//! - `narwhal_ui_grid_settings_call`
//!
//! Status codes:
//! - 0: OK
//! - 1: ERR_ARG (invalid descriptor, null/unaligned pointer, overlapping buffers,
//!   bad op, invalid UTF-8/JSON/schema, uninitialized store; no mutation)
//! - 2: ERR_HANDLE (unknown or closed handle, or mismatched handle for op)
//! - 3: ERR_SHORT (output buffer too small or handle bound exceeded; writes needed
//!   bytes to `*required` when output is too small; no mutation)
//! - 4: ERR_POISON (poisoned registry lock)

use crate::grid_settings::{
    ApplyTo, GridSettings, GridSettingsStore, ACTIVE, ALL, MAX_GRID_LINE_COUNT,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_HANDLE: u32 = 2;
pub const STATUS_ERR_SHORT: u32 = 3;
pub const STATUS_ERR_POISON: u32 = 4;

// Stateless ops (handle == 0):
pub const OP_VALIDATE: u32 = 0;
pub const OP_FROM_DICT: u32 = 1;
pub const OP_APPLICATION_PLAN: u32 = 2;
pub const OP_DEFAULTS: u32 = 3;

// Stateful store ops (handle != 0):
pub const OP_STORE_INIT: u32 = 4;
pub const OP_STORE_VIEWPORT_IDS: u32 = 5;
pub const OP_STORE_GET_ACTIVE: u32 = 6;
pub const OP_STORE_SET_ACTIVE: u32 = 7;
pub const OP_STORE_SYNC_VIEWPORTS: u32 = 8;
pub const OP_STORE_SETTINGS_FOR: u32 = 9;
pub const OP_STORE_SNAPSHOT: u32 = 10;
pub const OP_STORE_APPLY: u32 = 11;
pub const OP_STORE_APPLY_SNAP_SPACING: u32 = 12;
pub const OP_STORE_UNDO: u32 = 13;
pub const OP_STORE_UNDO_COUNT: u32 = 14;

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, Option<GridSettingsStore>>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(Default::default)
}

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
    let start = ptr as usize;
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_grid_settings_abi() -> u32 {
    1
}

/// Create a new grid-settings store handle (uninitialized until `OP_STORE_INIT`).
///
/// # Safety
/// `handle_out` must be non-null, aligned, and writable for one `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_grid_settings_create(handle_out: *mut u64) -> u32 {
    if !raw_span_is_valid(handle_out, 1) {
        return STATUS_ERR_ARG;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.len() >= MAX_HANDLES {
        return STATUS_ERR_SHORT;
    }
    let Some(id) = reg.next.checked_add(1) else {
        return STATUS_ERR_SHORT;
    };
    reg.next = id;
    reg.entries.insert(id, None);
    handle_out.write(id);
    STATUS_OK
}

/// Destroy a grid-settings store handle.
#[no_mangle]
pub extern "C" fn narwhal_ui_grid_settings_destroy(handle: u64) -> u32 {
    if handle == 0 {
        return STATUS_ERR_HANDLE;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.remove(&handle).is_some() {
        STATUS_OK
    } else {
        STATUS_ERR_HANDLE
    }
}

/// Invoke a stateless (`handle == 0`) or stateful (`handle != 0`) grid-settings op
/// using caller-owned UTF-8 JSON buffers.
///
/// All pointer, alignment, bound, and buffer-overlap checks run strictly before any
/// memory read or write. Never forms `&mut [u8]` over uninitialized caller buffers.
/// When `capacity < needed`, writes `needed` to `*required` and returns `STATUS_ERR_SHORT`
/// without mutating any store state.
///
/// # Safety
/// - `required` must be non-null, aligned, and writable for one `usize`.
/// - When `input_len > 0`, `input` must be readable for `input_len` initialized bytes.
/// - When `capacity > 0`, `output` must be writable for `capacity` bytes (may be uninitialized).
/// - `input`, `output`, and `required` must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_grid_settings_call(
    handle: u64,
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    // 1. Validate all pointer regions, alignment, and bounds BEFORE any reads/writes.
    if !raw_span_is_valid(required, 1)
        || input_len > MAX_INPUT_BYTES
        || capacity > MAX_OUTPUT_BYTES
        || !raw_span_is_valid(input, input_len)
        || !raw_span_is_valid(output, capacity)
    {
        return STATUS_ERR_ARG;
    }
    let (Some(in_range), Some(out_range), Some(req_range)) = (
        byte_range(input, input_len),
        byte_range(output, capacity),
        byte_range(required, 1),
    ) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, req_range)
        || ranges_overlap(out_range, req_range)
    {
        return STATUS_ERR_ARG;
    }

    required.write(0);

    if op > OP_STORE_UNDO_COUNT {
        return STATUS_ERR_ARG;
    }

    let is_stateless = op <= OP_DEFAULTS;
    if is_stateless && handle != 0 {
        return STATUS_ERR_HANDLE;
    }
    if !is_stateless && handle == 0 {
        return STATUS_ERR_HANDLE;
    }

    let raw_input: &[u8] = if input_len == 0 {
        b"{}"
    } else {
        std::slice::from_raw_parts(input, input_len)
    };
    let Ok(text) = std::str::from_utf8(raw_input) else {
        return STATUS_ERR_ARG;
    };
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return STATUS_ERR_ARG;
    };
    let Some(obj) = val.as_object() else {
        return STATUS_ERR_ARG;
    };

    if is_stateless {
        let Some(result_json) = dispatch_stateless(op, obj) else {
            return STATUS_ERR_ARG;
        };
        return write_json_response(&result_json, output, capacity, required);
    }

    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    let Some(slot) = reg.entries.get_mut(&handle) else {
        return STATUS_ERR_HANDLE;
    };

    if op == OP_STORE_INIT {
        let Some((next_store, result_json)) = dispatch_store_init(obj) else {
            return STATUS_ERR_ARG;
        };
        let Ok(bytes) = serde_json::to_vec(&result_json) else {
            return STATUS_ERR_ARG;
        };
        required.write(bytes.len());
        if capacity < bytes.len() {
            return STATUS_ERR_SHORT;
        }
        if let Some(store) = next_store {
            *slot = Some(store);
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        return STATUS_OK;
    }

    let Some(store) = slot.as_mut() else {
        return STATUS_ERR_ARG;
    };

    if is_store_read_only(op) {
        let Some(result_json) = dispatch_store_read(store, op, obj) else {
            return STATUS_ERR_ARG;
        };
        return write_json_response(&result_json, output, capacity, required);
    }

    let mut candidate = store.clone();
    let Some(result_json) = dispatch_store_mut(&mut candidate, op, obj) else {
        return STATUS_ERR_ARG;
    };
    let Ok(bytes) = serde_json::to_vec(&result_json) else {
        return STATUS_ERR_ARG;
    };
    required.write(bytes.len());
    if capacity < bytes.len() {
        return STATUS_ERR_SHORT;
    }
    *store = candidate;
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    }
    STATUS_OK
}

unsafe fn write_json_response(
    value: &Value,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return STATUS_ERR_ARG;
    };
    required.write(bytes.len());
    if capacity < bytes.len() {
        return STATUS_ERR_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    }
    STATUS_OK
}

fn is_store_read_only(op: u32) -> bool {
    matches!(
        op,
        OP_STORE_VIEWPORT_IDS
            | OP_STORE_GET_ACTIVE
            | OP_STORE_SETTINGS_FOR
            | OP_STORE_SNAPSHOT
            | OP_STORE_UNDO_COUNT
    )
}

fn req_str_vec(obj: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let arr = obj.get(key)?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?.to_owned());
    }
    Some(out)
}

fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<Option<&'a str>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(v.as_str()?)),
    }
}

fn err_json(msg: &str) -> Value {
    json!({ "ok": false, "error": msg })
}

fn dispatch_stateless(op: u32, obj: &Map<String, Value>) -> Option<Value> {
    match op {
        OP_VALIDATE => match GridSettings::from_dict_map(obj) {
            Ok(settings) => Some(json!({ "ok": true, "settings": settings.to_dict() })),
            Err(err) => Some(err_json(err.message())),
        },
        OP_FROM_DICT => {
            let values = obj.get("values")?;
            match GridSettings::from_dict_value(values) {
                Ok(settings) => Some(json!({ "ok": true, "settings": settings.to_dict() })),
                Err(err) => Some(err_json(err.message())),
            }
        }
        OP_APPLICATION_PLAN => {
            let settings_val = obj.get("settings")?;
            let viewport_ids = req_str_vec(obj, "viewport_ids")?;
            let active = opt_str(obj, "active_viewport_id")?;
            let settings = match GridSettings::from_dict_value(settings_val) {
                Ok(s) => s,
                Err(err) => return Some(err_json(err.message())),
            };
            match settings.application_plan(&viewport_ids, active) {
                Ok(plan) => {
                    let entries: Vec<Value> = plan
                        .into_iter()
                        .map(|(id, s)| json!([id, s.to_dict()]))
                        .collect();
                    Some(json!({ "ok": true, "plan": entries }))
                }
                Err(err) => Some(err_json(err.message())),
            }
        }
        OP_DEFAULTS => {
            let defaults = GridSettings::default();
            Some(json!({
                "ok": true,
                "settings": defaults.to_dict(),
                "max_grid_line_count": MAX_GRID_LINE_COUNT,
                "active": ACTIVE,
                "all": ALL,
            }))
        }
        _ => None,
    }
}

fn dispatch_store_init(obj: &Map<String, Value>) -> Option<(Option<GridSettingsStore>, Value)> {
    let raw_entries = obj.get("entries")?.as_array()?;
    let active = opt_str(obj, "active_viewport_id")?.map(str::to_owned);
    let mut entries = Vec::with_capacity(raw_entries.len());
    for item in raw_entries {
        let pair = item.as_array()?;
        if pair.len() != 2 {
            return None;
        }
        let id = pair[0].as_str()?.to_owned();
        let settings = match GridSettings::from_dict_value(&pair[1]) {
            Ok(s) => s,
            Err(err) => return Some((None, err_json(err.message()))),
        };
        entries.push((id, settings));
    }
    match GridSettingsStore::new(entries, active) {
        Ok(store) => {
            let resp = json!({
                "ok": true,
                "active_viewport_id": store.active_viewport_id(),
                "viewport_ids": store.viewport_ids(),
            });
            Some((Some(store), resp))
        }
        Err(err) => Some((None, err_json(err.message()))),
    }
}

fn dispatch_store_read(
    store: &GridSettingsStore,
    op: u32,
    obj: &Map<String, Value>,
) -> Option<Value> {
    match op {
        OP_STORE_VIEWPORT_IDS => Some(json!({
            "ok": true,
            "viewport_ids": store.viewport_ids(),
        })),
        OP_STORE_GET_ACTIVE => Some(json!({
            "ok": true,
            "active_viewport_id": store.active_viewport_id(),
        })),
        OP_STORE_SETTINGS_FOR => {
            let id = obj.get("viewport_id")?.as_str()?;
            match store.settings_for(id) {
                Ok(s) => Some(json!({ "ok": true, "settings": s.to_dict() })),
                Err(err) => Some(err_json(err.message())),
            }
        }
        OP_STORE_SNAPSHOT => {
            let entries: Vec<Value> = store
                .snapshot()
                .into_iter()
                .map(|(id, s)| json!([id, s.to_dict()]))
                .collect();
            Some(json!({ "ok": true, "entries": entries }))
        }
        OP_STORE_UNDO_COUNT => Some(json!({
            "ok": true,
            "undo_count": store.undo_count(),
        })),
        _ => None,
    }
}

fn dispatch_store_mut(
    store: &mut GridSettingsStore,
    op: u32,
    obj: &Map<String, Value>,
) -> Option<Value> {
    match op {
        OP_STORE_SET_ACTIVE => {
            let id = obj.get("active_viewport_id")?.as_str()?.to_owned();
            store.set_active_viewport_id(id);
            Some(json!({
                "ok": true,
                "active_viewport_id": store.active_viewport_id(),
            }))
        }
        OP_STORE_SYNC_VIEWPORTS => {
            let viewport_ids = req_str_vec(obj, "viewport_ids")?;
            let active = opt_str(obj, "active_viewport_id")?;
            match store.sync_viewports(&viewport_ids, active) {
                Ok(()) => Some(json!({
                    "ok": true,
                    "viewport_ids": store.viewport_ids(),
                    "active_viewport_id": store.active_viewport_id(),
                })),
                Err(err) => Some(err_json(err.message())),
            }
        }
        OP_STORE_APPLY => {
            let settings_val = obj.get("settings")?;
            let settings = match GridSettings::from_dict_value(settings_val) {
                Ok(s) => s,
                Err(err) => return Some(err_json(err.message())),
            };
            match store.apply(settings) {
                Ok(changed) => Some(json!({ "ok": true, "changed": changed })),
                Err(err) => Some(err_json(err.message())),
            }
        }
        OP_STORE_APPLY_SNAP_SPACING => {
            let spacing_val = obj.get("spacing")?;
            let apply_to_val = obj.get("apply_to")?;
            let Some(spacing) = spacing_val.as_f64() else {
                return Some(err_json("snap_spacing must be a positive finite number"));
            };
            let Some(apply_to_str) = apply_to_val.as_str() else {
                return Some(err_json("apply_to must be exactly 'active' or 'all'"));
            };
            let apply_to = match ApplyTo::parse(apply_to_str) {
                Ok(v) => v,
                Err(err) => return Some(err_json(err.message())),
            };
            match store.apply_snap_spacing(spacing, apply_to) {
                Ok(changed) => Some(json!({ "ok": true, "changed": changed })),
                Err(err) => Some(err_json(err.message())),
            }
        }
        OP_STORE_UNDO => {
            let undone = store.undo();
            Some(json!({ "ok": true, "undone": undone }))
        }
        _ => None,
    }
}
