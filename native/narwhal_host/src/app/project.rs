//! `Project` (Python ProjectCmd.execute, the plane path): the curve or point projected
//! EXACTLY onto the active construction plane along CPlaneZ or the parallel view
//! direction (pure_core `project_ops`: the affine projection matrix applied to the
//! control points, the collapse check on the tight bounding boxes). One Undo step,
//! DeleteInput included.
//!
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

impl App {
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
        id: hd::Id,
        view: bool,
        delete: bool,
        output_layer: &str,
    ) -> Changed {
        let msg = self.project_inner(id, view, delete, output_layer);
        let (Ok(m) | Err(m)) = &msg;
        self.hud.cmd.message(m.clone());
        self.sync();
        Changed {
            redraw: true,
            geometry: msg.is_ok(),
            upload: msg.is_ok(),
        }
    }

    fn project_inner(
        &mut self,
        id: hd::Id,
        view: bool,
        delete: bool,
        output_layer: &str,
    ) -> Result<String, String> {
        let cam = self.scene.views[self.scene.active].camera;
        let plane = cam.cplane;
        let mode = if view {
            po::DirectionMode::View
        } else {
            po::DirectionMode::CPlaneZ
        };
        let direction =
            po::resolve_project_direction(mode, plane[3], Some(cam.forward()), true, !cam.parallel)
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
        let layer = po::resolve_project_output_layer_v2(output_layer, input_layer, None, &names)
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
        let result = match geom {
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
        let remove = if delete {
            vec![self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id == id.0)
                .map(|o| o.id_string())
                .unwrap_or_default()]
        } else {
            Vec::new()
        };
        let attrs = self.history.named("Projection", [layer]);
        let shown = attrs[0].name.clone().unwrap_or_default();
        self.history.set_new_attrs(attrs, Vec::new());
        let made = self.history.replace(
            &mut self.scene.doc,
            &remove,
            vec![result],
            crate::edit::DEFAULT_COLOR,
        );
        self.scene.rebuild();
        made.map_err(|e| format!("Project: {e}"))?;
        VIEW_DIRECTION.with(|v| v.set(view));
        let extra = if delete { " (input deleted)" } else { "" };
        Ok(format!(
            "Projected {name} onto the construction plane -> {shown}{extra}"
        ))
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
}
