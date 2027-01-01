//! SPDX-License-Identifier: GPL-3.0-or-later
//! AlignVertices (#1518): the vertices of each selected mesh that lie closer together than
//! `DistanceToAdjust` come to one place (`mesh_edit::align_vertices`), moved in the stored
//! mesh. Nothing is welded: vertices and faces keep their number and order, and normals,
//! colours and texture data stay. ONE Undo step.
//!
//! * `DistanceToAdjust` -- 0.01 at first; also a number typed at the prompt.
//! * `AverageVertices=No` -- to the first vertex of the cluster; `Yes`: to their average.
//! * `NakedEdgesOnly=No` -- `Yes`: only the vertices on naked (or unwelded) edges take part,
//!   so a seam is closed without moving the inside of a mesh (AlignMeshVertices, #1847).
//!
//! AlignMeshVertices is another name of this command (MEASURED: the help page of
//! AlignVertices is the one it opens); it runs the same steps and its messages say
//! AlignVertices.
//!
//! OURS: the wording; a cluster is what lies closer than the distance to its first vertex,
//! so a row of near vertices does not collapse; NakedEdgesOnly is ours (the reference picks naked
//! edges one by one). SelectVertices and SelectNakedEdges are not
//! implemented yet and say so.
use super::*;
use crate::app::meshcmds::{drawn, Edit};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_edit;

const NAME: &str = "AlignVertices";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    distance: f64,
    average: bool,
    naked: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            distance: 0.01,
            average: false,
            naked: false,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec![
            "SelectVertices".into(),
            "SelectNakedEdges".into(),
            format!("DistanceToAdjust={}", py_format_g(self.distance)),
            format!(
                "AverageVertices={}",
                if self.average { "Yes" } else { "No" }
            ),
            format!("NakedEdgesOnly={}", if self.naked { "Yes" } else { "No" }),
        ]
    }

    fn set_distance(&mut self, text: &str) -> Result<(), String> {
        match text.trim().parse::<f64>() {
            Ok(d) if d > 0.0 && d.is_finite() => self.distance = d,
            _ => {
                return Err(format!(
                    "{NAME}: DistanceToAdjust must be a number above 0, not \"{}\"",
                    text.trim()
                ))
            }
        }
        Ok(())
    }

    /// One option typed; an error names what is wrong.
    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        match (opt, value) {
            ("DistanceToAdjust", Some(v)) => self.set_distance(&v),
            ("DistanceToAdjust", None) => Err(format!("{NAME}: type DistanceToAdjust=<distance>")),
            ("AverageVertices", v) => {
                self.average = yes(v, self.average)
                    .ok_or_else(|| format!("{NAME}: AverageVertices must be Yes or No"))?;
                Ok(())
            }
            ("NakedEdgesOnly", v) => {
                self.naked = yes(v, self.naked)
                    .ok_or_else(|| format!("{NAME}: NakedEdgesOnly must be Yes or No"))?;
                Ok(())
            }
            _ => Err(format!("{NAME}: {opt} is not implemented yet")),
        }
    }
}

