// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtrudeSrfToPoint (#1216), ExtrudeSrfAlongCrv (#1375) and Slab (#1218): the exact
//! solids `surface_cmds` asks for, built by `effects_surfaces::surface_built` (so a live
//! session runs them on the exact worker and publishes ONE Undo record).
//!
//! * ExtrudeSrfToPoint: a planar surface with one boundary curve tapers to the apex as
//!   ExtrudeCrvToPoint's exact `extrude_to_point` recipe (a disc gives one CONE face and
//!   its PLANE base; a square a 5-face pyramid). OURS: a surface with holes, or one whose
//!   boundary is several curves, is refused by name (each hole would also taper to the
//!   apex and make an invalid solid).
//! * ExtrudeSrfAlongCrv: a planar surface TRANSLATED along a path curve (OURS: the profile
//!   never rotates; the path runs from the end nearer where it was clicked -- reference
//!   help: "Select the path curve near the start" -- or from its own start when typed). Each boundary edge `C(u)` sweeps
//!   the exact tensor-product NURBS `C(u) + P(v) - P(0)` -- poles `C_i + Q_j - P(0)`,
//!   weights `w_i * v_j`, which IS that sum for rational curves too -- and the surface and
//!   its translated copy close it. The faces travel as a `brep_data` recipe that OCCT sews
//!   and checks airtight; planes and cylinders are recognised as the analytic surfaces they
//!   are. Never facets.
//! * Slab: a planar polyline offset by Distance to the picked side with mitred corners
//!   (BothSides: to both sides), closed into a region and extruded by the height along the
//!   curve's plane normal -- a straight line uses the CPlane (InCPlane). A closed polyline
//!   gives a ring. OURS: curved curves, Loose and ThroughPoint are not implemented yet.
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::engine::CommandId;
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};
use serde_json::{json, Value};

type P3 = [f64; 3];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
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
fn unit(a: P3) -> P3 {
    mul(a, 1.0 / norm(a))
}

fn object<'a>(doc: &'a Document, name: &str) -> Result<&'a Geometry, String> {
    doc.objects
        .iter()
        .find(|o| o.id_string() == name)
        .map(|o| &o.geometry)
        .ok_or_else(|| format!("{name}: no longer in the document"))
}

/// A NURBS curve's Euclidean poles and weights.
fn poles(c: &NurbsCurve) -> (Vec<P3>, Vec<f64>) {
    c.cvs
        .chunks_exact(4)
        .map(|h| ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3]))
        .unzip()
}

/// The exact `brep_data` edge of a curve whose poles are moved by `by`.
fn edge_json(c: &NurbsCurve, by: P3) -> Value {
    let (p, w) = poles(c);
    let p: Vec<P3> = p.into_iter().map(|q| add(q, by)).collect();
    json!({"degree": c.order - 1, "poles": p, "weights": w, "knots": c.knots,
        "periodic": false})
}

fn ends(c: &NurbsCurve) -> (P3, P3) {
    let (p, _) = poles(c);
    (p[0], p[p.len() - 1])
}

/// The ExtrudeSrfToPoint recipe of a planar surface's recipe `a` (one boundary curve).
pub(super) fn to_point_recipe(a: &Value, apex: P3, solid: bool) -> Result<Value, String> {
    let what = "ExtrudeSrfToPoint";
    if a["kind"] != "planar_face" {
        return Err(format!(
            "{what}: only a planar surface can be extruded to a point in the native host yet"
        ));
    }
    let loops = a["loops"].as_array().map_or(0, Vec::len);
    if loops != 1 {
        return Err(format!(
            "{what}: a surface with holes is not implemented yet (each hole would taper \
             into the solid). Nothing was created."
        ));
    }
    let Some(l) = a["loops"][0].as_array().filter(|l| l.len() == 1) else {
        return Err(format!(
            "{what}: a boundary of several curves is not implemented yet. Nothing was created."
        ));
    };
    Ok(json!({"kind": "extrude_to_point", "profile": l[0], "apex": apex, "solid": solid}))
}

