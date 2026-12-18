//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only untapered multi-profile preview packet for `ExtrudeCrv`.
//! Never authoritative document/manufacturing geometry, faces, or recipes.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

use crate::{checked_slice, raw_span_is_valid};

/// Emit both +height and -height profiles with connectors spanning bottom -> top.
pub const FLAG_BOTH_SIDES: u32 = 1 << 0;
/// Still picking the extrusion direction without a base point (or direction is None):
/// emit original profiles only.
pub const FLAG_DIR_PICK_ONLY: u32 = 1 << 1;
/// Still picking the extrusion direction with a picked base point in `params[0..3]`
/// and cursor in `params[6..9]`: emit original profiles plus `[dir_base, cursor]`.
pub const FLAG_DIR_PICK_BAND: u32 = 1 << 2;

/// `ExtrudeCrvTapered` FlipAngle: with a tenth `params` value (draft degrees) the top
/// profile moves away from, instead of toward, the profile centroid.
pub const FLAG_FLIP_ANGLE: u32 = 1 << 3;
const KNOWN_FLAGS: u32 =
    FLAG_BOTH_SIDES | FLAG_DIR_PICK_ONLY | FLAG_DIR_PICK_BAND | FLAG_FLIP_ANGLE;

/// Hard resource upper bounds to prevent unbounded allocations or integer overflow.
pub const MAX_PROFILES: usize = 4_096;
pub const MAX_INPUT_POINTS: usize = 250_000;
pub const MAX_OUTPUT_ROWS: usize = 100_000;
pub const MAX_OUTPUT_VALUES: usize = 3_000_000;

const ZERO_HEIGHT_TOL: f64 = 1e-12;

/// Output packet dimensions for `narwhal_pure_core_preview_extrudecrv_v1`.
///
/// `values` is the number of flat `f64` coordinates (`3 * total_points`).
/// `rows` is the number of output polylines; when `rows > 0`, `out_row_offsets`
/// receives `rows + 1` monotonic point offsets from `0` to `values / 3`.
/// When `rows == 0`, `values` is `0` and `out_row_offsets` needs `0` entries.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtrudeCrvMetadata {
    pub values: usize,
    pub rows: usize,
}

type Point = [f64; 3];

fn py_length(v: Point) -> f64 {
    // CPython `(...) ** 0.5` is libm pow; an opaque exponent stops LLVM lowering it to sqrt.
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).dpowf(std::hint::black_box(0.5))
}

/// APPROXIMATE (display only): the top profile of a tapered extrusion. Each sample
/// moves toward (positive draft) or away from (`flip`) the profile centroid by
/// |height| * tan(draft). Exact for a circle (the committed shape is a cone frustum),
/// close for other profiles, whose committed top is OCCT MakeDraft's true offset.
/// Arithmetic order is the retired Python `preview._taper_profile`.
pub fn taper_profile_approx(
    profile: &[Point],
    height: f64,
    draft_deg: f64,
    flip: bool,
) -> Vec<Point> {
    let mut inset = height.abs() * (draft_deg * (std::f64::consts::PI / 180.0)).dtan();
    if flip {
        inset = -inset;
    }
    let n = profile.len();
    let closed = n > 2 && {
        let (a, b) = (profile[0], profile[n - 1]);
        py_length([a[0] - b[0], a[1] - b[1], a[2] - b[2]]) < 1e-9
    };
    let pts = if closed { &profile[..n - 1] } else { profile };
    let c: Point =
        std::array::from_fn(|i| crate::fit::py_sum(pts.iter().map(|p| p[i])) / pts.len() as f64);
    profile
        .iter()
        .map(|p| {
            let v = [c[0] - p[0], c[1] - p[1], c[2] - p[2]];
            let d = py_length(v);
            if d < 1e-12 {
                *p
            } else {
                std::array::from_fn(|k| p[k] + v[k] / d * inset)
            }
        })
        .collect()
}

