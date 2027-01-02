//! `CrvStart` / `CrvEnd` (Python _CrvEndCmdBase.execute) and `ExtractControlPolygon`
//! (Python ExtractControlPolygonCmd.execute): new objects read from the exact NURBS, the
//! inputs untouched, ONE Undo step.
//!
//! Names and layers as Python's `add_geometry`: `CrvStart<n>` / `CrvEnd<n>` on the
//! curve's layer; `ExtractPt<n>`, `Polyline<n>`, `Mesh<n>` on the current layer, or each
//! input's with `OutputLayer=Input`. Exact solids read each face's NURBS form from the
//! native master in NURBS form. OURS: Python reads the display proxy brep's faces, which
//! for a curved solid are its render triangles, not its control net; a planar solid
//! (a box: 6 faces x 4 = 24) agrees.

use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;

fn done(a: &mut App, msg: String, changed: bool) -> Changed {
    a.hud.cmd.message(msg);
    a.sync();
    Changed {
        redraw: true,
        geometry: changed,
        upload: changed,
    }
}

impl App {
    /// An exact solid's control points: each face of its native master in NURBS form
    /// (host_document's exact display), u-major per face.
    /// Each exact face's control net (CV counts and points, u-major).
    fn master_face_nets(&self, id: hd::Id) -> Option<Vec<([usize; 2], Vec<P3>)>> {
        let d = &self.history.authority.as_ref()?.doc;
        let hd::display::DisplayGeometry::Brep { faces, .. } = d.display(id).ok()? else {
            return None;
        };
        (!faces.is_empty()).then(|| {
            faces
                .iter()
                .map(|f| {
                    let s = &f.surface;
                    let pts = s
                        .cvs
                        .chunks_exact(4)
                        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                        .collect();
                    (s.count, pts)
                })
                .collect()
        })
    }

    fn master_face_points(&self, id: hd::Id) -> Option<Vec<P3>> {
        let d = &self.history.authority.as_ref()?.doc;
        let hd::display::DisplayGeometry::Brep { faces, .. } = d.display(id).ok()? else {
            return None;
        };
        (!faces.is_empty()).then(|| {
            faces
                .iter()
                .flat_map(|f| {
                    f.surface
                        .cvs
                        .chunks_exact(4)
                        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                })
                .collect()
        })
    }

    /// CrvStart (`end` false) or CrvEnd on `ids`.
    pub(super) fn curve_ends(&mut self, ids: &[hd::Id], end: bool) -> Changed {
        let name = if end { "CrvEnd" } else { "CrvStart" };
        let mut points = Vec::new();
        let mut layers = Vec::new();
        let mut non_curves = 0;
        for &id in ids {
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => {
                    match narwhal_pure_core::nearest::Nurbs::new(
                        c.order, &c.knots, &c.cvs, c.rational,
                    ) {
                        Some(n) => {
                            let (t0, t1) = n.domain();
                            points.push(Geometry::Point(n.point(if end { t1 } else { t0 })));
                            layers.push(self.layer_id_of(id));
                        }
                        None => non_curves += 1,
                    }
                }
                _ => non_curves += 1,
            }
        }
        if points.is_empty() {
            return done(
                self,
                format!("{name}: only curves can be marked -- the selection contains no curves"),
                false,
            );
        }
        let made = points.len();
        let attrs = self.history.named(name, layers);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self
            .history
            .add_all(&mut self.scene.doc, points, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        if let Err(e) = r {
            return done(self, format!("{name}: {e}"), false);
        }
        let where_ = if end { "end" } else { "start" };
        let mut msg =
            format!("{name}: placed {made} point object(s) at the {where_} of {made} curve(s)");
        if non_curves > 0 {
            msg += &format!(" ({non_curves} non-curve(s) skipped)");
        }
        done(self, msg, true)
    }