/// The face's boundary edges chained into closed loops: per loop, `(edge, reversed)`.
fn chain_loops(edges: &[NurbsCurve], tol: f64) -> Result<Vec<Vec<(usize, bool)>>, String> {
    let near = |a: P3, b: P3| norm(sub(a, b)) <= tol;
    let mut used = vec![false; edges.len()];
    let mut loops = Vec::new();
    while let Some(first) = used.iter().position(|u| !u) {
        used[first] = true;
        let (start, mut at) = ends(&edges[first]);
        let mut l = vec![(first, false)];
        while !near(at, start) {
            let Some((k, rev)) = (0..edges.len()).filter(|k| !used[*k]).find_map(|k| {
                let (a, b) = ends(&edges[k]);
                if near(a, at) {
                    Some((k, false))
                } else if near(b, at) {
                    Some((k, true))
                } else {
                    None
                }
            }) else {
                return Err("the surface's boundary is not closed".into());
            };
            used[k] = true;
            let (a, b) = ends(&edges[k]);
            at = if rev { a } else { b };
            l.push((k, rev));
        }
        loops.push(l);
    }
    Ok(loops)
}

/// A planar `brep_data` face on the plane `(o, n)` covering `pts`, bounded by `loops`
/// (indices into the edge list, offset by `base`).
fn plane_face(
    o: P3,
    n: P3,
    pts: &[P3],
    loops: &[Vec<(usize, bool)>],
    base: usize,
    outer: usize,
) -> Value {
    let x = {
        let t = if n[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        unit(cross(n, t))
    };
    let y = cross(n, x);
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in pts {
        let d = sub(*p, o);
        for (k, ax) in [x, y].iter().enumerate() {
            lo[k] = lo[k].min(dot(d, *ax));
            hi[k] = hi[k].max(dot(d, *ax));
        }
    }
    let pad = 0.1 * (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1.0);
    let at = |u: f64, v: f64| add(o, add(mul(x, u), mul(y, v)));
    let (u0, u1, v0, v1) = (lo[0] - pad, hi[0] + pad, lo[1] - pad, hi[1] + pad);
    let loops: Vec<Value> = loops
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let trims: Vec<Value> = l.iter().map(|(e, r)| json!([base + e, r])).collect();
            json!({"outer": i == outer, "trims": trims})
        })
        .collect();
    json!({"surface": {"degree_u": 1, "degree_v": 1,
        "poles": [[at(u0, v0), at(u0, v1)], [at(u1, v0), at(u1, v1)]],
        "weights": [[1.0, 1.0], [1.0, 1.0]], "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]},
        "reversed": false, "loops": loops})
}

/// The translational sweep of `edge` along `path` (see the module doc).
fn sweep_surface(edge: &NurbsCurve, path: &NurbsCurve, p0: P3) -> Value {
    let (cp, cw) = poles(edge);
    let (qp, qw) = poles(path);
    let rows: Vec<Vec<P3>> = cp
        .iter()
        .map(|c| qp.iter().map(|q| add(*c, sub(*q, p0))).collect())
        .collect();
    let weights: Vec<Vec<f64>> = cw
        .iter()
        .map(|a| qw.iter().map(|b| a * b).collect())
        .collect();
    json!({"degree_u": edge.order - 1, "degree_v": path.order - 1, "poles": rows,
        "weights": weights, "knots_u": edge.knots, "knots_v": path.knots})
}

/// ExtrudeSrfAlongCrv's exact `brep_data` recipe: the face (edges `edges`, plane `(o, n)`)
/// translated along `path`; `solid` adds the face and its translated copy.
pub(super) fn along_curve_recipe(
    edges: &[NurbsCurve],
    o: P3,
    n: P3,
    path: &NurbsCurve,
    solid: bool,
) -> Result<Value, String> {
    let what = "ExtrudeSrfAlongCrv";
    let (p0, p1) = ends(path);
    let t = sub(p1, p0);
    let pts: Vec<P3> = edges.iter().flat_map(|e| poles(e).0).collect();
    let size = pts
        .iter()
        .map(|p| norm(sub(*p, o)))
        .fold(norm(t), f64::max)
        .max(1.0);
    if norm(t) <= 1e-9 * size {
        return Err(format!(
            "{what}: a closed path is not implemented yet -- the surface would sweep back \
             onto itself. Nothing was created."
        ));
    }
    if dot(t, n).abs() <= 1e-9 * norm(t) {
        return Err(format!(
            "{what}: the path ends in the surface's plane, so it encloses no volume. \
             Nothing was created."
        ));
    }
    let loops = chain_loops(edges, 1e-7 * size).map_err(|e| format!("{what}: {e}"))?;
    let mut out_edges: Vec<Value> = Vec::new();
    let mut faces: Vec<Value> = Vec::new();
    for e in edges {
        let (a, b) = ends(e);
        let k = out_edges.len();
        out_edges.push(edge_json(e, [0.0; 3]));
        out_edges.push(edge_json(path, sub(b, p0)));
        out_edges.push(edge_json(e, t));
        out_edges.push(edge_json(path, sub(a, p0)));
        faces.push(
            json!({"surface": sweep_surface(e, path, p0), "reversed": false,
            "loops": [{"outer": true,
                "trims": [[k, false], [k + 1, false], [k + 2, true], [k + 3, true]]}]}),
        );
    }
    if solid {
        // The outer loop is the one reaching farthest from the plane origin.
        let reach = |l: &Vec<(usize, bool)>| {
            l.iter()
                .flat_map(|(e, _)| poles(&edges[*e]).0)
                .map(|p| norm(sub(p, o)))
                .fold(0.0, f64::max)
        };
        let outer = (0..loops.len())
            .max_by(|a, b| reach(&loops[*a]).total_cmp(&reach(&loops[*b])))
            .unwrap_or(0);
        for by in [[0.0; 3], t] {
            let base = out_edges.len();
            out_edges.extend(edges.iter().map(|e| edge_json(e, by)));
            let moved: Vec<P3> = pts.iter().map(|p| add(*p, by)).collect();
            faces.push(plane_face(add(o, by), n, &moved, &loops, base, outer));
        }
    }
    Ok(json!({"kind": "brep_data", "data": {"edges": out_edges, "faces": faces}}))
}

