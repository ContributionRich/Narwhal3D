//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The curve `Offset`: one exact NURBS curve offset in a plane, with the command's options
//! (Corner, Trim, Loose, Cap, BothSides, a picked side). This is the geometry the Python
//! `offset.curve_offset` / `bridge.offset_curve` / `OffsetCmd.execute` dispatched, moved here
//! whole; the host only converts curves to and from its document.
//!
//! The input is the curve's exact NURBS form (a polycurve as its joined NURBS form, whose
//! segment joints are knots of full multiplicity). Its pieces are classified from the data:
//! a line, an arc of one circle (consecutive spans of one circle merge), or free-form.
//!
//! OURS (a behaviour change from the retired Python dispatch, which classified by rhino3dm
//! type): a plain NURBS whose pieces are all exact lines or arcs takes the exact route, so a
//! degree-3 curve with collinear pieces offsets to an exact polyline instead of a fitted
//! curve. MEASURED through the host adapter (rhino3dm 8.35.0): a degree-3 curve of 60 Bezier
//! pieces with collinear control points came back as an exact `PolylineCurve`.
//!
//! * a line -> a line; a circle or arc -> the concentric circle or arc (every control point
//!   scaled about the centre, weights kept: exact);
//! * a polyline -> `offset_corners::offset_polyline` (Sharp/Chamfer/Round/Smooth, Trim);
//! * a joined line/arc curve with Corner=Round or Smooth and Trim ->
//!   `offset_corners::offset_polycurve`;
//! * `Loose` -> each piece by itself (polylines break at corners; a free-form piece moves its
//!   edit points along the normals at their Greville parameters: `offset_loose`; degree, knots
//!   and weights kept);
//! * anything else free-form -> the fitted offset of `offset::route`, or where no smooth fit
//!   meets the tolerance the control-polygon fit; both report their measured deviation;
//! * Cap closes an open offset with its source (or the two sides) with exact caps.
//!
//! Nothing is sampled into the result except where the true offset is not a NURBS curve, and
//! then the result says it is approximate and by how much.

use crate::coords_message::py_format_g;
use crate::curvex::arc_nurbs;
use crate::detmath::DetMath;
use crate::nearest::{search, Nurbs};
use crate::nurbs_trim::Curve;
use crate::offset::{is_closed, route, tangent_at, Outcome, MAX_SPANS};
use crate::offset_corners::{
    offset_cap_segment, offset_loose_polyline, offset_polycurve, offset_polyline, OffsetSegment,
    PolycurveSegment, Vec3, CAP_FLAT, CAP_ROUND, CORNER_CHAMFER, CORNER_ROUND, CORNER_SHARP,
    CORNER_SMOOTH,
};
use crate::offset_loose::offset_loose_nurbs;
use crate::planar_area::newell_plane;
use crate::printwidths::py_repr_float;

pub type P3 = [f64; 3];

/// Class hints of an output curve (the host builds a line / polyline object for them).
pub const KIND_NURBS: u32 = 0;
pub const KIND_LINE: u32 = 1;
pub const KIND_POLYLINE: u32 = 3;

pub const CAP_NONE: u32 = 0;
const CORNER_NAMES: [(u32, &str); 4] = [
    (CORNER_SHARP, "Sharp"),
    (CORNER_CHAMFER, "Chamfer"),
    (CORNER_ROUND, "Round"),
    (CORNER_SMOOTH, "Smooth"),
];

const BOUNDARY_REFUSAL: &str = "boundary-preserving free-form offset could not meet tolerance; \
     larger sharp-corner treatment is not implemented yet";
const FIT_DECLINED: &str = "free-form offset refused: the curve has a point where neither \
     derivative defines a tangent, or an evaluation that is not finite";
const FIT_TOO_LARGE: &str = "free-form offset refused: the curve has too many spans or pieces";
const CLOSED_CAP: &str = "Offset: Cap cannot be applied to a closed curve";
const LOOSE_CAP: &str =
    "Offset: Cap cannot be applied when Loose breaks the curve into separate segments";

/// One exact NURBS curve: openNURBS knots (`cv_count + degree - 1`) and homogeneous control
/// points (`x, y, z, w`; `w = 1` when not rational), plus the class hint.
#[derive(Clone, Debug, PartialEq)]
pub struct Nc {
    pub kind: u32,
    pub degree: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
}

/// One document object: one curve, or the segments of one joined curve, in order.
pub type Object = Vec<Nc>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub corner: u32,
    pub cap: u32,
    pub loose: bool,
    pub trim: bool,
    pub tolerance: f64,
}

/// An offset: its objects, whether exact, the measured deviation and the note on it, and the
/// radius when the result is one circle.
#[derive(Clone, Debug, PartialEq)]
pub struct Offsetted {
    pub objects: Vec<Object>,
    pub exact: bool,
    pub deviation: f64,
    pub warning: String,
    pub circle_radius: Option<f64>,
}

impl Offsetted {
    fn exact(objects: Vec<Object>) -> Self {
        Self {
            objects,
            exact: true,
            deviation: 0.0,
            warning: String::new(),
            circle_radius: None,
        }
    }
}

/// `OffsetCmd.execute`'s answer: the objects to add and the result line after
/// `"Created <first name>"`.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub objects: Vec<Object>,
    pub suffix: String,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
