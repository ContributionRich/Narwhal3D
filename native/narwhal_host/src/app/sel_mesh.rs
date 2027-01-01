// SPDX-License-Identifier: GPL-3.0-or-later
//! SelConnectedMeshFaces (#1686) and SelNakedMeshEdgePt (#1687): sub-object picks on
//! meshes. Nothing is changed and no Undo record is made.
//!
//! * SelConnectedMeshFaces uses ExtractConnectedMeshFaces' rule (pure_core
//!   `mesh_extract::connected`): faces sharing an edge by position, across edges whose
//!   face normals differ by less than AngleTolerance (0: any).
//! * SelNakedMeshEdgePt: the vertices of the edges one face uses that have no coincident
//!   twin (an unwelded seam is not naked).
//!
//! * SelMeshFacesByArea / AspectRatio / DraftAngle / EdgeLength (#1920-#1922): the faces
//!   ExtractMeshFacesBy* would take (`mesh_extract_cmds`), sub-selected instead.
//!
//! OURS: the picks replace earlier sub-object picks, and the meshes themselves are
//! deselected so that commands act on the parts.
use super::*;
use narwhal_host_select::PartKind;
use narwhal_pure_core::mesh_edit::{self, ExtractBy};
use narwhal_pure_core::mesh_extract;

impl App {
    /// Makes `parts` the sub-object selection; the objects holding them are deselected.
    pub(in crate::app) fn set_mesh_parts(&mut self, parts: Vec<(u128, PartKind, u32)>) {
        let owners: std::collections::HashSet<[u8; 16]> =
            parts.iter().map(|p| p.0.to_le_bytes()).collect();
        let objects = &self.scene.doc.objects;
        self.scene.selected.retain(|&k| {
            objects
                .get(k as usize)
                .is_none_or(|o| !owners.contains(&o.id))
        });
        self.sel_points.clear();
        self.sel_parts = parts;
    }

    pub(in crate::app) fn sel_naked_mesh_points(&mut self, ids: &[hd::Id]) -> Changed {
        const NAME: &str = "SelNakedMeshEdgePt";
        let meshes: Vec<_> = self
            .pickable_meshes()
            .into_iter()
            .filter(|(id, _, _)| ids.contains(id))
            .collect();
        if meshes.is_empty() {
            return self.curve_tool_end(format!("{NAME}: no mesh objects"), false);
        }
        let mut parts = Vec::new();
        for (id, v, f) in &meshes {
            // No angle is above 180 degrees: only the naked edges come back.
            let edges = mesh_edit::extract_edges(v, f, ExtractBy::Angle(180.0, 180.0), true);
            let mut at: Vec<u32> = edges.into_iter().flatten().collect();
            at.sort_unstable();
            at.dedup();
            let id = u128::from_le_bytes(id.0);
            parts.extend(at.into_iter().map(|k| (id, PartKind::Vertex, k)));
        }
        let n = parts.len();
        self.set_mesh_parts(parts);
        let what = if n == 1 { "vertex" } else { "vertices" };
        let mut message = format!("{NAME}: {n} mesh {what} selected");
        let others = ids.len() - meshes.len();
        if others > 0 {
            message.push_str(&format!("; {others} object(s) that are not meshes ignored"));
        }
        self.curve_tool_end(message, false)
    }

    /// SelMeshFacesBy*: `picked` faces of each mesh become the sub-object selection.
    pub(in crate::app) fn select_filtered_faces(
        &mut self,
        name: &str,
        picked: &[(hd::Id, Vec<usize>)],
        mut notes: Vec<String>,
    ) -> Changed {
        let parts: Vec<_> = picked
            .iter()
            .flat_map(|(id, take)| {
                let owner = u128::from_le_bytes(id.0);
                take.iter().map(move |&k| (owner, PartKind::Face, k as u32))
            })
            .collect();
        let n = parts.len();
        self.set_mesh_parts(parts);
        let what = if n == 1 { "face" } else { "faces" };
        notes.insert(0, format!("{name}: {n} mesh {what} selected"));
        self.curve_tool_end(notes.join("\n"), false)
    }

    pub(in crate::app) fn sel_connected_mesh_faces(&mut self, id: hd::Id, face: usize) -> Changed {
        let angle = self.mesh_session().connected.angle();
        let Some((_, v, f)) = self.pickable_meshes().into_iter().find(|m| m.0 == id) else {
            return quiet();
        };
        let take = mesh_extract::connected(&v, &f, face, angle);
        let n = take.len();
        let owner = u128::from_le_bytes(id.0);
        self.set_mesh_parts(
            take.into_iter()
                .map(|k| (owner, PartKind::Face, k as u32))
                .collect(),
        );
        let what = if n == 1 { "face" } else { "faces" };
        self.curve_tool_end(
            format!("SelConnectedMeshFaces: {n} mesh {what} selected"),
            false,
        )
    }
}

#[cfg(test)]
#[path = "sel_mesh_tests.rs"]
mod tests;

impl App {
    /// SelMeshPart (#1931): the faces reached from the picked one across WELDED edges
    /// (pure_core `mesh_edit::welded_part`, ExtractMeshPart's rule), up to naked and unwelded
    /// edges. MEASURED (help: select mesh faces commands): "selects all mesh faces radiating
    /// out from the selected face to naked or unwelded edges in the parent mesh object".
    /// OURS: an edge that three or more faces share is crossed (the help lists no stop there).
    pub(in crate::app) fn sel_mesh_part(&mut self, id: hd::Id, face: usize) -> Changed {
        let Some((_, _, f)) = self.pickable_meshes().into_iter().find(|m| m.0 == id) else {
            return quiet();
        };
        let take = mesh_edit::welded_part(&f, face, false);
        let n = take.len();
        let owner = u128::from_le_bytes(id.0);
        self.set_mesh_parts(
            take.into_iter()
                .map(|k| (owner, PartKind::Face, k as u32))
                .collect(),
        );
        let what = if n == 1 { "face" } else { "faces" };
        self.curve_tool_end(format!("SelMeshPart: {n} mesh {what} selected"), false)
    }
}