/// Slab's region: the polyline `pts` (closed when first == last) and its mitred offset
/// by `width` on the side `side` (+1 left of the travel direction about `n`, -1 right);
/// BothSides offsets to both sides instead. Returns the loops of the planar region.
pub(super) fn slab_loops(
    pts: &[P3],
    n: P3,
    width: f64,
    side: f64,
    both: bool,
) -> Result<Vec<Vec<P3>>, String> {
    let closed = pts.len() > 3 && norm(sub(pts[0], pts[pts.len() - 1])) <= 1e-9;
    let mut p: Vec<P3> = pts.to_vec();
    if closed {
        p.pop();
    }
    p.dedup_by(|a, b| norm(sub(*a, *b)) <= 1e-12);
    if p.len() < 2 {
        return Err("Slab: the curve has no length".into());
    }
    let segs = if closed { p.len() } else { p.len() - 1 };
    let dir = |i: usize| unit(sub(p[(i + 1) % p.len()], p[i]));
    let left = |i: usize| cross(n, dir(i));
    let offset = |d: f64| -> Result<Vec<P3>, String> {
        let mut out = Vec::new();
        for v in 0..p.len() {
            let (before, after) = match (closed, v) {
                (false, 0) => (None, Some(0)),
                (false, v) if v == p.len() - 1 => (Some(v - 1), None),
                (true, 0) => (Some(segs - 1), Some(0)),
                _ => (Some(v - 1), Some(v)),
            };
            let q = match (before, after) {
                (Some(i), Some(j)) => {
                    // The mitre: the bisector at the corner, scaled to keep distance d.
                    let m = add(left(i), left(j));
                    let c = dot(unit(m), left(j));
                    if norm(m) <= 1e-12 || c <= 1e-6 {
                        return Err("Slab: a corner folds back on itself".into());
                    }
                    add(p[v], mul(unit(m), d / c))
                }
                (Some(i), None) | (None, Some(i)) => add(p[v], mul(left(i), d)),
                (None, None) => unreachable!("a vertex has a segment"),
            };
            out.push(q);
        }
        // An offset segment reversed against its source means the offset collapsed.
        for i in 0..segs {
            let a = sub(out[(i + 1) % out.len()], out[i]);
            if dot(a, dir(i)) <= 0.0 {
                return Err(format!(
                    "Slab: the offset of {} collapses a segment -- use a smaller Distance",
                    narwhal_pure_core::coords_message::py_format_g(width)
                ));
            }
        }
        Ok(out)
    };
    let (a, b) = if both {
        (offset(width)?, offset(-width)?)
    } else {
        (p.clone(), offset(side * width)?)
    };
    let close = |mut l: Vec<P3>| {
        l.push(l[0]);
        l
    };
    if closed {
        return Ok(vec![close(a), close(b)]);
    }
    let mut l = a;
    l.extend(b.into_iter().rev());
    Ok(vec![close(l)])
}

