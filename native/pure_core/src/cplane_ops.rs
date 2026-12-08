//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure construction-plane (CPlane) orthonormal frame builders and rotation math.
//!
//! All frame outputs are right-handed orthonormal frames `(origin, xaxis, yaxis)`
//! where `zaxis = xaxis × yaxis` and `|xaxis · yaxis| <= 1e-6`.
//!
//! `OURS:` self-selected conventions where public docs are underspecified:
//! * `3Point`: origin at `p1`, X axis toward `p2`, Y axis in the `(p1, p2, p3)` half-plane
//!   toward `p3`, Z axis `xaxis × yaxis` (re-orthonormalized via `z = unit(x × y)`).
//! * `Curve`: origin at the curve point, Z axis = unit tangent, X axis = projection of
//!   `hint_x` (current CPlane X) onto the plane perpendicular to Z, falling back to
//!   canonical `[1,0,0]`, `[0,1,0]`, `[0,0,1]` when parallel to Z.
//! * `Surface`: origin at the surface point, Z axis = unit normal, X axis = projection
//!   of `du` (else `dv`, else canonical fallback) onto the tangent plane, Y = `z × x`.
//! * `Through`: shifts origin along `zaxis` by `dot(through_pt - origin, zaxis)` so
//!   the plane passes through `through_pt` while preserving its orientation.

use std::ptr;

use crate::raw_span_is_valid;

pub const CPLANE_ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_DEGENERATE: i32 = -2;

pub const AXIS_X: u32 = 0;
pub const AXIS_Y: u32 = 1;
pub const AXIS_Z: u32 = 2;

const NORM_EPS: f64 = 1.0e-9;
const ORTHO_TOL: f64 = 1.0e-6;
const FRAME_DOUBLES: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CPlaneFrame {
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
}

impl CPlaneFrame {
    pub fn to_array(self) -> [f64; 9] {
        [
            self.origin[0],
            self.origin[1],
            self.origin[2],
            self.xaxis[0],
            self.xaxis[1],
            self.xaxis[2],
            self.yaxis[0],
            self.yaxis[1],
            self.yaxis[2],
        ]
    }
}

