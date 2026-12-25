// SPDX-License-Identifier: GPL-3.0-or-later
//! FillMeshHoles (#1225): triangles on the holes of the selected meshes, added to their
//! stored openNURBS meshes.
use super::{App, Changed};
use crate::authority::NewAttrs;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_holes::{fill_holes, Open, Unclear, MAX_EDGES};
use std::sync::Arc;

/// One filled mesh: its object, exact archive and picture.
struct Filled {
    id: hd::Id,
    archive: Arc<[u8]>,
    shown: Geometry,
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// Fills the holes of the meshes among `ids` as ONE Undo record: in place, or with
    /// `keep` as new meshes on the same layers. What is not changed is named.
    pub(super) fn fill_mesh_holes(&mut self, ids: &[hd::Id], keep: bool) -> Changed {
        let mut lines = Vec::new();
        let mut filled: Vec<Filled> = Vec::new();
        for &id in ids {
            if filled.iter().any(|f| f.id == id) {
                continue;
            }
            match self.filled_mesh(id) {
                Ok((line, new)) => {
                    lines.push(line);
                    filled.extend(new);
                }
                Err(e) => lines.push(format!("'{}' {e}; not changed", self.label_of(id))),
            }
        }
        let changed = !filled.is_empty();
        if changed {
            if let Err(e) = self.store_filled(filled, keep) {
                return self.curve_tool_end(format!("FillMeshHoles: {e}; nothing changed"), false);
            }
            if keep {
                lines.push("the originals are kept".into());
            }
        }
        let lines: Vec<String> = lines
            .iter()
            .map(|l| format!("FillMeshHoles: {l}"))
            .collect();
        self.curve_tool_end(lines.join("\n"), changed)
    }

