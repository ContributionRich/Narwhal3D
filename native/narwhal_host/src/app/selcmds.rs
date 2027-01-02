// SPDX-License-Identifier: GPL-3.0-or-later
//! The prompted and measured selection commands (#1303): SelName, SelID, SelGroup,
//! SelKey, SelValue, SelKeyValue, SelLayer, SelDup, SelDupAll, SelBadObjects,
//! SelNonManifold, SelShortCrv and SelSmall, SelOpenMesh and SelClosedMesh (#1684, #1685),
//! SelSubD, SelOpenSubD and SelClosedSubD (#1923-#1925), and FindText (#1227), which looks for a typed text.
//!
//! The rules, prompts, refusals and report lines are command_core's `selection` (the
//! same policy today's `_NativeSelectCmd` family calls); this module only asks the
//! prompts (command_core `Protocol` TEXT steps, or `threshold_step`), reports one fact
//! row per displayed object -- its document name, layer, groups, user text and the
//! command's measured fact -- and applies the rows. Selection is not an Undo step.
//!
//! Host facts (OURS where noted):
//! * SelShortCrv: the exact arc length (pure_core `nurbs_curve_length`).
//! * SelSmall: the exact tight bounding-box diagonal of curves (pure_core extremum
//!   solver), points (0) and meshes (their vertices); surfaces and solids use their
//!   exact shape's OCCT-measured box (host_document `exact_bounds`), never a display mesh.
//! * SelDup, SelDupAll: a fingerprint of the shape and position -- the curve's order, knots and
//!   control points, the point, the mesh, the solid's exact recipe or the brep's faces.
//! * SelBadObjects: openNURBS-style validity of the stored data (finite coordinates;
//!   curve order, knot count and order, positive weights; mesh indices in range).
//! * SelNonManifold: a mesh edge used by more than two triangles; for polysurfaces and
//!   solids an edge of the exact OCCT topology used by more than two faces (host_document
//!   `has_non_manifold_edge`). A shape with no readable exact form is named unreadable.
//! * SelOpenMesh, SelClosedMesh: the faces at each edge of the mesh (pure_core
//!   `classify_mesh_edges`). OURS: vertices at one place count as one, so an unwelded seam is
//!   no opening; a mesh without a naked edge but with an edge of three or more faces is
//!   neither, and is told.
//! * SelDim, SelDot, SelHatch (#1733-#1735): the object's openNURBS class. OURS: a centre mark
//!   is no dimension, since it measures nothing.
use super::{intersect_self, App, Changed};
use crate::document::Geometry;
use narwhal_command_core::find_text::{FindStep, FindText};
use narwhal_command_core::protocol::{Context, Descriptor, Next, Protocol, StepKind};
use narwhal_command_core::selection::{
    self as sel, ObjectFacts, OptionPrompt, OptionStep, Threshold, ThresholdStep,
};
use narwhal_host_document as hd;
use narwhal_host_document::annotation::{AnnotationKind as A, DimensionKind as D};
use std::sync::Arc;

const CONTINUOUS: &str = "Continuous";

pub(super) struct Running {
    name: &'static str,
    command: u32,
    proto: Option<Protocol>,
    threshold: Threshold,
    /// FindText's options.
    find: FindText,
    /// FindText's replacement text (`Replace=`): a find with one replaces every match.
    replace: Option<String>,
    /// SelEllipse, SelPeriodic, SelRational and SelDegree's options.
    opts: Option<OptionPrompt>,
    /// SelNonPlanarSrf and SelKinked: the tolerance asked (model units / degrees).
    tolerance: f64,
}

const COMMANDS: &[(&str, u32, &[&str])] = &[
    ("SelName", sel::SELECT_NAME, &["Object name:"]),
    ("SelID", sel::SELECT_ID, &["Object ID:"]),
    ("SelGroup", sel::SELECT_GROUP, &["Group name:"]),
    ("SelKey", sel::SELECT_KEY, &["Enter text key:"]),
    ("SelValue", sel::SELECT_VALUE, &["Enter text value:"]),
    (
        "SelKeyValue",
        sel::SELECT_KEY_VALUE,
        &["Enter text key:", "Enter text value:"],
    ),
    ("SelLayer", sel::SELECT_LAYER, &["Layer name:"]),
    ("SelDup", sel::SELECT_DUPLICATES, &[]),
    ("SelDupAll", sel::SELECT_ALL_DUPLICATES, &[]),
    ("SelBadObjects", sel::SELECT_BAD_OBJECTS, &[]),
    ("SelNonManifold", sel::SELECT_NON_MANIFOLD, &[]),
    ("SelShortCrv", sel::SELECT_SHORT_CURVES, &[]),
    ("SelSmall", sel::SELECT_SMALL, &[]),
    ("SelControls", sel::SELECT_CONTROLS, &[]),
    ("SelOpenMesh", sel::SELECT_OPEN_MESHES, &[]),
    ("SelClosedMesh", sel::SELECT_CLOSED_MESHES, &[]),
    ("SelPtCloud", sel::SELECT_POINT_CLOUDS, &[]),
    ("FindText", sel::SELECT_TEXT, &[]),
    ("SelLeader", sel::SELECT_LEADERS, &[]),
    ("SelDimLinear", sel::SELECT_LINEAR_DIMENSIONS, &[]),
    ("SelDimAngular", sel::SELECT_ANGULAR_DIMENSIONS, &[]),
    ("SelDimRadial", sel::SELECT_RADIAL_DIMENSIONS, &[]),
    ("SelDimOrdinate", sel::SELECT_ORDINATE_DIMENSIONS, &[]),
    ("SelDimCentermark", sel::SELECT_CENTERMARKS, &[]),
    ("SelSelfIntersectingCrv", sel::SELECT_SELF_INTERSECTING, &[]),
    ("SelCircle", sel::SELECT_CIRCLES, &[]),
    ("SelArc", sel::SELECT_ARCS, &[]),
    ("SelNonPlanarCrv", sel::SELECT_NON_PLANAR_CURVES, &[]),
    ("SelLinetype", sel::SELECT_LINETYPE, &["Linetype name:"]),
    ("SelDim", sel::SELECT_DIMENSIONS, &[]),
    ("SelDot", sel::SELECT_TEXT_DOTS, &[]),
    ("SelHatch", sel::SELECT_HATCHES, &[]),
    // NEW (OURS prompt, #1776).
    (
        "SelAnnotationStyle",
        sel::SELECT_ANNOTATION_STYLE,
        &["Annotation style name:"],
    ),
    ("SelEllipse", sel::SELECT_ELLIPSES, &[]),
    ("SelPeriodic", sel::SELECT_PERIODIC, &[]),
    ("SelRational", sel::SELECT_RATIONAL, &[]),
    ("SelSingleSpan", sel::SELECT_SINGLE_SPAN, &[]),
    ("SelDegree", sel::SELECT_DEGREE, &[]),
    // #1831, #1832, #1833, #1855 (OURS prompts for the last two).
    ("SelSolid", sel::SELECT_SOLIDS, &[]),
    ("SelAnnotation", sel::SELECT_ANNOTATIONS, &[]),
    ("SelNonPlanarSrf", sel::SELECT_NON_PLANAR_SURFACES, &[]),
    ("SelKinked", sel::SELECT_KINKED, &[]),
    // #1925, #1923, #1924.
    ("SelSubD", sel::SELECT_SUBDS, &[]),
    ("SelOpenSubD", sel::SELECT_OPEN_SUBDS, &[]),
    ("SelClosedSubD", sel::SELECT_CLOSED_SUBDS, &[]),
];

#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    COMMANDS.iter().map(|c| c.0).collect()
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn finite(p: &[f64]) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn curve_valid(c: &crate::document::NurbsCurve) -> bool {
    let n = c.cvs.len() / 4;
    c.order >= 2
        && c.cvs.len().is_multiple_of(4)
        && n >= c.order
        && c.knots.len() == n + c.order - 2
        && finite(&c.cvs)
        && finite(&c.knots)
        && c.knots.windows(2).all(|w| w[0] <= w[1])
        && c.knots[c.order - 2] < c.knots[n - 1]
        && c.cvs.chunks_exact(4).all(|h| h[3] > 0.0)
}

fn valid(g: &Geometry) -> bool {
    match g {
        Geometry::Point(p) => finite(p),
        Geometry::Curve(c) => curve_valid(c),
        Geometry::Mesh {
            vertices,
            triangles,
        } => {
            vertices.iter().all(|v| finite(v))
                && triangles
                    .iter()
                    .all(|t| t.iter().all(|&i| (i as usize) < vertices.len()))
        }
        _ => true,
    }
}

/// A mesh edge shared by more than two triangles.
fn mesh_non_manifold(triangles: &[[u32; 3]]) -> bool {
    let mut uses: std::collections::HashMap<(u32, u32), u32> = Default::default();
    for t in triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    uses.values().any(|&n| n > 2)
}

/// `Some(true)`: every edge of the mesh has exactly two faces; `Some(false)`: one has a single
/// face. `None`: neither, or the mesh cannot be read.
fn mesh_closed(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> Option<bool> {
    use narwhal_pure_core::show_edges::{classify_mesh_edges, MeshEdgeClass};
    if triangles.is_empty() {
        return None;
    }
    let faces: Vec<[u32; 4]> = triangles.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
    let edges = classify_mesh_edges(vertices, &faces)?;
    let has = |class| edges.iter().any(|e| e.1 == class);
    if has(MeshEdgeClass::Naked) {
        return Some(false);
    }
    (!has(MeshEdgeClass::NonManifold)).then_some(true)
}

fn diagonal(lo: [f64; 3], hi: [f64; 3]) -> f64 {
    narwhal_command_core::text::dist(lo, hi)
}

/// SelShortCrv / SelSmall's measure (`None`: not measured).
fn measure(command: u32, g: &Geometry) -> Option<f64> {
    match (command, g) {
        (sel::SELECT_SHORT_CURVES, Geometry::Curve(c)) => {
            narwhal_pure_core::arclength::nurbs_curve_length(c.order, &c.knots, &c.cvs, c.rational)
                .ok()
        }
        (sel::SELECT_SMALL, Geometry::Curve(c)) => {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
            let b = narwhal_pure_core::bounding_box::nurbs_curve_bounding_box(&n)?;
            Some(diagonal([b[0], b[1], b[2]], [b[3], b[4], b[5]]))
        }
        (sel::SELECT_SMALL, Geometry::Point(_)) => Some(0.0),
        (sel::SELECT_SMALL, Geometry::Mesh { vertices, .. }) if !vertices.is_empty() => {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for v in vertices {
                for i in 0..3 {
                    lo[i] = lo[i].min(v[i]);
                    hi[i] = hi[i].max(v[i]);
                }
            }
            Some(diagonal(lo, hi))
        }
        _ => None,
    }
}

/// SelNonPlanarSrf and SelKinked ask a tolerance before they select.
/// SelAnnotation: the openNURBS classes of texts, dimensions, leaders and dots.
fn annotation_class(class: &str) -> bool {
    matches!(
        class,
        "ON_Text"
            | "ON_Leader"
            | "ON_TextDot"
            | "ON_DimLinear"
            | "ON_DimAngular"
            | "ON_DimRadial"
            | "ON_DimOrdinate"
            | "ON_Centermark"
    )
}

fn asks_tolerance(command: u32) -> bool {
    matches!(
        command,
        sel::SELECT_NON_PLANAR_SURFACES | sel::SELECT_KINKED
    )
}

fn tolerance_option(command: u32) -> &'static str {
    if command == sel::SELECT_KINKED {
        "AngleTolerance"
    } else {
        "Tolerance"
    }
}

/// OURS wording: the tolerance prompt with its default (Enter keeps it).
fn tolerance_prompt(command: u32, value: f64) -> String {
    let what = if command == sel::SELECT_KINKED {
        "Angle tolerance in degrees"
    } else {
        "Planarity tolerance"
    };
    format!(
        "{what} <{value}> ( {}={value} ):",
        tolerance_option(command)
    )
}

/// A typed tolerance: a number of 0 or more, `Option=value`, or Enter for `current`.
fn parse_tolerance(command: u32, line: &str, current: f64) -> Result<f64, String> {
    let text = line.trim();
    if text.is_empty() {
        return Ok(current);
    }
    let option = tolerance_option(command);
    let value = match text.split_once('=') {
        Some((k, v)) if k.trim().eq_ignore_ascii_case(option) => v.trim(),
        Some(_) => text,
        None => text,
    };
    match value.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err(format!("{option} must be a number of 0 or more")),
    }
}

/// SelNonPlanarSrf: how far the surface's control net leaves the plane through three
/// spread control points. A NURBS surface lies in the convex hull of its control points,
/// so a net within the tolerance is a surface within it, and an exactly flat surface has a
/// flat net (its basis functions are independent). OURS: that plane, not the best-fit one.
pub(super) fn net_deviation(points: &[[f64; 3]]) -> f64 {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let Some(&a) = points.first() else {
        return 0.0;
    };
    let far = |key: &dyn Fn([f64; 3]) -> f64| {
        points
            .iter()
            .copied()
            .max_by(|p, q| key(*p).total_cmp(&key(*q)))
            .unwrap_or(a)
    };
    let b = far(&|p| dot(sub(p, a), sub(p, a)));
    let ab = sub(b, a);
    let c = far(&|p| {
        let n = cross(ab, sub(p, a));
        dot(n, n)
    });
    let n = cross(ab, sub(c, a));
    let len = dot(n, n).sqrt();
    if len <= f64::EPSILON * dot(ab, ab).max(1.0) {
        return 0.0;
    }
    points
        .iter()
        .map(|p| (dot(sub(*p, a), n) / len).abs())
        .fold(0.0, f64::max)
}

