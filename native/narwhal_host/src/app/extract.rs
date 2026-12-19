//! `CrvStart` / `CrvEnd` (Python _CrvEndCmdBase.execute) and `ExtractControlPolygon`
//! (Python ExtractControlPolygonCmd.execute): new objects read from the exact NURBS, the
//! inputs untouched, ONE Undo step.
//!
//! OURS: the new objects go on the current layer (Python CrvStart/CrvEnd: the curve's
//! layer); ExtractControlPolygon skips an exact solid (Python reads its display proxy's
//! faces, which are not its control net).

use super::{App, Changed};
use crate::document::Geometry;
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
    /// CrvStart (`end` false) or CrvEnd on `ids`.
    pub(super) fn curve_ends(&mut self, ids: &[hd::Id], end: bool) -> Changed {
        let name = if end { "CrvEnd" } else { "CrvStart" };
        let mut points = Vec::new();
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
    pub(super) fn extract_control_polygon(&mut self, ids: &[hd::Id]) -> Changed {
        let mut out: Vec<Geometry> = Vec::new();
        let (mut polylines, mut meshes) = (0, 0);
        let mut skipped = Vec::new();
        let euclid = |h: &[f64]| -> P3 { [h[0] / h[3], h[1] / h[3], h[2] / h[3]] };
        for &id in ids {
            let name = self.label_of(id);
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) if c.cvs.len() / 4 >= 2 => {
                    let pts: Vec<P3> = c.cvs.chunks_exact(4).map(euclid).collect();
                    out.push(Geometry::Curve(crate::geom::polyline(&pts)));
                    polylines += 1;
                }
                Some(Geometry::Brep { faces, .. }) if !faces.is_empty() => {
                    // NurbsSurface.Points: u-major, as the CVs are stored.
                    let vertices: Vec<[f64; 3]> = faces
                        .iter()
                        .flat_map(|f| f.surface.cvs.chunks_exact(4).map(euclid))
                        .collect();
                    out.push(Geometry::Mesh {
                        vertices,
                        triangles: Vec::new(),
                    });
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
    pub(super) fn extract_points(&mut self, ids: &[hd::Id]) -> Changed {
        let euclid = |h: &[f64]| -> P3 { [h[0] / h[3], h[1] / h[3], h[2] / h[3]] };
        let mut out: Vec<Geometry> = Vec::new();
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
                _ => None,
            };
            match pts {
                Some(p) => {
                    items += 1;
                    out.extend(p.into_iter().map(Geometry::Point));
                }
                None => skipped.push(name),
            }
        }
        if items == 0 {
            return done(
                self,
                "ExtractPt: nothing to extract -- the selection contains no curves, surfaces \
                 or meshes (a point object has no control points)"
                    .into(),
                false,
            );
        }
        let total = out.len();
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
}
