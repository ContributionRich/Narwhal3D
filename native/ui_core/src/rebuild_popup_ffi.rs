//! Additive Curve Rebuild popup C ABI 1 (#376).
//!
//! Exports:
//! - `narwhal_ui_rebuild_popup_abi`
//! - `narwhal_ui_rebuild_popup_create`
//! - `narwhal_ui_rebuild_popup_destroy`
//! - `narwhal_ui_rebuild_popup_call`
//!
//! Status codes:
//! - 0: OK
//! - 1: ERR_ARG (invalid descriptor, null/unaligned pointer, overlapping buffers,
//!   bad op, invalid UTF-8/JSON/schema, non-finite float, missing measure callback;
//!   no mutation)
//! - 2: ERR_HANDLE (unknown or closed handle)
//! - 3: ERR_SHORT (output buffer too small or handle bound exceeded; writes needed
//!   bytes to `*required_out` when output is too small; no mutation)
//! - 4: ERR_POISON (poisoned registry lock)

use crate::rebuild_popup::{
    classify_event, compute_layout, current_labels, fit_text, hit_test, normalize_counts,
    parse_count, scroll_for, Draft, RebuildPopup, RebuildPopupError, Rect,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;
const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_HANDLE: u32 = 2;
pub const STATUS_ERR_SHORT: u32 = 3;
pub const STATUS_ERR_POISON: u32 = 4;

// Pure ops (handle == 0).
pub const OP_PARSE_COUNT: u32 = 0;
pub const OP_CURRENT_LABELS: u32 = 1;
pub const OP_LAYOUT: u32 = 2;
pub const OP_HIT: u32 = 3;
pub const OP_SCROLL_FOR: u32 = 4;
pub const OP_FIT: u32 = 5;
pub const OP_CLASSIFY_EVENT: u32 = 6;
pub const OP_NORMALIZE_COUNTS: u32 = 7;

// Stateful handle ops (handle != 0).
pub const OP_GET_STATE: u32 = 10;
pub const OP_SYNC_STATE: u32 = 11;
pub const OP_HANDLE_KEY: u32 = 12;
pub const OP_HANDLE_POINTER: u32 = 13;
pub const OP_POST_OK_RESULT: u32 = 14;
pub const OP_SCROLL_FEEDBACK: u32 = 15;
pub const OP_CARET_INDEX: u32 = 16;
pub const OP_SIGNATURE: u32 = 17;

/// Host text-width measurement callback.
///
/// Returns `0` on success after writing a finite pixel width to `*width_out`,
/// or any non-zero status on failure.
pub type MeasureCallback = unsafe extern "C" fn(
    text_ptr: *const u8,
    text_len: usize,
    size_px: f64,
    ctx: *mut c_void,
    width_out: *mut f64,
) -> u32;

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, Option<RebuildPopup>>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(Default::default)
}

/// Checkout guard that takes a popup out of the registry before running host callbacks
/// and unconditionally restores it on drop (no Rust mutex is ever held during `measure_cb`).
struct CheckedOut {
    handle: u64,
    popup: Option<RebuildPopup>,
}

impl CheckedOut {
    fn acquire(handle: u64) -> Result<Self, u32> {
        let Ok(mut reg) = registry().lock() else {
            return Err(STATUS_ERR_POISON);
        };
        let Some(slot) = reg.entries.get_mut(&handle) else {
            return Err(STATUS_ERR_HANDLE);
        };
        let Some(popup) = slot.take() else {
            return Err(STATUS_ERR_POISON);
        };
        Ok(Self {
            handle,
            popup: Some(popup),
        })
    }

    fn clone_popup(&self) -> Result<RebuildPopup, u32> {
        self.popup.clone().ok_or(STATUS_ERR_POISON)
    }

    fn replace(&mut self, updated: RebuildPopup) {
        self.popup = Some(updated);
    }
}

