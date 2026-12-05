//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Chained cubic Bézier handle-to-C1 NURBS control-net and knot construction.
//!
//! Takes alternating `(anchor_i, handle_i)` 3-D points (`point_count >= 4`, even)
//! and builds the non-rational clamped degree-3 (order-4) NURBS control net and
//! normalized knot vector. For each segment `i` from `(anchor[i], handle[i])` to
//! `(anchor[j], handle[j])` (`j = (i + 1) % anchor_count`), the incoming handle
//! at `anchor[j]` is `2.0 * anchor[j] - handle[j]` (separate multiply and subtract,
//! matching IEEE 754 `f64` evaluation without FMA), giving the C1 Bézier span
//! `(anchor[i], handle[i], incoming, anchor[j])`. Interior knot boundaries are
//! `boundary / segments` with multiplicity 3 on `[0.0, 1.0]`.

use std::mem::align_of;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_NONFINITE: i32 = -4;

/// Maximum input points accepted in one call (50,000 anchor/handle pairs).
const MAX_POINTS: usize = 100_000;

/// Maximum anchor/handle pairs accepted in one call; the single source of truth
/// for every HandleCurve pair limit (including `handlecurve_spec`).
pub const MAX_ANCHOR_PAIRS: usize = MAX_POINTS / 2;

/// Control-net and knot plan for one chained cubic Bézier handle curve.
#[derive(Debug, Clone, PartialEq)]
pub struct HandleCurvePlan {
    /// Packed `[x, y, z]` Euclidean control points (`3 * segments + 1` points).
    pub controls: Vec<f64>,
    /// Clamped degree-3 openNURBS knot vector (`3 * segments + 3` knots).
    pub knots: Vec<f64>,
    /// Number of cubic Bézier spans (`anchors` when closed, else `anchors - 1`).
    pub segments: usize,
}

/// Errors returned by [`plan_handle_curve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleCurveError {
    /// Fewer than 4 points, odd point count, or excessive input count.
    InvalidCount,
    /// Non-finite input coordinate or overflow while reflecting a handle.
    NonFinite,
}

/// Compute the chained cubic Bézier control net and clamped knot vector.
///
/// `points` contains alternating `(anchor_i, handle_i)` 3-D coordinates.
/// Preserves exact IEEE 754 arithmetic (`2.0 * a1[k] - h1[k]` and
/// `boundary as f64 / segments as f64`).
pub fn plan_handle_curve(
    points: &[[f64; 3]],
    closed: bool,
) -> Result<HandleCurvePlan, HandleCurveError> {
    if points.len() < 4 || !points.len().is_multiple_of(2) || points.len() > MAX_POINTS {
        return Err(HandleCurveError::InvalidCount);
    }
    if points.iter().flatten().any(|v| !v.is_finite()) {
        return Err(HandleCurveError::NonFinite);
    }
    let anchor_count = points.len() / 2;
    let segments = if closed {
        anchor_count
    } else {
        anchor_count - 1
    };
    let cv_count = 3 * segments + 1;
    let mut controls = Vec::with_capacity(cv_count * 3);

    for i in 0..segments {
        let j = (i + 1) % anchor_count;
        let a0 = points[2 * i];
        let h0 = points[2 * i + 1];
        let a1 = points[2 * j];
        let h1 = points[2 * j + 1];
        // Separate multiply and subtract (never FMA) for exact IEEE 754 parity.
        let incoming = [
            2.0 * a1[0] - h1[0],
            2.0 * a1[1] - h1[1],
            2.0 * a1[2] - h1[2],
        ];
        if incoming.iter().any(|v| !v.is_finite()) {
            return Err(HandleCurveError::NonFinite);
        }
        if i == 0 {
            controls.extend_from_slice(&a0);
        }
        controls.extend_from_slice(&h0);
        controls.extend_from_slice(&incoming);
        controls.extend_from_slice(&a1);
    }

    let knot_count = 3 * segments + 3;
    let mut knots = Vec::with_capacity(knot_count);
    knots.extend_from_slice(&[0.0; 3]);
    let seg_f = segments as f64;
    for boundary in 1..segments {
        let k = boundary as f64 / seg_f;
        knots.extend_from_slice(&[k; 3]);
    }
    knots.extend_from_slice(&[1.0; 3]);

    Ok(HandleCurvePlan {
        controls,
        knots,
        segments,
    })
}

