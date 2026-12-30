// SPDX-License-Identifier: GPL-3.0-or-later
//! The regions that overlapping planar curves enclose, and their outlines (`CurveBoolean`,
//! #1369).
//!
//! 1. The curves are split where they cross each other or themselves (`curvex`'s exact
//!    crossings), where a stretch in which they run together starts or ends, and where an end
//!    lies on another curve. Points within the tolerance of each other are one node.
//! 2. Of pieces that run together one is kept; pieces that enclose nothing are dropped.
//! 3. At each node the pieces are put in the order in which they leave a circle round it.
//!    Going from piece to piece in that order walks round every region with it on the left.
//! 4. An outline is made of the pieces that have a picked region on one side only. Pieces of
//!    one curve that follow each other become one exact sub-curve of it.
//!
//! For closed curves it is also known which of them each region lies in (`PlanarUnion`, #1642):
//! one steps into or out of a curve exactly where one crosses a piece of it.
//!
//! OURS: the whole method. Sampled points decide only which region is where, never the
//! geometry. Pieces that meet only within the tolerance are closed by moving the end control
//! point. Knots are openNURBS's (`order + count - 2` values), control points homogeneous.

use crate::curvex::{curve_curve_hits, Curve as Clamping, NurbsView};
use crate::detmath::DetMath;
use crate::nearest::{search, Nurbs};
use crate::nurbs_trim::{reversed, trimmed};
use std::collections::BTreeSet;
use std::f64::consts::PI;

type P2 = [f64; 2];
type P3 = [f64; 3];

/// Crossings are searched this much finer than the tolerance.
const FINER: f64 = 1e-4;
const DEPTH: usize = 40;
/// Sampled points for every knot span of a piece.
const SAMPLES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Why there are no regions; the number is the curve's place in the input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid(usize),
    /// The curve leaves its own plane by this much.
    NotPlanar(usize, f64),
    /// The curve is this far from the plane of the others.
    OtherPlane(usize, f64),
    /// The curves enclose nothing.
    NoRegion,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn dist(a: P3, b: P3) -> f64 {
    length(sub(a, b))
}

impl Curve {
    fn nurbs(&self) -> Option<Nurbs<'_>> {
        let finite = self.knots.iter().chain(&self.cvs).all(|x| x.is_finite());
        let n = Nurbs::new(self.order, &self.knots, &self.cvs, self.rational)?;
        let (a, b) = n.domain();
        (finite && a < b).then_some(n)
    }

    /// Do its ends meet within `tolerance`?
    pub fn is_closed(&self, tolerance: f64) -> bool {
        self.nurbs().is_some_and(|n| {
            let (a, b) = n.domain();
            dist(n.point(a), n.point(b)) <= tolerance
        })
    }

    fn view(&self) -> NurbsView<'_> {
        NurbsView {
            order: self.order,
            knots: &self.knots,
            cvs: &self.cvs,
            rational: self.rational,
        }
    }

    fn points(&self) -> Vec<P3> {
        let point = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        self.cvs.chunks_exact(4).map(point).collect()
    }

    fn part(&self, a: f64, b: f64) -> Option<Self> {
        let (knots, cvs) = trimmed(self.order, self.rational, &self.knots, &self.cvs, a, b)?;
        // The whole of a curve comes back with its ends as they were.
        let mut c = Clamping {
            order: self.order,
            cv_count: cvs.len() / 4,
            rational: true,
            cvs,
            knots,
        };
        c.clamp_ends();
        Some(Self {
            order: self.order,
            knots: c.knots,
            cvs: c.cvs,
            rational: self.rational,
        })
    }

    fn backwards(&self) -> Self {
        let (knots, cvs) = reversed(&self.knots, &self.cvs);
        Self {
            knots,
            cvs,
            ..self.clone()
        }
    }

    /// The end `k` (0 or 1) put at `p`; the curve is clamped there.
    fn put(&mut self, k: usize, p: P3) {
        let at = k * (self.cvs.len() - 4);
        let w = self.cvs[at + 3];
        (0..3).for_each(|i| self.cvs[at + i] = p[i] * w);
    }

    /// `next` goes on where this clamped curve ends: both as one curve.
    fn followed_by(mut self, next: &Self) -> Self {
        let n = self.cvs.len();
        let (t, scale) = (
            self.knots[self.knots.len() - 1],
            self.cvs[n - 1] / next.cvs[3],
        );
        self.knots.extend(
            next.knots[self.order - 1..]
                .iter()
                .map(|k| t + k - next.knots[0]),
        );
        self.cvs.extend(next.cvs[4..].iter().map(|x| x * scale));
        self
    }

    /// The different knots of the domain.
    fn breaks(&self) -> Vec<f64> {
        let mut k = self.knots[self.order - 2..=self.cvs.len() / 4 - 1].to_vec();
        k.dedup();
        k
    }

    /// Points along the curve, both ends included.
    fn sampled(&self) -> Vec<P3> {
        let n = self.nurbs().expect("checked");
        let k = self.breaks();
        let each = if self.order == 2 { 1 } else { SAMPLES };
        let mut out = vec![n.point(k[0])];
        for w in k.windows(2) {
            out.extend((1..=each).map(|i| n.point(w[0] + (w[1] - w[0]) * i as f64 / each as f64)));
        }
        out
    }
}

/// A plane as its origin and three unit axes.
#[derive(Clone, Copy, Debug)]
struct Frame([P3; 4]);

impl Frame {
    /// The plane of three far points; `None` when all are on a line within `tolerance`.
    fn of(points: &[P3], tolerance: f64) -> Option<Self> {
        let o = *points.first()?;
        let far = |f: &dyn Fn(P3) -> P3| {
            let d = points.iter().map(|p| f(sub(*p, o)));
            d.max_by(|a, b| length(*a).total_cmp(&length(*b)))
                .filter(|d| length(*d) > tolerance)
                .map(|d| d.map(|x| x / length(d)))
        };
        let x = far(&|d| d)?;
        let y = far(&|d| {
            let a = dot(d, x);
            [0, 1, 2].map(|k| d[k] - a * x[k])
        })?;
        let z = [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ];
        // Seen from above, or from the front or the right for an upright plane.
        let most = z.iter().fold(0.0f64, |m, c| m.max(c.abs()));
        let main = z.iter().rev().find(|c| c.abs() > most - 1e-9);
        let s = main.map_or(1.0, |c| c.signum());
        Some(Self([o, x, y.map(|c| s * c), z.map(|c| s * c)]))
    }

    fn away(&self, points: &[P3]) -> f64 {
        let Self([o, _, _, z]) = self;
        points
            .iter()
            .fold(0.0, |m, p| m.max(dot(sub(*p, *o), *z).abs()))
    }

    fn flat(&self, p: P3) -> P2 {
        let Self([o, x, y, _]) = self;
        let d = sub(p, *o);
        [dot(d, *x), dot(d, *y)]
    }
}

