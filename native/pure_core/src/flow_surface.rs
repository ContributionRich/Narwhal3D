//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The map of `FlowAlongSrf` (#94): what lies beside a base surface goes to the same place
//! beside a target surface. A place is the parameters of the nearest point of the base, as
//! fractions of its domain, and the height above it along the normal.
//!
//! The picked corners of the two surfaces belong together, and from there the sides are
//! taken in the order that turns about the normal. So the target can be turned in four
//! ways, and nothing is ever mirrored: above the base is above the target.
//!
//! Between two surfaces that are parallelograms with even parameters the map is affine
//! (`Flow::affine`), exact for every object. Any other image of a curve or surface is a
//! NURBS within the tolerance only.
use crate::mapped_fit::{self, fit_image, with_points, Mapped, Net, Shape};
use std::cell::Cell;

type P3 = [f64; 3];

/// Why nothing is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Part of the object is not above or below the base: it is this far beside it, or more.
    Beside,
    /// The base or the target has no normal at a place of the object.
    Normal,
    /// The object crosses the seam of a closed base, which is no seam of the target.
    Seam,
    Net(mapped_fit::Refusal),
}

/// The parameters within this part of the domain of a seam lie on it.
const ON_SEAM: f64 = 1e-9;
/// How far a place on a seam is moved into the object, to see on which side that is.
const NUDGE: f64 = 1e-3;
/// Seeds of the search for the nearest point in one span.
const SEEDS: usize = 4;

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

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `p` and `t` times `d`.
fn on(p: P3, d: P3, t: f64) -> P3 {
    std::array::from_fn(|c| p[c] + t * d[c])
}

/// The normal of two directions, `None` where they make none.
fn normal(u: P3, v: P3) -> Option<P3> {
    let n = cross(u, v);
    let (l, most) = (dot(n, n).sqrt(), (dot(u, u) * dot(v, v)).sqrt());
    (l.is_finite() && l > 1e-10 * most).then(|| n.map(|x| x / l))
}

fn matrix(columns: [P3; 3], from: P3, to: P3) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        let turned: f64 = (0..3).map(|c| columns[c][r] * from[c]).sum();
        (0..3).for_each(|c| m[4 * r + c] = columns[c][r]);
        m[4 * r + 3] = to[r] - turned;
    }
    m[15] = 1.0;
    m
}

/// The linear map that takes `from` to `to`, as columns.
fn linear(from: [P3; 3], to: [P3; 3]) -> Option<[P3; 3]> {
    let [a, b, c] = from;
    let volume = dot(a, cross(b, c));
    (volume.is_finite() && volume != 0.0).then_some(())?;
    // The rows of the inverse of `from`.
    let back = [cross(b, c), cross(c, a), cross(a, b)].map(|r| r.map(|x| x / volume));
    Some(std::array::from_fn(|k| {
        std::array::from_fn(|r| (0..3).map(|i| to[i][r] * back[i][k]).sum())
    }))
}

/// One of the two surfaces.
struct Side<'a> {
    on: Shape<'a>,
    domain: [[f64; 2]; 2],
    /// 0 to 3: the corners (0, 0), (1, 0), (1, 1) and (0, 1) of the domain.
    corner: usize,
    /// The first corner and the two sides from it, when the surface is just that.
    even: Option<[P3; 3]>,
    /// The two edges of a direction are one.
    closed: [bool; 2],
    /// How large the numbers are.
    size: f64,
}

impl<'a> Side<'a> {
    fn new(net: &'a Net, corner: usize) -> Option<Self> {
        let on = Shape::new(net).filter(|_| net.count[1] > 1 && corner < 4)?;
        let (domain, [m, n]) = (on.domain(), net.count);
        let p: Vec<P3> = net
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        let size = p.iter().flatten().fold(0.0f64, |a, x| a.max(x.abs()));
        let near = |a: P3, b: P3| mapped_fit::apart(a, b) <= 1e-12 * size;
        let flat = net.cvs.chunks_exact(4).all(|h| h[3] == net.cvs[3]);
        let [u0, v0] = domain.map(|d| d[0]);
        let first = on.point([u0, v0]);
        let sides = [[domain[0][1], v0], [u0, domain[1][1]]].map(|q| sub(on.point(q), first));
        let sites = on.sites();
        let part = |d: usize, k: usize| {
            let [lo, hi] = domain[d];
            (sites[d][k] - lo) / (hi - lo)
        };
        let place = |i, j| self::on(self::on(first, sides[0], part(0, i)), sides[1], part(1, j));
        let even = flat
            && normal(sides[0], sides[1]).is_some()
            && (0..m).all(|i| (0..n).all(|j| near(p[i * n + j], place(i, j))));
        let weight = |i: usize, j: usize| net.cvs[4 * (i * n + j) + 3];
        let same = |a: (usize, usize), b: (usize, usize)| {
            near(p[a.0 * n + a.1], p[b.0 * n + b.1])
                && (weight(a.0, a.1) - weight(b.0, b.1)).abs() <= 1e-12 * weight(a.0, a.1)
        };
        let closed = [
            (0..n).all(|j| same((0, j), (m - 1, j))),
            (0..m).all(|i| same((i, 0), (i, n - 1))),
        ];
        Some(Self {
            on,
            domain,
            corner,
            even: even.then_some([first, sides[0], sides[1]]),
            closed,
            size,
        })
    }

