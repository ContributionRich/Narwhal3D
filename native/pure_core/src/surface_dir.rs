// SPDX-License-Identifier: GPL-3.0-or-later
//! One-direction surface edits for the native host (NEW): RebuildUV (#1712), FitSrf (#1711)
//! and SetSurfaceTangent (#1715), on untrimmed NURBS surfaces given as arrays (openNURBS
//! knots, homogeneous control points `[x*w, y*w, z*w, w]` at `(i * count[1] + j) * 4`).
//!
//! * [`rebuild_one_direction`] refits every control-point row of the chosen direction with
//!   the SAME linear least-squares operator (the same parameters, the same knots), so the
//!   other direction's degree, count and knots are the input's exactly, and every new
//!   control point is an affine combination of the old ones: a planar surface stays planar.
//! * [`fit_surface`] tries rebuilds with growing counts until the measured deviation is
//!   within the tolerance, and refuses when no fit with fewer control points exists.
//! * [`set_edge_tangent`] moves the second control-point row along an edge so the
//!   cross-boundary tangent is parallel to a direction; the edge row is not touched.
//!
//! OURS: rational surfaces and closed (periodic) directions are refused by name for
//! RebuildUV and SetSurfaceTangent; the deviation RebuildUV reports is measured at the same
//! (u, v) on both surfaces on a 41 x 41 grid (an upper bound of the distance between them).
use crate::nearest::Nurbs;
use narwhal_detmath::DetMath;

/// A NURBS surface as the host stores it.
#[derive(Clone, Debug, PartialEq)]
pub struct Srf {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

type P3 = [f64; 3];

impl Srf {
    fn cv(&self, i: usize, j: usize) -> &[f64] {
        let k = (i * self.count[1] + j) * 4;
        &self.cvs[k..k + 4]
    }

    fn valid(&self) -> bool {
        (0..2).all(|d| {
            self.order[d] >= 2
                && self.count[d] >= self.order[d]
                && self.knots[d].len() == self.count[d] + self.order[d] - 2
        }) && self.cvs.len() == self.count[0] * self.count[1] * 4
    }

    pub fn domain(&self, d: usize) -> (f64, f64) {
        let k = &self.knots[d];
        (k[self.order[d] - 2], k[self.count[d] - 1])
    }

    /// The homogeneous control points of the iso-curve in V at `u`.
    fn v_curve_at(&self, u: f64) -> Option<Vec<f64>> {
        let mut out = Vec::with_capacity(self.count[1] * 4);
        for j in 0..self.count[1] {
            let row: Vec<f64> = (0..self.count[0])
                .flat_map(|i| self.cv(i, j).to_vec())
                .collect();
            // Evaluate the homogeneous row as a non-rational 4D curve: x, y, z then w.
            let xyz: Vec<f64> = row
                .chunks_exact(4)
                .flat_map(|c| [c[0], c[1], c[2], 1.0])
                .collect();
            let ww: Vec<f64> = row
                .chunks_exact(4)
                .flat_map(|c| [c[3], 0.0, 0.0, 1.0])
                .collect();
            let a = Nurbs::new(self.order[0], &self.knots[0], &xyz, false)?.point(u);
            let w = Nurbs::new(self.order[0], &self.knots[0], &ww, false)?.point(u)[0];
            out.extend([a[0], a[1], a[2], w]);
        }
        Some(out)
    }

    /// The exact point at `(u, v)`.
    pub fn point(&self, u: f64, v: f64) -> Option<P3> {
        let c = self.v_curve_at(u)?;
        Some(Nurbs::new(self.order[1], &self.knots[1], &c, self.rational)?.point(v))
    }

    /// The exact partial derivative in V at `(u, v)` (a non-rational surface).
    pub fn dv(&self, u: f64, v: f64) -> Option<P3> {
        let c = self.v_curve_at(u)?;
        Some(Nurbs::new(self.order[1], &self.knots[1], &c, self.rational)?.point_and_tangent(v)[1])
    }

    /// The surface with U and V swapped.
    pub fn transposed(&self) -> Srf {
        let mut cvs = Vec::with_capacity(self.cvs.len());
        for j in 0..self.count[1] {
            for i in 0..self.count[0] {
                cvs.extend_from_slice(self.cv(i, j));
            }
        }
        Srf {
            order: [self.order[1], self.order[0]],
            count: [self.count[1], self.count[0]],
            knots: [self.knots[1].clone(), self.knots[0].clone()],
            cvs,
            rational: self.rational,
        }
    }
}

fn closed_dir(s: &Srf, d: usize) -> bool {
    let (n0, n1) = (s.count[0], s.count[1]);
    let same = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-12);
    if d == 0 {
        (0..n1).all(|j| same(s.cv(0, j), s.cv(n0 - 1, j)))
    } else {
        (0..n0).all(|i| same(s.cv(i, 0), s.cv(i, n1 - 1)))
    }
}

