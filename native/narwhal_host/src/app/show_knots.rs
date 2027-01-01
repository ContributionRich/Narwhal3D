// SPDX-License-Identifier: GPL-3.0-or-later
//! ShowKnots (#1850), run by the host itself (`shape_cmds` picks the curves): the picked
//! curves join a persistent knot display, a marker at every distinct knot value of the
//! curve's domain, the ends included, each evaluated on the exact NURBS at that knot
//! (never on a polyline of it). `Off`, typed at the prompt, turns the display off.
//!
//! The markers are display only -- never saved, never selectable, no Undo step -- and
//! are re-made from the exact geometry whenever the document changes, so they follow
//! every edit; a deleted or hidden curve drops out of the display.
//!
//! OURS (intended, reported): the prompt and report wording; the markers are drawn as
//! control points are; a repeated knot shows one marker; surfaces
//! and polysurfaces are refused by name (not implemented yet).
use super::App;
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;

const NAME: &str = "ShowKnots";

/// The persistent knot display.
#[derive(Clone, Debug, Default)]
pub(super) struct ShowKnots {
    pub ids: Vec<hd::Id>,
    stamp: Option<(u64, Vec<hd::Id>)>,
    /// The markers' world points.
    pub marks: Vec<P3>,
}

/// The distinct knot values of `c` inside its domain, the ends included, in order.
pub(super) fn knot_values(c: &NurbsCurve) -> Vec<f64> {
    let Some(n) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
        return Vec::new();
    };
    let (t0, t1) = n.domain();
    let mut out: Vec<f64> = Vec::new();
    for &k in &c.knots {
        if k >= t0 && k <= t1 && out.last() != Some(&k) {
            out.push(k);
        }
    }
    out
}

/// The exact points of `c` at its knot values.
pub(super) fn knot_points(c: &NurbsCurve) -> Vec<P3> {
    let Some(n) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
        return Vec::new();
    };
    knot_values(c).into_iter().map(|t| n.point(t)).collect()
}

