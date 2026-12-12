//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only proper-rigid matrix admission, composition, and bulk vertex transform
//! for master display mesh reuse.
//!
//! Authority: DISPLAY ONLY. Returned vertices are viewport display samples, never
//! authoritative curves, faces, solids, or recipes. Reflections, scales, shears, and
//! projective transforms are ordinary cache misses (`STATUS_NOT_RIGID`), not errors.

use std::mem::size_of;
use std::ptr;

use crate::{checked_slice, raw_span_is_valid};

/// Orthogonality tolerance matching the retired NumPy check (`max(|R * R^T - I|) <= 1e-9`).
pub const ORTHOGONALITY_TOL: f64 = 1e-9;

/// Homogeneous last-row tolerance matching the retired NumPy check (`max(|m[3] - [0,0,0,1]|) <= 1e-12`).
pub const LAST_ROW_TOL: f64 = 1e-12;

/// Upper bound on display vertices per call to bound allocations and byte counts.
pub const MAX_DISPLAY_VERTICES: usize = 4_000_000;

/// Successful admission (and optional bulk vertex transform).
pub const STATUS_OK: i32 = 0;

/// Finite 4x4 matrix is not a proper rigid motion (reflection, scale, shear, or projective):
/// ordinary cache miss, not an error.
pub const STATUS_NOT_RIGID: i32 = 1;

/// Invalid pointer, alignment, overflow, or aliased buffer.
pub const ERR_LAYOUT: i32 = -1;

/// Invalid length, non-finite input/output, or resource bound exceeded.
pub const ERR_INPUT: i32 = -2;

/// Caller output buffer capacity is insufficient; required sizes written to metadata.
pub const ERR_CAPACITY: i32 = -3;

/// Output metadata for `narwhal_pure_core_rigid_display_reuse_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RigidDisplayMeta {
    /// 1 if the transform was admitted as a proper rigid motion, 0 on cache miss.
    pub admitted: u32,
    /// Number of 3D display vertices processed or required.
    pub vertex_count: usize,
    /// Number of flat `f64` coordinate values (`3 * vertex_count`).
    pub coord_values: usize,
}

fn parse_mat16(slice: &[f64]) -> Result<[f64; 16], i32> {
    let arr: [f64; 16] = slice.try_into().map_err(|_| ERR_INPUT)?;
    if !arr.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    Ok(arr)
}

/// Check whether a finite row-major 4x4 matrix is a proper rigid motion (rotation + translation):
/// - last row within `LAST_ROW_TOL` of `[0, 0, 0, 1]`,
/// - `max(|R * R^T - I_3|) <= ORTHOGONALITY_TOL`,
/// - `det(R) > 0.0` (reflections with `det(R) < 0` are refused as cache misses).
pub fn is_proper_rigid(mat16: &[f64; 16]) -> Result<bool, i32> {
    if !mat16.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    let last_row_ok = mat16[12].abs() <= LAST_ROW_TOL
        && mat16[13].abs() <= LAST_ROW_TOL
        && mat16[14].abs() <= LAST_ROW_TOL
        && (mat16[15] - 1.0).abs() <= LAST_ROW_TOL;
    if !last_row_ok {
        return Ok(false);
    }

    let r = [
        [mat16[0], mat16[1], mat16[2]],
        [mat16[4], mat16[5], mat16[6]],
        [mat16[8], mat16[9], mat16[10]],
    ];

    for (i, ri) in r.iter().enumerate() {
        for (j, rj) in r.iter().enumerate() {
            let dot = ri[0] * rj[0] + ri[1] * rj[1] + ri[2] * rj[2];
            let target = if i == j { 1.0 } else { 0.0 };
            let err = (dot - target).abs();
            if !(err.is_finite() && err <= ORTHOGONALITY_TOL) {
                return Ok(false);
            }
        }
    }

    let det = r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1])
        - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
        + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
    if !(det.is_finite() && det > 0.0) {
        return Ok(false);
    }

    Ok(true)
}

/// Row-major 4x4 matrix composition `a * b` (apply `b` first, then `a`).
pub fn compose_mat4(a: &[f64; 16], b: &[f64; 16]) -> Result<[f64; 16], i32> {
    let mut out = [0.0_f64; 16];
    for row in 0..4 {
        let r0 = a[row * 4];
        let r1 = a[row * 4 + 1];
        let r2 = a[row * 4 + 2];
        let r3 = a[row * 4 + 3];
        for col in 0..4 {
            let v = r0 * b[col] + r1 * b[4 + col] + r2 * b[8 + col] + r3 * b[12 + col];
            if !v.is_finite() {
                return Err(ERR_INPUT);
            }
            out[row * 4 + col] = v;
        }
    }
    Ok(out)
}