/// One input curve between two of its breaks. Half edge `2 * i` runs along piece `i` and
/// `2 * i + 1` against it.
#[derive(Clone, Debug)]
struct Piece {
    curve: usize,
    /// Which of the curve's pieces it is.
    place: usize,
    nodes: [usize; 2],
    points: Vec<P3>,
    /// The curves that run here, this one first; one that runs here twice is here twice.
    on: Vec<usize>,
}

/// A closed outline round some regions.
#[derive(Clone, Debug, PartialEq)]
pub enum Outline {
    /// One of the input curves, all of it and nothing else.
    Input(usize),
    /// The exact sub-curves that follow each other round it.
    Made(Vec<Curve>),
}

/// The arrangement of the input curves.
#[derive(Clone, Debug)]
pub struct Regions {
    frame: Frame,
    curves: Vec<Curve>,
    /// The parameters each curve is split at, both ends included.
    breaks: Vec<Vec<f64>>,
    closed: Vec<bool>,
    /// Does the curve come back to one of its own points before its end?
    crossed: Vec<bool>,
    pieces: Vec<Piece>,
    /// Half edges that leave each node, counterclockwise.
    leaving: Vec<Vec<usize>>,
    /// The region left of each half edge; `None` outside.
    left: Vec<Option<usize>>,
    /// Round each region: its outer boundary, as flat points.
    rims: Vec<Vec<P2>>,
    holes: Vec<Vec<Vec<P2>>>,
}

/// Twice the signed area.
fn area(p: &[P2]) -> f64 {
    let next = p.iter().cycle().skip(1);
    p.iter()
        .zip(next)
        .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
        .sum()
}

fn inside(polygon: &[P2], q: P2) -> bool {
    let next = polygon.iter().cycle().skip(1);
    let crossed = polygon.iter().zip(next).filter(|(a, b)| {
        (a[1] > q[1]) != (b[1] > q[1])
            && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
    });
    crossed.count() % 2 == 1
}

/// A curve between two of its parameters.
struct Part {
    from: f64,
    to: f64,
    curve: Curve,
}

/// Parts of `c` that turn by less than half a turn, so that none crosses itself.
fn simple_parts(c: &Curve, frame: &Frame) -> Vec<Part> {
    let turn = |c: &Curve| {
        let p: Vec<P2> = c.points().iter().map(|p| frame.flat(*p)).collect();
        let d: Vec<P2> = (p.windows(2))
            .map(|w| [w[1][0] - w[0][0], w[1][1] - w[0][1]])
            .filter(|d| d[0] != 0.0 || d[1] != 0.0)
            .collect();
        let between = |a: P2, b: P2| {
            (a[0] * b[1] - a[1] * b[0])
                .datan2(a[0] * b[0] + a[1] * b[1])
                .abs()
        };
        d.windows(2).map(|w| between(w[0], w[1])).sum::<f64>()
    };
    let mut todo: Vec<(f64, f64, usize)> =
        (c.breaks().windows(2)).map(|w| (w[0], w[1], 0)).collect();
    todo.reverse();
    let mut out = Vec::new();
    while let Some((from, to, depth)) = todo.pop() {
        let Some(curve) = c.part(from, to) else {
            continue;
        };
        if turn(&curve) < PI - 1e-6 || depth == 8 {
            out.push(Part { from, to, curve });
        } else {
            let m = 0.5 * (from + to);
            todo.push((m, to, depth + 1));
            todo.push((from, m, depth + 1));
        }
    }
    out
}

/// Where two parts meet: the parameters on both of every crossing and of both ends of a
/// stretch in which they lie on each other. Within one knot span a curve is one piece of an
/// algebraic curve, so such a stretch ends only where one of the parts does.
fn meetings(a: &Part, b: &Part, tolerance: f64, fine: f64) -> Vec<(f64, f64)> {
    let apart = |k: usize| {
        let range = |c: &Curve| {
            let at = c.points().into_iter().map(|p| p[k]);
            at.fold((f64::INFINITY, -f64::INFINITY), |m, x| {
                (m.0.min(x), m.1.max(x))
            })
        };
        let (p, q) = (range(&a.curve), range(&b.curve));
        p.0 > q.1 + tolerance || q.0 > p.1 + tolerance
    };
    if (0..3).any(apart) {
        return Vec::new();
    }
    let (m, n) = (
        a.curve.nurbs().expect("a part"),
        b.curve.nurbs().expect("a part"),
    );
    // Each cut where an end of the other lies on it.
    let cut = |p: &Part, on: &Nurbs, other: [P3; 2]| {
        let mut at = vec![p.from, p.to];
        let ends = other.map(|q| search(on, q, false));
        at.extend(ends.iter().filter(|h| h.distance <= tolerance).map(|h| h.t));
        at.sort_by(f64::total_cmp);
        let long = |w: &&[f64]| dist(on.point(w[0]), on.point(w[1])) > 2.0 * tolerance;
        let spans = at.windows(2).filter(long);
        let part = |w: &[f64]| {
            let curve = p.curve.part(w[0], w[1])?;
            Some(Part {
                from: w[0],
                to: w[1],
                curve,
            })
        };
        spans.filter_map(part).collect::<Vec<_>>()
    };
    let ends = |p: &Part, on: &Nurbs| [on.point(p.from), on.point(p.to)];
    let (firsts, seconds) = (cut(a, &m, ends(b, &n)), cut(b, &n, ends(a, &m)));
    let mut out = Vec::new();
    for (p, q) in firsts
        .iter()
        .flat_map(|p| seconds.iter().map(move |q| (p, q)))
    {
        let (c, d) = (
            p.curve.nurbs().expect("a part"),
            q.curve.nurbs().expect("a part"),
        );
        let lies = |p: &Part, c: &Nurbs, d: &Nurbs| {
            (0..=8).all(|k| {
                let t = p.from + (p.to - p.from) * f64::from(k) / 8.0;
                search(d, c.point(t), false).distance <= tolerance
            })
        };
        if lies(p, &c, &d) && lies(q, &d, &c) {
            for (s, e) in [(p.from, c.point(p.from)), (p.to, c.point(p.to))] {
                out.push((s, search(&d, e, false).t));
            }
            continue;
        }
        let hits = curve_curve_hits(p.curve.view(), q.curve.view(), fine, DEPTH);
        out.extend(hits.unwrap_or_default().iter().map(|h| (h.t_a, h.t_b)));
    }
    out
}