    /// The parts of the domain for the distances from the corner along the sides.
    fn out(&self, [a, b]: [f64; 2]) -> [f64; 2] {
        match self.corner {
            0 => [a, b],
            1 => [1.0 - b, a],
            2 => [1.0 - a, 1.0 - b],
            _ => [b, 1.0 - a],
        }
    }

    fn back(&self, [s, t]: [f64; 2]) -> [f64; 2] {
        match self.corner {
            0 => [s, t],
            1 => [t, 1.0 - s],
            2 => [1.0 - s, 1.0 - t],
            _ => [1.0 - t, s],
        }
    }

    /// The direction of the first side at a point, from the derivatives there.
    fn first(&self, u: P3, v: P3) -> P3 {
        match self.corner {
            0 => u,
            1 => v,
            2 => u.map(|x| -x),
            _ => v.map(|x| -x),
        }
    }

    fn parameters(&self, part: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|d| {
            let [lo, hi] = self.domain[d];
            ((1.0 - part[d]) * lo + part[d] * hi).clamp(lo, hi)
        })
    }

    /// The point, the first direction (of length 1) and the normal at a part of the domain.
    fn frame(&self, part: [f64; 2]) -> Option<[P3; 3]> {
        let [p, u, v, ..] = self.on.jet(self.parameters(part));
        let n = normal(u, v)?;
        let a = self.first(u, v);
        let l = dot(a, a).sqrt();
        Some([p, a.map(|x| x / l), n])
    }
}

/// A place beside the base.
#[derive(Clone, Copy)]
struct Place {
    part: [f64; 2],
    height: f64,
    /// How far the point is from the normal there.
    beside: f64,
}

/// The map from beside one surface to beside another.
pub struct Flow<'a> {
    base: Side<'a>,
    target: Side<'a>,
    /// Points of the base and their parts of the domain, to search from.
    seeds: Vec<(P3, [f64; 2])>,
    tolerance: f64,
    /// What was found since the object was begun.
    beside: Cell<f64>,
    flat: Cell<bool>,
}

impl<'a> Flow<'a> {
    /// `None` for what is no surface. The corners are 0 to 3 for the parameters (0, 0),
    /// (1, 0), (1, 1) and (0, 1) of a domain from 0 to 1.
    pub fn new(base: (&'a Net, usize), target: (&'a Net, usize), tolerance: f64) -> Option<Self> {
        let (base, target) = (Side::new(base.0, base.1)?, Side::new(target.0, target.1)?);
        (tolerance > 0.0 && tolerance.is_finite()).then_some(())?;
        let mut seeds = Vec::new();
        if base.even.is_none() {
            let [us, vs] = [0, 1].map(|d| {
                let ([lo, hi], breaks) = (base.domain[d], &base.on.breaks()[d]);
                let inside = |w: &[f64]| {
                    let (a, b) = (w[0], w[1]);
                    (0..SEEDS).map(move |i| a + (b - a) * i as f64 / SEEDS as f64)
                };
                let mut at: Vec<f64> = breaks.windows(2).flat_map(inside).collect();
                at.push(hi);
                at.into_iter()
                    .map(|t| (t - lo) / (hi - lo))
                    .collect::<Vec<_>>()
            });
            for u in &us {
                let row = vs.iter().map(|v| [*u, *v]);
                seeds.extend(row.map(|q| (base.on.point(base.parameters(q)), q)));
            }
        }
        Some(Self {
            base,
            target,
            seeds,
            tolerance,
            beside: Cell::new(0.0),
            flat: Cell::new(false),
        })
    }

    /// The map itself when it is affine, as a row-major matrix.
    pub fn affine(&self) -> Option<[f64; 16]> {
        let frame = |s: &Side| {
            let [first, u, v] = s.even?;
            let at = |[a, b]: [f64; 2]| on(on(first, u, a), v, b);
            let corner = at(s.out([0.0, 0.0]));
            let [a, b] = [[1.0, 0.0], [0.0, 1.0]].map(|q| sub(at(s.out(q)), corner));
            Some((corner, [a, b, normal(a, b)?]))
        };
        let ((from, a), (to, b)) = (frame(&self.base)?, frame(&self.target)?);
        Some(matrix(linear(a, b)?, from, to))
    }

