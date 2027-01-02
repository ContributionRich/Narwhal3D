//! ExtrudeCrv `SplitAtTangents=Yes` (#51): every joint of a curve becomes a joined edge
//! between two walls, instead of one wall running over it.
//!
//! The joints (`OURS:`):
//!
//! * a joined curve: where its segments meet, as Explode takes them apart;
//! * in any other NURBS curve: an interior knot of full multiplicity where the direction
//!   or the curvature jumps.
//!
//! A knot that only carries one smooth curve on is no joint: a half circle, a three-quarter
//! arc and an ellipse have such knots and keep one wall each. Corners are split too. The
//! curve is partitioned at knots it already has, so nothing is fitted; a line then gives a
//! plane and an arc a cylinder.

use super::{curve_profile, polycurve_pieces, App};
use crate::document::{Geometry, NurbsCurve};
use narwhal_command_core::extrude as ex;
use serde_json::{json, Value};
use std::collections::HashMap;

type P3 = [f64; 3];

impl App {
    /// The recipe profiles of the request's curves that have joints, by name: empty unless
    /// SplitAtTangents is on. A curve without a joint is not listed and extrudes as always.
    pub(super) fn profiles_split_at_tangents(
        &self,
        r: &ex::ExtrudeRequest,
    ) -> HashMap<String, Value> {
        if r.flags & ex::EXTRUDE_SPLIT_AT_TANGENTS == 0 {
            return HashMap::new();
        }
        let auth = self.history.authority.as_ref();
        r.names
            .iter()
            .filter_map(|n| {
                let pieces = if let Some(c) = self.picked_edge_curves.get(n) {
                    pieces(c)
                } else {
                    let o = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| &o.id_string() == n)?;
                    let Geometry::Curve(c) = &o.geometry else {
                        return None;
                    };
                    match polycurve_pieces(auth, o.id, c) {
                        Some(segments) => segments.iter().flat_map(pieces).collect(),
                        None => pieces(c),
                    }
                };
                let segments: Vec<Value> = pieces.iter().map(profile).collect();
                (segments.len() > 1).then(|| {
                    (
                        n.clone(),
                        json!({"ctype": "polycurve", "segments": segments}),
                    )
                })
            })
            .collect()
    }
}

/// `c` taken apart at its joints. A polyline stays whole: its walls are split at every
/// vertex anyway.
fn pieces(c: &NurbsCurve) -> Vec<NurbsCurve> {
    let mut out = Vec::new();
    let mut rest = c.clone();
    if c.order > 2 {
        for u in crate::geom::full_knots(c) {
            if let Some((l, r)) = crate::geom::split_at_full_knot(&rest, u) {
                if smooth(&l, &r) {
                    continue;
                }
                out.push(l);
                rest = r;
            }
        }
    }
    out.push(rest);
    out
}

/// A piece's recipe profile by type. A straight piece of a higher degree traces the line
/// between its ends, and as a line its wall is a plane.
fn profile(c: &NurbsCurve) -> Value {
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let (a, b) = (p[0], p[p.len() - 1]);
    let (way, length) = (sub(b, a), len(sub(b, a)));
    // Rounding level only: the points must lie ON the line, in order.
    let tol = 1e-14 * p.iter().map(|q| len(*q)).fold(length, f64::max);
    let mut last = 0.0;
    let straight = length > tol
        && p.iter().all(|q| {
            let t = dot(sub(*q, a), way) / (length * length);
            let forward = t >= last && t <= 1.0;
            last = t;
            forward && len(sub(*q, std::array::from_fn(|i| a[i] + way[i] * t))) <= tol
        });
    if straight {
        json!({"ctype": "polyline", "points": [a, b]})
    } else {
        curve_profile(c)
    }
}

/// Whether `r` carries `l` on in the same direction with the same curvature.
fn smooth(l: &NurbsCurve, r: &NurbsCurve) -> bool {
    let (Some((tl, kl)), Some((tr, kr))) = (end_frame(l, true), end_frame(r, false)) else {
        return false;
    };
    let size = [l, r]
        .iter()
        .flat_map(|c| c.cvs.chunks_exact(4))
        .map(|h| len(sub([h[0] / h[3], h[1] / h[3], h[2] / h[3]], point(r))))
        .fold(0.0, f64::max);
    len(sub(tl, tr)) <= 1e-6 && len(sub(kl, kr)) * size <= 1e-6 * (len(kl) * size).max(1.0)
}