impl Regions {
    pub fn find(curves: &[Curve], tolerance: f64) -> Result<Self, Refused> {
        let points: Vec<Vec<P3>> = curves.iter().map(Curve::points).collect();
        let mut frame = None;
        for (i, c) in curves.iter().enumerate() {
            let n = c.nurbs().ok_or(Refused::Invalid(i))?;
            let (a, b) = n.domain();
            // Clamped, so that a part can start and end anywhere.
            c.part(a, b).ok_or(Refused::Invalid(i))?;
            if let Some(f) = Frame::of(&points[i], tolerance) {
                let d = f.away(&points[i]);
                if d > tolerance {
                    return Err(Refused::NotPlanar(i, d));
                }
                frame = frame.or(Some(f));
            }
        }
        let frame = frame
            .or_else(|| Frame::of(&points.concat(), tolerance))
            .ok_or(Refused::NoRegion)?;
        for (i, p) in points.iter().enumerate() {
            let d = frame.away(p);
            if d > tolerance {
                return Err(Refused::OtherPlane(i, d));
            }
        }
        let mut this = Self {
            frame,
            curves: curves.to_vec(),
            breaks: Vec::new(),
            closed: Vec::new(),
            crossed: Vec::new(),
            pieces: Vec::new(),
            leaving: Vec::new(),
            left: Vec::new(),
            rims: Vec::new(),
            holes: Vec::new(),
        };
        this.split(tolerance);
        this.drop_what_runs_together(tolerance);
        this.walk();
        if this.rims.is_empty() {
            return Err(Refused::NoRegion);
        }
        Ok(this)
    }

    /// The pieces of all curves between the points where they meet.
    fn split(&mut self, tolerance: f64) {
        let curves = &self.curves;
        let fine = tolerance * FINER;
        let nurbs: Vec<Nurbs> = curves.iter().map(|c| c.nurbs().expect("checked")).collect();
        let ends = |i: usize| <[f64; 2]>::from(nurbs[i].domain());
        let mut cuts: Vec<Vec<f64>> = (0..curves.len()).map(|i| ends(i).to_vec()).collect();
        let parts: Vec<Vec<Part>> = (curves.iter())
            .map(|c| simple_parts(c, &self.frame))
            .collect();
        for i in 0..curves.len() {
            let own = &parts[i];
            for (k, a) in own.iter().enumerate() {
                for (l, b) in own.iter().enumerate().skip(k + 1) {
                    for (s, t) in meetings(a, b, tolerance, fine) {
                        // Neighbours always meet where one goes over into the other.
                        let p = nurbs[i].point(s);
                        let near = |t: f64| dist(p, nurbs[i].point(t)) <= tolerance;
                        let next = l == k + 1 && near(a.to) && s > a.from && t < b.to;
                        let round = k == 0 && l + 1 == own.len() && near(a.from) && near(b.to);
                        if !(next || round && s < a.to && t > b.from) {
                            cuts[i].extend([s, t]);
                        }
                    }
                }
            }
            for j in i + 1..curves.len() {
                for (a, b) in own
                    .iter()
                    .flat_map(|a| parts[j].iter().map(move |b| (a, b)))
                {
                    for (s, t) in meetings(a, b, tolerance, fine) {
                        cuts[i].push(s);
                        cuts[j].push(t);
                    }
                }
            }
            // An end that lies on another curve, or on another part of its own.
            for t in ends(i) {
                let p = nurbs[i].point(t);
                for (j, part) in (parts.iter().enumerate())
                    .flat_map(|(j, all)| all.iter().map(move |part| (j, part)))
                    .filter(|(j, part)| *j != i || t < part.from || t > part.to)
                {
                    let on = search(&part.curve.nurbs().expect("a part"), p, false);
                    if on.distance <= tolerance {
                        cuts[j].push(on.t);
                    }
                }
            }
        }

        let mut nodes: Vec<P3> = Vec::new();
        let mut node = |p: P3| {
            let near = |n: &P3| dist(*n, p);
            let at = (0..nodes.len()).min_by(|a, b| near(&nodes[*a]).total_cmp(&near(&nodes[*b])));
            match at.filter(|k| near(&nodes[*k]) <= tolerance) {
                Some(k) => k,
                None => {
                    nodes.push(p);
                    nodes.len() - 1
                }
            }
        };
        for (i, mut cut) in cuts.into_iter().enumerate() {
            cut.sort_by(f64::total_cmp);
            let last = cut[cut.len() - 1];
            let mut at: Vec<(f64, usize)> = Vec::new();
            for t in cut {
                let n = node(nurbs[i].point(t));
                // Two cuts at one node with nothing between them are one cut.
                let short = at.last().is_some_and(|(s, m)| {
                    let within = |k: i32| {
                        let u = s + (t - s) * f64::from(k) / 8.0;
                        dist(nurbs[i].point(u), nurbs[i].point(*s)) <= 2.0 * tolerance
                    };
                    *m == n && (0..=8).all(within)
                });
                if !short {
                    at.push((t, n));
                } else if t == last && at.len() > 1 {
                    at.pop();
                    at.push((t, n));
                }
            }
            for (place, w) in at.windows(2).enumerate() {
                if let Some(part) = curves[i].part(w[0].0, w[1].0) {
                    self.pieces.push(Piece {
                        curve: i,
                        place,
                        nodes: [w[0].1, w[1].1],
                        points: part.sampled(),
                        on: vec![i],
                    });
                }
            }
            let closed = at[0].1 == at[at.len() - 1].1;
            self.closed.push(closed);
            let round = &at[..at.len() - usize::from(closed)];
            let places: BTreeSet<usize> = round.iter().map(|a| a.1).collect();
            self.crossed.push(places.len() < round.len());
            self.breaks.push(at.into_iter().map(|a| a.0).collect());
        }
        self.leaving = vec![Vec::new(); nodes.len()];
    }

    /// Of pieces that lie on each other within the tolerance only the first is kept.
    fn drop_what_runs_together(&mut self, tolerance: f64) {
        let part = |p: &Piece| {
            let b = &self.breaks[p.curve];
            self.curves[p.curve].part(b[p.place], b[p.place + 1])
        };
        let on = |p: &Piece, q: &Piece| {
            let Some(c) = part(q) else { return false };
            let n = c.nurbs().expect("a part of a curve");
            (1..8).all(|k| {
                // By length, so that a polyline's few points do too.
                let at = along(&p.points, f64::from(k) / 8.0);
                search(&n, at, false).distance <= tolerance
            })
        };
        let sorted = |p: &Piece| [p.nodes[0].min(p.nodes[1]), p.nodes[0].max(p.nodes[1])];
        let mut kept: Vec<Piece> = Vec::new();
        for p in &self.pieces {
            let same = |q: &Piece| sorted(p) == sorted(q) && on(p, q) && on(q, p);
            match kept.iter().position(same) {
                Some(k) => kept[k].on.extend(&p.on),
                None => kept.push(p.clone()),
            }
        }
        self.pieces = kept;
    }

    fn from(&self, h: usize) -> usize {
        self.pieces[h / 2].nodes[h % 2]
    }

    /// The points along a half edge.
    fn run(&self, h: usize) -> Vec<P2> {
        let flat = self.pieces[h / 2]
            .points
            .iter()
            .map(|p| self.frame.flat(*p));
        if h.is_multiple_of(2) {
            flat.collect()
        } else {
            flat.rev().collect()
        }
    }

    /// The points round a loop of half edges, each once.
    fn polygon(&self, l: &[usize]) -> Vec<P2> {
        let runs = l.iter().map(|h| {
            let mut r = self.run(*h);
            r.pop();
            r
        });
        runs.flatten().collect()
    }

