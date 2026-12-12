//! C ABI 1 for viewport navigation mapping, RMB drag/delay state machine, and view math (#367).
//!
//! Exports (8):
//! - `narwhal_ui_nav_abi`
//! - `narwhal_ui_nav_map`
//! - `narwhal_ui_nav_rmb_step`
//! - `narwhal_ui_nav_is_competitor`
//! - `narwhal_ui_nav_mmb_message`
//! - `narwhal_ui_nav_tables`
//! - `narwhal_ui_view_math`
//! - `narwhal_ui_view_scene_extent`
//!
//! Status codes:
//! - 0: success (`STATUS_OK`)
//! - 1: invalid descriptor / pointer / alignment / size / aliasing / argument (`STATUS_ARG`)
//! - 3: output buffer too short or resource bound exceeded (`STATUS_SHORT`)

use crate::navigation::{
    blender_op, is_implemented, is_rmb_competitor, mmb_action, mmb_message, navigation_tables_json,
    rmb_action, rmb_move_step, rmb_release_action, scroll_action, validate_context_menu_delay_ms,
    MmbMode, NavAction, DEFAULT_CONTEXT_MENU_DELAY_MS_F64, MOD_MASK, RMB_DRAG_THRESHOLD_PX,
};
use crate::view_math::{
    clip_range_for, clip_range_needs_update, ortho_pixsize, pixels_per_unit_from_points,
    project_ortho_point, quat_close, quat_to_label, scene_extent_from_boxes, zoom_1to1_distance,
    ORTHO_DISTANCE,
};

pub const STATUS_OK: u32 = 0;
pub const STATUS_ARG: u32 = 1;
pub const STATUS_SHORT: u32 = 3;

pub const NAV_OP_RMB_ACTION: u32 = 0;
pub const NAV_OP_MMB_ACTION: u32 = 1;
pub const NAV_OP_SCROLL_ACTION: u32 = 2;
pub const NAV_OP_ACTION_INFO: u32 = 3;

pub const RMB_STEP_MOVE: u32 = 0;
pub const RMB_STEP_RELEASE: u32 = 1;
pub const RMB_STEP_VALIDATE_DELAY: u32 = 2;

pub const RMB_FLAG_DEFAULT_THRESHOLD: u32 = 1 << 0;
pub const RMB_FLAG_DEFAULT_DELAY: u32 = 1 << 1;
const RMB_FLAG_MASK: u32 = RMB_FLAG_DEFAULT_THRESHOLD | RMB_FLAG_DEFAULT_DELAY;

pub const VIEW_OP_QUAT_CLOSE: u32 = 0;
pub const VIEW_OP_QUAT_TO_LABEL: u32 = 1;
pub const VIEW_OP_CLIP_RANGE: u32 = 2;
pub const VIEW_OP_CLIP_NEEDS_UPDATE: u32 = 3;
pub const VIEW_OP_ORTHO_PIXSIZE: u32 = 4;
pub const VIEW_OP_PROJECT_ORTHO: u32 = 5;
pub const VIEW_OP_ZOOM_1TO1: u32 = 6;
pub const VIEW_OP_PIXELS_PER_UNIT: u32 = 7;