impl App {
    /// ShowKnots on `names`: each curve joins the display, anything else is refused by
    /// name.
    pub(super) fn show_knots_add(&mut self, names: &[String]) -> String {
        if names.is_empty() {
            return format!("{NAME}: no curves picked; nothing changed");
        }
        let mut notes = Vec::new();
        let mut added = 0;
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                notes.push(format!("{n}: no longer in the document"));
                continue;
            };
            let id = hd::Id(o.id);
            match &o.geometry {
                Geometry::Curve(_) => {
                    if !self.show_knots.ids.contains(&id) {
                        self.show_knots.ids.push(id);
                        added += 1;
                    }
                }
                Geometry::Brep { .. } | Geometry::Solid(_) => notes.push(format!(
                    "'{}': surface knots are not implemented yet",
                    self.label_of(id)
                )),
                _ => notes.push(format!("'{}' is not a curve", self.label_of(id))),
            }
        }
        self.show_knots.stamp = None;
        self.show_knots_refresh();
        let mut msg = format!(
            "{NAME}: knots shown on {} curve{} ({} marker{})",
            self.show_knots.ids.len(),
            if self.show_knots.ids.len() == 1 {
                ""
            } else {
                "s"
            },
            self.show_knots.marks.len(),
            if self.show_knots.marks.len() == 1 {
                ""
            } else {
                "s"
            },
        );
        if added == 0 && notes.is_empty() {
            msg = format!("{NAME}: those knots are already shown");
        }
        for note in notes {
            msg.push_str(&format!("\n{NAME}: {note}"));
        }
        msg
    }

    /// `Off`: the display is turned off.
    pub(super) fn show_knots_off(&mut self) -> String {
        let k = self.show_knots.ids.len();
        self.show_knots.ids.clear();
        self.show_knots.stamp = None;
        self.show_knots.marks.clear();
        if k == 0 {
            format!("{NAME}: no knots are shown")
        } else {
            format!(
                "{NAME}: knot display off for {k} curve{}",
                if k == 1 { "" } else { "s" }
            )
        }
    }

    /// The markers, re-made from the document when it changed.
    pub(super) fn show_knots_refresh(&mut self) {
        if self.show_knots.ids.is_empty() {
            self.show_knots.marks.clear();
            return;
        }
        let revision = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.revision());
        let stamp = Some((revision, self.show_knots.ids.clone()));
        if self.show_knots.stamp == stamp {
            return;
        }
        let mut marks = Vec::new();
        for id in &self.show_knots.ids {
            if let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id.0) {
                if let Geometry::Curve(c) = &o.geometry {
                    marks.extend(knot_points(c));
                }
            }
        }
        self.show_knots.marks = marks;
        self.show_knots.stamp = stamp;
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// Clamped degree 3 with two interior knots (1 and 2): four markers, the two inside
    /// at the exact curve points there; Off clears them; geometry and Undo untouched.
    #[test]
    fn a_cubic_with_two_interior_knots_shows_them() {
        let pts: [P3; 5] = [
            [0., 0., 0.],
            [1., 2., 0.],
            [3., 0., 0.],
            [6., 0.5, 0.],
            [9., 0., 0.],
        ];
        let cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
        let c = NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 2., 2., 2.],
            cvs,
            rational: false,
        };
        // 5 poles of order 4 need 7 knots (openNURBS count): domain [0, 2], so the
        // interior knot is 1 alone; a 6-pole curve gives two.
        assert_eq!(knot_values(&c), vec![0., 1., 2.]);
        let mut cvs6 = Vec::new();
        for p in [
            [0., 0., 0.],
            [1., 2., 0.],
            [3., 0., 0.],
            [5., 1., 0.],
            [6., 0.5, 0.],
            [9., 0., 0.],
        ] {
            cvs6.extend([p[0], p[1], p[2], 1.0]);
        }
        let c6 = NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 2., 3., 3., 3.],
            cvs: cvs6,
            rational: false,
        };
        let values = knot_values(&c6);
        assert_eq!(values, vec![0., 1., 2., 3.]);
        let interior: Vec<f64> = values[1..values.len() - 1].to_vec();
        assert_eq!(interior.len(), 2);
        let n = Nurbs::new(4, &c6.knots, &c6.cvs, false).unwrap();
        let pts = knot_points(&c6);
        assert_eq!(pts[1], n.point(1.0));
        assert_eq!(pts[2], n.point(2.0));

        // In the app: a typed curve of 6 points.
        let mut a = app();
        typed(
            &mut a,
            "Curve\n0,0,0\n1,2,0\n3,0,0\n5,1,0\n6,0.5,0\n9,0,0\n\n",
        );
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let before = format!("{:?}", a.scene.doc.objects[0].geometry);
        let Geometry::Curve(made) = a.scene.doc.objects[0].geometry.clone() else {
            panic!("a curve")
        };
        a.scene.selected = vec![0];
        typed(&mut a, "ShowKnots\n");
        a.sync();
        let want = knot_points(&made);
        assert_eq!(want.len(), 4, "{:?}", made.knots);
        assert_eq!(a.show_knots.marks, want);
        assert!(
            last(&a).contains("ShowKnots: knots shown on 1 curve (4 markers)"),
            "{}",
            last(&a)
        );
        a.scene.selected.clear();
        typed(&mut a, "ShowKnots\nOff\n");
        a.sync();
        assert!(a.show_knots.marks.is_empty() && a.show_knots.ids.is_empty());
        assert!(last(&a).contains("ShowKnots: knot display off for 1 curve"));
        assert_eq!(format!("{:?}", a.scene.doc.objects[0].geometry), before);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
    }

    /// The markers follow an edit of the curve; a surface is refused by name.
    #[test]
    fn markers_follow_edits_and_surfaces_are_refused() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\nPlane\n0,0,0\n2,2,0\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "ShowKnots\n");
        a.sync();
        assert!(
            last(&a).contains("surface knots are not implemented yet"),
            "{}",
            last(&a)
        );
        assert_eq!(a.show_knots.marks, vec![[0., 0., 0.], [5., 0., 0.]]);
        a.scene.selected = vec![0];
        typed(&mut a, "Move\n0,0,0\n0,3,0\n");
        a.sync();
        assert_eq!(a.show_knots.marks, vec![[0., 3., 0.], [5., 3., 0.]]);
    }
}