fn clamped(s: &Srf, d: usize) -> bool {
    let k = &s.knots[d];
    let p = s.order[d] - 1;
    let n = k.len();
    k[..p].iter().all(|&x| x == k[0]) && k[n - p..].iter().all(|&x| x == k[n - 1])
}

/// The largest distance between `a` and `b` at the same parameters on a 41 x 41 grid of
/// `a`'s domain (both share it).
pub fn same_parameter_deviation(a: &Srf, b: &Srf) -> Option<f64> {
    let (u0, u1) = a.domain(0);
    let (v0, v1) = a.domain(1);
    let mut worst: f64 = 0.0;
    for i in 0..=40 {
        let u = u0 + (u1 - u0) * f64::from(i) / 40.0;
        for j in 0..=40 {
            let v = v0 + (v1 - v0) * f64::from(j) / 40.0;
            let (p, q) = (a.point(u, v)?, b.point(u, v)?);
            let d =
                ((p[0] - q[0]).dpowi(2) + (p[1] - q[1]).dpowi(2) + (p[2] - q[2]).dpowi(2)).sqrt();
            worst = worst.max(d);
        }
    }
    Some(worst)
}

/// RebuildUV in direction `dir` (0 = U, 1 = V) to `point_count` control points of
/// `degree`: the other direction is untouched. Errors are user-facing texts.
pub fn rebuild_one_direction(
    s: &Srf,
    dir: usize,
    point_count: usize,
    degree: usize,
) -> Result<(Srf, f64), String> {
    if !s.valid() {
        return Err("has invalid surface data".into());
    }
    if !(1..=crate::rebuild_curve::MAX_DEGREE).contains(&degree) {
        return Err(format!(
            "Degree must be from 1 to {}",
            crate::rebuild_curve::MAX_DEGREE
        ));
    }
    if point_count < degree + 1 {
        return Err(format!(
            "PointCount {point_count} is less than Degree + 1 ({})",
            degree + 1
        ));
    }
    if s.rational {
        return Err(
            "is rational -- rebuilding one direction of a rational surface is not implemented yet"
                .into(),
        );
    }
    if closed_dir(s, dir) || !clamped(s, dir) {
        return Err(format!(
            "is closed or unclamped in {} -- not implemented yet",
            ["U", "V"][dir]
        ));
    }
    // Work in U: transpose for V.
    let t = if dir == 0 { s.clone() } else { s.transposed() };
    let (a0, a1) = t.domain(0);
    let m = (20 * point_count).max(200);
    let params: Vec<f64> = (0..=m).map(|k| k as f64 / m as f64).collect();
    let (n, p) = (point_count, degree);
    let mut new_cvs = vec![0.0; n * t.count[1] * 4];
    let mut knots: Option<Vec<f64>> = None;
    for j in 0..t.count[1] {
        let row: Vec<f64> = (0..t.count[0]).flat_map(|i| t.cv(i, j).to_vec()).collect();
        let c =
            Nurbs::new(t.order[0], &t.knots[0], &row, false).ok_or("has invalid surface data")?;
        let pts: Vec<f64> = params
            .iter()
            .flat_map(|&q| c.point(a0 + (a1 - a0) * q))
            .collect();
        let mut ends = Vec::with_capacity(6);
        ends.extend(c.point(a0));
        ends.extend(c.point(a1));
        let mut ctrl = vec![0.0; (n + p) * 3];
        let mut kn = vec![0.0; n + 2 * p - 1];
        let mut got = 0usize;
        // SAFETY: the buffers hold the sizes `narwhal_pure_core_rebuild_fit` documents.
        let rc = unsafe {
            crate::fit::narwhal_pure_core_rebuild_fit(
                pts.as_ptr(),
                params.as_ptr(),
                params.len(),
                n,
                p,
                0,
                0,
                ends.as_ptr(),
                ctrl.as_mut_ptr(),
                kn.as_mut_ptr(),
                &mut got,
            )
        };
        match rc {
            0 => {}
            -4 => return Err("the rebuild fit is singular -- use fewer points".into()),
            -5 => return Err(format!("a rebuild to {n} points is too large to solve")),
            _ => return Err("the rebuilt surface is not valid".into()),
        }
        if got != n {
            return Err("the rebuilt surface is not valid".into());
        }
        kn.truncate(n + p - 1);
        let kn: Vec<f64> = kn.iter().map(|k| a0 + (a1 - a0) * k).collect();
        match &knots {
            None => knots = Some(kn),
            Some(k) if *k == kn => {}
            Some(_) => return Err("the rows did not share one knot vector".into()),
        }
        for i in 0..n {
            let at = (i * t.count[1] + j) * 4;
            new_cvs[at..at + 3].copy_from_slice(&ctrl[i * 3..i * 3 + 3]);
            new_cvs[at + 3] = 1.0;
        }
    }
    let out = Srf {
        order: [p + 1, t.order[1]],
        count: [n, t.count[1]],
        knots: [knots.expect("at least one row"), t.knots[1].clone()],
        cvs: new_cvs,
        rational: false,
    };
    let out = if dir == 0 { out } else { out.transposed() };
    let dev = same_parameter_deviation(s, &out).ok_or("the rebuilt surface is not valid")?;
    Ok((out, dev))
}

