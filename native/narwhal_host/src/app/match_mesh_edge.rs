// SPDX-License-Identifier: GPL-3.0-or-later
//! MatchMeshEdge (#1747): the gaps between naked edges of the selected meshes, in one mesh or
//! between two, close by moving the vertices along them (`mesh_match::match_edges`), in the
//! stored meshes. Vertices and faces keep their number and order, and normals, colours and
//! texture data stay. ONE Undo step for all meshes.
//!
//! * `DistanceToAdjust` -- 0.01 at first; also a number typed at the prompt. A gap exactly as
//!   wide closes too.
//! * `Mode=VertexToVertex` -- onto the nearest vertex of another naked edge;
//!   `VertexToEdge`: onto the nearest point of another naked edge; `EdgeToEdge`: whole edges
//!   only, both ends onto the ends of another naked edge.
//!
//! OURS: the wording; the later mesh (or vertex) moves where either could; a vertex moved
//! into the middle of an edge does not split that edge, and nothing is welded.
use super::*;
use crate::app::meshcmds::{drawn, Edit};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_match::{match_edges, Mode};

const NAME: &str = "MatchMeshEdge";
const MODES: [(&str, Mode); 3] = [
    ("VertexToVertex", Mode::VertexToVertex),
    ("VertexToEdge", Mode::VertexToEdge),
    ("EdgeToEdge", Mode::EdgeToEdge),
];

/// A mesh and where its vertices go.
type Placed = (hd::Id, Vec<[f64; 3]>);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    distance: f64,
    mode: Mode,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            distance: 0.01,
            mode: Mode::default(),
        }
    }
}

impl Session {
    fn mode_index(&self) -> usize {
        let at = MODES.iter().position(|(_, m)| *m == self.mode);
        at.expect("every mode is listed")
    }

    pub(super) fn options(&self) -> Vec<String> {
        vec![
            format!("DistanceToAdjust={}", py_format_g(self.distance)),
            format!("Mode={}", MODES[self.mode_index()].0),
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

    /// One option typed or clicked (a click on Mode takes the next one); an error names what
    /// is wrong.
    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        match (opt, value) {
            ("DistanceToAdjust", Some(v)) => self.set_distance(&v),
            ("DistanceToAdjust", None) => Err(format!("{NAME}: type DistanceToAdjust=<distance>")),
            ("Mode", None) => {
                self.mode = MODES[(self.mode_index() + 1) % MODES.len()].1;
                Ok(())
            }
            ("Mode", Some(v)) => {
                let known = MODES.iter().find(|(n, _)| n.eq_ignore_ascii_case(v.trim()));
                self.mode = known
                    .ok_or_else(|| format!("{NAME}: Mode={} is not implemented yet", v.trim()))?
                    .1;
                Ok(())
            }
            _ => Err(format!("{NAME}: {opt} is not implemented yet")),
        }
    }
}

impl App {
    /// The meshes were selected before the command: its options are asked next.
    pub(super) fn match_mesh_edge_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn match_mesh_edge_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.match_mesh_edge.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// At the option step: a distance, or Enter to run.
    pub(super) fn match_mesh_edge_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if text.is_empty() {
            let ids = r.set.clone();
            return self.match_mesh_edge(&ids);
        }
        if let Err(e) = r.match_mesh_edge.set_distance(text) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// The meshes among `ids`, in document order, and where their vertices go.
    fn matched_meshes(&mut self, ids: &[hd::Id], s: Session) -> Result<Vec<Placed>, String> {
        self.ensure_authority()?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut read = Vec::new();
        let mut meshes = Vec::new();
        for o in &self.scene.doc.objects {
            let id = hd::Id(o.id);
            if ids.contains(&id) && matches!(o.geometry, Geometry::Mesh { .. }) {
                let name = self.label_of(id);
                let mesh = doc
                    .mesh_faces(id)
                    .map_err(|e| format!("'{name}': {}", e.message().trim()))?;
                read.push(id);
                meshes.push(mesh);
            }
        }
        let to = match_edges(&meshes, s.distance, s.mode);
        Ok(read.into_iter().zip(to).collect())
    }

