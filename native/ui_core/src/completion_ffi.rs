//! Additive completion popup layout & snapshot C ABI 1 (#212).
//!
//! Exports:
//! - `narwhal_ui_completion_abi`
//! - `narwhal_ui_completion_apply` (op 0 = create+publish, 1 = publish, 2 = destroy)
//! - `narwhal_ui_completion_read` (revision-checked immutable draw items)
//! - `narwhal_ui_completion_hit` (revision-checked hit test against the exact same snapshot)
//! - `narwhal_ui_completion_step` (revision-checked arrow-key highlight step on that snapshot)
//!
//! Status codes:
//! - 0: success
//! - 1: invalid descriptor / pointer / size / aliasing / argument (no mutation)
//! - 2: stale or unknown handle / stale revision
//! - 3: resource bound / range / exhaustion
//! - 4: poisoned registry

use crate::completion::{
    build_snapshot, validate_inputs, CompletionDrawItem, CompletionEntryInput, CompletionHitResult,
    CompletionLayoutParams, CompletionSnapshot, Rect, MAX_COMPLETIONS,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;

pub const OP_CREATE: u32 = 0;
pub const OP_PUBLISH: u32 = 1;
pub const OP_DESTROY: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompletionRequest {
    pub op: u32,
    pub flags: u32,
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub bounds_x: f64,
    pub bounds_y: f64,
    pub bounds_width: f64,
    pub bounds_height: f64,
    pub scale: f64,
    pub line_h: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub min_width: f64,
    pub max_width: f64,
    pub max_rows: u64,
    pub scroll_offset: u64,
    pub highlighted_index: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompletionReply {
    pub handle: u64,
    pub revision: u64,
    pub item_count: u64,
    pub max_rows_fit: u64,
    pub visible_rows: u64,
    pub scroll_offset: u64,
    pub max_scroll: u64,
    pub highlighted_index: i64,
    pub popup_rect: Rect,
    pub clip_rect: Rect,
    pub effective_width: f64,
    pub effective_line_h: f64,
    pub effective_scale: f64,
    pub effective_pad_x: f64,
    pub effective_pad_y: f64,
}

const _: () = {
    assert!(std::mem::size_of::<CompletionEntryInput>() == 16);
    assert!(std::mem::align_of::<CompletionEntryInput>() == 8);
    assert!(std::mem::size_of::<CompletionRequest>() == 128);
    assert!(std::mem::align_of::<CompletionRequest>() == 8);
    assert!(std::mem::size_of::<CompletionReply>() == 168);
    assert!(std::mem::align_of::<CompletionReply>() == 8);
    assert!(std::mem::size_of::<CompletionDrawItem>() == 80);
    assert!(std::mem::align_of::<CompletionDrawItem>() == 8);
    assert!(std::mem::size_of::<CompletionHitResult>() == 56);
    assert!(std::mem::align_of::<CompletionHitResult>() == 8);
};

struct Entry {
    revision: u64,
    snapshot: Arc<CompletionSnapshot>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, Entry>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(Default::default)
}

fn reply_from(handle: u64, snap: &CompletionSnapshot) -> CompletionReply {
    CompletionReply {
        handle,
        revision: snap.revision,
        item_count: snap.items.len() as u64,
        max_rows_fit: snap.max_rows_fit,
        visible_rows: snap.visible_rows,
        scroll_offset: snap.scroll_offset,
        max_scroll: snap.max_scroll,
        highlighted_index: snap.highlighted_index,
        popup_rect: snap.popup_rect,
        clip_rect: snap.clip_rect,
        effective_width: snap.effective_width,
        effective_line_h: snap.effective_line_h,
        effective_scale: snap.effective_scale,
        effective_pad_x: snap.effective_pad_x,
        effective_pad_y: snap.effective_pad_y,
    }
}

fn params_from(req: &CompletionRequest) -> CompletionLayoutParams {
    CompletionLayoutParams {
        flags: req.flags,
        anchor_x: req.anchor_x,
        anchor_y: req.anchor_y,
        bounds_x: req.bounds_x,
        bounds_y: req.bounds_y,
        bounds_width: req.bounds_width,
        bounds_height: req.bounds_height,
        scale: req.scale,
        line_h: req.line_h,
        pad_x: req.pad_x,
        pad_y: req.pad_y,
        min_width: req.min_width,
        max_width: req.max_width,
        max_rows: req.max_rows,
        scroll_offset: req.scroll_offset,
        highlighted_index: req.highlighted_index,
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
    if len == 0 || ptr.is_null() {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_completion_abi() -> u32 {
    1
}

/// Create, publish a new immutable revisioned snapshot, or destroy a completion popup handle.
///
/// Overlapping input/output descriptors are checked and rejected with status `1` before
/// any buffer read or write.
///
/// # Safety
/// For non-overlapping descriptors, `request` and `output` must be aligned and valid for
/// `CompletionRequest` and `CompletionReply` respectively, and for nonzero `entry_count`
/// `entries` must be aligned and readable for `entry_count` initialized `CompletionEntryInput`
/// values.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_completion_apply(
    handle: u64,
    request: *const CompletionRequest,
    request_bytes: usize,
    entries: *const CompletionEntryInput,
    entry_count: usize,
    output: *mut CompletionReply,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(request, 1)
        || request_bytes != std::mem::size_of::<CompletionRequest>()
        || !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<CompletionReply>()
        || !raw_span_is_valid(entries, entry_count)
    {
        return 1;
    }
    let Some(req_r) = byte_range(request, 1) else {
        return 1;
    };
    let Some(out_r) = byte_range(output.cast_const(), 1) else {
        return 1;
    };
    let Some(ent_r) = byte_range(entries, entry_count) else {
        return 1;
    };
    if overlaps(req_r, out_r) || overlaps(ent_r, out_r) {
        return 1;
    }
    if entry_count > MAX_COMPLETIONS {
        return 3;
    }

    let req = *request;
    match req.op {
        OP_DESTROY => {
            if entry_count != 0 || req.flags != 0 || handle == 0 {
                return 1;
            }
            let Ok(mut reg) = registry().lock() else {
                return 4;
            };
            if reg.entries.remove(&handle).is_none() {
                return 2;
            }
            output.write(CompletionReply::default());
            0
        }
        OP_CREATE | OP_PUBLISH => {
            if req.op == OP_CREATE && handle != 0 {
                return 1;
            }
            if req.op == OP_PUBLISH && handle == 0 {
                return 1;
            }
            let entry_slice = if entry_count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(entries, entry_count)
            };
            let params = params_from(&req);
            if let Err(rc) = validate_inputs(&params, entry_slice) {
                return rc;
            }

            let Ok(mut reg) = registry().lock() else {
                return 4;
            };
            if req.op == OP_CREATE {
                if reg.entries.len() >= MAX_HANDLES {
                    return 3;
                }
                let Some(id) = reg.next.checked_add(1) else {
                    return 3;
                };
                let snap = Arc::new(build_snapshot(1, &params, entry_slice));
                let reply = reply_from(id, &snap);
                reg.next = id;
                reg.entries.insert(
                    id,
                    Entry {
                        revision: 1,
                        snapshot: snap,
                    },
                );
                output.write(reply);
                0
            } else {
                let Some(entry) = reg.entries.get_mut(&handle) else {
                    return 2;
                };
                let Some(next_rev) = entry.revision.checked_add(1) else {
                    return 3;
                };
                let snap = Arc::new(build_snapshot(next_rev, &params, entry_slice));
                let reply = reply_from(handle, &snap);
                entry.revision = next_rev;
                entry.snapshot = snap;
                output.write(reply);
                0
            }
        }
        _ => 1,
    }
}

/// Read draw/hit items from an immutable revisioned completion popup snapshot.
///
/// Sizing query: `start == 0`, `output == NULL`, `capacity == 0` writes `*total` and returns 0.
/// Rejects stale/unknown handles or mismatched `revision` with status 2.
/// Overlapping `output` and `total` descriptors are checked and rejected with status `1`
/// before any buffer read or write.
/// Returns status 3 (`ERR_SHORT`) after writing `*total` if `start` or `capacity` exceeds bounds.
///
/// # Safety
/// For non-overlapping descriptors, `total` must be nonnull and aligned, and for nonzero
/// `capacity` `output` must be aligned and writable for `capacity` contiguous
/// `CompletionDrawItem` values.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_completion_read(
    handle: u64,
    revision: u64,
    start: usize,
    output: *mut CompletionDrawItem,
    capacity: usize,
    total: *mut usize,
) -> u32 {
    if !raw_span_is_valid(total.cast_const(), 1)
        || !raw_span_is_valid(output.cast_const(), capacity)
    {
        return 1;
    }
    let Some(tot_r) = byte_range(total.cast_const(), 1) else {
        return 1;
    };
    let Some(out_r) = byte_range(output.cast_const(), capacity) else {
        return 1;
    };
    if overlaps(tot_r, out_r) {
        return 1;
    }

    let snap = {
        let Ok(reg) = registry().lock() else {
            return 4;
        };
        let Some(entry) = reg.entries.get(&handle) else {
            return 2;
        };
        if entry.revision != revision {
            return 2;
        }
        Arc::clone(&entry.snapshot)
    };
    total.write(snap.items.len());
    if start > snap.items.len() || capacity > snap.items.len() - start {
        return 3;
    }
    if capacity != 0 {
        std::ptr::copy_nonoverlapping(snap.items.as_ptr().add(start), output, capacity);
    }
    0
}

/// Hit-test `(x, y)` against the exact immutable snapshot for `(handle, revision)`.
///
/// Rejects stale/unknown handles or mismatched `revision` with status 2.
/// Rejects non-finite coordinates or invalid `output` / `output_bytes` with status 1.
///
/// # Safety
/// `output` must be aligned and writable for one `CompletionHitResult`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_completion_hit(
    handle: u64,
    revision: u64,
    x: f64,
    y: f64,
    output: *mut CompletionHitResult,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<CompletionHitResult>()
        || !x.is_finite()
        || !y.is_finite()
    {
        return 1;
    }
    let snap = {
        let Ok(reg) = registry().lock() else {
            return 4;
        };
        let Some(entry) = reg.entries.get(&handle) else {
            return 2;
        };
        if entry.revision != revision {
            return 2;
        }
        Arc::clone(&entry.snapshot)
    };
    output.write(snap.hit(x, y));
    0
}

/// One arrow-key step of the highlight against the exact same snapshot revision that
/// was drawn (`CompletionSnapshot::step`): dividers are skipped and the walk stops at
/// either end instead of wrapping.
///
/// # Safety
/// `output` must be valid for one aligned `i64` write.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_completion_step(
    handle: u64,
    revision: u64,
    from_index: i64,
    delta: i64,
    output: *mut i64,
) -> u32 {
    if !raw_span_is_valid(output.cast_const(), 1) || output.is_null() {
        return 1;
    }
    let snap = {
        let Ok(reg) = registry().lock() else {
            return 4;
        };
        let Some(entry) = reg.entries.get(&handle) else {
            return 2;
        };
        if entry.revision != revision {
            return 2;
        }
        Arc::clone(&entry.snapshot)
    };
    output.write(snap.step(from_index, delta));
    0
}
