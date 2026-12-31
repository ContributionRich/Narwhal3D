// SPDX-License-Identifier: GPL-3.0-or-later
//! DevLoft: a developable surface between two open rails.
//!
//! A ruled surface is developable where the tangents of both rails and the ruling between
//! them lie in one plane: the surface then has one tangent plane along the whole ruling and
//! no Gaussian curvature. The rulings are found from that condition; which point of one rail
//! belongs to which point of the other is not a choice.
//!
//! Two results, told apart by [`DevLoft::exact`]:
//! - points at the same share of both domains belong together (planes, cylinders, cones and
//!   other rails of one shape): both rails are kept exactly, and so is the surface;
//! - they do not: the pairing is traced from end to end. The first rail is kept exactly, the
//!   second is refitted to run along the rulings, within the tolerance. The largest distance
//!   and the largest angle between the tangent planes at the two ends of a ruling are measured.
//!
//! OURS: a ruling has to join the rails at both ends, so rails whose ends allow none are
//! refused instead of being cut back.
use crate::curve_offset::Nc;
use crate::fit::basis;
use crate::nearest::Nurbs;
use crate::nurbs_trim::reversed;
use crate::offset_loose::greville_abscissae;
use crate::ribbon::same_knots;
use crate::single_span::insert_knot_once;
use crate::surface::should_reverse;

type P3 = [f64; 3];

/// Sine of the angle between the tangent planes that counts as none.
const EXACT: f64 = 1e-9;
/// The same for a fitted surface, and for the rulings at the ends of the rails.
pub const TWIST: f64 = 1e-3;
const END: f64 = 1e-6;
/// Samples in each knot span.
const SAMPLES: usize = 16;
/// Steps of the trace.
const STEPS: usize = 800;
/// The most control points along the rails.
const MOST: usize = 400;

/// Why there is no surface.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The rail (0 or 1) is closed.
    Closed(usize),
    /// The rail (0 or 1) is not a curve this can work on.
    BadRail(usize),
    /// The rails touch, so a ruling would have no length.
    Touch,
    /// No developable surface joins the rails at their start (0) or end (1).
    End(usize),
    /// The rulings that keep the surface developable do not run from end to end.
    None,
    /// The rulings cross each other between the rails.
    Crossing,
    /// The second rail could not be followed within the tolerance.
    Unreachable,
}

/// The surface: `count` by 2 control points, the first rail at v = 0.
#[derive(Clone, Debug)]
pub struct DevLoft {
    pub degree: usize,
    /// openNURBS knots along the rails.
    pub knots: Vec<f64>,
    /// Homogeneous, the two rails' points next to each other.
    pub cvs: Vec<f64>,
    pub rational: bool,
    pub exact: bool,
    /// The largest distance of the surface's second edge from the second rail.
    pub deviation: f64,
    /// Sine of the largest angle between the tangent planes at the two ends of a ruling.
    pub twist: f64,
    pub reversed: bool,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// Sine of the angle between the tangent planes at the two ends of the ruling from `a` to
/// `b` (points and tangents of the rails). Refused where the surface would fold back.
fn twist(a: [P3; 2], b: [P3; 2], touch: f64) -> Result<f64, Refusal> {
    let r = sub(b[0], a[0]);
    if length(r) <= touch {
        return Err(Refusal::Touch);
    }
    let (n, m) = (cross(a[1], r), cross(b[1], r));
    let size = length(n) * length(m);
    // A rail that runs along its own ruling leaves no surface there.
    let flat = EXACT * length(r) * length(r) * length(a[1]) * length(b[1]);
    if size <= flat || dot(n, m) <= 0.0 {
        return Err(Refusal::Crossing);
    }
    Ok(length(cross(n, m)) / size)
}

fn view<'a>(degree: usize, knots: &'a [f64], cvs: &'a [f64]) -> Option<Nurbs<'a>> {
    Nurbs::new(degree + 1, knots, cvs, true)
}

/// Parameters inside every knot span, never on a knot, where a rail may have a corner.
fn inside(knots: &[f64], each: usize) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    for w in knots.windows(2).filter(|w| w[1] > w[0]) {
        for i in 0..each {
            let s = (i as f64 + 0.5) / each as f64;
            out.push([w[0] + s * (w[1] - w[0]), w[0], w[1]]);
        }
    }
    out
}

