// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact-curve analysis for object snaps. Every point returned here is
//! `pure_core::nearest::Nurbs::point` evaluated on the document's own NURBS data at a
//! solved parameter; nothing is read off a display polyline or a tessellation.
//! Parameters are found numerically (bracketing + bisection/golden section on exact
//! evaluations); the geometry they are evaluated on is never approximated.
use narwhal_pure_core::nearest::Nurbs;

pub type P3 = [f64; 3];

pub(crate) fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(crate) fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(crate) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(crate) fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
pub(crate) fn dist(a: P3, b: P3) -> f64 {
    norm(sub(a, b))
}
fn finite(a: P3) -> bool {
    a.iter().all(|v| v.is_finite())
}

/// Why a curve was refused. Refused geometry offers no snaps; it is never replaced
/// by a sampled stand-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveRefusal {
    /// order / knot count / CV stride / weights do not describe an openNURBS curve.
    Malformed,
    /// A knot or control point is NaN or infinite.
    NonFinite,
    /// The domain is empty.
    EmptyDomain,
    /// More control points than this crate will analyse per frame.
    TooLarge,
}

/// OURS: the largest curve analysed (control points).
pub const MAX_CVS: usize = 65_536;

/// An exact openNURBS curve: `order`, `cv_count + order - 2` knots, homogeneous
/// `[x*w, y*w, z*w, w]` control points -- the layout of `host_document`'s decoded
/// `NurbsCurve` (dim 3).
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    order: usize,
    knots: Vec<f64>,
    cvs: Vec<f64>,
    rational: bool,
}

impl Curve {
    pub fn new(
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    ) -> Result<Self, CurveRefusal> {
        if cvs.len() / 4 > MAX_CVS {
            return Err(CurveRefusal::TooLarge);
        }
        if knots.iter().chain(&cvs).any(|v| !v.is_finite()) {
            return Err(CurveRefusal::NonFinite);
        }
        let c = Self {
            order,
            knots,
            cvs,
            rational,
        };
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or(CurveRefusal::Malformed)?;
        let (a, b) = n.domain();
        if !(a < b) {
            return Err(CurveRefusal::EmptyDomain);
        }
        Ok(c)
    }

    /// A straight line as the exact degree-1 NURBS openNURBS stores for it.
    pub fn line(a: P3, b: P3) -> Result<Self, CurveRefusal> {
        Self::polyline(&[a, b])
    }

    /// A polyline: degree 1, one CV per vertex, knots 0,1,2,...
    pub fn polyline(points: &[P3]) -> Result<Self, CurveRefusal> {
        if points.len() < 2 {
            return Err(CurveRefusal::Malformed);
        }
        let knots = (0..points.len()).map(|i| i as f64).collect();
        let cvs = points
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect();
        Self::new(2, knots, cvs, false)
    }

    /// openNURBS' exact 9-CV rational quadratic circle (`ON_Circle::GetNurbForm`),
    /// parameterised 0..2pi with knots at the quarter points.
    pub fn circle(center: P3, x: P3, y: P3, radius: f64) -> Result<Self, CurveRefusal> {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let dirs: [(f64, f64, f64); 9] = [
            (1., 0., 1.),
            (1., 1., w),
            (0., 1., 1.),
            (-1., 1., w),
            (-1., 0., 1.),
            (-1., -1., w),
            (0., -1., 1.),
            (1., -1., w),
            (1., 0., 1.),
        ];
        let mut cvs = Vec::with_capacity(36);
        for (a, b, wt) in dirs {
            let p = add(center, add(scale(x, a * radius), scale(y, b * radius)));
            cvs.extend_from_slice(&[p[0] * wt, p[1] * wt, p[2] * wt, wt]);
        }
        let h = std::f64::consts::FRAC_PI_2;
        let knots = vec![0., 0., h, h, 2. * h, 2. * h, 3. * h, 3. * h, 4. * h, 4. * h];
        Self::new(3, knots, cvs, true)
    }

