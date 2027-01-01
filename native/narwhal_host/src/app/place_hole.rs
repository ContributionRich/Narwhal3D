// SPDX-License-Identifier: GPL-3.0-or-later
//! PlaceHole (#1908): a hole shaped by a closed planar curve, moved onto a planar face of a
//! solid and cut to a depth (or through) by one exact OCCT Boolean DIFFERENCE of the
//! extruded curve (`shape_cmds::hole_result`, the MakeHole tool: an `extrusion` recipe, so a
//! circle gives ONE exact CYLINDER wall). `step_cmds` asks for the curve, its base point,
//! the face and the target points; Enter cuts. All holes of a run are ONE Undo step.
//!
//! MEASURED (help, makehole.htm#PlaceHole): select a closed planar curve, pick a base point,
//! select the surface, pick a target point, then a depth and a rotation angle; options
//! Depth, Through ("The Depth setting is ignored"), RotationAngle, Undo; InfinitePlane.
//!
//! OURS (flagged): the curve is moved rigidly, its base point (brought into its plane) to
//! the target point and its plane onto the face, turned by RotationAngle degrees
//! counter-clockwise about the face's outward normal; Depth and RotationAngle are typed
//! options, not picks; defaults Depth=1, Through=No, RotationAngle=0; several target points
//! may be picked before Enter. Only planar faces of exact solids are taken (curved faces,
//! open surfaces and meshes are refused by name); InfinitePlane is not implemented yet.
use super::boolean_bg::{Build, Built, HostCmd};
use super::exactcmds::quiet;
use super::revolved_hole::Face;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;

pub(super) const CMD: &str = "PlaceHole";

/// Sticky PlaceHole options between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub depth: f64,
    pub through: bool,
    /// Degrees, counter-clockwise about the face's outward normal.
    pub rotation: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: the first values offered.
        Self {
            depth: 1.0,
            through: false,
            rotation: 0.0,
        }
    }
}

fn number(n: f64) -> String {
    let text = format!("{n:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_string()
}

/// The options shown at the prompts.
pub(super) fn options(s: &Sticky) -> String {
    format!(
        "Depth={}  Through={}  RotationAngle={}",
        number(s.depth),
        if s.through { "Yes" } else { "No" },
        number(s.rotation)
    )
}

/// A typed option: Ok(true) when it was one, Err names what is wrong.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word.trim(), None),
    };
    let is = |k: &str| key.eq_ignore_ascii_case(k);
    let number = |v: Option<&str>, what: &str| -> Result<f64, String> {
        v.and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("{CMD}: type {what}=<number>"))
    };
    if is("Depth") {
        let d = number(value, "Depth")?;
        if d <= 0.0 {
            return Err(format!("{CMD}: Depth must be above 0"));
        }
        s.depth = d;
    } else if is("Through") {
        s.through = match value {
            None => !s.through,
            Some(v) if v.eq_ignore_ascii_case("Yes") => true,
            Some(v) if v.eq_ignore_ascii_case("No") => false,
            Some(_) => return Err(format!("{CMD}: Through is Yes or No")),
        };
    } else if is("RotationAngle") {
        s.rotation = number(value, "RotationAngle")?;
    } else if is("InfinitePlane") || is("IP") {
        return Err(format!("{CMD}: InfinitePlane is not implemented yet"));
    } else {
        return Ok(false);
    }
    Ok(true)
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn scaled(a: P3, s: f64) -> P3 {
    a.map(|v| v * s)
}
fn unit(a: P3) -> P3 {
    scaled(a, 1.0 / dot(a, a).sqrt())
}
/// A unit vector perpendicular to the unit `n`, the same for the same `n`.
fn across(n: P3) -> P3 {
    let k = (0..3).fold(0, |k, i| if n[i].abs() < n[k].abs() { i } else { k });
    let mut w = [0.0; 3];
    w[k] = 1.0;
    unit(cross(w, n))
}

