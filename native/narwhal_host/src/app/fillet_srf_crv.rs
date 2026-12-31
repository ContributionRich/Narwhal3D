// SPDX-License-Identifier: GPL-3.0-or-later
//! FilletSrfCrv (#1695): the fillet between a surface and a curve, by a ball of the given
//! radius that touches the surface while it rests on the curve. `step_cmds` asks for the
//! surface and the curve; the ball at one point of the curve and the surface of its arcs are
//! `narwhal_pure_core::fillet_to_rail`, the face and the trim those of `fillet_to_rail`.
//!
//! The fillet is tangent to the surface and ends in the curve. A plane and a parallel line
//! give one exact CYLINDER; other pairs ONE surface fitted along the curve and named
//! approximate with its measured deviation.
//!
//! The ball fits on either side of the curve. The contact nearer to the pick on the surface
//! counts, where the curve is nearest to that pick (OURS): the surface is picked on the side to keep, as for FilletSrf. A name typed
//! without a point takes the side that reaches the surface, or the left one of the curve's
//! direction seen from the ball's far side.
//!
//! Trim=Yes (the start value, as FilletSrf's) cuts the surface at the contact and drops the
//! part under the fillet; a contact that does not divide the surface is refused by name. The
//! curve stays as it is. Curves with corners and polysurfaces are refused by name.
use super::boolean_bg::{Build, Built};
use super::fillet_to_rail::{cutters, dot, face, fit_tolerance, len, sub, trimmed, unit};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::exact::Source;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::fillet_to_rail::{self as rail, Arc, Refusal};
use narwhal_pure_core::nearest::{search, Nurbs};

pub(super) const CMD: &str = "FilletSrfCrv";

/// The options between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub radius: f64,
    pub trim: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            radius: 1.0,
            trim: true,
        }
    }
}

