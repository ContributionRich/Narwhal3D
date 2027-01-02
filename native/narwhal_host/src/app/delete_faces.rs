// SPDX-License-Identifier: GPL-3.0-or-later
//! DeleteFaces (#1484): the picked faces are removed from their objects, as ONE Undo
//! record. A child module of `meshpick`, sharing the mesh-part session.
//!
//! * Exact solids and polysurfaces: what is left is the object's own OCCT faces minus the
//!   picked ones (`Document::object_without_faces`, never refit, healed or tessellated), so
//!   a cylinder's side stays one CYLINDER face; a closed solid becomes an open polysurface.
//! * Meshes: the stored mesh with those faces removed (`Document::mesh_archive_with_faces`).
//!
//! OURS (intended, reported): every face of an object picked deletes the object; remaining
//! faces that are no single valid shell each stay their own exact surface (as ExtractSrf);
//! a single-surface object has no face to delete and is refused by name; a click picks the
//! nearer of the mesh face and the solid face under the cursor, a second click drops it.
//! Preselected faces of solids run at once. SubD objects and face-loop picking are not
//! implemented yet.
use super::{count, Session};
use crate::app::{App, Changed};
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit::{self, Face};
use narwhal_pure_core::mesh_extract;

impl Session {
    /// The picked solid face (0-based); a second pick drops it.
    pub(in crate::app) fn toggle_solid_face(&mut self, id: hd::Id, face: u32) {
        match self.solid_faces.iter().position(|f| *f == (id, face)) {
            Some(k) => {
                self.solid_faces.remove(k);
            }
            None => self.solid_faces.push((id, face)),
        }
    }

    /// The picked mesh face; a second pick drops it.
    pub(in crate::app) fn toggle_mesh_face(&mut self, id: hd::Id, face: usize) {
        match self.faces.iter().position(|f| *f == (id, face)) {
            Some(k) => {
                self.faces.remove(k);
            }
            None => self.faces.push((id, face)),
        }
    }

    fn picked(&self) -> usize {
        self.faces.len() + self.solid_faces.len()
    }
}

impl App {
    /// DeleteFaces started: preselected faces of solids run at once.
    pub(in crate::app) fn delete_faces_start(&mut self) -> Option<Changed> {
        let mut faces = Vec::new();
        for &(obj, part, index) in &self.sel_parts {
            if part == narwhal_host_select::PartKind::Face {
                faces.push((hd::Id(obj.to_le_bytes()), index));
            }
        }
        if faces.is_empty() {
            return None;
        }
        let meshes: Vec<hd::Id> = self.pickable_meshes().into_iter().map(|m| m.0).collect();
        let s = self.mesh_session();
        for (id, f) in faces {
            if meshes.contains(&id) {
                s.toggle_mesh_face(id, f as usize);
            } else {
                s.toggle_solid_face(id, f);
            }
        }
        Some(self.delete_picked_faces())
    }

