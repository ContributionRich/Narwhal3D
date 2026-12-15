//! Additive Library dock panel state machine, event routing, hover, drag ghost,
//! menu, form, and draw-layout C ABI 1 (#388).
//!
//! Exports:
//! - `narwhal_ui_library_panel_abi`
//! - `narwhal_ui_library_panel_create`
//! - `narwhal_ui_library_panel_destroy`
//! - `narwhal_ui_library_panel_call`
//!
//! Status codes:
//! - 0: OK
//! - 1: ERR_ARG (invalid descriptor, null/unaligned pointer, overlapping buffers,
//!   bad op, invalid UTF-8/JSON/schema, non-finite float; no mutation)
//! - 2: ERR_HANDLE (unknown or closed handle)
//! - 3: ERR_SHORT (output buffer too small or handle bound exceeded; writes needed
//!   bytes to `*required` when output is too small; no mutation)
//! - 4: ERR_POISON (poisoned registry lock)

use crate::library_panel::{AssetEntry, CategoryEntry, FormMode, LibraryPanelEngine};
use serde_json::{Map, Value};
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

pub const OP_RESET: u32 = 0;
pub const OP_SET_HOVER: u32 = 1;
pub const OP_HOVER_TICK: u32 = 2;
pub const OP_OPEN_FORM: u32 = 3;
pub const OP_CLOSE_FORM: u32 = 4;
pub const OP_FORM_SUBMIT_PLAN: u32 = 5;
pub const OP_BUILD_MENU: u32 = 6;
pub const OP_SET_CATEGORY: u32 = 7;
pub const OP_STOP_DRAG: u32 = 8;
pub const OP_GHOST_RECT: u32 = 9;
pub const OP_HANDLE_EVENT: u32 = 10;
pub const OP_PLAN_DRAW: u32 = 11;
pub const OP_SET_TOOLTIP_BOX: u32 = 12;
pub const OP_GET_STATE: u32 = 13;
pub const OP_REGISTER_HITS: u32 = 14;

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, LibraryPanelEngine>,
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
pub extern "C" fn narwhal_ui_library_panel_abi() -> u32 {
    1
}

/// Create a new Library dock panel interaction state machine handle.
///
/// # Safety
/// `handle_out` must be non-null, aligned, and writable for one `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_library_panel_create(handle_out: *mut u64) -> u32 {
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
    reg.entries.insert(id, LibraryPanelEngine::new());
    handle_out.write(id);
    STATUS_OK
}

/// Destroy a Library dock panel state machine handle.
#[no_mangle]
pub extern "C" fn narwhal_ui_library_panel_destroy(handle: u64) -> u32 {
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

/// Invoke an operation on a Library dock panel handle using caller-owned UTF-8 JSON buffers.
///
/// All pointer, alignment, bound, and buffer-overlap checks run strictly before any
/// memory read or write. Never forms `&mut [u8]` over uninitialized caller buffers.
/// When `capacity < needed`, writes `needed` to `*required` and returns `STATUS_ERR_SHORT`
/// without mutating the handle's state.
///
/// # Safety
/// - `required` must be non-null, aligned, and writable for one `usize`.
/// - When `input_len > 0`, `input` must be readable for `input_len` initialized bytes.
/// - When `capacity > 0`, `output` must be writable for `capacity` bytes (may be uninitialized).
/// - `input`, `output`, and `required` must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_library_panel_call(
    handle: u64,
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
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

    if handle == 0 {
        return STATUS_ERR_HANDLE;
    }
    if op > OP_REGISTER_HITS {
        return STATUS_ERR_ARG;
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

    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    let Some(engine) = reg.entries.get_mut(&handle) else {
        return STATUS_ERR_HANDLE;
    };

    if is_read_only_op(op) {
        let Some(result_json) = dispatch_read_only(engine, op, obj) else {
            return STATUS_ERR_ARG;
        };
        let Ok(bytes) = serde_json::to_vec(&result_json) else {
            return STATUS_ERR_ARG;
        };
        if bytes.len() > MAX_OUTPUT_BYTES {
            return STATUS_ERR_ARG;
        }
        required.write(bytes.len());
        if capacity < bytes.len() {
            return STATUS_ERR_SHORT;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        STATUS_OK
    } else {
        let mut candidate = engine.clone();
        let Some(result_json) = dispatch_mut(&mut candidate, op, obj) else {
            return STATUS_ERR_ARG;
        };
        let Ok(bytes) = serde_json::to_vec(&result_json) else {
            return STATUS_ERR_ARG;
        };
        if bytes.len() > MAX_OUTPUT_BYTES {
            return STATUS_ERR_ARG;
        }
        required.write(bytes.len());
        if capacity < bytes.len() {
            return STATUS_ERR_SHORT;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        *engine = candidate;
        STATUS_OK
    }
}

fn is_read_only_op(op: u32) -> bool {
    matches!(op, OP_FORM_SUBMIT_PLAN | OP_GHOST_RECT | OP_GET_STATE)
}

fn finite_f64(v: &Value) -> Option<f64> {
    let x = v.as_f64()?;
    x.is_finite().then_some(x)
}

fn opt_str(obj: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        _ => None,
    }
}

fn req_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)?.as_str()
}

