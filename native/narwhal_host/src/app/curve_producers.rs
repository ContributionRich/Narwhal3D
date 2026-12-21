// SPDX-License-Identifier: GPL-3.0-or-later
//! Every command that draws a curve stores a true NURBS curve, never a polyline (#1240).
//!
//! Each row of [`PRODUCERS`] runs one command through the real command line and reads the
//! curve back from the authoritative document. The expected degree and control point count
//! follow from the shape (a rational quadratic needs one span per quarter turn at most, so a
//! circle has 2 * 4 + 1 points), not from what the command happened to return.
//! OURS: "every curve-making command" is the Curve menu's list of basic curves, so a new
//! entry there fails here until it has a row. Commands that copy or edit existing geometry
//! (Offset, Fillet, DupEdge, ...) have their own tests.
use super::tests::{app, typed};
use super::*;
use crate::document::{Face, NurbsCurve, NurbsSurface};
use std::collections::BTreeSet;

/// How many control points the stored curve must have.
#[derive(Clone, Copy, Debug)]
enum Points {
    Exactly(usize),
    /// A chain of cubic Bezier spans: 3 * spans + 1, with at least two spans.
    CubicChain,
}

struct Producer {
    /// The menu's command key.
    key: &'static str,
    /// Typed first, to make the objects the command reads.
    setup: &'static str,
    /// The command and its answers; `{0}`, `{1}`... are the ids of the objects `setup` made.
    typed: &'static str,
    /// Curves the command adds.
    makes: usize,
    degree: usize,
    points: Points,
    rational: bool,
}

const fn row(
    key: &'static str,
    typed: &'static str,
    degree: usize,
    points: Points,
    rational: bool,
) -> Producer {
    Producer {
        key,
        setup: "",
        typed,
        makes: 1,
        degree,
        points,
        rational,
    }
}

use Points::{CubicChain, Exactly};

const PRODUCERS: &[Producer] = &[
    // Straight shapes: degree 1 is exact.
    row("line", "Line\n0,0,0\n3,4,0\n", 1, Exactly(2), false),
    Producer {
        makes: 2,
        ..row(
            "lines",
            "Lines\n0,0,0\n4,0,0\n4,3,0\n\n",
            1,
            Exactly(2),
            false,
        )
    },
    row(
        "polyline",
        "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n",
        1,
        Exactly(3),
        false,
    ),
    row(
        "rectangle",
        "Rectangle\n0,0,0\n4,2,0\n",
        1,
        Exactly(5),
        false,
    ),
    row("polygon", "Polygon\n0,0,0\n5,0,0\n", 1, Exactly(6), false),
    // Conic sections: rational quadratics, at most a quarter turn a span.
    row("circle", "Circle\n0,0,0\n2\n", 2, Exactly(9), true),
    row(
        "ellipse",
        "Ellipse\n0,0,0\n4,0,0\n0,2,0\n",
        2,
        Exactly(9),
        true,
    ),
    row("arc", "Arc\n0,0,0\n2,0,0\n0,2,0\n", 2, Exactly(3), true),
    row("arc", "Arc\n0,0,0\n2,0,0\n-2,0,0\n", 2, Exactly(5), true),
    // Four sides and four quarter turns, one quadratic span each.
    row(
        "rectangle",
        "Rectangle\nRounded\n0,0,0\n10,6,0\n2\n",
        2,
        Exactly(17),
        true,
    ),
    row(
        "conic",
        "Conic\n0,0,0\n10,0,0\n5,5,0\n0.25\n",
        2,
        Exactly(3),
        true,
    ),
    row(
        "parabola",
        "Parabola\n0,1,0\n0,5,0\n2,1,0\n",
        2,
        Exactly(3),
        false,
    ),
    // y = x^2 through (-2, 4), (1, 1) and (2, 4).
    row(
        "parabola3pt",
        "Parabola3Pt\n-2,4,0\n1,1,0\n2,4,0\n2,10,0\n",
        2,
        Exactly(3),
        false,
    ),
    // One branch of x^2/9 - y^2/16 = 1.
    row(
        "hyperbola",
        "Hyperbola\n0,0,0\n5,0,0\n5,5.333333333333333,0\n",
        2,
        Exactly(3),
        true,
    ),
    // Free curves: cubic by default, one control point a pick.
    row(
        "curve",
        "Curve\n0,0,0\n1,0,0\n2,1,0\n3,0,0\n\n",
        3,
        Exactly(4),
        false,
    ),
    row(
        "interpcrv",
        "InterpCrv\n0,0,0\n4,3,0\n8,-1,0\n12,2,0\n\n",
        3,
        Exactly(4),
        false,
    ),
    row(
        "handlecurve",
        "HandleCurve\n0,0,0\n1,1,0\n4,0,0\n5,1,0\n\n",
        3,
        Exactly(4),
        false,
    ),
    Producer {
        setup: "Point\n0,0,0\nPoint\n1,2,0\nPoint\n3,1,0\nPoint\n5,0,0\n",
        ..row(
            "curvethroughpt",
            "CurveThroughPt\n{0}\n{1}\n{2}\n{3}\n\n",
            3,
            Exactly(4),
            false,
        )
    },
    Producer {
        setup: "Polyline\n0,0,0\n4,0,0\n4,3,0\n0,3,0\n\n",
        ..row(
            "curvethroughpolyline",
            "CurveThroughPolyline\n{0}\n\n",
            3,
            Exactly(4),
            false,
        )
    },
    // `setup` cannot type a free-form surface: `run` adds the patch.
    row(
        "curvethroughsrfcontrolpt",
        "CurveThroughSrfControlPt\n{0}\n2.1,0.9,2\n",
        3,
        Exactly(4),
        false,
    ),
    // Not rational curves of any degree: tolerance-checked chains of cubic spans.
    row(
        "catenary",
        "Catenary\n0,0,0\n10,0,0\n\n5,3,0\n",
        3,
        CubicChain,
        false,
    ),
    row(
        "helix",
        "Helix\nTurns=4\n0,0,0\n0,0,8\n2\n\n",
        3,
        CubicChain,
        false,
    ),
    row(
        "spiral",
        "Spiral\nFlat\nTurns=2\n0,0,0\n0,0,5\n3\n\n1\n",
        3,
        CubicChain,
        false,
    ),
];