    /// ExtractControlPolygon on `ids`: a degree-1 polyline through each curve's control
    /// points, a vertex-only mesh of each surface's control grid(s).
    pub(super) fn extract_control_polygon(&mut self, ids: &[hd::Id], input: bool) -> Changed {
        let mut out: Vec<Geometry> = Vec::new();
        let mut attrs = Vec::new();
        let (mut polylines, mut meshes) = (0, 0);
        let mut skipped = Vec::new();
        let euclid = |h: &[f64]| -> P3 { [h[0] / h[3], h[1] / h[3], h[2] / h[3]] };
        for &id in ids {
            let name = self.label_of(id);
            let layer = if input { self.layer_id_of(id) } else { None };
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) if c.cvs.len() / 4 >= 2 => {
                    let pts: Vec<P3> = c.cvs.chunks_exact(4).map(euclid).collect();
                    out.push(Geometry::Curve(crate::geom::polyline(&pts)));
                    attrs.extend(self.history.named("Polyline", [layer]));
                    polylines += 1;
                }
                Some(Geometry::Brep { faces, .. }) if !faces.is_empty() => {
                    // NurbsSurface.Points: u-major, as the CVs are stored; the mesh
                    // has a quad (two triangles) per control-net cell.
                    let nets = faces
                        .iter()
                        .map(|f| {
                            let pts = f.surface.cvs.chunks_exact(4).map(euclid).collect();
                            (f.surface.count, pts)
                        })
                        .collect();
                    out.push(net_mesh(nets));
                    attrs.extend(self.history.named("Mesh", [layer]));
                    meshes += 1;
                }
                // A solid: one mesh holding every face's control net.
                Some(Geometry::Solid(_)) if self.master_face_nets(id).is_some() => {
                    out.push(net_mesh(self.master_face_nets(id).expect("checked")));
                    attrs.extend(self.history.named("Mesh", [layer]));
                    meshes += 1;
                }
                None => return done(self, format!("No object named '{name}'"), false),
                _ => skipped.push(name),
            }
        }
        if out.is_empty() {
            return done(
                self,
                "ExtractControlPolygon: nothing to extract -- the selection contains no \
                 curves or surfaces (a point object has no control points)"
                    .into(),
                false,
            );
        }
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self
            .history
            .add_all(&mut self.scene.doc, out, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        if let Err(e) = r {
            return done(self, format!("ExtractControlPolygon: {e}"), false);
        }
        let mut parts = Vec::new();
        if polylines > 0 {
            parts.push(format!("{polylines} polyline(s) from curve(s)"));
        }
        if meshes > 0 {
            parts.push(format!("{meshes} mesh(es) from surface(s)"));
        }
        let mut msg = format!("ExtractControlPolygon: created {}", parts.join(", "));
        if !skipped.is_empty() {
            msg += &format!(" ({} skipped: {})", skipped.len(), skipped.join(", "));
        }
        done(self, msg, true)
    }

    /// ExtractPt on `ids`: a point object per control point (a mesh: per vertex).
    /// `spans`: SubCrv parts (each with the curve it was cut from): their control points
    /// too, the parts themselves never added.
    pub(super) fn extract_points(
        &mut self,
        ids: &[hd::Id],
        input: bool,
        spans: &[(NurbsCurve, Option<hd::Id>)],
    ) -> Changed {
        let euclid = |h: &[f64]| -> P3 { [h[0] / h[3], h[1] / h[3], h[2] / h[3]] };
        let mut out: Vec<Geometry> = Vec::new();
        let mut layers = Vec::new();
        let (mut items, mut skipped) = (0, Vec::new());
        for &id in ids {
            let name = self.label_of(id);
            let pts: Option<Vec<P3>> = match self.geometry_of(id) {
                None => return done(self, format!("No object named '{name}'"), false),
                Some(Geometry::Curve(c)) => Some(c.cvs.chunks_exact(4).map(euclid).collect()),
                Some(Geometry::Brep { faces, .. }) if !faces.is_empty() => Some(
                    faces
                        .iter()
                        .flat_map(|f| f.surface.cvs.chunks_exact(4).map(euclid))
                        .collect(),
                ),
                Some(Geometry::Mesh { vertices, .. }) => Some(vertices),
                // A point cloud: a point object per point, exactly (#1738 family).
                Some(Geometry::Points(ps)) => Some(ps),
                Some(Geometry::Solid(_)) => self.master_face_points(id),
                _ => None,
            };
            match pts {
                Some(p) => {
                    items += 1;
                    let layer = if input { self.layer_id_of(id) } else { None };
                    layers.extend(std::iter::repeat_n(layer, p.len()));
                    out.extend(p.into_iter().map(Geometry::Point));
                }
                None => skipped.push(name),
            }
        }
        for (c, source) in spans {
            items += 1;
            let layer = match source {
                Some(id) if input => self.layer_id_of(*id),
                _ => None,
            };
            let p: Vec<P3> = c.cvs.chunks_exact(4).map(euclid).collect();
            layers.extend(std::iter::repeat_n(layer, p.len()));
            out.extend(p.into_iter().map(Geometry::Point));
        }
        if items == 0 {
            return done(
                self,
                "ExtractPt: nothing to extract -- the selection contains no curves, surfaces, \
                 meshes or point clouds (a point object has no control points)"
                    .into(),
                false,
            );
        }
        let total = out.len();
        let attrs = self.history.named("ExtractPt", layers);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self
            .history
            .add_all(&mut self.scene.doc, out, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        if let Err(e) = r {
            return done(self, format!("ExtractPt: {e}"), false);
        }
        let mut msg = format!("ExtractPt: created {total} point object(s) for {items} object(s)");
        if !skipped.is_empty() {
            msg += &format!(" ({} skipped: {})", skipped.len(), skipped.join(", "));
        }
        done(self, msg, true)
    }
}