pub(crate) fn dist(a: P3, b: P3) -> f64 {
    norm(sub(a, b))
}
/// `offset._unit`.
fn unit(v: P3) -> P3 {
    let m = norm(v);
    if m < 1e-15 {
        return [0.0; 3];
    }
    scale(v, 1.0 / m)
}
fn v3(p: P3) -> Vec3 {
    Vec3(p[0], p[1], p[2])
}
fn p3(v: Vec3) -> P3 {
    [v.0, v.1, v.2]
}
/// Python's `f"{v:.Ne}"`.
fn format_e(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$e}");
    match s.split_once('e') {
        Some((m, e)) => {
            let (sign, e) = match e.strip_prefix('-') {
                Some(e) => ('-', e),
                None => ('+', e),
            };
            format!("{m}e{sign}{e:0>2}")
        }
        None => s,
    }
}

impl Nc {
    pub(crate) fn count(&self) -> usize {
        self.cvs.len() / 4
    }
    pub(crate) fn view(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.degree + 1, &self.knots, &self.cvs, self.rational)
    }
    pub(crate) fn domain(&self) -> (f64, f64) {
        (self.knots[self.degree - 1], self.knots[self.count() - 1])
    }
    fn point(&self, t: f64) -> P3 {
        self.view().map_or([f64::NAN; 3], |v| v.point(t))
    }
    pub(crate) fn start(&self) -> P3 {
        self.point(self.domain().0)
    }
    pub(crate) fn end(&self) -> P3 {
        self.point(self.domain().1)
    }
    pub(crate) fn tangent(&self, t: f64) -> Result<P3, String> {
        let v = self.view().ok_or("the curve is not a valid NURBS curve")?;
        tangent_at(&v, t).map_err(|_| FIT_DECLINED.to_owned())
    }
    /// `curve.IsClosed`.
    pub(crate) fn closed(&self) -> bool {
        self.view()
            .and_then(|v| is_closed(&v, &self.cvs, self.rational).ok())
            .unwrap_or(false)
    }
    /// `ON_NurbsCurve::Reverse`.
    pub(crate) fn reversed(&self) -> Nc {
        let mut cvs = Vec::with_capacity(self.cvs.len());
        for c in self.cvs.chunks_exact(4).rev() {
            cvs.extend_from_slice(c);
        }
        Nc {
            kind: self.kind,
            degree: self.degree,
            rational: self.rational,
            knots: self.knots.iter().rev().map(|k| -k).collect(),
            cvs,
        }
    }
    pub(crate) fn line(a: P3, b: P3) -> Nc {
        Nc {
            kind: KIND_LINE,
            degree: 1,
            rational: false,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        }
    }
    pub(crate) fn polyline(pts: &[P3]) -> Nc {
        Nc {
            kind: KIND_POLYLINE,
            degree: 1,
            rational: false,
            knots: (0..pts.len()).map(|i| i as f64).collect(),
            cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
        }
    }
    /// The piece of this curve between two of its full-multiplicity knots `a < b`.
    pub(crate) fn piece(&self, a: f64, b: f64) -> Nc {
        let deg = self.degree;
        let k = &self.knots;
        let last_a = k.iter().rposition(|&x| x == a).unwrap_or(deg - 1);
        let first_b = k.iter().position(|&x| x == b).unwrap_or(k.len() - deg);
        let (s, e) = (last_a + 1 - deg, first_b);
        Nc {
            kind: KIND_NURBS,
            degree: deg,
            rational: self.rational,
            knots: k[s..=e + deg - 1].to_vec(),
            cvs: self.cvs[4 * s..4 * (e + 1)].to_vec(),
        }
    }
}

/// The circumcentre of `a`, `m`, `b` and their plane's normal `(m - a) x (b - a)`.
fn circumcentre(a: P3, m: P3, b: P3) -> Option<(P3, P3)> {
    let (ab, am) = (sub(b, a), sub(m, a));
    let z = cross(am, ab);
    let zz = dot(z, z);
    if zz.is_nan() || zz <= 1e-30 {
        return None;
    }
    let w = add(
        scale(cross(z, am), dot(ab, ab)),
        scale(cross(ab, z), dot(am, am)),
    );
    Some((add(a, scale(w, 0.5 / zz)), z))
}

/// An exact rational arc through three points (`NurbsCurve.CreateFromArc(Arc(a, m, b))`).
fn arc3(a: P3, m: P3, b: P3) -> Result<Nc, String> {
    let degenerate = || "degenerate circular arc".to_owned();
    let (c, z) = circumcentre(a, m, b).ok_or_else(degenerate)?;
    let r = dist(a, c);
    let x = unit(sub(a, c));
    let y = unit(cross(unit(z), x));
    let vb = sub(b, c);
    let mut angle = dot(vb, y).datan2(dot(vb, x));
    if angle <= 0.0 {
        angle += std::f64::consts::TAU;
    }
    let (knots, cvs) = arc_nurbs(c, x, y, r, (0.0, angle)).ok_or_else(degenerate)?;
    Ok(Nc {
        kind: KIND_NURBS,
        degree: 2,
        rational: true,
        knots,
        cvs,
    })
}