/// A FitSrf result: the surface, its measured deviation from the input.
#[derive(Clone, Debug, PartialEq)]
pub struct Fitted {
    pub surface: Srf,
    pub deviation: f64,
}

/// FitSrf: the smallest uniform rebuild (degrees `degrees`, None keeps the input's) whose
/// measured deviation is within `tolerance` and that has fewer control points than the
/// input. Errors are user-facing texts.
pub fn fit_surface(s: &Srf, tolerance: f64, degrees: [Option<usize>; 2]) -> Result<Fitted, String> {
    if !(tolerance.is_finite() && tolerance > 0.0) {
        return Err("Tolerance must be a positive number".into());
    }
    if !s.valid() {
        return Err("has invalid surface data".into());
    }
    let pu = degrees[0].unwrap_or(s.order[0] - 1);
    let pv = degrees[1].unwrap_or(s.order[1] - 1);
    for p in [pu, pv] {
        if !(1..=crate::rebuild_curve::MAX_DEGREE).contains(&p) {
            return Err(format!(
                "Degree must be from 1 to {}",
                crate::rebuild_curve::MAX_DEGREE
            ));
        }
    }
    let closed = [closed_dir(s, 0), closed_dir(s, 1)];
    if closed[0] || closed[1] {
        return Err("is closed -- fitting a closed surface is not implemented yet".into());
    }
    let input = s.count[0] * s.count[1];
    let mut best = f64::INFINITY;
    let mut k = 0usize;
    loop {
        let nu = (pu + 1 + k).min(s.count[0].max(pu + 1));
        let nv = (pv + 1 + k).min(s.count[1].max(pv + 1));
        if nu * nv >= input {
            return Err(format!(
                "no fit within {tolerance} has fewer control points than the input ({input}); closest {best:.6}"
            ));
        }
        let (order, count, knots, cvs, dev) = crate::rebuild_curve::rebuild_surface(
            s.order,
            s.count,
            [&s.knots[0], &s.knots[1]],
            &s.cvs,
            s.rational,
            closed,
            [nu, nv],
            [pu, pv],
        )?;
        best = best.min(dev);
        if dev <= tolerance {
            return Ok(Fitted {
                surface: Srf {
                    order,
                    count,
                    knots,
                    cvs,
                    rational: false,
                },
                deviation: dev,
            });
        }
        k += 1;
    }
}

/// An edge of an untrimmed surface: `U0` is u = start, `U1` u = end, `V0`, `V1` likewise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    U0,
    U1,
    V0,
    V1,
}

