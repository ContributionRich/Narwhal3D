//! C ABI 1 for the Layers panel (#374): list layout, bounded scrolling,
//! hit testing, Unicode casefold filtering, and interaction state machine.
//!
//! Exports:
//! - `narwhal_ui_layers_panel_abi`
//! - `narwhal_ui_layers_panel_layout`
//! - `narwhal_ui_layers_panel_hit`
//! - `narwhal_ui_layers_panel_filter`
//! - `narwhal_ui_layers_panel_interact`
//!
//! Status codes:
//! - 0: success
//! - 1: invalid descriptor / pointer / alignment / overlap / size / argument
//! - 3: short output buffer or resource bound exceeded (writes required counts where applicable)

use crate::layers_panel::{
    cell_rect, click_action, column_dividers, column_x, filter_layer_indices, finite_rect,
    hit_column, hit_row, layers_layout, layers_scroll_hit, layers_scroll_layout, list_layout,
    name_column_width, point_in_rect, press_step, rename_key_step, scroll_step, search_key_step,
    validate_metrics, LayersCell, LayersDivider, LayersMetrics, MAX_COLUMNS, MAX_LAYERS,
};

pub const LAYOUT_OP_LIST: u32 = 0;
pub const LAYOUT_OP_LAYERS: u32 = 1;
pub const LAYOUT_OP_SCROLL: u32 = 2;
pub const LAYOUT_OP_COLUMN_GEOM: u32 = 3;

pub const LAYOUT_FLAG_HAS_WIDTH: u32 = 1 << 0;

pub const HIT_OP_ROW: u32 = 0;
pub const HIT_OP_COLUMN: u32 = 1;
pub const HIT_OP_SCROLL: u32 = 2;
pub const HIT_OP_BOX: u32 = 3;
pub const HIT_OP_ROW_AND_COLUMN: u32 = 4;

pub const INTERACT_OP_PRESS: u32 = 0;
pub const INTERACT_OP_CLICK: u32 = 1;
pub const INTERACT_OP_RENAME_KEY: u32 = 2;
pub const INTERACT_OP_SEARCH_KEY: u32 = 3;
pub const INTERACT_OP_SCROLL_STEP: u32 = 4;

pub const INTERACT_FLAG_ACTIVE: u32 = 1 << 0;
pub const INTERACT_FLAG_SHIFT: u32 = 1 << 1;