const MAX_STR_BYTES: usize = 4096;
const MAX_SCENE_BOXES: usize = 1_048_576;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavActionReply {
    pub action: u32,
    pub blender_op: u32,
    pub implemented: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RmbStepRequest {
    pub op: u32,
    pub flags: u32,
    pub delay_ms_int: i64,
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RmbStepReply {
    pub outcome: u32,
    pub valid: u32,
    pub delay_ms_int: i64,
    pub moved_px: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewMathRequest {
    pub op: u32,
    pub flags: u32,
    pub v: [f64; 10],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewMathReply {
    pub code: u32,
    pub flag: u32,
    pub out0: f64,
    pub out1: f64,
}

const _: () = {
    assert!(std::mem::size_of::<NavActionReply>() == 16);
    assert!(std::mem::align_of::<NavActionReply>() == 4);
    assert!(std::mem::size_of::<RmbStepRequest>() == 64);
    assert!(std::mem::align_of::<RmbStepRequest>() == 8);
    assert!(std::mem::size_of::<RmbStepReply>() == 24);
    assert!(std::mem::align_of::<RmbStepReply>() == 8);
    assert!(std::mem::size_of::<ViewMathRequest>() == 88);
    assert!(std::mem::align_of::<ViewMathRequest>() == 8);
    assert!(std::mem::size_of::<ViewMathReply>() == 24);
    assert!(std::mem::align_of::<ViewMathReply>() == 8);
};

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
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_nav_abi() -> u32 {
    1
}

/// Pure navigation mapping queries (RMB, MMB, scroll, and action-to-operator lookup).
///
/// # Safety
/// `output` must be non-null, aligned, and writable for one `NavActionReply`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_nav_map(
    op: u32,
    arg0: u32,
    mods: u32,
    output: *mut NavActionReply,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<NavActionReply>()
        || mods & !MOD_MASK != 0
    {
        return STATUS_ARG;
    }
    let action = match op {
        NAV_OP_RMB_ACTION => {
            if arg0 > 1 {
                return STATUS_ARG;
            }
            rmb_action(arg0 != 0, mods)
        }
        NAV_OP_MMB_ACTION => mmb_action(MmbMode::from_code(arg0), mods),
        NAV_OP_SCROLL_ACTION => {
            if arg0 != 0 {
                return STATUS_ARG;
            }
            scroll_action(mods)
        }
        NAV_OP_ACTION_INFO => {
            if mods != 0 {
                return STATUS_ARG;
            }
            NavAction::from_code(arg0).unwrap_or(NavAction::None)
        }
        _ => return STATUS_ARG,
    };
    let reply = NavActionReply {
        action: action as u32,
        blender_op: blender_op(action) as u32,
        implemented: u32::from(is_implemented(action)),
        reserved: 0,
    };
    output.write(reply);
    STATUS_OK
}

/// RMB drag-threshold step, release-action classification, and context-menu delay validation.
///
/// # Safety
/// `request` and `output` must be non-null, aligned, non-overlapping, and valid for
/// `RmbStepRequest` and `RmbStepReply` respectively.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_nav_rmb_step(
    request: *const RmbStepRequest,
    request_bytes: usize,
    output: *mut RmbStepReply,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(request, 1)
        || request_bytes != std::mem::size_of::<RmbStepRequest>()
        || !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<RmbStepReply>()
    {
        return STATUS_ARG;
    }
    let (Some(req_r), Some(out_r)) = (byte_range(request, 1), byte_range(output.cast_const(), 1))
    else {
        return STATUS_ARG;
    };
    if overlaps(req_r, out_r) {
        return STATUS_ARG;
    }
    let req = *request;
    if req.flags & !RMB_FLAG_MASK != 0 {
        return STATUS_ARG;
    }
    let reply = match req.op {
        RMB_STEP_MOVE => {
            if req.flags & RMB_FLAG_DEFAULT_DELAY != 0 {
                return STATUS_ARG;
            }
            let threshold = if req.flags & RMB_FLAG_DEFAULT_THRESHOLD != 0 {
                RMB_DRAG_THRESHOLD_PX
            } else {
                req.f
            };
            let Some((moved, outcome)) =
                rmb_move_step(req.a, req.b, req.c, req.d, req.e, threshold)
            else {
                return STATUS_ARG;
            };
            RmbStepReply {
                outcome: outcome as u32,
                valid: 1,
                delay_ms_int: 0,
                moved_px: moved,
            }
        }
        RMB_STEP_RELEASE => {
            let delay = if req.flags & RMB_FLAG_DEFAULT_DELAY != 0 {
                DEFAULT_CONTEXT_MENU_DELAY_MS_F64
            } else {
                req.c
            };
            let threshold = if req.flags & RMB_FLAG_DEFAULT_THRESHOLD != 0 {
                RMB_DRAG_THRESHOLD_PX
            } else {
                req.d
            };
            let outcome = rmb_release_action(req.a, req.b, delay, threshold);
            RmbStepReply {
                outcome: outcome as u32,
                valid: 1,
                delay_ms_int: 0,
                moved_px: req.b,
            }
        }
        RMB_STEP_VALIDATE_DELAY => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            match validate_context_menu_delay_ms(req.delay_ms_int) {
                Some(v) => RmbStepReply {
                    outcome: 0,
                    valid: 1,
                    delay_ms_int: v,
                    moved_px: 0.0,
                },
                None => RmbStepReply {
                    outcome: 0,
                    valid: 0,
                    delay_ms_int: 0,
                    moved_px: 0.0,
                },
            }
        }
        _ => return STATUS_ARG,
    };
    output.write(reply);
    STATUS_OK
}

/// Check whether `(keymap, idname)` is a Blender keymap item competing with RMB navigation.
///
/// # Safety
/// `output` must be non-null, aligned, and writable for one `u32`, and must not overlap
/// either input byte buffer. Non-empty input buffers must be readable UTF-8 bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_nav_is_competitor(
    keymap: *const u8,
    keymap_len: usize,
    idname: *const u8,
    idname_len: usize,
    output: *mut u32,
) -> u32 {
    if !raw_span_is_valid(keymap, keymap_len)
        || !raw_span_is_valid(idname, idname_len)
        || !raw_span_is_valid(output.cast_const(), 1)
    {
        return STATUS_ARG;
    }
    if keymap_len > MAX_STR_BYTES || idname_len > MAX_STR_BYTES {
        return STATUS_SHORT;
    }
    let (Some(km_r), Some(id_r), Some(out_r)) = (
        byte_range(keymap, keymap_len),
        byte_range(idname, idname_len),
        byte_range(output.cast_const(), 1),
    ) else {
        return STATUS_ARG;
    };
    if overlaps(km_r, out_r) || overlaps(id_r, out_r) {
        return STATUS_ARG;
    }
    let km_bytes = if keymap_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(keymap, keymap_len)
    };
    let id_bytes = if idname_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(idname, idname_len)
    };
    let (Ok(km_str), Ok(id_str)) = (std::str::from_utf8(km_bytes), std::str::from_utf8(id_bytes))
    else {
        return STATUS_ARG;
    };
    output.write(u32::from(is_rmb_competitor(km_str, id_str)));
    STATUS_OK
}