impl Drop for CheckedOut {
    fn drop(&mut self) {
        if let Some(popup) = self.popup.take() {
            if let Ok(mut reg) = registry().lock() {
                if let Some(slot) = reg.entries.get_mut(&self.handle) {
                    *slot = Some(popup);
                }
            }
        }
    }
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

fn invoke_measure(
    cb: Option<MeasureCallback>,
    ctx: *mut c_void,
    text: &str,
    size: f64,
) -> Result<f64, RebuildPopupError> {
    let Some(f) = cb else {
        return Err(RebuildPopupError::MeasureFailed);
    };
    let mut width = 0.0f64;
    let bytes = text.as_bytes();
    let ptr = if bytes.is_empty() {
        std::ptr::null()
    } else {
        bytes.as_ptr()
    };
    // SAFETY: `ptr` is valid for `bytes.len()` bytes (or null when len == 0),
    // and `&mut width` is a valid, aligned, writable `f64` for the duration of the call.
    let status = unsafe { f(ptr, bytes.len(), size, ctx, &mut width) };
    if status != 0 || !width.is_finite() {
        return Err(RebuildPopupError::MeasureFailed);
    }
    Ok(width)
}

fn parse_counts_array(v: Option<&Value>) -> Result<Option<Vec<(i64, i64)>>, u32> {
    let Some(val) = v else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(arr) = val.as_array() else {
        return Err(STATUS_ERR_ARG);
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(pair) = item.as_array() else {
            return Err(STATUS_ERR_ARG);
        };
        if pair.len() != 2 {
            return Err(STATUS_ERR_ARG);
        }
        let (Some(a), Some(b)) = (pair[0].as_i64(), pair[1].as_i64()) else {
            return Err(STATUS_ERR_ARG);
        };
        out.push((a, b));
    }
    Ok(Some(out))
}

fn parse_rect(v: &Value) -> Result<Rect, u32> {
    let Some(obj) = v.as_object() else {
        return Err(STATUS_ERR_ARG);
    };
    let x = obj.get("x").and_then(Value::as_f64).ok_or(STATUS_ERR_ARG)?;
    let y = obj.get("y").and_then(Value::as_f64).ok_or(STATUS_ERR_ARG)?;
    let w = obj.get("w").and_then(Value::as_f64).ok_or(STATUS_ERR_ARG)?;
    let h = obj.get("h").and_then(Value::as_f64).ok_or(STATUS_ERR_ARG)?;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
        return Err(STATUS_ERR_ARG);
    }
    Ok(Rect { x, y, w, h })
}

fn parse_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<f64, u32> {
    let v = obj.get(key).and_then(Value::as_f64).ok_or(STATUS_ERR_ARG)?;
    if !v.is_finite() {
        return Err(STATUS_ERR_ARG);
    }
    Ok(v)
}

#[no_mangle]
pub extern "C" fn narwhal_ui_rebuild_popup_abi() -> u32 {
    1
}

/// Create a new Rebuild popup state machine handle from a JSON draft payload.
///
/// # Safety
/// `handle_out` must be non-null, aligned, and writable for one `u64`.
/// For non-zero `input_len`, `input_ptr` must be valid and readable for `input_len` bytes,
/// and must not overlap `handle_out`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_rebuild_popup_create(
    input_ptr: *const u8,
    input_len: usize,
    handle_out: *mut u64,
) -> u32 {
    if !raw_span_is_valid(handle_out, 1)
        || input_len > MAX_INPUT_BYTES
        || !raw_span_is_valid(input_ptr, input_len)
    {
        return STATUS_ERR_ARG;
    }
    let (Some(in_range), Some(out_range)) =
        (byte_range(input_ptr, input_len), byte_range(handle_out, 1))
    else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(in_range, out_range) {
        return STATUS_ERR_ARG;
    }
    let draft = if input_len == 0 {
        Draft::default()
    } else {
        let bytes = std::slice::from_raw_parts(input_ptr, input_len);
        let Ok(text) = std::str::from_utf8(bytes) else {
            return STATUS_ERR_ARG;
        };
        let Ok(val) = serde_json::from_str::<Value>(text) else {
            return STATUS_ERR_ARG;
        };
        let Some(parsed) = Draft::from_json(&val) else {
            return STATUS_ERR_ARG;
        };
        parsed
    };
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.len() >= MAX_HANDLES {
        return STATUS_ERR_SHORT;
    }
    let Some(next) = reg.next.checked_add(1) else {
        return STATUS_ERR_SHORT;
    };
    reg.next = next;
    reg.entries.insert(next, Some(RebuildPopup::new(draft)));
    *handle_out = next;
    STATUS_OK
}

