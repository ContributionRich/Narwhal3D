//! SPDX-License-Identifier: GPL-3.0-or-later
//! ExtractMeshEdges (#1517): copies chosen edges of the selected meshes out as lines or
//! joined polylines, on the stored mesh vertices (`mesh_edit::extract_edges`). The meshes
//! are not changed; the new curves are ONE Undo step.
//!
//! * `Mode=Angle` -- edges two faces share whose normals differ by more than `MinAngle`
//!   and at most `MaxAngle` degrees.
//! * `Mode=Unwelded` -- both sides of every unwelded seam (coincident vertices).
//! * `Naked=Yes` -- also the edges with one face and no coincident twin.
//! * `Join=Yes` -- segments chained into polylines broken where three or more meet.
//!
//! OURS: the defaults (Angle, MinAngle 30, MaxAngle 180, Naked No, Join Yes) and the
//! wording. Picking a sample edge to set an angle is not implemented and not offered.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_edit::{self, ExtractBy};

const NAME: &str = "ExtractMeshEdges";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    unwelded: bool,
    min: f64,
    max: f64,
    naked: bool,
    join: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            unwelded: false,
            min: 30.0,
            max: 180.0,
            naked: false,
            join: true,
        }
    }
}

fn yn(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let mut o = vec![format!(
            "Mode={}",
            if self.unwelded { "Unwelded" } else { "Angle" }
        )];
        if !self.unwelded {
            o.push(format!("MinAngle={}", py_format_g(self.min)));
            o.push(format!("MaxAngle={}", py_format_g(self.max)));
        }
        o.push(format!("Naked={}", yn(self.naked)));
        o.push(format!("Join={}", yn(self.join)));
        o
    }

    /// One option typed; an error names what is wrong.
    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let flag = |v: Option<String>, now: bool| {
            yes(v, now).ok_or_else(|| format!("{NAME}: {opt} must be Yes or No"))
        };
        match opt {
            "Mode" => {
                self.unwelded = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None => !self.unwelded,
                    Some("angle") => false,
                    Some("unwelded") => true,
                    _ => return Err(format!("{NAME}: Mode must be Angle or Unwelded")),
                }
            }
            "MinAngle" | "MaxAngle" => {
                let Some(v) = value else {
                    return Err(format!("{NAME}: type {opt}=<degrees>"));
                };
                let d = match v.parse::<f64>() {
                    Ok(d) if (0.0..=180.0).contains(&d) => d,
                    _ => return Err(format!("{NAME}: {opt} must be 0 to 180 degrees")),
                };
                let (min, max) = match opt {
                    "MinAngle" => (d, self.max),
                    _ => (self.min, d),
                };
                if min >= max {
                    return Err(format!("{NAME}: MinAngle must be less than MaxAngle"));
                }
                (self.min, self.max) = (min, max);
            }
            "Naked" => self.naked = flag(value, self.naked)?,
            _ => self.join = flag(value, self.join)?,
        }
        Ok(())
    }
}

