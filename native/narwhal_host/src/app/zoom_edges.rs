// SPDX-License-Identifier: GPL-3.0-or-later
//! ZoomNaked (#1698) and ZoomNonManifold (#1699): the active view zooms to the box of the
//! selected surfaces' and polysurfaces' naked, or non-manifold (three or more faces),
//! edges. The box is measured on the exact edge curves. View only: no Undo step.

use super::show_edges::exact_edge_curves;
use super::App;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::show_edges::EdgeClassification;

pub(super) fn prompt(name: &str) -> &'static str {
    if name == "ZoomNaked" {
        "Select surfaces or polysurfaces to zoom to their naked edges. Press Enter when done"
    } else {
        "Select polysurfaces to zoom to their non-manifold edges. Press Enter when done"
    }
}

impl App {
    /// The command `name` on the objects named `names`; Ok and Err are the message.
    pub(super) fn zoom_edges(&mut self, name: &str, names: &[String]) -> Result<String, String> {
        let (wanted, kind) = if name == "ZoomNaked" {
            (EdgeClassification::Naked, "naked")
        } else {
            (EdgeClassification::NonManifold, "non-manifold")
        };
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut found = 0usize;
        for n in names {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id_string() == n)
                .ok_or_else(|| format!("{name}: {n} is no longer in the document"))?;
            let id = hd::Id(o.id);
            match o.geometry {
                Geometry::Brep { .. } | Geometry::Solid(_) => {}
                Geometry::Mesh { .. } => {
                    return Err(format!(
                        "{name}: '{}' is a mesh; mesh edges are not implemented yet",
                        self.label_of(id)
                    ))
                }
                _ => {
                    return Err(format!(
                        "{name}: '{}' is not a surface or polysurface",
                        self.label_of(id)
                    ))
                }
            }
            let bytes = self
                .exact_shape(id)
                .map_err(|e| format!("{name}: '{}' {e}", self.label_of(id)))?;
            let edges = exact_edge_curves(bytes.to_vec()).map_err(|e| format!("{name}: {e}"))?;
            for (class, curve) in edges {
                if class != wanted {
                    continue;
                }
                let b = super::viewcmds::geometry_bounds(&Geometry::Curve(curve))
                    .ok_or_else(|| format!("{name}: an edge cannot be measured"))?;
                for k in 0..3 {
                    lo[k] = lo[k].min(b[k]);
                    hi[k] = hi[k].max(b[k + 3]);
                }
                found += 1;
            }
        }
        if found == 0 {
            return Ok(format!("{name}: no {kind} edges"));
        }
        let pane = self.scene.active;
        self.scene.views[pane].camera.view_all(lo, hi);
        Ok(format!(
            "{name}: zoomed to {found} {kind} edge{}",
            if found == 1 { "" } else { "s" }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::tess::P3;
    use narwhal_host_select::PartKind;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn target(a: &App) -> P3 {
        a.scene.views[a.scene.active].camera.target
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6)
    }

    /// Box 0..4 x 0..2 x 0..6 with one face deleted: the view centres on that face's
    /// edges. The closed box has none and the view stays. No Undo step either way.
    #[test]
    fn zoom_naked_of_an_open_box() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,2,0\n6\n");
        a.scene.selected = vec![0];
        let before = a.scene.views[a.scene.active].camera;
        typed(&mut a, "ZoomNaked\n");
        assert_eq!(last(&a), "ZoomNaked: no naked edges");
        assert_eq!(a.scene.views[a.scene.active].camera.target, before.target);
        typed(&mut a, "ZoomNonManifold\n");
        assert_eq!(last(&a), "ZoomNonManifold: no non-manifold edges");
        let id = a.scene.doc.objects[0].id;
        a.scene.selected.clear();
        a.sel_parts = vec![(u128::from_le_bytes(id), PartKind::Face, 0)];
        typed(&mut a, "DeleteFaces\n");
        a.sel_parts.clear();
        a.scene.selected = vec![0];
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let objects = a.scene.doc.objects.clone();
        typed(&mut a, "ZoomNaked\n");
        assert_eq!(last(&a), "ZoomNaked: zoomed to 4 naked edges");
        // The centres of the box's six faces: exactly the deleted one's has no face now.
        let centres = [
            [0., 1., 3.],
            [4., 1., 3.],
            [2., 0., 3.],
            [2., 2., 3.],
            [2., 1., 0.],
            [2., 1., 6.],
        ];
        let t = target(&a);
        assert!(centres.iter().any(|c| near(*c, t)), "{t:?}");
        a.sync();
        let drawn = &a.scene.shaded;
        let on_face = drawn.triangles.iter().any(|tri| {
            let c = [0, 1, 2].map(|k| {
                tri.iter()
                    .map(|&i| drawn.positions[i as usize][k])
                    .sum::<f64>()
                    / 3.0
            });
            (0..3).any(|k| {
                tri.iter()
                    .all(|&i| (drawn.positions[i as usize][k] - t[k]).abs() < 1e-9)
                    && (c[k] - t[k]).abs() < 1e-9
                    && [0.0, [4.0, 2.0, 6.0][k]].contains(&t[k])
            })
        });
        assert!(!on_face, "the view centres on the missing face: {t:?}");
        assert_eq!(a.scene.doc.objects, objects);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
    }

    /// Curves and meshes are refused by name; nothing selected asks for objects.
    #[test]
    fn zoom_edges_refuses_what_has_no_exact_edges() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        let t = target(&a);
        typed(&mut a, "ZoomNaked\n");
        assert!(
            last(&a).ends_with("is not a surface or polysurface"),
            "{}",
            last(&a)
        );
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,3,0\n4\n",
        );
        a.scene.selected = vec![1];
        typed(&mut a, "ZoomNonManifold\n");
        assert!(
            last(&a).ends_with("is a mesh; mesh edges are not implemented yet"),
            "{}",
            last(&a)
        );
        assert_eq!(target(&a), t);
        a.scene.selected.clear();
        typed(&mut a, "ZoomNaked\n");
        assert_eq!(a.prompt(), prompt("ZoomNaked"));
        typed(&mut a, "Sideways\n");
        assert_eq!(last(&a), prompt("ZoomNaked"));
    }

    /// Two boxes that touch along one edge, unioned: four faces share that edge (at
    /// x = 8, y = 4, z 0..2), so the view centres on it.
    #[test]
    fn zoom_non_manifold_centres_on_the_shared_edge() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n7,3,0\n8,4,0\n2\n");
        typed(&mut a, "Box\n8,4,0\n9,5,0\n2\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "BooleanUnion\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ZoomNonManifold\n");
        assert_eq!(last(&a), "ZoomNonManifold: zoomed to 1 non-manifold edge");
        assert!(near(target(&a), [8.0, 4.0, 1.0]), "{:?}", target(&a));
    }
}