impl App {
    /// The meshes were selected before the command: its options are asked next.
    pub(super) fn align_vertices_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn align_vertices_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.align_vertices.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// At the option step: a distance, or Enter to run.
    pub(super) fn align_vertices_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if text.is_empty() {
            let ids = r.set.clone();
            return self.align_vertices(&ids);
        }
        if let Err(e) = r.align_vertices.set_distance(text) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Aligns the vertices of the meshes among `ids`, each on its own, as ONE Undo step.
    pub(super) fn align_vertices(&mut self, ids: &[hd::Id]) -> Changed {
        let s = self
            .crv_tool
            .as_ref()
            .map(|r| r.align_vertices)
            .unwrap_or_default();
        let done = self.edit_meshes_of(NAME, ids, |doc, id, name| {
            let err = |e: hd::Error| format!("'{name}': {}; not changed", e.message().trim());
            let (from, faces) = doc.mesh_faces(id).map_err(err)?;
            let to = if s.naked {
                let mut only = vec![false; from.len()];
                for e in mesh_edit::naked_edges(&faces) {
                    for k in e {
                        if let Some(o) = only.get_mut(k as usize) {
                            *o = true;
                        }
                    }
                }
                mesh_edit::align_vertices_among(&from, s.distance, s.average, &only)
            } else {
                mesh_edit::align_vertices(&from, s.distance, s.average)
            };
            let archive = doc.mesh_archive_with_vertices(id, &to).map_err(err)?;
            // As the mesh stores them (single precision, for most meshes).
            let stored = hd::display::decode(&archive).map_err(err)?;
            let hd::display::DisplayGeometry::Mesh { vertices, .. } = stored else {
                return Err(format!("'{name}' cannot be shown; not changed"));
            };
            let moved = from.iter().zip(&vertices).filter(|(a, b)| a != b).count();
            if moved == 0 {
                return Ok(Edit::Unchanged(format!(
                    "no vertices of '{name}' are apart but closer than {}; not changed",
                    py_format_g(s.distance)
                )));
            }
            Ok(Edit::Changed {
                line: format!("moved {moved} of {} vertices of '{name}'", from.len()),
                archive,
                shown: Some(Geometry::Mesh {
                    vertices,
                    triangles: drawn(&faces),
                }),
            })
        });
        match done {
            Ok((lines, changed)) => self.curve_tool_end(lines.join("\n"), changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    /// Two unit quads side by side, the second one's near side 1/256 (0.0039) from the
    /// first's (a gap single precision holds exactly).
    const GAP: f64 = 0.00390625;
    const V: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [1.0 + GAP, 0., 0.],
        [2., 0., 0.],
        [2., 1., 0.],
        [1.0 + GAP, 1., 0.],
    ];
    const F: [[u32; 4]; 2] = [[0, 1, 2, 3], [4, 5, 6, 7]];

    /// The app with the two quads as one mesh, selected.
    fn quads() -> (App, hd::Id) {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let id = add(&mut a, 0.0);
        a.scene.selected = vec![0];
        (a, id)
    }

    fn add(a: &mut App, z: f64) -> hd::Id {
        let v = V.map(|p| [p[0], p[1], z]);
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&v, &F).unwrap());
        let g = Geometry::Mesh {
            vertices: v.to_vec(),
            triangles: drawn(&F),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn stored(a: &App, id: hd::Id) -> (Vec<[f64; 3]>, Vec<[u32; 4]>) {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.mesh_faces(id).unwrap()
    }

    fn shown(a: &App, k: usize) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => (vertices.clone(), triangles.clone()),
            g => panic!("{g:?}"),
        }
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// Acceptance 1, 3 and 4: at 0.001 nothing moves, at 0.01 the shared side meets on the
    /// first quad's vertices, counts and faces stay, and one Undo brings the gap back.
    #[test]
    fn a_shared_side_meets_at_the_default_distance_not_at_a_smaller_one() {
        let (mut a, id) = quads();
        let before = undos(&a);
        typed(&mut a, "AlignVertices\n");
        assert_eq!(
            a.prompt(),
            "Distance to adjust. Press Enter to align the vertices ( SelectVertices  \
             SelectNakedEdges  DistanceToAdjust=0.01  AverageVertices=No  NakedEdgesOnly=No ):"
        );
        typed(&mut a, "0.001\n");
        assert!(
            a.prompt().contains("DistanceToAdjust=0.001 "),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\n");
        assert!(
            last(&a).ends_with("apart but closer than 0.001; not changed"),
            "{}",
            last(&a)
        );
        assert_eq!(
            (stored(&a, id), undos(&a)),
            ((V.to_vec(), F.to_vec()), before)
        );

        a.scene.selected = vec![0];
        typed(&mut a, "AlignVertices\n\n");
        assert!(
            last(&a).starts_with("AlignVertices: moved 2 of 8 vertices of "),
            "{}",
            last(&a)
        );
        let mut want = V.to_vec();
        want[4] = V[1];
        want[7] = V[2];
        assert_eq!(stored(&a, id), (want.clone(), F.to_vec()));
        assert_eq!(shown(&a, 0), (want, drawn(&F)), "the picture follows");
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id), (V.to_vec(), F.to_vec()));
        assert_eq!(shown(&a, 0).0, V.to_vec());
    }

    /// Acceptance 2: with AverageVertices=Yes both sides move to the midpoint. The meshes
    /// are picked at the prompt; two of them are one Undo step, each on its own.
    #[test]
    fn average_vertices_meets_half_way_on_each_mesh() {
        let (mut a, first) = quads();
        let second = add(&mut a, GAP);
        a.scene.selected.clear();
        let before = undos(&a);
        typed(&mut a, "AlignVertices\nAverageVertices=Yes\n");
        assert!(
            a.prompt()
                .starts_with("Select meshes to align vertices of ("),
            "{}",
            a.prompt()
        );
        a.scene.selected = vec![0, 1];
        typed(&mut a, "\n");
        assert!(last(&a).contains("moved 4 of 8 vertices"), "{}", last(&a));
        for (id, z) in [(first, 0.0), (second, GAP)] {
            let mut want = V.map(|p| [p[0], p[1], z]);
            for k in [1, 2, 4, 7] {
                want[k][0] = 1.0 + GAP / 2.0;
            }
            assert_eq!(stored(&a, id), (want.to_vec(), F.to_vec()));
        }
        assert_eq!(undos(&a), before + 1);
    }

