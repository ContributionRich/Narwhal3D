//! SPDX-License-Identifier: GPL-3.0-or-later
//! Pipe in the app (#60): joined rails, a radius at a point, two walls and FitRail. Volumes are
//! derived by hand: a tube that does not meet itself holds its section's area times the length
//! of its rail (Pappus).
use super::tests::{app, mono, typed, H, W};
use super::*;
use serde_json::Value;
use std::f64::consts::PI;

/// A line of 10, a quarter circle of radius 5 and a line of 7, each tangent to the next.
const SMOOTH: &str = "Line\n0,0,0\n10,0,0\nArc\n10,5,0\n10,0,0\n15,5,0\nLine\n15,5,0\n15,12,0\n";
const LENGTH: f64 = 17.0 + 2.5 * PI;

/// An app whose first object is the curve those lines draw, joined into one and selected.
fn rail(commands: &str) -> App {
    let mut a = app();
    typed(&mut a, commands);
    let n = a.scene.doc.objects.len() as u32;
    if n > 1 {
        a.scene.selected = (0..n).collect();
        typed(&mut a, "Join\n");
    }
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.scene.selected = vec![0];
    a
}

fn said(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn undo_count(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// The newest object's exact recipe, and what the kernel finds in its solid (`kinds` counts
/// planes first, then cylinders; tori are fifth).
fn made(a: &App) -> (Value, crate::exact::Inspection) {
    let o = a.scene.doc.objects.last().unwrap();
    let Geometry::Solid(s) = &o.geometry else {
        panic!("no solid: {}", said(a));
    };
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let object = doc.object(narwhal_host_document::Id(o.id)).unwrap();
    let recipe = serde_json::from_str(object.geometry.recipe().unwrap()).unwrap();
    let report = crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap();
    (recipe, report)
}

fn near(got: f64, want: f64, relative: f64) {
    assert!(
        (got - want).abs() <= relative * want.abs(),
        "{got} not {want}"
    );
}

/// The recipe's one station is `radius` at `place` along the rail.
fn station(rows: &Value, place: f64, radius: f64) {
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    near(rows[0][0].as_f64().unwrap(), place, 1e-12);
    near(rows[0][1].as_f64().unwrap(), radius, 1e-12);
}

#[test]
fn a_smooth_joined_rail_gives_cylinders_and_a_torus_in_one_undo_step() {
    let mut a = rail(SMOOTH);
    let before = undo_count(&a);
    typed(&mut a, "Pipe\n1\n1\n\n");
    assert_eq!(a.scene.doc.objects.len(), 2, "{}", said(&a));
    assert_eq!(undo_count(&a), before + 1);
    let (recipe, r) = made(&a);
    assert_eq!(recipe["rail"]["ctype"], "polycurve");
    assert!((r.valid, r.airtight) == (1, 1));
    assert_eq!(
        (r.kinds[1], r.kinds[4], r.kinds[0], r.face_count),
        (2, 1, 2, 5)
    );
    near(r.volume, PI * LENGTH, 1e-6);
    // The pipe still knows its rail.
    a.scene.selected = vec![1];
    typed(&mut a, "ExtractPipedCurve\n");
    assert_eq!(a.scene.doc.objects.len(), 3, "{}", said(&a));
    let Geometry::Curve(c) = &a.scene.doc.objects[2].geometry else {
        panic!("no curve: {}", said(&a));
    };
    let n = c.cvs.len();
    assert!((c.cvs[n - 4] - 15.0).abs() < 1e-9 && (c.cvs[n - 3] - 12.0).abs() < 1e-9);
    typed(&mut a, "Undo\nUndo\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
}

#[test]
fn a_radius_at_a_point_takes_a_typed_or_a_clicked_point() {
    // (10,0,0) is where the arc starts: 10 along the rail, whatever its parameter there.
    let want = 10.0 / LENGTH;
    for click in [false, true] {
        let mut a = rail(SMOOTH);
        typed(&mut a, "Pipe\n1\n1\n");
        if click {
            let (x, y) = snap::project(a.scene.camera(), [10.0, 0.0, 0.0]).unwrap();
            a.click(x, y);
            a.hud.encode(W, H, &mut mono).unwrap();
        } else {
            typed(&mut a, "10,0,0\n");
        }
        typed(&mut a, "1.5\n\n");
        let (recipe, r) = made(&a);
        let station = &recipe["stations"][0];
        near(station[0].as_f64().unwrap(), want, 1e-3);
        assert_eq!(station[1], 1.5, "click {click}");
        assert!((r.valid, r.airtight) == (1, 1) && r.volume > 1.05 * PI * LENGTH);
        assert!(recipe.get("inner_stations").is_none());
    }
    // A point beside the rail stands for its closest place on it; at a radius prompt its
    // distance from the rail is the radius.
    let mut a = rail("Line\n0,0,0\n10,0,0\n");
    typed(&mut a, "Pipe\n1\n1\n5,3,0\n8,2,0\n\n");
    station(&made(&a).0["stations"], 0.5, 2.0);
}

#[test]
fn a_hollow_pipe_takes_two_radii_at_a_point() {
    let mut a = rail("Line\n0,0,0\n10,0,0\n");
    let before = undo_count(&a);
    typed(&mut a, "Pipe\nThick=Yes\n2\n1\n2\n1\n5,0,0\n3\n1.5\n\n");
    assert_eq!(undo_count(&a), before + 1, "{}", said(&a));
    let (recipe, hollow) = made(&a);
    station(&recipe["stations"], 0.5, 3.0);
    station(&recipe["inner_stations"], 0.5, 1.5);
    assert!((hollow.valid, hollow.airtight) == (1, 1));
    // It is the outer pipe less the inner one, each built by itself.
    let one = |ends: &str, at: &str| {
        let mut a = rail("Line\n0,0,0\n10,0,0\n");
        typed(&mut a, &format!("Pipe\n{ends}\n{ends}\n5,0,0\n{at}\n\n"));
        made(&a).1.volume
    };
    near(hollow.volume, one("2", "3") - one("1", "1.5"), 1e-6);
    // As diameters, twice the numbers give the same pipe.
    let mut a = rail("Line\n0,0,0\n10,0,0\n");
    typed(
        &mut a,
        "Pipe\nThick=Yes\nDiameter/Radius=Diameter\n4\n2\n4\n2\n5,0,0\n6\n3\n\n",
    );
    near(made(&a).1.volume, hollow.volume, 1e-9);
}

#[test]
fn fit_rail_makes_one_surface_within_the_tolerance_and_keeps_the_rail() {
    let mut a = rail(SMOOTH);
    let rail_before = format!("{:?}", a.scene.doc.objects[0].geometry);
    let tolerance = super::effects_sweeps::refit_tolerance(a.history.authority.as_ref());
    typed(&mut a, "Pipe\nFitRail=Yes\n1\n1\n\n");
    let (recipe, r) = made(&a);
    assert_eq!(recipe["rail"]["ctype"], "nurbs");
    assert!((r.valid, r.airtight) == (1, 1));
    assert_eq!((r.face_count, r.kinds[0]), (3, 2), "one tube, two caps");
    near(r.volume, PI * LENGTH, 1e-3);
    assert_eq!(
        format!("{:?}", a.scene.doc.objects[0].geometry),
        rail_before
    );
    // Every place on the fitted rail is within the tolerance of the line, arc or line.
    let numbers = |k: &str| -> Vec<Value> { recipe["rail"][k].as_array().unwrap().clone() };
    let cvs: Vec<f64> = numbers("poles")
        .iter()
        .flat_map(|p| [0, 1, 2, 3].map(|k| p.get(k).map_or(1.0, |v| v.as_f64().unwrap())))
        .collect();
    let knots: Vec<f64> = numbers("knots")
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let curve = narwhal_pure_core::nearest::Nurbs::new(
        recipe["rail"]["degree"].as_u64().unwrap() as usize + 1,
        &knots,
        &cvs,
        false,
    )
    .unwrap();
    let (t0, t1) = (knots[0], knots[knots.len() - 1]);
    let mut worst = 0.0_f64;
    for i in 0..=2000 {
        let p = curve.point(t0 + (t1 - t0) * f64::from(i) / 2000.0);
        let off = if p[0] <= 10.0 {
            p[1].abs()
        } else if p[1] >= 5.0 {
            (p[0] - 15.0).abs()
        } else {
            ((p[0] - 10.0).hypot(p[1] - 5.0) - 5.0).abs()
        };
        worst = worst.max(off.hypot(p[2]));
    }
    assert!(worst <= tolerance * 1.01, "{worst} over {tolerance}");
}

#[test]
fn fit_rail_refuses_a_corner_by_name_and_adds_nothing() {
    let mut a = rail("Polyline\n0,0,0\n10,0,0\n10,10,0\n\n");
    let before = undo_count(&a);
    typed(&mut a, "Pipe\nFitRail=Yes\n1\n1\n\n");
    assert!(
        said(&a).contains("FitRail=Yes needs a smooth rail"),
        "{}",
        said(&a)
    );
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(undo_count(&a), before);
    // A line is one surface already and stays exact.
    let mut a = rail("Line\n0,0,0\n10,0,0\n");
    typed(&mut a, "Pipe\nFitRail=Yes\n1\n1\n\n");
    let (_, r) = made(&a);
    assert_eq!(r.kinds[1], 1);
}

#[test]
fn flat_caps_close_a_pipe_along_an_interpolated_curve() {
    let mut a = rail("InterpCrv\n0,0,0\n5,3,0\n10,0,2\n15,4,0\n\n");
    typed(&mut a, "Pipe\n1\n1\n\n");
    let (recipe, r) = made(&a);
    assert_eq!(recipe["cap"], "Flat");
    assert!((r.valid, r.airtight) == (1, 1));
    assert_eq!(r.kinds[0], 2);
}

/// A mitred corner keeps the section whole on both legs: the volume is the section's area times
/// the rail's length. The kernel's plain pipe flattened every leg after a corner.
#[test]
fn a_rail_with_corners_keeps_its_round_section() {
    for (commands, answers, length, area) in [
        (
            "Polyline\n0,0,0\n10,0,0\n10,10,0\n\n",
            "0.5\n0.5\n\n",
            20.0,
            0.25,
        ),
        ("Rectangle\n0,0,0\n8,6,0\n", "0.5\n\n", 28.0, 0.25),
        (
            "Polyline\n0,0,0\n10,0,0\n10,10,0\n\n",
            "Thick=Yes\n0.5\n0.25\n0.5\n0.25\n\n",
            20.0,
            0.1875,
        ),
    ] {
        let mut a = rail(commands);
        typed(&mut a, &format!("Pipe\n{answers}"));
        let (_, r) = made(&a);
        assert_eq!((r.valid, r.airtight), (1, 1), "{commands}{answers}");
        near(r.volume, area * PI * length, 1e-9);
    }
}

#[test]
fn a_changing_radius_round_a_corner_is_refused_by_name() {
    for answers in [
        "1\n0.5\n\n",
        "1\n1\n5,0,0\n2\n\n",
        "Thick=Yes\n1\n0.5\n1\n0.4\n\n",
    ] {
        let mut a = rail("Polyline\n0,0,0\n10,0,0\n10,10,0\n\n");
        let before = undo_count(&a);
        typed(&mut a, &format!("Pipe\n{answers}"));
        assert!(
            said(&a).contains("a rail with a corner takes one radius"),
            "{answers}{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), undo_count(&a)), (1, before));
    }
}