fn finite3(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let len = dot(v, v).sqrt();
    if !len.is_finite() || len < NORM_EPS {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Normalize a direction vector without an absolute length floor (scale-invariant).
/// Rejects only zero, subnormal-underflow, or non-finite vectors.
fn normalize_direction(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let max_abs = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if max_abs == 0.0 || !max_abs.is_finite() {
        return None;
    }
    let scaled = [v[0] / max_abs, v[1] / max_abs, v[2] / max_abs];
    let len = dot(scaled, scaled).sqrt();
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    let unit = [scaled[0] / len, scaled[1] / len, scaled[2] / len];
    if finite3(unit) {
        Some(unit)
    } else {
        None
    }
}

fn validate_frame(frame: &[f64; 9]) -> Result<CPlaneFrame, i32> {
    if !frame.iter().all(|c| c.is_finite()) {
        return Err(ERR_DEGENERATE);
    }
    let origin = [frame[0], frame[1], frame[2]];
    let x = normalize([frame[3], frame[4], frame[5]]).ok_or(ERR_DEGENERATE)?;
    let y = normalize([frame[6], frame[7], frame[8]]).ok_or(ERR_DEGENERATE)?;
    if dot(x, y).abs() > ORTHO_TOL {
        return Err(ERR_DEGENERATE);
    }
    Ok(CPlaneFrame {
        origin,
        xaxis: x,
        yaxis: y,
    })
}

fn rotate_vec_rodrigues(v: [f64; 3], unit_axis: [f64; 3], angle_rad: f64) -> [f64; 3] {
    let (s, c) = angle_rad.sin_cos();
    let kxv = cross(unit_axis, v);
    let kdv = dot(unit_axis, v);
    [
        v[0] * c + kxv[0] * s + unit_axis[0] * kdv * (1.0 - c),
        v[1] * c + kxv[1] * s + unit_axis[1] * kdv * (1.0 - c),
        v[2] * c + kxv[2] * s + unit_axis[2] * kdv * (1.0 - c),
    ]
}

fn project_orthogonal(v: [f64; 3], unit_normal: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let proj = sub(v, scale(unit_normal, dot(v, unit_normal)));
    normalize(proj)
}

/// Build an orthonormal right-handed frame given `origin`, a `z_raw` normal direction,
/// and ordered candidate X-axis hints (followed by canonical world axes as fallback).
fn frame_from_origin_z_hints(
    origin: [f64; 3],
    z_raw: [f64; 3],
    x_hints: &[[f64; 3]],
) -> Result<CPlaneFrame, i32> {
    if !finite3(origin) {
        return Err(ERR_DEGENERATE);
    }
    let z = normalize(z_raw).ok_or(ERR_DEGENERATE)?;
    let canonical = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let x = x_hints
        .iter()
        .chain(canonical.iter())
        .find_map(|hint| project_orthogonal(*hint, z))
        .ok_or(ERR_DEGENERATE)?;
    let y = normalize(cross(z, x)).ok_or(ERR_DEGENERATE)?;
    // Re-derive x from y × z to guarantee exact orthogonality.
    let x_exact = normalize(cross(y, z)).ok_or(ERR_DEGENERATE)?;
    Ok(CPlaneFrame {
        origin,
        xaxis: x_exact,
        yaxis: y,
    })
}

/// `3Point`: origin at `p1`, X axis toward `p2`, plane through `p3`.
pub fn cplane_3point(p1: [f64; 3], p2: [f64; 3], p3: [f64; 3]) -> Result<CPlaneFrame, i32> {
    if !finite3(p1) || !finite3(p2) || !finite3(p3) {
        return Err(ERR_DEGENERATE);
    }
    let x = normalize(sub(p2, p1)).ok_or(ERR_DEGENERATE)?;
    let v = sub(p3, p1);
    let y_proj = sub(v, scale(x, dot(v, x)));
    let y = normalize(y_proj).ok_or(ERR_DEGENERATE)?;
    let z = normalize(cross(x, y)).ok_or(ERR_DEGENERATE)?;
    let y_exact = normalize(cross(z, x)).ok_or(ERR_DEGENERATE)?;
    Ok(CPlaneFrame {
        origin: p1,
        xaxis: x,
        yaxis: y_exact,
    })
}

/// `Rotate`: rotate `frame` around X (`0`), Y (`1`), or Z (`2`) by `angle_deg` degrees.
pub fn cplane_rotate(frame: &[f64; 9], axis_code: u32, angle_deg: f64) -> Result<CPlaneFrame, i32> {
    if !angle_deg.is_finite() {
        return Err(ERR_DEGENERATE);
    }
    let f = validate_frame(frame)?;
    let z = normalize(cross(f.xaxis, f.yaxis)).ok_or(ERR_DEGENERATE)?;
    let axis = match axis_code {
        AXIS_X => f.xaxis,
        AXIS_Y => f.yaxis,
        AXIS_Z => z,
        _ => return Err(ERR_ABI),
    };
    let rad = angle_deg.to_radians();
    let x_rot = normalize(rotate_vec_rodrigues(f.xaxis, axis, rad)).ok_or(ERR_DEGENERATE)?;
    let y_rot = normalize(rotate_vec_rodrigues(f.yaxis, axis, rad)).ok_or(ERR_DEGENERATE)?;
    let z_rot = normalize(cross(x_rot, y_rot)).ok_or(ERR_DEGENERATE)?;
    let y_exact = normalize(cross(z_rot, x_rot)).ok_or(ERR_DEGENERATE)?;
    Ok(CPlaneFrame {
        origin: f.origin,
        xaxis: x_rot,
        yaxis: y_exact,
    })
}

/// `Curve` (and general perpendicular-to-vector frame): origin at `point`, Z along `tangent`.
pub fn cplane_from_xz(
    origin: [f64; 3],
    x_hint: [f64; 3],
    z_axis: [f64; 3],
) -> Result<CPlaneFrame, i32> {
    frame_from_origin_z_hints(origin, z_axis, &[x_hint])
}

/// `Surface`: origin at `point`, Z along `normal` (or `du × dv` if `normal` is zero),
/// X along `du` projected onto tangent plane (else `dv`, else canonical fallback).
pub fn cplane_surface_tangent(
    point: [f64; 3],
    du: [f64; 3],
    dv: [f64; 3],
    normal: [f64; 3],
) -> Result<CPlaneFrame, i32> {
    if !finite3(du) || !finite3(dv) || !finite3(normal) {
        return Err(ERR_DEGENERATE);
    }
    let du_hat = normalize_direction(du);
    let dv_hat = normalize_direction(dv);
    let z_raw = if let Some(n_hat) = normalize_direction(normal) {
        n_hat
    } else {
        let u = du_hat.ok_or(ERR_DEGENERATE)?;
        let v = dv_hat.ok_or(ERR_DEGENERATE)?;
        // Cross product of unit derivatives has length |sin(theta)|; reject parallel tangents.
        normalize(cross(u, v)).ok_or(ERR_DEGENERATE)?
    };
    let mut hints = [[0.0_f64; 3]; 2];
    let mut n_hints = 0;
    if let Some(u) = du_hat {
        hints[n_hints] = u;
        n_hints += 1;
    }
    if let Some(v) = dv_hat {
        hints[n_hints] = v;
        n_hints += 1;
    }
    frame_from_origin_z_hints(point, z_raw, &hints[..n_hints])
}

/// `Through`: translate `frame.origin` along `zaxis` so the plane passes through `point`.
pub fn cplane_through(frame: &[f64; 9], point: [f64; 3]) -> Result<CPlaneFrame, i32> {
    if !finite3(point) {
        return Err(ERR_DEGENERATE);
    }
    let f = validate_frame(frame)?;
    let z = normalize(cross(f.xaxis, f.yaxis)).ok_or(ERR_DEGENERATE)?;
    let dist = dot(sub(point, f.origin), z);
    let new_origin = add(f.origin, scale(z, dist));
    if !dist.is_finite() || !finite3(new_origin) {
        return Err(ERR_DEGENERATE);
    }
    Ok(CPlaneFrame {
        origin: new_origin,
        xaxis: f.xaxis,
        yaxis: f.yaxis,
    })
}

fn spans_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(std::mem::size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(std::mem::size_of::<U>()) else {
        return true;
    };
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn read_f64_array<const N: usize>(ptr: *const f64) -> Option<[f64; N]> {
    if !raw_span_is_valid(ptr, N) || ptr.is_null() {
        return None;
    }
    let mut out = [0.0_f64; N];
    unsafe { ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), N) };
    Some(out)
}

unsafe fn write_frame_out(
    out_frame: *mut f64,
    out_len: usize,
    inputs: &[(*const f64, usize)],
    compute: impl FnOnce() -> Result<CPlaneFrame, i32>,
) -> i32 {
    if !raw_span_is_valid(out_frame.cast_const(), out_len) {
        return ERR_ABI;
    }
    for &(in_ptr, in_len) in inputs {
        if !raw_span_is_valid(in_ptr, in_len) || in_ptr.is_null() {
            return ERR_ABI;
        }
        if spans_overlap(in_ptr, in_len, out_frame.cast_const(), out_len) {
            return ERR_ABI;
        }
    }
    if out_len < FRAME_DOUBLES {
        return ERR_SHORT;
    }
    if out_frame.is_null() {
        return ERR_ABI;
    }
    match compute() {
        Ok(frame) => {
            let arr = frame.to_array();
            unsafe { ptr::copy_nonoverlapping(arr.as_ptr(), out_frame, FRAME_DOUBLES) };
            OK
        }
        Err(code) => code,
    }
}

/// Stable ABI version for `cplane_ops`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_cplane_abi_version() -> u32 {
    CPLANE_ABI_VERSION
}

