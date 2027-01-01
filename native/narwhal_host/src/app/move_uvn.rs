//! SPDX-License-Identifier: GPL-3.0-or-later
//! MoveUVN (#1533): the selected control points moved by a typed distance along the U, V or
//! normal direction of the curve or surface they belong to, as ONE Undo step
//! (`narwhal_pure_core::move_uvn`). Knots, degree and weights stay.
//!
//! OURS: the distance is typed (there is no slider panel), a curve has only U, and a point
//! whose direction has no length there stays and is counted.
use super::weight::{net, points};
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::move_uvn::{moved, Direction};

pub(super) struct Session {
    direction: Direction,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            direction: Direction::N,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec![format!("Direction={:?}", self.direction)]
    }

    pub(super) fn set(&mut self, value: Option<String>) -> Result<(), String> {
        let all = [Direction::U, Direction::V, Direction::N];
        let named = value.unwrap_or_default();
        self.direction = all
            .into_iter()
            .find(|d| format!("{d:?}").eq_ignore_ascii_case(&named))
            .ok_or("Direction must be U, V or N")?;
        Ok(())
    }
}

impl App {
    /// The step for the selected control points, or why there is none.
    pub(super) fn move_uvn_begin(&mut self, r: Running) -> Changed {
        let say = |a: &mut App, e: String| a.curve_tool_end(format!("MoveUVN: {e}"), false);
        if self.sel_points.is_empty() {
            return say(
                self,
                "no control points are selected; turn them on (PointsOn) and select them first"
                    .into(),
            );
        }
        if let Some(e) = self.edit_point_picked() {
            return say(self, e);
        }
        for (id, _) in self.sel_points.clone() {
            let name = self.label_of(hd::Id(id));
            let g = self.geometry_of(hd::Id(id));
            if self.trimmed_surface(&id).is_some() || g.as_ref().and_then(net).is_none() {
                return say(
                    self,
                    format!(
                        "'{name}' is not a curve or an untrimmed surface; moving its control \
                         points this way is not implemented yet"
                    ),
                );
            }
            if self.cage_binding_of(id).is_some() {
                return say(
                    self,
                    format!("'{name}' is a cage, whose objects would not follow"),
                );
            }
        }
        self.crv_tool = Some(r);
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn move_uvn_prompt(&self) -> String {
        format!("Distance to move {}:", points(self.sel_points.len()))
    }

    /// The typed distance. Enter alone moves nothing.
    pub(super) fn move_uvn_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_end("MoveUVN: nothing changed".into(), false);
        }
        let distance = match text.parse::<f64>() {
            Ok(d) if d.is_finite() && d != 0.0 => d,
            _ => {
                return self.curve_tool_say(
                    format!("MoveUVN: type a distance other than 0, not \"{text}\""),
                    false,
                )
            }
        };
        let direction = self.crv_tool.as_ref().expect("running").uvn.direction;
        let picked = self.sel_points.clone();
        let (mut new, mut skipped) = (Vec::<([u8; 16], Vec<f64>)>::new(), 0);
        let mut seen: Vec<[u8; 16]> = Vec::new();
        for (id, _) in &picked {
            if seen.contains(id) {
                continue;
            }
            seen.push(*id);
            let name = self.label_of(hd::Id(*id));
            let g = self.geometry_of(hd::Id(*id));
            if direction != Direction::U && matches!(g, Some(Geometry::Curve(_))) {
                return self.curve_tool_say(
                    format!("MoveUVN: '{name}' is a curve, which has only Direction=U"),
                    false,
                );
            }
            let on: Vec<usize> = picked.iter().filter(|p| p.0 == *id).map(|p| p.1).collect();
            let made = g.as_ref().and_then(net).and_then(|(n, cvs)| {
                let m = moved(&n, cvs, &on, direction, distance)?;
                skipped += m.skipped;
                Some((m.cvs != cvs).then_some(m.cvs))
            });
            match made {
                Some(Some(cvs)) => new.push((*id, cvs)),
                Some(None) => {}
                None => {
                    return self.curve_tool_end(
                        format!("MoveUVN: '{name}' has invalid data; nothing changed"),
                        false,
                    )
                }
            }
        }
        let stay = match skipped {
            0 => String::new(),
            n => format!("; {} without that direction stayed", points(n)),
        };
        if new.is_empty() {
            return self.curve_tool_end(format!("MoveUVN: nothing changed{stay}"), false);
        }
        let names: Vec<String> = new
            .iter()
            .filter_map(|(id, _)| self.display_name(hd::Id(*id)))
            .collect();
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let cvs = match g {
                    Geometry::Curve(c) => &mut c.cvs,
                    Geometry::Brep { faces, .. } => &mut faces[0].surface.cvs,
                    _ => return Err("no control points".into()),
                };
                if let Some((_, made)) = new.iter().find(|(k, _)| k == id) {
                    cvs.clone_from(made);
                }
                Ok(())
            });
        if let Err(e) = r {
            return self.curve_tool_end(format!("MoveUVN: {e}"), false);
        }
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let count = points(picked.len() - skipped);
        let d = py_format_g(distance);
        self.curve_tool_end(
            format!("MoveUVN: {count} moved by {d} along {direction:?}{stay}"),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::{Face, NurbsSurface};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undo_count(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, g: Geometry) -> [u8; 16] {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.last().unwrap().id
    }

    fn surface(
        order: [usize; 2],
        count: [usize; 2],
        knots: [Vec<f64>; 2],
        cvs: Vec<f64>,
    ) -> Geometry {
        let rational = cvs.chunks(4).any(|h| h[3] != 1.0);
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order,
                    count,
                    knots,
                    cvs,
                    rational,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    /// A bicubic plane 9 x 6 at z = 1, its v along y.
    fn plane() -> Geometry {
        let k = vec![0., 0., 0., 1., 1., 1.];
        let at = |k: usize| [(k / 4) as f64 * 3.0, (k % 4) as f64 * 2.0, 1.0, 1.0];
        surface(
            [4, 4],
            [4, 4],
            [k.clone(), k],
            (0..16).flat_map(at).collect(),
        )
    }

    /// A quarter cylinder of radius 5 about z, 8 high.
    fn cylinder() -> Geometry {
        let w = 0.5f64.sqrt();
        let arc = [[5., 0., 1.], [5., 5., w], [0., 5., 1.]];
        let cvs = arc.iter().flat_map(|[x, y, w]| {
            [0.0, 8.0]
                .into_iter()
                .flat_map(move |z| [x * w, y * w, z * w, *w])
        });
        surface(
            [3, 2],
            [3, 2],
            [vec![0., 0., 1., 1.], vec![0., 1.]],
            cvs.collect(),
        )
    }

    fn cvs(a: &App, id: [u8; 16]) -> Vec<f64> {
        let g = a.geometry_of(hd::Id(id)).unwrap();
        net(&g).expect("a net").1.to_vec()
    }

    /// The geometry as the document stores it.
    fn bytes(a: &App, id: [u8; 16]) -> hd::Geometry {
        let h = a.history.authority.as_ref().unwrap();
        h.doc.object(hd::Id(id)).unwrap().geometry.clone()
    }

    /// Acceptance: one point of a plane moves exactly 2 along the normal, and no other. One
    /// Undo gives the stored geometry back byte for byte. The points stay selected.
    #[test]
    fn move_uvn_moves_one_point_of_a_plane_along_the_normal() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane());
        let (before, stored) = (cvs(&a, id), bytes(&a, id));
        a.scene.selected = vec![0];
        a.points_on = vec![id];
        a.sel_points = vec![(id, 6)];
        let undo = undo_count(&a);
        typed(&mut a, "MoveUVN\n");
        assert_eq!(
            a.prompt(),
            "Distance to move 1 control point ( Direction=N ):"
        );
        typed(&mut a, "2\n");
        assert!(a.crv_tool.is_none());
        let mut want = before.clone();
        want[4 * 6 + 2] = 3.0;
        assert_eq!(cvs(&a, id), want, "{}", said(&a));
        assert!(said(&a).ends_with("MoveUVN: 1 control point moved by 2 along N"));
        assert_eq!((a.scene.selected.len(), a.sel_points.len()), (1, 1));
        assert_eq!(undo_count(&a), undo + 1);
        assert!(bytes(&a, id) != stored);
        typed(&mut a, "Undo\n");
        assert!(bytes(&a, id) == stored);
        assert_eq!(cvs(&a, id), before);
    }

    /// Acceptance: every point of a cylinder patch moves 0.5 along its own radius; the
    /// weights stay.
    #[test]
    fn move_uvn_moves_a_cylinder_patch_along_its_radii() {
        let mut a = app();
        let id = put(&mut a, cylinder());
        let before = cvs(&a, id);
        a.points_on = vec![id];
        a.sel_points = (0..6).map(|k| (id, k)).collect();
        typed(&mut a, "MoveUVN\n0.5\n");
        let after = cvs(&a, id);
        let s = 0.5f64.sqrt();
        for (k, (b, h)) in before.chunks(4).zip(after.chunks(4)).enumerate() {
            assert_eq!(b[3], h[3], "the weight of {k}");
            let radial = [[1., 0., 0.], [s, s, 0.], [0., 1., 0.]][k / 2];
            for c in 0..3 {
                let moved = h[c] / h[3] - b[c] / b[3];
                assert!((moved.abs() - 0.5 * radial[c]).abs() < 1e-12, "{k}: {h:?}");
            }
        }
        assert!(said(&a).ends_with("MoveUVN: 6 control points moved by 0.5 along N"));
    }

    /// U and V of a surface; a curve has only U, and V and N are refused by name with the
    /// step going on.
    #[test]
    fn move_uvn_directions_of_a_surface_and_a_curve() {
        let mut a = app();
        let id = put(&mut a, plane());
        typed(&mut a, "Line\n0,20,0\n10,20,0\n");
        let line = a.scene.doc.objects[1].id;
        a.points_on = vec![id, line];
        a.sel_points = vec![(id, 5)];
        let before = cvs(&a, id);
        typed(
            &mut a,
            "MoveUVN\nDirection=V\n-1\nMoveUVN\nDirection=u\n0.25\n",
        );
        let after = cvs(&a, id);
        let d = [0, 1, 2].map(|c| after[20 + c] - before[20 + c]);
        assert!(dist(d, [0.25, -1.0, 0.0]) < 1e-12, "{d:?}");
        a.sel_points = vec![(line, 1)];
        typed(&mut a, "MoveUVN\n3\n");
        assert!(said(&a).ends_with("is a curve, which has only Direction=U"));
        typed(&mut a, "Direction=V\n3\n");
        assert!(said(&a).ends_with("is a curve, which has only Direction=U"));
        typed(&mut a, "Direction=W\n");
        assert!(said(&a).ends_with("Direction must be U, V or N"));
        typed(&mut a, "Direction=U\n3\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(cvs(&a, line)[4..7], [13.0, 20.0, 0.0]);
    }

    /// A pole has no normal: its points stay and are counted. When nothing else is picked
    /// there is no Undo step.
    #[test]
    fn move_uvn_counts_the_points_of_a_pole() {
        let mut a = app();
        // A cone-like patch: its second column is one point.
        let foot = [[4., 0., 0.], [4., 4., 0.], [0., 4., 0.]];
        let net4 = foot
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1., 0., 0., 6., 1.]);
        let k = vec![0., 0., 1., 1.];
        let id = put(
            &mut a,
            surface([3, 2], [3, 2], [k, vec![0., 1.]], net4.collect()),
        );
        a.points_on = vec![id];
        a.sel_points = vec![(id, 0), (id, 1), (id, 3)];
        typed(&mut a, "MoveUVN\n1\n");
        let want =
            "1 control point moved by 1 along N; 2 control points without that direction stayed";
        assert!(said(&a).ends_with(want), "{}", said(&a));
        let undo = undo_count(&a);
        a.sel_points = vec![(id, 1)];
        typed(&mut a, "MoveUVN\n1\n");
        assert!(said(&a).contains("MoveUVN: nothing changed; 1 control point without"));
        assert_eq!(undo_count(&a), undo);
    }

    #[test]
    fn move_uvn_refuses_and_cancels_without_a_change() {
        let mut a = app();
        let id = put(&mut a, plane());
        a.scene.selected = vec![0];
        typed(&mut a, "MoveUVN\n");
        assert!(said(&a).contains("MoveUVN: no control points are selected"));
        assert!(a.crv_tool.is_none());
        a.points_on = vec![id];
        a.sel_points = vec![(id, 0)];
        let (before, undo) = (cvs(&a, id), undo_count(&a));
        typed(&mut a, "MoveUVN\n");
        for bad in ["0", "nan", "inf", "far"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(said(&a).ends_with(&format!("other than 0, not \"{bad}\"")));
            assert!(a.crv_tool.is_some(), "{bad}");
        }
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "MoveUVN\n");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((cvs(&a, id), undo_count(&a)), (before, undo));
        // A trimmed surface, a polysurface or a point object.
        typed(&mut a, "Point\n1,2,0\n");
        let p = a.scene.doc.objects.last().unwrap().id;
        a.points_on.push(p);
        a.sel_points = vec![(id, 0), (p, 0)];
        typed(&mut a, "MoveUVN\n");
        assert!(said(&a).contains("is not a curve or an untrimmed surface"));
        assert!(a.crv_tool.is_none());
        a.scene.selected.clear();
        let bx = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("CageEdit\n{bx}\n\nBoundingBox\n\n\n\n"));
        let cage = a.scene.doc.objects.last().unwrap().id;
        assert!(a.cage_binding_of(cage).is_some(), "{}", said(&a));
        a.points_on = vec![cage];
        a.sel_points = vec![(cage, 0)];
        typed(&mut a, "MoveUVN\n");
        assert!(said(&a).ends_with("is a cage, whose objects would not follow"));
    }
}
