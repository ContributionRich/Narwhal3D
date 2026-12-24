//! Independent acceptance oracle for exact topology-local B-rep moves.
//!
//! `cpp/local_move_oracle.inc` judges a moved solid against its parent with stock OCCT reads
//! only (formerly the Python/OCP `spike/local_brep_move_oracle.py`). The tests below are the
//! former `spike/test_local_brep_move_oracle.py`: the oracle accepts native moves over the
//! qualification matrix, rejects the opposite-sign move and every negative control, and the
//! native move contract (continuity, signatures, map order, face normals, tolerances) holds.
//!
//! The C ABI export is test-only (feature `test-fixtures`): the host suites
//! `spike/test_bug10[345]*.py`, `test_move_regression_07.py` and
//! `test_native_local_brep_replay.py` call it through `spike/local_brep_move_oracle.py`.

use crate::*;

extern "C" {
    fn narwhal_occt_adapter_local_move_oracle(
        op: u32,
        a: *const u8,
        a_length: usize,
        b: *const u8,
        b_length: usize,
        kind: u32,
        index: u32,
        params: *const f64,
        param_count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Oracle query `op` (see `cpp/local_move_oracle.inc`): returns the number of doubles
/// required, writing them when `capacity` holds them all; negative on error.
///
/// # Safety
/// `a` (and `b` when nonzero length) readable, `params` holds `param_count` doubles, `out`
/// writable for `capacity` doubles (or null with 0). Spans must not overlap.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_local_move_oracle_v1(
    op: u32,
    a: *const u8,
    a_length: usize,
    b: *const u8,
    b_length: usize,
    kind: u32,
    index: u32,
    params: *const f64,
    param_count: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    const MAX_VALUES: usize = 1 << 24;
    if a_length == 0
        || a_length > MAX_BUFFER_BYTES
        || b_length > MAX_BUFFER_BYTES
        || param_count > 5
        || capacity > MAX_VALUES
        || !span_metadata_is_valid(a, a_length)
        || (b_length != 0 && !span_metadata_is_valid(b, b_length))
        || (param_count != 0 && !span_metadata_is_valid(params, param_count))
        || (capacity != 0
            && (!span_metadata_is_valid(out.cast_const(), capacity)
                || spans_overlap(a, a_length, out.cast(), capacity * 8)))
        || (capacity == 0 && !out.is_null())
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let b = if b_length == 0 { std::ptr::null() } else { b };
    let params = if param_count == 0 {
        std::ptr::null()
    } else {
        params
    };
    let mut required = 0usize;
    let status = unsafe {
        narwhal_occt_adapter_local_move_oracle(
            op,
            a,
            a_length,
            b,
            b_length,
            kind,
            index,
            params,
            param_count,
            out,
            capacity,
            &mut required,
        )
    };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_VALUES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_mesh::{face_plane, incidence, subshapes};
    use crate::recipe::replay_recipe;
    use crate::recipe_bevels::subobject_signature_json;
    use narwhal_detmath::DetMath;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    extern "C" {
        fn narwhal_occt_adapter_local_move_oracle_polygon_face(
            xy: *const f64,
            count: usize,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
    }

    const FACE: u32 = 1;
    const EDGE: u32 = 2;
    const VERTEX: u32 = 3;
    const REPRESENTATIVES: [(u32, u32); 5] =
        [(FACE, 2), (EDGE, 20), (EDGE, 5), (VERTEX, 1), (VERTEX, 11)];
    const VECTOR: [f64; 3] = [0.5, 0.0, 0.0];
    const VERDICTS: [&str; 8] = [
        "airtight",
        "topology",
        "selected",
        "containment",
        "unchanged",
        "face_subset",
        "positive_volume",
        "self_intersection",
    ];
    // GeomAbs_SurfaceType values
    const PLANE: f64 = 0.0;
    const CYLINDER: f64 = 1.0;
    const SPHERE: f64 = 3.0;

    fn query(op: u32, a: &[u8], b: &[u8], kind: u32, index: u32, params: &[f64]) -> Vec<f64> {
        let call = |out: *mut f64, capacity: usize, required: &mut usize| unsafe {
            narwhal_occt_adapter_local_move_oracle(
                op,
                a.as_ptr(),
                a.len(),
                if b.is_empty() {
                    std::ptr::null()
                } else {
                    b.as_ptr()
                },
                b.len(),
                kind,
                index,
                params.as_ptr(),
                params.len(),
                out,
                capacity,
                required,
            )
        };
        let mut required = 0;
        let status = call(std::ptr::null_mut(), 0, &mut required);
        assert!(
            status == ADAPTER_OK || status == ADAPTER_BUFFER_TOO_SMALL,
            "oracle op {op} failed ({status})"
        );
        let mut out = vec![0.0; required];
        let mut again = 0;
        assert_eq!(call(out.as_mut_ptr(), out.len(), &mut again), ADAPTER_OK);
        assert_eq!(again, required);
        out
    }

    fn verdicts(before: &[u8], after: &[u8], kind: u32, index: u32, v: [f64; 3]) -> Vec<bool> {
        query(1, before, after, kind, index, &[v[0], v[1], v[2]])
            .iter()
            .map(|&x| x == 1.0)
            .collect()
    }

    fn validate(before: &[u8], after: &[u8], kind: u32, index: u32, v: [f64; 3]) -> bool {
        let found = verdicts(before, after, kind, index, v);
        if !found.iter().all(|&x| x) {
            let named: Vec<_> = VERDICTS.iter().zip(&found).collect();
            eprintln!("    oracle detail {kind}:{index} {v:?}: {named:?}");
        }
        found.iter().all(|&x| x)
    }

    fn part_matches(a: &[u8], ai: u32, b: &[u8], bi: u32, kind: u32, v: [f64; 3], t: f64) -> bool {
        query(4, a, b, kind, ai, &[v[0], v[1], v[2], t, bi as f64])[0] == 1.0
    }

    fn measure(shape: &[u8]) -> (f64, BTreeMap<u64, usize>) {
        let values = query(10, shape, &[], 0, 0, &[]);
        let mut types = BTreeMap::new();
        for kind in &values[1..] {
            *types.entry(*kind as u64).or_default() += 1;
        }
        (values[0], types)
    }

    fn types(pairs: &[(f64, usize)]) -> BTreeMap<u64, usize> {
        pairs.iter().map(|&(k, n)| (k as u64, n)).collect()
    }

    fn replay(recipe: &Value) -> Vec<u8> {
        replay_recipe(recipe.to_string().as_bytes(), 0).expect("fixture recipe replays")
    }

    /// Box 20x10x33.8393, edge 4 filleted, then edge 13 filleted.
    fn parent_recipe(scale: f64, xform: Option<[f64; 16]>) -> Value {
        let mut recipe = json!({"kind": "fillet", "size": scale, "edges": [13],
            "a": {"kind": "fillet", "size": scale, "edges": [4],
                  "a": {"kind": "box", "dx": 20.0 * scale, "dy": 10.0 * scale,
                        "dz": 33.8393 * scale}}});
        if let Some(matrix) = xform {
            recipe["xform"] = json!(matrix);
        }
        recipe
    }

    fn parent(scale: f64, xform: Option<[f64; 16]>) -> Vec<u8> {
        replay(&parent_recipe(scale, xform))
    }

    enum Moved {
        Ok(Vec<u8>),
        Refused(String),
        Error(i64),
    }

    impl Moved {
        fn bytes(self) -> Vec<u8> {
            match self {
                Moved::Ok(bytes) => bytes,
                Moved::Refused(detail) => panic!("native move refused: {detail}"),
                Moved::Error(code) => panic!("native move failed ({code})"),
            }
        }
    }

    /// The production path the application takes: an edit session, COMMIT validation.
    fn native_move(shape: &[u8], kind: u32, index: u32, v: [f64; 3]) -> Moved {
        let mut handle = 0u64;
        assert_eq!(
            unsafe {
                narwhal_geometry_core_edit_session_import(shape.as_ptr(), shape.len(), &mut handle)
            },
            0
        );
        let call = |out: *mut u8, cap: usize, certificate: &mut NarwhalLocalMoveCertificateV3| unsafe {
            narwhal_geometry_core_edit_session_move_mode(
                handle,
                VALIDATION_COMMIT,
                kind,
                index as u64,
                v[0],
                v[1],
                v[2],
                out,
                cap,
                certificate,
            )
        };
        let mut certificate = NarwhalLocalMoveCertificateV3::default();
        let required = call(std::ptr::null_mut(), 0, &mut certificate);
        let outcome = |status: i64, certificate: &NarwhalLocalMoveCertificateV3| {
            if certificate.refusal_reason != 0 || matches!(status, -7 | -8) {
                Moved::Refused(format!("reason {}", certificate.refusal_reason))
            } else {
                Moved::Error(status)
            }
        };
        let result = if required <= 0 {
            outcome(required, &certificate)
        } else {
            let mut out = vec![0u8; required as usize];
            let mut certificate = NarwhalLocalMoveCertificateV3::default();
            let written = call(out.as_mut_ptr(), out.len(), &mut certificate);
            if written != required || certificate.status != 0 {
                outcome(written.min(certificate.status as i64), &certificate)
            } else {
                Moved::Ok(out)
            }
        };
        assert_eq!(narwhal_geometry_core_edit_session_release(handle), 0);
        result
    }

    fn polygon_face(xy: &[(f64, f64)]) -> Vec<u8> {
        let flat: Vec<f64> = xy.iter().flat_map(|&(x, y)| [x, y]).collect();
        let call = |out: *mut u8, cap: usize, required: &mut usize| unsafe {
            narwhal_occt_adapter_local_move_oracle_polygon_face(
                flat.as_ptr(),
                xy.len(),
                out,
                cap,
                required,
            )
        };
        let mut required = 0;
        call(std::ptr::null_mut(), 0, &mut required);
        let mut out = vec![0u8; required];
        assert_eq!(call(out.as_mut_ptr(), out.len(), &mut required), ADAPTER_OK);
        out
    }

    fn translation(v: [f64; 3]) -> [f64; 16] {
        [
            1., 0., 0., v[0], 0., 1., 0., v[1], 0., 0., 1., v[2], 0., 0., 0., 1.,
        ]
    }

    fn rotation31() -> ([f64; 16], [f64; 3]) {
        let (s, c) = 31f64.to_radians().dsin_cos();
        (
            [c, -s, 0., 7., s, c, 0., -4., 0., 0., 1., 2., 0., 0., 0., 1.],
            [c * 0.5, s * 0.5, 0.0],
        )
    }

    fn signature(shape: &[u8], component: u32, index: u64) -> Value {
        serde_json::from_slice(&subobject_signature_json(shape, component, index).unwrap()).unwrap()
    }

    fn continuity(shape: &[u8]) -> Value {
        signature(shape, 4, 0)
    }

    /// The oracle's source names no production helper or construction algorithm: it must
    /// share nothing with the C++ local-move producer it judges.
    #[test]
    fn oracle_source_is_independent_of_the_producer() {
        let source = include_str!("../cpp/local_move_oracle.inc");
        let code: String = source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for forbidden in [
            "map_shapes(",
            "ShapeMap ",
            "local_tolerances",
            "serialize_shape",
            "read_shape",
            "move_component",
            "edit_session",
            "canonical_walked",
            "BRepOffsetAPI_MakeFilling",
            "BRepFill_Filling",
            "BRepMesh_",
            "Triangulation(",
            "GeomFill_",
            "GeomConvert_CompCurveToBSplineCurve",
            "BRepBuilderAPI_MakeSolid",
            "BRepBuilderAPI_Sewing",
            "ShapeFix_",
        ] {
            assert!(!code.contains(forbidden), "oracle uses {forbidden}");
        }
        // Every OCCT call it makes is a stock one: no unqualified adapter function.
        assert!(code.contains("namespace local_move_oracle"));
    }

    // MEASURED with the current core: explicit native refusals at the 1e-3 micro scale.
    const KNOWN_NATIVE_REFUSALS: [(u32, u32); 3] = [(FACE, 2), (EDGE, 5), (VERTEX, 1)];

    #[test]
    fn oracle_accepts_native_moves_over_the_matrix_and_rejects_the_opposite_sign() {
        let mut cases: Vec<(String, Vec<u8>, [f64; 3], bool)> = Vec::new();
        let base = parent(1.0, None);
        for axis in 0..3 {
            for sign in [1.0, -1.0] {
                let mut v = [0.0; 3];
                v[axis] = sign * 0.5;
                cases.push(("scale 1".into(), base.clone(), v, false));
            }
        }
        for scale in [1e-3, 1e3] {
            cases.push((
                format!("scale {scale}"),
                parent(scale, None),
                [0.5 * scale, 0., 0.],
                scale < 1.0,
            ));
        }
        let (matrix, along) = rotation31();
        cases.push(("rotated".into(), parent(1.0, Some(matrix)), along, false));
        let mut accepted = 0;
        for (tag, shape, v, micro) in &cases {
            for (kind, index) in REPRESENTATIVES {
                let label = format!("{tag} native {kind}:{index} {v:?}");
                let moved = native_move(shape, kind, index, *v);
                if *micro && KNOWN_NATIVE_REFUSALS.contains(&(kind, index)) {
                    assert!(
                        matches!(moved, Moved::Refused(_)),
                        "{label} must be an explicit refusal"
                    );
                    continue;
                }
                let moved = moved.bytes();
                assert!(validate(shape, &moved, kind, index, *v), "{label} accepted");
                accepted += 1;
                if tag == "scale 1" && *v == VECTOR {
                    let opposite = native_move(shape, kind, index, [-v[0], -v[1], -v[2]]).bytes();
                    assert!(
                        !validate(shape, &opposite, kind, index, *v),
                        "{label}: opposite sign rejected"
                    );
                }
            }
        }
        assert_eq!(accepted, 6 * 5 + 2 + 5 + 5);
    }

    #[test]
    fn negative_controls_fail_the_verdict_they_target() {
        let base = parent(1.0, None);
        let fails = |before: &[u8], after: &[u8], kind, index, v, verdict: &str, label: &str| {
            let found = verdicts(before, after, kind, index, v);
            let at = VERDICTS.iter().position(|&n| n == verdict).unwrap();
            assert!(
                !found[at] && !validate(before, after, kind, index, v),
                "{label} fails {verdict}"
            );
        };
        for (kind, index) in [(FACE, 2), (EDGE, 20), (VERTEX, 1)] {
            fails(
                &base,
                &base,
                kind,
                index,
                VECTOR,
                "selected",
                "unmoved part claimed as moved",
            );
        }
        assert!(
            !part_matches(&base, 1, &base, 2, FACE, VECTOR, 0.0),
            "a different face is not a translated match"
        );
        let shifted = replay(&{
            let mut r = parent_recipe(1.0, None);
            r["xform"] = json!(translation(VECTOR));
            r
        });
        fails(
            &base,
            &shifted,
            FACE,
            2,
            VECTOR,
            "unchanged",
            "whole-solid translation as a local face move",
        );
        let sphere = replay(&json!({"kind": "sphere", "radius": 2.0}));
        let octahedron = replay(&json!({"kind": "polyhedron", "vertices": [
            [2, 0, 0], [-2, 0, 0], [0, 2, 0], [0, -2, 0], [0, 0, 2], [0, 0, -2]], "faces": [
            [[1, 3, 5]], [[3, 2, 5]], [[2, 4, 5]], [[4, 1, 5]],
            [[3, 1, 6]], [[2, 3, 6]], [[4, 2, 6]], [[1, 4, 6]]]}));
        fails(
            &sphere,
            &octahedron,
            FACE,
            1,
            [0.0; 3],
            "topology",
            "faceted octahedron for a sphere",
        );
        let open_shell = replay(&json!({"kind": "polyhedron", "open": true, "vertices": [
            [2.0, 0, 0], [-2.0, 0, 0], [0, 2.0, 0], [0, -2.0, 0], [0, 0, 2.0]], "faces": [
            [[1, 2, 3]], [[2, 4, 5]], [[3, 4, 1]], [[1, 4, 2]], [[2, 3, 5]]]}));
        assert!(
            !verdicts(&open_shell, &open_shell, VERTEX, 1, [0.0; 3])[0],
            "an open shell fails airtight"
        );
        let small = replay(&json!({"kind": "box", "dx": 20.0, "dy": 10.0, "dz": 33.8393}));
        let tall = replay(&json!({"kind": "box", "dx": 20.0, "dy": 10.0, "dz": 40.0}));
        fails(
            &small,
            &tall,
            FACE,
            1,
            VECTOR,
            "containment",
            "same-topology damage outside the face",
        );
        // Equal area, and every sample of the square lies on the notched face (a notch and an
        // equal bump fall between boundary samples): only candidate->old direction fails.
        let square = polygon_face(&[(0., 0.), (10., 0.), (10., 10.), (0., 10.)]);
        let notched = polygon_face(&[
            (0., 0.),
            (0.2, 0.),
            (0.2, 0.1),
            (0.6, 0.1),
            (0.6, 0.),
            (10., 0.),
            (10., 10.),
            (0.6, 10.),
            (0.6, 10.1),
            (0.2, 10.1),
            (0.2, 10.),
            (0., 10.),
        ]);
        assert!(
            !part_matches(&square, 1, &notched, 1, FACE, [0.0; 3], 1e-7),
            "an equal-area face covering every sample is still rejected (both directions)"
        );
        // ...and the same face against itself is accepted, so the rejection is not vacuous.
        assert!(part_matches(&square, 1, &square, 1, FACE, [0.0; 3], 1e-7));
        let (_, face_kinds) = (0, query(10, &base, &[], 0, 0, &[]));
        let curved = face_kinds[1..].iter().position(|&k| k == CYLINDER).unwrap() as u32 + 1;
        let reach = query(5, &base, &[], 0, curved, &[0., 0., 0., 0., 0.05]);
        assert!(
            reach[0] >= 9.0,
            "face samples reach a curved fillet's interior ({reach:?})"
        );
    }

    // MEASURED: identical for native and the retired Python fallback.
    fn continuity_after_x(kind: u32, index: u32) -> Value {
        match (kind, index) {
            (FACE, 2) => json!({"C0": 18, "C1": 1, "G1": 2}),
            (EDGE, 20) => json!({"C0": 13, "C1": 1, "G1": 7}),
            (EDGE, 5) => json!({"C0": 19, "G1": 2}),
            (VERTEX, 1) => json!({"C0": 17, "G1": 4}),
            _ => json!({"C0": 13, "C1": 1, "G1": 7}),
        }
    }
    const NORMAL_JUMP_LIMIT: f64 = 2e-6; // radians

    #[test]
    fn native_move_contract_holds() {
        let base = parent(1.0, None);
        let (_, kinds) = measure(&base);
        assert_eq!(kinds, types(&[(PLANE, 6), (CYLINDER, 3), (SPHERE, 1)]));
        assert!(
            verdicts(&base, &base, VERTEX, 1, [0.0; 3])[0],
            "owner solid is airtight"
        );
        assert_eq!(continuity(&base), json!({"C0": 12, "G1": 9}));
        let mut measured = 0;
        for (kind, index) in REPRESENTATIVES {
            let moved = native_move(&base, kind, index, VECTOR).bytes();
            assert_eq!(
                continuity(&moved),
                continuity_after_x(kind, index),
                "{kind}:{index}"
            );
            let vectors: &[[f64; 3]] = if matches!((kind, index), (EDGE, 20) | (VERTEX, 11)) {
                &[VECTOR, [-0.5, 0., 0.], [0., 0., 0.5], [0., 0., -0.5]]
            } else {
                &[VECTOR]
            };
            for v in vectors {
                let moved = native_move(&base, kind, index, *v).bytes();
                let jumps = query(6, &moved, &[], 0, 0, &[]);
                measured += jumps.len();
                let worst = jumps.iter().cloned().fold(0.0, f64::max);
                assert!(
                    worst <= NORMAL_JUMP_LIMIT,
                    "{kind}:{index} {v:?}: knot crease {worst:e}"
                );
            }
        }
        assert!(measured > 0, "knot smoothness was actually measured");
        for v in [[0., 0.5, 0.], [0., -0.5, 0.]] {
            let moved = native_move(&base, FACE, 2, v).bytes();
            assert_eq!(
                continuity(&moved),
                json!({"C0": 17, "C1": 2, "G1": 2}),
                "face2 {v:?}"
            );
        }
        assert_eq!(signature(&base, 1, 6)["adjacency"]["degenerated"], json!(1));
        // The corner sphere's pole. MEASURED: the official kernel finds no exact candidate
        // and refuses; the patched kernel (default) builds one, which the independent
        // oracle accepts in full, with no knot crease in its rebuilt faces.
        let pole = native_move(&base, VERTEX, 8, VECTOR);
        if cfg!(occt_patched) {
            let moved = pole.bytes();
            assert!(
                validate(&base, &moved, VERTEX, 8, VECTOR),
                "vertex8 pole move accepted"
            );
            assert_eq!(
                measure(&moved).1,
                types(&[(PLANE, 6), (CYLINDER, 1), (6.0, 3)])
            );
            let worst = query(6, &moved, &[], 0, 0, &[])
                .iter()
                .cloned()
                .fold(0.0, f64::max);
            assert!(worst <= NORMAL_JUMP_LIMIT, "vertex8: knot crease {worst:e}");
        } else {
            assert!(
                matches!(pole, Moved::Refused(_)),
                "vertex8 (changed degenerate pole) refuses"
            );
        }
        let cylinder = replay(&json!({"kind": "cylinder", "radius": 2.0, "height": 5.0}));
        let faces = subshapes(&cylinder, FACE).unwrap();
        let cap = faces
            .iter()
            .position(|f| face_plane(f).unwrap().is_some())
            .unwrap() as u32
            + 1;
        let moved = native_move(&cylinder, FACE, cap, [0., 0., 0.5]).bytes();
        let (volume, kinds) = measure(&moved);
        let (before, _) = measure(&cylinder);
        assert!(validate(&cylinder, &moved, FACE, cap, [0., 0., 0.5]));
        assert_eq!(kinds, types(&[(CYLINDER, 1), (PLANE, 2)]));
        assert!((volume - before - std::f64::consts::PI * 4.0 * 0.5).abs() <= 1e-9);
        for scale in [1e-3, 1.0, 1e3] {
            let t = signature(&parent(scale, None), 0, 0);
            let (compare, build, sew) = (
                t["compare"].as_f64().unwrap(),
                t["build"].as_f64().unwrap(),
                t["sew"].as_f64().unwrap(),
            );
            assert!(
                0.0 < compare && compare < build && build <= sew,
                "scale {scale}: {t}"
            );
        }
    }

    /// Production's unique faces/edges/vertices follow the oracle's own TopExp::MapShapes
    /// order part for part, and incidence walks a face's edges as OCCT does.
    #[test]
    fn production_ids_follow_the_map_shapes_order() {
        let boxed = replay(&json!({"kind": "box", "dx": 4.0, "dy": 3.0, "dz": 2.0}));
        let filleted = replay(&json!({"kind": "fillet", "edges": [1, 2], "size": 0.4,
            "a": {"kind": "box", "dx": 4.0, "dy": 3.0, "dz": 2.0}}));
        for solid in [&boxed, &filleted] {
            for kind in [FACE, EDGE, VERTEX] {
                let own = query(7, solid, &[], kind, 0, &[]);
                let parts = subshapes(solid, kind).unwrap();
                let production: Vec<f64> = parts
                    .iter()
                    .flat_map(|part| query(7, part, &[], kind, 0, &[]))
                    .collect();
                assert_eq!(production, own, "kind {kind}: production order differs");
            }
            let walked: Vec<u64> = query(8, solid, &[], 0, 1, &[])
                .iter()
                .map(|&x| x as u64)
                .collect();
            assert_eq!(incidence(solid, FACE, 1, EDGE).unwrap(), walked);
        }
        let mirrored = replay(&json!({"kind": "box", "dx": 4.0, "dy": 3.0, "dz": 2.0,
            "xform": [-1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]}));
        for solid in [&boxed, &mirrored] {
            let b = query(11, solid, &[], 0, 0, &[]);
            let centre = [(b[0] + b[3]) / 2., (b[1] + b[4]) / 2., (b[2] + b[5]) / 2.];
            // Half of a box's mapped faces are REVERSED, and a mirror makes every plane
            // left-handed: face_plane must still give the outward normal on all six.
            for part in subshapes(solid, FACE).unwrap() {
                let plane = face_plane(&part).unwrap().unwrap();
                let at = query(7, &part, &[], FACE, 0, &[]);
                let outward: f64 = (0..3).map(|i| plane[9 + i] * (at[i] - centre[i])).sum();
                assert!(outward > 0.0, "face_plane normal points inward");
            }
        }
    }

    #[test]
    fn oracle_refuses_bad_arguments() {
        let base = replay(&json!({"kind": "box", "dx": 1.0, "dy": 1.0, "dz": 1.0}));
        let mut required = 0usize;
        for (op, kind, index) in [(0, 1, 1), (12, 1, 1), (2, 0, 1), (2, 1, 7), (2, 1, 0)] {
            let status = unsafe {
                narwhal_occt_adapter_local_move_oracle(
                    op,
                    base.as_ptr(),
                    base.len(),
                    base.as_ptr(),
                    base.len(),
                    kind,
                    index,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut required,
                )
            };
            assert!(status < 0, "op {op} kind {kind} index {index} must refuse");
        }
        assert_eq!(query(3, &base, &[], 0, 0, &[]), vec![1e-7]);
        assert_eq!(query(9, &base, &[], 0, 0, &[]), vec![1.0]);
    }
}
