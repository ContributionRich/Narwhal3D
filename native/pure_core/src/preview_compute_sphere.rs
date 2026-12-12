//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only Sphere command preview: equator, +/-45 degree latitude rings,
//! and four meridian great circles at 45 degree intervals.
//!
//! Authority: DISPLAY ONLY. Returned polylines are viewport wire samples, never
//! authoritative curves, faces, solids, or recipes.

use std::f64::consts::PI;

use crate::preview_primitives;

/// Number of wire rings produced for an active Sphere preview:
/// 1 equator + 2 latitude rings (+/-45 deg) + 4 meridian great circles.
pub const SPHERE_PREVIEW_MAX_ROWS: usize = 7;

/// Maximum segments per ring (matches `preview_primitives::MAX_SEGMENTS`).
pub const SPHERE_PREVIEW_MAX_SEGMENTS: usize = 100_000;

/// Maximum flat `f64` coordinate values: 7 rows * (100_000 + 1) points * 3 coords.
pub const SPHERE_PREVIEW_MAX_VALUES: usize =
    SPHERE_PREVIEW_MAX_ROWS * (SPHERE_PREVIEW_MAX_SEGMENTS + 1) * 3;

/// Maximum `row_offsets` entries: `SPHERE_PREVIEW_MAX_ROWS + 1`.
pub const SPHERE_PREVIEW_MAX_ROW_OFFSETS: usize = SPHERE_PREVIEW_MAX_ROWS + 1;

/// Required `data` slice length: center(3) + cursor(3) + x(3) + y(3) + z(3) + explicit_radius(1).
pub const SPHERE_INPUT_LEN: usize = 16;

/// Compute radius dynamically as `|cursor - center|`.
pub const SPHERE_RADIUS_LIVE_CURSOR: u32 = 0;

/// Use the explicit/typed radius passed in `data[15]`.
pub const SPHERE_RADIUS_EXPLICIT: u32 = 1;

/// Packet metadata published by `narwhal_pure_core_preview_sphere_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpherePreviewMetadata {
    /// Total flat `f64` coordinate count (`3 * total_points`).
    pub values: usize,
    /// Number of polyline rows (`0` for empty/no-preview stage, `7` for active sphere).
    pub rows: usize,
    /// Required length of `row_offsets` (`rows + 1`).
    pub row_offsets_len: usize,
}

type Point = [f64; 3];

/// Compute the seven display-only Sphere wire rings from explicit inputs.
///
/// `data` layout (16 finite `f64` values):
/// - `[0..3]`: center (world coordinates)
/// - `[3..6]`: cursor (world coordinates)
/// - `[6..9]`: active plane X axis
/// - `[9..12]`: active plane Y axis
/// - `[12..15]`: active plane Z axis (normal)
/// - `[15]`: explicit radius (used when `radius_mode == SPHERE_RADIUS_EXPLICIT`)
///
/// Returns `Ok(Vec::new())` for ordinary no-preview stages (`radius <= 0.0`),
/// or `Err(-2)` for malformed, non-finite, unsupported, or out-of-range inputs/outputs.
pub fn compute_sphere_preview(
    data: &[f64],
    segments: usize,
    radius_mode: u32,
) -> Result<Vec<Vec<Point>>, i32> {
    let Ok(arr): Result<[f64; SPHERE_INPUT_LEN], _> = data.try_into() else {
        return Err(-2);
    };
    if !arr.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    if !(1..=SPHERE_PREVIEW_MAX_SEGMENTS).contains(&segments) {
        return Err(-2);
    }
    let [cx, cy, cz, kx, ky, kz, xx, xy, xz, yx, yy, yz, zx, zy, zz, explicit_radius] = arr;

    let radius = match radius_mode {
        SPHERE_RADIUS_LIVE_CURSOR => {
            let dx = kx - cx;
            let dy = ky - cy;
            let dz = kz - cz;
            (dx * dx + dy * dy + dz * dz).powf(0.5)
        }
        SPHERE_RADIUS_EXPLICIT => explicit_radius,
        _ => return Err(-2),
    };
    if !radius.is_finite() {
        return Err(-2);
    }
    if radius <= 0.0 {
        return Ok(Vec::new());
    }

    let equator_rows = preview_primitives::sample(
        1,
        &[cx, cy, cz, xx, xy, xz, yx, yy, yz, radius],
        segments,
        0,
    )?;
    let Some(equator) = equator_rows.into_iter().next() else {
        return Err(-2);
    };
    if equator.is_empty() {
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(SPHERE_PREVIEW_MAX_ROWS);
    out.push(equator);

    let s = 0.5_f64.sqrt();
    let lat_radius = radius * s;
    if !lat_radius.is_finite() {
        return Err(-2);
    }
    for sign in [1.0_f64, -1.0_f64] {
        let lift = sign * radius * s;
        let lx = cx + lift * zx;
        let ly = cy + lift * zy;
        let lz = cz + lift * zz;
        if !(lx.is_finite() && ly.is_finite() && lz.is_finite()) {
            return Err(-2);
        }
        let lat_rows = preview_primitives::sample(
            2,
            &[lx, ly, lz, xx, xy, xz, yx, yy, yz, lat_radius],
            segments,
            0,
        )?;
        let Some(lat) = lat_rows.into_iter().next() else {
            return Err(-2);
        };
        out.push(lat);
    }

    for k in 0..4u32 {
        let a = PI * f64::from(k) / 4.0;
        let ca = a.cos();
        let sa = a.sin();
        let ux = ca * xx + sa * yx;
        let uy = ca * xy + sa * yy;
        let uz = ca * xz + sa * yz;
        if !(ux.is_finite() && uy.is_finite() && uz.is_finite()) {
            return Err(-2);
        }
        let mer_rows = preview_primitives::sample(
            2,
            &[cx, cy, cz, ux, uy, uz, zx, zy, zz, radius],
            segments,
            0,
        )?;
        let Some(mer) = mer_rows.into_iter().next() else {
            return Err(-2);
        };
        out.push(mer);
    }

    if out.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(-2);
    }
    Ok(out)
}

