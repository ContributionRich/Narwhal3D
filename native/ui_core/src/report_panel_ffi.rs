//! C ABI 1 for the Bug Report panel model (#363).
//!
//! GPL-3.0-or-later.
//!
//! Exports:
//! - `narwhal_ui_report_panel_abi`
//! - `narwhal_ui_report_panel_layout_v1`
//! - `narwhal_ui_report_panel_interact_v1`
//! - `narwhal_ui_report_panel_chip_rows_v1`
//! - `narwhal_ui_report_panel_text_op_v1`
//!
//! Status codes:
//! - 0: OK
//! - 1: invalid descriptor / pointer / alignment / overlap / UTF-8 / flags / bound
//! - 3: output buffer too short (`*out_count` / `*out_len` receives required length; no output buffer writes)

use crate::report_panel::{
    click_transition, compute_layout, compute_text_view, hit_test, key_transition, line_at_y,
    pack_chip_rows, run_text_op, ReportChipPlacement, ReportPanelAction, ReportPanelLayout,
    ReportPanelState, ACTION_NONE, STATE_FLAG_DRAGGING, STATE_FLAG_MASK,
};

pub const STATUS_OK: u32 = 0;
pub const STATUS_INVALID: u32 = 1;
pub const STATUS_SHORT: u32 = 3;

pub const MAX_CHIPS: usize = 4096;
pub const MAX_TEXT_OP_INPUT: usize = 16 * 1024 * 1024;

pub const INTERACT_HIT: u32 = 0;
pub const INTERACT_CLICK: u32 = 1;
pub const INTERACT_KEY: u32 = 2;
pub const INTERACT_TEXT_VIEW: u32 = 3;
pub const INTERACT_LINE_AT_Y: u32 = 4;
pub const INTERACT_DRAG_CHECK: u32 = 5;
pub const INTERACT_RELEASE: u32 = 6;

const _: () = {
    assert!(std::mem::size_of::<ReportPanelLayout>() == 320);
    assert!(std::mem::align_of::<ReportPanelLayout>() == 8);
    assert!(std::mem::size_of::<ReportPanelState>() == 32);
    assert!(std::mem::align_of::<ReportPanelState>() == 8);
    assert!(std::mem::size_of::<ReportPanelAction>() == 64);
    assert!(std::mem::align_of::<ReportPanelAction>() == 8);
    assert!(std::mem::size_of::<ReportChipPlacement>() == 24);
    assert!(std::mem::align_of::<ReportChipPlacement>() == 8);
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
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[inline]
fn rect_is_finite(r: [f64; 4]) -> bool {
    r[0].is_finite() && r[1].is_finite() && r[2].is_finite() && r[3].is_finite()
}

fn layout_is_finite(lay: &ReportPanelLayout) -> bool {
    rect_is_finite(lay.title)
        && rect_is_finite(lay.category)
        && rect_is_finite(lay.box_rect)
        && lay.checks.iter().all(|&r| rect_is_finite(r))
        && rect_is_finite(lay.submit)
        && rect_is_finite(lay.status)
}

#[no_mangle]
pub extern "C" fn narwhal_ui_report_panel_abi() -> u32 {
    1
}

/// Compute the Bug Report panel layout for `(x0, y0, x1, y1)` at `scale`.
///
/// # Safety
/// `out_layout` must be non-null, aligned, and writable for one `ReportPanelLayout`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_report_panel_layout_v1(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    scale: f64,
    out_layout: *mut ReportPanelLayout,
    layout_bytes: usize,
) -> u32 {
    if out_layout.is_null()
        || !raw_span_is_valid(out_layout, 1)
        || layout_bytes != std::mem::size_of::<ReportPanelLayout>()
        || !x0.is_finite()
        || !y0.is_finite()
        || !x1.is_finite()
        || !y1.is_finite()
        || !scale.is_finite()
    {
        return STATUS_INVALID;
    }
    let lay = compute_layout([x0, y0, x1, y1], scale);
    out_layout.write(lay);
    STATUS_OK
}

