//! Additive viewport chrome layout & snapshot C ABI 1 (#369, #212).
//!
//! Exports:
//! - `narwhal_ui_viewport_chrome_abi`
//! - `narwhal_ui_viewport_chrome_apply` (op 0 = create+publish, 1 = publish, 2 = destroy)
//! - `narwhal_ui_viewport_chrome_read` (revision-checked immutable draw items)
//! - `narwhal_ui_viewport_chrome_hit` (revision-checked hit test against exact snapshot)
//! - `narwhal_ui_viewport_chrome_cycle_tab` (revision-checked tab wheel cycling)
//!
//! Status codes:
//! - 0: success
//! - 1: invalid descriptor / pointer / alignment / size / aliasing / argument (no mutation)
//! - 2: stale or unknown handle / stale revision
//! - 3: resource bound / range / exhaustion (`ERR_SHORT`)
//! - 4: poisoned registry

use crate::viewport_chrome::{
    build_snapshot, validate_inputs, Point, Rect, Segment, ViewportChromeHit, ViewportChromeItem,
    ViewportChromeOsnapInput, ViewportChromeParams, ViewportChromeSnapshot, ViewportChromeTabInput,
    HIT_MASK_ALL, MAX_OSNAP_ROWS, MAX_TABS,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;

pub const OP_CREATE: u32 = 0;
pub const OP_PUBLISH: u32 = 1;
pub const OP_DESTROY: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportChromeRequest {
    pub op: u32,
    pub flags: u32,
    pub region_w: f64,
    pub region_h: f64,
    pub text_w: f64,
    pub text_h: f64,
    pub label_pad: f64,
    pub chip_pad_x: f64,
    pub chip_pad_y: f64,
    pub arrow_w: f64,
    pub arrow_half: f64,
    pub arrow_h: f64,
    pub corner_size: f64,
    pub corner_inset: f64,
    pub explicit_title_rect: Rect,
    pub explicit_corner_rect: Rect,
    pub tab_strip_x0: f64,
    pub tab_strip_y: f64,
    pub tab_h: f64,
    pub tab_pad_x: f64,
    pub tab_gap: f64,
    pub osnap_x0: f64,
    pub osnap_y_bottom: f64,
    pub osnap_width: f64,
    pub osnap_row_h: f64,
    pub osnap_title_h: f64,
    pub osnap_pad: f64,
    pub osnap_box: f64,
    pub osnap_row_count_override: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportChromeReply {
    pub handle: u64,
    pub revision: u64,
    pub item_count: u64,
    pub tab_count: u64,
    pub osnap_row_count: u64,
    pub corner_glyph_count: u32,
    pub present_mask: u32,
    pub baseline_y: f64,
    pub title_rect: Rect,
    pub arrow_rect: Rect,
    pub menu_rect: Rect,
    pub arrow_triangle: [Point; 3],
    pub corner_rect: Rect,
    pub corner_glyph_segments: [Segment; 6],
    pub osnap_panel_rect: Rect,
    pub osnap_header_rect: Rect,
    pub osnap_total_height: f64,
}

const _: () = {
    assert!(std::mem::size_of::<ViewportChromeTabInput>() == 32);
    assert!(std::mem::align_of::<ViewportChromeTabInput>() == 8);
    assert!(std::mem::size_of::<ViewportChromeOsnapInput>() == 40);
    assert!(std::mem::align_of::<ViewportChromeOsnapInput>() == 8);
    assert!(std::mem::size_of::<ViewportChromeRequest>() == 272);
    assert!(std::mem::align_of::<ViewportChromeRequest>() == 8);
    assert!(std::mem::size_of::<ViewportChromeReply>() == 496);
    assert!(std::mem::align_of::<ViewportChromeReply>() == 8);
    assert!(std::mem::size_of::<ViewportChromeItem>() == 80);
    assert!(std::mem::align_of::<ViewportChromeItem>() == 8);
    assert!(std::mem::size_of::<ViewportChromeHit>() == 56);
    assert!(std::mem::align_of::<ViewportChromeHit>() == 8);
};

struct Entry {
    revision: u64,
    snapshot: Arc<ViewportChromeSnapshot>,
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

fn reply_from(handle: u64, snap: &ViewportChromeSnapshot) -> ViewportChromeReply {
    ViewportChromeReply {
        handle,
        revision: snap.revision,
        item_count: snap.items.len() as u64,
        tab_count: snap.tab_count,
        osnap_row_count: snap.osnap_row_count,
        corner_glyph_count: snap.corner_glyph_count,
        present_mask: snap.present_mask,
        baseline_y: snap.baseline_y,
        title_rect: snap.title_rect,
        arrow_rect: snap.arrow_rect,
        menu_rect: snap.menu_rect,
        arrow_triangle: snap.arrow_triangle,
        corner_rect: snap.corner_rect,
        corner_glyph_segments: snap.corner_glyph_segments,
        osnap_panel_rect: snap.osnap_panel_rect,
        osnap_header_rect: snap.osnap_header_rect,
        osnap_total_height: snap.osnap_total_height,
    }
}

fn params_from(req: &ViewportChromeRequest) -> ViewportChromeParams {
    ViewportChromeParams {
        flags: req.flags,
        region_w: req.region_w,
        region_h: req.region_h,
        text_w: req.text_w,
        text_h: req.text_h,
        label_pad: req.label_pad,
        chip_pad_x: req.chip_pad_x,
        chip_pad_y: req.chip_pad_y,
        arrow_w: req.arrow_w,
        arrow_half: req.arrow_half,
        arrow_h: req.arrow_h,
        corner_size: req.corner_size,
        corner_inset: req.corner_inset,
        explicit_title_rect: req.explicit_title_rect,
        explicit_corner_rect: req.explicit_corner_rect,
        tab_strip_x0: req.tab_strip_x0,
        tab_strip_y: req.tab_strip_y,
        tab_h: req.tab_h,
        tab_pad_x: req.tab_pad_x,
        tab_gap: req.tab_gap,
        osnap_x0: req.osnap_x0,
        osnap_y_bottom: req.osnap_y_bottom,
        osnap_width: req.osnap_width,
        osnap_row_h: req.osnap_row_h,
        osnap_title_h: req.osnap_title_h,
        osnap_pad: req.osnap_pad,
        osnap_box: req.osnap_box,
        osnap_row_count_override: req.osnap_row_count_override,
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
pub extern "C" fn narwhal_ui_viewport_chrome_abi() -> u32 {
    1
}

/// Create, publish a new immutable revisioned snapshot, or destroy a viewport chrome handle.
///
/// Overlapping input/output descriptors are checked and rejected with status `1` before
/// any buffer read or write.
///
/// # Safety
/// For non-overlapping descriptors, `request` and `output` must be aligned and valid for
/// `ViewportChromeRequest` and `ViewportChromeReply` respectively; for nonzero counts,
/// `tabs` and `osnap_rows` must be aligned and readable for their respective initialized elements.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_viewport_chrome_apply(
    handle: u64,
    request: *const ViewportChromeRequest,
    request_bytes: usize,
    tabs: *const ViewportChromeTabInput,
    tab_count: usize,
    osnap_rows: *const ViewportChromeOsnapInput,
    osnap_count: usize,
    output: *mut ViewportChromeReply,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(request, 1)
        || request_bytes != std::mem::size_of::<ViewportChromeRequest>()
        || !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<ViewportChromeReply>()
        || !raw_span_is_valid(tabs, tab_count)
        || !raw_span_is_valid(osnap_rows, osnap_count)
    {
        return 1;
    }
    let Some(req_r) = byte_range(request, 1) else {
        return 1;
    };
    let Some(out_r) = byte_range(output.cast_const(), 1) else {
        return 1;
    };
    let Some(tab_r) = byte_range(tabs, tab_count) else {
        return 1;
    };
    let Some(osnap_r) = byte_range(osnap_rows, osnap_count) else {
        return 1;
    };
    if overlaps(req_r, out_r) || overlaps(tab_r, out_r) || overlaps(osnap_r, out_r) {
        return 1;
    }
    if tab_count > MAX_TABS || osnap_count > MAX_OSNAP_ROWS {
        return 3;
    }

    let req = *request;
    match req.op {
        OP_DESTROY => {
            if tab_count != 0 || osnap_count != 0 || req.flags != 0 || handle == 0 {
                return 1;
            }
            let Ok(mut reg) = registry().lock() else {
                return 4;
            };
            if reg.entries.remove(&handle).is_none() {
                return 2;
            }
            output.write(ViewportChromeReply::default());
            0
        }
        OP_CREATE | OP_PUBLISH => {
            if req.op == OP_CREATE && handle != 0 {
                return 1;
            }
            if req.op == OP_PUBLISH && handle == 0 {
                return 1;
            }
            let tab_slice = if tab_count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(tabs, tab_count)
            };
            let osnap_slice = if osnap_count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(osnap_rows, osnap_count)
            };
            let params = params_from(&req);
            if let Err(rc) = validate_inputs(&params, tab_slice, osnap_slice) {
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
                let snap = Arc::new(build_snapshot(1, &params, tab_slice, osnap_slice));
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
                let snap = Arc::new(build_snapshot(next_rev, &params, tab_slice, osnap_slice));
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

/// Read draw/hit items from an immutable revisioned viewport chrome snapshot.
///
/// Sizing query: `start == 0`, `output == NULL`, `capacity == 0` writes `*total` and returns 0.
/// Rejects stale/unknown handles or mismatched `revision` with status 2.
/// Overlapping `output` and `total` descriptors are rejected with status `1` before any write.
/// Returns status 3 (`ERR_SHORT`) after writing `*total` if `start` or `capacity` exceeds bounds.
///
/// # Safety
/// For non-overlapping descriptors, `total` must be nonnull and aligned, and for nonzero
/// `capacity` `output` must be aligned and writable for `capacity` contiguous
/// `ViewportChromeItem` values.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_viewport_chrome_read(
    handle: u64,
    revision: u64,
    start: usize,
    output: *mut ViewportChromeItem,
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
/// Rejects unknown `target_mask` bits, non-finite coordinates, or invalid `output` with status 1.
///
/// # Safety
/// `output` must be aligned and writable for one `ViewportChromeHit`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_viewport_chrome_hit(
    handle: u64,
    revision: u64,
    target_mask: u32,
    x: f64,
    y: f64,
    output: *mut ViewportChromeHit,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<ViewportChromeHit>()
        || (target_mask & !HIT_MASK_ALL != 0)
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
    output.write(snap.hit(target_mask, x, y));
    0
}

/// Cycle the tab strip on the exact immutable snapshot for `(handle, revision)`.
///
/// Skips any tab with `TAB_FLAG_ADD`. Writes `-1` if no non-Add tab exists.
/// Rejects stale/unknown handles or mismatched `revision` with status 2.
///
/// # Safety
/// `out_index` must be nonnull, aligned, and writable for one `i64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_viewport_chrome_cycle_tab(
    handle: u64,
    revision: u64,
    current_index: i64,
    delta: i64,
    out_index: *mut i64,
) -> u32 {
    if !raw_span_is_valid(out_index.cast_const(), 1) {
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
    out_index.write(snap.cycle_tab(current_index, delta));
    0
}
