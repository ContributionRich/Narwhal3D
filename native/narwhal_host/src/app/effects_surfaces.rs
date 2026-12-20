// SPDX-License-Identifier: GPL-3.0-or-later
//! Document effects of command_core's surface commands (`surface_cmds`): PlanarSrf, EdgeSrf,
//! Cap, ExtrudeSrf, ExtrudeCrvToPoint, ExtrudeCrvTapered, Sweep1 and OffsetSrf. Every result
//! is an exact geometry_core recipe replayed through OCCT (never faceted) and published as
//! ONE Undo record; anything the recipe cannot carry is refused by name and changes nothing.
use super::{exact_solid, nurbs_profile, App};
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::engine::CommandId;
use narwhal_command_core::other_commands::planarsrf_plan as psp;
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};
use narwhal_pure_core::tangent_joins::{
    is_straight_nurbs, nurbs_end_tangents, plan_polyline_points_for_extrusion, plan_tangent_splits,
    split_nurbs_for_extrusion, NurbsData, TangentJoinError, DEFAULT_TANGENT_ANGLE_TOL_RAD,
};
use serde_json::{json, Value};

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

fn curve_named<'a>(doc: &'a Document, name: &str) -> Result<&'a NurbsCurve, String> {
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Curve(c) => Ok(c),
            _ => Err(format!("{name}: not a curve")),
        },
        None => Err(format!("{name}: no longer in the document")),
    }
}

/// The exact recipe of a surface/polysurface/solid object (its operand `a`).
fn recipe_named(doc: &Document, name: &str) -> Result<Value, String> {
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Solid(crate::exact::Source::Recipe(j)) => {
                serde_json::from_str(j).map_err(|e| e.to_string())
            }
            Geometry::Solid(_) => Err(format!(
                "{name}: an exact object without a recipe is not supported in the native host yet"
            )),
            _ => Err(format!("{name}: not a surface or polysurface")),
        },
        None => Err(format!("{name}: no longer in the document")),
    }
}

fn closed(c: &NurbsCurve) -> bool {
    let p = crate::tess::sample_curve(c, 0.0);
    p.len() > 2 && {
        let d = sub(p[0], p[p.len() - 1]);
        dot(d, d).sqrt() <= 1e-9 * (1.0 + dot(p[0], p[0]).sqrt())
    }
}

/// The plane normal of a planar curve (Newell's method on exact samples), if it is planar.
pub(super) fn plane_normal(c: &NurbsCurve) -> Option<P3> {
    let p = crate::tess::sample_curve(c, 0.0);
    if p.len() < 3 {
        return None;
    }
    let mut n = [0.0; 3];
    let o = p[0];
    for w in p.windows(2) {
        let c = cross(sub(w[0], o), sub(w[1], o));
        n = [n[0] + c[0], n[1] + c[1], n[2] + c[2]];
    }
    let len = dot(n, n).sqrt();
    let size = p
        .iter()
        .map(|q| dot(sub(*q, o), sub(*q, o)).sqrt())
        .fold(0.0, f64::max);
    if len <= 1e-12 * size * size {
        // An open straight-ish curve: the chord and its bend give the plane.
        let a = sub(p[p.len() / 2], o);
        let b = sub(p[p.len() - 1], o);
        let n = cross(a, b);
        let l = dot(n, n).sqrt();
        return (l > 1e-12 * size * size).then(|| n.map(|v| v / l));
    }
    let n = n.map(|v| v / len);
    p.iter()
        .all(|q| dot(sub(*q, o), n).abs() <= 1e-7 * size.max(1.0))
        .then_some(n)
}

/// MEASURED `bridge.curve_recipe`: a profile travels BY TYPE, because the type decides
/// what OCCT builds -- a circle as `circle` (a disc extrudes to {CYLINDER:1, PLANE:2}; as a
/// B-spline it is a SURFACEOFEXTRUSION), a degree-1 curve as `polyline`, else `nurbs`.
pub(crate) fn typed_profile(c: &NurbsCurve) -> Value {
    if c.order == 2 {
        let pts: Vec<P3> = c
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        return json!({"ctype": "polyline", "points": pts});
    }
    let p = crate::tess::sample_curve(c, 0.0);
    if p.len() < 5 {
        return nurbs_profile(c);
    }
    let (a, b, q) = (p[0], p[p.len() / 3], p[2 * p.len() / 3]);
    // Circumcentre of three samples, then every sample at that radius in one plane.
    let (ab, aq) = (sub(b, a), sub(q, a));
    let w = cross(ab, aq);
    let ww = dot(w, w);
    if ww <= 0.0 {
        return nurbs_profile(c);
    }
    let t1 = cross(w, ab).map(|v| v * dot(aq, aq));
    let t2 = cross(aq, w).map(|v| v * dot(ab, ab));
    let o = [0, 1, 2].map(|k| a[k] + (t1[k] + t2[k]) / (2.0 * ww));
    let r = dot(sub(a, o), sub(a, o)).sqrt();
    let n = w.map(|v| v / ww.sqrt());
    let tol = 1e-9 * r.max(1.0);
    let round = r > 0.0
        && p.iter().all(|x| {
            (dot(sub(*x, o), sub(*x, o)).sqrt() - r).abs() <= tol && dot(sub(*x, o), n).abs() <= tol
        });
    if !round {
        return nurbs_profile(c);
    }
    if closed(c) {
        return json!({"ctype": "circle", "radius": r, "center": o, "normal": n});
    }
    // An arc (`IsArc and not IsCircle`): start angle 0 on its x axis, counter-clockwise
    // about `normal` (oriented by the samples' direction) to the end.
    let x = sub(a, o).map(|v| v / r);
    let n = if dot(cross(sub(p[1], o), sub(p[2], o)), n) < 0.0 {
        n.map(|v| -v)
    } else {
        n
    };
    let y = cross(n, x);
    let e = sub(p[p.len() - 1], o);
    let mut end = dot(e, y).atan2(dot(e, x));
    if end <= 1e-12 {
        end += std::f64::consts::TAU;
    }
    json!({"ctype": "arc", "radius": r, "center": o, "normal": n, "xaxis": x,
        "start": 0.0, "end": end})
}

/// Whether `pt` lies inside the closed polygon `poly`, both projected onto the plane `n`.
fn inside(poly: &[P3], pt: P3, n: P3) -> bool {
    let k = (0..3)
        .max_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs()))
        .unwrap_or(2);
    let (u, v) = ((k + 1) % 3, (k + 2) % 3);
    let mut c = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a[v] > pt[v]) != (b[v] > pt[v])
            && pt[u] < (b[u] - a[u]) * (pt[v] - a[v]) / (b[v] - a[v]) + a[u]
        {
            c = !c;
        }
    }
    c
}

/// MEASURED `occt.planar_regions`: a curve wholly inside another is a hole; nesting
/// depth parity alternates outer boundary / hole. Returns each face's loops (indices).
fn planar_regions(curves: &[&NurbsCurve], n: P3) -> Vec<Vec<usize>> {
    let polys: Vec<Vec<P3>> = curves
        .iter()
        .map(|c| crate::tess::sample_curve(c, 0.0))
        .collect();
    let within = |i: usize, j: usize| i != j && polys[i].iter().all(|p| inside(&polys[j], *p, n));
    let depth: Vec<usize> = (0..curves.len())
        .map(|i| (0..curves.len()).filter(|j| within(i, *j)).count())
        .collect();
    let mut faces: Vec<Vec<usize>> = Vec::new();
    for i in (0..curves.len()).filter(|i| depth[*i].is_multiple_of(2)) {
        let mut loops = vec![i];
        loops.extend((0..curves.len()).filter(|h| depth[*h] == depth[i] + 1 && within(*h, i)));
        faces.push(loops);
    }
    faces
}

impl App {
    /// Shell's face prompt is active (viewport clicks pick faces, MEASURED `ShellCmd.pick_face`).
    pub(super) fn picking_shell_faces(&self) -> bool {
        self.runner.active_name() == Some("Shell")
            && self
                .runner
                .prompt()
                .is_some_and(|p| p.starts_with("Select faces to remove"))
    }