/// Query the MMB refusal message for `mode`.
///
/// Writes the required UTF-8 byte length to `*out_len` (0 when `mode` is a valid view mode).
/// When a message is needed and `out_buf` is null or `out_cap < needed`, returns `STATUS_SHORT`
/// (3) after writing `*out_len`, without touching `out_buf`.
///
/// # Safety
/// `out_len` must be non-null, aligned, and writable for one `usize`. For nonzero `mode_len`,
/// `mode` must be readable for `mode_len` UTF-8 bytes. For nonzero `out_cap`, `out_buf` must
/// be writable for `out_cap` bytes. All buffers must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_nav_mmb_message(
    mode: *const u8,
    mode_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> u32 {
    if !raw_span_is_valid(mode, mode_len)
        || !raw_span_is_valid(out_len.cast_const(), 1)
        || (out_cap != 0 && !raw_span_is_valid(out_buf.cast_const(), out_cap))
    {
        return STATUS_ARG;
    }
    if mode_len > MAX_STR_BYTES {
        return STATUS_SHORT;
    }
    let (Some(mode_r), Some(buf_r), Some(len_r)) = (
        byte_range(mode, mode_len),
        byte_range(out_buf.cast_const(), out_cap),
        byte_range(out_len.cast_const(), 1),
    ) else {
        return STATUS_ARG;
    };
    if overlaps(mode_r, buf_r) || overlaps(mode_r, len_r) || overlaps(buf_r, len_r) {
        return STATUS_ARG;
    }
    let mode_bytes = if mode_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(mode, mode_len)
    };
    let Ok(mode_str) = std::str::from_utf8(mode_bytes) else {
        return STATUS_ARG;
    };
    let Some(msg) = mmb_message(mode_str) else {
        out_len.write(0);
        return STATUS_OK;
    };
    let msg_bytes = msg.as_bytes();
    out_len.write(msg_bytes.len());
    if out_buf.is_null() || out_cap < msg_bytes.len() {
        return STATUS_SHORT;
    }
    std::ptr::copy_nonoverlapping(msg_bytes.as_ptr(), out_buf, msg_bytes.len());
    STATUS_OK
}