const MAX_FILTER_BYTES: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersLayoutRequest {
    pub op: u32,
    pub flags: u32,
    pub body: [f64; 4],
    pub offset: f64,
    pub width: f64,
    pub n_rows: i64,
    pub column_index: i64,
    pub metrics: LayersMetrics,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersLayoutReply {
    pub has_search: u32,
    pub reserved: u32,
    pub search: [f64; 4],
    pub header: [f64; 4],
    pub viewport: [f64; 4],
    pub list: [f64; 4],
    pub cell_rect: [f64; 4],
    pub name_col_width: f64,
    pub col_x0: f64,
    pub col_x1: f64,
    pub offset: f64,
    pub max_offset: f64,
    pub content_extent: f64,
    pub total: u64,
    pub cell_count: u64,
    pub divider_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersHitRequest {
    pub op: u32,
    pub flags: u32,
    pub x: f64,
    pub y: f64,
    pub box_rect: [f64; 4],
    pub metrics: LayersMetrics,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersHitReply {
    pub hit: u32,
    pub reserved: u32,
    pub row_index: i64,
    pub column_index: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersInteractRequest {
    pub op: u32,
    pub flags: u32,
    pub row_index: i64,
    pub column_index: i64,
    pub row_count: i64,
    pub column_count: i64,
    pub key_kind: u32,
    pub reserved: u32,
    pub now: f64,
    pub last_click_time: f64,
    pub last_click_row: i64,
    pub double_click_seconds: f64,
    pub offset: f64,
    pub max_offset: f64,
    pub direction: f64,
    pub row_h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersInteractReply {
    pub action: u32,
    pub flags: u32,
    pub new_last_click_time: f64,
    pub new_last_click_row: i64,
    pub new_offset: f64,
}

fn aligned<T>(ptr: *const T) -> bool {
    !ptr.is_null() && (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

fn byte_range<T>(ptr: *const T, count: usize) -> Result<Option<(usize, usize)>, u32> {
    if count == 0 {
        return Ok(None);
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return Err(1);
    };
    let start = ptr as usize;
    let Some(end) = start.checked_add(bytes) else {
        return Err(1);
    };
    Ok(Some((start, end)))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_ui_layers_panel_abi() -> u32 {
    1
}

/// Compute Layers panel list layout, scroll layout, or column geometry.
///
/// # Safety
/// `request` and `reply_out` must be valid, aligned, and non-overlapping.
/// Optional slice pointers (`indices`, `cells_out`, `hit_cells_out`, `dividers_out`)
/// must be valid and aligned for their stated counts when non-zero, and output
/// buffers must not overlap each other or any input buffer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_layers_panel_layout(
    request: *const LayersLayoutRequest,
    request_bytes: usize,
    indices: *const i64,
    index_count: usize,
    cells_out: *mut LayersCell,
    hit_cells_out: *mut LayersCell,
    cell_capacity: usize,
    dividers_out: *mut LayersDivider,
    divider_capacity: usize,
    reply_out: *mut LayersLayoutReply,
    reply_bytes: usize,
) -> u32 {
    if !aligned(request)
        || request_bytes != std::mem::size_of::<LayersLayoutRequest>()
        || !aligned(reply_out.cast_const())
        || reply_bytes != std::mem::size_of::<LayersLayoutReply>()
    {
        return 1;
    }
    if index_count > MAX_LAYERS {
        return 3;
    }
    if (index_count != 0 && !aligned(indices))
        || (cell_capacity != 0
            && (!aligned(cells_out.cast_const())
                || (!hit_cells_out.is_null() && !aligned(hit_cells_out.cast_const()))))
        || (divider_capacity != 0 && !aligned(dividers_out.cast_const()))
    {
        return 1;
    }

    let Ok(req_r) = byte_range(request, 1) else {
        return 1;
    };
    let Ok(idx_r) = byte_range(indices, index_count) else {
        return 1;
    };
    let Ok(cells_r) = (if cells_out.is_null() {
        Ok(None)
    } else {
        byte_range(cells_out.cast_const(), cell_capacity)
    }) else {
        return 1;
    };
    let Ok(hit_r) = (if hit_cells_out.is_null() {
        Ok(None)
    } else {
        byte_range(hit_cells_out.cast_const(), cell_capacity)
    }) else {
        return 1;
    };
    let Ok(div_r) = (if dividers_out.is_null() {
        Ok(None)
    } else {
        byte_range(dividers_out.cast_const(), divider_capacity)
    }) else {
        return 1;
    };
    let Ok(rep_r) = byte_range(reply_out.cast_const(), 1) else {
        return 1;
    };

    // Check pairwise overlaps involving any output range.
    let outputs = [cells_r, hit_r, div_r, rep_r];
    let inputs = [req_r, idx_r];
    for (i, &out_a) in outputs.iter().enumerate() {
        for &inp in &inputs {
            if ranges_overlap(out_a, inp) {
                return 1;
            }
        }
        for &out_b in &outputs[i + 1..] {
            if ranges_overlap(out_a, out_b) {
                return 1;
            }
        }
    }

    let req = *request;
    if req.flags & !LAYOUT_FLAG_HAS_WIDTH != 0 || !finite_rect(req.body) {
        return 1;
    }
    if !validate_metrics(&req.metrics, req.op == LAYOUT_OP_SCROLL) {
        return 1;
    }

    match req.op {
        LAYOUT_OP_COLUMN_GEOM => {
            if index_count != 0 {
                return 1;
            }
            let width = if req.flags & LAYOUT_FLAG_HAS_WIDTH != 0 {
                if !req.width.is_finite() {
                    return 1;
                }
                Some(req.width)
            } else {
                None
            };
            let count = req.metrics.column_count as usize;
            let nw = name_column_width(width, count, &req.metrics);
            let (cx0, cx1) = column_x(req.column_index, width, count, &req.metrics);
            let cr = cell_rect(req.body, req.column_index, count, &req.metrics);
            let divs = column_dividers(count, width, &req.metrics);

            let reply = LayersLayoutReply {
                name_col_width: nw,
                col_x0: cx0,
                col_x1: cx1,
                cell_rect: cr,
                divider_count: divs.len() as u64,
                ..LayersLayoutReply::default()
            };
            reply_out.write(reply);

            if dividers_out.is_null() && divider_capacity == 0 {
                return 0;
            }
            if divider_capacity < divs.len() {
                return 3;
            }
            for (i, x) in divs.into_iter().enumerate() {
                dividers_out.add(i).write(LayersDivider {
                    x,
                    y0: 0.0,
                    y1: 0.0,
                });
            }
            0
        }
        LAYOUT_OP_LIST | LAYOUT_OP_LAYERS | LAYOUT_OP_SCROLL => {
            let out = if req.op == LAYOUT_OP_LIST {
                if index_count != 0 {
                    return 1;
                }
                list_layout(req.body, req.n_rows, &req.metrics)
            } else if req.op == LAYOUT_OP_LAYERS {
                if index_count != 0 {
                    return 1;
                }
                layers_layout(req.body, req.n_rows, &req.metrics)
            } else {
                let slice = if index_count == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(indices, index_count)
                };
                match layers_scroll_layout(req.body, slice, req.offset, &req.metrics) {
                    Ok(v) => v,
                    Err(code) => return code,
                }
            };

            let reply = LayersLayoutReply {
                has_search: u32::from(out.has_search),
                reserved: 0,
                search: out.search,
                header: out.header,
                viewport: out.viewport,
                list: out.list,
                cell_rect: [0.0; 4],
                name_col_width: 0.0,
                col_x0: 0.0,
                col_x1: 0.0,
                offset: out.offset,
                max_offset: out.max_offset,
                content_extent: out.content_extent,
                total: out.total,
                cell_count: out.cells.len() as u64,
                divider_count: out.dividers.len() as u64,
            };
            reply_out.write(reply);

            let sizing_only = cells_out.is_null()
                && hit_cells_out.is_null()
                && cell_capacity == 0
                && dividers_out.is_null()
                && divider_capacity == 0;
            if sizing_only {
                return 0;
            }
            if cell_capacity < out.cells.len() || divider_capacity < out.dividers.len() {
                return 3;
            }
            if !out.cells.is_empty() && cells_out.is_null() {
                return 1;
            }
            if !out.dividers.is_empty() && dividers_out.is_null() {
                return 1;
            }
            for (i, cell) in out.cells.iter().enumerate() {
                cells_out.add(i).write(*cell);
            }
            if !hit_cells_out.is_null() {
                for (i, hcell) in out.hit_cells.iter().enumerate() {
                    hit_cells_out.add(i).write(*hcell);
                }
            }
            for (i, div) in out.dividers.iter().enumerate() {
                dividers_out.add(i).write(*div);
            }
            0
        }
        _ => 1,
    }
}

/// Hit-test a point against recorded Layers panel boxes.
///
/// # Safety
/// `request` and `reply_out` must be valid, aligned, and non-overlapping.
/// `cells` / `hit_cells` must be valid and aligned when their counts are nonzero.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_layers_panel_hit(
    request: *const LayersHitRequest,
    request_bytes: usize,
    cells: *const LayersCell,
    cell_count: usize,
    hit_cells: *const LayersCell,
    hit_cell_count: usize,
    reply_out: *mut LayersHitReply,
    reply_bytes: usize,
) -> u32 {
    if !aligned(request)
        || request_bytes != std::mem::size_of::<LayersHitRequest>()
        || !aligned(reply_out.cast_const())
        || reply_bytes != std::mem::size_of::<LayersHitReply>()
    {
        return 1;
    }
    if cell_count > MAX_LAYERS || hit_cell_count > MAX_LAYERS {
        return 3;
    }
    if (cell_count != 0 && !aligned(cells)) || (hit_cell_count != 0 && !aligned(hit_cells)) {
        return 1;
    }
    let Ok(rep_r) = byte_range(reply_out.cast_const(), 1) else {
        return 1;
    };
    let Ok(req_r) = byte_range(request, 1) else {
        return 1;
    };
    let Ok(cells_r) = byte_range(cells, cell_count) else {
        return 1;
    };
    let Ok(hit_r) = byte_range(hit_cells, hit_cell_count) else {
        return 1;
    };
    if ranges_overlap(rep_r, req_r)
        || ranges_overlap(rep_r, cells_r)
        || ranges_overlap(rep_r, hit_r)
    {
        return 1;
    }

    let req = *request;
    if (req.flags & !INTERACT_FLAG_ACTIVE) != 0
        || !req.x.is_finite()
        || !req.y.is_finite()
        || !finite_rect(req.box_rect)
    {
        return 1;
    }
    if !validate_metrics(&req.metrics, false) {
        return 1;
    }
    let count = req.metrics.column_count as usize;
    let cells_slice = if cell_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(cells, cell_count)
    };
    let hit_slice = if hit_cell_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(hit_cells, hit_cell_count)
    };

    let reply = match req.op {
        HIT_OP_ROW => match hit_row(req.x, req.y, cells_slice) {
            Some(i) => LayersHitReply {
                hit: 1,
                reserved: 0,
                row_index: i as i64,
                column_index: -1,
            },
            None => LayersHitReply {
                hit: 0,
                reserved: 0,
                row_index: -1,
                column_index: -1,
            },
        },
        HIT_OP_COLUMN => match hit_column(req.x, req.box_rect, count, &req.metrics) {
            Some(c) => LayersHitReply {
                hit: 1,
                reserved: 0,
                row_index: -1,
                column_index: c as i64,
            },
            None => LayersHitReply {
                hit: 0,
                reserved: 0,
                row_index: -1,
                column_index: -1,
            },
        },
        HIT_OP_SCROLL => {
            match layers_scroll_hit(req.x, req.y, cells_slice, hit_slice, count, &req.metrics) {
                Some((idx, col)) => LayersHitReply {
                    hit: 1,
                    reserved: 0,
                    row_index: idx,
                    column_index: col as i64,
                },
                None => LayersHitReply {
                    hit: 0,
                    reserved: 0,
                    row_index: -1,
                    column_index: -1,
                },
            }
        }
        HIT_OP_BOX => {
            let active = req.flags & INTERACT_FLAG_ACTIVE != 0;
            let hit = active && point_in_rect(req.x, req.y, req.box_rect);
            LayersHitReply {
                hit: u32::from(hit),
                reserved: 0,
                row_index: -1,
                column_index: -1,
            }
        }
        HIT_OP_ROW_AND_COLUMN => {
            if let Some(i) = hit_row(req.x, req.y, cells_slice) {
                if let Some(col) = hit_column(req.x, cells_slice[i].rect, count, &req.metrics) {
                    LayersHitReply {
                        hit: 1,
                        reserved: 0,
                        row_index: i as i64,
                        column_index: col as i64,
                    }
                } else {
                    LayersHitReply {
                        hit: 0,
                        reserved: 0,
                        row_index: -1,
                        column_index: -1,
                    }
                }
            } else {
                LayersHitReply {
                    hit: 0,
                    reserved: 0,
                    row_index: -1,
                    column_index: -1,
                }
            }
        }
        _ => return 1,
    };
    reply_out.write(reply);
    0
}

/// Filter layer names by `query` using Unicode full casefolding.
///
/// `name_offsets` must contain `name_count + 1` monotonically non-decreasing byte
/// offsets into `names_utf8` with `name_offsets[0] == 0` and
/// `name_offsets[name_count] == names_len`.
///
/// Sizing query: `out_indices == NULL && out_capacity == 0` writes `*out_count` and returns 0.
///
/// # Safety
/// All non-null pointers must be valid, aligned, and non-overlapping between outputs and inputs.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_layers_panel_filter(
    query_utf8: *const u8,
    query_len: usize,
    names_utf8: *const u8,
    names_len: usize,
    name_offsets: *const u64,
    name_count: usize,
    out_indices: *mut u64,
    out_capacity: usize,
    out_count: *mut usize,
) -> u32 {
    if !aligned(out_count.cast_const()) {
        return 1;
    }
    if query_len > MAX_FILTER_BYTES || names_len > MAX_FILTER_BYTES || name_count > MAX_LAYERS {
        return 3;
    }
    if (query_len != 0 && query_utf8.is_null())
        || (names_len != 0 && names_utf8.is_null())
        || (name_count != 0 && !aligned(name_offsets))
        || (out_capacity != 0 && !aligned(out_indices.cast_const()))
    {
        return 1;
    }

    let Ok(q_r) = byte_range(query_utf8, query_len) else {
        return 1;
    };
    let Ok(n_r) = byte_range(names_utf8, names_len) else {
        return 1;
    };
    let Ok(off_r) = (if name_count == 0 {
        Ok(None)
    } else {
        byte_range(name_offsets, name_count + 1)
    }) else {
        return 1;
    };
    let Ok(out_r) = (if out_indices.is_null() {
        Ok(None)
    } else {
        byte_range(out_indices.cast_const(), out_capacity)
    }) else {
        return 1;
    };
    let Ok(cnt_r) = byte_range(out_count.cast_const(), 1) else {
        return 1;
    };
    for &inp in &[q_r, n_r, off_r] {
        if ranges_overlap(out_r, inp) || ranges_overlap(cnt_r, inp) {
            return 1;
        }
    }
    if ranges_overlap(out_r, cnt_r) {
        return 1;
    }

    let query_bytes = if query_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(query_utf8, query_len)
    };
    let Ok(query_str) = std::str::from_utf8(query_bytes) else {
        return 1;
    };
    let names_bytes = if names_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(names_utf8, names_len)
    };

    let mut names_vec: Vec<&str> = Vec::with_capacity(name_count);
    if name_count > 0 {
        let offsets = std::slice::from_raw_parts(name_offsets, name_count + 1);
        if offsets[0] != 0 || offsets[name_count] as usize != names_len {
            return 1;
        }
        for pair in offsets.windows(2) {
            let a = pair[0] as usize;
            let b = pair[1] as usize;
            if a > b || b > names_len {
                return 1;
            }
            let Ok(s) = std::str::from_utf8(&names_bytes[a..b]) else {
                return 1;
            };
            names_vec.push(s);
        }
    } else if names_len != 0 {
        return 1;
    }

    let matches = filter_layer_indices(&names_vec, query_str);
    out_count.write(matches.len());

    if out_indices.is_null() && out_capacity == 0 {
        return 0;
    }
    if out_capacity < matches.len() {
        return 3;
    }
    if !matches.is_empty() && out_indices.is_null() {
        return 1;
    }
    for (i, idx) in matches.into_iter().enumerate() {
        out_indices.add(i).write(idx);
    }
    0
}