impl super::App {
    /// ExtrudeSrfAlongCrv: marks the path reversed when it was clicked nearer its end
    /// than its start (on screen), so the extrusion starts from the picked end.
    pub(super) fn path_from_picked_end(&mut self, effect: super::Effect) -> super::Effect {
        let pick = self.path_pick.take();
        let super::Effect::Surface(mut r) = effect else {
            return effect;
        };
        if r.command != CommandId::ExtrudeSrfAlongCrv {
            return super::Effect::Surface(r);
        }
        let curve = r.names.get(1).and_then(|n| {
            self.scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == *n)
                .and_then(|o| match &o.geometry {
                    Geometry::Curve(c) => Some(c.clone()),
                    _ => None,
                })
        });
        if let (Some((name, at)), Some(c)) = (pick, curve) {
            let (p0, p1) = ends(&c);
            let cam = self.scene.camera();
            if let (true, Some(s), Some(e)) = (
                r.names.get(1) == Some(&name),
                crate::snap::project(cam, p0),
                crate::snap::project(cam, p1),
            ) {
                let d = |q: (f64, f64)| (q.0 - at.0).hypot(q.1 - at.1);
                if d(e) < d(s) {
                    r.flags |= sc::SURFACE_PATH_REVERSED;
                }
            }
        }
        super::Effect::Surface(r)
    }
}

/// The three commands' exact results (see the module doc).
pub(super) fn built(doc: &Document, r: &SurfaceRequest) -> Result<Vec<Geometry>, String> {
    let solid = r.flag(sc::SURFACE_SOLID);
    match r.command {
        CommandId::ExtrudeSrfToPoint => {
            let a = surface_recipe(doc, &r.names[0], "ExtrudeSrfToPoint")?;
            let apex = r
                .point
                .ok_or("ExtrudeSrfToPoint: pick the point to extrude to")?;
            let g = super::exact_solid("ExtrudeSrfToPoint", to_point_recipe(&a, apex, solid)?)?;
            Ok(vec![super::effects_surfaces::closed_if_solid(
                "ExtrudeSrfToPoint",
                g,
                solid,
            )?])
        }
        CommandId::ExtrudeSrfAlongCrv => {
            let what = "ExtrudeSrfAlongCrv";
            let [srf, path] = &r.names[..] else {
                return Err(format!("{what}: select one surface and one path curve"));
            };
            let Geometry::Solid(src) = object(doc, srf)? else {
                return Err(format!("{what}: {srf}: not a surface"));
            };
            let Geometry::Curve(path) = object(doc, path)? else {
                return Err(format!("{what}: {path}: the path must be a curve"));
            };
            let (o, n) = super::effects_surfaces::surface_frame(doc, srf).ok_or_else(|| {
                format!("{what}: only a planar surface can be extruded in the native host yet")
            })?;
            let edges = crate::exact::edge_curves(src)?;
            let path = if r.flag(sc::SURFACE_PATH_REVERSED) {
                super::crv_along::reversed(path)
            } else {
                path.clone()
            };
            let recipe = along_curve_recipe(&edges, o, n, &path, solid)?;
            let g = super::exact_solid(what, recipe)?;
            Ok(vec![super::effects_surfaces::closed_if_solid(
                what, g, solid,
            )?])
        }
        CommandId::Slab => {
            let Geometry::Curve(c) = object(doc, &r.names[0])? else {
                return Err("Slab: select a curve".into());
            };
            if c.order != 2 {
                return Err(
                    "Slab: the offset of a curved curve is not implemented yet -- lines and \
                     polylines are. Nothing was created."
                        .into(),
                );
            }
            let (pts, _) = poles(c);
            let n = match super::effects_surfaces::plane_normal(c) {
                Some(n) if !collinear(&pts) => {
                    if dot(n, r.cplane_z) < 0.0 {
                        mul(n, -1.0)
                    } else {
                        n
                    }
                }
                // A straight curve lies in the CPlane (InCPlane).
                _ => unit(r.cplane_z),
            };
            if pts
                .iter()
                .any(|q| dot(sub(*q, pts[0]), n).abs() > 1e-9 * (1.0 + norm(*q)))
            {
                return Err("Slab: the curve is not planar. Nothing was created.".into());
            }
            let side = slab_side(&pts, n, r.point.unwrap_or(pts[0]));
            let loops = slab_loops(&pts, n, r.draft_deg, side, r.flag(sc::SURFACE_BOTH_SIDES))?;
            let dir = mul(n, r.distance);
            let poly = |l: &Vec<P3>| json!({"ctype": "polyline", "points": l});
            let recipe = if loops.len() == 1 {
                json!({"kind": "extrusion", "profile": poly(&loops[0]), "dir": dir,
                    "both": false, "solid": true})
            } else {
                // A ring: the outer loop is the one reaching farthest out.
                let reach =
                    |l: &Vec<P3>| l.iter().map(|p| norm(sub(*p, pts[0]))).fold(0.0, f64::max);
                let (o, i) = if reach(&loops[0]) >= reach(&loops[1]) {
                    (0, 1)
                } else {
                    (1, 0)
                };
                json!({"kind": "prism", "a": {"kind": "planar_face",
                    "loops": [[poly(&loops[o])], [poly(&loops[i])]]},
                    "dir": dir, "both": false, "solid": true})
            };
            let g = super::exact_solid("Slab", recipe)?;
            Ok(vec![super::effects_surfaces::closed_if_solid(
                "Slab", g, true,
            )?])
        }
        other => Err(format!("{other:?}: not a surface extrusion")),
    }
}