    /// The nearest point of the base from one start: Newton's method for the squared
    /// distance, by the slope alone where the surface is hollow to the point.
    fn descend(&self, p: P3, start: [f64; 2]) -> ([f64; 2], f64) {
        let s = &self.base;
        let wide = s.domain.map(|[lo, hi]| hi - lo);
        let far = |q: [f64; 2]| {
            let r = sub(s.on.point(s.parameters(q)), p);
            dot(r, r)
        };
        let (mut at, mut best) = (start, far(start));
        // What rounding makes of a squared distance.
        let small = |d: f64| 1e-14 * d + 1e-15 * s.size * d.sqrt() + 1e-30 * s.size * s.size;
        for _ in 0..60 {
            let [q, u, v, uu, uv, vv] = s.on.jet(s.parameters(at));
            let r = sub(q, p);
            let (u, v) = (u.map(|x| x * wide[0]), v.map(|x| x * wide[1]));
            let g = [dot(r, u), dot(r, v)];
            let gauss = [dot(u, u), dot(u, v), dot(v, v)];
            let bend = [
                dot(r, uu) * wide[0] * wide[0],
                dot(r, uv) * wide[0] * wide[1],
                dot(r, vv) * wide[1] * wide[1],
            ];
            // At an edge that holds the point back the other direction is free.
            let held: [bool; 2] =
                std::array::from_fn(|d| at[d] <= 0.0 && g[d] > 0.0 || at[d] >= 1.0 && g[d] < 0.0);
            let step = |h: [f64; 3]| -> Option<[f64; 2]> {
                let [a, b, c] = h;
                let step = match held {
                    [true, true] => return None,
                    [true, false] => [0.0, -g[1] / c],
                    [false, true] => [-g[0] / a, 0.0],
                    _ => {
                        let det = a * c - b * b;
                        (det > 1e-14 * a * c).then_some(())?;
                        [(b * g[1] - c * g[0]) / det, (b * g[0] - a * g[1]) / det]
                    }
                };
                let down = step[0] * g[0] + step[1] * g[1] < 0.0;
                (down && step.iter().all(|x| x.is_finite())).then_some(step)
            };
            let full = std::array::from_fn(|k| gauss[k] + bend[k]);
            let Some(step) = step(full).or_else(|| step(gauss)) else {
                break;
            };
            let mut share = 1.0;
            let next = loop {
                let q: [f64; 2] =
                    std::array::from_fn(|d| (at[d] + share * step[d]).clamp(0.0, 1.0));
                let there = far(q);
                if there < best {
                    break Some((q, there));
                }
                // So short a step no longer shows in the distance, but still in the place.
                if share == 1.0 && there <= best + small(best) {
                    at = q;
                    break None;
                }
                share *= 0.5;
                if share < 1e-9 {
                    break None;
                }
            };
            let Some((q, there)) = next else { break };
            let moved = (0..2).map(|d| (q[d] - at[d]).abs()).fold(0.0, f64::max);
            (at, best) = (q, there);
            if moved < 1e-16 {
                break;
            }
        }
        (at, best)
    }

    fn nearest(&self, p: P3) -> Option<Place> {
        let s = &self.base;
        if let Some([first, u, v]) = s.even {
            let n = normal(u, v)?;
            let d = sub(p, first);
            let up = cross(u, v);
            let whole = dot(up, up);
            let part = [dot(cross(d, v), up) / whole, dot(cross(u, d), up) / whole];
            let kept = part.map(|x| x.clamp(0.0, 1.0));
            let off = on(u.map(|x| x * (part[0] - kept[0])), v, part[1] - kept[1]);
            return Some(Place {
                part: kept,
                height: dot(d, n),
                beside: dot(off, off).sqrt(),
            });
        }
        // The best few starts, each apart from the others.
        let mut starts: Vec<(f64, [f64; 2])> = Vec::new();
        for (q, part) in &self.seeds {
            let r = sub(*q, p);
            let d = dot(r, r);
            if starts.len() < 4 || d < starts[3].0 {
                let k = starts.partition_point(|x| x.0 <= d);
                starts.insert(k, (d, *part));
                starts.truncate(4);
            }
        }
        let (part, _) = starts
            .into_iter()
            .map(|(_, start)| self.descend(p, start))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        let [q, u, v, ..] = s.on.jet(s.parameters(part));
        let n = normal(u, v)?;
        let r = sub(p, q);
        let height = dot(r, n);
        let off = on(r, n, -height);
        Some(Place {
            part,
            height,
            beside: dot(off, off).sqrt(),
        })
    }

    /// The place of a point; `inside` is a point a little farther into its object, asked
    /// for at a seam of the base only.
    fn place(&self, p: P3, inside: impl Fn() -> P3) -> Option<Place> {
        let mut at = self.nearest(p);
        for d in (0..2).filter(|d| self.base.closed[*d]) {
            let Some(place) = at.as_mut() else { break };
            let x = place.part[d];
            if x.min(1.0 - x) <= ON_SEAM {
                let there = self.nearest(inside()).map_or(0.0, |q| q.part[d]);
                let seam = there.min(1.0 - there) <= ON_SEAM;
                place.part[d] = if there > 0.5 && !seam { 1.0 } else { 0.0 };
            }
        }
        match at {
            Some(q) => self.beside.set(self.beside.get().max(q.beside)),
            None => self.flat.set(true),
        }
        at
    }

    fn put(&self, q: Place) -> Option<P3> {
        let there = self.target.out(self.base.back(q.part));
        let made = if q.height == 0.0 {
            Some(self.target.on.point(self.target.parameters(there)))
        } else {
            let frame = self.target.frame(there);
            frame.map(|[p, _, n]| on(p, n, q.height))
        };
        self.flat.set(self.flat.get() || made.is_none());
        made
    }

    /// Where a point goes. The origin stands for no answer, which `found` then says.
    fn image(&self, p: P3, inside: impl Fn() -> P3) -> P3 {
        let q = self.place(p, inside).and_then(|q| self.put(q));
        q.unwrap_or_default()
    }

    fn begin(&self) {
        self.beside.set(0.0);
        self.flat.set(false);
    }

    /// Is all of the object above or below the base? By how much it is not, as far as that
    /// is within the tolerance and more than rounding.
    fn found(&self) -> Result<f64, Refusal> {
        let beside = self.beside.get();
        if self.flat.get() {
            Err(Refusal::Normal)
        } else if beside.is_nan() || beside > self.tolerance {
            Err(Refusal::Beside)
        } else {
            Ok(if beside <= 1e-9 * (1.0 + self.base.size) {
                0.0
            } else {
                beside
            })
        }
    }

