//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Perpendicular curve-frame construction and axis projection for `Ellipse AroundCurve`.
//!
//! `OURS:` The repository did not previously specify `Ellipse AroundCurve`.
//! Given a curve point `center` and curve `tangent`, we construct a right-handed
//! orthonormal frame `(e1, e2, n)` with `n = normalize(tangent)` and deterministic
//! up-vector stabilization (`up_hint` -> world Z -> world Y -> world X).
//! Both axis picks are projected onto the plane perpendicular to `n` through `center`:
//! `a1` defines the first semi-axis direction `u` and length `a`; `a2` (either a
//! projected point or a typed scalar distance) defines the orthogonal semi-axis
//! along `v = n x u` with length `b`.

use crate::raw_span_is_valid;
use std::mem::size_of;
use std::ptr;

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_ABI: i32 = -1;
pub const ERR_SHORT: i32 = -3;
pub const ERR_NONFINITE: i32 = 1;
pub const ERR_DEGENERATE_TANGENT: i32 = 2;
pub const ERR_AXIS1_ZERO_OR_COLLINEAR: i32 = 3;
pub const ERR_AXIS2_ZERO_OR_COLLINEAR: i32 = 4;

const TANGENT_EPS: f64 = 1.0e-12;
const FRAME_SIN_EPS: f64 = 1.0e-6;
const AXIS_EPS: f64 = 1.0e-9;

