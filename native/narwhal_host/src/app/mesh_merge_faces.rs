// SPDX-License-Identifier: GPL-3.0-or-later
//! MergeFaces (#1790), a child module of `curves1`: connected coplanar faces of a mesh
//! become fewer faces that cover the same region (`narwhal_pure_core::mesh_merge`). The mesh
//! stays the same object; the vertices no face uses go with their data. ONE Undo step for
//! all meshes of a run.
//!
//! OURS: meshes selected before the command are merged whole, at once; otherwise faces are
//! clicked and only those merge with one another. Coplanar is meant to the rounding of the
//! coordinates, no tolerance. A region becomes quads and triangles, not an n-gon, and a mesh
//! that has n-gons is refused. Vertices on a straight outline go when no other face needs
//! them.
use super::mesh_collapse::{by_object, plural, read_error, stored};
use super::*;
use crate::app::meshcmds::Edit;
use narwhal_pure_core::mesh_merge::merge;

const NAME: &str = "MergeFaces";

fn merge_edit(
    doc: &hd::Document,
    id: hd::Id,
    name: &str,
    picked: Option<&[usize]>,
) -> Result<Edit, String> {
    let (v, f) = doc.mesh_faces(id).map_err(|e| read_error(name, e))?;
    // Asked first, so that a mesh with n-gons is never called flat or not.
    let same = doc.mesh_archive_with_faces(id, &f);
    if let Err(e) = same {
        let e = e.message().trim().to_string();
        return Err(if e.contains("n-gons") {
            format!(
                "'{name}' has n-gons; merging faces of those is not implemented yet; not changed"
            )
        } else {
            format!("'{name}': {e}; not changed")
        });
    }
    let Some(m) = merge(&v, &f, picked) else {
        return Ok(Edit::Unchanged(format!(
            "nothing to merge in '{name}': no connected faces in one plane become fewer; not changed"
        )));
    };
    let archive = (doc.mesh_archive_with_faces(id, &m.faces)).map_err(|e| read_error(name, e))?;
    let line = format!(
        "merged {} of '{name}' into {} ({})",
        plural(m.before, "face", "faces"),
        m.after,
        plural(m.regions, "flat region", "flat regions"),
    );
    stored(name, line, archive, &m.faces, v.len())
}

impl App {
    /// MergeFaces started: meshes, or faces of meshes, selected before it run at once.
    pub(super) fn merge_faces_start(&mut self, ids: &[hd::Id]) -> Option<Changed> {
        let meshes: Vec<hd::Id> = self.pickable_meshes().into_iter().map(|m| m.0).collect();
        let picks: Vec<(hd::Id, usize)> = (self.sel_parts.iter())
            .filter(|p| p.1 == narwhal_host_select::PartKind::Face)
            .map(|p| (hd::Id(p.0.to_le_bytes()), p.2 as usize))
            .filter(|p| meshes.contains(&p.0))
            .collect();
        if !picks.is_empty() {
            return Some(self.merge_picked_faces(&picks));
        }
        if ids.is_empty() {
            return None;
        }
        if let Some(id) = ids.iter().find(|id| !meshes.contains(id)) {
            let name = self.label_of(*id);
            let no = format!("{NAME}: '{name}' is not a mesh; mesh commands take meshes");
            self.scene.selected.clear();
            return Some(self.curve_tool_say(no, false));
        }
        let done = self.edit_meshes_of(NAME, ids, |doc, id, mesh| merge_edit(doc, id, mesh, None));
        Some(self.mesh_edit_done(NAME, done))
    }

    pub(super) fn merge_picked_faces(&mut self, picks: &[(hd::Id, usize)]) -> Changed {
        let by = by_object(picks);
        let ids: Vec<hd::Id> = by.iter().map(|o| o.0).collect();
        let done = self.edit_meshes_of(NAME, &ids, |doc, id, mesh| {
            let mine = &by.iter().find(|o| o.0 == id).expect("picked").1;
            merge_edit(doc, id, mesh, Some(mine))
        });
        self.sel_parts.clear();
        self.mesh_edit_done(NAME, done)
    }
}

#[cfg(test)]
#[path = "mesh_merge_faces_tests.rs"]
mod tests;
