//! C ABI for interface scale, DPI, colour conversion, and theme field maps
//! (Theme ABI 1, #386).
//!
//! Output buffers are never turned into `&mut [T]` over uninitialized caller
//! memory: every pointer is validated for null/alignment/range/overlap before
//! any read or write, and outputs are written with `ptr::write` /
//! `ptr::copy_nonoverlapping`.

use crate::theme::{
    auto_scale, blender_theme_json, blender_theme_plan_json, blender_view_scale, chosen_scale,
    clamp_env_scale, grid_blend_for_rgb, linear_rgba, normalize_theme_name, palettes_json, px,
    rgb01, scale_int_px, space_colours_json, srgb_to_linear, valid_percent, DEFAULT_THEME,
};
use serde_json::{json, Value};

const MAX_QUERY_BYTES: usize = 8 * 1024 * 1024;

#[no_mangle]
pub extern "C" fn narwhal_ui_theme_abi() -> u32 {
    1
}

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 {
        return ptr.is_null() || is_aligned(ptr);
    }
    !ptr.is_null() && is_aligned(ptr) && count.checked_mul(std::mem::size_of::<T>()).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if count == 0 || ptr.is_null() {
        return Some((0, 0));
    }
    let bytes = count.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Scalar interface scale and DPI computation.
///
/// Ops:
/// - `0`: `auto_scale(a=window_w, b=window_h)` -> `out_value`
/// - `1`: `blender_view_scale(a=target, b=effective_now, c=view_now)` -> `out_value`
/// - `2`: `valid_percent(i_arg=percent)` -> `out_flag` (`1` or `0`), `out_value` = `1.0` or `0.0`
/// - `3`: `chosen_scale(i_arg=percent, is_valid_int=(c != 0.0), a=window_w, b=window_h)` -> `out_value`
/// - `4`: `px(a=value, b=scale)` -> `out_value`
/// - `5`: `scale_int_px(i_arg=base, a=scale)` -> `out_value` (exact integer stored as f64)
/// - `6`: `clamp_env_scale(a=scale)` -> `out_value` (clamped if finite else 0.0), `out_flag` (`1` if finite else `0`)
///
/// Status: `0` success, `1` bad argument/pointer/alignment/overlap.
///
/// # Safety
/// `out_value` and `out_flag` must be nonnull, aligned, writable for 1 element
/// each, and must not overlap each other.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_scale_compute(
    op: u32,
    a: f64,
    b: f64,
    c: f64,
    i_arg: i64,
    out_value: *mut f64,
    out_flag: *mut u32,
) -> u32 {
    if out_value.is_null() || out_flag.is_null() || !is_aligned(out_value) || !is_aligned(out_flag)
    {
        return 1;
    }
    let Some(val_r) = byte_range(out_value, 1) else {
        return 1;
    };
    let Some(flag_r) = byte_range(out_flag, 1) else {
        return 1;
    };
    if overlaps(val_r, flag_r) {
        return 1;
    }

    let (val, flag) = match op {
        0 => (auto_scale(a, b), 1),
        1 => (blender_view_scale(a, b, c), 1),
        2 => {
            let ok = valid_percent(i_arg);
            (if ok { 1.0 } else { 0.0 }, u32::from(ok))
        }
        3 => (chosen_scale(i_arg, c != 0.0, a, b), 1),
        4 => (px(a, b), 1),
        5 => (scale_int_px(i_arg, a) as f64, 1),
        6 => match clamp_env_scale(a) {
            Some(v) => (v, 1),
            None => (0.0, 0),
        },
        _ => return 1,
    };

    std::ptr::write(out_value, val);
    std::ptr::write(out_flag, flag);
    0
}

