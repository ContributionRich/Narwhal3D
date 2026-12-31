// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildCrvNonUniform: a curve refitted with knots placed where it needs them.
//!
//! The result is an approximation: a non-rational B-spline fitted by least squares to
//! samples of the source. It starts with as few knots as the degree allows; each round
//! parts the knot span where the deviation is largest, until the largest distance measured
//! between the two curves, in both directions, is within the tolerance or the point count
//! limit is reached. The deviation is always given.
//!
//! This is done twice, and the better result is taken: over the parameter of the source,
//! where its own knots are tried first (so a curve that has this form already comes back
//! with no more points), and over its arc length (so an uneven parameter does no harm).
//!
//! The end points are kept exactly. A sharp corner of the source is kept exactly too, with a
//! full-multiplicity knot there; when the limit is too small for that, no corner is kept. A
//! closed curve with a smooth seam keeps the tangent of the source there, so the result has
//! no corner at its seam.
use crate::arclength::ArcLengthTable;
use crate::detmath::DetMath;
use crate::fit_crv::{kinks, FitError};
use crate::nearest::Nurbs;
use crate::rebuild_curve::{Rebuilt, MAX_DEGREE};

type V3 = [f64; 3];

/// The largest point count limit.
pub const MAX_POINT_COUNT: usize = 500;

/// Samples in every knot span (at least this many).
const SPAN_SAMPLES: usize = 32;
/// Samples of the whole source before any knot is added (at least this many).
const SAMPLES: usize = 512;

/// Steps to the nearest point of the other curve, and to a peak of the distance.
const FOOT_STEPS: usize = 5;
const PEAK_STEPS: usize = 12;
/// Full measures that fail before the search ends.
const MISSES: usize = 6;

/// A curve fitted with knots where the source needs them.
#[derive(Clone, Debug, PartialEq)]
pub struct NonUniform {
    /// The curve; its `deviation` is the largest measured one.
    pub curve: Rebuilt,
    /// Is that deviation within the tolerance?
    pub reached: bool,
}

/// The fewest control points a fit of this degree takes.
pub fn least_points(degree: usize, closed: bool) -> usize {
    // Fewer than this leave a closed curve no free control point.
    degree + if closed { 3 } else { 1 }
}

/// One sample of the source: position (parameter or arc length), weight, point and unit tangent.
struct Sample {
    s: f64,
    w: f64,
    q: V3,
    t: V3,
}

/// A knot span with its samples.
struct Span {
    a: f64,
    b: f64,
    samples: Vec<Sample>,
    /// The largest estimated deviation at the samples.
    worst: f64,
}

/// The part of the curve between two kept corners (or the ends).
struct Part {
    spans: Vec<Span>,
    ends: [V3; 2],
    /// The derivatives to keep at its ends.
    tangents: [Option<V3>; 2],
    ctrl: Vec<V3>,
}

struct Source<'a> {
    curve: Nurbs<'a>,
    /// Positions are arc lengths by this table (none: parameters of the curve).
    table: Option<ArcLengthTable>,
    /// The positions of its ends.
    range: [f64; 2],
    /// Samples for each unit of position.
    density: f64,
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn unit(v: V3) -> Option<V3> {
    let l = dot(v, v).sqrt();
    (l > 0.0 && l.is_finite()).then(|| v.map(|x| x / l))
}

/// The distance from `q` to `c` near parameter `t` (Newton steps from there; the nearest
/// point seen counts).
fn foot(c: &Nurbs, t: f64, q: V3) -> f64 {
    let (t0, t1) = c.domain();
    let (mut t, mut best) = (t.clamp(t0, t1), f64::INFINITY);
    for _ in 0..=FOOT_STEPS {
        let [p, d, dd] = c.derivatives(t);
        let e = sub(q, p);
        best = best.min(dot(e, e));
        let (slope, speed) = (dot(e, d), dot(d, d));
        // Newton where it leads to a minimum, else the step along the tangent.
        let bend = speed - dot(e, dd);
        let step = slope / if bend > 0.1 * speed { bend } else { speed };
        if !step.is_finite() || step == 0.0 {
            break;
        }
        t = (t + step).clamp(t0, t1);
    }
    best.sqrt()
}

