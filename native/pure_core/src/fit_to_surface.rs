// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCurveToSurface: a curve adjusted so that it lies on a surface within a tolerance, its
//! degree kept.
//!
//! [`free`] pulls every point of the curve to the nearest point of the surface. The result
//! has the degree, the weights and the corners of the curve; where its control points are too
//! few to follow the surface, knots are added until every measured point is as close to the
//! pulled curve as the tolerance says, and so to the surface. Onto a plane that takes none.
//!
//! [`rigid`] only moves and turns the curve as a whole, so its shape, knots and weights stay.
//! It starts from the least squares of the distances and, where that is not close enough,
//! goes on towards the smallest largest distance.
//!
//! Both measure at points inside every knot span and refuse what stays further off than the
//! tolerance. Of a trimmed surface only the part inside its border loops counts. OURS: a curve that reaches past a border of the surface is not pulled onto the
//! border but refused. A curve that lies on the surface but for rounding is left as it is, and
//! so is one within the tolerance that could not be brought closer.
use crate::detmath::DetMath;
use crate::mapped_fit::{apart, Net, Shape, MOST_ALONG};
use crate::nearest::{
    surface_gauss_newton_with, surface_seed_axis, ClosestSurface, MAX_SURFACE_SEEDS,
    SURFACE_TOP_SEEDS,
};
use crate::nurbs_record::SurfaceRecord;
use crate::surface_offset::{domain, evaluate, normal_at, point_at, surface_is_valid};
use std::collections::BTreeMap;

type P3 = [f64; 3];

/// Points measured inside each knot span of a result.
const MEASURED: usize = 13;

/// Why a curve was not fitted.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The curve, the surface or the tolerance has no usable numbers.
    Invalid,
    /// The curve reaches this far past a border of the surface.
    Beyond(f64),
    /// The tolerance was not met; the closest the curve came is this far off.
    Unmet(f64),
    /// The fit would need too many control points.
    TooFine,
}

/// A curve on the surface.
#[derive(Clone, Debug, PartialEq)]
pub struct Fitted {
    pub net: Net,
    /// The largest distance measured from it to the surface.
    pub deviation: f64,
    /// The largest distance a point of the curve moved.
    pub moved: f64,
    /// It lay on the surface already and is unchanged.
    pub already: bool,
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

/// The point of a surface nearest to another point.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Foot {
    pub(crate) point: P3,
    pub(crate) distance: f64,
    /// Where it is in the surface's parameters, before the border loops count.
    pub(crate) uv: [f64; 2],
    /// The unit normal there, zero where there is none.
    pub(crate) normal: P3,
    /// How far the other point lies past a border of the surface, along the surface.
    pub(crate) past: f64,
}

/// One border curve of a trimmed surface in its parameters, with points along it.
struct Trim {
    curve: Net,
    /// Where on the curve, where in the parameters, and where on the surface.
    points: Vec<(f64, [f64; 2], P3)>,
}

/// A surface that can be asked for its nearest points.
pub struct Surface {
    pub(crate) srf: SurfaceRecord,
    pub(crate) domain: [(f64, f64); 2],
    seeds: Vec<(f64, f64, P3)>,
    /// The closed border loops of a trimmed surface; none, and all of it counts.
    loops: Vec<Vec<Trim>>,
    /// Is the low, the high side of each direction a border? A seam and a pole are none.
    border: [[bool; 2]; 2],
    /// Are the two sides of a direction the same?
    pub(crate) seam: [bool; 2],
    /// Is that side one point?
    pole: [[bool; 2]; 2],
}

impl Surface {
    pub fn new(net: &Net) -> Option<Self> {
        Shape::new(net)?;
        let srf = SurfaceRecord {
            rational: true,
            order: net.order,
            count: net.count,
            knots: net.knots.clone(),
            cvs: net.cvs.clone(),
        };
        if net.order[1] < 2 || !surface_is_valid(&srf) {
            return None;
        }
        let domain = [domain(&srf, 0), domain(&srf, 1)];
        let axes = [0, 1].map(|d| surface_seed_axis(&srf.knots[d], domain[d].0, domain[d].1));
        if axes[0].len().checked_mul(axes[1].len())? > MAX_SURFACE_SEEDS {
            return None;
        }
        let mut seeds = Vec::with_capacity(axes[0].len() * axes[1].len());
        for &u in &axes[0] {
            for &v in &axes[1] {
                let p = point_at(&srf, u, v).ok()?;
                p.iter().all(|x| x.is_finite()).then_some(())?;
                seeds.push((u, v, p));
            }
        }
        let size = seeds
            .iter()
            .fold(0.0f64, |m, s| m.max(apart(s.2, seeds[0].2)));
        let same = |a: P3, b: P3| apart(a, b) <= 1e-9 * size;
        let border = [0, 1].map(|d| {
            let side = |t: f64| -> Option<Vec<P3>> {
                let at = |s: &f64| match d {
                    0 => point_at(&srf, t, *s).ok(),
                    _ => point_at(&srf, *s, t).ok(),
                };
                axes[1 - d].iter().map(at).collect()
            };
            let (low, high) = (side(domain[d].0)?, side(domain[d].1)?);
            let seam = low.iter().zip(&high).all(|(a, b)| same(*a, *b));
            let pole = |s: &[P3]| s.iter().all(|p| same(*p, s[0]));
            let poles = [pole(&low), pole(&high)];
            Some((poles, seam))
        });
        let [(bare0, seam0), (bare1, seam1)] = [border[0]?, border[1]?];
        let (bare, seam) = ([bare0, bare1], [seam0, seam1]);
        Some(Self {
            border: [0, 1].map(|d| bare[d].map(|p| !seam[d] && !p)),
            seam,
            pole: bare,
            loops: Vec::new(),
            srf,
            domain,
            seeds,
        })
    }

