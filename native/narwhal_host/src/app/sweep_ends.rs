// SPDX-License-Identifier: GPL-3.0-or-later
//! Point and ClosedSweep of Sweep1, and Point of Sweep2 (#55).
//!
//! * Sweep1 `Point`: the `sweep1` recipe with `start_point` or `end_point`. On a straight
//!   rail it is the exact cone over the section; otherwise OCCT sweeps the section to the
//!   point, as it sweeps one section without a point.
//! * Sweep1 `ClosedSweep`: the `sweep1_closed_approx` recipe, through the sections and within
//!   its tolerance of the sweep between them.
//! * Sweep2 `Point`: the rails meet in the point. Two straight rails give the exact cone;
//!   otherwise the surface is a smooth loft, as Sweep2 without a point, with sections close
//!   enough together that both rails are on it within the document's tolerance.
//!
//! OURS: the point is the rail's end, and the section stands at the other; ClosedSweep puts a
//! section where the rail is nearest to its middle, turns it to run as the first one does,
//! and moves a closed section's seam next to the first one's.
use super::effects_surfaces::typed_profile;
use super::effects_sweeps::{curve, ends, is_closed, is_linear, nurbs, Picked};
use super::nurbs_profile;
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::surface_cmds as sc;
use narwhal_pure_core::closed_sweep::turned;
use narwhal_pure_core::crv_seam::move_seam;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest;
use narwhal_pure_core::sweep_frames::{compute_sweep2_to_point, default_stations, freeform_frames};
use serde_json::{json, Value};

type P3 = [f64; 3];

/// The control points a closed sweep keeps to.
const CLOSED_TOLERANCE: f64 = 1e-6;
// The prompt takes as many sections as the surface can go through.
const _: () = assert!(sc::CLOSED_SWEEP_SECTIONS == narwhal_pure_core::closed_sweep::MAX_SECTIONS);
/// Most sections of a loft that Sweep2 Point builds.
const MOST_STATIONS: usize = 200;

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
fn dist(a: P3, b: P3) -> f64 {
    dot(sub(a, b), sub(a, b)).sqrt()
}
fn samples(c: &NurbsCurve) -> Vec<P3> {
    crate::tess::sample_curve(c, 0.0)
}
fn plane(c: &NurbsCurve) -> Option<P3> {
    narwhal_pure_core::extrude_plan::curve_plane_normal(&samples(c))
}

/// Sweep1 with Point or ClosedSweep.
pub(super) fn sweep1(
    doc: &Document,
    r: &sc::SurfaceRequest,
    picked: &Picked,
    tolerance: f64,
) -> Result<Geometry, String> {
    let build = || {
        let rail = curve(doc, &r.names[0], picked)?;
        let sections = r
            .sections
            .iter()
            .map(|n| curve(doc, n, picked))
            .collect::<Result<Vec<_>, _>>()?;
        match (r.point, sections.as_slice()) {
            (Some(p), [section]) => to_point(&rail, section, p, tolerance),
            (Some(_), _) => Err("Point takes one cross-section".into()),
            (None, _) => closed(&rail, sections, tolerance),
        }
    };
    build().map_err(|e| format!("Sweep1: {e}. Nothing was created."))
}

/// Does the section stand at `end`, and not along `way`, the rail's direction there?
fn stands_at(section: &NurbsCurve, end: P3, way: P3, tolerance: f64) -> Result<(), String> {
    let p = samples(section);
    let Some(n) = plane(section) else {
        // A straight section, or one that is not flat, has to meet the rail.
        let gap = nearest::search(&nurbs(section)?, end, false).distance;
        return if gap <= tolerance {
            Ok(())
        } else {
            Err("the cross-section does not stand at the other end of the rail".into())
        };
    };
    if dot(sub(end, p[0]), n).abs() > tolerance {
        return Err("the cross-section does not stand at the other end of the rail".into());
    }
    if dot(way, n).abs() <= 1e-6 * dot(way, way).sqrt() {
        return Err("the cross-section lies flat along the rail".into());
    }
    Ok(())
}