impl Source<'_> {
    fn span(&self, a: f64, b: f64) -> Option<Span> {
        let m = SPAN_SAMPLES.max((self.density * (b - a)).ceil() as usize);
        let samples = (0..m)
            .map(|i| {
                let s = a + (b - a) * (i as f64 + 0.5) / m as f64;
                let u = self.param(s)?;
                let [q, d] = self.curve.point_and_tangent(u);
                Some(Sample {
                    s,
                    w: (b - a) / m as f64,
                    q,
                    t: unit(d).unwrap_or([0.0; 3]),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Span {
            a,
            b,
            samples,
            worst: 0.0,
        })
    }

    /// The parameter of the curve at position `s`.
    fn param(&self, s: f64) -> Option<f64> {
        match &self.table {
            Some(t) => t.param_at(&self.curve, s, t.total() * 1e-10),
            None => Some(s),
        }
    }

    /// The largest distance measured between the curve and `fit`, whose parameter is the
    /// position, in both directions. Each point is measured to the part of the other curve
    /// that belongs to it, so this is never less than the distance between the curves.
    fn deviation(&self, fit: &Nurbs) -> Option<f64> {
        let at = |s: f64| {
            let u = self.param(s)?;
            let there = foot(fit, s, self.curve.point(u));
            Some(there.max(foot(&self.curve, u, fit.point(s))))
        };
        let (_, knots) = fit.degree_and_knots();
        let mut worst = 0.0f64;
        for w in knots.windows(2).filter(|w| w[1] > w[0]) {
            let m = SPAN_SAMPLES.max((self.density * (w[1] - w[0])).ceil() as usize);
            let pos = |i: usize| w[0] + (w[1] - w[0]) * i as f64 / m as f64;
            let d = (0..=m).map(|i| at(pos(i))).collect::<Option<Vec<_>>>()?;
            worst = d.iter().fold(worst, |a, &b| a.max(b));
            for i in 1..m {
                if d[i] < d[i - 1] || d[i] < d[i + 1] || d[i] < 0.9 * worst {
                    continue;
                }
                // The peak between the samples.
                let (mut a, mut b) = (pos(i - 1), pos(i + 1));
                for _ in 0..PEAK_STEPS {
                    let (l, r) = (a + (b - a) / 3.0, b - (b - a) / 3.0);
                    let (dl, dr) = (at(l)?, at(r)?);
                    worst = worst.max(dl).max(dr);
                    if dl < dr {
                        a = l;
                    } else {
                        b = r;
                    }
                }
            }
        }
        worst.is_finite().then_some(worst)
    }

    /// Where to part the span from `a` to `b`: at the knot of the source nearest to its
    /// middle, when positions are parameters and there is one, else in the middle.
    fn cut(&self, a: f64, b: f64) -> f64 {
        self.own_knot(a, b).unwrap_or(0.5 * (a + b))
    }

    fn own_knot(&self, a: f64, b: f64) -> Option<f64> {
        let mid = 0.5 * (a + b);
        let (_, knots) = self.curve.degree_and_knots();
        knots
            .iter()
            .copied()
            .filter(|&k| self.table.is_none() && k > a && k < b)
            .min_by(|x, y| (x - mid).abs().total_cmp(&(y - mid).abs()))
    }

    /// The part from position `a` to `b` in `n` equal spans, fitted.
    fn part(
        &self,
        [a, b]: [f64; 2],
        n: usize,
        ends: [V3; 2],
        tangents: [Option<V3>; 2],
        degree: usize,
    ) -> Option<Part> {
        let at = |i: usize| {
            if i == n {
                b
            } else {
                a + (b - a) * i as f64 / n as f64
            }
        };
        let mut part = Part {
            spans: (0..n)
                .map(|i| self.span(at(i), at(i + 1)))
                .collect::<Option<_>>()?,
            ends,
            tangents,
            ctrl: Vec::new(),
        };
        part.fit(degree)?;
        Some(part)
    }
}

/// The `p + 1` basis values and their derivatives at `t` in span `k` (`full[k] <= t <=
/// full[k + 1]`) of a full knot vector.
fn basis(full: &[f64], p: usize, k: usize, t: f64) -> [[f64; MAX_DEGREE + 1]; 2] {
    let mut b = [0.0; MAX_DEGREE + 1];
    let mut lower = b;
    b[0] = 1.0;
    for j in 1..=p {
        if j == p {
            lower = b;
        }
        let mut saved = 0.0;
        for r in 0..j {
            let (l, h) = (full[k + 1 + r - j], full[k + 1 + r]);
            let f = b[r] / (h - l);
            b[r] = saved + (h - t) * f;
            saved = (t - l) * f;
        }
        b[j] = saved;
    }
    let mut d = [0.0; MAX_DEGREE + 1];
    for r in 0..p {
        let (l, h) = (full[k + 1 + r - p], full[k + 1 + r]);
        let f = p as f64 * lower[r] / (h - l);
        d[r] -= f;
        d[r + 1] += f;
    }
    [b, d]
}

impl Part {
    fn points(&self, degree: usize) -> usize {
        self.spans.len() + degree
    }

    /// The least-squares control points for the current knots, and the deviation of each
    /// span. `None`: singular.
    fn fit(&mut self, p: usize) -> Option<()> {
        let n = self.points(p);
        let (a, b) = (self.spans[0].a, self.spans[self.spans.len() - 1].b);
        let mut full = vec![a; p + 1];
        full.extend(self.spans[1..].iter().map(|s| s.a));
        full.extend(std::iter::repeat_n(b, p + 1));
        // The control points that are known.
        let mut ctrl: Vec<Option<V3>> = vec![None; n];
        if p >= 2 {
            if let Some(t) = self.tangents[0] {
                let h = (full[p + 1] - a) / p as f64;
                ctrl[1] = Some(std::array::from_fn(|i| self.ends[0][i] + h * t[i]));
            }
            if let Some(t) = self.tangents[1] {
                let h = (b - full[n - 1]) / p as f64;
                ctrl[n - 2] = Some(std::array::from_fn(|i| self.ends[1][i] - h * t[i]));
            }
        }
        ctrl[0] = Some(self.ends[0]);
        ctrl[n - 1] = Some(self.ends[1]);
        // The normal equations, a band of `p` below the diagonal. A known control point keeps
        // its own row (x = value).
        let mut m = vec![[0.0; MAX_DEGREE + 1]; n];
        let mut y = vec![[0.0; 3]; n];
        for (k, span) in self.spans.iter().enumerate() {
            for s in &span.samples {
                let [v, _] = basis(&full, p, k + p, s.s);
                let mut rest = s.q;
                for r in 0..=p {
                    if let Some(c) = ctrl[k + r] {
                        rest = std::array::from_fn(|i| rest[i] - v[r] * c[i]);
                    }
                }
                for r in (0..=p).filter(|r| ctrl[k + r].is_none()) {
                    for i in 0..3 {
                        y[k + r][i] += s.w * v[r] * rest[i];
                    }
                    for c in (0..=r).filter(|c| ctrl[k + c].is_none()) {
                        m[k + r][r - c] += s.w * v[r] * v[c];
                    }
                }
            }
        }
        for (i, c) in ctrl.iter().enumerate() {
            if let Some(c) = c {
                m[i][0] = 1.0;
                y[i] = *c;
            }
        }
        self.ctrl = solve_band(m, y, p)?;
        for (k, span) in self.spans.iter_mut().enumerate() {
            span.worst = 0.0;
            for s in &span.samples {
                let [v, _] = basis(&full, p, k + p, s.s);
                let mut e = s.q;
                for (c, v) in self.ctrl[k..=k + p].iter().zip(&v) {
                    e = std::array::from_fn(|i| e[i] - v * c[i]);
                }
                // Along the curve is no deviation (to first order).
                let along = dot(e, s.t);
                let e = sub(e, s.t.map(|x| x * along));
                span.worst = span.worst.max(dot(e, e).sqrt());
            }
        }
        Some(())
    }
}

/// Solves the symmetric positive definite band system `m x = y` (`m[i][d]`: row `i`, column
/// `i - d`) as L D Lᵀ.
fn solve_band(mut m: Vec<[f64; MAX_DEGREE + 1]>, mut y: Vec<V3>, p: usize) -> Option<Vec<V3>> {
    let n = m.len();
    for i in 0..n {
        for d in (0..=p.min(i)).rev() {
            let j = i - d;
            let mut v = m[i][d];
            for e in d + 1..=p.min(i) {
                let k = i - e;
                v -= m[i][e] * m[j][j - k] * m[k][0];
            }
            m[i][d] = if d == 0 { v } else { v / m[j][0] };
        }
        if !(m[i][0] > 0.0 && m[i][0].is_finite()) {
            return None;
        }
        for d in 1..=p.min(i) {
            let (l, below) = (m[i][d], y[i - d]);
            y[i] = std::array::from_fn(|k| y[i][k] - l * below[k]);
        }
    }
    for i in (0..n).rev() {
        y[i] = y[i].map(|v| v / m[i][0]);
        for d in 1..=p.min(n - 1 - i) {
            let (l, above) = (m[i + d][d], y[i + d]);
            y[i] = std::array::from_fn(|k| y[i][k] - l * above[k]);
        }
    }
    y.iter().flatten().all(|v| v.is_finite()).then_some(y)
}

/// The parts as one curve: openNURBS knots and homogeneous control points.
fn joined(parts: &[Part], p: usize) -> (Vec<f64>, Vec<f64>) {
    let mut knots = vec![parts[0].spans[0].a; p];
    let mut cvs: Vec<f64> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        knots.extend(part.spans[1..].iter().map(|s| s.a));
        knots.extend(std::iter::repeat_n(part.spans[part.spans.len() - 1].b, p));
        for c in &part.ctrl[usize::from(i > 0)..] {
            cvs.extend([c[0], c[1], c[2], 1.0]);
        }
    }
    (knots, cvs)
}

/// Refits the curve (openNURBS order and knots, homogeneous CVs) to `degree` with up to
/// `max_points` control points, adding knots where the deviation is largest until it is
/// within `tolerance`. Corners sharper than `angle` radians are kept. A tolerance that is
/// not reached is no error: the closest curve found is given, with
/// [`NonUniform::reached`] false.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_nonuniform(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    degree: usize,
    tolerance: f64,
    max_points: usize,
    angle: f64,
) -> Result<NonUniform, FitError> {
    let options = Options {
        degree,
        tolerance,
        max_points,
        angle,
    };
    if !((1..=MAX_DEGREE).contains(&degree)
        && tolerance.is_finite()
        && tolerance > 0.0
        && max_points <= MAX_POINT_COUNT)
    {
        return Err(FitError::BadOption);
    }
    let curve = || Nurbs::new(order, knots, cvs, rational).ok_or(FitError::BadCurve);
    let table = ArcLengthTable::new(&curve()?).ok_or(FitError::BadCurve)?;
    let (t0, t1) = curve()?.domain();
    let total = table.total();
    if !(total > 0.0 && total.is_finite()) {
        return Err(FitError::BadCurve);
    }
    let samples = SAMPLES.max(2 * cvs.len()) as f64;
    let own = refine(
        &Source {
            curve: curve()?,
            table: None,
            range: [t0, t1],
            density: samples / (t1 - t0),
        },
        cvs,
        options,
    );
    let even = refine(
        &Source {
            curve: curve()?,
            table: Some(table),
            range: [0.0, total],
            density: samples / total,
        },
        cvs,
        options,
    );
    match (own, even) {
        (Ok(a), Ok(b)) => {
            let first = match (a.reached, b.reached) {
                (true, true) => a.curve.point_count <= b.curve.point_count,
                (false, false) => a.curve.deviation <= b.curve.deviation,
                (first, _) => first,
            };
            Ok(if first { a } else { b })
        }
        (a, b) => a.or(b),
    }
}