impl App {
    pub(super) fn mesh_edges_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.mesh_edges.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// The edges of the meshes among `ids` as new curves, ONE Undo step.
    pub(super) fn extract_mesh_edges(&mut self, ids: &[hd::Id]) -> Changed {
        let s = self
            .crv_tool
            .as_ref()
            .map(|r| r.mesh_edges)
            .unwrap_or_default();
        let by = if s.unwelded {
            ExtractBy::Unwelded
        } else {
            ExtractBy::Angle(s.min, s.max)
        };
        let meshes: Vec<_> = self
            .pickable_meshes()
            .into_iter()
            .filter(|(id, _, _)| ids.contains(id))
            .collect();
        let others = ids
            .iter()
            .filter(|id| !meshes.iter().any(|m| m.0 == **id))
            .count();
        let mut curves: Vec<Geometry> = Vec::new();
        let mut segments = 0;
        for (_, v, f) in &meshes {
            let edges = mesh_edit::extract_edges(v, f, by, s.naked);
            segments += edges.len();
            let runs: Vec<Vec<u32>> = if s.join {
                mesh_edit::chain(v, &edges, 180.0)
            } else {
                edges.iter().map(|e| e.to_vec()).collect()
            };
            for run in runs {
                let pts: Vec<P3> = run.iter().map(|&k| v[k as usize]).collect();
                curves.push(Geometry::Curve(crate::geom::polyline(&pts)));
            }
        }
        let mut tail = String::new();
        if others > 0 {
            tail = format!(
                "\n{NAME}: {others} object{} that {} not a mesh ignored",
                if others == 1 { "" } else { "s" },
                if others == 1 { "is" } else { "are" }
            );
        }
        if meshes.is_empty() {
            return self.curve_tool_end(format!("{NAME}: no mesh objects{tail}"), false);
        }
        let n = curves.len();
        if n == 0 {
            return self.curve_tool_end(format!("{NAME}: no edges match{tail}"), false);
        }
        let base = if s.join { "Polyline" } else { "Line" };
        if let Err(e) = self.add_named(base, curves, vec![None; n]) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let what = if s.join { "polyline" } else { "line" };
        self.curve_tool_end(
            format!(
                "{NAME}: {segments} edge{} as {n} {what}{}{tail}",
                if segments == 1 { "" } else { "s" },
                if n == 1 { "" } else { "s" }
            ),
            true,
        )
    }
}