pub type Vec3 = [f64; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AroundCurveError {
    NonFinite,
    DegenerateTangent,
    Axis1ZeroOrCollinear,
    Axis2ZeroOrCollinear,
}

impl AroundCurveError {
    pub const fn code(self) -> i32 {
        match self {
            Self::NonFinite => ERR_NONFINITE,
            Self::DegenerateTangent => ERR_DEGENERATE_TANGENT,
            Self::Axis1ZeroOrCollinear => ERR_AXIS1_ZERO_OR_COLLINEAR,
            Self::Axis2ZeroOrCollinear => ERR_AXIS2_ZERO_OR_COLLINEAR,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerpFrame {
    pub e1: Vec3,
    pub e2: Vec3,
    pub normal: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AroundCurveEllipse {
    pub center: Vec3,
    pub axis1: Vec3,
    pub axis2: Vec3,
    pub normal: Vec3,
    pub frame_e1: Vec3,
    pub frame_e2: Vec3,
    pub semi_a: f64,
    pub semi_b: f64,
}

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[inline]
fn sub3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add_scaled(a: Vec3, b: Vec3, scale: f64) -> Vec3 {
    [
        a[0] + scale * b[0],
        a[1] + scale * b[1],
        a[2] + scale * b[2],
    ]
}

#[inline]
fn dot3(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(a: Vec3) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
fn normalize3(a: Vec3, eps: f64) -> Option<Vec3> {
    let len = norm3(a);
    if !len.is_finite() || len <= eps {
        return None;
    }
    let inv = 1.0 / len;
    let out = [a[0] * inv, a[1] * inv, a[2] * inv];
    all_finite(&out).then_some(out)
}

/// Build a right-handed orthonormal frame `(e1, e2, normal)` perpendicular to `tangent`.
///
/// `OURS:` Stabilizes the first basis direction deterministically from `up_hint`
/// (typically the active CPlane normal) when non-parallel to `normal`, falling back
/// in fixed order through world Z, world Y, and world X.
pub fn curve_perp_frame(
    tangent: Vec3,
    up_hint: Option<Vec3>,
) -> Result<PerpFrame, AroundCurveError> {
    if !all_finite(&tangent) {
        return Err(AroundCurveError::NonFinite);
    }
    if let Some(hint) = up_hint {
        if !all_finite(&hint) {
            return Err(AroundCurveError::NonFinite);
        }
    }
    let normal = normalize3(tangent, TANGENT_EPS).ok_or(AroundCurveError::DegenerateTangent)?;

    let mut candidates = [[0.0_f64; 3]; 4];
    let mut count = 0usize;
    if let Some(hint) = up_hint.and_then(|h| normalize3(h, TANGENT_EPS)) {
        candidates[count] = hint;
        count += 1;
    }
    for fallback in [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]] {
        candidates[count] = fallback;
        count += 1;
    }

    let mut chosen_e1 = None;
    for cand in &candidates[..count] {
        let raw = cross3(*cand, normal);
        if let Some(unit_e1) = normalize3(raw, FRAME_SIN_EPS) {
            chosen_e1 = Some(unit_e1);
            break;
        }
    }
    let e1_init = chosen_e1.ok_or(AroundCurveError::DegenerateTangent)?;
    // Re-orthogonalize once against `normal` so orthogonality holds to machine precision.
    let e1 = normalize3(
        add_scaled(e1_init, normal, -dot3(e1_init, normal)),
        FRAME_SIN_EPS,
    )
    .ok_or(AroundCurveError::DegenerateTangent)?;
    let e2 =
        normalize3(cross3(normal, e1), FRAME_SIN_EPS).ok_or(AroundCurveError::DegenerateTangent)?;

    Ok(PerpFrame { e1, e2, normal })
}

/// Project ellipse axis picks onto the plane perpendicular to `tangent` at `center`.
pub fn solve_ellipse_around_curve(
    center: Vec3,
    tangent: Vec3,
    up_hint: Option<Vec3>,
    axis1_pick: Vec3,
    axis2_pick: Option<Vec3>,
    axis2_distance: Option<f64>,
) -> Result<AroundCurveEllipse, AroundCurveError> {
    if !all_finite(&center) || !all_finite(&axis1_pick) {
        return Err(AroundCurveError::NonFinite);
    }
    if let Some(p2) = axis2_pick {
        if !all_finite(&p2) {
            return Err(AroundCurveError::NonFinite);
        }
    }
    if let Some(dist) = axis2_distance {
        if !dist.is_finite() {
            return Err(AroundCurveError::NonFinite);
        }
    }

    let frame = curve_perp_frame(tangent, up_hint)?;
    let n = frame.normal;

    // Project `(axis1_pick - center)` onto the plane perpendicular to `n`.
    let d1 = sub3(axis1_pick, center);
    let d1_plane = add_scaled(d1, n, -dot3(d1, n));
    let semi_a = norm3(d1_plane);
    if !semi_a.is_finite() || semi_a < AXIS_EPS {
        return Err(AroundCurveError::Axis1ZeroOrCollinear);
    }
    let u_init = [
        d1_plane[0] / semi_a,
        d1_plane[1] / semi_a,
        d1_plane[2] / semi_a,
    ];
    // Re-orthogonalize `u` against `n` so `(axis1 - center) . n == 0` to machine precision.
    let u = normalize3(add_scaled(u_init, n, -dot3(u_init, n)), TANGENT_EPS)
        .ok_or(AroundCurveError::Axis1ZeroOrCollinear)?;
    let v_unit =
        normalize3(cross3(n, u), TANGENT_EPS).ok_or(AroundCurveError::Axis1ZeroOrCollinear)?;

    let (b_signed, semi_b) = match (axis2_distance, axis2_pick) {
        (Some(dist), _) => {
            if dist < AXIS_EPS {
                return Err(AroundCurveError::Axis2ZeroOrCollinear);
            }
            (dist, dist)
        }
        (None, Some(p2)) => {
            let d2 = sub3(p2, center);
            let signed = dot3(d2, v_unit);
            let abs_b = signed.abs();
            if !abs_b.is_finite() || abs_b < AXIS_EPS {
                return Err(AroundCurveError::Axis2ZeroOrCollinear);
            }
            (signed, abs_b)
        }
        (None, None) => return Err(AroundCurveError::Axis2ZeroOrCollinear),
    };

    let axis1 = add_scaled(center, u, semi_a);
    let axis2 = add_scaled(center, v_unit, b_signed);
    if !all_finite(&axis1) || !all_finite(&axis2) {
        return Err(AroundCurveError::NonFinite);
    }

    Ok(AroundCurveEllipse {
        center,
        axis1,
        axis2,
        normal: n,
        frame_e1: frame.e1,
        frame_e2: frame.e2,
        semi_a,
        semi_b,
    })
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    Some((start, start.checked_add(bytes)?))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Stable ABI version for the `Ellipse AroundCurve` exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_ellipse_around_curve_abi_version() -> u32 {
    ABI_VERSION
}

/// Compute a right-handed orthonormal perpendicular frame `(e1, e2, normal)` from
/// a curve tangent and optional `up_hint`.
///
/// Writes 9 `f64`s (`e1[0..3], e2[3..6], normal[6..9]`) into `out_frame` on `OK (0)`.
/// Returns `ERR_SHORT (-3)` if `out_cap < 9` without writing `out_frame`.
///
/// # Safety
/// `tangent` must reference `tangent_len` readable `f64`s, `up_hint` must reference
/// `up_hint_len` readable `f64`s (or be null when `up_hint_len == 0`), `out_frame`
/// must reference `out_cap` writable `f64`s when `out_cap > 0`, and input/output
/// spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_perp_frame_v1(
    tangent: *const f64,
    tangent_len: usize,
    up_hint: *const f64,
    up_hint_len: usize,
    out_frame: *mut f64,
    out_cap: usize,
) -> i32 {
    if tangent_len != 3 || (up_hint_len != 0 && up_hint_len != 3) {
        return ERR_ABI;
    }
    let Some(t_range) = byte_range(tangent, tangent_len) else {
        return ERR_ABI;
    };
    let Some(u_range) = byte_range(up_hint, up_hint_len) else {
        return ERR_ABI;
    };
    let Some(o_range) = byte_range(out_frame.cast_const(), out_cap) else {
        return ERR_ABI;
    };
    if ranges_overlap(t_range, o_range) || ranges_overlap(u_range, o_range) {
        return ERR_ABI;
    }
    if out_cap < 9 {
        return ERR_SHORT;
    }

    let t_slice = unsafe { std::slice::from_raw_parts(tangent, 3) };
    let tang = [t_slice[0], t_slice[1], t_slice[2]];
    let hint = if up_hint_len == 3 {
        let u_slice = unsafe { std::slice::from_raw_parts(up_hint, 3) };
        Some([u_slice[0], u_slice[1], u_slice[2]])
    } else {
        None
    };

    match curve_perp_frame(tang, hint) {
        Ok(frame) => {
            let packed = [
                frame.e1[0],
                frame.e1[1],
                frame.e1[2],
                frame.e2[0],
                frame.e2[1],
                frame.e2[2],
                frame.normal[0],
                frame.normal[1],
                frame.normal[2],
            ];
            unsafe {
                ptr::copy_nonoverlapping(packed.as_ptr(), out_frame, 9);
            }
            OK
        }
        Err(err) => err.code(),
    }
}

/// Solve `Ellipse AroundCurve` frame and projected semi-axis endpoints.
///
/// `inputs` contains 16 `f64`s:
/// `[center(3), tangent(3), up_hint(3), axis1_pick(3), axis2_pick(3), axis2_distance(1)]`.
/// `has_axis2_distance` must be `0` (use `axis2_pick`) or `1` (use `axis2_distance`).
///
/// Writes 20 `f64`s into `out_data` on `OK (0)`:
/// `[center(3), axis1(3), axis2(3), normal(3), frame_e1(3), frame_e2(3), semi_a(1), semi_b(1)]`.
/// Returns `ERR_SHORT (-3)` if `out_cap < 20` without writing `out_data`.
///
/// # Safety
/// `inputs` must reference `inputs_len` readable `f64`s, `out_data` must reference
/// `out_cap` writable `f64`s when `out_cap > 0`, and spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_ellipse_around_curve_v1(
    inputs: *const f64,
    inputs_len: usize,
    has_axis2_distance: u8,
    out_data: *mut f64,
    out_cap: usize,
) -> i32 {
    if inputs_len != 16 || has_axis2_distance > 1 {
        return ERR_ABI;
    }
    let Some(in_range) = byte_range(inputs, inputs_len) else {
        return ERR_ABI;
    };
    let Some(out_range) = byte_range(out_data.cast_const(), out_cap) else {
        return ERR_ABI;
    };
    if ranges_overlap(in_range, out_range) {
        return ERR_ABI;
    }
    if out_cap < 20 {
        return ERR_SHORT;
    }

    let inp = unsafe { std::slice::from_raw_parts(inputs, 16) };
    if !all_finite(inp) {
        return ERR_NONFINITE;
    }
    let center = [inp[0], inp[1], inp[2]];
    let tangent = [inp[3], inp[4], inp[5]];
    let up_hint = [inp[6], inp[7], inp[8]];
    let axis1_pick = [inp[9], inp[10], inp[11]];
    let axis2_pick = (has_axis2_distance == 0).then_some([inp[12], inp[13], inp[14]]);
    let axis2_distance = (has_axis2_distance == 1).then_some(inp[15]);

    match solve_ellipse_around_curve(
        center,
        tangent,
        Some(up_hint),
        axis1_pick,
        axis2_pick,
        axis2_distance,
    ) {
        Ok(solved) => {
            let packed = [
                solved.center[0],
                solved.center[1],
                solved.center[2],
                solved.axis1[0],
                solved.axis1[1],
                solved.axis1[2],
                solved.axis2[0],
                solved.axis2[1],
                solved.axis2[2],
                solved.normal[0],
                solved.normal[1],
                solved.normal[2],
                solved.frame_e1[0],
                solved.frame_e1[1],
                solved.frame_e1[2],
                solved.frame_e2[0],
                solved.frame_e2[1],
                solved.frame_e2[2],
                solved.semi_a,
                solved.semi_b,
            ];
            unsafe {
                ptr::copy_nonoverlapping(packed.as_ptr(), out_data, 20);
            }
            OK
        }
        Err(err) => err.code(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_orthonormal_right_handed(frame: &PerpFrame) {
        assert!((norm3(frame.e1) - 1.0).abs() < 1.0e-12);
        assert!((norm3(frame.e2) - 1.0).abs() < 1.0e-12);
        assert!((norm3(frame.normal) - 1.0).abs() < 1.0e-12);
        assert!(dot3(frame.e1, frame.e2).abs() < 1.0e-12);
        assert!(dot3(frame.e1, frame.normal).abs() < 1.0e-12);
        assert!(dot3(frame.e2, frame.normal).abs() < 1.0e-12);
        assert!((dot3(cross3(frame.e1, frame.e2), frame.normal) - 1.0).abs() < 1.0e-12);
    }

    #[test]
    fn perp_frame_handles_tilted_and_parallel_up_hints() {
        let f_tilted = curve_perp_frame([3.0, 4.0, 12.0], Some([0.0, 0.0, 1.0])).unwrap();
        assert_orthonormal_right_handed(&f_tilted);

        // Tangent parallel to up_hint=(0,0,1) falls back deterministically to world Y then X.
        let f_z = curve_perp_frame([0.0, 0.0, 5.0], Some([0.0, 0.0, 1.0])).unwrap();
        assert_orthonormal_right_handed(&f_z);
        // (0,1,0) x (0,0,1) = (1,0,0), normal x e1 = (0,0,1) x (1,0,0) = (0,1,0).
        assert!((f_z.e1[0] - 1.0).abs() < 1.0e-12);
        assert!((f_z.e2[1] - 1.0).abs() < 1.0e-12);

        // Zero up_hint falls back deterministically too.
        let f_zero_hint = curve_perp_frame([0.0, 1.0, 0.0], Some([0.0, 0.0, 0.0])).unwrap();
        assert_orthonormal_right_handed(&f_zero_hint);
    }

    #[test]
    fn solve_projects_off_plane_picks_onto_perpendicular_plane() {
        // Curve along (1, 1, 1) through center (2, 3, 4).
        let center = [2.0, 3.0, 4.0];
        let tangent = [2.0, 2.0, 2.0];
        // Pick 1 has an intentional parallel offset along tangent (+5, +5, +5) plus
        // an orthogonal offset in the plane.
        let axis1_pick = [2.0 + 5.0 + 3.0, 3.0 + 5.0 - 3.0, 4.0 + 5.0];
        // Pick 2 has both tangent component and first-axis component.
        let axis2_pick = [2.0 + 1.0 + 1.0, 3.0 - 1.0 + 1.0, 4.0 - 2.0 + 1.0];

        let solved = solve_ellipse_around_curve(
            center,
            tangent,
            Some([0.0, 0.0, 1.0]),
            axis1_pick,
            Some(axis2_pick),
            None,
        )
        .unwrap();

        let u = sub3(solved.axis1, solved.center);
        let v = sub3(solved.axis2, solved.center);
        assert!(dot3(u, solved.normal).abs() < 1.0e-12);
        assert!(dot3(v, solved.normal).abs() < 1.0e-12);
        assert!(dot3(u, v).abs() < 1.0e-12);
        // Orthogonal projection of (3, -3, 0) has length sqrt(18).
        assert!((solved.semi_a - 18.0_f64.sqrt()).abs() < 1.0e-12);
        // Along v_unit = normalize((1,1,1) x (1,-1,0)) = normalize(1, 1, -2),
        // (1, -1, -2) . (1, 1, -2)/sqrt(6) = 4/sqrt(6).
        let expected_b = 4.0 / 6.0_f64.sqrt();
        assert!((solved.semi_b - expected_b).abs() < 1.0e-12);
    }

    // Ported from spike/test_ellipse_around_curve.py: four off-plane cases
    // (one scalar distance) against an independent projection oracle.
    #[test]
    fn solve_matches_independent_projection_oracle() {
        fn d(a: Vec3, b: Vec3) -> f64 {
            a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
        }
        fn s(a: Vec3, b: Vec3) -> Vec3 {
            [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
        }
        fn k(a: Vec3, f: f64) -> Vec3 {
            [a[0] * f, a[1] * f, a[2] * f]
        }
        type Case = (Vec3, Vec3, Vec3, Option<Vec3>, Option<f64>);
        let cases: [Case; 5] = [
            (
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                Some([0.0, 0.0, 2.0]),
                None,
            ),
            (
                [2.0, 3.0, 4.0],
                [2.0, 2.0, 2.0],
                [10.0, 5.0, 9.0],
                Some([4.0, 3.0, 3.0]),
                None,
            ),
            (
                [1.0, -2.0, 5.0],
                [0.0, 0.0, -4.0],
                [4.0, -2.0, 9.0],
                None,
                Some(3.25),
            ),
            (
                [1.0, 2.0, 3.0],
                [3.0, -4.0, 12.0],
                [1.0, 7.0, 3.0],
                Some([-2.0, 2.0, -5.0]),
                None,
            ),
            (
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                Some([0.0, 0.0, -2.0]),
                None,
            ),
        ];
        for (c, t, p1, p2, dist) in cases {
            let n = k(t, 1.0 / d(t, t).sqrt());
            let d1 = s(p1, c);
            let d1p = s(d1, k(n, d(d1, n)));
            let a = d(d1p, d1p).sqrt();
            let u = k(d1p, 1.0 / a);
            let v = [
                n[1] * u[2] - n[2] * u[1],
                n[2] * u[0] - n[0] * u[2],
                n[0] * u[1] - n[1] * u[0],
            ];
            let (bs, b) = match (p2, dist) {
                (Some(p), _) => {
                    let x = d(s(p, c), v);
                    (x, x.abs())
                }
                (None, Some(x)) => (x, x),
                _ => unreachable!(),
            };
            let sol = solve_ellipse_around_curve(c, t, None, p1, p2, dist).unwrap();
            let want_a1 = [c[0] + a * u[0], c[1] + a * u[1], c[2] + a * u[2]];
            let want_a2 = [c[0] + bs * v[0], c[1] + bs * v[1], c[2] + bs * v[2]];
            for (got, want) in [
                (sol.center, c),
                (sol.axis1, want_a1),
                (sol.axis2, want_a2),
                (sol.normal, n),
            ] {
                for i in 0..3 {
                    assert!((got[i] - want[i]).abs() < 1e-12, "{got:?} vs {want:?}");
                }
            }
            assert!((sol.semi_a - a).abs() < 1e-12 && (sol.semi_b - b).abs() < 1e-12);
        }
    }

    #[test]
    fn solve_supports_axis2_scalar_distance() {
        let solved = solve_ellipse_around_curve(
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Some([0.0, 0.0, 1.0]),
            [1.0, 5.0, 0.0],
            None,
            Some(2.5),
        )
        .unwrap();

        assert!((solved.semi_a - 5.0).abs() < 1.0e-12);
        assert!((solved.semi_b - 2.5).abs() < 1.0e-12);
        assert!((solved.axis1[0] - 1.0).abs() < 1.0e-12);
        assert!((solved.axis1[1] - 5.0).abs() < 1.0e-12);
        assert!((solved.axis2[0] - 1.0).abs() < 1.0e-12);
        assert!((solved.axis2[2] - 2.5).abs() < 1.0e-12);
    }

    #[test]
    fn solve_refuses_degenerate_tangent_and_zero_or_collinear_axes() {
        assert_eq!(
            solve_ellipse_around_curve(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                None,
                [1.0, 0.0, 0.0],
                Some([0.0, 1.0, 0.0]),
                None,
            ),
            Err(AroundCurveError::DegenerateTangent)
        );
        // First axis parallel to tangent -> zero projection in perp plane.
        assert_eq!(
            solve_ellipse_around_curve(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                None,
                [0.0, 0.0, 4.0],
                Some([0.0, 2.0, 0.0]),
                None,
            ),
            Err(AroundCurveError::Axis1ZeroOrCollinear)
        );
        // Second axis collinear with first axis (and tangent).
        assert_eq!(
            solve_ellipse_around_curve(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                None,
                [3.0, 0.0, 0.0],
                Some([6.0, 0.0, 5.0]),
                None,
            ),
            Err(AroundCurveError::Axis2ZeroOrCollinear)
        );
        // Non-positive distance.
        assert_eq!(
            solve_ellipse_around_curve(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                None,
                [3.0, 0.0, 0.0],
                None,
                Some(-2.0),
            ),
            Err(AroundCurveError::Axis2ZeroOrCollinear)
        );
        // Non-finite input.
        assert_eq!(
            solve_ellipse_around_curve(
                [f64::NAN, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                None,
                [3.0, 0.0, 0.0],
                Some([0.0, 2.0, 0.0]),
                None,
            ),
            Err(AroundCurveError::NonFinite)
        );
    }

    #[test]
    fn ffi_frame_and_solve_cover_maybeuninit_short_overlap_and_errors() {
        assert_eq!(narwhal_pure_core_ellipse_around_curve_abi_version(), 1);

        let inputs = [
            1.0, 2.0, 3.0, // center
            1.0, 0.0, 0.0, // tangent
            0.0, 0.0, 1.0, // up_hint
            1.0, 6.0, 3.0, // axis1_pick (semi_a = 4)
            1.0, 2.0, 5.0, // axis2_pick (semi_b = 2)
            0.0, // unused distance
        ];

        unsafe {
            // ERR_SHORT with MaybeUninit must not write.
            let mut short_frame = MaybeUninit::<[f64; 4]>::uninit();
            assert_eq!(
                narwhal_pure_core_curve_perp_frame_v1(
                    inputs[3..6].as_ptr(),
                    3,
                    inputs[6..9].as_ptr(),
                    3,
                    short_frame.as_mut_ptr().cast::<f64>(),
                    4,
                ),
                ERR_SHORT
            );
            let mut short_out = MaybeUninit::<[f64; 10]>::uninit();
            assert_eq!(
                narwhal_pure_core_ellipse_around_curve_v1(
                    inputs.as_ptr(),
                    inputs.len(),
                    0,
                    short_out.as_mut_ptr().cast::<f64>(),
                    10,
                ),
                ERR_SHORT
            );

            // OK with MaybeUninit initializes all outputs.
            let mut frame_uninit = MaybeUninit::<[f64; 9]>::uninit();
            assert_eq!(
                narwhal_pure_core_curve_perp_frame_v1(
                    inputs[3..6].as_ptr(),
                    3,
                    std::ptr::null(),
                    0,
                    frame_uninit.as_mut_ptr().cast::<f64>(),
                    9,
                ),
                OK
            );
            let frame_vals = frame_uninit.assume_init();
            assert!((frame_vals[6] - 1.0).abs() < 1.0e-12);

            let mut solve_uninit = MaybeUninit::<[f64; 20]>::uninit();
            assert_eq!(
                narwhal_pure_core_ellipse_around_curve_v1(
                    inputs.as_ptr(),
                    inputs.len(),
                    0,
                    solve_uninit.as_mut_ptr().cast::<f64>(),
                    20,
                ),
                OK
            );
            let out = solve_uninit.assume_init();
            assert!((out[18] - 4.0).abs() < 1.0e-12);
            assert!((out[19] - 2.0).abs() < 1.0e-12);

            // Overlapping input and output spans are rejected before reads/writes.
            let mut overlap = [0.0_f64; 32];
            overlap[..16].copy_from_slice(&inputs);
            assert_eq!(
                narwhal_pure_core_ellipse_around_curve_v1(
                    overlap.as_ptr(),
                    16,
                    0,
                    overlap[4..].as_mut_ptr(),
                    20,
                ),
                ERR_ABI
            );
            let mut frame_overlap = [1.0_f64, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            assert_eq!(
                narwhal_pure_core_curve_perp_frame_v1(
                    frame_overlap.as_ptr(),
                    3,
                    std::ptr::null(),
                    0,
                    frame_overlap[1..].as_mut_ptr(),
                    9,
                ),
                ERR_ABI
            );

            // Invalid flags / null pointers / short inputs are rejected without touching output.
            let mut sentinel = [99.0_f64; 20];
            assert_eq!(
                narwhal_pure_core_ellipse_around_curve_v1(
                    inputs.as_ptr(),
                    16,
                    2,
                    sentinel.as_mut_ptr(),
                    20,
                ),
                ERR_ABI
            );
            assert!(sentinel.iter().all(|v| *v == 99.0));

            assert_eq!(
                narwhal_pure_core_ellipse_around_curve_v1(
                    std::ptr::null(),
                    16,
                    0,
                    sentinel.as_mut_ptr(),
                    20,
                ),
                ERR_ABI
            );
            assert!(sentinel.iter().all(|v| *v == 99.0));

            assert_eq!(
                narwhal_pure_core_ellipse_around_curve_v1(
                    inputs.as_ptr(),
                    16,
                    0,
                    std::ptr::null_mut(),
                    20,
                ),
                ERR_ABI
            );
        }
    }
}
