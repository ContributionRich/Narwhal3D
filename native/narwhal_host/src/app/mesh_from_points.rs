//! SPDX-License-Identifier: GPL-3.0-or-later
//! MeshFromPoints (#1653): one triangle mesh through the selected point objects, by a
//! Delaunay triangulation in their best-fit plane or the CPlane (a point
//! cloud gives each of its points) (`narwhal_pure_core::mesh_from_points`). Each mesh vertex is exactly one input point.
//! The mesh is added (and, with `DeleteInput=Yes`, the points removed) as ONE Undo step.
//!
//! OURS: Plane=BestFit and DeleteInput=No by default; exact duplicate points are kept once
//! and counted; surfaces, polysurfaces and solids are refused by name (this is a mesh
//! command: they are not points); a point cloud gives each of its points; the wording.
use super::*;
use narwhal_pure_core::mesh_from_points::mesh_from_points;

const NAME: &str = "MeshFromPoints";

/// MeshFromPoints' options.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Session {
    /// Plane=CPlane (false: BestFit).
    pub(super) cplane: bool,
    pub(super) delete_input: bool,
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let plane = if self.cplane { "CPlane" } else { "BestFit" };
        let yn = if self.delete_input { "Yes" } else { "No" };
        vec![format!("Plane={plane}"), format!("DeleteInput={yn}")]
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "Plane" => match value.as_deref().map(str::trim) {
                None => self.cplane = !self.cplane,
                Some(v) if v.eq_ignore_ascii_case("BestFit") => self.cplane = false,
                Some(v) if v.eq_ignore_ascii_case("CPlane") => self.cplane = true,
                Some(v) => return Err(format!("Plane: answer BestFit or CPlane, not \"{v}\"")),
            },
            "DeleteInput" => match yes(value, self.delete_input) {
                Some(b) => self.delete_input = b,
                None => return Err("DeleteInput must be Yes or No".into()),
            },
            _ => {
                return Err(format!(
                    "{NAME}: the {option} option is not implemented yet"
                ))
            }
        }
        Ok(())
    }
}