fn segment_curve(seg: &OffsetSegment) -> Result<Nc, String> {
    Ok(match *seg {
        OffsetSegment::Line(a, b) => Nc::line(p3(a), p3(b)),
        OffsetSegment::Arc { start, mid, end } => arc3(p3(start), p3(mid), p3(end))?,
        OffsetSegment::SmoothBezier(cps) => Nc {
            kind: KIND_NURBS,
            degree: 3,
            rational: false,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            cvs: cps.iter().flat_map(|p| [p.0, p.1, p.2, 1.0]).collect(),
        },
    })
}

/// `offset._build_curve_from_segments`: all lines -> one polyline, else one joined curve.
fn build(segs: &[OffsetSegment]) -> Result<Option<Object>, String> {
    if segs.is_empty() {
        return Ok(None);
    }
    if segs.iter().all(|s| matches!(s, OffsetSegment::Line(..))) {
        let mut pts: Vec<P3> = Vec::new();
        for s in segs {
            let OffsetSegment::Line(a, b) = *s else {
                unreachable!()
            };
            if pts.last().is_none_or(|l| dist(*l, p3(a)) > 1e-9) {
                pts.push(p3(a));
            }
            pts.push(p3(b));
        }
        return Ok(Some(vec![Nc::polyline(&pts)]));
    }
    Ok(Some(
        segs.iter().map(segment_curve).collect::<Result<_, _>>()?,
    ))
}

/// One classified piece of the input.
#[derive(Clone, Debug)]
pub(crate) enum Piece {
    Line(P3, P3, (f64, f64)),
    /// start, a point on it, end, centre, radius, unit normal (direction of travel).
    Arc(P3, P3, P3, P3, f64, P3, (f64, f64)),
    Free(f64, f64),
}

const SAMPLES: usize = 16;

fn classify(c: &Nc, a: f64, b: f64) -> Piece {
    let pts: Vec<P3> = (0..=SAMPLES)
        .map(|i| c.point(a + (b - a) * i as f64 / SAMPLES as f64))
        .collect();
    let (p0, p1) = (pts[0], pts[SAMPLES]);
    let size = pts.iter().map(|p| norm(*p)).fold(1.0_f64, f64::max);
    let tol = 1e-12 * size;
    let chord = sub(p1, p0);
    let len = norm(chord);
    if len > tol {
        let u = scale(chord, 1.0 / len);
        if pts.iter().all(|p| {
            let v = sub(*p, p0);
            norm(sub(v, scale(u, dot(v, u)))) <= tol
        }) {
            return Piece::Line(p0, p1, (a, b));
        }
    }
    if c.degree >= 2 && len > tol {
        let m = pts[SAMPLES / 2];
        if let Some((c0, z)) = circumcentre(p0, m, p1) {
            let r = dist(p0, c0);
            let nrm = unit(z);
            let tol_r = 1e-12 * size.max(r);
            if pts
                .iter()
                .all(|p| (dist(*p, c0) - r).abs() <= tol_r && dot(sub(*p, c0), nrm).abs() <= tol_r)
            {
                return Piece::Arc(p0, m, p1, c0, r, nrm, (a, b));
            }
        }
    }
    Piece::Free(a, b)
}

/// The curve's pieces: split at interior knots of full multiplicity, consecutive arc spans of
/// one circle merged.
fn pieces(c: &Nc) -> Vec<Piece> {
    let (t0, t1) = c.domain();
    let deg = c.degree;
    let mut breaks = vec![t0];
    let mut i = 0;
    while i < c.knots.len() {
        let k = c.knots[i];
        let mult = c.knots[i..].iter().take_while(|&&x| x == k).count();
        if k > t0 && k < t1 && mult >= deg {
            breaks.push(k);
        }
        i += mult;
    }
    breaks.push(t1);
    let mut out: Vec<Piece> = Vec::new();
    for w in breaks.windows(2) {
        let p = classify(c, w[0], w[1]);
        if let (
            Some(Piece::Arc(s, _, _, c0, r0, n0, (a0, _))),
            Piece::Arc(_, _, e, c1, r1, n1, (_, b1)),
        ) = (out.last().cloned(), &p)
        {
            let tol = 1e-12 * r0.max(1.0).max(norm(c0));
            if dist(c0, *c1) <= tol && (r0 - r1).abs() <= tol && dot(n0, *n1) > 1.0 - 1e-12 {
                let mid = c.point(0.5 * (a0 + b1));
                out.pop();
                out.push(Piece::Arc(s, mid, *e, c0, r0, n0, (a0, *b1)));
                continue;
            }
        }
        out.push(p);
    }
    out
}

/// `offset._offset_point` direction at `t`.
fn offset_dir(c: &Nc, t: f64, n: P3) -> Result<P3, String> {
    Ok(unit(cross(n, c.tangent(t)?)))
}

/// `offset._signed_radius` from the offset of the start point.
fn concentric(
    c: &Nc,
    center: P3,
    r: f64,
    distance: f64,
    n: P3,
    tol: f64,
    circle: bool,
) -> Result<Offsetted, String> {
    let t0 = c.domain().0;
    let p0 = c.point(t0);
    let q = add(p0, scale(offset_dir(c, t0, n)?, distance));
    let qv = sub(q, center);
    let new_r = if dot(qv, sub(p0, center)) >= 0.0 {
        norm(qv)
    } else {
        -norm(qv)
    };
    if new_r <= tol {
        let (d, r) = (py_repr_float(distance.abs()), py_repr_float(r));
        return Err(if circle {
            format!(
                "inward offset {d} >= radius {r}; the offset degenerates (the reference CAD application trims these)"
            )
        } else {
            format!("inward offset {d} >= radius {r}; degenerate")
        });
    }
    let k = new_r / r;
    let mut cvs = c.cvs.clone();
    for cv in cvs.chunks_exact_mut(4) {
        let w = cv[3];
        for j in 0..3 {
            let e = cv[j] / w;
            cv[j] = (center[j] + (e - center[j]) * k) * w;
        }
    }
    let mut out = Offsetted::exact(vec![vec![Nc {
        kind: KIND_NURBS,
        cvs,
        ..c.clone()
    }]]);
    if circle {
        out.circle_radius = Some(new_r);
    }
    Ok(out)
}