    /// The part of the surface inside these loops: curves in its parameters (x and y), end to
    /// end.
    pub fn trimmed(mut self, loops: &[Vec<Net>]) -> Option<Self> {
        for ring in loops {
            let mut made = Vec::new();
            for curve in ring {
                let shape = Shape::new(curve)?;
                // Straight pieces need no points between.
                let straight = curve.order[0] == 2;
                let axis = &shape.axes[0];
                let mut ends: Vec<f64> = axis.spans().into_iter().map(|j| axis.knots[j]).collect();
                ends.push(axis.knots[axis.count()]);
                let each = if straight { 16 } else { 256 };
                let mut points = Vec::new();
                for w in ends.windows(2) {
                    for i in 0..each {
                        points.push(w[0] + (w[1] - w[0]) * f64::from(i) / f64::from(each));
                    }
                }
                points.extend(ends.last());
                let at = |t: f64| {
                    let (uv, p) = self.on_trim(&shape, t)?;
                    Some((t, uv, p))
                };
                let points = points.into_iter().map(at).collect::<Option<Vec<_>>>()?;
                made.push(Trim {
                    curve: curve.clone(),
                    points,
                });
            }
            self.loops.push(made);
        }
        Some(self)
    }

    fn on_trim(&self, curve: &Shape<'_>, t: f64) -> Option<([f64; 2], P3)> {
        let p = curve.point([t, 0.5]);
        let [du, dv] = self.domain;
        let (u, v) = (p[0].clamp(du.0, du.1), p[1].clamp(dv.0, dv.1));
        Some(([u, v], point_at(&self.srf, u, v).ok()?))
    }

    /// The parameters the border loops reach, or the whole domain.
    pub(crate) fn reach(&self) -> [(f64, f64); 2] {
        let all = || self.loops.iter().flatten().flat_map(|t| &t.points);
        if self.loops.is_empty() {
            return self.domain;
        }
        [0, 1].map(|d| {
            all().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                (a.min(p.1[d]), b.max(p.1[d]))
            })
        })
    }

    /// Is that place inside the loops? An odd number of them goes around it.
    pub(crate) fn inside(&self, [u, v]: [f64; 2]) -> bool {
        let mut crossings = 0;
        for trim in self.loops.iter().flatten() {
            for w in trim.points.windows(2) {
                let (p, q) = (w[0].1, w[1].1);
                if (p[1] > v) != (q[1] > v) {
                    let s = (v - p[1]) / (q[1] - p[1]);
                    crossings += usize::from(p[0] + s * (q[0] - p[0]) > u);
                }
            }
        }
        self.loops.is_empty() || crossings % 2 == 1
    }

    /// The point of the border loops nearest to another point.
    fn border_point(&self, q: P3) -> Option<P3> {
        let all = self.loops.iter().flatten().flat_map(|trim| {
            let n = trim.points.len();
            (0..n).map(move |i| (trim, i))
        });
        let near = |x: &(&Trim, usize)| apart(x.0.points[x.1].2, q);
        let (trim, i) = all.min_by(|a, b| near(a).total_cmp(&near(b)))?;
        let shape = Shape::new(&trim.curve)?;
        let last = trim.points.len() - 1;
        let (mut a, mut b) = (
            trim.points[i.saturating_sub(1)].0,
            trim.points[(i + 1).min(last)].0,
        );
        let mut best = trim.points[i].2;
        for _ in 0..60 {
            let (l, r) = (a + (b - a) / 3.0, b - (b - a) / 3.0);
            let (x, y) = (self.on_trim(&shape, l)?.1, self.on_trim(&shape, r)?.1);
            if apart(x, q) < apart(y, q) {
                b = r;
            } else {
                a = l;
            }
            for p in [x, y] {
                if apart(p, q) < apart(best, q) {
                    best = p;
                }
            }
        }
        Some(best)
    }

    /// The search of [`surface_gauss_newton_with`] slows down where the other point is about
    /// as far off as the surface is round, as near the axis of a cylinder. From what it found,
    /// Newton's method with the second derivatives goes on.
    fn closer(&self, q: P3, mut found: ClosestSurface) -> Option<ClosestSurface> {
        let [du, dv] = self.domain;
        for _ in 0..20 {
            let [p, su, sv, suu, suv, svv] = evaluate(&self.srf, found.u, found.v, 2, 0).ok()?;
            let r = sub(p, q);
            let (gu, gv) = (dot(r, su), dot(r, sv));
            let (a, b, c) = (
                dot(su, su) + dot(r, suu),
                dot(su, sv) + dot(r, suv),
                dot(sv, sv) + dot(r, svv),
            );
            // At a border only along it.
            let held =
                |x: f64, d: (f64, f64), g: f64| (x <= d.0 && g > 0.0) || (x >= d.1 && g < 0.0);
            let det = a * c - b * b;
            let (x, y) = match (held(found.u, du, gu), held(found.v, dv, gv)) {
                (false, false) if a > 0.0 && det > 1e-12 * a * c => {
                    ((b * gv - c * gu) / det, (b * gu - a * gv) / det)
                }
                (true, false) if c > 0.0 => (0.0, -gv / c),
                (false, true) if a > 0.0 => (-gu / a, 0.0),
                _ => break,
            };
            let u = (found.u + x).clamp(du.0, du.1);
            let v = (found.v + y).clamp(dv.0, dv.1);
            let point = point_at(&self.srf, u, v).ok()?;
            let distance = apart(point, q);
            if distance.is_nan() || distance > found.distance * (1.0 + 1e-15) {
                break;
            }
            let step = apart(point, found.point);
            found = ClosestSurface {
                u,
                v,
                point,
                distance,
                ..found
            };
            if step <= 1e-15 * (1.0 + distance) {
                break;
            }
        }
        Some(found)
    }

    /// The nearest point that is found from a start.
    fn start(&self, q: P3, u: f64, v: f64) -> Option<ClosestSurface> {
        let [du, dv] = self.domain;
        let mut eval = |u, v| point_at(&self.srf, u, v).map_err(|_| -1);
        let found = surface_gauss_newton_with(&mut eval, q, u, v, du, dv, false, false).ok()?;
        self.closer(q, found)
            .filter(|found| found.distance.is_finite())
    }

    /// A pole is one point for every parameter along its side, so a search that came to it
    /// stays there. The place beside it in the direction of the other point, if there is one.
    fn off_pole(&self, d: usize, low: bool, q: P3) -> Option<[f64; 2]> {
        let (lo, hi) = self.domain[d];
        let x = if low { lo } else { hi };
        let at = |t: f64, x: f64| if d == 0 { [x, t] } else { [t, x] };
        // How far along the surface, and how well that way leads to the other point.
        let way = |t: f64| -> Option<(f64, f64)> {
            let [u, v] = at(t, x);
            let rows = evaluate(&self.srf, u, v, 1, 0).ok()?;
            let (off, along) = (sub(q, rows[0]), rows[1 + d]);
            let long = dot(along, along).sqrt();
            let step = dot(off, along) / long * if low { 1.0 } else { -1.0 };
            step.is_finite().then_some((step, step / long))
        };
        let (a, b) = self.domain[1 - d];
        let many = 64;
        let t = |i: usize| a + (b - a) * i as f64 / many as f64;
        let best = (0..=many)
            .filter_map(|i| Some((way(t(i))?.0, i)))
            .max_by(|a, b| a.0.total_cmp(&b.0))?
            .1;
        let (mut from, mut to) = (t(best.saturating_sub(1)), t((best + 1).min(many)));
        for _ in 0..40 {
            let (l, r) = (from + (to - from) / 3.0, to - (to - from) / 3.0);
            if way(l)?.0 < way(r)?.0 {
                from = l;
            } else {
                to = r;
            }
        }
        let t = 0.5 * (from + to);
        let (step, far) = way(t)?;
        let far = far.min(0.5 * (hi - lo));
        (step > 0.0).then(|| at(t, if low { lo + far } else { hi - far }))
    }

    pub(crate) fn foot(&self, q: P3) -> Option<Foot> {
        let mut near: Vec<(f64, usize)> = self
            .seeds
            .iter()
            .enumerate()
            .map(|(i, s)| (apart(s.2, q), i))
            .collect();
        let most = SURFACE_TOP_SEEDS.min(near.len());
        if most < near.len() {
            near.select_nth_unstable_by(most, |a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        }
        near.truncate(most);
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut best: Option<ClosestSurface> = None;
        for (_, i) in near {
            let (u, v, _) = self.seeds[i];
            let found = self.start(q, u, v)?;
            if best.is_none_or(|b| found.distance < b.distance) {
                best = Some(found);
            }
        }
        let mut foot = self.foot_from(q, best?)?;
        if !self.inside(foot.uv) {
            let on = foot.point;
            foot.point = self.border_point(on)?;
            foot.distance = apart(foot.point, q);
            foot.past += apart(foot.point, on);
        }
        Some(foot)
    }

    /// The point nearest to `q`, inside the border loops, and its distance.
    pub fn nearest(&self, q: P3) -> Option<(P3, f64)> {
        self.foot(q).map(|f| (f.point, f.distance))
    }

    /// The nearest point close to the parameters `uv`. The border loops do not count.
    pub(crate) fn foot_near(&self, q: P3, [u, v]: [f64; 2]) -> Option<Foot> {
        self.foot_from(q, self.start(q, u, v)?)
    }

    /// How far outside the border loops a point of the surface is.
    pub(crate) fn outside(&self, uv: [f64; 2], point: P3) -> Option<f64> {
        if self.inside(uv) {
            return Some(0.0);
        }
        Some(apart(self.border_point(point)?, point))
    }

    fn foot_from(&self, q: P3, mut best: ClosestSurface) -> Option<Foot> {
        // A search stops at a pole and at a seam: it goes on beside the one, and from the
        // other side of the other.
        for _ in 0..4 {
            let mut next = None;
            for d in 0..2 {
                let x = [best.u, best.v][d];
                let (lo, hi) = self.domain[d];
                let (low, high) = (x == lo, x == hi);
                if (self.pole[d][0] && low) || (self.pole[d][1] && high) {
                    next = self.off_pole(d, low, q);
                    break;
                }
                if self.seam[d] && (low || high) {
                    let y = if low { hi } else { lo };
                    next = Some(if d == 0 { [y, best.v] } else { [best.u, y] });
                }
            }
            let Some([u, v]) = next else { break };
            let found = self.start(q, u, v)?;
            if found.distance >= best.distance {
                break;
            }
            best = found;
        }
        let normal = normal_at(&self.srf, best.u, best.v).ok()?;
        let off = sub(q, best.point);
        let at = |d: usize, x: f64| {
            let (lo, hi) = self.domain[d];
            let small = 1e-6 * (hi - lo);
            (self.border[d][0] && x - lo <= small) || (self.border[d][1] && hi - x <= small)
        };
        let past = if at(0, best.u) || at(1, best.v) {
            let up = dot(off, normal);
            let along: P3 = std::array::from_fn(|k| off[k] - up * normal[k]);
            dot(along, along).sqrt()
        } else {
            0.0
        };
        Some(Foot {
            point: best.point,
            distance: best.distance,
            uv: [best.u, best.v],
            normal,
            past,
        })
    }
}

