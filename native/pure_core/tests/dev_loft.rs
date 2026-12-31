// SPDX-License-Identifier: GPL-3.0-or-later
//! DevLoft against surfaces known in closed form.
use narwhal_pure_core::curve_offset::Nc;
use narwhal_pure_core::dev_loft::{dev_loft, DevLoft, Refusal, TWIST};
use narwhal_pure_core::nearest::Nurbs;

type P3 = [f64; 3];
const TOL: f64 = 1e-4;

fn rail(knots: &[f64], h: &[[f64; 4]]) -> Nc {
    Nc {
        kind: 0,
        degree: knots.len() + 1 - h.len(),
        rational: h.iter().any(|p| p[3] != 1.0),
        knots: knots.to_vec(),
        cvs: h.iter().flatten().copied().collect(),
    }
}

fn line(a: P3, b: P3) -> Nc {
    rail(&[0., 1.], &[[a[0], a[1], a[2], 1.], [b[0], b[1], b[2], 1.]])
}

/// A quarter circle about z, its middle weight times `k` and the last times `k * k`: the same
/// arc, run at another speed.
fn quarter(r: f64, z: f64, k: f64) -> Nc {
    let w = 0.5f64.sqrt() * k;
    let e = k * k;
    let h = [
        [r, 0., z, 1.],
        [r * w, r * w, z * w, w],
        [0., r * e, z * e, e],
    ];
    rail(&[0., 0., 1., 1.], &h)
}

/// The points at `s` on both edges of the surface and their derivatives.
fn ends(d: &DevLoft, s: f64) -> [[P3; 2]; 2] {
    [0, 1].map(|k| {
        let c: Vec<f64> = (d.cvs.chunks_exact(8))
            .flat_map(|p| p[4 * k..4 * k + 4].to_vec())
            .collect();
        Nurbs::new(d.degree + 1, &d.knots, &c, true)
            .unwrap()
            .point_and_tangent(s)
    })
}

/// The surface's own volume of ruling and tangents over the product of their lengths, at 101
/// places: zero where there is no Gaussian curvature.
fn curved(d: &DevLoft) -> f64 {
    let len = |a: P3| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let mut worst = 0.0f64;
    for i in 0..=100 {
        let [[p, a], [q, b]] = ends(d, f64::from(i) / 100.0);
        let r: P3 = std::array::from_fn(|k| q[k] - p[k]);
        let v = r[0] * (a[1] * b[2] - a[2] * b[1])
            + r[1] * (a[2] * b[0] - a[0] * b[2])
            + r[2] * (a[0] * b[1] - a[1] * b[0]);
        worst = worst.max(v.abs() / (len(r) * len(a) * len(b)));
    }
    worst
}

#[test]
fn parallel_lines_make_an_exact_plane() {
    let (a, b) = (
        line([0., 0., 1.], [10., 0., 1.]),
        line([2., 5., 3.], [6., 5., 3.]),
    );
    let d = dev_loft(&a, &b, true, TOL).unwrap();
    assert!(d.exact && !d.rational && !d.reversed);
    assert_eq!((d.degree, d.deviation, d.twist), (1, 0.0, 0.0));
    let want = [
        0., 0., 1., 1., 2., 5., 3., 1., 10., 0., 1., 1., 6., 5., 3., 1.,
    ];
    assert_eq!(d.cvs, want);
}

#[test]
fn equal_arcs_make_an_exact_cylinder_and_unequal_ones_a_cone() {
    for r in [5.0, 2.0] {
        let d = dev_loft(&quarter(5., 0., 1.), &quarter(r, 4., 1.), true, TOL).unwrap();
        assert!(d.exact && d.rational, "{r}");
        assert!(curved(&d) < 1e-12);
        for i in 0..=20 {
            let [[p, _], [q, _]] = ends(&d, f64::from(i) / 20.0);
            assert!((p[0].hypot_det(p[1]) - 5.0).abs() < 1e-12);
            assert!((q[0].hypot_det(q[1]) - r).abs() < 1e-12);
            assert!(
                (p[0] * q[1] - p[1] * q[0]).abs() < 1e-11,
                "a line through the axis"
            );
        }
    }
}

trait Hypot {
    fn hypot_det(self, other: f64) -> f64;
}
impl Hypot for f64 {
    fn hypot_det(self, other: f64) -> f64 {
        (self * self + other * other).sqrt()
    }
}