fn offset_line(c: &Nc, a: P3, b: P3, distance: f64, n: P3) -> Result<Offsetted, String> {
    let d = scale(offset_dir(c, c.domain().0, n)?, distance);
    Ok(Offsetted::exact(vec![vec![Nc::line(add(a, d), add(b, d))]]))
}

/// What the whole curve is.
pub(crate) enum Whole {
    Circle(P3, f64),
    Arc(P3, f64),
    Line(P3, P3),
    Polyline(Vec<P3>),
    Pieces(Vec<Piece>),
}

pub(crate) fn whole(c: &Nc) -> Whole {
    let ps = pieces(c);
    if ps.len() == 1 {
        match ps[0] {
            Piece::Arc(_, _, _, c0, r, ..) => {
                return if c.closed() {
                    Whole::Circle(c0, r)
                } else {
                    Whole::Arc(c0, r)
                }
            }
            Piece::Line(a, b, _) => return Whole::Line(a, b),
            Piece::Free(..) => {}
        }
    }
    if ps.len() >= 2 && ps.iter().all(|p| matches!(p, Piece::Line(..))) {
        // `IsLinear`: every piece on one line.
        let (a, b) = (c.start(), c.end());
        let mut pts = Vec::new();
        for p in &ps {
            if let Piece::Line(s, e, _) = p {
                if pts.is_empty() {
                    pts.push(*s);
                }
                pts.push(*e);
            }
        }
        let len = dist(a, b);
        let size = pts.iter().map(|p| norm(*p)).fold(1.0_f64, f64::max);
        if len > 1e-12 * size {
            let u = scale(sub(b, a), 1.0 / len);
            let straight = pts.iter().all(|p| {
                let v = sub(*p, a);
                norm(sub(v, scale(u, dot(v, u)))) <= 1e-12 * size
            }) && pts.windows(2).all(|w| dot(sub(w[1], w[0]), u) > 0.0);
            if straight {
                return Whole::Line(a, b);
            }
        }
        return Whole::Polyline(pts);
    }
    Whole::Pieces(ps)
}

/// `offset._offset_deviation`: the farthest true offset point (201 samples) from `fit`.
fn deviation(c: &Nc, fit: &Nc, distance: f64, n: P3) -> Result<f64, String> {
    let fv = fit.view().ok_or("degenerate fit")?;
    let (t0, t1) = c.domain();
    let mut worst = 0.0_f64;
    for i in 0..=200 {
        let t = t0 + (t1 - t0) * i as f64 / 200.0;
        let target = add(c.point(t), scale(offset_dir(c, t, n)?, distance));
        worst = worst.max(search(&fv, target, false).distance);
    }
    Ok(worst)
}

/// `offset._offset_control_polygon_approx`.
fn control_polygon_fit(c: &Nc, distance: f64, n: P3, tolerance: f64) -> Result<Offsetted, String> {
    let (t0, t1) = c.domain();
    let mut count = 48;
    let mut best = None;
    while count <= 512 {
        let mut pts = Vec::with_capacity(count + 1);
        for i in 0..=count {
            let t = t0 + (t1 - t0) * i as f64 / count as f64;
            pts.push(add(c.point(t), scale(offset_dir(c, t, n)?, distance)));
        }
        // `NurbsCurve.CreateControlPointCurve(pts, 3)`: clamped uniform knots.
        let m = pts.len();
        let mut knots = vec![0.0; 3];
        for k in 1..m - 3 {
            knots.push(k as f64);
        }
        knots.extend([(m - 3) as f64; 3]);
        let fit = Nc {
            kind: KIND_NURBS,
            degree: 3,
            rational: false,
            knots,
            cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
        };
        let dev = deviation(c, &fit, distance, n)?;
        if dev <= tolerance {
            return Ok(Offsetted {
                objects: vec![vec![fit]],
                exact: false,
                deviation: dev,
                warning: String::new(),
                circle_radius: None,
            });
        }
        best = Some((fit, dev));
        count *= 2;
    }
    let (fit, dev) = best.expect("at least one count");
    Ok(Offsetted {
        objects: vec![vec![fit]],
        exact: false,
        deviation: dev,
        warning: format!(
            "offset approximated to {} > tolerance {}",
            format_e(dev, 3),
            py_repr_float(tolerance)
        ),
        circle_radius: None,
    })
}