/// Execute a Bug Report panel hit-test, click, key, text-view, drag-check, or release transition.
///
/// # Safety
/// - `out_action` must be non-null, aligned, and writable for one `ReportPanelAction`.
/// - When required by `op`, `layout` must be aligned and readable for one `ReportPanelLayout`,
///   and `state` must be aligned and readable/writable for one `ReportPanelState`.
/// - No two provided pointers may overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_report_panel_interact_v1(
    op: u32,
    layout: *const ReportPanelLayout,
    layout_bytes: usize,
    state: *mut ReportPanelState,
    state_bytes: usize,
    x: f64,
    y: f64,
    flags: u32,
    arg0: i64,
    arg1: i64,
    out_action: *mut ReportPanelAction,
    action_bytes: usize,
) -> u32 {
    if op > INTERACT_RELEASE
        || out_action.is_null()
        || !raw_span_is_valid(out_action, 1)
        || action_bytes != std::mem::size_of::<ReportPanelAction>()
        || !x.is_finite()
        || !y.is_finite()
    {
        return STATUS_INVALID;
    }

    let needs_layout = matches!(op, INTERACT_HIT | INTERACT_CLICK | INTERACT_TEXT_VIEW);
    let needs_state = matches!(
        op,
        INTERACT_CLICK
            | INTERACT_KEY
            | INTERACT_TEXT_VIEW
            | INTERACT_LINE_AT_Y
            | INTERACT_DRAG_CHECK
            | INTERACT_RELEASE
    );

    if needs_layout
        && (layout.is_null()
            || !raw_span_is_valid(layout, 1)
            || layout_bytes != std::mem::size_of::<ReportPanelLayout>())
    {
        return STATUS_INVALID;
    }
    if needs_state
        && (state.is_null()
            || !raw_span_is_valid(state, 1)
            || state_bytes != std::mem::size_of::<ReportPanelState>())
    {
        return STATUS_INVALID;
    }

    let r_action = match byte_range(out_action, 1) {
        Some(r) => r,
        None => return STATUS_INVALID,
    };
    let r_layout = if needs_layout {
        match byte_range(layout, 1) {
            Some(r) => r,
            None => return STATUS_INVALID,
        }
    } else {
        (0, 0)
    };
    let r_state = if needs_state {
        match byte_range(state, 1) {
            Some(r) => r,
            None => return STATUS_INVALID,
        }
    } else {
        (0, 0)
    };
    if ranges_overlap(r_layout, r_state)
        || ranges_overlap(r_layout, r_action)
        || ranges_overlap(r_state, r_action)
    {
        return STATUS_INVALID;
    }

    let lay_val = if needs_layout {
        let l = *layout;
        if !layout_is_finite(&l) {
            return STATUS_INVALID;
        }
        l
    } else {
        ReportPanelLayout::default()
    };

    let mut st = if needs_state {
        let s = *state;
        if s.focus > 1
            || (s.flags & !STATE_FLAG_MASK) != 0
            || s.reserved != 0
            || !s.goal_x.is_finite()
        {
            return STATUS_INVALID;
        }
        s
    } else {
        ReportPanelState::default()
    };

    let action = match op {
        INTERACT_HIT => {
            if flags != 0 {
                return STATUS_INVALID;
            }
            let (kind, ident) = hit_test(&lay_val, x, y);
            ReportPanelAction {
                code: kind,
                detail: ident,
                ..Default::default()
            }
        }
        INTERACT_CLICK => {
            if (flags & !3) != 0 {
                return STATUS_INVALID;
            }
            let log_ok = (flags & 1) != 0;
            let has_view = (flags & 2) != 0;
            click_transition(&lay_val, &mut st, x, y, log_ok, has_view)
        }
        INTERACT_KEY => {
            if (flags & !3) != 0 || arg0 < 0 || arg0 > u32::MAX as i64 {
                return STATUS_INVALID;
            }
            let has_measure_width = (flags & 2) != 0;
            let span_count = st.scroll;
            key_transition(&mut st, arg0 as u32, has_measure_width, x, arg1, span_count)
        }
        INTERACT_TEXT_VIEW => {
            if flags != 0 || arg1 < 0 {
                return STATUS_INVALID;
            }
            compute_text_view(lay_val.box_rect, x, arg0, arg1, &mut st)
        }
        INTERACT_LINE_AT_Y => {
            if flags != 0 || y <= 0.0 {
                return STATUS_INVALID;
            }
            // x = view_top, y = view_line_h, st.goal_x = click_y, st.scroll = view_first
            let line = line_at_y(st.scroll, x, y, st.goal_x);
            ReportPanelAction {
                code: ACTION_NONE,
                result_i64: line,
                ..Default::default()
            }
        }
        INTERACT_DRAG_CHECK => {
            if flags != 0 {
                return STATUS_INVALID;
            }
            let active = st.focus != 0 && (st.flags & STATE_FLAG_DRAGGING) != 0;
            ReportPanelAction {
                code: u32::from(active),
                ..Default::default()
            }
        }
        INTERACT_RELEASE => {
            if flags != 0 {
                return STATUS_INVALID;
            }
            st.flags &= !STATE_FLAG_DRAGGING;
            ReportPanelAction {
                code: ACTION_NONE,
                ..Default::default()
            }
        }
        _ => return STATUS_INVALID,
    };

    if needs_state {
        state.write(st);
    }
    out_action.write(action);
    STATUS_OK
}

