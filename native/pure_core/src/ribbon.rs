// SPDX-License-Identifier: GPL-3.0-or-later
//! A ribbon: the ruled surface between an open curve and its offset (`Ribbon`, #1459).
//!
//! The offset is `curve_offset`'s, the engine of `Offset`. Each line, arc or free-form piece
//! of the curve is ruled to its own part of the offset, and a part of the offset that goes
//! round a corner is ruled to that corner. A face is one NURBS surface: the piece along U,
//! degree 1 across (V). Both sides get one degree and one set of knots by exact degree
//! elevation and knot insertion, so the only approximation is the one `curve_offset` makes
//! for a free-form piece, and it is reported.
//!
//! Neighbouring faces share their edges, and the two sides of the curve share the curve.
//! Every face looks along the normal of the offset plane.
use crate::curve_offset::{
    curve_offset, dist, gap, offset_normal, whole, Nc, Options, Piece, Whole, CAP_NONE, P3,
};
use crate::nearest::search;
use crate::offset_corners::{CORNER_CHAMFER, CORNER_ROUND, CORNER_SHARP};
use crate::single_span::insert_knot_once;

/// How far apart two ends of one corner may be, for each unit of the curve's size.
const TOUCH: f64 = 1e-9;
/// More control points than this along one face are refused.
const MAX_POINTS: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    /// How wide the ribbon is, unless it goes through the picked point.
    pub distance: f64,
    pub through_point: bool,
    pub both_sides: bool,
    pub loose: bool,
    /// One of `offset_corners`'s corner styles.
    pub corner: u32,
    pub tolerance: f64,
    /// The normal of the offset plane; the curve's own plane without it.
    pub normal: Option<P3>,
}

/// One ruled face. `rows` are the homogeneous control points along the curve and along the
/// offset; both share `degree` and `knots` (openNURBS style).
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub degree: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    pub rows: [Vec<[f64; 4]>; 2],
    /// The surface looks against the ribbon's normal.
    pub reversed: bool,
    /// The edge of the curve, or the vertex it is at a corner.
    pub base: Result<usize, usize>,
    /// The edges at the end, along the offset and at the start.
    pub others: [usize; 3],
}

/// An edge: its two vertices and its curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub ends: [usize; 2],
    pub curve: Nc,
}

/// Faces joined along their edges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shell {
    pub vertices: Vec<P3>,
    pub edges: Vec<Edge>,
    pub faces: Vec<Face>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ribbon {
    /// More than one only where a loose offset breaks apart at the corners.
    pub shells: Vec<Shell>,
    pub distance: f64,
    /// How far the fitted offset of a free-form piece is off, `None` when all is exact.
    pub deviation: Option<f64>,
}

impl Ribbon {
    /// The offset curve's pieces: each face's edge along the offset, in face order
    /// (RibbonOffset SurfaceType=None keeps these and no surface).
    pub fn offset_curves(&self) -> Vec<Nc> {
        self.shells
            .iter()
            .flat_map(|s| s.faces.iter().map(move |f| &s.edges[f.others[1]]))
            .filter(|e| e.curve.closed() || dist(e.curve.start(), e.curve.end()) > 0.0)
            .map(|e| e.curve.clone())
            .collect()
    }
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
fn along(p: P3, d: P3, s: f64) -> P3 {
    [p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]
}
/// How far `p` is from the line through `a` along the unit vector `d`.
fn off_line(p: P3, a: P3, d: P3) -> f64 {
    let v = sub(p, a);
    dist(v, along([0.0; 3], d, dot(v, d)))
}
fn direction(a: P3, b: P3) -> Option<P3> {
    let l = dist(a, b);
    (l > 0.0).then(|| along([0.0; 3], sub(b, a), 1.0 / l))
}

/// One piece of the curve.
struct Part {
    curve: Nc,
    kind: PartKind,
}
enum PartKind {
    /// The unit direction.
    Line(P3),
    /// Centre, radius and the normal it turns around.
    Arc(P3, f64, P3),
    Free,
}

fn parts(c: &Nc) -> Result<Vec<Part>, String> {
    let line = |a: P3, b: P3| {
        Ok(Part {
            curve: Nc::line(a, b),
            kind: PartKind::Line(direction(a, b).ok_or("the curve has a piece without length")?),
        })
    };
    match whole(c) {
        Whole::Line(a, b) => Ok(vec![line(a, b)?]),
        Whole::Polyline(p) => p.windows(2).map(|w| line(w[0], w[1])).collect(),
        // One smooth piece is offset as it is.
        Whole::Arc(..) | Whole::Circle(..) => Ok(vec![Part {
            curve: c.clone(),
            kind: PartKind::Free,
        }]),
        Whole::Pieces(ps) => ps
            .into_iter()
            .map(|p| match p {
                Piece::Line(a, b, _) => line(a, b),
                Piece::Arc(_, _, _, c0, r, n, (a, b)) => Ok(Part {
                    curve: c.piece(a, b),
                    kind: PartKind::Arc(c0, r, n),
                }),
                Piece::Free(a, b) => Ok(Part {
                    curve: c.piece(a, b),
                    kind: PartKind::Free,
                }),
            })
            .collect(),
    }
}

/// A part of the offset and what it is ruled to: a piece of the curve, or the corner before
/// that piece.
struct Ruling {
    base: Result<usize, usize>,
    outer: Nc,
}

/// One side of the ribbon.
struct Side {
    rulings: Vec<Ruling>,
    deviation: Option<f64>,
}

struct Job<'a> {
    c: &'a Nc,
    parts: Vec<Part>,
    n: P3,
    touch: f64,
    r: &'a Request,
    /// RibbonOffset: the curve is closed and the ribbon goes all the way round.
    closed: bool,
}

