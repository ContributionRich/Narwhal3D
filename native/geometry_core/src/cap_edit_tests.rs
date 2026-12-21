//! Bugs #108 and #109: lifting vertices of a six-edge extrusion cap must give the reference
//! smooth cap, and sequential edits of that cap must stay smooth, exact and fast.
//!
//! #108 (MEASURED from the captured .3dm, reproduced as a fixture): a user lifted the corner
//! vertex of an extruded rectangle-with-a-curved-lobe by 20 mm. The reference keeps every
//! edge exact, RAMPS the curved top edge (interior control points rise in proportion to their
//! Greville abscissae) and rebuilds the cap as a smooth bicubic height field: area 11613 mm^2,
//! Jacobian ratio 0.81. Our first fix (a free OCCT plate) ballooned to 3.6x the lift and hid a
//! 1 mm surface-to-edge gap behind a 1.4e-4 "G0 error".
//!
//! #109: after #108 every LATER edit of the same cap went wrong -- a second vertex refused,
//! moving back down folded the cap (Jacobian ratio 0.004) in 7 s, a third vertex took 15 s,
//! one edit spent 139 s in OCCT's self-interference check, tolerances crept per edit, and a
//! file saved before a rebuild change could not replay its later steps.
//!
//! (Formerly `spike/test_bug108.py` and `spike/test_bug109.py`, which measured the same
//! through the Python OCP bindings. The host-side recipe and honesty tags of
//! `bridge.move_subobject` stay covered by `spike/test_bug106.py`, `test_bug104_subobject_move.py`
//! and `test_move_regression_07.py`.)

use crate::movability_matrix_tests::{bspline_face_quality, inspect, try_move};
use crate::recipe::replay_recipe;
use crate::recipe_bevels::subobject_signature_json;
use narwhal_detmath::DetMath;
use serde_json::{json, Value};
use std::ptr;
use std::time::Instant;

