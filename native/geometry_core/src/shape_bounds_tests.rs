//! The bounds-only call (placement) returns exactly the summary's tight bounds and validity,
//! for elementary faces (AddOptimal) and non-elementary ones (far-plane distances).

use crate::document_master::{
    narwhal_geometry_core_shape_bounds_v1, narwhal_geometry_core_shape_summary_v1, BOUNDS_VALUES,
    SUMMARY_VALUES,
};
use crate::recipe::{general_transform, replay_recipe};

const EXTRUSION: &str = r#"{"both": false, "dir": [0.0, 0.0, 5.0], "kind": "extrusion",
  "profile": {"center": [1.0, -2.0, 0.5], "ctype": "circle", "normal": [0.0, 0.0, 1.0],
  "radius": 3.0}, "solid": true}"#;

fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
    let mut out = [0.0; SUMMARY_VALUES];
    assert_eq!(
        unsafe { narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr()) },
        0
    );
    out
}

fn bounds(b: &[u8]) -> [f64; BOUNDS_VALUES] {
    let mut out = [f64::NAN; BOUNDS_VALUES];
    assert_eq!(
        unsafe { narwhal_geometry_core_shape_bounds_v1(b.as_ptr(), b.len(), out.as_mut_ptr()) },
        0
    );
    out
}

fn same(label: &str, b: &[u8]) {
    let s = summary(b);
    let o = bounds(b);
    assert_eq!(o[0], s[1], "{label}: validity");
    let top = (0..12)
        .rev()
        .find(|i| s[3 + i] > 0.0)
        .map_or(-1.0, |i| i as f64);
    assert_eq!(o[7], top, "{label}: highest face type");
    for k in 0..6 {
        assert_eq!(
            o[1 + k].to_bits(),
            s[15 + k].to_bits(),
            "{label}: bound {k} {} vs {}",
            o[1 + k],
            s[15 + k]
        );
    }
}

#[test]
fn bounds_only_equals_the_summary_bounds() {
    let cylinder = replay_recipe(EXTRUSION.as_bytes(), 0).unwrap();
    let s = summary(&cylinder);
    assert_eq!(s[4], 1.0, "one CYLINDER face");
    same("cylinder", &cylinder);
    // x2 in X: the side becomes one exact B-spline face (non-elementary -> far-plane bounds)
    let m = [
        2.0, 0., 0., 0.3, 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let stretched = general_transform(&cylinder, &m, true).unwrap();
    let s = summary(&stretched);
    assert!(
        s[3..15]
            .iter()
            .enumerate()
            .any(|(i, c)| *c > 0.0 && ![0usize, 1, 2, 3, 4].contains(&i)),
        "a non-elementary face: {:?}",
        &s[3..15]
    );
    same("stretched", &stretched);
    // the far-plane bounds are tight: x in [1*2 - 6 + 0.3, 1*2 + 6 + 0.3]
    let o = bounds(&stretched);
    assert!(
        (o[1] - (2.0 - 6.0 + 0.3)).abs() < 1e-7 && (o[4] - (2.0 + 6.0 + 0.3)).abs() < 1e-7,
        "{o:?}"
    );
}

#[test]
fn bounds_only_refuses_bad_spans() {
    let mut out = [0.0; BOUNDS_VALUES];
    assert_ne!(
        unsafe { narwhal_geometry_core_shape_bounds_v1(b"x".as_ptr(), 0, out.as_mut_ptr()) },
        0
    );
    assert_ne!(
        unsafe { narwhal_geometry_core_shape_bounds_v1(b"junk".as_ptr(), 4, out.as_mut_ptr()) },
        0
    );
}

/// The clipping-plane section fill (`plane_section`): the exact face where a plane cuts a
/// solid. A tube (outer 3, inner 1) cut at z = 2 is ONE planar face -- the annulus, its
/// hole kept -- lying in z = 2 and 6 wide; cut along its axis it is two planar rectangles
/// (the wall either side of the bore). A plane that misses the solid is refused.
#[test]
fn plane_section_is_the_exact_cut_face() {
    let tube = r#"{"kind":"tube","outer":3,"inner":1,"height":5}"#;
    let cut = |o: [f64; 3], n: [f64; 3]| {
        let j = format!(
            r#"{{"kind":"plane_section","a":{tube},"origin":[{},{},{}],"normal":[{},{},{}]}}"#,
            o[0], o[1], o[2], n[0], n[1], n[2]
        );
        replay_recipe(j.as_bytes(), 0)
    };
    let across = cut([0.0, 0.0, 2.0], [0.0, 0.0, 1.0]).expect("the tube is cut at z=2");
    let s = summary(&across);
    assert_eq!(s[22], 1.0, "one face");
    assert_eq!(s[3], 1.0, "a planar face (GeomAbs_Plane)");
    let [x0, y0, z0, x1, y1, z1] = [s[15], s[16], s[17], s[18], s[19], s[20]];
    assert!(
        (z0 - 2.0).abs() < 1e-7 && (z1 - 2.0).abs() < 1e-7,
        "in the plane"
    );
    assert!(
        (x1 - x0 - 6.0).abs() < 1e-6 && (y1 - y0 - 6.0).abs() < 1e-6,
        "the outer circle"
    );
    let along = cut([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).expect("cut along the axis");
    let s = summary(&along);
    assert_eq!(
        (s[22], s[3]),
        (2.0, 2.0),
        "two planar wall pieces either side of the bore"
    );
    assert!((s[20] - s[17] - 5.0).abs() < 1e-6, "the tube's height");
    assert!(
        cut([0.0, 0.0, 9.0], [0.0, 0.0, 1.0]).is_err(),
        "a plane above the tube"
    );
}
