//! C ABI for command-bar text selection (`cmdbar_select.rs`). Stateless: the host
//! owns one zero-initialised `NarwhalCmdbarSelect` (64 bytes) per selectable area.
//!
//! - `narwhal_ui_cmdbar_select_abi` -> 1
//! - `narwhal_ui_cmdbar_select_press` (returns the click count 1..3 in `out_clicks`)
//! - `narwhal_ui_cmdbar_select_drag`, `_release`, `_clear`
//! - `narwhal_ui_cmdbar_select_range` (ordered range; `out_has` 0/1)
//! - `narwhal_ui_cmdbar_select_row_span` (one row's `[lo, hi)`; `out_has` 0/1)
//! - `narwhal_ui_text_word_bounds` (the double-click word unit at a caret index)
//!
//! Text is UTF-32 code points, the editor's index domain. Status: 0 OK, 1 bad pointer.

use crate::cmdbar_select::{word_bounds, SelectState};

const _: () = assert!(std::mem::size_of::<SelectState>() == 64);

fn text_ok(ptr: *const u32, len: usize) -> bool {
    len == 0
        || (!ptr.is_null()
            && (ptr as usize).is_multiple_of(std::mem::align_of::<u32>())
            && len <= (isize::MAX as usize) / 4)
}

unsafe fn text<'a>(ptr: *const u32, len: usize) -> &'a [u32] {
    if len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    }
}

fn out_ok<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[no_mangle]
pub extern "C" fn narwhal_ui_cmdbar_select_abi() -> u32 {
    1
}

/// # Safety
/// `state` valid for read/write; `text` valid for `len` code points.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_cmdbar_select_press(
    state: *mut SelectState,
    text_ptr: *const u32,
    len: usize,
    raw_row: i64,
    col: i64,
    rows: i64,
    time_ms: f64,
    x: f32,
    y: f32,
    multi_ms: f64,
    slop: f32,
    out_clicks: *mut u32,
) -> u32 {
    if !out_ok(state) || !out_ok(out_clicks) || !text_ok(text_ptr, len) {
        return 1;
    }
    let s = &mut *state;
    let clicks = s.press(
        text(text_ptr, len),
        raw_row,
        col,
        rows,
        time_ms,
        x,
        y,
        multi_ms,
        slop,
    );
    out_clicks.write(clicks);
    0
}

/// # Safety
/// As `narwhal_ui_cmdbar_select_press`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_select_drag(
    state: *mut SelectState,
    text_ptr: *const u32,
    len: usize,
    raw_row: i64,
    col: i64,
    rows: i64,
) -> u32 {
    if !out_ok(state) || !text_ok(text_ptr, len) {
        return 1;
    }
    (*state).drag(text(text_ptr, len), raw_row, col, rows);
    0
}

/// # Safety
/// `state` valid for read/write.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_select_release(state: *mut SelectState) -> u32 {
    if !out_ok(state) {
        return 1;
    }
    (*state).release();
    0
}

/// # Safety
/// `state` valid for read/write.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_select_clear(state: *mut SelectState) -> u32 {
    if !out_ok(state) {
        return 1;
    }
    (*state).clear();
    0
}

/// # Safety
/// `state` readable; `out` valid for 4 `i64`; `out_has` for one `u32`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_select_range(
    state: *const SelectState,
    out: *mut i64,
    out_has: *mut u32,
) -> u32 {
    if !out_ok(state.cast_mut()) || !out_ok(out) || !out_ok(out_has) {
        return 1;
    }
    match (*state).range() {
        Some((a, b, c, d)) => {
            out.write(a);
            out.add(1).write(b);
            out.add(2).write(c);
            out.add(3).write(d);
            out_has.write(1);
        }
        None => out_has.write(0),
    }
    0
}

/// # Safety
/// `state` readable; `out` valid for 2 `u64`; `out_has` for one `u32`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_select_row_span(
    state: *const SelectState,
    row: i64,
    len: usize,
    out: *mut u64,
    out_has: *mut u32,
) -> u32 {
    if !out_ok(state.cast_mut()) || !out_ok(out) || !out_ok(out_has) {
        return 1;
    }
    match (*state).row_span(row, len) {
        Some((lo, hi)) => {
            out.write(lo as u64);
            out.add(1).write(hi as u64);
            out_has.write(1);
        }
        None => out_has.write(0),
    }
    0
}

/// # Safety
/// `text` valid for `len` code points; `out` valid for 2 `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_text_word_bounds(
    text_ptr: *const u32,
    len: usize,
    index: i64,
    out: *mut u64,
) -> u32 {
    if !text_ok(text_ptr, len) || !out_ok(out) {
        return 1;
    }
    let (lo, hi) = word_bounds(text(text_ptr, len), index);
    out.write(lo as u64);
    out.add(1).write(hi as u64);
    0
}
