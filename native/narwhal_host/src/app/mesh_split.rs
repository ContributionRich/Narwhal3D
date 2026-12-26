// SPDX-License-Identifier: GPL-3.0-or-later
//! SplitDisjointMesh (#1386): each unconnected piece of the selected meshes becomes a mesh
//! of its own. What is connected is `narwhal_pure_core::mesh_pieces`.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_pieces::pieces;

const NAME: &str = "SplitDisjointMesh";

impl App {
    /// Runs this module's command by name.
    pub(super) fn mesh_split_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-', '!']);
        if !word.eq_ignore_ascii_case(NAME) {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let (message, changed) = match self.split_disjoint_selected() {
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

    /// Replaces each selected mesh of several pieces by one mesh per piece, with all the
    /// attributes of the source, as ONE Undo step. A connected mesh and any other object are
    /// named and stay as they are. The pieces are selected afterwards.
    fn split_disjoint_selected(&mut self) -> Result<(Vec<String>, bool), String> {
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
        let mut split = Vec::new();
        let mut keep = Vec::new();
        for (id, mesh) in picked {
            let name = self.label_of(id);
            if !mesh {
                lines.push(format!("{NAME}: '{name}' is not a mesh; not changed"));
                keep.push(id.0);
                continue;
            }
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
            let (vertices, faces) = doc.mesh_faces(id).map_err(err)?;
            let (piece, count) = pieces(&vertices, &faces);
            if count < 2 {
                lines.push(format!("{NAME}: '{name}' is one piece; not changed"));
                keep.push(id.0);
                continue;
            }
            let attributes = &doc.object(id).ok_or("no such object")?.attributes;
            let mut parts = Vec::new();
            for bytes in doc.mesh_piece_archives(id, &piece, count).map_err(err)? {
                let mut part = doc.new_object(bytes, attributes.layer).map_err(err)?;
                part.attributes = attributes.clone();
                keep.push(part.id.0);
                parts.push(part);
            }
            lines.push(format!("{NAME}: split '{name}' into {count} meshes"));
            split.push((id, parts));
        }
        if split.is_empty() {
            return Ok((lines, false));
        }
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(NAME, |t| {
                for (id, parts) in split {
                    t.delete_object(id)?;
                    for part in parts {
                        t.add_object(part)?;
                    }
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = keep;
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    const BOX: [[u32; 4]; 6] = [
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

    /// The corners of a 2 x 3 x 4 box moved by `x`.
    fn corners(x: f64) -> Vec<[f64; 3]> {
        let c = [[0., 0.], [2., 0.], [2., 3.], [0., 3.]];
        (0..8)
            .map(|i| [x + c[i % 4][0], c[i % 4][1], if i < 4 { 0.0 } else { 4.0 }])
            .collect()
    }

    /// Boxes at `at` stored as one mesh.
    fn boxes(at: &[f64]) -> (Vec<[f64; 3]>, Vec<[u32; 4]>) {
        let v = at.iter().flat_map(|x| corners(*x)).collect();
        let f = (0..at.len() as u32)
            .flat_map(|k| BOX.map(|f| f.map(|i| i + 8 * k)))
            .collect();
        (v, f)
    }

    /// Adds a mesh with exactly these faces.
    fn add(a: &mut App, (vertices, faces): &(Vec<[f64; 3]>, Vec<[u32; 4]>)) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(vertices, faces).unwrap());
        let triangles = faces
            .iter()
            .flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]])
            .collect();
        let g = Geometry::Mesh {
            vertices: vertices.clone(),
            triangles,
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// The stored vertices and faces of every object, in document order.
    type Stored = (Vec<[f64; 3]>, Vec<[u32; 4]>);

    fn stored(a: &App) -> Vec<Stored> {
        let ids: Vec<_> = doc(a).object_ids().to_vec();
        ids.iter()
            .map(|id| doc(a).mesh_faces(*id).unwrap())
            .collect()
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// Two boxes in one mesh, and three in another, become five meshes of six faces each in
    /// one Undo step, with every attribute of their source.
    #[test]
    fn split_disjoint_mesh_makes_one_mesh_of_every_piece() {
        needs_opennurbs();
        let mut a = app();
        let both = add(&mut a, &boxes(&[0.0, 10.0]));
        add(&mut a, &boxes(&[20.0, 30.0, 40.0]));
        let mut o = doc(&a).object(both).unwrap().clone();
        o.attributes.name = "Pair".into();
        o.attributes.color_source = 1;
        o.attributes.color = [200, 30, 40, 255];
        o.attributes.user_strings = vec![("Part".into(), "7".into())];
        let attributes = o.attributes.clone();
        let h = a.history.authority.as_mut().unwrap();
        h.step("attributes", |t| t.replace_object(o)).unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0, 1];
        let steps = doc(&a).undo_count();
        typed(&mut a, "SplitDisjointMesh\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("SplitDisjointMesh: split 'Pair' into 2 meshes"),
            "{t}"
        );
        assert!(t.contains("into 3 meshes"), "{t}");
        assert_eq!(doc(&a).undo_count(), steps + 1);
        let want = [0.0, 10.0, 20.0, 30.0, 40.0].map(|x| (corners(x), BOX.to_vec()));
        assert_eq!(stored(&a), want);
        let ids = doc(&a).object_ids().to_vec();
        for id in &ids[..2] {
            assert_eq!(doc(&a).object(*id).unwrap().attributes, attributes);
        }
        // Drawn as stored, in the source's colour, and selected.
        let shown = &a.scene.doc.objects;
        assert_eq!(shown.len(), 5);
        assert_eq!(shown[1].color, [200, 30, 40, 255]);
        for (o, (v, _)) in shown.iter().zip(&want) {
            let Geometry::Mesh {
                vertices,
                triangles,
            } = &o.geometry
            else {
                panic!("{:?}", o.geometry)
            };
            assert_eq!((vertices, triangles.len()), (v, 12));
        }
        assert_eq!(a.scene.selected.len(), 5);
        typed(&mut a, "Undo\n");
        assert_eq!(
            stored(&a),
            [boxes(&[0.0, 10.0]), boxes(&[20.0, 30.0, 40.0])]
        );
        assert_eq!(doc(&a).object(both).unwrap().attributes, attributes);
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// A connected mesh and an object that is no mesh are named and left alone, without an
    /// Undo step. The toolbar button splits a mesh picked together with them.
    #[test]
    fn split_disjoint_mesh_reports_what_it_leaves_alone() {
        needs_opennurbs();
        let mut a = app();
        let one = add(&mut a, &boxes(&[0.0]));
        typed(&mut a, "Line\n0,0,9\n5,0,9\n");
        let line = hd::Id(a.scene.doc.objects[1].id);
        a.scene.selected = vec![0, 1];
        let steps = doc(&a).undo_count();
        typed(&mut a, "SplitDisjointMesh\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("is one piece; not changed"), "{t}");
        assert!(t.contains("is not a mesh; not changed"), "{t}");
        assert_eq!(doc(&a).undo_count(), steps, "no Undo step for nothing");
        assert_eq!(doc(&a).object_ids(), [one, line]);
        add(&mut a, &boxes(&[10.0, 20.0]));
        a.scene.selected = vec![0, 1, 2];
        a.run_chrome_command("splitdisjointmesh");
        assert!(last(&a).contains("into 2 meshes"), "{}", last(&a));
        let ids = doc(&a).object_ids();
        assert_eq!((ids.len(), &ids[..2]), (4, &[one, line][..]));
        assert_eq!(a.scene.selected.len(), 4, "what stayed is still selected");
    }

    /// With nothing selected the command asks, and Enter runs it on what was picked.
    #[test]
    fn split_disjoint_mesh_asks_for_a_mesh() {
        needs_opennurbs();
        let mut a = app();
        add(&mut a, &boxes(&[0.0, 10.0]));
        a.scene.selected.clear();
        typed(&mut a, "SplitDisjointMesh\n");
        assert_eq!(
            a.pick_for_prompt().as_deref(),
            Some("Select meshes to split:")
        );
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{name}\n\n"));
        assert!(last(&a).contains("into 2 meshes"), "{}", last(&a));
        assert_eq!(doc(&a).object_ids().len(), 2);
    }
}