impl Job<'_> {
    fn options(&self, corner: u32) -> Options {
        Options {
            corner,
            cap: CAP_NONE,
            loose: self.r.loose,
            trim: true,
            tolerance: self.r.tolerance,
        }
    }

    /// The offset of one piece by itself.
    fn alone(&self, c: &Nc, d: f64) -> Result<(Nc, Option<f64>), String> {
        let o = curve_offset(c, d, self.n, &self.options(CORNER_SHARP))?;
        let deviation = (!o.exact).then_some(o.deviation);
        match &o.objects[..] {
            [one] if one.len() == 1 && (smooth(&one[0]) || self.closed) => {
                Ok((one[0].clone(), deviation))
            }
            _ => Err("the offset folds over at this distance".into()),
        }
    }

    /// The offset by the signed distance `d` (positive is left of travel).
    fn side(&self, d: f64) -> Result<Side, String> {
        let free = self.parts.iter().any(|p| matches!(p.kind, PartKind::Free));
        if !(self.r.loose || free || self.parts.len() == 1) {
            let rulings = self.joined(d)?;
            return Ok(Side {
                rulings,
                deviation: None,
            });
        }
        let mut side = Side {
            rulings: Vec::new(),
            deviation: None,
        };
        for (i, p) in self.parts.iter().enumerate() {
            let (outer, off) = self.alone(&p.curve, d)?;
            if let Some(last) = side.rulings.last() {
                if !self.r.loose && dist(last.outer.end(), outer.start()) > self.touch {
                    return Err("a corner at a free-form piece is not implemented yet".into());
                }
            }
            if let Some(off) = off {
                side.deviation = Some(side.deviation.unwrap_or(0.0).max(off));
            }
            side.rulings.push(Ruling { base: Ok(i), outer });
        }
        Ok(side)
    }

    /// The offset of joined lines and arcs, each part of it put to its piece or corner.
    fn joined(&self, d: f64) -> Result<Vec<Ruling>, String> {
        let arcs = self
            .parts
            .iter()
            .any(|p| matches!(p.kind, PartKind::Arc(..)));
        // `curve_offset` has no exact Sharp or Chamfer corner at an arc. Where no corner
        // opens, every style gives what Round gives.
        let instead = arcs && matches!(self.r.corner, CORNER_SHARP | CORNER_CHAMFER);
        let corner = if instead { CORNER_ROUND } else { self.r.corner };
        let o = curve_offset(self.c, d, self.n, &self.options(corner)).map_err(|_| GONE)?;
        let mut outers = Vec::new();
        for c in o.objects.iter().flatten() {
            let p: Vec<P3> = c.cvs.chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect();
            if c.degree == 1 {
                outers.extend(p.windows(2).map(|w| Nc::line(w[0], w[1])));
            } else {
                outers.push(c.clone());
            }
        }
        let mut rulings = Vec::new();
        let mut next = 0;
        for outer in outers {
            let base = match (next..self.parts.len()).find(|&i| self.belongs(&outer, i, d)) {
                Some(i) if i == next => {
                    next += 1;
                    Ok(i)
                }
                None if next > 0 && next < self.parts.len() => Err(next),
                // Round a closed curve a corner may also open at its start (= its end).
                None if self.closed => Err(next),
                _ => return Err(GONE.into()),
            };
            if let Err(k) = base {
                if instead {
                    return Err(
                        "Corner=Sharp and Corner=Chamfer are not implemented at an arc yet; \
                         Round and Smooth are"
                            .into(),
                    );
                }
                let corner = self.parts[k % self.parts.len()].curve.start();
                let chord = direction(outer.start(), outer.end());
                if outer.degree == 1 && chord.is_none_or(|u| flat(corner, &outer, u, self.touch)) {
                    return Err("the curve turns back on itself; use Corner=Round or Smooth".into());
                }
            }
            rulings.push(Ruling { base, outer });
        }
        if next < self.parts.len() {
            return Err(GONE.into());
        }
        Ok(rulings)
    }

    /// Whether `outer` is a part of the offset of piece `i`.
    fn belongs(&self, outer: &Nc, i: usize, d: f64) -> bool {
        let (a, b) = (outer.start(), outer.end());
        match self.parts[i].kind {
            PartKind::Line(u) => {
                let on = along(self.parts[i].curve.start(), cross(self.n, u), d);
                outer.degree == 1
                    && dot(sub(b, a), u) > 0.0
                    && off_line(a, on, u).max(off_line(b, on, u)) <= self.touch
            }
            PartKind::Arc(c0, r, n) => {
                let turned = if dot(n, self.n) > 0.0 { r - d } else { r + d };
                matches!(whole(outer), Whole::Arc(c1, r1)
                    if dist(c0, c1) <= self.touch && (r1 - turned).abs() <= self.touch)
            }
            PartKind::Free => false,
        }
    }

    /// The side `at` is on (1 is left of travel), how far it is, and `at` in the plane.
    fn pick(&self, at: P3) -> Result<(f64, f64, P3), String> {
        let v = self.c.view().ok_or("the curve is not valid")?;
        let near = search(&v, at, false).point;
        let q = along(at, self.n, -dot(sub(at, near), self.n));
        let foot = search(&v, q, false);
        let (t0, t1) = self.c.domain();
        // Both directions of a corner count.
        let h = 1e-7 * (t1 - t0);
        let before = self.c.tangent((foot.t - h).max(t0))?;
        let after = self.c.tangent((foot.t + h).min(t1))?;
        let left = cross(self.n, along(before, after, 1.0));
        let s = dot(sub(q, foot.point), left);
        if s.abs() <= self.touch {
            return Err("pick a point beside the curve".into());
        }
        Ok((s.signum(), foot.distance, q))
    }

    /// The width that takes the offset on the side `sign` through `q`, `near` from the curve.
    fn through(&self, sign: f64, near: f64, q: P3) -> Result<f64, String> {
        let miss = |d: f64| {
            self.side(sign * d).map_or(f64::INFINITY, |s| {
                gap(&[s.rulings.into_iter().map(|r| r.outer).collect()], q)
            })
        };
        let free = self.parts.iter().any(|p| matches!(p.kind, PartKind::Free));
        if self.parts.len() == 1 || free || miss(near) <= self.touch {
            return Ok(near);
        }
        // Beyond a corner that is not Round the offset is farther out, or not as far, as its
        // distance. It comes nearer to the point with the distance and then leaves it behind.
        let (mut lo, mut hi) = (0.0, near);
        while miss(2.0 * hi) < miss(hi) {
            hi *= 2.0;
        }
        hi *= 2.0;
        for _ in 0..100 {
            let (a, b) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
            if miss(a) <= miss(b) {
                hi = b;
            } else {
                lo = a;
            }
        }
        let d = 0.5 * (lo + hi);
        if miss(d) > 10.0 * self.touch {
            return Err("no offset of the curve goes through that point".into());
        }
        Ok(d)
    }

    /// The faces of pieces `from..to`, `sides` being the parts of the offset on each side.
    fn shell(&self, from: usize, to: usize, sides: &[(f64, &[Ruling])]) -> Result<Shell, String> {
        let mut s = Shell::default();
        s.vertices
            .extend(self.parts[from..to].iter().map(|p| p.curve.start()));
        if !self.closed {
            s.vertices.push(self.parts[to - 1].curve.end());
        }
        // Closed: the vertex after the last piece is the first one.
        let n = to - from;
        let wrap = |k: usize| if self.closed { k % n } else { k };
        for (k, p) in self.parts[from..to].iter().enumerate() {
            s.edges.push(Edge {
                ends: [k, wrap(k + 1)],
                curve: p.curve.clone(),
            });
        }
        for &(sign, rulings) in sides {
            if self.closed {
                let (a, b) = (&rulings[rulings.len() - 1].outer, &rulings[0].outer);
                if dist(a.end(), b.start()) > self.touch {
                    return Err("the offset does not close up at the start of the curve".into());
                }
            }
            let first = s.rung(0, rulings[0].outer.start());
            let mut rung = first;
            for (j, r) in rulings.iter().enumerate() {
                let (base, end) = match r.base {
                    Ok(i) => (Ok(i - from), wrap(i - from + 1)),
                    Err(i) => (Err(wrap(i - from)), wrap(i - from)),
                };
                let start = rung;
                // Closed: the last part of the offset ends on the first rung.
                rung = if self.closed && j + 1 == rulings.len() {
                    first
                } else {
                    s.rung(end, r.outer.end())
                };
                s.edges.push(Edge {
                    ends: [s.edges[start].ends[1], s.edges[rung].ends[1]],
                    curve: r.outer.clone(),
                });
                let (degree, knots, rows) = match r.base {
                    Ok(i) => same_knots(&self.parts[i].curve, &r.outer)?,
                    Err(_) => {
                        let row = points(&r.outer);
                        let v = s.vertices[end];
                        let at = |w: f64| [v[0] * w, v[1] * w, v[2] * w, w];
                        let still = row.iter().map(|p| at(p[3])).collect();
                        (r.outer.degree, r.outer.knots.clone(), [still, row])
                    }
                };
                s.faces.push(Face {
                    degree,
                    rational: rows.iter().flatten().any(|p| p[3] != 1.0),
                    knots,
                    rows,
                    reversed: sign < 0.0,
                    base,
                    others: [rung, s.edges.len() - 1, start],
                });
            }
        }
        Ok(s)
    }
}

