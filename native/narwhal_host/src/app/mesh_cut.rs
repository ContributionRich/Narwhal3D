// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshBooleanSplit (#1679), SplitMeshWithCurve (#1678) and MeshSelfIntersect (#1680):
//! mesh commands on mesh objects, typed through `mesh_bool`'s command line (two-set picks,
//! DeleteInput). The geometry is `narwhal_pure_core::mesh_boolean::boolean_split`,
//! `mesh_split::split_with_polyline` and `mesh_self_intersect`. Each successful run is ONE
//! Undo step; a run that changes nothing records none.
use super::App;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_boolean::{boolean_split, Closed, Refused};
use narwhal_pure_core::mesh_self_intersect::self_intersections;
use narwhal_pure_core::mesh_split::split_with_polyline;

type P3 = [f64; 3];
type Tri = [u32; 3];

fn triangles(faces: &[[u32; 4]]) -> Vec<Tri> {
    faces
        .iter()
        .flat_map(|f| {
            if f[2] == f[3] {
                vec![[f[0], f[1], f[2]]]
            } else {
                vec![[f[0], f[1], f[2]], [f[0], f[2], f[3]]]
            }
        })
        .collect()
}

impl App {
    fn is_mesh(&self, id: hd::Id) -> Option<bool> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map(|o| matches!(o.geometry, Geometry::Mesh { .. }))
    }

    /// The stored triangles of mesh `id`, or why it cannot take part.
    fn mesh_tris(&self, id: hd::Id) -> Result<(Vec<P3>, Vec<Tri>), String> {
        let name = self.label_of(id);
        match self.is_mesh(id) {
            Some(true) => {}
            Some(false) => return Err(format!("'{name}' is not a mesh (mesh it first)")),
            None => return Err("an object is no longer in the document".into()),
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (v, f) = doc
            .mesh_faces(id)
            .map_err(|e| format!("'{name}': {}", e.message().trim()))?;
        Ok((v, triangles(&f)))
    }

    /// Replaces (`delete`) or keeps `remove` and adds `meshes` (each with the attributes
    /// of its source) as ONE Undo step `name`; the new objects are selected.
    fn store_meshes(
        &mut self,
        name: &str,
        remove: &[hd::Id],
        meshes: Vec<(hd::Id, Vec<P3>, Vec<Tri>)>,
        delete: bool,
    ) -> Result<(), String> {
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut parts = Vec::new();
        for (source, v, t) in meshes {
            let quads: Vec<[u32; 4]> = t.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
            let bytes = hd::build::mesh_with_vertex_normals(&v, &quads)
                .map_err(|e| e.message().trim().to_string())?;
            let attributes = &doc.object(source).ok_or("no such object")?.attributes;
            let mut part = doc
                .new_object(bytes, attributes.layer)
                .map_err(|e| e.message().trim().to_string())?;
            part.attributes = attributes.clone();
            parts.push(part);
        }
        let keep: Vec<[u8; 16]> = parts.iter().map(|p| p.id.0).collect();
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(name, |t| {
                if delete {
                    for id in remove {
                        t.delete_object(*id)?;
                    }
                }
                for part in parts {
                    t.add_object(part)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = keep;
        Ok(())
    }

    /// MeshBooleanSplit: each closed mesh of `a` becomes its part inside the union of
    /// the closed meshes `b` and its part outside; `b` stays.
    pub(super) fn mesh_boolean_split(
        &mut self,
        name: &str,
        a: &[hd::Id],
        b: &[hd::Id],
        delete: bool,
    ) -> Result<String, String> {
        self.ensure_authority()?;
        let closed = |s: &Self, id: hd::Id| -> Result<Closed, String> {
            let (vertices, t) = s.mesh_tris(id)?;
            let faces = t.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
            Ok(Closed { vertices, faces })
        };
        // A mesh in both sets is split, not a cutter.
        let b: Vec<hd::Id> = b.iter().filter(|id| !a.contains(id)).copied().collect();
        let mb = b
            .iter()
            .map(|id| closed(self, *id))
            .collect::<Result<Vec<_>, _>>()?;
        let rb: Vec<&Closed> = mb.iter().collect();
        let mut made = Vec::new();
        let mut used = Vec::new();
        if b.is_empty() {
            return Err("select cutting meshes".into());
        }
        for id in a {
            let m = closed(self, *id)?;
            let label = self.label_of(*id);
            let split = boolean_split(&m, &rb).map_err(|r| match r {
                Refused::Open(0, why) => format!("'{label}' is not closed: {why}"),
                Refused::Open(k, why) => {
                    format!("'{}' is not closed: {why}", self.label_of(b[k - 1]))
                }
                Refused::NotClosed(why) => {
                    format!("a piece would not be a closed mesh ({why})")
                }
            })?;
            if let Some((inside, outside)) = split {
                used.push(*id);
                for p in [inside, outside] {
                    made.push((*id, p.vertices, triangles(&p.faces)));
                }
            }
        }
        if made.is_empty() {
            return Err("the cutting meshes do not split the meshes".into());
        }
        let (n, k) = (used.len(), made.len());
        self.store_meshes(name, &used, made, delete)?;
        Ok(format!("split {n} mesh(es) into {k} closed meshes"))
    }

    /// SplitMeshWithCurve: each mesh of `meshes` cut along the polylines `curves`
    /// projected along `dir` (None: the view direction).
    pub(super) fn split_mesh_with_curve(
        &mut self,
        name: &str,
        meshes: &[hd::Id],
        curves: &[hd::Id],
        dir: Option<P3>,
        delete: bool,
    ) -> Result<String, String> {
        self.ensure_authority()?;
        let dir = dir.unwrap_or_else(|| self.scene.camera().forward());
        let mut cutters: Vec<Vec<P3>> = Vec::new();
        for id in curves {
            let label = self.label_of(*id);
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id == id.0)
                .ok_or("an object is no longer in the document")?;
            let Geometry::Curve(c) = &o.geometry else {
                return Err(format!("'{label}' is not a curve"));
            };
            if c.order != 2 {
                return Err(format!(
                    "'{label}' is curved: cutting along curved curves is not implemented \
                     yet (lines and polylines only)"
                ));
            }
            let pts: Vec<P3> = c
                .cvs
                .chunks(4)
                .map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
                .collect();
            cutters.push(pts);
        }
        let mut made = Vec::new();
        let mut used = Vec::new();
        for id in meshes {
            if curves.contains(id) {
                continue;
            }
            let (v, t) = self.mesh_tris(*id)?;
            // Each cutter cuts every piece the earlier ones made.
            let mut pieces = vec![(v, t)];
            let mut cut = false;
            for c in &cutters {
                let mut next = Vec::new();
                for (v, t) in pieces {
                    match split_with_polyline(&v, &t, c, dir) {
                        Some(ps) => {
                            cut = true;
                            next.extend(ps.into_iter().map(|p| (p.vertices, p.triangles)));
                        }
                        None => next.push((v, t)),
                    }
                }
                pieces = next;
            }
            if !cut {
                continue;
            }
            used.push(*id);
            for (v, t) in pieces {
                made.push((*id, v, t));
            }
        }
        if made.is_empty() {
            return Err("the projected curves do not split the meshes".into());
        }
        let (n, k) = (used.len(), made.len());
        self.store_meshes(name, &used, made, delete)?;
        Ok(format!("split {n} mesh(es) into {k} pieces"))
    }

    /// MeshSelfIntersect: one polyline per chain of self-intersection segments of each
    /// selected mesh, added as ONE Undo step.
    pub(super) fn mesh_self_intersect(
        &mut self,
        name: &str,
        picked: &[hd::Id],
    ) -> Result<String, String> {
        self.ensure_authority()?;
        let mut lines = Vec::new();
        for id in picked {
            let (v, t) = self.mesh_tris(*id)?;
            for l in self_intersections(&v, &t) {
                lines.push((*id, l));
            }
        }
        if lines.is_empty() {
            return Err("no self-intersections found".into());
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut parts = Vec::new();
        for (source, l) in &lines {
            let cv: Vec<f64> = l.iter().flatten().copied().collect();
            let knots: Vec<f64> = (0..l.len()).map(|k| k as f64).collect();
            let bytes = hd::build::nurbs_curve(3, false, 2, l.len() as i32, &cv, &knots)
                .map_err(|e| e.message().trim().to_string())?;
            let layer = doc
                .object(*source)
                .ok_or("no such object")?
                .attributes
                .layer;
            parts.push(
                doc.new_object(bytes, layer)
                    .map_err(|e| e.message().trim().to_string())?,
            );
        }
        let keep: Vec<[u8; 16]> = parts.iter().map(|p| p.id.0).collect();
        let n = parts.len();
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(name, |t| {
                for part in parts {
                    t.add_object(part)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = keep;
        Ok(format!("made {n} polyline(s)"))
    }
}

#[cfg(test)]
#[path = "mesh_cut_tests.rs"]
mod tests;
