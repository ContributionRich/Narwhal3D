//! Bug #110: every point, edge and face of an extruded multi-arc profile must move.
//!
//! The captured model is an extrusion of an eight-segment profile: a circle split into two
//! arcs (meeting tangentially), straight sides and a cubic lobe, so its caps have EIGHT
//! edges. MEASURED before the fix: every move with a component across the cap plane was
//! refused -- 96 of the 300 checked moves -- because only caps of up to six edges were
//! rebuilt. Once eight-edge caps were admitted three more defects surfaced, each exposed by
//! this matrix: tangent arcs given opposite slopes at a lifted split vertex (a crease), a
//! ramped rational arc missing its cap by 2.2e-3 mm at its double knot, and a translated
//! rational arc failing its own identity test through an inexact length integral.
//!
//! All 50 parts, +-X/+-Y/+-Z at 5 mm and +-Z at 25 mm: every move must succeed, stay
//! valid, airtight and unfolded, and finish quickly. (Formerly `spike/test_bug110.py`,
//! which measured the same through the Python OCP bindings.)

use crate::recipe::replay_recipe;
use crate::{
    narwhal_geometry_core_inspect_brep, narwhal_geometry_core_move_component_brep,
    NarwhalBrepInspectionV1, NarwhalLocalMoveCertificateV3,
};
use std::ptr;
use std::time::Instant;