fn to_point(
    rail: &NurbsCurve,
    section: &NurbsCurve,
    point: P3,
    tolerance: f64,
) -> Result<Geometry, String> {
    if is_closed(rail) {
        return Err("a closed rail has no end to sweep to; Point needs an open rail".into());
    }
    let (start, end) = ends(rail);
    let p = samples(rail);
    let n = p.len();
    let (key, tip, other, way) = if dist(point, end) <= tolerance {
        ("end_point", end, start, sub(p[1], p[0]))
    } else if dist(point, start) <= tolerance {
        ("start_point", start, end, sub(p[n - 2], p[n - 1]))
    } else {
        return Err("the point must be an end of the rail".into());
    };
    stands_at(section, other, way, tolerance)?;
    let mut recipe = json!({"kind": "sweep1", "rail": typed_profile(rail),
        "section": typed_profile(section)});
    recipe[key] = json!(tip);
    super::exact_solid("Sweep1", recipe)
}

/// The centre and the normal of a circle, or `None`.
fn circle(c: &NurbsCurve) -> Option<[P3; 2]> {
    let typed = typed_profile(c);
    let point = |key: &str| serde_json::from_value::<P3>(typed[key].clone()).ok();
    (typed["ctype"] == "circle").then_some(())?;
    Some([point("center")?, point("normal")?])
}

/// The middle of a curve: a circle's centre, or the centre of mass of the drawn line.
fn middle(c: &NurbsCurve) -> P3 {
    if let Some([center, _]) = circle(c) {
        return center;
    }
    let p = samples(c);
    let (mut sum, mut total) = ([0.0; 3], 0.0);
    for w in p.windows(2) {
        let l = dist(w[0], w[1]);
        total += l;
        sum = [0, 1, 2].map(|k| sum[k] + l * (w[0][k] + w[1][k]) / 2.0);
    }
    if total > 0.0 {
        sum.map(|v| v / total)
    } else {
        p[0]
    }
}

/// How a section looks from its place on the rail: the way it runs and where it starts.
struct Look {
    /// Closed: the area it goes round (with a sign). Open: the way from start to end.
    run: P3,
    start: P3,
}

fn look(c: &NurbsCurve, f: &narwhal_pure_core::sweep_frames::Frame) -> Look {
    let local = |d: P3| [dot(d, f.x), dot(d, f.y), dot(d, f.z)];
    let (p, m) = (samples(c), middle(c));
    let run = if is_closed(c) {
        p.windows(2).fold([0.0; 3], |a, w| {
            let n = cross(sub(w[0], m), sub(w[1], m));
            [a[0] + n[0], a[1] + n[1], a[2] + n[2]]
        })
    } else {
        sub(p[p.len() - 1], p[0])
    };
    Look {
        run: local(run),
        start: local(sub(p[0], m)),
    }
}