/// `offset._offset_free_form_approx`.
fn free_form(c: &Nc, distance: f64, n: P3, tolerance: f64) -> Result<Offsetted, String> {
    if c.knots.len() > MAX_SPANS {
        return Err(FIT_TOO_LARGE.into());
    }
    let source = Curve {
        order: c.degree + 1,
        rational: c.rational,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
    };
    match route(&source, distance, n, tolerance) {
        Ok(Outcome::Fit(fit)) => Ok(Offsetted {
            objects: vec![vec![Nc {
                kind: KIND_NURBS,
                degree: 3,
                rational: false,
                knots: fit.knots,
                cvs: fit
                    .cvs
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect(),
            }]],
            exact: false,
            deviation: fit.deviation,
            warning: String::new(),
            circle_radius: None,
        }),
        Ok(Outcome::Refused) => Err(BOUNDARY_REFUSAL.into()),
        Ok(Outcome::NoFit) => control_polygon_fit(c, distance, n, tolerance),
        Err(_) => Err(FIT_DECLINED.into()),
    }
}

/// `offset._offset_loose` for one curve.
fn loose(c: &Nc, distance: f64, n: P3, tolerance: f64) -> Result<Offsetted, String> {
    match whole(c) {
        Whole::Circle(c0, r) => return concentric(c, c0, r, distance, n, tolerance, true),
        Whole::Arc(c0, r) => return concentric(c, c0, r, distance, n, tolerance, false),
        Whole::Line(a, b) => return offset_line(c, a, b, distance, n),
        Whole::Polyline(verts) => {
            let closed = dist(verts[0], verts[verts.len() - 1]) < 1e-9;
            let vs: Vec<Vec3> = verts.iter().map(|p| v3(*p)).collect();
            let segs = offset_loose_polyline(&vs, v3(n), distance, closed)
                .ok_or("degenerate loose polyline offset")?;
            if segs.is_empty() {
                return Err("degenerate loose polyline offset".into());
            }
            let objects = segs
                .iter()
                .map(|s| segment_curve(s).map(|c| vec![c]))
                .collect::<Result<_, _>>()?;
            return Ok(Offsetted::exact(objects));
        }
        Whole::Pieces(ps) if ps.len() >= 2 => {
            let mut out = Offsetted::exact(Vec::new());
            for p in &ps {
                let (a, b) = match *p {
                    Piece::Line(.., r) | Piece::Arc(.., r) => r,
                    Piece::Free(a, b) => (a, b),
                };
                let sub = loose(&c.piece(a, b), distance, n, tolerance)?;
                out.exact &= sub.exact;
                out.deviation = out.deviation.max(sub.deviation);
                out.objects.extend(sub.objects);
            }
            if !out.exact {
                out.warning = "loose edit-point offset".into();
            }
            return Ok(out);
        }
        Whole::Pieces(_) => {}
    }
    // A free-form curve: its edit points move, and the control points are solved for.
    let cvs = offset_loose_nurbs(&c.cvs, &c.knots, c.degree, c.rational, n, distance)
        .map_err(|e| e.message().to_owned())?;
    let out = Nc {
        kind: KIND_NURBS,
        cvs,
        ..c.clone()
    };
    let dev = deviation(c, &out, distance, n)?;
    Ok(Offsetted {
        objects: vec![vec![out]],
        exact: false,
        deviation: dev,
        warning: "loose edit-point offset".into(),
        circle_radius: None,
    })
}

fn corner_name(corner: u32) -> &'static str {
    CORNER_NAMES
        .iter()
        .find(|(c, _)| *c == corner)
        .map_or("Sharp", |(_, n)| n)
}

/// The offset in the plane of `n` (the retired Python `offset.curve_offset`):
/// positive `distance` is toward `normal x tangent`.
pub fn curve_offset(c: &Nc, distance: f64, n: P3, o: &Options) -> Result<Offsetted, String> {
    let n = unit(n);
    if o.cap != CAP_NONE && c.closed() {
        return Err(CLOSED_CAP.into());
    }
    if distance.abs() < 1e-15 {
        if o.cap != CAP_NONE {
            return Err("Offset: Cap requires a non-zero offset distance".into());
        }
        return Ok(Offsetted::exact(vec![vec![c.clone()]]));
    }
    let res = if o.loose {
        loose(c, distance, n, o.tolerance)?
    } else {
        match whole(c) {
            Whole::Circle(c0, r) => concentric(c, c0, r, distance, n, o.tolerance, true)?,
            Whole::Arc(c0, r) => concentric(c, c0, r, distance, n, o.tolerance, false)?,
            Whole::Line(a, b) => offset_line(c, a, b, distance, n)?,
            Whole::Polyline(verts) => {
                let closed = dist(verts[0], verts[verts.len() - 1]) < 1e-9;
                let vs: Vec<Vec3> = verts.iter().map(|p| v3(*p)).collect();
                let segs = offset_polyline(&vs, v3(n), distance, o.corner, o.trim, closed)
                    .ok_or("native polyline offset rejected input")?;
                Offsetted::exact(vec![build(&segs)?.ok_or("degenerate polyline offset")?])
            }
            Whole::Pieces(ps) => {
                let line_arc = ps.len() >= 2
                    && ps
                        .iter()
                        .all(|p| matches!(p, Piece::Line(..) | Piece::Arc(..)));
                let refused = || {
                    format!(
                        "Offset: Corner={} on non-polyline curves is not implemented yet",
                        corner_name(o.corner)
                    )
                };
                if (o.corner == CORNER_ROUND || o.corner == CORNER_SMOOTH) && o.trim {
                    if !line_arc {
                        return Err(refused());
                    }
                    let segs: Vec<PolycurveSegment> = ps
                        .iter()
                        .map(|p| match *p {
                            Piece::Line(a, b, _) => PolycurveSegment::Line {
                                start: v3(a),
                                end: v3(b),
                            },
                            Piece::Arc(a, m, b, ..) => PolycurveSegment::Arc {
                                start: v3(a),
                                mid: v3(m),
                                end: v3(b),
                            },
                            Piece::Free(..) => unreachable!(),
                        })
                        .collect();
                    let out =
                        offset_polycurve(&segs, v3(n), distance, o.corner, o.trim, c.closed())
                            .ok_or("native polycurve offset rejected input")?;
                    Offsetted::exact(vec![
                        build(&out)?.ok_or("degenerate line/arc polycurve offset")?
                    ])
                } else if o.corner != CORNER_SHARP {
                    return Err(refused());
                } else if !o.trim {
                    return Err(
                        "Offset: Trim=No on non-polyline curves is not implemented yet".into(),
                    );
                } else {
                    free_form(c, distance, n, o.tolerance)?
                }
            }
        }
    };
    if o.cap != CAP_NONE {
        if res.objects.len() > 1 {
            return Err(LOOSE_CAP.into());
        }
        let capped = cap_pair(&vec![c.clone()], &res.objects[0], o.cap)?;
        return Ok(Offsetted {
            objects: vec![capped],
            circle_radius: None,
            ..res
        });
    }
    Ok(res)
}