    /// The exact solid face under the cursor: the solid's name and the face's 1-based id
    /// (the nearest face hit by the pick ray, in front of everything else).
    pub(super) fn face_at(&self, x: f64, y: f64) -> Option<(String, u32)> {
        let cam = self.view_camera(x, y)?;
        let m = cam.view_projection();
        let clip = |p: P3| -> Option<(f64, f64, f64)> {
            let row = |r: usize| (0..3).map(|k| m[r * 4 + k] * p[k]).sum::<f64>() + m[r * 4 + 3];
            let w = row(3);
            let (sx, sy) = crate::snap::project(cam, p)?;
            (w > 1e-12).then(|| (sx, sy, row(2) / w))
        };
        let mut best: Option<(f64, String, u32)> = None;
        for o in &self.scene.doc.objects {
            if !matches!(o.geometry, Geometry::Solid(_)) {
                continue;
            }
            let Some(d) = self.scene.exact.get(&o.id) else {
                continue;
            };
            for (k, f) in d.faces.iter().enumerate() {
                for t in &f.triangles {
                    let Some([a, b, c]) = t
                        .iter()
                        .map(|i| clip(f.vertices[*i as usize]))
                        .collect::<Option<Vec<_>>>()
                        .and_then(|v| <[_; 3]>::try_from(v).ok())
                    else {
                        continue;
                    };
                    let area = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1);
                    if area.abs() < 1e-12 {
                        continue;
                    }
                    let w1 = ((b.0 - x) * (c.1 - y) - (c.0 - x) * (b.1 - y)) / area;
                    let w2 = ((c.0 - x) * (a.1 - y) - (a.0 - x) * (c.1 - y)) / area;
                    let w3 = 1.0 - w1 - w2;
                    if w1 < 0.0 || w2 < 0.0 || w3 < 0.0 {
                        continue;
                    }
                    let z = w1 * a.2 + w2 * b.2 + w3 * c.2;
                    if best.as_ref().is_none_or(|b| z < b.0) {
                        best = Some((z, o.id_string(), k as u32 + 1));
                    }
                }
            }
        }
        best.map(|b| (b.1, b.2))
    }

    pub(super) fn surface_effect(&mut self, r: SurfaceRequest) -> Result<(String, bool), String> {
        if matches!(r.command, CommandId::MoveFace | CommandId::MoveEdge) {
            return self.move_part_effect(r);
        }
        let doc = &self.scene.doc;
        let mut remove: Vec<String> = Vec::new();
        let mut self_remove: Vec<String> = Vec::new();
        let mut extra: Option<String> = None;
        let mut through: Option<f64> = None;
        let made: Vec<Geometry> = match r.command {
            CommandId::PlanarSrf => {
                let rows: Vec<u8> = r
                    .names
                    .iter()
                    .map(|n| match curve_named(doc, n) {
                        Ok(c) => {
                            psp::PLANARSRF_CURVE | if closed(c) { psp::PLANARSRF_CLOSED } else { 0 }
                        }
                        Err(_) => 0,
                    })
                    .collect();
                let build = match psp::decide(psp::PLANARSRF_PLAN, &rows, &[], 0)? {
                    psp::PlanarSrfDecision::Build { rows } => rows,
                    psp::PlanarSrfDecision::Done { message } => return Err(message),
                };
                let curves: Vec<&NurbsCurve> = r
                    .names
                    .iter()
                    .zip(&build)
                    .filter(|(_, b)| **b)
                    .map(|(n, _)| curve_named(doc, n))
                    .collect::<Result<_, _>>()?;
                let n = curves
                    .first()
                    .and_then(|c| plane_normal(c))
                    .ok_or("PlanarSrf: PlanarSrf needs PLANAR curves")?;
                let o = crate::tess::sample_curve(curves[0], 0.0)[0];
                for c in &curves {
                    let cn = plane_normal(c).ok_or("PlanarSrf: PlanarSrf needs PLANAR curves")?;
                    let off = crate::tess::sample_curve(c, 0.0)
                        .iter()
                        .map(|q| dot(sub(*q, o), n).abs())
                        .fold(0.0, f64::max);
                    if cross(cn, n).iter().any(|v| v.abs() > 1e-7) || off > 1e-7 {
                        return Err("PlanarSrf: the curves are not all in the same plane".into());
                    }
                }
                let faces = planar_regions(&curves, n);
                let made = faces
                    .iter()
                    .map(|f| {
                        let loops: Vec<Value> = f
                            .iter()
                            .map(|i| json!([typed_profile(curves[*i])]))
                            .collect();
                        exact_solid("PlanarSrf", json!({"kind": "planar_face", "loops": loops}))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let names: Vec<&str> = r.names.iter().map(String::as_str).collect();
                if let psp::PlanarSrfDecision::Done { message } =
                    psp::decide(psp::PLANARSRF_RESULT, &rows, &names, made.len())?
                {
                    extra = (!message.is_empty()).then_some(message);
                }
                made
            }
            CommandId::EdgeSrf => {
                let mut curves: Vec<Value> = r
                    .names
                    .iter()
                    .map(|n| curve_named(doc, n).map(typed_profile))
                    .collect::<Result<_, _>>()?;
                if curves.len() == 2 {
                    // MEASURED `bridge.make_edge_srf`: two curves are closed with straight
                    // segments between their ends.
                    let ends = |n: &str| -> Result<(P3, P3), String> {
                        let p = crate::tess::sample_curve(curve_named(doc, n)?, 0.0);
                        Ok((p[0], p[p.len() - 1]))
                    };
                    let (a0, a1) = ends(&r.names[0])?;
                    let (b0, b1) = ends(&r.names[1])?;
                    curves = vec![
                        curves[0].clone(),
                        json!({"ctype": "line", "a": a1, "b": b1}),
                        curves[1].clone(),
                        json!({"ctype": "line", "a": b0, "b": a0}),
                    ];
                }
                vec![exact_solid(
                    "EdgeSrf",
                    json!({"kind": "edge_surface", "curves": curves}),
                )?]
            }
            CommandId::DupEdge | CommandId::DupBorder => {
                // MEASURED `_selected_surface_edges`: the selection in sorted name order, the
                // EXACT edges of each solid (curves and points have none), DupBorder keeping
                // only the closed ones.
                if r.corners == "Input" {
                    return Err(format!(
                        "{}: OutputLayer=Input is not implemented in the native host yet",
                        if r.command == CommandId::DupEdge {
                            "DupEdge"
                        } else {
                            "DupBorder"
                        }
                    ));
                }
                let mut names = r.names.clone();
                names.sort();
                names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                let mut curves = Vec::new();
                for n in &names {
                    let Some(Geometry::Solid(src)) = doc
                        .objects
                        .iter()
                        .find(|o| o.id_string() == *n)
                        .map(|o| &o.geometry)
                    else {
                        continue;
                    };
                    for c in crate::exact::edge_curves(src)? {
                        if r.command == CommandId::DupBorder && !closed(&c) {
                            continue;
                        }
                        curves.push(Geometry::Curve(c));
                    }
                }
                if curves.is_empty() {
                    return Err(if r.command == CommandId::DupEdge {
                        "DupEdge: select a surface or polysurface first (a curve or point has \
                         no edges to duplicate)"
                    } else {
                        "DupBorder: the selected surfaces have no closed boundary (a box's \
                         edges are all open lines)"
                    }
                    .into());
                }
                let n = curves.len();
                self.history.replace(
                    &mut self.scene.doc,
                    &[],
                    curves,
                    crate::edit::DEFAULT_COLOR,
                )?;
                return Ok((n.to_string(), true));
            }
            CommandId::SrfPt => {
                // MEASURED `bridge.make_srf_pt`: the same native corner checks and messages;
                // three corners are the exact planar triangle, four the exact bilinear patch
                // (a Straight loft between the edges 1->2 and 4->3 is that degree-1 x 1 surface).
                let c = &r.picks;
                let fail = |m: String| format!("SrfPt: {m}. Nothing was created.");
                match narwhal_pure_core::surface::corner_problem(c, 1e-9) {
                    (1, _) => {
                        return Err(fail(format!(
                            "SrfPt needs 3 or 4 corner points (got {})",
                            c.len()
                        )))
                    }
                    (2, [i, j]) => return Err(fail(format!("corners {i} and {j} coincide"))),
                    (3, _) => return Err(fail("the first three corners are in a line".into())),
                    _ => {}
                }
                let recipe = if c.len() == 3 {
                    json!({"kind": "planar_face", "loops": [[{"ctype": "polyline",
                        "points": [c[0], c[1], c[2], c[0]]}]]})
                } else {
                    json!({"kind": "loft", "style": "Straight", "cap": false, "curves": [
                        {"ctype": "line", "a": c[0], "b": c[1]},
                        {"ctype": "line", "a": c[3], "b": c[2]}]})
                };
                vec![exact_solid("SrfPt", recipe)?]
            }
            CommandId::Cap => {
                // MEASURED `bridge.cap_planar_holes_occt`: geometry_core's exact `cap` closure,
                // replayed in the supervised worker (`crate::supervised`), never in the host.
                let mut out = Vec::new();
                for n in &r.names {
                    let a = recipe_named(doc, n)?;
                    out.push(exact_solid("Cap", cap_tree(&a)?)?);
                    remove.push(n.clone());
                }
                out
            }
            CommandId::ExtrudeSrf => {
                let mut out = Vec::new();
                for n in &r.names {
                    let a = recipe_named(doc, n)?;
                    let normal = face_normal(&a).ok_or_else(|| {
                        format!("ExtrudeSrf: {n}: only a planar surface can be extruded in the native host yet")
                    })?;
                    let d = narwhal_pure_core::extrude_plan::default_direction(
                        Some(normal),
                        r.cplane_z,
                    )
                    .map_err(|_| "ExtrudeSrf: the extrusion direction is not finite")?;
                    let dir = d.map(|v| v * r.distance);
                    let (both, solid, split_at_tangents) = (
                        r.flag(sc::SURFACE_BOTH_SIDES),
                        r.flag(sc::SURFACE_SOLID),
                        r.flag(sc::SURFACE_SPLIT_AT_TANGENTS),
                    );
                    let recipe = extrude_srf_recipe(&a, dir, both, solid, split_at_tangents)?;
                    out.push(exact_solid("ExtrudeSrf", recipe)?);
                }
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    remove = r.names.clone();
                }
                out
            }
            CommandId::ExtrudeCrvToPoint => {
                let profile = curve_named(doc, &r.names[0]).map(typed_profile)?;
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    remove = r.names.clone();
                }
                vec![exact_solid(
                    "ExtrudeCrvToPoint",
                    json!({"kind": "extrude_to_point", "profile": profile, "apex": r.point,
                        "solid": r.flag(sc::SURFACE_SOLID)}),
                )?]
            }
            CommandId::ExtrudeCrvTapered => {
                // MEASURED `ExtrudeCrvTaperedCmd`: `bridge.extrude_curve(.., draft_deg=..)`'s
                // `extrusion` recipe with draft/corners/flip (replayed supervised).
                let mut out = Vec::new();
                for n in &r.names {
                    let c = curve_named(doc, n)?;
                    let d = narwhal_pure_core::extrude_plan::default_direction(
                        plane_normal(c),
                        r.cplane_z,
                    )
                    .map_err(|_| "ExtrudeCrvTapered: the extrusion direction is not finite")?;
                    out.push(exact_solid(
                        "ExtrudeCrvTapered",
                        json!({"kind": "extrusion", "profile": typed_profile(c),
                            "dir": d.map(|v| v * r.distance), "both": false,
                            "solid": r.flag(sc::SURFACE_SOLID), "draft": r.draft_deg,
                            "corners": r.corners, "flip": r.flag(sc::SURFACE_FLIP_ANGLE)}),
                    )?);
                }
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    remove = r.names.clone();
                }
                out
            }
            CommandId::Sweep2 => {
                // Q7-fix: RefitRails refits to the DOCUMENT's absolute tolerance (the
                // Units dialog's field), not a hard-coded constant.
                let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
                vec![super::effects_sweeps::sweep2(doc, &r, tol)?]
            }
            CommandId::Sweep1 if r.sections.len() > 1 => {
                vec![super::effects_sweeps::sweep1_freeform(doc, &r)?]
            }
            CommandId::Sweep1 => {
                let rail = curve_named(doc, &r.names[0]).map(typed_profile)?;
                let section = curve_named(doc, &r.sections[0]).map(typed_profile)?;
                vec![exact_solid(
                    "Sweep1",
                    json!({"kind": "sweep1", "rail": rail, "section": section}),
                )?]
            }
            CommandId::OffsetSrf => {
                // MEASURED `OffsetSrfCmd.execute`: a single surface offsets by
                // `thick_surface` (Solid=Yes) or alone (Solid=No), BothSides at +d and -d
                // (pure_core `offset_srf_distances`; two solids are united); a polysurface
                // offsets as one `offset` shape and refuses BothSides.
                let mut out = Vec::new();
                for n in &r.names {
                    let a = recipe_named(doc, n)?;
                    let bytes = crate::exact::replay(&a.to_string())?;
                    let single = face_count(&a)? == 1;
                    let mut distance = r.distance;
                    if let (true, Some(p)) = (r.flag(sc::SURFACE_THROUGH_POINT), r.point) {
                        if !single {
                            return Err(format!(
                                "OffsetSrf: ThroughPoint needs a single surface; {n:?} is not one"
                            ));
                        }
                        distance = through_distance(&bytes, p)?;
                        through = Some(distance);
                    }
                    if !single {
                        if r.flag(sc::SURFACE_BOTH_SIDES) {
                            return Err("OffsetSrf: BothSides on POLYSURFACES is not implemented \
                                        yet -- a single surface is"
                                .into());
                        }
                        out.push(exact_solid(
                            "OffsetSrf",
                            json!({"kind": "offset", "a": a, "distance": distance,
                                "solid": r.flag(sc::SURFACE_SOLID)}),
                        )?);
                        continue;
                    }
                    let (count, ds) = narwhal_pure_core::offset_shell::offset_srf_distances(
                        distance,
                        r.flag(sc::SURFACE_BOTH_SIDES),
                        crate::commands::DOCUMENT_TOLERANCE,
                    )
                    .map_err(|e| {
                        use narwhal_pure_core::offset_shell::OffsetSrfPlanError as E;
                        format!(
                            "OffsetSrf: {}",
                            match e {
                                E::ZeroDistance => "the offset distance must not be zero",
                                E::InvalidInput => "invalid offset distance or tolerance",
                            }
                        )
                    })?;
                    let ds = &ds[..count];
                    if r.flag(sc::SURFACE_SOLID) {
                        let solids: Vec<Value> = ds
                            .iter()
                            .map(|d| json!({"kind": "thick_surface", "a": a, "distance": d}))
                            .collect();
                        let recipe = match solids.as_slice() {
                            [one] => one.clone(),
                            [s1, s2] => json!({"kind": "boolean", "op": "UNION", "a": s1, "b": s2}),
                            _ => unreachable!("one or two distances"),
                        };
                        out.push(exact_solid("OffsetSrf", recipe)?);
                    } else {
                        // OURS: the exact OCCT offset face, where Python fits a NURBS
                        // approximation (`offset.surface_offset`, exact only for planes).
                        for d in ds {
                            out.push(exact_solid(
                                "OffsetSrf",
                                json!({"kind": "offset", "a": a, "distance": d, "solid": false}),
                            )?);
                        }
                    }
                }
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    remove = r.names.clone();
                }
                out
            }
            CommandId::Shell if r.flag(sc::SURFACE_EDIT_THICKNESS) => {
                // MATCH ShellCmd.execute: the durable recipe is the history. DeleteInput
                // only applies to creation; preserve the shell's identity and attributes.
                let n = &r.names[0];
                let mut recipe = recipe_named(doc, n)?;
                let faces = serde_json::from_value::<Vec<i64>>(recipe["remove"].clone())
                    .unwrap_or_default();
                let (remove, thickness) = narwhal_pure_core::offset_shell::validate_shell_edit(
                    recipe["kind"] == "shell",
                    recipe["a"].is_object(),
                    &faces,
                    recipe["thickness"].as_f64().unwrap_or_default(),
                    r.distance,
                )
                .map_err(|_| format!("Shell: {n} has no shell history or the recipe is invalid"))?;
                recipe["remove"] = json!(remove);
                recipe["thickness"] = json!(thickness);
                let json = recipe.to_string();
                let master = crate::exact::replay(&json)?;
                #[cfg(not(feature = "exact"))]
                let _ = master;
                #[cfg(feature = "exact")]
                {
                    let info = inspect_brep(&master)?;
                    if info.valid != 1 || info.airtight != 1 {
                        return Err("Shell: not a closed solid -- try a thinner wall".into());
                    }
                }
                let made = Geometry::Solid(crate::exact::Source::Recipe(json));
                self.history
                    .modify(&mut self.scene.doc, &r.names, |geometry| {
                        *geometry = made.clone();
                        Ok(())
                    })?;
                return Ok((n.clone(), true));
            }
            CommandId::Shell => {
                // MEASURED `bridge.shell_occt`: the picked faces (1-based topology ids) and
                // the faces nearest the picked points are removed; recipe `shell`.
                let n = &r.names[0];
                let a = recipe_named(doc, n)?;
                let o = doc
                    .objects
                    .iter()
                    .find(|o| &o.id_string() == n)
                    .ok_or("gone")?;
                let Geometry::Solid(source) = &o.geometry else {
                    return Err(format!("Shell: {n} is not an exact solid"));
                };
                let fresh;
                let display = match self.scene.exact.get(&o.id) {
                    Some(d) => d,
                    None => {
                        fresh = crate::exact::tessellate(n, source, 0.01)?;
                        &fresh
                    }
                };
                let count = display.faces.len() as u32;
                if let Some(bad) = r.faces.iter().find(|f| !(1..=count).contains(*f)) {
                    return Err(format!("Shell: face {bad} is not a face of the solid"));
                }
                let mut remove: Vec<u32> = r.faces.clone();
                for p in &r.picks {
                    remove.push(
                        nearest_face(display, *p).ok_or("Shell: no face is near that point")?,
                    );
                }
                remove.sort_unstable();
                remove.dedup();
                if remove.len() as u32 >= count {
                    return Err("Shell: leave at least one face unselected".into());
                }
                let made = exact_solid(
                    "Shell",
                    json!({"kind": "shell", "a": a, "remove": remove, "thickness": r.distance}),
                )?;
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    self_remove.push(n.clone());
                }
                vec![made]
            }
            other => return Err(format!("{other:?}: not implemented in the native host yet")),
        };
        let color = doc
            .objects
            .iter()
            .find(|o| r.names.first() == Some(&o.id_string()))
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        remove.extend(self_remove);
        let names = self
            .history
            .replace(&mut self.scene.doc, &remove, made, color)?;
        if let Some(m) = extra {
            self.hud.cmd.message(m);
        }
        let text = names.join(", ");
        Ok(match through {
            // command_core's OffsetSrf ThroughPoint message reads the computed distance.
            Some(d) => (format!("{text}\n{d}"), true),
            None => (text, true),
        })
    }
}

