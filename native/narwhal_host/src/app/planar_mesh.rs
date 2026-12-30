//! SPDX-License-Identifier: GPL-3.0-or-later
//! PlanarMesh: a planar polygon mesh from closed planar curves (inner curves are holes).
//!
//! A MESH command: the mesh is what the user asks for. The area is first made as the very
//! exact planar faces PlanarSrf makes (`effects_surfaces::planar_srf_faces`: same plane
//! test, same nesting rule for holes), and those exact faces are triangulated by OCCT, so
//! the mesh boundary lies on the curves. The faces themselves are not added. The curves
//! stay. All meshes of one run are ONE Undo step.
//!
//! OURS (reported): one mesh per planar region; the largest distance from the mesh border
//! to the curves is 10^-2.5 times the region's bounding-box diagonal (the Mesh command's
//! default density); vertices within the model tolerance are welded; the wording.
use super::*;
use narwhal_pure_core::mesh_to_nurb::weld;

const NAME: &str = "PlanarMesh";

impl App {
    pub(super) fn planar_mesh(&mut self, ids: &[hd::Id]) -> Changed {
        match self.planar_mesh_of(ids) {
            Ok((lines, changed)) => {
                let text: Vec<_> = lines.into_iter().map(|l| format!("{NAME}: {l}")).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => {
                let e = e.replace("PlanarSrf: ", "").replace("PlanarSrf", NAME);
                self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false)
            }
        }
    }

    fn planar_mesh_of(&mut self, ids: &[hd::Id]) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| self.scene.doc.objects.iter().find(|o| o.id == id.0))
            .map(|o| o.id_string())
            .collect();
        let (faces, said) = crate::app::effects_surfaces::planar_srf_faces(
            &self.scene.doc,
            &names,
            &self.picked_edge_curves,
        )?;
        let weld_tol = self.model_tolerance();
        let (mut shown, mut archives, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        let mut total = 0;
        for face in &faces {
            let Geometry::Solid(source) = face else {
                return Err("the planar area is not an exact face".into());
            };
            let (lo, hi) = crate::exact::tight_bounds(source)?;
            let diag = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
            let tol = diag * 10f64.powf(-2.5);
            if !(tol > 0.0 && tol.is_finite()) {
                return Err("the curves enclose no area".into());
            }
            let d = crate::exact::tessellate(NAME, source, tol / crate::exact::TOLERANCE_PX)?;
            let (mut v, mut t) = (Vec::new(), Vec::new());
            for f in &d.faces {
                let base = v.len() as u32;
                v.extend_from_slice(&f.vertices);
                t.extend(f.triangles.iter().map(|x| x.map(|i| i + base)));
            }
            let (points, slot) = weld(&v, weld_tol);
            let quads: Vec<[u32; 4]> = (t.iter())
                .map(|f| f.map(|i| slot[i as usize]))
                .filter(|[a, b, c]| a != b && b != c && a != c)
                .map(|[a, b, c]| [a, b, c, c])
                .collect();
            if quads.is_empty() {
                lines.push("a region gave no polygons; not meshed".into());
                continue;
            }
            total += quads.len();
            let (archive, mesh) = super::mesh_prims::Mesh {
                vertices: points,
                faces: quads,
            }
            .stored()?;
            archives.push(archive);
            shown.push(mesh);
        }
        if let Some(m) = said {
            lines.push(m.replace("PlanarSrf: ", "").replace("PlanarSrf", NAME));
        }
        let n = shown.len();
        if n == 0 {
            lines.push("nothing added".into());
            return Ok((lines, false));
        }
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let added = self.add_named("Mesh", shown, vec![None; n]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        added?;
        let es = if n == 1 { "" } else { "es" };
        lines.push(format!("added {n} planar mesh{es} of {total} triangles"));
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn meshes(a: &App) -> Vec<(Vec<P3>, Vec<[u32; 3]>)> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Mesh {
                    vertices,
                    triangles,
                } => Some((vertices.clone(), triangles.clone())),
                _ => None,
            })
            .collect()
    }

    fn area(v: &[P3], t: &[[u32; 3]]) -> f64 {
        let one = |t: &[u32; 3]| {
            let [a, b, c] = t.map(|i| v[i as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / 2.0
        };
        t.iter().map(|t| one(t).abs()).sum()
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// A square with a circle inside: one mesh with a round hole, its area the square's
    /// less the circle's (to the meshing distance), every vertex in the plane, every border
    /// vertex on a curve; the curves stay; one Undo removes it.
    #[test]
    fn planar_mesh_of_a_square_with_a_round_hole() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n10,10,0\n");
        typed(&mut a, "Circle\n5,5,0\n3\n");
        let before = a.scene.doc.objects.len();
        a.scene.selected = vec![0, 1];
        typed(&mut a, "PlanarMesh\n");
        assert!(
            said(&a).starts_with("PlanarMesh: added 1 planar mesh of "),
            "{}",
            said(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), before + 1, "the curves stay");
        let m = meshes(&a);
        assert_eq!(m.len(), 1);
        let (v, t) = &m[0];
        assert!(v.iter().all(|p| p[2] == 0.0));
        let hole = std::f64::consts::PI * 9.0;
        let got = area(v, t);
        assert!((got - (100.0 - hole)).abs() < 0.5, "{got}");
        assert!(
            got > 100.0 - hole - 1e-9,
            "the hole's polygon is inside the circle"
        );
        // No vertex inside the hole; the ones near it lie on the circle.
        for p in v {
            let r = ((p[0] - 5.0).powi(2) + (p[1] - 5.0).powi(2)).sqrt();
            // Single-precision vertices, as the document stores them.
            assert!(r > 3.0 - 1e-6, "{p:?} is in the hole");
        }
        let on_circle = v
            .iter()
            .filter(|p| (((p[0] - 5.0).powi(2) + (p[1] - 5.0).powi(2)).sqrt() - 3.0).abs() < 1e-6)
            .count();
        assert!(on_circle >= 8, "{on_circle}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), before);
    }

    /// An open curve is refused; nothing is added.
    #[test]
    fn planar_mesh_refuses_an_open_curve() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PlanarMesh\n");
        assert!(said(&a).starts_with("PlanarMesh: "), "{}", said(&a));
        assert!(said(&a).ends_with("nothing added"), "{}", said(&a));
        assert!(!said(&a).contains("PlanarSrf"), "{}", said(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