const GONE: &str = "a piece of the curve has no offset left at this distance";

/// Whether the line `outer` along `u` goes through `corner`.
fn flat(corner: P3, outer: &Nc, u: P3, touch: f64) -> bool {
    off_line(corner, outer.start(), u) <= touch
}

/// Whether no knot inside splits the curve in two.
fn smooth(c: &Nc) -> bool {
    let (t0, t1) = c.domain();
    let split = |w: &[f64]| w[0] == w[w.len() - 1] && w[0] > t0 && w[0] < t1;
    c.degree == 1 && c.count() == 2 || c.degree > 1 && !c.knots.windows(c.degree).any(split)
}

fn points(c: &Nc) -> Vec<[f64; 4]> {
    let at = |p: &[f64]| [p[0], p[1], p[2], p[3]];
    c.cvs.chunks_exact(4).map(at).collect()
}

impl Shell {
    /// The straight edge from vertex `base` out to `p`.
    fn rung(&mut self, base: usize, p: P3) -> usize {
        self.vertices.push(p);
        self.edges.push(Edge {
            ends: [base, self.vertices.len() - 1],
            curve: Nc::line(self.vertices[base], p),
        });
        self.edges.len() - 1
    }

    /// Points along every edge, for the display.
    pub fn wires(&self) -> Vec<Vec<P3>> {
        /// Pieces between two neighbouring knots of a curved edge.
        const PER_SPAN: usize = 24;
        let wire = |c: &Nc| {
            if c.degree == 1 {
                return points(c).iter().map(|p| [p[0], p[1], p[2]]).collect();
            }
            let Some(v) = c.view() else {
                return Vec::new();
            };
            let mut out = vec![c.start()];
            for w in c.knots.windows(2).filter(|w| w[0] < w[1]) {
                let at = |i| w[0] + (w[1] - w[0]) * i as f64 / PER_SPAN as f64;
                out.extend((1..=PER_SPAN).map(|i| v.point(at(i))));
            }
            out
        };
        self.edges.iter().map(|e| wire(&e.curve)).collect()
    }

    /// The "ONBREP 1" description of the shell (native/brep_writer/README.md). `tolerance` is
    /// how far edges and vertices may be apart.
    pub fn describe(&self, tolerance: f64) -> String {
        use std::fmt::Write;
        let mut out = format!("ONBREP 1\ntol {tolerance:e}\n");
        let numbers = |out: &mut String, v: &[f64]| {
            for x in v {
                let _ = write!(out, " {x:e}");
            }
        };
        let _ = write!(out, "vertices {}", self.vertices.len());
        for v in &self.vertices {
            numbers(&mut out, v);
        }
        let _ = write!(out, "\nedges {}\n", self.edges.len());
        for e in &self.edges {
            let (c, [a, b]) = (&e.curve, e.ends);
            let rational = usize::from(c.rational);
            let _ = write!(out, "{a} {b} 3 {rational} {} {}", c.degree + 1, c.count());
            for p in points(c) {
                numbers(&mut out, &p[..3 + rational]);
            }
            numbers(&mut out, &c.knots);
            out.push('\n');
        }
        let _ = writeln!(out, "faces {}", self.faces.len());
        for f in &self.faces {
            let rational = usize::from(f.rational);
            let count = f.rows[0].len();
            let _ = write!(
                out,
                "{} {rational} {} 2 {count} 2",
                usize::from(f.reversed),
                f.degree + 1
            );
            for (a, b) in f.rows[0].iter().zip(&f.rows[1]) {
                numbers(&mut out, &a[..3 + rational]);
                numbers(&mut out, &b[..3 + rational]);
            }
            numbers(&mut out, &f.knots);
            numbers(&mut out, &[0.0, 1.0]);
            let (u0, u1) = (f.knots[0], f.knots[f.knots.len() - 1]);
            let (edge, corner) = match f.base {
                Ok(e) => (e.to_string(), "-1".to_string()),
                Err(v) => ("-1".to_string(), v.to_string()),
            };
            let _ = write!(out, " 1 1 4");
            for (trim, from, to) in [
                (format!("{edge} 0 {corner}"), [u0, 0.0], [u1, 0.0]),
                (format!("{} 0 -1", f.others[0]), [u1, 0.0], [u1, 1.0]),
                (format!("{} 1 -1", f.others[1]), [u1, 1.0], [u0, 1.0]),
                (format!("{} 1 -1", f.others[2]), [u0, 1.0], [u0, 0.0]),
            ] {
                let _ = write!(out, " {trim} 2 0 2 2");
                numbers(&mut out, &from);
                numbers(&mut out, &to);
                numbers(&mut out, &[0.0, 1.0]);
            }
            out.push('\n');
        }
        out
    }
}

