// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands that edit mesh objects in place, on their stored openNURBS mesh:
//! UnifyMeshNormals (#1224).
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_orient::{faces_to_turn, turned, OneSided};

/// The triangles the host draws for `faces`, as host_document's display lists them: a quad
/// is cut from its first corner.
fn drawn(faces: &[[u32; 4]]) -> Vec<[u32; 3]> {
    let mut out = Vec::with_capacity(2 * faces.len());
    for f in faces {
        out.push([f[0], f[1], f[2]]);
        if f[2] != f[3] {
            out.push([f[0], f[2], f[3]]);
        }
    }
    out
}

impl App {
    /// Runs one of this module's commands by name.
    pub(super) fn mesh_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-', '!']);
        if !word.eq_ignore_ascii_case("UnifyMeshNormals") {
            return None;
        }
        self.hud.cmd.set_last("UnifyMeshNormals");
        let (message, changed) = match self.unify_mesh_normals() {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("UnifyMeshNormals: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    /// UnifyMeshNormals: turns the faces of the selected meshes that disagree with the rest
    /// (`narwhal_pure_core::mesh_orient`), as ONE Undo record. A mesh that agrees already, a
    /// one-sided mesh and any other object are named and stay as they are.
    fn unify_mesh_normals(&mut self) -> Result<(Vec<String>, bool), String> {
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
            let mut say = |text: String| lines.push(format!("UnifyMeshNormals: {text}"));
            if !mesh {
                say(format!("'{name}' is not a mesh; not changed"));
                continue;
            }
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
            let (vertices, mut faces) = doc.mesh_faces(id).map_err(err)?;
            let turn = match faces_to_turn(&vertices, &faces) {
                Ok(t) => t,
                Err(OneSided) => {
                    say(format!(
                        "'{name}' has only one side, so its normals cannot agree; not changed"
                    ));
                    continue;
                }
            };
            let count = turn.iter().filter(|t| **t).count();
            if count == 0 {
                say(format!(
                    "the normals of '{name}' agree already; not changed"
                ));
                continue;
            }
            edits.push((id.0, doc.turned_mesh_archive(id, &turn).map_err(err)?));
            for (f, _) in faces.iter_mut().zip(&turn).filter(|(_, t)| **t) {
                *f = turned(*f);
            }
            say(format!(
                "turned {count} of {} faces of '{name}'",
                faces.len()
            ));
            shown.push((id, drawn(&faces)));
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
    /// A box with its normals outward: four quads and two sides of two triangles.
    const FACES: [[u32; 4]; 8] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 7],
        [2, 7, 6, 6],
        [3, 0, 4, 4],
        [3, 4, 7, 7],
    ];

    /// Adds a mesh with exactly these faces (quads stay quads), selected.
    fn add(a: &mut App, vertices: &[[f64; 3]], faces: &[[u32; 4]]) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(vertices, faces).unwrap());
        let g = Geometry::Mesh {
            vertices: vertices.to_vec(),
            triangles: drawn(faces),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let k = a.scene.doc.objects.len() - 1;
        a.scene.selected.push(k as u32);
        hd::Id(a.scene.doc.objects[k].id)
    }

    fn stored(a: &App, id: hd::Id) -> (Vec<[f64; 3]>, Vec<[u32; 4]>) {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.mesh_faces(id).unwrap()
    }

    fn triangles(a: &App, k: usize) -> Vec<[u32; 3]> {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh { triangles, .. } => triangles.clone(),
            g => panic!("{g:?}"),
        }
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// The box with one quad and one triangle turned: both come back, quads stay quads, the
    /// picture and the stored mesh agree, and it is one Undo step.
    #[test]
    fn unify_mesh_normals_turns_the_odd_faces_in_one_undo() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        let mut wrong = FACES;
        wrong[3] = turned(wrong[3]);
        wrong[5] = turned(wrong[5]);
        let id = add(&mut a, &CORNERS, &wrong);
        let other = add(&mut a, &CORNERS, &{
            let mut f = FACES;
            f[0] = turned(f[0]);
            f
        });
        assert_eq!(stored(&a, id).1, wrong, "the test mesh is stored as built");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "UnifyMeshNormals\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("turned 2 of 8 faces of '"), "{t}");
        assert!(t.contains("turned 1 of 8 faces of '"), "{t}");
        assert_eq!(stored(&a, id), (CORNERS.to_vec(), FACES.to_vec()));
        assert_eq!(stored(&a, other).1, FACES);
        assert_eq!(triangles(&a, 0), drawn(&FACES));
        assert_eq!(a.scene.selected, [0, 1], "the selection stays");
        a.refresh_display().unwrap();
        assert_eq!(triangles(&a, 0), drawn(&FACES), "drawn as stored");
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id).1, wrong);
        assert_eq!(
            stored(&a, other).1[0],
            turned(FACES[0]),
            "one Undo for both"
        );
        assert_eq!(triangles(&a, 0), drawn(&wrong));
    }

    #[test]
    fn unify_mesh_normals_reports_what_it_leaves_alone() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        let id = add(&mut a, &CORNERS, &FACES);
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let before = steps(&a);
        typed(&mut a, "UnifyMeshNormals\n");
        assert!(
            last(&a).contains("agree already; not changed"),
            "{}",
            last(&a)
        );
        assert_eq!(stored(&a, id).1, FACES);
        assert_eq!(steps(&a), before, "no Undo step for nothing");
        // One twist in a ring of quads: one side.
        let ring: Vec<[f64; 3]> = [[0., 0.], [2., 0.], [3., 2.], [1., 3.], [-1., 2.]]
            .iter()
            .flat_map(|p| [[p[0], p[1], 0.], [p[0], p[1], 1.]])
            .collect();
        let strip = [
            [0, 2, 3, 1],
            [2, 4, 5, 3],
            [4, 6, 7, 5],
            [6, 8, 9, 7],
            [8, 1, 0, 9],
        ];
        a.scene.selected.clear();
        let id = add(&mut a, &ring, &strip);
        let before = steps(&a);
        typed(&mut a, "UnifyMeshNormals\n");
        assert!(last(&a).contains("has only one side"), "{}", last(&a));
        assert_eq!(stored(&a, id).1, strip);
        assert_eq!(steps(&a), before);
        typed(&mut a, "Point\n9,9,9\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "UnifyMeshNormals\n");
        assert!(
            last(&a).contains("is not a mesh; not changed"),
            "{}",
            last(&a)
        );
    }

    /// With nothing selected the command asks, and Enter runs it on what was picked.
    #[test]
    fn unify_mesh_normals_asks_for_a_mesh() {
        let mut a = app();
        let mut wrong = FACES;
        wrong[0] = turned(wrong[0]);
        let id = add(&mut a, &CORNERS, &wrong);
        a.scene.selected.clear();
        typed(&mut a, "UnifyMeshNormals\n");
        assert_eq!(
            a.pick_for_prompt().as_deref(),
            Some("Select meshes to unify normals:")
        );
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{name}\n\n"));
        assert!(last(&a).contains("turned 1 of 8 faces"), "{}", last(&a));
        assert_eq!(stored(&a, id).1, FACES);
    }
}