/// Dump the authoritative Rust-owned navigation decision tables and defaults as UTF-8 JSON.
///
/// Writes the required byte length to `*out_len`. When `out_buf` is null or `out_cap < needed`,
/// returns `STATUS_SHORT` (3) without touching `out_buf`.
///
/// # Safety
/// `out_len` must be non-null, aligned, and writable for one `usize`. For nonzero `out_cap`,
/// `out_buf` must be writable for `out_cap` bytes and must not overlap `out_len`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_nav_tables(
    out_buf: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> u32 {
    if !raw_span_is_valid(out_len.cast_const(), 1)
        || (out_cap != 0 && !raw_span_is_valid(out_buf.cast_const(), out_cap))
    {
        return STATUS_ARG;
    }
    let (Some(buf_r), Some(len_r)) = (
        byte_range(out_buf.cast_const(), out_cap),
        byte_range(out_len.cast_const(), 1),
    ) else {
        return STATUS_ARG;
    };
    if overlaps(buf_r, len_r) {
        return STATUS_ARG;
    }
    let payload = navigation_tables_json();
    let bytes = payload.as_bytes();
    out_len.write(bytes.len());
    if out_buf.is_null() || out_cap < bytes.len() {
        return STATUS_SHORT;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
    STATUS_OK
}

/// Pure view-math dispatch (`quat_close`, `quat_to_label`, `clip_range_for`,
/// `clip_range_needs_update`, `ortho_pixsize`, `project_ortho_point`, `zoom_1to1_distance`,
/// `pixels_per_unit_from_points`).
///
/// # Safety
/// `request` and `output` must be non-null, aligned, non-overlapping, and valid for
/// `ViewMathRequest` and `ViewMathReply` respectively.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_math(
    request: *const ViewMathRequest,
    request_bytes: usize,
    output: *mut ViewMathReply,
    output_bytes: usize,
) -> u32 {
    if !raw_span_is_valid(request, 1)
        || request_bytes != std::mem::size_of::<ViewMathRequest>()
        || !raw_span_is_valid(output.cast_const(), 1)
        || output_bytes != std::mem::size_of::<ViewMathReply>()
    {
        return STATUS_ARG;
    }
    let (Some(req_r), Some(out_r)) = (byte_range(request, 1), byte_range(output.cast_const(), 1))
    else {
        return STATUS_ARG;
    };
    if overlaps(req_r, out_r) {
        return STATUS_ARG;
    }
    let req = *request;
    let v = req.v;
    let reply = match req.op {
        VIEW_OP_QUAT_CLOSE => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            let a = [v[0], v[1], v[2], v[3]];
            let b = [v[4], v[5], v[6], v[7]];
            let tol = v[8];
            ViewMathReply {
                code: 0,
                flag: u32::from(quat_close(a, b, tol)),
                out0: 0.0,
                out1: 0.0,
            }
        }
        VIEW_OP_QUAT_TO_LABEL => {
            if req.flags > 1 {
                return STATUS_ARG;
            }
            let q = [v[0], v[1], v[2], v[3]];
            let tol = v[4];
            let label = quat_to_label(q, req.flags != 0, tol);
            ViewMathReply {
                code: label as u32,
                flag: 1,
                out0: 0.0,
                out1: 0.0,
            }
        }
        VIEW_OP_CLIP_RANGE => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            let (start, end) = clip_range_for(v[0], [v[1], v[2], v[3]], v[4], [v[5], v[6], v[7]]);
            ViewMathReply {
                code: 0,
                flag: 1,
                out0: start,
                out1: end,
            }
        }
        VIEW_OP_CLIP_NEEDS_UPDATE => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            let needs = clip_range_needs_update(v[0], v[1], v[2], v[3]);
            ViewMathReply {
                code: 0,
                flag: u32::from(needs),
                out0: 0.0,
                out1: 0.0,
            }
        }
        VIEW_OP_ORTHO_PIXSIZE => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            let ps = ortho_pixsize(v[0], v[1], v[2], v[3], v[4]);
            ViewMathReply {
                code: 0,
                flag: u32::from(ps > 0.0),
                out0: ps,
                out1: 0.0,
            }
        }
        VIEW_OP_PROJECT_ORTHO => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            let (px, py) = project_ortho_point([v[0], v[1], v[2]], v[3], v[4], v[5], v[6], v[7]);
            ViewMathReply {
                code: 0,
                flag: 1,
                out0: px,
                out1: py,
            }
        }
        VIEW_OP_ZOOM_1TO1 => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            match zoom_1to1_distance(v[0], v[1], v[2], v[3], v[4], v[5]) {
                Some(d) => ViewMathReply {
                    code: 0,
                    flag: 1,
                    out0: d,
                    out1: 0.0,
                },
                None => ViewMathReply {
                    code: 0,
                    flag: 0,
                    out0: ORTHO_DISTANCE,
                    out1: 0.0,
                },
            }
        }
        VIEW_OP_PIXELS_PER_UNIT => {
            if req.flags != 0 {
                return STATUS_ARG;
            }
            match pixels_per_unit_from_points([v[0], v[1], v[2]], [v[3], v[4], v[5]], v[6]) {
                Some(ppu) => ViewMathReply {
                    code: 0,
                    flag: 1,
                    out0: ppu,
                    out1: 0.0,
                },
                None => ViewMathReply {
                    code: 0,
                    flag: 0,
                    out0: 0.0,
                    out1: 0.0,
                },
            }
        }
        _ => return STATUS_ARG,
    };
    output.write(reply);
    STATUS_OK
}