/// Pack chip labels into rows using exact host-measured widths.
///
/// # Safety
/// - `out_count` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `label_count`, `label_widths` must be aligned and readable for `label_count` `f64`s.
/// - For nonzero `out_capacity`, `out_chips` must be aligned and writable for `out_capacity` `ReportChipPlacement`s.
/// - Output buffers must not overlap each other or `label_widths`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_report_panel_chip_rows_v1(
    width: f64,
    gap: f64,
    label_pad: f64,
    label_widths: *const f64,
    label_count: usize,
    out_chips: *mut ReportChipPlacement,
    out_capacity: usize,
    out_count: *mut usize,
) -> u32 {
    if label_count > MAX_CHIPS
        || !width.is_finite()
        || !gap.is_finite()
        || !label_pad.is_finite()
        || out_count.is_null()
        || !raw_span_is_valid(out_count, 1)
        || !raw_span_is_valid(label_widths, label_count)
        || !raw_span_is_valid(out_chips, out_capacity)
    {
        return STATUS_INVALID;
    }

    let (Some(r_in), Some(r_out), Some(r_cnt)) = (
        byte_range(label_widths, label_count),
        byte_range(out_chips, out_capacity),
        byte_range(out_count, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) || ranges_overlap(r_in, r_cnt) || ranges_overlap(r_out, r_cnt) {
        return STATUS_INVALID;
    }

    let widths = if label_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(label_widths, label_count)
    };
    if widths.iter().any(|w| !w.is_finite()) {
        return STATUS_INVALID;
    }

    let packed = pack_chip_rows(width, widths, gap, label_pad);
    out_count.write(packed.len());
    if out_capacity < packed.len() {
        return STATUS_SHORT;
    }
    if !packed.is_empty() {
        std::ptr::copy_nonoverlapping(packed.as_ptr(), out_chips, packed.len());
    }
    STATUS_OK
}

/// Run a pure UTF-8/JSON text operation (numbering, open count, file_rel, format_report,
/// github_title, github_body, github_issue_url).
///
/// # Safety
/// - `out_len` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `input_len`, `input_utf8` must be readable for `input_len` initialized bytes.
/// - For nonzero `out_capacity`, `out_utf8` must be writable for `out_capacity` bytes.
/// - Output buffers must not overlap each other or `input_utf8`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_report_panel_text_op_v1(
    op: u32,
    input_utf8: *const u8,
    input_len: usize,
    out_utf8: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> u32 {
    if input_len > MAX_TEXT_OP_INPUT
        || out_len.is_null()
        || !raw_span_is_valid(out_len, 1)
        || !raw_span_is_valid(input_utf8, input_len)
        || !raw_span_is_valid(out_utf8, out_capacity)
    {
        return STATUS_INVALID;
    }

    let (Some(r_in), Some(r_out), Some(r_len)) = (
        byte_range(input_utf8, input_len),
        byte_range(out_utf8, out_capacity),
        byte_range(out_len, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) || ranges_overlap(r_in, r_len) || ranges_overlap(r_out, r_len) {
        return STATUS_INVALID;
    }

    let raw = if input_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(input_utf8, input_len)
    };
    let Ok(input_str) = std::str::from_utf8(raw) else {
        return STATUS_INVALID;
    };
    let Ok(result) = run_text_op(op, input_str) else {
        return STATUS_INVALID;
    };
    let bytes = result.as_bytes();
    out_len.write(bytes.len());
    if out_capacity < bytes.len() {
        return STATUS_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_utf8, bytes.len());
    }
    STATUS_OK
}
