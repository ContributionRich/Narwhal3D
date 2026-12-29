// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot reference snaps: Between, From, Along, AlongParallel, PerpFrom,
//! TangentFrom, OnCrv, OnSrf, OnMesh (help `user_interface/object_snaps`).
use narwhal_host_snaps::{Curve, Fed, Need, RefKind, RefSnap};

const Z: [f64; 3] = [0.0, 0.0, 1.0];
fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
}
fn no_proj(_: [f64; 3]) -> Option<[f64; 2]> {
    None
}
/// Top view: screen x = world x, screen y = -world y.
fn top(p: [f64; 3]) -> Option<[f64; 2]> {
    Some([p[0], -p[1]])
}

#[test]
fn names_and_aliases_parse_case_insensitively() {
    assert_eq!(RefKind::parse("between"), Some(RefKind::Between));
    assert_eq!(RefKind::parse("AlongP"), Some(RefKind::AlongParallel));
    assert_eq!(
        RefKind::parse("alongparallel"),
        Some(RefKind::AlongParallel)
    );
    assert_eq!(RefKind::parse("TanFrom"), Some(RefKind::TangentFrom));
    assert_eq!(RefKind::parse("PerpendicularFrom"), Some(RefKind::PerpFrom));
    assert_eq!(RefKind::parse("OnCurve"), Some(RefKind::OnCrv));
    assert_eq!(RefKind::parse("From"), Some(RefKind::From));
    assert_eq!(RefKind::parse("End"), None);
    for k in RefKind::ALL {
        assert_eq!(RefKind::parse(k.label()), Some(k));
    }
}

#[test]
fn between_places_the_exact_midpoint_of_two_picks() {
    let mut r = RefSnap::new(RefKind::Between, Z);
    assert_eq!(r.prompt(), Some("First point for Between"));
    assert_eq!(r.feed_point([1.0, 2.0, 3.0]), Ok(Fed::More));
    assert_eq!(r.prompt(), Some("Second point for Between"));
    assert_eq!(
        r.feed_point([5.0, -2.0, 4.0]),
        Ok(Fed::Place([3.0, 0.0, 3.5]))
    );
}

#[test]
fn from_sets_the_base_point() {
    let mut r = RefSnap::new(RefKind::From, Z);
    assert_eq!(r.need(), Need::Point);
    assert_eq!(
        r.feed_point([7.0, 1.0, 0.0]),
        Ok(Fed::Base([7.0, 1.0, 0.0]))
    );
    assert_eq!(r.need(), Need::Track);
}

#[test]
fn along_tracks_the_line_through_two_picks() {
    let mut r = RefSnap::new(RefKind::Along, Z);
    r.feed_point([0.0, 0.0, 0.0]).unwrap();
    assert_eq!(
        r.feed_point([0.0, 0.0, 0.0]),
        Err("The two points are the same")
    );
    assert_eq!(r.feed_point([2.0, 2.0, 0.0]), Ok(Fed::Tracking));
    assert_eq!(r.prompt(), None);
    // A vertical cursor ray through (4, 0): nearest line point is (2, 2).
    let p = r.constrain(
        ([4.0, 0.0, 10.0], [0.0, 0.0, -1.0]),
        None,
        &no_proj,
        [0.0; 2],
    );
    assert!(close(p.unwrap(), [2.0, 2.0, 0.0]), "{p:?}");
    // An object snap is projected onto the line.
    let p = r.constrain(([0.0; 3], Z), Some([6.0, 0.0, 0.0]), &no_proj, [0.0; 2]);
    assert!(close(p.unwrap(), [3.0, 3.0, 0.0]), "{p:?}");
}

#[test]
fn along_parallel_tracks_through_the_third_pick() {
    let mut r = RefSnap::new(RefKind::AlongParallel, Z);
    r.feed_point([0.0, 0.0, 0.0]).unwrap();
    r.feed_point([1.0, 0.0, 0.0]).unwrap();
    assert_eq!(r.prompt(), Some("Start of parallel tracking line"));
    assert_eq!(r.feed_point([0.0, 5.0, 0.0]), Ok(Fed::Tracking));
    let p = r.constrain(
        ([3.0, 9.0, 10.0], [0.0, 0.0, -1.0]),
        None,
        &no_proj,
        [0.0; 2],
    );
    assert!(close(p.unwrap(), [3.0, 5.0, 0.0]), "{p:?}");
}