fn req_f64(obj: &Map<String, Value>, key: &str) -> Option<f64> {
    finite_f64(obj.get(key)?)
}

fn opt_f64(obj: &Map<String, Value>, key: &str, default: f64) -> Option<f64> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(default),
        Some(v) => finite_f64(v),
    }
}

fn opt_bool(obj: &Map<String, Value>, key: &str, default: bool) -> Option<bool> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(default),
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn parse_point2(v: &Value) -> Option<[f64; 2]> {
    let arr = v.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    Some([finite_f64(&arr[0])?, finite_f64(&arr[1])?])
}

fn parse_rect4(v: &Value) -> Option<[f64; 4]> {
    let arr = v.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    Some([
        finite_f64(&arr[0])?,
        finite_f64(&arr[1])?,
        finite_f64(&arr[2])?,
        finite_f64(&arr[3])?,
    ])
}

fn opt_point2(obj: &Map<String, Value>, key: &str) -> Option<Option<[f64; 2]>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(parse_point2(v)?)),
    }
}

fn opt_rect4(obj: &Map<String, Value>, key: &str) -> Option<Option<[f64; 4]>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(parse_rect4(v)?)),
    }
}

fn parse_categories(obj: &Map<String, Value>, key: &str) -> Option<Vec<CategoryEntry>> {
    let Some(val) = obj.get(key) else {
        return Some(Vec::new());
    };
    let arr = val.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let m = item.as_object()?;
        out.push(CategoryEntry {
            id: m.get("id")?.as_str()?.to_string(),
            name: m.get("name")?.as_str()?.to_string(),
        });
    }
    Some(out)
}

