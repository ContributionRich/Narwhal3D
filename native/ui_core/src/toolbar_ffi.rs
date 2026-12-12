//! Additive toolbar tab-row, scroll-layout & button presentation C ABI 1 (#371).
//!
//! Exports:
//! - `narwhal_ui_toolbar_abi`
//! - `narwhal_ui_toolbar_apply` (create/publish/destroy immutable revisioned snapshots)
//! - `narwhal_ui_toolbar_read` (revision-checked immutable draw/hit cells)
//! - `narwhal_ui_toolbar_hit` (revision-checked hit test against the exact same snapshot)
//! - `narwhal_ui_toolbar_query` (stateless JSON queries for scroll indicator, context grid,
//!   bounded scroll, category icon, macro/activation lines, hover text, metadata, coverage)
//!
//! Status codes:
//! - 0: success
//! - 1: invalid descriptor / pointer / size / aliasing / argument (no mutation)
//! - 2: stale or unknown handle / stale revision / schema error
//! - 3: resource bound / short capacity / range / exhaustion
//! - 4: poisoned registry / embedded content error

use crate::toolbar::{
    build_category_boxes_snapshot, build_category_scroll_snapshot, build_context_scroll_snapshot,
    build_scroll_cells_snapshot, build_tab_row_snapshot, query, Rect, ToolbarCell,
    ToolbarCellInput, ToolbarHit, ToolbarSnapshot, HIT_FLAG_MASK, MAX_ITEMS, MAX_QUERY_BYTES,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;

pub const OP_CREATE_CATEGORY_SCROLL: u32 = 0;
pub const OP_PUBLISH_CATEGORY_SCROLL: u32 = 1;
pub const OP_CREATE_CONTEXT_SCROLL: u32 = 2;
pub const OP_PUBLISH_CONTEXT_SCROLL: u32 = 3;
pub const OP_CREATE_TAB_ROW: u32 = 4;
pub const OP_CREATE_CATEGORY_BOXES: u32 = 5;
pub const OP_CREATE_SCROLL_CELLS: u32 = 6;
pub const OP_DESTROY: u32 = 7;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToolbarRequest {
    pub op: u32,
    pub flags: u32,
    pub count: u64,
    pub columns: u64,
    pub viewport: Rect,
    pub offset: f64,
    pub x_offset: f64,
    pub item_size: f64,
    pub gap: f64,
    pub pad: f64,
    pub width: f64,
    pub x0: f64,
    pub row_top: f64,
    pub row_h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToolbarReply {
    pub handle: u64,
    pub revision: u64,
    pub cell_count: u64,
    pub total: u64,
    pub hidden: u64,
    pub offset: f64,
    pub max_offset: f64,
    pub content_extent: f64,
    pub x_offset: f64,
    pub max_x_offset: f64,
    pub content_width: f64,
    pub viewport: Rect,
    pub row_top: f64,
    pub row_h: f64,
}

const _: () = {
    assert!(std::mem::size_of::<ToolbarCellInput>() == 40);
    assert!(std::mem::align_of::<ToolbarCellInput>() == 8);
    assert!(std::mem::size_of::<ToolbarCell>() == 72);
    assert!(std::mem::align_of::<ToolbarCell>() == 8);
    assert!(std::mem::size_of::<ToolbarHit>() == 80);
    assert!(std::mem::align_of::<ToolbarHit>() == 8);
    assert!(std::mem::size_of::<ToolbarRequest>() == 128);
    assert!(std::mem::align_of::<ToolbarRequest>() == 8);
    assert!(std::mem::size_of::<ToolbarReply>() == 136);
    assert!(std::mem::align_of::<ToolbarReply>() == 8);
};

struct Entry {
    revision: u64,
    snapshot: Arc<ToolbarSnapshot>,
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

fn reply_from(handle: u64, snap: &ToolbarSnapshot) -> ToolbarReply {
    ToolbarReply {
        handle,
        revision: snap.revision,
        cell_count: snap.cells.len() as u64,
        total: snap.total,
        hidden: snap.hidden,
        offset: snap.offset,
        max_offset: snap.max_offset,
        content_extent: snap.content_extent,
        x_offset: snap.x_offset,
        max_x_offset: snap.max_x_offset,
        content_width: snap.content_width,
        viewport: snap.viewport,
        row_top: snap.row_top,
        row_h: snap.row_h,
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
pub extern "C" fn narwhal_ui_toolbar_abi() -> u32 {
    1
}

/// Create, publish a new immutable revisioned snapshot, or destroy a toolbar layout handle.
///
/// Overlapping input/output descriptors are rejected with status `1` before any read or write.
///
/// # Safety
/// For non-overlapping descriptors, `request` and `output` must be aligned and valid for
/// `ToolbarRequest` and `ToolbarReply`; for nonzero `width_count` / `cell_count`, `widths` /
/// `cells` must be aligned and readable for their stated counts.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_toolbar_apply(
    handle: u64,
    request: *const ToolbarRequest,
    request_bytes: usize,
    widths: *const f64,
    width_count: usize,
    cells: *const ToolbarCellInput,
    cell_count: usize,
    output: *mut ToolbarReply,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(request, 1)
        || request_bytes != std::mem::size_of::<ToolbarRequest>()
        || !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<ToolbarReply>()
        || !raw_span_is_valid(widths, width_count)
        || !raw_span_is_valid(cells, cell_count)
    {
        return 1;
    }
    let Some(req_r) = byte_range(request, 1) else {
        return 1;
    };
    let Some(out_r) = byte_range(output.cast_const(), 1) else {
        return 1;
    };
    let Some(w_r) = byte_range(widths, width_count) else {
        return 1;
    };
    let Some(c_r) = byte_range(cells, cell_count) else {
        return 1;
    };
    if overlaps(req_r, out_r) || overlaps(w_r, out_r) || overlaps(c_r, out_r) {
        return 1;
    }
    if width_count > MAX_ITEMS || cell_count > MAX_ITEMS {
        return 3;
    }

    let req = *request;
    if req.flags != 0 {
        return 1;
    }

    if req.op == OP_DESTROY {
        if width_count != 0 || cell_count != 0 || handle == 0 {
            return 1;
        }
        let Ok(mut reg) = registry().lock() else {
            return 4;
        };
        if reg.entries.remove(&handle).is_none() {
            return 2;
        }
        std::ptr::write(output, ToolbarReply::default());
        return 0;
    }

    let is_publish = matches!(
        req.op,
        OP_PUBLISH_CATEGORY_SCROLL | OP_PUBLISH_CONTEXT_SCROLL
    );
    let is_create = matches!(
        req.op,
        OP_CREATE_CATEGORY_SCROLL
            | OP_CREATE_CONTEXT_SCROLL
            | OP_CREATE_TAB_ROW
            | OP_CREATE_CATEGORY_BOXES
            | OP_CREATE_SCROLL_CELLS
    );
    if !is_create && !is_publish {
        return 1;
    }
    if is_create && handle != 0 {
        return 1;
    }
    if is_publish && handle == 0 {
        return 1;
    }
    if req.op != OP_CREATE_TAB_ROW && width_count != 0 {
        return 1;
    }
    if req.op != OP_CREATE_SCROLL_CELLS && cell_count != 0 {
        return 1;
    }

    let width_slice = if width_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(widths, width_count)
    };
    let cell_slice = if cell_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(cells, cell_count)
    };

    let build = |rev: u64| -> Result<ToolbarSnapshot, u32> {
        match req.op {
            OP_CREATE_CATEGORY_SCROLL | OP_PUBLISH_CATEGORY_SCROLL => {
                let count = usize::try_from(req.count).map_err(|_| 3u32)?;
                build_category_scroll_snapshot(
                    rev,
                    count,
                    req.viewport,
                    req.offset,
                    req.item_size,
                    req.gap,
                    req.pad,
                )
            }
            OP_CREATE_CONTEXT_SCROLL | OP_PUBLISH_CONTEXT_SCROLL => {
                let count = usize::try_from(req.count).map_err(|_| 3u32)?;
                let columns = usize::try_from(req.columns).map_err(|_| 1u32)?;
                build_context_scroll_snapshot(
                    rev,
                    count,
                    req.viewport,
                    req.offset,
                    req.item_size,
                    columns,
                    req.gap,
                    req.pad,
                    req.x_offset,
                )
            }
            OP_CREATE_TAB_ROW => {
                build_tab_row_snapshot(rev, width_slice, req.width, req.pad, req.row_top, req.row_h)
            }
            OP_CREATE_CATEGORY_BOXES => {
                let count = usize::try_from(req.count).map_err(|_| 3u32)?;
                build_category_boxes_snapshot(
                    rev,
                    count,
                    req.width,
                    req.item_size,
                    req.gap,
                    req.x0,
                    req.row_top,
                    req.row_h,
                )
            }
            OP_CREATE_SCROLL_CELLS => build_scroll_cells_snapshot(rev, req.viewport, cell_slice),
            _ => Err(1),
        }
    };

    let Ok(mut reg) = registry().lock() else {
        return 4;
    };
    if is_create {
        if reg.entries.len() >= MAX_HANDLES {
            return 3;
        }
        let Some(id) = reg.next.checked_add(1) else {
            return 3;
        };
        let snap = match build(1) {
            Ok(s) => Arc::new(s),
            Err(rc) => return rc,
        };
        let reply = reply_from(id, &snap);
        reg.next = id;
        reg.entries.insert(
            id,
            Entry {
                revision: 1,
                snapshot: snap,
            },
        );
        std::ptr::write(output, reply);
        0
    } else {
        let Some(entry) = reg.entries.get_mut(&handle) else {
            return 2;
        };
        let Some(next_rev) = entry.revision.checked_add(1) else {
            return 3;
        };
        let snap = match build(next_rev) {
            Ok(s) => Arc::new(s),
            Err(rc) => return rc,
        };
        let reply = reply_from(handle, &snap);
        entry.revision = next_rev;
        entry.snapshot = snap;
        std::ptr::write(output, reply);
        0
    }
}

/// Read draw/hit cells from an immutable revisioned snapshot.
///
/// Sizing query: `start == 0`, `output == NULL`, `capacity == 0` writes `*total` and returns `0`.
/// Rejects stale/unknown handles or mismatched `revision` with status `2`.
/// Rejects overlapping `output` and `total` buffers with status `1` before any write.
///
/// # Safety
/// `total` must be nonnull and aligned. For nonzero `capacity`, `output` must be aligned and
/// writable for `capacity` contiguous `ToolbarCell` values, non-overlapping with `total`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_toolbar_read(
    handle: u64,
    revision: u64,
    start: usize,
    output: *mut ToolbarCell,
    capacity: usize,
    total: *mut usize,
) -> u32 {
    if !raw_span_is_valid(total.cast_const(), 1)
        || !raw_span_is_valid(output.cast_const(), capacity)
    {
        return 1;
    }
    if capacity == 0 && !output.is_null() && !raw_span_is_valid(output.cast_const(), 1) {
        return 1;
    }
    let Some(tot_r) = byte_range(total.cast_const(), 1) else {
        return 1;
    };
    let Some(out_r) = byte_range(output.cast_const(), capacity) else {
        return 1;
    };
    if overlaps(out_r, tot_r) {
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
    std::ptr::write(total, snap.cells.len());
    if capacity == 0 && output.is_null() && start == 0 {
        return 0;
    }
    if start > snap.cells.len() || capacity > snap.cells.len() - start {
        return 3;
    }
    if capacity != 0 {
        std::ptr::copy_nonoverlapping(snap.cells.as_ptr().add(start), output, capacity);
    }
    0
}

/// Hit-test `(x, y)` against the exact immutable snapshot for `(handle, revision)`.
///
/// Rejects stale/unknown handles or mismatched `revision` with status `2`.
/// Rejects non-finite coordinates, unknown flags, or wrong `output_bytes` with status `1`.
///
/// # Safety
/// `output` must be aligned and writable for one `ToolbarHit`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_toolbar_hit(
    handle: u64,
    revision: u64,
    x: f64,
    y: f64,
    flags: u32,
    pad: f64,
    mark: f64,
    hot: f64,
    output: *mut ToolbarHit,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<ToolbarHit>()
        || flags & !HIT_FLAG_MASK != 0
        || !x.is_finite()
        || !y.is_finite()
        || !pad.is_finite()
        || !mark.is_finite()
        || !hot.is_finite()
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
    std::ptr::write(output, snap.hit(x, y, flags, pad, mark, hot));
    0
}

/// Stateless, deterministic two-pass JSON query for toolbar helpers.
///
/// Status: `0` OK, `1` descriptor/op/overlap, `2` schema, `3` budget/short capacity, `4` content error.
/// Checks all null, alignment, overflow, and pairwise buffer overlaps strictly BEFORE any read/write.
///
/// # Safety
/// `required` must be nonnull and aligned; `input` must be readable for `input_len` bytes;
/// when `capacity > 0`, `output` must be writable for `capacity` bytes. None may overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_toolbar_query(
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !raw_span_is_valid(required.cast_const(), 1)
            || input_len == 0
            || !raw_span_is_valid(input, input_len)
            || !raw_span_is_valid(output.cast_const(), capacity)
        {
            return 1;
        }
        let Some(in_r) = byte_range(input, input_len) else {
            return 1;
        };
        let Some(out_r) = byte_range(output.cast_const(), capacity) else {
            return 1;
        };
        let Some(req_r) = byte_range(required.cast_const(), 1) else {
            return 1;
        };
        if overlaps(in_r, out_r) || overlaps(in_r, req_r) || overlaps(out_r, req_r) {
            return 1;
        }
        std::ptr::write(required, 0);
        if input_len > MAX_QUERY_BYTES || capacity > MAX_QUERY_BYTES {
            return 3;
        }
        let payload = std::slice::from_raw_parts(input, input_len);
        let bytes = match query(op, payload) {
            Ok(b) => b,
            Err(rc) => return rc,
        };
        std::ptr::write(required, bytes.len());
        if output.is_null() && capacity == 0 {
            return 0;
        }
        if capacity < bytes.len() {
            return 3;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        0
    }))
    .unwrap_or(4)
}