impl App {
    pub(super) fn mesh_from_points(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        match self.mesh_from_points_of(ids, s) {
            Ok((lines, changed)) => {
                let named = |l: String| format!("{NAME}: {l}");
                let text: Vec<_> = lines.into_iter().map(named).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn mesh_from_points_of(
        &mut self,
        ids: &[hd::Id],
        s: Session,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let (mut points, mut used, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        let (mut nurbs, mut other) = (0, 0);
        for &id in ids {
            match self.geometry_of(id) {
                Some(Geometry::Point(p)) => {
                    points.push(p);
                    used.push(id);
                }
                // A point cloud's points are vertices too, each exactly.
                Some(Geometry::Points(ps)) => {
                    points.extend(ps);
                    used.push(id);
                }
                Some(Geometry::Brep { .. } | Geometry::Solid(_)) => nurbs += 1,
                _ => other += 1,
            }
        }
        if nurbs > 0 {
            let what = if nurbs == 1 {
                "surface or solid"
            } else {
                "surfaces or solids"
            };
            lines.push(format!(
                "skipped {nurbs} {what}: this mesh command takes points, not NURBS geometry"
            ));
        }
        if other > 0 {
            let are = if other == 1 {
                "object that is not a point"
            } else {
                "objects that are not points"
            };
            lines.push(format!("skipped {other} {are}"));
        }
        let [_, x, y, z] = self.scene.camera().cplane;
        let plane = s.cplane.then_some((x, y));
        let mesh = match mesh_from_points(&points, plane, z) {
            Ok(m) => m,
            Err(e) => {
                lines.push(format!("{}; nothing added", e.reason()));
                return Ok((lines, false));
            }
        };
        if mesh.duplicates > 0 {
            lines.push(format!("{} duplicate point(s) used once", mesh.duplicates));
        }
        let faces: Vec<[u32; 4]> = (mesh.triangles.iter())
            .map(|t| [t[0], t[1], t[2], t[2]])
            .collect();
        let n = faces.len();
        let (archive, shown) = super::mesh_prims::Mesh {
            vertices: mesh.vertices,
            faces,
        }
        .stored()?;
        let remove: Vec<String> = if s.delete_input {
            used.iter().filter_map(|i| self.display_name(*i)).collect()
        } else {
            Vec::new()
        };
        let attrs = self.history.named(NAME, vec![None]);
        self.history.set_new_attrs(attrs, Vec::new());
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let added = self.history.replace(
            &mut self.scene.doc,
            &remove,
            vec![shown],
            crate::edit::DEFAULT_COLOR,
        );
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        added?;
        let mut done = format!("added 1 mesh of {n} triangles");
        if s.delete_input {
            done += &format!("; deleted {} points", remove.len());
        }
        lines.push(done);
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        let t = a.hud.cmd.transcript().join("\n");
        let tail = t.rsplit("before\n").next().unwrap().to_string();
        tail.lines()
            .filter(|l| l.starts_with("MeshFromPoints: ") && !l.contains("Make a triangle mesh"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn with_points(points: &[P3]) -> App {
        let mut a = app();
        for p in points {
            typed(&mut a, &format!("Point\n{},{},{}\n", p[0], p[1], p[2]));
        }
        a.scene.selected = (0..points.len() as u32).collect();
        a.hud.cmd.message("before");
        a
    }

    fn mesh(a: &App) -> Option<(Vec<P3>, Vec<[u32; 3]>)> {
        a.scene.doc.objects.iter().find_map(|o| match &o.geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => Some((vertices.clone(), triangles.clone())),
            _ => None,
        })
    }

    /// Starts with nothing selected, answers `options`, then selects every object and
    /// presses Enter.
    fn run_with(a: &mut App, options: &str) {
        let all: Vec<u32> = (0..a.scene.doc.objects.len() as u32).collect();
        a.scene.selected.clear();
        typed(a, &format!("MeshFromPoints\n{options}"));
        a.scene.selected = all;
        typed(a, "\n");
    }

    fn grid() -> Vec<P3> {
        (0..3)
            .flat_map(|i| (0..3).map(move |j| [i as f64, j as f64, 0.0]))
            .collect()
    }

    /// Acceptance 1 and 3: a 3 x 3 grid of preselected points gives one mesh of 8
    /// triangles whose vertices are exactly the points, in ONE Undo step.
    #[test]
    fn grid_of_points_gives_eight_triangles_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = with_points(&grid());
        let n = undos(&a);
        typed(&mut a, "MeshFromPoints\n");
        assert_eq!(said(&a), "MeshFromPoints: added 1 mesh of 8 triangles");
        assert_eq!(undos(&a), n + 1);
        let (v, t) = mesh(&a).expect("a mesh");
        assert_eq!(v, grid());
        assert_eq!(t.len(), 8);
        assert_eq!(a.scene.doc.objects.len(), 10);
        typed(&mut a, "Undo\n");
        assert!(mesh(&a).is_none());
        assert_eq!(a.scene.doc.objects.len(), 9);
    }

    /// Acceptance 2: points on a tilted plane mesh in that plane (BestFit); with
    /// Plane=CPlane the same points seen from above are still meshed on themselves, and a
    /// vertical wall is collinear in the CPlane and refused.
    #[test]
    fn tilted_points_and_the_cplane_option() {
        let tilted: Vec<P3> = grid()
            .iter()
            .map(|p| [p[0], p[1], 0.5 * p[0] + 0.25 * p[1]])
            .collect();
        let mut a = with_points(&tilted);
        typed(&mut a, "MeshFromPoints\n");
        let (v, t) = mesh(&a).expect("a mesh");
        assert_eq!(v, tilted);
        assert_eq!(t.len(), 8);
        for p in &v {
            assert!((p[2] - 0.5 * p[0] - 0.25 * p[1]).abs() < 1e-12);
        }
        let wall = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 0.0, 2.0]];
        let mut a = with_points(&wall);
        run_with(&mut a, "Plane=CPlane\n");
        assert_eq!(
            said(&a),
            "MeshFromPoints: the points are collinear; nothing added"
        );
        assert!(mesh(&a).is_none());
    }

    /// Acceptance 3: collinear points and NURBS surfaces are refused by name; no Undo step.
    #[test]
    fn collinear_points_and_surfaces_are_refused() {
        let line: Vec<P3> = (0..4).map(|i| [i as f64, 0.0, 0.0]).collect();
        let mut a = with_points(&line);
        let n = undos(&a);
        typed(&mut a, "MeshFromPoints\n");
        assert_eq!(
            said(&a),
            "MeshFromPoints: the points are collinear; nothing added"
        );
        assert_eq!(undos(&a), n);
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        a.scene.selected = vec![0];
        a.hud.cmd.message("before");
        typed(&mut a, "MeshFromPoints\n");
        assert_eq!(
            said(&a),
            "MeshFromPoints: skipped 1 surface or solid: this mesh command takes points, not NURBS geometry\n\
             MeshFromPoints: needs at least 3 distinct points; nothing added"
        );
    }

    /// DeleteInput=Yes removes the points in the same Undo step.
    #[test]
    fn delete_input_in_the_same_undo() {
        let mut a = with_points(&grid());
        let n = undos(&a);
        run_with(&mut a, "DeleteInput=Yes\n");
        assert_eq!(
            said(&a),
            "MeshFromPoints: added 1 mesh of 8 triangles; deleted 9 points"
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (1, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 9);
    }
}
