// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands acting on picked sub-objects of exact solids (faces and edges): Move and
//! the Gumball translate them through geometry_core's exact topology-local move, as one
//! Undo record. Anything that cannot stay exact is refused by name.

use super::App;
use crate::document::Geometry;
use crate::exact;
use narwhal_host_select::PartKind;

impl App {
    /// Moves the picked faces, edges and vertices by the translation `m` (row-major); returns how
    /// many objects changed.
    pub(super) fn move_parts(&mut self, m: &[f64; 16]) -> Result<usize, String> {
        let identity_part =
            (0..3).all(|r| (0..3).all(|c| m[4 * r + c] == f64::from(u8::from(r == c))));
        if !identity_part || m[12] != 0.0 || m[13] != 0.0 || m[14] != 0.0 || m[15] != 1.0 {
            return Err(
                "rotating or scaling faces and edges of a solid is not implemented yet".into(),
            );
        }
        let v = [m[3], m[7], m[11]];
        // Per solid, its picked parts moved in turn (the exact local move keeps the
        // topology and its MapShapes numbering, which geometry_core verifies).
        let mut moved: Vec<([u8; 16], exact::Source)> = Vec::new();
        for &(obj, kind, index) in &self.sel_parts {
            let component = match kind {
                PartKind::Face => exact::COMPONENT_FACE,
                PartKind::Edge => exact::COMPONENT_EDGE,
                PartKind::Vertex => exact::COMPONENT_VERTEX,
            };
            let o = self
                .scene
                .doc
                .objects
                .get(obj as usize)
                .ok_or("the picked object is gone")?;
            let source = match moved.iter().find(|(id, _)| *id == o.id) {
                Some((_, s)) => s.clone(),
                None => match &o.geometry {
                    Geometry::Solid(s) => s.clone(),
                    _ => {
                        return Err("moving faces and edges of surfaces and meshes is not \
                                    implemented yet"
                            .into())
                    }
                },
            };
            let next = exact::move_component(&source, component, index, v)?;
            match moved.iter_mut().find(|(id, _)| *id == o.id) {
                Some(e) => e.1 = next,
                None => moved.push((o.id, next)),
            }
        }
        let names: Vec<String> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| moved.iter().any(|(id, _)| *id == o.id))
            .map(|o| o.id_string())
            .collect();
        let n = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let (_, s) = moved.iter().find(|(i, _)| i == id).ok_or("lost")?;
                *g = Geometry::Solid(s.clone());
                Ok(())
            })?;
        if n > 0 {
            self.scene.rebuild();
        }
        Ok(n)
    }

    /// Delete (with faces picked) and DeleteFace: each solid loses its picked faces as
    /// ONE Undo step, through host_document's exact `object_without_faces` (geometry_core
    /// removes the faces from the OCCT master; the result is an open polysurface with no
    /// recipe). Picked edges or vertices are refused by name, nothing changes.
    pub(super) fn delete_faces(&mut self) -> Result<(String, bool), String> {
        let mut per: Vec<(narwhal_host_document::Id, Vec<u32>)> = Vec::new();
        for &(obj, kind, index) in &self.sel_parts {
            if kind != PartKind::Face {
                return Err(
                    "deleting edges and vertices of a solid is not implemented yet \
                            (pick faces only)"
                        .into(),
                );
            }
            let o = self
                .scene
                .doc
                .objects
                .get(obj as usize)
                .ok_or("the picked object is gone")?;
            let id = narwhal_host_document::Id(o.id);
            match per.iter_mut().find(|(i, _)| *i == id) {
                Some((_, f)) => f.push(index),
                None => per.push((id, vec![index])),
            }
        }
        if per.is_empty() {
            return Err("pick faces first (Ctrl+Shift+click)".into());
        }
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let mut objects = Vec::new();
        for (id, faces) in &per {
            objects.push(
                a.doc
                    .object_without_faces(*id, faces)
                    .map_err(|e| e.message().to_string())?,
            );
        }
        let n: usize = per.iter().map(|(_, f)| f.len()).sum();
        let mut tx = a.doc.begin("DeleteFace");
        for o in objects {
            tx.replace_object(o).map_err(|e| e.message().to_string())?;
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.sel_parts.clear();
        self.scene.rebuild();
        Ok((n.to_string(), true))
    }

    /// The bounding-box centre of the picked parts' drawn points.
    pub(super) fn parts_centre(&self) -> Option<crate::exact::P3> {
        let parts = crate::mouse::scene(&self.scene, false, &[]);
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for &(obj, kind, index) in &self.sel_parts {
            let Some(p) = parts
                .objects
                .get(obj as usize)
                .and_then(|o| o.parts.iter().find(|p| p.kind == kind && p.index == index))
            else {
                continue;
            };
            let d = &p.display;
            for q in d
                .polylines
                .iter()
                .flatten()
                .chain(d.triangles.iter().flatten())
                .chain(&d.points)
            {
                for i in 0..3 {
                    lo[i] = lo[i].min(q[i]);
                    hi[i] = hi[i].max(q[i]);
                }
            }
        }
        (lo[0] <= hi[0]).then(|| [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0))
    }
}