fn parse_assets(obj: &Map<String, Value>, key: &str) -> Option<Vec<AssetEntry>> {
    let Some(val) = obj.get(key) else {
        return Some(Vec::new());
    };
    let arr = val.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let m = item.as_object()?;
        out.push(AssetEntry {
            id: m.get("id")?.as_str()?.to_string(),
            name: m.get("name")?.as_str()?.to_string(),
            category_id: m
                .get("category_id")
                .and_then(|v| v.as_str())
                .unwrap_or("uncategorized")
                .to_string(),
            thumbnail: m
                .get("thumbnail")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    Some(out)
}

fn dispatch_read_only(
    engine: &LibraryPanelEngine,
    op: u32,
    obj: &Map<String, Value>,
) -> Option<Value> {
    match op {
        OP_FORM_SUBMIT_PLAN => {
            let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let has_active_command = opt_bool(obj, "has_active_command", false)?;
            Some(engine.form_submit_plan(name, has_active_command))
        }
        OP_GHOST_RECT => {
            let rx = req_f64(obj, "region_x")?;
            let ry = req_f64(obj, "region_y")?;
            Some(engine.ghost_rect(rx, ry))
        }
        OP_GET_STATE => Some(engine.snapshot()),
        _ => None,
    }
}

fn dispatch_mut(
    engine: &mut LibraryPanelEngine,
    op: u32,
    obj: &Map<String, Value>,
) -> Option<Value> {
    match op {
        OP_RESET => Some(engine.reset()),
        OP_SET_HOVER => {
            let asset_id = opt_str(obj, "asset_id")?;
            let bounds = opt_rect4(obj, "bounds")?;
            let point = opt_point2(obj, "point")?;
            let now = opt_f64(obj, "now", 0.0)?;
            let clear_states = opt_bool(obj, "clear_states", false)?;
            Some(engine.set_hover_json(asset_id, bounds, point, now, clear_states))
        }
        OP_HOVER_TICK => {
            let active = opt_bool(obj, "active", true)?;
            let popup_open = opt_bool(obj, "popup_open", false)?;
            let now = req_f64(obj, "now")?;
            Some(engine.hover_tick(active, popup_open, now))
        }
        OP_OPEN_FORM => {
            let mode_str = req_str(obj, "mode")?;
            let mode = FormMode::parse(mode_str)?;
            let asset_id = opt_str(obj, "asset_id")?;
            let asset_name = opt_str(obj, "asset_name")?;
            let asset_category_id = opt_str(obj, "asset_category_id")?;
            let source = opt_str(obj, "source")?;
            let categories = parse_categories(obj, "categories")?;
            let now = opt_f64(obj, "now", 0.0)?;
            Some(engine.open_form(
                mode,
                asset_id,
                asset_name,
                asset_category_id,
                source,
                &categories,
                now,
            ))
        }
        OP_CLOSE_FORM => Some(engine.close_form()),
        OP_BUILD_MENU => {
            let kind = req_str(obj, "kind")?;
            let anchor = parse_point2(obj.get("anchor")?)?;
            let categories = parse_categories(obj, "categories")?;
            let asset_id = opt_str(obj, "asset_id")?;
            let asset_name = opt_str(obj, "asset_name")?;
            let now = opt_f64(obj, "now", 0.0)?;
            engine.build_menu(
                kind,
                anchor,
                &categories,
                asset_id.as_deref(),
                asset_name.as_deref(),
                now,
            )
        }
        OP_SET_CATEGORY => {
            let category = opt_str(obj, "category")?;
            let for_form = opt_bool(obj, "for_form", false)?;
            let reset_scroll = opt_bool(obj, "reset_scroll", false)?;
            let update_return_to = opt_bool(obj, "update_return_to", false)?;
            Some(engine.set_category(category, for_form, reset_scroll, update_return_to))
        }
        OP_STOP_DRAG => Some(engine.stop_drag()),
        OP_HANDLE_EVENT => {
            let event_type = req_str(obj, "type")?;
            let event_value = obj
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("NOTHING");
            let mouse_x = opt_f64(obj, "mouse_x", 0.0)?;
            let mouse_y = opt_f64(obj, "mouse_y", 0.0)?;
            let ctrl = opt_bool(obj, "ctrl", false)?;
            let shift = opt_bool(obj, "shift", false)?;
            let alt = opt_bool(obj, "alt", false)?;
            let ch = obj.get("char").and_then(|v| v.as_str()).unwrap_or("");
            let active = opt_bool(obj, "active", true)?;
            let busy = opt_bool(obj, "busy", false)?;
            let has_active_command = opt_bool(obj, "has_active_command", false)?;
            let model_matches = opt_bool(obj, "model_matches", true)?;
            let ui_scale = opt_f64(obj, "ui_scale", 1.0)?;
            if ui_scale <= 0.0 {
                return None;
            }
            let now = opt_f64(obj, "now", 0.0)?;
            let viewports: Vec<[f64; 4]> = match obj.get("viewports") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => {
                    let arr = v.as_array()?;
                    let mut out = Vec::with_capacity(arr.len());
                    for vp in arr {
                        out.push(parse_rect4(vp)?);
                    }
                    out
                }
            };
            Some(engine.handle_event(
                event_type,
                event_value,
                mouse_x,
                mouse_y,
                ctrl,
                shift,
                alt,
                ch,
                active,
                busy,
                has_active_command,
                model_matches,
                ui_scale,
                now,
                &viewports,
            ))
        }
        OP_PLAN_DRAW => {
            let body = parse_rect4(obj.get("body")?)?;
            let panel_title = parse_rect4(obj.get("panel_title")?)?;
            let region_xy = parse_point2(obj.get("region_xy")?)?;
            let scale = req_f64(obj, "scale")?;
            if scale <= 0.0 {
                return None;
            }
            let loaded = opt_bool(obj, "loaded", false)?;
            let busy = opt_bool(obj, "busy", false)?;
            let notice = obj.get("notice").and_then(|v| v.as_str()).unwrap_or("");
            let query_text = obj.get("query_text").and_then(|v| v.as_str()).unwrap_or("");
            let form_text = obj.get("form_text").and_then(|v| v.as_str()).unwrap_or("");
            let popup_open = opt_bool(obj, "popup_open", false)?;
            let categories = parse_categories(obj, "categories")?;
            let assets = parse_assets(obj, "assets")?;
            let store_layout = obj.get("store_layout").filter(|v| !v.is_null());
            engine.plan_draw(
                body,
                panel_title,
                region_xy,
                scale,
                loaded,
                busy,
                notice,
                query_text,
                form_text,
                popup_open,
                &categories,
                &assets,
                store_layout,
            )
        }
        OP_SET_TOOLTIP_BOX => {
            let tb = opt_rect4(obj, "box")?;
            Some(engine.set_tooltip_box(tb))
        }
        OP_REGISTER_HITS => {
            let arr = obj.get("hits")?.as_array()?;
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let pair = item.as_array()?;
                if pair.len() != 2 {
                    return None;
                }
                let key = pair[0].as_str()?.to_string();
                let rect = parse_rect4(&pair[1])?;
                out.push((key, rect));
            }
            Some(engine.register_hits(out))
        }
        _ => None,
    }
}
