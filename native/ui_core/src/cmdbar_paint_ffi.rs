//! R4 command-bar paint C ABI 1 (OURS). The application publishes plain values when they
//! change; this library paints at the host's request and answers hit tests against what
//! it painted.
//!
//! Status codes: 0 ok, 1 malformed argument or publication (nothing changed),
//! 2 nothing painted / not ready, 5 output buffer too small (`*needed` written).
//!
//! Selection (ABI 2): `which` is 0 none, 1 history, 2 input line; points are region-local.
use crate::cmdbar_paint::{self, PAINTED, STATE};
use crate::cmdbar_paint_select as select;

#[no_mangle]
pub extern "C" fn narwhal_ui_cmdbar_paint_abi() -> u32 {
    // 2: + text selection over the painted history rows and input line (#1028).
    2
}

/// Apply one JSON publication (any subset of the state parts).
///
/// # Safety
/// `json` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_publish(json: *const u8, len: usize) -> u32 {
    if json.is_null() || len == 0 || len > 64 * 1024 * 1024 {
        return 1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(json, len) };
    let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let current = guard.clone().unwrap_or_default();
    match cmdbar_paint::apply(&current, bytes) {
        Ok(next) => {
            *guard = Some(next);
            0
        }
        Err(_) => 1,
    }
}

unsafe fn write_out(data: &[u8], out: *mut u8, capacity: usize, needed: *mut usize) -> u32 {
    if needed.is_null() {
        return 1;
    }
    unsafe { needed.write(data.len()) };
    if out.is_null() || capacity < data.len() {
        return 5;
    }
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()) };
    0
}

/// JSON of the last paint (boxes, scroll, prompt line) into `out`.
///
/// # Safety
/// `out` must be writable for `capacity` bytes (or null), `needed` writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_info(
    out: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> u32 {
    let data = cmdbar_paint::painted_json(&PAINTED.lock().unwrap_or_else(|p| p.into_inner()));
    unsafe { write_out(&data, out, capacity, needed) }
}

/// What is under region-local (x, y) in the last paint: kind (0 none, 1 option, 2 tab)
/// and the index into the painted `option_names` / `tab_names`.
///
/// # Safety
/// `kind` and `index` must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_hit(
    x: f64,
    y: f64,
    kind: *mut u32,
    index: *mut i64,
) -> u32 {
    if kind.is_null() || index.is_null() || !x.is_finite() || !y.is_finite() {
        return 1;
    }
    let painted = PAINTED.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let (k, i) = cmdbar_paint::hit(&painted, x, y);
    unsafe {
        kind.write(k);
        index.write(i);
    }
    0
}

/// Paint the current state for a `width` x `height` region exactly as the host's
/// request would, into `out` (qualification: compare with a reference list).
///
/// # Safety
/// `out` must be writable for `capacity` bytes (or null), `needed` writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_preview(
    width: u32,
    height: u32,
    out: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> u32 {
    let request = crate::host_hooks::RegionPaintRequest {
        width,
        height,
        ..Default::default()
    };
    match cmdbar_paint::region_painter(&request) {
        Some(data) => unsafe { write_out(&data, out, capacity, needed) },
        None => 2,
    }
}

/// A left press at region-local (x, y) at `time_ms` (monotonic): starts a text selection
/// on the history row or input line under it and clears the other selections. Writes
/// which text was pressed (0 when none) and the click count (1 char, 2 word, 3 line).
///
/// # Safety
/// `which` and `clicks` must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_press(
    x: f64,
    y: f64,
    time_ms: f64,
    which: *mut u32,
    clicks: *mut u32,
) -> u32 {
    if which.is_null()
        || clicks.is_null()
        || !x.is_finite()
        || !y.is_finite()
        || !time_ms.is_finite()
    {
        return 1;
    }
    match cmdbar_paint::with_selection(|st, p, sel, m| select::press(st, p, sel, m, x, y, time_ms))
    {
        Some((w, c)) => {
            unsafe {
                which.write(w);
                clicks.write(c);
            }
            0
        }
        None => 2,
    }
}