/// MEASURED `cap_worker._worker` mode `create`: the version-1 Cap tree
/// `{kind: cap, version: 1, a, tolerance, source, result}` whose `source` and `result` are
/// `native_master` snapshots of the operand and the capped shape (geometry_core verifies
/// that binding on every replay). Both are built in the supervised worker.
fn cap_tree(a: &Value) -> Result<Value, String> {
    let tolerance = crate::commands::DOCUMENT_TOLERANCE;
    let source = crate::exact::replay(&a.to_string())?;
    let result =
        crate::exact::replay(&json!({"kind": "cap", "a": a, "tolerance": tolerance}).to_string())?;
    let tree = json!({"kind": "cap", "version": 1, "a": a, "tolerance": tolerance,
        "source": native_master(&source)?, "result": native_master(&result)?});
    // The bound tree must replay (geometry_core checks source/snapshot/result).
    crate::exact::replay(&tree.to_string())?;
    Ok(tree)
}

/// MEASURED `occt_backend.native_master_recipe`: `{kind: native_master, encoding: "OCCT
/// BinTools", wrapper_type: <the shape's TopoDS class>, data: <base64>}`.
fn native_master(bytes: &[u8]) -> Result<Value, String> {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let node = |w: &str| {
        json!({"kind": "native_master", "encoding": "OCCT BinTools", "wrapper_type": w,
            "data": data})
    };
    let wrapper = [
        "TopoDS_Solid",
        "TopoDS_Shell",
        "TopoDS_Compound",
        "TopoDS_CompSolid",
        "TopoDS_Face",
    ]
    .into_iter()
    .find(|w| crate::exact::replay_flags(&node(w).to_string(), 0).is_ok())
    .ok_or("Cap: the exact result is not a solid, shell or compound")?;
    Ok(node(wrapper))
}

/// The number of faces of an exact recipe (OCCT topology).
fn face_count(a: &Value) -> Result<usize, String> {
    Ok(
        crate::exact::tessellate("count", &crate::exact::Source::Recipe(a.to_string()), 1.0)?
            .faces
            .len(),
    )
}