/// `Radius=<number>`, or `Trim` alone (it changes) or `Trim=Yes|No`: whether `word` was one.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    if key.eq_ignore_ascii_case("Radius") {
        let r = value.and_then(|v| v.parse::<f64>().ok());
        s.radius = r
            .filter(|r| r.is_finite() && *r > 0.0)
            .ok_or(format!("{CMD}: Radius must be a positive number"))?;
    } else if key.eq_ignore_ascii_case("Trim") {
        s.trim = match value {
            None => !s.trim,
            Some(v) if v.eq_ignore_ascii_case("Yes") => true,
            Some(v) if v.eq_ignore_ascii_case("No") => false,
            Some(_) => return Err(format!("{CMD}: Trim is Yes or No")),
        };
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn options(s: &Sticky) -> String {
    let trim = if s.trim { "Yes" } else { "No" };
    format!("( Radius={}  Trim={trim} )", py_format_g(s.radius))
}

fn why(e: Refusal, radius: f64) -> String {
    let r = py_format_g(radius);
    match e {
        Refusal::Unreachable => {
            format!("a ball of radius {r} on the curve does not touch the surface everywhere")
        }
        Refusal::Degenerate => format!(
            "with radius {r} the surface and the curve make no fillet (the curve touches the \
             surface or is twice the radius away)"
        ),
        Refusal::TooFine => "the fillet would need too many control points".into(),
        Refusal::Invalid => "the surface or the curve could not be measured".into(),
    }
}

/// The side whose contact is nearer to `pick`, or the only one, else the first.
fn choose(arcs: [Result<Arc, Refusal>; 2], pick: Option<P3>) -> Result<(f64, Arc), Refusal> {
    match arcs {
        [Ok(a), Ok(b)] => {
            let off = |x: &Arc| pick.map_or(0.0, |p| len(sub(x.points[0], p)));
            Ok(if off(&a) <= off(&b) {
                (1.0, a)
            } else {
                (-1.0, b)
            })
        }
        [Ok(a), Err(_)] => Ok((1.0, a)),
        [Err(_), Ok(b)] => Ok((-1.0, b)),
        [Err(e), Err(_)] => Err(e),
    }
}

/// Has the curve a corner at one of `breaks`, its closing point left out?
fn corner(n: &Nurbs<'_>, breaks: &[f64]) -> bool {
    breaks.windows(3).any(|w| {
        let step = 1e-9 * (w[1] - w[0]).min(w[2] - w[1]);
        let t = |t: f64| unit(n.point_and_tangent(t)[1]);
        match (t(w[1] - step), t(w[1] + step)) {
            (Some(a), Some(b)) => dot(a, b) < 1.0 - 1e-8,
            _ => true,
        }
    })
}

/// The whole build (on a worker in a live session); refusals leave everything as it is.
fn built(
    (name, source): (String, Source),
    c: &NurbsCurve,
    pick: Option<P3>,
    s: Sticky,
    document: f64,
    color: [u8; 4],
) -> Result<Built, String> {
    let fail = |e: String| format!("{e}. Nothing was changed.");
    let bytes = crate::exact::brep_bytes(&source).map_err(fail)?;
    if crate::exact::inspect_brep(&bytes).map_err(fail)?.face_count != 1 {
        return Err(fail(
            "the surface has more than one face (polysurfaces are not implemented yet)".into(),
        ));
    }
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
        .ok_or_else(|| fail("the curve has invalid data".into()))?;
    let (t0, t1) = n.domain();
    let inside = |t: &f64| (t0..=t1).contains(t);
    let mut breaks: Vec<f64> = c.knots.iter().copied().filter(inside).collect();
    breaks.dedup();
    if corner(&n, &breaks) {
        return Err(fail(
            "the curve has a corner; a fillet around corners is not implemented yet".into(),
        ));
    }
    let mut nearest = |q: P3| {
        let [foot, _, _, n] = crate::exact::nearest_face_frame(&bytes, q).ok()??;
        Some((foot, unit(n)?))
    };
    let mut at = |t: f64, side: f64| {
        let [p, d] = n.point_and_tangent(t);
        let d = unit(d).ok_or(Refusal::Invalid)?;
        rail::arc_to_curve(p, d, s.radius, side, &mut nearest)
    };
    let say = |e: Refusal| fail(why(e, s.radius));
    let (a, b) = (n.point(t0), n.point(t1));
    let closed = len(sub(a, b)) <= 1e-9 * len(a).max(1.0);
    // The side is told where the curve is nearest to the pick: on a ring the contact across
    // the ring would be the nearer one.
    let near = match pick {
        Some(p) => search(&n, p, closed).t,
        None => 0.5 * (t0 + t1),
    };
    let (side, there) = choose([at(near, 1.0), at(near, -1.0)], pick).map_err(say)?;
    let made =
        rail::surface(&breaks, fit_tolerance(document), &mut |t| at(t, side)).map_err(say)?;
    let mut objects = Vec::new();
    if s.trim {
        let tools = cutters(&made, 0, closed, 0.1 * s.radius, 10.0 * document);
        // Under the fillet: from the contact towards the curve, along the surface.
        let p = there.points[0];
        let to = sub(there.points[1], p);
        let drop = std::array::from_fn(|i| p[i] + 0.05 * to[i]);
        let left = trimmed(&bytes, tools, drop, "picked").map_err(fail)?;
        objects.push(Geometry::Solid(Source::Master(left)));
    }
    let f = face(made.degree, &made.knots, &made.rows);
    objects.push(super::exact_solid(CMD, f)?);
    let trim = if s.trim { ", the surface trimmed" } else { "" };
    let fit = match made.degree {
        1 => String::new(),
        _ => format!(" ({})", super::curves1::approx_deviation(made.deviation)),
    };
    Ok(Built {
        made: objects,
        remove: if s.trim { vec![name] } else { Vec::new() },
        color,
        extra: None,
        suffix: Some(format!("{CMD}: 1 fillet surface created{trim}{fit}")),
    })
}

impl App {
    /// The surface and the curve are picked: the fillet as ONE Undo step, at once or on a
    /// worker in a live session.
    pub(super) fn fillet_srf_crv_run(
        &mut self,
        surface: String,
        c: NurbsCurve,
        pick: Option<P3>,
        s: Sticky,
    ) -> Changed {
        let side = match self.fillet_rail_side(&surface) {
            Ok(side) => side,
            Err(e) => return self.shapec_hole_end(format!("{CMD}: {e}")),
        };
        let mut objects = self.scene.doc.objects.iter();
        let o = objects.find(|o| o.id_string() == surface);
        let color = o.map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        // What is left of the surface stays on its layer; the fillet comes on the current one.
        let layer = o.and_then(|o| self.layer_id_of(hd::Id(o.id)));
        self.step_layers(if s.trim { vec![layer] } else { Vec::new() });
        let document = self.model_tolerance();
        let build: Build =
            Box::new(move || built((surface, side.source), &c, pick, s, document, color));
        self.shapec_spawn_or_publish(CMD, build)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_options_are_read_and_shown() {
        let mut s = Sticky::default();
        assert_eq!(options(&s), "( Radius=1  Trim=Yes )");
        assert_eq!(option("radius=2.5", &mut s), Ok(true));
        assert_eq!(option("Trim", &mut s), Ok(true));
        assert_eq!(options(&s), "( Radius=2.5  Trim=No )");
        assert_eq!(option("Trim=Yes", &mut s), Ok(true));
        assert_eq!(option("Curve1", &mut s), Ok(false));
        for bad in ["Radius", "Radius=0", "Radius=-1", "Radius=x", "Trim=maybe"] {
            assert!(option(bad, &mut s).is_err(), "{bad}");
        }
        assert_eq!(options(&s), "( Radius=2.5  Trim=Yes )");
    }

    #[test]
    fn a_corner_is_found_and_a_smooth_knot_is_none() {
        let find = |order: usize, knots: &[f64], p: &[P3]| {
            let cvs: Vec<f64> = p.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
            let n = Nurbs::new(order, knots, &cvs, false).unwrap();
            let mut breaks = knots.to_vec();
            breaks.dedup();
            corner(&n, &breaks)
        };
        let p = [[0., 0., 0.], [2., 0., 0.], [2., 3., 0.]];
        assert!(find(2, &[0., 1., 2.], &p));
        assert!(!find(2, &[0., 1., 2.], &[p[0], p[1], [5., 0., 0.]]));
        assert!(!find(
            3,
            &[0., 0., 1., 2., 2.],
            &[p[0], p[1], p[2], [0., 9., 0.]]
        ));
    }
}

#[cfg(all(test, feature = "exact"))]
mod app_tests {
    use super::super::fillet_to_rail::app_tests::{
        area, count, drawn, edges, kinds, said, setup, tangent, undos,
    };
    use super::super::tests::typed;
    use super::*;

    const FLOOR: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-10,0,0],[10,0,0],[10,10,0],[-10,10,0],[-10,0,0]]}]]}"#;

    /// The floor from x -10 to 10 and the line x = 0 at height 1, and its name.
    fn line() -> (App, String, String) {
        let (mut a, [floor, _]) = setup(FLOOR, FLOOR);
        let line = drawn(&mut a, "Line\n0,0,1\n0,10,1\n");
        (a, floor, line)
    }

    /// Acceptance: a plane and a parallel line at height 1 with radius 2: ONE CYLINDER of
    /// radius 2 that touches both, the plane cut at the contact, one Undo step.
    #[test]
    fn a_plane_and_a_parallel_line_give_an_exact_cylinder() {
        for side in [1.0, -1.0] {
            let (mut a, floor, line) = line();
            let n = undos(&a);
            let pick = 8.0 * side;
            typed(
                &mut a,
                &format!("{CMD}\nRadius=2\n{floor} {pick},5,0\n{line}\n"),
            );
            let done = "FilletSrfCrv: 1 fillet surface created, the surface trimmed";
            assert!(said(&a, done), "{:?}", a.hud.cmd.transcript());
            assert!(!said(&a, "approximate"));
            assert_eq!((undos(&a), count(&a)), (n + 1, 4));
            let g: Vec<Geometry> = (a.scene.doc.objects.iter())
                .map(|o| o.geometry.clone())
                .collect();
            let k = kinds(&g[3]);
            assert_eq!((k[1], k.iter().sum::<u64>()), (1, 1), "{k:?}");
            // 60 degrees of the circle, 10 long.
            assert!((area(&g[3]) - 20.0 * std::f64::consts::PI / 3.0).abs() < 1e-6);
            let x = 3f64.sqrt();
            tangent(&g[3], &g[2], [x * side, 5., 0.], 1e-7);
            let Geometry::Solid(s) = &g[3] else { panic!() };
            let r = crate::exact::nearest_face_radius(s, [0.5 * side, 5., 0.5]);
            assert!((r.unwrap().unwrap().radius.unwrap() - 2.0).abs() < 1e-9);
            let b = crate::exact::brep_bytes(s).unwrap();
            for y in [0.0, 4.0, 10.0] {
                let [foot, ..] = crate::exact::nearest_face_frame(&b, [0., y, 1.])
                    .unwrap()
                    .unwrap();
                assert!(len(sub(foot, [0., y, 1.])) < 1e-9);
            }
            // The picked side stays.
            assert!(
                (area(&g[2]) - 10.0 * (10.0 - x)).abs() < 1e-6,
                "{}",
                area(&g[2])
            );
            typed(&mut a, "Undo\n");
            assert_eq!((undos(&a), count(&a)), (n, 3));
            assert!((area(&a.scene.doc.objects[0].geometry) - 200.0).abs() < 1e-6);
        }
    }

    #[test]
    fn trim_no_keeps_the_surface_and_the_radius_stays_for_the_next_run() {
        let (mut a, floor, line) = line();
        typed(
            &mut a,
            &format!("{CMD}\nRadius=2\nTrim=No\n{floor} 8,5,0\n{line}\n"),
        );
        assert_eq!(count(&a), 4, "{:?}", a.hud.cmd.transcript());
        assert!((area(&a.scene.doc.objects[0].geometry) - 200.0).abs() < 1e-6);
        typed(&mut a, &format!("{CMD}\n{floor} -8,5,0\n{line}\n"));
        assert_eq!(count(&a), 5);
        let g = |k: usize| area(&a.scene.doc.objects[k].geometry);
        assert!((g(3) - g(4)).abs() < 1e-6);
    }

    /// Acceptance: what cannot be done is refused by name; nothing changes, no Undo step.
    #[test]
    fn what_is_not_supported_is_refused_by_name() {
        let (mut a, floor, line) = line();
        let high = drawn(&mut a, "Line\n0,0,7\n0,10,7\n");
        let short = drawn(&mut a, "Line\n0,2,1\n0,8,1\n");
        let bent = drawn(&mut a, "Polyline\n0,0,1\n0,5,1\n3,10,1\n\n");
        let before = (undos(&a), count(&a));
        for (surface, curve, why) in [
            (
                &floor,
                &high,
                "a ball of radius 2 on the curve does not touch the surface",
            ),
            (
                &floor,
                &short,
                "does not divide the picked surface in two; use Trim=No",
            ),
            (
                &floor,
                &bent,
                "a fillet around corners is not implemented yet",
            ),
            (&line, &line, "is not an exact surface"),
            (&floor, &floor, "is not a curve"),
        ] {
            typed(&mut a, &format!("{CMD}\nRadius=2\n{surface}\n{curve}\n"));
            assert!(said(&a, why), "{why}: {:?}", a.hud.cmd.transcript());
            a.key(crate::app::Key::Esc, 0, "");
            assert_eq!((undos(&a), count(&a)), before, "{why}");
        }
    }

    /// A circle above the floor: the ring of a torus, closed, within the tolerance it reports.
    #[test]
    fn a_circle_above_a_plane_is_fitted() {
        let wide = FLOOR.replace(",0,0]", ",-10,0]");
        let (mut a, [floor, _]) = setup(&wide, FLOOR);
        let ring = drawn(&mut a, "Circle\n0,0,1\n3\n");
        typed(&mut a, &format!("{CMD}\nRadius=2\n{floor} 8,0,0\n{ring}\n"));
        let done = "the surface trimmed (approximate: largest deviation";
        assert!(said(&a, done), "{:?}", a.hud.cmd.transcript());
        let g: Vec<&Geometry> = a
            .scene
            .doc
            .objects
            .iter()
            .rev()
            .map(|o| &o.geometry)
            .collect();
        let pi = std::f64::consts::PI;
        let x = 3.0 + 3f64.sqrt();
        assert!(
            (area(g[1]) - (400.0 - pi * x * x)).abs() < 1e-2,
            "{}",
            area(g[1])
        );
        // Pappus: the arc of 60 degrees from straight down inwards about the centre at x.
        let want = 2.0 * pi * (2.0 * pi / 3.0 * x - 4.0 * (1.0 - 0.5));
        assert!((area(g[0]) - want).abs() < 1e-2, "{} {want}", area(g[0]));
        assert_eq!(edges(g[0]), 3, "two rings and one seam");
        // No slit where the ring closes: the floor's four sides and the ring.
        assert_eq!(edges(g[1]), 5);
        for angle in [0.3f64, 2.0, 4.4] {
            let (s, c) = angle.sin_cos();
            tangent(g[0], g[1], [x * c, x * s, 0.0], 1e-3);
        }
    }
}