/// The pointer moved to region-local (x, y): extend a held text selection. Writes the
/// live drag's text (0 when no drag is live).
///
/// # Safety
/// `which` must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_drag(
    x: f64,
    y: f64,
    which: *mut u32,
) -> u32 {
    if which.is_null() || !x.is_finite() || !y.is_finite() {
        return 1;
    }
    match cmdbar_paint::with_selection(|st, p, sel, m| select::drag(st, p, sel, m, x, y)) {
        Some(w) => {
            unsafe { which.write(w) };
            0
        }
        None => 2,
    }
}

/// End a live text drag. Writes the drag's text (0 when none was live).
///
/// # Safety
/// `which` must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_release(which: *mut u32) -> u32 {
    if which.is_null() {
        return 1;
    }
    let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let w = guard
        .as_mut()
        .map_or(0, |s| select::release(&mut s.text_select));
    unsafe { which.write(w) };
    0
}

/// Drop every text selection except `keep` (0 none, 1 history, 2 input) and any drag.
/// Writes 1 to `changed` when a visible selection went away.
///
/// # Safety
/// `changed` must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_clear(keep: u32, changed: *mut u32) -> u32 {
    if changed.is_null() || keep > select::WHICH_INPUT {
        return 1;
    }
    let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let c = guard
        .as_mut()
        .is_some_and(|s| select::clear(&mut s.text_select, keep));
    unsafe { changed.write(u32::from(c)) };
    0
}

/// State of the text selection: the live drag (0 none) and the input-line range for the
/// application's text field (`has` 0: no range, `caret` is the caret column).
///
/// # Safety
/// Every pointer must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_state(
    drag: *mut u32,
    has: *mut u32,
    lo: *mut i64,
    hi: *mut i64,
    caret: *mut i64,
) -> u32 {
    if drag.is_null() || has.is_null() || lo.is_null() || hi.is_null() || caret.is_null() {
        return 1;
    }
    let sel = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|s| s.text_select)
        .unwrap_or_default();
    let (range, c) = select::input_range(&sel);
    let (a, b) = range.unwrap_or((0, 0));
    unsafe {
        drag.write(sel.drag);
        has.write(u32::from(range.is_some()));
        lo.write(a);
        hi.write(b);
        caret.write(c);
    }
    0
}

/// The selected history text (UTF-8, rows joined by newlines; empty when none) into `out`.
///
/// # Safety
/// `out` must be writable for `capacity` bytes (or null), `needed` writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_copy(
    out: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> u32 {
    let text = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|s| select::history_copy_text(s, &s.text_select))
        .unwrap_or_default();
    unsafe { write_out(text.as_bytes(), out, capacity, needed) }
}

/// Region-local x of the glyph boundary before column `col` of painted history row
/// `row` (automation and tests place the pointer with it). Status 2 when that row is not
/// painted.
///
/// # Safety
/// `x` must be writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_cmdbar_paint_select_column_x(
    row: i64,
    col: i64,
    x: *mut f64,
) -> u32 {
    if x.is_null() {
        return 1;
    }
    let found = cmdbar_paint::with_selection(|st, p, _sel, m| {
        let Some(&(_, r)) = p.history_rows.iter().find(|(i, _)| *i == row) else {
            return Ok(None);
        };
        let (Some(theme), Some(line)) = (
            st.theme.as_ref(),
            usize::try_from(row).ok().and_then(|i| st.history.get(i)),
        ) else {
            return Ok(None);
        };
        let cps: Vec<u32> = line.chars().map(u32::from).collect();
        let xs = select::span_x(m, theme.font_id, theme.font_size, &cps, 0, col)?;
        Ok(Some(r[0].round() + xs.map_or(0.0, |s| s.1)))
    });
    match found.flatten() {
        Some(v) => {
            unsafe { x.write(v) };
            0
        }
        None => 2,
    }
}
