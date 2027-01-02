// SPDX-License-Identifier: GPL-3.0-or-later
//! The selection commands (SelAll, SelNone, Invert and the object-type filters). The
//! policy is command_core's `selection` (MEASURED from the retired Python commands):
//! this module only reports one fact row per document object and applies the rows it
//! returns. Hidden and locked objects are reported so the policy can skip them.

use crate::camera::Camera;
use crate::document::{Document, Geometry, NurbsCurve};
use crate::tess::Shaded;
use narwhal_command_core::selection::{self as sel, ObjectFacts};
use narwhal_command_core::selection_visibility as visibility;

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

/// SelVisible: for each object, how many pixels of the window between `a` and `b` show it.
/// Every shaded object hides what is behind it; only the `caught` ones are looked for.
pub fn visible_pixels(
    cam: &Camera,
    shaded: &Shaded,
    a: [f64; 2],
    b: [f64; 2],
    caught: &[bool],
) -> Vec<u32> {
    let view = [cam.x0, cam.y0, cam.x0 + cam.width, cam.y0 + cam.height];
    // The pixels a rectangle touches, inside the view.
    let pixels = |r: [f64; 4]| {
        [
            r[0].max(view[0]).floor() as u32,
            r[1].max(view[1]).floor() as u32,
            r[2].min(view[2]).ceil() as u32,
            r[3].min(view[3]).ceil() as u32,
        ]
    };
    const EMPTY: [f64; 4] = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut boxes: Vec<Option<[f64; 4]>> = vec![None; caught.len()];
    for (triangle, &owner) in shaded.triangles.iter().zip(&shaded.owner) {
        let k = owner as usize;
        if !caught.get(k).is_some_and(|&c| c) {
            continue;
        }
        let Some(own) = boxes.get_mut(k) else {
            continue;
        };
        let own = own.get_or_insert(EMPTY);
        for &i in triangle {
            let at = shaded.positions.get(i as usize);
            // A corner behind the eye has no place on the screen: look in the whole view.
            *own = match at.and_then(|p| crate::snap::project(cam, *p)) {
                Some((x, y)) => [own[0].min(x), own[1].min(y), own[2].max(x), own[3].max(y)],
                None => view,
            };
        }
    }
    let boxes: Vec<_> = boxes.into_iter().map(|b| b.map(pixels)).collect();
    let window = pixels([
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[0].max(b[0]),
        a[1].max(b[1]),
    ]);
    visibility::visible_pixels(window, &boxes, |x, y| {
        let (o, d) = cam.ray(f64::from(x) + 0.5, f64::from(y) + 0.5);
        crate::pick::first_hit(shaded, o, d).map(|(owner, _)| owner as usize)
    })
}

/// [`visible_pixels`] in a view that draws some objects see-through beside filled ones:
/// `filled` holds the faces that hide what is behind them, `all` every object's. A
/// see-through object counts as shown when a point of its display mesh's edges (one of nine
/// along each) lies in the window with no filled face before it.
pub fn visible_beside(
    cam: &Camera,
    [filled, all]: [&Shaded; 2],
    a: [f64; 2],
    b: [f64; 2],
    caught: &[bool],
) -> Vec<u32> {
    let mut shows = visible_pixels(cam, filled, a, b, caught);
    let mut hides = vec![false; caught.len()];
    for &o in &filled.owner {
        if let Some(h) = hides.get_mut(o as usize) {
            *h = true;
        }
    }
    let within = |(x, y): (f64, f64)| {
        x >= a[0].min(b[0]) && x <= a[0].max(b[0]) && y >= a[1].min(b[1]) && y <= a[1].max(b[1])
    };
    for (t, &o) in all.triangles.iter().zip(&all.owner) {
        let k = o as usize;
        if caught.get(k) != Some(&true) || hides[k] || shows[k] > 0 {
            continue;
        }
        let shown = [(0, 1), (1, 2), (2, 0)].into_iter().any(|(from, to)| {
            let [p, q] = [from, to].map(|c: usize| all.positions[t[c] as usize]);
            (0..=8).any(|step| {
                let at = f64::from(step) / 8.0;
                let p = [0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * at);
                crate::snap::project(cam, p).is_some_and(within)
                    && crate::snap::visible(cam, Some(filled), p)
            })
        });
        shows[k] = u32::from(shown);
    }
    shows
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
    facts_with_closed(doc, locked, &|_| ShapeFacts::default())
}

/// What the host's exact master says of an object: `IsSolid` (`airtight`), the face count
/// and whether its one face is a plane (from the OCCT face types). `None`: unreadable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShapeFacts {
    pub closed: Option<bool>,
    pub faces: Option<u32>,
    pub planar: Option<bool>,
}