fn shift_profile(profile: &[Point], direction: Point, height: f64) -> Result<Vec<Point>, i32> {
    let mut shifted = Vec::with_capacity(profile.len());
    for p in profile {
        let x = p[0] + direction[0] * height;
        let y = p[1] + direction[1] * height;
        let z = p[2] + direction[2] * height;
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return Err(-2);
        }
        shifted.push([x, y, z]);
    }
    Ok(shifted)
}

fn validate_output_bounds(rows: &[Vec<Point>]) -> Result<(usize, usize), i32> {
    if rows.len() > MAX_OUTPUT_ROWS {
        return Err(-2);
    }
    let mut total_points: usize = 0;
    for row in rows {
        total_points = total_points.checked_add(row.len()).ok_or(-2)?;
    }
    let total_values = total_points.checked_mul(3).ok_or(-2)?;
    if total_values > MAX_OUTPUT_VALUES {
        return Err(-2);
    }
    Ok((rows.len(), total_values))
}

/// Compute the untapered multi-profile `ExtrudeCrv` display preview packet.
///
/// - `profile_coords`: flat `[x0, y0, z0, ...]` across all profiles.
/// - `profile_offsets`: monotonic point offsets (`[0, len0, len0 + len1, ...]`);
///   empty or `[0]` with empty `profile_coords` is an ordinary empty-stage preview.
/// - `params`: 9 `f64` values `[origin(3), direction(3), cursor(3)]`.
///   In `FLAG_DIR_PICK_BAND`, `params[0..3]` holds the picked direction base point.
/// - `flags`: bitmask of `FLAG_BOTH_SIDES`, `FLAG_DIR_PICK_ONLY`, `FLAG_DIR_PICK_BAND`.
pub fn compute_extrudecrv_packet(
    profile_coords: &[f64],
    profile_offsets: &[usize],
    params: &[f64],
    flags: u32,
) -> Result<Vec<Vec<Point>>, i32> {
    if (flags & !KNOWN_FLAGS) != 0 {
        return Err(-2);
    }
    let dir_pick_only = (flags & FLAG_DIR_PICK_ONLY) != 0;
    let dir_pick_band = (flags & FLAG_DIR_PICK_BAND) != 0;
    if dir_pick_only && dir_pick_band {
        return Err(-2);
    }

    let (params, draft) = match params.len() {
        9 => (params, 0.0),
        10 => (&params[..9], params[9]),
        _ => return Err(-2),
    };
    if !draft.is_finite() || (draft == 0.0 && (flags & FLAG_FLIP_ANGLE) != 0) {
        return Err(-2);
    }
    let [ox, oy, oz, dx, dy, dz, cx, cy, cz]: [f64; 9] = params.try_into().map_err(|_| -2)?;
    if !params.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }

    if !profile_coords.len().is_multiple_of(3) {
        return Err(-2);
    }
    let total_input_points = profile_coords.len() / 3;
    if total_input_points > MAX_INPUT_POINTS {
        return Err(-2);
    }
    if !profile_coords.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }

    if profile_offsets.is_empty() {
        return if profile_coords.is_empty() {
            Ok(Vec::new())
        } else {
            Err(-2)
        };
    }
    if profile_offsets.len() == 1 {
        return if profile_offsets.first().copied() == Some(0) && profile_coords.is_empty() {
            Ok(Vec::new())
        } else {
            Err(-2)
        };
    }

    let num_profiles = profile_offsets.len() - 1;
    if num_profiles > MAX_PROFILES {
        return Err(-2);
    }
    if profile_offsets.first().copied() != Some(0)
        || profile_offsets.last().copied() != Some(total_input_points)
    {
        return Err(-2);
    }

    let mut profiles: Vec<Vec<Point>> = Vec::with_capacity(num_profiles);
    for window in profile_offsets.windows(2) {
        let (Some(&start), Some(&end)) = (window.first(), window.get(1)) else {
            return Err(-2);
        };
        if end < start || end - start < 2 || end > total_input_points {
            return Err(-2);
        }
        let coord_start = start.checked_mul(3).ok_or(-2)?;
        let coord_end = end.checked_mul(3).ok_or(-2)?;
        let slice = profile_coords.get(coord_start..coord_end).ok_or(-2)?;
        let mut pts = Vec::with_capacity(end - start);
        for chunk in slice.chunks_exact(3) {
            let [x, y, z]: [f64; 3] = chunk.try_into().map_err(|_| -2)?;
            pts.push([x, y, z]);
        }
        profiles.push(pts);
    }

    if dir_pick_only {
        validate_output_bounds(&profiles)?;
        return Ok(profiles);
    }
    if dir_pick_band {
        let mut out = profiles;
        out.push(vec![[ox, oy, oz], [cx, cy, cz]]);
        validate_output_bounds(&out)?;
        return Ok(out);
    }

    let origin = [ox, oy, oz];
    let direction = [dx, dy, dz];
    let cursor = [cx, cy, cz];
    let height = (cursor[0] - origin[0]) * direction[0]
        + (cursor[1] - origin[1]) * direction[1]
        + (cursor[2] - origin[2]) * direction[2];
    if !height.is_finite() {
        return Err(-2);
    }
    if height.abs() < ZERO_HEIGHT_TOL {
        validate_output_bounds(&profiles)?;
        return Ok(profiles);
    }

    let both_sides = (flags & FLAG_BOTH_SIDES) != 0;
    let mut out: Vec<Vec<Point>> = Vec::new();
    for profile in profiles {
        let top = if draft == 0.0 {
            shift_profile(&profile, direction, height)?
        } else {
            let flip = (flags & FLAG_FLIP_ANGLE) != 0;
            shift_profile(
                &taper_profile_approx(&profile, height, draft, flip),
                direction,
                height,
            )?
        };
        let bottom = if both_sides {
            Some(shift_profile(&profile, direction, -height)?)
        } else {
            None
        };
        let step = (profile.len() / 8).max(1);
        let mut connectors: Vec<Vec<Point>> = Vec::new();
        for i in (0..profile.len()).step_by(step) {
            let conn_start = match bottom.as_ref() {
                Some(bot) => bot.get(i).copied().ok_or(-2)?,
                None => profile.get(i).copied().ok_or(-2)?,
            };
            let conn_end = top.get(i).copied().ok_or(-2)?;
            connectors.push(vec![conn_start, conn_end]);
        }
        out.push(profile);
        out.push(top);
        if let Some(bot) = bottom {
            out.push(bot);
        }
        out.extend(connectors);
    }

    validate_output_bounds(&out)?;
    Ok(out)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.0 < b.1 && b.0 < a.1,
        _ => false,
    }
}