fn unit_circle() -> Curve {
    Curve::circle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0).unwrap()
}

#[test]
fn tangent_from_tracks_the_exact_tangent_of_the_curve() {
    let mut r = RefSnap::new(RefKind::TangentFrom, Z);
    assert_eq!(r.need(), Need::Curve);
    assert_eq!(r.set_curve(unit_circle()), Fed::More);
    assert_eq!(r.need(), Need::OnCurve);
    // Hovering on the curve step stays on the circle.
    let h = r.constrain(([0.0; 3], Z), None, &top, [3.0, 0.0]).unwrap();
    assert!(close(h, [2.0, 0.0, 0.0]), "{h:?}");
    // A pick off the curve lands on it, at (2, 0); the tangent there is +-Y.
    assert_eq!(r.feed_point([2.5, 0.0, 0.0]), Ok(Fed::Tracking));
    let (o, d) = r.line().unwrap();
    assert!(close(o, [2.0, 0.0, 0.0]), "{o:?}");
    assert!(
        d[0].abs() < 1e-9 && (d[1].abs() - 1.0).abs() < 1e-9,
        "{d:?}"
    );
    let p = r.constrain(
        ([7.0, 3.0, 10.0], [0.0, 0.0, -1.0]),
        None,
        &no_proj,
        [0.0; 2],
    );
    assert!(close(p.unwrap(), [2.0, 3.0, 0.0]), "{p:?}");
}

#[test]
fn perp_from_tracks_the_cplane_perpendicular_of_the_curve() {
    let mut r = RefSnap::new(RefKind::PerpFrom, Z);
    r.set_curve(unit_circle());
    let (s, c) = (0.6f64.sin(), 0.6f64.cos());
    assert_eq!(r.feed_point([3.0 * c, 3.0 * s, 0.0]), Ok(Fed::Tracking));
    let (o, d) = r.line().unwrap();
    assert!(close(o, [2.0 * c, 2.0 * s, 0.0]), "{o:?}");
    // On a circle the perpendicular is radial.
    assert!(
        (d[0] * s - d[1] * c).abs() < 1e-9 && d[2].abs() < 1e-12,
        "{d:?}"
    );
}

#[test]
fn on_crv_tracks_the_curve_itself() {
    let mut r = RefSnap::new(RefKind::OnCrv, Z);
    assert_eq!(r.prompt(), Some("Select curve for OnCrv"));
    assert_eq!(r.set_curve(unit_circle()), Fed::Tracking);
    assert_eq!(r.need(), Need::Track);
    let p = r.constrain(([0.0; 3], Z), None, &top, [0.0, -5.0]).unwrap();
    assert!(close(p, [0.0, 2.0, 0.0]), "{p:?}");
}

#[test]
fn on_srf_and_on_mesh_take_one_object_then_track_it() {
    assert_eq!(RefKind::parse("OnSurface"), Some(RefKind::OnSrf));
    assert_eq!(RefKind::parse("onmesh"), Some(RefKind::OnMesh));
    for (k, need, prompt) in [
        (RefKind::OnSrf, Need::Surface, "Select surface for OnSrf"),
        (RefKind::OnMesh, Need::Mesh, "Select mesh for OnMesh"),
    ] {
        let mut r = RefSnap::new(k, Z);
        assert_eq!(r.need(), need);
        assert_eq!(r.prompt(), Some(prompt));
        assert!(r.feed_point([0.0; 3]).is_err());
        assert_eq!(r.set_object(), Fed::Tracking);
        assert_eq!(r.need(), Need::Track);
        assert_eq!(r.prompt(), None);
        // The host constrains to its object; the pure line logic does not apply.
        let ray = ([0.0, 0.0, 5.0], [0.0, 0.0, -1.0]);
        assert_eq!(r.constrain(ray, Some([1.0; 3]), &top, [0.0, 0.0]), None);
    }
    // A curve reference is not completed by an object.
    assert_eq!(RefSnap::new(RefKind::OnCrv, Z).set_object(), Fed::More);
}