/// Evaluate one Layers panel interaction step (press, click, rename key, search key, scroll).
///
/// # Safety
/// `request` and `reply_out` must be valid, aligned, and non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_layers_panel_interact(
    request: *const LayersInteractRequest,
    request_bytes: usize,
    reply_out: *mut LayersInteractReply,
    reply_bytes: usize,
) -> u32 {
    if !aligned(request)
        || request_bytes != std::mem::size_of::<LayersInteractRequest>()
        || !aligned(reply_out.cast_const())
        || reply_bytes != std::mem::size_of::<LayersInteractReply>()
    {
        return 1;
    }
    let Ok(req_r) = byte_range(request, 1) else {
        return 1;
    };
    let Ok(rep_r) = byte_range(reply_out.cast_const(), 1) else {
        return 1;
    };
    if ranges_overlap(req_r, rep_r) {
        return 1;
    }

    let req = *request;
    if req.reserved != 0 || (req.flags & !(INTERACT_FLAG_ACTIVE | INTERACT_FLAG_SHIFT)) != 0 {
        return 1;
    }
    if req.column_count < 0 || req.column_count as usize > MAX_COLUMNS || req.row_count < 0 {
        return 1;
    }

    let reply = match req.op {
        INTERACT_OP_PRESS => {
            if !req.now.is_finite()
                || !req.last_click_time.is_finite()
                || !req.double_click_seconds.is_finite()
                || req.double_click_seconds < 0.0
            {
                return 1;
            }
            let out = press_step(
                req.row_index,
                req.column_index,
                req.row_count,
                req.column_count,
                req.now,
                req.last_click_time,
                req.last_click_row,
                req.double_click_seconds,
                req.flags & INTERACT_FLAG_ACTIVE != 0,
            );
            LayersInteractReply {
                action: out.action,
                flags: out.flags,
                new_last_click_time: out.new_last_click_time,
                new_last_click_row: out.new_last_click_row,
                new_offset: 0.0,
            }
        }
        INTERACT_OP_CLICK => {
            let act = click_action(
                req.row_index,
                req.column_index,
                req.row_count,
                req.column_count,
            );
            LayersInteractReply {
                action: act,
                flags: 0,
                new_last_click_time: 0.0,
                new_last_click_row: -1,
                new_offset: 0.0,
            }
        }
        INTERACT_OP_RENAME_KEY => {
            let out = rename_key_step(
                req.flags & INTERACT_FLAG_ACTIVE != 0,
                req.key_kind,
                req.flags & INTERACT_FLAG_SHIFT != 0,
            );
            LayersInteractReply {
                action: out.action,
                flags: out.flags,
                new_last_click_time: 0.0,
                new_last_click_row: -1,
                new_offset: 0.0,
            }
        }
        INTERACT_OP_SEARCH_KEY => {
            let out = search_key_step(
                req.flags & INTERACT_FLAG_ACTIVE != 0,
                req.key_kind,
                req.flags & INTERACT_FLAG_SHIFT != 0,
            );
            LayersInteractReply {
                action: out.action,
                flags: out.flags,
                new_last_click_time: 0.0,
                new_last_click_row: -1,
                new_offset: 0.0,
            }
        }
        INTERACT_OP_SCROLL_STEP => {
            if !req.offset.is_finite()
                || !req.max_offset.is_finite()
                || !req.direction.is_finite()
                || !req.row_h.is_finite()
                || req.row_h <= 0.0
            {
                return 1;
            }
            LayersInteractReply {
                action: 0,
                flags: 0,
                new_last_click_time: 0.0,
                new_last_click_row: -1,
                new_offset: scroll_step(req.offset, req.max_offset, req.direction, req.row_h),
            }
        }
        _ => return 1,
    };

    reply_out.write(reply);
    0
}