    /// The half edge after `h` round what is left of it, of those that `keep` keeps.
    fn next(&self, h: usize, keep: &dyn Fn(usize) -> bool) -> usize {
        let round = &self.leaving[self.from(h ^ 1)];
        let at = round
            .iter()
            .position(|k| *k == h ^ 1)
            .expect("leaves there");
        let n = round.len();
        let back = (1..=n).map(|k| round[(at + n - k) % n]);
        back.into_iter().find(|k| keep(*k)).unwrap_or(h ^ 1)
    }

    /// Every loop of the half edges that `keep` keeps.
    fn loops(&self, keep: &dyn Fn(usize) -> bool) -> Vec<Vec<usize>> {
        let mut seen = vec![false; self.pieces.len() * 2];
        let mut out = Vec::new();
        for start in (0..seen.len()).filter(|h| keep(*h)) {
            let (mut h, mut round) = (start, Vec::new());
            while !seen[h] {
                seen[h] = true;
                round.push(h);
                h = self.next(h, keep);
            }
            if !round.is_empty() {
                out.push(round);
            }
        }
        out
    }

    /// Puts the pieces round each node in order.
    fn order(&mut self) {
        for l in &mut self.leaving {
            l.clear();
        }
        for h in 0..self.pieces.len() * 2 {
            let n = self.from(h);
            self.leaving[n].push(h);
        }
        for n in 0..self.leaving.len() {
            let runs: Vec<(usize, Vec<P2>)> =
                self.leaving[n].iter().map(|h| (*h, self.run(*h))).collect();
            let away = |a: P2, b: P2| (a[0] - b[0]).dhypot(a[1] - b[1]);
            let reach = |r: &Vec<P2>| r.iter().fold(0.0f64, |m, p| m.max(away(*p, r[0])));
            // A circle that every piece leaves. The pieces do not meet inside it, so the
            // order in which they first leave it is their order round the node.
            let radius = 0.5 * runs.iter().fold(f64::INFINITY, |m, r| m.min(reach(&r.1)));
            let angle = |r: &Vec<P2>| {
                let k = (r.iter().position(|p| away(*p, r[0]) > radius)).unwrap_or(r.len() - 1);
                let (mut a, mut b) = (r[k.saturating_sub(1)], r[k]);
                for _ in 0..50 {
                    let m = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
                    if away(m, r[0]) > radius {
                        b = m;
                    } else {
                        a = m;
                    }
                }
                (b[1] - r[0][1]).datan2(b[0] - r[0][0])
            };
            let mut round: Vec<(usize, f64)> = runs.iter().map(|(h, r)| (*h, angle(r))).collect();
            round.sort_by(|a, b| a.1.total_cmp(&b.1));
            self.leaving[n] = round.into_iter().map(|r| r.0).collect();
        }
    }

    /// Finds the regions.
    fn walk(&mut self) {
        let loops = loop {
            self.order();
            let loops = self.loops(&|_| true);
            let mut of = vec![0; self.pieces.len() * 2];
            for (k, l) in loops.iter().enumerate() {
                l.iter().for_each(|h| of[*h] = k);
            }
            // The same region on both sides: a loose end, or a bridge between two outlines.
            let mut at = 0..self.pieces.len();
            let before = self.pieces.len();
            self.pieces.retain(|_| {
                let p = at.next().expect("one for each");
                of[2 * p] != of[2 * p + 1]
            });
            if self.pieces.len() == before {
                break loops;
            }
        };
        self.left = vec![None; self.pieces.len() * 2];
        let mut outside = Vec::new();
        for l in &loops {
            let p = self.polygon(l);
            if area(&p) > 0.0 {
                l.iter().for_each(|h| self.left[*h] = Some(self.rims.len()));
                self.rims.push(p);
                self.holes.push(Vec::new());
            } else {
                outside.push((l, p));
            }
        }
        // What lies outside one group of pieces is the smallest region of another round it.
        for (l, p) in outside {
            let own: BTreeSet<usize> = l.iter().filter_map(|h| self.left[h ^ 1]).collect();
            let round = (0..self.rims.len())
                .filter(|r| !own.contains(r) && area(&self.rims[*r]) > -area(&p))
                .filter(|r| inside(&self.rims[*r], p[0]))
                .min_by(|a, b| area(&self.rims[*a]).total_cmp(&area(&self.rims[*b])));
            if let Some(r) = round {
                l.iter().for_each(|h| self.left[*h] = Some(r));
                self.holes[r].push(p);
            }
        }
    }

    pub fn count(&self) -> usize {
        self.rims.len()
    }

    /// The origin and the normal of the curves' plane.
    pub fn plane(&self) -> [P3; 2] {
        let Frame([o, _, _, z]) = self.frame;
        [o, z]
    }

    /// The region that `p`, put straight onto the plane, lies in.
    pub fn at(&self, p: P3) -> Option<usize> {
        let q = self.frame.flat(p);
        (0..self.rims.len())
            .find(|r| inside(&self.rims[*r], q) && !self.holes[*r].iter().any(|h| inside(h, q)))
    }

    /// Does the input curve cross or touch itself?
    pub fn crosses_itself(&self, curve: usize) -> bool {
        self.crossed[curve]
    }

    /// For each region the input curves it lies in; all of them must be closed.
    pub fn covered(&self) -> Vec<BTreeSet<usize>> {
        let mut of: Vec<Option<BTreeSet<usize>>> = vec![None; self.rims.len()];
        let mut more = true;
        while more {
            more = false;
            for h in 0..self.left.len() {
                // Over the piece from its right to its left.
                let Some(to) = self.left[h].filter(|r| of[*r].is_none()) else {
                    continue;
                };
                let from = match self.left[h ^ 1] {
                    None => Some(BTreeSet::new()),
                    Some(r) => of[r].clone(),
                };
                let Some(mut inside) = from else { continue };
                for c in &self.pieces[h / 2].on {
                    if !inside.remove(c) {
                        inside.insert(*c);
                    }
                }
                of[to] = Some(inside);
                more = true;
            }
        }
        of.into_iter().map(Option::unwrap_or_default).collect()
    }

    /// As `outlines`, but an outline that is one input curve is only named.
    pub fn boundaries(&self, picked: &BTreeSet<usize>) -> Vec<Outline> {
        let boundary = |l: &Vec<usize>| {
            let next = l.iter().cycle().skip(1);
            let one = l.iter().zip(next).all(|(a, b)| self.goes_on(*a, *b));
            let curve = self.pieces[l[0] / 2].curve;
            if one && l.len() + 1 == self.breaks[curve].len() {
                Outline::Input(curve)
            } else {
                Outline::Made(self.outline(l))
            }
        };
        self.outline_loops(picked).iter().map(boundary).collect()
    }

