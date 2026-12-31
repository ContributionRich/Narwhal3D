// SPDX-License-Identifier: GPL-3.0-or-later
//! SelBoundary (#1728): selects the objects inside a closed planar curve, seen along the
//! active viewport's view direction.
//!
//! The boundary is the one selected curve; it must be closed and planar. Everything is
//! projected along the view direction onto a plane across it. The boundary is followed
//! from its exact NURBS form in pieces whose chord error is under a quarter of
//! `Tolerance`; a point within `Tolerance` of the boundary counts as inside.
//! * a point object: its exact location;
//! * a curve: the same tolerance-bound pieces of the curve;
//! * a mesh: its vertices and straight edges, exactly.
//!
//! `SelectionMode=Window` (default) takes objects wholly inside; `Crossing` also takes
//! those the boundary crosses; `InvertWindow` those completely outside, `InvertCrossing`
//! those not wholly inside (B38.5, MEASURED). `Precise=Yes` tests the exact boundary;
//! `Precise=No` (OURS default) adds about half a pixel of fuzz, at least `Tolerance`
//! (OURS option). Surfaces, solids, annotations and blocks are not tested yet
//! and are counted as such ("not implemented yet"). OURS: the found objects replace the
//! selection (the boundary is deselected); locked objects are left out; `Tolerance`
//! defaults to the document's absolute tolerance. A selection is not an Undo step.
use super::mesh_extrude::{is_key, options};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_pure_core::nearest::Nurbs;

const NAME: &str = "SelBoundary";
type P2 = [f64; 2];
type P3 = [f64; 3];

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
fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt();
    a.map(|c| c / l)
}

/// Points along `c` whose chords stay within `tol` of the curve (a straight span keeps its
/// two ends).
pub fn follow(c: &NurbsCurve, tol: f64) -> Option<Vec<P3>> {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = n.domain();
    let mut breaks: Vec<f64> = c
        .knots
        .iter()
        .copied()
        .filter(|k| *k > t0 && *k < t1)
        .collect();
    breaks.dedup();
    let mut ts = vec![t0];
    ts.extend(breaks);
    ts.push(t1);
    let mut out = vec![n.point(t0)];
    for w in ts.windows(2) {
        let pieces = if c.order == 2 { 1 } else { 8 };
        for k in 0..pieces {
            let a = w[0] + (w[1] - w[0]) * k as f64 / pieces as f64;
            let b = w[0] + (w[1] - w[0]) * (k + 1) as f64 / pieces as f64;
            split(&n, a, b, tol / 4.0, 0, &mut out);
        }
    }
    Some(out)
}

fn split(n: &Nurbs, a: f64, b: f64, tol: f64, depth: u32, out: &mut Vec<P3>) {
    let (pa, pb) = (n.point(a), n.point(b));
    let worst = [0.25, 0.5, 0.75]
        .iter()
        .map(|s| {
            let q = n.point(a + (b - a) * s);
            let along = [0, 1, 2].map(|i| pa[i] + (pb[i] - pa[i]) * s);
            dot(sub(q, along), sub(q, along)).sqrt()
        })
        .fold(0.0, f64::max);
    if depth < 24 && worst > tol {
        let m = 0.5 * (a + b);
        split(n, a, m, tol, depth + 1, out);
        split(n, m, b, tol, depth + 1, out);
    } else {
        out.push(pb);
    }
}

/// Whether `p` is inside the closed polygon `poly` (non-zero winding).
fn inside(poly: &[P2], p: P2) -> bool {
    let mut w = 0;
    for k in 0..poly.len() {
        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
        let side = (b[0] - a[0]) * (p[1] - a[1]) - (p[0] - a[0]) * (b[1] - a[1]);
        if a[1] <= p[1] && b[1] > p[1] && side > 0.0 {
            w += 1;
        } else if a[1] > p[1] && b[1] <= p[1] && side < 0.0 {
            w -= 1;
        }
    }
    w != 0
}

fn seg_dist(p: P2, a: P2, b: P2) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0] * d[0] + d[1] * d[1];
    let t = if l == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l).clamp(0.0, 1.0)
    };
    let q = [a[0] + d[0] * t - p[0], a[1] + d[1] * t - p[1]];
    (q[0] * q[0] + q[1] * q[1]).sqrt()
}