fn first_start(o: &Object) -> P3 {
    o[0].start()
}
fn last_end(o: &Object) -> P3 {
    o[o.len() - 1].end()
}

/// `offset.cap_offset_pair(first, second, cap)`: one closed joined curve.
pub fn cap_pair(first: &Object, second: &Object, cap: u32) -> Result<Object, String> {
    if cap != CAP_FLAT && cap != CAP_ROUND {
        return Err("unsupported cap style".into());
    }
    let closed =
        |o: &Object| o.len() == 1 && o[0].closed() || dist(first_start(o), last_end(o)) == 0.0;
    if closed(first) || closed(second) {
        return Err(CLOSED_CAP.into());
    }
    let (a_start, a_end) = (first_start(first), last_end(first));
    let (b_start, b_end) = (first_start(second), last_end(second));
    let t_start = scale(first[0].tangent(first[0].domain().0)?, -1.0);
    let last = &first[first.len() - 1];
    let t_end = last.tangent(last.domain().1)?;
    let degenerate = || "Offset: the cap is degenerate".to_owned();
    let end = offset_cap_segment(v3(a_end), v3(b_end), v3(t_end), cap).ok_or_else(degenerate)?;
    let start =
        offset_cap_segment(v3(b_start), v3(a_start), v3(t_start), cap).ok_or_else(degenerate)?;
    let mut out: Object = first.clone();
    out.push(segment_curve(&end)?);
    out.extend(second.iter().rev().map(Nc::reversed));
    out.push(segment_curve(&start)?);
    Ok(out)
}

/// The Newell normal of `c`, unless it is straight.
fn winding(c: &Nc) -> Option<P3> {
    let (t0, t1) = c.domain();
    let pts: Vec<P3> = (0..64)
        .map(|i| c.point(t0 + (t1 - t0) * i as f64 / 64.0))
        .collect();
    newell_plane(&pts).map(|(_, n)| n)
}

/// The normal of the curve's own offset plane: its Newell normal turned to face +Z, then +Y,
/// then +X; world Z for a straight curve.
fn facing_up(winding: Option<P3>) -> P3 {
    let Some(mut n) = winding else {
        return [0.0, 0.0, 1.0];
    };
    for k in [2, 1, 0] {
        if n[k].abs() > 1e-12 {
            if n[k] < 0.0 {
                n = scale(n, -1.0);
            }
            break;
        }
    }
    n
}

/// The unit normal of the plane `offset_curve` works in.
pub(crate) fn offset_normal(c: &Nc, plane_normal: Option<P3>) -> P3 {
    unit(plane_normal.unwrap_or_else(|| facing_up(winding(c))))
}

/// `bridge.offset_curve(curve, distance, plane_normal, ...)`: the offset in the curve's own
/// plane (its Newell normal turned to face +Z, then +Y, then +X; world Z for a straight or
/// non-planar curve) or in `plane_normal`'s; positive is left of travel seen from the normal,
/// OUTWARD for a closed planar curve.
pub fn offset_curve(
    c: &Nc,
    distance: f64,
    plane_normal: Option<P3>,
    o: &Options,
) -> Result<Offsetted, String> {
    let winding = winding(c);
    let n = plane_normal.unwrap_or_else(|| facing_up(winding));
    let mut d = distance;
    if let Some(w) = winding {
        if c.closed() && dot(w, n) > 0.0 {
            d = -d;
        }
    }
    let mut res = curve_offset(c, d, n, o)?;
    if !res.exact {
        res.warning = if o.loose {
            format!(
                "loose: edit-point offset (degree and knots preserved; measured max deviation {})",
                format_e(res.deviation, 2)
            )
        } else {
            let mut w = format!(
                "approx: a free-form curve has no exact offset curve; fitted to max deviation {}",
                format_e(res.deviation, 2)
            );
            if !res.warning.is_empty() {
                w.push_str(&format!(" ({})", res.warning));
            }
            w
        };
    }
    Ok(res)
}