    #[test]
    fn wrong_answers_and_what_is_not_there_yet_are_named() {
        let (mut a, id) = quads();
        let before = undos(&a);
        typed(&mut a, "AlignVertices\n");
        for (line, says) in [
            ("0", "DistanceToAdjust must be a number above 0, not \"0\""),
            (
                "DistanceToAdjust=-1",
                "must be a number above 0, not \"-1\"",
            ),
            ("DistanceToAdjust", "type DistanceToAdjust=<distance>"),
            ("AverageVertices=maybe", "AverageVertices must be Yes or No"),
            ("SelectVertices", "SelectVertices is not implemented yet"),
            (
                "SelectNakedEdges",
                "SelectNakedEdges is not implemented yet",
            ),
        ] {
            typed(&mut a, &format!("{line}\n"));
            let said = a.hud.cmd.transcript().iter().any(|t| t.contains(says));
            assert!(said, "{line}: {:?}", a.hud.cmd.transcript());
            assert!(a.crv_tool.is_some(), "{line}: still running");
        }
        a.curve_tool_cancel();
        assert_eq!(
            (stored(&a, id), undos(&a)),
            ((V.to_vec(), F.to_vec()), before)
        );
        // Another object is named and stays.
        let line = Geometry::Curve(crate::geom::polyline(&[[0.; 3], [1., 0., 0.]]));
        a.history.add(&mut a.scene.doc, line).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![1];
        let before = undos(&a);
        typed(&mut a, "AlignVertices\n\n");
        assert!(
            last(&a).ends_with("is not a mesh; not changed"),
            "{}",
            last(&a)
        );
        assert_eq!(undos(&a), before);
    }

    /// #1847: AlignMeshVertices runs AlignVertices. A 2 x 2 grid of quads with its middle
    /// vertex inside, plus one loose triangle with a corner GAP from that middle vertex and
    /// another GAP from the grid's corner: everything moves both, NakedEdgesOnly=Yes only
    /// the corner (the middle vertex is on no naked edge). Distance 0 is refused and
    /// nothing changes.
    #[test]
    fn align_mesh_vertices_naked_edges_only_keeps_the_inside() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut v: Vec<[f64; 3]> = (0..9)
            .map(|k| [f64::from(k % 3), f64::from(k / 3), 0.])
            .collect();
        v.extend([[1.0 + GAP, 1.0, 0.], [2.0 + GAP, 2.0, 0.], [5., 5., 0.]]);
        let f: Vec<[u32; 4]> = vec![
            [0, 1, 4, 3],
            [1, 2, 5, 4],
            [3, 4, 7, 6],
            [4, 5, 8, 7],
            [9, 10, 11, 11],
        ];
        let mut a = app();
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&v, &f).unwrap());
        let g = Geometry::Mesh {
            vertices: v.clone(),
            triangles: drawn(&f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let id = hd::Id(a.scene.doc.objects[0].id);
        let before = undos(&a);

        a.scene.selected = vec![0];
        typed(&mut a, "AlignMeshVertices\n0\n");
        assert!(
            last(&a).contains("must be a number above 0"),
            "{}",
            last(&a)
        );
        typed(&mut a, "NakedEdgesOnly=Yes\n");
        assert!(a.prompt().contains("NakedEdgesOnly=Yes"), "{}", a.prompt());
        typed(&mut a, "\n");
        assert!(last(&a).contains("moved 1 of 12 vertices"), "{}", last(&a));
        let mut want = v.clone();
        want[10] = v[8];
        assert_eq!(stored(&a, id).0, want, "the inside vertex stays apart");
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");

        a.scene.selected = vec![0];
        typed(&mut a, "AlignMeshVertices\nNakedEdgesOnly=No\n\n");
        assert!(last(&a).contains("moved 2 of 12 vertices"), "{}", last(&a));
        want[9] = v[4];
        assert_eq!(stored(&a, id).0, want);
    }
}
