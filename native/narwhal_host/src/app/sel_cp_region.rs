// SPDX-License-Identifier: GPL-3.0-or-later
//! SelControlPointRegion (#1935): select the control points between limits.
//!
//! MEASURED (help: selection commands): "If curve or surface control points are
//! pre-selected, the command expands the selection to cover all control points between the
//! limits set by the selected control points. If nothing is selected, the command asks to
//! select a curve or surface, and then asks for two points that define a region of control
//! points to select."
//! DERIVED: "between the limits" is in index space: on a curve the points from the lowest to
//! the highest selected index, on a surface (points u-major, `i * count_v + j`) the index
//! rectangle spanned by the selected `(i, j)`.
//! OURS (flagged): on a closed curve the range is the shorter of the two ways round between
//! the extreme points (the way that does not cross the seam on a tie); each of the two
//! picked points stands for the control point nearest to it; solid vertex grips have no
//! index range and are left, with a message. Selection state only: no Undo record.

use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;

const NAME: &str = "SelControlPointRegion";

impl App {
    /// The grips between the extremes of `picked` (indices of object `id`'s control
    /// points), or None when the object has no index range (solid vertex grips).
    fn cp_region(&self, id: &[u8; 16], picked: &[usize]) -> Option<Vec<usize>> {
        if self.solid_grips(id).is_some() || picked.is_empty() {
            return None;
        }
        let n = self.control_points(id).len();
        if let Some([nu, nv]) = self.cp_grid(id).filter(|[u, v]| u * v == n && *v > 0) {
            let (is, js): (Vec<usize>, Vec<usize>) =
                picked.iter().map(|k| (k / nv, k % nv)).unzip();
            let (i0, i1) = (*is.iter().min()?, *is.iter().max()?);
            let (j0, j1) = (*js.iter().min()?, *js.iter().max()?);
            let _ = nu;
            return Some(
                (i0..=i1)
                    .flat_map(|i| (j0..=j1).map(move |j| i * nv + j))
                    .collect(),
            );
        }
        // A closed curve: grip k and every j with j % m == k % m are one grip.
        let m = self.cp_closed_grips(id).unwrap_or(n);
        let ks: Vec<usize> = picked.iter().map(|k| k % m).collect();
        let (a, b) = (*ks.iter().min()?, *ks.iter().max()?);
        let mut take: Vec<usize> = (a..=b).collect();
        if m < n {
            // Round the other way the range is from b up to m - 1 and on from 0 to a; it
            // is taken only if every picked grip lies on it, i.e. the extremes are the two
            // picks, and it is shorter.
            let other = m - (b - a) + 1;
            if ks.iter().all(|&k| k == a || k == b) && other < take.len() {
                take = (b..m).chain(0..=a).collect();
            }
            take = (0..n).filter(|j| take.contains(&(j % m))).collect();
        }
        Some(take)
    }