fn closed(
    rail: &NurbsCurve,
    sections: Vec<NurbsCurve>,
    tolerance: f64,
) -> Result<Geometry, String> {
    if !is_closed(rail) {
        return Err("ClosedSweep needs a closed rail".into());
    }
    if sections
        .iter()
        .any(|c| is_closed(c) != is_closed(&sections[0]))
    {
        return Err("the cross-sections must be all open or all closed".into());
    }
    let curve = nurbs(rail)?;
    let (t0, t1) = curve.domain();
    let mut placed: Vec<(f64, NurbsCurve)> = sections
        .into_iter()
        .map(|c| {
            let t = nearest::search(&curve, middle(&c), true).t;
            // The end of the rail is its start.
            (if t1 - t <= 1e-9 * (t1 - t0) { t0 } else { t }, c)
        })
        .collect();
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    // One frame for each section, carried along the rail with as little turn as it can.
    let mut params = vec![placed[0].0];
    let mut at = vec![0];
    for w in placed.windows(2) {
        params.extend((1..=32).map(|k| w[0].0 + (w[1].0 - w[0].0) * f64::from(k) / 32.0));
        at.push(params.len() - 1);
    }
    let frames = freeform_frames(&curve, &params).map_err(|_| "the rail has no direction")?;
    let first = look(&placed[0].1, &frames[0]);
    for (i, (_, c)) in placed.iter_mut().enumerate().skip(1) {
        let f = &frames[at[i]];
        if dot(look(c, f).run, first.run) < 0.0 {
            *c = crate::authority::reversed(c);
        }
        if is_closed(c) {
            *c = seam_toward(
                c,
                [0, 1, 2].map(|k| {
                    first.start[0] * f.x[k] + first.start[1] * f.y[k] + first.start[2] * f.z[k]
                }),
            );
        }
    }
    let (parameters, sections): (Vec<f64>, Vec<Value>) =
        placed.iter().map(|(t, c)| (*t, nurbs_profile(c))).unzip();
    super::exact_solid(
        "Sweep1",
        json!({"kind": "sweep1_closed_approx", "version": 1, "rail": nurbs_profile(rail),
            "sections": sections, "parameters": parameters,
            "tolerance": CLOSED_TOLERANCE.min(tolerance)}),
    )
}

/// A closed section that starts in the direction `to` from its middle: a circle exactly,
/// any other at the one of its corners or joints that is nearest to it.
fn seam_toward(c: &NurbsCurve, to: P3) -> NurbsCurve {
    if let Some([center, normal]) = circle(c) {
        let from = sub(ends(c).0, center);
        let flat = sub(to, normal.map(|v| v * dot(to, normal)));
        let angle = dot(cross(from, flat), normal).datan2(dot(from, flat));
        let mut out = c.clone();
        for h in out.cvs.chunks_exact_mut(4) {
            let w = h[3];
            let p = turned([h[0] / w, h[1] / w, h[2] / w], center, normal, angle);
            h[..3].copy_from_slice(&p.map(|v| v * w));
        }
        return out;
    }
    let m = middle(c);
    let size = |a: P3| dot(a, a).sqrt().max(f64::MIN_POSITIVE);
    let toward = |p: P3| dot(sub(p, m), to) / (size(sub(p, m)) * size(to));
    let degree = c.order - 1;
    // Only where the curve is made of two parts: its control points stay as they are.
    let joints = c.knots.windows(degree).filter(|w| w[0] == w[degree - 1]);
    let Ok(curve) = nurbs(c) else {
        return c.clone();
    };
    let best = joints
        .map(|w| w[0])
        .max_by(|a, b| toward(curve.point(*a)).total_cmp(&toward(curve.point(*b))));
    match best.map(|t| move_seam(c.order, c.rational, &c.knots, &c.cvs, t)) {
        Some(Ok(Some((knots, cvs)))) => NurbsCurve {
            knots,
            cvs,
            ..c.clone()
        },
        _ => c.clone(),
    }
}