/// The closed planar curve `c` moved rigidly: `base` (brought into the curve's plane) to
/// `target`, the curve's plane onto the plane through `target` with unit `normal`, turned
/// `rotation` degrees about `normal`. Err: the curve is not a closed planar curve.
pub(super) fn placed(
    c: &NurbsCurve,
    base: P3,
    target: P3,
    normal: P3,
    rotation: f64,
) -> Result<NurbsCurve, String> {
    let (o, mut n) = super::shape_cmds::curve_plane(c)?;
    if dot(n, normal) < 0.0 {
        n = scaled(n, -1.0);
    }
    let b = sub(base, scaled(n, dot(sub(base, o), n)));
    let xs = across(n);
    let source = [b, xs, cross(n, xs), n];
    let (sin, cos) = rotation.to_radians().sin_cos();
    let x0 = across(normal);
    let y0 = cross(normal, x0);
    let xt = [0, 1, 2].map(|i| x0[i] * cos + y0[i] * sin);
    let t = [target, xt, cross(normal, xt), normal];
    let m = super::shape_cmds::frame_to_frame(&source, &t);
    let mut g = Geometry::Curve(c.clone());
    crate::geom::transform(&mut g, &m)?;
    match g {
        Geometry::Curve(c) => Ok(c),
        _ => Err("the curve did not stay a curve".into()),
    }
}