/// Colour space conversion for sRGB/linear and RGBA tuples.
///
/// Ops:
/// - `0`: `srgb_to_linear(r)` -> writes 1 float (`out_len >= 1`)
/// - `1`: `rgb01(r, g, b, alpha)` -> writes 4 floats (`out_len >= 4`)
/// - `2`: `linear_rgba(r, g, b, alpha)` -> writes 4 floats (`out_len >= 4`)
///
/// Status: `0` success, `1` bad argument/pointer/alignment, `3` buffer too short.
///
/// # Safety
/// `out_rgba` must be nonnull, aligned, and writable for `out_len` contiguous `f64` values.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_color_convert(
    op: u32,
    r: f64,
    g: f64,
    b: f64,
    alpha: f64,
    out_rgba: *mut f64,
    out_len: usize,
) -> u32 {
    if !raw_span_is_valid(out_rgba, out_len)
        || out_rgba.is_null()
        || byte_range(out_rgba, out_len).is_none()
    {
        return 1;
    }
    match op {
        0 => {
            if out_len < 1 {
                return 3;
            }
            std::ptr::write(out_rgba, srgb_to_linear(r));
            0
        }
        1 => {
            if out_len < 4 {
                return 3;
            }
            let rgba = rgb01(r, g, b, alpha);
            std::ptr::copy_nonoverlapping(rgba.as_ptr(), out_rgba, 4);
            0
        }
        2 => {
            if out_len < 4 {
                return 3;
            }
            let rgba = linear_rgba(r, g, b, alpha);
            std::ptr::copy_nonoverlapping(rgba.as_ptr(), out_rgba, 4);
            0
        }
        _ => 1,
    }
}

fn parse_rgb_array(v: &Value) -> Option<[u8; 3]> {
    let arr = v.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let mut out = [0u8; 3];
    for (i, item) in arr.iter().enumerate() {
        let n = item.as_u64()?;
        out[i] = u8::try_from(n).ok()?;
    }
    Some(out)
}

fn eval_theme_query(op: u32, input: &[u8]) -> Result<Vec<u8>, u32> {
    let val = match op {
        0 => palettes_json(),
        1 => {
            let text = std::str::from_utf8(input).map_err(|_| 1u32)?;
            match normalize_theme_name(text) {
                Some(t) => json!({"valid": true, "name": t.as_str()}),
                None => json!({"valid": false, "name": DEFAULT_THEME}),
            }
        }
        2 => {
            let text = std::str::from_utf8(input).map_err(|_| 1u32)?;
            let theme = normalize_theme_name(text).ok_or(1u32)?;
            blender_theme_json(theme)
        }
        3 => {
            let text = std::str::from_utf8(input).map_err(|_| 1u32)?;
            let theme = normalize_theme_name(text).ok_or(1u32)?;
            space_colours_json(theme)
        }
        4 => {
            let parsed: Value = serde_json::from_slice(input).map_err(|_| 1u32)?;
            let gm = parse_rgb_array(parsed.get("grid_minor").ok_or(1u32)?).ok_or(1u32)?;
            let vb = parse_rgb_array(parsed.get("viewport_bg").ok_or(1u32)?).ok_or(1u32)?;
            Value::String(grid_blend_for_rgb(gm, vb).to_string())
        }
        5 => {
            let text = std::str::from_utf8(input).map_err(|_| 1u32)?;
            let theme = normalize_theme_name(text).ok_or(1u32)?;
            blender_theme_plan_json(theme)
        }
        _ => return Err(1),
    };
    serde_json::to_vec(&val).map_err(|_| 1u32)
}

