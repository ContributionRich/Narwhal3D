//! R4 command-bar paint C ABI 1 (OURS). The application publishes plain values when they
//! change; this library paints at the host's request and answers hit tests against what
//! it painted.
//!
//! Status codes: 0 ok, 1 malformed argument or publication (nothing changed),
//! 2 nothing painted / not ready, 5 output buffer too small (`*needed` written).
use crate::cmdbar_paint::{self, PAINTED, STATE};

#[no_mangle]
pub extern "C" fn narwhal_ui_cmdbar_paint_abi() -> u32 {
    1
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