impl App {
    /// Cuts the holes as ONE Undo step: at once, or on a worker in a live session.
    pub(super) fn place_hole_run(
        &mut self,
        solid: String,
        curve: (NurbsCurve, P3),
        face: Face,
        points: Vec<P3>,
    ) -> Changed {
        let s = self.shapec_sticky.step.place;
        let mut objects = self.scene.doc.objects.iter();
        let Some(o) = objects.find(|o| o.id_string() == solid) else {
            return self.shapec_finish(format!("{CMD}: the solid is no longer in the document"));
        };
        let color = o.color;
        let layer = self.layer_id_of(hd::Id(o.id));
        let Geometry::Solid(target) = o.geometry.clone() else {
            return self.shapec_finish(format!("{CMD}: that object is not a solid any more"));
        };
        let mut tools = Vec::with_capacity(points.len());
        for (k, p) in points.iter().enumerate() {
            match placed(&curve.0, curve.1, *p, face.normal, s.rotation) {
                Ok(c) => tools.push((format!("hole {}", k + 1), c)),
                Err(e) => return self.shapec_finish(format!("{CMD}: {e}; nothing changed")),
            }
        }
        self.shapec_layer = layer;
        let depth = (!s.through).then_some(s.depth);
        let build: Build = Box::new(move || {
            let (made, k) =
                super::shape_cmds::hole_result(&target, &tools, face.normal, depth, None)?;
            Ok(Built {
                made: vec![made],
                remove: vec![solid],
                color,
                extra: None,
                suffix: Some(format!(
                    "{CMD}: {k} hole{} cut",
                    if k == 1 { "" } else { "s" }
                )),
            })
        });
        if self.host_job_allowed() {
            if self.spawn_host_effect(build, HostCmd::PlaceHole) {
                self.hud
                    .cmd
                    .message(format!("{CMD}: computing the exact holes... (Esc cancels)"));
                return quiet();
            }
            return self.shapec_finish(format!("{CMD}: no worker thread could start"));
        }
        self.shapec_hole_publish(build(), Vec::new(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(c: P3, h: f64) -> NurbsCurve {
        crate::geom::polyline(&[
            [c[0] - h, c[1] - h, c[2]],
            [c[0] + h, c[1] - h, c[2]],
            [c[0] + h, c[1] + h, c[2]],
            [c[0] - h, c[1] + h, c[2]],
            [c[0] - h, c[1] - h, c[2]],
        ])
    }

    fn points(c: &NurbsCurve) -> Vec<P3> {
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-12)
    }

    /// The base point goes to the target, the plane onto the face, the rotation turns it.
    #[test]
    fn the_curve_is_moved_base_to_target_and_turned() {
        let c = square([0., 0., 0.], 1.0);
        let up = [0., 0., 1.];
        let moved = points(&placed(&c, [0., 0., 0.], [5., 5., 10.], up, 0.0).unwrap());
        assert!(near(moved[0], [4., 4., 10.]), "{moved:?}");
        // Turned 90 degrees: (-1,-1) goes to (1,-1) about the target.
        let turned = points(&placed(&c, [0., 0., 0.], [5., 5., 10.], up, 90.0).unwrap());
        assert!(near(turned[0], [6., 4., 10.]), "{turned:?}");
        // Onto a side face facing +X: every point in the plane x = 10.
        let side = points(&placed(&c, [0., 0., 3.], [10., 5., 5.], [1., 0., 0.], 0.0).unwrap());
        assert!(side.iter().all(|p| (p[0] - 10.0).abs() < 1e-12), "{side:?}");
        let centre = side[..4]
            .iter()
            .fold([0.0; 3], |a, p| [0, 1, 2].map(|i| a[i] + p[i] / 4.0));
        assert!(
            near(centre, [10., 5., 5.]),
            "the base point went into the plane: {centre:?}"
        );
    }

    #[test]
    fn options_and_open_curves_are_refused_by_name() {
        let mut s = Sticky::default();
        assert_eq!(options(&s), "Depth=1  Through=No  RotationAngle=0");
        assert_eq!(option("Depth=2.5", &mut s), Ok(true));
        assert_eq!(option("Through", &mut s), Ok(true));
        assert_eq!(option("RotationAngle=-30", &mut s), Ok(true));
        assert_eq!(options(&s), "Depth=2.5  Through=Yes  RotationAngle=-30");
        assert!(option("Depth=0", &mut s).unwrap_err().contains("above 0"));
        assert!(option("IP", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert_eq!(option("5,5,10", &mut s), Ok(false));
        let open = crate::geom::polyline(&[[0., 0., 0.], [1., 0., 0.], [1., 1., 0.]]);
        let e = placed(&open, [0.; 3], [0.; 3], [0., 0., 1.], 0.0).unwrap_err();
        assert!(e.contains("not a closed planar curve"), "{e}");
    }

    #[cfg(feature = "exact")]
    mod exact_tests {
        use super::super::super::tests::{app, solid, typed};
        use super::*;
        use std::f64::consts::PI;

        fn last(a: &App) -> String {
            a.hud.cmd.transcript().last().cloned().unwrap_or_default()
        }
        fn heard(a: &App, s: &str) -> bool {
            a.hud.cmd.transcript().iter().any(|l| l.contains(s))
        }
        fn undo_count(a: &App) -> usize {
            a.history.authority.as_ref().unwrap().doc.undo_count()
        }
        fn facts(a: &App) -> crate::exact::Inspection {
            let s = a
                .scene
                .doc
                .objects
                .iter()
                .find_map(|o| match &o.geometry {
                    Geometry::Solid(s) => Some(s),
                    _ => None,
                })
                .unwrap();
            crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
        }
        fn circle(c: P3, r: f64) -> NurbsCurve {
            let w = std::f64::consts::FRAC_1_SQRT_2;
            let pts = [
                (1.0, 0.0, 1.0),
                (1.0, 1.0, w),
                (0.0, 1.0, 1.0),
                (-1.0, 1.0, w),
                (-1.0, 0.0, 1.0),
                (-1.0, -1.0, w),
                (0.0, -1.0, 1.0),
                (1.0, -1.0, w),
                (1.0, 0.0, 1.0),
            ];
            let mut cvs = Vec::new();
            for (x, y, wt) in pts {
                cvs.extend_from_slice(&[(c[0] + r * x) * wt, (c[1] + r * y) * wt, c[2] * wt, wt]);
            }
            NurbsCurve {
                order: 3,
                knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                cvs,
                rational: true,
            }
        }
        const CYLINDER: &str = r#"{"kind":"cylinder","radius":2,"height":4}"#;
        fn setup(c: NurbsCurve) -> (App, String, String) {
            let mut a = app();
            a.ensure_authority().unwrap();
            let b = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#);
            let k = a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
            a.scene.rebuild();
            (a, b, k)
        }

        /// Acceptance: a circle drawn away from the box, placed through its top: 7 faces
        /// {PLANE:6, CYLINDER:1}, airtight, the volume less pi r^2 h exactly; ONE Undo step.
        #[test]
        fn a_circle_through_a_box_is_one_cylinder_face() {
            let (mut a, b, c) = setup(circle([30., 0., 0.], 1.0));
            let before = undo_count(&a);
            typed(
                &mut a,
                &format!("PlaceHole\n{c}\n30,0,0\n{b} 5,5,10\nThrough=Yes\n5,5,10\n\n"),
            );
            assert_eq!(last(&a), "PlaceHole: 1 hole cut");
            let f = facts(&a);
            assert_eq!((f.valid, f.airtight), (1, 1));
            assert_eq!(f.face_count, 7);
            assert_eq!(f.kinds[..2], [6, 1], "{:?}", f.kinds);
            let want = 1000.0 - PI * 10.0;
            assert!(
                (f.volume - want).abs() <= 1e-9 * want,
                "{} {want}",
                f.volume
            );
            assert_eq!(undo_count(&a), before + 1);
            typed(&mut a, "Undo\n");
            assert_eq!(facts(&a).face_count, 6);
        }

        /// A square 2 x 2 placed 3 deep into the side x = 10, turned 45 degrees: a blind
        /// pocket of 2 x 2 x 3 = 12 taken out, planar faces only.
        #[test]
        fn a_turned_square_pocket_in_a_side_face_has_the_exact_volume() {
            let (mut a, b, c) = setup(square([0., 0., 20.], 1.0));
            typed(
                &mut a,
                &format!(
                    "PlaceHole\n{c}\n0,0,20\n{b} 10,5,5\nDepth=3\nThrough=No\n\
                     RotationAngle=45\n10,5,5\n\n"
                ),
            );
            assert_eq!(last(&a), "PlaceHole: 1 hole cut");
            let f = facts(&a);
            assert_eq!((f.valid, f.airtight), (1, 1));
            assert_eq!(f.kinds[1..].iter().sum::<u64>(), 0, "{:?}", f.kinds);
            assert!((f.volume - 988.0).abs() < 1e-9, "{}", f.volume);
            assert_eq!(f.face_count, 6 + 5);
        }

        /// A curved face, an open curve and a point off the face are refused by name;
        /// Enter with no point cancels; nothing changes.
        #[test]
        fn what_cannot_be_placed_is_refused_and_changes_nothing() {
            let (mut a, b, c) = setup(circle([30., 0., 0.], 1.0));
            let open = crate::geom::polyline(&[[0., 0., 20.], [1., 0., 20.], [1., 1., 20.]]);
            let o = a
                .history
                .add(&mut a.scene.doc, Geometry::Curve(open))
                .unwrap();
            let cyl = solid(&mut a, CYLINDER);
            a.scene.rebuild();
            let before = undo_count(&a);
            typed(&mut a, &format!("PlaceHole\n{o}\n"));
            assert!(
                heard(&a, "select a closed planar curve"),
                "{:?}",
                a.hud.cmd.transcript()
            );
            typed(&mut a, &format!("PlaceHole\n{c}\n30,0,0\n{cyl} 2,0,2\n"));
            assert!(heard(&a, "not planar"), "{:?}", a.hud.cmd.transcript());
            typed(&mut a, &format!("{b} 5,5,10\n50,50,10\n"));
            assert!(heard(&a, "not on the face"), "{:?}", a.hud.cmd.transcript());
            typed(&mut a, "\n");
            assert_eq!(last(&a), "PlaceHole cancelled");
            assert_eq!(undo_count(&a), before);
        }
    }
}
