// SPDX-License-Identifier: GPL-3.0-or-later
//! The selection commands (SelAll, SelNone, Invert and the object-type filters). The
//! policy is command_core's `selection` (MEASURED from the retired Python commands):
//! this module only reports one fact row per document object and applies the rows it
//! returns. Hidden and locked objects are reported so the policy can skip them.

use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::selection::{self as sel, ObjectFacts};

/// The command_core selection command for a catalog name.
pub fn command(name: &str) -> Option<u32> {
    Some(match name {
        "SelAll" => sel::SELECT_ALL,
        "SelNone" => sel::SELECT_NONE,
        "Invert" => sel::SELECT_INVERT,
        "SelCrv" => sel::SELECT_CURVES,
        "SelSrf" => sel::SELECT_SURFACES,
        "SelPolysrf" => sel::SELECT_POLYSURFACES,
        "SelPt" => sel::SELECT_POINTS,
        "SelClosedCrv" => sel::SELECT_CLOSED_CURVES,
        "SelOpenCrv" => sel::SELECT_OPEN_CURVES,
        "SelClosedSrf" => sel::SELECT_CLOSED_SURFACES,
        "SelOpenSrf" => sel::SELECT_OPEN_SURFACES,
        "SelClosedPolysrf" => sel::SELECT_CLOSED_POLYSURFACES,
        "SelOpenPolysrf" => sel::SELECT_OPEN_POLYSURFACES,
        "SelExtrusion" => sel::SELECT_EXTRUSIONS,
        "SelMesh" => sel::SELECT_MESHES,
        "SelLine" => sel::SELECT_LINES,
        "SelPolyline" => sel::SELECT_POLYLINES,
        "SelPlanarCrv" => sel::SELECT_PLANAR_CURVES,
        "SelPlanarSrf" => sel::SELECT_PLANAR_SURFACES,
        "SelTrimmedSrf" => sel::SELECT_TRIMMED_SURFACES,
        "SelUntrimmedSrf" => sel::SELECT_UNTRIMMED_SURFACES,
        _ => return None,
    })
}

