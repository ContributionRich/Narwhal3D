// SPDX-License-Identifier: GPL-3.0-or-later
//! SelMeshEdges (#1912): sub-selects edges of the selected meshes, and SelEdgeLoop (#1911):
//! the loops of mesh edges through picked edges (pure_core `mesh_edit::edge_loop`). Nothing
//! is changed and no Undo record is made.
//!
//! SelEdgeLoop, OURS: each picked edge adds its loop to the mesh edges already picked; the
//! reference's Ctrl-pick to drop a loop, its brighter picked edge and SubD edges are not
//! implemented yet (SubD objects are not meshes here, so they are not pickable).
//!
//! MEASURED (help, SelMeshEdges): "selects edges from the parent mesh determined by an
//! angle between mesh face normals"; Select edges by `Unwelded` ("edges with coincident
//! vertices"), `BreakAngle` (`GreaterThan` the minimum, `LessThan` the maximum angle) and
//! `Naked` ("edges that have only one face associated"). The rules are pure_core
//! `mesh_edit::extract_edges`, which ExtractMeshEdges uses too.
//!
//! OURS: the defaults (BreakAngle, GreaterThan 30, LessThan 180), the wording, and that
//! the two sides of an unwelded seam are one picked edge (the first in edge order), so a
//! box with unwelded corners has 12 edges, not 24. Picking a sample edge to set an angle
//! and the Increment spinner are not implemented and not offered.
//!
//! A picked mesh edge is a `PartKind::Edge` whose index is its place in
//! [`mesh_edge_list`] (the stored faces' edges, `[low, high]` vertex indices, in order):
//! the numbering Ctrl+Shift picking uses too (`App::add_mesh_edge_parts`).
use super::*;
use narwhal_host_select::PartKind;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_edit::{self, ExtractBy, Face};

const NAME: &str = "SelMeshEdges";

/// The mesh's edges, `[low, high]`, in the order their sub-object indices number them.
pub(in crate::app) fn mesh_edge_list(faces: &[Face]) -> Vec<[u32; 2]> {
    mesh_edit::edges(faces).into_keys().collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    BreakAngle,
    Unwelded,
    Naked,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    by: By,
    greater: f64,
    less: f64,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            by: By::BreakAngle,
            greater: 30.0,
            less: 180.0,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let by = match self.by {
            By::BreakAngle => "BreakAngle",
            By::Unwelded => "Unwelded",
            By::Naked => "Naked",
        };
        let mut o = vec![format!("SelectEdgesBy={by}")];
        if self.by == By::BreakAngle {
            o.push(format!("GreaterThan={}", py_format_g(self.greater)));
            o.push(format!("LessThan={}", py_format_g(self.less)));
        }
        o
    }

    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        match opt {
            "SelectEdgesBy" => {
                self.by = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("breakangle") => By::BreakAngle,
                    Some("unwelded") => By::Unwelded,
                    Some("naked") => By::Naked,
                    _ => {
                        return Err(format!(
                            "{NAME}: SelectEdgesBy must be BreakAngle, Unwelded or Naked"
                        ))
                    }
                }
            }
            _ => {
                let Some(v) = value else {
                    return Err(format!("{NAME}: type {opt}=<degrees>"));
                };
                let d = match v.parse::<f64>() {
                    Ok(d) if (0.0..=180.0).contains(&d) => d,
                    _ => return Err(format!("{NAME}: {opt} must be 0 to 180 degrees")),
                };
                let (lo, hi) = if opt == "GreaterThan" {
                    (d, self.less)
                } else {
                    (self.greater, d)
                };
                if lo >= hi {
                    return Err(format!("{NAME}: GreaterThan must be less than LessThan"));
                }
                (self.greater, self.less) = (lo, hi);
            }
        }
        Ok(())
    }
}