    /// Where a point goes, and how far it was beside the base.
    pub fn point(&self, p: P3) -> Result<(P3, f64), Refusal> {
        self.begin();
        let q = self.image(p, || p);
        Ok((q, self.found()?))
    }

    /// The rigid motion of the base's frame at the foot of `p` to the target's there.
    pub fn motion(&self, p: P3) -> Result<[f64; 16], Refusal> {
        self.begin();
        let place = self.place(p, || p);
        self.found()?;
        let place = place.ok_or(Refusal::Normal)?;
        let to = self.put(place).ok_or(Refusal::Normal)?;
        let there = self.target.out(self.base.back(place.part));
        let frame = |s: &Side, part| {
            let [_, a, n] = s.frame(part)?;
            Some([a, cross(n, a), n])
        };
        let turn = frame(&self.base, place.part)
            .zip(frame(&self.target, there))
            .and_then(|(a, b)| linear(a, b))
            .ok_or(Refusal::Normal)?;
        Ok(matrix(turn, p, to))
    }

    /// Do two neighbours lie at the two sides of a seam of the base that the target has not?
    fn apart(&self, a: Option<Place>, b: Option<Place>) -> bool {
        let turned = (self.base.corner + self.target.corner) % 2;
        a.zip(b).is_some_and(|(a, b)| {
            (0..2).any(|d| {
                let seam = self.base.closed[d] && !self.target.closed[(d + turned) % 2];
                seam && (a.part[d] - b.part[d]).abs() > 0.5
            })
        })
    }

    /// Does a curve or surface go over such a seam? Looked for along a few lines of each
    /// direction: where the places of two neighbours are apart, between them ever closer.
    fn torn(&self, from: &Shape, middle: [f64; 2]) -> bool {
        if self.base.closed == [false; 2] {
            return false;
        }
        let breaks = from.breaks();
        let lines = [0, 1].map(|d| {
            let w = breaks[d].windows(2);
            let each = 8;
            let mut at: Vec<f64> = w
                .flat_map(|w| {
                    let (a, b) = (w[0], w[1]);
                    (0..each).map(move |i| a + (b - a) * f64::from(i) / f64::from(each))
                })
                .collect();
            at.extend(breaks[d].last());
            at
        });
        (0..2).any(|d| {
            let across = &lines[1 - d];
            let few = [0, across.len() / 2, across.len() - 1];
            few.into_iter().any(|k| {
                let at = |t: f64| -> [f64; 2] {
                    if d == 0 {
                        [t, across[k]]
                    } else {
                        [across[k], t]
                    }
                };
                let place = |t: f64| {
                    let q = at(t);
                    let into = |d: usize| q[d] + NUDGE * (middle[d] - q[d]);
                    self.place(from.point(q), || from.point([into(0), into(1)]))
                };
                let places: Vec<_> = lines[d].iter().map(|t| place(*t)).collect();
                (1..places.len()).any(|i| {
                    let (mut a, mut b) = (lines[d][i - 1], lines[d][i]);
                    let (mut p, mut q) = (places[i - 1], places[i]);
                    for _ in 0..30 {
                        if !self.apart(p, q) {
                            return false;
                        }
                        let t = 0.5 * (a + b);
                        let there = place(t);
                        if self.apart(p, there) {
                            (b, q) = (t, there);
                        } else {
                            (a, p) = (t, there);
                        }
                    }
                    true
                })
            })
        })
    }

    /// The image of a curve or surface: within the tolerance, or with `structure` its
    /// control points moved, as far off as that is.
    pub fn net(&self, net: &Net, structure: bool) -> Result<Mapped, Refusal> {
        let invalid = Refusal::Net(mapped_fit::Refusal::Invalid);
        let from = Shape::new(net).ok_or(invalid)?;
        let middle = from.domain().map(|[a, b]| 0.5 * (a + b));
        let image = |at: [f64; 2]| {
            let into = |d: usize| at[d] + NUDGE * (middle[d] - at[d]);
            self.image(from.point(at), || from.point([into(0), into(1)]))
        };
        self.begin();
        if self.torn(&from, middle) {
            // What is beside the base may be so at the seam too: that comes first.
            self.found()?;
            return Err(Refusal::Seam);
        }
        let made = if structure {
            let [m, n] = net.count;
            let p: Vec<P3> = net
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect();
            let to: Vec<P3> = (0..m * n)
                .map(|k| {
                    let (i, j) = (k / n, k % n);
                    let next = |x: usize, most: usize| if 2 * x < most { x + 1 } else { x - 1 };
                    let i = if m > 1 { next(i, m) } else { i };
                    let j = if n > 1 { next(j, n) } else { j };
                    let inner = p[i * n + j];
                    self.image(p[k], || on(p[k], sub(inner, p[k]), NUDGE))
                })
                .collect();
            with_points(net, &to, image)
        } else {
            fit_image(net, image, self.tolerance)
        };
        // Beside the base there is no image to be near to: that comes first.
        let beside = self.found()?;
        match made {
            Ok(m) => Ok(Mapped {
                deviation: m.deviation + beside,
                ..m
            }),
            Err(e) => Err(Refusal::Net(e)),
        }
    }

