//! Additive command-bar layout & snapshot C ABI 1 (#212).
//!
//! Exports:
//! - `narwhal_ui_cmdbar_abi`
//! - `narwhal_ui_cmdbar_apply` (op 0 = create+publish, 1 = publish, 2 = destroy)
//! - `narwhal_ui_cmdbar_read` (revision-checked immutable draw items)
//! - `narwhal_ui_cmdbar_hit` (revision-checked hit test against the exact same snapshot)
//!
//! Status codes:
//! - 0: success
//! - 1: invalid descriptor / pointer / size / argument (no mutation)
//! - 2: stale or unknown handle / stale revision
//! - 3: resource bound / range / exhaustion
//! - 4: poisoned registry

use crate::cmdbar::{
    build_snapshot, validate_inputs, CmdbarSnapshot, DrawItem, HitResult, LayoutParams, Rect,
    SegmentInput, MAX_COMPLETIONS, MAX_SEGMENTS,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;

pub const OP_CREATE: u32 = 0;
pub const OP_PUBLISH: u32 = 1;
pub const OP_DESTROY: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CmdbarRequest {
    pub op: u32,
    pub flags: u32,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub line_h: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub top_inset: f64,
    pub history_count: u64,
    pub scroll_offset: u64,
    pub max_completions: u64,
    pub prompt_x_offset: f64,
    pub input_x: f64,
    pub selection_x0: f64,
    pub selection_x1: f64,
    pub caret_x: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CmdbarReply {
    pub handle: u64,
    pub revision: u64,
    pub item_count: u64,
    pub max_history: u64,
    pub visible_history: u64,
    pub scroll_offset: u64,
    pub max_scroll: u64,
    pub visible_completions: u64,
    pub prompt_y: f64,
    pub clip_rect: Rect,
    pub effective_line_h: f64,
    pub effective_scale: f64,
}

struct Entry {
    revision: u64,
    snapshot: Arc<CmdbarSnapshot>,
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

fn reply_from(handle: u64, snap: &CmdbarSnapshot) -> CmdbarReply {
    CmdbarReply {
        handle,
        revision: snap.revision,
        item_count: snap.items.len() as u64,
        max_history: snap.max_history,
        visible_history: snap.visible_history,
        scroll_offset: snap.scroll_offset,
        max_scroll: snap.max_scroll,
        visible_completions: snap.visible_completions,
        prompt_y: snap.prompt_y,
        clip_rect: snap.clip_rect,
        effective_line_h: snap.effective_line_h,
        effective_scale: snap.effective_scale,
    }
}

fn params_from(req: &CmdbarRequest) -> LayoutParams {
    LayoutParams {
        flags: req.flags,
        width: req.width,
        height: req.height,
        scale: req.scale,
        line_h: req.line_h,
        pad_x: req.pad_x,
        pad_y: req.pad_y,
        top_inset: req.top_inset,
        history_count: req.history_count,
        scroll_offset: req.scroll_offset,
        max_completions: req.max_completions,
        prompt_x_offset: req.prompt_x_offset,
        input_x: req.input_x,
        selection_x0: req.selection_x0,
        selection_x1: req.selection_x1,
        caret_x: req.caret_x,
    }
}

fn aligned<T>(ptr: *const T) -> bool {
    !ptr.is_null() && (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[no_mangle]
pub extern "C" fn narwhal_ui_cmdbar_abi() -> u32 {
    1
}

/// Create, publish a new immutable revisioned snapshot, or destroy a command-bar handle.
///
/// # Safety
/// `request` and `output` must be aligned and valid for `CmdbarRequest` and `CmdbarReply`.
/// For nonzero `segment_count` / `completion_count`, `segments` / `completion_flags` must be
/// aligned and readable for their stated counts. Output must not overlap any input buffer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_cmdbar_apply(
    handle: u64,
    request: *const CmdbarRequest,
    request_bytes: usize,
    segments: *const SegmentInput,
    segment_count: usize,
    completion_flags: *const u32,
    completion_count: usize,
    output: *mut CmdbarReply,
    output_bytes: usize,
) -> u32 {
    if !aligned(request)
        || request_bytes != std::mem::size_of::<CmdbarRequest>()
        || !aligned(output.cast_const())
        || output_bytes != std::mem::size_of::<CmdbarReply>()
    {
        return 1;
    }
    if segment_count > MAX_SEGMENTS || completion_count > MAX_COMPLETIONS {
        return 3;
    }
    if (segment_count != 0 && !aligned(segments))
        || (completion_count != 0 && !aligned(completion_flags))
    {
        return 1;
    }

    let req = *request;
    match req.op {
        OP_DESTROY => {
            if segment_count != 0 || completion_count != 0 || req.flags != 0 || handle == 0 {
                return 1;
            }
            let Ok(mut reg) = registry().lock() else {
                return 4;
            };
            if reg.entries.remove(&handle).is_none() {
                return 2;
            }
            output.write(CmdbarReply::default());
            0
        }
        OP_CREATE | OP_PUBLISH => {
            if req.op == OP_CREATE && handle != 0 {
                return 1;
            }
            if req.op == OP_PUBLISH && handle == 0 {
                return 1;
            }
            let seg_slice = if segment_count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(segments, segment_count)
            };
            let comp_slice = if completion_count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(completion_flags, completion_count)
            };
            let params = params_from(&req);
            if let Err(rc) = validate_inputs(&params, seg_slice, comp_slice) {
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
                let snap = Arc::new(build_snapshot(1, &params, seg_slice, comp_slice));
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
                let snap = Arc::new(build_snapshot(next_rev, &params, seg_slice, comp_slice));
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

/// Read draw/hit items from an immutable revisioned snapshot.
///
/// Sizing query: `start == 0`, `output == NULL`, `capacity == 0` writes `*total` and returns 0.
/// Rejects stale/unknown handles or mismatched `revision` with status 2.
///
/// # Safety
/// `total` must be nonnull and aligned. For nonzero `capacity`, `output` must be aligned and
/// writable for `capacity` contiguous `DrawItem` values.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_read(
    handle: u64,
    revision: u64,
    start: usize,
    output: *mut DrawItem,
    capacity: usize,
    total: *mut usize,
) -> u32 {
    if !aligned(total.cast_const()) || (capacity != 0 && !aligned(output.cast_const())) {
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
/// Rejects non-finite coordinates or wrong `output_bytes` with status 1.
///
/// # Safety
/// `output` must be aligned and writable for one `HitResult`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_hit(
    handle: u64,
    revision: u64,
    x: f64,
    y: f64,
    output: *mut HitResult,
    output_bytes: usize,
) -> u32 {
    if !aligned(output.cast_const())
        || output_bytes != std::mem::size_of::<HitResult>()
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