/// The sub-object indices of the edges `s` chooses on one mesh: one per place (the two
/// sides of an unwelded seam are one edge), ascending.
fn chosen(v: &[P3], f: &[Face], s: &Session) -> Vec<u32> {
    let picked = match s.by {
        By::BreakAngle => {
            mesh_edit::extract_edges(v, f, ExtractBy::Angle(s.greater, s.less), false)
        }
        By::Unwelded => mesh_edit::extract_edges(v, f, ExtractBy::Unwelded, false),
        // No angle is above 180 degrees: only the naked edges come back.
        By::Naked => mesh_edit::extract_edges(v, f, ExtractBy::Angle(180.0, 180.0), true),
    };
    let all = mesh_edge_list(f);
    let place = |e: &[u32; 2]| {
        let (a, b) = (
            v[e[0] as usize].map(f64::to_bits),
            v[e[1] as usize].map(f64::to_bits),
        );
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    };
    let mut seen = std::collections::BTreeSet::new();
    picked
        .iter()
        .filter(|e| seen.insert(place(e)))
        .filter_map(|e| all.binary_search(e).ok().map(|k| k as u32))
        .collect()
}

impl App {
    pub(super) fn sel_mesh_edges_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.sel_mesh_edges.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// The chosen edges of the meshes among `ids` become the sub-object selection.
    pub(super) fn sel_mesh_edges(&mut self, ids: &[hd::Id]) -> Changed {
        let s = self
            .crv_tool
            .as_ref()
            .map(|r| r.sel_mesh_edges)
            .unwrap_or_default();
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
            let owner = u128::from_le_bytes(id.0);
            parts.extend(
                chosen(v, f, &s)
                    .into_iter()
                    .map(|k| (owner, PartKind::Edge, k)),
            );
        }
        let n = parts.len();
        self.set_mesh_parts(parts);
        let mut message = format!(
            "{NAME}: {n} mesh edge{} selected",
            if n == 1 { "" } else { "s" }
        );
        let others = ids.len() - meshes.len();
        if others > 0 {
            message.push_str(&format!("; {others} object(s) that are not meshes ignored"));
        }
        self.curve_tool_end(message, false)
    }
}

impl App {
    /// SelEdgeLoop: the loop through the picked edge joins the picked mesh edges.
    pub(super) fn sel_edge_loop_pick(&mut self, id: hd::Id, edge: [u32; 2]) -> Changed {
        let Some((_, _, f)) = self.pickable_meshes().into_iter().find(|m| m.0 == id) else {
            return quiet();
        };
        let list = mesh_edge_list(&f);
        let owner = u128::from_le_bytes(id.0);
        let mut parts: Vec<_> = (self.sel_parts.iter())
            .filter(|p| p.1 == PartKind::Edge)
            .filter(|p| {
                self.part_object(p.0).is_some_and(|k| {
                    matches!(self.scene.doc.objects[k].geometry, Geometry::Mesh { .. })
                })
            })
            .copied()
            .collect();
        for e in mesh_edit::edge_loop(&f, edge) {
            if let Ok(k) = list.binary_search(&e) {
                let part = (owner, PartKind::Edge, k as u32);
                if !parts.contains(&part) {
                    parts.push(part);
                }
            }
        }
        let n = parts.len();
        self.set_mesh_parts(parts);
        self.curve_tool_say(
            format!("{n} mesh edge{} picked", if n == 1 { "" } else { "s" }),
            false,
        )
    }

    /// SelEdgeLoop: Enter keeps the picked loops selected.
    pub(super) fn sel_edge_loop_done(&mut self) -> Changed {
        let n = (self.sel_parts.iter())
            .filter(|p| p.1 == PartKind::Edge)
            .count();
        self.curve_tool_end(
            format!(
                "SelEdgeLoop: {n} mesh edge{} selected",
                if n == 1 { "" } else { "s" }
            ),
            false,
        )
    }
}

#[cfg(test)]
#[path = "sel_mesh_edges_tests.rs"]
mod tests;