    fn outline_loops(&self, picked: &BTreeSet<usize>) -> Vec<Vec<usize>> {
        let is = |h: usize| self.left[h].is_some_and(|r| picked.contains(&r));
        self.loops(&|h| is(h) && !is(h ^ 1))
    }

    /// The closed outlines round the picked regions taken together, each as the exact
    /// sub-curves that follow each other round it.
    pub fn outlines(&self, picked: &BTreeSet<usize>) -> Vec<Vec<Curve>> {
        let loops = self.outline_loops(picked);
        loops.iter().map(|l| self.outline(l)).collect()
    }

    /// Does `b` go on along the curve where `a` stops?
    fn goes_on(&self, a: usize, b: usize) -> bool {
        let (p, q) = (&self.pieces[a / 2], &self.pieces[b / 2]);
        if p.curve != q.curve || a % 2 != b % 2 {
            return false;
        }
        let (first, second) = if a.is_multiple_of(2) {
            (p.place, q.place)
        } else {
            (q.place, p.place)
        };
        let count = self.breaks[p.curve].len() - 1;
        second == first + 1 || (self.closed[p.curve] && first + 1 == count && second == 0)
    }

    fn outline(&self, l: &[usize]) -> Vec<Curve> {
        let n = l.len();
        // Start where another curve takes over; else where the only curve itself starts.
        let start = (0..n)
            .find(|k| !self.goes_on(l[(k + n - 1) % n], l[*k]))
            .or_else(|| {
                (0..n).find(|k| {
                    let p = &self.pieces[l[*k] / 2];
                    let last = self.breaks[p.curve].len() - 2;
                    p.place == if l[*k].is_multiple_of(2) { 0 } else { last }
                })
            })
            .unwrap_or(0);
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for k in 0..n {
            let h = l[(start + k) % n];
            match runs.last_mut() {
                Some(r) if self.goes_on(r[r.len() - 1], h) => r.push(h),
                _ => runs.push(vec![h]),
            }
        }
        let mut out: Vec<Curve> = runs.iter().filter_map(|r| self.whole(r)).collect();
        // Each starts exactly where the one before it ends.
        for k in 0..out.len() {
            let before = &out[(k + out.len() - 1) % out.len()].points();
            let end = before[before.len() - 1];
            out[k].put(0, end);
        }
        out
    }

    /// Half edges that follow each other on one curve, as one sub-curve of it.
    fn whole(&self, run: &[usize]) -> Option<Curve> {
        let forward = run[0].is_multiple_of(2);
        let mut places: Vec<usize> = run.iter().map(|h| self.pieces[h / 2].place).collect();
        if !forward {
            places.reverse();
        }
        let i = self.pieces[run[0] / 2].curve;
        let (c, b) = (&self.curves[i], &self.breaks[i]);
        let to = places[places.len() - 1] + 1;
        let made = if places[0] < to {
            c.part(b[places[0]], b[to])?
        } else {
            // Over the point where the closed curve starts.
            let first = c.part(b[places[0]], b[b.len() - 1])?;
            first.followed_by(&c.part(b[0], b[to])?)
        };
        Some(if forward { made } else { made.backwards() })
    }

    /// The outlines of the picked regions as points, to show them.
    pub fn shown(&self, picked: &BTreeSet<usize>) -> Vec<Vec<P3>> {
        let is = |h: usize| self.left[h].is_some_and(|r| picked.contains(&r));
        (0..self.pieces.len())
            .filter(|p| is(2 * p) != is(2 * p + 1))
            .map(|p| self.pieces[p].points.clone())
            .collect()
    }
}

/// The three planar booleans (#1642, #1643, #1644) as which regions they keep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Planar {
    /// Inside any curve.
    Union,
    /// Inside a curve of the first set and inside none of the rest.
    Difference,
    /// Inside a curve of the first set and inside a curve of the rest.
    Intersection,
}

impl Regions {
    /// The regions `op` keeps when the first `first` input curves are the first set; all
    /// the curves must be closed (`covered`).
    pub fn planar(&self, op: Planar, first: usize) -> BTreeSet<usize> {
        let covered = self.covered();
        (0..covered.len())
            .filter(|r| {
                let a = covered[*r].iter().any(|c| *c < first);
                let b = covered[*r].iter().any(|c| *c >= first);
                match op {
                    Planar::Union => a || b,
                    Planar::Difference => a && !b,
                    Planar::Intersection => a && b,
                }
            })
            .collect()
    }
}

