//! `Project` (Python ProjectCmd.execute, the plane path): the curve or point projected
//! EXACTLY onto the active construction plane along CPlaneZ or the parallel view
//! direction (pure_core `project_ops`: the affine projection matrix applied to the
//! control points, the collapse check on the tight bounding boxes). One Undo step,
//! DeleteInput included.
//!
//! `Loose=Yes` (Python `project_curve_loose` / `project_point_loose`): the control
//! points (a point) ray-projected along the direction onto the target's exact trimmed
//! faces (pure_core `project_points_onto_brep_faces`), the deviation measured.
//! The result is named `Projection<n>` and placed by `OutputLayer` (pure_core
//! `resolve_project_output_layer_v2`), as Python.

use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::project_ops as po;

thread_local! {
    /// Python `ProjectCmd._sticky_direction` ("View" when true).
    pub(super) static VIEW_DIRECTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn plane_err(e: po::PlaneProjectError) -> String {
    match e {
        po::PlaneProjectError::ZeroNormal => "the plane's normal is zero-length",
        po::PlaneProjectError::ZeroDirection => "the projection direction is zero-length",
        po::PlaneProjectError::ParallelToPlane => {
            "the projection direction lies in the plane; nothing projects along it"
        }
        po::PlaneProjectError::InvalidInput => "Project: invalid plane projection inputs",
    }
    .into()
}

/// Python `_bbox_corners` (the curve's tight `GetBoundingBox`).
fn curve_box(c: &crate::document::NurbsCurve) -> Option<(P3, P3)> {
    let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let b = narwhal_pure_core::bounding_box::nurbs_curve_bounding_box(&n)?;
    Some(([b[0], b[1], b[2]], [b[3], b[4], b[5]]))
}

/// Python `native_project.resolve_output_layer`'s messages.
pub(super) fn output_layer_err(e: po::OutputLayerError, mode: &str) -> String {
    match e {
        po::OutputLayerError::NeedsTargetObject => "Project: OutputLayer=TargetObject requires \
             a target surface (enable Loose=Yes and select a target surface)"
            .into(),
        po::OutputLayerError::UnknownLayer => format!(
            "Project: OutputLayer '{mode}' must be Current, Input, TargetObject, or an \
             existing layer name"
        ),
        po::OutputLayerError::InvalidInput => {
            format!("Project: invalid OutputLayer arguments for '{mode}'")
        }
    }
}

/// Python `f"{x:.3e}"` (`1.234e-05`, not Rust's `1.234e-5`).
fn py_e3(x: f64) -> String {
    let r = format!("{x:.3e}");
    match r.split_once('e') {
        Some((m, e)) => {
            let (sign, digits) = match e.strip_prefix('-') {
                Some(d) => ("-", d),
                None => ("+", e),
            };
            format!("{m}e{sign}{digits:0>2}")
        }
        None => r,
    }
}

/// Unweighted `[x, y, z, w]` from homogeneous `[xw, yw, zw, w]`.
fn unweighted(h: &[f64]) -> Vec<f64> {
    h.chunks_exact(4)
        .flat_map(|c| [c[0] / c[3], c[1] / c[3], c[2] / c[3], c[3]])
        .collect()
}

/// One target face: its surface (degrees, counts, knots, unweighted CVs) and its trim
/// loops `(is_outer, [(degree, knots, unweighted cvs, reversed)])` (None: untrimmed).
type FaceArrays = (
    [usize; 2],
    [usize; 2],
    [Vec<f64>; 2],
    Vec<f64>,
    Option<Vec<(bool, Vec<(usize, Vec<f64>, Vec<f64>, bool)>)>>,
);

impl App {
    /// Python `project._extract_exact_target_faces`: the target's exact faces in NURBS
    /// form with their 3D trim loops; meshes and triangulated proxies refused by name.
    fn loose_target_faces(&self, target: hd::Id, tname: &str) -> Result<Vec<FaceArrays>, String> {
        use hd::display::DisplayGeometry as D;
        let mesh = || {
            format!(
                "Project: Loose target '{tname}' is a mesh; exact surface projection refuses \
                 tessellated geometry"
            )
        };
        if matches!(self.geometry_of(target), Some(Geometry::Mesh { .. })) {
            return Err(mesh());
        }
        let d = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let srf = |s: &hd::display::NurbsSurface| {
            (
                [s.order[0] - 1, s.order[1] - 1],
                s.count,
                s.knots.clone(),
                unweighted(&s.cvs),
            )
        };
        match d.display(target).map_err(|e| e.message().to_string())? {
            D::Surface(s) => {
                let (g, c, k, v) = srf(&s);
                Ok(vec![(g, c, k, v, None)])
            }
            D::Brep { faces, edges } if !faces.is_empty() => Ok(faces
                .iter()
                .map(|f| {
                    let (g, c, k, v) = srf(&f.surface);
                    let mut loops = Vec::new();
                    let mut untrimmed = false;
                    for lp in &f.loops {
                        let idx: Vec<usize> = lp.trims.iter().filter_map(|t| t.edge).collect();
                        let mut seen = idx.clone();
                        seen.sort_unstable();
                        seen.dedup();
                        // A lone loop repeating its seam edge: an untrimmed periodic face.
                        if f.loops.len() == 1 && seen.len() != idx.len() {
                            untrimmed = true;
                            break;
                        }
                        let es: Vec<_> = lp
                            .trims
                            .iter()
                            .filter_map(|t| {
                                let e = edges.get(t.edge?)?;
                                Some((
                                    e.order - 1,
                                    e.knots.clone(),
                                    unweighted(&e.cvs),
                                    t.edge_reversed,
                                ))
                            })
                            .collect();
                        if !es.is_empty() {
                            loops.push((lp.kind == hd::display::LoopKind::Outer, es));
                        }
                    }
                    let loops = (!untrimmed && !loops.is_empty()).then_some(loops);
                    (g, c, k, v, loops)
                })
                .collect()),
            D::Mesh { .. } => Err(mesh()),
            _ => Err(format!(
                "Project: Loose target '{tname}' has no surface faces"
            )),
        }
    }

    /// Python `project.project_curve_loose` / `project_point_loose`: control points (a
    /// point) ray-projected along `dir` onto the target's trimmed faces (pure_core).
    /// Returns the result and, for a curve, the max deviation.
    fn project_loose(
        &self,
        geom: Geometry,
        target: hd::Id,
        tname: &str,
        dir: P3,
        tol: f64,
    ) -> Result<(Geometry, Option<f64>), String> {
        let faces = self.loose_target_faces(target, tname)?;
        let mut specs = Vec::new();
        for (i, (g, c, k, v, loops)) in faces.iter().enumerate() {
            let surface = po::NurbsSurfaceData::new(g[0], g[1], c[0], c[1], &k[0], &k[1], v)
                .ok_or_else(|| {
                    format!("Project: face {i} of '{tname}' could not convert to NURBS")
                })?;
            let mut trim_loops = Vec::new();
            for (outer, es) in loops.iter().flatten() {
                let mut ts = Vec::new();
                for (deg, kn, cv, rev) in es {
                    ts.push(
                        po::TrimEdgeCurveData::new(*deg, kn, cv, *rev)
                            .ok_or("Project: trim edge curve has non-positive weight")?,
                    );
                }
                trim_loops.push((*outer, ts));
            }
            specs.push(po::BrepFaceSpec {
                surface,
                trim_loops,
            });
        }
        let (pts, curve) = match &geom {
            Geometry::Point(q) => (vec![*q], None),
            Geometry::Curve(c) => (
                c.cvs
                    .chunks_exact(4)
                    .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                    .collect(),
                Some(c),
            ),
            _ => unreachable!("checked by the caller"),
        };
        let hits = po::project_points_onto_brep_faces(specs, &pts, dir, tol)
            .map_err(|_| "Project: invalid Loose projection inputs".to_string())?;
        let mut out = Vec::new();
        let mut hit_faces = Vec::new();
        for (i, h) in hits.into_iter().enumerate() {
            match h {
                po::BrepFaceHit::Hit { point, face_index } => {
                    out.push(point);
                    hit_faces.push(face_index);
                }
                po::BrepFaceHit::OutsideTrim if curve.is_none() => {
                    return Err(format!(
                        "Project Loose: point fell outside target face trim of '{tname}'"
                    ))
                }
                po::BrepFaceHit::OutsideTrim => {
                    return Err(format!(
                        "Project Loose: control point {i} fell outside target face trim of \
                         '{tname}' (Loose projects NURBS control points)"
                    ))
                }
                _ if curve.is_none() => {
                    return Err(format!(
                        "Project Loose: point missed target surface '{tname}'"
                    ))
                }
                _ => {
                    return Err(format!(
                        "Project Loose: control point {i} missed target surface '{tname}' \
                         along the projection direction (Loose projects NURBS control points)"
                    ))
                }
            }
        }
        let Some(c) = curve else {
            return Ok((Geometry::Point(out[0]), None));
        };
        let mut new = c.clone();
        for (k, q) in out.iter().enumerate() {
            let w = c.cvs[4 * k + 3];
            new.cvs[4 * k..4 * k + 3].copy_from_slice(&[q[0] * w, q[1] * w, q[2] * w]);
        }
        let bad = || "Project: invalid bounding box or tolerance".to_string();
        let (bmin, bmax) = curve_box(c).ok_or_else(bad)?;
        let (amin, amax) = curve_box(&new).ok_or_else(bad)?;
        let (before, after, collapsed) =
            po::check_bbox_collapse(bmin, bmax, amin, amax, tol).ok_or_else(bad)?;
        if collapsed {
            return Err(format!(
                "Project: Loose projection collapsed the curve from diagonal {} to {}, \
                 within tolerance {}",
                super::measure::fmt_g(before, 6),
                super::measure::fmt_g(after, 6),
                super::measure::fmt_g(tol, 6)
            ));
        }
        hit_faces.sort_unstable();
        hit_faces.dedup();
        let cv = unweighted(&new.cvs);
        let dev = hit_faces
            .iter()
            .filter_map(|&f| {
                let (g, c, k, v, _) = &faces[f];
                let s = po::NurbsSurfaceData::new(g[0], g[1], c[0], c[1], &k[0], &k[1], v)?;
                po::measure_nurbs_curve_surface_deviation(
                    new.order - 1,
                    &new.knots,
                    &cv,
                    &s,
                    dir,
                    65,
                )
            })
            .fold(f64::INFINITY, f64::min);
        Ok((Geometry::Curve(new), Some(dev)))
    }

    /// The document's layer names in table order (Python `ProjectCmd._layer_names`).
    pub(super) fn layer_names(&self) -> Vec<String> {
        self.history
            .authority
            .as_ref()
            .map(|a| a.doc.layers().iter().map(|l| l.name.clone()).collect())
            .unwrap_or_default()
    }

    /// The layer table index of `layer`.
    fn layer_index(&self, layer: Option<hd::Id>) -> Option<i32> {
        let a = self.history.authority.as_ref()?;
        let l = layer?;
        a.doc
            .layers()
            .iter()
            .position(|x| x.id == l)
            .map(|i| i as i32)
    }

    /// Project object `id` onto the active CPlane; `Ok(message)` or the refusal.
    pub(super) fn project(
        &mut self,
        ids: &[hd::Id],
        view: bool,
        delete: bool,
        output_layer: &str,
        target: Option<hd::Id>,
    ) -> Changed {
        let msg = self.project_inner(ids, view, delete, output_layer, target);
        let (Ok(m) | Err(m)) = &msg;
        self.hud.cmd.message(m.clone());
        self.sync();
        Changed {
            redraw: true,
            geometry: msg.is_ok(),
            upload: msg.is_ok(),
        }
    }

    /// Every input projected (MEASURED help: each selected curve and point), ONE Undo
    /// record; an input that cannot project is named and the others still project.
    fn project_inner(
        &mut self,
        ids: &[hd::Id],
        view: bool,
        delete: bool,
        output_layer: &str,
        target: Option<hd::Id>,
    ) -> Result<String, String> {
        let mut made = Vec::new();
        let mut notes = Vec::new();
        for &id in ids {
            match self.project_one(id, view, output_layer, target) {
                Ok(m) => made.push((id, m)),
                Err(e) => notes.push(e),
            }
        }
        if made.is_empty() {
            return Err(notes.join("\n"));
        }
        let remove: Vec<String> = if delete {
            made.iter()
                .map(|(id, _)| {
                    self.scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id == id.0)
                        .map(|o| o.id_string())
                        .unwrap_or_default()
                })
                .collect()
        } else {
            Vec::new()
        };
        let attrs = self
            .history
            .named("Projection", made.iter().map(|(_, m)| m.1));
        let shown: Vec<String> = attrs
            .iter()
            .map(|a| a.name.clone().unwrap_or_default())
            .collect();
        self.history.set_new_attrs(attrs, Vec::new());
        let results = made.iter().map(|(_, m)| m.0.clone()).collect();
        let done = self.history.replace(
            &mut self.scene.doc,
            &remove,
            results,
            crate::edit::DEFAULT_COLOR,
        );
        self.scene.rebuild();
        done.map_err(|e| format!("Project: {e}"))?;
        VIEW_DIRECTION.with(|v| v.set(view));
        let extra = if delete { " (input deleted)" } else { "" };
        let lines = made
            .iter()
            .zip(&shown)
            .map(|((_, (_, _, loose, name)), shown)| match loose {
                Some((t, Some(dev))) => format!(
                    "Projected {name} onto {t} (Loose, approximate; max deviation {}) -> \
                     {shown}{extra}",
                    py_e3(*dev)
                ),
                Some((t, None)) => format!("Projected {name} onto {t} (Loose) -> {shown}{extra}"),
                None => format!("Projected {name} onto the construction plane -> {shown}{extra}"),
            });
        Ok(lines.chain(notes).collect::<Vec<_>>().join("\n"))
    }

    /// One input's projection: the geometry, its output layer, the Loose target's name and
    /// deviation, and the input's name.
    #[allow(clippy::type_complexity)]
    fn project_one(
        &self,
        id: hd::Id,
        view: bool,
        output_layer: &str,
        target: Option<hd::Id>,
    ) -> Result<
        (
            Geometry,
            Option<hd::Id>,
            Option<(String, Option<f64>)>,
            String,
        ),
        String,
    > {
        let cam = self.scene.views[self.scene.active].camera;
        let plane = cam.cplane;
        let mode = if view {
            po::DirectionMode::View
        } else {
            po::DirectionMode::CPlaneZ
        };
        let direction = po::resolve_project_direction(
            mode,
            plane[3],
            Some(cam.forward()),
            target.is_none(),
            !cam.parallel,
        )
        .map_err(|e| {
            match e {
                po::DirectionError::PerspectiveView => {
                    "Project: Direction=View in a perspective viewport is not implemented \
                             yet (switch to a parallel viewport or use Direction=CPlaneZ)"
                }
                po::DirectionError::NoViewCamera => {
                    "Project: Direction=View requires an active viewport camera, which is \
                             not available here"
                }
                po::DirectionError::ParallelToPlane => {
                    "Project: the active view direction lies in the construction plane; \
                             nothing projects along it"
                }
                po::DirectionError::InvalidInput => {
                    "Project: projection direction or plane normal is invalid"
                }
            }
            .to_string()
        })?;
        let name = self.label_of(id);
        let geom = self
            .geometry_of(id)
            .ok_or_else(|| format!("No object named '{name}'"))?;
        let names = self.layer_names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let input_layer = self.layer_index(self.layer_id_of(id));
        let target_layer = target.and_then(|t| self.layer_index(self.layer_id_of(t)));
        let layer =
            po::resolve_project_output_layer_v2(output_layer, input_layer, target_layer, &names)
                .map_err(|e| output_layer_err(e, output_layer))?
                .and_then(|i| {
                    let a = self.history.authority.as_ref()?;
                    a.doc.layers().get(i as usize).map(|l| l.id)
                });
        let proj_dir = view.then_some(direction);
        let tol = self
            .history
            .authority
            .as_ref()
            .ok_or("no document")?
            .doc
            .units()
            .1;
        let mut loose = None;
        let loose_result = if let Some(t) = target {
            if !matches!(geom, Geometry::Curve(_) | Geometry::Point(_)) {
                return Err(format!(
                    "Project: '{name}' is not a curve or a point (projecting other geometry is \
                     not implemented yet)"
                ));
            }
            let tname = self.label_of(t);
            if tname.eq_ignore_ascii_case(&name) {
                return Err(
                    "Project: input object and Loose target surface must be distinct".into(),
                );
            }
            let got = self.project_loose(geom.clone(), t, &tname, direction, tol)?;
            loose = Some((tname, got.1));
            Some(got.0)
        } else {
            None
        };
        let result = match geom {
            _ if loose_result.is_some() => loose_result.expect("checked"),
            Geometry::Curve(c) => {
                let m =
                    po::plane_projection_matrix(plane[0], plane[3], proj_dir).map_err(plane_err)?;
                let (bmin, bmax) =
                    curve_box(&c).ok_or("Project: invalid bounding box or tolerance")?;
                let mut g = Geometry::Curve(c);
                crate::geom::transform(&mut g, &m)?;
                let Geometry::Curve(out) = &g else {
                    unreachable!("a curve stays a curve")
                };
                let (amin, amax) =
                    curve_box(out).ok_or("Project: invalid bounding box or tolerance")?;
                let (before, after, collapsed) =
                    po::check_bbox_collapse(bmin, bmax, amin, amax, tol)
                        .ok_or("Project: invalid bounding box or tolerance")?;
                if collapsed {
                    return Err(format!(
                        "the curve is perpendicular to the plane: projecting it collapses it \
                         from a bounding-box diagonal of {} to {}, within the tolerance {}. A \
                         point is not a curve",
                        super::measure::fmt_g(before, 6),
                        super::measure::fmt_g(after, 6),
                        super::measure::fmt_g(tol, 6)
                    ));
                }
                g
            }
            Geometry::Point(q) => Geometry::Point(
                po::project_point_to_plane(q, plane[0], plane[3], proj_dir).map_err(plane_err)?,
            ),
            _ => {
                return Err(format!(
                    "Project: '{name}' is not a curve or a point (projecting other geometry is \
                     not implemented yet)"
                ))
            }
        };
        Ok((result, layer, loose, name))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
    }

    /// A raised line lands exactly on the Top CPlane; DeleteInput replaces it in one Undo
    /// step; a vertical line collapses and is refused with Python's message.
    #[test]
    fn projects_onto_the_cplane_exactly() {
        let mut a = app();
        typed(&mut a, "Line\n1,2,3\n4,6,8\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Project\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Projected "), "{t}");
        assert!(t.contains(" onto the construction plane -> "), "{t}");
        let Geometry::Curve(c) = &a.scene.doc.objects[1].geometry else {
            panic!("a curve")
        };
        assert_eq!(c.cvs, vec![1.0, 2.0, 0.0, 1.0, 4.0, 6.0, 0.0, 1.0]);

        let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected.clear();
        a.sync();
        let n = a.scene.doc.objects[1].id_string();
        typed(&mut a, &format!("Project\nDeleteInput=Yes\n{n}\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("(input deleted)"), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undo + 1
        );

        let mut a = app();
        typed(&mut a, "Line\n1,1,0\n1,1,5\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Project\n");
        assert!(
            said(&a, "the curve is perpendicular to the plane: projecting it collapses it from a bounding-box diagonal of 5 to 0"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// MEASURED help: EVERY selected curve and point is projected, as ONE Undo record.
    #[test]
    fn projects_every_selected_object_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Line\n1,2,3\n4,6,8\n");
        typed(&mut a, "Line\n0,0,7\n5,0,9\n");
        typed(&mut a, "Point\n3,3,4\n");
        let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        typed(&mut a, "Project\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert_eq!(
            t.matches(" onto the construction plane -> ").count(),
            3,
            "{t}"
        );
        assert_eq!(a.scene.doc.objects.len(), 6, "{t}");
        let Geometry::Curve(c) = &a.scene.doc.objects[4].geometry else {
            panic!("a curve")
        };
        assert_eq!(c.cvs, vec![0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0]);
        assert!(
            matches!(a.scene.doc.objects[5].geometry, Geometry::Point([x, y, z])
            if x == 3.0 && y == 3.0 && z == 0.0)
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undo + 1
        );
    }

    /// Loose=Yes (Python `project_curve_loose`): the control points ray-projected onto
    /// the exact target faces (a box's top face), the deviation reported; a miss refused.
    #[cfg(feature = "exact")]
    #[test]
    fn loose_projects_onto_the_target_surface() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"box","dx":10,"dy":10,"dz":1}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        typed(&mut a, "Line\n1,1,5\n4,3,5\n");
        typed(&mut a, "Point\n20,20,5\n");
        a.scene.selected.clear();
        a.sync();
        let box_ = a.scene.doc.objects[0].id_string();
        let line = a.scene.doc.objects[1].id_string();
        let point = a.scene.doc.objects[2].id_string();
        typed(&mut a, &format!("Project\nLoose=Yes\n{line}\n{box_}\n"));
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Target surface ( Direction=")),
            "{t:?}"
        );
        assert!(
            t.iter().any(|l| l.starts_with(&format!(
                "Projected Line1 onto {box_} (Loose, approximate; max deviation "
            )) && l.ends_with(") -> Projection1")),
            "{t:?}"
        );
        let Geometry::Curve(c) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("a curve")
        };
        assert_eq!(c.cvs.len(), 8);
        for k in 0..2 {
            assert!((c.cvs[4 * k + 2] - 1.0).abs() < 1e-9, "{:?}", c.cvs);
        }
        assert!((c.cvs[4] - 4.0).abs() < 1e-9 && (c.cvs[5] - 3.0).abs() < 1e-9);
        let n = a.scene.doc.objects.len();
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, &format!("Project\nLoose=Yes\n{point}\n{box_}\n"));
        assert!(
            said(
                &a,
                &format!("Project Loose: point missed target surface '{box_}'")
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), n);
    }
}