/// SelKinked: whether the exact curve turns by more than `degrees` anywhere. A NURBS curve
/// can only lose tangent continuity at a knot of multiplicity >= its degree; there the curve
/// passes through a control point, and the tangents on either side point along the first
/// distinct control points before and after it (exact for rational curves too). A closed
/// curve is also tested at its seam (OURS).
pub(super) fn has_kink(c: &crate::document::NurbsCurve, degrees: f64) -> bool {
    let p: Vec<[f64; 3]> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let n = p.len();
    let degree = c.order.saturating_sub(1);
    if degree == 0 || n < 3 || c.knots.len() != n + degree - 1 {
        return false;
    }
    let same = |a: [f64; 3], b: [f64; 3]| (0..3).all(|k| a[k] == b[k]);
    let dir = |from: usize, step: isize| -> Option<[f64; 3]> {
        let mut j = from as isize + step;
        while (0..n as isize).contains(&j) {
            let q = p[j as usize];
            if !same(q, p[from]) {
                let d = [0, 1, 2].map(|k| (q[k] - p[from][k]) * step as f64);
                return Some(d);
            }
            j += step;
        }
        None
    };
    let turn = |a: [f64; 3], b: [f64; 3]| {
        let d: f64 = (0..3).map(|k| a[k] * b[k]).sum();
        let la = a.iter().map(|x| x * x).sum::<f64>().sqrt();
        let lb = b.iter().map(|x| x * x).sum::<f64>().sqrt();
        (d / (la * lb)).clamp(-1.0, 1.0).acos().to_degrees()
    };
    let limit = degrees.max(0.0);
    let k = &c.knots;
    // Interior knot runs: k[a..a + m] equal, a > degree - 1, end before the last span.
    let mut a = degree;
    while a + degree < k.len() {
        let mut m = 1;
        while a + m < k.len() && k[a + m] == k[a] {
            m += 1;
        }
        if a + m + degree - 1 < k.len() && m >= degree && k[a] > k[degree - 1] {
            // The curve passes through control point `a` at this knot.
            let at = a + m - degree;
            if let (Some(l), Some(r)) = (dir(at, -1), dir(at, 1)) {
                if turn(l, r) > limit {
                    return true;
                }
            }
        }
        a += m;
    }
    let closed = same(p[0], p[n - 1]);
    if closed {
        if let (Some(l), Some(r)) = (dir(n - 1, -1), dir(0, 1)) {
            return turn(l, r) > limit;
        }
    }
    false
}

/// Whether SelDim, SelDot or SelHatch selects an object of this openNURBS class.
fn drafting_class(command: u32, class: &str) -> bool {
    match class {
        "ON_DimLinear" | "ON_DimAngular" | "ON_DimRadial" | "ON_DimOrdinate" => {
            command == sel::SELECT_DIMENSIONS
        }
        "ON_TextDot" => command == sel::SELECT_TEXT_DOTS,
        "ON_Hatch" => command == sel::SELECT_HATCHES,
        _ => false,
    }
}

/// Whether SelDimOrdinate or SelDimCentermark selects an object of this openNURBS class
/// (#1936, #1937). A centre cross made by CenterMark is plain line curves, not one.
fn dim_family_class(command: u32, class: &str) -> bool {
    match class {
        "ON_DimOrdinate" => command == sel::SELECT_ORDINATE_DIMENSIONS,
        "ON_Centermark" => command == sel::SELECT_CENTERMARKS,
        _ => false,
    }
}

fn fingerprint(g: &Geometry) -> Option<String> {
    Some(match g {
        Geometry::Point(p) => format!("Point {p:?}"),
        Geometry::Curve(c) => format!("Curve {} {:?} {:?}", c.order, c.knots, c.cvs),
        Geometry::Mesh {
            vertices,
            triangles,
        } => format!("Mesh {vertices:?} {triangles:?}"),
        Geometry::Solid(s) => format!("Solid {s:?}"),
        Geometry::Brep { faces, .. } => format!("Brep {faces:?}"),
        _ => return None,
    })
}

/// openNURBS `ON_PointsAreCoincident` for homogeneous CVs (relative `ON_SQRT_EPSILON`).
fn cvs_coincide(a: &[f64], b: &[f64]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (x - y).abs() <= (x.abs() + y.abs()) * 1.490116119384766e-8 + 1e-300)
}

/// openNURBS `ON_IsKnotVectorPeriodic` (degree 1 is never periodic).
fn knots_periodic(order: usize, n: usize, knot: &[f64]) -> bool {
    if order < 3 || knot.len() != n + order - 2 {
        return false;
    }
    if (order <= 4 && n < order + 2) || (order > 4 && n < 2 * order - 2) {
        return false;
    }
    let tol = ((knot[order - 1] - knot[order - 3]).abs() * 1.490116119384766e-8)
        .max((knot[n - 1] - knot[order - 2]).abs() * 1.490116119384766e-8);
    let k1 = n - order + 1;
    (0..2 * (order - 2))
        .all(|i| (knot[i + 1] - knot[i] + knot[k1 + i] - knot[k1 + i + 1]).abs() <= tol)
}

/// openNURBS `ON_NurbsCurve::IsPeriodic`: periodic knots and the last `degree` CVs are
/// the first ones again. `cv(i)` is the i-th homogeneous CV.
fn periodic<'a>(order: usize, n: usize, knots: &[f64], cv: impl Fn(usize) -> &'a [f64]) -> bool {
    knots_periodic(order, n, knots)
        && (0..order - 1).all(|i| cvs_coincide(cv(i), cv(n - order + 1 + i)))
}

/// Weights not all equal (SelRational's rule; a rational flag with equal weights is not).
fn unequal_weights(rational: bool, cvs: &[f64]) -> bool {
    let w: Vec<f64> = cvs.chunks_exact(4).map(|h| h[3]).collect();
    rational && w.iter().any(|x| (x - w[0]).abs() > w[0].abs() * 1e-12)
}

/// Exactly one span: no distinct knot inside the domain.
fn single_span(c: &crate::document::NurbsCurve) -> bool {
    let n = c.cvs.len() / 4;
    if c.order < 2 || n < c.order || c.knots.len() != n + c.order - 2 {
        return false;
    }
    let (a, b) = (c.knots[c.order - 2], c.knots[n - 1]);
    a < b && c.knots[c.order - 2..n].iter().all(|&k| k == a || k == b)
}

/// The exact ellipse test of SelEllipse: a closed, rational, planar curve whose points
/// all lie on one ellipse within `tol`. OURS method: least-squares conic through 24
/// exact points per span, then every point at the half-steps (not used by the fit)
/// checked by its first-order geometric distance to that conic. Non-rational curves are
/// never exact ellipses.
fn exact_ellipse(c: &crate::document::NurbsCurve, tol: f64) -> bool {
    use narwhal_pure_core::nearest::Nurbs;
    if !c.rational || c.order < 3 {
        return false;
    }
    let Some(curve) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
        return false;
    };
    let (t0, t1) = curve.domain();
    let p0 = curve.point(t0);
    let d = |a: [f64; 3], b: [f64; 3]| narwhal_command_core::text::dist(a, b);
    if d(p0, curve.point(t1)) > tol {
        return false;
    }
    let mut breaks: Vec<f64> = c
        .knots
        .iter()
        .copied()
        .filter(|&k| k >= t0 && k <= t1)
        .collect();
    breaks.dedup();
    let sample = |offset: f64| -> Vec<[f64; 3]> {
        let mut out = Vec::new();
        for w in breaks.windows(2) {
            for i in 0..24 {
                out.push(curve.point(w[0] + (w[1] - w[0]) * (i as f64 + offset) / 24.0));
            }
        }
        out
    };
    let (fit, check) = (sample(0.0), sample(0.5));
    let m = fit.len() as f64;
    let mut o = [0.0; 3];
    for p in &fit {
        for k in 0..3 {
            o[k] += p[k] / m;
        }
    }
    // Plane normal by Newell's method over the closed sample polygon.
    let mut nrm = [0.0; 3];
    for (i, p) in fit.iter().enumerate() {
        let q = fit[(i + 1) % fit.len()];
        nrm[0] += (p[1] - q[1]) * (p[2] + q[2]);
        nrm[1] += (p[2] - q[2]) * (p[0] + q[0]);
        nrm[2] += (p[0] - q[0]) * (p[1] + q[1]);
    }
    let len = d(nrm, [0.0; 3]);
    if len == 0.0 {
        return false;
    }
    let nrm = nrm.map(|v| v / len);
    let sub = |p: [f64; 3]| [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let far = fit
        .iter()
        .map(|&p| sub(p))
        .fold([0.0; 3], |a, p| if dot(p, p) > dot(a, a) { p } else { a });
    let s = dot(far, far).sqrt();
    if s == 0.0 {
        return false;
    }
    let ax = far.map(|v| v / s);
    let ay = [
        nrm[1] * ax[2] - nrm[2] * ax[1],
        nrm[2] * ax[0] - nrm[0] * ax[2],
        nrm[0] * ax[1] - nrm[1] * ax[0],
    ];
    let flat = |p: [f64; 3]| {
        let v = sub(p);
        (dot(v, ax) / s, dot(v, ay) / s, dot(v, nrm))
    };
    if fit.iter().chain(&check).any(|&p| flat(p).2.abs() > tol) {
        return false;
    }
    let row = |x: f64, y: f64| [x * x, x * y, y * y, x, y, 1.0];
    let mut mm = [[0.0f64; 6]; 6];
    for &p in &fit {
        let (x, y, _) = flat(p);
        let r = row(x, y);
        for i in 0..6 {
            for j in 0..6 {
                mm[i][j] += r[i] * r[j];
            }
        }
    }
    let Some(q) = smallest_eigenvector(mm) else {
        return false;
    };
    let (a, b, cc) = (q[0], q[1], q[2]);
    if b * b - 4.0 * a * cc >= 0.0 {
        return false;
    }
    check.iter().chain(&fit).all(|&p| {
        let (x, y, _) = flat(p);
        let value: f64 = row(x, y).iter().zip(&q).map(|(r, k)| r * k).sum();
        let gx = 2.0 * a * x + b * y + q[3];
        let gy = b * x + 2.0 * cc * y + q[4];
        let g = (gx * gx + gy * gy).sqrt();
        g > 0.0 && value.abs() / g * s <= tol
    })
}

/// The unit eigenvector of the smallest eigenvalue of a symmetric positive
/// semi-definite 6x6 matrix, by shifted inverse iteration.
fn smallest_eigenvector(mut m: [[f64; 6]; 6]) -> Option<[f64; 6]> {
    let trace: f64 = (0..6).map(|i| m[i][i]).sum();
    if trace.is_nan() || trace <= 0.0 {
        return None;
    }
    for (i, r) in m.iter_mut().enumerate() {
        r[i] += trace * 1e-15;
    }
    let mut v = [1.0, 0.3, 0.7, -0.2, 0.5, -0.9];
    for _ in 0..60 {
        let mut a = m;
        let mut x = v;
        for k in 0..6 {
            let p = (k..6).max_by(|&i, &j| a[i][k].abs().total_cmp(&a[j][k].abs()))?;
            a.swap(k, p);
            x.swap(k, p);
            if a[k][k] == 0.0 {
                return None;
            }
            for i in k + 1..6 {
                let f = a[i][k] / a[k][k];
                let pivot = a[k];
                for (y, p) in a[i][k..].iter_mut().zip(&pivot[k..]) {
                    *y -= f * p;
                }
                x[i] -= f * x[k];
            }
        }
        for k in (0..6).rev() {
            let s: f64 = (k + 1..6).map(|j| a[k][j] * x[j]).sum();
            x[k] = (x[k] - s) / a[k][k];
        }
        let n = x.iter().map(|t| t * t).sum::<f64>().sqrt();
        if !(n > 0.0 && n.is_finite()) {
            return None;
        }
        v = x.map(|t| t / n);
    }
    Some(v)
}

/// SelEllipse, SelPeriodic, SelRational, SelSingleSpan and SelDegree's per-object rule.
/// `args` are SelDegree's degree first, then `Name=true|false` toggles. Surfaces are
/// single-face breps (their one NURBS surface, either direction); solids kept only as an
/// exact OCCT shape are never taken.
fn class_match(command: u32, g: &Geometry, args: &[String], tol: f64) -> bool {
    let on = |n: &str| args.iter().any(|a| *a == format!("{n}=true"));
    let degree: usize = match command {
        sel::SELECT_DEGREE => match args.first().and_then(|a| a.parse().ok()) {
            Some(d) => d,
            None => return false,
        },
        _ => 0,
    };
    match g {
        Geometry::Curve(c) => {
            let n = c.cvs.len() / 4;
            match command {
                sel::SELECT_ELLIPSES => {
                    exact_ellipse(c, tol)
                        && (on("IncludeCircles")
                            || !narwhal_pure_core::dim_diameter::recognize_nurbs_circle(
                                c.order, &c.knots, &c.cvs, c.rational,
                            )
                            .is_ok_and(|r| r.is_full_circle))
                }
                sel::SELECT_PERIODIC => {
                    on("Curves") && periodic(c.order, n, &c.knots, |i| &c.cvs[i * 4..i * 4 + 4])
                }
                sel::SELECT_RATIONAL => on("Curves") && unequal_weights(c.rational, &c.cvs),
                sel::SELECT_SINGLE_SPAN => single_span(c),
                sel::SELECT_DEGREE => on("Curves") && c.order == degree + 1,
                _ => false,
            }
        }
        Geometry::Brep { faces, .. } if faces.len() == 1 => {
            let s = &faces[0].surface;
            let cv = |i: usize, j: usize| {
                let k = (i * s.count[1] + j) * 4;
                &s.cvs[k..k + 4]
            };
            let periodic_in = |dir: usize| {
                let (n, m) = (s.count[dir], s.count[1 - dir]);
                knots_periodic(s.order[dir], n, &s.knots[dir])
                    && (0..m).all(|row| {
                        periodic(s.order[dir], n, &s.knots[dir], |i| {
                            if dir == 0 {
                                cv(i, row)
                            } else {
                                cv(row, i)
                            }
                        })
                    })
            };
            on("Surfaces")
                && s.cvs.len() == s.count[0] * s.count[1] * 4
                && match command {
                    sel::SELECT_PERIODIC => periodic_in(0) || periodic_in(1),
                    sel::SELECT_RATIONAL => unequal_weights(s.rational, &s.cvs),
                    sel::SELECT_DEGREE => s.order.contains(&(degree + 1)),
                    _ => false,
                }
        }
        _ => false,
    }
}