/// Admit `step_mat16` (and optional `prev_mat16`) as proper rigid motions and compose
/// `step_mat16 * prev_mat16`. Returns `Ok(None)` on ordinary non-rigid cache miss.
pub fn admit_and_compose_rigid(
    step_mat16: &[f64],
    prev_mat16: Option<&[f64]>,
) -> Result<Option<[f64; 16]>, i32> {
    let step = parse_mat16(step_mat16)?;
    let prev = match prev_mat16 {
        Some(p) => Some(parse_mat16(p)?),
        None => None,
    };
    if !is_proper_rigid(&step)? {
        return Ok(None);
    }
    match prev {
        Some(p) => {
            if !is_proper_rigid(&p)? {
                return Ok(None);
            }
            let composed = compose_mat4(&step, &p)?;
            if !is_proper_rigid(&composed)? {
                return Ok(None);
            }
            Ok(Some(composed))
        }
        None => Ok(Some(step)),
    }
}

/// Composed 4x4 row-major rigid matrix and transformed flat 3D display vertices.
pub type RigidDisplayResult = ([f64; 16], Vec<f64>);

/// Admit proper-rigid transform (optionally composed with `prev_mat16`) and apply it in bulk
/// to flat 3D display vertices `in_xyz`, reusing `pointdisplay::apply_ride`.
///
/// Returns `Ok(None)` when the matrix is not a proper rigid motion (cache miss).
pub fn admit_and_apply_rigid_display(
    step_mat16: &[f64],
    prev_mat16: Option<&[f64]>,
    in_xyz: &[f64],
) -> Result<Option<RigidDisplayResult>, i32> {
    if !in_xyz.len().is_multiple_of(3) {
        return Err(ERR_INPUT);
    }
    let vertex_count = in_xyz.len() / 3;
    if vertex_count > MAX_DISPLAY_VERTICES {
        return Err(ERR_INPUT);
    }
    if !in_xyz.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    let Some(composed) = admit_and_compose_rigid(step_mat16, prev_mat16)? else {
        return Ok(None);
    };

    if vertex_count == 0 {
        return Ok(Some((composed, Vec::new())));
    }

    let mask = vec![1u8; vertex_count];
    let transformed = crate::pointdisplay::apply_ride(in_xyz, &mask, &composed)?;
    if transformed.len() != in_xyz.len() || !transformed.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    Ok(Some((composed, transformed)))
}

// ---------------------------------------------------------------------------
// FFI pointer/overlap validation helpers (never form &mut [T] over outputs)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ByteSpan {
    start: usize,
    end: usize,
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<ByteSpan> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some(ByteSpan { start: 0, end: 0 });
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some(ByteSpan { start, end })
}

#[inline]
fn spans_overlap(a: ByteSpan, b: ByteSpan) -> bool {
    a.start < a.end && b.start < b.end && a.start < b.end && b.start < a.end
}

fn check_disjoint(inputs: &[ByteSpan], outputs: &[ByteSpan]) -> bool {
    for &out in outputs {
        for &inp in inputs {
            if spans_overlap(inp, out) {
                return false;
            }
        }
    }
    for (i, &a) in outputs.iter().enumerate() {
        for &b in outputs.iter().skip(i + 1) {
            if spans_overlap(a, b) {
                return false;
            }
        }
    }
    true
}