/// Two-call sizing/read query for theme palettes, normalization, grid blend,
/// Blender widget theme, space colours, and complete Blender theme write plan.
///
/// Sizing query: pass `output = NULL, output_capacity = 0` with valid `output_needed`.
/// Read query: pass `output` with `output_capacity >= *output_needed`.
///
/// Status: `0` success, `1` bad descriptor/pointer/alignment/overlap/argument,
/// `3` buffer too short or budget exceeded.
///
/// # Safety
/// Every nonnull pointer must be aligned and valid for its element count in a
/// single allocation, with no overlap between `output`/`output_needed` and any
/// other buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_theme_query(
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_capacity: usize,
    output_needed: *mut usize,
) -> u32 {
    if output_needed.is_null() || !is_aligned(output_needed) {
        return 1;
    }
    if input_len > MAX_QUERY_BYTES || output_capacity > MAX_QUERY_BYTES {
        return 3;
    }
    if !raw_span_is_valid(input, input_len) || !raw_span_is_valid(output, output_capacity) {
        return 1;
    }
    let Some(in_r) = byte_range(input, input_len) else {
        return 1;
    };
    let Some(out_r) = byte_range(output, output_capacity) else {
        return 1;
    };
    let Some(need_r) = byte_range(output_needed, 1) else {
        return 1;
    };
    if overlaps(out_r, in_r) || overlaps(need_r, in_r) || overlaps(out_r, need_r) {
        return 1;
    }

    let in_slice = if input_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(input, input_len)
    };
    let encoded = match eval_theme_query(op, in_slice) {
        Ok(bytes) => bytes,
        Err(status) => return status,
    };
    if encoded.len() > MAX_QUERY_BYTES {
        return 3;
    }

    std::ptr::write(output_needed, encoded.len());

    if output.is_null() && output_capacity == 0 {
        return 0;
    }
    if output.is_null() || output_capacity < encoded.len() {
        return 3;
    }
    std::ptr::copy_nonoverlapping(encoded.as_ptr(), output, encoded.len());
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn maybe_uninit_scale_and_color_outputs_are_sound() {
        let mut val = MaybeUninit::<f64>::uninit();
        let mut flag = MaybeUninit::<u32>::uninit();
        let status = unsafe {
            narwhal_ui_scale_compute(
                0,
                1920.0,
                1048.0,
                0.0,
                0,
                val.as_mut_ptr(),
                flag.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        assert_eq!(unsafe { val.assume_init() }, 1.0);
        assert_eq!(unsafe { flag.assume_init() }, 1);

        let mut rgba = [MaybeUninit::<f64>::uninit(); 4];
        // Short buffer returns status 3
        let short = unsafe {
            narwhal_ui_color_convert(1, 255.0, 0.0, 127.5, 0.5, rgba.as_mut_ptr().cast(), 2)
        };
        assert_eq!(short, 3);
        // Full buffer returns status 0
        let ok = unsafe {
            narwhal_ui_color_convert(1, 255.0, 0.0, 127.5, 0.5, rgba.as_mut_ptr().cast(), 4)
        };
        assert_eq!(ok, 0);
        assert_eq!(unsafe { rgba[0].assume_init() }, 1.0);
        assert_eq!(unsafe { rgba[1].assume_init() }, 0.0);
        assert_eq!(unsafe { rgba[2].assume_init() }, 0.5);
        assert_eq!(unsafe { rgba[3].assume_init() }, 0.5);
    }

    #[test]
    fn theme_query_rejects_overlap_and_handles_maybe_uninit_buffers() {
        let input = b"light";
        let mut needed = MaybeUninit::<usize>::uninit();
        let sizing = unsafe {
            narwhal_ui_theme_query(
                2,
                input.as_ptr(),
                input.len(),
                std::ptr::null_mut(),
                0,
                needed.as_mut_ptr(),
            )
        };
        assert_eq!(sizing, 0);
        let need = unsafe { needed.assume_init() };
        assert!(need > 100);

        // Short buffer returns 3
        let mut short_buf = vec![MaybeUninit::<u8>::uninit(); need - 1];
        let mut needed2 = MaybeUninit::<usize>::uninit();
        let short = unsafe {
            narwhal_ui_theme_query(
                2,
                input.as_ptr(),
                input.len(),
                short_buf.as_mut_ptr().cast(),
                short_buf.len(),
                needed2.as_mut_ptr(),
            )
        };
        assert_eq!(short, 3);
        assert_eq!(unsafe { needed2.assume_init() }, need);

        // Full buffer returns 0
        let mut full_buf = vec![MaybeUninit::<u8>::uninit(); need];
        let ok = unsafe {
            narwhal_ui_theme_query(
                2,
                input.as_ptr(),
                input.len(),
                full_buf.as_mut_ptr().cast(),
                full_buf.len(),
                needed2.as_mut_ptr(),
            )
        };
        assert_eq!(ok, 0);
        let bytes: Vec<u8> = full_buf
            .iter()
            .map(|b| unsafe { b.assume_init() })
            .collect();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(parsed.get("wcol_menu_back").is_some());

        // Overlapping input & output rejected with status 1
        let mut shared = b"light".to_vec();
        let mut out_n = 0usize;
        let overlap_status = unsafe {
            narwhal_ui_theme_query(
                1,
                shared.as_ptr(),
                shared.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut out_n,
            )
        };
        assert_eq!(overlap_status, 1);
    }
}