/// The second rail's parameter for each of the first's.
struct Pairing<'a> {
    a: &'a Nurbs<'a>,
    b: &'a Nurbs<'a>,
    /// `(s, t)` in order.
    table: Vec<[f64; 2]>,
}

impl Pairing<'_> {
    /// From `guess` to the `t` whose ruling from `s` keeps the surface developable: the root
    /// of `r . (A' x B')`, whose derivative by `t` is `r . (A' x B'')`.
    fn solve(a: &Nurbs, b: &Nurbs, s: f64, guess: f64) -> Option<f64> {
        let (t0, t1) = b.domain();
        let [p, da, _] = a.derivatives(s);
        let mut t = guess.clamp(t0, t1);
        for _ in 0..40 {
            let [q, db, ddb] = b.derivatives(t);
            let r = sub(q, p);
            let slope = dot(r, cross(da, ddb));
            // Along a straight part any ruling would do as well, or none.
            if slope.abs() * (t1 - t0) <= 1e-9 * length(r) * length(da) * length(db) {
                return None;
            }
            let step = dot(r, cross(da, db)) / slope;
            let next = (t - step).clamp(t0, t1);
            let moved = (next - t).abs();
            t = next;
            if moved <= 1e-14 * (t1 - t0) {
                return Some(t);
            }
        }
        None
    }

    fn trace<'a>(a: &'a Nurbs<'a>, b: &'a Nurbs<'a>) -> Result<Pairing<'a>, Refusal> {
        let ((s0, s1), (t0, t1)) = (a.domain(), b.domain());
        let span = t1 - t0;
        let mut table = vec![[s0, t0]];
        let mut speed = span / (s1 - s0);
        for i in 1..=STEPS {
            let s = if i == STEPS {
                s1
            } else {
                s0 + (s1 - s0) * i as f64 / STEPS as f64
            };
            let [before, last] = table[table.len() - 1];
            let guess = last + speed * (s - before);
            let t = Self::solve(a, b, s, guess).ok_or(Refusal::None)?;
            // The rulings go forward on both rails, without a jump to other ones.
            if t <= last && i < STEPS || t - last > 0.05 * span {
                return Err(Refusal::None);
            }
            speed = (t - last) / (s - before);
            table.push([s, t]);
        }
        if (table[STEPS][1] - t1).abs() > 1e-6 * span {
            return Err(Refusal::None);
        }
        table[STEPS][1] = t1;
        Ok(Pairing { a, b, table })
    }

    fn at(&self, s: f64) -> Option<f64> {
        let k = self.table.partition_point(|p| p[0] <= s);
        if k == 0 || k == self.table.len() {
            return Some(self.table[k.min(self.table.len() - 1)][1]);
        }
        let ([s0, t0], [s1, t1]) = (self.table[k - 1], self.table[k]);
        if s == s0 {
            return Some(t0);
        }
        Self::solve(self.a, self.b, s, t0 + (t1 - t0) * (s - s0) / (s1 - s0))
    }
}