impl ShapeFacts {
    /// The facts in an exact master's summary (`airtight`, `face_types`).
    pub fn from_summary(summary: &serde_json::Map<String, serde_json::Value>) -> Self {
        let types = summary.get("face_types").and_then(|t| t.as_object());
        let faces = types.map(|t| {
            t.values()
                .filter_map(serde_json::Value::as_u64)
                .sum::<u64>() as u32
        });
        ShapeFacts {
            closed: summary.get("airtight").and_then(serde_json::Value::as_bool),
            faces,
            planar: types
                .filter(|_| faces == Some(1))
                .map(|t| t.get("PLANE").and_then(serde_json::Value::as_u64) == Some(1)),
        }
    }
}

/// [`facts`] with a brep's `IsSolid`, and an exact shape's topology, read by `shape` (the
/// host's exact master); an unreadable fact leaves the object CLOSED_UNKNOWN /
/// SHAPE_UNKNOWN, so the filters that need it skip it.
pub fn facts_with_closed(
    doc: &Document,
    locked: &[[u8; 16]],
    shape: &dyn Fn(&[u8; 16]) -> ShapeFacts,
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
                Geometry::Points(_) => (sel::OBJECT_POINT_CLOUD, 0),
                Geometry::Curve(c) => {
                    let p = points(c);
                    // IsClosed by the curve's evaluated ends, so a periodic curve (its
                    // control points wrap, the first and last differ) is closed too.
                    let ends = crate::tess::sample_curve(c, 0.0);
                    let closed = p.len() > 2
                        && matches!((ends.first(), ends.last()),
                            (Some(&a), Some(&b)) if norm(sub(a, b)) <= TOL);
                    if closed {
                        flags |= sel::OBJECT_CLOSED;
                    }
                    if c.order == 2 {
                        flags |= sel::OBJECT_POLYLINE;
                    }
                    // Reference help (SelLine): a straight curve of higher degree is a
                    // line when it has up to four control points, not with five or more.
                    if p.len() == 2 || (!closed && (c.order == 2 || p.len() <= 4) && collinear(&p))
                    {
                        flags |= sel::OBJECT_LINEAR;
                    }
                    if planar(&p) {
                        flags |= sel::OBJECT_PLANAR;
                    }
                    (sel::OBJECT_CURVE, 0)
                }
                Geometry::Brep { faces, .. } => {
                    let closed = shape(&o.id).closed.or_else(|| brep_closed(faces));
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
                // An exact OCCT shape, classified by its real topology (reference help:
                // a sphere is a closed surface, a planar surface an open one): its face
                // count, IsSolid and, for one face, planarity. Its trim state is not read.
                Geometry::Solid(_) => {
                    let s = shape(&o.id);
                    match s.closed {
                        Some(true) => flags |= sel::OBJECT_CLOSED,
                        Some(false) => {}
                        None => flags |= sel::OBJECT_CLOSED_UNKNOWN,
                    }
                    match (s.faces, s.planar) {
                        (Some(1), Some(planar)) => {
                            flags |= sel::OBJECT_TRIM_UNKNOWN;
                            if planar {
                                flags |= sel::OBJECT_PLANAR;
                            }
                        }
                        _ => flags |= sel::OBJECT_SHAPE_UNKNOWN,
                    }
                    (sel::OBJECT_BREP, s.faces.unwrap_or(0))
                }
                Geometry::Mesh { .. } => (sel::OBJECT_MESH, 0),
                Geometry::SubD(_) => (sel::OBJECT_SUBD, 0),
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
                visible_pixels: 0,
                // Read only for SelColor, by `add_color_facts`.
                color_source: sel::SOURCE_UNKNOWN,
                material_source: sel::SOURCE_UNKNOWN,
                object_color: None,
                layer_color: None,
                object_material_color: None,
                layer_material_color: None,
                parent: None,
            }
        })
        .collect()
}

/// SelColor: each row's raw color facts from the document (`rows` as [`facts`] gives them).
/// Which color counts is decided by `command_core`.
pub fn add_color_facts(
    rows: &mut [ObjectFacts],
    shown: &Document,
    document: &narwhal_host_document::Document,
) {
    for (row, object) in rows.iter_mut().zip(&shown.objects) {
        // OURS: a block instance is skipped like its members, which are never rows here;
        // it can show several colors.
        if matches!(object.geometry, Geometry::Instance(_)) {
            row.flags |= sel::OBJECT_IN_INSTANCE;
        }
        let Some(o) = document.object(narwhal_host_document::Id(object.id)) else {
            continue;
        };
        let own = &o.attributes;
        let material = document.materials().iter().find(|m| m.id == own.material);
        row.color_source = own.color_source.into();
        row.material_source = own.material_source.into();
        row.object_color = Some(own.color);
        row.layer_color = document.layer(own.layer).map(|l| l.color);
        row.object_material_color = material.map(|m| m.diffuse);
        row.layer_material_color = document.layer_material(own.layer).map(|m| m.diffuse);
    }
}
