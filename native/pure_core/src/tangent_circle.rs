//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact circles tangent to curves for `Circle Tangent` and `Arc Tangent`.
//!
//! Moves the computational core of `narwhal3d/tangent_circle.py` to Rust:
//! * Two coplanar primitives (lines, circles, arcs) + radius + two picks: exact
//!   common plane, 2-D offset loci, analytic locus intersections, extent checks,
//!   and pick-nearest candidate selection.
//! * Two general NURBS curves + radius + two picks: closest-point seeding via
//!   `nearest::search`, multi-origin four-quadrant 2-D Newton refinement via
//!   `curve_fillet::fillet_newton_nurbs`, deduplication, and pick-nearest selection.
//! * Three coplanar lines + three picks: incircle and all three excircles via
//!   3x3 linear systems `n_i . c - s_i r = k_i` over all sign patterns, extent
//!   validation, and pick-nearest selection.
//!
//! All FFI exports validate pointer spans with `raw_span_is_valid` and check
//! input/output byte-range disjointness (`separate`) strictly before any reads
//! or writes; outputs are written via `ptr::copy_nonoverlapping` without forming
//! `&mut [f64]` over uninitialized buffers.
use crate::detmath::DetMath;

use crate::curve_fillet::{
    build_nurbs_from_checked, common_plane, cross3, decode_primitive, dist2, dist3, dot3,
    fillet_newton_nurbs, finite3, from_plane, is_zero3, locus_intersections, nurbs_regions,
    offset_loci, on_input, proj_dir, proj_pt, read_p3, rot90, sub3, tangent_point, to_plane, unit3,
    write_f64_slice, Plane3, Primitive3,
};
use crate::nearest::{region, search, separate, Nurbs};
use crate::{checked_slice, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_NONPOSITIVE_RADIUS: i32 = -3;
pub const ERR_SAME_LINE: i32 = -4;
pub const ERR_NOT_COPLANAR: i32 = -5;
pub const ERR_DEGENERATE_LINE: i32 = -6;
pub const ERR_NO_PLANE: i32 = -7;
pub const ERR_NO_SOLUTION: i32 = -8;
pub const ERR_NO_THREE_LINE_SOLUTION: i32 = -9;

const NEWTON_ITERS: usize = 80;

type P2 = [f64; 2];
type P3 = [f64; 3];

/// Exact circle tangent to two curves.
#[derive(Debug, Clone, Copy)]
pub struct TangentCircle2 {
    pub center: P3,
    pub radius: f64,
    pub normal: P3,
    pub tan_a: P3,
    pub tan_b: P3,
}

/// Exact circle tangent to three coplanar lines.
#[derive(Debug, Clone, Copy)]
pub struct TangentCircle3 {
    pub center: P3,
    pub radius: f64,
    pub normal: P3,
    pub tangents: [P3; 3],
}

fn plane_coplanar_point(pt: P3, pl: Plane3) -> bool {
    let d = sub3(pt, pl.origin);
    let scale = 1.0_f64.max(dist3(pt, pl.origin));
    dot3(d, pl.z_axis).abs() <= 1e-9 * scale
}

fn plane_of_two_lines(a0: P3, a1: P3, b0: P3, b1: P3) -> Result<Plane3, i32> {
    let da = unit3(sub3(a1, a0));
    let db = unit3(sub3(b1, b0));
    if is_zero3(da) || is_zero3(db) {
        return Err(ERR_DEGENERATE_LINE);
    }
    let mut n = unit3(cross3(da, db));
    if is_zero3(n) {
        n = unit3(cross3(da, sub3(b0, a0)));
        if is_zero3(n) {
            return Err(ERR_SAME_LINE);
        }
    } else {
        let scale = 1.0_f64.max(dist3(b0, a0));
        if dot3(sub3(b0, a0), n).abs() > 1e-9 * scale {
            return Err(ERR_NOT_COPLANAR);
        }
    }
    let e2 = unit3(cross3(n, da));
    Ok(Plane3 {
        origin: a0,
        x_axis: da,
        y_axis: e2,
        z_axis: n,
    })
}

fn plane_of_two_primitives(pa: Primitive3, pb: Primitive3) -> Result<Plane3, i32> {
    if let (Primitive3::Line { p0: a0, p1: a1 }, Primitive3::Line { p0: b0, p1: b1 }) = (pa, pb) {
        return plane_of_two_lines(a0, a1, b0, b1);
    }
    let pl = common_plane(pa, pb);
    for p in [pa, pb] {
        match p {
            Primitive3::Line { p0, p1 } => {
                if dist3(p0, p1) < 1e-15 {
                    return Err(ERR_DEGENERATE_LINE);
                }
                if !plane_coplanar_point(p0, pl) || !plane_coplanar_point(p1, pl) {
                    return Err(ERR_NOT_COPLANAR);
                }
            }
            Primitive3::Circle { center, plane, .. } | Primitive3::Arc { center, plane, .. } => {
                if !plane_coplanar_point(center, pl)
                    || dot3(unit3(plane.z_axis), unit3(pl.z_axis)).abs() < 1.0 - 1e-9
                {
                    return Err(ERR_NOT_COPLANAR);
                }
            }
        }
    }
    Ok(pl)
}

/// Closed-form circle of `radius` tangent to two coplanar primitives, nearest `(pick_a, pick_b)`.
pub fn tangent_circle_two_primitives(
    pa: Primitive3,
    pb: Primitive3,
    radius: f64,
    pick_a: P3,
    pick_b: P3,
    tol: f64,
) -> Result<TangentCircle2, i32> {
    if !radius.is_finite() || !tol.is_finite() || tol < 0.0 || !finite3(pick_a) || !finite3(pick_b)
    {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    let pl = plane_of_two_primitives(pa, pb)?;
    let la = to_plane(pa, pl);
    let lb = to_plane(pb, pl);
    let (loci_a, na) = offset_loci(la, radius);
    let (loci_b, nb) = offset_loci(lb, radius);

    let mut best: Option<(f64, TangentCircle2)> = None;
    for ca in loci_a.into_iter().take(na).flatten() {
        for cb in loci_b.into_iter().take(nb).flatten() {
            let (pts, np) = locus_intersections(ca, cb);
            for c in pts.into_iter().take(np).flatten() {
                let (Some(ta), Some(tb)) = (tangent_point(la, c), tangent_point(lb, c)) else {
                    continue;
                };
                if (dist2(c, ta) - radius).abs() > 1e-6 || (dist2(c, tb) - radius).abs() > 1e-6 {
                    continue;
                }
                let ta3 = from_plane(ta, pl.origin, pl.x_axis, pl.y_axis);
                let tb3 = from_plane(tb, pl.origin, pl.x_axis, pl.y_axis);
                if !on_input(pa, ta3) || !on_input(pb, tb3) {
                    continue;
                }
                let c3 = from_plane(c, pl.origin, pl.x_axis, pl.y_axis);
                let score = dist3(ta3, pick_a) + dist3(tb3, pick_b);
                if best.is_none_or(|(s, _)| score < s) {
                    best = Some((
                        score,
                        TangentCircle2 {
                            center: c3,
                            radius,
                            normal: pl.z_axis,
                            tan_a: ta3,
                            tan_b: tb3,
                        },
                    ));
                }
            }
        }
    }
    best.map(|(_, sol)| sol).ok_or(ERR_NO_SOLUTION)
}

/// General NURBS two-curve tangent circle via multi-seed 2-D Newton refinement,
/// selecting the converged on-curve circle whose tangent points are nearest `(pick_a, pick_b)`.
#[allow(clippy::too_many_arguments)]
pub fn tangent_circle_two_nurbs(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    radius: f64,
    pick_a: P3,
    pick_b: P3,
    tol: f64,
) -> Result<TangentCircle2, i32> {
    if !radius.is_finite() || !tol.is_finite() || tol < 0.0 || !finite3(pick_a) || !finite3(pick_b)
    {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    let fa = search(a, pick_a, closed_a);
    let fb = search(b, pick_b, closed_b);
    let tan_a = unit3(a.point_and_tangent(fa.t)[1]);
    let tan_b = unit3(b.point_and_tangent(fb.t)[1]);
    if is_zero3(tan_a) || is_zero3(tan_b) {
        return Err(ERR_NO_PLANE);
    }
    let mut n = unit3(cross3(tan_a, tan_b));
    if is_zero3(n) {
        n = unit3(cross3(tan_a, sub3(fb.point, fa.point)));
    }
    if is_zero3(n) {
        return Err(ERR_NO_PLANE);
    }
    let e1 = tan_a;
    let e2 = unit3(cross3(n, e1));
    let origin = [
        0.5 * (fa.point[0] + fb.point[0]),
        0.5 * (fa.point[1] + fb.point[1]),
        0.5 * (fa.point[2] + fb.point[2]),
    ];
    let na2 = rot90(proj_dir(tan_a, e1, e2));
    let nb2 = rot90(proj_dir(tan_b, e1, e2));

    let mut cands: Vec<TangentCircle2> = Vec::new();
    for seed_origin in [origin, fa.point, fb.point] {
        let base = proj_pt(seed_origin, origin, e1, e2);
        for sa in [1.0, -1.0] {
            for sb in [1.0, -1.0] {
                let seed = [
                    base[0] + radius * (sa * na2[0] + sb * nb2[0]),
                    base[1] + radius * (sa * na2[1] + sb * nb2[1]),
                ];
                if let Ok(sol) = fillet_newton_nurbs(
                    a,
                    closed_a,
                    b,
                    closed_b,
                    radius,
                    origin,
                    e1,
                    e2,
                    seed,
                    NEWTON_ITERS,
                ) {
                    if cands.iter().all(|k| dist3(sol.centre, k.center) > 1e-7) {
                        cands.push(TangentCircle2 {
                            center: sol.centre,
                            radius,
                            normal: n,
                            tan_a: sol.fa3,
                            tan_b: sol.fb3,
                        });
                    }
                }
            }
        }
    }
    cands
        .into_iter()
        .min_by(|x, y| {
            let sx = dist3(x.tan_a, pick_a) + dist3(x.tan_b, pick_b);
            let sy = dist3(y.tan_a, pick_a) + dist3(y.tan_b, pick_b);
            sx.total_cmp(&sy)
        })
        .ok_or(ERR_NO_SOLUTION)
}

fn det3(m: [[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Cramer's rule for a 3x3 system; `None` when singular.
fn solve3(m: [[f64; 3]; 3], k: [f64; 3]) -> Option<[f64; 3]> {
    let d = det3(m);
    if d.abs() < 1e-12 {
        return None;
    }
    let mut out = [0.0; 3];
    for j in 0..3 {
        let mut a = m;
        for i in 0..3 {
            a[i][j] = k[i];
        }
        out[j] = det3(a) / d;
    }
    Some(out)
}

const THREE_LINE_SIGNS: [[f64; 3]; 8] = [
    [1.0, 1.0, 1.0],
    [1.0, 1.0, -1.0],
    [1.0, -1.0, 1.0],
    [-1.0, 1.0, 1.0],
    [1.0, -1.0, -1.0],
    [-1.0, 1.0, -1.0],
    [-1.0, -1.0, 1.0],
    [-1.0, -1.0, -1.0],
];

/// Incircle / excircle tangent to three coplanar line segments, nearest `picks`.
pub fn tangent_circle_three_lines(
    lines: [(P3, P3); 3],
    picks: [P3; 3],
    tol: f64,
) -> Result<TangentCircle3, i32> {
    if !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    for (p0, p1) in lines {
        if !finite3(p0) || !finite3(p1) {
            return Err(ERR_INPUT);
        }
        if dist3(p0, p1) < 1e-15 {
            return Err(ERR_DEGENERATE_LINE);
        }
    }
    for p in picks {
        if !finite3(p) {
            return Err(ERR_INPUT);
        }
    }

    let pl = plane_of_two_lines(lines[0].0, lines[0].1, lines[1].0, lines[1].1)?;
    if !plane_coplanar_point(lines[2].0, pl) || !plane_coplanar_point(lines[2].1, pl) {
        return Err(ERR_NOT_COPLANAR);
    }

    let mut rows: [(P2, f64); 3] = [([0.0, 0.0], 0.0); 3];
    for (i, (p0, p1)) in lines.iter().enumerate() {
        let a = proj_pt(*p0, pl.origin, pl.x_axis, pl.y_axis);
        let b = proj_pt(*p1, pl.origin, pl.x_axis, pl.y_axis);
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.dhypot(dy);
        if len < 1e-15 {
            return Err(ERR_DEGENERATE_LINE);
        }
        let nrm = [-dy / len, dx / len];
        rows[i] = (nrm, nrm[0] * a[0] + nrm[1] * a[1]);
    }

    let prims = [
        Primitive3::Line {
            p0: lines[0].0,
            p1: lines[0].1,
        },
        Primitive3::Line {
            p0: lines[1].0,
            p1: lines[1].1,
        },
        Primitive3::Line {
            p0: lines[2].0,
            p1: lines[2].1,
        },
    ];

    let mut cands: Vec<TangentCircle3> = Vec::new();
    for s in THREE_LINE_SIGNS {
        // n_i . c - s_i r = k_i  ->  [n_ix, n_iy, -s_i] [cx, cy, r]^T = k_i
        let m = [
            [rows[0].0[0], rows[0].0[1], -s[0]],
            [rows[1].0[0], rows[1].0[1], -s[1]],
            [rows[2].0[0], rows[2].0[1], -s[2]],
        ];
        let k = [rows[0].1, rows[1].1, rows[2].1];
        let Some([cx, cy, r]) = solve3(m, k) else {
            continue;
        };
        if r <= 1e-12 {
            continue;
        }
        let mut tans = [[0.0; 3]; 3];
        let mut all_on = true;
        for i in 0..3 {
            let t2 = [cx - s[i] * r * rows[i].0[0], cy - s[i] * r * rows[i].0[1]];
            let t3 = from_plane(t2, pl.origin, pl.x_axis, pl.y_axis);
            if !on_input(prims[i], t3) {
                all_on = false;
                break;
            }
            tans[i] = t3;
        }
        if !all_on {
            continue;
        }
        let c3 = from_plane([cx, cy], pl.origin, pl.x_axis, pl.y_axis);
        if cands.iter().all(|k_| dist3(c3, k_.center) > 1e-9) {
            cands.push(TangentCircle3 {
                center: c3,
                radius: r,
                normal: pl.z_axis,
                tangents: tans,
            });
        }
    }

    cands
        .into_iter()
        .min_by(|x, y| {
            let sx = dist3(x.tangents[0], picks[0])
                + dist3(x.tangents[1], picks[1])
                + dist3(x.tangents[2], picks[2]);
            let sy = dist3(y.tangents[0], picks[0])
                + dist3(y.tangents[1], picks[1])
                + dist3(y.tangents[2], picks[2]);
            sx.total_cmp(&sy)
        })
        .ok_or(ERR_NO_THREE_LINE_SOLUTION)
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Two-primitive tangent circle: writes 13 doubles `[cx,cy,cz, r, nx,ny,nz, tax,tay,taz, tbx,tby,tbz]`
/// to `out` on `OK`.
///
/// # Safety
/// `data_a` and `data_b` must each be readable for 18 `f64` values; `pick_a` and `pick_b` must
/// each be readable for 3 `f64` values; `out` must be writable for 13 `f64` values and disjoint
/// from all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tangent_circle_two_primitives_v1(
    kind_a: u32,
    data_a: *const f64,
    kind_b: u32,
    data_b: *const f64,
    radius: f64,
    pick_a: *const f64,
    pick_b: *const f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 13) {
        return ERR_NULL;
    }
    let (Some(ra), Some(rb), Some(rpa), Some(rpb), Some(rout)) = (
        region(data_a, 18),
        region(data_b, 18),
        region(pick_a, 3),
        region(pick_b, 3),
        region(out.cast_const(), 13),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra, rb, rpa, rpb], &[rout]) {
        return ERR_NULL;
    }
    let (Some(sa), Some(sb), Some(pa_pick), Some(pb_pick)) = (
        unsafe { checked_slice(data_a, 18) },
        unsafe { checked_slice(data_b, 18) },
        unsafe { read_p3(pick_a) },
        unsafe { read_p3(pick_b) },
    ) else {
        return ERR_NULL;
    };
    let pa = match decode_primitive(kind_a, sa) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let pb = match decode_primitive(kind_b, sb) {
        Ok(p) => p,
        Err(code) => return code,
    };
    match tangent_circle_two_primitives(pa, pb, radius, pa_pick, pb_pick, tol) {
        Ok(sol) => {
            let vals = [
                sol.center[0],
                sol.center[1],
                sol.center[2],
                sol.radius,
                sol.normal[0],
                sol.normal[1],
                sol.normal[2],
                sol.tan_a[0],
                sol.tan_a[1],
                sol.tan_a[2],
                sol.tan_b[0],
                sol.tan_b[1],
                sol.tan_b[2],
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

/// General NURBS two-curve tangent circle: writes 13 doubles
/// `[cx,cy,cz, r, nx,ny,nz, tax,tay,taz, tbx,tby,tbz]` to `out` on `OK`.
///
/// # Safety
/// Curve knot/CV pointers must be readable for their counts; `pick_a` and `pick_b` must each
/// be readable for 3 `f64` values; `out` must be writable for 13 `f64` values and disjoint from
/// all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tangent_circle_two_nurbs_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    radius: f64,
    pick_a: *const f64,
    pick_b: *const f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 13) {
        return ERR_NULL;
    }
    let (Some(rpa), Some(rpb), Some(rout)) = (
        region(pick_a, 3),
        region(pick_b, 3),
        region(out.cast_const(), 13),
    ) else {
        return ERR_NULL;
    };
    let (rka, rca, cv_doubles_a) = match nurbs_regions(knots_a, knot_count_a, cvs_a, cv_count_a) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (rkb, rcb, cv_doubles_b) = match nurbs_regions(knots_b, knot_count_b, cvs_b, cv_count_b) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !separate(&[rka, rca, rkb, rcb, rpa, rpb], &[rout]) {
        return ERR_NULL;
    }
    let (Some(pa_pick), Some(pb_pick)) = (unsafe { read_p3(pick_a) }, unsafe { read_p3(pick_b) })
    else {
        return ERR_NULL;
    };
    let na = match unsafe {
        build_nurbs_from_checked(
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
            rational_a,
        )
    } {
        Ok(n) => n,
        Err(code) => return code,
    };
    let nb = match unsafe {
        build_nurbs_from_checked(
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
            rational_b,
        )
    } {
        Ok(n) => n,
        Err(code) => return code,
    };
    match tangent_circle_two_nurbs(
        &na,
        closed_a != 0,
        &nb,
        closed_b != 0,
        radius,
        pa_pick,
        pb_pick,
        tol,
    ) {
        Ok(sol) => {
            let vals = [
                sol.center[0],
                sol.center[1],
                sol.center[2],
                sol.radius,
                sol.normal[0],
                sol.normal[1],
                sol.normal[2],
                sol.tan_a[0],
                sol.tan_a[1],
                sol.tan_a[2],
                sol.tan_b[0],
                sol.tan_b[1],
                sol.tan_b[2],
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

/// Three-line tangent circle (incircle / excircle): writes 16 doubles
/// `[cx,cy,cz, r, nx,ny,nz, t0x,t0y,t0z, t1x,t1y,t1z, t2x,t2y,t2z]` to `out` on `OK`.
///
/// # Safety
/// `lines` must be readable for 18 `f64` values (3 lines x 2 endpoints x 3 coords);
/// `picks` must be readable for 9 `f64` values (3 picks x 3 coords);
/// `out` must be writable for 16 `f64` values and disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tangent_circle_three_lines_v1(
    lines: *const f64,
    picks: *const f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 16) {
        return ERR_NULL;
    }
    let (Some(rl), Some(rp), Some(rout)) = (
        region(lines, 18),
        region(picks, 9),
        region(out.cast_const(), 16),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[rl, rp], &[rout]) {
        return ERR_NULL;
    }
    let (Some(sl), Some(sp)) = (unsafe { checked_slice(lines, 18) }, unsafe {
        checked_slice(picks, 9)
    }) else {
        return ERR_NULL;
    };
    let line_arr = [
        ([sl[0], sl[1], sl[2]], [sl[3], sl[4], sl[5]]),
        ([sl[6], sl[7], sl[8]], [sl[9], sl[10], sl[11]]),
        ([sl[12], sl[13], sl[14]], [sl[15], sl[16], sl[17]]),
    ];
    let pick_arr = [
        [sp[0], sp[1], sp[2]],
        [sp[3], sp[4], sp[5]],
        [sp[6], sp[7], sp[8]],
    ];
    match tangent_circle_three_lines(line_arr, pick_arr, tol) {
        Ok(sol) => {
            let vals = [
                sol.center[0],
                sol.center[1],
                sol.center[2],
                sol.radius,
                sol.normal[0],
                sol.normal[1],
                sol.normal[2],
                sol.tangents[0][0],
                sol.tangents[0][1],
                sol.tangents[0][2],
                sol.tangents[1][0],
                sol.tangents[1][1],
                sol.tangents[1][2],
                sol.tangents[2][0],
                sol.tangents[2][1],
                sol.tangents[2][2],
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve_fillet::{PRIM_CIRCLE, PRIM_LINE};
    use std::mem::MaybeUninit;
    use std::ptr;

    fn xy_plane() -> Plane3 {
        Plane3 {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }
    }

    fn assert_pt_close(actual: P3, expected: P3, tol: f64, label: &str) {
        let d = dist3(actual, expected);
        assert!(
            d <= tol,
            "{label}: expected {expected:?}, got {actual:?} (dist={d:.3e}, tol={tol:.3e})"
        );
    }

    #[test]
    fn three_four_five_incircle_and_all_three_excircles() {
        // 3-4-5 right triangle with vertices (0,0), (4,0), (0,3).
        // Extended line segments so all 4 circles' tangent points lie within extents:
        //   L0 (y=0):     (-5, 0) .. (10, 0)
        //   L1 (x=0):     (0, -5) .. (0, 10)
        //   L2 (3x+4y=12): (-4, 6) .. (8, -3)
        let lines = [
            ([-5.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
            ([0.0, -5.0, 0.0], [0.0, 10.0, 0.0]),
            ([-4.0, 6.0, 0.0], [8.0, -3.0, 0.0]),
        ];

        // 1. Incircle: r = 1, center = (1, 1), tangents = (1,0), (0,1), (1.6, 1.8)
        let inc = tangent_circle_three_lines(
            lines,
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.6, 1.8, 0.0]],
            1e-9,
        )
        .expect("incircle");
        assert!((inc.radius - 1.0).abs() < 1e-12);
        assert_pt_close(inc.center, [1.0, 1.0, 0.0], 1e-12, "incircle center");
        assert_pt_close(inc.tangents[0], [1.0, 0.0, 0.0], 1e-12, "inc tan0");
        assert_pt_close(inc.tangents[1], [0.0, 1.0, 0.0], 1e-12, "inc tan1");
        assert_pt_close(inc.tangents[2], [1.6, 1.8, 0.0], 1e-12, "inc tan2");

        // 2. Excircle opposite hypotenuse (a=5): r_a = 6, center = (6, 6),
        //    tangents = (6,0), (0,6), (2.4, 1.2)
        let ex_a = tangent_circle_three_lines(
            lines,
            [[6.0, 0.0, 0.0], [0.0, 6.0, 0.0], [2.4, 1.2, 0.0]],
            1e-9,
        )
        .expect("excircle a");
        assert!((ex_a.radius - 6.0).abs() < 1e-12);
        assert_pt_close(ex_a.center, [6.0, 6.0, 0.0], 1e-12, "excircle a center");
        assert_pt_close(ex_a.tangents[0], [6.0, 0.0, 0.0], 1e-12, "ex_a tan0");
        assert_pt_close(ex_a.tangents[1], [0.0, 6.0, 0.0], 1e-12, "ex_a tan1");
        assert_pt_close(ex_a.tangents[2], [2.4, 1.2, 0.0], 1e-12, "ex_a tan2");

        // 3. Excircle opposite leg b=3 (x=0): r_b = 2, center = (-2, 2),
        //    tangents = (-2,0), (0,2), (-0.8, 3.6)
        let ex_b = tangent_circle_three_lines(
            lines,
            [[-2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [-0.8, 3.6, 0.0]],
            1e-9,
        )
        .expect("excircle b");
        assert!((ex_b.radius - 2.0).abs() < 1e-12);
        assert_pt_close(ex_b.center, [-2.0, 2.0, 0.0], 1e-12, "excircle b center");
        assert_pt_close(ex_b.tangents[0], [-2.0, 0.0, 0.0], 1e-12, "ex_b tan0");
        assert_pt_close(ex_b.tangents[1], [0.0, 2.0, 0.0], 1e-12, "ex_b tan1");
        assert_pt_close(ex_b.tangents[2], [-0.8, 3.6, 0.0], 1e-12, "ex_b tan2");

        // 4. Excircle opposite leg c=4 (y=0): r_c = 3, center = (3, -3),
        //    tangents = (3,0), (0,-3), (4.8, -0.6)
        let ex_c = tangent_circle_three_lines(
            lines,
            [[3.0, 0.0, 0.0], [0.0, -3.0, 0.0], [4.8, -0.6, 0.0]],
            1e-9,
        )
        .expect("excircle c");
        assert!((ex_c.radius - 3.0).abs() < 1e-12);
        assert_pt_close(ex_c.center, [3.0, -3.0, 0.0], 1e-12, "excircle c center");
        assert_pt_close(ex_c.tangents[0], [3.0, 0.0, 0.0], 1e-12, "ex_c tan0");
        assert_pt_close(ex_c.tangents[1], [0.0, -3.0, 0.0], 1e-12, "ex_c tan1");
        assert_pt_close(ex_c.tangents[2], [4.8, -0.6, 0.0], 1e-12, "ex_c tan2");
    }

    #[test]
    fn perpendicular_lines_quadrant_selection_follows_picks() {
        let lx = Primitive3::Line {
            p0: [-10.0, 0.0, 0.0],
            p1: [10.0, 0.0, 0.0],
        };
        let ly = Primitive3::Line {
            p0: [0.0, -10.0, 0.0],
            p1: [0.0, 10.0, 0.0],
        };
        let r = 2.5;
        for (sx, sy) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
            let sol = tangent_circle_two_primitives(
                lx,
                ly,
                r,
                [sx * 3.0, 0.0, 0.0],
                [0.0, sy * 3.0, 0.0],
                1e-7,
            )
            .expect("perpendicular lines quadrant");
            assert_pt_close(sol.center, [sx * r, sy * r, 0.0], 1e-12, "quadrant center");
            assert_pt_close(sol.tan_a, [sx * r, 0.0, 0.0], 1e-12, "tan on x-axis");
            assert_pt_close(sol.tan_b, [0.0, sy * r, 0.0], 1e-12, "tan on y-axis");
        }
    }

    #[test]
    fn line_and_circle_external_and_internal_tangency() {
        // Circle R=5 at origin, horizontal line y=3 from -10 to 10, tangent circle radius r=1.
        let circ = Primitive3::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
            plane: xy_plane(),
        };
        let line = Primitive3::Line {
            p0: [-10.0, 3.0, 0.0],
            p1: [10.0, 3.0, 0.0],
        };
        let r = 1.0;

        // Externally tangent (y_c = 4, x_c = +sqrt(20) = 2*sqrt(5))
        let x_ext = 20.0_f64.sqrt();
        let ext = tangent_circle_two_primitives(
            line,
            circ,
            r,
            [x_ext, 3.0, 0.0],
            [5.0 * x_ext / 6.0, 5.0 * 4.0 / 6.0, 0.0],
            1e-7,
        )
        .expect("externally tangent");
        assert_pt_close(ext.center, [x_ext, 4.0, 0.0], 1e-9, "external center");
        assert!((dist3(ext.center, [0.0, 0.0, 0.0]) - 6.0).abs() < 1e-9);
        assert_pt_close(ext.tan_a, [x_ext, 3.0, 0.0], 1e-9, "external line tan");
        assert_pt_close(
            ext.tan_b,
            [5.0 * x_ext / 6.0, 20.0 / 6.0, 0.0],
            1e-9,
            "external circle tan",
        );

        // Internally tangent (y_c = 2, x_c = +sqrt(12) = 2*sqrt(3))
        let x_int = 12.0_f64.sqrt();
        let intr = tangent_circle_two_primitives(
            line,
            circ,
            r,
            [x_int, 3.0, 0.0],
            [5.0 * x_int / 4.0, 2.5, 0.0],
            1e-7,
        )
        .expect("internally tangent");
        assert_pt_close(intr.center, [x_int, 2.0, 0.0], 1e-9, "internal center");
        assert!((dist3(intr.center, [0.0, 0.0, 0.0]) - 4.0).abs() < 1e-9);
        assert_pt_close(intr.tan_a, [x_int, 3.0, 0.0], 1e-9, "internal line tan");
        assert_pt_close(
            intr.tan_b,
            [5.0 * x_int / 4.0, 2.5, 0.0],
            1e-9,
            "internal circle tan",
        );
    }

    #[test]
    fn general_nurbs_two_curve_newton_solution_and_pick_selection() {
        // Two symmetric quadratic Bezier curves forming a curved corner around the origin:
        //   A: (0,0) -> (5, 0) -> (10, 3)   (mostly along +X)
        //   B: (0,0) -> (0, 5) -> (3, 10)   (mostly along +Y)
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs_a = [
            0.0, 0.0, 0.0, 1.0, //
            5.0, 0.0, 0.0, 1.0, //
            10.0, 3.0, 0.0, 1.0,
        ];
        let cvs_b = [
            0.0, 0.0, 0.0, 1.0, //
            0.0, 5.0, 0.0, 1.0, //
            3.0, 10.0, 0.0, 1.0,
        ];
        let na = Nurbs::new(3, &knots, &cvs_a, false).unwrap();
        let nb = Nurbs::new(3, &knots, &cvs_b, false).unwrap();
        let r = 1.5;

        let sol = tangent_circle_two_nurbs(
            &na,
            false,
            &nb,
            false,
            r,
            [2.0, 0.1, 0.0],
            [0.1, 2.0, 0.0],
            1e-7,
        )
        .expect("NURBS tangent circle");
        // Verify exact tangency to both NURBS curves and diagonal symmetry (cx == cy)
        let ra = search(&na, sol.center, false);
        let rb = search(&nb, sol.center, false);
        assert!((ra.distance - r).abs() < 1e-6);
        assert!((rb.distance - r).abs() < 1e-6);
        assert!((sol.center[0] - sol.center[1]).abs() < 1e-6);
        assert!(sol.center[0] > 0.0 && sol.center[1] > 0.0);
        // Radius vector perpendicular to curve tangent at both tangent points
        let ta_dir = unit3(na.point_and_tangent(ra.t)[1]);
        let tb_dir = unit3(nb.point_and_tangent(rb.t)[1]);
        assert!(dot3(unit3(sub3(sol.center, sol.tan_a)), ta_dir).abs() < 1e-6);
        assert!(dot3(unit3(sub3(sol.center, sol.tan_b)), tb_dir).abs() < 1e-6);
    }

    #[test]
    fn two_nurbs_candidate_selection_follows_picks() {
        // Two crossing straight NURBS curves (x-axis and y-axis on [-10, 10]) yield
        // four distinct radius-2 tangent circles at (+-2, +-2, 0). Verify that the
        // multi-seed NURBS solver's `min_by` candidate selection picks the quadrant
        // nearest each pick pair.
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs_x = [
            -10.0, 0.0, 0.0, 1.0, //
            0.0, 0.0, 0.0, 1.0, //
            10.0, 0.0, 0.0, 1.0,
        ];
        let cvs_y = [
            0.0, -10.0, 0.0, 1.0, //
            0.0, 0.0, 0.0, 1.0, //
            0.0, 10.0, 0.0, 1.0,
        ];
        let nx = Nurbs::new(3, &knots, &cvs_x, false).unwrap();
        let ny = Nurbs::new(3, &knots, &cvs_y, false).unwrap();
        let r = 2.0;

        for (sx, sy) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
            let pick_a = [sx * 2.2, 0.0, 0.0];
            let pick_b = [0.0, sy * 2.2, 0.0];
            let sol = tangent_circle_two_nurbs(&nx, false, &ny, false, r, pick_a, pick_b, 1e-7)
                .expect("two-NURBS quadrant tangent circle");
            assert!((sol.radius - r).abs() < 1e-9);
            assert_pt_close(sol.center, [sx * r, sy * r, 0.0], 1e-6, "nurbs center");
            assert_pt_close(sol.tan_a, [sx * r, 0.0, 0.0], 1e-6, "nurbs tan_a");
            assert_pt_close(sol.tan_b, [0.0, sy * r, 0.0], 1e-6, "nurbs tan_b");
        }
    }

    #[test]
    fn three_lines_candidate_selection_follows_picks() {
        // 6-8-10 right triangle with extended segments so incircle and all three
        // excircles are simultaneously valid candidates. Perturbed (non-exact) picks
        // verify that `min_by` selects the circle whose tangent points are nearest.
        let lines = [
            ([-10.0, 0.0, 0.0], [16.0, 0.0, 0.0]), // y = 0
            ([0.0, -8.0, 0.0], [0.0, 16.0, 0.0]),  // x = 0
            ([-3.0, 12.0, 0.0], [9.0, -4.0, 0.0]), // 4x + 3y = 24
        ];
        let cases = [
            (
                "incircle",
                [[2.3, 0.1, 0.0], [0.1, 2.3, 0.0], [3.0, 3.8, 0.0]],
                [2.0, 2.0, 0.0],
                2.0,
            ),
            (
                "excircle opposite hypotenuse",
                [[11.5, 0.2, 0.0], [0.2, 11.5, 0.0], [5.0, 2.2, 0.0]],
                [12.0, 12.0, 0.0],
                12.0,
            ),
            (
                "excircle opposite x=0 leg",
                [[-5.5, 0.2, 0.0], [-0.2, 6.4, 0.0], [-1.0, 9.4, 0.0]],
                [-6.0, 6.0, 0.0],
                6.0,
            ),
            (
                "excircle opposite y=0 leg",
                [[4.4, -0.2, 0.0], [0.2, -3.6, 0.0], [7.0, -1.4, 0.0]],
                [4.0, -4.0, 0.0],
                4.0,
            ),
        ];
        for (label, picks, expected_center, expected_radius) in cases {
            let sol = tangent_circle_three_lines(lines, picks, 1e-9).expect(label);
            assert!(
                (sol.radius - expected_radius).abs() < 1e-12,
                "{label}: expected radius {expected_radius}, got {}",
                sol.radius
            );
            assert_pt_close(sol.center, expected_center, 1e-12, label);
        }
    }

    #[test]
    fn refusal_paths_all_return_named_errors() {
        let lx = Primitive3::Line {
            p0: [0.0, 0.0, 0.0],
            p1: [10.0, 0.0, 0.0],
        };
        let ly = Primitive3::Line {
            p0: [0.0, 0.0, 0.0],
            p1: [0.0, 10.0, 0.0],
        };
        // Non-positive radius
        assert_eq!(
            tangent_circle_two_primitives(lx, ly, 0.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1e-7)
                .unwrap_err(),
            ERR_NONPOSITIVE_RADIUS
        );
        assert_eq!(
            tangent_circle_two_primitives(lx, ly, -2.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1e-7)
                .unwrap_err(),
            ERR_NONPOSITIVE_RADIUS
        );
        // Same / collinear lines
        let lx2 = Primitive3::Line {
            p0: [2.0, 0.0, 0.0],
            p1: [8.0, 0.0, 0.0],
        };
        assert_eq!(
            tangent_circle_two_primitives(lx, lx2, 1.0, [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1e-7)
                .unwrap_err(),
            ERR_SAME_LINE
        );
        // Degenerate zero-length line
        let zero = Primitive3::Line {
            p0: [1.0, 1.0, 0.0],
            p1: [1.0, 1.0, 0.0],
        };
        assert_eq!(
            tangent_circle_two_primitives(lx, zero, 1.0, [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], 1e-7)
                .unwrap_err(),
            ERR_DEGENERATE_LINE
        );
        // Skew / non-coplanar lines
        let skew = Primitive3::Line {
            p0: [0.0, 0.0, 5.0],
            p1: [0.0, 10.0, 5.0],
        };
        assert_eq!(
            tangent_circle_two_primitives(lx, skew, 1.0, [1.0, 0.0, 0.0], [0.0, 1.0, 5.0], 1e-7)
                .unwrap_err(),
            ERR_NOT_COPLANAR
        );
        // Tangent point outside picked extent (radius 20 > segment length 10)
        assert_eq!(
            tangent_circle_two_primitives(lx, ly, 20.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1e-7)
                .unwrap_err(),
            ERR_NO_SOLUTION
        );
        // Parallel lines (no unique circle)
        let par = Primitive3::Line {
            p0: [0.0, 4.0, 0.0],
            p1: [10.0, 4.0, 0.0],
        };
        assert_eq!(
            tangent_circle_two_primitives(lx, par, 2.0, [5.0, 0.0, 0.0], [5.0, 4.0, 0.0], 1e-7)
                .unwrap_err(),
            ERR_NO_SOLUTION
        );
        // Three lines: non-coplanar
        let non_coplanar = [
            ([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
            ([0.0, 0.0, 0.0], [0.0, 3.0, 0.0]),
            ([4.0, 0.0, 1.0], [0.0, 3.0, 1.0]),
        ];
        assert_eq!(
            tangent_circle_three_lines(
                non_coplanar,
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [2.0, 1.5, 1.0]],
                1e-9
            )
            .unwrap_err(),
            ERR_NOT_COPLANAR
        );
        // Three lines: all parallel -> no solution
        let all_par = [
            ([0.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
            ([0.0, 2.0, 0.0], [5.0, 2.0, 0.0]),
            ([0.0, 4.0, 0.0], [5.0, 4.0, 0.0]),
        ];
        assert_eq!(
            tangent_circle_three_lines(
                all_par,
                [[2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [2.0, 4.0, 0.0]],
                1e-9
            )
            .unwrap_err(),
            ERR_NO_THREE_LINE_SOLUTION
        );
        // Three lines: tangent points outside shortened extents -> no solution
        let too_short = [
            ([2.0, 0.0, 0.0], [4.0, 0.0, 0.0]), // misses (1,0)
            ([0.0, 2.0, 0.0], [0.0, 3.0, 0.0]), // misses (0,1)
            ([4.0, 0.0, 0.0], [0.0, 3.0, 0.0]),
        ];
        assert_eq!(
            tangent_circle_three_lines(
                too_short,
                [[3.0, 0.0, 0.0], [0.0, 2.5, 0.0], [2.0, 1.5, 0.0]],
                1e-9
            )
            .unwrap_err(),
            ERR_NO_THREE_LINE_SOLUTION
        );
    }

    #[test]
    fn ffi_safety_maybe_uninit_overlap_and_null_guards() {
        // 1. two_primitives_v1: MaybeUninit output + overlap + null + bad kind
        let mut da = [0.0_f64; 18];
        da[3] = 10.0; // line (0,0,0)-(10,0,0)
        let mut db = [0.0_f64; 18];
        db[4] = 10.0; // line (0,0,0)-(0,10,0)
        let pa = [2.0, 0.0, 0.0];
        let pb = [0.0, 2.0, 0.0];
        let mut out13 = MaybeUninit::<[f64; 13]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_tangent_circle_two_primitives_v1(
                PRIM_LINE,
                da.as_ptr(),
                PRIM_LINE,
                db.as_ptr(),
                2.0,
                pa.as_ptr(),
                pb.as_ptr(),
                1e-7,
                out13.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc, OK);
        let vals = unsafe { out13.assume_init() };
        assert_pt_close(
            [vals[0], vals[1], vals[2]],
            [2.0, 2.0, 0.0],
            1e-12,
            "ffi 2prim",
        );
        assert!((vals[3] - 2.0).abs() < 1e-12);

        // Overlap rejection
        let mut shared18 = [0.0_f64; 18];
        assert_eq!(
            unsafe {
                narwhal_pure_core_tangent_circle_two_primitives_v1(
                    PRIM_LINE,
                    shared18.as_ptr(),
                    PRIM_LINE,
                    db.as_ptr(),
                    2.0,
                    pa.as_ptr(),
                    pb.as_ptr(),
                    1e-7,
                    shared18.as_mut_ptr(),
                )
            },
            ERR_NULL
        );
        // Null output / invalid kind
        assert_eq!(
            unsafe {
                narwhal_pure_core_tangent_circle_two_primitives_v1(
                    PRIM_LINE,
                    da.as_ptr(),
                    PRIM_LINE,
                    db.as_ptr(),
                    2.0,
                    pa.as_ptr(),
                    pb.as_ptr(),
                    1e-7,
                    ptr::null_mut(),
                )
            },
            ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_tangent_circle_two_primitives_v1(
                    99,
                    da.as_ptr(),
                    PRIM_CIRCLE,
                    db.as_ptr(),
                    2.0,
                    pa.as_ptr(),
                    pb.as_ptr(),
                    1e-7,
                    out13.as_mut_ptr().cast(),
                )
            },
            ERR_INPUT
        );

        // 2. two_nurbs_v1: MaybeUninit output + uninit overlap before reads + null
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs_a = [
            0.0, 0.0, 0.0, 1.0, //
            5.0, 0.0, 0.0, 1.0, //
            10.0, 3.0, 0.0, 1.0,
        ];
        let cvs_b = [
            0.0, 0.0, 0.0, 1.0, //
            0.0, 5.0, 0.0, 1.0, //
            3.0, 10.0, 0.0, 1.0,
        ];
        let mut out_nurbs = MaybeUninit::<[f64; 13]>::uninit();
        let rc_n = unsafe {
            narwhal_pure_core_tangent_circle_two_nurbs_v1(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs_a.as_ptr(),
                3,
                0,
                0,
                3,
                knots.as_ptr(),
                knots.len(),
                cvs_b.as_ptr(),
                3,
                0,
                0,
                1.5,
                pa.as_ptr(),
                pb.as_ptr(),
                1e-7,
                out_nurbs.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_n, OK);
        let vn = unsafe { out_nurbs.assume_init() };
        assert!((vn[3] - 1.5).abs() < 1e-12);

        // Uninitialized overlap must fail before reading cvs_a
        let mut uninit_ov = MaybeUninit::<[f64; 13]>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_tangent_circle_two_nurbs_v1(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    uninit_ov.as_ptr().cast(),
                    3,
                    0,
                    0,
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs_b.as_ptr(),
                    3,
                    0,
                    0,
                    1.5,
                    pa.as_ptr(),
                    pb.as_ptr(),
                    1e-7,
                    uninit_ov.as_mut_ptr().cast(),
                )
            },
            ERR_NULL
        );

        // 3. three_lines_v1: MaybeUninit output + overlap + null
        let lines_flat = [
            0.0, 0.0, 0.0, 4.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, 0.0, 3.0, 0.0, //
            4.0, 0.0, 0.0, 0.0, 3.0, 0.0,
        ];
        let picks_flat = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.6, 1.8, 0.0];
        let mut out16 = MaybeUninit::<[f64; 16]>::uninit();
        let rc3 = unsafe {
            narwhal_pure_core_tangent_circle_three_lines_v1(
                lines_flat.as_ptr(),
                picks_flat.as_ptr(),
                1e-9,
                out16.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc3, OK);
        let v3 = unsafe { out16.assume_init() };
        assert_pt_close([v3[0], v3[1], v3[2]], [1.0, 1.0, 0.0], 1e-12, "ffi 3line");
        assert!((v3[3] - 1.0).abs() < 1e-12);

        // Overlap & null
        let mut ov3 = [0.0_f64; 18];
        assert_eq!(
            unsafe {
                narwhal_pure_core_tangent_circle_three_lines_v1(
                    ov3.as_ptr(),
                    picks_flat.as_ptr(),
                    1e-9,
                    ov3.as_mut_ptr(),
                )
            },
            ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_tangent_circle_three_lines_v1(
                    ptr::null(),
                    picks_flat.as_ptr(),
                    1e-9,
                    out16.as_mut_ptr().cast(),
                )
            },
            ERR_NULL
        );
    }
}