/// `m x = rhs` by elimination with row exchange.
fn solve(mut m: Vec<Vec<f64>>, mut rhs: Vec<P3>) -> Option<Vec<P3>> {
    let n = m.len();
    for c in 0..n {
        let best = (c..n).max_by(|&i, &j| m[i][c].abs().total_cmp(&m[j][c].abs()))?;
        if m[best][c].abs() < 1e-13 {
            return None;
        }
        m.swap(c, best);
        rhs.swap(c, best);
        for i in c + 1..n {
            let f = m[i][c] / m[c][c];
            if f != 0.0 {
                let (top, low) = m.split_at_mut(i);
                for (x, y) in low[0][c..].iter_mut().zip(&top[c][c..]) {
                    *x -= f * y;
                }
                rhs[i] = std::array::from_fn(|k| rhs[i][k] - f * rhs[c][k]);
            }
        }
    }
    for c in (0..n).rev() {
        let tail = (c + 1..n).fold(rhs[c], |acc, j| {
            std::array::from_fn(|k| acc[k] - m[c][j] * rhs[j][k])
        });
        rhs[c] = tail.map(|x| x / m[c][c]);
    }
    Some(rhs)
}

fn flat(rows: &[[f64; 4]]) -> Vec<f64> {
    rows.iter().flatten().copied().collect()
}

/// The surface between the rails `a` and `b`. With `align` the second rail is turned round
/// when its far end is the nearer one.
pub fn dev_loft(a: &Nc, b: &Nc, align: bool, tolerance: f64) -> Result<DevLoft, Refusal> {
    for (k, c) in [a, b].into_iter().enumerate() {
        view(c.degree, &c.knots, &c.cvs).ok_or(Refusal::BadRail(k))?;
        if c.closed() || length(sub(c.start(), c.end())) <= tolerance {
            return Err(Refusal::Closed(k));
        }
    }
    let mut b = b.clone();
    let turn = align && should_reverse(&[a.start(), a.end()], &[b.start(), b.end()], false);
    if turn {
        (b.knots, b.cvs) = reversed(&b.knots, &b.cvs);
    }
    let rational = a.rational || b.rational;
    let bad = |_| Refusal::BadRail(1);
    let (degree, knots, [ra, rb]) = same_knots(a, &b).map_err(bad)?;
    let (ca, cb) = (flat(&ra), flat(&rb));
    let na = view(degree, &knots, &ca).ok_or(Refusal::BadRail(0))?;
    let nb = view(degree, &knots, &cb).ok_or(Refusal::BadRail(1))?;
    let made = |degree, knots, ra: &[[f64; 4]], rb: &[[f64; 4]]| DevLoft {
        degree,
        knots,
        cvs: ra
            .iter()
            .zip(rb)
            .flat_map(|(p, q)| [*p, *q])
            .flatten()
            .collect(),
        rational,
        exact: true,
        deviation: 0.0,
        twist: 0.0,
        reversed: turn,
    };

    // Equal shares of both domains.
    let mut worst = Ok(0.0f64);
    for [s, ..] in inside(&knots, SAMPLES) {
        match twist(na.point_and_tangent(s), nb.point_and_tangent(s), tolerance) {
            Ok(w) => worst = worst.map(|v| v.max(w)),
            Err(Refusal::Touch) => return Err(Refusal::Touch),
            Err(e) => worst = Err(e),
        }
        if !matches!(worst, Ok(w) if w <= EXACT) {
            break;
        }
    }
    if let Ok(w) = worst {
        if w <= EXACT {
            let mut out = made(degree, knots.clone(), &ra, &rb);
            out.twist = w;
            return Ok(out);
        }
    }

    // The rulings at the ends are given; the ones between follow from them.
    let (s0, s1) = na.domain();
    for (k, s) in [s0, s1].into_iter().enumerate() {
        match twist(na.point_and_tangent(s), nb.point_and_tangent(s), tolerance) {
            Ok(w) if w <= END => {}
            Ok(_) => return Err(Refusal::End(k)),
            Err(e) => return Err(e),
        }
    }
    let pairing = Pairing::trace(&na, &nb)?;
    follow(a, &pairing, tolerance).map(|(degree, knots, ra, rb, deviation, twist)| DevLoft {
        exact: false,
        deviation,
        twist,
        ..made(degree, knots, &ra, &rb)
    })
}