#[derive(Clone, Copy)]
struct Options {
    degree: usize,
    tolerance: f64,
    max_points: usize,
    angle: f64,
}

/// The fit over the positions of `src`, whose homogeneous control points are `cvs`.
fn refine(src: &Source, cvs: &[f64], o: Options) -> Result<NonUniform, FitError> {
    let (p, tolerance, max_points) = (o.degree, o.tolerance, o.max_points);
    let (t0, t1) = src.curve.domain();
    let gap = sub(src.curve.point(t0), src.curve.point(t1));
    let closed = dot(gap, gap) <= 1e-20;
    if max_points < least_points(p, closed) {
        return Err(FitError::BadOption);
    }
    let mut parts = first_parts(src, cvs, closed, o).ok_or(FitError::BadCurve)?;
    let count = |parts: &[Part]| 1 + parts.iter().map(|s| s.points(p) - 1).sum::<usize>();
    let measure = |parts: &[Part]| -> Result<NonUniform, FitError> {
        let (knots, cvs) = joined(parts, p);
        let fit = Nurbs::new(p + 1, &knots, &cvs, false).ok_or(FitError::BadCurve)?;
        let deviation = src.deviation(&fit).ok_or(FitError::BadCurve)?;
        Ok(NonUniform {
            reached: deviation <= tolerance,
            curve: Rebuilt {
                order: p + 1,
                point_count: cvs.len() / 4,
                degree: p,
                closed,
                deviation,
                notes: Vec::new(),
                knots,
                cvs,
            },
        })
    };
    let mut best: Option<NonUniform> = None;
    let better = |best: &mut Option<NonUniform>, r: NonUniform| {
        if best
            .as_ref()
            .is_none_or(|b| r.curve.deviation < b.curve.deviation)
        {
            *best = Some(r);
        }
    };
    // The full measure runs only once the quick estimate is within this.
    let mut gate = tolerance;
    let mut misses = 0;
    loop {
        // The span that is furthest off, of all or of those with a knot of the source inside.
        let find = |own: bool| {
            parts
                .iter()
                .enumerate()
                .flat_map(|(i, s)| s.spans.iter().enumerate().map(move |(k, x)| (i, k, x)))
                .filter(|(_, _, x)| !own || src.own_knot(x.a, x.b).is_some())
                .fold((0, 0, -1.0), |b, (i, k, x)| {
                    if x.worst > b.2 {
                        (i, k, x.worst)
                    } else {
                        b
                    }
                })
        };
        let (mut at, mut k, worst) = find(false);
        let full = count(&parts) >= max_points;
        if worst <= gate || full {
            let r = measure(&parts)?;
            if r.reached {
                return Ok(r);
            }
            gate = 0.5 * worst.min(gate * tolerance / r.curve.deviation);
            better(&mut best, r);
            misses += 1;
        }
        // The estimate is met again and again and the measure is not: the tolerance is
        // finer than the measure can tell.
        if full || misses == MISSES {
            return Ok(best.expect("measured"));
        }
        let own = find(true);
        if own.2 > gate {
            (at, k) = (own.0, own.1);
        } else {
            // Next to a much longer span the deviation comes from there: that one is parted
            // instead, so the spans grow only step by step.
            let long = |k: usize| parts[at].spans.get(k).map_or(0.0, |s| s.b - s.a);
            while let Some(n) = [k.wrapping_sub(1), k + 1]
                .into_iter()
                .find(|&n| long(n) > 1.5 * long(k))
            {
                k = n;
            }
        }
        let (a, b) = (parts[at].spans[k].a, parts[at].spans[k].b);
        let mid = src.cut(a, b);
        if b - a <= 1e-9 * (src.range[1] - src.range[0]) {
            // No room for another knot.
            better(&mut best, measure(&parts)?);
            return Ok(best.expect("measured"));
        }
        let halves = [src.span(a, mid), src.span(mid, b)];
        let [Some(l), Some(r)] = halves else {
            return Err(FitError::BadCurve);
        };
        parts[at].spans.splice(k..=k, [l, r]);
        parts[at].fit(p).ok_or(FitError::BadCurve)?;
    }
}