/// Distance from `p` to the nearest point of any curve of `objects`.
pub fn gap(objects: &[Object], p: P3) -> f64 {
    objects
        .iter()
        .flatten()
        .filter_map(|c| c.view().map(|v| search(&v, p, false).distance))
        .fold(f64::INFINITY, f64::min)
}

fn prefixed(e: String) -> String {
    if e.starts_with("Offset") {
        e
    } else {
        format!("Offset: {e}")
    }
}

/// The side of a picked point: the signed distance whose offset lands nearer `side`.
fn pick_side(
    c: &Nc,
    distance: f64,
    side: P3,
    normal: Option<P3>,
    o: &Options,
) -> Result<f64, String> {
    let uncapped = Options {
        cap: CAP_NONE,
        ..*o
    };
    let mut best: Option<(f64, f64)> = None;
    let mut reasons: Vec<String> = Vec::new();
    for d in [distance, -distance] {
        match offset_curve(c, d, normal, &uncapped) {
            Ok(res) => {
                let g = gap(&res.objects, side);
                if best.is_none_or(|(b, _)| g < b) {
                    best = Some((g, d));
                }
            }
            Err(e) => {
                if !e.is_empty() && !reasons.contains(&e) {
                    reasons.push(e);
                }
            }
        }
    }
    match best {
        Some((_, d)) => Ok(d),
        None if reasons.is_empty() => Err("Offset failed (degenerate)".into()),
        None => Err(format!("Offset failed: {}", reasons.join("; "))),
    }
}

/// The live preview: the offset on `cursor`'s side, capped for display.
pub fn preview(
    c: &Nc,
    distance: f64,
    cursor: P3,
    normal: Option<P3>,
    o: &Options,
) -> Result<Vec<Object>, String> {
    let d = pick_side(c, distance, cursor, normal, o)?;
    if o.cap != CAP_NONE && c.closed() {
        return Err(CLOSED_CAP.into());
    }
    Ok(offset_curve(c, d, normal, o)?.objects)
}

pub const CAP_NAMES: [&str; 3] = ["None", "Flat", "Round"];

/// The side `side` is on, decided as `pick_side` does. When one of the two offsets is refused
/// the largest halved distance that both sides allow decides, so a refused side stays
/// refused instead of becoming the other one.
fn side_of(c: &Nc, distance: f64, side: P3, o: &Options) -> Result<f64, String> {
    let mut d = distance;
    for _ in 0..40 {
        if let (Ok(a), Ok(b)) = (offset_curve(c, d, None, o), offset_curve(c, -d, None, o)) {
            let first = gap(&a.objects, side) <= gap(&b.objects, side);
            return Ok(if first { distance } else { -distance });
        }
        d *= 0.5;
    }
    // Neither side can be told: the reason `Offset` gives.
    pick_side(c, distance, side, None, o)
}

/// One curve of `OffsetMultiple` (#1532): the offset `run` makes of it, to the side of a
/// point or (`None`) to both sides. OURS: when the curve has no offset on the side of the
/// point, that is the answer; `run` takes the other side then.
pub fn one_of_several(
    c: &Nc,
    distance: f64,
    side: Option<P3>,
    o: &Options,
) -> Result<Vec<Offsetted>, String> {
    let made = match side {
        Some(p) => vec![side_of(c, distance, p, o)?],
        None => vec![distance, -distance],
    };
    made.into_iter()
        .map(|d| offset_curve(c, d, None, o))
        .collect()
}

/// `OffsetCmd.execute` after the curve is resolved: the side (or both sides), the caps and
/// the result line.
///
/// DERIVED: a Cap is "between the curves", read as between the original and its offset for
/// one side, and between the two offsets for both sides.
pub fn run(
    c: &Nc,
    distance: f64,
    side: Option<P3>,
    both_sides: bool,
    normal: Option<P3>,
    o: &Options,
) -> Result<Run, String> {
    if o.cap != CAP_NONE && c.closed() {
        return Err(CLOSED_CAP.into());
    }
    let mut dist = distance;
    if let (Some(p), false) = (side, both_sides) {
        dist = pick_side(c, distance, p, normal, o)?;
    }
    let per_side = Options {
        cap: if both_sides { CAP_NONE } else { o.cap },
        ..*o
    };
    let sides: &[f64] = if both_sides { &[dist, -dist] } else { &[dist] };
    let mut results = Vec::new();
    for &d in sides {
        results.push(offset_curve(c, d, normal, &per_side).map_err(prefixed)?);
    }
    let g = py_format_g(dist);
    if both_sides {
        if o.cap != CAP_NONE {
            if results.iter().any(|r| r.objects.len() > 1) {
                return Err(LOOSE_CAP.into());
            }
            let capped = cap_pair(&results[0].objects[0], &results[1].objects[0], o.cap)
                .map_err(prefixed)?;
            return Ok(Run {
                objects: vec![capped],
                suffix: format!(" (both sides, Cap={})", CAP_NAMES[o.cap as usize]),
            });
        }
        let objects: Vec<Object> = results.into_iter().flat_map(|r| r.objects).collect();
        return Ok(Run {
            suffix: format!(" and {} more (both sides)", objects.len() - 1),
            objects,
        });
    }
    let r = results.pop().expect("one side");
    let suffix = if r.objects.len() > 1 {
        format!(" and {} more (d={g}, loose)", r.objects.len() - 1)
    } else if let Some(radius) = r.circle_radius {
        format!(" (r={})", py_format_g(radius))
    } else if r.exact {
        format!(" (d={g}, exact)")
    } else {
        format!(" (d={g}, {})", r.warning)
    };
    Ok(Run {
        objects: r.objects,
        suffix,
    })
}