/// The unit tangent and the curvature vector at a curve's end or start.
fn end_frame(c: &NurbsCurve, end: bool) -> Option<(P3, P3)> {
    let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = n.domain();
    let [_, d, dd] = n.derivatives(if end { t1 } else { t0 });
    let speed = len(d);
    if !speed.is_finite() || speed <= 0.0 {
        return None;
    }
    let t = d.map(|v| v / speed);
    let along = dot(dd, t);
    let k = std::array::from_fn(|i| (dd[i] - along * t[i]) / (speed * speed));
    Some((t, k))
}

fn point(c: &NurbsCurve) -> P3 {
    let h = &c.cvs;
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

fn sub(a: P3, b: P3) -> P3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    fn curve(order: usize, knots: &[f64], cvs: &[[f64; 3]]) -> NurbsCurve {
        NurbsCurve {
            order,
            rational: cvs.iter().any(|c| c[2] != 1.0),
            knots: knots.to_vec(),
            cvs: cvs
                .iter()
                .flat_map(|c| [c[0] * c[2], c[1] * c[2], 0.0, c[2]])
                .collect(),
        }
    }

    /// A line of length 5 and then a quarter circle of radius `r`, one NURBS curve.
    fn line_and_arc(r: f64, turn: f64) -> NurbsCurve {
        let w = FRAC_1_SQRT_2;
        curve(
            3,
            &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            &[
                [0.0, 0.0, 1.0],
                [2.5, 0.0, 1.0],
                [5.0, 0.0, 1.0],
                [5.0 + r, turn, w],
                [5.0 + r, r + turn, 1.0],
            ],
        )
    }

    /// Two straight parts at a right angle, both of degree 2.
    fn bent_line() -> NurbsCurve {
        curve(
            3,
            &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            &[
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [2.0, 0.0, 1.0],
                [2.0, 1.0, 1.0],
                [2.0, 2.0, 1.0],
            ],
        )
    }

    /// A straight piece of degree 2 is a line; one that bends, or runs back over itself, is not.
    #[test]
    fn only_a_straight_piece_becomes_a_line() {
        let knots = [0.0, 0.0, 1.0, 1.0];
        let three = |x: f64, y: f64| {
            let p = [[0.0, 0.0, 1.0], [x, y, 1.0], [3.0, 1.0, 1.0]];
            profile(&curve(3, &knots, &p))
        };
        assert_eq!(
            three(1.5, 0.5),
            json!({"ctype": "polyline", "points": [[0.0, 0.0, 0.0], [3.0, 1.0, 0.0]]})
        );
        for (x, y) in [(1.5, 0.5 + 1e-9), (6.0, 2.0), (-3.0, -1.0)] {
            assert_eq!(three(x, y)["ctype"], "nurbs", "{x} {y}");
        }
    }

    /// A picked surface edge is no document object: its curve is split as well.
    #[test]
    fn a_picked_edge_is_split_and_only_with_the_option() {
        let mut a = super::super::tests::app();
        let edge = line_and_arc(5.0, 0.0);
        a.picked_edge_curves.insert("edge".into(), edge);
        let mut r = ex::ExtrudeRequest {
            names: vec!["edge".into(), "gone".into()],
            distance: 3.0,
            flags: ex::EXTRUDE_SPLIT_AT_TANGENTS,
            direction: [0.0, 0.0, 1.0],
        };
        let split = a.profiles_split_at_tangents(&r);
        assert_eq!(split.len(), 1);
        assert_eq!(split["edge"]["segments"][1]["ctype"], "arc");
        r.flags = ex::EXTRUDE_SOLID;
        assert!(a.profiles_split_at_tangents(&r).is_empty());
    }

    #[test]
    fn a_curvature_jump_and_a_corner_are_joints() {
        for (c, what) in [
            (line_and_arc(5.0, 0.0), "tangent"),
            (line_and_arc(5.0, 1.0), "corner"),
            (bent_line(), "corner between straight parts"),
        ] {
            let p = pieces(&c);
            assert_eq!(p.len(), 2, "{what}");
            assert_eq!(p[0].cvs, c.cvs[..12], "{what}: the curve's own points");
            assert_eq!(p[1].cvs, c.cvs[8..], "{what}: the curve's own points");
        }
    }

    #[test]
    fn a_knot_inside_one_smooth_curve_is_no_joint() {
        let circle = crate::geom::circle([0.0; 3], 3.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let mut ellipse = circle.clone();
        ellipse.cvs.chunks_exact_mut(4).for_each(|h| h[0] *= 2.5);
        for c in [circle, ellipse] {
            assert_eq!(crate::geom::full_knots(&c).len(), 3);
            assert_eq!(pieces(&c), [c]);
        }
    }

    /// The same turn in the opposite sense has the same amount of curvature and is a joint.
    #[test]
    fn an_s_of_two_equal_arcs_has_a_joint() {
        let w = FRAC_1_SQRT_2;
        let s = curve(
            3,
            &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            &[
                [0.0, 0.0, 1.0],
                [3.0, 0.0, w],
                [3.0, 3.0, 1.0],
                [3.0, 6.0, w],
                [6.0, 6.0, 1.0],
            ],
        );
        assert_eq!(pieces(&s).len(), 2);
    }

    /// A smooth knot before a joint stays inside its piece.
    #[test]
    fn a_half_circle_before_a_line_stays_one_piece() {
        let w = FRAC_1_SQRT_2;
        let c = curve(
            3,
            &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0],
            &[
                [0.0, 0.0, 1.0],
                [2.0, 0.0, w],
                [2.0, 2.0, 1.0],
                [2.0, 4.0, w],
                [0.0, 4.0, 1.0],
                [-2.0, 4.0, 1.0],
                [-4.0, 4.0, 1.0],
            ],
        );
        let p = pieces(&c);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].cvs.len() / 4, 5);
        assert_eq!(curve_profile(&p[0])["ctype"], "arc");
    }
}

