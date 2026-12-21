//! Every point, edge and face of every kind of solid and open surface must move -- exactly,
//! validly and quickly. (Formerly `spike/test_movability_catalog.py` and
//! `spike/test_surface_movability.py`, which measured the same through the Python OCP
//! bindings.)
//!
//! Bug #110 asked for "every single possible combination of objects" to have movable points,
//! curves and surfaces. MEASURED before the catalogs: cylinders, cones, tubes, extruded
//! circles/ellipses, spheres, ellipsoids and tori refused nearly every move (seams, closed
//! rims, apexes and poles were unsupported), a box with a hole refused all 32 parts, and every
//! input that was not an airtight solid or a lone face was refused, so a planar surface, a
//! loft, an EdgeSrf, a Sweep1, an open extrusion or a partial revolve could not have a single
//! point dragged.
//!
//! The fixtures in `movability_fixtures.json` are the exact recipes the application's
//! producers (`bridge.make_*`, booleans, fillets, revolve, loft, sweeps) recorded for each
//! catalog entry; each replays here to the same unique face/edge/vertex counts as the
//! producer's master (MEASURED byte-identical for every entry but `planar_with_hole`, whose
//! counts match).

use crate::movability_matrix_tests::{bspline_face_quality, inspect, try_move};
use crate::recipe::replay_recipe;
use narwhal_detmath::DetMath;
use serde_json::Value;
use std::ptr;
use std::time::Instant;

