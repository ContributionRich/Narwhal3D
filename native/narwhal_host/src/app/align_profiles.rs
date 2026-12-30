//! SPDX-License-Identifier: GPL-3.0-or-later
//! AlignProfiles (#1581): the second picked curve is moved and scaled so that its bounding
//! box lines up with the first curve's, as ONE Undo step (the curve keeps its identity).
//!
//! Both curves must be planar in planes parallel to one world plane (XY, then YZ, then
//! ZX is tried). The map is affine -- a scale along each in-plane world axis plus a move
//! -- applied to the homogeneous control points (`geom::transform`), so the result is the
//! exact NURBS image of the curve. The coordinate across the plane is kept.
//!
//! OURS: the two in-plane axes scale independently; an axis on which the changed curve
//! has no extent is only moved (scale 1); SubCrv is not implemented yet and says so.
use super::bend::New;
use super::*;

/// The world axis across the plane both curves lie in (2: XY, 0: YZ, 1: ZX), if any.
fn common_plane(curves: &[&NurbsCurve]) -> Option<usize> {
    let flat = |c: &NurbsCurve, axis: usize| {
        let v: Vec<f64> = c.cvs.chunks_exact(4).map(|h| h[axis] / h[3]).collect();
        let (lo, hi) = v
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(*x), h.max(*x)));
        let size = c
            .cvs
            .chunks_exact(4)
            .flat_map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .fold(1.0f64, |m, x| m.max(x.abs()));
        hi - lo <= 1e-12 * size
    };
    [2, 0, 1]
        .into_iter()
        .find(|a| curves.iter().all(|c| flat(c, *a)))
}

/// The affine map (row-major) taking the box `from` onto the box `to` along the two axes
/// other than `across`; identity across.
pub(super) fn box_map(from: (P3, P3), to: (P3, P3), across: usize) -> [f64; 16] {
    let mut m = [0.0; 16];
    m[15] = 1.0;
    for i in 0..3 {
        m[5 * i] = 1.0;
        if i == across {
            continue;
        }
        let (e0, e1) = (from.1[i] - from.0[i], to.1[i] - to.0[i]);
        let k = if e0 > 1e-12 * (1.0 + from.0[i].abs()) {
            e1 / e0
        } else {
            1.0
        };
        m[5 * i] = k;
        m[4 * i + 3] = to.0[i] - k * from.0[i];
    }
    m
}

impl App {
    pub(super) fn align_profiles_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        if !matches!(self.geometry_of(id), Some(Geometry::Curve(_))) {
            let e = format!("AlignProfiles: '{}' is not a curve", self.label_of(id));
            self.scene.selected.clear();
            return self.curve_tool_say(e, false);
        }
        let r = self.crv_tool.as_mut().expect("running");
        let Some(target) = r.first else {
            r.first = Some(id);
            self.scene.selected.clear();
            self.ask_curve_tool();
            return quiet();
        };
        if target == id {
            let e = "AlignProfiles: pick a different curve to change".to_string();
            return self.curve_tool_say(e, false);
        }
        let (Some(Geometry::Curve(t)), Some(Geometry::Curve(c))) =
            (self.geometry_of(target), self.geometry_of(id))
        else {
            return self.curve_tool_end("AlignProfiles: a curve is gone".into(), false);
        };
        let Some(across) = common_plane(&[&t, &c]) else {
            let e = "AlignProfiles: the curves must be planar, in planes parallel to one \
                     world plane; nothing changed";
            return self.curve_tool_end(e.into(), false);
        };
        let (Some(bt), Some(bc)) = (
            crate::geom::bounds(&Geometry::Curve(t)),
            crate::geom::bounds(&Geometry::Curve(c)),
        ) else {
            return self.curve_tool_end("AlignProfiles: a curve has no extent".into(), false);
        };
        let m = box_map(bc, bt, across);
        let still = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let (changed, to) = (self.label_of(id), self.label_of(target));
        if m.iter().zip(still).all(|(a, b)| (a - b).abs() <= 1e-15) {
            let e = format!("AlignProfiles: '{changed}' is already aligned; nothing changed");
            return self.curve_tool_end(e, false);
        }
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        if let Err(e) = self.bend_in_place(vec![(id, New::Motion(m))]) {
            return self.curve_tool_end(format!("AlignProfiles: {e}"), false);
        }
        self.curve_tool_end(
            format!("AlignProfiles: '{changed}' aligned to '{to}'"),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    fn curve(a: &App, i: usize) -> NurbsCurve {
        match &a.scene.doc.objects[i].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    fn name(a: &App, i: usize) -> String {
        a.scene.doc.objects[i].id_string()
    }

    /// A circle of radius 1 at (10,10,3) lines up with a 4 x 2 rectangle's box at z=0: it
    /// becomes the exact ellipse filling (0,0)-(4,2) at z=3 (the plane position kept);
    /// the curve keeps its identity; ONE Undo restores it.
    #[test]
    fn a_circle_fills_the_rectangle_box_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,2,0\n0,2,0\nClose\n");
        typed(&mut a, "Circle\n10,10,3\n1\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", said(&a));
        let (before, id, n) = (curve(&a, 1), a.scene.doc.objects[1].id, undos(&a));
        let (r, c) = (name(&a, 0), name(&a, 1));
        typed(&mut a, &format!("AlignProfiles\n{r}\n{c}\n"));
        assert!(said(&a).contains("aligned to"), "{}", said(&a));
        let after = curve(&a, 1);
        assert_eq!(a.scene.doc.objects[1].id, id, "identity kept");
        assert_eq!((after.order, &after.knots), (before.order, &before.knots));
        let (lo, hi) = crate::geom::bounds(&Geometry::Curve(after)).unwrap();
        for (got, want) in lo.iter().chain(&hi).zip([0.0, 0.0, 3.0, 4.0, 2.0, 3.0]) {
            assert!((got - want).abs() < 1e-9, "{lo:?} {hi:?}");
        }
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 1), before);
    }

    /// A curve that is not flat in a world plane is refused, nothing changes; SubCrv says
    /// it is not implemented yet.
    #[test]
    fn refusals_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Curve\n0,0,0\n1,2,1\n3,-1,0\n4,1,2\n\n");
        let (before, n) = (curve(&a, 1), undos(&a));
        let (l, c) = (name(&a, 0), name(&a, 1));
        typed(&mut a, &format!("AlignProfiles\n{l}\n{c}\n"));
        assert!(said(&a).contains("must be planar"), "{}", said(&a));
        assert_eq!((curve(&a, 1), undos(&a)), (before, n));
        typed(&mut a, "AlignProfiles\nSubCrv\n");
        assert!(said(&a).contains("AlignProfiles: SubCrv is not implemented yet"));
    }

    #[test]
    fn the_box_map_takes_one_box_onto_the_other() {
        let m = box_map(
            ([1., 1., 5.], [3., 2., 5.]),
            ([0., 0., 0.], [4., 4., 0.]),
            2,
        );
        assert_eq!(crate::geom::apply(&m, [1., 1., 5.]), [0., 0., 5.]);
        assert_eq!(crate::geom::apply(&m, [3., 2., 5.]), [4., 4., 5.]);
        // No extent along Y: moved only.
        let m = box_map(
            ([0., 1., 0.], [2., 1., 0.]),
            ([0., 3., 0.], [4., 5., 0.]),
            2,
        );
        assert_eq!(crate::geom::apply(&m, [2., 1., 0.]), [4., 3., 0.]);
    }
}
