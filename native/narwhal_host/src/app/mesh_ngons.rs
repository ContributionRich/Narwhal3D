//! SPDX-License-Identifier: GPL-3.0-or-later
//! AddNgonsToMesh and DeleteMeshNgons (#1793, #1794): the n-gon records of the selected
//! meshes, and nothing else. AddNgonsToMesh groups each connected set of two or more faces
//! that are coplanar within the model tolerance (and in no n-gon yet) into one n-gon without
//! holes; DeleteMeshNgons removes every n-gon. Faces, vertices, normals, colours and texture
//! data stay exactly as stored, so the meshes draw as before. All changed meshes are ONE Undo
//! step; a run that changes nothing records none.
//!
//! OURS: the wording, and that the coplanar test uses the model tolerance.
use super::*;

/// `n` and the word for it, with an `s` where it is not one.
fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// AddNgonsToMesh (`add`) or DeleteMeshNgons on the meshes among `ids`.
    pub(super) fn mesh_ngons(&mut self, ids: &[hd::Id], add: bool) -> Changed {
        let name = if add {
            "AddNgonsToMesh"
        } else {
            "DeleteMeshNgons"
        };
        let (text, changed) = match self.mesh_ngons_apply(ids, add) {
            Ok((lines, changed)) => (
                lines
                    .into_iter()
                    .map(|l| format!("{name}: {l}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                changed,
            ),
            Err(e) => (format!("{name}: {e}; nothing changed"), false),
        };
        self.curve_tool_end(text, changed)
    }

    fn mesh_ngons_apply(
        &mut self,
        ids: &[hd::Id],
        add: bool,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let tolerance = self.model_tolerance();
        let err = |e: hd::Error| e.message().trim().to_string();
        let mut edits: Vec<(hd::Id, std::sync::Arc<[u8]>)> = Vec::new();
        let mut lines = Vec::new();
        let (mut meshes, mut others) = (0, 0);
        {
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            for &id in ids {
                let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id.0) else {
                    continue;
                };
                if !matches!(o.geometry, Geometry::Mesh { .. }) {
                    others += 1;
                    continue;
                }
                meshes += 1;
                let label = self.label_of(id);
                let before = doc.mesh_ngon_count(id).map_err(err)? as usize;
                if !add && before == 0 {
                    lines.push(format!("'{label}' has no n-gons; not changed"));
                    continue;
                }
                let (archive, after) = doc.mesh_ngons_archive(id, add, tolerance).map_err(err)?;
                let after = after as usize;
                if after == before {
                    lines.push(format!(
                        "'{label}' has no coplanar faces to group; not changed"
                    ));
                    continue;
                }
                lines.push(if add {
                    format!("added {} to '{label}'", count(after - before, "n-gon"))
                } else {
                    format!("removed {} from '{label}'", count(before, "n-gon"))
                });
                edits.push((id, archive));
            }
        }
        if meshes == 0 {
            return Err("no mesh objects selected".into());
        }
        if others > 0 {
            lines.push(format!(
                "{} that {} not meshes left alone",
                count(others, "object"),
                if others == 1 { "is" } else { "are" }
            ));
        }
        if edits.is_empty() {
            return Ok((lines, false));
        }
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let names: Vec<String> = edits
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        a.pending_edits = edits.iter().map(|(id, b)| (id.0, b.clone())).collect();
        let stored = self
            .history
            .modify_each(&mut self.scene.doc, &names, |_, _| Ok(()))
            .map(drop);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        stored?;
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn ngons(a: &App, k: usize) -> u32 {
        let id = hd::Id(a.scene.doc.objects[k].id);
        a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .mesh_ngon_count(id)
            .unwrap()
    }

    fn faces(a: &App, k: usize) -> (u32, u32) {
        let id = hd::Id(a.scene.doc.objects[k].id);
        a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .mesh_face_counts(id)
            .unwrap()
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// A mesh box of 2 by 2 by 2 quads: each side is four coplanar quads, so it gains
    /// six n-gons; the faces stay; one Undo step; Undo takes them away again.
    #[test]
    fn add_ngons_groups_each_flat_side_into_one_ngon() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=2\nZCount=2\n0,0,0\n2,3,0\n4\n",
        );
        assert_eq!((ngons(&a, 0), faces(&a, 0)), (0, (0, 24)));
        let drawn = a.scene.doc.objects[0].geometry.clone();
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "AddNgonsToMesh\n");
        assert!(
            last(&a).contains("AddNgonsToMesh: added 6 n-gons to '"),
            "{}",
            last(&a)
        );
        assert_eq!((ngons(&a, 0), faces(&a, 0)), (6, (0, 24)), "faces stay");
        assert_eq!(a.scene.doc.objects[0].geometry, drawn, "draws as before");
        assert_eq!(undos(&a), n + 1);
        // Again: nothing left to group, no Undo step.
        a.scene.selected = vec![0];
        typed(&mut a, "AddNgonsToMesh\n");
        assert!(
            last(&a).contains("no coplanar faces to group; not changed"),
            "{}",
            last(&a)
        );
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(ngons(&a, 0), 0);
    }

    /// DeleteMeshNgons removes the six again, keeps the faces, and refuses what is not a mesh.
    #[test]
    fn delete_ngons_removes_them_and_only_them() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=2\nZCount=2\n0,0,0\n2,3,0\n4\n",
        );
        a.scene.selected = vec![0];
        typed(&mut a, "AddNgonsToMesh\n");
        assert_eq!(ngons(&a, 0), 6);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "DeleteMeshNgons\n");
        assert!(
            last(&a).contains("DeleteMeshNgons: removed 6 n-gons from '"),
            "{}",
            last(&a)
        );
        assert_eq!((ngons(&a, 0), faces(&a, 0)), (0, (0, 24)), "faces stay");
        assert_eq!(undos(&a), n + 1);
        // None left: says so and records nothing.
        a.scene.selected = vec![0];
        typed(&mut a, "DeleteMeshNgons\n");
        assert!(last(&a).contains("has no n-gons; not changed"));
        assert_eq!(undos(&a), n + 1);
        // Not a mesh: refused by name.
        typed(&mut a, "Line\n0,0,9\n1,0,9\n");
        a.scene.selected = vec![1];
        typed(&mut a, "DeleteMeshNgons\n");
        assert!(last(&a).contains("DeleteMeshNgons: no mesh objects selected; nothing changed"));
        assert_eq!(undos(&a), n + 2, "only the Line");
    }
}