/// C ABI entry point for master display reuse: proper-rigid admission, 4x4 composition,
/// and bulk display-vertex transform.
///
/// Status codes:
/// - `0` (`STATUS_OK`): proper-rigid admitted; `out_mat16`, `out_xyz`, and `meta` written.
/// - `1` (`STATUS_NOT_RIGID`): non-rigid cache miss; `meta` written (`admitted = 0`), outputs untouched.
/// - `-1` (`ERR_LAYOUT`): null/misaligned/overflow/aliased pointer; no writes.
/// - `-2` (`ERR_INPUT`): bad length, non-finite value, or vertex cap exceeded; no writes.
/// - `-3` (`ERR_CAPACITY`): `out_mat_cap < 16` or `out_xyz_cap < in_xyz_len`; required sizes
///   written to `meta`, output buffers untouched.
///
/// # Safety
/// Every non-empty input span must point to readable initialized values; every non-empty
/// output span and `meta` must point to writable non-overlapping memory.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_rigid_display_reuse_v1(
    step_mat16: *const f64,
    step_len: usize,
    prev_mat16: *const f64,
    prev_len: usize,
    in_xyz: *const f64,
    in_xyz_len: usize,
    out_mat16: *mut f64,
    out_mat_cap: usize,
    out_xyz: *mut f64,
    out_xyz_cap: usize,
    meta: *mut RigidDisplayMeta,
) -> i32 {
    let Some(meta_span) = byte_range(meta.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(step_span) = byte_range(step_mat16, step_len) else {
        return ERR_LAYOUT;
    };
    let Some(prev_span) = byte_range(prev_mat16, prev_len) else {
        return ERR_LAYOUT;
    };
    let Some(in_xyz_span) = byte_range(in_xyz, in_xyz_len) else {
        return ERR_LAYOUT;
    };
    let Some(out_mat_span) = byte_range(out_mat16.cast_const(), out_mat_cap) else {
        return ERR_LAYOUT;
    };
    let Some(out_xyz_span) = byte_range(out_xyz.cast_const(), out_xyz_cap) else {
        return ERR_LAYOUT;
    };

    if !check_disjoint(
        &[step_span, prev_span, in_xyz_span],
        &[meta_span, out_mat_span, out_xyz_span],
    ) {
        return ERR_LAYOUT;
    }

    if step_len != 16 || (prev_len != 0 && prev_len != 16) || !in_xyz_len.is_multiple_of(3) {
        return ERR_INPUT;
    }
    let vertex_count = in_xyz_len / 3;
    if vertex_count > MAX_DISPLAY_VERTICES {
        return ERR_INPUT;
    }

    let Some(step_slice) = (unsafe { checked_slice(step_mat16, step_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(prev_slice) = (unsafe { checked_slice(prev_mat16, prev_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(in_xyz_slice) = (unsafe { checked_slice(in_xyz, in_xyz_len) }) else {
        return ERR_LAYOUT;
    };

    if !in_xyz_slice.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }

    let prev_opt = if prev_len == 16 {
        Some(prev_slice)
    } else {
        None
    };

    let composed = match admit_and_compose_rigid(step_slice, prev_opt) {
        Ok(Some(m)) => m,
        Ok(None) => {
            unsafe {
                ptr::write(
                    meta,
                    RigidDisplayMeta {
                        admitted: 0,
                        vertex_count: 0,
                        coord_values: 0,
                    },
                );
            }
            return STATUS_NOT_RIGID;
        }
        Err(code) => return code,
    };

    let out_meta = RigidDisplayMeta {
        admitted: 1,
        vertex_count,
        coord_values: in_xyz_len,
    };

    if out_mat_cap < 16 || out_xyz_cap < in_xyz_len {
        unsafe {
            ptr::write(meta, out_meta);
        }
        return ERR_CAPACITY;
    }

    let transformed = if vertex_count > 0 {
        let mask = vec![1u8; vertex_count];
        let out = match crate::pointdisplay::apply_ride(in_xyz_slice, &mask, &composed) {
            Ok(v) => v,
            Err(code) => return code,
        };
        if out.len() != in_xyz_len || !out.iter().all(|v| v.is_finite()) {
            return ERR_INPUT;
        }
        out
    } else {
        Vec::new()
    };

    // SAFETY: `out_mat16` (`out_mat_cap >= 16`), `out_xyz` (`out_xyz_cap >= in_xyz_len`),
    // and `meta` were validated via `byte_range` + `check_disjoint` to be non-null, aligned,
    // non-wrapping writable allocations disjoint from all inputs and each other. Publishing via
    // `ptr::copy_nonoverlapping` and `ptr::write` initializes caller-owned storage without
    // forming `&mut [f64]` or `&mut RigidDisplayMeta` over uninitialized memory.
    unsafe {
        ptr::copy_nonoverlapping(composed.as_ptr(), out_mat16, 16);
        if in_xyz_len > 0 {
            ptr::copy_nonoverlapping(transformed.as_ptr(), out_xyz, in_xyz_len);
        }
        ptr::write(meta, out_meta);
    }
    STATUS_OK
}
