// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands that edit mesh objects in place, on their stored openNURBS mesh:
//! UnifyMeshNormals (#1224), CullDegenerateMeshFaces (#1390) and RebuildMeshNormals (#1391).
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit;
use narwhal_pure_core::mesh_orient::{faces_to_turn, turned, OneSided};

/// The triangles the host draws for `faces`, as host_document's display lists them: a quad
/// is cut from its first corner.
pub(super) fn drawn(faces: &[[u32; 4]]) -> Vec<[u32; 3]> {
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
        let name = [
            "UnifyMeshNormals",
            "CullDegenerateMeshFaces",
            "RebuildMeshNormals",
        ]
        .into_iter()
        .find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let result = match name {
            "UnifyMeshNormals" => self.unify_mesh_normals(),
            "CullDegenerateMeshFaces" => self.edit_meshes(name, Self::culled_mesh),
            _ => self.edit_meshes(name, Self::rebuilt_normals),
        };
        let (message, changed) = match result {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("{name}: {e}; nothing changed"), false),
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

    /// Runs `edit` on each selected mesh and stores what it changed as ONE Undo record. Each
    /// object gets a line: what changed, or why it did not.
    fn edit_meshes(
        &mut self,
        command: &str,
        edit: impl Fn(&hd::Document, hd::Id, &str) -> Result<Edit, String>,
    ) -> Result<(Vec<String>, bool), String> {
        let ids = self.selected_ids();
        self.edit_meshes_of(command, &ids, edit)
    }

    /// [`Self::edit_meshes`] on the objects `ids`.
    pub(super) fn edit_meshes_of(
        &mut self,
        command: &str,
        ids: &[hd::Id],
        edit: impl Fn(&hd::Document, hd::Id, &str) -> Result<Edit, String>,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let picked: Vec<(hd::Id, bool)> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| ids.contains(&hd::Id(o.id)))
            .map(|o| (hd::Id(o.id), matches!(o.geometry, Geometry::Mesh { .. })))
            .collect();
        if picked.is_empty() {
            return Err("select meshes first".into());
        }
        let mut lines = Vec::new();
        let mut edits = Vec::new();
        let mut shown: Vec<(hd::Id, Option<Geometry>)> = Vec::new();
        for (id, mesh) in picked {
            let name = self.label_of(id);
            if !mesh {
                lines.push(format!("{command}: '{name}' is not a mesh; not changed"));
                continue;
            }
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            match edit(doc, id, &name) {
                Ok(Edit::Changed {
                    line,
                    archive,
                    shown: g,
                }) => {
                    lines.push(format!("{command}: {line}"));
                    edits.push((id.0, archive));
                    shown.push((id, g));
                }
                Ok(Edit::Unchanged(line)) | Err(line) => lines.push(format!("{command}: {line}")),
            }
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
                if let Some((_, Some(new))) = shown.iter().find(|(k, _)| k.0 == *id) {
                    g.clone_from(new);
                }
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        if r.is_ok() {
            self.scene.keep_after_rebuild = self.scene.selected_ids();
        }
        r.map(|_| (lines, true))
    }

    /// CullDegenerateMeshFaces on one mesh: the faces with no area once their zero-length
    /// edges collapse go (`mesh_edit::cull_degenerate`), with the vertices no face uses.
    /// Coincident vertices are not welded. A mesh that would lose every face is refused.
    fn culled_mesh(doc: &hd::Document, id: hd::Id, name: &str) -> Result<Edit, String> {
        let err = |e: hd::Error| format!("'{name}': {}; not changed", e.message().trim());
        let (vertices, faces) = doc.mesh_faces(id).map_err(err)?;
        let c = mesh_edit::cull_degenerate(&vertices, &faces);
        if c.removed == 0 && c.reshaped == 0 {
            return Ok(Edit::Unchanged(format!(
                "'{name}' has no degenerate faces; not changed"
            )));
        }
        if c.faces.is_empty() {
            return Err(format!(
                "every face of '{name}' has no area; not changed (Delete removes the object)"
            ));
        }
        let archive = doc.mesh_archive_with_faces(id, &c.faces).map_err(err)?;
        let (v, f) = mesh_edit::compact(&vertices, &c.faces);
        let mut line = format!(
            "removed {} of '{name}'",
            count(c.removed, "degenerate face")
        );
        if c.reshaped > 0 {
            line += &format!(
                "; {} with a zero-length edge became triangles",
                count(c.reshaped, "quad")
            );
        }
        let gone = vertices.len() - v.len();
        if gone > 0 {
            line += &format!("; dropped {} no face used", count(gone, "vertex"));
        }
        Ok(Edit::Changed {
            line,
            archive,
            shown: Some(Geometry::Mesh {
                vertices: v,
                triangles: drawn(&f),
            }),
        })
    }

    /// RebuildMesh (#1591) on the selected meshes, as ONE Undo record. Options typed after
    /// the name: `PreserveTextureCoordinates=Yes|No` and `PreserveVertexColors=Yes|No`
    /// (OURS default No for both, as each run starts).
    pub(super) fn rebuild_mesh_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        if !word.eq_ignore_ascii_case("RebuildMesh") {
            return None;
        }
        let name = "RebuildMesh";
        self.hud.cmd.set_last(name);
        let (mut texture, mut colours) = (false, false);
        let mut bad = None;
        for w in words {
            let (key, value) = w.split_once('=').unwrap_or((w, "Yes"));
            let yes = match value.to_ascii_lowercase().as_str() {
                "yes" | "y" | "true" | "on" => true,
                "no" | "n" | "false" | "off" => false,
                _ => {
                    bad = Some(w.to_string());
                    break;
                }
            };
            let is = |full: &str| {
                full.to_ascii_lowercase()
                    .starts_with(&key.to_ascii_lowercase())
            };
            if !key.is_empty() && is("PreserveTextureCoordinates") {
                texture = yes;
            } else if !key.is_empty() && is("PreserveVertexColors") {
                colours = yes;
            } else {
                bad = Some(w.to_string());
                break;
            }
        }
        let result = match bad {
            Some(w) => Err(format!(
                "unknown option '{w}' (PreserveTextureCoordinates=Yes|No, \
                 PreserveVertexColors=Yes|No)"
            )),
            None => self.edit_meshes(name, |doc, id, n| {
                Self::rebuilt_mesh(doc, id, n, texture, colours)
            }),
        };
        let (message, changed) = match result {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("{name}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    /// RebuildMesh on one mesh: texture coordinates, vertex colours (each unless kept),
    /// surface parameters and curvatures removed; normals recomputed; vertices and faces
    /// stay, so the picture does not change.
    fn rebuilt_mesh(
        doc: &hd::Document,
        id: hd::Id,
        name: &str,
        texture: bool,
        colours: bool,
    ) -> Result<Edit, String> {
        let err = |e: hd::Error| format!("'{name}': {}; not changed", e.message().trim());
        match doc
            .mesh_archive_rebuilt(id, texture, colours)
            .map_err(err)?
        {
            None => Ok(Edit::Unchanged(format!(
                "'{name}' has nothing to remove and its normals are current; not changed"
            ))),
            Some(archive) => Ok(Edit::Changed {
                line: format!("rebuilt '{name}'"),
                archive,
                shown: None,
            }),
        }
    }

    /// RebuildMeshNormals on one mesh: face and vertex normals computed again from the
    /// faces as they wind; vertices and faces stay. The winding is not changed (that is
    /// UnifyMeshNormals).
    fn rebuilt_normals(doc: &hd::Document, id: hd::Id, name: &str) -> Result<Edit, String> {
        let err = |e: hd::Error| format!("'{name}': {}; not changed", e.message().trim());
        match doc.mesh_archive_with_rebuilt_normals(id).map_err(err)? {
            None => Ok(Edit::Unchanged(format!(
                "the normals of '{name}' are current already; not changed"
            ))),
            Some(archive) => Ok(Edit::Changed {
                line: format!("rebuilt the normals of '{name}'"),
                archive,
                shown: None,
            }),
        }
    }
}

/// What a per-mesh edit did.
pub(super) enum Edit {
    Changed {
        line: String,
        archive: std::sync::Arc<[u8]>,
        /// The new picture, when the faces changed.
        shown: Option<Geometry>,
    },
    Unchanged(String),
}

fn count(n: usize, one: &str) -> String {
    let many = if let Some(stem) = one.strip_suffix("ex") {
        format!("{stem}ices")
    } else {
        format!("{one}s")
    };
    format!("{n} {}", if n == 1 { one.to_string() } else { many })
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

    /// Adds a mesh object stored as exactly `archive`, selected.
    fn add_archive(a: &mut App, archive: std::sync::Arc<[u8]>) -> hd::Id {
        a.ensure_authority().unwrap();
        let (v, f) = {
            let mut d = hd::Document::new().unwrap();
            let o = d.new_object(archive.clone(), d.current_layer()).unwrap();
            let id = o.id;
            let mut t = d.begin("m");
            t.add_object(o).unwrap();
            assert!(t.commit());
            d.mesh_faces(id).unwrap()
        };
        a.history.authority.as_mut().unwrap().pending_archive = Some(archive);
        let g = Geometry::Mesh {
            vertices: v,
            triangles: drawn(&f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let k = a.scene.doc.objects.len() - 1;
        a.scene.selected.push(k as u32);
        hd::Id(a.scene.doc.objects[k].id)
    }

    fn normals(a: &App, id: hd::Id) -> Vec<[f64; 3]> {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        hd::testing::mesh_normals(&doc.geometry_archive(id).unwrap())
            .unwrap()
            .vertices
    }

    /// #1390: a box with one face whose corners meet (on an unwelded twin vertex) loses
    /// that face and the twin; the area and picture follow; one Undo brings both back.
    #[test]
    fn cull_degenerate_mesh_faces_removes_the_collapsed_face_in_one_undo() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let mut v = CORNERS.to_vec();
        v.push(CORNERS[1]);
        let mut f = FACES.to_vec();
        f.push([0, 1, 8, 8]);
        let id = add(&mut a, &v, &f);
        typed(&mut a, "CullDegenerateMeshFaces\n");
        assert_eq!(
            last(&a),
            "CullDegenerateMeshFaces: removed 1 degenerate face of 'Mesh1'; \
             dropped 1 vertex no face used"
                .replace("Mesh1", &a.label_of(id)),
        );
        assert_eq!(stored(&a, id), (CORNERS.to_vec(), FACES.to_vec()));
        assert_eq!(triangles(&a, 0), drawn(&FACES));
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id), (v, f));
        // A clean mesh is named and left alone: no Undo record.
        let mut b = app();
        let id = add(&mut b, &CORNERS, &FACES);
        typed(&mut b, "CullDegenerateMeshFaces\n");
        assert!(
            last(&b).ends_with("has no degenerate faces; not changed"),
            "{}",
            last(&b)
        );
        assert_eq!(stored(&b, id).1, FACES.to_vec());
        // A mesh of nothing but degenerate faces is refused, not deleted.
        let mut c = app();
        let flat = [[0., 0., 0.], [1., 0., 0.], [2., 0., 0.]];
        let id = add(&mut c, &flat, &[[0, 1, 2, 2]]);
        typed(&mut c, "CullDegenerateMeshFaces\n");
        assert!(last(&c).contains("every face of"), "{}", last(&c));
        assert_eq!(stored(&c, id).1, vec![[0, 1, 2, 2]]);
    }

    /// #1391: stored normals that disagree with the faces are rebuilt; vertices and faces
    /// stay; built again they are current; one Undo restores the old ones.
    #[test]
    fn rebuild_mesh_normals_fixes_wrong_normals_in_one_undo() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let square = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        let faces = [[0, 1, 2, 2], [0, 2, 3, 3]];
        let mesh = hd::build::mesh(&square, &faces).unwrap();
        let wrong = hd::testing::mesh_set_normals(&mesh, &[[1., 0., 0.]; 4]).unwrap();
        let id = add_archive(&mut a, wrong);
        typed(&mut a, "RebuildMeshNormals\n");
        assert!(last(&a).contains("rebuilt the normals of"), "{}", last(&a));
        let n = normals(&a, id);
        assert_eq!(n.len(), 4);
        assert!(n.iter().all(|v| (v[2] - 1.0).abs() < 1e-6), "{n:?}");
        assert_eq!(stored(&a, id), (square.to_vec(), faces.to_vec()));
        typed(&mut a, "RebuildMeshNormals\n");
        assert!(
            last(&a).contains("are current already; not changed"),
            "{}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert!(normals(&a, id).iter().all(|v| (v[0] - 1.0).abs() < 1e-6));
    }

    /// #1591: RebuildMesh removes vertex colours and texture coordinates (each kept on
    /// request), recomputes the normals, keeps vertices and faces, and is ONE Undo record.
    #[test]
    fn rebuild_mesh_strips_paint_unless_preserved_in_one_undo() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let square = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        let faces = [[0, 1, 2, 2], [0, 2, 3, 3]];
        let mesh = hd::build::mesh(&square, &faces).unwrap();
        let wrong = hd::testing::mesh_set_normals(&mesh, &[[1., 0., 0.]; 4]).unwrap();
        let painted = hd::testing::mesh_painted(&wrong).unwrap();
        let paint = |a: &App, id: hd::Id| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            hd::testing::mesh_paint(&doc.geometry_archive(id).unwrap()).unwrap()
        };
        let mut a = app();
        let id = add_archive(&mut a, painted.clone());
        typed(&mut a, "RebuildMesh\n");
        assert_eq!(
            last(&a),
            format!("RebuildMesh: rebuilt '{}'", a.label_of(id))
        );
        assert_eq!(paint(&a, id), (vec![], vec![]));
        assert!(normals(&a, id).iter().all(|v| (v[2] - 1.0).abs() < 1e-6));
        assert_eq!(stored(&a, id), (square.to_vec(), faces.to_vec()));
        typed(&mut a, "RebuildMesh\n");
        assert!(
            last(&a).ends_with("normals are current; not changed"),
            "{}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(
            paint(&a, id),
            (vec![0, 1, 2, 3], vec![0, 0, 1, 2, 2, 4, 3, 6])
        );
        assert!(normals(&a, id).iter().all(|v| (v[0] - 1.0).abs() < 1e-6));
        // Preserved colours stay; texture coordinates still go.
        let mut b = app();
        let id = add_archive(&mut b, painted);
        typed(&mut b, "RebuildMesh PreserveVertexColors=Yes\n");
        assert_eq!(paint(&b, id), (vec![0, 1, 2, 3], vec![]));
        typed(&mut b, "RebuildMesh Bogus=Yes\n");
        assert!(
            last(&b).contains("unknown option 'Bogus=Yes'"),
            "{}",
            last(&b)
        );
    }
}
