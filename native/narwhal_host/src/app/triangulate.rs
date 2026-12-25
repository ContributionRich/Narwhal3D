// SPDX-License-Identifier: GPL-3.0-or-later
//! TriangulateMesh (#1384): every quad of the selected meshes becomes two triangles in the
//! stored openNURBS mesh. How a quad is cut is `narwhal_pure_core::mesh_quads`.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_quads::cut;

const NAME: &str = "TriangulateMesh";

impl App {
    /// Runs this module's command by name.
    pub(super) fn triangulate_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-', '!']);
        if !word.eq_ignore_ascii_case(NAME) {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let (message, changed) = match self.triangulate_selected() {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("{NAME}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    /// Splits the quads of the selected meshes as ONE Undo record. A mesh without quads and
    /// any other object are named and stay as they are.
    fn triangulate_selected(&mut self) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let picked: Vec<(hd::Id, bool)> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| (hd::Id(o.id), matches!(o.geometry, Geometry::Mesh { .. })))
            .collect();
        if picked.is_empty() {
            return Err("select meshes first".into());
        }
        let mut lines = Vec::new();
        let mut edits = Vec::new();
        let mut shown = Vec::new();
        for (id, mesh) in picked {
            let name = self.label_of(id);
            if !mesh {
                lines.push(format!("{NAME}: '{name}' is not a mesh; not changed"));
                continue;
            }
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
            let (vertices, faces) = doc.mesh_faces(id).map_err(err)?;
            // A triangle repeats its last index.
            let quads = (0..).zip(&faces).filter(|(_, f)| f[2] != f[3]);
            let cuts: Vec<_> = quads
                .map(|(k, f)| (k, cut(&f.map(|v| vertices[v as usize]))))
                .collect();
            if cuts.is_empty() {
                lines.push(format!("{NAME}: '{name}' has no quads; not changed"));
                continue;
            }
            let bytes = doc.split_quads_archive(id, &cuts).map_err(err)?;
            let hd::display::DisplayGeometry::Mesh { triangles, .. } =
                hd::display::decode(&bytes).map_err(err)?
            else {
                return Err(format!("'{name}' cannot be shown"));
            };
            lines.push(format!(
                "{NAME}: split {} {} of '{name}'",
                cuts.len(),
                if cuts.len() == 1 { "quad" } else { "quads" }
            ));
            edits.push((id.0, bytes));
            shown.push((id, triangles));
        }
        if edits.is_empty() {
            return Ok((lines, false));
        }
        let names: Vec<String> = shown
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        self.history.authority.as_mut().expect("read").pending_edits = edits;
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let new = shown.iter().find(|(k, _)| k.0 == *id);
                if let (Geometry::Mesh { triangles, .. }, Some((_, new))) = (g, new) {
                    triangles.clone_from(new);
                }
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        // The caller rebuilds the scene for a changed document, which clears the selection.
        if r.is_ok() {
            self.scene.keep_after_rebuild = self.scene.selected_ids();
        }
        r.map(|_| (lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use std::collections::HashMap;

    /// A 2 x 2 x 2 cube of six quads with their normals outward.
    const CORNERS: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [0., 2., 0.],
        [0., 0., 2.],
        [2., 0., 2.],
        [2., 2., 2.],
        [0., 2., 2.],
    ];
    const FACES: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    /// Adds a mesh with exactly these faces (quads stay quads), selected.
    fn add(a: &mut App, vertices: &[[f64; 3]], faces: &[[u32; 4]]) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(vertices, faces).unwrap());
        let mut triangles = Vec::new();
        for f in faces {
            triangles.push([f[0], f[1], f[2]]);
            if f[2] != f[3] {
                triangles.push([f[0], f[2], f[3]]);
            }
        }
        let g = Geometry::Mesh {
            vertices: vertices.to_vec(),
            triangles,
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let k = a.scene.doc.objects.len() - 1;
        a.scene.selected.push(k as u32);
        hd::Id(a.scene.doc.objects[k].id)
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn stored(a: &App, id: hd::Id) -> Vec<[u32; 4]> {
        let bytes = doc(a).geometry_archive(id).unwrap();
        hd::testing::mesh_parts(&bytes).unwrap().faces
    }

    fn drawn(a: &App, k: usize) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => (vertices.clone(), triangles.clone()),
            g => panic!("{g:?}"),
        }
    }

    /// (area, signed volume, every edge used exactly once each way) of drawn triangles.
    fn measured((v, t): &(Vec<[f64; 3]>, Vec<[u32; 3]>)) -> (f64, f64, bool) {
        let (mut area, mut volume) = (0.0, 0.0);
        let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
        for f in t {
            let [a, b, c] = f.map(|i| v[i as usize]);
            let u: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
            let w: [f64; 3] = std::array::from_fn(|i| c[i] - a[i]);
            let n = [
                u[1] * w[2] - u[2] * w[1],
                u[2] * w[0] - u[0] * w[2],
                u[0] * w[1] - u[1] * w[0],
            ];
            area += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0;
            volume += (a[0] * n[0] + a[1] * n[1] + a[2] * n[2]) / 6.0;
            for k in 0..3 {
                *edges.entry((f[k], f[(k + 1) % 3])).or_default() += 1;
            }
        }
        let closed = edges
            .iter()
            .all(|((a, b), n)| *n == 1 && edges.get(&(*b, *a)) == Some(&1));
        (area, volume, closed)
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// A cube of six quads becomes twelve triangles of the same area, closed and outward,
    /// together with a leaning box in the same Undo step. The picture is what is stored.
    #[test]
    fn triangulate_mesh_splits_every_quad_in_one_undo() {
        needs_opennurbs();
        let mut a = app();
        let cube = add(&mut a, &CORNERS, &FACES);
        // Leaning in x and y: every side is a parallelogram with unequal diagonals.
        let leaning = CORNERS.map(|[x, y, z]| [x + y / 2.0 + z / 2.0 + 10.0, y, z]);
        let other = add(&mut a, &leaning, &FACES);
        a.scene.selected = vec![0, 1];
        let before = [measured(&drawn(&a, 0)), measured(&drawn(&a, 1))];
        let (area, volume, closed) = before[0];
        assert!((area - 24.0).abs() < 1e-12 && (volume - 8.0).abs() < 1e-12 && closed);
        let steps = doc(&a).undo_count();
        typed(&mut a, "TriangulateMesh\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert_eq!(t.matches("TriangulateMesh: split 6 quads of '").count(), 2);
        assert_eq!(doc(&a).undo_count(), steps + 1);
        for (k, id) in [(0, cube), (1, other)] {
            assert_eq!(doc(&a).mesh_face_counts(id).unwrap(), (12, 0));
            let now = drawn(&a, k);
            assert_eq!(now.1.len(), 12);
            let (area, volume, closed) = measured(&now);
            assert!((area - before[k].0).abs() < 1e-12, "{area}");
            assert!((volume - before[k].1).abs() < 1e-12, "{volume}");
            assert!(closed, "{now:?}");
            let faces: Vec<_> = now.1.iter().map(|f| [f[0], f[1], f[2], f[2]]).collect();
            assert_eq!(stored(&a, id), faces, "drawn as stored");
        }
        assert_eq!(drawn(&a, 0).0, CORNERS, "no vertex moved");
        assert_eq!(a.scene.selected, [0, 1], "the selection stays");
        let now = drawn(&a, 1);
        a.refresh_display().unwrap();
        assert_eq!(drawn(&a, 1), now);
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, cube), FACES);
        assert_eq!(stored(&a, other), FACES, "one Undo for both");
        assert_eq!(measured(&drawn(&a, 0)), before[0]);
    }

    /// Triangle meshes and other objects are named and left alone, without an Undo step; a
    /// mesh picked together with them is still split. The toolbar button runs the command.
    #[test]
    fn triangulate_mesh_reports_what_it_leaves_alone() {
        needs_opennurbs();
        let mut a = app();
        let triangle = [[0, 1, 2, 2], [0, 2, 3, 3]];
        let id = add(&mut a, &CORNERS[..4], &triangle);
        let steps = doc(&a).undo_count();
        typed(&mut a, "TriangulateMesh\n");
        assert!(
            last(&a).contains("has no quads; not changed"),
            "{}",
            last(&a)
        );
        assert_eq!(stored(&a, id), triangle);
        assert_eq!(doc(&a).undo_count(), steps, "no Undo step for nothing");
        typed(&mut a, "Box\n20,0,0\n23,4,0\n2\n");
        let solid = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![solid];
        let steps = doc(&a).undo_count();
        typed(&mut a, "TriangulateMesh\n");
        assert!(
            last(&a).contains("is not a mesh; not changed"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), steps);
        let mixed = add(&mut a, &CORNERS, &[[0, 3, 2, 1], [0, 1, 5, 5]]);
        a.scene.selected = vec![solid, solid + 1];
        a.run_chrome_command("triangulatemesh");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("TriangulateMesh: split 1 quad of '"), "{t}");
        assert_eq!(doc(&a).mesh_face_counts(mixed).unwrap(), (3, 0));
    }

    /// With nothing selected the command asks, and Enter runs it on what was picked.
    #[test]
    fn triangulate_mesh_asks_for_a_mesh() {
        needs_opennurbs();
        let mut a = app();
        let id = add(&mut a, &CORNERS, &FACES);
        a.scene.selected.clear();
        typed(&mut a, "TriangulateMesh\n");
        assert_eq!(
            a.pick_for_prompt().as_deref(),
            Some("Select meshes to triangulate:")
        );
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{name}\n\n"));
        assert!(last(&a).contains("split 6 quads"), "{}", last(&a));
        assert_eq!(doc(&a).mesh_face_counts(id).unwrap(), (12, 0));
    }
}