    pub(crate) fn eval(&self) -> Nurbs<'_> {
        Nurbs::new(self.order, &self.knots, &self.cvs, self.rational).expect("validated")
    }
    pub fn domain(&self) -> [f64; 2] {
        let (a, b) = self.eval().domain();
        [a, b]
    }
    pub fn degree(&self) -> usize {
        self.order - 1
    }
    pub fn point_at(&self, t: f64) -> P3 {
        self.eval().point(t)
    }
    /// The exact first derivative at `t` (the curve's tangent direction, not unit).
    pub fn tangent_at(&self, t: f64) -> P3 {
        self.eval().point_and_tangent(t)[1]
    }
    /// The exact curve point whose screen projection is nearest `mouse`, and its
    /// parameter (the `Near` search, for a host that tracks along one curve).
    pub fn near_screen(
        &self,
        project: &dyn Fn(P3) -> Option<[f64; 2]>,
        mouse: [f64; 2],
    ) -> Option<(P3, f64)> {
        self.near(project, mouse)
    }
    fn cv(&self, i: usize) -> P3 {
        let c = &self.cvs[i * 4..i * 4 + 4];
        if self.rational {
            [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
        } else {
            [c[0], c[1], c[2]]
        }
    }
    fn cv_count(&self) -> usize {
        self.cvs.len() / 4
    }
    /// Distinct knot values inside the domain, ends included: the span breaks.
    pub(crate) fn breaks(&self) -> Vec<f64> {
        let [a, b] = self.domain();
        let mut out = vec![a];
        for &k in &self.knots {
            if k > *out.last().unwrap() && k < b {
                out.push(k);
            }
        }
        out.push(b);
        out
    }
    /// Axis-aligned box of the control points: contains the curve (weights > 0).
    pub(crate) fn cv_box(&self) -> [P3; 2] {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for i in 0..self.cv_count() {
            let p = self.cv(i);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        [lo, hi]
    }

    /// The curve is closed when its two ends coincide (openNURBS `IsClosed` for a
    /// clamped curve, at the app's 1e-9 seam tolerance).
    pub fn is_closed(&self) -> bool {
        let [a, b] = self.domain();
        let e = self.eval();
        dist(e.point(a), e.point(b)) < 1e-9
    }

    /// `End`: the ends (one seam point when closed), or every vertex of a degree-1
    /// curve -- "the end of a curve, interior vertices of polylines, the seam point
    /// on closed curves". MEASURED from `bridge.curve_snap_target`: TryGetPolyline's
    /// corners, else PointAtStart/End, the closing duplicate removed.
    pub(crate) fn ends(&self) -> Vec<(P3, f64)> {
        let [a, b] = self.domain();
        let e = self.eval();
        let mut out: Vec<(P3, f64)> = if self.order == 2 {
            // degree 1: the CVs are the vertices; knot i is the parameter of CV i
            let mut v: Vec<(P3, f64)> = Vec::new();
            for i in 0..self.cv_count() {
                let p = self.cv(i);
                if v.last().is_some_and(|(q, _)| dist(*q, p) == 0.0) {
                    continue;
                }
                v.push((p, self.knots[i]));
            }
            v
        } else {
            vec![(e.point(a), a), (e.point(b), b)]
        };
        if out.len() > 1 && dist(out[0].0, out[out.len() - 1].0) < 1e-9 {
            out.pop();
        }
        out
    }

    /// `Knot`: world points of the DISTINCT interior knots (never mixed into End).
    pub(crate) fn interior_knots(&self) -> Vec<(P3, f64)> {
        let b = self.breaks();
        let e = self.eval();
        b[1..b.len() - 1].iter().map(|&t| (e.point(t), t)).collect()
    }

    /// Speed |C'(t)|.
    fn speed(&self, e: &Nurbs, t: f64) -> f64 {
        norm(e.point_and_tangent(t)[1])
    }

    /// Exact-integrand arc length over [a, b] inside one span (adaptive Gauss-Legendre).
    fn span_length(&self, e: &Nurbs, a: f64, b: f64) -> f64 {
        fn gl(c: &Curve, e: &Nurbs, a: f64, b: f64) -> f64 {
            const X: [f64; 4] = [
                0.183_434_642_495_649_8,
                0.525_532_409_916_329,
                0.796_666_477_413_626_7,
                0.960_289_856_497_536_3,
            ];
            const W: [f64; 4] = [
                0.362_683_783_378_362,
                0.313_706_645_877_887_3,
                0.222_381_034_453_374_5,
                0.101_228_536_290_376_3,
            ];
            let (m, h) = ((a + b) / 2., (b - a) / 2.);
            let mut s = 0.;
            for i in 0..4 {
                s += W[i] * (c.speed(e, m - h * X[i]) + c.speed(e, m + h * X[i]));
            }
            s * h
        }
        fn rec(c: &Curve, e: &Nurbs, a: f64, b: f64, whole: f64, depth: u32) -> f64 {
            let m = (a + b) / 2.;
            let (l, r) = (gl(c, e, a, m), gl(c, e, m, b));
            if depth == 0 || (l + r - whole).abs() <= 1e-14 * (l + r).abs().max(1e-300) {
                l + r
            } else {
                rec(c, e, a, m, l, depth - 1) + rec(c, e, m, b, r, depth - 1)
            }
        }
        if b <= a {
            return 0.;
        }
        rec(self, e, a, b, gl(self, e, a, b), 24)
    }

    /// Point at half the arc length, on the exact curve. None for zero length.
    pub(crate) fn arc_midpoint(&self) -> Option<(P3, f64)> {
        let e = self.eval();
        let br = self.breaks();
        let lens: Vec<f64> = br
            .windows(2)
            .map(|w| self.span_length(&e, w[0], w[1]))
            .collect();
        let total: f64 = lens.iter().sum();
        if !(total > 0.0) || !total.is_finite() {
            return None;
        }
        let half = total / 2.;
        let mut walked = 0.;
        for (i, w) in br.windows(2).enumerate() {
            if walked + lens[i] >= half {
                let want = half - walked;
                let (mut lo, mut hi) = (w[0], w[1]);
                let mut t = lo + (hi - lo) * (want / lens[i]).clamp(0., 1.);
                for _ in 0..100 {
                    let f = self.span_length(&e, w[0], t) - want;
                    if f.abs() <= 1e-15 * total {
                        break;
                    }
                    if f > 0. {
                        hi = t
                    } else {
                        lo = t
                    }
                    let s = self.speed(&e, t);
                    let n = t - f / s;
                    t = if s > 0. && n > lo && n < hi {
                        n
                    } else {
                        (lo + hi) / 2.
                    };
                    if hi - lo <= 1e-16 * (w[1] - w[0]) {
                        break;
                    }
                }
                return Some((e.point(t), t));
            }
            walked += lens[i];
        }
        let b = br[br.len() - 1];
        Some((e.point(b), b))
    }

    /// `Mid`. Degree 1 (MEASURED, selection_core `static_snap_survivors`): each
    /// segment's midpoint, the closing segment's midpoint when closed with >= 3
    /// vertices, then the whole-curve arc-length midpoint unless it duplicates one.
    /// Higher degree: the exact arc-length midpoint only (see README: the app's
    /// chord midpoint of a smooth curve's two ends is not on the curve and is
    /// deliberately not reproduced).
    pub(crate) fn mids(&self) -> Vec<(P3, Option<f64>)> {
        let mut out: Vec<(P3, Option<f64>)> = Vec::new();
        if self.order == 2 {
            let v = self.ends();
            for w in v.windows(2) {
                out.push((
                    scale(add(w[0].0, w[1].0), 0.5),
                    Some((w[0].1 + w[1].1) / 2.),
                ));
            }
            if self.is_closed() && v.len() >= 3 {
                let (a, b) = (v[v.len() - 1], v[0]);
                if dist(a.0, b.0) > 1e-12 {
                    let [_, d1] = self.domain();
                    out.push((scale(add(a.0, b.0), 0.5), Some((a.1 + d1) / 2.)));
                }
            }
        }
        if let Some((p, t)) = self.arc_midpoint() {
            if !out.iter().any(|(q, _)| dist(*q, p) < 1e-9) {
                out.push((p, Some(t)));
            }
        }
        out
    }

    fn plane(&self) -> Option<(P3, P3, f64)> {
        // origin, unit normal, size -- from the CVs (the curve lies in their hull)
        let n = self.cv_count();
        let [lo, hi] = self.cv_box();
        let size = dist(lo, hi);
        if !(size > 0.) {
            return None;
        }
        let o = self.cv(0);
        let mut best = [0.; 3];
        let mut far = 0;
        for i in 1..n {
            if dist(self.cv(i), o) > dist(self.cv(far), o) {
                far = i;
            }
        }
        let a = sub(self.cv(far), o);
        for i in 1..n {
            let c = cross(a, sub(self.cv(i), o));
            if norm(c) > norm(best) {
                best = c;
            }
        }
        if norm(best) <= 1e-12 * size * size {
            return None;
        }
        let nn = scale(best, 1. / norm(best));
        let tol = 1e-9 * size;
        (0..n)
            .all(|i| dot(sub(self.cv(i), o), nn).abs() <= tol)
            .then_some((o, nn, size))
    }

    /// Evaluation parameters for verification and seeding: `per` per span, ends included.
    fn samples(&self, per: usize) -> Vec<f64> {
        let br = self.breaks();
        let mut out = Vec::new();
        for w in br.windows(2) {
            for k in 0..per {
                out.push(w[0] + (w[1] - w[0]) * k as f64 / per as f64);
            }
        }
        out.push(*br.last().unwrap());
        out
    }

    /// `Cen`: "the center point of an exact or approximate circle, ellipse, or arc"
    /// and "the average coordinates of the corners of a closed planar polyline".
    /// MEASURED from `bridge._curve_center` (TryGetCircle/Arc/Ellipse, then the closed
    /// polyline corner average). Recognition tolerance 1e-9 x size is OURS.
    pub(crate) fn center(&self) -> Option<(P3, bool)> {
        if self.order == 2 {
            let v = self.ends();
            if !self.is_closed() || v.len() < 3 {
                return None;
            }
            let s = v.iter().fold([0.; 3], |s, (p, _)| add(s, *p));
            return Some((scale(s, 1. / v.len() as f64), false));
        }
        let (o, n, size) = self.plane()?;
        let e = self.eval();
        let pts: Vec<P3> = self.samples(8).into_iter().map(|t| e.point(t)).collect();
        // local 2-D frame, normalised by size
        let mut ax = sub(pts[pts.len() / 3], o);
        ax = sub(ax, scale(n, dot(ax, n)));
        if norm(ax) == 0. {
            ax = sub(pts[pts.len() - 1], o);
        }
        if norm(ax) == 0. {
            return None;
        }
        let ux = scale(ax, 1. / norm(ax));
        let uy = cross(n, ux);
        let loc: Vec<[f64; 2]> = pts
            .iter()
            .map(|p| {
                let d = sub(*p, o);
                [dot(d, ux) / size, dot(d, uy) / size]
            })
            .collect();
        let tol = 1e-9;
        // circle / arc first: circumcentre of three spread samples
        let m = loc.len();
        let (a, b, c) = (loc[0], loc[m / 3], loc[2 * m / 3]);
        let d = 2. * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
        if d.abs() > 1e-12 {
            let sq = |p: [f64; 2]| p[0] * p[0] + p[1] * p[1];
            let cx = (sq(a) * (b[1] - c[1]) + sq(b) * (c[1] - a[1]) + sq(c) * (a[1] - b[1])) / d;
            let cy = (sq(a) * (c[0] - b[0]) + sq(b) * (a[0] - c[0]) + sq(c) * (b[0] - a[0])) / d;
            let r = (a[0] - cx).hypot(a[1] - cy);
            if loc
                .iter()
                .all(|p| ((p[0] - cx).hypot(p[1] - cy) - r).abs() <= tol)
            {
                return Some((
                    add(o, scale(add(scale(ux, cx), scale(uy, cy)), size)),
                    false,
                ));
            }
        }
        // ellipse: the conic through the samples (smallest eigenvector of the scatter)
        let rows: Vec<[f64; 6]> = loc
            .iter()
            .map(|p| [p[0] * p[0], p[0] * p[1], p[1] * p[1], p[0], p[1], 1.])
            .collect();
        let mut mm = [[0.; 6]; 6];
        for r in &rows {
            for i in 0..6 {
                for j in 0..6 {
                    mm[i][j] += r[i] * r[j];
                }
            }
        }
        let q = smallest_eigenvector(mm)?;
        let (ca, cb, cc, cd, ce) = (q[0], q[1], q[2], q[3], q[4]);
        if !(cb * cb - 4. * ca * cc < 0.) {
            return None;
        }
        let ok = loc.iter().all(|p| {
            let v = ca * p[0] * p[0]
                + cb * p[0] * p[1]
                + cc * p[1] * p[1]
                + cd * p[0]
                + ce * p[1]
                + q[5];
            let g = [
                2. * ca * p[0] + cb * p[1] + cd,
                cb * p[0] + 2. * cc * p[1] + ce,
            ];
            let gl = g[0].hypot(g[1]);
            gl > 0. && (v / gl).abs() <= tol
        });
        if !ok {
            return None;
        }
        let det = 4. * ca * cc - cb * cb;
        let cx = (cb * ce - 2. * cc * cd) / det;
        let cy = (cb * cd - 2. * ca * ce) / det;
        Some((add(o, scale(add(scale(ux, cx), scale(uy, cy)), size)), true))
    }

    /// `Quad`: "the maximum x or y point relative to the current construction plane".
    /// MEASURED order (selection_core): u-min, u-max, v-min, v-max, duplicates
    /// (< 1e-9) removed, first in parameter order on ties. Extrema are solved on the
    /// exact curve: roots of C'(t).axis per span, plus span breaks and ends.
    pub(crate) fn quads(&self, x: P3, y: P3) -> Vec<(P3, f64)> {
        let e = self.eval();
        let br = self.breaks();
        let mut out: Vec<(P3, f64)> = Vec::new();
        for axis in [x, y] {
            let mut cand: Vec<f64> = br.clone();
            if self.order > 2 {
                for w in br.windows(2) {
                    cand.extend(roots(
                        |t| {
                            let d = e.point_and_tangent(t)[1];
                            let s = norm(d);
                            if s > 0. {
                                dot(d, axis) / s
                            } else {
                                0.
                            }
                        },
                        w[0],
                        w[1],
                        4 * self.order,
                        1e-9,
                    ));
                }
            }
            cand.sort_by(f64::total_cmp);
            let mut lo = (f64::INFINITY, 0.);
            let mut hi = (f64::NEG_INFINITY, 0.);
            for &t in &cand {
                let h = dot(e.point(t), axis);
                if h < lo.0 {
                    lo = (h, t);
                }
                if h > hi.0 {
                    hi = (h, t);
                }
            }
            for (_, t) in [lo, hi] {
                let p = e.point(t);
                if !out.iter().any(|(q, _)| dist(*q, p) < 1e-9) {
                    out.push((p, t));
                }
            }
        }
        out
    }

    /// `Perp` from `base`: feet where (C - base) . C' = 0, strictly inside an open
    /// curve (MEASURED: the app excludes endpoint feet).
    pub(crate) fn perps(&self, base: P3) -> Vec<(P3, f64)> {
        let e = self.eval();
        let [a, b] = self.domain();
        let closed = self.is_closed();
        let f = |t: f64| {
            let [p, d] = e.point_and_tangent(t);
            let r = sub(p, base);
            let s = norm(r) * norm(d);
            if s > 0. {
                dot(r, d) / s
            } else {
                0.
            }
        };
        let mut out: Vec<(P3, f64)> = Vec::new();
        let eps = 1e-9 * (b - a);
        for w in self.breaks().windows(2) {
            for t in roots(f, w[0], w[1], 4 * self.order, 1e-9) {
                if !closed && (t <= a + eps || t >= b - eps) {
                    continue;
                }
                let p = e.point(t);
                if dist(p, base) > 0. && !out.iter().any(|(q, _)| dist(*q, p) < 1e-9) {
                    out.push((p, t));
                }
            }
        }
        out
    }

    /// `Tan` from `base`: points where C - base is parallel to C'. Solved as the sign
    /// change of n.((C - base) x C') when the curve and base share a plane, else as
    /// zeros of |(C - base) x C'| (local minima that reach zero).
    pub(crate) fn tans(&self, base: P3) -> Vec<(P3, f64)> {
        if self.order == 2 {
            return Vec::new(); // a straight piece is tangent nowhere (or everywhere)
        }
        let e = self.eval();
        let plane = self
            .plane()
            .filter(|(o, n, size)| dot(sub(base, *o), *n).abs() <= 1e-9 * size);
        let mut out: Vec<(P3, f64)> = Vec::new();
        for w in self.breaks().windows(2) {
            let ts = match plane {
                Some((_, n, _)) => roots(
                    |t| {
                        let [p, d] = e.point_and_tangent(t);
                        let r = sub(p, base);
                        let s = norm(r) * norm(d);
                        if s > 0. {
                            dot(n, cross(r, d)) / s
                        } else {
                            0.
                        }
                    },
                    w[0],
                    w[1],
                    4 * self.order,
                    1e-9,
                ),
                None => zero_minima(
                    |t| {
                        let [p, d] = e.point_and_tangent(t);
                        let r = sub(p, base);
                        let s = norm(r) * norm(d);
                        if s > 0. {
                            norm(cross(r, d)) / s
                        } else {
                            1.
                        }
                    },
                    w[0],
                    w[1],
                    8 * self.order,
                    1e-9,
                ),
            };
            for t in ts {
                let p = e.point(t);
                if dist(p, base) > 1e-12 && !out.iter().any(|(q, _)| dist(*q, p) < 1e-9) {
                    out.push((p, t));
                }
            }
        }
        out
    }

    /// `Near`: the exact curve point whose screen projection is closest to `mouse`.
    pub(crate) fn near(
        &self,
        project: &dyn Fn(P3) -> Option<[f64; 2]>,
        mouse: [f64; 2],
    ) -> Option<(P3, f64)> {
        let e = self.eval();
        let g = |t: f64| {
            project(e.point(t)).map_or(f64::INFINITY, |s| (s[0] - mouse[0]).hypot(s[1] - mouse[1]))
        };
        let ts = self.samples(4 * self.order + 8);
        let vals: Vec<f64> = ts.iter().map(|&t| g(t)).collect();
        let mut best = (f64::INFINITY, f64::NAN);
        for i in 0..ts.len() {
            let left = if i == 0 { f64::INFINITY } else { vals[i - 1] };
            let right = if i + 1 == ts.len() {
                f64::INFINITY
            } else {
                vals[i + 1]
            };
            if vals[i] <= left && vals[i] <= right && vals[i].is_finite() {
                let lo = ts[i.saturating_sub(1)];
                let hi = ts[(i + 1).min(ts.len() - 1)];
                let t = golden(&g, lo, hi);
                let (t, v) = if g(t) <= vals[i] {
                    (t, g(t))
                } else {
                    (ts[i], vals[i])
                };
                if v < best.0 {
                    best = (v, t);
                }
            }
        }
        best.0.is_finite().then(|| (e.point(best.1), best.1))
    }

    /// `Int` hits with another curve: pure_core `curvex` (the app's
    /// `intersect.curve_curve`: span subdivision, then Newton on the true curves),
    /// at the app's tol 1e-6 and max_depth 40.
    pub(crate) fn intersections(&self, other: &Curve) -> Result<Vec<(P3, f64, f64)>, ()> {
        let mut cap = 16usize;
        loop {
            let mut buf = vec![0.; cap * 5];
            let mut n = 0usize;
            // SAFETY: every pointer/count pair describes a live slice; out_hits holds cap*5.
            let code = unsafe {
                narwhal_pure_core::curvex::narwhal_pure_core_curve_curve_hits(
                    self.order,
                    self.knots.as_ptr(),
                    self.knots.len(),
                    self.cvs.as_ptr(),
                    self.cv_count(),
                    self.rational as u8,
                    other.order,
                    other.knots.as_ptr(),
                    other.knots.len(),
                    other.cvs.as_ptr(),
                    other.cv_count(),
                    other.rational as u8,
                    1e-6,
                    40,
                    buf.as_mut_ptr(),
                    cap,
                    &mut n,
                )
            };
            if code == 0 {
                return Ok(buf
                    .chunks_exact(5)
                    .take(n)
                    .map(|h| ([h[0], h[1], h[2]], h[3], h[4]))
                    .filter(|h| finite(h.0))
                    .collect());
            }
            if n > cap && n <= 4096 {
                cap = n;
                continue;
            }
            return Err(());
        }
    }
}

impl Curve {
    /// Int on ONE curve (reference application: intersections of curves include a curve crossing
    /// itself). Seeds: local minima of |C(s) - C(t)| over a sample grid away from the
    /// diagonal; refined by Gauss-Newton on the exact curve; kept when the residual is
    /// <= 1e-10 x size and the two parameters are distinct (a closed seam is not a hit).
    pub(crate) fn self_intersections(&self) -> Vec<(P3, f64, f64)> {
        if self.order == 2 && self.cv_count() < 4 {
            return Vec::new();
        }
        let e = self.eval();
        let [a, b] = self.domain();
        let [lo, hi] = self.cv_box();
        let size = dist(lo, hi).max(f64::MIN_POSITIVE);
        let ts = self.samples(8 * self.order);
        let n = ts.len();
        if n > 2048 {
            return Vec::new(); // OURS budget: too many spans to analyse per document change
        }
        let ps: Vec<P3> = ts.iter().map(|&t| e.point(t)).collect();
        let d = |i: usize, j: usize| dist(ps[i], ps[j]);
        let closed = self.is_closed();
        let mut out: Vec<(P3, f64, f64)> = Vec::new();
        for i in 0..n {
            for j in i + 2..n {
                let v = d(i, j);
                let nb = [
                    (0i64, 1i64),
                    (0, -1),
                    (1, 0),
                    (-1, 0),
                    (1, 1),
                    (-1, -1),
                    (1, -1),
                    (-1, 1),
                ];
                let local = nb.iter().all(|(di, dj)| {
                    let (ii, jj) = (i as i64 + di, j as i64 + dj);
                    if ii < 0 || jj < 0 || ii >= n as i64 || jj >= n as i64 || jj - ii < 2 {
                        return true;
                    }
                    v <= d(ii as usize, jj as usize)
                });
                let reach = d(i, i + 1).max(d(j - 1, j)) * 2.0;
                if !local || v > reach {
                    continue;
                }
                let (mut s, mut t) = (ts[i], ts[j]);
                for _ in 0..60 {
                    let [cs, ds] = e.point_and_tangent(s);
                    let [ct, dt] = e.point_and_tangent(t);
                    let f = sub(cs, ct);
                    // least squares on [ds, -dt] [du dv]^T = -f
                    let (a11, a12, a22) = (dot(ds, ds), -dot(ds, dt), dot(dt, dt));
                    let (b1, b2) = (-dot(ds, f), dot(dt, f));
                    let det = a11 * a22 - a12 * a12;
                    if det.abs() <= 1e-300 {
                        break;
                    }
                    let du = (b1 * a22 - a12 * b2) / det;
                    let dv = (a11 * b2 - a12 * b1) / det;
                    s = (s + du).clamp(a, b);
                    t = (t + dv).clamp(a, b);
                    if du.abs() + dv.abs() <= 1e-15 * (b - a) {
                        break;
                    }
                }
                let (cs, ct) = (e.point(s), e.point(t));
                let seam = closed
                    && ((s - a).abs() <= 1e-9 * (b - a) || (b - s).abs() <= 1e-9 * (b - a))
                    && ((t - a).abs() <= 1e-9 * (b - a) || (b - t).abs() <= 1e-9 * (b - a));
                if dist(cs, ct) <= 1e-10 * size
                    && (s - t).abs() > 1e-6 * (b - a)
                    && !seam
                    && !out.iter().any(|h| dist(h.0, cs) < 1e-9)
                {
                    out.push((cs, s.min(t), s.max(t)));
                }
            }
        }
        out
    }
}

/// Roots of `f` on [a, b): sign changes between `n` samples, refined by bisection,
/// kept only when |f| at the root is <= `tol` (a jump at a kink is not a root).
pub(crate) fn roots(f: impl Fn(f64) -> f64, a: f64, b: f64, n: usize, tol: f64) -> Vec<f64> {
    let hi_end = b - (b - a) * 1e-12; // stay on this span's side of a kink
    let ts: Vec<f64> = (0..=n)
        .map(|k| {
            if k == n {
                hi_end
            } else {
                a + (b - a) * k as f64 / n as f64
            }
        })
        .collect();
    let vs: Vec<f64> = ts.iter().map(|&t| f(t)).collect();
    let mut out = Vec::new();
    for i in 0..n {
        let (mut lo, mut hi, mut flo) = (ts[i], ts[i + 1], vs[i]);
        // a root ON a sample (often a span break, e.g. a conic's axis end at a knot)
        if vs[i].abs() <= 1e-12 {
            if i == 0 || vs[i - 1].abs() > 1e-12 {
                out.push(ts[i]);
            }
            continue;
        }
        if !(vs[i] * vs[i + 1] < 0.) || vs[i + 1].abs() <= 1e-12 {
            continue;
        }
        for _ in 0..200 {
            let m = 0.5 * (lo + hi);
            if m <= lo || m >= hi {
                break;
            }
            let fm = f(m);
            if fm == 0. {
                lo = m;
                hi = m;
                break;
            }
            if (fm < 0.) == (flo < 0.) {
                lo = m;
                flo = fm;
            } else {
                hi = m;
            }
        }
        let t = if f(lo).abs() <= f(hi).abs() { lo } else { hi };
        if f(t).abs() <= tol {
            out.push(t);
        }
    }
    out
}

/// Parameters where a nonnegative `f` has a local minimum that reaches <= `tol`.
fn zero_minima(f: impl Fn(f64) -> f64, a: f64, b: f64, n: usize, tol: f64) -> Vec<f64> {
    let hi_end = b - (b - a) * 1e-12;
    let ts: Vec<f64> = (0..=n)
        .map(|k| {
            if k == n {
                hi_end
            } else {
                a + (b - a) * k as f64 / n as f64
            }
        })
        .collect();
    let vs: Vec<f64> = ts.iter().map(|&t| f(t)).collect();
    let mut out: Vec<f64> = Vec::new();
    for i in 0..=n {
        let l = if i == 0 { f64::INFINITY } else { vs[i - 1] };
        let r = if i == n { f64::INFINITY } else { vs[i + 1] };
        if vs[i] <= l && vs[i] <= r {
            let t = golden(&f, ts[i.saturating_sub(1)], ts[(i + 1).min(n)]);
            if f(t) <= tol && !out.iter().any(|&u| (u - t).abs() <= 1e-12 * (b - a)) {
                out.push(t);
            }
        }
    }
    out
}

/// Golden-section minimum of `g` on [lo, hi].
fn golden(g: &dyn Fn(f64) -> f64, mut lo: f64, mut hi: f64) -> f64 {
    let r = (5f64.sqrt() - 1.) / 2.;
    let mut c = hi - r * (hi - lo);
    let mut d = lo + r * (hi - lo);
    let (mut fc, mut fd) = (g(c), g(d));
    let width = hi - lo;
    for _ in 0..200 {
        if hi - lo <= 1e-15 * width.max(f64::MIN_POSITIVE) {
            break;
        }
        if fc <= fd {
            hi = d;
            d = c;
            fd = fc;
            c = hi - r * (hi - lo);
            fc = g(c);
        } else {
            lo = c;
            c = d;
            fc = fd;
            d = lo + r * (hi - lo);
            fd = g(d);
        }
    }
    0.5 * (lo + hi)
}

/// Inverse iteration for the eigenvector of the smallest eigenvalue of a symmetric
/// positive semi-definite 6x6 matrix.
fn smallest_eigenvector(m: [[f64; 6]; 6]) -> Option<[f64; 6]> {
    let tr: f64 = (0..6).map(|i| m[i][i]).sum();
    if !(tr > 0.) {
        return None;
    }
    let mut a = m;
    for (i, row) in a.iter_mut().enumerate() {
        row[i] += 1e-14 * tr;
    }
    let mut v = [1.0f64; 6];
    for _ in 0..30 {
        v = solve6(a, v)?;
        let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if !(n > 0.) || !n.is_finite() {
            return None;
        }
        v.iter_mut().for_each(|x| *x /= n);
    }
    Some(v)
}

fn solve6(mut a: [[f64; 6]; 6], mut b: [f64; 6]) -> Option<[f64; 6]> {
    for c in 0..6 {
        let p = (c..6).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[p][c] == 0. {
            return None;
        }
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..6 {
            let f = a[r][c] / a[c][c];
            let pivot = a[c];
            for (x, y) in a[r][c..].iter_mut().zip(&pivot[c..]) {
                *x -= f * y;
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = [0.; 6];
    for r in (0..6).rev() {
        let s: f64 = (r + 1..6).map(|k| a[r][k] * x[k]).sum();
        x[r] = (b[r] - s) / a[r][r];
    }
    Some(x)
}