/// Merge `[-grid_extent, +grid_extent]^3` with `box_count` world-space AABBs into
/// `out_center[3]` and `*out_radius`.
///
/// # Safety
/// `out_center` must be aligned and writable for 3 `f64` values; `out_radius` must be
/// aligned and writable for 1 `f64`. For nonzero `box_count`, `mins` and `maxs` must
/// each be aligned and readable for `box_count * 3` `f64` values. Output buffers must
/// not overlap each other or any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_scene_extent(
    grid_extent: f64,
    mins: *const f64,
    maxs: *const f64,
    box_count: usize,
    out_center: *mut f64,
    out_radius: *mut f64,
) -> u32 {
    if box_count > MAX_SCENE_BOXES {
        return STATUS_SHORT;
    }
    let Some(coord_count) = box_count.checked_mul(3) else {
        return STATUS_ARG;
    };
    if !raw_span_is_valid(mins, coord_count)
        || !raw_span_is_valid(maxs, coord_count)
        || !raw_span_is_valid(out_center.cast_const(), 3)
        || !raw_span_is_valid(out_radius.cast_const(), 1)
    {
        return STATUS_ARG;
    }
    let (Some(min_r), Some(max_r), Some(cen_r), Some(rad_r)) = (
        byte_range(mins, coord_count),
        byte_range(maxs, coord_count),
        byte_range(out_center.cast_const(), 3),
        byte_range(out_radius.cast_const(), 1),
    ) else {
        return STATUS_ARG;
    };
    if overlaps(min_r, cen_r)
        || overlaps(min_r, rad_r)
        || overlaps(max_r, cen_r)
        || overlaps(max_r, rad_r)
        || overlaps(cen_r, rad_r)
    {
        return STATUS_ARG;
    }
    let mins_slice = if coord_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(mins, coord_count)
    };
    let maxs_slice = if coord_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(maxs, coord_count)
    };
    let Some((center, radius)) = scene_extent_from_boxes(grid_extent, mins_slice, maxs_slice)
    else {
        return STATUS_ARG;
    };
    std::ptr::copy_nonoverlapping(center.as_ptr(), out_center, 3);
    out_radius.write(radius);
    STATUS_OK
}
