// SPDX-License-Identifier: GPL-3.0-or-later
//! JoinCopy on meshes (reference help: JoinCopy joins meshes too, keeping the originals;
//! `JoinDisjointMeshes=Yes` joins meshes that do not touch into one mesh object).
//!
//! Meshes that share a vertex position (within the document tolerance) are one group;
//! each group of two or more becomes ONE new mesh whose vertices and faces are the
//! members' own, appended (a join, not a weld: no vertex is merged). With
//! `JoinDisjointMeshes=Yes` every selected mesh is one group. OURS (flagged): meshes
//! join only with meshes; a selection that mixes meshes with curves or surfaces is
//! refused by name.
use super::curves1::mesh_prims::Mesh;
use super::App;
use narwhal_host_document as hd;

/// Groups of indices into `meshes` that touch (share a vertex within `tol`), each
/// sorted; all in one group when `disjoint`.
pub(super) fn touching_groups(
    meshes: &[Vec<[f64; 3]>],
    tol: f64,
    disjoint: bool,
) -> Vec<Vec<usize>> {
    let n = meshes.len();
    if disjoint {
        return vec![(0..n).collect()];
    }
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(p: &mut [usize], mut k: usize) -> usize {
        while p[k] != k {
            p[k] = p[p[k]];
            k = p[k];
        }
        k
    }
    // Vertices bucketed by cells of the tolerance: a touching pair lies in neighbouring cells.
    let cell = tol.max(1e-12);
    let key = |p: &[f64; 3]| p.map(|v| (v / cell).floor() as i64);
    let mut grid: std::collections::HashMap<[i64; 3], Vec<(usize, [f64; 3])>> =
        std::collections::HashMap::new();
    for (m, vs) in meshes.iter().enumerate() {
        for p in vs {
            grid.entry(key(p)).or_default().push((m, *p));
        }
    }
    for (m, vs) in meshes.iter().enumerate() {
        for p in vs {
            let k = key(p);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let Some(list) = grid.get(&[k[0] + dx, k[1] + dy, k[2] + dz]) else {
                            continue;
                        };
                        for (o, q) in list {
                            if *o == m {
                                continue;
                            }
                            let d = (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>().sqrt();
                            if d <= tol {
                                let (a, b) = (root(&mut parent, m), root(&mut parent, *o));
                                parent[a] = b;
                            }
                        }
                    }
                }
            }
        }
    }
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for k in 0..n {
        let r = root(&mut parent, k);
        groups.entry(r).or_default().push(k);
    }
    let mut out: Vec<Vec<usize>> = groups.into_values().collect();
    out.sort();
    out
}

/// The members' vertices and faces appended, in order.
pub(super) fn appended(parts: &[hd::MeshFaces]) -> Mesh {
    let mut m = Mesh {
        vertices: Vec::new(),
        faces: Vec::new(),
    };
    for (v, f) in parts {
        let base = m.vertices.len() as u32;
        m.vertices.extend_from_slice(v);
        m.faces.extend(f.iter().map(|q| q.map(|k| k + base)));
    }
    m
}

impl App {
    /// JoinCopy with meshes among `ids`: `None` when none is a mesh (the curve and
    /// surface join runs), else the outcome message and whether anything was made.
    pub(super) fn join_copy_meshes(
        &mut self,
        ids: &[hd::Id],
        disjoint: bool,
    ) -> Option<(String, bool)> {
        let is_mesh = |id: &hd::Id| {
            self.scene.doc.objects.iter().any(|o| {
                o.id == id.0 && matches!(o.geometry, crate::document::Geometry::Mesh { .. })
            })
        };
        let meshes: Vec<hd::Id> = ids.iter().copied().filter(is_mesh).collect();
        if meshes.is_empty() {
            return None;
        }
        if meshes.len() != ids.len() {
            return Some((
                "JoinCopy: meshes join only with meshes; select the meshes alone".into(),
                false,
            ));
        }
        Some(match self.join_copy_mesh_groups(&meshes, disjoint) {
            Ok(m) => (m, true),
            Err(e) => (format!("JoinCopy: {e}"), false),
        })
    }

    fn join_copy_mesh_groups(&mut self, ids: &[hd::Id], disjoint: bool) -> Result<String, String> {
        self.ensure_authority()?;
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let tol = a.doc.units().1;
        let mut parts = Vec::new();
        for id in ids {
            parts.push(
                a.doc
                    .mesh_faces(*id)
                    .map_err(|e| e.message().trim().to_string())?,
            );
        }
        let verts: Vec<Vec<[f64; 3]>> = parts.iter().map(|(v, _)| v.clone()).collect();
        let groups: Vec<Vec<usize>> = touching_groups(&verts, tol, disjoint)
            .into_iter()
            .filter(|g| g.len() >= 2)
            .collect();
        if groups.is_empty() {
            return Err(format!(
                "those meshes do not touch (within {tol}); JoinDisjointMeshes=Yes joins them anyway"
            ));
        }
        let mut archives = Vec::new();
        let mut shown = Vec::new();
        let mut joined = 0;
        for g in &groups {
            joined += g.len();
            let members: Vec<_> = g.iter().map(|&k| parts[k].clone()).collect();
            let (archive, geometry) = appended(&members).stored()?;
            archives.push(archive);
            shown.push(geometry);
        }
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let n = shown.len();
        let made = self.add_named("JoinCopy", shown, vec![None; n]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        let names = made?;
        Ok(format!(
            "Joined copies of {joined} meshes into {n}: {}",
            names.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_shared_vertex_or_all_when_disjoint() {
        let a = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
        let b = vec![[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let c = vec![[9.0, 0.0, 0.0]];
        let all = [a, b, c];
        assert_eq!(
            touching_groups(&all, 0.001, false),
            vec![vec![0, 1], vec![2]]
        );
        assert_eq!(touching_groups(&all, 0.001, true), vec![vec![0, 1, 2]]);
        let m = appended(&[
            (all[0].clone(), vec![[0, 1, 1, 1]]),
            (all[1].clone(), vec![[0, 1, 1, 1]]),
        ]);
        assert_eq!(m.vertices.len(), 4);
        assert_eq!(m.faces, vec![[0, 1, 1, 1], [2, 3, 3, 3]]);
    }
}

#[cfg(all(test, has_opennurbs))]
mod flow_tests {
    use super::super::tests::{app, typed};

    fn last(a: &super::App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// Two touching MeshPlanes: one joined copy, originals kept, one Undo. Apart: refused,
    /// then JoinDisjointMeshes=Yes makes one mesh of both.
    #[test]
    fn join_copy_joins_meshes() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n0,0,0\n2,2,0\n");
        typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n2,0,0\n4,2,0\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "JoinCopy\n");
        assert!(
            last(&a).contains("Joined copies of 2 meshes into 1"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "originals kept");
        match &a.scene.doc.objects[2].geometry {
            crate::document::Geometry::Mesh { vertices, .. } => assert_eq!(vertices.len(), 8),
            g => panic!("not a mesh: {g:?}"),
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo");
        typed(&mut a, "MeshPlane\n10,0,0\n12,2,0\n");
        a.scene.selected = vec![0, 2];
        a.sync();
        typed(&mut a, "JoinCopy\n");
        assert!(last(&a).contains("do not touch"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 3);
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "JoinCopy\nJoinDisjointMeshes=Yes\n");
        a.scene.selected = vec![0, 2];
        a.sync();
        typed(&mut a, "\n");
        assert!(
            last(&a).contains("Joined copies of 2 meshes into 1"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 4);
    }
}