/// Construct a CPlane from three points (`p1`=origin, `p2`=X direction, `p3`=plane point).
///
/// # Safety
/// `p1`, `p2`, `p3` must each point to 3 readable `f64`s; `out_frame` must point to
/// `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_3point(
    p1: *const f64,
    p2: *const f64,
    p3: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(out_frame, out_len, &[(p1, 3), (p2, 3), (p3, 3)], || {
            let v1 = read_f64_array::<3>(p1).ok_or(ERR_ABI)?;
            let v2 = read_f64_array::<3>(p2).ok_or(ERR_ABI)?;
            let v3 = read_f64_array::<3>(p3).ok_or(ERR_ABI)?;
            cplane_3point(v1, v2, v3)
        })
    }
}

/// Rotate an existing CPlane (`frame` = 9 `f64`s) around `axis_code` (0=X, 1=Y, 2=Z) by `angle_deg`.
///
/// # Safety
/// `frame` must point to 9 readable `f64`s; `out_frame` must point to `out_len` writable
/// `f64`s without overlapping `frame`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_rotate(
    frame: *const f64,
    axis_code: u32,
    angle_deg: f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(out_frame, out_len, &[(frame, 9)], || {
            let f = read_f64_array::<9>(frame).ok_or(ERR_ABI)?;
            cplane_rotate(&f, axis_code, angle_deg)
        })
    }
}