    /// The `[count_u, count_v]` of a surface's control points; None for a curve.
    fn cp_grid(&self, id: &[u8; 16]) -> Option<[usize; 2]> {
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

    /// The distinct grips of a closed curve whose last points repeat its first.
    fn cp_closed_grips(&self, id: &[u8; 16]) -> Option<usize> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id == id)
            .and_then(|o| match &o.geometry {
                Geometry::Curve(c) => super::grips::closed_curve_grips(c),
                _ => None,
            })
    }

    /// Adds the region of every object with selected control points.
    fn cp_region_grow(&mut self, picks: Vec<([u8; 16], usize)>) -> String {
        let before = self.sel_points.len();
        let mut owners: Vec<[u8; 16]> = Vec::new();
        for (id, _) in &picks {
            if !owners.contains(id) {
                owners.push(*id);
            }
        }
        let mut left = 0usize;
        for id in owners {
            let mine: Vec<usize> = picks.iter().filter(|p| p.0 == id).map(|p| p.1).collect();
            match self.cp_region(&id, &mine) {
                Some(take) => {
                    for k in take {
                        let p = (id, k);
                        if !self.sel_points.contains(&p) && !self.point_hidden(&id, k) {
                            self.sel_points.push(p);
                        }
                    }
                }
                None => left += 1,
            }
        }
        let added = self.sel_points.len() - before;
        let mut s = format!(
            "{NAME}: {added} control point{} added to the selection",
            if added == 1 { "" } else { "s" }
        );
        if left > 0 {
            s.push_str(&format!(
                "; {left} object(s) with vertex grips have no control point range and were left"
            ));
        }
        s
    }

    /// Preselected control points: the region at once. Otherwise `None`: the object and the
    /// two points are asked for (`curves1`).
    pub(super) fn sel_cp_region_preselected(&mut self) -> Option<Changed> {
        if self.sel_points.is_empty() {
            return None;
        }
        let line = self.cp_region_grow(self.sel_points.clone());
        self.hud.cmd.message(line);
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: false,
        })
    }

    /// Whether `id` is a curve or surface whose control points are shown.
    pub(super) fn cp_region_object(&self, id: &[u8; 16]) -> Result<(), String> {
        if !self.points_on.contains(id) || self.control_points(id).is_empty() {
            return Err("turn its control points on first (PointsOn)".into());
        }
        if self.solid_grips(id).is_some() {
            return Err("a solid's vertex grips have no control point range".into());
        }
        Ok(())
    }

    /// The picked route: the control point of `id` nearest each of `a` and `b`, and the
    /// region between them.
    pub(super) fn sel_cp_region_points(&mut self, id: [u8; 16], a: P3, b: P3) -> String {
        let cps = self.control_points(&id);
        let nearest = |q: P3| {
            (0..cps.len())
                .filter(|&k| !self.point_hidden(&id, k))
                .min_by(|&i, &j| {
                    let d = |k: usize| {
                        let p: P3 = cps[k];
                        (0..3).map(|c| (p[c] - q[c]).powi(2)).sum::<f64>()
                    };
                    d(i).total_cmp(&d(j))
                })
        };
        let (Some(i), Some(j)) = (nearest(a), nearest(b)) else {
            return format!("{NAME}: the object has no control points to select");
        };
        self.cp_region_grow(vec![(id, i), (id, j)])
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::document::{Face, NurbsSurface};

    /// A flat degree-1 surface with 5 x 5 points: point `5 * i + j` at (i, j, 0).
    fn grid() -> (App, [u8; 16]) {
        let mut a = four_views();
        let mut cvs = Vec::new();
        for i in 0..5 {
            for j in 0..5 {
                cvs.extend([i as f64, j as f64, 0.0, 1.0]);
            }
        }
        let face = Face {
            surface: NurbsSurface {
                order: [2, 2],
                count: [5, 5],
                knots: [vec![0., 1., 2., 3., 4.], vec![0., 1., 2., 3., 4.]],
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
        assert_eq!(a.control_points(&id).len(), 25);
        (a, id)
    }

    /// An open degree-1 curve with 8 points along x.
    fn curve8() -> (App, [u8; 16]) {
        let mut a = four_views();
        let pts: Vec<String> = (0..8).map(|i| format!("{i},{},0", i % 2)).collect();
        typed(&mut a, &format!("Polyline\n{}\n\n", pts.join("\n")));
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sync();
        assert_eq!(a.control_points(&id).len(), 8);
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

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    #[test]
    fn a_curve_range_fills_between_the_preselected_points() {
        let (mut a, id) = curve8();
        let before = undos(&a);
        a.sel_points = vec![(id, 2), (id, 5)];
        typed(&mut a, "SelControlPointRegion\n");
        assert_eq!(picked(&a), vec![2, 3, 4, 5], "{}", last(&a));
        assert_eq!(
            last(&a),
            "SelControlPointRegion: 2 control points added to the selection"
        );
        assert_eq!(undos(&a), before, "selection only");
    }

    #[test]
    fn a_surface_range_is_the_index_rectangle() {
        let (mut a, id) = grid();
        a.sel_points = vec![(id, 5 + 1), (id, 3 * 5 + 2)];
        typed(&mut a, "SelControlPointRegion\n");
        assert_eq!(picked(&a), vec![6, 7, 11, 12, 16, 17], "{}", last(&a));
        assert_eq!(a.control_points(&id)[6], [1.0, 1.0, 0.0]);
    }

    /// With nothing selected: the object, then two points standing for the nearest control
    /// points; the same as the preselected route.
    #[test]
    fn the_picked_route_gives_the_same_region() {
        let (mut a, id) = grid();
        typed(&mut a, "SelControlPointRegion\n");
        assert_eq!(a.prompt(), "Select a curve or surface:", "{}", last(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(a.prompt(), "First corner of the region:", "{}", last(&a));
        typed(&mut a, "1.1,0.9,0\n");
        assert_eq!(a.prompt(), "Second corner of the region:");
        typed(&mut a, "2.9,2.2,0\n");
        assert_eq!(a.prompt(), "Command:", "{}", last(&a));
        assert_eq!(picked(&a), vec![6, 7, 11, 12, 16, 17], "{}", last(&a));
        let _ = id;

        let (mut b, _) = curve8();
        typed(&mut b, "SelControlPointRegion\n");
        b.scene.selected = vec![0];
        typed(&mut b, "\n2,0.1,0\n5.2,1,0\n");
        assert_eq!(picked(&b), vec![2, 3, 4, 5], "{}", last(&b));
    }

    /// A closed curve: the shorter way round, across the seam only when that is shorter.
    #[test]
    fn a_closed_curve_takes_the_shorter_way_round() {
        let mut a = four_views();
        typed(
            &mut a,
            "Polyline\n0,0,0\n1,0,0\n2,0,0\n3,0,0\n3,1,0\n2,1,0\n1,1,0\n0,1,0\nC\n",
        );
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sync();
        let n = a.control_points(&id).len();
        assert_eq!(n, 9, "the closing point repeats the first");
        a.sel_points = vec![(id, 1), (id, 7)];
        typed(&mut a, "SelControlPointRegion\n");
        // 7, 0 and 1 across the seam, not 1..7 (point 8 is point 0's twin: one grip).
        assert_eq!(picked(&a), vec![0, 1, 7], "{}", last(&a));
        a.sel_points = vec![(id, 1), (id, 3)];
        typed(&mut a, "SelControlPointRegion\n");
        assert_eq!(picked(&a), vec![1, 2, 3]);
    }
}