    pub(super) fn delete_faces_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        let (origin, dir) = cam.ray(x, y);
        let mesh = self.mesh_face_at(x, y).map(|(id, k)| {
            let t = self
                .pickable_meshes()
                .into_iter()
                .find(|m| m.0 == id)
                .and_then(|(_, v, f)| mesh_edit::ray_face(&v, &f[k..=k], origin, dir))
                .map_or(f64::INFINITY, |h| h.1);
            (t, id, k)
        });
        let solid = self.face_hit(x, y).and_then(|(name, face1, tri)| {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == name)?;
            let one: [Face; 1] = [[0, 1, 2, 2]];
            let t = mesh_edit::ray_face(&tri, &one, origin, dir).map_or(f64::INFINITY, |h| h.1);
            Some((t, hd::Id(o.id), face1.saturating_sub(1)))
        });
        match (mesh, solid) {
            (Some(m), Some(s)) if m.0 <= s.0 => self.delete_faces_pick_mesh(m.1, m.2),
            (_, Some(s)) => self.delete_faces_pick_solid(s.1, s.2),
            (Some(m), None) => self.delete_faces_pick_mesh(m.1, m.2),
            (None, None) => self.curve_tool_say(
                "DeleteFaces: there is no face of a mesh, solid or polysurface under the cursor"
                    .into(),
                false,
            ),
        }
    }

    fn delete_faces_picked(&mut self) -> Changed {
        let n = self.mesh_session().picked();
        self.curve_tool_say(format!("{} picked", count(n, "face")), false)
    }

    pub(in crate::app) fn delete_faces_pick_mesh(&mut self, id: hd::Id, face: usize) -> Changed {
        self.mesh_session().toggle_mesh_face(id, face);
        self.delete_faces_picked()
    }

    /// A solid face (0-based), highlighted as a selected face part.
    pub(in crate::app) fn delete_faces_pick_solid(&mut self, id: hd::Id, face: u32) -> Changed {
        self.mesh_session().toggle_solid_face(id, face);
        let part = (
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            face,
        );
        match self.sel_parts.iter().position(|p| *p == part) {
            Some(k) => {
                self.sel_parts.remove(k);
            }
            None => self.sel_parts.push(part),
        }
        self.delete_faces_picked()
    }

    /// Removes the picked faces, ONE Undo record; nothing changes on any refusal.
    pub(super) fn delete_picked_faces(&mut self) -> Changed {
        let s = self.mesh_session();
        let (meshes, solids) = (s.faces.clone(), s.solid_faces.clone());
        match self.delete_faces_run(&meshes, &solids) {
            Ok(n) => {
                self.sel_parts.clear();
                self.curve_tool_end(format!("DeleteFaces: deleted {}", count(n, "face")), true)
            }
            Err(e) => self.curve_tool_end(format!("DeleteFaces: {e}; nothing changed"), false),
        }
    }

    /// DeleteMeshFaces (#1677): the picked mesh faces go (the vertices no face uses with
    /// them), ONE Undo record; a mesh left with a naked edge is reported as open.
    pub(super) fn delete_picked_mesh_faces(&mut self) -> Changed {
        const NAME: &str = "DeleteMeshFaces";
        let meshes = self.mesh_session().faces.clone();
        match self.delete_faces_run(&meshes, &[]) {
            Ok(n) => {
                let mut lines = vec![format!("{NAME}: deleted {}", count(n, "face"))];
                for (id, v, f) in self.pickable_meshes() {
                    if meshes.iter().any(|m| m.0 == id) && mesh_extract::is_open(&v, &f) {
                        lines.push(format!("{NAME}: '{}' is open", self.label_of(id)));
                    }
                }
                self.curve_tool_end(lines.join("\n"), true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn delete_faces_run(
        &mut self,
        meshes: &[(hd::Id, usize)],
        solids: &[(hd::Id, u32)],
    ) -> Result<usize, String> {
        let mut per_mesh: Vec<(hd::Id, Vec<usize>)> = Vec::new();
        for &(id, f) in meshes {
            match per_mesh.iter_mut().find(|(i, _)| *i == id) {
                Some((_, v)) if !v.contains(&f) => v.push(f),
                Some(_) => {}
                None => per_mesh.push((id, vec![f])),
            }
        }
        let mut per_solid: Vec<(hd::Id, Vec<u32>)> = Vec::new();
        for &(id, f) in solids {
            match per_solid.iter_mut().find(|(i, _)| *i == id) {
                Some((_, v)) if !v.contains(&f) => v.push(f),
                Some(_) => {}
                None => per_solid.push((id, vec![f])),
            }
        }
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        let (mut replace, mut delete, mut add) = (Vec::new(), Vec::new(), Vec::new());
        let mut deleted = 0;
        for (id, picked) in &per_mesh {
            let name = self.label_of(*id);
            let (_, faces) = a
                .doc
                .mesh_faces(*id)
                .map_err(|e| format!("'{name}' cannot be read: {}", e.message().trim()))?;
            let rest: Vec<Face> = (0..faces.len())
                .filter(|k| !picked.contains(k))
                .map(|k| faces[k])
                .collect();
            deleted += faces.len() - rest.len();
            if rest.is_empty() {
                delete.push(*id);
                continue;
            }
            let archive = a
                .doc
                .mesh_archive_with_faces(*id, &rest)
                .map_err(|e| format!("'{name}': {}", e.message().trim()))?;
            let mut o = a.doc.object(*id).ok_or("a picked mesh is gone")?.clone();
            o.geometry.payload = hd::Payload::Archive(archive);
            replace.push(o);
        }
        for (id, picked) in &per_solid {
            let name = self.label_of(*id);
            let source = a.doc.object(*id).ok_or("a picked object is gone")?;
            let master = source.master.as_ref().ok_or_else(|| {
                format!("'{name}' has no exact master (deleting its faces is not implemented yet)")
            })?;
            let total = crate::app::exactcmds::face_count(master) as u32;
            if total <= 1 {
                return Err(format!(
                    "'{name}' is a single surface -- it has no face to delete"
                ));
            }
            if let Some(bad) = picked.iter().find(|f| **f >= total) {
                return Err(format!("'{name}' has no face {}", bad + 1));
            }
            deleted += picked.len();
            if picked.len() as u32 == total {
                delete.push(*id);
                continue;
            }
            match a.doc.object_without_faces(*id, picked) {
                Ok(rest) => replace.push(rest),
                Err(_) => {
                    // OURS: the remaining faces are no single valid shell: each stays its
                    // own exact surface, with the source's attributes.
                    delete.push(*id);
                    for f in (0..total).filter(|k| !picked.contains(k)) {
                        let others: Vec<u32> = (0..total).filter(|k| *k != f).collect();
                        let mut one = a
                            .doc
                            .object_without_faces(*id, &others)
                            .map_err(|e| e.message().to_string())?;
                        let m = one
                            .master
                            .take()
                            .ok_or("a remaining face lost its master")?;
                        let mut o = a
                            .doc
                            .object_from_master(m, source.attributes.layer, None)
                            .map_err(|e| e.message().to_string())?;
                        o.attributes = source.attributes.clone();
                        add.push(o);
                    }
                }
            }
        }
        if deleted == 0 {
            return Err("pick faces first".into());
        }
        let a = self.history.authority.as_mut().expect("checked");
        let mut tx = a.doc.begin("DeleteFaces");
        let done = (|| {
            for o in replace {
                tx.replace_object(o)?;
            }
            for id in delete {
                tx.delete_object(id)?;
            }
            for o in add {
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(deleted)
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use crate::app::exactcmds::face_count;
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::Geometry;
    use narwhal_host_document as hd;
    use serde_json::{json, Value};

    fn solid(a: &mut App, recipe: &str) -> hd::Id {
        a.ensure_authority().unwrap();
        let g = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }
    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    fn summary(a: &App, id: hd::Id) -> serde_json::Map<String, Value> {
        let o = doc(a).object(id).unwrap();
        o.master.as_ref().unwrap().summary.as_ref().clone()
    }
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }
    fn total(a: &App, id: hd::Id) -> u32 {
        face_count(doc(a).object(id).unwrap().master.as_ref().unwrap()) as u32
    }
    /// The 0-based face of `id` that alone has these face types and lowest z.
    fn face_where(a: &App, id: hd::Id, types: Value, z: Option<f64>) -> u32 {
        let n = total(a, id);
        (0..n)
            .find(|f| {
                let rest: Vec<u32> = (0..n).filter(|k| k != f).collect();
                let m = doc(a)
                    .object_without_faces(id, &rest)
                    .unwrap()
                    .master
                    .unwrap();
                let b = &m.summary["bounds"];
                m.summary["face_types"] == types
                    && z.is_none_or(|z| {
                        (b[2].as_f64().unwrap() - z).abs() < 1e-9
                            && (b[5].as_f64().unwrap() - z).abs() < 1e-9
                    })
            })
            .expect("such a face")
    }
    fn preselect(a: &mut App, id: hd::Id, faces: &[u32]) {
        a.sel_parts = faces
            .iter()
            .map(|f| {
                (
                    u128::from_le_bytes(id.0),
                    narwhal_host_select::PartKind::Face,
                    *f,
                )
            })
            .collect();
    }

    /// Acceptance 1: the box loses its top; 5 PLANE faces, open; Undo gives it back.
    #[test]
    fn delete_the_top_of_a_box() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let top = face_where(&a, id, json!({"PLANE": 1}), Some(4.0));
        preselect(&mut a, id, &[top]);
        let n = doc(&a).undo_count();
        typed(&mut a, "DeleteFaces\n");
        assert_eq!(
            last(&a),
            "DeleteFaces: deleted 1 face",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.crv_tool.is_none());
        assert_eq!(doc(&a).undo_count(), n + 1, "ONE Undo record");
        assert_eq!(a.scene.doc.objects.len(), 1, "nothing is added");
        let rest = summary(&a, id);
        assert_eq!(rest["face_types"], json!({"PLANE": 5}));
        assert_eq!(rest["airtight"], Value::Bool(false));
        let b = rest["bounds"].as_array().unwrap();
        assert!(
            (b[5].as_f64().unwrap() - 4.0).abs() < 1e-9,
            "the walls stay: {b:?}"
        );
        typed(&mut a, "Undo\n");
        let back = summary(&a, id);
        assert_eq!(back["face_types"], json!({"PLANE": 6}));
        assert_eq!(back["airtight"], Value::Bool(true));
    }

    /// Acceptance 2: a cylinder loses a disc; its side stays ONE analytic CYLINDER face.
    #[test]
    fn delete_a_cylinder_disc_keeps_the_side_analytic() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let disc = face_where(&a, id, json!({"PLANE": 1}), Some(4.0));
        typed(&mut a, "DeleteFaces\n");
        assert_eq!(a.prompt(), "Select faces to delete. Press Enter when done:");
        let _ = a.delete_faces_pick_solid(id, disc);
        assert_eq!(last(&a), "1 face picked");
        typed(&mut a, "\n");
        assert_eq!(
            last(&a),
            "DeleteFaces: deleted 1 face",
            "{:?}",
            a.hud.cmd.transcript()
        );
        let rest = summary(&a, id);
        assert_eq!(rest["face_types"], json!({"CYLINDER": 1, "PLANE": 1}));
        assert_eq!(rest["airtight"], Value::Bool(false));
    }

    /// The side picked: the two discs are no single shell, so each stays a surface.
    #[test]
    fn delete_a_cylinder_side_leaves_two_discs() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let side = face_where(&a, id, json!({"CYLINDER": 1}), None);
        preselect(&mut a, id, &[side]);
        typed(&mut a, "DeleteFaces\n");
        assert_eq!(
            last(&a),
            "DeleteFaces: deleted 1 face",
            "{:?}",
            a.hud.cmd.transcript()
        );
        let kinds: Vec<Value> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| summary(&a, hd::Id(o.id))["face_types"].clone())
            .collect();
        assert_eq!(kinds, vec![json!({"PLANE": 1}), json!({"PLANE": 1})]);
    }

    /// Every face picked deletes the object; a picked face picked again is dropped.
    #[test]
    fn delete_every_face_deletes_the_object() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":1,"dy":2,"dz":3}"#);
        typed(&mut a, "DeleteFaces\n");
        for f in 0..6 {
            let _ = a.delete_faces_pick_solid(id, f);
        }
        let _ = a.delete_faces_pick_solid(id, 2);
        assert_eq!(last(&a), "5 faces picked");
        let _ = a.delete_faces_pick_solid(id, 2);
        typed(&mut a, "\n");
        assert_eq!(last(&a), "DeleteFaces: deleted 6 faces");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// A single surface has no face to delete; nothing changes.
    #[test]
    fn delete_refuses_a_single_surface() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let top = face_where(&a, id, json!({"PLANE": 1}), Some(4.0));
        preselect(&mut a, id, &[top]);
        typed(&mut a, "ExtractSrf\n");
        let face = hd::Id(a.scene.doc.objects.last().unwrap().id);
        assert_eq!(total(&a, face), 1);
        let n = doc(&a).undo_count();
        preselect(&mut a, face, &[0]);
        typed(&mut a, "DeleteFaces\n");
        assert!(
            last(&a).ends_with("is a single surface -- it has no face to delete; nothing changed"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), n);
    }

    /// Acceptance 3: a MeshBox of 1 by 1 by 1 faces loses one quad.
    #[test]
    fn delete_a_mesh_face() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,3,0\n4\n",
        );
        let id = hd::Id(a.scene.doc.objects[0].id);
        assert_eq!(doc(&a).mesh_face_counts(id).unwrap(), (0, 6));
        let n = doc(&a).undo_count();
        a.scene.selected.clear();
        typed(&mut a, "DeleteFaces\n");
        let _ = a.delete_faces_pick_mesh(id, 4);
        typed(&mut a, "\n");
        assert_eq!(
            last(&a),
            "DeleteFaces: deleted 1 face",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(doc(&a).undo_count(), n + 1);
        assert_eq!(doc(&a).mesh_face_counts(id).unwrap(), (0, 5));
        match &a.scene.doc.objects[0].geometry {
            Geometry::Mesh { triangles, .. } => assert_eq!(triangles.len(), 10),
            g => panic!("not a mesh: {g:?}"),
        }
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).mesh_face_counts(id).unwrap(), (0, 6));
    }

    /// Acceptance 4: Enter with nothing picked cancels; no Undo record.
    #[test]
    fn delete_with_nothing_picked_cancels() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        a.sel_parts.clear();
        let n = doc(&a).undo_count();
        typed(&mut a, "DeleteFaces\n\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(doc(&a).undo_count(), n);
        assert_eq!(
            summary(&a, hd::Id(a.scene.doc.objects[0].id))["face_types"],
            json!({"PLANE": 6})
        );
    }
}