/// Why `c` is not the curve the row promises, if it is not.
fn problem(p: &Producer, c: &NurbsCurve) -> Option<String> {
    let (degree, n) = (c.order - 1, c.cvs.len() / 4);
    let count_ok = match p.points {
        Exactly(want) => n == want,
        CubicChain => n >= 7 && n % 3 == 1,
    };
    // A weight other than the first one: the curve really is rational, not only marked so.
    let weighted = c
        .cvs
        .chunks_exact(4)
        .any(|h| (h[3] - c.cvs[3]).abs() > 1e-9);
    if degree != p.degree {
        Some(format!("degree {degree}, not {}", p.degree))
    } else if !count_ok {
        Some(format!("{n} control points, not {:?}", p.points))
    } else if weighted != p.rational {
        Some(format!("rational weights: {weighted}, not {}", p.rational))
    } else if c.knots.len() != n + c.order - 2 {
        Some(format!("{} knots for {n} control points", c.knots.len()))
    } else {
        None
    }
}

/// A 4 x 3 free-form patch z = u * v, cubic along u.
fn patch() -> Geometry {
    let cvs = (0..4).flat_map(|i| (0..3).flat_map(move |j| [i, j, i * j, 1].map(f64::from)));
    let surface = NurbsSurface {
        order: [4, 3],
        count: [4, 3],
        knots: [vec![0., 0., 0., 1., 1., 1.], vec![0., 0., 1., 1.]],
        cvs: cvs.collect(),
        rational: false,
    };
    let face = Face {
        surface,
        planar: false,
        outer_loop: Vec::new(),
        inner_loops: Vec::new(),
        uv_loops: Default::default(),
    };
    Geometry::Brep {
        faces: vec![face],
        edges: Vec::new(),
    }
}