fn points(c: &NurbsCurve) -> Vec<[f64; 3]> {
    c.cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// OURS: the shape tests' absolute tolerance (the reference application's default 0.001 model units).
const TOL: f64 = 1e-3;

/// Control points coplanar (a NURBS curve lies in its control hull, so this is exact).
fn planar(p: &[[f64; 3]]) -> bool {
    let Some(&o) = p.first() else { return true };
    let mut normal = None;
    for (i, a) in p.iter().enumerate() {
        for b in &p[i + 1..] {
            let n = cross(sub(*a, o), sub(*b, o));
            if norm(n) > TOL * TOL {
                normal = Some(n);
                break;
            }
        }
        if normal.is_some() {
            break;
        }
    }
    let Some(n) = normal else { return true };
    let l = norm(n);
    p.iter().all(|q| {
        let d = sub(*q, o);
        ((d[0] * n[0] + d[1] * n[1] + d[2] * n[2]) / l).abs() <= TOL
    })
}

/// The point halfway along a polyline by length (direction independent).
fn arc_midpoint(p: &[[f64; 3]]) -> [f64; 3] {
    let total: f64 = p.windows(2).map(|w| norm(sub(w[1], w[0]))).sum();
    let mut left = total / 2.0;
    for w in p.windows(2) {
        let l = norm(sub(w[1], w[0]));
        if l >= left && l > 0.0 {
            let t = left / l;
            return [0, 1, 2].map(|i| w[0][i] + t * (w[1][i] - w[0][i]));
        }
        left -= l;
    }
    p[0]
}

/// A brep's IsSolid from its faces' trim-loop edges (OURS: topological, no master):
/// closed when every non-degenerate loop edge is met by exactly one other loop edge
/// (a neighbour face's, or the same face's seam) with the same start, middle and end
/// (either direction). None when a face carries no loop (not decodable here).
pub fn brep_closed(faces: &[crate::document::Face]) -> Option<bool> {
    let mut keys: Vec<[[f64; 3]; 3]> = Vec::new();
    for f in faces {
        if f.outer_loop.is_empty() {
            return None;
        }
        for c in f.outer_loop.iter().chain(f.inner_loops.iter().flatten()) {
            let p = crate::tess::sample_curve(c, 0.0);
            let (Some(&a), Some(&b)) = (p.first(), p.last()) else {
                return None;
            };
            let m = arc_midpoint(&p);
            // A collapsed (singular) edge, e.g. a sphere's pole, bounds nothing.
            if norm(sub(a, m)) <= TOL && norm(sub(b, m)) <= TOL {
                continue;
            }
            keys.push([a, m, b]);
        }
    }
    let same = |x: &[[f64; 3]; 3], y: &[[f64; 3]; 3]| {
        let near = |p: [f64; 3], q: [f64; 3]| norm(sub(p, q)) <= TOL;
        near(x[1], y[1])
            && ((near(x[0], y[0]) && near(x[2], y[2])) || (near(x[0], y[2]) && near(x[2], y[0])))
    };
    Some(
        !keys.is_empty()
            && keys.iter().enumerate().all(|(i, k)| {
                keys.iter()
                    .enumerate()
                    .filter(|(j, o)| *j != i && same(k, o))
                    .count()
                    == 1
            }),
    )
}

/// Control points collinear (a degree-1 curve through collinear vertices is a line).
fn collinear(p: &[[f64; 3]]) -> bool {
    let (Some(&a), Some(&b)) = (p.first(), p.last()) else {
        return true;
    };
    let d = sub(b, a);
    let l = norm(d);
    l > 0.0 && p.iter().all(|q| norm(cross(sub(*q, a), d)) / l <= TOL)
}

/// One fact row per displayed object (hidden objects are not displayed, so they can
/// never be selected).
pub fn facts(doc: &Document, locked: &[[u8; 16]]) -> Vec<ObjectFacts> {
    facts_with_closed(doc, locked, &|_| None)
}

/// [`facts`] with a brep's `IsSolid` read by `closed` (the host's exact master
/// `airtight`); None leaves it CLOSED_UNKNOWN, so the open/closed filters skip it.
pub fn facts_with_closed(
    doc: &Document,
    locked: &[[u8; 16]],
    closed: &dyn Fn(&[u8; 16]) -> Option<bool>,
) -> Vec<ObjectFacts> {
    doc.objects
        .iter()
        .map(|o| {
            let mut flags = 0;
            if locked.contains(&o.id) {
                flags |= sel::OBJECT_LOCKED;
            }
            let (kind, faces) = match &o.geometry {
                Geometry::Point(_) => (sel::OBJECT_POINT, 0),
                Geometry::Curve(c) => {
                    let p = points(c);
                    let closed = p.len() > 2 && norm(sub(p[0], p[p.len() - 1])) <= TOL;
                    if closed {
                        flags |= sel::OBJECT_CLOSED;
                    }
                    if c.order == 2 {
                        flags |= sel::OBJECT_POLYLINE;
                        if p.len() == 2 || (!closed && collinear(&p)) {
                            flags |= sel::OBJECT_LINEAR;
                        }
                    }
                    if planar(&p) {
                        flags |= sel::OBJECT_PLANAR;
                    }
                    (sel::OBJECT_CURVE, 0)
                }
                Geometry::Brep { faces, .. } => {
                    let closed = closed(&o.id).or_else(|| brep_closed(faces));
                    // IsSolid from the exact master when the host has one; an openNURBS
                    // brep without one is not decoded here yet.
                    match closed {
                        Some(true) => flags |= sel::OBJECT_CLOSED,
                        Some(false) => {}
                        None => flags |= sel::OBJECT_CLOSED_UNKNOWN,
                    }
                    if let [f] = faces.as_slice() {
                        if f.planar {
                            flags |= sel::OBJECT_PLANAR;
                        }
                        if !f.uv_loops.is_empty() || !f.inner_loops.is_empty() {
                            flags |= sel::OBJECT_TRIMMED;
                        }
                    } else {
                        flags |= sel::OBJECT_SHAPE_UNKNOWN;
                    }
                    (sel::OBJECT_BREP, faces.len() as u32)
                }
                // An exact OCCT solid: a closed polysurface.
                Geometry::Solid(_) => {
                    flags |= sel::OBJECT_CLOSED | sel::OBJECT_SHAPE_UNKNOWN;
                    (sel::OBJECT_BREP, 2)
                }
                Geometry::Mesh { .. } => (sel::OBJECT_MESH, 0),
                // A block instance: no type filter selects it yet (SelBlockInstance is
                // not in the policy).
                Geometry::Instance(_) | Geometry::Annotation { .. } => (sel::OBJECT_OTHER, 0),
            };
            ObjectFacts {
                name: o.id_string(),
                kind,
                flags,
                faces,
                groups: Vec::new(),
                user_text: Vec::new(),
                layer: 0,
                fingerprint: None,
            }
        })
        .collect()
}