/// The point at the part `f` of the length of a polyline.
fn along(p: &[P3], f: f64) -> P3 {
    let total: f64 = p.windows(2).map(|w| dist(w[0], w[1])).sum();
    let mut left = total * f;
    for w in p.windows(2) {
        let d = dist(w[0], w[1]);
        if d > 0.0 && left <= d {
            return [0, 1, 2].map(|k| w[0][k] + (w[1][k] - w[0][k]) * left / d);
        }
        left -= d;
    }
    p[p.len() - 1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    const TOL: f64 = 0.001;

    fn polyline(points: &[P2]) -> Curve {
        let last = points.len() as f64 - 1.0;
        Curve {
            order: 2,
            knots: (0..points.len()).map(|k| (k as f64).min(last)).collect(),
            cvs: points.iter().flat_map(|p| [p[0], p[1], 0., 1.]).collect(),
            rational: false,
        }
    }

    fn rectangle(a: P2, b: P2) -> Curve {
        polyline(&[a, [b[0], a[1]], b, [a[0], b[1]], a])
    }

    /// Counterclockwise from its rightmost point.
    fn circle(center: P2, r: f64) -> Curve {
        let around = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        let mut cvs = Vec::new();
        for (k, [x, y]) in around.into_iter().enumerate() {
            let w = if k % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
            cvs.extend([(center[0] + r * x) * w, (center[1] + r * y) * w, 0., w]);
        }
        Curve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs,
            rational: true,
        }
    }

    fn find(curves: &[Curve]) -> Regions {
        Regions::find(curves, TOL).unwrap()
    }

    fn pick(r: &Regions, at: &[P2]) -> BTreeSet<usize> {
        let region = |p: &P2| r.at([p[0], p[1], 0.0]).expect("in a region");
        at.iter().map(region).collect()
    }

    /// The area of an outline, positive when counterclockwise.
    fn round(outline: &[Curve]) -> f64 {
        let points = outline.iter().flat_map(Curve::sampled);
        0.5 * area(&points.map(|p| [p[0], p[1]]).collect::<Vec<_>>())
    }

    /// Every piece starts where the one before it ends, round to the first.
    fn joined(outline: &[Curve]) {
        for (k, c) in outline.iter().enumerate() {
            let before = outline[(k + outline.len() - 1) % outline.len()].points();
            assert!(dist(before[before.len() - 1], c.points()[0]) < 1e-15);
        }
    }

    fn on_circle(c: &Curve, center: P2, r: f64) -> bool {
        (c.sampled().iter())
            .all(|p| ((p[0] - center[0]).dhypot(p[1] - center[1]) - r).abs() < 1e-12)
    }

    /// Two circles through each other's centres, with the start of the first one in the lens.
    #[test]
    fn overlapping_circles_give_a_lens_of_two_exact_arcs() {
        let r = find(&[circle([0., 0.], 1.), circle([1., 0.], 1.)]);
        assert_eq!(r.count(), 3);
        let made = r.outlines(&pick(&r, &[[0.5, 0.1]]));
        assert_eq!(made.len(), 1);
        let lens = &made[0];
        assert_eq!(lens.len(), 2, "two arcs, also over the start of a circle");
        joined(lens);
        for c in lens {
            assert!(on_circle(c, [0., 0.], 1.) != on_circle(c, [1., 0.], 1.));
            let p = c.points();
            let h = 0.75f64.sqrt();
            for (q, y) in [(p[0], -h), (p[p.len() - 1], h)] {
                let y = y * (p[p.len() - 1][1] - p[0][1]).signum();
                assert!(dist(q, [0.5, y, 0.]) < 1e-12);
            }
        }
        let want = 2.0 * PI / 3.0 - 0.75f64.sqrt();
        assert!((round(lens) - want).abs() < 1e-3, "{}", round(lens));
        assert_eq!(r.at([3., 0., 0.]), None);
    }

    #[test]
    fn regions_taken_together_have_one_outline_without_inner_pieces() {
        let circles = [circle([0., 0.], 1.), circle([1., 0.], 1.)];
        let r = find(&circles);
        let all = pick(&r, &[[-0.5, 0.], [0.5, 0.1], [1.5, 0.]]);
        assert_eq!(all.len(), 3);
        let made = r.outlines(&all);
        assert_eq!((made.len(), made[0].len()), (1, 2));
        joined(&made[0]);
        let want = 4.0 * PI / 3.0 + 0.75f64.sqrt();
        assert!((round(&made[0]) - want).abs() < 2e-3);
        for p in made[0].iter().flat_map(Curve::sampled) {
            for x in [0.0, 1.0] {
                assert!((p[0] - x).dhypot(p[1]) > 1.0 - 1e-12, "{p:?} is inside");
            }
        }
        // One circle again, from its two regions: the very curve that was given.
        let one = r.outlines(&pick(&r, &[[-0.5, 0.], [0.5, 0.1]]));
        assert_eq!((one.len(), one[0].len()), (1, 1));
        assert_eq!(one[0][0].knots, circles[0].knots);
        for (a, b) in one[0][0].points().iter().zip(circles[0].points()) {
            assert!(dist(*a, b) < 1e-12);
        }
        assert_eq!(r.shown(&all).len(), 3, "the arc over its start is two");
        assert!(r.outlines(&BTreeSet::new()).is_empty());
    }

    /// A ring has two outlines, and a region in a region belongs to neither.
    #[test]
    fn curves_inside_a_region_are_holes() {
        let r = find(&[
            circle([0., 0.], 3.),
            rectangle([-1., -1.], [1., 1.]),
            rectangle([8., 0.], [9., 1.]),
        ]);
        assert_eq!(r.count(), 3);
        let made = r.outlines(&pick(&r, &[[2., 0.]]));
        let mut areas: Vec<f64> = made.iter().map(|o| round(o)).collect();
        areas.sort_by(f64::total_cmp);
        assert_eq!(areas[0], -4.0);
        assert!((areas[1] - 9.0 * PI).abs() < 0.01);
        let both = r.outlines(&pick(&r, &[[2., 0.], [0., 0.]]));
        assert_eq!(both.len(), 1);
        assert_ne!(r.at([0., 0., 0.]), r.at([2., 0., 0.]));
        assert_eq!(r.at([5., 0., 0.]), None);
        // In each other: a hole belongs to the region right round it.
        let r = find(&[
            circle([0., 0.], 5.),
            circle([0., 0.], 3.),
            circle([0., 0.], 1.),
        ]);
        for (at, inner, outer) in [(4., 9., 25.), (2., 1., 9.)] {
            let made = r.outlines(&pick(&r, &[[at, 0.]]));
            let mut areas: Vec<f64> = made.iter().map(|o| round(o) / PI).collect();
            areas.sort_by(f64::total_cmp);
            assert_eq!(areas.len(), 2);
            assert!((areas[0] + inner).abs() < 0.01 && (areas[1] - outer).abs() < 0.01);
        }
    }

    /// The area of a curve there and back is rounding only, of either sign.
    #[test]
    fn loose_curves_have_no_region() {
        for k in 0..40 {
            let x = |i: i32| 1.0 + 0.1 * f64::from(i) + 0.013 * f64::from(k * i % 7);
            let y = |i: i32| 1.0 + 0.017 * f64::from((k + 3) * i % 11);
            let points: Vec<P2> = (0..6).map(|i| [x(i), y(i)]).collect();
            let r = find(&[rectangle([0., 0.], [3., 3.]), polyline(&points)]);
            assert_eq!(r.count(), 1, "{k}");
        }
    }

    /// Edges that run together count once; loose ends and bridges bound nothing.
    #[test]
    fn shared_edges_and_loose_ends() {
        let r = find(&[
            rectangle([0., 0.], [2., 2.]),
            rectangle([2., 1.], [4., 3.]),
            // Through the first one, and past it on both sides.
            polyline(&[[-1., 0.5], [2.5, 0.5]]),
            // From one region to another.
            polyline(&[[1., 0.], [1., -1.], [3., -1.], [3., 1.]]),
        ]);
        assert_eq!(r.count(), 4);
        let area = |at: &[P2]| -> Vec<f64> {
            r.outlines(&pick(&r, at)).iter().map(|o| round(o)).collect()
        };
        for (at, want) in [([1., 0.25], 1.0), ([1., 1.], 3.0), ([3., 2.], 4.0)] {
            let got = area(&[at]);
            assert!(got.len() == 1 && (got[0] - want).abs() < 1e-12, "{got:?}");
        }
        let got = area(&[[1., 1.], [3., 2.]]);
        assert!(got.len() == 1 && (got[0] - 7.0).abs() < 1e-12, "{got:?}");
        // Regions that touch at a point only keep an outline each.
        let r = find(&[rectangle([0., 0.], [1., 1.]), rectangle([1., 1.], [2., 2.])]);
        let two = r.outlines(&pick(&r, &[[0.5, 0.5], [1.5, 1.5]]));
        assert_eq!(two.iter().map(|o| round(o)).collect::<Vec<_>>(), [1.0, 1.0]);
    }

    /// Three curves through one point, two of them tangent there.
    #[test]
    fn pieces_are_in_order_round_a_node() {
        let r = find(&[
            circle([2., 0.], 2.),
            circle([1., 0.], 1.),
            polyline(&[[0., 0.], [5., 0.]]),
        ]);
        assert_eq!(r.count(), 4);
        for y in [0.5, -0.5] {
            let inner = r.outlines(&pick(&r, &[[1., y]]));
            assert!((round(&inner[0]) - PI / 2.0).abs() < 1e-3);
            let crescent = r.outlines(&pick(&r, &[[3., y]]));
            assert_eq!(crescent.len(), 1);
            assert!((round(&crescent[0]) - 1.5 * PI).abs() < 1e-2);
        }
    }

    /// Curves that share a curved stretch: the shared part is one piece, not many.
    #[test]
    fn curves_that_share_an_arc() {
        let whole = circle([0., 0.], 1.);
        let arc = whole.part(0.3, 2.6).unwrap();
        let (a, b) = (arc.points()[0], arc.points()[arc.points().len() - 1]);
        let chord = polyline(&[[a[0], a[1]], [b[0], b[1]]]);
        for curves in [
            vec![whole.clone(), arc.clone(), chord.clone()],
            vec![arc.clone(), chord.clone(), whole.clone(), whole.backwards()],
        ] {
            let r = find(&curves);
            assert!(r.count() == 2 && r.pieces.len() < 10);
            for at in [[0., 0.9], [0., -0.9]] {
                let made = r.outlines(&pick(&r, &[at]));
                assert_eq!((made.len(), made[0].len()), (1, 2), "an arc and the chord");
                joined(&made[0]);
            }
            let both = r.outlines(&BTreeSet::from([0, 1]));
            assert_eq!(both.len(), 1);
            assert!((round(&both[0]) - PI).abs() < 2e-3);
        }
    }

    #[test]
    fn a_curve_that_crosses_itself_has_regions() {
        // A bow tie, and one cubic with a loop.
        let r = find(&[polyline(&[
            [0., 0.],
            [2., 2.],
            [2., 0.],
            [0., 2.],
            [0., 0.],
        ])]);
        assert_eq!(r.count(), 2);
        let left = r.outlines(&pick(&r, &[[0.5, 1.]]));
        assert!((round(&left[0]) - 1.0).abs() < 1e-12);
        let cubic = Curve {
            order: 4,
            knots: vec![0., 0., 0., 1., 1., 1.],
            cvs: [[0., 0.], [4., 3.], [-2., 3.], [2., 0.]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0., 1.])
                .collect(),
            rational: false,
        };
        let r = find(std::slice::from_ref(&cubic));
        assert_eq!(r.count(), 1);
        let made = r.outlines(&BTreeSet::from([0]));
        assert_eq!((made.len(), made[0].len()), (1, 1));
        let whole = cubic.nurbs().unwrap();
        for p in made[0][0].sampled() {
            assert!(search(&whole, p, false).distance < 1e-9);
        }
    }

    /// Ends that meet only within the tolerance are closed there, and further ones are not.
    #[test]
    fn a_small_gap_is_closed() {
        let bent = |gap: f64| {
            [
                polyline(&[[0., 0.], [4., 0.], [4., 3.]]),
                polyline(&[[4., 3. + gap], [0., 3. + gap], [0., gap]]),
            ]
        };
        let r = find(&bent(0.0005));
        let made = r.outlines(&BTreeSet::from([0]));
        joined(&made[0]);
        assert!((round(&made[0]) - 12.0).abs() < 0.01);
        // An end just short of its own curve.
        let r = find(&[polyline(&[
            [2., 0.0005],
            [2., 3.],
            [4., 3.],
            [4., 0.],
            [0., 0.],
        ])]);
        let made = r.outlines(&BTreeSet::from([0]));
        joined(&made[0]);
        assert!((round(&made[0]).abs() - 6.0).abs() < 0.01);
        let open = Regions::find(&bent(0.01), TOL);
        assert_eq!(open.err(), Some(Refused::NoRegion));
    }

    /// In a slanted plane, with a curve whose ends are not clamped.
    #[test]
    fn any_plane_and_unclamped_curves_do() {
        let mut free = circle([0., 0.], 2.);
        // A closed cubic with even knots.
        let around = [[2., 0.], [0., 2.], [-2., 0.], [0., -2.]];
        free.order = 4;
        free.rational = false;
        free.knots = (0..9).map(f64::from).collect();
        free.cvs = (0..7)
            .flat_map(|k| [around[k % 4][0], around[k % 4][1], 0., 1.])
            .collect();
        let slant = |c: &Curve| {
            let mut c = c.clone();
            for h in c.cvs.chunks_exact_mut(4) {
                let y = h[1];
                h[1] = 0.6 * y;
                h[2] = 0.8 * y + 5.0 * h[3];
            }
            c
        };
        let r = find(&[slant(&free), slant(&polyline(&[[0., -5.], [0., 5.]]))]);
        assert_eq!(r.count(), 2);
        let k = r.at([-0.5, 0., 5.]).unwrap();
        let made = r.outlines(&BTreeSet::from([k]));
        assert_eq!(made[0].len(), 2);
        joined(&made[0]);
        let whole = slant(&free);
        let whole = whole.nurbs().unwrap();
        for c in made[0].iter().filter(|c| c.order == 4) {
            for p in c.sampled() {
                assert!(p[0] < 1e-9 && search(&whole, p, true).distance < 1e-9);
            }
        }
        // The whole curve again, with its ends on its first and last control point.
        let both = r.outlines(&BTreeSet::from([0, 1]));
        let c = &both[0][0];
        assert_eq!((both.len(), both[0].len()), (1, 1));
        assert!(c.knots[0] == c.knots[2] && c.points()[0] == c.sampled()[0]);
        for p in c.sampled() {
            assert!(search(&whole, p, true).distance < 1e-9);
        }
        let [_, z] = r.plane();
        assert!((z[1] + 0.8).abs() < 1e-12 || (z[1] - 0.8).abs() < 1e-12);
        assert!(z[z.len() - 1].abs() - 0.6 < 1e-12);
    }

    #[test]
    fn what_has_no_regions_is_refused() {
        let flat = rectangle([0., 0.], [2., 2.]);
        let refused = |c: &[Curve]| Regions::find(c, TOL).err().unwrap();
        let mut bent = flat.clone();
        bent.cvs[10] = 1.0;
        assert!(matches!(refused(&[flat.clone(), bent]), Refused::NotPlanar(1, d) if d > 0.1));
        let mut up = flat.clone();
        up.cvs.chunks_exact_mut(4).for_each(|h| h[2] = 0.5);
        assert_eq!(refused(&[flat.clone(), up]), Refused::OtherPlane(1, 0.5));
        let mut bad = flat.clone();
        bad.cvs[0] = f64::NAN;
        assert_eq!(refused(&[bad]), Refused::Invalid(0));
        let mut bad = flat.clone();
        bad.cvs[7] = 0.0;
        assert_eq!(refused(&[flat.clone(), bad]), Refused::Invalid(1));
        let mut bad = circle([0., 0.], 1.);
        bad.cvs[4..8].iter_mut().for_each(|x| *x = -*x);
        assert_eq!(refused(&[flat.clone(), bad]), Refused::Invalid(1));
        let cross = [
            polyline(&[[0., 0.], [2., 2.]]),
            polyline(&[[0., 2.], [2., 0.]]),
        ];
        assert_eq!(refused(&cross), Refused::NoRegion);
        assert_eq!(refused(&cross[..1]), Refused::NoRegion);
    }

    #[test]
    fn planar_booleans_keep_the_regions_of_their_sets() {
        let sq = |x: f64| rectangle([x, 0.], [x + 2., 2.]);
        let r = find(&[sq(0.), sq(1.)]);
        let u = r.outlines(&r.planar(Planar::Union, 1));
        assert_eq!(u.len(), 1);
        assert!((round(&u[0]).abs() - 6.0).abs() < 1e-12, "{}", round(&u[0]));
        let i = r.outlines(&r.planar(Planar::Intersection, 1));
        assert!((round(&i[0]).abs() - 2.0).abs() < 1e-12);
        let d = r.outlines(&r.planar(Planar::Difference, 1));
        assert!((round(&d[0]).abs() - 2.0).abs() < 1e-12);
        let lens = find(&[circle([0., 0.], 1.), circle([1., 0.], 1.)]);
        let l = lens.outlines(&lens.planar(Planar::Intersection, 1));
        assert_eq!((l.len(), l[0].len()), (1, 2));
        let want = 2.0 * PI / 3.0 - 0.75f64.sqrt();
        assert!((round(&l[0]).abs() - want).abs() < 1e-3);
        // A contained cutter leaves an outer outline and a hole.
        let h = find(&[rectangle([0., 0.], [4., 4.]), circle([2., 2.], 1.)]);
        assert_eq!(h.outlines(&h.planar(Planar::Difference, 1)).len(), 2);
        assert!(h.planar(Planar::Intersection, 1).len() == 1);
        let curves = [circle([0., 0.], 1.), polyline(&[[0., 0.], [1., 0.]])];
        assert_eq!(curves.iter().position(|c| !c.is_closed(TOL)), Some(1));
    }

    /// The outlines of all that lies in at least one curve.
    fn union(curves: &[Curve]) -> Vec<Outline> {
        let r = find(curves);
        let of = r.covered();
        let picked = (0..r.count()).filter(|k| !of[*k].is_empty()).collect();
        r.boundaries(&picked)
    }

    #[test]
    fn each_region_knows_the_curves_it_lies_in() {
        // The start of the third one lies in none of the others.
        let r = find(&[
            circle([0., 0.], 3.),
            circle([4., 0.], 3.),
            circle([0., 0.], 1.),
            rectangle([20., 0.], [21., 1.]),
        ]);
        let of = r.covered();
        for (at, want) in [
            ([-2., 0.], vec![0]),
            ([2., 0.], vec![0, 1]),
            ([5., 0.], vec![1]),
            ([-0.5, 0.], vec![0, 2]),
            ([20.5, 0.5], vec![3]),
        ] {
            let k = r.at([at[0], at[1], 0.]).unwrap();
            assert_eq!(of[k], want.into_iter().collect(), "{at:?}");
        }
        // Along a shared side one goes into one and out of the other; along two equal
        // curves into both.
        let r = find(&[
            rectangle([0., 0.], [1., 1.]),
            rectangle([1., 0.], [2., 1.]),
            rectangle([1., 0.], [2., 1.]),
        ]);
        let of = r.covered();
        for (x, want) in [(0.5, vec![0]), (1.5, vec![1, 2])] {
            let k = r.at([x, 0.5, 0.]).unwrap();
            assert_eq!(of[k], want.into_iter().collect(), "{x}");
        }
    }

    #[test]
    fn the_union_of_two_squares_has_eight_exact_segments() {
        let made = union(&[rectangle([0., 0.], [2., 2.]), rectangle([1., 1.], [3., 3.])]);
        let [Outline::Made(outline)] = &made[..] else {
            panic!("one new outline: {made:?}")
        };
        joined(outline);
        assert_eq!(
            outline.iter().map(|c| c.breaks().len() - 1).sum::<usize>(),
            8
        );
        assert!((round(outline) - 7.0).abs() < 1e-12, "{}", round(outline));
    }

    #[test]
    fn the_union_of_two_circles_is_two_exact_arcs() {
        let made = union(&[circle([0., 0.], 1.), circle([1., 0.], 1.)]);
        let [Outline::Made(outline)] = &made[..] else {
            panic!("one new outline: {made:?}")
        };
        joined(outline);
        assert_eq!(outline.len(), 2);
        assert!(on_circle(&outline[0], [0., 0.], 1.) != on_circle(&outline[0], [1., 0.], 1.));
        assert!(on_circle(&outline[1], [0., 0.], 1.) != on_circle(&outline[1], [1., 0.], 1.));
    }

    #[test]
    fn a_curve_that_is_a_boundary_already_is_only_named() {
        let (a, b) = (circle([0., 0.], 1.), rectangle([5., 0.], [6., 1.]));
        let apart = union(&[a.clone(), b.clone()]);
        assert_eq!(apart, [Outline::Input(0), Outline::Input(1)]);
        // One inside the other, twice the same, and two that only touch.
        let round = circle([0., 0.], 3.);
        assert_eq!(union(&[a.clone(), round]), [Outline::Input(1)]);
        assert_eq!(union(&[b.clone(), b]), [Outline::Input(0)]);
        let touching = union(&[a, circle([2., 0.], 1.)]);
        assert_eq!(touching, [Outline::Input(0), Outline::Input(1)]);
    }

    /// Four bars round a gap: what lies in none of them is a hole.
    #[test]
    fn a_gap_between_the_curves_is_a_hole() {
        let made = union(&[
            rectangle([0., 0.], [5., 1.]),
            rectangle([0., 4.], [5., 5.]),
            rectangle([0.5, 0.5], [1., 4.5]),
            rectangle([4., 0.5], [4.5, 4.5]),
        ]);
        let mut areas: Vec<f64> = (made.iter())
            .map(|o| match o {
                Outline::Made(c) => round(c),
                Outline::Input(k) => panic!("{k} is no boundary"),
            })
            .collect();
        areas.sort_by(f64::total_cmp);
        assert_eq!(areas.len(), 2);
        assert!((areas[0] + 9.0).abs() < 1e-12, "the hole: {areas:?}");
        assert!((areas[1] - 22.0).abs() < 1e-12, "round it all: {areas:?}");
    }

    #[test]
    fn open_curves_and_curves_that_cross_themselves_are_known() {
        let eight = polyline(&[[0., 0.], [2., 2.], [2., 0.], [0., 2.], [0., 0.]]);
        let square = rectangle([1., 0.5], [5., 1.5]);
        assert!(eight.is_closed(TOL) && square.is_closed(TOL));
        let r = find(&[eight, square]);
        assert!(r.crosses_itself(0) && !r.crosses_itself(1));
        let open = |gap: f64| polyline(&[[0., 0.], [2., 0.], [2., 2.], [gap, 0.]]);
        assert!(open(0.0005).is_closed(TOL) && !open(0.002).is_closed(TOL));
    }
}