type Followed = (usize, Vec<f64>, Vec<[f64; 4]>, Vec<[f64; 4]>, f64, f64);

/// The first rail as it is, at least cubic, and the second refitted to the same knots so that
/// equal parameters are the ends of a ruling. The weights are the first rail's in both, which
/// keeps the lines between them straight and evenly run.
fn follow(a: &Nc, pairing: &Pairing, tolerance: f64) -> Result<Followed, Refusal> {
    let (s0, s1) = a.domain();
    let cubic = Nc {
        degree: 3,
        rational: false,
        knots: [[s0; 3], [s1; 3]].concat(),
        cvs: (0..4).flat_map(|i| [f64::from(i), 0.0, 0.0, 1.0]).collect(),
        ..a.clone()
    };
    let (degree, knots, [mut ra, _]) = same_knots(a, &cubic).map_err(|_| Refusal::BadRail(0))?;
    let mut full = [&[s0][..], &knots, &[s1]].concat();
    loop {
        let n = ra.len();
        let knots = &full[1..full.len() - 1];
        let ca = flat(&ra);
        let na = view(degree, knots, &ca).ok_or(Refusal::BadRail(0))?;
        let at = greville_abscissae(knots, n, degree).ok_or(Refusal::Unreachable)?;
        let (mut rows, mut rhs) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for g in at {
            let g = g.clamp(s0, s1);
            let row = basis(&full, degree, g, n);
            let w: f64 = row.iter().zip(&ra).map(|(x, p)| x * p[3]).sum();
            let q = pairing.b.point(pairing.at(g).ok_or(Refusal::None)?);
            rows.push(row);
            rhs.push(q.map(|x| x * w));
        }
        let fitted = solve(rows, rhs).ok_or(Refusal::Unreachable)?;
        let rb: Vec<[f64; 4]> = (fitted.iter().zip(&ra))
            .map(|(q, p)| [q[0], q[1], q[2], p[3]])
            .collect();
        let cb = flat(&rb);
        let nb = view(degree, knots, &cb).ok_or(Refusal::Unreachable)?;
        let (mut far, mut most, mut split) = (0.0f64, 0.0f64, Vec::new());
        for [s, lo, hi] in inside(knots, SAMPLES) {
            let b = nb.point_and_tangent(s);
            let on = pairing.b.point(pairing.at(s).ok_or(Refusal::None)?);
            let d = length(sub(b[0], on));
            let w = twist(na.point_and_tangent(s), b, tolerance);
            if d > tolerance || !matches!(w, Ok(w) if w <= TWIST) {
                split.push(0.5 * (lo + hi));
            }
            far = far.max(d);
            most = most.max(w.unwrap_or(1.0));
        }
        if split.is_empty() {
            return Ok((degree, knots.to_vec(), ra, rb, far, most));
        }
        split.dedup();
        if n + split.len() > MOST {
            return Err(Refusal::Unreachable);
        }
        for s in split {
            insert_knot_once(degree, &mut full, &mut ra, s);
        }
    }
}

impl DevLoft {
    /// `count` rulings evenly over the parameters, the first and the last at the rails' ends.
    pub fn rulings(&self, count: usize) -> Vec<[P3; 2]> {
        let row = |k: usize| -> Vec<f64> {
            (self.cvs.chunks_exact(8))
                .flat_map(|p| p[4 * k..4 * k + 4].iter().copied())
                .collect()
        };
        let (a, b) = (row(0), row(1));
        let of = |c| view(self.degree, &self.knots, c);
        let (Some(a), Some(b)) = (of(&a), of(&b)) else {
            return Vec::new();
        };
        let (s0, s1) = a.domain();
        let last = count.saturating_sub(1).max(1) as f64;
        (0..count)
            .map(|i| s0 + (s1 - s0) * (i as f64 / last))
            .map(|s| [a.point(s), b.point(s)])
            .collect()
    }
}