extern "C" {
    fn narwhal_occt_adapter_topology_facts(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_distances(
        data: *const u8,
        length: usize,
        points: *const f64,
        count: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_subshape_distances(
        data: *const u8,
        length: usize,
        kind: u32,
        points: *const f64,
        count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_tight_bbox(
        data: *const u8,
        length: usize,
        parallel: u32,
        out: *mut f64,
    ) -> i32;
}

const FIXTURES: &str = include_str!("movability_fixtures.json");

struct Topology {
    free_edges: usize,
    /// Per unique face: (is a BSpline surface, has a degenerated edge).
    faces: Vec<(bool, bool)>,
    /// Per unique edge: (degenerated, closed).
    edges: Vec<(bool, bool)>,
}

fn topology(bytes: &[u8]) -> Topology {
    let mut required = 0_usize;
    let call = |out: *mut f64, capacity: usize, required: &mut usize| unsafe {
        narwhal_occt_adapter_topology_facts(bytes.as_ptr(), bytes.len(), out, capacity, required)
    };
    let status = call(ptr::null_mut(), 0, &mut required);
    assert!(
        status == 0 || status == 1,
        "topology facts failed: {status}"
    );
    let mut out = vec![0.0; required];
    assert_eq!(call(out.as_mut_ptr(), out.len(), &mut required), 0);
    let (f, e) = (out[1] as usize, out[2] as usize);
    let flag = |value: f64, bit: u32| (value as u32) & bit != 0;
    Topology {
        free_edges: out[0] as usize,
        faces: out[3..3 + f]
            .iter()
            .map(|&v| (flag(v, 1), flag(v, 2)))
            .collect(),
        edges: out[3 + f..3 + f + e]
            .iter()
            .map(|&v| (flag(v, 1), flag(v, 2)))
            .collect(),
    }
}

/// The smallest/largest Jacobian ratio over every BSpline face without a degenerated edge
/// (apexes and poles have a vanishing Jacobian by construction), 12 x 12 samples.
fn worst_jacobian_ratio(bytes: &[u8]) -> f64 {
    let facts = topology(bytes);
    let quality = bspline_face_quality(bytes, 12);
    let degenerate: Vec<bool> = facts
        .faces
        .iter()
        .filter(|(bspline, _)| *bspline)
        .map(|(_, degenerate)| *degenerate)
        .collect();
    assert_eq!(degenerate.len(), quality.len());
    quality
        .iter()
        .zip(degenerate)
        .filter(|(row, degenerate)| !degenerate && row[6] > 0.0)
        .map(|(row, _)| row[2])
        .fold(1.0_f64, f64::min)
}

fn fixtures() -> Value {
    serde_json::from_str(FIXTURES).expect("fixtures parse")
}

fn replay(entry: &Value) -> Vec<u8> {
    let name = entry["name"].as_str().unwrap();
    let recipe = serde_json::to_vec(&entry["recipe"]).unwrap();
    let shape = replay_recipe(&recipe, 0).unwrap_or_else(|e| panic!("{name}: replay {e:?}"));
    let facts = inspect(&shape);
    let counts = [facts.face_count, facts.edge_count, facts.vertex_count];
    let want: Vec<u64> = entry["counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect();
    assert_eq!(counts.to_vec(), want, "{name}: replayed topology differs");
    shape
}

/// Every pickable part (degenerated apex/pole edges are not), +-X/+-Y/+-Z at `step`.
/// `check` judges a successful move; `known` lists tolerated refusals.
fn move_every_part(
    name: &str,
    shape: &[u8],
    step: f64,
    known: &[(&str, u64, [f64; 3])],
    check: &dyn Fn(&[u8]) -> Option<&'static str>,
    failures: &mut Vec<String>,
    stats: &mut (usize, f64),
) {
    let facts = inspect(shape);
    let edges = topology(shape).edges;
    let mut known_hit = vec![false; known.len()];
    for (kind, code, count) in [
        ("vertex", 3_u32, facts.vertex_count),
        ("edge", 2, facts.edge_count),
        ("face", 1, facts.face_count),
    ] {
        for index in 1..=count {
            if kind == "edge" && edges[(index - 1) as usize].0 {
                continue;
            }
            for axis in 0..3 {
                for sign in [1.0, -1.0] {
                    let mut vector = [0.0; 3];
                    vector[axis] = sign * step;
                    let label = format!("({name}, {kind}, {index}, {vector:?})");
                    let listed = known
                        .iter()
                        .position(|k| k.0 == kind && k.1 == index && k.2 == vector);
                    let started = Instant::now();
                    let result = try_move(shape, code, index, vector);
                    let elapsed = started.elapsed().as_secs_f64();
                    stats.0 += 1;
                    stats.1 = stats.1.max(elapsed);
                    match (result, listed) {
                        (Err(_), Some(k)) => known_hit[k] = true,
                        (Err(detail), None) => failures.push(format!("{label}: {detail}")),
                        (Ok(_), Some(_)) => {
                            failures.push(format!("{label} now succeeds: remove it from KNOWN"))
                        }
                        (Ok(moved), None) => {
                            if let Some(problem) = check(&moved) {
                                failures.push(format!("{label}: {problem}"));
                            } else if elapsed > 4.0 {
                                failures.push(format!("{label}: took {elapsed:.2}s"));
                            }
                        }
                    }
                }
            }
        }
    }
    for (hit, key) in known_hit.iter().zip(known) {
        if !hit {
            failures.push(format!(
                "({name}, {key:?}) is listed in KNOWN but was never tried"
            ));
        }
    }
}

fn report(failures: &[String], moves: usize) {
    // Geometry failures first: a slow move under a loaded machine must not hide them.
    let (slow, geometry): (Vec<_>, Vec<_>) = failures.iter().partition(|f| f.contains(": took "));
    for (what, list) in [("failed", geometry), ("were slow", slow)] {
        assert!(
            list.is_empty(),
            "{} of {moves} moves {what}:\n{}",
            list.len(),
            list[..list.len().min(30)]
                .iter()
                .map(|f| f.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

/// `NARWHAL_CATALOG_ONLY=name1,name2` restricts the run (for focused mutation checks).
fn selected(name: &str) -> bool {
    match std::env::var("NARWHAL_CATALOG_ONLY") {
        Ok(only) if !only.is_empty() => only.split(',').any(|n| n == name),
        _ => true,
    }
}

// MEASURED limitation, kept honest: OCCT's self-interference check reports a translated copy
// of this B-spline ellipsoid as self-intersecting although it accepts the original, so a
// sideways pole stretch cannot be certified and is refused (an exact rigid move of the whole
// ellipsoid is certified from the source instead).
const ELLIPSOID_KNOWN: &[(&str, u64, [f64; 3])] = &[
    ("vertex", 1, [3.0, 0.0, 0.0]),
    ("vertex", 1, [-3.0, 0.0, 0.0]),
    ("vertex", 1, [0.0, 3.0, 0.0]),
    ("vertex", 2, [3.0, 0.0, 0.0]),
    ("vertex", 2, [-3.0, 0.0, 0.0]),
    ("vertex", 2, [0.0, -3.0, 0.0]),
];

/// Twenty solids, one from each producer; the step stays below the smallest feature so a
/// move cannot legitimately fold a face over itself (box_union_cylinder has 2 mm wide faces).
/// Each move must succeed, stay valid and airtight, keep every rebuilt BSpline face unfolded
/// (Jacobian ratio >= 0.02) and finish in under four seconds.
#[test]
#[ignore = "2,094 exact moves; run_tests.sh runs it in the solo movability group"]
fn catalog_every_solid_moves_every_part() {
    let fixtures = fixtures();
    let solids = fixtures["solids"].as_array().unwrap();
    assert_eq!(solids.len(), 20);
    let (mut failures, mut stats) = (Vec::new(), (0, 0.0));
    for entry in solids {
        let name = entry["name"].as_str().unwrap();
        if !selected(name) {
            continue;
        }
        let shape = replay(entry);
        let known = if name == "ellipsoid" {
            ELLIPSOID_KNOWN
        } else {
            &[]
        };
        let check = |moved: &[u8]| {
            let after = inspect(moved);
            if after.valid != 1 || after.airtight != 1 {
                Some("invalid or open result")
            } else if worst_jacobian_ratio(moved) < 0.02 {
                Some("a rebuilt face folds")
            } else {
                None
            }
        };
        let step = entry["step"].as_f64().unwrap();
        move_every_part(name, &shape, step, known, &check, &mut failures, &mut stats);
    }
    report(&failures, stats.0);
    eprintln!(
        "MOVABILITY CATALOG PASSED ({} moves, slowest {:.2}s)",
        stats.0, stats.1
    );
}

/// Fifteen open surfaces and polysurfaces (and the closed ring a full-turn revolve must
/// become), every part +-2 mm on each axis: every move must succeed, stay valid, keep the same
/// face and free-edge counts and closure, keep every rebuilt BSpline face unfolded and finish
/// in under four seconds.
#[test]
#[ignore = "1,008 exact moves; run_tests.sh runs it in the solo movability group"]
fn surface_every_open_surface_moves_every_part() {
    let fixtures = fixtures();
    let surfaces = fixtures["surfaces"].as_array().unwrap();
    assert_eq!(surfaces.len(), 15);
    let (mut failures, mut stats) = (Vec::new(), (0, 0.0));
    for entry in surfaces {
        let name = entry["name"].as_str().unwrap();
        if !selected(name) {
            continue;
        }
        let shape = replay(entry);
        let before = inspect(&shape);
        let free_edges = topology(&shape).free_edges;
        let check = move |moved: &[u8]| {
            let after = inspect(moved);
            if after.valid != 1 {
                Some("invalid result")
            } else if after.face_count != before.face_count {
                Some("face count changed")
            } else if topology(moved).free_edges != free_edges || after.airtight != before.airtight
            {
                Some("boundary changed")
            } else if worst_jacobian_ratio(moved) < 0.02 {
                Some("a rebuilt face folds")
            } else {
                None
            }
        };
        move_every_part(name, &shape, 2.0, &[], &check, &mut failures, &mut stats);
    }
    report(&failures, stats.0);
    eprintln!(
        "SURFACE MOVABILITY PASSED ({} moves, slowest {:.2}s)",
        stats.0, stats.1
    );
}

fn surface(name: &str) -> Vec<u8> {
    let fixtures = fixtures();
    let entry = fixtures["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name)
        .unwrap_or_else(|| panic!("no fixture {name}"));
    replay(entry)
}

fn distance_to(shape: &[u8], point: [f64; 3]) -> f64 {
    let mut out = [0.0];
    let status = unsafe {
        narwhal_occt_adapter_distances(
            shape.as_ptr(),
            shape.len(),
            point.as_ptr(),
            1,
            out.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0, "distance failed");
    out[0]
}

/// Move the closed rim edge that passes through `point`.
fn moved_rim(shape: &[u8], point: [f64; 3], vector: [f64; 3]) -> Vec<u8> {
    let edges = topology(shape).edges;
    let mut out = vec![0.0; edges.len()];
    let mut required = 0_usize;
    let status = unsafe {
        narwhal_occt_adapter_subshape_distances(
            shape.as_ptr(),
            shape.len(),
            1,
            point.as_ptr(),
            1,
            out.as_mut_ptr(),
            out.len(),
            &mut required,
        )
    };
    assert_eq!(status, 0, "edge distances failed");
    let index = (0..edges.len())
        .find(|&i| out[i] < 1e-6 && edges[i].1)
        .unwrap_or_else(|| panic!("no closed rim through {point:?}"));
    try_move(shape, 2, index as u64 + 1, vector)
        .unwrap_or_else(|e| panic!("rim through {point:?} refused: {e}"))
}

/// Revolve is exact and open revolves stay open; a curved wall keeps its curvature when one
/// rim moves. MEASURED before the rim stretch: moving the top rim of the revolved arc
/// collapsed its 9 mm bulge to a 5 mm cylinder, and moving one end of the bent pipe
/// straightened the whole tube.
#[test]
#[ignore = "exact kernel checks; run_tests.sh runs it with the surface movability suite"]
fn surface_revolve_is_exact_and_rims_keep_their_curvature() {
    let ring = inspect(&surface("revolved_ring"));
    assert_eq!(
        (ring.plane_faces, ring.cylinder_faces, ring.face_count),
        (2, 2, 4),
        "a revolved rectangle is the ring {{PLANE:2, CYLINDER:2}}"
    );
    assert_eq!(
        ring.airtight, 1,
        "a full-turn closed profile must revolve to a solid"
    );
    let want = std::f64::consts::PI * (10.0_f64.dpowi(2) - 5.0_f64.dpowi(2)) * 10.0;
    assert!(
        (ring.volume - want).abs() < 1e-6 * want,
        "{} != {want}",
        ring.volume
    );
    let cone = inspect(&surface("open_cone"));
    assert_eq!(
        (cone.cone_faces, cone.face_count),
        (1, 1),
        "open cone is not exact"
    );
    assert_eq!(cone.airtight, 0, "Solid=No must leave the cone open");
    assert_eq!(
        inspect(&surface("revolve_quarter")).airtight,
        0,
        "a 90-degree revolve stays open"
    );

    let fixtures = fixtures();
    let recipe = serde_json::to_vec(&fixtures["revolve_started_at_90"]).unwrap();
    let rotated = replay_recipe(&recipe, 0).expect("start-angle revolve replays");
    let mut b = [0.0; 6];
    let status = unsafe {
        narwhal_occt_adapter_tight_bbox(rotated.as_ptr(), rotated.len(), 0, b.as_mut_ptr())
    };
    assert_eq!(status, 0);
    assert!(
        b[3] < 1e-3 && b[1] > -1e-3 && b[0] < -9.99,
        "start angle ignored: {b:?}"
    );

    let bulge = surface("revolve_arc");
    let stretched = moved_rim(&bulge, [5.0, 0.0, 8.0], [0.0, 0.0, 1.0]);
    let d = distance_to(&stretched, [9.0, 0.0, 4.0]);
    assert!(d < 0.6, "revolved arc lost its bulge ({d})");

    let bent = surface("pipe_open");
    let end = [
        [40.0, 0.0, 2.0],
        [40.0, 0.0, -2.0],
        [40.0, 2.0, 0.0],
        [40.0, -2.0, 0.0],
    ]
    .into_iter()
    .find(|&p| distance_to(&bent, p) < 1e-6)
    .expect("pipe end on its rim");
    for vector in [[0.0, 0.0, -0.5], [1.0, 0.0, 0.0]] {
        let tube = moved_rim(&bent, end, vector);
        let middle = distance_to(&tube, [20.0, 10.0, 0.0]);
        assert!(
            (middle - 2.0).abs() < 0.3,
            "bent pipe straightened {vector:?}: {middle}"
        );
    }
}