fn place(h: [f64; 4]) -> P3 {
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

/// The parameters a curve is measured at: both ends and `each` inside every knot span.
fn measured_at(curve: &Shape<'_>, each: usize) -> Vec<f64> {
    let axis = &curve.axes[0];
    let (a, b) = (axis.knots[axis.degree], axis.knots[axis.count()]);
    let inside = axis.inside(each).into_iter().map(|x| x.1);
    std::iter::once(a).chain(inside).chain([b]).collect()
}

/// The largest distance measured from a curve to the surface.
fn distance(curve: &Shape<'_>, surface: &Surface) -> Result<f64, Refusal> {
    let mut most = 0.0f64;
    for t in measured_at(curve, MEASURED) {
        let foot = surface.foot(curve.point([t, 0.5]));
        most = most.max(foot.ok_or(Refusal::Invalid)?.distance);
    }
    Ok(most)
}

fn usable(curve: &Net, tolerance: f64) -> Result<Shape<'_>, Refusal> {
    let ok = curve.order[0] >= 2 && curve.order[1] == 1 && tolerance.is_finite() && tolerance > 0.0;
    Shape::new(curve).filter(|_| ok).ok_or(Refusal::Invalid)
}

/// A curve this far off at most is on the surface, but for the rounding of its numbers.
fn rounding(curve: &Net) -> f64 {
    let most = curve.cvs.chunks_exact(4).fold(1.0f64, |m, h| {
        (0..3).fold(m, |m, k| m.max((h[k] / h[3]).abs()))
    });
    1e-10 * most
}