pub(super) fn sweep2_to_point(
    rails: &[NurbsCurve],
    section: &NurbsCurve,
    point: P3,
    maintain_height: bool,
    tolerance: f64,
) -> Result<Geometry, String> {
    if maintain_height {
        return Err(
            "a sweep that keeps its height cannot end in a point; use MaintainHeight=No \
                    with Point"
                .into(),
        );
    }
    if rails.iter().any(is_closed) {
        return Err("a closed rail has no end to sweep to; Point needs open rails".into());
    }
    let mut run = Vec::new();
    for rail in rails {
        let (start, end) = ends(rail);
        run.push(if dist(point, end) <= tolerance {
            rail.clone()
        } else if dist(point, start) <= tolerance {
            crate::authority::reversed(rail)
        } else {
            return Err("both rails must end at the point".into());
        });
    }
    let (a, b) = (&run[0], &run[1]);
    let (na, nb) = (nurbs(a)?, nurbs(b)?);
    let straight = is_linear(a) && is_linear(b);
    let tip = ends(a).1;
    let (p0, p1) = ends(section);
    let mut stations = default_stations(&na, is_linear(a))
        .max(default_stations(&nb, is_linear(b)))
        .max(if straight { 2 } else { 5 });
    loop {
        let res = compute_sweep2_to_point(
            [(&na, is_linear(a)), (&nb, is_linear(b))],
            [p0, p1],
            stations,
            crate::commands::DOCUMENT_TOLERANCE,
        )
        .map_err(super::effects_sweeps::frames_error)?;
        let curves: Vec<Value> = res
            .frames
            .iter()
            .zip(&res.scales)
            .map(|(f, s)| {
                super::effects_sweeps::place_section(section, &res.base_frame, f, p0, *s, false)
            })
            .map(|c| nurbs_profile(&c))
            .collect();
        let style = if straight { "Straight" } else { "Normal" };
        let recipe = json!({"kind": "loft", "curves": curves, "style": style, "closed": false,
            "start_point": null, "end_point": tip});
        let made = super::exact_solid("Sweep2", recipe.clone())?;
        if straight {
            return Ok(made);
        }
        let on_rails: Vec<P3> = [a, b].iter().flat_map(|c| samples(c)).collect();
        let bytes = crate::exact::replay(&recipe.to_string())?;
        let off = crate::ai::reads::distances(&bytes, &on_rails)
            .ok_or("the surface could not be measured")?
            .into_iter()
            .fold(0.0, f64::max);
        if off <= tolerance {
            return Ok(made);
        }
        stations = 2 * stations - 1;
        if stations > MOST_STATIONS {
            return Err(format!("the surface stays {off:.3e} off the rails"));
        }
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::*;
    use crate::app::tests::{app, last, typed};
    use crate::app::App;

    fn names(a: &App) -> Vec<String> {
        a.scene.doc.objects.iter().map(|o| o.id_string()).collect()
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undo_steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn recipe(a: &App) -> Value {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Solid(crate::exact::Source::Recipe(j)) => serde_json::from_str(j).unwrap(),
            other => panic!("{other:?} {}", said(a)),
        }
    }

    /// How far `points` are from the last object's exact surface.
    fn off(a: &App, points: &[P3]) -> f64 {
        let bytes = crate::exact::replay(&recipe(a).to_string()).unwrap();
        crate::ai::reads::distances(&bytes, points)
            .unwrap()
            .into_iter()
            .fold(0.0, f64::max)
    }

    /// Runs `script`, which makes one object in one Undo step.
    fn makes(a: &mut App, script: &str) {
        let (n, steps) = (a.scene.doc.objects.len(), undo_steps(a));
        a.scene.selected.clear();
        typed(a, script);
        assert!(last(a).starts_with("Created "), "{}", said(a));
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{}", said(a));
        assert_eq!(undo_steps(a), steps + 1);
    }

    /// Runs `script`, which says `why` last and changes nothing.
    fn refuses(a: &mut App, script: &str, why: &str) {
        let (n, steps) = (a.scene.doc.objects.len(), undo_steps(a));
        a.scene.selected.clear();
        typed(a, script);
        assert!(last(a).contains(why), "{why}: {}", said(a));
        typed(a, "\u{1b}");
        assert_eq!((a.scene.doc.objects.len(), undo_steps(a)), (n, steps));
    }

    /// A rail from the origin to (10, 0, 0) and a circle of radius 2 round its start.
    fn rod() -> (App, String, String) {
        let mut a = app();
        typed(
            &mut a,
            "Line\n0,0,0\n10,0,0\nCPlane World Right\nCircle\n0,0\n2\nCPlane World Top\n",
        );
        let n = names(&a);
        (a, n[0].clone(), n[1].clone())
    }

    fn cone() -> Vec<P3> {
        (0..=20)
            .map(|k| {
                let t = f64::from(k) / 20.0;
                let (s, c) = (f64::from(k) * 0.9).sin_cos();
                [10.0 * t, 2.0 * (1.0 - t) * c, 2.0 * (1.0 - t) * s]
            })
            .collect()
    }

    #[test]
    fn a_circle_swept_along_a_line_to_a_point_is_a_cone() {
        let (mut a, rail, circle) = rod();
        makes(
            &mut a,
            &format!("Sweep1\n{rail}\n{circle}\nPoint\n10,0,0\n"),
        );
        assert!(off(&a, &cone()) < 1e-9);
        let r = recipe(&a);
        assert_eq!(
            (&r["kind"], &r["end_point"]),
            (&json!("sweep1"), &json!([10.0, 0.0, 0.0]))
        );
        // It ends in the point itself: one face with the circle as its only border.
        let Geometry::Solid(src) = &a.scene.doc.objects.last().unwrap().geometry else {
            unreachable!()
        };
        let rims = crate::exact::edge_curves(src).unwrap();
        assert!(rims.iter().all(|c| {
            let p = samples(c);
            p.iter().all(|q| q[0].abs() < 1e-9) || dist(p[0], p[p.len() - 1]) > 9.0
        }));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    #[test]
    fn the_section_can_stand_at_either_end_of_the_rail() {
        let mut a = app();
        typed(
            &mut a,
            "Line\n10,0,0\n0,0,0\nCPlane World Right\nCircle\n0,0\n2\nCPlane World Top\n",
        );
        let n = names(&a);
        a.scene.selected.clear();
        makes(
            &mut a,
            &format!("Sweep1\n{}\n{}\nPoint\n10,0,0\n", n[0], n[1]),
        );
        assert!(off(&a, &cone()) < 1e-9);
        assert_eq!(recipe(&a)["start_point"], json!([10.0, 0.0, 0.0]));
    }

    #[test]
    fn along_an_arc_the_section_shrinks_evenly_to_the_point() {
        let mut a = app();
        typed(
            &mut a,
            "Arc\n0,0,0\n10,0,0\n0,10,0\nCPlane World Front\nCircle\n10,0\n1\nCPlane World Top\n",
        );
        let n = names(&a);
        makes(
            &mut a,
            &format!("Sweep1\n{}\n{}\nPoint\n0,10,0\n", n[0], n[1]),
        );
        let points: Vec<P3> = (0..=24)
            .map(|k| {
                let t = f64::from(k) / 24.0;
                let (sa, ca) = (t * std::f64::consts::FRAC_PI_2).sin_cos();
                let (s, c) = (f64::from(k) * 0.8).sin_cos();
                let r = 10.0 + (1.0 - t) * c;
                [r * ca, r * sa, (1.0 - t) * s]
            })
            .collect();
        assert!(off(&a, &points) < 1e-6);
    }

    #[test]
    fn a_point_that_cannot_be_reached_is_refused() {
        let (mut a, rail, circle) = rod();
        typed(
            &mut a,
            "Circle\n0,0,0\n9\nCPlane World Right\nCircle\n0,0,5\n2\nCPlane World Top\nCircle\n0,0,0\n3\n",
        );
        let n = names(&a);
        let (ring, middle, flat) = (&n[2], &n[3], &n[4]);
        let head = format!("Sweep1\n{rail}\n");
        refuses(
            &mut a,
            "Sweep1\nPoint\n",
            "select the cross-sections before choosing Point",
        );
        refuses(
            &mut a,
            &format!("{head}Point\n"),
            "Point takes one cross-section (0 selected)",
        );
        refuses(
            &mut a,
            &format!("{head}{circle}\n{middle}\nPoint\n"),
            "Point takes one cross-section (2 selected)",
        );
        refuses(
            &mut a,
            &format!("{head}{circle}\nPoint\n9,0,0\n"),
            "the point must be an end of the rail. Nothing was created.",
        );
        // The section is at the end that should be the point, or half way.
        for (section, at) in [(circle.as_str(), "0,0,0"), (middle.as_str(), "10,0,0")] {
            refuses(
                &mut a,
                &format!("{head}{section}\nPoint\n{at}\n"),
                "does not stand at the other end of the rail",
            );
        }
        refuses(
            &mut a,
            &format!("{head}{flat}\nPoint\n10,0,0\n"),
            "flat along the rail",
        );
        refuses(
            &mut a,
            &format!("Sweep1\n{ring}\n{circle}\nPoint\n9,0,0\n"),
            "a closed rail has no end to sweep to",
        );
    }

    /// A ring of radius 10 about the origin and circles of radius 1 at (10, 0, 0) and `r` at
    /// (-10, 0, 0), both drawn in the Front plane, so their seams are both toward +x.
    fn ring(r: f64) -> (App, Vec<String>) {
        let mut a = app();
        typed(
            &mut a,
            &format!(
                "Circle\n0,0,0\n10\nCPlane World Front\nCircle\n10,0\n1\nCircle\n-10,0\n{r}\nCPlane World Top\n"
            ),
        );
        let n = names(&a);
        (a, n)
    }

    /// Points of the ring tube whose radius goes from 1 to `r` and back as the periodic cubic.
    fn tube(r: f64) -> Vec<P3> {
        (0..48)
            .map(|k| {
                let angle = std::f64::consts::TAU * f64::from(k) / 48.0;
                let f = 1.0 - (angle / std::f64::consts::PI - 1.0).abs();
                let size = 1.0 + (r - 1.0) * f * f * (3.0 - 2.0 * f);
                let (s, c) = (f64::from(k) * 0.77).sin_cos();
                let out = 10.0 + size * c;
                [out * angle.cos(), out * angle.sin(), size * s]
            })
            .collect()
    }

    #[test]
    fn a_closed_sweep_goes_on_from_the_last_section_to_the_first() {
        // With seams that do not belong together the tube would be pinched in between.
        for r in [1.0, 2.5] {
            let (mut a, n) = ring(r);
            makes(
                &mut a,
                &format!("Sweep1\n{}\n{}\n{}\nClosedSweep\n\n", n[0], n[1], n[2]),
            );
            assert!(off(&a, &tube(r)) < 2e-6, "{r}");
            assert_eq!(recipe(&a)["kind"], "sweep1_closed_approx");
            // Picked the other way round it is the same surface.
            makes(
                &mut a,
                &format!("Sweep1\n{}\n{}\n{}\nClosedSweep\n\n", n[0], n[2], n[1]),
            );
            assert!(off(&a, &tube(r)) < 2e-6, "{r}");
        }
    }

    #[test]
    fn a_circle_may_start_anywhere() {
        let (mut a, n) = ring(2.5);
        let Geometry::Curve(c) = &mut a.scene.doc.objects[2].geometry else {
            unreachable!()
        };
        for h in c.cvs.chunks_exact_mut(4) {
            let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
            let p = turned(p, [-10.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.6);
            let w = h[3];
            h[..3].copy_from_slice(&p.map(|v| v * w));
        }
        makes(
            &mut a,
            &format!("Sweep1\n{}\n{}\n{}\nClosedSweep\n\n", n[0], n[1], n[2]),
        );
        assert!(off(&a, &tube(2.5)) < 2e-6);
    }

    #[test]
    fn a_section_that_runs_the_other_way_is_turned() {
        let (mut a, n) = ring(2.5);
        let Geometry::Curve(c) = &mut a.scene.doc.objects[2].geometry else {
            unreachable!()
        };
        *c = crate::authority::reversed(c);
        makes(
            &mut a,
            &format!("Sweep1\n{}\n{}\n{}\nClosedSweep\n\n", n[0], n[1], n[2]),
        );
        assert!(off(&a, &tube(2.5)) < 2e-6);
    }

    #[test]
    fn square_sections_keep_their_corners_together() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n10\nCPlane World Front\n");
        // The second starts at the corner that lies inside, the first at one outside.
        for p in [
            "11,1\n9,1\n9,-1\n11,-1\n11,1",
            "-9,1\n-11,1\n-11,-1\n-9,-1\n-9,1",
        ] {
            typed(&mut a, &format!("Polyline\n{p}\n"));
        }
        typed(&mut a, "CPlane World Top\n");
        let n = names(&a);
        assert_eq!(n.len(), 3, "{}", said(&a));
        makes(
            &mut a,
            &format!("Sweep1\n{}\n{}\n{}\nClosedSweep\n\n", n[0], n[1], n[2]),
        );
        let corners: Vec<P3> = (0..40)
            .flat_map(|k| {
                let (s, c) = (f64::from(k) * 0.157).sin_cos();
                [(11.0, 1.0), (9.0, -1.0), (10.3, 1.0), (11.0, 0.4)].map(|(r, z)| [r * c, r * s, z])
            })
            .collect();
        assert!(off(&a, &corners) < 2e-6);
    }

    #[test]
    fn a_closed_sweep_that_is_none_is_refused() {
        let (mut a, n) = ring(2.0);
        typed(&mut a, "Rectangle\n-10,-10\n10,10\n");
        let square = names(&a)[3].clone();
        let (rail, one, two) = (&n[0], &n[1], &n[2]);
        refuses(
            &mut a,
            "Sweep1\nClosedSweep\n",
            "select the cross-sections before choosing ClosedSweep",
        );
        refuses(
            &mut a,
            &format!("Sweep1\n{rail}\n{one}\nClosedSweep\n"),
            "ClosedSweep needs two or more cross-sections (1 selected)",
        );
        refuses(
            &mut a,
            &format!("Sweep1\n{rail}\n{one}\n{two}\nClosedSweep\nPoint\n"),
            "Point and ClosedSweep cannot be used together",
        );
        refuses(
            &mut a,
            &format!("Sweep1\n{square}\n{one}\n{two}\nClosedSweep\n\n"),
            "the rail has a corner",
        );
        typed(&mut a, "Line\n-10,0,0\n10,0,0\n");
        let line = names(&a)[4].clone();
        refuses(
            &mut a,
            &format!("Sweep1\n{line}\n{one}\n{two}\nClosedSweep\n\n"),
            "ClosedSweep needs a closed rail",
        );
        // Chosen twice it is off again, and the sections alone are refused as before.
        refuses(
            &mut a,
            &format!("Sweep1\n{rail}\n{one}\n{two}\nClosedSweep\nClosedSweep\n\n"),
            "multi-section closed/periodic sources are not implemented yet",
        );
    }

    /// An arch of height 1 from the origin to (0, 4, 0).
    fn add_arch(a: &mut App) -> String {
        let c = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![0., 0., 0., 1., 0., 2., 2., 1., 0., 4., 0., 1.],
            rational: false,
        };
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.sync();
        names(a).pop().unwrap()
    }

    #[test]
    fn sweep2_ends_in_the_point_where_its_rails_meet() {
        // The second rail is drawn from the point.
        for second in ["0,4,0\n10,2,0", "10,2,0\n0,4,0"] {
            let mut a = app();
            typed(&mut a, &format!("Line\n0,0,0\n10,2,0\nLine\n{second}\n"));
            let arch = add_arch(&mut a);
            let n = names(&a);
            makes(
                &mut a,
                &format!("Sweep2\n{}\n{}\n{arch}\nPoint\n10,2,0\n", n[0], n[1]),
            );
            // The cone over the arch z = y (4 - y) / 4.
            let points: Vec<P3> = (0..=20)
                .map(|k| {
                    let (t, y) = (f64::from(k) / 20.0, f64::from(k * 7 % 20) / 5.0);
                    let q = [0.0, y, y * (4.0 - y) / 4.0];
                    [0, 1, 2].map(|i| q[i] + t * ([10.0, 2.0, 0.0][i] - q[i]))
                })
                .collect();
            assert!(off(&a, &points) < 1e-9, "{second}");
        }
    }

    #[test]
    fn sweep2_takes_more_sections_where_its_rails_wind() {
        let mut a = app();
        let winding = |y: f64, s: f64| NurbsCurve {
            order: 6,
            knots: [vec![0.0; 5], vec![1.0; 5]].concat(),
            cvs: [
                [0., y],
                [60., y + 400. * s],
                [150., y - 500. * s],
                [250., y + 500. * s],
                [340., y - 400. * s],
                [400., 50.],
            ]
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .collect(),
            rational: false,
        };
        let rails = [winding(0.0, 1.0), winding(100.0, 1.0)];
        for c in &rails {
            a.history
                .add(&mut a.scene.doc, Geometry::Curve(c.clone()))
                .unwrap();
        }
        a.sync();
        // Seen from afar: close to it the whole surface would be drawn in fine detail.
        typed(&mut a, "Line\n0,0,0\n0,100,0\nZoom\n");
        let n = names(&a);
        makes(
            &mut a,
            &format!("Sweep2\n{}\n{}\n{}\nPoint\n400,50,0\n", n[0], n[1], n[2]),
        );
        let points: Vec<P3> = rails.iter().flat_map(samples).collect();
        assert!(off(&a, &points) <= 1e-2, "{}", off(&a, &points));
        let sections = recipe(&a)["curves"].as_array().unwrap().len();
        let first = default_stations(&nurbs(&rails[0]).unwrap(), false) - 1;
        assert!(sections > first, "{sections} {first}");
    }

    #[test]
    fn sweep2_along_curved_rails_stays_on_both_to_the_point() {
        let mut a = app();
        typed(
            &mut a,
            "Arc\n0,-21,0\n0,0,0\n20.9,-19,0\nArc\n0,25,0\n20.9,23,0\n0,4,0\n",
        );
        let arch = add_arch(&mut a);
        let n = names(&a);
        // Two arcs that bend toward each other and meet.
        let crossing = {
            let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
                unreachable!()
            };
            ends(c).1
        };
        refuses(
            &mut a,
            &format!(
                "Sweep2\n{}\n{}\n{arch}\nPoint\n{},{},0\n",
                n[0], n[1], crossing[0], crossing[1]
            ),
            "both rails must end at the point",
        );
        let bend = |y: f64| NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![0., y, 0., 1., 6., y, 0., 1., 10., 2., 0., 1.],
            rational: false,
        };
        for y in [0.0, 4.0] {
            a.history
                .add(&mut a.scene.doc, Geometry::Curve(bend(y)))
                .unwrap();
        }
        a.sync();
        let n = names(&a);
        makes(
            &mut a,
            &format!("Sweep2\n{}\n{}\n{arch}\nPoint\n10,2,0\n", n[3], n[4]),
        );
        let mut points = samples(&bend(0.0));
        points.extend(samples(&bend(4.0)));
        assert!(off(&a, &points) <= 1e-3);
        // The top of the arch is half as high as the section is wide.
        let top: Vec<P3> = (0..20)
            .map(|k| {
                let t = f64::from(k) / 20.0;
                let (x, y) = (12.0 * t * (1.0 - t) + 10.0 * t * t, 2.0 * t * t);
                [x, 2.0, (2.0 - y) / 2.0]
            })
            .collect();
        assert!(off(&a, &top) <= 2e-3, "{}", off(&a, &top));
        refuses(
            &mut a,
            &format!(
                "Sweep2\n{}\n{}\nMaintainHeight\n{arch}\nPoint\n10,2,0\n",
                n[3], n[4]
            ),
            "cannot end in a point",
        );
        refuses(
            &mut a,
            &format!("Sweep2\n{}\n{}\n{arch}\nClosedSweep\n", n[3], n[4]),
            "Sweep2: the ClosedSweep option is not implemented yet",
        );
    }
}