/// Construct a CPlane perpendicular to a curve tangent at `point`.
///
/// # Safety
/// `point`, `tangent`, `hint_x` must each point to 3 readable `f64`s; `out_frame` must
/// point to `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_curve_perp(
    point: *const f64,
    tangent: *const f64,
    hint_x: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(point, 3), (tangent, 3), (hint_x, 3)],
            || {
                let p = read_f64_array::<3>(point).ok_or(ERR_ABI)?;
                let t = read_f64_array::<3>(tangent).ok_or(ERR_ABI)?;
                let h = read_f64_array::<3>(hint_x).ok_or(ERR_ABI)?;
                cplane_from_xz(p, h, t)
            },
        )
    }
}

/// Construct a CPlane tangent to a surface at `point` from `du`, `dv`, and `normal`.
///
/// # Safety
/// `point`, `du`, `dv`, `normal` must each point to 3 readable `f64`s; `out_frame` must
/// point to `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_surface_tangent(
    point: *const f64,
    du: *const f64,
    dv: *const f64,
    normal: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(point, 3), (du, 3), (dv, 3), (normal, 3)],
            || {
                let p = read_f64_array::<3>(point).ok_or(ERR_ABI)?;
                let u = read_f64_array::<3>(du).ok_or(ERR_ABI)?;
                let v = read_f64_array::<3>(dv).ok_or(ERR_ABI)?;
                let n = read_f64_array::<3>(normal).ok_or(ERR_ABI)?;
                cplane_surface_tangent(p, u, v, n)
            },
        )
    }
}

/// Move `frame` along its normal so it passes through `point`.
///
/// # Safety
/// `frame` must point to 9 readable `f64`s and `point` to 3 readable `f64`s; `out_frame`
/// must point to `out_len` writable `f64`s without overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_through(
    frame: *const f64,
    point: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(out_frame, out_len, &[(frame, 9), (point, 3)], || {
            let f = read_f64_array::<9>(frame).ok_or(ERR_ABI)?;
            let p = read_f64_array::<3>(point).ok_or(ERR_ABI)?;
            cplane_through(&f, p)
        })
    }
}