fn range<T>(p: *const T, n: usize) -> Option<(usize, usize)> {
    if p.is_null() || !(p as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let bytes = n.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    Some((p as usize, (p as usize).checked_add(bytes)?))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Bounded two-pass size-query/write C ABI export for the Sphere preview packet.
///
/// Writes flat `[x, y, z, ...]` coordinates into `positions` and monotonic
/// point offsets into `row_offsets` (`row_offsets[0] == 0`,
/// `row_offsets[r]..row_offsets[r + 1]` gives the point range of row `r`).
///
/// Transactional guarantees:
/// - `-1`: null, misaligned, overflow, or aliasing pointer/span error (no writes)
/// - `-2`: invalid, non-finite, unsupported, or excessive input/output (no writes)
/// - `-3`: undersized `positions_cap` or `row_offsets_cap` (no output writes;
///   required sizes published in `*metadata`)
/// - `0`: success (outputs and `*metadata` written)
///
/// # Safety
/// All non-empty spans must reference live readable/writable allocations.
/// `metadata` must be writable for one `SpherePreviewMetadata`. Pointer
/// validity is the caller's obligation.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_preview_sphere_v1(
    data: *const f64,
    data_len: usize,
    segments: usize,
    radius_mode: u32,
    positions: *mut f64,
    positions_cap: usize,
    row_offsets: *mut usize,
    row_offsets_cap: usize,
    metadata: *mut SpherePreviewMetadata,
) -> i32 {
    let Some(mr) = range(metadata, 1) else {
        return -1;
    };
    let Some(dr) = range(data, data_len) else {
        return -1;
    };
    if overlaps(mr, dr) {
        return -1;
    }
    if positions_cap > SPHERE_PREVIEW_MAX_VALUES || row_offsets_cap > SPHERE_PREVIEW_MAX_ROW_OFFSETS
    {
        return -2;
    }
    let pr = if positions_cap != 0 {
        let Some(r) = range(positions, positions_cap) else {
            return -1;
        };
        if overlaps(r, mr) || overlaps(r, dr) {
            return -1;
        }
        Some(r)
    } else {
        None
    };
    if row_offsets_cap != 0 {
        let Some(rr) = range(row_offsets, row_offsets_cap) else {
            return -1;
        };
        if overlaps(rr, mr) || overlaps(rr, dr) {
            return -1;
        }
        if let Some(pr) = pr {
            if overlaps(rr, pr) {
                return -1;
            }
        }
    }
    if data_len != SPHERE_INPUT_LEN {
        return -2;
    }

    let d = unsafe { std::slice::from_raw_parts(data, data_len) };
    let rows = match compute_sphere_preview(d, segments, radius_mode) {
        Ok(v) => v,
        Err(code) => return code,
    };

    if rows.len() > SPHERE_PREVIEW_MAX_ROWS {
        return -2;
    }
    let mut total_points = 0usize;
    for row in &rows {
        let Some(next) = total_points.checked_add(row.len()) else {
            return -2;
        };
        total_points = next;
    }
    let Some(values) = total_points.checked_mul(3) else {
        return -2;
    };
    let Some(row_offsets_len) = rows.len().checked_add(1) else {
        return -2;
    };
    if values > SPHERE_PREVIEW_MAX_VALUES || row_offsets_len > SPHERE_PREVIEW_MAX_ROW_OFFSETS {
        return -2;
    }

    let meta = SpherePreviewMetadata {
        values,
        rows: rows.len(),
        row_offsets_len,
    };
    if positions_cap < meta.values || row_offsets_cap < meta.row_offsets_len {
        unsafe {
            *metadata = meta;
        }
        return -3;
    }

    let offsets_out = unsafe { std::slice::from_raw_parts_mut(row_offsets, meta.row_offsets_len) };
    let mut point_cursor = 0usize;
    if let Some(first) = offsets_out.first_mut() {
        *first = 0;
    }
    for (slot, row) in offsets_out.iter_mut().skip(1).zip(rows.iter()) {
        point_cursor = point_cursor.saturating_add(row.len());
        *slot = point_cursor;
    }

    if meta.values != 0 {
        let pos_out = unsafe { std::slice::from_raw_parts_mut(positions, meta.values) };
        for (dst, value) in pos_out.iter_mut().zip(rows.iter().flatten().flatten()) {
            *dst = *value;
        }
    }

    unsafe {
        *metadata = meta;
    }
    0
}