    /// Closes the gaps in and between the meshes among `ids` as ONE Undo step.
    pub(super) fn match_mesh_edge(&mut self, ids: &[hd::Id]) -> Changed {
        let s = self
            .crv_tool
            .as_ref()
            .map(|r| r.match_mesh_edge)
            .unwrap_or_default();
        let done = self.matched_meshes(ids, s).and_then(|to| {
            self.edit_meshes_of(NAME, ids, |doc, id, name| {
                let err = |e: hd::Error| format!("'{name}': {}; not changed", e.message().trim());
                let (from, faces) = doc.mesh_faces(id).map_err(err)?;
                let to = to.iter().find(|(k, _)| *k == id).map(|(_, v)| v);
                let to = to.ok_or_else(|| format!("'{name}' was not read; not changed"))?;
                let moved = from.iter().zip(to).filter(|(a, b)| a != b).count();
                if moved == 0 {
                    return Ok(Edit::Unchanged(format!(
                        "no naked vertices of '{name}' to move within {}; not changed",
                        py_format_g(s.distance)
                    )));
                }
                let archive = doc.mesh_archive_with_vertices(id, to).map_err(err)?;
                let stored = hd::display::decode(&archive).map_err(err)?;
                let hd::display::DisplayGeometry::Mesh { vertices, .. } = stored else {
                    return Err(format!("'{name}' cannot be shown; not changed"));
                };
                Ok(Edit::Changed {
                    line: format!("moved {moved} of {} vertices of '{name}'", from.len()),
                    archive,
                    shown: Some(Geometry::Mesh {
                        vertices,
                        triangles: drawn(&faces),
                    }),
                })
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

    const F: [[u32; 4]; 1] = [[0, 1, 2, 3]];

    /// A quad from `x0` to `x1` and 0 to 1 in y.
    fn quad(x0: f64, x1: f64) -> Vec<[f64; 3]> {
        vec![[x0, 0., 0.], [x1, 0., 0.], [x1, 1., 0.], [x0, 1., 0.]]
    }

    fn add(a: &mut App, v: &[[f64; 3]], f: &[[u32; 4]]) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(v, f).unwrap());
        let g = Geometry::Mesh {
            vertices: v.to_vec(),
            triangles: drawn(f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    /// Two meshes 0.01 apart, both selected.
    fn apart() -> (App, [hd::Id; 2]) {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let ids = [
            add(&mut a, &quad(0., 1.), &F),
            add(&mut a, &quad(1.01, 2.), &F),
        ];
        a.scene.selected = vec![0, 1];
        (a, ids)
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn stored(a: &App, id: hd::Id) -> Vec<[f64; 3]> {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.mesh_faces(id).unwrap().0
    }

    fn shown(a: &App, k: usize) -> Vec<[f64; 3]> {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Mesh { vertices, .. } => vertices.clone(),
            g => panic!("{g:?}"),
        }
    }

    fn said(a: &App, what: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|t| t.contains(what))
    }

    /// Acceptance: a gap of 0.01 closes with a distance of 0.02, exactly on the first mesh,
    /// in every mode, as one Undo step; at 0.005 nothing moves and nothing is recorded.
    #[test]
    fn a_gap_between_two_meshes_closes_exactly_as_one_undo_step() {
        for (name, _) in MODES {
            let (mut a, [one, two]) = apart();
            let apart = stored(&a, two);
            let before = undos(&a);
            typed(&mut a, "MatchMeshEdge\n");
            assert_eq!(
                a.prompt(),
                "Distance to adjust. Press Enter to match the mesh edges \
                 ( DistanceToAdjust=0.01  Mode=VertexToVertex ):"
            );
            typed(&mut a, &format!("Mode={name}\n0.005\n"));
            let shows = format!("DistanceToAdjust=0.005  Mode={name} ");
            assert!(a.prompt().contains(&shows), "{}", a.prompt());
            typed(&mut a, "\n");
            assert!(said(&a, "to move within 0.005; not changed"), "{name}");
            assert_eq!((stored(&a, two), undos(&a)), (apart.clone(), before));

            a.scene.selected = vec![0, 1];
            typed(
                &mut a,
                &format!("MatchMeshEdge\nMode={name}\nDistanceToAdjust=0.02\n\n"),
            );
            assert!(
                said(&a, "MatchMeshEdge: moved 2 of 4 vertices of "),
                "{name}"
            );
            assert_eq!(stored(&a, one), quad(0., 1.), "{name}");
            assert_eq!(stored(&a, two), quad(1., 2.), "{name}");
            assert_eq!(shown(&a, 1), quad(1., 2.), "the picture follows");
            assert_eq!(undos(&a), before + 1, "{name}");
            typed(&mut a, "Undo\n");
            assert_eq!(stored(&a, two), apart, "{name}");
            assert_eq!(shown(&a, 1), apart, "{name}");
        }
    }

    /// Two of three meshes in a row move: still one Undo step. The meshes are picked at the
    /// prompt.
    #[test]
    fn two_changed_meshes_are_one_undo_step() {
        let (mut a, [one, two]) = apart();
        let three = add(&mut a, &quad(2.01, 3.), &F);
        a.scene.selected.clear();
        let before = undos(&a);
        typed(&mut a, "MatchMeshEdge\nDistanceToAdjust=0.02\n");
        assert!(
            a.prompt()
                .starts_with("Select meshes to match the edges of ("),
            "{}",
            a.prompt()
        );
        a.scene.selected = vec![0, 1, 2];
        typed(&mut a, "\n");
        assert_eq!(stored(&a, one), quad(0., 1.));
        assert_eq!(stored(&a, two), quad(1., 2.));
        assert_eq!(stored(&a, three), quad(2., 3.));
        assert_eq!(undos(&a), before + 1);
    }

    #[test]
    fn a_gap_inside_one_mesh_closes() {
        let mut a = app();
        let v = [quad(0., 1.), quad(1.01, 2.)].concat();
        let id = add(&mut a, &v, &[[0, 1, 2, 3], [4, 5, 6, 7]]);
        a.scene.selected = vec![0];
        typed(&mut a, "MatchMeshEdge\n0.02\n\n");
        assert_eq!(stored(&a, id), [quad(0., 1.), quad(1., 2.)].concat());
    }

    /// Acceptance: reachable from the menu and with a help line.
    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "matchmeshedge" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line(NAME).is_some());
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let mesh = &menus.iter().find(|(n, _)| n == "Mesh").unwrap().1;
        assert_eq!(row(mesh), Some(true));
        a.run_chrome_command("matchmeshedge");
        assert!(a
            .prompt()
            .starts_with("Select meshes to match the edges of"));
    }

    #[test]
    fn a_click_on_mode_takes_the_next() {
        let mut s = Session::default();
        for want in ["VertexToEdge", "EdgeToEdge", "VertexToVertex"] {
            s.set("Mode", None).unwrap();
            assert_eq!(s.options()[1], format!("Mode={want}"));
        }
    }

    #[test]
    fn wrong_answers_other_objects_and_cancel_change_nothing() {
        let (mut a, [_, two]) = apart();
        let (apart, before) = (stored(&a, two), undos(&a));
        typed(&mut a, "MatchMeshEdge\n");
        for (line, says) in [
            ("0", "DistanceToAdjust must be a number above 0, not \"0\""),
            ("DistanceToAdjust=0", "must be a number above 0, not \"0\""),
            (
                "DistanceToAdjust=-1",
                "must be a number above 0, not \"-1\"",
            ),
            ("DistanceToAdjust", "type DistanceToAdjust=<distance>"),
            ("Mode=FaceToFace", "Mode=FaceToFace is not implemented yet"),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(said(&a, says), "{line}: {:?}", a.hud.cmd.transcript());
            assert!(a.crv_tool.is_some(), "{line}: still running");
        }
        a.curve_tool_cancel();
        assert_eq!((stored(&a, two), undos(&a)), (apart, before));
        // Another object is named and stays.
        let line = Geometry::Curve(crate::geom::polyline(&[[0.; 3], [1., 0., 0.]]));
        a.history.add(&mut a.scene.doc, line).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![2];
        let before = undos(&a);
        typed(&mut a, "MatchMeshEdge\n\n");
        assert!(said(&a, "is not a mesh; not changed"));
        assert_eq!(undos(&a), before);
    }
}