fn byte_span(addr: usize, count: usize, elem_size: usize) -> Option<(usize, usize)> {
    let bytes = count.checked_mul(elem_size)?;
    if bytes > isize::MAX as usize {
        return None;
    }
    if bytes == 0 {
        return Some((addr, 0));
    }
    let end = addr.checked_add(bytes)?;
    Some((addr, end))
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Plan a chained cubic Bézier C1 NURBS curve into caller-owned buffers.
///
/// `points` points to `point_count` alternating `(anchor_i, handle_i)` 3-D
/// points (`point_count * 3` `f64` values). `closed` must be `0` (open) or `1`
/// (closed).
///
/// Supports two-pass capacity querying: when `control_capacity` or
/// `knot_capacity` is smaller than required (including `0` with null output
/// pointers), `*out_control_count`, `*out_knot_count`, and `*out_segment_count`
/// receive the required lengths and `ERR_SIZE` (`-3`) is returned without
/// touching `out_controls` or `out_knots`.
///
/// Return codes:
/// - `0`: success
/// - `-1`: null, misaligned, overflowing, or overlapping pointer/span
/// - `-2`: invalid `closed` flag, `point_count < 4`, odd `point_count`, or exceeds limit
/// - `-3`: output capacity too small (sizes written to `out_*_count`)
/// - `-4`: non-finite input coordinate or handle reflection overflow
///
/// # Safety
///
/// For non-zero counts/capacities, `points` must be readable for
/// `point_count * 3` doubles, `out_controls` writable for `control_capacity`
/// doubles, `out_knots` writable for `knot_capacity` doubles, and
/// `out_control_count`, `out_knot_count`, `out_segment_count` each writable for
/// one `u64`. All non-empty buffers must be pairwise disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_handlecurve_plan_v1(
    points: *const f64,
    point_count: usize,
    closed: u8,
    out_controls: *mut f64,
    control_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_control_count: *mut u64,
    out_knot_count: *mut u64,
    out_segment_count: *mut u64,
) -> i32 {
    if out_control_count.is_null()
        || out_knot_count.is_null()
        || out_segment_count.is_null()
        || !(out_control_count as usize).is_multiple_of(align_of::<u64>())
        || !(out_knot_count as usize).is_multiple_of(align_of::<u64>())
        || !(out_segment_count as usize).is_multiple_of(align_of::<u64>())
    {
        return ERR_NULL;
    }

    let Some(in_doubles) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(in_span) = byte_span(points as usize, in_doubles, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let Some(ctrl_span) = byte_span(out_controls as usize, control_capacity, size_of::<f64>())
    else {
        return ERR_NULL;
    };
    let Some(knot_span) = byte_span(out_knots as usize, knot_capacity, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let Some(occ_span) = byte_span(out_control_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };
    let Some(okc_span) = byte_span(out_knot_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };
    let Some(osc_span) = byte_span(out_segment_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };

    if !crate::raw_span_is_valid(out_controls.cast_const(), control_capacity)
        || !crate::raw_span_is_valid(out_knots.cast_const(), knot_capacity)
    {
        return ERR_NULL;
    }

    let spans = [in_span, ctrl_span, knot_span, occ_span, okc_span, osc_span];
    for i in 0..spans.len() {
        for j in (i + 1)..spans.len() {
            if spans_overlap(spans[i], spans[j]) {
                return ERR_NULL;
            }
        }
    }

    if closed > 1 || point_count < 4 || !point_count.is_multiple_of(2) || point_count > MAX_POINTS {
        return ERR_INPUT;
    }

    let Some(raw) = (unsafe { crate::checked_slice(points, in_doubles) }) else {
        return ERR_NULL;
    };

    let pts: Vec<[f64; 3]> = raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let plan = match plan_handle_curve(&pts, closed == 1) {
        Ok(p) => p,
        Err(HandleCurveError::InvalidCount) => return ERR_INPUT,
        Err(HandleCurveError::NonFinite) => return ERR_NONFINITE,
    };

    let needed_controls = plan.controls.len();
    let needed_knots = plan.knots.len();

    if control_capacity < needed_controls || knot_capacity < needed_knots {
        unsafe {
            *out_control_count = needed_controls as u64;
            *out_knot_count = needed_knots as u64;
            *out_segment_count = plan.segments as u64;
        }
        return ERR_SIZE;
    }

    let Some(dst_controls) = (unsafe { crate::checked_slice_mut(out_controls, needed_controls) })
    else {
        return ERR_NULL;
    };
    let Some(dst_knots) = (unsafe { crate::checked_slice_mut(out_knots, needed_knots) }) else {
        return ERR_NULL;
    };

    dst_controls.copy_from_slice(&plan.controls);
    dst_knots.copy_from_slice(&plan.knots);
    unsafe {
        *out_control_count = needed_controls as u64;
        *out_knot_count = needed_knots as u64;
        *out_segment_count = plan.segments as u64;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent cubic Bernstein evaluation on segment `seg` at local `u in [0, 1]`.
    fn eval_bezier_point(c: &[[f64; 3]; 4], u: f64) -> [f64; 3] {
        let s = 1.0 - u;
        let b0 = s * s * s;
        let b1 = 3.0 * s * s * u;
        let b2 = 3.0 * s * u * u;
        let b3 = u * u * u;
        std::array::from_fn(|k| b0 * c[0][k] + b1 * c[1][k] + b2 * c[2][k] + b3 * c[3][k])
    }

    /// Independent cubic Bernstein derivative w.r.t. global `t` (`du/dt = segments`).
    fn eval_bezier_deriv(c: &[[f64; 3]; 4], u: f64, segments: usize) -> [f64; 3] {
        let s = 1.0 - u;
        let scale = 3.0 * segments as f64;
        let d0 = s * s;
        let d1 = 2.0 * s * u;
        let d2 = u * u;
        std::array::from_fn(|k| {
            scale * (d0 * (c[1][k] - c[0][k]) + d1 * (c[2][k] - c[1][k]) + d2 * (c[3][k] - c[2][k]))
        })
    }

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        let dz = a[2] - b[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    #[test]
    fn open_single_segment_exact_net_and_knots() {
        let pts = [[0., 0., 0.], [1., 0., 0.], [3., 2., 0.], [4., 2., 0.]];
        let plan = plan_handle_curve(&pts, false).unwrap();
        assert_eq!(plan.segments, 1);
        assert_eq!(plan.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        // incoming at a1=(3,2,0) with h1=(4,2,0) -> (2*3-4, 2*2-2, 0) = (2, 2, 0)
        assert_eq!(
            plan.controls,
            vec![0., 0., 0., 1., 0., 0., 2., 2., 0., 3., 2., 0.]
        );
    }

    #[test]
    fn open_three_anchor_c1_join_and_linear_reproduction() {
        // Matches spike/test_handlecurve.py main fixture.
        let pts = [
            [0., 0., 0.],
            [1., 0., 0.],
            [3., 2., 0.],
            [4., 2., 0.],
            [6., 0., 0.],
            [7., 0., 0.],
        ];
        let plan = plan_handle_curve(&pts, false).unwrap();
        assert_eq!(plan.segments, 2);
        assert_eq!(
            plan.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );
        assert_eq!(
            plan.controls,
            vec![
                0., 0., 0., 1., 0., 0., 2., 2., 0., 3., 2., 0., 4., 2., 0., 5., 0., 0., 6., 0., 0.,
            ]
        );
        assert_eq!(plan.controls.len(), 7 * 3);
        let cvs: Vec<[f64; 3]> = plan
            .controls
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        let seg0 = [cvs[0], cvs[1], cvs[2], cvs[3]];
        let seg1 = [cvs[3], cvs[4], cvs[5], cvs[6]];
        assert_eq!(eval_bezier_point(&seg0, 0.0), [0., 0., 0.]);
        assert_eq!(eval_bezier_point(&seg0, 1.0), [3., 2., 0.]);
        assert_eq!(eval_bezier_point(&seg1, 0.0), [3., 2., 0.]);
        assert_eq!(eval_bezier_point(&seg1, 1.0), [6., 0., 0.]);
        assert_eq!(
            eval_bezier_deriv(&seg0, 1.0, 2),
            eval_bezier_deriv(&seg1, 0.0, 2)
        );

        // Collinear uniform handles reproduce linear parameterization x(t) = 3 * t.
        let linear = [
            [0., 0., 0.],
            [1.0 / 3.0, 0., 0.],
            [1., 0., 0.],
            [4.0 / 3.0, 0., 0.],
            [2., 0., 0.],
            [7.0 / 3.0, 0., 0.],
            [3., 0., 0.],
            [10.0 / 3.0, 0., 0.],
        ];
        let lin_plan = plan_handle_curve(&linear, false).unwrap();
        assert_eq!(lin_plan.segments, 3);
        assert_eq!(
            lin_plan.knots,
            vec![
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                1.0,
                1.0,
                1.0,
            ]
        );
        let lcvs: Vec<[f64; 3]> = lin_plan
            .controls
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        for s in 0..3 {
            let seg = [
                lcvs[3 * s],
                lcvs[3 * s + 1],
                lcvs[3 * s + 2],
                lcvs[3 * s + 3],
            ];
            for step in 0..=4 {
                let u = step as f64 / 4.0;
                let p = eval_bezier_point(&seg, u);
                assert!(dist(p, [s as f64 + u, 0.0, 0.0]) < 1e-14);
            }
        }
    }

    #[test]
    fn closed_three_anchor_3d_is_c1_across_all_joins_and_seam() {
        let pts = [
            [0.0, 0.0, 0.5],
            [1.2, -0.4, 0.9],
            [3.1, 2.5, -1.2],
            [4.0, 2.1, -0.5],
            [5.8, -1.0, 2.3],
            [4.9, -2.0, 1.7],
        ];
        let plan = plan_handle_curve(&pts, true).unwrap();
        assert_eq!(plan.segments, 3);
        assert_eq!(plan.controls.len(), 10 * 3);
        assert_eq!(
            plan.knots,
            vec![
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                1.0,
                1.0,
                1.0,
            ]
        );
        let cvs: Vec<[f64; 3]> = plan
            .controls
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        assert_eq!(cvs[0], cvs[9]);
        for s in 0..3 {
            let next = (s + 1) % 3;
            let seg_a = [cvs[3 * s], cvs[3 * s + 1], cvs[3 * s + 2], cvs[3 * s + 3]];
            let seg_b = [
                cvs[3 * next],
                cvs[3 * next + 1],
                cvs[3 * next + 2],
                cvs[3 * next + 3],
            ];
            let da = eval_bezier_deriv(&seg_a, 1.0, 3);
            let db = eval_bezier_deriv(&seg_b, 0.0, 3);
            assert!(dist(da, db) < 1e-12, "seam/join {s}: {da:?} vs {db:?}");
        }
    }

    #[test]
    fn degenerate_zero_handles_and_two_anchor_closed() {
        let pts = [[0., 0., 0.], [0., 0., 0.], [2., 0., 0.], [2., 0., 0.]];
        let open = plan_handle_curve(&pts, false).unwrap();
        assert_eq!(open.segments, 1);
        assert_eq!(
            open.controls,
            vec![0., 0., 0., 0., 0., 0., 2., 0., 0., 2., 0., 0.]
        );
        let closed = plan_handle_curve(&pts, true).unwrap();
        assert_eq!(closed.segments, 2);
        assert_eq!(closed.controls.len(), 7 * 3);
        assert_eq!(
            closed.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn invalid_counts_and_nonfinite_inputs_are_refused() {
        assert_eq!(
            plan_handle_curve(&[], false),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(&[[0., 0., 0.]; 2], false),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(&[[0., 0., 0.]; 3], false),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(&[[0., 0., 0.]; 5], true),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(
                &[[0., 0., 0.], [f64::NAN, 0., 0.], [1., 0., 0.], [2., 0., 0.]],
                false,
            ),
            Err(HandleCurveError::NonFinite)
        );
        assert_eq!(
            plan_handle_curve(
                &[
                    [0., 0., 0.],
                    [1., 0., 0.],
                    [1., f64::INFINITY, 0.],
                    [2., 0., 0.]
                ],
                false,
            ),
            Err(HandleCurveError::NonFinite)
        );
        // 2.0 * f64::MAX - 0.0 overflows to +inf
        assert_eq!(
            plan_handle_curve(
                &[[0., 0., 0.], [1., 0., 0.], [f64::MAX, 0., 0.], [0., 0., 0.]],
                false,
            ),
            Err(HandleCurveError::NonFinite)
        );
    }

    #[test]
    fn ffi_two_pass_and_safety_contracts() {
        let pts = [
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0, 4.0, 2.0, 0.0, 6.0, 0.0, 0.0, 7.0, 0.0,
            0.0,
        ];
        let mut ctrl_n = 777u64;
        let mut knot_n = 888u64;
        let mut seg_n = 999u64;

        // Pass 1: size query with null output buffers.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_plan_v1(
                pts.as_ptr(),
                6,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut ctrl_n,
                &mut knot_n,
                &mut seg_n,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!((ctrl_n, knot_n, seg_n), (30, 12, 3));

        // Short buffers write sizes without mutating output arrays.
        let mut ctrls = [-7.0; 30];
        let mut knots = [-8.0; 12];
        let rc = unsafe {
            narwhal_pure_core_handlecurve_plan_v1(
                pts.as_ptr(),
                6,
                1,
                ctrls.as_mut_ptr(),
                29,
                knots.as_mut_ptr(),
                12,
                &mut ctrl_n,
                &mut knot_n,
                &mut seg_n,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert!(ctrls.iter().all(|&v| v == -7.0));
        assert!(knots.iter().all(|&v| v == -8.0));

        // Pass 2: exact fit succeeds.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_plan_v1(
                pts.as_ptr(),
                6,
                1,
                ctrls.as_mut_ptr(),
                ctrls.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut ctrl_n,
                &mut knot_n,
                &mut seg_n,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((ctrl_n, knot_n, seg_n), (30, 12, 3));
        assert_eq!(&ctrls[..3], &[0.0, 0.0, 0.0]);
        assert_eq!(&ctrls[27..30], &[0.0, 0.0, 0.0]);

        // Refusals: null output count, unaligned, invalid closed, bad count, overlap, nonfinite.
        let mut sentinel_c = [-1.0; 30];
        let mut sentinel_k = [-2.0; 12];
        let mut sc = 55u64;
        let mut sk = 66u64;
        let mut ss = 77u64;

        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    std::ptr::null_mut(),
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    std::ptr::null(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        let unaligned_u64 = unsafe { (&raw mut sc).cast::<u8>().add(1) }.cast::<u64>();
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    unaligned_u64,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    2,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    5,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    usize::MAX,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
        // Overlapping out_controls and out_knots.
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_c.as_mut_ptr().add(2),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        // Overlapping input and output.
        let mut aliased = pts;
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    aliased.as_ptr(),
                    6,
                    0,
                    aliased.as_mut_ptr(),
                    18,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        let mut bad_pts = pts;
        bad_pts[1] = f64::NAN;
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    bad_pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NONFINITE
        );
        assert!(sentinel_c.iter().all(|&v| v == -1.0));
        assert!(sentinel_k.iter().all(|&v| v == -2.0));
        assert_eq!((sc, sk, ss), (55, 66, 77));
    }
}