pub(crate) type Rows = [Vec<[f64; 4]>; 2];

/// `a` and `b` with one degree and one set of knots, on the domain of `a`: the degree, the
/// openNURBS knots and the control points of each. Neither changes its shape.
pub(crate) fn same_knots(a: &Nc, b: &Nc) -> Result<(usize, Vec<f64>, Rows), String> {
    let (t0, t1) = a.domain();
    let degree = a.degree.max(b.degree);
    let ready = |c: &Nc| -> Result<(Vec<f64>, Vec<[f64; 4]>), String> {
        let ends = |k: &[f64]| k.iter().all(|&x| x == k[0]);
        let p = c.degree;
        if !(ends(&c.knots[..p]) && ends(&c.knots[c.knots.len() - p..])) {
            return Err("the curve does not start and end on its control points".into());
        }
        let (s0, s1) = c.domain();
        let onto = |k: f64| {
            if k == s1 {
                t1
            } else {
                t0 + (k - s0) * ((t1 - t0) / (s1 - s0))
            }
        };
        let mut full = vec![t0];
        full.extend(c.knots.iter().map(|&k| onto(k)));
        full.push(t1);
        let mut cvs = points(c);
        for q in p..degree {
            (full, cvs) = elevated(q, &full, &cvs);
        }
        Ok((full, cvs))
    };
    let ((mut ka, mut pa), (mut kb, mut pb)) = (ready(a)?, ready(b)?);
    // Knots of the two that differ by rounding alone are one knot.
    for k in &mut kb {
        if let Some(near) = ka.iter().find(|x| (**x - *k).abs() <= 1e-10 * (t1 - t0)) {
            *k = *near;
        }
    }
    let missing = |have: &[f64], want: &[f64]| -> Vec<f64> {
        let times = |k: &[f64], x: f64| k.iter().filter(|&&y| y == x).count();
        let mut out = Vec::new();
        for (i, &x) in want.iter().enumerate() {
            // The nth copy of `x` is missing when there are fewer than n.
            if times(&want[..=i], x) > times(have, x) {
                out.push(x);
            }
        }
        out
    };
    let (to_a, to_b) = (missing(&ka, &kb), missing(&kb, &ka));
    if pa.len() + to_a.len() > MAX_POINTS {
        return Err("the curve and its offset need too many control points".into());
    }
    for t in to_a {
        insert_knot_once(degree, &mut ka, &mut pa, t);
    }
    for t in to_b {
        insert_knot_once(degree, &mut kb, &mut pb, t);
    }
    ka.remove(0);
    ka.pop();
    Ok((degree, ka, [pa, pb]))
}

/// The same clamped curve one degree higher. `full` is the textbook knot vector.
///
/// A control point is the blossom of the curve at the knots inside its support. One degree
/// higher every knot appears once more, and the blossom there is the mean of the blossoms
/// that leave one of the knots out.
fn elevated(p: usize, full: &[f64], cvs: &[[f64; 4]]) -> (Vec<f64>, Vec<[f64; 4]>) {
    let mut knots = Vec::new();
    for (i, &k) in full.iter().enumerate() {
        knots.push(k);
        if full.get(i + 1) != Some(&k) {
            knots.push(k);
        }
    }
    let count = knots.len() - p - 2;
    let points = (0..count)
        .map(|i| {
            let at = &knots[i + 1..=i + p + 1];
            // A span between the first and the last of them, or one next to them if they are
            // one knot.
            let (lo, hi) = (at[0], at[p]);
            let span = (p..cvs.len())
                .find(|&k| {
                    let (a, b) = (full[k], full[k + 1]);
                    a < b && (a >= lo && b <= hi || lo == hi && (a == lo || b == lo))
                })
                .expect("a clamped curve");
            let mut mean = [0.0; 4];
            for out in 0..=p {
                let rest: Vec<f64> = (0..=p).filter(|&j| j != out).map(|j| at[j]).collect();
                let q = blossom(p, full, cvs, span, &rest);
                for (m, q) in mean.iter_mut().zip(q) {
                    *m += q / (p + 1) as f64;
                }
            }
            mean
        })
        .collect();
    (knots, points)
}

/// The blossom at `at` (`p` parameters) of the piece over `[full[k], full[k + 1]]`.
fn blossom(p: usize, full: &[f64], cvs: &[[f64; 4]], k: usize, at: &[f64]) -> [f64; 4] {
    let mut d = cvs[k - p..=k].to_vec();
    for (r, &t) in at.iter().enumerate() {
        for j in (r + 1..=p).rev() {
            let (a, b) = (full[k - p + j], full[k + j - r]);
            let s = (t - a) / (b - a);
            d[j] = std::array::from_fn(|c| (1.0 - s) * d[j - 1][c] + s * d[j][c]);
        }
    }
    d[p]
}

/// The ribbon between `c` and its offset on the side of `at`.
pub fn ribbon(c: &Nc, at: P3, r: &Request) -> Result<Ribbon, String> {
    ribbon_of(c, at, r, false)
}

/// RibbonOffset (#1910): the ribbon between a CLOSED curve and its closed offset on the side
/// of `at`, all the way round. The first and last faces share one straight seam edge at the
/// curve's start. ThroughPoint, BothSides and Loose are not offered and are refused.
pub fn ribbon_closed(c: &Nc, at: P3, r: &Request) -> Result<Ribbon, String> {
    ribbon_of(c, at, r, true)
}

