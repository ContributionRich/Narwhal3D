//! Non-uniform transforms must not consume a master's display triangulation.
//!
//! MEASURED: a Gumball-extruded circle (unlike a primitive cylinder) exposes invalid edge
//! polygons after `BRepBuilderAPI_GTransform` of a master that a display mesher triangulated
//! in place. The fixture is the real producer's recipe, replayed (byte-identical to the
//! producer's master), meshed in place by `narwhal_occt_adapter_meshed_master_oracle` at the
//! display deflection, and handed WITH its triangles to the production transform.
//! (Formerly the Python OCP half of `spike/test_meshed_master_transform.py`; the host
//! side -- recipe update, honesty, .3dm round trip -- stays there.)

use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
use crate::recipe::{general_transform, replay_recipe};
use narwhal_detmath::DetMath;
use std::ptr;

extern "C" {
    fn narwhal_occt_adapter_meshed_master_oracle(
        data: *const u8,
        length: usize,
        matrix: *const f64,
        deflection: f64,
        angle: f64,
        facts: *mut f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// `occt_backend.DISPLAY_DEFLECTION` / `DISPLAY_EDGE_ANGLE`.
const DISPLAY_DEFLECTION: f64 = 0.02;
const DISPLAY_EDGE_ANGLE: f64 = 0.12;

const GUMBALL_EXTRUSION: &str = r#"{"both": false, "dir": [0.0, 0.0, 5.0], "kind": "extrusion",
  "profile": {"center": [0.0, 0.0, 0.0], "ctype": "circle", "normal": [0.0, 0.0, 1.0],
  "radius": 3.0}, "solid": true}"#;
const REGION_PRISM: &str = r#"{"a": {"kind": "planar_face", "loops": [[{"center": [0.0, 0.0,
  0.0], "ctype": "arc", "end": 6.283185307179586, "normal": [0.0, 0.0, 1.0], "radius": 3.0,
  "start": 0.0, "xaxis": [1.0, 0.0, 0.0]}]]}, "both": false, "dir": [0.0, 0.0, 5.0],
  "kind": "prism", "solid": true}"#;

/// (label, (sx, sy, sz), shear in M01).
const CASES: [(&str, [f64; 3], f64); 7] = [
    ("X", [2.0, 1.0, 1.0], 0.0),
    ("Y", [1.0, 2.0, 1.0], 0.0),
    ("Z", [1.0, 1.0, 2.0], 0.0),
    ("mirrored_X", [-2.0, 1.0, 1.0], 0.0),
    ("shear_XY", [1.0, 1.0, 1.0], 0.5),
    ("uniform", [2.0, 2.0, 2.0], 0.0),
    ("mirror_similarity", [-1.0, 1.0, 1.0], 0.0),
];

fn matrix(s: [f64; 3], shear: f64) -> [f64; 16] {
    [
        s[0], shear, 0., 0., 0., s[1], 0., 0., 0., 0., s[2], 0., 0., 0., 0., 1.,
    ]
}

fn meshed(data: &[u8], m: &[f64; 16]) -> (Vec<u8>, [f64; 6]) {
    let mut facts = [f64::NAN; 6];
    let mut required = 0;
    let call = |out: *mut u8, cap: usize, facts: &mut [f64; 6], req: &mut usize| unsafe {
        narwhal_occt_adapter_meshed_master_oracle(
            data.as_ptr(),
            data.len(),
            m.as_ptr(),
            DISPLAY_DEFLECTION,
            DISPLAY_EDGE_ANGLE,
            facts.as_mut_ptr(),
            out,
            cap,
            req,
        )
    };
    call(ptr::null_mut(), 0, &mut facts, &mut required);
    assert!(required > 0);
    let mut out = vec![0u8; required];
    let mut again = 0;
    assert_eq!(call(out.as_mut_ptr(), out.len(), &mut facts, &mut again), 0);
    (out, facts)
}

fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
    let mut out = [0.0; SUMMARY_VALUES];
    assert_eq!(
        unsafe { narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr()) },
        0
    );
    out
}

fn assert_extrusion(label: &str, b: &[u8], s: [f64; 3], shear: f64) {
    let facts = summary(b);
    assert_eq!(
        (facts[0], facts[1], facts[2]),
        (2.0, 1.0, 1.0),
        "{label}: valid airtight solid"
    );
    assert_eq!(facts[22], 3.0, "{label}: three faces");
    assert_eq!(facts[3], 2.0, "{label}: two planar caps");
    let rx = 3.0 * s[0].dhypot(shear);
    let ry = 3.0 * s[1].abs();
    let want = [-rx, -ry, 0.0, rx, ry, 5.0 * s[2]];
    for (i, (got, want)) in facts[15..21].iter().zip(want).enumerate() {
        assert!(
            (got - want).abs() < 1e-6,
            "{label}: bound {i} {got} != {want}"
        );
    }
    let volume = std::f64::consts::PI * 45.0 * (s[0] * s[1] * s[2]).abs();
    assert!(
        (facts[21] - volume).abs() <= volume * 1e-8,
        "{label}: volume {} != {volume}",
        facts[21]
    );
}

#[test]
fn meshed_master_hazard_is_real_and_production_transform_survives_it() {
    for (name, recipe) in [("gumball", GUMBALL_EXTRUSION), ("region", REGION_PRISM)] {
        let master = replay_recipe(recipe.as_bytes(), 0).unwrap();
        assert_extrusion(name, &master, [1.0, 1.0, 1.0], 0.0);
        // The negative control: without it a passing production check proves nothing.
        let (meshed_master, facts) = meshed(&master, &matrix([2.0, 1.0, 1.0], 0.0));
        assert_eq!(facts[0], 1.0, "{name}: the fixture carries a display mesh");
        assert_eq!(
            facts[1], 0.0,
            "{name}: raw GTransform of the meshed master is invalid"
        );
        assert_eq!(
            facts[2], 1.0,
            "{name}: ...because an edge polygon left its triangulation"
        );
        assert_eq!(
            facts[3], 1.0,
            "{name}: ...while still looking like one solid"
        );
        assert_eq!(facts[4], 0.0, "{name}: a mesh-keeping copy does not help");
        assert_eq!(facts[5], 1.0, "{name}: a mesh-free copy transforms validly");
        assert_ne!(
            meshed_master.len(),
            master.len(),
            "{name}: triangles were written"
        );
        for (label, s, shear) in CASES {
            let label = format!("{name} {label}");
            let out = general_transform(&meshed_master, &matrix(s, shear), true)
                .unwrap_or_else(|e| panic!("{label}: refused {}", e.detail));
            assert_extrusion(&label, &out, s, shear);
        }
    }
}