/// The parts between the kept corners, each with its fewest knots.
fn first_parts(src: &Source, cvs: &[f64], closed: bool, o: Options) -> Option<Vec<Part>> {
    let (degree, knots) = src.curve.degree_and_knots();
    let (t0, t1) = src.curve.domain();
    let ([start, d0], [end, d1]) = (
        src.curve.point_and_tangent(t0),
        src.curve.point_and_tangent(t1),
    );
    let smooth = match (unit(d0), unit(d1)) {
        (Some(a), Some(b)) => closed && dot(a, b).clamp(-1.0, 1.0).dacos() <= o.angle,
        _ => false,
    };
    // Over arc length the derivative of the curve is its unit tangent.
    let seam = [d0, d1].map(|d| match &src.table {
        _ if !smooth => None,
        Some(_) => unit(d),
        None => Some(d),
    });
    let mut corners: Vec<(f64, V3)> = kinks(degree + 1, knots, cvs, o.angle)
        .into_iter()
        .map(|k| {
            let w = cvs[4 * k + 3];
            let q = [cvs[4 * k] / w, cvs[4 * k + 1] / w, cvs[4 * k + 2] / w];
            let at = match &src.table {
                Some(t) => t.length_at_knot(knots[k])?,
                None => knots[k],
            };
            Some((at, q))
        })
        .collect::<Option<_>>()?;
    if 1 + o.degree * (corners.len() + 1) > o.max_points {
        corners.clear();
    }
    let mut cuts = vec![(src.range[0], start)];
    cuts.append(&mut corners);
    cuts.push((src.range[1], end));
    let last = cuts.len() - 2;
    cuts.windows(2)
        .enumerate()
        .map(|(i, w)| {
            let keep = [seam[0].filter(|_| i == 0), seam[1].filter(|_| i == last)];
            // A closed curve without corners: see `least_points`.
            let spans = if closed && last == 0 { 3 } else { 1 };
            src.part([w[0].0, w[1].0], spans, [w[0].1, w[1].1], keep, o.degree)
        })
        .collect()
}