/// The second arc runs at another speed: the rulings still run up the cylinder, so equal
/// parameters are not joined, and the refitted edge stays on the arc.
#[test]
fn rulings_follow_the_shape_not_the_parameters() {
    let (a, b) = (quarter(5., 0., 1.), quarter(5., 4., 3.));
    let d = dev_loft(&a, &b, true, TOL).unwrap();
    assert!(!d.exact);
    assert!(d.deviation > 0.0 && d.deviation <= TOL, "{}", d.deviation);
    assert!(d.twist <= TWIST && curved(&d) <= TWIST);
    for i in 0..=100 {
        let [[p, _], [q, _]] = ends(&d, f64::from(i) / 100.0);
        assert!(
            (p[0].hypot_det(p[1]) - 5.0).abs() < 1e-12,
            "the first rail is exact"
        );
        assert!((q[0].hypot_det(q[1]) - 5.0).abs() <= TOL);
        let off = [q[0] - p[0], q[1] - p[1], q[2] - p[2] - 4.0];
        assert!(off.iter().all(|x| x.abs() <= 1.01 * TOL), "{i}: {off:?}");
    }
}

/// The circle z = 4 and the plane z = 4 + x / 4 of one cone about its apex at the origin,
/// the second at another speed.
#[test]
fn two_sections_of_a_cone_are_joined_along_its_lines() {
    let a = quarter(2., 4., 1.);
    let k = 1.7;
    let h: Vec<[f64; 4]> = (quarter(2., 4., k).cvs.chunks_exact(4))
        .map(|p| [p[0], p[1], p[2], (p[2] - p[0] / 4.0) / 8.0])
        .collect();
    let d = dev_loft(&a, &rail(&a.knots, &h), true, TOL).unwrap();
    assert!(!d.exact && curved(&d) <= TWIST);
    for i in 0..=50 {
        let [[p, _], [q, _]] = ends(&d, f64::from(i) / 50.0);
        let s = q[2] / p[2];
        assert!(s > 1.5);
        assert!(
            (0..3).all(|c| (q[c] - s * p[c]).abs() < 4.0 * TOL),
            "{p:?} {q:?}"
        );
        assert!((q[2] - q[0] / 4.0 - 8.0).abs() < 2.0 * TOL);
    }
}

#[test]
fn a_rail_the_other_way_is_turned_round_only_with_align() {
    let (a, mut b) = (
        line([0., 0., 0.], [10., 0., 0.]),
        line([10., 5., 0.], [0., 5., 0.]),
    );
    let d = dev_loft(&a, &b, true, TOL).unwrap();
    assert!(d.reversed && d.exact);
    assert_eq!(d.cvs[4..8], [0., 5., 0., 1.]);
    assert_eq!(dev_loft(&a, &b, false, TOL).unwrap_err(), Refusal::Crossing);
    b = line([0., 5., 0.], [10., 5., 0.]);
    assert!(!dev_loft(&a, &b, true, TOL).unwrap().reversed);
}

#[test]
fn rails_without_a_developable_surface_are_refused_by_reason() {
    let a = line([0., 0., 0.], [10., 0., 0.]);
    // Lines that are not in one plane.
    let skew = line([0., 5., 0.], [10., 5., 3.]);
    assert_eq!(dev_loft(&a, &skew, true, TOL).unwrap_err(), Refusal::End(0));
    // In one plane with the line at both ends, and out of it between them.
    let knots = [0., 0., 0., 0., 1., 1., 1., 1.];
    let at = |x: f64, z: f64| [x, 5., z, 1.];
    let wave = rail(
        &knots,
        &[at(0., 0.), at(2., 0.), at(5., 3.), at(8., 0.), at(10., 0.)],
    );
    assert_eq!(dev_loft(&a, &wave, true, TOL).unwrap_err(), Refusal::None);
    // Only the far end is out.
    let half = rail(&[0., 0., 1., 1.], &[at(0., 0.), at(5., 0.), at(10., 3.)]);
    assert_eq!(dev_loft(&a, &half, true, TOL).unwrap_err(), Refusal::End(1));
    // Rails that meet.
    let meets = line([0., 0., 0.], [10., 5., 0.]);
    let met = dev_loft(&a, &meets, true, 0.2).unwrap_err();
    assert_eq!(met, Refusal::Touch);
}

#[test]
fn closed_rails_are_refused() {
    let a = line([0., 0., 0.], [10., 0., 0.]);
    let ring = rail(
        &[0., 1., 2., 3.],
        &[
            [0., 0., 5., 1.],
            [9., 0., 5., 1.],
            [9., 9., 5., 1.],
            [0., 0., 5., 1.],
        ],
    );
    assert_eq!(
        dev_loft(&ring, &a, true, TOL).unwrap_err(),
        Refusal::Closed(0)
    );
    assert_eq!(
        dev_loft(&a, &ring, true, TOL).unwrap_err(),
        Refusal::Closed(1)
    );
}
