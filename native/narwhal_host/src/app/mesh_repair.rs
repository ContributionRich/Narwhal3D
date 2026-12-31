// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshRepair (#1748): checks the selected meshes and repairs what it finds, step by step.
//!
//! The steps, in this order, each on by default and typed as options on the line
//! (`MeshRepair FillHoles=No`):
//! * `RemoveDegenerate` -- faces with no area go (`mesh_edit::cull_degenerate`);
//! * `UnifyNormals` -- faces that disagree with the rest are turned (`mesh_orient`);
//! * `FillHoles` -- each hole is filled with triangles on its own border vertices
//!   (`mesh_holes::fill_holes`);
//! * `CullUnused` -- vertices no face uses go.
//!
//! Each step reports how many it fixed; no vertex moves and none is added. A clean mesh
//! is reported as such and records no Undo step; every mesh changed is ONE Undo step.
//! OURS: openNURBS drops unused vertices whenever the faces change, so `CullUnused=No`
//! together with a step that leaves a vertex unused is refused by name.
use super::mesh_extrude::{is_key, options, yes_no};
use super::meshcmds::{drawn, Edit};
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit;
use narwhal_pure_core::mesh_holes::fill_holes;
use narwhal_pure_core::mesh_orient::{faces_to_turn, turned};

const NAME: &str = "MeshRepair";
const STEPS: [&str; 4] = [
    "RemoveDegenerate",
    "UnifyNormals",
    "FillHoles",
    "CullUnused",
];

/// What each step fixed, in [`STEPS`] order, and the faces afterwards.
pub fn repair(v: &[[f64; 3]], faces: &[[u32; 4]], on: [bool; 4]) -> ([usize; 4], Vec<[u32; 4]>) {
    let mut fixed = [0; 4];
    let mut f = faces.to_vec();
    if on[0] {
        let c = mesh_edit::cull_degenerate(v, &f);
        fixed[0] = c.removed + c.reshaped;
        if !c.faces.is_empty() {
            f = c.faces;
        } else {
            fixed[0] = 0;
        }
    }
    if on[1] {
        if let Ok(turn) = faces_to_turn(v, &f) {
            for (face, _) in f.iter_mut().zip(&turn).filter(|(_, t)| **t) {
                *face = turned(*face);
                fixed[1] += 1;
            }
        }
    }
    if on[2] {
        if let Ok(fill) = fill_holes(v, &drawn(&f)) {
            fixed[2] = fill.filled;
            f.extend(fill.faces.iter().map(|t| [t[0], t[1], t[2], t[2]]));
        }
    }
    let mut used = vec![false; v.len()];
    for face in &f {
        for &k in face {
            used[k as usize] = true;
        }
    }
    fixed[3] = used.iter().filter(|u| !**u).count();
    if !on[3] {
        fixed[3] = 0;
    }
    (fixed, f)
}

impl App {
    pub(super) fn mesh_repair_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let mut on = [true; 4];
        let mut bad = None;
        for (k, v) in options(line) {
            match (STEPS.iter().position(|s| is_key(&k, s)), yes_no(&v)) {
                (Some(i), Some(y)) => on[i] = y,
                _ => bad = Some(format!("{k}={v}")),
            }
        }
        let result = match bad {
            Some(w) => Err(format!(
                "unknown option '{w}' (RemoveDegenerate, UnifyNormals, FillHoles, CullUnused =Yes|No)"
            )),
            None => {
                let ids = self.selected_ids();
                self.edit_meshes_of(NAME, &ids, |doc, id, n| Self::repaired(doc, id, n, on))
            }
        };
        let (message, changed) = match result {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("{NAME}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    fn repaired(doc: &hd::Document, id: hd::Id, name: &str, on: [bool; 4]) -> Result<Edit, String> {
        let err = |e: hd::Error| format!("'{name}': {}; not changed", e.message().trim());
        let (v, faces) = doc.mesh_faces(id).map_err(err)?;
        let (fixed, f) = repair(&v, &faces, on);
        if fixed.iter().all(|n| *n == 0) {
            return Ok(Edit::Unchanged(format!(
                "'{name}' has no problem the chosen steps repair; not changed"
            )));
        }
        if !on[3] && repair(&v, &f, [false, false, false, true]).0[3] > 0 {
            return Err(format!(
                "'{name}': CullUnused=No with faces changed is not implemented yet (unused vertices \
                 are always dropped); not changed"
            ));
        }
        let archive = doc.mesh_archive_with_faces(id, &f).map_err(err)?;
        let (nv, nf) = mesh_edit::compact(&v, &f);
        let parts: Vec<String> = STEPS
            .iter()
            .zip(fixed)
            .filter(|(_, n)| *n > 0)
            .map(|(s, n)| format!("{s} fixed {n}"))
            .collect();
        Ok(Edit::Changed {
            line: format!("'{name}': {}", parts.join(", ")),
            archive,
            shown: Some(Geometry::Mesh {
                vertices: nv,
                triangles: drawn(&nf),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    const BOX: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    fn corners() -> Vec<[f64; 3]> {
        let c = [[0., 0.], [2., 0.], [2., 3.], [0., 3.]];
        (0..8)
            .map(|i| [c[i % 4][0], c[i % 4][1], if i < 4 { 0.0 } else { 4.0 }])
            .collect()
    }

    #[test]
    fn one_flipped_face_is_one_unify_fix_and_a_clean_box_needs_none() {
        let v = corners();
        assert_eq!(repair(&v, &BOX, [true; 4]).0, [0; 4]);
        let mut f = BOX.to_vec();
        f[2] = turned(f[2]);
        let (fixed, out) = repair(&v, &f, [true; 4]);
        assert_eq!(fixed, [0, 1, 0, 0]);
        assert_eq!(repair(&v, &out, [true; 4]).0, [0; 4], "repaired");
        // An open box: one hole filled.
        let (fixed, out) = repair(&v, &BOX[1..], [true; 4]);
        assert_eq!(fixed, [0, 0, 1, 0]);
        assert_eq!(out.len(), 5 + 2);
    }

    fn add(a: &mut App, faces: &[[u32; 4]]) {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&corners(), faces).unwrap());
        let g = Geometry::Mesh {
            vertices: corners(),
            triangles: drawn(faces),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    #[test]
    fn mesh_repair_in_the_app_reports_and_records_one_undo() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add(&mut a, &BOX);
        a.scene.selected = vec![0];
        let undo = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let steps = undo(&a);
        typed(&mut a, "MeshRepair\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("has no problem"), "{t}");
        assert_eq!(undo(&a), steps, "clean: no Undo");
        let mut f = BOX.to_vec();
        f[2] = turned(f[2]);
        add(&mut a, &f);
        a.scene.selected = vec![1];
        let steps = undo(&a);
        typed(&mut a, "MeshRepair\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("UnifyNormals fixed 1"), "{t}");
        assert_eq!(undo(&a), steps + 1, "one repair step");
        let d = &a.history.authority.as_ref().unwrap().doc;
        let id = d.object_ids()[1];
        let (_, stored) = d.mesh_faces(id).unwrap();
        assert_eq!(repair(&corners(), &stored, [true; 4]).0, [0; 4]);
    }
}