impl App {
    /// The fact rows (aligned with `scene.doc.objects`), each named by its document name.
    /// A SubD is drawn as a mesh, but it is no mesh: its row is a SubD, so the mesh
    /// filters skip it and the SubD filters count it.
    pub(super) fn mark_subds(&self, facts: &mut [ObjectFacts]) {
        let Some(doc) = self.history.authority.as_ref().map(|a| &a.doc) else {
            return;
        };
        for (f, o) in facts.iter_mut().zip(&self.scene.doc.objects) {
            if doc
                .object(hd::Id(o.id))
                .is_some_and(|x| x.geometry.class == "ON_SubD")
            {
                f.kind = sel::OBJECT_SUBD;
            }
        }
    }

    fn selc_facts(&self, command: u32) -> (Vec<ObjectFacts>, Vec<String>, Vec<String>) {
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let mut facts =
            crate::select::facts_with_closed(&self.scene.doc, &locked, &|id| self.shape_facts(id));
        self.mark_subds(&mut facts);
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        let layers: Vec<hd::Id> =
            doc.map_or(Vec::new(), |d| d.layers().iter().map(|l| l.id).collect());
        let groups: Vec<hd::Id> =
            doc.map_or(Vec::new(), |d| d.groups().iter().map(|g| g.id).collect());
        for (f, o) in facts.iter_mut().zip(&self.scene.doc.objects) {
            let attrs = doc
                .and_then(|d| d.object(hd::Id(o.id)))
                .map(|x| &x.attributes);
            if let Some(a) = attrs {
                f.name = a.name.clone();
                f.layer = layers.iter().position(|l| *l == a.layer).unwrap_or(0) as u32;
                f.groups = a
                    .groups
                    .iter()
                    .filter_map(|g| groups.iter().position(|x| x == g).map(|i| i as u32))
                    .collect();
                f.user_text = a.user_strings.clone();
            }
            // A type filter's report looks the objects up by name, and dimensions, dots and
            // hatches mostly have none.
            if sel::is_type_filter(command) {
                f.name = o.id_string();
            }
            f.fingerprint = match command {
                sel::SELECT_ID => Some(o.id_string()),
                sel::SELECT_DUPLICATES | sel::SELECT_ALL_DUPLICATES => fingerprint(&o.geometry),
                sel::SELECT_SHORT_CURVES => measure(command, &o.geometry).map(|v| format!("{v:?}")),
                // Surfaces and solids: the exact shape's OCCT-measured box.
                sel::SELECT_SMALL => measure(command, &o.geometry)
                    .or_else(|| {
                        let b = doc?.exact_bounds(hd::Id(o.id)).ok()?;
                        Some(diagonal([b[0], b[1], b[2]], [b[3], b[4], b[5]]))
                    })
                    .map(|v| format!("{v:?}")),
                _ => None,
            };
            // A CageEdit control cage: it carries a readable cage binding.
            if command == sel::SELECT_CONTROLS && self.cage_binding_of(o.id).is_some() {
                f.flags |= sel::OBJECT_CAGE_CONTROL;
            }
            if command == sel::SELECT_BAD_OBJECTS && !valid(&o.geometry) {
                f.flags |= sel::OBJECT_INVALID;
            }
            if matches!(
                command,
                sel::SELECT_OPEN_MESHES | sel::SELECT_CLOSED_MESHES | sel::SELECT_SOLIDS
            ) {
                if let Geometry::Mesh {
                    vertices,
                    triangles,
                } = &o.geometry
                {
                    f.flags |= match mesh_closed(vertices, triangles) {
                        Some(true) => sel::OBJECT_CLOSED,
                        Some(false) => 0,
                        None => sel::OBJECT_CLOSED_UNKNOWN,
                    };
                }
            }
            if command == sel::SELECT_NON_MANIFOLD {
                match &o.geometry {
                    Geometry::Mesh { triangles, .. } => {
                        f.flags &= !sel::OBJECT_SHAPE_UNKNOWN;
                        if mesh_non_manifold(triangles) {
                            f.flags |= sel::OBJECT_NON_MANIFOLD;
                        }
                    }
                    // Polysurfaces and solids: the exact OCCT topology's edge-to-face
                    // counts (`bridge.has_non_manifold_edge`); unreadable is said by name.
                    Geometry::Brep { .. } | Geometry::Solid(_) => {
                        match doc.map(|d| d.has_non_manifold_edge(hd::Id(o.id))) {
                            Some(Ok(nm)) => {
                                f.flags &= !sel::OBJECT_SHAPE_UNKNOWN;
                                if nm {
                                    f.flags |= sel::OBJECT_NON_MANIFOLD;
                                }
                            }
                            _ => f.flags |= sel::OBJECT_SHAPE_UNKNOWN,
                        }
                    }
                    _ => f.flags |= sel::OBJECT_SHAPE_UNKNOWN,
                }
            }
        }
        let table: Vec<String> = match command {
            sel::SELECT_GROUP => doc.map_or(Vec::new(), |d| {
                d.groups().iter().map(|g| g.name.clone()).collect()
            }),
            sel::SELECT_LAYER => doc.map_or(Vec::new(), |d| {
                // Full paths ("Parent::Child") so a typed sublayer path matches
                // (reference help: -SelLayer accepts A::B and A::*).
                d.layers()
                    .iter()
                    .map(|l| d.layer_full_path(l.id).unwrap_or_else(|| l.name.clone()))
                    .collect()
            }),
            _ => Vec::new(),
        };
        let before: Vec<String> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| facts.get(k as usize).map(|f| f.name.clone()))
            .collect();
        (facts, table, before)
    }

    /// Starts one of this module's commands by name.
    pub(super) fn selc_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let &(name, command, prompts) = COMMANDS
            .iter()
            .find(|(n, _, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let threshold = self
            .selc_sticky
            .iter()
            .find(|(c, _)| *c == command)
            .map_or(Threshold::DEFAULT, |(_, t)| *t);
        let proto = (!prompts.is_empty()).then(|| {
            Protocol::new(Arc::new(Descriptor {
                name: name.into(),
                steps: prompts
                    .iter()
                    .map(|p| (p.to_string(), StepKind::Text))
                    .collect(),
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }))
        });
        let run = Running {
            name,
            command,
            proto,
            threshold,
            find: FindText::default(),
            replace: None,
            opts: OptionPrompt::new(command),
            tolerance: self.selc_default_tolerance(command),
        };
        let asks = sel::is_threshold(command)
            || command == sel::SELECT_TEXT
            || run.opts.is_some()
            || asks_tolerance(command);
        if run.proto.is_none() && !asks {
            return Some(self.selc_apply(command, &[]));
        }
        self.selc = Some(run);
        if command == sel::SELECT_LINETYPE {
            let names = self.linetype_names().join(", ");
            self.hud.cmd.message(format!("{name}: linetypes: {names}"));
        } else if command == sel::SELECT_ANNOTATION_STYLE {
            let names = self.annotation_style_names().join(", ");
            self.hud
                .cmd
                .message(format!("{name}: annotation styles: {names}"));
        }
        self.selc_ask();
        Some(quiet())
    }

    fn selc_ask(&mut self) {
        let Some(r) = &self.selc else { return };
        let text = match &r.proto {
            Some(p) => p.prompt(),
            None if r.opts.is_some() => r
                .opts
                .as_ref()
                .map(OptionPrompt::prompt)
                .unwrap_or_default(),
            None if r.command == sel::SELECT_TEXT => r.find.prompt_replacing(r.replace.as_deref()),
            None if asks_tolerance(r.command) => tolerance_prompt(r.command, r.tolerance),
            None => sel::threshold_prompt(r.command, r.threshold).unwrap_or_default(),
        };
        self.post_ask(text);
    }

    pub(super) fn selc_cancel(&mut self) -> Changed {
        let name = self.selc.take().map(|r| r.name).unwrap_or_default();
        self.hud.cmd.message(format!("{name} cancelled"));
        self.sync();
        quiet()
    }

    pub(super) fn selc_input(&mut self, line: &str) -> Changed {
        let Some(r) = self.selc.as_mut() else {
            return Changed::default();
        };
        let command = r.command;
        if command == sel::SELECT_TEXT {
            if line.trim().is_empty() {
                return self.selc_cancel();
            }
            let options = r.find;
            return match options.step(line) {
                FindStep::Ask(next, refusal) => {
                    r.find = next;
                    if let Some(m) = refusal {
                        self.hud.cmd.message(m);
                    }
                    self.selc_ask();
                    quiet()
                }
                FindStep::Replace(with) => {
                    r.replace = with;
                    self.selc_ask();
                    quiet()
                }
                FindStep::Find(wanted) => {
                    let with = r.replace.take();
                    self.selc = None;
                    match with {
                        Some(with) => self.replace_text(options, &wanted, &with),
                        None => self.find_text(options, &wanted),
                    }
                }
            };
        }
        if let Some(o) = r.opts.as_mut() {
            return match o.step(line) {
                OptionStep::Prompt(m) => {
                    if let Some(m) = m {
                        self.hud.cmd.message(m);
                    }
                    self.selc_ask();
                    quiet()
                }
                OptionStep::Cancel => self.selc_cancel(),
                OptionStep::Done(degree) => {
                    // Args: SelDegree's degree first, then each toggle as `Name=bool`.
                    let mut args: Vec<String> = degree.iter().map(u32::to_string).collect();
                    args.extend(o.toggles.iter().map(|(n, v)| format!("{n}={v}")));
                    self.selc = None;
                    self.selc_apply(command, &args)
                }
            };
        }
        if asks_tolerance(command) {
            return match parse_tolerance(command, line, r.tolerance) {
                Ok(t) => {
                    self.selc = None;
                    self.selc_apply(command, &[format!("{t:?}")])
                }
                Err(m) => {
                    self.hud.cmd.message(m);
                    self.selc_ask();
                    quiet()
                }
            };
        }
        if let Some(p) = r.proto.as_mut() {
            let step = p.feed_text(line, &Context::default());
            return match step.next {
                Next::Continue => {
                    if let Some(m) = step.message {
                        self.hud.cmd.message(m);
                    }
                    self.selc_ask();
                    quiet()
                }
                Next::Execute => {
                    let args: Vec<String> = p
                        .args
                        .iter()
                        .map(|a| match a {
                            narwhal_command_core::protocol::Arg::Text(t) => t.clone(),
                            _ => String::new(),
                        })
                        .collect();
                    self.selc = None;
                    self.selc_apply(command, &args)
                }
                _ => {
                    self.selc = None;
                    if let Some(m) = step.message {
                        self.hud.cmd.message(m);
                    }
                    self.sync();
                    quiet()
                }
            };
        }
        match sel::threshold_step(command, r.threshold, line) {
            Some(ThresholdStep::Prompt { state, message }) => {
                r.threshold = state;
                if let Some(m) = message {
                    self.hud.cmd.message(m);
                }
                self.selc_ask();
                quiet()
            }
            Some(ThresholdStep::Done(state)) => {
                self.selc = None;
                self.selc_sticky.retain(|(c, _)| *c != command);
                self.selc_sticky.push((command, state));
                let args = [
                    format!("{:?}", state.limit),
                    if state.omit_points { "Yes" } else { "No" }.to_string(),
                ];
                self.selc_apply(command, &args)
            }
            None => self.selc_cancel(),
        }
    }

    /// FindText with `Replace=` set (reference help: Replace All): in every visible,
    /// unlocked text, leader and dimension, each match of `wanted` in its text (in a
    /// dimension, as typed: "<>" stands for the measurement) becomes `with`, as ONE Undo
    /// step; the changed objects are selected. Block values are found but not replaced.
    fn replace_text(&mut self, options: FindText, wanted: &str, with: &str) -> Changed {
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let facts = crate::select::facts(&self.scene.doc, &locked);
        let Some(auth) = self.history.authority.as_ref() else {
            self.hud.cmd.message("FindText: no document");
            return quiet();
        };
        let mut edits: Vec<(hd::Id, String)> = Vec::new();
        for (o, f) in self.scene.doc.objects.iter().zip(&facts) {
            if f.flags & (sel::OBJECT_HIDDEN | sel::OBJECT_LOCKED) != 0
                || !matches!(o.geometry, Geometry::Annotation { .. })
            {
                continue;
            }
            let id = hd::Id(o.id);
            let Ok(info) = auth.doc.annotation_info(id) else {
                continue;
            };
            if info.kind == narwhal_host_document::annotation::AnnotationKind::Hatch {
                continue;
            }
            if let Some(text) = options.replace_all(&info.text, wanted, with) {
                edits.push((id, text));
            }
        }
        let shown = narwhal_command_core::text::repr(wanted);
        if edits.is_empty() {
            self.hud.cmd.message(format!(
                "FindText: 0 objects with {shown}; nothing replaced"
            ));
            return quiet();
        }
        let n = edits.len();
        let done = self
            .history
            .authority
            .as_mut()
            .expect("checked above")
            .step("FindText", |tx| {
                edits
                    .iter()
                    .try_for_each(|(id, text)| tx.set_annotation_text(*id, text))
            })
            .map(|()| {
                let what = if n == 1 { "object" } else { "objects" };
                format!(
                    "FindText: {shown} replaced by {} in {n} {what}",
                    narwhal_command_core::text::repr(with)
                )
            })
            .map_err(|e| format!("FindText: {e}"));
        let c = self.keep_selection_after_edit(done);
        let ids: Vec<[u8; 16]> = edits.iter().map(|(id, _)| id.0).collect();
        self.scene.selected = (0..self.scene.doc.objects.len() as u32)
            .filter(|&k| ids.contains(&self.scene.doc.objects[k as usize].id))
            .collect();
        // Not `geometry`: the edit is redrawn already, and a second rebuild would drop
        // the selection.
        self.sync();
        c
    }

    /// Selects every visible, unlocked object with a text that holds `wanted`: a text, a
    /// leader or a dimension as it is shown, or a block instance by the values attached to
    /// it. Without a match the selection stays.
    fn find_text(&mut self, options: FindText, wanted: &str) -> Changed {
        let locked: Vec<[u8; 16]> = self.pick_blocked();
        let facts = crate::select::facts(&self.scene.doc, &locked);
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        let found: Vec<u32> = self
            .scene
            .doc
            .objects
            .iter()
            .zip(&facts)
            .enumerate()
            .filter(|(_, (_, f))| f.flags & (sel::OBJECT_HIDDEN | sel::OBJECT_LOCKED) == 0)
            .filter(|(_, (o, _))| match &o.geometry {
                Geometry::Annotation { text, .. } => text
                    .as_ref()
                    .is_some_and(|(_, shown)| options.matches(shown, wanted)),
                Geometry::Instance(_) => {
                    doc.and_then(|d| d.object(hd::Id(o.id))).is_some_and(|i| {
                        let values = &i.attributes.user_strings;
                        values.iter().any(|(_, v)| options.matches(v, wanted))
                    })
                }
                _ => false,
            })
            .map(|(k, _)| k as u32)
            .collect();
        self.hud.cmd.message(FindText::report(wanted, found.len()));
        if !found.is_empty() {
            self.scene.selected = found;
        }
        self.sync();
        quiet()
    }

    /// SelNonPlanarSrf: the model tolerance; SelKinked: the document angle tolerance.
    fn selc_default_tolerance(&self, command: u32) -> f64 {
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        match command {
            sel::SELECT_KINKED => doc.map_or(1.0, |d| d.angle_tolerance_degrees()),
            _ => self.model_tolerance(),
        }
    }

    /// The document's annotation style names, in table order.
    pub(super) fn annotation_style_names(&self) -> Vec<String> {
        self.history.authority.as_ref().map_or_else(Vec::new, |a| {
            a.doc.dim_styles().iter().map(|s| s.name.clone()).collect()
        })
    }

    /// The annotation style named `typed` (any case).
    pub(super) fn annotation_style_named(&self, typed: &str) -> Option<hd::Id> {
        let a = self.history.authority.as_ref()?;
        let typed = typed.trim();
        a.doc
            .dim_styles()
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(typed))
            .map(|s| s.id)
    }

    /// The document's linetype names, `Continuous` first.
    fn linetype_names(&self) -> Vec<String> {
        let mut names = vec![CONTINUOUS.to_string()];
        if let Some(a) = &self.history.authority {
            for l in a.doc.linetypes() {
                if !names.iter().any(|n| n.eq_ignore_ascii_case(&l.name)) {
                    names.push(l.name.clone());
                }
            }
        }
        names
    }

    /// Flags the rows the host-matched filters (#1688-#1693, #1733-#1735) select.
    ///
    /// * SelDimLinear takes aligned and rotated dimensions; SelDimRadial radius and
    ///   diameter ones. Ordinate dimensions are none of the four.
    /// * SelSelfIntersectingCrv: a curve that crosses, touches or runs back over itself
    ///   within the model tolerance (IntersectSelf's exact test, with its limits).
    /// * SelCircle / SelArc: a curve the exact circle recogniser takes, whole / open.
    /// * SelLinetype: the linetype the object draws with -- its own, or its layer's when
    ///   it is By Layer; no linetype is `Continuous`.
    fn selc_match(
        &mut self,
        command: u32,
        args: &[String],
        facts: &mut [ObjectFacts],
    ) -> Result<(), String> {
        let typed = args.first().map_or("", |s| s.trim());
        if command == sel::SELECT_LINETYPE
            && !self
                .linetype_names()
                .iter()
                .any(|n| n.eq_ignore_ascii_case(typed))
        {
            return Err(format!("SelLinetype: there is no linetype named '{typed}'"));
        }
        let style = if command == sel::SELECT_ANNOTATION_STYLE {
            match self.annotation_style_named(typed) {
                Some(id) => Some(id),
                None => {
                    return Err(format!(
                        "SelAnnotationStyle: there is no annotation style named '{typed}'"
                    ))
                }
            }
        } else {
            None
        };
        let limit = typed.parse::<f64>().unwrap_or(0.0);
        let tolerance = self.model_tolerance();
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        let class_of = |id| Some(doc?.object(id)?.geometry.class.as_str());
        let mut unread = 0;
        for (f, o) in facts.iter_mut().zip(&self.scene.doc.objects) {
            if f.flags & sel::OBJECT_LOCKED != 0 {
                continue;
            }
            let id = hd::Id(o.id);
            let found = match (command, &o.geometry) {
                (sel::SELECT_SELF_INTERSECTING, Geometry::Curve(c)) => {
                    match intersect_self::self_intersections_within(c, tolerance) {
                        Ok(x) => !x.points.is_empty() || !x.overlaps.is_empty(),
                        Err(_) => {
                            unread += 1;
                            false
                        }
                    }
                }
                (sel::SELECT_LINETYPE, _) => doc
                    .and_then(|d| d.object_linetype(id, None).ok())
                    .is_some_and(|l| {
                        let name = l.map_or(CONTINUOUS, |l| l.name.as_str());
                        name.to_lowercase() == typed.to_lowercase()
                    }),
                (sel::SELECT_SELF_INTERSECTING, _) => false,
                (sel::SELECT_ANNOTATION_STYLE, Geometry::Annotation { .. }) => doc
                    .and_then(|d| d.annotation_info(id).ok())
                    .is_some_and(|a| Some(a.dim_style) == style),
                (sel::SELECT_ANNOTATION_STYLE, _) => false,
                // #1831: exact masters by their `airtight`, else the edges pair up; a mesh by
                // its faces at each edge (`selc_facts`).
                (
                    sel::SELECT_SOLIDS,
                    Geometry::Brep { .. } | Geometry::Solid(_) | Geometry::Mesh { .. },
                ) => {
                    let known = f.flags & sel::OBJECT_CLOSED_UNKNOWN == 0;
                    let closed = known && f.flags & sel::OBJECT_CLOSED != 0;
                    match &o.geometry {
                        Geometry::Mesh { .. } => closed,
                        _ => self.shape_facts(&o.id).closed.unwrap_or(closed),
                    }
                }
                (sel::SELECT_SOLIDS, _) => false,
                // #1832: texts, dimensions (centre marks too, OURS), leaders and dots.
                (sel::SELECT_ANNOTATIONS, _) => class_of(id).is_some_and(annotation_class),
                // #1833: one surface, by its control net (`net_deviation`).
                (sel::SELECT_NON_PLANAR_SURFACES, Geometry::Brep { faces, .. }) => {
                    match faces.as_slice() {
                        [face] => {
                            let s = &face.surface;
                            let net: Vec<[f64; 3]> = s
                                .cvs
                                .chunks_exact(4)
                                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                                .collect();
                            net_deviation(&net) > limit
                        }
                        _ => false,
                    }
                }
                // An exact single-face shape: by its OCCT face type. A plane is flat; a
                // cylinder, cone, sphere or torus face is curved (OURS: a patch of one is
                // taken whatever its size). A free-form face there is not read yet.
                (sel::SELECT_NON_PLANAR_SURFACES, Geometry::Solid(_)) => {
                    let types = doc
                        .and_then(|d| d.exact_shape_of(id).ok())
                        .and_then(|b| hd::Master::measure(b).ok())
                        .and_then(|m| m.summary.get("face_types").cloned());
                    let one = types.as_ref().and_then(|t| t.as_object()).and_then(|t| {
                        let mut it = t.iter().filter(|(_, n)| n.as_u64() != Some(0));
                        match (it.next(), it.next()) {
                            (Some((k, n)), None) if n.as_u64() == Some(1) => Some(k.clone()),
                            _ => None,
                        }
                    });
                    match one.as_deref() {
                        Some("PLANE") => false,
                        Some("CYLINDER" | "CONE" | "SPHERE" | "TORUS") => true,
                        // Several faces: a polysurface, not this filter's.
                        None if types.is_some() => false,
                        _ => {
                            unread += 1;
                            false
                        }
                    }
                }
                (sel::SELECT_NON_PLANAR_SURFACES, _) => false,
                // #1855: the exact curve (`has_kink`).
                (sel::SELECT_KINKED, Geometry::Curve(c)) => has_kink(c, limit),
                (sel::SELECT_KINKED, _) => false,
                // #1923-#1925: the stored object's class; open / closed by openNURBS
                // `ON_SubD::IsSolid` (a closed oriented manifold). MEASURED (help): "selects
                // all (open / closed) subdivision objects". OURS: a SubD whose closure
                // cannot be read is told and not selected.
                (sel::SELECT_SUBDS..=sel::SELECT_CLOSED_SUBDS, _)
                    if class_of(id) == Some("ON_SubD") =>
                {
                    match (command, doc.map(|d| d.subd_is_solid(id))) {
                        (sel::SELECT_SUBDS, _) => true,
                        (_, Some(Ok(solid))) => solid == (command == sel::SELECT_CLOSED_SUBDS),
                        _ => {
                            unread += 1;
                            false
                        }
                    }
                }
                (sel::SELECT_SUBDS..=sel::SELECT_CLOSED_SUBDS, _) => false,
                (sel::SELECT_DIMENSIONS..=sel::SELECT_HATCHES, _) => {
                    class_of(id).is_some_and(|c| drafting_class(command, c))
                }
                (sel::SELECT_ORDINATE_DIMENSIONS | sel::SELECT_CENTERMARKS, _) => {
                    class_of(id).is_some_and(|c| dim_family_class(command, c))
                }
                // SelCircle / SelArc (#1834, #1835): the exact circle recogniser (rational
                // NURBS only; within its relative tolerance), closed = a whole circle.
                (sel::SELECT_CIRCLES | sel::SELECT_ARCS, Geometry::Curve(c)) => {
                    narwhal_pure_core::dim_diameter::recognize_nurbs_circle(
                        c.order, &c.knots, &c.cvs, c.rational,
                    )
                    .is_ok_and(|r| r.is_full_circle == (command == sel::SELECT_CIRCLES))
                }
                (sel::SELECT_CIRCLES | sel::SELECT_ARCS, _) => false,
                // A text dot has no annotation facts, and is none of the kinds below.
                (_, Geometry::Annotation { .. }) if class_of(id) == Some("ON_TextDot") => false,
                (sel::SELECT_ELLIPSES..=sel::SELECT_DEGREE, g) => {
                    class_match(command, g, args, tolerance)
                }
                (_, Geometry::Annotation { .. }) => match doc.map(|d| d.annotation_info(id)) {
                    Some(Ok(a)) => matches!(
                        (command, a.kind),
                        (sel::SELECT_LEADERS, A::Leader)
                            | (
                                sel::SELECT_LINEAR_DIMENSIONS,
                                A::Dimension(D::Linear | D::Aligned)
                            )
                            | (sel::SELECT_ANGULAR_DIMENSIONS, A::Dimension(D::Angular))
                            | (
                                sel::SELECT_RADIAL_DIMENSIONS,
                                A::Dimension(D::Radius | D::Diameter)
                            )
                    ),
                    _ => {
                        unread += 1;
                        false
                    }
                },
                _ => false,
            };
            if found {
                f.flags |= sel::OBJECT_MATCHED;
                // An exact shape of one face is a surface in the report.
                if command == sel::SELECT_NON_PLANAR_SURFACES
                    && matches!(o.geometry, Geometry::Solid(_))
                {
                    f.faces = 1;
                }
                // A hatch is drawn as a face, but the report must not call it a surface.
                if command == sel::SELECT_HATCHES {
                    f.kind = sel::OBJECT_OTHER;
                }
            }
        }
        if unread > 0 {
            self.hud.cmd.message(format!(
                "{unread} object(s) could not be read; not selected"
            ));
        }
        Ok(())
    }

    /// Runs the policy over the fact rows and applies its rows.
    pub(super) fn selc_apply(&mut self, command: u32, args: &[String]) -> Changed {
        let (mut facts, table, before) = self.selc_facts(command);
        if sel::is_host_matched(command) {
            if let Err(e) = self.selc_match(command, args, &mut facts) {
                self.hud.cmd.message(e);
                self.sync();
                return quiet();
            }
        }
        let before_ref: Vec<&str> = before.iter().map(String::as_str).collect();
        let table_ref: Vec<&str> = table.iter().map(String::as_str).collect();
        let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
        let (rows, apply, line) = match sel::select(command, &facts, &before_ref) {
            Some((rows, apply)) => (rows, apply, None),
            None => match sel::select_property(command, &facts, &before_ref, &table_ref, &args_ref)
            {
                Some(Ok(rows)) => (rows, sel::APPLY_ADD, None),
                Some(Err(line)) => (Vec::new(), sel::APPLY_NONE, Some(line)),
                None => sel::select_more(command, &facts, &before_ref, &table_ref, &args_ref)
                    .unwrap_or((Vec::new(), sel::APPLY_NONE, None)),
            },
        };
        let n = facts.len();
        let old: Vec<u32> = self.scene.selected.clone();
        if apply != sel::APPLY_NONE {
            let mut picked: Vec<u32> = rows
                .iter()
                .filter_map(|&r| {
                    if r < n {
                        Some(r as u32)
                    } else {
                        old.get(r - n).copied()
                    }
                })
                .collect();
            picked.sort_unstable();
            picked.dedup();
            self.scene.selected = picked;
        }
        let message = match line {
            Some(l) => Some(l),
            None if apply != sel::APPLY_NONE => {
                let found: Vec<String> = self
                    .scene
                    .selected
                    .iter()
                    .filter_map(|&k| facts.get(k as usize).map(|f| f.name.clone()))
                    .collect();
                let found_ref: Vec<&str> = found.iter().map(String::as_str).collect();
                sel::report(command, &facts, &before_ref, &rows, &found_ref)
            }
            None => None,
        };
        if let Some(m) = message {
            self.hud.cmd.message(m);
        }
        if matches!(command, sel::SELECT_OPEN_MESHES | sel::SELECT_CLOSED_MESHES) {
            let neither = (facts.iter())
                .filter(|f| {
                    f.kind == sel::OBJECT_MESH
                        && f.flags & sel::OBJECT_CLOSED_UNKNOWN != 0
                        && f.flags & sel::OBJECT_LOCKED == 0
                })
                .count();
            if neither > 0 {
                self.hud.cmd.message(format!(
                    "{neither} mesh(es) skipped: neither open nor closed (an edge has three or \
                     more faces)"
                ));
            }
        }
        if command == sel::SELECT_SMALL {
            let unmeasured = self
                .scene
                .doc
                .objects
                .iter()
                .filter(|o| matches!(o.geometry, Geometry::Brep { .. } | Geometry::Solid(_)))
                .filter(|o| {
                    let doc = self.history.authority.as_ref().map(|a| &a.doc);
                    doc.is_none_or(|d| d.exact_bounds(hd::Id(o.id)).is_err())
                })
                .count();
            if unmeasured > 0 {
                self.hud.cmd.message(format!(
                    "SelSmall: {unmeasured} surface or solid object(s) have no exact shape to \
                     measure; not selected"
                ));
            }
        }
        self.sync();
        quiet()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::NurbsCurve;
    use narwhal_host_select::PartKind;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn add(a: &mut App, g: Geometry) -> usize {
        a.ensure_authority().unwrap();
        if matches!(g, Geometry::Mesh { .. }) {
            // The native document cannot store meshes yet: display-only rows.
            a.scene.doc.objects.push(crate::document::Object {
                id: [a.scene.doc.objects.len() as u8 + 1; 16],
                color: crate::edit::DEFAULT_COLOR,
                geometry: g,
            });
            return a.scene.doc.objects.len() - 1;
        }
        let attrs = a.history.named("Curve", [None]);
        a.history.set_new_attrs(attrs, Vec::new());
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.len() - 1
    }

    fn line(x: f64, len: f64) -> Geometry {
        Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![x, 0.0, 0.0, 1.0, x, len, 0.0, 1.0],
            rational: false,
        })
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    /// Four dimensions of different kinds, a text, two dots, a hatch, a curve and a point; the
    /// ids by kind.
    fn drafted() -> (App, [Vec<u32>; 3]) {
        let mut a = app();
        let mut ids = [Vec::new(), Vec::new(), Vec::new()];
        for made in [
            "DimAligned\n0,0,0\n3,4,0\n0,5,0\n",
            "DimRotated\n30\n0,0,0\n3,0,0\n1,1,0\n",
            "DimOrdinate\n1,1,0\n2,3,0\n\n",
        ] {
            typed(&mut a, made);
            ids[0].push(newest(&a));
        }
        typed(&mut a, "Circle\n10,0,0\n2\n");
        let circle = newest(&a);
        a.scene.selected = vec![circle];
        typed(&mut a, "DimRadius\n14,0,0\n");
        ids[0].push(newest(&a));
        a.scene.selected = vec![circle];
        typed(&mut a, "Hatch\n\n");
        ids[2].push(newest(&a));
        typed(&mut a, "Point\n5,5,0\n");
        typed(&mut a, "Text\n0,9,0\nNote\n");
        for x in [1.0, 2.0] {
            let auth = a.history.authority.as_mut().unwrap();
            auth.step("Dot", |tx| tx.add_text_dot([x, 8.0, 0.0], "Dot"))
                .unwrap();
            a.refreshed();
            ids[1].push(newest(&a));
        }
        a.scene.selected.clear();
        (a, ids)
    }

    /// #1936: SelDimOrdinate takes the ordinate dimension alone; no Undo step.
    #[test]
    fn ordinate_dimensions_are_selected_alone() {
        let (mut a, ids) = drafted();
        let ordinate = ids[0][2];
        let before = undos(&a);
        assert_eq!(
            run(&mut a, "SelDimOrdinate\n"),
            vec![ordinate],
            "{}",
            last(&a)
        );
        assert_eq!(last(&a), "1 object added to selection.");
        assert_eq!(run(&mut a, "SelDimCentermark\n"), Vec::<u32>::new());
        assert_eq!(undos(&a), before);
    }

    /// #1937: SelDimCentermark takes a centermark object read from a file, and neither the
    /// line beside it nor the line crosses CenterMark makes.
    #[test]
    fn centermarks_are_selected_alone() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nw-centermark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mark.3dm");
        narwhal_host_document::testing::write_centermark_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        let n = a.scene.doc.objects.len() as u32;
        assert_eq!(n, 2, "{:?}", a.hud.cmd.transcript());
        let mark = (0..n)
            .find(|&k| {
                let id = narwhal_host_document::Id(a.scene.doc.objects[k as usize].id);
                let doc = &a.history.authority.as_ref().unwrap().doc;
                doc.object(id).unwrap().geometry.class == "ON_Centermark"
            })
            .expect("the centermark is in the scene");
        typed(&mut a, "Circle\n20,0,0\n2\n");
        a.scene.selected = vec![newest(&a)];
        typed(&mut a, "CenterMark\n");
        let t = a.hud.cmd.transcript();
        assert!(a.scene.doc.objects.len() as u32 > n + 1, "{t:?}");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        a.scene.selected.clear();
        assert_eq!(
            run(&mut a, "SelDimCentermark\n"),
            vec![mark],
            "{}",
            last(&a)
        );
        assert_eq!(run(&mut a, "SelDimOrdinate\n"), Vec::<u32>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ordinate_and_centermark_classes_are_their_own() {
        assert!(dim_family_class(
            sel::SELECT_ORDINATE_DIMENSIONS,
            "ON_DimOrdinate"
        ));
        assert!(dim_family_class(sel::SELECT_CENTERMARKS, "ON_Centermark"));
        for class in ["ON_DimLinear", "ON_DimRadial", "ON_LineCurve", "ON_Leader"] {
            for c in [sel::SELECT_ORDINATE_DIMENSIONS, sel::SELECT_CENTERMARKS] {
                assert!(!dim_family_class(c, class), "{class}");
            }
        }
        assert!(!dim_family_class(sel::SELECT_CENTERMARKS, "ON_DimOrdinate"));
    }

    /// #1733, #1734, #1735: each command takes its own kind and leaves the curve, the point,
    /// the text and the other kinds; the selection stays and there is no Undo step.
    #[test]
    fn dimensions_dots_and_hatches_are_selected_by_kind() {
        let (mut a, ids) = drafted();
        assert_eq!(ids.each_ref().map(Vec::len), [4, 2, 1]);
        let before = undos(&a);
        for (k, name, said) in [
            (0, "SelDim\n", "4 objects added to selection."),
            (1, "SelDot\n", "2 objects added to selection."),
            (2, "SelHatch\n", "1 object added to selection."),
        ] {
            assert_eq!(run(&mut a, name), ids[k], "{name}{}", last(&a));
            assert_eq!(last(&a), said, "{name}");
            typed(&mut a, name);
            assert_eq!(last(&a), "No objects added to selection.");
        }
        // One dot and the hatch are selected: only the other dot is new.
        a.scene.selected = vec![ids[1][0], ids[2][0]];
        typed(&mut a, "SelDot\n");
        assert_eq!(last(&a), "1 object added to selection.");
        let mut all = [ids[1].clone(), ids[2].clone()].concat();
        all.sort_unstable();
        assert_eq!(a.scene.selected, all, "the hatch stays selected");
        assert_eq!(undos(&a), before, "a selection is no Undo step");
        assert!(a.selc.is_none(), "nothing is asked");
    }

    /// Locked and hidden ones are left alone, and with none left the command says so.
    #[test]
    fn locked_and_hidden_dimensions_dots_and_hatches_are_left_alone() {
        let (mut a, ids) = drafted();
        a.scene.selected = vec![ids[0][0], ids[1][0], ids[2][0]];
        typed(&mut a, "Lock\n");
        a.scene.selected = vec![ids[0][1], ids[1][1]];
        typed(&mut a, "Hide\n");
        for (name, said) in [
            ("SelDim\n", "2 objects added to selection."),
            ("SelDot\n", "No objects added to selection."),
            ("SelHatch\n", "No objects added to selection."),
        ] {
            run(&mut a, name);
            assert_eq!(last(&a), said, "{name}");
        }
    }

    #[test]
    fn a_text_a_leader_and_a_centre_mark_are_no_dimension() {
        for class in ["ON_Text", "ON_Leader", "ON_Centermark", "ON_NurbsCurve"] {
            for command in sel::SELECT_DIMENSIONS..=sel::SELECT_HATCHES {
                assert!(!drafting_class(command, class), "{class}");
            }
        }
        for class in [
            "ON_DimLinear",
            "ON_DimAngular",
            "ON_DimRadial",
            "ON_DimOrdinate",
        ] {
            assert!(drafting_class(sel::SELECT_DIMENSIONS, class), "{class}");
        }
    }

    /// SelLeader and the filters like it do not call a text dot unreadable.
    #[test]
    fn a_text_dot_is_not_told_as_unreadable() {
        let (mut a, _) = drafted();
        assert_eq!(run(&mut a, "SelLeader\n"), Vec::<u32>::new());
        let said = a.hud.cmd.transcript();
        assert!(
            !said.iter().any(|l| l.contains("could not be read")),
            "{said:?}"
        );
    }

    #[test]
    fn short_curves_small_objects_and_duplicates() {
        let mut a = app();
        let short = add(&mut a, line(0.0, 0.5));
        let long = add(&mut a, line(1.0, 5.0));
        let dup = add(&mut a, line(1.0, 5.0));
        let pt = add(&mut a, Geometry::Point([9.0, 9.0, 9.0]));
        typed(&mut a, "SelShortCrv\n1\n");
        assert_eq!(a.scene.selected, vec![short as u32], "{}", last(&a));
        // The limit is remembered once the command completes.
        a.scene.selected.clear();
        typed(&mut a, "SelShortCrv\n");
        assert_eq!(
            a.hud.cmd.transcript().last().unwrap(),
            "Maximum length of curve to select <1>:"
        );
        typed(&mut a, "\n");
        assert_eq!(a.scene.selected, vec![short as u32]);
        // SelSmall: exactly AT the limit is selected; OmitPoints=Yes skips the point.
        a.scene.selected.clear();
        typed(&mut a, "SelSmall\n5\n");
        assert_eq!(
            a.scene.selected,
            vec![short as u32, long as u32, dup as u32]
        );
        a.scene.selected.clear();
        typed(&mut a, "SelSmall\nOmitPoints\n5\n");
        assert!(a.scene.selected.contains(&(pt as u32)));
        a.scene.selected.clear();
        typed(&mut a, "SelDup\n");
        assert_eq!(a.scene.selected, vec![dup as u32]);
        assert_eq!(last(&a), "Found 1 duplicate. 1 object added to selection.");
    }

    /// SelDupAll (#1394): three identical lines among others are all selected, a locked one
    /// is not, and there is no Undo step. The toolbar's right click runs it as well.
    #[test]
    fn sel_dup_all_selects_every_identical_object() {
        let mut a = app();
        let first = add(&mut a, line(1.0, 5.0)) as u32;
        add(&mut a, line(1.0, 4.0));
        let second = add(&mut a, line(1.0, 5.0)) as u32;
        let third = add(&mut a, line(1.0, 5.0)) as u32;
        let fourth = add(&mut a, line(1.0, 5.0)) as u32;
        a.scene.selected = vec![fourth];
        typed(&mut a, "Lock\n");
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let before = steps(&a);
        typed(&mut a, "SelDupAll\n");
        assert_eq!(a.scene.selected, [first, second, third], "{}", last(&a));
        assert_eq!(
            last(&a),
            "Found 3 duplicates. 3 objects added to selection."
        );
        assert_eq!(steps(&a), before, "a selection is no Undo step");
        a.scene.selected.clear();
        typed(&mut a, "SelDup\n");
        assert_eq!(a.scene.selected, [second, third], "{}", last(&a));
        a.scene.selected.clear();
        a.run_chrome_command("seldupall");
        assert_eq!(a.scene.selected, [first, second, third], "{}", last(&a));
    }

    /// SelSmall measures solids on their exact shape: a 3x4x12 box's diagonal is 13.
    #[test]
    fn sel_small_measures_solids_exactly() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n3,4,0\n12\n");
        let n = a.scene.doc.objects.len();
        assert_eq!(n, 1, "{}", last(&a));
        typed(&mut a, "SelSmall\n12.999\n");
        assert!(a.scene.selected.is_empty(), "{}", last(&a));
        typed(&mut a, "SelSmall\n13.000001\n");
        assert_eq!(a.scene.selected, vec![0], "{}", last(&a));
    }

    #[test]
    fn bad_and_non_manifold_objects() {
        let mut a = app();
        let fan = add(
            &mut a,
            Geometry::Mesh {
                vertices: vec![
                    [0.0; 3],
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, -1.0, 0.0],
                    [0.0, 0.0, 1.0],
                ],
                triangles: vec![[0, 1, 2], [0, 1, 3], [0, 1, 4]],
            },
        );
        add(
            &mut a,
            Geometry::Mesh {
                vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                triangles: vec![[0, 1, 2]],
            },
        );
        typed(&mut a, "SelNonManifold\n");
        assert_eq!(a.scene.selected, vec![fan as u32], "{}", last(&a));
        a.scene.selected.clear();
        typed(&mut a, "SelBadObjects\n");
        assert!(a.scene.selected.is_empty(), "{}", last(&a));
    }

    /// A box mesh of twelve triangles at `x`, on eight vertices, or each face on its own three.
    fn box_mesh(x: f64, welded: bool) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
        let corner = |k: u32| {
            [
                x + f64::from(k & 1),
                f64::from(k >> 1 & 1),
                f64::from(k >> 2),
            ]
        };
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let faces: Vec<[u32; 3]> = (quads.iter())
            .flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]])
            .collect();
        if welded {
            return ((0..8).map(corner).collect(), faces);
        }
        let own = faces.iter().flatten().map(|&k| corner(k)).collect();
        (
            own,
            (0..12).map(|k| [3 * k, 3 * k + 1, 3 * k + 2]).collect(),
        )
    }

    /// A mesh the document holds, not only a drawn one.
    fn add_mesh(a: &mut App, (vertices, triangles): (Vec<[f64; 3]>, Vec<[u32; 3]>)) -> u32 {
        a.ensure_authority().unwrap();
        let faces: Vec<_> = triangles.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&vertices, &faces).unwrap());
        let mesh = Geometry::Mesh {
            vertices,
            triangles,
        };
        a.history.add(&mut a.scene.doc, mesh).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.len() as u32 - 1
    }

    /// #1684, #1685: a closed box is closed, welded or not, and open without one face. A curve
    /// is neither, and what was selected stays selected.
    #[test]
    fn open_and_closed_meshes_are_told_apart() {
        let mut a = app();
        let closed = add_mesh(&mut a, box_mesh(0.0, true));
        let seams = add_mesh(&mut a, box_mesh(5.0, false));
        let mut less = box_mesh(10.0, true);
        less.1.pop();
        let open = add_mesh(&mut a, less);
        let curve = add(&mut a, line(20.0, 1.0)) as u32;
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let before = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, "SelOpenMesh\n");
        assert_eq!(a.scene.selected, vec![open], "{}", last(&a));
        assert_eq!(last(&a), "1 mesh added to selection.");
        a.scene.selected = vec![curve];
        typed(&mut a, "SelClosedMesh\n");
        assert_eq!(a.scene.selected, vec![closed, seams, curve]);
        assert_eq!(last(&a), "2 meshes added to selection.");
        typed(&mut a, "SelClosedMesh\n");
        assert_eq!(last(&a), "No objects added to selection.");
        assert_eq!(undos(&a), before, "a selection is no Undo step");
        assert!(a.selc.is_none(), "nothing is asked");
    }

    /// Locked and hidden meshes are left alone.
    #[test]
    fn locked_and_hidden_meshes_are_not_selected_by_open_or_closed() {
        let mut a = app();
        let shut = |x| box_mesh(x, true);
        let cut = |x| {
            let mut m = box_mesh(x, true);
            m.1.pop();
            m
        };
        for x in [0.0, 5.0, 10.0] {
            add_mesh(&mut a, shut(x));
            add_mesh(&mut a, cut(x));
        }
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Lock\n");
        a.scene.selected = vec![2, 3];
        typed(&mut a, "Hide\n");
        assert_eq!(a.scene.doc.objects.len(), 4, "two are hidden");
        for name in ["SelOpenMesh", "SelClosedMesh"] {
            a.scene.selected.clear();
            typed(&mut a, &format!("{name}\n"));
            assert_eq!(last(&a), "1 mesh added to selection.", "{name}");
            let k = a.scene.selected[0] as usize;
            assert!(!a.scene.doc.locked.contains(&a.scene.doc.objects[k].id));
        }
    }

    /// A wall inside a closed box: no edge is naked, but four of them have three faces.
    #[test]
    fn a_mesh_with_three_faces_at_an_edge_is_neither_open_nor_closed() {
        let mut a = app();
        let mut wall = box_mesh(0.0, true);
        wall.1.extend([[0, 1, 7], [0, 7, 6]]);
        add_mesh(&mut a, wall);
        for name in ["SelOpenMesh", "SelClosedMesh"] {
            typed(&mut a, &format!("{name}\n"));
            assert!(a.scene.selected.is_empty(), "{name}");
            let said = a.hud.cmd.transcript();
            assert_eq!(said[said.len() - 2], "No objects added to selection.");
            assert!(
                last(&a).starts_with("1 mesh(es) skipped: neither"),
                "{}",
                last(&a)
            );
        }
        // With a hole in the box as well it is open.
        let mut both = box_mesh(5.0, true);
        both.1.extend([[0, 1, 7], [0, 7, 6]]);
        both.1.remove(5);
        let both = add_mesh(&mut a, both);
        typed(&mut a, "SelOpenMesh\n");
        assert_eq!(a.scene.selected, vec![both]);
        assert_eq!(mesh_closed(&[], &[]), None);
        assert_eq!(mesh_closed(&[[0.0; 3]], &[[0, 1, 2]]), None);
    }

    /// Polysurfaces and solids: the exact OCCT edge-to-face counts. A box (every edge on
    /// two faces) and an open surface are manifold and checked (not unreadable); three
    /// surfaces joined along one shared edge are non-manifold.
    #[test]
    #[cfg(feature = "exact")]
    fn non_manifold_reads_exact_brep_topology() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n3,4,0\n2\n");
        typed(&mut a, "SrfPt\n10,0,0\n14,0,0\n14,3,0\n10,3,0\n");
        typed(&mut a, "SelNonManifold\n");
        assert!(a.scene.selected.is_empty(), "{}", last(&a));
        assert!(!last(&a).contains("unreadable"), "{}", last(&a));
        // Two boxes fused along one shared edge (x = 3, y = 3): that edge has four faces.
        let n = a.scene.doc.objects.len();
        let moved =
            r#"{"kind":"box","dx":3,"dy":3,"dz":2,"xform":[1,0,0,23,0,1,0,3,0,0,1,0,0,0,0,1]}"#;
        let at =
            r#"{"kind":"box","dx":3,"dy":3,"dz":2,"xform":[1,0,0,20,0,1,0,0,0,0,1,0,0,0,0,1]}"#;
        crate::app::tests::solid(
            &mut a,
            &format!(r#"{{"kind":"boolean","op":"UNION","a":{at},"b":{moved}}}"#),
        );
        a.scene.selected.clear();
        typed(&mut a, "SelNonManifold\n");
        assert_eq!(a.scene.selected.len(), 1, "{}", last(&a));
        let k = a.scene.selected[0] as usize;
        assert!(k >= n, "the joined fan, not the box or plane: {k}");
    }

    #[test]
    fn name_layer_and_id_prompts() {
        let mut a = app();
        let k = add(&mut a, line(0.0, 1.0));
        add(&mut a, line(2.0, 1.0));
        let name = {
            let id = a.scene.doc.objects[k].id;
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(hd::Id(id))
                .unwrap()
                .attributes
                .name
                .clone()
        };
        typed(&mut a, "SelName\n");
        assert_eq!(last(&a), "Object name:");
        typed(&mut a, &format!("{name}\n"));
        assert_eq!(a.scene.selected, vec![k as u32], "{}", last(&a));
        a.scene.selected.clear();
        let id = a.scene.doc.objects[k].id_string();
        typed(&mut a, &format!("SelID\n{id}\n"));
        assert_eq!(a.scene.selected, vec![k as u32], "{}", last(&a));
        typed(&mut a, "SelLayer\nNoSuchLayer\n");
        assert!(
            last(&a).starts_with("SelLayer: no layer matching 'NoSuchLayer'"),
            "{}",
            last(&a)
        );
        a.scene.selected.clear();
        typed(&mut a, "SelLayer\n*\n");
        assert_eq!(a.scene.selected.len(), 2, "{}", last(&a));
    }

    /// Four texts, a leader, a dimension and two block instances: the first with a value
    /// that names a wall, the second with only a key and a text of its definition.
    fn labelled() -> App {
        let mut a = app();
        a.ensure_authority().unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let plane = hd::annotation::AnnotationPlane::WORLD_XY;
        auth.step("Texts", |t| {
            for text in ["North wall", "Wall type 2", "WALLS", "Door"] {
                t.add_text(text, None, &plane)?;
            }
            t.add_leader(&[[0.0; 3], [1.0, 1.0, 0.0]], "see wall", &plane)?;
            Ok(())
        })
        .unwrap();
        a.refreshed();
        typed(&mut a, "DimAligned\n0,0,0\n3,4,0\n0,5,0\n");
        let auth = a.history.authority.as_mut().unwrap();
        auth.step("Blocks", |t| {
            let p = t.add_text("wall inside", None, &plane)?;
            let (_, first) = t.create_block("Tag", [9.0; 3], &[p])?;
            t.set_object_user_text(first, "Mark", Some("wall W-7"))?;
            let p = t.add_text("wall inside", None, &plane)?;
            let (_, second) = t.create_block("Other", [8.0; 3], &[p])?;
            t.set_object_user_text(second, "wall", Some("D-1"))?;
            Ok(())
        })
        .unwrap();
        a.refreshed();
        a.scene.selected.clear();
        assert_eq!(a.scene.doc.objects.len(), 8);
        a
    }

    impl App {
        fn refreshed(&mut self) {
            self.history.refresh(&mut self.scene.doc).unwrap();
            self.scene.rebuild();
        }
    }

    #[test]
    fn find_text_selects_texts_dimensions_and_block_values() {
        let mut a = labelled();
        typed(&mut a, "FindText\n");
        assert_eq!(last(&a), "Text to find ( CaseSensitive=No  WholeWord=No ):");
        // Three texts, the leader and the block with the value; not the block with the key.
        a.scene.selected = vec![3];
        typed(&mut a, "wall\n");
        assert_eq!(a.scene.selected, vec![0, 1, 2, 4, 6], "{}", last(&a));
        assert_eq!(last(&a), "FindText: 5 objects with 'wall' selected");
        // The dimension is found by the length it shows.
        typed(&mut a, "FindText\n5.0\n");
        assert_eq!(a.scene.selected, vec![5], "{}", last(&a));
        assert_eq!(undos(&a), 3, "not an Undo step");
    }

    #[test]
    fn find_text_options_narrow_the_search() {
        let mut a = labelled();
        typed(&mut a, "FindText\nCaseSensitive\nWall\n");
        assert_eq!(a.scene.selected, vec![1], "{}", last(&a));
        typed(&mut a, "FindText\nWholeWord\nwall\n");
        assert_eq!(a.scene.selected, vec![0, 1, 4, 6], "{}", last(&a));
        typed(&mut a, "FindText\nWholeWord=Yes\nCaseSensitive=Yes\nwall\n");
        assert_eq!(a.scene.selected, vec![0, 4, 6], "{}", last(&a));
    }

    #[test]
    fn find_text_without_a_match_keeps_the_selection() {
        let mut a = labelled();
        a.scene.selected = vec![3];
        typed(&mut a, "FindText\nwindow\n");
        assert_eq!(a.scene.selected, vec![3]);
        assert_eq!(
            last(&a),
            "FindText: 0 objects with 'window'; the selection is unchanged"
        );
        typed(&mut a, "FindText\n\n");
        assert_eq!(a.scene.selected, vec![3]);
        assert!(a.selc.is_none(), "Enter alone ends the command");
        // A locked text is not selected.
        let id = hd::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        auth.set_modes(&[id], 2, Some(0), "Lock").unwrap();
        a.refreshed();
        typed(&mut a, "FindText\nnorth\n");
        assert!(last(&a).contains("0 objects"), "{}", last(&a));
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Reference help: Replace All. "wall A" with Replace=door reads "door A", every
    /// match in every text at once is ONE Undo step, and Undo brings "wall A" back.
    #[test]
    fn find_text_replace_all_is_one_undo_step() {
        let mut a = app();
        typed(&mut a, "Text\n0,0,0\nwall A\nText\n5,0,0\nWall and wall\n");
        typed(&mut a, "Text\n9,0,0\nnorth\n");
        let ids: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        let text = |a: &App, k: usize| super::super::annot::info(a, ids[k]).text;
        let n = undos(&a);
        typed(&mut a, "FindText\nReplace=door\n");
        assert_eq!(
            last(&a),
            "Text to find ( CaseSensitive=No  WholeWord=No  Replace='door' ):"
        );
        typed(&mut a, "wall\n");
        assert_eq!(text(&a, 0), "door A", "{}", last(&a));
        assert_eq!(text(&a, 1), "door and door");
        assert_eq!(text(&a, 2), "north");
        assert_eq!(undos(&a), n + 1, "one Undo step");
        assert_eq!(a.scene.selected, vec![0, 1]);
        assert_eq!(last(&a), "FindText: 'wall' replaced by 'door' in 2 objects");
        typed(&mut a, "Undo\n");
        assert_eq!(text(&a, 0), "wall A");
        assert_eq!(text(&a, 1), "Wall and wall");
        // The replacement is not kept: the next FindText only finds.
        typed(&mut a, "FindText\n");
        assert_eq!(last(&a), "Text to find ( CaseSensitive=No  WholeWord=No ):");
        typed(&mut a, "Replace=x\nwindow\n");
        assert_eq!(
            last(&a),
            "FindText: 0 objects with 'window'; nothing replaced"
        );
    }

    /// SelEllipse, SelPeriodic, SelRational, SelSingleSpan, SelDegree (#1836, #1852,
    /// #1853, #1854, #1837).
    #[test]
    fn curve_class_commands_select_by_exact_nurbs_form() {
        let mut a = app();
        for line in [
            "Circle\n0,0,0\n2\n",                                        // 0 rational circle
            "Ellipse\n10,0,0\n15,0,0\n10,2,0\n",                         // 1 rational ellipse
            "Curve\n20,0,0\n24,0,0\n24,4,0\nClose\n",                    // 2 periodic, degree 3
            "Curve\n30,0,0\n34,0,0\n34,4,0\nSharp\n",                    // 3 clamped closed, 4 CVs
            "Curve\n40,0,0\n41,2,0\n42,0,0\n43,2,0\n44,0,0\n45,2,0\n\n", // 4 six CVs
            "Polyline\n0,10,0\n4,10,0\n4,14,0\n\n",                      // 5 degree 1
            "InterpCrv\n50,2,0\n52,0,0\n50,-2,0\n\n",                    // 6 not rational
            "Plane\n0,20,0\n4,24,0\n",                                   // 7 degree-1 surface
            "Arc\n60,0,0\n62,0,0\n90\n",                                 // 8 open rational arc
        ] {
            typed(&mut a, line);
        }
        assert_eq!(a.scene.doc.objects.len(), 9, "{:?}", a.hud.cmd.transcript());
        let before = undos(&a);
        let t = |a: &App| format!("{:?}", a.hud.cmd.transcript());
        assert_eq!(run(&mut a, "SelEllipse\n\n"), vec![1], "{}", t(&a));
        assert_eq!(
            run(&mut a, "SelEllipse\nIncludeCircles=Yes\n\n"),
            vec![0, 1]
        );
        assert_eq!(run(&mut a, "SelPeriodic\n\n"), vec![2], "{}", t(&a));
        assert_eq!(run(&mut a, "SelPeriodic\nCurves=No\n\n"), Vec::<u32>::new());
        assert_eq!(run(&mut a, "SelRational\n\n"), vec![0, 1, 8], "{}", t(&a));
        // The 3-point InterpCrv and the 90-degree arc are one span too.
        assert_eq!(run(&mut a, "SelSingleSpan\n"), vec![3, 6, 8], "{}", t(&a));
        assert_eq!(run(&mut a, "SelDegree\n1\n"), vec![5, 7], "{}", t(&a));
        assert_eq!(run(&mut a, "SelDegree\nSurfaces=No\n1\n"), vec![5]);
        // The 3-point InterpCrv is degree 2 (points - 1).
        assert_eq!(run(&mut a, "SelDegree\n3\n"), vec![2, 3, 4]);
        assert_eq!(run(&mut a, "SelDegree\n2\n"), vec![0, 1, 6, 8]);
        assert_eq!(run(&mut a, "SelDegree\n0\n"), Vec::<u32>::new());
        assert!(
            t(&a).contains("1 or more"),
            "degree 0 is refused: {}",
            t(&a)
        );
        assert!(a.selc.is_some(), "and asked again");
        typed(&mut a, "\n");
        assert!(a.selc.is_none(), "Enter without a degree cancels");
        // Hidden objects are not selected.
        let (ellipse, arc) = (a.scene.doc.objects[1].id, a.scene.doc.objects[8].id);
        let id = hd::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        auth.set_modes(&[id], 1, Some(0), "Hide").unwrap();
        a.refreshed();
        let got = run(&mut a, "SelRational\n\n");
        let ids: Vec<[u8; 16]> = got
            .iter()
            .map(|&k| a.scene.doc.objects[k as usize].id)
            .collect();
        assert_eq!(ids, vec![ellipse, arc], "{}", t(&a));
        assert_eq!(
            undos(&a),
            before + 1,
            "selection adds no Undo step (one for Hide)"
        );
    }

    /// A surface whose U direction is a periodic curve (a closed tube), and the same
    /// surface weighted: SelPeriodic and SelRational read either direction.
    #[test]
    fn surface_periodic_and_rational_rules() {
        use crate::document::{Face, NurbsSurface};
        // Degree-3 periodic in U over 7 CVs (the first 3 wrap), degree 1 in V.
        let ring = [[0., 0.], [4., 0.], [4., 4.], [0., 4.]];
        let mut cvs = Vec::new();
        for i in 0..7 {
            let p = ring[i % 4];
            for z in [0.0, 5.0] {
                cvs.extend([p[0], p[1], z, 1.0]);
            }
        }
        let surface = NurbsSurface {
            order: [4, 2],
            count: [7, 2],
            knots: [(0..9).map(f64::from).collect(), vec![0.0, 1.0]],
            cvs,
            rational: false,
        };
        let brep = |surface: NurbsSurface| Geometry::Brep {
            faces: vec![Face {
                surface,
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        };
        let all = ["Curves=true".to_string(), "Surfaces=true".to_string()];
        // Degree 1 is never periodic, even a closed polyline with wrapping knots.
        let square = Geometry::Curve(crate::document::NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0, 2.0, 3.0, 4.0],
            cvs: [[0., 0.], [4., 0.], [4., 4.], [0., 4.], [0., 0.]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0.0, 1.0])
                .collect(),
            rational: false,
        });
        assert!(!class_match(sel::SELECT_PERIODIC, &square, &all, 0.001));
        let g = brep(surface.clone());
        assert!(class_match(sel::SELECT_PERIODIC, &g, &all, 0.001));
        assert!(
            !class_match(sel::SELECT_PERIODIC, &g, &all[..1], 0.001),
            "Surfaces=No"
        );
        assert!(!class_match(sel::SELECT_RATIONAL, &g, &all, 0.001));
        // A closed, planar, rational curve that is no conic is not an ellipse.
        let blob = Geometry::Curve(crate::document::NurbsCurve {
            order: 4,
            knots: (0..9).map(f64::from).collect(),
            cvs: (0..7)
                .flat_map(|i| {
                    let p = ring[i % 4];
                    let w = if i % 4 == 1 { 2.0 } else { 1.0 };
                    [p[0] * w, p[1] * w, 0.0, w]
                })
                .collect(),
            rational: true,
        });
        let circles = ["IncludeCircles=true".to_string()];
        assert!(class_match(sel::SELECT_RATIONAL, &blob, &all, 0.001));
        assert!(!class_match(sel::SELECT_ELLIPSES, &blob, &circles, 0.001));
        // Uniform knots but the last CVs do not repeat the first: not periodic.
        let mut unwrapped = surface.clone();
        unwrapped.cvs[6 * 8] += 1.0;
        assert!(!class_match(
            sel::SELECT_PERIODIC,
            &brep(unwrapped),
            &all,
            0.001
        ));
        let mut clamped = surface.clone();
        clamped.knots[0] = vec![0., 0., 0., 1., 2., 3., 4., 4., 4.];
        assert!(!class_match(
            sel::SELECT_PERIODIC,
            &brep(clamped),
            &all,
            0.001
        ));
        let mut weighted = surface;
        weighted.rational = true;
        assert!(
            !class_match(sel::SELECT_RATIONAL, &brep(weighted.clone()), &all, 0.001),
            "a rational flag with equal weights is not rational"
        );
        weighted.cvs[3] = 2.0;
        assert!(class_match(
            sel::SELECT_RATIONAL,
            &brep(weighted),
            &all,
            0.001
        ));
    }

    fn newest(a: &App) -> u32 {
        a.scene.doc.objects.len() as u32 - 1
    }

    fn run(a: &mut App, line: &str) -> Vec<u32> {
        a.scene.selected.clear();
        typed(a, line);
        a.scene.selected.clone()
    }

    /// SelAnnotationStyle (#1776) and SetCurrentAnnotationStyle (#1786): the structures
    /// fixture has the styles Mech (current) and Arch. A dimension made while Mech is current
    /// keeps Mech; the texts made after Arch is made current use Arch.
    #[test]
    fn annotation_styles_are_made_current_and_selected_by() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let dir = std::env::temp_dir().join(format!("nw-annstyle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("styles.3dm");
        hd::testing::write_structures_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        let doc = |a: &App| {
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .current_dim_style()
        };
        let style = |a: &App, name: &str| a.annotation_style_named(name).unwrap();
        assert_eq!(doc(&a), style(&a, "Mech"));
        typed(&mut a, "DimAligned\n0,100,0\n3,104,0\n0,105,0\n");
        let dim = newest(&a);
        let n = undos(&a);
        typed(&mut a, "SetCurrentAnnotationStyle\narch\n");
        assert_eq!(doc(&a), style(&a, "Arch"), "{}", last(&a));
        assert!(
            last(&a).contains("SetCurrentAnnotationStyle: Arch is the current annotation style")
        );
        assert_eq!(undos(&a), n + 1, "one Undo step");
        // Already current, or not a style: nothing changes, nothing recorded.
        typed(&mut a, "SetCurrentAnnotationStyle\nArch\n");
        assert!(last(&a).contains("Arch is already the current annotation style"));
        typed(&mut a, "SetCurrentAnnotationStyle\nNope\n");
        assert!(
            last(&a).contains("there is no annotation style named"),
            "{}",
            last(&a)
        );
        assert_eq!((undos(&a), doc(&a)), (n + 1, style(&a, "Arch")));
        typed(&mut a, "Text\n0,120,0\nOne\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let one = newest(&a);
        typed(&mut a, "Text\n0,130,0\nTwo\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let two = newest(&a);
        let before = undos(&a);
        assert_eq!(
            run(&mut a, "SelAnnotationStyle\nArch\n"),
            vec![one, two],
            "{}",
            last(&a)
        );
        assert_eq!(
            run(&mut a, "SelAnnotationStyle\nmech\n"),
            vec![dim],
            "{}",
            last(&a)
        );
        // A locked one is left out; an unknown style is refused and selects nothing.
        let id = a.scene.doc.objects[two as usize].id;
        a.scene.doc.locked.insert(id);
        assert_eq!(run(&mut a, "SelAnnotationStyle\nArch\n"), vec![one]);
        assert_eq!(run(&mut a, "SelAnnotationStyle\nNope\n"), Vec::<u32>::new());
        assert!(
            last(&a).contains("there is no annotation style named 'Nope'"),
            "{}",
            last(&a)
        );
        assert_eq!(undos(&a), before, "selecting records nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaders_and_each_dimension_family_are_selected_alone() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "Text\n0,8,0\nNote\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Leader\n0,0,0\n3,3,0\n5,3,0\n\nNote\n");
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{}", last(&a));
        let leader = newest(&a);
        typed(&mut a, "DimAligned\n0,0,0\n3,4,0\n0,5,0\n");
        let aligned = newest(&a);
        typed(&mut a, "DimRotated\n30\n0,0,0\n3,4,0\n5,2,0\n");
        let rotated = newest(&a);
        typed(&mut a, "Circle\n10,0,0\n2\n");
        let circle = newest(&a);
        a.scene.selected = vec![circle];
        typed(&mut a, "DimRadius\n14,0,0\n");
        let radius = newest(&a);
        a.scene.selected = vec![circle];
        typed(&mut a, "DimDiameter\n14,2,0\n");
        let diameter = newest(&a);
        typed(&mut a, "Line\n20,0,0\n24,0,0\nLine\n20,0,0\n20,4,0\n");
        a.scene.selected.clear();
        typed(&mut a, "DimAngle\n");
        for p in [[23.0, 0.0, 0.0], [20.0, 3.0, 0.0]] {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        }
        typed(&mut a, "22,2,0\n");
        let angular = newest(&a);
        assert_eq!(a.scene.doc.objects.len() as u32, angular + 1);
        let before = undos(&a);
        for (name, want) in [
            ("SelLeader\n", vec![leader]),
            ("SelDimLinear\n", vec![aligned, rotated]),
            ("SelDimAngular\n", vec![angular]),
            ("SelDimRadial\n", vec![radius, diameter]),
        ] {
            assert_eq!(
                run(&mut a, name),
                want,
                "{name}{:?}",
                a.hud.cmd.transcript()
            );
        }
        // Adds to what is selected; a locked leader is left out.
        a.scene.selected = vec![0];
        typed(&mut a, "SelLeader\n");
        assert_eq!(a.scene.selected, vec![0, leader]);
        let id = a.scene.doc.objects[leader as usize].id;
        a.scene.doc.locked.insert(id);
        assert_eq!(run(&mut a, "SelLeader\n"), Vec::<u32>::new());
        assert_eq!(undos(&a), before);
    }

    #[test]
    fn self_intersecting_curves_are_selected() {
        let mut a = app();
        // A line, a circle, a tiny circle (its pieces are shorter than the tolerance
        // reaches), a bow tie, a smooth figure of eight and an open polyline.
        for line in [
            "Line\n0,0,0\n4,0,0\n",
            "Circle\n8,0,0\n2\n",
            "Circle\n12,0,0\n0.004\n",
            "Polyline\n0,5,0\n2,7,0\n2,5,0\n0,7,0\n0,5,0\n\n",
            "Curve\n10,10,0\n14,14,0\n14,10,0\n10,14,0\n\n",
            "Polyline\n0,20,0\n2,20,0\n2,22,0\n\n",
            // Runs back over itself.
            "Polyline\n0,30,0\n4,30,0\n2,30,0\n\n",
        ] {
            typed(&mut a, line);
        }
        assert_eq!(a.scene.doc.objects.len(), 7, "{:?}", a.hud.cmd.transcript());
        let before = undos(&a);
        assert_eq!(
            run(&mut a, "SelSelfIntersectingCrv\n"),
            vec![3, 4, 6],
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), before);
    }

    /// SelCircle, SelArc, SelNonPlanarCrv (#1834, #1835, #1851).
    #[test]
    fn circles_arcs_and_non_planar_curves_are_selected() {
        let mut a = app();
        for line in [
            "Circle\n0,0,0\n2\n",
            "Ellipse\n10,0,0\n15,0,0\n10,5.1,0\n",
            "Arc\n20,0,0\n22,0,0\n90\n",
            "Line\n0,10,0\n4,10,0\n",
            "Helix\n30,0,0\n30,0,5\n2,0,0\n",
            // A degree-3 curve through points of a circle is not exactly one.
            "InterpCrv\n40,2,0\n42,0,0\n40,-2,0\n\n",
        ] {
            typed(&mut a, line);
        }
        assert_eq!(a.scene.doc.objects.len(), 6, "{:?}", a.hud.cmd.transcript());
        let before = undos(&a);
        assert_eq!(
            run(&mut a, "SelCircle\n"),
            vec![0],
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            run(&mut a, "SelArc\n"),
            vec![2],
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            run(&mut a, "SelNonPlanarCrv\n"),
            vec![4],
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), before, "selection only");
    }

    #[test]
    fn linetype_takes_the_object_or_its_layer() {
        let mut a = app();
        for line in ["0,0,0\n4,0,0\n", "0,1,0\n4,1,0\n", "0,2,0\n4,2,0\n"] {
            typed(&mut a, &format!("Line\n{line}"));
        }
        let ids: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        let mut t = doc.begin("setup");
        let dashed = t
            .add_linetype("Dashed", vec![(1.0, true), (0.5, false)])
            .unwrap();
        let dotted = t
            .add_linetype("Dotted", vec![(0.1, true), (0.5, false)])
            .unwrap();
        // The second line is Dashed by itself, the third by its layer.
        t.set_object_linetype(ids[1], hd::SOURCE_OBJECT, dashed)
            .unwrap();
        let mut layer = t.document().layers()[0].clone();
        layer.id = hd::Id::new_random();
        layer.name = "Dots".into();
        let on = layer.id;
        t.add_layer(layer).unwrap();
        t.set_layer_linetype(on, Some(dotted)).unwrap();
        t.set_object_layer(ids[2], on).unwrap();
        t.commit();
        let before = undos(&a);
        assert_eq!(run(&mut a, "SelLinetype\ndashed\n"), vec![1]);
        assert_eq!(run(&mut a, "SelLinetype\nDotted\n"), vec![2]);
        assert_eq!(run(&mut a, "SelLinetype\nContinuous\n"), vec![0]);
        assert_eq!(run(&mut a, "SelLinetype\nWavy\n"), Vec::<u32>::new());
        assert_eq!(last(&a), "SelLinetype: there is no linetype named 'Wavy'");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "SelLinetype: linetypes: Continuous, Dashed, Dotted"));
        assert_eq!(undos(&a), before);
    }

    /// #1831: a box and an open surface: only the box. With a face deleted it is open and
    /// stays out. A selection is no Undo step.
    #[test]
    fn sel_solid_takes_closed_solids_only() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,2,0\n6\n");
        let boxed = newest(&a);
        typed(&mut a, "SrfPt\n10,0,0\n14,0,0\n14,3,0\n10,3,0\n");
        typed(&mut a, "Line\n20,0,0\n24,0,0\n");
        let before = undos(&a);
        assert_eq!(run(&mut a, "SelSolid\n"), [boxed], "{}", last(&a));
        assert_eq!(last(&a), "1 polysurface added to selection.");
        assert_eq!(undos(&a), before);
        if !cfg!(feature = "exact") {
            return;
        }
        let id = a.scene.doc.objects[boxed as usize].id;
        a.scene.selected.clear();
        a.sel_parts = vec![(u128::from_le_bytes(id), PartKind::Face, 0)];
        typed(&mut a, "DeleteFaces\n");
        a.sel_parts.clear();
        assert_eq!(run(&mut a, "SelSolid\n"), Vec::<u32>::new(), "{}", last(&a));
        assert_eq!(last(&a), "No objects added to selection.");
    }

    /// A SubD object of the quads `f` on vertices `v`, drawn as their triangles.
    fn add_subd(a: &mut App, v: &[[f64; 3]], f: &[[u32; 4]]) -> u32 {
        a.ensure_authority().unwrap();
        let mesh = hd::build::mesh(v, f).unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::testing::subd(&mesh, false).unwrap());
        let g = Geometry::Mesh {
            vertices: v.to_vec(),
            triangles: crate::app::meshcmds::drawn(f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        newest(a)
    }

    /// #1923-#1925: a closed SubD (a box cage), an open one (one quad), a mesh and a
    /// surface. SelSubD takes both SubDs, SelClosedSubD the box, SelOpenSubD the quad; a
    /// hidden SubD stays out. A selection is no Undo step.
    #[test]
    fn subd_filters_take_subds_by_closure() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let c = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
        let v: Vec<[f64; 3]> = (0..8)
            .map(|i| [c[i % 4][0], c[i % 4][1], if i < 4 { 0.0 } else { 1.0 }])
            .collect();
        let cage = [
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ];
        let closed = add_subd(&mut a, &v, &cage);
        let q = [[5., 0., 0.], [6., 0., 0.], [6., 1., 0.], [5., 1., 0.]];
        let open = add_subd(&mut a, &q, &[[0, 1, 2, 3]]);
        add_mesh(
            &mut a,
            (
                vec![[9., 0., 0.], [10., 0., 0.], [10., 1., 0.]],
                vec![[0, 1, 2]],
            ),
        );
        typed(&mut a, "SrfPt\n20,0,0\n24,0,0\n24,3,0\n20,3,0\n");
        let before = undos(&a);
        assert_eq!(run(&mut a, "SelSubD\n"), [closed, open], "{}", last(&a));
        assert_eq!(last(&a), "2 SubDs added to selection.");
        assert_eq!(run(&mut a, "SelClosedSubD\n"), [closed], "{}", last(&a));
        assert_eq!(last(&a), "1 SubD added to selection.");
        assert_eq!(run(&mut a, "SelOpenSubD\n"), [open], "{}", last(&a));
        a.scene.selected = vec![open];
        typed(&mut a, "Hide\n");
        assert_eq!(run(&mut a, "SelSubD\n"), [closed], "{}", last(&a));
        assert_eq!(run(&mut a, "SelOpenSubD\n"), Vec::<u32>::new());
        assert_eq!(last(&a), "No objects added to selection.");
        assert_eq!(undos(&a), before + 1, "only Hide is an Undo step");
    }

    /// A SubD is drawn as a mesh but is no mesh: SelMesh, SelOpenMesh and SelClosedMesh
    /// take only the real meshes, and SelSubD still takes the SubDs.
    #[test]
    fn mesh_filters_skip_subds() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let q = [[5., 0., 0.], [6., 0., 0.], [6., 1., 0.], [5., 1., 0.]];
        let subd = add_subd(&mut a, &q, &[[0, 1, 2, 3]]);
        add_mesh(
            &mut a,
            (
                vec![[9., 0., 0.], [10., 0., 0.], [10., 1., 0.]],
                vec![[0, 1, 2]],
            ),
        );
        let mesh = newest(&a);
        assert_eq!(run(&mut a, "SelMesh\n"), [mesh], "{}", last(&a));
        assert_eq!(run(&mut a, "SelOpenMesh\n"), [mesh], "{}", last(&a));
        assert_eq!(run(&mut a, "SelClosedMesh\n"), Vec::<u32>::new());
        assert_eq!(run(&mut a, "SelSubD\n"), [subd], "{}", last(&a));
    }

    /// #1832: a dimension, a text and a curve: the two annotations; a locked one stays out.
    #[test]
    fn sel_annotation_takes_texts_dimensions_leaders_and_dots() {
        let mut a = app();
        typed(&mut a, "DimAligned\n0,0,0\n3,4,0\n0,5,0\n");
        let dim = newest(&a);
        typed(&mut a, "Text\n0,9,0\nNote\n");
        let text = newest(&a);
        typed(&mut a, "Line\n20,0,0\n24,0,0\n");
        assert_eq!(run(&mut a, "SelAnnotation\n"), [dim, text], "{}", last(&a));
        assert_eq!(last(&a), "2 objects added to selection.");
        typed(&mut a, "Leader\n0,0,0\n3,3,0\n5,3,0\n\nNote\n");
        let leader = newest(&a);
        let auth = a.history.authority.as_mut().unwrap();
        auth.step("Dot", |tx| tx.add_text_dot([1.0, 8.0, 0.0], "Dot"))
            .unwrap();
        a.refreshed();
        let dot = newest(&a);
        a.scene.selected = vec![text];
        typed(&mut a, "Lock\n");
        assert_eq!(run(&mut a, "SelAnnotation\n"), [dim, leader, dot]);
        assert!(!annotation_class("ON_Hatch") && !annotation_class("ON_NurbsCurve"));
    }

    /// #1833: a bent surface past the tolerance is taken, one bent by half the tolerance and
    /// a flat one are not; a typed tolerance replaces the document's.
    #[test]
    #[cfg(feature = "exact")]
    fn sel_non_planar_srf_measures_the_exact_surface_against_the_tolerance() {
        let mut a = app();
        let tol = a.model_tolerance();
        typed(&mut a, "SrfPt\n0,0,0\n4,0,0\n4,3,0\n0,3,0\n");
        let half = add(&mut a, patch(10.0, tol * 0.5)) as u32;
        let bent = add(&mut a, patch(20.0, 1.0)) as u32;
        typed(&mut a, "Sphere\n0,0,30\n2\n");
        let ball = newest(&a);
        typed(&mut a, "Box\n0,0,10\n4,2,10\n6\n");
        let before = undos(&a);
        assert_eq!(
            run(&mut a, "SelNonPlanarSrf\n\n"),
            [bent, ball],
            "{}",
            last(&a)
        );
        assert_eq!(last(&a), "2 surfaces added to selection.");
        assert_eq!(
            run(
                &mut a,
                &format!("SelNonPlanarSrf\nTolerance={}\n", tol * 0.25)
            ),
            [half, bent, ball]
        );
        typed(&mut a, "SelNonPlanarSrf\n-1\n");
        assert_eq!(
            last(&a),
            format!("Planarity tolerance <{tol}> ( Tolerance={tol} ):")
        );
        let said = a.hud.cmd.transcript();
        assert!(said
            .iter()
            .any(|l| l == "Tolerance must be a number of 0 or more"));
        assert!(
            !said.iter().any(|l| l.contains("could not be read")),
            "{said:?}"
        );
        assert!(a.selc.is_some(), "a bad tolerance asks again");
        typed(&mut a, "\n");
        assert_eq!(undos(&a), before);
        // The control net of a sphere's quarter patch leaves every plane.
        let sphere: Vec<[f64; 3]> = vec![
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        assert!(net_deviation(&sphere) > 0.1);
        assert_eq!(net_deviation(&sphere[..3]), 0.0);
    }

    /// A bilinear patch at x0 with one corner raised by `lift`.
    #[cfg(feature = "exact")]
    fn patch(x0: f64, lift: f64) -> Geometry {
        let p = [
            [x0, 0.0, 0.0],
            [x0, 3.0, 0.0],
            [x0 + 4.0, 0.0, 0.0],
            [x0 + 4.0, 3.0, lift],
        ];
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                    cvs: p.iter().flat_map(|q| [q[0], q[1], q[2], 1.0]).collect(),
                    rational: false,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn polyline(points: &[[f64; 3]]) -> Geometry {
        Geometry::Curve(NurbsCurve {
            order: 2,
            knots: (0..points.len()).map(|i| i as f64).collect(),
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        })
    }

    /// #1855: an L-shaped curve is kinked, an arc and a circle are not, and a turn below the
    /// angle tolerance is no kink until the tolerance is lowered. No Undo step.
    #[test]
    fn sel_kinked_takes_curves_that_turn_past_the_angle_tolerance() {
        let mut a = app();
        let l = add(
            &mut a,
            polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0]]),
        );
        typed(&mut a, "Arc\n0,10,0\n2,10,0\n90\n");
        typed(&mut a, "Circle\n10,10,0\n2\n");
        let rise = 10.0 * 0.5f64.to_radians().tan();
        let slight = add(
            &mut a,
            polyline(&[
                [0.0, 20.0, 0.0],
                [10.0, 20.0, 0.0],
                [20.0, 20.0 + rise, 0.0],
            ]),
        );
        typed(&mut a, "Rectangle\n30,0,0\n33,2,0\n");
        let rect = newest(&a);
        let before = undos(&a);
        let l = l as u32;
        assert_eq!(run(&mut a, "SelKinked\n\n"), [l, rect], "{}", last(&a));
        assert_eq!(last(&a), "2 curves added to selection.");
        let slight = slight as u32;
        assert_eq!(
            run(&mut a, "SelKinked\nAngleTolerance=0.25\n"),
            [l, slight, rect]
        );
        assert_eq!(undos(&a), before);
    }

    /// The kink test on the knots: a degree-2 curve with a full-multiplicity interior knot
    /// turns there; with a simple knot it cannot.
    #[test]
    fn a_kink_needs_a_knot_of_full_multiplicity() {
        let curve = |knots: Vec<f64>| NurbsCurve {
            order: 3,
            knots,
            cvs: [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [2.0, 1.0], [2.0, 2.0]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0.0, 1.0])
                .collect(),
            rational: false,
        };
        assert!(has_kink(&curve(vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0]), 1.0));
        assert!(!has_kink(&curve(vec![0.0, 0.0, 1.0, 2.0, 3.0, 3.0]), 1.0));
        assert!(!has_kink(&curve(vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0]), 91.0));
    }
}