/// MEASURED `OffsetSrfCmd._through_distance`: the point's signed distance along the
/// surface normal at the exact closest point (geometry_core `nearest_face_v1` mode 2, the
/// `closest_point_and_normal_on_shape` query), signed by pure_core `through_point_distance`.
fn through_distance(bytes: &[u8], p: P3) -> Result<f64, String> {
    #[cfg(feature = "exact")]
    {
        extern "C" {
            fn narwhal_geometry_core_nearest_face_v1(
                data: *const u8,
                length: usize,
                mode: u32,
                point: *const f64,
                out: *mut f64,
            ) -> i64;
        }
        let mut out = [0f64; 13];
        let found = unsafe {
            narwhal_geometry_core_nearest_face_v1(
                bytes.as_ptr(),
                bytes.len(),
                2,
                p.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        if found != 1 {
            return Err("OffsetSrf: the surface has no face near that point".into());
        }
        narwhal_pure_core::offset_shell::through_point_distance(
            p,
            [out[1], out[2], out[3]],
            [out[4], out[5], out[6]],
            crate::commands::DOCUMENT_TOLERANCE,
        )
        .map_err(|e| {
            use narwhal_pure_core::offset_shell::ThroughPointError as E;
            // MEASURED `native_offset_shell.through_point_distance` messages.
            format!(
                "OffsetSrf: {}",
                match e {
                    E::ZeroDistance => "the point lies on the surface, so the offset would be zero",
                    E::DegenerateNormal => "the surface normal at the closest point is degenerate",
                    E::InvalidInput => "invalid through-point coordinates or tolerance",
                }
            )
        })
    }
    #[cfg(not(feature = "exact"))]
    {
        let _ = (bytes, p);
        Err("OffsetSrf: ThroughPoint needs the exact (OCCT) build".into())
    }
}

/// The 1-based id of the display face nearest `p` (display face order is the topology
/// order, MEASURED for edges in `App::edge_at`). Only resolves the pick; the geometry built
/// is the exact recipe.
fn nearest_face(d: &crate::exact::Display, p: P3) -> Option<u32> {
    let mut best: Option<(f64, u32)> = None;
    for (k, f) in d.faces.iter().enumerate() {
        for t in &f.triangles {
            let q = closest_on_triangle(p, t.map(|i| f.vertices[i as usize]));
            let dd = dot(sub(q, p), sub(q, p));
            if best.is_none_or(|b| dd < b.0) {
                best = Some((dd, k as u32 + 1));
            }
        }
    }
    best.map(|b| b.1)
}

/// Ericson, Real-Time Collision Detection 5.1.5.
fn closest_on_triangle(p: P3, [a, b, c]: [P3; 3]) -> P3 {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let at = |u: f64, v: f64| [0, 1, 2].map(|k| a[k] + ab[k] * u + ac[k] * v);
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return at(d1 / (d1 - d3), 0.0);
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return at(0.0, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0, 1, 2].map(|k| b[k] + (c[k] - b[k]) * w);
    }
    let den = 1.0 / (va + vb + vc);
    at(vb * den, vc * den)
}

/// The normal of a `planar_face` recipe's outer loop (the surfaces PlanarSrf/Plane make).
fn face_normal(a: &Value) -> Option<P3> {
    if a.get("kind")?.as_str()? != "planar_face" {
        return None;
    }
    let outer = a.get("loops")?.as_array()?.first()?.as_array()?;
    let first = outer.first()?;
    if outer.len() == 1 && first.get("ctype").and_then(Value::as_str) == Some("circle") {
        let n: P3 = serde_json::from_value(first.get("normal")?.clone()).ok()?;
        let l = dot(n, n).sqrt();
        return (l > 0.0).then(|| n.map(|v| v / l));
    }
    let mut pts: Vec<P3> = Vec::new();
    let mut collect_seg = |seg: &Value| -> Option<()> {
        match seg.get("ctype")?.as_str()? {
            "line" => {
                let a: P3 = serde_json::from_value(seg.get("a")?.clone()).ok()?;
                let b: P3 = serde_json::from_value(seg.get("b")?.clone()).ok()?;
                pts.push(a);
                pts.push(b);
            }
            "polyline" => {
                let p: Vec<P3> = serde_json::from_value(seg.get("points")?.clone()).ok()?;
                pts.extend(p);
            }
            "nurbs" => {
                let p: Vec<P3> = serde_json::from_value(seg.get("poles")?.clone()).ok()?;
                pts.extend(p);
            }
            "arc" => {
                let data = arc_value_to_nurbs_data(seg)?;
                for h in data.cvs.chunks_exact(4) {
                    if let [hx, hy, hz, w] = *h {
                        if w > 0.0 {
                            pts.push([hx / w, hy / w, hz / w]);
                        }
                    }
                }
            }
            _ => return None,
        }
        Some(())
    };
    for item in outer {
        if item.get("ctype").and_then(Value::as_str) == Some("polycurve") {
            for seg in item.get("segments")?.as_array()? {
                collect_seg(seg)?;
            }
        } else {
            collect_seg(item)?;
        }
    }
    let o = *pts.first()?;
    let mut n = [0.0; 3];
    for w in pts.windows(2) {
        let c = cross(sub(w[0], o), sub(w[1], o));
        n = [n[0] + c[0], n[1] + c[1], n[2] + c[2]];
    }
    let l = dot(n, n).sqrt();
    (l > 1e-12).then(|| n.map(|v| v / l))
}

#[cfg(feature = "exact")]
/// geometry_core's ABI-1 inspection record (`NarwhalBrepInspectionV1`).
#[repr(C)]
#[derive(Default, Debug)]
struct Inspection {
    struct_size: u32,
    abi_version: u32,
    valid: u32,
    airtight: u32,
    face_count: u64,
    edge_count: u64,
    vertex_count: u64,
    volume: f64,
    kinds: [u64; 11],
}
#[cfg(feature = "exact")]
extern "C" {
    fn narwhal_geometry_core_inspect_brep(p: *const u8, n: usize, out: *mut Inspection) -> i32;
}

#[cfg(feature = "exact")]
fn inspect_brep(bytes: &[u8]) -> Result<Inspection, String> {
    let mut i = Inspection {
        struct_size: std::mem::size_of::<Inspection>() as u32,
        abi_version: 1,
        ..Default::default()
    };
    let status = unsafe { narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut i) };
    if status != 0 {
        return Err(format!("Shell: BRep inspection failed ({status})"));
    }
    Ok(i)
}

fn nurbs_has_join_knots(curve: &NurbsCurve) -> bool {
    let degree = curve.order.saturating_sub(1);
    let count = curve.cvs.len() / 4;
    if degree == 0 || count < curve.order || curve.knots.len() != count + curve.order - 2 {
        return false;
    }
    let min_mult = degree.saturating_sub(1).max(1);
    let Some(t_min) = curve.knots.get(degree - 1).copied() else {
        return false;
    };
    let Some(t_max) = curve.knots.get(count - 1).copied() else {
        return false;
    };
    let Some(interior) = curve.knots.get(curve.order - 1..count - 1) else {
        return false;
    };
    let mut i = 0;
    while i < interior.len() {
        let Some(&u) = interior.get(i) else {
            break;
        };
        let mut mult = 1_usize;
        while let Some(&next) = interior.get(i + mult) {
            if (next - u).abs() <= 1e-12 {
                mult += 1;
            } else {
                break;
            }
        }
        if mult >= min_mult && u > t_min + 1e-12 && u < t_max - 1e-12 {
            return true;
        }
        i += mult;
    }
    false
}

fn tangent_join_error_message(err: TangentJoinError) -> &'static str {
    match err {
        TangentJoinError::InvalidAngleTolerance => {
            "SplitAtTangents: invalid tangent angle tolerance"
        }
        TangentJoinError::InvalidCurve => {
            "SplitAtTangents: curve data is invalid and cannot be split"
        }
        TangentJoinError::SegmentRebuildFailed => {
            "SplitAtTangents: curve segment could not be rebuilt cleanly"
        }
    }
}

fn nurbs_data_to_profile(data: &NurbsData, split_at_tangents: bool) -> Result<Value, String> {
    if data.order == 2 && !data.rational && data.cvs.len() >= 8 {
        let pts: Vec<P3> = data
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0], h[1], h[2]])
            .collect();
        let pts = plan_polyline_points_for_extrusion(
            &pts,
            DEFAULT_TANGENT_ANGLE_TOL_RAD,
            split_at_tangents,
        )
        .map_err(|e| tangent_join_error_message(e).to_string())?;
        return Ok(json!({"ctype": "polyline", "points": pts}));
    }
    if let Some((a, b)) = is_straight_nurbs(data, 1e-9) {
        return Ok(json!({"ctype": "polyline", "points": [a, b]}));
    }
    let curve = NurbsCurve {
        order: data.order,
        knots: data.knots.clone(),
        cvs: data.cvs.clone(),
        rational: data.rational,
    };
    let mut profile = typed_profile(&curve);
    if profile.get("ctype").and_then(Value::as_str) == Some("nurbs")
        && (split_at_tangents || nurbs_has_join_knots(&curve))
    {
        profile["extrusion_kinks"] = json!(if split_at_tangents { 2 } else { 1 });
    }
    Ok(profile)
}

/// Split an exact curve for `ExtrudeCrv` / `ExtrudeSrf` when `SplitAtTangents=Yes`,
/// keeping the `origin/main` default profile topologically unchanged when `false`.
pub(super) fn split_curve_for_extrusion(
    c: &NurbsCurve,
    join_params: Option<&[f64]>,
    split_at_tangents: bool,
) -> Result<Value, String> {
    if !split_at_tangents {
        return Ok(crate::app::extrusion_profile(c));
    }
    let rational = c.cvs.chunks_exact(4).any(|h| (h[3] - 1.0).abs() > 0.0);
    if c.order == 2 && !rational && c.cvs.len() >= 8 && join_params.is_none() {
        let pts: Vec<P3> = c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
        let pts = plan_polyline_points_for_extrusion(&pts, DEFAULT_TANGENT_ANGLE_TOL_RAD, true)
            .map_err(|e| tangent_join_error_message(e).to_string())?;
        return Ok(json!({"ctype": "polyline", "points": pts}));
    }
    if join_params.is_none() {
        let base = typed_profile(c);
        if matches!(
            base.get("ctype").and_then(Value::as_str),
            Some("circle" | "arc")
        ) {
            return Ok(base);
        }
    }
    let pieces = split_nurbs_for_extrusion(
        c.order,
        c.rational,
        &c.knots,
        &c.cvs,
        join_params,
        DEFAULT_TANGENT_ANGLE_TOL_RAD,
        true,
    )
    .map_err(|e| tangent_join_error_message(e).to_string())?;
    let mut segments: Vec<Value> = pieces
        .iter()
        .map(|p| nurbs_data_to_profile(p, true))
        .collect::<Result<_, _>>()?;
    if segments.len() == 1 {
        return segments
            .pop()
            .ok_or_else(|| "SplitAtTangents: empty extrusion profile".to_string());
    }
    Ok(json!({"ctype": "polycurve", "segments": segments}))
}