/// The curves the row's command left in the document, read back from the document itself.
fn run(p: &Producer) -> Vec<NurbsCurve> {
    let mut a = app();
    if p.key == "curvethroughsrfcontrolpt" {
        a.history.add(&mut a.scene.doc, patch()).unwrap();
        a.scene.rebuild();
    }
    typed(&mut a, p.setup);
    let before = a.scene.doc.objects.len();
    let mut line = p.typed.to_string();
    for (k, o) in a.scene.doc.objects.iter().enumerate() {
        line = line.replace(&format!("{{{k}}}"), &o.id_string());
    }
    typed(&mut a, &line);
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    let made = &a.scene.doc.objects[before..];
    made.iter()
        .map(|o| match &o.geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{line:?} made {g:?}"),
        })
        .collect()
}

#[test]
fn every_curve_command_stores_a_true_nurbs_curve() {
    let mut bad = Vec::new();
    for p in PRODUCERS {
        let made = run(p);
        if made.len() != p.makes {
            bad.push(format!(
                "{:?}: {} curves, not {}",
                p.typed,
                made.len(),
                p.makes
            ));
        }
        bad.extend(
            made.iter()
                .filter_map(|c| problem(p, c))
                .map(|why| format!("{:?}: {why}", p.typed)),
        );
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The stored circle and arcs lie on their circle between the picks and the knots too, where
/// a chain of straight segments would cut inside it.
#[test]
fn stored_circles_and_arcs_keep_their_radius() {
    const STEPS: usize = 1000;
    let round = PRODUCERS
        .iter()
        .filter(|p| matches!(p.key, "circle" | "arc"));
    let mut curves = 0;
    for p in round {
        for c in run(p) {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .expect("a valid curve");
            let (t0, t1) = n.domain();
            for i in 0..=STEPS {
                let q = n.point(t0 + (t1 - t0) * i as f64 / STEPS as f64);
                let off = q[0].hypot(q[1]) - 2.0;
                assert!(off.abs() < 1e-9 && q[2] == 0.0, "{:?}: {q:?}", p.typed);
            }
            curves += 1;
        }
    }
    assert_eq!(curves, 3, "one circle and two arcs");
}

/// The check itself refuses a circle drawn as 64 straight segments.
#[test]
fn a_64_segment_circle_is_not_accepted_as_a_circle() {
    let corner = |k: usize| {
        let (s, c) = (std::f64::consts::TAU * (k % 64) as f64 / 64.0).sin_cos();
        [2.0 * c, 2.0 * s, 0.0]
    };
    let faceted = geom::polyline(&(0..=64).map(corner).collect::<Vec<_>>());
    let true_circle = geom::circle([0.0; 3], 2.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let circle = PRODUCERS.iter().find(|p| p.key == "circle").unwrap();
    assert_eq!(
        problem(circle, &faceted).as_deref(),
        Some("degree 1, not 2")
    );
    assert_eq!(problem(circle, &true_circle), None);
}

/// Every basic curve on the Curve menu has a row above, or the host refuses it by name.
#[test]
fn every_basic_curve_on_the_menu_is_checked() {
    use narwhal_host_chrome::content::{menus, MenuRow};
    let a = app();
    let keys: BTreeSet<String> = a
        .runner
        .catalog()
        .entries()
        .iter()
        .map(|e| e.key.clone())
        .collect();
    let all = menus(&keys).unwrap();
    let (_, curve_menu) = all.iter().find(|(name, _)| name == "Curve").unwrap();
    let basic = curve_menu
        .iter()
        .find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. } if label == "Points and Basic Curves" => {
                Some(rows)
            }
            _ => None,
        })
        .expect("the menu's list of basic curves");
    let on_menu: BTreeSet<&str> = basic
        .iter()
        .filter_map(|r| match r {
            MenuRow::Item { command, .. } => command.as_deref(),
            _ => None,
        })
        .collect();
    let checked: BTreeSet<&str> = PRODUCERS.iter().map(|p| p.key).collect();
    let points = ["point", "points"];
    let missing: Vec<_> = on_menu
        .iter()
        .filter(|k| !checked.contains(*k) && !points.contains(k))
        .filter(|k| !crate::commands::NATIVE_HOST_REFUSED.contains(k))
        .collect();
    assert!(missing.is_empty(), "no curve check for {missing:?}");
    let gone: Vec<_> = checked.difference(&on_menu).collect();
    assert!(gone.is_empty(), "not on the menu: {gone:?}");
}