fn collinear(p: &[P3]) -> bool {
    let a = p[0];
    let Some(b) = p.iter().copied().find(|q| norm(sub(*q, a)) > 1e-12) else {
        return true;
    };
    let d = unit(sub(b, a));
    p.iter()
        .all(|q| norm(cross(sub(*q, a), d)) <= 1e-9 * (1.0 + norm(sub(*q, a))))
}

/// +1 when `pick` lies left of the polyline's nearest segment (about `n`), else -1.
fn slab_side(p: &[P3], n: P3, pick: P3) -> f64 {
    let mut best = (f64::MAX, 1.0);
    for w in p.windows(2) {
        let d = sub(w[1], w[0]);
        let l = dot(d, d);
        if l <= 0.0 {
            continue;
        }
        let t = (dot(sub(pick, w[0]), d) / l).clamp(0.0, 1.0);
        let q = add(w[0], mul(d, t));
        let dist = norm(sub(pick, q));
        if dist < best.0 {
            let s = dot(sub(pick, w[0]), cross(n, d));
            best = (dist, if s < 0.0 { -1.0 } else { 1.0 });
        }
    }
    best.1
}

fn surface_recipe(doc: &Document, name: &str, what: &str) -> Result<Value, String> {
    match object(doc, name)? {
        Geometry::Solid(crate::exact::Source::Recipe(j)) => {
            serde_json::from_str(j).map_err(|e| e.to_string())
        }
        Geometry::Solid(_) => Err(format!(
            "{what}: {name}: an exact object without a recipe is not supported in the native \
             host yet"
        )),
        _ => Err(format!("{what}: {name}: not a surface")),
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    fn area(l: &[P3]) -> f64 {
        let mut s = 0.0;
        for w in l.windows(2) {
            s += w[0][0] * w[1][1] - w[1][0] * w[0][1];
        }
        (s / 2.0).abs()
    }

    #[test]
    fn slab_region_of_a_line_and_a_mitred_l() {
        let z = [0.0, 0.0, 1.0];
        let l = slab_loops(&[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]], z, 2.0, 1.0, false).unwrap();
        assert_eq!(l.len(), 1);
        assert!((area(&l[0]) - 20.0).abs() < 1e-12, "{:?}", l);
        // An L of legs 10 and 6, offset 1 to the inside of the corner (left of travel).
        let pts = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 6.0, 0.0]];
        let l = slab_loops(&pts, z, 1.0, 1.0, false).unwrap();
        // Mitred: the inner corner is (9, 1); area = 10*1 + 6*1 - 1*1.
        assert!((area(&l[0]) - 15.0).abs() < 1e-12, "{:?}", l);
        assert!(l[0].iter().any(|p| norm(sub(*p, [9.0, 1.0, 0.0])) < 1e-12));
        // BothSides: the band of width 2 about the line.
        let l = slab_loops(&[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]], z, 2.0, 1.0, true).unwrap();
        assert!((area(&l[0]) - 40.0).abs() < 1e-12);
        // Too wide an offset inside the L collapses a leg: refused.
        assert!(slab_loops(&pts, z, 7.0, 1.0, false).is_err());
        assert_eq!(slab_side(&pts, z, [5.0, 3.0, 0.0]), 1.0);
        assert_eq!(slab_side(&pts, z, [5.0, -3.0, 0.0]), -1.0);
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use crate::app::tests::{app, last, typed};
    use crate::app::App;
    use crate::document::{Geometry, NurbsCurve};
    use crate::exact::Inspection;
    use std::f64::consts::PI;

    fn name(a: &App, i: usize) -> String {
        a.scene.doc.objects[i].id_string()
    }

    fn last_solid(a: &App) -> (serde_json::Value, Inspection) {
        let o = a.scene.doc.objects.last().expect("an object");
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?} {:?}", o.geometry, a.hud.cmd.transcript())
        };
        let bytes = crate::exact::replay(j).unwrap();
        let i = super::super::effects_surfaces::inspect_brep(&bytes).unwrap();
        (serde_json::from_str(j).unwrap(), i)
    }

    fn add_curve(a: &mut App, c: NurbsCurve) -> String {
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.sync();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    fn line(p: [f64; 3], q: [f64; 3]) -> NurbsCurve {
        NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![p[0], p[1], p[2], 1.0, q[0], q[1], q[2], 1.0],
            rational: false,
        }
    }

    /// The exact arc of the circle centre (5,0,0), radius 5 in the XZ plane, from (0,0,0)
    /// to (2,0,4): one rational quadratic span (middle weight cos(half angle)).
    fn arc_xz() -> NurbsCurve {
        let (c, r) = ([5.0, 0.0, 0.0], 5.0);
        // From angle pi (the origin) to the angle of (2,0,4) about the centre.
        let (a0, a1) = (PI, (4.0f64).atan2(-3.0));
        let h = (a0 - a1) / 2.0;
        let at = |t: f64, s: f64| [c[0] + s * t.cos(), 0.0, c[2] + s * t.sin()];
        let (p0, p2) = (at(a0, r), at(a1, r));
        let p1 = at(a1 + h, r / h.cos());
        let w = h.cos();
        NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![
                p0[0],
                p0[1],
                p0[2],
                1.0,
                p1[0] * w,
                p1[1] * w,
                p1[2] * w,
                w,
                p2[0],
                p2[1],
                p2[2],
                1.0,
            ],
            rational: true,
        }
    }

    fn planar_srf(a: &mut App, curve: &str) -> String {
        typed(a, &format!("PlanarSrf\n{curve}\n\n"));
        a.scene.doc.objects.last().unwrap().id_string()
    }

    /// Faces by kind: [plane, cylinder, cone, ...].
    fn kinds(i: &Inspection) -> (u64, u64, u64) {
        (i.kinds[0], i.kinds[1], i.kinds[2])
    }

    #[test]
    fn extrudesrftopoint_square_is_a_pyramid_and_a_disc_a_cone() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n2,2,0\n");
        let r = name(&a, 0);
        let s = planar_srf(&mut a, &r);
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("ExtrudeSrfToPoint\n{s}\n1,1,3\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrude_to_point", "{}", last(&a));
        assert_eq!((i.airtight, i.face_count, i.kinds[0]), (1, 5, 5), "{i:?}");
        assert!((i.volume - 4.0).abs() < 1e-9, "A*h/3: {}", i.volume);
        assert_eq!(
            a.scene.doc.objects.len(),
            count + 1,
            "DeleteInput=No keeps the surface"
        );
        // One Undo removes the solid.
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), count);
        // A disc: one CONE face and its PLANE base, the exact cone volume.
        typed(&mut a, "Circle\n10,0,0\n2\n");
        let c = a.scene.doc.objects.last().unwrap().id_string();
        let d = planar_srf(&mut a, &c);
        typed(&mut a, &format!("ExtrudeSrfToPoint\n{d}\n10,0,6\n"));
        let (_, i) = last_solid(&a);
        assert_eq!((i.airtight, i.face_count), (1, 2), "{i:?}");
        assert_eq!(kinds(&i), (1, 0, 1), "{i:?}");
        let cone = PI * 4.0 * 6.0 / 3.0;
        assert!((i.volume - cone).abs() < 1e-6 * cone, "{}", i.volume);
        // An apex in the surface's plane is refused and changes nothing.
        let n = a.scene.doc.objects.len();
        typed(&mut a, &format!("ExtrudeSrfToPoint\n{d}\n20,0,0\n"));
        assert_eq!(a.scene.doc.objects.len(), n, "{}", last(&a));
    }

    #[test]
    fn extrudesrftopoint_refuses_a_surface_with_a_hole() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n10,10,0\n");
        typed(&mut a, "Circle\n5,5,0\n2\n");
        let (r, c) = (name(&a, 0), name(&a, 1));
        typed(&mut a, &format!("PlanarSrf\n{r}\n{c}\n\n"));
        let s = a.scene.doc.objects.last().unwrap().id_string();
        let n = a.scene.doc.objects.len();
        typed(&mut a, &format!("ExtrudeSrfToPoint\n{s}\n5,5,4\n"));
        assert_eq!(a.scene.doc.objects.len(), n);
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("holes is not implemented yet")),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    #[test]
    fn extrudesrfalongcrv_straight_path_is_the_exact_cylinder() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let c = name(&a, 0);
        let s = planar_srf(&mut a, &c);
        let p = add_curve(&mut a, line([0.0, 0.0, 0.0], [0.0, 0.0, 5.0]));
        typed(&mut a, &format!("ExtrudeSrfAlongCrv\n{s}\n{p}\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "brep_data", "{}", last(&a));
        // Two PLANE caps and ONE curved wall -- never planar strips.
        assert_eq!((i.airtight, i.face_count, i.kinds[0]), (1, 3, 2), "{i:?}");
        let cyl = PI * 5.0;
        assert!((i.volume - cyl).abs() < 1e-6 * cyl, "{}", i.volume);
    }

    /// The z range of every 3-number array in the recipe (the poles).
    fn z_range(v: &serde_json::Value) -> (f64, f64) {
        fn walk(v: &serde_json::Value, r: &mut (f64, f64)) {
            if let Some(xs) = v.as_array() {
                if xs.len() == 3 && xs.iter().all(|x| x.is_f64() || x.is_i64()) {
                    let z = xs[2].as_f64().unwrap();
                    *r = (r.0.min(z), r.1.max(z));
                }
                xs.iter().for_each(|x| walk(x, r));
            } else if let Some(m) = v.as_object() {
                m.values().for_each(|x| walk(x, r));
            }
        }
        let mut r = (f64::INFINITY, f64::NEG_INFINITY);
        walk(v, &mut r);
        r
    }

    /// Reference help: "Select the path curve near the start" -- clicked near its far
    /// end, the path runs from there, so the solid goes the other way.
    #[test]
    fn extrudesrfalongcrv_starts_from_the_picked_end_of_the_path() {
        for (at, want) in [(0.2, (0.0, 5.0)), (4.8, (-5.0, 0.0))] {
            let mut a = app();
            typed(&mut a, "Circle\n0,0,0\n1\n");
            let c = name(&a, 0);
            let s = planar_srf(&mut a, &c);
            typed(&mut a, "Line\n4,0,0\n4,0,5\n");
            a.scene.selected.clear();
            typed(&mut a, &format!("ExtrudeSrfAlongCrv\n{s}\n"));
            let (x, y) = crate::snap::project(a.scene.camera(), [4.0, 0.0, at]).unwrap();
            a.click(x, y);
            let (v, i) = last_solid(&a);
            assert_eq!((i.airtight, i.face_count), (1, 3), "{i:?} {}", last(&a));
            let (lo, hi) = z_range(&v);
            assert!(
                (lo - want.0).abs() < 1e-9 && (hi - want.1).abs() < 1e-9,
                "picked at z={at}: {lo}..{hi}"
            );
        }
    }

    #[test]
    fn extrudesrfalongcrv_arc_path_keeps_cavalieri_volume() {
        let mut a = app();
        typed(&mut a, "Rectangle\n-1,-1,0\n1,1,0\n");
        let r = name(&a, 0);
        let s = planar_srf(&mut a, &r);
        let p = add_curve(&mut a, arc_xz());
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("ExtrudeSrfAlongCrv\n{s}\n{p}\n"));
        let (_, i) = last_solid(&a);
        // 4 swept walls + 2 caps; the walls of the edges across the path's plane are the
        // exact translational NURBS (curved), the caps planes.
        assert_eq!((i.airtight, i.face_count), (1, 6), "{i:?} {}", last(&a));
        // The walls of the edges along Y are exact cylinders (a line translated along an
        // arc); those along X stay in their planes.
        assert_eq!(kinds(&i), (4, 2, 0), "{i:?}");
        // Cavalieri: every horizontal slice is the translated square, so V = A * dz.
        assert!((i.volume - 16.0).abs() < 1e-6 * 16.0, "{}", i.volume);
        assert_eq!(a.scene.doc.objects.len(), count + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), count, "one Undo step");
        // Solid=No: only the swept walls, open.
        typed(&mut a, &format!("ExtrudeSrfAlongCrv\n{s}\nSolid=No\n{p}\n"));
        let (_, i) = last_solid(&a);
        assert_eq!((i.airtight, i.face_count), (0, 4), "{i:?} {}", last(&a));
    }

    #[test]
    fn slab_of_a_line_is_an_exact_box_and_a_closed_polyline_a_ring() {
        let mut a = app();
        let l = add_curve(&mut a, line([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]));
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("Slab\n{l}\nDistance=2\n5,1,0\n3\n"));
        let (_, i) = last_solid(&a);
        assert_eq!(
            (i.airtight, i.face_count, i.kinds[0]),
            (1, 6, 6),
            "{i:?} {}",
            last(&a)
        );
        assert!((i.volume - 60.0).abs() < 1e-9, "{}", i.volume);
        // The slab lies on the picked side (+Y) and rises along the CPlane Z.
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), count, "one Undo step");
        typed(&mut a, &format!("Slab\n{l}\nDistance=2\n5,-1,0\n-3\n"));
        let (_, i) = last_solid(&a);
        assert!((i.volume - 60.0).abs() < 1e-9, "{}", i.volume);
        // A mitred L (legs 10 and 6, width 1 inside the corner), height 2.
        typed(&mut a, "Polyline\n20,0,0\n30,0,0\n30,6,0\n\n");
        let pl = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("Slab\n{pl}\nDistance=1\n25,0.5,0\n2\n"));
        let (_, i) = last_solid(&a);
        assert_eq!((i.airtight, i.face_count), (1, 8), "{i:?} {}", last(&a));
        assert!((i.volume - 30.0).abs() < 1e-9, "(10+6-1)*1*2: {}", i.volume);
        // A closed square 10x10, width 1 outward: a ring of (12^2 - 10^2) * 1.
        typed(&mut a, "Rectangle\n40,0,0\n50,10,0\n");
        let sq = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("Slab\n{sq}\nDistance=1\n45,-0.5,0\n1\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "prism", "{}", last(&a));
        assert_eq!((i.airtight, i.face_count), (1, 10), "{i:?}");
        assert!((i.volume - 44.0).abs() < 1e-9, "{}", i.volume);
        // A curved curve is refused by name.
        typed(&mut a, "Circle\n0,30,0\n2\n");
        let c = a.scene.doc.objects.last().unwrap().id_string();
        let n = a.scene.doc.objects.len();
        typed(&mut a, &format!("Slab\n{c}\n0,33,0\n1\n"));
        assert_eq!(a.scene.doc.objects.len(), n);
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;

    /// A single-span rational Bezier of degree <= 2 at `t` (Euclidean poles, weights).
    fn bez(p: &[P3], w: &[f64], t: f64) -> P3 {
        let b: Vec<f64> = match p.len() {
            2 => vec![1.0 - t, t],
            _ => vec![(1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t],
        };
        let d: f64 = (0..p.len()).map(|i| b[i] * w[i]).sum();
        let mut s = [0.0; 3];
        for i in 0..p.len() {
            s = add(s, mul(p[i], b[i] * w[i] / d));
        }
        s
    }

    /// The swept surface IS C(u) + P(v) - P(0) for a rational path: its tensor-product
    /// poles and weights evaluate to the translated curve point everywhere.
    #[test]
    fn the_translational_sweep_is_exact_for_rational_curves() {
        let h = std::f64::consts::FRAC_PI_4;
        let w = h.cos();
        // A quarter circle of radius 2 in the XZ plane (rational), and a line along Y.
        let path = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0 * w, w, 2.0, 0.0, 2.0, 1.0],
            rational: true,
        };
        let edge = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 0.0, 3.0, 0.0, 1.0],
            rational: false,
        };
        let s = sweep_surface(&edge, &path, [0.0; 3]);
        let grid: Vec<Vec<P3>> = serde_json::from_value(s["poles"].clone()).unwrap();
        let wts: Vec<Vec<f64>> = serde_json::from_value(s["weights"].clone()).unwrap();
        let (pp, pw) = poles(&path);
        let (ep, ew) = poles(&edge);
        for &(u, v) in &[(0.3, 0.5), (0.9, 0.2), (0.5, 0.77)] {
            // Rows along u (edge), columns along v (path).
            let cols: Vec<(P3, f64)> = (0..pp.len())
                .map(|j| {
                    let col: Vec<P3> = grid.iter().map(|r| r[j]).collect();
                    let cw: Vec<f64> = wts.iter().map(|r| r[j]).collect();
                    let d: f64 = cw.iter().zip([1.0 - u, u]).map(|(a, b)| a * b).sum();
                    (bez(&col, &cw, u), d)
                })
                .collect();
            let q: Vec<P3> = cols.iter().map(|c| c.0).collect();
            let qw: Vec<f64> = cols.iter().map(|c| c.1).collect();
            let got = bez(&q, &qw, v);
            let want = add(bez(&ep, &ew, u), bez(&pp, &pw, v));
            assert!(norm(sub(got, want)) < 1e-12, "{u},{v}: {got:?} vs {want:?}");
            // And the point lies on the circle of radius 2 about (2, y, 0).
            assert!((norm(sub([got[0], 0.0, got[2]], [2.0, 0.0, 0.0])) - 2.0).abs() < 1e-12);
        }
    }
}