    /// The vertices of a mesh, each moved to its own place, and how far one was beside the
    /// base. The faces go along as they are.
    pub fn mesh(&self, vertices: &[P3], faces: &[[u32; 4]]) -> Result<(Vec<P3>, f64), Refusal> {
        self.begin();
        // The sum of what each vertex has an edge to, and how many that are.
        let mut beside = vec![([0.0; 3], 0.0f64); vertices.len()];
        let edges = || {
            faces.iter().flat_map(|f| {
                let n = if f[2] == f[3] { 3 } else { 4 };
                (0..n).map(move |k| [f[k] as usize, f[(k + 1) % n] as usize])
            })
        };
        for [a, b] in edges() {
            if a.max(b) >= vertices.len() {
                return Err(Refusal::Net(mapped_fit::Refusal::Invalid));
            }
            for (x, y) in [(a, b), (b, a)] {
                beside[x] = (on(beside[x].0, vertices[y], 1.0), beside[x].1 + 1.0);
            }
        }
        let places: Vec<Option<Place>> = vertices
            .iter()
            .zip(&beside)
            .map(|(p, (sum, n))| {
                let middle = sum.map(|x| x / n.max(1.0));
                self.place(*p, || on(*p, sub(middle, *p), NUDGE))
            })
            .collect();
        let to = places
            .iter()
            .map(|q| q.and_then(|q| self.put(q)).unwrap_or_default())
            .collect();
        let off = self.found()?;
        // An edge over more than half of a closed base goes over its seam.
        let over = |[a, b]: [usize; 2]| self.apart(places[a], places[b]);
        if edges().any(over) {
            return Err(Refusal::Seam);
        }
        Ok((to, off))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

    fn near(a: P3, b: P3, small: f64) {
        assert!(mapped_fit::apart(a, b) <= small, "{a:?} {b:?}");
    }

    /// The plane of a corner and two sides, its parameters 0 to 3 and 5 to 7.
    fn plane(first: P3, u: P3, v: P3) -> Net {
        let row = |q: P3| [q[0], q[1], q[2], 1.0];
        let far = on(first, u, 1.0);
        Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 3.0], vec![5.0, 7.0]],
            cvs: [first, on(first, v, 1.0), far, on(far, v, 1.0)]
                .into_iter()
                .flat_map(row)
                .collect(),
        }
    }

    /// A cylinder about z of this radius and height 10, u round it from +x to +y, the
    /// normal outward: a quarter of it for each of the `turns`.
    fn cylinder(radius: f64, turns: usize) -> Net {
        let mut cvs = Vec::new();
        for i in 0..=2 * turns {
            let (x, y) = [
                (1, 0),
                (1, 1),
                (0, 1),
                (-1, 1),
                (-1, 0),
                (-1, -1),
                (0, -1),
                (1, -1),
            ][i % 8];
            let w = if i % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
            for z in [0.0, 10.0] {
                cvs.extend([
                    f64::from(x) * radius * w,
                    f64::from(y) * radius * w,
                    z * w,
                    w,
                ]);
            }
        }
        let mut knots: Vec<f64> = (0..=turns).flat_map(|k| [k as f64; 2]).collect();
        knots.iter_mut().for_each(|k| *k *= 0.5);
        Net {
            order: [3, 2],
            count: [2 * turns + 1, 2],
            knots: [knots, vec![0.0, 1.0]],
            cvs,
        }
    }

    fn line(a: P3, b: P3) -> Net {
        Net {
            order: [2, 1],
            count: [2, 1],
            knots: [vec![0.0, 1.0], Vec::new()],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        }
    }

    fn flow<'a>(base: &'a Net, target: &'a Net) -> Flow<'a> {
        Flow::new((base, 0), (target, 0), 0.001).unwrap()
    }

    fn put(m: [f64; 16], p: P3) -> P3 {
        std::array::from_fn(|r| (0..3).map(|c| m[4 * r + c] * p[c]).sum::<f64>() + m[4 * r + 3])
    }

    /// The derivatives of a rational surface against differences.
    #[test]
    fn jets() {
        let mut net = cylinder(3.0, 2);
        net.cvs[6] += 2.0;
        net.cvs[12] -= 1.0;
        let s = Shape::new(&net).unwrap();
        let (at, h) = ([0.3, 0.6], 1e-4);
        let jet = s.jet(at);
        near(jet[0], s.point(at), 1e-15);
        let p = |a: f64, b: f64| s.point([at[0] + a * h, at[1] + b * h]);
        let mix = |t: &[(f64, f64, f64)], by: f64| -> P3 {
            t.iter()
                .fold([0.0; 3], |q, (k, a, b)| on(q, p(*a, *b), k / by))
        };
        near(jet[1], mix(&[(1., 1., 0.), (-1., -1., 0.)], 2. * h), 1e-6);
        near(jet[2], mix(&[(1., 0., 1.), (-1., 0., -1.)], 2. * h), 1e-6);
        let flat = |a, b| [(1., a, b), (-2., 0., 0.), (1., -a, -b)];
        near(jet[3], mix(&flat(1., 0.), h * h), 1e-5);
        near(jet[5], mix(&flat(0., 1.), h * h), 1e-5);
        let across = [(1., 1., 1.), (-1., 1., -1.), (-1., -1., 1.), (1., -1., -1.)];
        near(jet[4], mix(&across, 4. * h * h), 1e-5);
    }

    /// Two parallelograms: one affine map, for the four corners the base can be put to.
    /// Nothing is mirrored, and heights stay.
    #[test]
    fn planes_make_an_affine_map() {
        let base = plane([1., 2., 3.], [6., 0., 0.], [1., 4., 0.]);
        let target = plane([0., 0., 9.], [0., 8., 0.], [0., 0., 2.]);
        // The corners of the target in turn, about its normal, which is +x.
        let round = [[0., 0., 9.], [0., 8., 9.], [0., 8., 11.], [0., 0., 11.]];
        let from = [[1., 2., 3.], [7., 2., 3.], [8., 6., 3.], [2., 6., 3.]];
        for b in 0..4 {
            for t in 0..4 {
                let f = Flow::new((&base, b), (&target, t), 0.001).unwrap();
                let m = f.affine().unwrap();
                let l = |r: usize| [m[4 * r], m[4 * r + 1], m[4 * r + 2]];
                assert!(dot(l(0), cross(l(1), l(2))) > 0.0);
                for k in 0..4 {
                    let p = from[(b + k) % 4];
                    let q = round[(t + k) % 4];
                    near(put(m, p), q, 1e-12);
                    near(put(m, [p[0], p[1], 5.]), [2., q[1], q[2]], 1e-12);
                    near(
                        f.point([p[0], p[1], 5.]).unwrap().0,
                        [2., q[1], q[2]],
                        1e-12,
                    );
                }
            }
        }
        // A side that is not even, or a weight, is no such surface.
        let mut bent = target.clone();
        bent.cvs[2] += 1e-6;
        assert!(flow(&base, &bent).affine().is_none());
        let mut heavy = target.clone();
        (0..4).for_each(|c| heavy.cvs[c] *= 2.0);
        assert!(flow(&base, &heavy).affine().is_none());
        assert!(flow(&heavy, &base).affine().is_none());
    }

    /// From the plane onto a cylinder and back: heights are radii.
    #[test]
    fn points_and_back() {
        let base = plane([0.; 3], [8., 0., 0.], [0., 5., 0.]);
        for turns in [1, 2, 4] {
            let round = cylinder(3.0, turns);
            let (to, back) = (flow(&base, &round), flow(&round, &base));
            assert!(to.affine().is_none());
            for x in [0.0, 0.4, 1.0, 3.9, 6.5, 8.0] {
                for (y, z) in [(0.0, 0.0), (2.0, 1.5), (5.0, -1.0), (1.0, 40.0)] {
                    let p = [x, y, z];
                    let (q, off) = to.point(p).unwrap();
                    assert_eq!(off, 0.0);
                    let r = (q[0] * q[0] + q[1] * q[1]).sqrt();
                    assert!((r - 3.0 - z).abs() < 1e-12 * (1.0 + r), "{p:?} {q:?}");
                    assert!((q[2] - 2.0 * y).abs() < 1e-12);
                    // A place on the seam goes to the start.
                    let seam = turns == 4 && x == 8.0;
                    let want = if seam { [0.0, y, z] } else { p };
                    let (p, off) = back.point(q).unwrap();
                    near(p, want, 1e-9);
                    assert_eq!(off, 0.0);
                }
            }
        }
    }

    /// A line above the plane becomes an arc about the cylinder, within the tolerance; the
    /// moved control points say how far off they are.
    #[test]
    fn curves() {
        let base = plane([0.; 3], [8., 0., 0.], [0., 5., 0.]);
        let round = cylinder(3.0, 2);
        let f = flow(&base, &round);
        let from = line([1., 1., 2.], [7., 1., 2.]);
        let made = f.net(&from, false).unwrap();
        assert!(made.deviation > 0.0 && made.deviation <= 0.001);
        for i in 0..=100 {
            let t = f64::from(i) / 100.0;
            let q = mapped_fit::point(&made.net, [t, 0.5]).unwrap();
            assert!(((q[0] * q[0] + q[1] * q[1]).sqrt() - 5.0).abs() < 0.001);
            assert!((q[2] - 2.0).abs() < 1e-9);
            let want = f.point([1. + 6. * t, 1., 2.]).unwrap().0;
            near(q, want, 0.001);
        }
        let moved = f.net(&from, true).unwrap();
        assert_eq!((moved.net.order, moved.net.count), ([2, 1], [2, 1]));
        let ends = [[1., 1., 2.], [7., 1., 2.]].map(|p| f.point(p).unwrap().0);
        for (h, q) in moved.net.cvs.chunks(4).zip(ends) {
            near([h[0], h[1], h[2]], q, 1e-12);
        }
        let deep = 5.0 * (1.0 - (3.0 * PI / 8.0).dcos());
        assert!((moved.deviation - deep).abs() < 0.2, "{}", moved.deviation);
        // Upright: straight still, and exact.
        let up = f.net(&line([1., 1., 0.], [1., 1., 2.]), true).unwrap();
        assert!(up.deviation < 1e-12);
    }

    /// A surface, unrolled from a closed cylinder: the seam is both its ends.
    #[test]
    fn a_whole_turn_unrolls() {
        let (round, base) = (cylinder(3.0, 4), plane([0.; 3], [8., 0., 0.], [0., 5., 0.]));
        let f = flow(&round, &base);
        let made = f.net(&cylinder(4.0, 4), false).unwrap();
        assert!(made.deviation <= 0.001);
        let corner = |u: f64, v: f64| mapped_fit::point(&made.net, [u, v]).unwrap();
        near(corner(0.0, 0.0), [0., 0., 1.], 1e-9);
        near(corner(2.0, 0.0), [8., 0., 1.], 1e-9);
        near(corner(2.0, 1.0), [8., 5., 1.], 1e-9);
        near(corner(0.5, 1.0), [2., 5., 1.], 1e-3);
        let moved = f.net(&cylinder(4.0, 4), true).unwrap();
        let last = &moved.net.cvs[moved.net.cvs.len() - 4..];
        near([last[0], last[1], last[2]], [8., 5., 1.], 1e-9);
        // Half a turn over the seam: torn on the plane, whole on a closed target.
        let over = line([3.5, -1., 1.], [3.5, 1., 1.]);
        assert_eq!(f.net(&over, false), Err(Refusal::Seam));
        assert_eq!(f.net(&over, true), Err(Refusal::Seam));
        let sheet = plane([3.5, -1., 1.], [0., 0., 5.], [0., 2., 0.]);
        assert_eq!(f.net(&sheet, false), Err(Refusal::Seam));
        // Straight across the axis is far round, but over no seam; so is a side on it.
        let half = line([-3.5, 0.1, 1.], [3.5, 0.1, 1.]);
        assert_ne!(f.net(&half, true), Err(Refusal::Seam));
        assert!(f.net(&line([3.5, 0., 1.], [3.5, 2., 1.]), false).is_ok());
        assert!(f.net(&line([3.5, -2., 1.], [3.5, 0., 1.]), false).is_ok());
        assert!(f.net(&line([3.5, 0., 1.], [3.5, 0., 4.]), false).is_ok());
        let wide = cylinder(6.0, 4);
        let whole = flow(&round, &wide).net(&over, false).unwrap();
        for t in [0.0, 0.3, 0.5, 1.0] {
            let y: f64 = 2.0 * t - 1.0;
            let r = (12.25 + y * y).sqrt();
            let grown = (r + 3.0) / r;
            let q = mapped_fit::point(&whole.net, [t, 0.5]).unwrap();
            near(q, [3.5 * grown, y * grown, 1.], 0.001);
        }
    }

    #[test]
    fn motions() {
        let base = plane([0.; 3], [8., 0., 0.], [0., 5., 0.]);
        let round = cylinder(3.0, 1);
        let m = flow(&base, &round).motion([4., 2.5, 1.]).unwrap();
        let h = FRAC_1_SQRT_2;
        near(put(m, [4., 2.5, 1.]), [4. * h, 4. * h, 5.], 1e-12);
        near(put(m, [4., 2.5, 2.]), [5. * h, 5. * h, 5.], 1e-12);
        near(put(m, [5., 2.5, 1.]), [3. * h, 5. * h, 5.], 1e-12);
        near(put(m, [4., 3.5, 1.]), [4. * h, 4. * h, 6.], 1e-12);
        // Turned: the corner picked on the target is the next one.
        let f = Flow::new((&base, 0), (&round, 1), 0.001).unwrap();
        let m = f.motion([4., 2.5, 0.]).unwrap();
        near(put(m, [5., 2.5, 0.]), [3. * h, 3. * h, 6.], 1e-12);
        near(put(m, [4., 3.5, 0.]), [4. * h, 2. * h, 5.], 1e-12);
        let f = Flow::new((&base, 0), (&round, 2), 0.001).unwrap();
        let m = f.motion([4., 2.5, 0.]).unwrap();
        near(put(m, [5., 2.5, 0.]), [4. * h, 2. * h, 5.], 1e-12);
        near(put(m, [4., 3.5, 0.]), [3. * h, 3. * h, 4.], 1e-12);
    }

    #[test]
    fn meshes() {
        let (round, base) = (cylinder(3.0, 4), plane([0.; 3], [8., 0., 0.], [0., 5., 0.]));
        let at = |k: usize, z: f64| {
            let a = TAU * k as f64 / 8.0;
            [4.0 * a.dcos(), 4.0 * a.dsin(), z]
        };
        // Seven of eight sides, the seam at both ends: 0 and 8 are two vertices.
        let v: Vec<P3> = (0..=8).flat_map(|k| [at(k, 1.0), at(k, 2.0)]).collect();
        let quad = |k: u32| [2 * k, 2 * k + 2, 2 * k + 3, 2 * k + 1];
        let faces: Vec<_> = (0..8).map(quad).collect();
        let f = flow(&round, &base);
        let (to, off) = f.mesh(&v, &faces).unwrap();
        assert_eq!(off, 0.0);
        near(to[0], [0., 0.5, 1.], 1e-9);
        near(to[17], [8., 1.0, 1.], 1e-9);
        near(to[8], [4., 0.5, 1.], 1e-9);
        // Closed over the seam: one vertex for both ends.
        let mut closed = faces.clone();
        closed[7] = [14, 0, 1, 15];
        assert_eq!(f.mesh(&v, &closed).unwrap_err(), Refusal::Seam);
        let wide = cylinder(6.0, 4);
        let (to, _) = flow(&round, &wide).mesh(&v, &closed).unwrap();
        near(to[0], [7., 0., 1.], 1e-9);
        let turned = Flow::new((&round, 0), (&wide, 1), 0.001).unwrap();
        assert_eq!(turned.mesh(&v, &closed).unwrap_err(), Refusal::Seam);
        let bad = f.mesh(&v, &[[0, 1, 99, 99]]).unwrap_err();
        assert_eq!(bad, Refusal::Net(mapped_fit::Refusal::Invalid));
    }

    #[test]
    fn refusals() {
        let base = plane([0.; 3], [8., 0., 0.], [0., 5., 0.]);
        let round = cylinder(3.0, 1);
        let (to, back) = (flow(&base, &round), flow(&round, &base));
        // Beside the base: a little is told, more is refused.
        assert!(to.point([8.1, 1., 0.]).is_err());
        assert!((to.point([8.0005, 1., 7.]).unwrap().1 - 0.0005).abs() < 1e-12);
        let edge = to
            .net(&line([8.0005, 1., 7.], [8.0005, 2., 7.]), true)
            .unwrap();
        assert!((edge.deviation - 0.0005).abs() < 1e-12);
        for (x, y) in [(9., 1.), (-1., 1.), (1., 6.), (1., -1.)] {
            assert_eq!(to.point([x, y, 0.]), Err(Refusal::Beside));
            assert_eq!(to.motion([x, y, 0.]), Err(Refusal::Beside));
            let l = line([4., 2., 0.], [x, y, 0.]);
            assert_eq!(to.net(&l, false), Err(Refusal::Beside));
            assert_eq!(to.net(&l, true), Err(Refusal::Beside));
        }
        assert_eq!(back.point([3., 0., 11.]), Err(Refusal::Beside));
        assert_eq!(back.point([3., -1., 1.]), Err(Refusal::Beside));
        // An object after a refused one is as good as ever.
        assert!(to.point([1., 1., 0.]).is_ok());
        // A side that is one point has no normal.
        let mut fan = plane([0.; 3], [0., 0., 0.], [0., 5., 0.]);
        fan.cvs[8..].copy_from_slice(&[8., 0., 0., 1., 8., 0., 0., 1.]);
        let onto = flow(&base, &fan);
        assert_eq!(onto.point([8., 1., 1.]), Err(Refusal::Normal));
        near(onto.point([8., 1., 0.]).unwrap().0, [8., 0., 0.], 1e-12);
        assert!(onto.point([7., 1., 1.]).is_ok());
        assert_eq!(flow(&fan, &base).point([8., 0., 1.]), Err(Refusal::Normal));
        // No surfaces.
        let l = line([0.; 3], [1.; 3]);
        assert!(Flow::new((&l, 0), (&base, 0), 0.001).is_none());
        assert!(Flow::new((&base, 0), (&l, 0), 0.001).is_none());
        assert!(Flow::new((&base, 4), (&base, 0), 0.001).is_none());
        assert!(Flow::new((&base, 0), (&base, 0), 0.0).is_none());
    }

    /// A point a little beside the slanted edge of a curved base: its foot is the nearest
    /// point of the edge.
    #[test]
    fn feet_on_an_edge() {
        let mut slanted = cylinder(3.0, 1);
        slanted.cvs.chunks_mut(4).for_each(|h| h[2] += 2.0 * h[0]);
        let base = plane([0.; 3], [8., 0., 0.], [0., 6., 0.]);
        let f = flow(&slanted, &base);
        let s = Shape::new(&slanted).unwrap();
        for i in 1..20 {
            for height in [0.0, 1.0] {
                let a = f64::from(i) / 20.0;
                let [p, u, v, ..] = s.jet([0.5 * a, 0.0]);
                let n = normal(u, v).unwrap();
                let out = normal(u, n).unwrap();
                let p = on(on(p, n, height), out, 0.0005);
                let (q, off) = f.point(p).unwrap();
                near(q, [8.0 * a, 0.0, height], 1e-3);
                assert!((off - 0.0005).abs() < 1e-7, "{a} {off}");
            }
        }
    }

    /// A wavy base: the foot found is the foot, whatever the start.
    #[test]
    fn feet_on_a_wavy_base() {
        let mut cvs = Vec::new();
        for i in 0..7 {
            for j in 0..6 {
                let z = if (i + j) % 2 == 0 { 1.0 } else { -1.0 };
                cvs.extend([2.0 * f64::from(i), 2.0 * f64::from(j), z, 1.0]);
            }
        }
        let wavy = Net {
            order: [4, 4],
            count: [7, 6],
            knots: [
                vec![0., 0., 0., 1., 2., 3., 4., 4., 4.],
                vec![0., 0., 0., 1., 2., 3., 3., 3.],
            ],
            cvs,
        };
        let base = plane([0.; 3], [8., 0., 0.], [0., 6., 0.]);
        let f = flow(&wavy, &base);
        let s = Shape::new(&wavy).unwrap();
        for i in 0..=20 {
            for j in 0..=20 {
                for height in [-0.3, 0.0, 0.3] {
                    let (a, b) = (f64::from(i) / 20.0, f64::from(j) / 20.0);
                    let [p, u, v, ..] = s.jet([4.0 * a, 3.0 * b]);
                    let p = on(p, normal(u, v).unwrap(), height);
                    let (q, off) = f.point(p).unwrap();
                    near(q, [8.0 * a, 6.0 * b, height], 1e-9);
                    assert_eq!(off, 0.0);
                }
            }
        }
    }
}
