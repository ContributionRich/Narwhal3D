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
            return self.transform_parts(m);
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
                .get(self.part_object(obj).unwrap_or(usize::MAX))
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

    /// Rotate / scale (any similarity about its own pivot, as the world matrix `m`) of
    /// the picked parts through host_document's exact `object_with_transformed_parts`
    /// (adjacent faces re-solved by geometry_core), ONE Undo step for every solid.
    /// Its refusals ("refused: ...") pass through by name; nothing changes then.
    fn transform_parts(&mut self, m: &[f64; 16]) -> Result<usize, String> {
        let mut per: Vec<(narwhal_host_document::Id, u32, Vec<u32>)> = Vec::new();
        for &(obj, kind, index) in &self.sel_parts {
            let k = match kind {
                PartKind::Face => 1,
                PartKind::Edge => 2,
                PartKind::Vertex => 3,
            };
            let o = self
                .scene
                .doc
                .objects
                .get(self.part_object(obj).unwrap_or(usize::MAX))
                .ok_or("the picked object is gone")?;
            let id = narwhal_host_document::Id(o.id);
            match per.iter_mut().find(|(i, _, _)| *i == id) {
                Some((_, pk, _)) if *pk != k => {
                    return Err("rotating or scaling different kinds of parts of one solid \
                                together is not implemented yet"
                        .into())
                }
                Some((_, _, v)) => v.push(index),
                None => per.push((id, k, vec![index])),
            }
        }
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let mut objects = Vec::new();
        for (id, kind, parts) in &per {
            objects.push(
                a.doc
                    .object_with_transformed_parts(*id, *kind, parts, m)
                    .map_err(|e| e.message().to_string())?,
            );
        }
        let mut tx = a.doc.begin("TransformParts");
        for o in objects {
            tx.replace_object(o).map_err(|e| e.message().to_string())?;
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(per.len())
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
                .get(self.part_object(obj).unwrap_or(usize::MAX))
                .ok_or("the picked object is gone")?;
            if matches!(o.geometry, crate::document::Geometry::Mesh { .. }) {
                return Err("mesh faces are deleted with DeleteMeshFaces".into());
            }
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

    /// The picked parts for the AI link (#83). Only an exact solid's parts are numbered as
    /// its kernel shape is (from 0 here, from 1 there); the parts of a polysurface or a mesh
    /// have the numbers of their own file record, so they go out without one.
    pub(super) fn part_facts(&self) -> Vec<narwhal_host_automation::SelectedPart> {
        use narwhal_host_document::SubObjectKind;
        self.sel_parts
            .iter()
            .filter_map(|&(id, kind, index)| {
                let object = &self.scene.doc.objects[self.part_object(id)?];
                Some(narwhal_host_automation::SelectedPart {
                    object: narwhal_host_document::Id(object.id),
                    kind: match kind {
                        PartKind::Face => SubObjectKind::Face,
                        PartKind::Edge => SubObjectKind::Edge,
                        PartKind::Vertex => SubObjectKind::Vertex,
                    },
                    index: matches!(object.geometry, Geometry::Solid(_)).then_some(index + 1),
                })
            })
            .collect()
    }

    /// The position of the object a picked part belongs to (`sel_parts` hold ids).
    pub(super) fn part_object(&self, id: u128) -> Option<usize> {
        let id = id.to_le_bytes();
        self.scene.doc.objects.iter().position(|o| o.id == id)
    }

    /// `sel_parts` as host_select numbers objects (positions); gone objects drop out.
    pub(super) fn parts_by_index(&self) -> Vec<(u128, narwhal_host_select::PartKind, u32)> {
        self.sel_parts
            .iter()
            .filter_map(|&(id, kind, i)| Some((self.part_object(id)? as u128, kind, i)))
            .collect()
    }

    /// Parts from host_select (by position) stored by stable object id.
    pub(super) fn parts_by_id(
        &self,
        parts: Vec<(u128, narwhal_host_select::PartKind, u32)>,
    ) -> Vec<(u128, narwhal_host_select::PartKind, u32)> {
        parts
            .into_iter()
            .filter_map(|(k, kind, i)| {
                let o = self.scene.doc.objects.get(k as usize)?;
                Some((u128::from_le_bytes(o.id), kind, i))
            })
            .collect()
    }

    /// What the picked parts are drawn from. Mesh faces are not sub-objects a click
    /// picks, so the picked ones (SelConnectedMeshFaces) are added here from the stored
    /// faces.
    pub(super) fn part_scene(&self) -> narwhal_host_select::Scene {
        let mut scene = crate::mouse::scene(&self.scene, false, &[]);
        let Some(a) = self.history.authority.as_ref() else {
            return scene;
        };
        let mut read = std::collections::HashMap::new();
        for &(obj, kind, index) in &self.sel_parts {
            let Some(k) = self.part_object(obj) else {
                continue;
            };
            let object = &self.scene.doc.objects[k];
            if kind != PartKind::Face
                || !matches!(object.geometry, crate::document::Geometry::Mesh { .. })
            {
                continue;
            }
            let mesh = read
                .entry(k)
                .or_insert_with(|| a.doc.mesh_faces(narwhal_host_document::Id(object.id)).ok());
            let Some((v, faces)) = mesh else {
                continue;
            };
            let Some(face) = faces.get(index as usize) else {
                continue;
            };
            let corners = narwhal_pure_core::mesh_edit::corners(face);
            let mut ring: Vec<_> = corners.iter().map(|&c| v[c as usize]).collect();
            let triangles = (1..ring.len().saturating_sub(1))
                .map(|i| [ring[0], ring[i], ring[i + 1]])
                .collect();
            ring.push(ring[0]);
            if let Some(o) = scene.objects.get_mut(k) {
                o.parts.push(narwhal_host_select::Part {
                    kind,
                    index,
                    display: narwhal_host_select::Display {
                        polylines: vec![ring],
                        triangles,
                        ..Default::default()
                    },
                });
            }
        }
        scene
    }

    /// The bounding-box centre of the picked parts' drawn points.
    pub(super) fn parts_centre(&self) -> Option<crate::exact::P3> {
        let parts = self.part_scene();
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for &(obj, kind, index) in &self.sel_parts {
            let Some(p) = parts
                .objects
                .get(self.part_object(obj).unwrap_or(usize::MAX))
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