extern "C" {
    fn narwhal_occt_adapter_edge_gap_bounds(
        data: *const u8,
        length: usize,
        samples: u32,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_bspline_edge_pole_heights(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

const FACE: u32 = 1;
const VERTEX: u32 = 3;
/// A move must not freeze the application.
const MOVE_SECONDS: f64 = 5.0;

fn extrusion_recipe(segments: Value, height: f64) -> Value {
    json!({"kind": "extrusion", "both": false, "solid": true, "dir": [0.0, 0.0, height],
           "profile": {"ctype": "polycurve", "segments": segments}})
}

fn lobe(points: &[(f64, f64)], knots: &[f64]) -> Value {
    json!({"ctype": "nurbs", "degree": 3, "periodic": false, "weights": vec![1.0; points.len()],
           "knots": knots,
           "poles": points.iter().map(|&(x, y)| [x, y, 0.0]).collect::<Vec<_>>()})
}

fn replay(recipe: &Value) -> Vec<u8> {
    replay_recipe(recipe.to_string().as_bytes(), 0).expect("recipe replays")
}

fn signature(brep: &[u8], component: u32, index: u64) -> Value {
    serde_json::from_slice(&subobject_signature_json(brep, component, index).unwrap()).unwrap()
}

fn vertex_index(brep: &[u8], point: [f64; 3]) -> u64 {
    let count = inspect(brep).vertex_count;
    let (index, distance) = (1..=count)
        .map(|i| {
            let c = signature(brep, VERTEX, i)["centroid"].clone();
            let d = (0..3)
                .map(|k| (c[k].as_f64().unwrap() - point[k]).dpowi(2))
                .sum::<f64>()
                .sqrt();
            (i, d)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    assert!(
        distance < 1e-6,
        "no vertex at {point:?} (nearest {distance})"
    );
    index
}

/// `(face, edge, vertex)` counts.
fn topology(brep: &[u8]) -> [u64; 3] {
    let facts = inspect(brep);
    [facts.face_count, facts.edge_count, facts.vertex_count]
}

/// The single bicubic face's row of [`bspline_face_quality`] at a 25 x 25 grid.
fn cap_row(brep: &[u8]) -> [f64; 8] {
    let caps: Vec<_> = bspline_face_quality(brep, 25)
        .into_iter()
        .filter(|row| row[0] == 3.0 && row[1] == 3.0)
        .collect();
    assert_eq!(
        caps.len(),
        1,
        "expected one bicubic cap, found {}",
        caps.len()
    );
    assert!(
        caps[0][6] > 100.0,
        "only {} samples inside the cap",
        caps[0][6]
    );
    caps[0]
}

/// Every edge tolerance bounds its true curve-to-surface gap and stays below `limit`.
fn assert_tolerances_bound_true_gaps(brep: &[u8], samples: u32, limit: f64) {
    let mut out = [0.0; 3];
    let status = unsafe {
        narwhal_occt_adapter_edge_gap_bounds(brep.as_ptr(), brep.len(), samples, out.as_mut_ptr())
    };
    assert_eq!(status, 0, "gap probe failed");
    assert!(
        out[0] <= 0.0,
        "an edge tolerance hides a gap {:.3e} past it",
        out[0]
    );
    assert!(
        out[1] <= limit,
        "edge tolerance {:.3e} past {limit:.1e}",
        out[1]
    );
}

/// Pole heights of each BSpline edge.
fn bspline_edge_pole_heights(brep: &[u8]) -> Vec<Vec<f64>> {
    let mut required = 0usize;
    let probe = |out: *mut f64, capacity: usize, required: &mut usize| unsafe {
        narwhal_occt_adapter_bspline_edge_pole_heights(
            brep.as_ptr(),
            brep.len(),
            out,
            capacity,
            required,
        )
    };
    let status = probe(ptr::null_mut(), 0, &mut required);
    assert!(status == 0 || status == 1, "pole probe failed: {status}");
    let mut flat = vec![0.0; required];
    assert_eq!(probe(flat.as_mut_ptr(), flat.len(), &mut required), 0);
    let mut rows = Vec::new();
    let mut rest = &flat[..];
    while let Some((&n, tail)) = rest.split_first() {
        let (poles, tail) = tail.split_at(n as usize);
        rows.push(poles.to_vec());
        rest = tail;
    }
    rows
}

/// A `local_move` recipe exactly as `bridge.move_subobject` records it.
fn local_move_recipe(source: &Value, brep: &[u8], index: u64, vector: [f64; 3]) -> Value {
    json!({"kind": "local_move", "a": source, "component": "vertex", "index": index,
           "vector": vector, "target": signature(brep, VERTEX, index)})
}

struct Moved {
    brep: Vec<u8>,
    recipe: Value,
    elapsed: f64,
}

/// Moves a vertex, asserting what every edit of this cap must keep.
fn lift(source: &Value, brep: &[u8], point: [f64; 3], dz: f64) -> Moved {
    let index = vertex_index(brep, point);
    let vector = [0.0, 0.0, dz];
    let started = Instant::now();
    let moved = try_move(brep, VERTEX, index, vector)
        .unwrap_or_else(|detail| panic!("moving {point:?} by {dz}: {detail}"));
    let elapsed = started.elapsed().as_secs_f64();
    let facts = inspect(&moved);
    assert_eq!(topology(&moved), [8, 18, 12], "moving {point:?} by {dz}");
    assert!(
        facts.valid == 1 && facts.airtight == 1,
        "moving {point:?} by {dz}"
    );
    assert_eq!(
        (facts.plane_faces, facts.bspline_faces),
        (6, 2),
        "face types after moving {point:?} by {dz}: {facts:?}"
    );
    Moved {
        brep: moved,
        recipe: local_move_recipe(source, brep, index, vector),
        elapsed,
    }
}

fn assert_replays(moved: &Moved) {
    let replayed = replay(&moved.recipe);
    let (a, b) = (inspect(&replayed), inspect(&moved.brep));
    assert_eq!(topology(&replayed), [8, 18, 12]);
    assert!(a.valid == 1 && a.airtight == 1);
    assert!(
        (a.volume - b.volume).abs() <= 1e-6 * b.volume,
        "replayed volume {} vs {}",
        a.volume,
        b.volume
    );
}

fn assert_fast(timings: &[f64]) {
    let slowest = timings.iter().copied().fold(0.0, f64::max);
    assert!(
        slowest < MOVE_SECONDS,
        "a cap edit blocked for {slowest:.2}s"
    );
}

const B108_TOP: f64 = 60.98363105980431;

#[test]
#[ignore = "exact cap refits (~1 CPU-minute); run_tests.sh runs it in the move group"]
fn bug108_lifting_a_six_edge_cap_corner_gives_the_reference_smooth_cap() {
    const LOBE: [(f64, f64); 8] = [
        (-45.225, 27.192),
        (-48.435, 23.167),
        (-61.893, 2.710),
        (-61.855, -27.562),
        (-4.568, -48.954),
        (27.146, -3.985),
        (19.200, 21.523),
        (16.123, 27.192),
    ];
    const KNOTS: [f64; 10] = [
        4.251, 4.251, 4.251, 4.512, 5.512, 6.512, 7.512, 7.844, 7.844, 7.844,
    ];
    // MEASURED: the reference's lifted lobe edge, control-point heights above the cap.
    const REFERENCE_LOBE_RISE: [f64; 8] = [0.0, 0.485, 2.826, 7.023, 12.589, 16.915, 19.385, 20.0];
    const REFERENCE_CAP_AREA: f64 = 11613.0;
    let top = B108_TOP;
    let mut segments: Vec<Value> = [
        ((16.123, 27.192), (48.422, 27.192)),
        ((48.422, 27.192), (48.422, 79.194)),
        ((48.422, 79.194), (-76.526, 79.194)),
        ((-76.526, 79.194), (-76.526, 27.192)),
        ((-76.526, 27.192), (-45.225, 27.192)),
    ]
    .iter()
    .map(|&((x0, y0), (x1, y1))| json!({"ctype": "polyline", "points": [[x0, y0, 0.0], [x1, y1, 0.0]]}))
    .collect();
    segments.push(lobe(&LOBE, &KNOTS));
    let source = extrusion_recipe(Value::Array(segments), top);
    let brep = replay(&source);
    assert_eq!(topology(&brep), [8, 18, 12]);
    let corner = [16.123, 27.192, top];

    let up = lift(&source, &brep, corner, 20.0);
    let cap = cap_row(&up.brep);
    // The folded cap measured a Jacobian ratio of 4e-3 and a 139-degree normal flip.
    assert!(
        cap[2] > 0.5,
        "cap is nearly singular: Jacobian ratio {:.4}",
        cap[2]
    );
    assert!(
        cap[3] < 45.0,
        "cap creases: neighbouring normals turn {:.1} deg",
        cap[3]
    );
    // The reference overshoots the lifted corner by 18%; the free plate overshot by 260%.
    assert!(cap[5] < top + 20.0 * 1.4, "cap balloons to {:.2}", cap[5]);
    assert!(cap[4] > top - 20.0 * 0.1, "cap sags to {:.2}", cap[4]);
    let area = cap[7];
    assert!(
        (area - REFERENCE_CAP_AREA).abs() / REFERENCE_CAP_AREA < 0.02,
        "cap area {area:.0} vs reference {REFERENCE_CAP_AREA:.0}"
    );
    let lifted: Vec<Vec<f64>> = bspline_edge_pole_heights(&up.brep)
        .into_iter()
        .filter(|z| z.iter().copied().fold(f64::MIN, f64::max) > top + 1.0)
        .map(|z| {
            let mut rise: Vec<f64> = z.iter().map(|h| h - top).collect();
            rise.sort_by(f64::total_cmp);
            rise
        })
        .collect();
    assert_eq!(lifted.len(), 1, "{lifted:?}");
    for (ours, expected) in lifted[0].iter().zip(REFERENCE_LOBE_RISE) {
        // 0.01: the fixture's knots are the reference's rounded to 3 decimals.
        assert!(
            (ours - expected).abs() < 0.01,
            "lobe edge rise {:?} vs reference {REFERENCE_LOBE_RISE:?}",
            lifted[0]
        );
    }
    assert_tolerances_bound_true_gaps(&up.brep, 2000, 1e-3);
    assert_replays(&up);

    // Downward: MEASURED 9.4 s inside the exact self-interference check (and 100 s for a
    // 40 mm lift) while the fitted cap crossed its shared curved edge back and forth.
    let down = lift(&source, &brep, corner, -20.0);
    let cap = cap_row(&down.brep);
    assert!(cap[2] > 0.5 && cap[3] < 45.0, "{cap:?}");
    assert!(
        cap[4] > top - 20.0 * 1.4 && cap[5] < top + 20.0 * 0.1,
        "{cap:?}"
    );
    assert_tolerances_bound_true_gaps(&down.brep, 2000, 1e-3);
    assert_fast(&[up.elapsed, down.elapsed]);
}

#[test]
#[ignore = "six sequential exact cap refits (~2 CPU-minutes); run_tests.sh runs it in the move group"]
fn bug109_sequential_six_edge_cap_edits_stay_smooth_exact_and_fast() {
    const Y0: f64 = 27.192013178990976;
    const Y1: f64 = 79.19396211049502;
    const X_RIGHT: f64 = 59.13986296002858;
    const X_LEFT: f64 = -65.80825076615129;
    const LOBE_START: f64 = -34.506508389794206;
    const LOBE_END: f64 = 26.840992725596244;
    const LIFT: f64 = 34.46427764943129;
    const BACK: f64 = -16.17106587454181;
    let top = B108_TOP;
    let lobe_points = [
        (LOBE_START, Y0),
        (-37.71640343692346, 23.166652612828834),
        (-51.174893262019, 2.7102911468990163),
        (-51.13679486911738, -27.561601156379723),
        (6.149856511277747, -48.954101066615664),
        (37.86417150340613, -3.9854711529905282),
        (29.918259242830715, 21.522836117669193),
        (LOBE_END, Y0),
    ];
    let mut knots = vec![-6.261722392999202; 3];
    knots.extend([-6.0, -5.0, -4.0, -3.0]);
    knots.extend([-2.6686419209164414; 3]);
    let source = extrusion_recipe(
        json!([
            {"ctype": "polyline", "points": [[LOBE_END, Y0, 0.0], [X_RIGHT, Y0, 0.0],
             [X_RIGHT, Y1, 0.0], [X_LEFT, Y1, 0.0], [X_LEFT, Y0, 0.0], [LOBE_START, Y0, 0.0]]},
            lobe(&lobe_points, &knots)
        ]),
        top,
    );
    let brep = replay(&source);
    assert_eq!(topology(&brep), [8, 18, 12]);

    // Every edit: smooth unfolded cap, its five straight edges still analytic LINES (so the
    // signature and STEP export do not change type per edit), and no tolerance creep --
    // 5e-6 of the part (the bug reached 1.2e-5 after two edits).
    let edit = |from: &Value, brep: &[u8], point: [f64; 3], dz: f64, smooth: f64| -> (Moved, f64) {
        let moved = lift(from, brep, point, dz);
        let faces: Vec<Value> = (1..=8).map(|i| signature(&moved.brep, FACE, i)).collect();
        let caps: Vec<&Value> = faces
            .iter()
            .filter(|s| s["type"] == "BSPLINESURFACE" && s["adjacency"]["real_boundaries"] == 6)
            .collect();
        assert_eq!(
            caps.len(),
            1,
            "the six-edge cap is not one BSpline face: {faces:?}"
        );
        let lines = caps[0]["adjacency"]["edge_types"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| *t == "LINE")
            .count();
        assert_eq!(
            lines, 5,
            "cap keeps {lines} of its 5 straight edges as lines"
        );
        let cap = cap_row(&moved.brep);
        assert!(cap[2] > smooth, "cap folds: Jacobian ratio {:.4}", cap[2]);
        assert!(cap[3] < 60.0, "cap creases: normals turn {:.1} deg", cap[3]);
        assert_tolerances_bound_true_gaps(&moved.brep, 1000, 5e-6 * 170.0);
        (moved, cap[7])
    };

    let mut timings = Vec::new();
    let corner = [LOBE_END, Y0, top];
    let (first, _) = edit(&source, &brep, corner, LIFT, 0.4);
    timings.push(first.elapsed);
    let lifted = [LOBE_END, Y0, top + LIFT];
    // The other lobe end, both ways: refused outright before, then 139 s downward.
    for dz in [-15.0, 15.0] {
        let (other, _) = edit(&first.recipe, &first.brep, [LOBE_START, Y0, top], dz, 0.4);
        timings.push(other.elapsed);
    }
    // A rectangle corner of the curved cap: 15 s through the folded composite before.
    let (corner_edit, _) = edit(&first.recipe, &first.brep, [X_LEFT, Y1, top], 24.593, 0.4);
    timings.push(corner_edit.elapsed);
    // Back down part of the way: folded before. The cap is rebuilt from its boundary alone,
    // so +34.46 then -16.17 must match one +18.29 lift.
    let (second, area_two_steps) = edit(&first.recipe, &first.brep, lifted, BACK, 0.6);
    timings.push(second.elapsed);
    let (_, area_one_step) = edit(&source, &brep, corner, LIFT + BACK, 0.6);
    assert!(
        (area_two_steps - area_one_step).abs() <= 1e-3 * area_one_step,
        "{area_two_steps} vs {area_one_step}"
    );
    let (third, _) = edit(&second.recipe, &second.brep, [X_LEFT, Y1, top], 24.593, 0.4);
    timings.push(third.elapsed);
    // The whole three-step recipe chain replays to the same solid.
    assert_replays(&third);

    // Legacy replay: a stored vertex target whose neighbourhood TYPES no longer match (the
    // kernel rebuilt its curves differently since the file was saved) still resolves by its
    // exact position -- and only uniquely.
    let mut legacy = second.recipe.clone();
    legacy["target"]["adjacency"]["edge_types"] = json!(["CIRCLE", "CIRCLE", "CIRCLE"]);
    let replayed = replay(&legacy);
    let (a, b) = (inspect(&replayed), inspect(&second.brep));
    assert_eq!(topology(&replayed), [8, 18, 12]);
    assert_eq!(a.airtight, 1);
    assert!(
        (a.volume - b.volume).abs() <= 1e-9 * a.volume,
        "{} vs {}",
        a.volume,
        b.volume
    );
    for value in legacy["target"]["centroid"].as_array_mut().unwrap() {
        *value = json!(value.as_f64().unwrap() + 1.0);
    }
    assert!(
        replay_recipe(legacy.to_string().as_bytes(), 0).is_err(),
        "a vertex target matching no position must still be refused"
    );
    assert_fast(&timings);
}