/// Destroy a Rebuild popup handle. Fails closed if the handle is unknown or currently
/// checked out inside an active host callback.
#[no_mangle]
pub extern "C" fn narwhal_ui_rebuild_popup_destroy(handle: u64) -> u32 {
    if handle == 0 {
        return STATUS_ERR_HANDLE;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    match reg.entries.get(&handle) {
        None => STATUS_ERR_HANDLE,
        Some(None) => STATUS_ERR_POISON,
        Some(Some(_)) => {
            reg.entries.remove(&handle);
            STATUS_OK
        }
    }
}

/// Execute a pure (`handle == 0`) or stateful (`handle != 0`) Rebuild popup operation.
///
/// # Safety
/// `required_out` must be non-null, aligned, and writable for one `usize`.
/// For non-zero `input_len`, `input_ptr` must be readable for `input_len` bytes.
/// For non-zero `output_cap`, `output_ptr` must be writable for `output_cap` bytes.
/// All non-empty buffers (`input_ptr`, `output_ptr`, `required_out`) must be pairwise
/// non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_rebuild_popup_call(
    handle: u64,
    op: u32,
    input_ptr: *const u8,
    input_len: usize,
    measure_cb: Option<MeasureCallback>,
    measure_ctx: *mut c_void,
    output_ptr: *mut u8,
    output_cap: usize,
    required_out: *mut usize,
) -> u32 {
    if !raw_span_is_valid(required_out, 1)
        || input_len > MAX_INPUT_BYTES
        || output_cap > MAX_OUTPUT_BYTES
        || !raw_span_is_valid(input_ptr, input_len)
        || !raw_span_is_valid(output_ptr, output_cap)
    {
        return STATUS_ERR_ARG;
    }
    let (Some(in_r), Some(out_r), Some(req_r)) = (
        byte_range(input_ptr, input_len),
        byte_range(output_ptr, output_cap),
        byte_range(required_out, 1),
    ) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(in_r, out_r) || ranges_overlap(in_r, req_r) || ranges_overlap(out_r, req_r) {
        return STATUS_ERR_ARG;
    }

    let payload: Value = if input_len == 0 {
        json!({})
    } else {
        let bytes = std::slice::from_raw_parts(input_ptr, input_len);
        let Ok(text) = std::str::from_utf8(bytes) else {
            return STATUS_ERR_ARG;
        };
        let Ok(val) = serde_json::from_str::<Value>(text) else {
            return STATUS_ERR_ARG;
        };
        val
    };
    let Some(obj) = payload.as_object() else {
        return STATUS_ERR_ARG;
    };

    let mut measure = |text: &str, size: f64| invoke_measure(measure_cb, measure_ctx, text, size);

    // Pure operations require handle == 0.
    if op < 10 {
        if handle != 0 {
            return STATUS_ERR_ARG;
        }
        let response = match op {
            OP_PARSE_COUNT => {
                let text = match obj.get("text") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.as_str()),
                    _ => return STATUS_ERR_ARG,
                };
                let (Some(lo), Some(hi), Some(label)) = (
                    obj.get("lo").and_then(Value::as_i64),
                    obj.get("hi").and_then(Value::as_i64),
                    obj.get("label").and_then(Value::as_str),
                ) else {
                    return STATUS_ERR_ARG;
                };
                match parse_count(text, lo, hi, label) {
                    Ok(v) => json!({"value": v, "error": null}),
                    Err(msg) => json!({"value": null, "error": msg}),
                }
            }
            OP_CURRENT_LABELS => {
                let Ok(counts) = parse_counts_array(obj.get("counts")) else {
                    return STATUS_ERR_ARG;
                };
                let (a, b) = current_labels(counts.as_deref());
                json!({"labels": [a, b]})
            }
            OP_LAYOUT => {
                if measure_cb.is_none() {
                    return STATUS_ERR_ARG;
                }
                let (Ok(rw), Ok(rh), Ok(scale), Ok(scroll)) = (
                    parse_f64(obj, "region_w"),
                    parse_f64(obj, "region_h"),
                    parse_f64(obj, "scale"),
                    parse_f64(obj, "scroll"),
                ) else {
                    return STATUS_ERR_ARG;
                };
                let fb = obj
                    .get("feedback_text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (c0, c1) = match obj.get("current").and_then(Value::as_array) {
                    Some(arr) if arr.len() == 2 => {
                        (arr[0].as_str().unwrap_or(""), arr[1].as_str().unwrap_or(""))
                    }
                    None => ("", ""),
                    _ => return STATUS_ERR_ARG,
                };
                let Ok(lay) = compute_layout(rw, rh, scale, fb, scroll, (c0, c1), &mut measure)
                else {
                    return STATUS_ERR_ARG;
                };
                lay.to_json()
            }
            OP_HIT => {
                let (Ok(x), Ok(y)) = (parse_f64(obj, "x"), parse_f64(obj, "y")) else {
                    return STATUS_ERR_ARG;
                };
                let (Some(targets_val), Some(body_val), Some(dialog_val)) = (
                    obj.get("targets").and_then(Value::as_object),
                    obj.get("body"),
                    obj.get("dialog"),
                ) else {
                    return STATUS_ERR_ARG;
                };
                let (Ok(body), Ok(dialog)) = (parse_rect(body_val), parse_rect(dialog_val)) else {
                    return STATUS_ERR_ARG;
                };
                let mut targets = BTreeMap::new();
                for (k, v) in targets_val {
                    let Ok(r) = parse_rect(v) else {
                        return STATUS_ERR_ARG;
                    };
                    targets.insert(k.clone(), r);
                }
                let hit = hit_test(&targets, body, dialog, x, y);
                json!({"target": hit})
            }
            OP_SCROLL_FOR => {
                let (Ok(scroll), Ok(body_h), Ok(max_scroll)) = (
                    parse_f64(obj, "scroll"),
                    parse_f64(obj, "body_h"),
                    parse_f64(obj, "max_scroll"),
                ) else {
                    return STATUS_ERR_ARG;
                };
                let (Some(spans_val), Some(target)) = (
                    obj.get("spans").and_then(Value::as_object),
                    obj.get("target").and_then(Value::as_str),
                ) else {
                    return STATUS_ERR_ARG;
                };
                let mut spans = BTreeMap::new();
                for (k, v) in spans_val {
                    let Some(pair) = v.as_array() else {
                        return STATUS_ERR_ARG;
                    };
                    if pair.len() != 2 {
                        return STATUS_ERR_ARG;
                    }
                    let (Some(a), Some(b)) = (pair[0].as_f64(), pair[1].as_f64()) else {
                        return STATUS_ERR_ARG;
                    };
                    if !a.is_finite() || !b.is_finite() {
                        return STATUS_ERR_ARG;
                    }
                    spans.insert(k.clone(), (a, b));
                }
                let Ok(new_scroll) = scroll_for(&spans, scroll, body_h, max_scroll, target) else {
                    return STATUS_ERR_ARG;
                };
                json!({"scroll": new_scroll})
            }
            OP_FIT => {
                if measure_cb.is_none() {
                    return STATUS_ERR_ARG;
                }
                let Some(text) = obj.get("text").and_then(Value::as_str) else {
                    return STATUS_ERR_ARG;
                };
                let (Ok(width), Ok(size)) = (parse_f64(obj, "width"), parse_f64(obj, "size"))
                else {
                    return STATUS_ERR_ARG;
                };
                let Ok(fitted) = fit_text(text, width, size, &mut measure) else {
                    return STATUS_ERR_ARG;
                };
                json!({"text": fitted})
            }
            OP_CLASSIFY_EVENT => {
                let is_open = obj.get("is_open").and_then(Value::as_bool).unwrap_or(false);
                let release_pending = obj
                    .get("release_pending")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let etype = obj.get("etype").and_then(Value::as_str).unwrap_or("");
                let value = obj.get("value").and_then(Value::as_str).unwrap_or("");
                let ctrl = obj.get("ctrl").and_then(Value::as_bool).unwrap_or(false);
                let alt = obj.get("alt").and_then(Value::as_bool).unwrap_or(false);
                let ascii = obj.get("ascii").and_then(Value::as_str).unwrap_or("");
                let route =
                    classify_event(is_open, release_pending, etype, value, ctrl, alt, ascii);
                route.to_json()
            }
            OP_NORMALIZE_COUNTS => {
                let (Some(n), Some(p), Some(last_set)) = (
                    obj.get("point_count").and_then(Value::as_i64),
                    obj.get("degree").and_then(Value::as_i64),
                    obj.get("last_set").and_then(Value::as_str),
                ) else {
                    return STATUS_ERR_ARG;
                };
                let (out_n, out_p) = normalize_counts(n, p, last_set);
                json!({"point_count": out_n, "degree": out_p})
            }
            _ => return STATUS_ERR_ARG,
        };
        return write_json_output(&response, output_ptr, output_cap, required_out);
    }

    // Stateful operations require a live handle. Check out the popup and drop the
    // registry mutex BEFORE running any op or invoking `measure_cb`.
    if handle == 0 {
        return STATUS_ERR_HANDLE;
    }
    let mut checked_out = match CheckedOut::acquire(handle) {
        Ok(guard) => guard,
        Err(status) => return status,
    };

    // Execute on a clone so STATUS_ERR_SHORT / STATUS_ERR_ARG never mutates state.
    let mut candidate = match checked_out.clone_popup() {
        Ok(c) => c,
        Err(status) => return status,
    };
    let response = match op {
        OP_GET_STATE => candidate.snapshot().to_json(),
        OP_SYNC_STATE => {
            if let Some(fe) = obj.get("field_error") {
                if fe.is_null() {
                    candidate.field_error = None;
                } else if let Some(arr) = fe.as_array() {
                    if arr.len() != 2 {
                        return STATUS_ERR_ARG;
                    }
                    let (Some(rid), Some(msg)) = (arr[0].as_str(), arr[1].as_str()) else {
                        return STATUS_ERR_ARG;
                    };
                    candidate.field_error = Some((rid.to_string(), msg.to_string()));
                } else {
                    return STATUS_ERR_ARG;
                }
            }
            if let Some(err) = obj.get("error").and_then(Value::as_str) {
                candidate.error = err.to_string();
            }
            if let Some(rep) = obj.get("last_report").and_then(Value::as_str) {
                candidate.draft.last_report = rep.to_string();
            }
            if let Some(scr) = obj.get("scroll").and_then(Value::as_f64) {
                if !scr.is_finite() {
                    return STATUS_ERR_ARG;
                }
                candidate.scroll = scr;
            }
            if let Some(n) = obj.get("point_count").and_then(Value::as_i64) {
                candidate.draft.point_count = n;
            }
            if let Some(p) = obj.get("degree").and_then(Value::as_i64) {
                candidate.draft.degree = p;
            }
            if let Some(v) = obj.get("delete_input").and_then(Value::as_bool) {
                candidate.draft.delete_input = v;
            }
            if let Some(v) = obj.get("current_layer").and_then(Value::as_bool) {
                candidate.draft.current_layer = v;
            }
            if let Some(v) = obj.get("preserve_tangents").and_then(Value::as_bool) {
                candidate.draft.preserve_tangents = v;
            }
            if obj
                .get("sync_fields")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                candidate.sync_fields();
            }
            candidate.snapshot().to_json()
        }
        OP_HANDLE_KEY => {
            if measure_cb.is_none() {
                return STATUS_ERR_ARG;
            }
            let (Ok(rw), Ok(rh), Ok(scale)) = (
                parse_f64(obj, "region_w"),
                parse_f64(obj, "region_h"),
                parse_f64(obj, "scale"),
            ) else {
                return STATUS_ERR_ARG;
            };
            let Ok(counts) = parse_counts_array(obj.get("counts")) else {
                return STATUS_ERR_ARG;
            };
            let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
                return STATUS_ERR_ARG;
            };
            let ch = obj.get("ch").and_then(Value::as_str).unwrap_or("");
            let shift = obj.get("shift").and_then(Value::as_bool).unwrap_or(false);
            let Ok(actions) = candidate.handle_key(
                rw,
                rh,
                scale,
                counts.as_deref(),
                kind,
                ch,
                shift,
                &mut measure,
            ) else {
                return STATUS_ERR_ARG;
            };
            let acts: Vec<Value> = actions.iter().map(|a| a.to_json()).collect();
            json!({"actions": acts, "state": candidate.snapshot().to_json()})
        }
        OP_HANDLE_POINTER => {
            if measure_cb.is_none() {
                return STATUS_ERR_ARG;
            }
            let (Ok(rw), Ok(rh), Ok(scale), Ok(x), Ok(y)) = (
                parse_f64(obj, "region_w"),
                parse_f64(obj, "region_h"),
                parse_f64(obj, "scale"),
                parse_f64(obj, "x"),
                parse_f64(obj, "y"),
            ) else {
                return STATUS_ERR_ARG;
            };
            let Ok(counts) = parse_counts_array(obj.get("counts")) else {
                return STATUS_ERR_ARG;
            };
            let Some(etype) = obj.get("etype").and_then(Value::as_str) else {
                return STATUS_ERR_ARG;
            };
            let value = obj.get("value").and_then(Value::as_str).unwrap_or("");
            let shift = obj.get("shift").and_then(Value::as_bool).unwrap_or(false);
            let Ok(actions) = candidate.handle_pointer(
                rw,
                rh,
                scale,
                counts.as_deref(),
                etype,
                value,
                x,
                y,
                shift,
                &mut measure,
            ) else {
                return STATUS_ERR_ARG;
            };
            let acts: Vec<Value> = actions.iter().map(|a| a.to_json()).collect();
            json!({"actions": acts, "state": candidate.snapshot().to_json()})
        }
        OP_POST_OK_RESULT => {
            let finished = obj
                .get("finished")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let window_cleared = obj
                .get("window_cleared")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let last_report = obj.get("last_report").and_then(Value::as_str).unwrap_or("");
            let actions = candidate.post_ok_result(finished, window_cleared, last_report);
            let acts: Vec<Value> = actions.iter().map(|a| a.to_json()).collect();
            json!({"actions": acts, "state": candidate.snapshot().to_json()})
        }
        OP_SCROLL_FEEDBACK => {
            if measure_cb.is_none() {
                return STATUS_ERR_ARG;
            }
            let (Ok(rw), Ok(rh), Ok(scale)) = (
                parse_f64(obj, "region_w"),
                parse_f64(obj, "region_h"),
                parse_f64(obj, "scale"),
            ) else {
                return STATUS_ERR_ARG;
            };
            let Ok(counts) = parse_counts_array(obj.get("counts")) else {
                return STATUS_ERR_ARG;
            };
            if candidate
                .scroll_feedback_into_view(rw, rh, scale, counts.as_deref(), &mut measure)
                .is_err()
            {
                return STATUS_ERR_ARG;
            }
            json!({"state": candidate.snapshot().to_json()})
        }
        OP_CARET_INDEX => {
            if measure_cb.is_none() {
                return STATUS_ERR_ARG;
            }
            let Some(rid) = obj.get("rid").and_then(Value::as_str) else {
                return STATUS_ERR_ARG;
            };
            let (Ok(box_x), Ok(scale), Ok(x)) = (
                parse_f64(obj, "box_x"),
                parse_f64(obj, "scale"),
                parse_f64(obj, "x"),
            ) else {
                return STATUS_ERR_ARG;
            };
            let Ok(idx) = candidate.caret_index(rid, box_x, scale, x, &mut measure) else {
                return STATUS_ERR_ARG;
            };
            json!({"index": idx})
        }
        OP_SIGNATURE => {
            let window_message = obj.get("window_message").and_then(Value::as_str);
            let preview_len = obj.get("preview_len").and_then(Value::as_u64).unwrap_or(0) as usize;
            json!({"signature": candidate.signature_json(window_message, preview_len)})
        }
        _ => return STATUS_ERR_ARG,
    };

    let status = write_json_output(&response, output_ptr, output_cap, required_out);
    if status == STATUS_OK {
        checked_out.replace(candidate);
    }
    status
}

unsafe fn write_json_output(
    value: &Value,
    output_ptr: *mut u8,
    output_cap: usize,
    required_out: *mut usize,
) -> u32 {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return STATUS_ERR_ARG;
    };
    *required_out = bytes.len();
    if bytes.len() > output_cap {
        return STATUS_ERR_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output_ptr, bytes.len());
    }
    STATUS_OK
}