fn arc_value_to_nurbs_data(v: &Value) -> Option<NurbsData> {
    let c: P3 = serde_json::from_value(v.get("center")?.clone()).ok()?;
    let n: P3 = serde_json::from_value(v.get("normal")?.clone()).ok()?;
    let x: P3 = serde_json::from_value(v.get("xaxis")?.clone()).ok()?;
    let r = v.get("radius")?.as_f64()?;
    let start = v.get("start")?.as_f64()?;
    let end = v.get("end")?.as_f64()?;
    if !r.is_finite()
        || r <= 0.0
        || !start.is_finite()
        || !end.is_finite()
        || start == end
        || (end - start).abs() > std::f64::consts::TAU + 1e-9
        || !c.iter().chain(&n).chain(&x).all(|v| v.is_finite())
        || dot(n, n) <= 1e-18
        || dot(x, x) <= 1e-18
    {
        return None;
    }
    let y = cross(n, x);
    let span = end - start;
    let segs = (span.abs() / std::f64::consts::FRAC_PI_2)
        .ceil()
        .clamp(1.0, 4.0) as usize;
    let d_theta = span / segs as f64;
    let w_mid = (0.5 * d_theta).cos();
    if w_mid <= 1e-9 {
        return None;
    }
    let pt = |ang: f64| -> P3 {
        let (ca, sa) = (ang.cos(), ang.sin());
        [0, 1, 2].map(|k| c[k] + r * (ca * x[k] + sa * y[k]))
    };
    let mut cvs = Vec::with_capacity((2 * segs + 1) * 4);
    let p0 = pt(start);
    cvs.extend_from_slice(&[p0[0], p0[1], p0[2], 1.0]);
    let mut knots = Vec::with_capacity(2 * segs + 2);
    knots.push(0.0);
    knots.push(0.0);
    for i in 0..segs {
        let a0 = start + i as f64 * d_theta;
        let a1 = a0 + d_theta;
        let amid = 0.5 * (a0 + a1);
        let (cm, sm) = (amid.cos(), amid.sin());
        let p_mid = [0, 1, 2].map(|k| c[k] + (r / w_mid) * (cm * x[k] + sm * y[k]));
        cvs.extend_from_slice(&[p_mid[0] * w_mid, p_mid[1] * w_mid, p_mid[2] * w_mid, w_mid]);
        let p_end = pt(a1);
        cvs.extend_from_slice(&[p_end[0], p_end[1], p_end[2], 1.0]);
        let u_end = (i + 1) as f64;
        knots.push(u_end);
        knots.push(u_end);
    }
    Some(NurbsData {
        order: 3,
        rational: true,
        knots,
        cvs,
    })
}

fn profile_value_to_nurbs_data(v: &Value) -> Option<NurbsData> {
    match v.get("ctype")?.as_str()? {
        "line" => {
            let a: P3 = serde_json::from_value(v.get("a")?.clone()).ok()?;
            let b: P3 = serde_json::from_value(v.get("b")?.clone()).ok()?;
            Some(NurbsData {
                order: 2,
                rational: false,
                knots: vec![0.0, 1.0],
                cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            })
        }
        "polyline" => {
            let pts: Vec<P3> = serde_json::from_value(v.get("points")?.clone()).ok()?;
            if pts.len() < 2 {
                return None;
            }
            let knots: Vec<f64> = (0..pts.len()).map(|i| i as f64).collect();
            let cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
            Some(NurbsData {
                order: 2,
                rational: false,
                knots,
                cvs,
            })
        }
        "arc" => arc_value_to_nurbs_data(v),
        "nurbs" => {
            let degree = v.get("degree")?.as_u64()? as usize;
            let order = degree + 1;
            let poles: Vec<P3> = serde_json::from_value(v.get("poles")?.clone()).ok()?;
            let knots: Vec<f64> = serde_json::from_value(v.get("knots")?.clone()).ok()?;
            let weights: Vec<f64> = match v.get("weights") {
                Some(w) if !w.is_null() => serde_json::from_value(w.clone()).ok()?,
                _ => vec![1.0; poles.len()],
            };
            if poles.len() != weights.len() || poles.len() < order {
                return None;
            }
            let rational = weights.iter().any(|&w| (w - 1.0).abs() > 1e-15);
            let mut cvs = Vec::with_capacity(poles.len() * 4);
            for (p, &w) in poles.iter().zip(&weights) {
                cvs.extend_from_slice(&[p[0] * w, p[1] * w, p[2] * w, w]);
            }
            Some(NurbsData {
                order,
                rational,
                knots,
                cvs,
            })
        }
        _ => None,
    }
}

fn segment_endpoints_and_tangents(v: &Value) -> Option<(P3, P3, P3, P3)> {
    let data = profile_value_to_nurbs_data(v)?;
    let (t0, t1) = nurbs_end_tangents(&data)?;
    let [p0x, p0y, p0z, p0w] = *data.cvs.get(0..4)? else {
        return None;
    };
    let n = data.cvs.len();
    let [p1x, p1y, p1z, p1w] = *data.cvs.get(n.checked_sub(4)?..n)? else {
        return None;
    };
    if p0w <= 0.0 || p1w <= 0.0 {
        return None;
    }
    Some((
        [p0x / p0w, p0y / p0w, p0z / p0w],
        [p1x / p1w, p1y / p1w, p1z / p1w],
        t0,
        t1,
    ))
}

fn split_recipe_profile(profile: &Value, split_at_tangents: bool) -> Result<Value, String> {
    if !split_at_tangents {
        return Ok(profile.clone());
    }
    let Some(ctype) = profile.get("ctype").and_then(Value::as_str) else {
        return Err("SplitAtTangents: profile segment is missing 'ctype'".into());
    };
    match ctype {
        "circle" => {
            let valid = profile
                .get("radius")
                .and_then(Value::as_f64)
                .is_some_and(|r| r.is_finite() && r > 0.0)
                && profile
                    .get("center")
                    .and_then(|v| serde_json::from_value::<P3>(v.clone()).ok())
                    .is_some_and(|p| p.iter().all(|c| c.is_finite()))
                && profile
                    .get("normal")
                    .and_then(|v| serde_json::from_value::<P3>(v.clone()).ok())
                    .is_some_and(|n| n.iter().all(|c| c.is_finite()) && dot(n, n) > 1e-18);
            if !valid {
                return Err("SplitAtTangents: circle profile segment cannot be rebuilt".into());
            }
            Ok(profile.clone())
        }
        "arc" => {
            arc_value_to_nurbs_data(profile).ok_or_else(|| {
                "SplitAtTangents: arc profile segment cannot be rebuilt".to_string()
            })?;
            Ok(profile.clone())
        }
        "line" => {
            let a = profile
                .get("a")
                .and_then(|v| serde_json::from_value::<P3>(v.clone()).ok())
                .filter(|p| p.iter().all(|c| c.is_finite()))
                .ok_or_else(|| {
                    "SplitAtTangents: line profile segment has invalid start".to_string()
                })?;
            let b = profile
                .get("b")
                .and_then(|v| serde_json::from_value::<P3>(v.clone()).ok())
                .filter(|p| p.iter().all(|c| c.is_finite()))
                .ok_or_else(|| {
                    "SplitAtTangents: line profile segment has invalid end".to_string()
                })?;
            if dot(sub(b, a), sub(b, a)) <= 0.0 {
                return Err(
                    "SplitAtTangents: degenerate zero-length line segment cannot be rebuilt".into(),
                );
            }
            Ok(profile.clone())
        }
        "polyline" => {
            let pts: Vec<P3> =
                serde_json::from_value(profile.get("points").cloned().ok_or_else(|| {
                    "SplitAtTangents: polyline profile is missing 'points'".to_string()
                })?)
                .map_err(|e| format!("SplitAtTangents: invalid polyline points: {e}"))?;
            if pts.len() < 2 {
                return Err("SplitAtTangents: polyline profile needs at least 2 points".into());
            }
            let pts = plan_polyline_points_for_extrusion(&pts, DEFAULT_TANGENT_ANGLE_TOL_RAD, true)
                .map_err(|e| tangent_join_error_message(e).to_string())?;
            Ok(json!({"ctype": "polyline", "points": pts}))
        }
        "nurbs" => {
            let data = profile_value_to_nurbs_data(profile)
                .ok_or_else(|| "SplitAtTangents: invalid nurbs profile segment".to_string())?;
            let curve = NurbsCurve {
                order: data.order,
                knots: data.knots,
                cvs: data.cvs,
                rational: data.rational,
            };
            split_curve_for_extrusion(&curve, None, true)
        }
        "polycurve" => {
            let segs = profile
                .get("segments")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    "SplitAtTangents: polycurve profile is missing 'segments'".to_string()
                })?;
            if segs.is_empty() {
                return Err("SplitAtTangents: polycurve profile has no segments".into());
            }
            let mut flat: Vec<Value> = Vec::new();
            for seg in segs {
                let transformed = split_recipe_profile(seg, true)?;
                if transformed.get("ctype").and_then(Value::as_str) == Some("polycurve") {
                    let inner = transformed
                        .get("segments")
                        .and_then(Value::as_array)
                        .ok_or_else(|| {
                            "SplitAtTangents: nested polycurve is missing 'segments'".to_string()
                        })?;
                    flat.extend(inner.iter().cloned());
                } else {
                    flat.push(transformed);
                }
            }
            if flat.is_empty() {
                return Err("SplitAtTangents: polycurve profile produced no segments".into());
            }
            if flat.len() == 1 {
                return flat.into_iter().next().ok_or_else(|| {
                    "SplitAtTangents: polycurve profile produced no segments".into()
                });
            }
            let mut info = Vec::with_capacity(flat.len());
            for (idx, seg) in flat.iter().enumerate() {
                let parsed = segment_endpoints_and_tangents(seg).ok_or_else(|| {
                    let seg_type = seg
                        .get("ctype")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    format!(
                        "SplitAtTangents: polycurve segment {idx} ({seg_type}) cannot be rebuilt"
                    )
                })?;
                info.push(parsed);
            }
            let (Some(first), Some(last)) = (info.first(), info.last()) else {
                return Err("SplitAtTangents: polycurve profile produced no endpoints".into());
            };
            let is_closed = dot(sub(first.0, last.1), sub(first.0, last.1)).sqrt()
                <= 1e-6 * (1.0 + dot(first.0, first.0).sqrt());
            let mut join_tangents = Vec::with_capacity(flat.len() - 1 + usize::from(is_closed));
            for w in info.windows(2) {
                if let [a, b] = *w {
                    join_tangents.push((a.3, b.2));
                }
            }
            if is_closed {
                join_tangents.push((last.3, first.2));
            }
            let _splits = plan_tangent_splits(&join_tangents, DEFAULT_TANGENT_ANGLE_TOL_RAD, true)
                .map_err(|e| tangent_join_error_message(e).to_string())?;
            Ok(json!({"ctype": "polycurve", "segments": flat}))
        }
        other => Err(format!(
            "SplitAtTangents: unsupported profile segment type '{other}' cannot be rebuilt"
        )),
    }
}