// ---------------------------------------------------------------------------------------------
// C ABI for the host's compatibility path (`native_nearest.curve_offset`).

/// `flags` of `narwhal_pure_core_curve_offset_v1`.
pub const ABI_LOOSE: u32 = 1;
pub const ABI_TRIM: u32 = 2;
pub const ABI_BOTH_SIDES: u32 = 4;
/// `normal` is the offset plane's normal as given, no side rule.
pub const ABI_RAW_NORMAL: u32 = 8;
/// `distance` is signed and the plane is the curve's own (`bridge.offset_curve`), no side rule;
/// `normal`, when given, is the InCPlane normal.
pub const ABI_SIGNED: u32 = 16;

/// Flatten objects: `[object_count, then per object: segment_count, then per segment: kind,
/// degree, rational, knot_count, cv_count, knots..., cvs (4 each)...]`.
pub fn serialize(objects: &[Object]) -> Vec<f64> {
    let mut out = vec![objects.len() as f64];
    for o in objects {
        out.push(o.len() as f64);
        for c in o {
            out.extend([
                f64::from(c.kind),
                c.degree as f64,
                f64::from(u8::from(c.rational)),
                c.knots.len() as f64,
                c.count() as f64,
            ]);
            out.extend(&c.knots);
            out.extend(&c.cvs);
        }
    }
    out
}

/// One offset for the host (`serialize` then `[exact, deviation, circle radius or NaN]`;
/// `text` is the `run` suffix, or the warning in the RAW/SIGNED modes): `side` (3 doubles) picks the side when not null; `normal`
/// (3 doubles) is the InCPlane normal when not null. Writes the serialized objects to `out`
/// and the result-line suffix (or the refusal) to `text`; `lens` = `[doubles, text bytes]`.
/// Returns 0 (done), 1 (refused: `text` is the reason), 4 (room: only `lens` written), or -1
/// for malformed input.
///
/// # Safety
/// Every pointer references the stated number of readable (or writable) elements; nullable
/// ones may be null.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_offset_v1(
    order: u32,
    rational: u32,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    distance: f64,
    normal: *const f64,
    side: *const f64,
    corner: u32,
    cap: u32,
    flags: u32,
    tolerance: f64,
    out: *mut f64,
    out_capacity: usize,
    text: *mut u8,
    text_capacity: usize,
    lens: *mut u64,
) -> i32 {
    let read3 = |p: *const f64| -> Option<Option<P3>> {
        if p.is_null() {
            return Some(None);
        }
        let s = unsafe { crate::checked_slice(p, 3) }?;
        Some(Some([s[0], s[1], s[2]]))
    };
    let (Some(k), Some(v), Some(nrm), Some(sd)) = (
        unsafe { crate::checked_slice(knots, knot_count) },
        unsafe { crate::checked_slice(cvs, 4 * cv_count) },
        read3(normal),
        read3(side),
    ) else {
        return -1;
    };
    if lens.is_null()
        || order < 2
        || rational > 1
        || cap > CAP_ROUND
        || corner > CORNER_SMOOTH
        || !distance.is_finite()
    {
        return -1;
    }
    let c = Nc {
        kind: KIND_NURBS,
        degree: order as usize - 1,
        rational: rational == 1,
        knots: k.to_vec(),
        cvs: v.to_vec(),
    };
    if c.view().is_none() {
        return -1;
    }
    let o = Options {
        corner,
        cap,
        loose: flags & ABI_LOOSE != 0,
        trim: flags & ABI_TRIM != 0,
        tolerance,
    };
    let single = |r: Offsetted| {
        let trailer = [
            f64::from(u8::from(r.exact)),
            r.deviation,
            r.circle_radius.unwrap_or(f64::NAN),
        ];
        (r.objects, r.warning, trailer)
    };
    let result = if flags & ABI_RAW_NORMAL != 0 {
        let Some(n) = nrm else { return -1 };
        curve_offset(&c, distance, n, &o).map(single)
    } else if flags & ABI_SIGNED != 0 {
        offset_curve(&c, distance, nrm, &o).map(single)
    } else {
        run(&c, distance, sd, flags & ABI_BOTH_SIDES != 0, nrm, &o)
            .map(|r| (r.objects, r.suffix, [1.0, 0.0, f64::NAN]))
    };
    let (data, message, code) = match result {
        Ok((objects, text, trailer)) => {
            let mut data = serialize(&objects);
            data.extend(trailer);
            (data, text, 0)
        }
        Err(reason) => (Vec::new(), reason, 1),
    };
    unsafe {
        *lens = data.len() as u64;
        *lens.add(1) = message.len() as u64;
    }
    if data.len() > out_capacity || message.len() > text_capacity {
        return 4;
    }
    let (Some(o_out), Some(t_out)) = (
        unsafe { crate::checked_slice_mut(out, data.len()) },
        unsafe { crate::checked_slice_mut(text, message.len()) },
    ) else {
        return -1;
    };
    o_out.copy_from_slice(&data);
    t_out.copy_from_slice(message.as_bytes());
    code
}