#[cfg(all(test, feature = "exact"))]
mod exact_tests {
    use super::super::boolean_bg_tests::{counters, wait};
    use super::super::tests::{app, typed};
    use super::*;
    use std::f64::consts::PI;

    fn inspect(a: &App) -> crate::exact::Inspection {
        let Geometry::Solid(s) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("not exact: {}", a.hud.cmd.transcript().join("\n"))
        };
        crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    fn recipe(a: &App) -> Value {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Solid(crate::exact::Source::Recipe(j)) => serde_json::from_str(j).unwrap(),
            g => panic!("{g:?}"),
        }
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Draws the curves, joins them and leaves the joined curve alone in the document.
    fn joined(lines: &str) -> App {
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, lines);
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, &format!("Join\n{}\n\n", names.join("\n")));
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        a
    }

    /// Two lines of length 4 and two half circles of radius 2.
    fn stadium() -> App {
        joined(
            "Line\n0,0,0\n4,0,0\nArc\n4,2,0\n4,0,0\n4,4,0\n\
             Line\n4,4,0\n0,4,0\nArc\n0,2,0\n0,4,0\n0,0,0\n",
        )
    }

    fn extrude(a: &mut App, options: &str) {
        a.scene.selected = vec![0];
        typed(a, &format!("ExtrudeCrv\n{options}\n3\n"));
    }

    /// Each half circle stays ONE cylinder wall, though its curve has a knot in the middle.
    #[test]
    fn a_stadium_becomes_two_planes_and_two_cylinders_between_its_caps() {
        let mut a = stadium();
        extrude(&mut a, "Solid=Yes\nSplitAtTangents=Yes");
        let i = inspect(&a);
        assert_eq!(
            (i.face_count, i.kinds[0], i.kinds[1]),
            (6, 4, 2),
            "{:?}",
            i.kinds
        );
        assert_eq!(i.airtight, 1);
        let volume = (4.0 * 4.0 + PI * 4.0) * 3.0;
        assert!((i.volume - volume).abs() < 1e-9 * volume, "{}", i.volume);
    }

    #[test]
    fn walls_alone_and_both_sides_are_split_too() {
        let mut a = stadium();
        extrude(&mut a, "Solid=No\nBothSides=Yes\nSplitAtTangents=Yes");
        let i = inspect(&a);
        assert_eq!(
            (i.face_count, i.kinds[0], i.kinds[1], i.edge_count),
            (4, 2, 2, 12),
            "joined, so the 4 upright edges are shared: {:?}",
            i.kinds
        );
        let walls = (8.0 + 4.0 * PI) * 6.0;
        let made = super::super::fillet_to_rail::app_tests::area(
            &a.scene.doc.objects.last().unwrap().geometry,
        );
        assert!((made - walls).abs() < 1e-7, "{made} vs {walls}");
    }

    /// Where two joined segments meet is a joint, even between two arcs of one circle.
    #[test]
    fn a_smooth_joint_of_a_joined_curve_is_split() {
        let mut a = joined("Arc\n0,0,0\n2,0,0\n0,2,0\nArc\n0,0,0\n0,2,0\n-2,0,0\n");
        extrude(&mut a, "Solid=No\nSplitAtTangents=Yes");
        let i = inspect(&a);
        assert_eq!((i.face_count, i.kinds[1], i.edge_count), (2, 2, 7));
    }

    /// A segment of a joined curve can have a joint of its own.
    #[test]
    fn a_joint_inside_a_joined_segment_is_split() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let line_and_arc = NurbsCurve {
            order: 3,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            cvs: [
                [0.0, 0.0, 0.0, 1.0],
                [2.5, 0.0, 0.0, 1.0],
                [5.0, 0.0, 0.0, 1.0],
                [10.0 * w, 0.0, 0.0, w],
                [10.0, 5.0, 0.0, 1.0],
            ]
            .concat(),
        };
        a.history
            .add(&mut a.scene.doc, Geometry::Curve(line_and_arc))
            .unwrap();
        a.scene.rebuild();
        typed(&mut a, "Line\n10,5,0\n10,9,0\n");
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, &format!("Join\n{}\n\n", names.join("\n")));
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        extrude(&mut a, "Solid=No\nSplitAtTangents=Yes");
        let i = inspect(&a);
        assert_eq!((i.face_count, i.kinds[0], i.kinds[1]), (3, 2, 1));
    }

    #[test]
    fn no_keeps_the_extrusion_as_it_was() {
        let mut a = stadium();
        extrude(&mut a, "Solid=Yes\nSplitAtTangents=No");
        let v = recipe(&a);
        assert_eq!(v["profile"]["ctype"], "nurbs");
        assert_eq!(inspect(&a).face_count, 3);
    }

    /// Curves without a joint give the very same recipe with Yes and No.
    #[test]
    fn a_curve_without_a_joint_is_not_split() {
        for draw in [
            "Circle\n0,0,0\n2\n",
            "Arc\n0,0,0\n2,0,0\n-2,0,0\n",
            "Ellipse\n0,0,0\n5,0,0\n0,2,0\n",
            "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n",
        ] {
            let made = |split: &str| {
                let mut a = app();
                a.ensure_authority().unwrap();
                typed(&mut a, draw);
                extrude(&mut a, &format!("Solid=No\nSplitAtTangents={split}"));
                recipe(&a)
            };
            assert_eq!(made("Yes"), made("No"), "{draw}");
        }
    }

    /// Several curves at once, one of them without a joint: one Undo step.
    #[test]
    fn several_curves_are_one_undo_step() {
        let mut a = joined("Line\n0,0,0\n5,0,0\nArc\n5,5,0\n5,0,0\n10,5,0\n");
        typed(&mut a, "Circle\n20,0,0\n2\n");
        let before = undos(&a);
        a.scene.selected = vec![0, 1];
        typed(
            &mut a,
            "ExtrudeCrv\nSolid=No\nSplitAtTangents=Yes\nDeleteInput=Yes\n3\n",
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, before + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!(a
            .scene
            .doc
            .objects
            .iter()
            .all(|o| matches!(o.geometry, Geometry::Curve(_))));
    }

    /// The live window builds on the worker and makes the same object.
    #[test]
    fn the_worker_splits_like_the_synchronous_path() {
        let run = |background: bool| {
            let mut a = stadium();
            a.background_exact = background;
            let before = counters();
            extrude(&mut a, "Solid=Yes\nSplitAtTangents=Yes");
            if background {
                assert!(a.exact_job_running());
                wait(&mut a);
                assert_eq!(counters(), before, "no OCCT on the UI thread");
            }
            a.scene.doc.objects.last().unwrap().geometry.clone()
        };
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn the_split_walls_survive_save_and_reopen() {
        let mut a = stadium();
        extrude(&mut a, "Solid=Yes\nSplitAtTangents=Yes");
        let dir = std::env::temp_dir().join(format!("narwhal-split-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("split.narwhal");
        typed(&mut a, &format!("SaveAs {}\n", p.display()));
        let mut b = app();
        typed(&mut b, &format!("Open {}\n", p.display()));
        std::fs::remove_dir_all(&dir).ok();
        let i = inspect(&b);
        assert_eq!((i.face_count, i.kinds[0], i.kinds[1]), (6, 4, 2));
    }
}