/// Construct an orthonormal right-handed CPlane from `origin`, `x_hint`, and `z_axis`.
///
/// # Safety
/// `origin`, `x_hint`, `z_axis` must each point to 3 readable `f64`s; `out_frame` must
/// point to `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_from_xz(
    origin: *const f64,
    x_hint: *const f64,
    z_axis: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(origin, 3), (x_hint, 3), (z_axis, 3)],
            || {
                let o = read_f64_array::<3>(origin).ok_or(ERR_ABI)?;
                let x = read_f64_array::<3>(x_hint).ok_or(ERR_ABI)?;
                let z = read_f64_array::<3>(z_axis).ok_or(ERR_ABI)?;
                cplane_from_xz(o, x, z)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_orthonormal(f: CPlaneFrame) {
        let xlen = dot(f.xaxis, f.xaxis).sqrt();
        let ylen = dot(f.yaxis, f.yaxis).sqrt();
        assert!((xlen - 1.0).abs() < 1e-12);
        assert!((ylen - 1.0).abs() < 1e-12);
        assert!(dot(f.xaxis, f.yaxis).abs() < 1e-12);
    }

    #[test]
    fn three_point_builds_exact_right_handed_frame_and_rejects_degenerate() {
        let f = cplane_3point([1.0, 2.0, 3.0], [4.0, 2.0, 3.0], [1.0, 2.0, 8.0]).unwrap();
        assert_orthonormal(f);
        assert_eq!(f.origin, [1.0, 2.0, 3.0]);
        assert!((f.xaxis[0] - 1.0).abs() < 1e-12);
        assert!((f.yaxis[2] - 1.0).abs() < 1e-12);
        let z = cross(f.xaxis, f.yaxis);
        assert!((z[1] + 1.0).abs() < 1e-12);

        assert_eq!(
            cplane_3point([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_3point([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn rotate_about_x_y_z_preserves_origin_and_right_handedness() {
        let top = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let rz = cplane_rotate(&top, AXIS_Z, 90.0).unwrap();
        assert_orthonormal(rz);
        assert!((rz.xaxis[1] - 1.0).abs() < 1e-12);
        assert!((rz.yaxis[0] + 1.0).abs() < 1e-12);

        let rx = cplane_rotate(&top, AXIS_X, 90.0).unwrap();
        assert_orthonormal(rx);
        assert!((rx.xaxis[0] - 1.0).abs() < 1e-12);
        assert!((rx.yaxis[2] - 1.0).abs() < 1e-12);

        let ry = cplane_rotate(&top, AXIS_Y, 90.0).unwrap();
        assert_orthonormal(ry);
        assert!((ry.xaxis[2] + 1.0).abs() < 1e-12);
        assert!((ry.yaxis[1] - 1.0).abs() < 1e-12);

        assert_eq!(cplane_rotate(&top, 99, 45.0), Err(ERR_ABI));
    }

    #[test]
    fn curve_perp_and_surface_tangent_and_through_frames() {
        let cp = cplane_from_xz([2.0, 3.0, 4.0], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        assert_orthonormal(cp);
        assert!((dot(cross(cp.xaxis, cp.yaxis), [1.0, 0.0, 0.0]) - 1.0).abs() < 1e-12);

        let st = cplane_surface_tangent(
            [0.0, 0.0, 5.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
        )
        .unwrap();
        assert_orthonormal(st);
        assert!((st.xaxis[1] - 1.0).abs() < 1e-12);
        assert!((st.yaxis[2] - 1.0).abs() < 1e-12);

        let top = [1.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let th = cplane_through(&top, [9.0, -4.0, 7.5]).unwrap();
        assert_eq!(th.origin, [1.0, 2.0, 7.5]);
        assert_eq!(th.xaxis, [1.0, 0.0, 0.0]);
        assert_eq!(th.yaxis, [0.0, 1.0, 0.0]);

        // Regular surface with small derivatives (1e-5) and small normal (1e-10) succeeds,
        // preserving reversed normal orientation, while parallel derivatives are rejected.
        let small_srf = cplane_surface_tangent(
            [1.0, 2.0, 3.0],
            [1.0e-5, 0.0, 0.0],
            [0.0, 1.0e-5, 0.0],
            [0.0, 0.0, -1.0e-10],
        )
        .unwrap();
        assert_orthonormal(small_srf);
        assert!((small_srf.xaxis[0] - 1.0).abs() < 1e-12);
        assert!((cross(small_srf.xaxis, small_srf.yaxis)[2] + 1.0).abs() < 1e-12);

        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [1.0e-5, 0.0, 0.0],
                [2.0e-5, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );

        // Overflowing Through offset returns ERR_DEGENERATE rather than non-finite Ok.
        let huge = [0.0, 0.0, -1.0e308, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        assert_eq!(
            cplane_through(&huge, [0.0, 0.0, 1.0e308]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn abi_handles_maybe_uninit_short_ok_and_overlap_checks() {
        let p1 = [1.0, 0.0, 0.0];
        let p2 = [2.0, 0.0, 0.0];
        let p3 = [1.0, 1.0, 0.0];

        // Short MaybeUninit buffer returns ERR_SHORT without writing.
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 4];
        let rc_short = unsafe {
            narwhal_pure_core_cplane_3point(
                p1.as_ptr(),
                p2.as_ptr(),
                p3.as_ptr(),
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);

        // Full MaybeUninit buffer returns OK and initializes all 9 doubles.
        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 9];
        let rc_ok = unsafe {
            narwhal_pure_core_cplane_3point(
                p1.as_ptr(),
                p2.as_ptr(),
                p3.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                ok_buf.len(),
            )
        };
        assert_eq!(rc_ok, OK);
        let init: [f64; 9] = unsafe { std::mem::transmute(ok_buf) };
        assert_eq!(&init[0..3], &[1.0, 0.0, 0.0]);
        assert_eq!(&init[3..6], &[1.0, 0.0, 0.0]);
        assert_eq!(&init[6..9], &[0.0, 1.0, 0.0]);

        // Overlapping input and output buffer is refused before any read/write.
        let mut overlap = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let before = overlap;
        let rc_overlap = unsafe {
            narwhal_pure_core_cplane_rotate(
                overlap.as_ptr(),
                AXIS_Z,
                90.0,
                overlap.as_mut_ptr(),
                overlap.len(),
            )
        };
        assert_eq!(rc_overlap, ERR_ABI);
        assert_eq!(overlap, before);

        // Null pointer is rejected cleanly.
        let rc_null = unsafe {
            narwhal_pure_core_cplane_through(
                std::ptr::null(),
                p1.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                9,
            )
        };
        assert_eq!(rc_null, ERR_ABI);
    }
}
