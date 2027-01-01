// SPDX-License-Identifier: GPL-3.0-or-later
//! SelU / SelV / SelUV (#1932-#1934): add the rows of control points through the selected
//! control points.
//!
//! MEASURED (help: selection commands): "SelU selects all control points in the u
//! direction", SelV the v direction, SelUV both.
//! DERIVED: for a selected point `(i, j)` of a surface whose points are numbered u-major
//! (`i * count_v + j`), the points in its u direction are `(0..count_u, j)` and in its v
//! direction `(i, 0..count_v)`. A curve has one (u) direction: SelU and SelUV add all of
//! its points.
//! OURS (flagged): the commands act on the selected control points; picking points inside
//! the command is not implemented yet and is said so. SelV on a curve adds nothing and
//! says a curve has no v direction. Solid vertex grips have no u or v rows and are left
//! as they are, with a message. Selection state only: no Undo record.

use super::{App, Changed};
use crate::document::Geometry;

impl App {
    /// The surface point grid `[count_u, count_v]` of a shown object, or None for a curve
    /// and anything that has no u/v rows (solid vertex grips).
    fn sel_uv_grid(&self, id: &[u8; 16]) -> Option<[usize; 2]> {
        if self.solid_grips(id).is_some() {
            return None;
        }
        if let Some((_, c)) = self.trimmed_surface(id) {
            return Some(c);
        }
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)
            .and_then(|o| match &o.geometry {
                Geometry::Brep { faces, edges }
                    if crate::authority::surface_object(faces, edges) =>
                {
                    Some(faces[0].surface.count)
                }
                _ => None,
            })
    }

    /// Starts SelU, SelV or SelUV by name; `None` for any other word.
    pub(super) fn sel_uv_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let name = ["SelU", "SelV", "SelUV"]
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let (u, v) = match name {
            "SelU" => (true, false),
            "SelV" => (false, true),
            _ => (true, true),
        };
        let line = if self.sel_points.is_empty() {
            format!(
                "{name}: no control points are selected; select control points first \
                 (picking them inside {name} is not implemented yet)"
            )
        } else {
            let before = self.sel_points.len();
            let picked = self.sel_points.clone();
            let (mut curves_no_v, mut no_rows) = (0usize, 0usize);
            let mut add: Vec<([u8; 16], usize)> = Vec::new();
            for (id, k) in picked {
                let n = self.control_points(&id).len();
                match self.sel_uv_grid(&id) {
                    Some([nu, nv]) if nu * nv == n && nv > 0 => {
                        let (i, j) = (k / nv, k % nv);
                        if u {
                            add.extend((0..nu).map(|i2| (id, i2 * nv + j)));
                        }
                        if v {
                            add.extend((0..nv).map(|j2| (id, i * nv + j2)));
                        }
                    }
                    Some(_) => no_rows += 1,
                    None if self.solid_grips(&id).is_some() => no_rows += 1,
                    None if u => add.extend((0..n).map(|k2| (id, k2))),
                    None => curves_no_v += 1,
                }
            }
            for p in add {
                if !self.sel_points.contains(&p) && !self.point_hidden(&p.0, p.1) {
                    self.sel_points.push(p);
                }
            }
            let added = self.sel_points.len() - before;
            let mut s = format!(
                "{name}: {added} control point{} added to the selection",
                if added == 1 { "" } else { "s" }
            );
            if curves_no_v > 0 {
                s.push_str("; a curve has no v direction");
            }
            if no_rows > 0 {
                s.push_str(&format!(
                    "; {no_rows} point(s) have no u or v rows (solid vertices) and were left"
                ));
            }
            s
        };
        self.hud.cmd.message(line);
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::document::{Face, NurbsSurface};

    /// A flat degree-1 surface with 4 x 3 points: point `3 * i + j` at (i, j, 0).
    fn grid() -> (App, [u8; 16]) {
        let mut a = four_views();
        let mut cvs = Vec::new();
        for i in 0..4 {
            for j in 0..3 {
                cvs.extend([i as f64, j as f64, 0.0, 1.0]);
            }
        }
        let face = Face {
            surface: NurbsSurface {
                order: [2, 2],
                count: [4, 3],
                knots: [vec![0., 1., 2., 3.], vec![0., 1., 2.]],
                cvs,
                rational: false,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let g = Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sync();
        let id = a.scene.doc.objects[0].id;
        assert_eq!(a.control_points(&id).len(), 12);
        (a, id)
    }

    fn picked(a: &App) -> Vec<usize> {
        let mut v: Vec<usize> = a.sel_points.iter().map(|p| p.1).collect();
        v.sort_unstable();
        v
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn selu_selv_and_seluv_add_the_rows_through_the_picked_point() {
        let (mut a, id) = grid();
        // Point (1, 2) = index 5.
        a.sel_points = vec![(id, 5)];
        typed(&mut a, "SelU\n");
        assert_eq!(picked(&a), vec![2, 5, 8, 11], "{}", last(&a));
        assert_eq!(last(&a), "SelU: 3 control points added to the selection");
        a.sel_points = vec![(id, 5)];
        typed(&mut a, "SelV\n");
        assert_eq!(picked(&a), vec![3, 4, 5]);
        a.sel_points = vec![(id, 5)];
        typed(&mut a, "SelUV\n");
        assert_eq!(picked(&a), vec![2, 3, 4, 5, 8, 11]);
        // The geometry is untouched and nothing is recorded.
        assert_eq!(a.control_points(&id)[5], [1.0, 2.0, 0.0]);
    }

    #[test]
    fn a_curve_has_one_direction_and_nothing_selected_is_said() {
        let mut a = four_views();
        typed(&mut a, "Curve\n0,0,0\n2,2,0\n4,0,0\n6,2,0\n\n");
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "SelU\n");
        assert!(
            last(&a).contains("no control points are selected"),
            "{}",
            last(&a)
        );
        a.sel_points = vec![(id, 1)];
        typed(&mut a, "SelV\n");
        assert_eq!(picked(&a), vec![1]);
        assert!(
            last(&a).contains("a curve has no v direction"),
            "{}",
            last(&a)
        );
        typed(&mut a, "SelU\n");
        assert_eq!(picked(&a), vec![0, 1, 2, 3]);
    }
}