/// Control nets (CV counts, u-major points) as one mesh: two triangles per net cell.
pub(super) fn net_mesh(nets: Vec<([usize; 2], Vec<P3>)>) -> Geometry {
    let (mut vertices, mut triangles) = (Vec::new(), Vec::new());
    for ([nu, nv], pts) in nets {
        if pts.len() != nu * nv {
            continue;
        }
        let base = vertices.len() as u32;
        let at = |i: usize, j: usize| base + (i * nv + j) as u32;
        for i in 0..nu.saturating_sub(1) {
            for j in 0..nv.saturating_sub(1) {
                triangles.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                triangles.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        vertices.extend(pts);
    }
    Geometry::Mesh {
        vertices,
        triangles,
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
    }

    #[test]
    fn curve_ends_and_control_polygon() {
        let mut a = app();
        typed(&mut a, "Line\n1,2,3\n4,6,8\n");
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "CrvEnd\n");
        assert!(
            said(
                &a,
                "CrvEnd: placed 2 point object(s) at the end of 2 curve(s)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            a.scene.doc.objects[2].geometry,
            Geometry::Point([4.0, 6.0, 8.0])
        );
        a.scene.selected = vec![0, 2];
        a.sync();
        typed(&mut a, "CrvStart\n");
        assert!(said(
            &a,
            "CrvStart: placed 1 point object(s) at the start of 1 curve(s) (1 non-curve(s) skipped)"
        ));
        assert_eq!(
            a.scene.doc.objects.last().unwrap().geometry,
            Geometry::Point([1.0, 2.0, 3.0])
        );

        a.scene.selected = vec![1, 2];
        a.sync();
        typed(&mut a, "ExtractControlPolygon\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(
                &a,
                "ExtractControlPolygon: created 1 polyline(s) from curve(s) (1 skipped: "
            ),
            "{t}"
        );
        let Geometry::Curve(p) = a.scene.doc.objects.last().unwrap().geometry.clone() else {
            panic!("a polyline")
        };
        assert_eq!((p.order, p.cvs.len() / 4), (2, 9));

        let before = a.scene.doc.objects.len();
        a.scene.selected = vec![1, 2];
        a.sync();
        typed(&mut a, "ExtractPt\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(
                &a,
                "ExtractPt: created 9 point object(s) for 1 object(s) (1 skipped: "
            ),
            "{t}"
        );
        assert_eq!(a.scene.doc.objects.len(), before + 9);
        let Geometry::Point(q) = a.scene.doc.objects[before + 1].geometry else {
            panic!("a point")
        };
        assert!(
            (q[0] - 2.0).abs() < 1e-12 && (q[1] - 2.0).abs() < 1e-12,
            "{q:?}"
        );
        assert!(
            (p.cvs[4] - 2.0).abs() < 1e-12 && (p.cvs[5] - 2.0).abs() < 1e-12,
            "{:?}",
            &p.cvs[..8]
        );
    }

    /// Object `k`'s document name and layer.
    fn attrs(a: &App, k: usize) -> (String, hd::Id) {
        let id = hd::Id(a.scene.doc.objects[k].id);
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap();
        (o.attributes.name.clone(), o.attributes.layer)
    }

    /// Puts object `k` on a new layer "Other" (not current); returns that layer.
    fn other_layer(a: &mut App, k: usize) -> hd::Id {
        let id = hd::Id(a.scene.doc.objects[k].id);
        let au = a.history.authority.as_mut().unwrap();
        let settings = au.doc.layers()[0].clone();
        let mut t = au.doc.begin("Layer");
        let l = t.add_layer_path("Other", &settings).unwrap();
        t.commit();
        au.set_properties(&[id], None, Some(l)).unwrap();
        l
    }

    /// Python `add_geometry`: `base<n>` names, the input's layer where Python asks for
    /// it, groups and names inside the ONE Undo step.
    #[test]
    fn names_and_layers_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n1,2,3\n4,6,8\n");
        let other = other_layer(&mut a, 0);
        let current = a.history.authority.as_ref().unwrap().doc.current_layer();
        assert_ne!(other, current);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "CrvEnd\n");
        assert_eq!(attrs(&a, 1), ("CrvEnd1".into(), other));
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "CrvEnd\n");
        assert_eq!(attrs(&a, 2).0, "CrvEnd2");
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 2);

        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ExtractPt\n");
        assert_eq!(attrs(&a, 2), ("ExtractPt1".into(), current));
        a.scene.selected.clear();
        a.sync();
        let n0 = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("ExtractPt\nOutputLayer=Input\n{n0}\n\n"));
        let n = a.scene.doc.objects.len();
        assert_eq!(attrs(&a, n - 1), ("ExtractPt4".into(), other));
        a.scene.selected.clear();
        a.sync();
        let n0 = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("ExtractControlPolygon\nOutputLayer=Input\n{n0}\n\n"),
        );
        let n = a.scene.doc.objects.len();
        assert_eq!(attrs(&a, n - 1), ("Polyline1".into(), other));
        // B56: TargetObject (the object the polygon comes from) is the input's layer too.
        a.scene.selected.clear();
        a.sync();
        typed(
            &mut a,
            &format!("ExtractControlPolygon\nOutputLayer=TargetObject\n{n0}\n\n"),
        );
        let n = a.scene.doc.objects.len();
        assert_eq!(attrs(&a, n - 1), ("Polyline2".into(), other));

        typed(&mut a, "Line\n2.5,0,5.5\n2.5,10,5.5\n");
        let n = a.scene.doc.objects.len();
        a.scene.selected = vec![0, (n - 1) as u32];
        a.sync();
        typed(&mut a, "Intersect\n");
        let n2 = a.scene.doc.objects.len();
        assert_eq!(n2, n + 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(attrs(&a, n2 - 1), ("Intersect1".into(), other));

        a.scene.selected.clear();
        a.sync();
        let n0 = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("Project\nOutputLayer=Input\n{n0}\n"));
        let n3 = a.scene.doc.objects.len();
        assert_eq!(attrs(&a, n3 - 1), ("Projection1".into(), other));
        assert!(said(&a, "Projected "));
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.ends_with("-> Projection1")));
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Project\nOutputLayer=Nope\n");
        assert!(
            said(
                &a,
                "Project: OutputLayer 'Nope' must be Current, Input, TargetObject, or an \
             existing layer name"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    /// BoundingBox Output=Curves: six rectangles named BoundingBox<n> join Group0 in the
    /// same Undo step as the rectangles.
    #[test]
    fn bounding_box_curves_group_in_one_step() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,5,6\n");
        a.scene.selected.clear();
        a.sync();
        let n = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("BoundingBox\nOutput=Curves\nCoordinateSystem=World\n{n}\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 7, "{:?}", a.hud.cmd.transcript());
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.groups().len(), 1);
        let g = doc.groups()[0].id;
        assert_eq!(doc.group_members(g).len(), 6);
        assert_eq!(attrs(&a, 1).0, "BoundingBox1");
        assert!(said(&a, "Group0"), "{:?}", a.hud.cmd.transcript());
        assert!(a.history.undo(&mut a.scene.doc));
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!((a.scene.doc.objects.len(), doc.groups().len()), (1, 0));
    }

    /// ExtractPt / ExtractControlPolygon on an exact master solid: each face's NURBS
    /// control points (a box: 6 faces x 4 = 24, Python's count).
    #[cfg(feature = "exact")]
    #[test]
    fn master_solid_control_points() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"box","dx":1,"dy":2,"dz":3}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ExtractPt\n");
        assert!(
            said(&a, "ExtractPt: created 24 point object(s) for 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        for o in &a.scene.doc.objects[1..] {
            let Geometry::Point(p) = o.geometry else {
                panic!("a point")
            };
            for (c, hi) in p.iter().zip([1.0, 2.0, 3.0]) {
                assert!(c.abs() < 1e-9 || (c - hi).abs() < 1e-9, "{p:?}");
            }
        }
        a.scene.selected = vec![0];
        a.sync();
        let n = a.scene.doc.objects.len();
        typed(&mut a, "ExtractControlPolygon\n");
        // Every face's control net as one mesh (two triangles per net cell): the
        // 6 planar faces' 2x2 nets, 24 vertices and 12 triangles.
        assert!(
            said(
                &a,
                "ExtractControlPolygon: created 1 mesh(es) from surface(s)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), n + 1);
        let Geometry::Mesh {
            vertices,
            triangles,
        } = &a.scene.doc.objects[n].geometry
        else {
            panic!("a mesh")
        };
        assert_eq!((vertices.len(), triangles.len()), (24, 12));
    }

    /// ClearUndo (Python ClearUndoCmd): nothing to clear asks nothing; Enter keeps the
    /// history; Yes drops every record and leaves the document as it is.
    #[test]
    fn clear_undo_like_python() {
        let mut a = app();
        typed(&mut a, "ClearUndo\n");
        assert!(said(&a, "No undo history to clear."));
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, "Point\n4,5,6\n");
        assert!(a.history.undo(&mut a.scene.doc));
        typed(&mut a, "ClearUndo\n\n");
        assert!(said(&a, "Undo history kept."));
        assert!(a.history.can_undo() && a.history.can_redo());
        typed(&mut a, "ClearUndo\nmaybe\nYes\n");
        assert!(said(&a, "ClearUndo: answer Yes or No"));
        assert!(
            said(&a, "Cleared 1 undo record and 1 redo record."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(!a.history.can_undo() && !a.history.can_redo());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