impl Edge {
    pub const ALL: [(&'static str, Edge); 4] = [
        ("U0", Edge::U0),
        ("U1", Edge::U1),
        ("V0", Edge::V0),
        ("V1", Edge::V1),
    ];
}

/// SetSurfaceTangent: the second control-point row next to `edge` moves so that the
/// cross-boundary tangent is parallel to `direction` along the whole edge; each moved
/// point keeps its distance from its edge point, so the tangent magnitude profile is kept.
/// The edge row is unchanged exactly.
pub fn set_edge_tangent(s: &Srf, edge: Edge, direction: P3) -> Result<Srf, String> {
    if !s.valid() {
        return Err("has invalid surface data".into());
    }
    if s.rational {
        return Err(
            "is rational -- setting the tangent of a rational surface is not implemented yet"
                .into(),
        );
    }
    let len = (direction[0].dpowi(2) + direction[1].dpowi(2) + direction[2].dpowi(2)).sqrt();
    if !(len.is_finite() && len > 1e-12) {
        return Err("the direction has no length".into());
    }
    let dh = [direction[0] / len, direction[1] / len, direction[2] / len];
    let dir = match edge {
        Edge::U0 | Edge::U1 => 0,
        Edge::V0 | Edge::V1 => 1,
    };
    if closed_dir(s, dir) || !clamped(s, dir) {
        return Err(format!(
            "is closed or unclamped in {} -- not implemented yet",
            ["U", "V"][dir]
        ));
    }
    let (n0, n1) = (s.count[0], s.count[1]);
    let at_end = matches!(edge, Edge::U1 | Edge::V1);
    let mut out = s.clone();
    let across = if dir == 0 { n1 } else { n0 };
    for k in 0..across {
        let (e, second) = match (dir, at_end) {
            (0, false) => ((0, k), (1, k)),
            (0, true) => ((n0 - 1, k), (n0 - 2, k)),
            (_, false) => ((k, 0), (k, 1)),
            (_, true) => ((k, n1 - 1), (k, n1 - 2)),
        };
        let pe = s.cv(e.0, e.1);
        let ps = s.cv(second.0, second.1);
        let l =
            ((ps[0] - pe[0]).dpowi(2) + (ps[1] - pe[1]).dpowi(2) + (ps[2] - pe[2]).dpowi(2)).sqrt();
        if l <= 1e-12 {
            return Err("has a collapsed control row at that edge -- not implemented yet".into());
        }
        // At the end of a direction the tangent points out of the surface: the second row
        // sits behind the edge, so it moves against the direction.
        let sign = if at_end { -1.0 } else { 1.0 };
        let at = (second.0 * n1 + second.1) * 4;
        for c in 0..3 {
            out.cvs[at + c] = pe[c] + sign * l * dh[c];
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clamped_uniform(n: usize, p: usize, a: f64, b: f64) -> Vec<f64> {
        let spans = n - p;
        let mut k = vec![a; p];
        for i in 1..spans {
            k.push(a + (b - a) * i as f64 / spans as f64);
        }
        k.extend(std::iter::repeat_n(b, p));
        k
    }

    /// A bicubic 4 x 4 (or `nu` x `nv`) surface over [0, 9] x [0, 6] with height `h`.
    fn grid(nu: usize, nv: usize, h: impl Fn(usize, usize) -> f64) -> Srf {
        let mut cvs = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                cvs.extend([
                    9.0 * i as f64 / (nu - 1) as f64,
                    6.0 * j as f64 / (nv - 1) as f64,
                    h(i, j),
                    1.0,
                ]);
            }
        }
        Srf {
            order: [4, 4],
            count: [nu, nv],
            knots: [
                clamped_uniform(nu, 3, 0.0, 9.0),
                clamped_uniform(nv, 3, 0.0, 6.0),
            ],
            cvs,
            rational: false,
        }
    }

    fn bumpy() -> Srf {
        grid(4, 4, |i, j| ((i * 3 + j * 5) % 4) as f64 * 0.7)
    }

    /// The acceptance test: a 4 x 4 bicubic rebuilt in U to 8 points keeps V's knots,
    /// order and count exactly and has 8 CVs in U.
    #[test]
    fn rebuild_u_to_8_keeps_v_exactly() {
        let s = bumpy();
        let (r, dev) = rebuild_one_direction(&s, 0, 8, 3).unwrap();
        assert_eq!(r.count, [8, 4]);
        assert_eq!(r.order, [4, 4]);
        assert_eq!(r.knots[1], s.knots[1], "V knots identical");
        assert_eq!(r.knots[0].len(), 8 + 4 - 2);
        assert_eq!(r.domain(0), s.domain(0));
        // A cubic refit to more points of a cubic is exact up to rounding.
        assert!(dev < 1e-9, "{dev}");
        // In V: rebuilding V of the same surface keeps U exactly.
        let (r, _) = rebuild_one_direction(&s, 1, 6, 2).unwrap();
        assert_eq!((r.count, r.order), ([4, 6], [4, 3]));
        assert_eq!(r.knots[0], s.knots[0], "U knots identical");
    }

    /// Fewer points than Degree + 1 are refused; rational surfaces too.
    #[test]
    fn refusals() {
        let s = bumpy();
        let e = rebuild_one_direction(&s, 0, 3, 3).unwrap_err();
        assert!(e.contains("less than Degree + 1"), "{e}");
        let mut r = s.clone();
        r.rational = true;
        assert!(rebuild_one_direction(&r, 0, 6, 3)
            .unwrap_err()
            .contains("not implemented yet"));
    }

    /// A planar (tilted) surface stays exactly planar after a lossy rebuild.
    #[test]
    fn planar_stays_planar() {
        let mut s = grid(7, 5, |_, _| 0.0);
        for c in s.cvs.chunks_exact_mut(4) {
            c[2] = 0.3 * c[0] - 0.2 * c[1] + 1.0;
        }
        // Shake the x positions inside the plane so the rebuild is not trivial.
        for (k, c) in s.cvs.chunks_exact_mut(4).enumerate() {
            c[0] += 0.4 * ((k * 7) % 3) as f64;
            c[2] = 0.3 * c[0] - 0.2 * c[1] + 1.0;
        }
        let (r, dev) = rebuild_one_direction(&s, 0, 4, 2).unwrap();
        assert!(dev > 1e-6, "lossy: {dev}");
        for c in r.cvs.chunks_exact(4) {
            let off = c[2] - (0.3 * c[0] - 0.2 * c[1] + 1.0);
            assert!(off.abs() < 1e-12, "{off}");
        }
    }

    /// FitSrf of a bumpy 10 x 10 bicubic at 0.01: within 0.01 as measured, fewer CVs.
    #[test]
    fn fit_bumpy_within_tolerance_with_fewer_points() {
        let s = grid(10, 10, |i, j| {
            let (x, y) = (i as f64 / 9.0, j as f64 / 9.0);
            (3.0 * x).dsin() * (2.0 * y).dcos()
        });
        let f = fit_surface(&s, 0.01, [None, None]).unwrap();
        assert!(f.deviation <= 0.01, "{}", f.deviation);
        assert!(f.surface.count[0] * f.surface.count[1] < 100);
        assert!(fit_surface(&s, 0.0, [None, None])
            .unwrap_err()
            .contains("positive"));
        // A bumpy 4 x 4 cannot get fewer points at 1e-6.
        assert!(fit_surface(&bumpy(), 1e-6, [None, None])
            .unwrap_err()
            .contains("fewer control points"));
    }

    fn angle_deg(a: P3, b: P3) -> f64 {
        let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let c = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        (c[0] * c[0] + c[1] * c[1] + c[2] * c[2])
            .sqrt()
            .datan2(d)
            .to_degrees()
    }

    /// A plane's V0 edge set to 45 degrees up: the measured cross tangent is 45 degrees
    /// from the plane everywhere along the edge, and the edge row is unchanged exactly.
    #[test]
    fn plane_edge_set_to_45_degrees() {
        let s = grid(5, 4, |_, _| 0.0);
        let r = set_edge_tangent(&s, Edge::V0, [0.0, 1.0, 1.0]).unwrap();
        for i in 0..5 {
            assert_eq!(r.cv(i, 0), s.cv(i, 0), "edge row exact");
        }
        for k in 0..=10 {
            let u = 9.0 * f64::from(k) / 10.0;
            let t = r.dv(u, 0.0).unwrap();
            let a = angle_deg(t, [t[0], t[1], 0.0]);
            assert!((a - 45.0).abs() < 1e-9, "{a}");
            assert!(angle_deg(t, [0.0, 1.0, 1.0]) < 1e-9);
        }
        // The far edge V1: the tangent there points out of the surface along +y +z.
        let r = set_edge_tangent(&s, Edge::V1, [0.0, 1.0, 1.0]).unwrap();
        let t = r.dv(4.5, 6.0).unwrap();
        assert!(angle_deg(t, [0.0, 1.0, 1.0]) < 1e-9, "{t:?}");
        // U edges go through the transposed rows.
        let r = set_edge_tangent(&s, Edge::U0, [1.0, 0.0, -1.0]).unwrap();
        let t = r.transposed().dv(3.0, 0.0).unwrap();
        assert!(angle_deg(t, [1.0, 0.0, -1.0]) < 1e-9, "{t:?}");
        assert!(set_edge_tangent(&s, Edge::U0, [0.0; 3]).is_err());
    }
}