impl App {
    /// ExtractNonManifoldMeshEdges (#1672): every edge three or more faces of a selected
    /// mesh share, as an exact line between its two stored vertices; the meshes are not
    /// changed. ONE Undo step; none found records nothing.
    pub(super) fn extract_non_manifold_edges(&mut self, ids: &[hd::Id]) -> Changed {
        const NM: &str = "ExtractNonManifoldMeshEdges";
        let meshes: Vec<_> = self
            .pickable_meshes()
            .into_iter()
            .filter(|(id, _, _)| ids.contains(id))
            .collect();
        let others = ids.len() - meshes.len();
        let tail = if others > 0 {
            format!(
                "\n{NM}: {others} object{} that {} not a mesh ignored",
                if others == 1 { "" } else { "s" },
                if others == 1 { "is" } else { "are" }
            )
        } else {
            String::new()
        };
        if meshes.is_empty() {
            return self.curve_tool_end(format!("{NM}: no mesh objects{tail}"), false);
        }
        let curves: Vec<Geometry> = meshes
            .iter()
            .flat_map(|(_, v, f)| {
                mesh_edit::non_manifold_edges(v, f)
                    .into_iter()
                    .map(|e| {
                        Geometry::Curve(crate::geom::polyline(&[
                            v[e[0] as usize],
                            v[e[1] as usize],
                        ]))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let n = curves.len();
        if n == 0 {
            return self.curve_tool_end(format!("{NM}: no non-manifold edges{tail}"), false);
        }
        if let Err(e) = self.add_named("Line", curves, vec![None; n]) {
            return self.curve_tool_end(format!("{NM}: {e}"), false);
        }
        self.curve_tool_end(
            format!("{NM}: {n} line{}{tail}", if n == 1 { "" } else { "s" }),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    const CUBE_V: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 1.],
    ];
    const CUBE_F: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    fn add(a: &mut App, v: &[[f64; 3]], f: &[[u32; 4]]) {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(v, f).unwrap());
        let g = Geometry::Mesh {
            vertices: v.to_vec(),
            triangles: crate::app::meshcmds::drawn(f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    /// Types `line` (the command and its options) with nothing selected, then selects
    /// the mesh (object 0) and presses Enter at the object prompt.
    fn run(a: &mut App, line: &str) {
        a.scene.selected.clear();
        typed(a, line);
        a.scene.selected = vec![0];
        typed(a, "\n");
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn curves(a: &App) -> Vec<Vec<[f64; 3]>> {
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(
                    c.cvs
                        .chunks(4)
                        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn extract_mesh_edges_copies_the_creases_of_a_cube_in_one_undo() {
        let mut a = app();
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        add(&mut a, &CUBE_V, &CUBE_F);
        // A preselected mesh answers the object step at once.
        a.scene.selected = vec![0];
        typed(&mut a, "ExtractMeshEdges\n");
        let lines = curves(&a);
        assert!(
            last(&a).starts_with("ExtractMeshEdges: 12 edges as "),
            "{}",
            last(&a)
        );
        // Every crease is covered once by the polylines, on the exact corners.
        let segs: usize = lines.iter().map(|l| l.len() - 1).sum();
        assert_eq!(segs, 12);
        for l in &lines {
            for p in l {
                assert!(CUBE_V.contains(p), "{p:?}");
            }
        }
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn extract_mesh_edges_options_lines_and_angle_window() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        add(&mut a, &CUBE_V, &CUBE_F);
        a.scene.selected.clear();
        typed(&mut a, "ExtractMeshEdges\n");
        assert_eq!(
            a.prompt(),
            "Select meshes to extract edges from ( Mode=Angle  MinAngle=30  MaxAngle=180  \
             Naked=No  Join=Yes ):"
        );
        let said = |a: &App, l: &str| a.hud.cmd.transcript().iter().any(|t| t == l);
        typed(&mut a, "MinAngle=95\nMaxAngle=10\n");
        assert!(said(
            &a,
            "ExtractMeshEdges: MinAngle must be less than MaxAngle"
        ));
        typed(&mut a, "MinAngle\n");
        assert!(said(&a, "ExtractMeshEdges: type MinAngle=<degrees>"));
        typed(&mut a, "Mode=Sideways\n");
        assert!(said(&a, "ExtractMeshEdges: Mode must be Angle or Unwelded"));
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ExtractMeshEdges: no edges match");
        run(&mut a, "ExtractMeshEdges\nMinAngle=80\nJoin=No\n");
        assert_eq!(last(&a), "ExtractMeshEdges: 12 edges as 12 lines");
        assert!(curves(&a).iter().all(|l| l.len() == 2));
    }

    /// #1672: three triangles on one edge give exactly that edge as one line, one Undo;
    /// a closed cube gives none and records nothing.
    #[test]
    fn extract_non_manifold_mesh_edges_finds_the_shared_edge_only() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let v = [
            [0., 0., 0.],
            [0., 0., 2.],
            [1., 0., 0.],
            [-1., 1., 0.],
            [-1., -1., 0.],
        ];
        add(&mut a, &v, &[[0, 1, 2, 2], [0, 1, 3, 3], [0, 1, 4, 4]]);
        a.scene.selected = vec![0];
        typed(&mut a, "ExtractNonManifoldMeshEdges\n");
        assert_eq!(last(&a), "ExtractNonManifoldMeshEdges: 1 line");
        assert_eq!(curves(&a), vec![vec![[0., 0., 0.], [0., 0., 2.]]]);
        assert_eq!(a.scene.doc.objects.len(), 2, "the mesh stays");
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());

        let mut c = app();
        add(&mut c, &CUBE_V, &CUBE_F);
        let undo = c.history.authority.as_ref().unwrap().doc.undo_count();
        c.scene.selected = vec![0];
        typed(&mut c, "ExtractNonManifoldMeshEdges\n");
        assert_eq!(
            last(&c),
            "ExtractNonManifoldMeshEdges: no non-manifold edges"
        );
        assert_eq!(
            c.history.authority.as_ref().unwrap().doc.undo_count(),
            undo,
            "nothing recorded"
        );
        assert_eq!(c.scene.doc.objects.len(), 1);
    }

    #[test]
    fn extract_mesh_edges_unwelded_seam_and_naked_rim() {
        let mut a = app();
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
        ];
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        add(&mut a, &v, &[[0, 1, 2, 3], [4, 6, 7, 5]]);
        run(&mut a, "ExtractMeshEdges");
        assert_eq!(last(&a), "ExtractMeshEdges: no edges match");
        run(&mut a, "ExtractMeshEdges\nMode=Unwelded\nJoin=No\n");
        assert_eq!(last(&a), "ExtractMeshEdges: 2 edges as 2 lines");
        for l in curves(&a) {
            assert_eq!(l.iter().map(|p| p[0]).collect::<Vec<_>>(), vec![1.0, 1.0]);
        }
        run(&mut a, "ExtractMeshEdges\nNaked=Yes\n");
        assert_eq!(last(&a), "ExtractMeshEdges: 6 edges as 2 polylines");
    }
}