/// Caller-buffer two-pass C ABI for untapered multi-profile `ExtrudeCrv` preview packets.
///
/// Transactional guarantees:
/// - Returns `-1` on null/misaligned/wrapping/overlapping pointers without writing
///   any output buffer or metadata.
/// - Returns `-2` on malformed, non-finite, unknown-flag, or resource-excessive
///   input/output without writing any output buffer or metadata.
/// - Returns `-3` when `out_coords_cap` or `out_row_offsets_cap` is undersized,
///   publishing required `metadata` without writing `out_coords` or `out_row_offsets`.
/// - Returns `0` on success, writing flat coordinates, monotonic `row_offsets`
///   (`rows + 1` point offsets when `rows > 0`), and `metadata`.
///
/// # Safety
/// All non-empty spans must reference live readable/writable allocations for the
/// duration of the call (output buffers may be uninitialized), and `metadata` must
/// point to one writable `ExtrudeCrvMetadata` (which may be uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_extrudecrv_v1(
    profile_coords: *const f64,
    profile_coord_len: usize,
    profile_offsets: *const usize,
    profile_offsets_len: usize,
    params: *const f64,
    params_len: usize,
    flags: u32,
    out_coords: *mut f64,
    out_coords_cap: usize,
    out_row_offsets: *mut usize,
    out_row_offsets_cap: usize,
    metadata: *mut ExtrudeCrvMetadata,
) -> i32 {
    if !raw_span_is_valid(metadata.cast_const(), 1)
        || !raw_span_is_valid(profile_coords, profile_coord_len)
        || !raw_span_is_valid(profile_offsets, profile_offsets_len)
        || !raw_span_is_valid(params, params_len)
        || !raw_span_is_valid(out_coords.cast_const(), out_coords_cap)
        || !raw_span_is_valid(out_row_offsets.cast_const(), out_row_offsets_cap)
    {
        return -1;
    }

    let mr = byte_range(metadata.cast_const(), 1);
    let pcr = byte_range(profile_coords, profile_coord_len);
    let por = byte_range(profile_offsets, profile_offsets_len);
    let pr = byte_range(params, params_len);
    let ocr = byte_range(out_coords.cast_const(), out_coords_cap);
    let oror = byte_range(out_row_offsets.cast_const(), out_row_offsets_cap);

    if ranges_overlap(mr, pcr)
        || ranges_overlap(mr, por)
        || ranges_overlap(mr, pr)
        || ranges_overlap(mr, ocr)
        || ranges_overlap(mr, oror)
        || ranges_overlap(ocr, pcr)
        || ranges_overlap(ocr, por)
        || ranges_overlap(ocr, pr)
        || ranges_overlap(ocr, oror)
        || ranges_overlap(oror, pcr)
        || ranges_overlap(oror, por)
        || ranges_overlap(oror, pr)
    {
        return -1;
    }

    if out_coords_cap > MAX_OUTPUT_VALUES
        || out_row_offsets_cap > MAX_OUTPUT_ROWS + 1
        || profile_coord_len > MAX_INPUT_POINTS * 3
        || profile_offsets_len > MAX_PROFILES + 1
        || !(9..=10).contains(&params_len)
    {
        return -2;
    }

    let Some(coords_slice) = (unsafe { checked_slice(profile_coords, profile_coord_len) }) else {
        return -1;
    };
    let Some(offsets_slice) = (unsafe { checked_slice(profile_offsets, profile_offsets_len) })
    else {
        return -1;
    };
    let Some(params_slice) = (unsafe { checked_slice(params, params_len) }) else {
        return -1;
    };

    let rows = match compute_extrudecrv_packet(coords_slice, offsets_slice, params_slice, flags) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let Ok((row_count, value_count)) = validate_output_bounds(&rows) else {
        return -2;
    };
    let meta = ExtrudeCrvMetadata {
        values: value_count,
        rows: row_count,
    };
    let required_offsets = if row_count == 0 { 0 } else { row_count + 1 };

    if out_coords_cap < meta.values || out_row_offsets_cap < required_offsets {
        unsafe {
            ptr::write(metadata, meta);
        }
        return -3;
    }

    if meta.rows > 0 {
        if !raw_span_is_valid(out_coords.cast_const(), meta.values)
            || !raw_span_is_valid(out_row_offsets.cast_const(), required_offsets)
        {
            return -1;
        }
        let mut coord_idx: usize = 0;
        let mut pt_offset: usize = 0;
        unsafe {
            ptr::write(out_row_offsets, 0);
            for (row_idx, row) in rows.iter().enumerate() {
                for pt in row {
                    for &v in pt {
                        ptr::write(out_coords.add(coord_idx), v);
                        coord_idx += 1;
                    }
                }
                pt_offset += row.len();
                ptr::write(out_row_offsets.add(row_idx + 1), pt_offset);
            }
        }
        debug_assert_eq!(coord_idx, meta.values);
    }

    unsafe {
        ptr::write(metadata, meta);
    }
    0
}