/// `fit`, unless the curve needs none or comes no closer by it.
fn unless_on(
    curve: &Net,
    surface: &Surface,
    tolerance: f64,
    fit: impl FnOnce(&Shape<'_>) -> Result<Fitted, Refusal>,
) -> Result<Fitted, Refusal> {
    let from = usable(curve, tolerance)?;
    let off = distance(&from, surface)?;
    if off <= tolerance.min(rounding(curve)) {
        return Ok(unchanged(curve, off));
    }
    match fit(&from) {
        Ok(f) if f.deviation < off => Ok(f),
        Err(Refusal::Invalid) => Err(Refusal::Invalid),
        _ if off <= tolerance => Ok(unchanged(curve, off)),
        other => other,
    }
}

fn unchanged(curve: &Net, deviation: f64) -> Fitted {
    Fitted {
        net: curve.clone(),
        deviation,
        moved: 0.0,
        already: true,
    }
}

/// The curve pulled to the surface, of the same degree.
pub fn free(curve: &Net, surface: &Surface, tolerance: f64) -> Result<Fitted, Refusal> {
    unless_on(curve, surface, tolerance, |from| {
        pulled(curve, from, surface, tolerance)
    })
}

fn pulled(
    curve: &Net,
    from: &Shape<'_>,
    surface: &Surface,
    tolerance: f64,
) -> Result<Fitted, Refusal> {
    // The pulled curve with the weight of the curve, each parameter asked for once.
    let mut known: BTreeMap<u64, [f64; 4]> = BTreeMap::new();
    let mut pull = |t: f64| -> Result<[f64; 4], Refusal> {
        if let Some(h) = known.get(&t.to_bits()) {
            return Ok(*h);
        }
        let h = from.homogeneous([t, 0.5]);
        let foot = surface.foot(place(h)).ok_or(Refusal::Invalid)?;
        if foot.past > tolerance {
            return Err(Refusal::Beyond(foot.past));
        }
        let [x, y, z] = foot.point;
        let h = [x * h[3], y * h[3], z * h[3], h[3]];
        known.insert(t.to_bits(), h);
        Ok(h)
    };
    for t in measured_at(from, MEASURED) {
        pull(t)?;
    }
    let source = &from.axes[0];
    let shortest = 1e-9 * (source.knots[source.count()] - source.knots[source.degree]);
    let mut axis = source.raised(source.degree);
    let (mut best, mut part) = (f64::INFINITY, 0.5);
    let give_up = |best: f64| match best > tolerance {
        true => Refusal::Unmet(best),
        false => Refusal::TooFine,
    };
    loop {
        let values = axis
            .sites()
            .into_iter()
            .map(|t| Ok(vec![pull(t)?]))
            .collect::<Result<Vec<_>, Refusal>>()?;
        let poles = axis.through(values).ok_or(Refusal::Invalid)?;
        let (mut bad, mut worst) = (Vec::new(), 0.0f64);
        for (span, t) in axis.inside(6) {
            let basis = axis.basis(span, t);
            let on = &poles[span - axis.degree..=span];
            let is = place(std::array::from_fn(|k| {
                basis.iter().zip(on).map(|(b, p)| b * p[0][k]).sum()
            }));
            let away = apart(is, place(pull(t)?));
            if away.is_nan() {
                return Err(Refusal::Invalid);
            }
            if away > part * tolerance {
                worst = worst.max(surface.foot(is).ok_or(Refusal::Invalid)?.distance);
                if bad.last() != Some(&span) {
                    bad.push(span);
                }
            }
        }
        if bad.is_empty() {
            let mut cvs = poles.concat().concat();
            if curve.cvs.chunks_exact(4).all(|h| h[3] == 1.0) {
                cvs.chunks_exact_mut(4).for_each(|h| h[3] = 1.0);
            }
            let inner = axis.knots[1..axis.knots.len() - 1].to_vec();
            let net = Net {
                order: curve.order,
                count: [axis.count(), 1],
                knots: [inner, Vec::new()],
                cvs,
            };
            let made = Shape::new(&net).ok_or(Refusal::Invalid)?;
            let deviation = distance(&made, surface)?;
            if deviation <= tolerance {
                let moved = measured_at(from, MEASURED)
                    .into_iter()
                    .map(|t| apart(from.point([t, 0.5]), made.point([t, 0.5])))
                    .fold(0.0, f64::max);
                return Ok(Fitted {
                    net,
                    deviation,
                    moved,
                    already: false,
                });
            }
            best = best.min(deviation);
            part *= 0.25;
            if part < 1e-3 {
                return Err(give_up(best));
            }
            continue;
        }
        best = best.min(worst);
        for j in bad.into_iter().rev() {
            let (a, b) = (axis.knots[j], axis.knots[j + 1]);
            // Where the pulled curve jumps, no number of knots helps.
            if b - a <= shortest {
                return Err(give_up(best));
            }
            axis.knots.insert(j + 1, 0.5 * (a + b));
        }
        if axis.count() > MOST_ALONG {
            return Err(give_up(best));
        }
    }
}

/// A turn about `center`, as a unit quaternion, then a shift.
#[derive(Clone, Copy, Debug)]
struct Motion {
    center: P3,
    turn: [f64; 4],
    shift: P3,
}

impl Motion {
    fn of(&self, p: P3) -> P3 {
        let [w, x, y, z] = self.turn;
        let (r, axis) = (sub(p, self.center), [x, y, z]);
        let a = cross(axis, r);
        let b = cross(axis, a);
        std::array::from_fn(|k| p[k] + 2.0 * (w * a[k] + b[k]) + self.shift[k])
    }

    /// Followed by a small turn about where the center is now, and a shift.
    fn then(&self, turn: P3, shift: P3) -> Self {
        let angle = dot(turn, turn).sqrt();
        let (s, c) = (0.5 * angle).dsin_cos();
        let k = if angle > 0.0 { s / angle } else { 0.5 };
        let v = turn.map(|x| k * x);
        let (w0, v0) = (self.turn[0], [self.turn[1], self.turn[2], self.turn[3]]);
        let n = cross(v, v0);
        let mut q = [c * w0 - dot(v, v0), 0.0, 0.0, 0.0];
        (0..3).for_each(|i| q[i + 1] = c * v0[i] + w0 * v[i] + n[i]);
        let len = q.iter().map(|x| x * x).sum::<f64>().sqrt();
        Self {
            center: self.center,
            turn: q.map(|x| x / len),
            shift: std::array::from_fn(|i| self.shift[i] + shift[i]),
        }
    }
}

/// The step that brings the points to their feet with the least squares of the distances,
/// each counted with its weight: a turn about `center`, then a shift.
fn step(points: &[P3], feet: &[Foot], weights: &[f64], center: P3, size: f64) -> Option<[P3; 2]> {
    let (mut m, mut b) = ([[0.0f64; 6]; 6], [0.0f64; 6]);
    for ((p, f), w) in points.iter().zip(feet).zip(weights) {
        let (arm, off) = (sub(*p, center), sub(f.point, *p));
        let mut add = |n: P3| {
            let c = cross(arm, n).map(|x| x / size);
            let row = [c[0], c[1], c[2], n[0], n[1], n[2]];
            for i in 0..6 {
                b[i] += w * row[i] * dot(off, n);
                (0..6).for_each(|j| m[i][j] += w * row[i] * row[j]);
            }
        };
        // Along the surface a point is free, but not past a border.
        if f.past > 1e-9 * size || f.normal == [0.0; 3] {
            (0..3).for_each(|k| add(std::array::from_fn(|i| f64::from(u8::from(i == k)))));
        } else {
            add(f.normal);
        }
    }
    // What the distances do not say stays as it is.
    let damp = 1e-9 * (0..6).map(|i| m[i][i]).sum::<f64>();
    (0..6).for_each(|i| m[i][i] += damp);
    for i in 0..6 {
        if m[i][i].is_nan() || m[i][i] <= 0.0 {
            return None;
        }
        for r in i + 1..6 {
            let f = m[r][i] / m[i][i];
            (i..6).for_each(|c| m[r][c] -= f * m[i][c]);
            b[r] -= f * b[i];
        }
    }
    for i in (0..6).rev() {
        let known: f64 = (i + 1..6).map(|c| m[i][c] * b[c]).sum();
        b[i] = (b[i] - known) / m[i][i];
    }
    Some([[b[0] / size, b[1] / size, b[2] / size], [b[3], b[4], b[5]]])
}

/// The curve moved and turned as a whole onto the surface.
pub fn rigid(curve: &Net, surface: &Surface, tolerance: f64) -> Result<Fitted, Refusal> {
    unless_on(curve, surface, tolerance, |from| {
        moved(curve, from, surface, tolerance)
    })
}

fn moved(
    curve: &Net,
    from: &Shape<'_>,
    surface: &Surface,
    tolerance: f64,
) -> Result<Fitted, Refusal> {
    let points: Vec<P3> = measured_at(from, 6)
        .into_iter()
        .map(|t| from.point([t, 0.5]))
        .collect();
    let many = points.len() as f64;
    let center: P3 = std::array::from_fn(|k| points.iter().map(|p| p[k]).sum::<f64>() / many);
    let size = points.iter().fold(0.0f64, |m, p| m.max(apart(*p, center)));
    if size.is_nan() || size <= 0.0 {
        return Err(Refusal::Invalid);
    }
    let look = |m: &Motion| -> Result<(Vec<P3>, Vec<Foot>, f64), Refusal> {
        let at: Vec<P3> = points.iter().map(|p| m.of(*p)).collect();
        let feet: Option<Vec<Foot>> = at.iter().map(|p| surface.foot(*p)).collect();
        let feet = feet.ok_or(Refusal::Invalid)?;
        let most = feet.iter().fold(0.0f64, |m, f| m.max(f.distance));
        Ok((at, feet, most))
    };
    let squares = |feet: &[Foot]| feet.iter().map(|f| f.distance * f.distance).sum::<f64>();
    let mut motion = Motion {
        center,
        turn: [1.0, 0.0, 0.0, 0.0],
        shift: [0.0; 3],
    };
    let (mut at, mut feet, mut most) = look(&motion)?;
    let mut weights = vec![1.0; points.len()];
    let now = |m: &Motion| m.of(center);
    for _ in 0..100 {
        let [turn, shift] =
            step(&at, &feet, &weights, now(&motion), size).ok_or(Refusal::Invalid)?;
        let before = squares(&feet);
        let mut part = 1.0;
        let better = loop {
            let next = motion.then(turn.map(|x| part * x), shift.map(|x| part * x));
            let seen = look(&next)?;
            if squares(&seen.1) < before {
                break Some((next, seen));
            }
            part *= 0.5;
            if part < 1e-3 {
                break None;
            }
        };
        let Some((next, seen)) = better else { break };
        motion = next;
        (at, feet, most) = seen;
        if before - squares(&feet) <= 1e-12 * before {
            break;
        }
    }
    // Points that stay far off count more and more.
    let mut best = (most, motion);
    for _ in 0..200 {
        if best.0 <= 0.5 * tolerance {
            break;
        }
        let total: f64 = weights.iter().zip(&feet).map(|(w, f)| w * f.distance).sum();
        if total.is_nan() || total <= 0.0 {
            break;
        }
        for (w, f) in weights.iter_mut().zip(&feet) {
            *w *= f.distance * many / total;
        }
        let Some([turn, shift]) = step(&at, &feet, &weights, now(&motion), size) else {
            break;
        };
        motion = motion.then(turn, shift);
        (at, feet, most) = look(&motion)?;
        if most < best.0 {
            best = (most, motion);
        }
    }
    let motion = best.1;
    let mut net = curve.clone();
    for h in net.cvs.chunks_exact_mut(4) {
        let p = motion.of([h[0] / h[3], h[1] / h[3], h[2] / h[3]]);
        (0..3).for_each(|k| h[k] = p[k] * h[3]);
    }
    let made = Shape::new(&net).ok_or(Refusal::Invalid)?;
    let deviation = distance(&made, surface)?;
    if deviation > tolerance {
        return Err(Refusal::Unmet(deviation));
    }
    let moved = measured_at(from, MEASURED)
        .into_iter()
        .map(|t| apart(from.point([t, 0.5]), made.point([t, 0.5])))
        .fold(0.0, f64::max);
    Ok(Fitted {
        net,
        deviation,
        moved,
        already: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;

    const H: f64 = std::f64::consts::FRAC_1_SQRT_2;

    fn curve(order: usize, knots: &[f64], points: &[[f64; 4]]) -> Net {
        Net {
            order: [order, 1],
            count: [points.len(), 1],
            knots: [knots.to_vec(), Vec::new()],
            cvs: points
                .iter()
                .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
                .collect(),
        }
    }

    /// z = 3 over [0, 10] x [0, 10].
    fn plane() -> Surface {
        let cvs = [[0., 0.], [0., 10.], [10., 0.], [10., 10.]];
        Surface::new(&Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: cvs.iter().flat_map(|p| [p[0], p[1], 3.0, 1.0]).collect(),
        })
        .unwrap()
    }

    /// A full turn of the profile `(r, z, w)` of degree `order - 1` about the z axis.
    fn turned(order: usize, knots: &[f64], profile: &[[f64; 3]]) -> Surface {
        let ring = [
            (1., 0., 1.),
            (1., 1., H),
            (0., 1., 1.),
            (-1., 1., H),
            (-1., 0., 1.),
            (-1., -1., H),
            (0., -1., 1.),
            (1., -1., H),
            (1., 0., 1.),
        ];
        let cvs = ring.iter().flat_map(|(x, y, a)| {
            profile.iter().flat_map(move |[r, z, b]| {
                let w = a * b;
                [x * r * w, y * r * w, z * w, w]
            })
        });
        Surface::new(&Net {
            order: [3, order],
            count: [9, profile.len()],
            knots: [vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], knots.to_vec()],
            cvs: cvs.collect(),
        })
        .unwrap()
    }

    /// Radius 2 about the z axis, z from 0 to 6.
    fn cylinder() -> Surface {
        turned(2, &[0., 1.], &[[2., 0., 1.], [2., 6., 1.]])
    }

    /// The lower half of a ball of radius 2 about the origin.
    fn sphere() -> Surface {
        let profile = [[0., -2., 1.], [2., -2., H], [2., 0., 1.]];
        turned(3, &[0., 0., 1., 1.], &profile)
    }

    /// Points of a result, by the evaluator of the document's curves.
    fn points(net: &Net) -> Vec<P3> {
        let n = Nurbs::new(net.order[0], &net.knots[0], &net.cvs, true).unwrap();
        let (a, b) = n.domain();
        (0..=1000)
            .map(|i| n.point(a + (b - a) * f64::from(i) / 1000.0))
            .collect()
    }

    fn off_cylinder(net: &Net) -> f64 {
        let off = |p: &P3| ((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs();
        points(net).iter().map(off).fold(0.0, f64::max)
    }

    #[test]
    fn a_curve_just_above_a_plane_lands_on_it_with_its_own_knots_and_degree() {
        let p = [
            [1., 1., 3.01, 1.],
            [2., 4., 3.01, 1.],
            [4., 0., 3.01, 1.],
            [6., 3., 3.01, 1.],
            [8., 2., 3.01, 1.],
        ];
        let c = curve(4, &[0., 0., 0., 2., 5., 5., 5.], &p);
        let f = free(&c, &plane(), 1e-4).unwrap();
        assert_eq!((f.net.order, &f.net.knots), (c.order, &c.knots));
        for (h, q) in f.net.cvs.chunks(4).zip(p) {
            assert!(apart([h[0], h[1], h[2]], [q[0], q[1], 3.0]) < 1e-9, "{h:?}");
            assert_eq!(h[3], 1.0);
        }
        assert!(f.deviation < 1e-9 && (f.moved - 0.01).abs() < 1e-9 && !f.already);
    }

    #[test]
    fn a_circle_over_a_plane_stays_an_exact_circle() {
        let ring = [
            [7., 5., 4., 1.],
            [7., 7., 4., H],
            [5., 7., 4., 1.],
            [3., 7., 4., H],
            [3., 5., 4., 1.],
            [3., 3., 4., H],
            [5., 3., 4., 1.],
            [7., 3., 4., H],
            [7., 5., 4., 1.],
        ];
        let c = curve(3, &[0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], &ring);
        let f = free(&c, &plane(), 1e-3).unwrap();
        assert_eq!(f.net.count, [9, 1]);
        for p in points(&f.net) {
            let r = (p[0] - 5.0).dhypot(p[1] - 5.0);
            assert!((r - 2.0).abs() < 1e-9 && (p[2] - 3.0).abs() < 1e-9, "{p:?}");
        }
    }

    #[test]
    fn a_free_curve_gets_the_knots_the_tolerance_needs_and_no_other_degree() {
        let p = [
            [2.5, 0., 1., 1.],
            [2.5, 2., 2., 1.],
            [0.5, 3., 3., 1.],
            [-1.5, 2., 5., 1.],
        ];
        for order in [2, 3, 4] {
            let knots: Vec<f64> = match order {
                2 => vec![0., 1., 2., 3.],
                3 => vec![0., 0., 1., 2., 2.],
                _ => vec![0., 0., 0., 1., 1., 1.],
            };
            let c = curve(order, &knots, &p);
            let mut before = 4;
            // At 1e-6 a polyline would need more than 2,000 chords.
            let fine = if order == 2 { 1e-3 } else { 1e-6 };
            for tolerance in [1e-2, fine] {
                let f = free(&c, &cylinder(), tolerance).unwrap();
                assert_eq!(f.net.order, [order, 1]);
                let off = off_cylinder(&f.net);
                assert!(off <= tolerance && f.deviation <= tolerance, "{off}");
                assert!(f.net.count[0] > before, "{order} {tolerance}");
                before = f.net.count[0];
                // The ends are the nearest points of the ends.
                let q = points(&f.net);
                assert!(apart(q[0], [2., 0., 1.]) < 1e-8, "{:?}", q[0]);
                assert!(apart(q[1000], [-1.2, 1.6, 5.]) < 1e-8, "{:?}", q[1000]);
            }
        }
    }

    /// Between the knots the result stays by the nearest points of the curve, not just
    /// anywhere on the surface; a polyline keeps its corner where it was.
    #[test]
    fn the_corner_of_a_polyline_stays_at_its_place() {
        let p = [[2.2, 0., 1., 1.], [0., 2.2, 3., 1.], [2.2, 0., 5., 1.]];
        let f = free(&curve(2, &[0., 1., 2.], &p), &cylinder(), 1e-3).unwrap();
        let q = points(&f.net);
        assert!(apart(q[500], [0., 2., 3.]) < 1e-8, "{:?}", q[500]);
        for (i, q) in q.iter().enumerate() {
            let t = i as f64 / 500.0;
            let s = 1.0 - (t - 1.0).abs();
            let (x, y) = (2.2 * (1.0 - s), 2.2 * s);
            let r = x.dhypot(y);
            let want = [2.0 * x / r, 2.0 * y / r, 1.0 + 2.0 * t];
            assert!(apart(*q, want) <= 1.1e-3, "{t}: {q:?} {want:?}");
        }
    }

    #[test]
    fn a_rigid_fit_moves_and_turns_the_curve_and_keeps_its_shape() {
        // A quarter circle of the radius of the cylinder, tilted and lifted off it.
        let (s, c) = 0.05f64.dsin_cos();
        let tilt = |x: f64, y: f64, w: f64| [x + 0.1, c * y - 0.05, s * y + 3.0, w];
        let arc = curve(
            3,
            &[0., 0., 1., 1.],
            &[tilt(2., 0., 1.), tilt(2., 2., H), tilt(0., 2., 1.)],
        );
        let f = rigid(&arc, &cylinder(), 1e-7).unwrap();
        assert!(off_cylinder(&f.net) <= 1e-7, "{}", off_cylinder(&f.net));
        assert!(f.moved > 0.05 && f.moved < 0.3, "{}", f.moved);
        assert_eq!((&f.net.knots, f.net.count), (&arc.knots, arc.count));
        let poles = |n: &Net| -> Vec<[f64; 4]> {
            n.cvs
                .chunks(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3], h[3]])
                .collect()
        };
        let (a, b) = (poles(&arc), poles(&f.net));
        for i in 0..3 {
            assert_eq!(a[i][3], b[i][3]);
            for j in 0..i {
                let far = |p: &[[f64; 4]]| {
                    apart([p[i][0], p[i][1], p[i][2]], [p[j][0], p[j][1], p[j][2]])
                };
                assert!((far(&a) - far(&b)).abs() < 1e-12);
            }
        }
    }

    /// `(x, x^2, 4 x^3)` over [-1, 1], scaled: no plane is nearer than the scale, and only the
    /// plane of the smallest largest distance is that near.
    #[test]
    fn a_rigid_fit_finds_the_smallest_largest_distance_or_refuses() {
        let e = 0.01;
        let third = 1.0 / 3.0;
        // The control points of x, x^2 and x^3 on [-1, 1].
        let p = [
            [4., 6., 5. - 4. * e, 1.],
            [5. - third, 5. - third, 5. + 4. * e, 1.],
            [5. + third, 5. - third, 5. - 4. * e, 1.],
            [6., 6., 5. + 4. * e, 1.],
        ];
        let c = curve(4, &[0., 0., 0., 1., 1., 1.], &p);
        match rigid(&c, &plane(), 0.5 * e) {
            Err(Refusal::Unmet(off)) => assert!(off > 0.99 * e && off < 1.03 * e, "{off}"),
            other => panic!("{other:?}"),
        }
        let f = rigid(&c, &plane(), 1.05 * e).unwrap();
        assert!(f.deviation > 0.9 * e && f.deviation <= 1.05 * e);
        // Free, it lies on the plane itself.
        assert!(free(&c, &plane(), 1e-6).unwrap().deviation < 1e-9);
    }

    #[test]
    fn a_curve_past_a_border_is_refused_with_how_far() {
        let over = |x: f64| curve(2, &[0., 1.], &[[5., 5., 4., 1.], [x, 5., 4., 1.]]);
        match free(&over(12.0), &plane(), 1e-3) {
            Err(Refusal::Beyond(by)) => assert!(by > 1e-3 && by <= 2.0 + 1e-9, "{by}"),
            other => panic!("{other:?}"),
        }
        assert!(free(&over(10.0), &plane(), 1e-3).is_ok());
        // Around the corner of a surface that closes on itself there is none.
        let p = [[2., 2.], [-2., 2.], [-2., -2.], [2., -2.], [2., 2.]];
        let tube = Surface::new(&Net {
            order: [2, 2],
            count: [5, 2],
            knots: [vec![0., 1., 2., 3., 4.], vec![0., 1.]],
            cvs: p
                .iter()
                .flat_map(|p| [p[0], p[1], 0.0, 1.0, p[0], p[1], 9.0, 1.0])
                .collect(),
        })
        .unwrap();
        let round = curve(2, &[0., 1.], &[[4., 1., 1., 1.], [1., 4., 3., 1.]]);
        assert!(free(&round, &tube, 1e-2).is_ok());
        // Within the tolerance it is no matter.
        let f = free(&over(10.0005), &plane(), 1e-3).unwrap();
        assert!(points(&f.net)[1000][0] <= 10.0 + 1e-3);
    }

    /// Of a trimmed surface only the part inside its loops counts: a disc with a hole.
    #[test]
    fn the_loops_of_a_trimmed_surface_are_its_borders() {
        // Circles in the parameters, which are a tenth of the lengths.
        let ring = |r: f64| {
            let around = [
                (1., 0., 1.),
                (1., 1., H),
                (0., 1., 1.),
                (-1., 1., H),
                (-1., 0., 1.),
                (-1., -1., H),
                (0., -1., 1.),
                (1., -1., H),
                (1., 0., 1.),
            ];
            let p = around.map(|(x, y, w)| [0.5 + r * x, 0.5 + r * y, 0.0, w]);
            vec![curve(3, &[0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], &p)]
        };
        let disc = || plane().trimmed(&[ring(0.4), ring(0.1)]).unwrap();
        let line = |a: [f64; 2], b: [f64; 2]| {
            curve(2, &[0., 1.], &[[a[0], a[1], 4., 1.], [b[0], b[1], 4., 1.]])
        };
        let f = free(&line([2., 4.], [5., 7.]), &disc(), 1e-3).unwrap();
        assert!(points(&f.net).iter().all(|p| (p[2] - 3.0).abs() < 1e-9));
        // Out of the disc by 0.5, and through the middle of the hole.
        for (c, far) in [
            (line([5., 7.], [5., 9.5]), 0.5),
            (line([2., 5.], [8., 5.]), 1.0),
        ] {
            match free(&c, &disc(), 1e-3) {
                Err(Refusal::Beyond(by)) => assert!(by > 1e-3 && by < far + 1e-6, "{by}"),
                other => panic!("{other:?}"),
            }
            assert!(free(&c, &plane(), 1e-3).is_ok());
        }
        // Loops along the sides of the whole surface change nothing.
        let square = [[0., 0.], [1., 0.], [1., 1.], [0., 1.], [0., 0.]];
        let sides = curve(
            2,
            &[0., 1., 2., 3., 4.],
            &square.map(|p| [p[0], p[1], 0.0, 1.0]),
        );
        let whole = plane().trimmed(&[vec![sides]]).unwrap();
        assert!(free(&line([1., 1.], [10., 9.]), &whole, 1e-3).is_ok());
        assert!(matches!(
            free(&line([4., 4.], [4., 12.]), &whole, 1e-3),
            Err(Refusal::Beyond(_))
        ));
        let foot = disc().foot([5., 9.5, 4.]).unwrap();
        assert!(apart(foot.point, [5., 9., 3.]) < 1e-7 && (foot.past - 0.5).abs() < 1e-7);
        // The loops are round between their knots.
        assert_eq!(disc().foot([7.7, 7.7, 4.]).unwrap().past, 0.0);
        let hole = disc().foot([5.6, 5.6, 4.]).unwrap();
        assert!((hole.past - (1.0 - 0.6 / H)).abs() < 1e-7, "{hole:?}");
        // Whole, it moves back into the disc.
        let f = rigid(&line([5., 7.], [5., 9.02]), &disc(), 1e-3).unwrap();
        let p = points(&f.net);
        assert!(p[1000][1] <= 9.0 + 1e-3, "{:?}", p[1000]);
        assert!((apart(p[0], p[1000]) - 2.02).abs() < 1e-9);
    }

    /// The seam of a cylinder and the poles of a sphere are no borders.
    #[test]
    fn seams_and_poles_do_not_stop_a_curve() {
        let across = curve(2, &[0., 1.], &[[2.5, -1., 2., 1.], [2.5, 1., 3., 1.]]);
        let f = free(&across, &cylinder(), 1e-4).unwrap();
        assert!(off_cylinder(&f.net) <= 1e-4);
        // Over the lower pole, a little aside of it.
        let under = curve(2, &[0., 1.], &[[-1., 0.01, -2.5, 1.], [1., 0.01, -2.5, 1.]]);
        let f = free(&under, &sphere(), 1e-3).unwrap();
        for p in points(&f.net) {
            assert!((dot(p, p).sqrt() - 2.0).abs() <= 1e-3, "{p:?}");
        }
    }

    /// Across the axis the nearest point jumps to the other side.
    #[test]
    fn a_tolerance_that_cannot_be_met_is_refused_with_what_was_reached() {
        let across = curve(2, &[0., 1.], &[[-1., 0.3, 2., 1.], [1., 0.0, 2., 1.]]);
        assert!(free(&across, &cylinder(), 1e-3).is_ok());
        let through = curve(2, &[0., 1.], &[[-1., 0., 2., 1.], [1., 0., 2., 1.]]);
        match free(&through, &cylinder(), 1e-3) {
            Err(Refusal::Unmet(off)) => assert!(off > 1e-3 && off <= 2.0, "{off}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_curve_on_the_surface_already_is_left_alone() {
        let on = curve(2, &[0., 1.], &[[1., 1., 3., 1.], [8., 2., 3., 1.]]);
        let near = curve(2, &[0., 1.], &[[1., 1., 3.0005, 1.], [8., 2., 3., 1.]]);
        for fit in [free, rigid] {
            let f = fit(&on, &plane(), 1e-3).unwrap();
            assert!(f.already && f.net == on && f.moved == 0.0 && f.deviation < 1e-12);
            // Within the tolerance it still comes as close as it can.
            for tolerance in [1e-3, 1e-4] {
                let f = fit(&near, &plane(), tolerance).unwrap();
                assert!(!f.already && f.deviation < 1e-9, "{f:?}");
            }
        }
        // Rounding is no distance.
        let on = curve(2, &[0., 1.], &[[1., 1., 3.0 + 1e-11, 1.], [8., 2., 3., 1.]]);
        assert!(free(&on, &plane(), 1e-3).unwrap().already);
        // What cannot be fitted but is close enough stays: across the axis of the cylinder the
        // nearest point jumps, and every point of this line is 2 off at most.
        let through = curve(2, &[0., 1.], &[[-1., 0., 2., 1.], [1., 0., 2., 1.]]);
        let f = free(&through, &cylinder(), 2.5).unwrap();
        assert!(f.already && f.net == through, "{f:?}");
    }

    /// Beside a pole, across a seam and near an axis the nearest point is the right one.
    #[test]
    fn the_nearest_points_of_round_surfaces_are_exact() {
        let (ball, tube) = (sphere(), cylinder());
        for i in 0..=400 {
            let x = -1.0 + f64::from(i) / 200.0;
            for y in [-0.01, 0.01] {
                let q = [x, y, -2.5];
                let long = dot(q, q).sqrt();
                let foot = ball.foot(q).unwrap();
                let off = apart(foot.point, q.map(|c| 2.0 * c / long));
                assert!(off < 1e-7 && foot.past == 0.0, "{q:?}: {foot:?}");
                let q = [x, y, 2.5];
                let long = x.dhypot(y);
                let foot = tube.foot(q).unwrap();
                let off = apart(foot.point, [2.0 * x / long, 2.0 * y / long, 2.5]);
                assert!(off < 1e-6 && foot.past == 0.0, "{q:?}: {foot:?}");
            }
        }
    }

    #[test]
    fn unusable_numbers_are_refused() {
        let c = curve(2, &[0., 1.], &[[1., 1., 4., 1.], [8., 2., 4., 1.]]);
        for fit in [free, rigid] {
            for tolerance in [0.0, -1.0, f64::NAN, f64::INFINITY] {
                assert_eq!(fit(&c, &plane(), tolerance), Err(Refusal::Invalid));
            }
            let mut bad = c.clone();
            bad.cvs[3] = 0.0;
            assert_eq!(fit(&bad, &plane(), 1e-3), Err(Refusal::Invalid));
        }
        assert!(Surface::new(&c).is_none());
    }
}