fn ribbon_of(c: &Nc, at: P3, r: &Request, closed: bool) -> Result<Ribbon, String> {
    if !(r.distance > 0.0 && r.distance.is_finite() && at.iter().all(|x| x.is_finite())) {
        return Err("the distance must be above 0".into());
    }
    let size = points(c)
        .iter()
        .flat_map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
        .fold(1.0f64, |m, x| m.max(x.abs()));
    let touch = TOUCH * size;
    let is_closed = c.closed() || dist(c.start(), c.end()) <= touch;
    if is_closed && !closed {
        return Err("the curve is closed; only open curves are implemented".into());
    }
    if closed && !is_closed {
        return Err("the curve is open; RibbonOffset takes a closed curve".into());
    }
    if closed && (r.through_point || r.both_sides || r.loose) {
        return Err(
            "ThroughPoint, BothSides and Loose are not implemented for a closed curve".into(),
        );
    }
    let job = Job {
        c,
        parts: parts(c)?,
        n: offset_normal(c, r.normal),
        touch,
        r,
        closed,
    };
    let (sign, near, q) = job.pick(at)?;
    let distance = if r.through_point {
        job.through(sign, near, q)?
    } else {
        r.distance
    };
    let mut sides = vec![(sign, job.side(sign * distance)?)];
    if r.both_sides {
        sides.push((-sign, job.side(-sign * distance)?));
    }
    // A loose offset has gaps at the corners: a shell for each stretch without one.
    let count = job.parts.len();
    let mut breaks = vec![0];
    for i in 1..count {
        let apart = |s: &Side| {
            r.loose && dist(s.rulings[i - 1].outer.end(), s.rulings[i].outer.start()) > touch
        };
        if sides.iter().any(|(_, s)| apart(s)) {
            breaks.push(i);
        }
    }
    breaks.push(count);
    let shells = breaks
        .windows(2)
        .map(|w| {
            let of: Vec<(f64, &[Ruling])> = sides
                .iter()
                .map(|(sign, s)| {
                    let all = &s.rulings[..];
                    (
                        *sign,
                        if breaks.len() == 2 {
                            all
                        } else {
                            &all[w[0]..w[1]]
                        },
                    )
                })
                .collect();
            job.shell(w[0], w[1], &of)
        })
        .collect::<Result<_, _>>()?;
    let deviation = sides
        .iter()
        .filter_map(|(_, s)| s.deviation)
        .reduce(f64::max);
    Ok(Ribbon {
        shells,
        distance,
        deviation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offset_corners::CORNER_SMOOTH;

    const PLAIN: Request = Request {
        distance: 2.0,
        through_point: false,
        both_sides: false,
        loose: false,
        corner: CORNER_SHARP,
        tolerance: 1e-3,
        normal: None,
    };

    fn polyline(p: &[P3]) -> Nc {
        Nc::polyline(p)
    }

    fn cubic(p: [P3; 4]) -> Nc {
        Nc {
            kind: 0,
            degree: 3,
            rational: false,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            cvs: p.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
        }
    }

    /// The quarter circle of radius `r` about the origin, from +X to +Y.
    fn quarter(r: f64) -> Nc {
        let w = 0.5f64.sqrt();
        Nc {
            kind: 0,
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![r, 0.0, 0.0, 1.0, r * w, r * w, 0.0, w, 0.0, r, 0.0, 1.0],
        }
    }

    /// A line of 4 along X and then a quarter circle of radius 2 up; tangent where they meet
    /// unless `tip` tilts the line.
    fn line_and_arc(tip: f64) -> Nc {
        let w = 0.5f64.sqrt();
        Nc {
            kind: 0,
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            cvs: [
                [-4.0, tip, 1.0],
                [-2.0, 0.5 * tip, 1.0],
                [0.0, 0.0, 1.0],
                [2.0, 0.0, w],
                [2.0, 2.0, 1.0],
            ]
            .iter()
            .flat_map(|p| [p[0] * p[2], p[1] * p[2], 0.0, p[2]])
            .collect(),
        }
    }

    fn row(f: &Face, k: usize) -> Nc {
        Nc {
            kind: 0,
            degree: f.degree,
            rational: f.rational,
            knots: f.knots.clone(),
            cvs: f.rows[k].iter().flatten().copied().collect(),
        }
    }

    /// The area of the face, from its control points alone.
    fn area(f: &Face) -> f64 {
        const N: usize = 400;
        let (a, b) = (row(f, 0), row(f, 1));
        let at = |c: &Nc, i: usize| {
            let (t0, t1) = c.domain();
            c.view()
                .unwrap()
                .point(t0 + (t1 - t0) * i as f64 / N as f64)
        };
        let tri = |p: P3, q: P3, r: P3| {
            let n = cross(sub(q, p), sub(r, p));
            0.5 * dot(n, n).sqrt()
        };
        (0..N)
            .map(|i| {
                let (p, q, r, s) = (at(&a, i), at(&a, i + 1), at(&b, i + 1), at(&b, i));
                tri(p, q, r) + tri(p, r, s)
            })
            .sum()
    }

    /// The mean normal of the face as it is turned, from its corners.
    fn up(f: &Face) -> f64 {
        let mid = |c: &Nc| {
            let (t0, t1) = c.domain();
            [t0, 0.5 * (t0 + t1), t1].map(|t| c.view().unwrap().point(t))
        };
        let ([a, _, b], [c, _, d]) = (mid(&row(f, 0)), mid(&row(f, 1)));
        let z = cross(sub(d, a), sub(c, b))[2];
        if f.reversed {
            -z
        } else {
            z
        }
    }

    /// Every edge starts and ends at its vertices, and is used as often as `naked` says.
    fn check(s: &Shell, naked: usize) {
        let mut used = vec![0; s.edges.len()];
        for f in &s.faces {
            let ends = |c: &Nc| [c.start(), c.end()];
            let edge = |k: usize| s.edges[k].ends.map(|v| s.vertices[v]);
            let near = |a: [P3; 2], b: [P3; 2]| {
                assert!(dist(a[0], b[0]).max(dist(a[1], b[1])) < 1e-9, "{a:?} {b:?}");
            };
            let [end, outer, start] = f.others;
            let (inside, outside) = (ends(&row(f, 0)), ends(&row(f, 1)));
            near(outside, edge(outer));
            near([inside[1], outside[1]], edge(end));
            near([inside[0], outside[0]], edge(start));
            match f.base {
                Ok(e) => {
                    near(inside, edge(e));
                    used[e] += 1;
                }
                Err(v) => near(inside, [s.vertices[v]; 2]),
            }
            for e in f.others {
                used[e] += 1;
            }
            assert!(up(f) > 0.0, "{f:?}");
        }
        for e in &s.edges {
            let (a, b) = (s.vertices[e.ends[0]], s.vertices[e.ends[1]]);
            assert!(dist(e.curve.start(), a).max(dist(e.curve.end(), b)) < 1e-9);
        }
        assert!(used.iter().all(|&n| n == 1 || n == 2), "{used:?}");
        assert_eq!(used.iter().filter(|&&n| n == 1).count(), naked);
    }

    fn one(c: &Nc, at: P3, r: &Request, naked: usize) -> Shell {
        let mut b = ribbon(c, at, r).unwrap();
        assert_eq!(b.shells.len(), 1);
        let s = b.shells.pop().unwrap();
        check(&s, naked);
        s
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9 * b.abs().max(1.0), "{a} is not {b}");
    }

    /// The full circle of radius `r` about the origin (openNURBS' 9-point form).
    fn full_circle(r: f64) -> Nc {
        let w = 0.5f64.sqrt();
        let p = [
            [1.0, 0.0, 1.0],
            [1.0, 1.0, w],
            [0.0, 1.0, 1.0],
            [-1.0, 1.0, w],
            [-1.0, 0.0, 1.0],
            [-1.0, -1.0, w],
            [0.0, -1.0, 1.0],
            [1.0, -1.0, w],
            [1.0, 0.0, 1.0],
        ];
        Nc {
            kind: 0,
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            cvs: p
                .iter()
                .flat_map(|q| [q[0] * r * q[2], q[1] * r * q[2], 0.0, q[2]])
                .collect(),
        }
    }

    /// RibbonOffset (#1910) acceptance: a circle of radius 10 offset outward by 2 is ONE
    /// exact flat rational face between the circles of radius 10 and 12, closed round by a
    /// seam edge that the face uses twice; only the two circles are naked.
    #[test]
    fn ribbon_closed_of_a_circle_is_an_exact_annulus() {
        let c = full_circle(10.0);
        let r = Request {
            distance: 2.0,
            ..PLAIN
        };
        let b = ribbon_closed(&c, [20.0, 0.0, 0.0], &r).unwrap();
        assert_eq!((b.shells.len(), b.deviation), (1, None));
        let s = &b.shells[0];
        // `check` cannot judge the facing of a face whose rows close on themselves.
        assert_eq!((s.faces.len(), s.edges.len(), s.vertices.len()), (1, 3, 2));
        let f = &s.faces[0];
        assert!(f.rational);
        // The seam (the start and end rungs) is one edge.
        assert_eq!(f.others[0], f.others[2]);
        for (k, radius) in [(0, 10.0), (1, 12.0)] {
            let e = row(f, k);
            for i in 0..=40 {
                let (t0, t1) = e.domain();
                let p = e.view().unwrap().point(t0 + (t1 - t0) * i as f64 / 40.0);
                close(dot(p, p).sqrt(), radius);
                assert_eq!(p[2], 0.0);
            }
        }
        // The picked side inward gives radius 8.
        let b = ribbon_closed(&c, [5.0, 0.0, 0.0], &r).unwrap();
        let e = row(&b.shells[0].faces[0], 1);
        let p = e.view().unwrap().point(0.5);
        close(dot(p, p).sqrt(), 8.0);
    }

    /// A closed rectangle: four flat faces, each joined to the next, the last to the first;
    /// the open-curve Ribbon still refuses it, and RibbonOffset refuses an open curve.
    #[test]
    fn ribbon_closed_of_a_rectangle_joins_all_the_way_round() {
        let c = polyline(&[
            [0.0; 3],
            [10.0, 0.0, 0.0],
            [10.0, 6.0, 0.0],
            [0.0, 6.0, 0.0],
            [0.0; 3],
        ]);
        let b = ribbon_closed(&c, [-5.0, 3.0, 0.0], &PLAIN).unwrap();
        let s = &b.shells[0];
        assert_eq!(s.faces.len(), 4);
        check(s, 8);
        let total: f64 = s.faces.iter().map(area).sum();
        // (14 x 10) - (10 x 6).
        close(total, 80.0);
        assert!(ribbon(&c, [-5.0, 3.0, 0.0], &PLAIN)
            .unwrap_err()
            .contains("closed"));
        let open = polyline(&[[0.0; 3], [10.0, 0.0, 0.0]]);
        assert!(ribbon_closed(&open, [3.0, 7.0, 0.0], &PLAIN)
            .unwrap_err()
            .contains("open"));
        let both = Request {
            both_sides: true,
            ..PLAIN
        };
        assert!(ribbon_closed(&c, [-5.0, 3.0, 0.0], &both)
            .unwrap_err()
            .contains("not implemented"));
    }

    #[test]
    fn a_line_gives_a_rectangle_on_the_picked_side() {
        let c = polyline(&[[0.0; 3], [10.0, 0.0, 0.0]]);
        let s = one(&c, [3.0, 7.0, 0.0], &PLAIN, 4);
        assert_eq!(s.faces.len(), 1);
        close(area(&s.faces[0]), 20.0);
        assert_eq!(s.vertices[2..], [[0.0, 2.0, 0.0], [10.0, 2.0, 0.0]]);
        assert_eq!((s.faces[0].degree, s.faces[0].rational), (1, false));
        let s = one(&c, [3.0, -7.0, 0.0], &PLAIN, 4);
        assert_eq!(s.vertices[2..], [[0.0, -2.0, 0.0], [10.0, -2.0, 0.0]]);
        assert!(s.faces[0].reversed);
    }

    #[test]
    fn an_arc_stays_an_exact_rational_strip() {
        let r = Request {
            distance: 1.0,
            ..PLAIN
        };
        let s = one(&quarter(5.0), [9.0, 9.0, 0.0], &r, 4);
        let f = &s.faces[0];
        assert_eq!((f.degree, f.rational, f.rows[0].len()), (2, true, 3));
        assert_eq!(ribbon(&quarter(5.0), [9.0; 3], &r).unwrap().deviation, None);
        for (k, radius) in [(0, 5.0), (1, 6.0)] {
            let c = row(f, k);
            for i in 0..=20 {
                let p = c.view().unwrap().point(i as f64 / 20.0);
                close(dot(p, p).sqrt(), radius);
            }
        }
        let e = ribbon(
            &quarter(5.0),
            [1.0, 1.0, 0.0],
            &Request { distance: 6.0, ..r },
        );
        assert!(e.unwrap_err().contains("degenerate"));
    }

    #[test]
    fn a_corner_gets_a_face_of_its_own_unless_it_is_sharp() {
        let c = polyline(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]);
        let corner = |corner| Request { corner, ..PLAIN };
        let outside = [12.0, -2.0, 0.0];
        for (style, faces, wedge) in [
            (CORNER_SHARP, 2, None),
            (CORNER_ROUND, 3, Some((2, std::f64::consts::PI))),
            (CORNER_CHAMFER, 3, Some((1, 2.0))),
            (CORNER_SMOOTH, 3, None),
        ] {
            let s = one(&c, outside, &corner(style), faces + 4);
            assert_eq!(s.faces.len(), faces, "{style}");
            if let Some((degree, size)) = wedge {
                assert_eq!(s.faces[1].base, Err(1));
                assert_eq!(s.faces[1].degree, degree);
                assert!(
                    (area(&s.faces[1]) - size).abs() < 1e-4,
                    "{}",
                    area(&s.faces[1])
                );
            }
            // Inside the corner every style is trimmed the same.
            let s = one(&c, [5.0, 5.0, 0.0], &corner(style), 6);
            assert_eq!(s.faces.len(), 2);
            close(area(&s.faces[0]) + area(&s.faces[1]), 36.0);
        }
    }

    #[test]
    fn both_sides_share_the_curve() {
        let r = Request {
            both_sides: true,
            corner: CORNER_ROUND,
            ..PLAIN
        };
        let s = one(
            &polyline(&[[0.0; 3], [10.0, 0.0, 0.0]]),
            [0.0, 1.0, 0.0],
            &r,
            6,
        );
        assert_eq!((s.faces.len(), s.vertices.len()), (2, 6));
        close(s.faces.iter().map(area).sum(), 40.0);
        let bent = polyline(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]);
        let s = one(&bent, [0.0, 1.0, 0.0], &r, 9);
        assert_eq!(s.faces.len(), 5);
    }

    #[test]
    fn a_line_and_an_arc_get_a_face_each() {
        for corner in [CORNER_SHARP, CORNER_ROUND] {
            let r = Request {
                distance: 1.0,
                corner,
                ..PLAIN
            };
            // Tangent, on both sides of the arc.
            for (at, arc) in [([0.0, 1.0, 0.0], 1.5), ([0.0, -1.0, 0.0], 2.5)] {
                let s = one(&line_and_arc(0.0), at, &r, 6);
                assert_eq!(s.faces.len(), 2);
                close(area(&s.faces[0]), 4.0);
                let want = arc * std::f64::consts::FRAC_PI_2;
                assert!((area(&s.faces[1]) - want).abs() < 1e-4);
                assert_eq!(s.faces[1].degree, 2);
            }
        }
        // With a corner between them: Round only.
        let (c, at) = (line_and_arc(1.0), [0.0, -1.0, 0.0]);
        let round = Request {
            corner: CORNER_ROUND,
            ..PLAIN
        };
        assert_eq!(one(&c, at, &round, 7).faces.len(), 3);
        assert!(ribbon(&c, at, &PLAIN)
            .unwrap_err()
            .contains("at an arc yet"));
        // Inside that corner nothing opens.
        let near = Request {
            distance: 1.0,
            ..PLAIN
        };
        assert_eq!(one(&c, [-1.0, 1.0, 0.0], &near, 6).faces.len(), 2);
        // Nothing is left of the arc.
        assert_eq!(ribbon(&c, [-1.0, 1.0, 0.0], &PLAIN).unwrap_err(), GONE);
    }

    #[test]
    fn a_free_form_curve_says_how_far_its_offset_is_off() {
        let p = [[0.0; 3], [3.0, 2.0, 0.0], [6.0, -1.0, 0.0], [9.0, 1.0, 0.0]];
        let c = cubic(p);
        let r = Request {
            distance: 0.5,
            ..PLAIN
        };
        let b = ribbon(&c, [4.0, 5.0, 0.0], &r).unwrap();
        assert!(b.deviation.is_some_and(|d| d > 0.0 && d <= 1e-3), "{b:?}");
        check(&b.shells[0], 4);
        let f = &b.shells[0].faces[0];
        for i in 0..=40 {
            let t = i as f64 / 40.0;
            let [a, o] = [0, 1].map(|k| row(f, k).view().unwrap().point(t));
            // The curve itself, unchanged, and straight across at right angles to it.
            assert!(dist(a, c.view().unwrap().point(t)) < 1e-12);
            let want = along(a, cross([0.0, 0.0, 1.0], c.tangent(t).unwrap()), 0.5);
            assert!(dist(o, want) < 1e-3, "{o:?} {want:?}");
        }
        // Loose keeps the control points.
        let loose = Request { loose: true, ..r };
        let s = one(&c, [4.0, 5.0, 0.0], &loose, 4);
        assert_eq!(s.faces[0].rows[1].len(), 4);
        // A tight bend folds.
        let hook = cubic([[0.0; 3], [4.0, 4.0, 0.0], [-3.0, 4.0, 0.0], [1.0, 0.0, 0.0]]);
        let e = ribbon(&hook, [0.5, 1.0, 0.0], &Request { distance: 1.5, ..r });
        assert!(e.is_err(), "{e:?}");
    }

    #[test]
    fn a_quadratic_gets_the_degree_of_its_offset_exactly() {
        let c = Nc {
            kind: 0,
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0, 3.0, 3.0],
            cvs: [
                [0.0, 0.0, 1.0],
                [2.0, 3.0, 2.0],
                [5.0, 3.0, 1.0],
                [7.0, 3.0, 0.5],
                [9.0, 0.0, 1.0],
            ]
            .iter()
            .flat_map(|p| [p[0] * p[2], p[1] * p[2], 0.0, p[2]])
            .collect(),
        };
        let mut twice = c.clone();
        twice.knots = vec![0.0, 0.0, 1.0, 2.0, 3.0, 3.0];
        for c in [c, twice] {
            for degree in [3, 5] {
                let mut full = vec![0.0];
                full.extend(&c.knots);
                full.push(3.0);
                let mut cvs = points(&c);
                for p in 2..degree {
                    (full, cvs) = elevated(p, &full, &cvs);
                }
                let up = Nc {
                    degree,
                    knots: full[1..full.len() - 1].to_vec(),
                    cvs: cvs.into_iter().flatten().collect(),
                    ..c.clone()
                };
                for i in 0..=60 {
                    let t = i as f64 / 20.0;
                    let (a, b) = (c.view().unwrap().point(t), up.view().unwrap().point(t));
                    assert!(dist(a, b) < 1e-12, "{degree} {t} {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn one_set_of_knots_changes_neither_curve() {
        let a = cubic([[0.0; 3], [1.0, 2.0, 0.0], [3.0, 2.0, 1.0], [4.0, 0.0, 0.0]]);
        let b = Nc {
            kind: 0,
            degree: 2,
            rational: false,
            knots: vec![5.0, 5.0, 6.0, 6.0, 9.0, 9.0],
            cvs: (0..5)
                .flat_map(|i| [i as f64, (i * i % 3) as f64, 1.0, 1.0])
                .collect(),
        };
        let (degree, knots, rows) = same_knots(&a, &b).unwrap();
        assert_eq!((degree, rows[0].len()), (3, rows[1].len()));
        let [ra, rb] = rows.map(|r| Nc {
            kind: 0,
            degree,
            rational: false,
            knots: knots.clone(),
            cvs: r.into_iter().flatten().collect(),
        });
        for i in 0..=50 {
            let s = i as f64 / 50.0;
            let at = |c: &Nc, t: f64| c.view().unwrap().point(t);
            assert!(dist(at(&a, s), at(&ra, s)) < 1e-12);
            assert!(dist(at(&b, 5.0 + 4.0 * s), at(&rb, s)) < 1e-12);
        }
    }

    #[test]
    fn a_loose_polyline_breaks_apart_at_its_corners() {
        let c = polyline(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]);
        let r = Request {
            loose: true,
            both_sides: true,
            ..PLAIN
        };
        let b = ribbon(&c, [5.0, 5.0, 0.0], &r).unwrap();
        assert_eq!(b.shells.len(), 2);
        for s in &b.shells {
            check(s, 6);
            close(s.faces.iter().map(area).sum(), 40.0);
        }
        // Tangent pieces stay together.
        let r = Request {
            distance: 1.0,
            both_sides: false,
            ..r
        };
        assert_eq!(
            one(&line_and_arc(0.0), [0.0, 1.0, 0.0], &r, 6).faces.len(),
            2
        );
    }

    #[test]
    fn through_a_point_gives_the_width_that_reaches_it() {
        let c = polyline(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]);
        for (corner, at, want) in [
            (CORNER_SHARP, [4.0, -3.0, 0.0], 3.0),
            (CORNER_SHARP, [4.0, 1.5, 0.0], 1.5),
            (CORNER_SHARP, [13.0, -2.0, 0.0], 3.0),
            (CORNER_CHAMFER, [12.0, -1.0, 0.0], 3.0),
            (CORNER_ROUND, [13.0, -4.0, 0.0], 5.0),
        ] {
            let r = Request {
                through_point: true,
                corner,
                ..PLAIN
            };
            let b = ribbon(&c, at, &r).unwrap();
            assert!(
                (b.distance - want).abs() < 1e-7,
                "{corner} {at:?} {}",
                b.distance
            );
        }
        // Off the plane counts as its foot in the plane.
        let r = Request {
            through_point: true,
            ..PLAIN
        };
        close(
            ribbon(&quarter(5.0), [7.0, 0.0, 9.0], &r).unwrap().distance,
            2.0,
        );
    }

    #[test]
    fn what_has_no_ribbon_is_refused() {
        let open = [
            [0.0; 3],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let why = |p: &[P3], at: P3, r: &Request| ribbon(&polyline(p), at, r).unwrap_err();
        assert!(why(&open, [5.0, 1.0, 0.0], &PLAIN).contains("closed"));
        assert!(why(&open[..2], [5.0, 0.0, 3.0], &PLAIN).contains("beside the curve"));
        assert!(why(&open[..2], [12.0, 0.0, 0.0], &PLAIN).contains("beside the curve"));
        // The short piece between two inner corners goes.
        let slot = [[0.0; 3], [0.0, 9.0, 0.0], [3.0, 9.0, 0.0], [3.0, 0.0, 0.0]];
        assert_eq!(why(&slot, [1.0, 2.0, 0.0], &PLAIN), GONE);
        let r = Request {
            distance: 1.0,
            ..PLAIN
        };
        assert!(ribbon(&polyline(&slot), [1.0, 2.0, 0.0], &r).is_ok());
        // Back along itself.
        let back = [[0.0; 3], [9.0, 0.0, 0.0], [4.0, 0.0, 0.0]];
        assert!(why(&back, [1.0, 1.0, 0.0], &PLAIN).contains("turns back"));
        // A corner where a free-form piece starts.
        let mut c = line_and_arc(1.0);
        c.cvs[13] += 0.3;
        assert!(ribbon(&c, [0.0, -1.0, 0.0], &PLAIN)
            .unwrap_err()
            .contains("free-form piece"));
        for d in [0.0, -1.0, f64::NAN] {
            assert!(why(
                &open[..2],
                [5.0, 1.0, 0.0],
                &Request {
                    distance: d,
                    ..PLAIN
                }
            )
            .contains("above 0"));
        }
    }

    #[test]
    fn the_plane_can_be_given() {
        let c = polyline(&[[0.0; 3], [10.0, 0.0, 0.0]]);
        let r = Request {
            normal: Some([0.0, 3.0, 0.0]),
            ..PLAIN
        };
        let b = ribbon(&c, [5.0, 0.0, 4.0], &r).unwrap();
        assert_eq!(b.shells[0].vertices[2], [0.0, 0.0, 2.0]);
    }

    #[test]
    fn the_description_names_every_part() {
        let c = polyline(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]);
        let r = Request {
            corner: CORNER_ROUND,
            ..PLAIN
        };
        let s = one(&c, [12.0, -2.0, 0.0], &r, 7);
        // The corner's arc is the one edge that is not straight.
        let wires = s.wires();
        assert_eq!(wires.iter().filter(|w| w.len() == 2).count(), 8);
        let arc = wires.iter().find(|w| w.len() > 2).unwrap();
        assert!(arc.len() >= 25);
        for p in arc {
            close(dist(*p, [10.0, 0.0, 0.0]), 2.0);
        }
        let text = s.describe(1e-9);
        assert!(
            text.starts_with("ONBREP 1\ntol 1e-9\nvertices 7 "),
            "{text}"
        );
        assert!(text.contains("\nedges 9\n") && text.contains("\nfaces 3\n"));
        // The corner's side without an edge names its vertex.
        assert_eq!(text.matches(" -1 0 1 2 0 2 2").count(), 1, "{text}");
    }
}
