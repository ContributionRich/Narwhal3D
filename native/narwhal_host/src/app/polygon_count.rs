//! SPDX-License-Identifier: GPL-3.0-or-later
//! PolygonCount (#1456): how many polygons the selected meshes have, as they are stored.
//! Surfaces, polysurfaces and solids have no polygons of their own: the triangles they are
//! drawn with are reported apart and called display mesh. Nothing in the document changes.
//!
//! OURS: the wording, and that a block instance counts as another object.
use super::*;

/// `n` and the word for it, with an `s` where it is not one.
fn count(n: usize, word: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    match word {
        "mesh" if n != 1 => format!("{n} meshes"),
        _ => format!("{n} {word}{s}"),
    }
}

impl App {
    pub(super) fn polygon_count(&mut self, ids: &[hd::Id]) -> Changed {
        let text = match self.polygon_count_of(ids) {
            Ok(lines) => {
                let named = |l: String| format!("PolygonCount: {l}");
                lines.into_iter().map(named).collect::<Vec<_>>().join("\n")
            }
            Err(e) => format!("PolygonCount: {e}"),
        };
        self.curve_tool_end(text, false)
    }

    fn polygon_count_of(&mut self, ids: &[hd::Id]) -> Result<Vec<String>, String> {
        self.ensure_authority()?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (mut meshes, mut triangles, mut quads, mut ngons) = (0, 0, 0, 0);
        let (mut surfaces, mut drawn, mut others) = (0, 0, 0);
        for id in ids {
            let mut objects = self.scene.doc.objects.iter();
            let Some(k) = objects.position(|o| o.id == id.0) else {
                continue;
            };
            match &self.scene.doc.objects[k].geometry {
                Geometry::Mesh { .. } => {
                    let err = |e: hd::Error| e.message().trim().to_string();
                    let (t, q) = doc.mesh_face_counts(*id).map_err(err)?;
                    meshes += 1;
                    triangles += t as usize;
                    quads += q as usize;
                    ngons += doc.mesh_ngon_count(*id).map_err(err)? as usize;
                }
                Geometry::Brep { .. } | Geometry::Solid(_) => {
                    surfaces += 1;
                    let owner = &self.scene.shaded.owner;
                    drawn += owner.iter().filter(|o| **o as usize == k).count();
                }
                _ => others += 1,
            }
        }
        let mut lines = Vec::new();
        if meshes == 0 {
            lines.push("no mesh objects".to_string());
        } else {
            let mut line = format!(
                "{}, {}: {}, {}",
                count(meshes, "mesh"),
                count(triangles + quads, "face"),
                count(quads, "quad"),
                count(triangles, "triangle")
            );
            if ngons > 0 {
                line += &format!("; {} made of these faces", count(ngons, "n-gon"));
            }
            lines.push(line);
        }
        if surfaces > 0 {
            lines.push(format!(
                "display mesh of {}, not geometry: {}",
                count(surfaces, "surface or solid object"),
                count(drawn, "triangle")
            ));
        }
        if others > 0 {
            lines.push(format!("{} ignored", count(others, "other object")));
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    const SQUARE: [P3; 4] = [[0., 0., 0.], [2., 0., 0.], [2., 2., 0.], [0., 2., 0.]];

    /// Adds a mesh with exactly these faces.
    fn mesh(a: &mut App, bytes: std::sync::Arc<[u8]>, faces: &[[u32; 4]]) {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive = Some(bytes);
        let g = Geometry::Mesh {
            vertices: SQUARE.to_vec(),
            triangles: crate::app::meshcmds::drawn(faces),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// What the command says with these objects selected; the document stays as it is.
    fn counted(a: &mut App, selected: &[u32]) -> String {
        let (n, objects) = (undos(a), a.scene.doc.objects.clone());
        a.scene.selected = selected.to_vec();
        a.hud.cmd.message("before");
        typed(a, "PolygonCount\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(undos(a), n);
        assert_eq!(a.scene.doc.objects, objects);
        assert_eq!(a.scene.selected, selected, "the selection stays");
        let t = a.hud.cmd.transcript().join("\n");
        let said = t.rsplit("before\n").next().unwrap();
        let answer = |l: &&str| l.starts_with("PolygonCount: ") && !l.contains("Report how");
        said.lines().filter(answer).collect::<Vec<_>>().join("\n")
    }

    /// Acceptance 1: the box of 2 by 2 by 2 faces.
    #[test]
    fn polygon_count_of_a_mesh_box() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=2\nZCount=2\n0,0,0\n2,3,0\n4\n",
        );
        assert_eq!(
            counted(&mut a, &[0]),
            "PolygonCount: 1 mesh, 24 faces: 24 quads, 0 triangles"
        );
    }

    /// Acceptance 2: two meshes; and an n-gon where the mesh has one.
    #[test]
    fn polygon_count_adds_up_the_meshes() {
        let mut a = app();
        let quad = [[0, 1, 2, 3]];
        let triangle = [[0, 1, 2, 2]];
        let two = [[0, 1, 2, 2], [0, 2, 3, 3]];
        mesh(&mut a, hd::build::mesh(&SQUARE, &quad).unwrap(), &quad);
        let bytes = hd::build::mesh(&SQUARE, &triangle).unwrap();
        mesh(&mut a, bytes, &triangle);
        let bytes = hd::build::mesh(&SQUARE, &two).unwrap();
        let bytes = hd::testing::mesh_with_normals(&bytes, &[0, 1, 2, 3], &[0, 1]).unwrap();
        mesh(&mut a, bytes, &two);
        assert_eq!(
            counted(&mut a, &[0, 1]),
            "PolygonCount: 2 meshes, 2 faces: 1 quad, 1 triangle"
        );
        assert_eq!(
            counted(&mut a, &[1, 2]),
            "PolygonCount: 2 meshes, 3 faces: 0 quads, 3 triangles; 1 n-gon made of these faces"
        );
    }

    /// Acceptance 3: a curve only.
    #[test]
    fn polygon_count_without_a_mesh() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        assert_eq!(
            counted(&mut a, &[0]),
            "PolygonCount: no mesh objects\nPolygonCount: 1 other object ignored"
        );
    }

    /// A surface is reported apart, by what it is drawn with.
    #[test]
    fn polygon_count_calls_a_surface_a_display_mesh() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n10,0,0\n12,3,0\n4\n",
        );
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,0,0\n0,4,0\n");
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Brep { .. }
        ));
        let of = |k: u32| a.scene.shaded.owner.iter().filter(|o| **o == k).count();
        let n = of(0);
        assert!(n >= 2 && n != a.scene.shaded.owner.len());
        assert_eq!(
            counted(&mut a, &[0, 1, 2, 3]),
            format!(
                "PolygonCount: 1 mesh, 6 faces: 6 quads, 0 triangles\n\
                 PolygonCount: display mesh of 1 surface or solid object, not geometry: \
                 {n} triangles\n\
                 PolygonCount: 2 other objects ignored"
            )
        );
        assert!(counted(&mut a, &[0]).starts_with("PolygonCount: no mesh objects\n"));
    }

    /// Without a selection the command asks for objects.
    #[test]
    fn polygon_count_asks_for_objects() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,3,0\n4\n",
        );
        a.scene.selected.clear();
        typed(&mut a, "PolygonCount\n");
        assert_eq!(a.prompt(), "Select objects to count polygons of:");
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert_eq!(last, "PolygonCount: 1 mesh, 6 faces: 6 quads, 0 triangles");
    }
}