    /// What to say about one object, and its filled mesh if anything was filled.
    fn filled_mesh(&self, id: hd::Id) -> Result<(String, Option<Filled>), String> {
        let Some(Geometry::Mesh {
            vertices,
            mut triangles,
        }) = self.geometry_of(id)
        else {
            return Err("is not a mesh".into());
        };
        let f = fill_holes(&vertices, &triangles).map_err(|Unclear| {
            "has faces beside a hole that disagree or share an edge with two others; \
             try UnifyMeshNormals"
                .to_string()
        })?;
        let name = self.label_of(id);
        let left = |why: Open| f.open.iter().filter(|o| **o == why).count();
        let mut open = String::new();
        if left(Open::Overlap) > 0 {
            open += &format!(
                "; {} left open, where new faces would overlap others",
                count(left(Open::Overlap), "border")
            );
        }
        if left(Open::TooLong) > 0 {
            open += &format!(
                "; {} of more than {MAX_EDGES} edges left open",
                count(left(Open::TooLong), "border")
            );
        }
        if f.filled == 0 {
            let line = format!("'{name}' has no hole to fill; not changed{open}");
            return Ok((line, None));
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let archive = doc
            .mesh_archive_with_triangles(id, vertices.len(), &f.faces)
            .map_err(|e| format!("cannot be read: {}", e.message().trim()))?;
        let line = format!(
            "filled {} of '{name}' with {}{open}",
            count(f.filled, "hole"),
            count(f.faces.len(), "face")
        );
        triangles.extend(f.faces);
        let shown = Geometry::Mesh {
            vertices,
            triangles,
        };
        Ok((line, Some(Filled { id, archive, shown })))
    }

    fn store_filled(&mut self, filled: Vec<Filled>, keep: bool) -> Result<(), String> {
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let layers: Vec<_> = filled.iter().map(|f| self.layer_id_of(f.id)).collect();
        let names: Vec<String> = filled
            .iter()
            .filter_map(|f| self.display_name(f.id))
            .collect();
        let color = |id: hd::Id| self.scene.doc.objects.iter().find(|o| o.id == id.0);
        let color = color(filled[0].id).map_or([0; 4], |o| o.color);
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let stored = if keep {
            a.pending_archives = filled.iter().map(|f| f.archive.clone()).collect();
            a.pending_attrs = layers
                .into_iter()
                .map(|layer| NewAttrs {
                    layer,
                    ..Default::default()
                })
                .collect();
            let shown = filled.into_iter().map(|f| f.shown).collect();
            self.history
                .replace(&mut self.scene.doc, &[], shown, color)
                .map(drop)
        } else {
            a.pending_edits = filled.iter().map(|f| (f.id.0, f.archive.clone())).collect();
            self.history
                .modify_each(&mut self.scene.doc, &names, |id, g| {
                    if let Some(f) = filled.iter().find(|f| f.id.0 == *id) {
                        g.clone_from(&f.shown);
                    }
                    Ok(())
                })
                .map(drop)
        };
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
            a.pending_edits.clear();
        }
        stored
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    const CORNERS: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 3., 0.],
        [0., 3., 0.],
        [0., 0., 4.],
        [2., 0., 4.],
        [2., 3., 4.],
        [0., 3., 4.],
    ];
    /// A box, outward: bottom, top and four sides.
    const FACES: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    fn cut(faces: &[[u32; 4]]) -> Vec<[u32; 3]> {
        faces
            .iter()
            .flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]])
            .collect()
    }

    /// Adds a mesh with exactly these faces (quads stay quads).
    fn add(a: &mut App, faces: &[[u32; 4]]) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&CORNERS, faces).unwrap());
        let g = Geometry::Mesh {
            vertices: CORNERS.to_vec(),
            triangles: cut(faces),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// The faces as stored, read back from the document.
    fn stored(a: &mut App, k: usize) -> Vec<[u32; 3]> {
        a.refresh_display().unwrap();
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => {
                assert_eq!(*vertices, CORNERS);
                triangles.clone()
            }
            g => panic!("{g:?}"),
        }
    }

    fn drawn(a: &App, k: usize) -> usize {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh { triangles, .. } => triangles.len(),
            g => panic!("{g:?}"),
        }
    }

    fn said(a: &App, text: &str) {
        let t = a.hud.cmd.transcript();
        assert!(t.iter().any(|l| l.contains(text)), "{text}: {t:?}");
    }

    fn naked(faces: &[[u32; 3]]) -> usize {
        let edges: Vec<_> = faces
            .iter()
            .flat_map(|f| [(f[0], f[1]), (f[1], f[2]), (f[2], f[0])])
            .collect();
        edges
            .iter()
            .filter(|(a, b)| edges.iter().filter(|e| **e == (*b, *a)).count() != 1)
            .count()
    }

    #[test]
    fn fill_mesh_holes_closes_the_selected_meshes_in_one_undo() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        let first = add(&mut a, &FACES[1..]);
        let tube = add(&mut a, &FACES[2..]);
        a.scene.selected = vec![0, 1];
        let steps = doc(&a).undo_count();
        typed(&mut a, "FillMeshHoles\n");
        said(&a, "FillMeshHoles: filled 1 hole of '");
        said(&a, "with 2 faces");
        said(&a, "FillMeshHoles: filled 2 holes of '");
        said(&a, "with 4 faces");
        assert_eq!(doc(&a).undo_count(), steps + 1);
        assert_eq!(a.scene.selected, [0, 1], "the selection stays");
        assert_eq!([drawn(&a, 0), drawn(&a, 1)], [12, 12], "drawn at once");
        assert_eq!(doc(&a).mesh_face_counts(first).unwrap(), (2, 5));
        assert_eq!(doc(&a).mesh_face_counts(tube).unwrap(), (4, 4));
        for (k, had) in [(0, &FACES[1..]), (1, &FACES[2..])] {
            let faces = stored(&mut a, k);
            assert_eq!(faces[..2 * had.len()], cut(had), "the old faces stay");
            assert_eq!((faces.len(), naked(&faces)), (12, 0));
        }
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&mut a, 0), cut(&FACES[1..]));
        assert_eq!(stored(&mut a, 1), cut(&FACES[2..]));
    }

    /// Typed: the option, a bad value, then the mesh by name. The copy is on its layer.
    #[test]
    fn fill_mesh_holes_can_keep_the_original() {
        let mut a = app();
        let id = add(&mut a, &FACES[1..]);
        let authority = a.history.authority.as_mut().unwrap();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Other".into(),
            ..authority.doc.layers()[0].clone()
        };
        let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        authority.set_current_layer(other).unwrap();
        a.scene.selected.clear();
        typed(&mut a, "FillMeshHoles\n");
        assert_eq!(
            a.curve_tool_prompt().as_deref(),
            Some("Select meshes to fill ( KeepOriginal=No ):")
        );
        typed(&mut a, "KeepOriginal=Maybe\n");
        said(&a, "KeepOriginal must be Yes or No");
        typed(&mut a, "KeepOriginal=Yes\n");
        assert_eq!(
            a.curve_tool_prompt().as_deref(),
            Some("Select meshes to fill ( KeepOriginal=Yes ):")
        );
        let name = a.scene.doc.objects[0].id_string();
        // Named twice, filled once.
        typed(&mut a, &format!("{name} {name}\n"));
        said(&a, "the originals are kept");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(stored(&mut a, 0), cut(&FACES[1..]));
        assert_eq!(naked(&stored(&mut a, 1)), 0);
        let new = hd::Id(a.scene.doc.objects[1].id);
        assert_eq!(doc(&a).mesh_face_counts(new).unwrap(), (2, 5));
        assert_eq!(a.layer_id_of(new), a.layer_id_of(id));
        assert_ne!(a.layer_id_of(new), Some(other));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn fill_mesh_holes_reports_what_it_leaves_alone() {
        let mut a = app();
        add(&mut a, &FACES);
        add(&mut a, &FACES[..1]);
        let mut odd = FACES[1..].to_vec();
        odd[1].reverse();
        add(&mut a, &odd);
        typed(&mut a, "Point\n9,9,9\n");
        let steps = doc(&a).undo_count();
        for (k, text) in [
            (0, "has no hole to fill; not changed"),
            (
                1,
                "has no hole to fill; not changed; 1 border left open, where new faces would \
                 overlap others",
            ),
            (2, "try UnifyMeshNormals; not changed"),
            (3, "is not a mesh; not changed"),
        ] {
            a.scene.selected = vec![k];
            typed(&mut a, "FillMeshHoles\n");
            said(&a, text);
            assert_eq!(doc(&a).undo_count(), steps, "{text}");
        }
        assert_eq!([drawn(&a, 0), drawn(&a, 1), drawn(&a, 2)], [12, 2, 10]);
        assert_eq!(a.scene.doc.objects.len(), 4);
    }
}