/// Whether two segments cross at a point inside both.
fn crosses(a: P2, b: P2, c: P2, d: P2) -> bool {
    let o = |p: P2, q: P2, r: P2| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    let (d1, d2) = (o(c, d, a), o(c, d, b));
    let (d3, d4) = (o(a, b, c), o(a, b, d));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// The boundary as seen: a closed polygon in the view plane.
pub struct Boundary {
    poly: Vec<P2>,
    tol: f64,
}

/// SelectionMode (MEASURED selection_commands.htm#SelBoundary): Window, Crossing,
/// InvertWindow ("completely outside") and InvertCrossing ("completely or partially
/// outside").
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Window,
    Crossing,
    InvertWindow,
    InvertCrossing,
}

impl Mode {
    fn named(w: &str) -> Option<Self> {
        let all = [
            ("Window", Mode::Window),
            ("Crossing", Mode::Crossing),
            ("InvertWindow", Mode::InvertWindow),
            ("InvertCrossing", Mode::InvertCrossing),
        ];
        let w = w.to_ascii_lowercase();
        if w.is_empty() {
            return None;
        }
        // A whole name, else the one name it starts (W, C; InvertW, InvertC).
        all.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(&w))
            .or_else(|| {
                let mut hits = all
                    .iter()
                    .filter(|(n, _)| n.to_ascii_lowercase().starts_with(&w));
                let first = hits.next();
                if hits.next().is_some() {
                    None
                } else {
                    first
                }
            })
            .map(|(_, m)| *m)
    }
}

impl Boundary {
    /// The object in `mode`: Window and Crossing as [`Self::takes`]; InvertWindow takes
    /// what lies completely outside (nothing inside, not crossed), InvertCrossing what is
    /// not wholly inside.
    pub fn takes_mode(&self, points: &[P2], segments: &[[P2; 2]], mode: Mode) -> bool {
        match mode {
            Mode::Window => self.takes(points, segments, false),
            Mode::Crossing => self.takes(points, segments, true),
            Mode::InvertWindow => !points.is_empty() && !self.takes(points, segments, true),
            Mode::InvertCrossing => !points.is_empty() && !self.takes(points, segments, false),
        }
    }
}

/// How an object's points and segments lie: (some inside, all inside, crosses).
impl Boundary {
    pub fn new(poly: Vec<P2>, tol: f64) -> Self {
        Self { poly, tol }
    }

    fn near(&self, p: P2) -> bool {
        (0..self.poly.len())
            .any(|k| seg_dist(p, self.poly[k], self.poly[(k + 1) % self.poly.len()]) <= self.tol)
    }

    pub fn contains(&self, p: P2) -> bool {
        inside(&self.poly, p) || self.near(p)
    }

    /// Window: every point inside and no segment crossing out; Crossing: any point
    /// inside or any segment crossing the boundary.
    pub fn takes(&self, points: &[P2], segments: &[[P2; 2]], crossing: bool) -> bool {
        let cut = || {
            segments.iter().any(|s| {
                (0..self.poly.len()).any(|k| {
                    let (a, b) = (self.poly[k], self.poly[(k + 1) % self.poly.len()]);
                    crosses(s[0], s[1], a, b) && !self.near(s[0]) && !self.near(s[1])
                })
            })
        };
        if crossing {
            points.iter().any(|p| self.contains(*p)) || cut()
        } else {
            !points.is_empty() && points.iter().all(|p| self.contains(*p)) && !cut()
        }
    }
}

fn closed(c: &NurbsCurve) -> bool {
    let Some(n) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
        return false;
    };
    let (t0, t1) = n.domain();
    let (a, b) = (n.point(t0), n.point(t1));
    let scale = 1.0 + a.iter().map(|v| v.abs()).fold(0.0, f64::max);
    dot(sub(a, b), sub(a, b)).sqrt() <= 1e-10 * scale
}

/// Every control point within `tol` of one plane (which bounds the curve).
fn planar(c: &NurbsCurve, tol: f64) -> bool {
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let o = p[0];
    let mut normal = [0.0; 3];
    for i in 1..p.len() {
        for j in i + 1..p.len() {
            let n = cross(sub(p[i], o), sub(p[j], o));
            if dot(n, n) > dot(normal, normal) {
                normal = n;
            }
        }
    }
    if dot(normal, normal) == 0.0 {
        return false; // a straight curve encloses nothing
    }
    let n = unit(normal);
    p.iter().all(|q| dot(sub(*q, o), n).abs() <= tol)
}