extern "C" {
    fn narwhal_occt_adapter_bspline_face_quality(
        data: *const u8,
        length: usize,
        grid: u32,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

const BUG110_RECIPE: &str = r#"{
 "kind": "extrusion", "both": false, "solid": true, "dir": [0.0, 0.0, 44.98903160016964],
 "profile": {"ctype": "polycurve", "segments": [
  {"ctype": "arc", "center": [91.60841830762207, 104.26252117287306, 0.0],
   "radius": 52.36656075662252, "normal": [0.0, 0.0, 1.0],
   "xaxis": [-0.6200245897089471, -0.7845823781836115, 0.0],
   "start": 0.0, "end": 2.2395703707527166},
  {"ctype": "arc", "center": [91.60841830762207, 104.26252117287306, 0.0],
   "radius": 52.36656075662252, "normal": [0.0, 0.0, 1.0],
   "xaxis": [1.0, 0.0, 0.0], "start": 0.0, "end": 3.6407810232491795},
  {"ctype": "polyline", "points": [[45.632076217226285, 79.19396211049506, 0.0],
                                   [-65.80825076615129, 79.19396211049502, 0.0],
                                   [-65.80825076615129, 27.192013178990976, 0.0]]},
  {"ctype": "polyline", "points": [[-65.80825076615129, 27.192013178990976, 0.0],
                                   [-34.506508389794206, 27.192013178990976, 0.0]]},
  {"ctype": "nurbs", "degree": 3, "periodic": false,
   "weights": [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
   "knots": [-6.261722392999202, -6.261722392999202, -6.261722392999202,
             -6.0, -5.0, -4.0, -3.0,
             -2.6686419209164414, -2.6686419209164414, -2.6686419209164414],
   "poles": [[-34.506508389794206, 27.192013178990976, 0.0],
             [-37.71640343692346, 23.166652612828834, 0.0],
             [-51.174893262019, 2.7102911468990163, 0.0],
             [-51.13679486911738, -27.561601156379723, 0.0],
             [6.149856511277747, -48.954101066615664, 0.0],
             [37.86417150340613, -3.9854711529905282, 0.0],
             [29.918259242830715, 21.522836117669193, 0.0],
             [26.840992725596244, 27.192013178990976, 0.0]]},
  {"ctype": "polyline", "points": [[26.840992725596244, 27.192013178990976, 0.0],
                                   [59.13986296002858, 27.192013178990976, 0.0],
                                   [59.13986296002858, 63.17664039714556, 0.0]]}
 ]}
}"#;

pub(crate) fn inspect(bytes: &[u8]) -> NarwhalBrepInspectionV1 {
    let mut result = NarwhalBrepInspectionV1::default();
    let status =
        unsafe { narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut result) };
    assert_eq!(status, 0, "inspection failed");
    result
}

/// Per BSpline face: [U degree, V degree, Jacobian ratio, worst normal turn (deg), low Z,
/// high Z, IN samples, area] -- see `surface_quality.inc`.
pub(crate) fn bspline_face_quality(bytes: &[u8], grid: u32) -> Vec<[f64; 8]> {
    let mut required = 0_usize;
    let status = unsafe {
        narwhal_occt_adapter_bspline_face_quality(
            bytes.as_ptr(),
            bytes.len(),
            grid,
            ptr::null_mut(),
            0,
            &mut required,
        )
    };
    assert!(status == 0 || status == 1, "face quality failed: {status}");
    let mut out = vec![0.0; required];
    let status = unsafe {
        narwhal_occt_adapter_bspline_face_quality(
            bytes.as_ptr(),
            bytes.len(),
            grid,
            out.as_mut_ptr(),
            out.len(),
            &mut required,
        )
    };
    assert_eq!(status, 0, "face quality failed");
    out.chunks_exact(8)
        .map(|row| row.try_into().unwrap())
        .collect()
}

/// The moved bytes, or the refusal status and certificate.
pub(crate) fn try_move(
    input: &[u8],
    kind: u32,
    index: u64,
    vector: [f64; 3],
) -> Result<Vec<u8>, String> {
    let mut certificate = NarwhalLocalMoveCertificateV3::default();
    let call = |output: *mut u8, capacity: usize, cert: &mut NarwhalLocalMoveCertificateV3| unsafe {
        narwhal_geometry_core_move_component_brep(
            input.as_ptr(),
            input.len(),
            kind,
            index,
            vector[0],
            vector[1],
            vector[2],
            output,
            capacity,
            cert,
        )
    };
    let required = call(ptr::null_mut(), 0, &mut certificate);
    if required <= 0 {
        return Err(format!("refused {required}: {certificate:?}"));
    }
    let mut output = vec![0_u8; required as usize];
    let written = call(output.as_mut_ptr(), output.len(), &mut certificate);
    if written != required {
        return Err(format!("write returned {written}: {certificate:?}"));
    }
    Ok(output)
}

#[test]
#[ignore = "400 exact moves (~20 CPU-minutes); run_tests.sh runs it in the solo movability group"]
fn bug110_multi_arc_extrusion_moves_every_part() {
    let shape = replay_recipe(BUG110_RECIPE.as_bytes(), 0).expect("fixture replays");
    let facts = inspect(&shape);
    let counts = [facts.face_count, facts.edge_count, facts.vertex_count];
    assert_eq!(counts, [10, 24, 16]);
    let (mut failures, mut moves, mut slowest) = (Vec::new(), 0, 0.0_f64);
    // Every direction at 5 mm; across the cap plane (where every refusal was) also at 25 mm.
    for (step, axes) in [(5.0, &[0_usize, 1, 2][..]), (25.0, &[2][..])] {
        for (kind, code) in [("vertex", 3_u32), ("edge", 2), ("face", 1)] {
            let count = counts[(code - 1) as usize];
            for index in 1..=count {
                for &axis in axes {
                    for sign in [1.0, -1.0] {
                        let mut vector = [0.0; 3];
                        vector[axis] = sign * step;
                        let started = Instant::now();
                        let result = try_move(&shape, code, index, vector);
                        let elapsed = started.elapsed().as_secs_f64();
                        slowest = slowest.max(elapsed);
                        moves += 1;
                        let label = format!("{kind} {index} {vector:?}");
                        let moved = match result {
                            Ok(moved) => moved,
                            Err(detail) => {
                                failures.push(format!("{label}: {detail}"));
                                continue;
                            }
                        };
                        let after = inspect(&moved);
                        let worst = bspline_face_quality(&moved, 15)
                            .iter()
                            .filter(|row| row[6] > 0.0)
                            .map(|row| row[2])
                            .fold(1.0_f64, f64::min);
                        if after.valid != 1 || after.airtight != 1 {
                            failures.push(format!("{label}: invalid or open result"));
                        } else if worst < 0.05 {
                            failures.push(format!("{label}: a rebuilt face folds ({worst:.4})"));
                        } else if elapsed > 4.0 {
                            failures.push(format!("{label}: took {elapsed:.2}s"));
                        }
                    }
                }
            }
        }
    }
    assert_eq!(moves, 400);
    // Geometry failures first: a slow move under a loaded machine must not hide them.
    let (slow, geometry): (Vec<_>, Vec<_>) = failures.iter().partition(|f| f.contains(": took "));
    assert!(
        geometry.is_empty(),
        "{} of {moves} moves failed:\n{}",
        geometry.len(),
        geometry[..geometry.len().min(20)]
            .iter()
            .map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        slow.is_empty(),
        "{} of {moves} moves were slow (slowest {slowest:.2}s):\n{}",
        slow.len(),
        slow[..slow.len().min(20)]
            .iter()
            .map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}