fn split_planar_loop(loop_val: &Value, split_at_tangents: bool) -> Result<Value, String> {
    if !split_at_tangents {
        return Ok(loop_val.clone());
    }
    let items = loop_val
        .as_array()
        .ok_or_else(|| "SplitAtTangents: planar_face loop must be an array".to_string())?;
    if items.is_empty() {
        return Err("SplitAtTangents: planar_face loop has no segments".into());
    }
    let as_profile = match items.as_slice() {
        [only] => only.clone(),
        many => json!({"ctype": "polycurve", "segments": many}),
    };
    let transformed = split_recipe_profile(&as_profile, true)?;
    if transformed.get("ctype").and_then(Value::as_str) == Some("polycurve") {
        let segs = transformed
            .get("segments")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                "SplitAtTangents: rebuilt polycurve loop is missing 'segments'".to_string()
            })?;
        return Ok(Value::Array(segs.clone()));
    }
    Ok(json!([transformed]))
}

/// Build the exact `extrusion` or `prism` recipe for `ExtrudeSrf`.
///
/// When `split_at_tangents == false` (the default), keeps existing recipes and the
/// default build path topologically identical to `origin/main` (`ef3f3716`).
/// When `split_at_tangents == true`, splits tangent-continuous joins via
/// `pure_core::tangent_joins` and refuses unrebuildable loop segments by name.
pub(super) fn extrude_srf_recipe(
    a: &Value,
    dir: P3,
    both: bool,
    solid: bool,
    split_at_tangents: bool,
) -> Result<Value, String> {
    if !split_at_tangents {
        let loops = a["loops"].as_array().map_or(0, Vec::len);
        let single = a["loops"][0].as_array().filter(|l| l.len() == 1);
        return Ok(match single {
            Some(l) if loops == 1 => json!({
                "kind": "extrusion",
                "profile": l[0],
                "dir": dir,
                "both": both,
                "solid": solid,
            }),
            _ => json!({
                "kind": "prism",
                "a": a,
                "dir": dir,
                "both": both,
                "solid": solid,
            }),
        });
    }
    let is_planar_face = a.get("kind").and_then(Value::as_str) == Some("planar_face");
    if is_planar_face {
        let loops = a
            .get("loops")
            .and_then(Value::as_array)
            .ok_or_else(|| "SplitAtTangents: planar_face has no loops".to_string())?;
        if loops.is_empty() {
            return Err("SplitAtTangents: planar_face has no loops".into());
        }
        if loops.len() == 1 {
            let first_loop = loops
                .first()
                .ok_or_else(|| "SplitAtTangents: planar_face has no outer loop".to_string())?;
            let as_profile = match first_loop.as_array().map(Vec::as_slice) {
                Some([]) => {
                    return Err("SplitAtTangents: planar_face outer loop has no segments".into())
                }
                Some([only]) => only.clone(),
                Some(many) => json!({"ctype": "polycurve", "segments": many}),
                None => return Err("SplitAtTangents: planar_face loop must be an array".into()),
            };
            let profile = split_recipe_profile(&as_profile, true)?;
            return Ok(json!({
                "kind": "extrusion",
                "profile": profile,
                "dir": dir,
                "both": both,
                "solid": solid,
                "split_at_tangents": true,
            }));
        }
        let mut transformed_a = a.clone();
        let new_loops = loops
            .iter()
            .map(|lp| split_planar_loop(lp, true))
            .collect::<Result<Vec<_>, _>>()?;
        transformed_a["loops"] = Value::Array(new_loops);
        return Ok(json!({
            "kind": "prism",
            "a": transformed_a,
            "dir": dir,
            "both": both,
            "solid": solid,
            "split_at_tangents": true,
        }));
    }
    Ok(json!({
        "kind": "prism",
        "a": a,
        "dir": dir,
        "both": both,
        "solid": solid,
        "split_at_tangents": true,
    }))
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use crate::app::tests::{app, last, solid, typed};
    use crate::app::App;
    use crate::document::Geometry;

    use super::{inspect_brep, Inspection};

    /// The last object's recipe and its OCCT inspection.
    fn last_solid(a: &App) -> (serde_json::Value, Inspection) {
        let o = a.scene.doc.objects.last().expect("an object");
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?} {:?}", o.geometry, a.hud.cmd.transcript())
        };
        let bytes = crate::exact::replay(j).unwrap();
        let i = inspect_brep(&bytes).unwrap();
        (serde_json::from_str(j).unwrap(), i)
    }

    fn name(a: &App, i: usize) -> String {
        a.scene.doc.objects[i].id_string()
    }

    /// Faces by kind: [plane, cylinder, cone, sphere, torus, bezier, bspline, revolution,
    /// extrusion, offset, other].
    fn planes(i: &Inspection) -> u64 {
        i.kinds[0]
    }

    #[test]
    fn planarsrf_makes_one_exact_face_with_a_hole() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n10,10,0\n");
        typed(&mut a, "Circle\n5,5,0\n2\n");
        let (r, c) = (name(&a, 0), name(&a, 1));
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, &format!("PlanarSrf\n{r}\n{c}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "planar_face");
        assert_eq!(
            v["loops"].as_array().unwrap().len(),
            2,
            "the circle is a hole"
        );
        assert_eq!((i.face_count, planes(&i)), (1, 1));
        let area = 100.0 - std::f64::consts::PI * 4.0;
        let _ = area;
    }

    #[test]
    fn planarsrf_refuses_an_open_curve_and_changes_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,0,0\n");
        let l = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{l}\n\n"));
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
    }

    #[test]
    fn edgesrf_from_four_lines_is_one_exact_face() {
        let mut a = app();
        for l in [
            "0,0,0\n4,0,0",
            "4,0,0\n4,4,1",
            "4,4,1\n0,4,0",
            "0,4,0\n0,0,0",
        ] {
            typed(&mut a, &format!("Line\n{l}\n"));
        }
        let names: Vec<String> = (0..4).map(|i| name(&a, i)).collect();
        typed(&mut a, &format!("EdgeSrf\n{}\n\n", names.join("\n")));
        assert!(last(&a).contains("from 4 edge curves"), "{}", last(&a));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "edge_surface");
        assert_eq!(i.face_count, 1);
    }

    #[test]
    fn dupedge_and_dupborder_duplicate_the_exact_edges() {
        let mut a = app();
        let cyl = solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":5}"#);
        let bx = solid(
            &mut a,
            r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[1,0,0,9,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        // MEASURED docstring: a cylinder is 2 closed circles + 1 open seam; a box 12 lines.
        typed(&mut a, &format!("DupEdge\n{cyl}\n{bx}\n\n"));
        assert_eq!(last(&a), "Duplicate Edge -- 15 curve(s) from the selection");
        let edges = a.scene.doc.objects.len();
        assert_eq!(edges, 2 + 15);
        typed(&mut a, &format!("DupBorder\n{cyl}\n{bx}\n\n"));
        assert_eq!(
            last(&a),
            "Duplicate Border -- 2 curve(s) from the selection"
        );
        // The circles are exact rational curves, not polylines.
        let Geometry::Curve(c) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("a curve")
        };
        assert!(c.order >= 3, "{c:?}");
        typed(&mut a, &format!("DupBorder\n{bx}\n\n"));
        assert!(last(&a).contains("have no closed boundary"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), edges + 2);
    }

    #[test]
    fn srfpt_builds_the_exact_triangle_and_bilinear_patch() {
        let mut a = app();
        // Enter at the fourth corner: the planar triangle (MEASURED `SrfPtCmd._feed`).
        typed(&mut a, "SrfPt\n0,0,0\n4,0,0\n0,3,0\n\n");
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "planar_face", "{}", last(&a));
        assert_eq!((i.face_count, planes(&i)), (1, 1), "{i:?}");
        assert!(last(&a).ends_with("(triangular surface)"), "{}", last(&a));
        // Four non-coplanar corners: one bilinear (B-spline), never planar facets.
        typed(&mut a, "SrfPt\n0,0,0\n4,0,0\n4,3,2\n0,3,0\n");
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "loft", "{}", last(&a));
        assert_eq!((i.face_count, planes(&i)), (1, 0), "{i:?}");
        assert!(last(&a).ends_with("(four-corner surface)"), "{}", last(&a));
        // The patch passes through its corners: the bilinear midpoint is the corner mean.
        let d = crate::exact::tessellate("t", &crate::exact::Source::Recipe(v.to_string()), 0.01)
            .unwrap();
        // ...and its boundary runs corner 2 -> 3 (picked round the boundary, 1-2-3-4).
        for q in [[2.0, 1.5, 0.5], [4.0, 1.5, 1.0], [2.0, 3.0, 1.0]] {
            let f = &d.faces[0];
            let near = f
                .triangles
                .iter()
                .map(|t| {
                    let p = super::closest_on_triangle(q, t.map(|i| f.vertices[i as usize]));
                    (p[0] - q[0]).hypot(p[1] - q[1]).hypot(p[2] - q[2])
                })
                .fold(f64::MAX, f64::min);
            assert!(near < 0.05, "{q:?} {near}");
        }
        // MEASURED messages for degenerate corners.
        let before = a.scene.doc.objects.len();
        typed(&mut a, "SrfPt\n0,0,0\n1,1,1\n2,2,2\n\n");
        assert!(
            last(&a)
                .ends_with("SrfPt: the first three corners are in a line. Nothing was created."),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), before);
    }

    #[test]
    fn extrudecrvtopoint_of_a_circle_is_an_airtight_cone() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("ExtrudeCrvToPoint\n{c}\n0,0,6\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrude_to_point");
        assert_eq!(i.airtight, 1, "{i:?}");
        let cone = std::f64::consts::PI * 4.0 * 6.0 / 3.0;
        assert!((i.volume - cone).abs() < 1e-6 * cone, "{}", i.volume);
    }

    #[test]
    fn extrudecrvtapered_is_an_airtight_drafted_solid_along_the_curve_normal() {
        let mut a = app();
        // A front-plane square: its plane normal is Y, not the Top CPlane's Z.
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,0,4\n0,0,4\nC\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("ExtrudeCrvTapered\n{c}\n2\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrusion", "{}", last(&a));
        assert_eq!(v["draft"], 5.0);
        let d = &v["dir"];
        assert!(
            d[1].as_f64().unwrap().abs() == 2.0 && d[2].as_f64().unwrap() == 0.0,
            "{d}"
        );
        assert_eq!((i.airtight, i.face_count, planes(&i)), (1, 6, 6), "{i:?}");
        // Positive DraftAngle tapers inward: less than the straight prism's 32.
        assert!(i.volume < 32.0 && i.volume > 25.0, "{}", i.volume);
    }

    #[test]
    fn extrudesrf_and_offsetsrf_and_cap_stay_exact() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = name(&a, 1);
        typed(&mut a, &format!("ExtrudeSrf\n{s}\nSolid=Yes\n3\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrusion", "{}", last(&a));
        // A disc extrudes to {CYLINDER:1, PLANE:2}, airtight.
        assert_eq!(
            (i.airtight, i.face_count, planes(&i), i.kinds[1]),
            (1, 3, 2, 1),
            "{i:?}"
        );
        let cyl = std::f64::consts::PI * 4.0 * 3.0;
        assert!((i.volume - cyl).abs() < 1e-6 * cyl, "{}", i.volume);
        // Open tube (no Solid) then Cap: an airtight cylinder.
        typed(&mut a, &format!("ExtrudeSrf\n{s}\n3\n"));
        let tube = a.scene.doc.objects.last().unwrap().id_string();
        let (_, open) = last_solid(&a);
        assert_eq!(open.airtight, 0, "{open:?}");
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("Cap\n{tube}\n\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "cap", "{}", last(&a));
        // The Python form (cap_worker `create`): exactly these keys, version 1, the operand's
        // recipe as `a`, and native_master snapshots of the source and the result.
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["a", "kind", "result", "source", "tolerance", "version"]
        );
        assert_eq!(
            (v["version"].as_i64(), v["tolerance"].as_f64()),
            (Some(1), Some(0.001))
        );
        assert_eq!(v["a"]["kind"], "extrusion");
        for k in ["source", "result"] {
            let mut m: Vec<&str> = v[k]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            m.sort_unstable();
            assert_eq!(m, ["data", "encoding", "kind", "wrapper_type"], "{k}");
            assert_eq!(
                (v[k]["kind"].as_str(), v[k]["encoding"].as_str()),
                (Some("native_master"), Some("OCCT BinTools"))
            );
        }
        assert_eq!(v["source"]["wrapper_type"], "TopoDS_Shell");
        assert_eq!(v["result"]["wrapper_type"], "TopoDS_Solid");
        assert_eq!(i.airtight, 1, "{i:?}");
        assert!((i.volume - cyl).abs() < 1e-6 * cyl, "{}", i.volume);
        assert_eq!(
            a.scene.doc.objects.len(),
            count,
            "Cap replaces the open object"
        );
        // OffsetSrf of the disc: exact, one face moved by the distance.
        typed(
            &mut a,
            &format!("OffsetSrf\n{s}\nSolid=No\nDeleteInput=No\n\n"),
        );
        let (v, _) = last_solid(&a);
        assert_eq!(v["kind"], "offset", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["distance"], 1.0);
        // ThroughPoint: offset through (0,0,-2.5), i.e. 2.5 against the disc's +Z normal.
        typed(&mut a, &format!("OffsetSrf\n{s}\nThroughPoint\n0,0,-2.5\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["distance"], -2.5, "{}", last(&a));
        let cyl = std::f64::consts::PI * 4.0 * 2.5;
        assert!(
            (i.volume - cyl).abs() < 1e-6 * cyl,
            "Solid=Yes slab: {}",
            i.volume
        );
    }

    #[test]
    fn sweep1_is_smooth_along_the_rail() {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n10,0,0\n5,5,0\n");
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let (rail, sec) = (name(&a, 0), name(&a, 1));
        typed(&mut a, &format!("Sweep1\n{rail}\n{sec}\n\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "sweep1", "{}", last(&a));
        assert!(i.face_count >= 1);
        // Audit gate 4: no face is planar strips along a curved rail.
        assert_eq!(planes(&i), 0, "{i:?}");
    }

    fn add_box(a: &mut App) -> String {
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        a.sync();
        name(a, 0)
    }

    /// The removed face is the picked one: the cavity floor (z = 1) is a face, the top is open.
    fn assert_open_top_shell(a: &App) {
        let (v, i) = last_solid(a);
        assert_eq!(v["kind"], "shell", "{}", last(a));
        assert_eq!(i.airtight, 1, "{i:?}");
        assert!(
            (i.volume - (400.0 - 8.0 * 8.0 * 3.0)).abs() < 1e-6,
            "{}",
            i.volume
        );
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(s) = &o.geometry else {
            unreachable!()
        };
        let d = crate::exact::tessellate("t", s, 0.1).unwrap();
        let flat_at = |z: f64| {
            d.faces
                .iter()
                .any(|f| f.vertices.iter().all(|p| (p[2] - z).abs() < 1e-9))
        };
        assert!(
            flat_at(1.0) && flat_at(0.0) && !flat_at(3.0),
            "the top was removed"
        );
    }

    #[test]
    fn shell_removes_the_face_nearest_a_typed_point() {
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n\n"));
        assert!(
            last(&a).contains("pick at least one face to remove"),
            "{}",
            last(&a)
        );
        typed(&mut a, "5,5,4\n");
        assert!(last(&a).contains("1 face(s) picked"), "{}", last(&a));
        typed(&mut a, "\n");
        assert!(
            last(&a).contains("(thickness 1, 1 face(s) removed)"),
            "{}",
            last(&a)
        );
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "DeleteInput=Yes replaces the box"
        );
        assert_open_top_shell(&a);
    }

    #[test]
    fn shell_edit_thickness_replays_history_in_place() {
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n"));
        let prompt = a.runner.prompt().unwrap();
        assert!(
            prompt.contains("Thickness=1")
                && prompt.contains("DeleteInput=Yes")
                && prompt.contains("EditThickness"),
            "{prompt}"
        );
        typed(&mut a, "Thickness\n");
        assert_eq!(a.runner.prompt().unwrap(), "Thickness <1.000>:");
        typed(&mut a, "\nDeleteInput\n");
        assert!(a.runner.prompt().unwrap().contains("DeleteInput=No"));
        typed(&mut a, "5,5,4\n\n");
        assert_open_top_shell(&a);
        let shell = name(&a, 1);
        let (before, _) = last_solid(&a);
        typed(&mut a, &format!("Shell\n{b}\n0,5,2\nEditThickness\n"));
        assert!(a
            .runner
            .prompt()
            .unwrap()
            .starts_with("Select shells with history for editing thickness"));
        typed(&mut a, &format!("{shell}\n2\n"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(name(&a, 0), b);
        assert_eq!(name(&a, 1), shell);
        let (after, i) = last_solid(&a);
        assert_eq!(after["a"], before["a"]);
        assert_eq!(after["remove"], before["remove"]);
        assert_eq!(i.airtight, 1);
        assert!(
            (i.volume - (400.0 - 6.0 * 6.0 * 2.0)).abs() < 1e-6,
            "{i:?} {}",
            last(&a)
        );
        let Geometry::Solid(s) = &a.scene.doc.objects[1].geometry else {
            unreachable!()
        };
        let d = crate::exact::tessellate("edited", s, 0.1).unwrap();
        assert!(d
            .faces
            .iter()
            .any(|f| f.vertices.iter().all(|p| (p[2] - 2.0).abs() < 1e-9)));
        typed(&mut a, "Undo\n");
        assert_eq!(last_solid(&a).0, before);
    }

    #[test]
    fn shell_edit_thickness_refuses_purged_history() {
        use crate::exact::Source;
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n5,5,4\n\n"));
        let shell = name(&a, 0);
        let master = crate::exact::replay(&last_solid(&a).0.to_string()).unwrap();
        let bare = Geometry::Solid(Source::Master(master));
        a.scene.doc.objects[0].geometry = bare.clone();
        typed(&mut a, &format!("Shell\nEditThickness\n{shell}\n2\n"));
        assert!(last(&a).contains("without a recipe"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects[0].geometry, bare);
    }

    #[test]
    fn shell_edit_thickness_refuses_unrelated_recipe() {
        let mut a = app();
        let b = add_box(&mut a);
        let before = last_solid(&a).0;
        typed(&mut a, &format!("Shell\nEditThickness\n{b}\n2\n"));
        assert!(last(&a).contains("no shell history"), "{}", last(&a));
        assert_eq!(last_solid(&a).0, before);
        typed(&mut a, &format!("Shell\nEditThickness\n{b}\n-1\n"));
        assert!(last(&a).contains("must be positive"), "{}", last(&a));
        assert_eq!(last_solid(&a).0, before);
    }

    #[test]
    fn shell_picks_the_face_under_a_viewport_click() {
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n"));
        a.scene.exact.update(&a.scene.doc, 0.01);
        let cam = *a.scene.camera();
        let (x, y) = crate::snap::project(&cam, [5.0, 5.0, 4.0]).unwrap();
        a.click(x, y);
        assert!(last(&a).contains("1 face(s) picked"), "{}", last(&a));
        typed(&mut a, "\n");
        assert_open_top_shell(&a);
    }

    /// ThroughPoint on a curved single surface (a 45-degree cylinder patch of radius 10, the
    /// Arc command's centre/start/end): the exact closest point and normal sign the
    /// distance; Solid=Yes is the radius 10..12 sector shell.
    #[test]
    fn offsetsrf_through_point_on_a_curved_surface() {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n10,0,0\n5,5,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\n4\n");
        let s = a.scene.doc.objects.last().unwrap().id_string();
        let t = std::f64::consts::PI / 8.0;
        typed(
            &mut a,
            &format!(
                "OffsetSrf\n{s}\nThroughPoint\n{},{},2\n",
                12.0 * t.cos(),
                12.0 * t.sin()
            ),
        );
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "thick_surface", "{}", last(&a));
        assert!(
            (v["distance"].as_f64().unwrap().abs() - 2.0).abs() < 1e-9,
            "{v}"
        );
        // MEASURED `OffsetSrfCmd.execute`: the message shows the through-point distance.
        let d = v["distance"].as_f64().unwrap();
        let want = format!("(offset {})", narwhal_command_core::text::format_num(d));
        assert!(last(&a).ends_with(&want), "{}", last(&a));
        let shell = std::f64::consts::PI / 8.0 * (144.0 - 100.0) * 4.0;
        assert!((i.volume - shell).abs() < 1e-6 * shell, "{}", i.volume);
    }

    /// BothSides on a single surface: +d and -d, united into one airtight slab.
    #[test]
    fn offsetsrf_both_sides_unites_one_slab() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = name(&a, 1);
        typed(&mut a, &format!("OffsetSrf\n{s}\nBothSides=Yes\n\n"));
        assert!(last(&a).ends_with("(offset +/-1)"), "{}", last(&a));
        let (v, i) = last_solid(&a);
        assert_eq!(
            (v["kind"].as_str(), v["op"].as_str()),
            (Some("boolean"), Some("UNION"))
        );
        assert_eq!(i.airtight, 1);
        let slab = std::f64::consts::PI * 4.0 * 2.0;
        assert!((i.volume - slab).abs() < 1e-6 * slab, "{}", i.volume);
    }

    #[test]
    fn extrudesrf_split_at_tangents_stadium_face_counts() {
        let mut a = app();
        // Rounded stadium: 2 straight edges + 2 tangent semicircles.
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Arc\n4,2,0\n4,0,0\n4,4,0\n");
        typed(&mut a, "Line\n4,4,0\n0,4,0\n");
        typed(&mut a, "Arc\n0,2,0\n0,4,0\n0,0,0\n");
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, &format!("Join\n{}\n\n", names.join("\n")));
        let stadium = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("PlanarSrf\n{stadium}\n\n"));
        let face = a.scene.doc.objects.last().unwrap().id_string();

        typed(
            &mut a,
            &format!("ExtrudeSrf\n{face}\nSolid=Yes\nSplitAtTangents=No\n3\n"),
        );
        let (_, i_no) = last_solid(&a);
        assert_eq!(i_no.airtight, 1);
        assert_eq!(i_no.face_count, 3, "2 caps + 1 merged wall: {i_no:?}");

        typed(
            &mut a,
            &format!("ExtrudeSrf\n{face}\nSolid=Yes\nSplitAtTangents=Yes\n3\n"),
        );
        let (_, i_yes) = last_solid(&a);
        assert_eq!(i_yes.airtight, 1);
        assert_eq!(i_yes.face_count, 6, "2 caps + 4 split walls: {i_yes:?}");
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::app::tests::{app, last, typed};

    #[test]
    fn extrudesrf_command_toggles_split_at_tangents_and_builds_recipes() {
        // Keyhole planar_face recipe (line + tangent semicircle arc + line + line):
        // default / SplitAtTangents=No keeps the profile and loops 100% topologically
        // unchanged from origin/main (no merging of tangent-continuous segments);
        // SplitAtTangents=Yes keeps/splits all 4 segments and records split_at_tangents.
        let keyhole_face = json!({
            "kind": "planar_face",
            "loops": [[{
                "ctype": "polycurve",
                "segments": [
                    {"ctype": "line", "a": [0.0, 0.0, 0.0], "b": [40.0, 0.0, 0.0]},
                    {"ctype": "arc", "center": [40.0, 20.0, 0.0], "normal": [0.0, 0.0, 1.0],
                     "xaxis": [0.0, -1.0, 0.0], "radius": 20.0, "start": 0.0,
                     "end": std::f64::consts::PI},
                    {"ctype": "line", "a": [40.0, 40.0, 0.0], "b": [0.0, 40.0, 0.0]},
                    {"ctype": "line", "a": [0.0, 40.0, 0.0], "b": [0.0, 0.0, 0.0]},
                ]
            }]]
        });
        let keyhole_default =
            extrude_srf_recipe(&keyhole_face, [0.0, 0.0, 10.0], false, true, false).unwrap();
        assert_eq!(keyhole_default["kind"], "extrusion");
        assert_eq!(keyhole_default["profile"], keyhole_face["loops"][0][0]);
        assert!(keyhole_default.get("split_at_tangents").is_none());

        let keyhole_yes =
            extrude_srf_recipe(&keyhole_face, [0.0, 0.0, 10.0], false, true, true).unwrap();
        assert_eq!(keyhole_yes["kind"], "extrusion");
        assert_eq!(keyhole_yes["split_at_tangents"], true);
        assert_eq!(keyhole_yes["profile"]["ctype"], "polycurve");
        assert_eq!(
            keyhole_yes["profile"]["segments"].as_array().unwrap().len(),
            4
        );

        // Multi-segment outer loop (without polycurve wrapper) also stays unchanged by default.
        let keyhole_multi_loop = json!({
            "kind": "planar_face",
            "loops": [keyhole_face["loops"][0][0]["segments"].clone()]
        });
        let multi_default =
            extrude_srf_recipe(&keyhole_multi_loop, [0.0, 0.0, 10.0], false, true, false).unwrap();
        assert_eq!(multi_default["kind"], "prism");
        assert_eq!(multi_default["a"], keyhole_multi_loop);
        assert!(multi_default.get("split_at_tangents").is_none());

        // Holed planar_face goes through prism: default preserves original loops unchanged,
        // SplitAtTangents=Yes carries split_at_tangents + split loops.
        let holed_face = json!({
            "kind": "planar_face",
            "loops": [
                keyhole_face["loops"][0].clone(),
                [{"ctype": "circle", "center": [20.0, 20.0, 0.0], "normal": [0.0, 0.0, 1.0],
                  "radius": 5.0}]
            ]
        });
        let holed_no =
            extrude_srf_recipe(&holed_face, [0.0, 0.0, 2.0], false, true, false).unwrap();
        assert_eq!(holed_no["kind"], "prism");
        assert!(holed_no.get("split_at_tangents").is_none());
        assert_eq!(holed_no["a"], holed_face);

        let holed_yes =
            extrude_srf_recipe(&holed_face, [0.0, 0.0, 2.0], false, true, true).unwrap();
        assert_eq!(holed_yes["kind"], "prism");
        assert_eq!(holed_yes["split_at_tangents"], true);
        assert_eq!(holed_yes["a"]["loops"][0].as_array().unwrap().len(), 4);

        // Verify ExtrudeSrf session exposes SplitAtTangents option in the host.
        let mut a = app();
        typed(&mut a, "ExtrudeSrf\n");
        assert!(a.prompt().contains("SplitAtTangents=No"), "{}", a.prompt());
        typed(&mut a, "SplitAtTangents=Yes\n");
        assert!(last(&a).contains("SplitAtTangents=Yes"), "{}", last(&a));
    }

    #[test]
    fn extrudesrf_split_at_tangents_refuses_unrebuildable_loop_segment_by_name() {
        let bad_loop_face = json!({
            "kind": "planar_face",
            "loops": [[
                {"ctype": "line", "a": [0.0, 0.0, 0.0], "b": [4.0, 0.0, 0.0]},
                {"ctype": "circle", "center": [2.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0],
                 "radius": 2.0}
            ]]
        });
        let err = extrude_srf_recipe(&bad_loop_face, [0.0, 0.0, 2.0], false, true, true)
            .expect_err("unrebuildable circle inside polycurve loop must be refused");
        assert!(err.contains("SplitAtTangents:"), "{err}");
        assert!(err.contains("cannot be rebuilt"), "{err}");

        let unknown_seg_face = json!({
            "kind": "planar_face",
            "loops": [[{"ctype": "bogus_curve"}]]
        });
        let err = extrude_srf_recipe(&unknown_seg_face, [0.0, 0.0, 2.0], false, true, true)
            .expect_err("unknown segment type must be refused");
        assert!(err.contains("SplitAtTangents:"), "{err}");
        assert!(err.contains("bogus_curve"), "{err}");
    }
}