impl App {
    pub(super) fn sel_boundary_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let doc_tol = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.units().1)
            .filter(|t| *t > 0.0)
            .unwrap_or(0.001);
        let (mut mode, mut tol, mut precise) = (Mode::Window, doc_tol, false);
        let mut bad = None;
        for (k, v) in options(line) {
            let word = if v.is_empty() { k.as_str() } else { v.as_str() };
            let named = (v.is_empty() || is_key(&k, "SelectionMode"))
                .then(|| Mode::named(word))
                .flatten();
            if let Some(m) = named {
                mode = m;
            } else if is_key(&k, "Precise") && super::mesh_extrude::yes_no(&v).is_some() {
                precise = super::mesh_extrude::yes_no(&v).unwrap_or(false);
            } else if is_key(&k, "Tolerance") && v.parse::<f64>().is_ok_and(|t| t >= 0.0) {
                tol = v.parse().unwrap_or(doc_tol);
            } else {
                bad = Some(format!("{k}={v}"));
            }
        }
        let msg = match bad {
            Some(w) => format!(
                "{NAME}: unknown option '{w}' (SelectionMode=Window|Crossing|InvertWindow|InvertCrossing, Precise=Yes|No, Tolerance=<number>)"
            ),
            None => self
                .sel_boundary(mode, tol, precise)
                .unwrap_or_else(|e| format!("{NAME}: {e}")),
        };
        self.hud.cmd.message(msg);
        self.sync();
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    fn sel_boundary(&mut self, mode: Mode, tol: f64, precise: bool) -> Result<String, String> {
        let sel = self.scene.selected.clone();
        let [k] = sel[..] else {
            return Err("select one closed planar curve as the boundary".into());
        };
        let k = k as usize;
        let Some(Geometry::Curve(c)) = self.scene.doc.objects.get(k).map(|o| &o.geometry) else {
            return Err("the boundary must be a curve".into());
        };
        if !closed(c) {
            return Err("the boundary curve is not closed".into());
        }
        if !planar(c, tol.max(1e-9)) {
            return Err("the boundary curve is not planar".into());
        }
        let cam = self.scene.views[self.scene.active].camera;
        let d = unit(cam.forward());
        let helper = if d[2].abs() < 0.9 {
            [0.0, 0.0, 1.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let u = unit(cross(helper, d));
        let w = cross(d, u);
        let flat = |p: P3| [dot(p, u), dot(p, w)];
        let step = (tol / 4.0).max(1e-9);
        let pts = follow(c, step).ok_or("the boundary curve cannot be read")?;
        let poly: Vec<P2> = pts[..pts.len() - 1].iter().map(|p| flat(*p)).collect();
        // Precise=Yes: the exact boundary; nothing slightly outside counts. Precise=No:
        // about half a pixel of fuzz round it, like the reference's selection mask
        // (MEASURED "an average of half a pixel wide fuzz zone"), never under Tolerance.
        let fuzz = if precise {
            0.0
        } else {
            let px = |p: P3| crate::snap::project(&cam, p).map(|(x, y)| [x, y]);
            let o = pts[0];
            let half_pixel = match (px(o), px([o[0] + u[0], o[1] + u[1], o[2] + u[2]])) {
                (Some(a), Some(b)) if (a[0] - b[0]).hypot(a[1] - b[1]) > 0.0 => {
                    0.5 / (a[0] - b[0]).hypot(a[1] - b[1])
                }
                _ => 0.0,
            };
            tol.max(half_pixel)
        };
        let b = Boundary::new(poly, fuzz);
        let (mut found, mut untested) = (Vec::new(), 0);
        for (i, o) in self.scene.doc.objects.iter().enumerate() {
            if i == k || self.scene.doc.locked.contains(&o.id) {
                continue;
            }
            let (points, segments): (Vec<P2>, Vec<[P2; 2]>) = match &o.geometry {
                Geometry::Point(p) => (vec![flat(*p)], Vec::new()),
                Geometry::Curve(c) => {
                    let Some(p) = follow(c, step) else {
                        untested += 1;
                        continue;
                    };
                    let p: Vec<P2> = p.iter().map(|q| flat(*q)).collect();
                    let s = p.windows(2).map(|w| [w[0], w[1]]).collect();
                    (p, s)
                }
                Geometry::Mesh {
                    vertices,
                    triangles,
                } => {
                    let p: Vec<P2> = vertices.iter().map(|q| flat(*q)).collect();
                    let s = triangles
                        .iter()
                        .flat_map(|t| [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]])
                        .map(|[a, b]| [p[a as usize], p[b as usize]])
                        .collect();
                    (p, s)
                }
                _ => {
                    untested += 1;
                    continue;
                }
            };
            if b.takes_mode(&points, &segments, mode) {
                found.push(i as u32);
            }
        }
        let n = found.len();
        self.scene.selected = found;
        let mut msg = format!("{NAME}: {n} object(s) selected");
        if untested > 0 {
            msg += &format!(
                "; {untested} surface, solid, annotation or block object(s) not tested (not implemented yet)"
            );
        }
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn square() -> Vec<P2> {
        vec![[0., 0.], [4., 0.], [4., 4.], [0., 4.]]
    }

    #[test]
    fn window_takes_what_is_wholly_inside_and_crossing_what_touches() {
        let b = Boundary::new(square(), 0.01);
        assert!(b.contains([2., 2.]));
        assert!(b.contains([4.005, 2.]), "within tolerance of the edge");
        assert!(!b.contains([4.05, 2.]));
        let across = [[[2., 2.], [6., 2.]]];
        let ends = [[2., 2.], [6., 2.]];
        assert!(!b.takes(&ends, &across, false));
        assert!(b.takes(&ends, &across, true));
        // Both ends inside a U-shape, the segment leaving it: not wholly inside.
        let u = Boundary::new(
            vec![
                [0., 0.],
                [3., 0.],
                [3., 3.],
                [2., 3.],
                [2., 1.],
                [1., 1.],
                [1., 3.],
                [0., 3.],
            ],
            1e-9,
        );
        let ends = [[0.5, 2.], [2.5, 2.]];
        assert!(!u.takes(&ends, &[[ends[0], ends[1]]], false));
        assert!(u.takes(&ends, &[], false), "the points alone are inside");
    }

    #[test]
    fn a_circle_of_radius_five_selects_three_of_four_points() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        for p in ["1,0,0", "0,4.9,0", "-3,-3,0", "6,0,0"] {
            typed(&mut a, &format!("Point\n{p}\n"));
        }
        assert_eq!(a.scene.doc.objects.len(), 5, "{:?}", a.hud.cmd.transcript());
        a.scene.selected = vec![0];
        typed(&mut a, "SelBoundary\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("3 object(s) selected"), "{t}");
        assert_eq!(a.scene.selected, vec![1, 2, 3]);
        // B38.5: the inverted modes (MEASURED "completely outside" / "completely or
        // partially outside") with a line crossing the circle (object 5).
        typed(&mut a, "Line\n4,0,0\n8,0,0\n");
        for (mode, want) in [
            ("Window", vec![1, 2, 3]),
            ("Crossing", vec![1, 2, 3, 5]),
            ("InvertWindow", vec![4]),
            ("InvertCrossing", vec![4, 5]),
        ] {
            a.scene.selected = vec![0];
            typed(&mut a, &format!("SelBoundary SelectionMode={mode}\n"));
            assert_eq!(a.scene.selected, want, "{mode}");
        }
        // Precise=Yes: a point just outside the exact circle is out; Precise=No keeps the
        // fuzz round the boundary.
        typed(&mut a, "Point\n5.0005,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "SelBoundary Precise=No\n");
        assert!(a.scene.selected.contains(&6), "{:?}", a.scene.selected);
        a.scene.selected = vec![0];
        typed(&mut a, "SelBoundary Precise=Yes\n");
        assert!(!a.scene.selected.contains(&6), "{:?}", a.scene.selected);
        while a.scene.doc.objects.len() > 5 {
            a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
            typed(&mut a, "Delete\n");
        }
        // An open curve is refused, and nothing is selected for it.
        typed(&mut a, "Line\n10,0,0\n12,0,0\n");
        a.scene.selected = vec![5];
        typed(&mut a, "SelBoundary\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("the boundary curve is not closed"), "{t}");
        assert_eq!(a.scene.selected, vec![5]);
    }
}
