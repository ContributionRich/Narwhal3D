//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `MergeEdge` on an exact OCCT master. Only the picked pair of adjacent edges is
//! joined into one exact edge (UnifySameDomain with every other vertex kept); the faces,
//! their surfaces and every other edge are untouched. A pair that is not adjacent, meets a
//! third edge at its joint, bounds different faces or is kinked is refused
//! (`ERROR_POLICY_REFUSED`) -- never approximated.
//!
//! OURS: `SplitEdge`, its inverse: one edge divided at picked points into edges on the same
//! curve, shared by the same faces.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_merge_edges(
        input: *const u8,
        length: usize,
        a: u32,
        b: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_split_edge(
        input: *const u8,
        length: usize,
        edge: u32,
        points: *const f64,
        count: usize,
        tolerance: f64,
        format: u32,
        statuses: *mut u8,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The byte count of a finished two-pass adapter call, or its core error.
fn two_pass_result(status: i32, required: usize, capacity: usize) -> i64 {
    if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
        if required > MAX_BUFFER_BYTES {
            ERROR_LIMIT_EXCEEDED
        } else {
            required as i64
        }
    } else if status == ADAPTER_BUFFER_TOO_SMALL {
        ERROR_BUFFER_TOO_SMALL
    } else {
        adapter_error(status)
    }
}

/// The master `input` (BinTools) with edges `a` and `b` -- 0-based indices in
/// `TopExp::MapShapes(TopAbs_EDGE)` order -- joined into one, written as BinTools at
/// `format` (1..=4). Two-pass buffer contract as `delete_faces_v1`.
/// # Safety
/// `input` readable for `length` bytes; `output` writable for `capacity` bytes; the spans
/// must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_merge_edges_v1(
    input: *const u8,
    length: usize,
    a: u32,
    b: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_merge_edges(
                input,
                length,
                a,
                b,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        two_pass_result(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Most points one `split_edge_v1` call takes.
pub const MAX_SPLIT_POINTS: usize = 1024;

/// SplitEdge (OURS): the master `input` (BinTools) with edge `edge` (0-based index in
/// `TopExp::MapShapes(TopAbs_EDGE)` order) divided at the edge's points nearest `points`
/// (`count` xyz triples, 1..=[`MAX_SPLIT_POINTS`]), written as BinTools at `format` (1..=4).
/// Every piece is on the edge's own curve and pcurves and shared by the same faces.
/// `statuses[i]` says what became of point `i`: 0 used, 1 within `tolerance` of an end of the
/// edge (ignored), 2 farther than `tolerance` from the edge, 3 within `tolerance` of an
/// earlier point (ignored). Refused (`ERROR_POLICY_REFUSED`): a point off the edge, no point
/// left to split at, an edge without a 3D curve, an index out of range, and a result that
/// fails the exact validity check. Two-pass buffer contract as `delete_faces_v1`.
/// # Safety
/// `input` readable for `length` bytes, `points` for `3 * count` doubles; `statuses` writable
/// for `count` bytes, `output` for `capacity` bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_split_edge_v1(
    input: *const u8,
    length: usize,
    edge: u32,
    points: *const f64,
    count: usize,
    tolerance: f64,
    format: u32,
    statuses: *mut u8,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || count > MAX_SPLIT_POINTS
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    let bytes = count * 3 * std::mem::size_of::<f64>();
    if count == 0
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(points, 3 * count)
        || !span_metadata_is_valid(statuses.cast_const(), count)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(input, length, statuses, count)
        || spans_overlap(points.cast::<u8>(), bytes, statuses, count)
        || spans_overlap(points.cast::<u8>(), bytes, output, capacity)
        || spans_overlap(statuses.cast_const(), count, output, capacity)
        || !(1..=4).contains(&format)
        || !(tolerance > 0.0 && tolerance.is_finite())
        || unsafe { std::slice::from_raw_parts(points, 3 * count) }
            .iter()
            .any(|v| !v.is_finite())
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_split_edge(
                input,
                length,
                edge,
                points,
                count,
                tolerance,
                format,
                statuses,
                output,
                capacity,
                &mut required,
            )
        };
        two_pass_result(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

extern "C" {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn narwhal_occt_adapter_merge_edges_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a MergeEdge input with one split edge, BinTools v3 -- kind 0
/// a 2x3x4 box with its (0,0,0)-(2,0,0) edge split at x=0.5. Returns the byte count
/// (with `capacity == 0`: the size needed) or a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_merge_edges_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 4 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, output, capacity, &mut required) };
    if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
        required as i64
    } else {
        adapter_error(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
    use std::ptr;

    extern "C" {
        fn narwhal_occt_adapter_edge_count(input: *const u8, length: usize) -> i32;
        fn narwhal_occt_adapter_wire_order_breaks(input: *const u8, length: usize) -> i32;
    }

    fn fixture(kind: u32) -> Vec<u8> {
        let mut n = 0;
        unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, ptr::null_mut(), 0, &mut n) };
        let mut b = vec![0u8; n];
        assert_eq!(
            unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, b.as_mut_ptr(), n, &mut n) },
            0
        );
        b
    }

    fn edges(b: &[u8]) -> i32 {
        unsafe { narwhal_occt_adapter_edge_count(b.as_ptr(), b.len()) }
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
            },
            0
        );
        out
    }

    fn merge(b: &[u8], a: u32, c: u32) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_merge_edges_v1(b.as_ptr(), b.len(), a, c, 3, out, cap)
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
    }

    /// The first pair (i, j) the op accepts, with every refused pair counted.
    fn mergeable_pairs(b: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
        let n = edges(b) as u32;
        let mut found = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                if let Ok(out) = merge(b, i, j) {
                    found.push((i, j, out));
                }
            }
        }
        found
    }

    /// Faces by type, bounds and volume must not change; only the edge count drops by one.
    fn assert_same_geometry(before: &[u8], after: &[u8]) {
        let (s0, s1) = (summary(before), summary(after));
        assert_eq!(
            s0[..15],
            s1[..15],
            "shape kind, validity, airtightness and face types"
        );
        for k in 15..22 {
            if s0[k].is_nan() {
                assert!(s1[k].is_nan());
            } else {
                assert!(
                    (s0[k] - s1[k]).abs() <= 1e-9 * s0[k].abs().max(1.0),
                    "value {k}"
                );
            }
        }
        assert_eq!(s0[22], s1[22], "face count");
        assert_eq!(edges(after), edges(before) - 1, "exactly one edge fewer");
    }

    const PLANE: usize = 3;
    const CYLINDER: usize = 4;

    #[test]
    fn a_split_box_edge_merges_back_to_twelve_edges_airtight() {
        let source = fixture(0);
        assert_eq!(edges(&source), 13);
        let pairs = mergeable_pairs(&source);
        assert_eq!(pairs.len(), 1, "only the split pair can merge");
        let merged = &pairs[0].2;
        assert_same_geometry(&source, merged);
        let s = summary(merged);
        assert_eq!((s[1], s[2], s[PLANE], s[22]), (1.0, 1.0, 6.0, 6.0));
        assert!((s[21] - 24.0).abs() < 1e-9, "volume unchanged");
        assert_eq!(mergeable_pairs(merged).len(), 0, "already merged");
    }

    #[test]
    fn a_face_with_a_split_side_goes_from_five_edges_to_four() {
        let source = fixture(1);
        assert_eq!(edges(&source), 5);
        let pairs = mergeable_pairs(&source);
        assert_eq!(pairs.len(), 1);
        assert_same_geometry(&source, &pairs[0].2);
        assert_eq!(edges(&pairs[0].2), 4);
    }

    #[test]
    fn merging_one_split_side_leaves_the_other_split_side_alone() {
        let source = fixture(4);
        assert_eq!(edges(&source), 6);
        let pairs = mergeable_pairs(&source);
        assert_eq!(pairs.len(), 2, "each split side is its own pair");
        for (_, _, merged) in &pairs {
            assert_same_geometry(&source, merged);
            assert_eq!(
                mergeable_pairs(merged).len(),
                1,
                "the other side is still split"
            );
        }
    }

    #[test]
    fn a_split_cylinder_rim_merges_and_keeps_its_exact_cylinder_face() {
        let source = fixture(2);
        let before = edges(&source);
        let pairs = mergeable_pairs(&source);
        assert_eq!(
            pairs.len(),
            1,
            "only the split rim pair; the seam vertex is kept"
        );
        let merged = &pairs[0].2;
        assert_same_geometry(&source, merged);
        let s = summary(merged);
        assert_eq!((s[2], s[CYLINDER], s[PLANE]), (1.0, 1.0, 2.0));
        assert_eq!(edges(merged), before - 1);
    }

    #[test]
    fn kinked_repeated_out_of_range_and_garbage_are_refused() {
        let l_shape = fixture(3);
        assert_eq!(mergeable_pairs(&l_shape).len(), 0, "every corner is a kink");
        let source = fixture(0);
        assert_eq!(merge(&source, 0, 0), Err(ERROR_POLICY_REFUSED));
        assert_eq!(merge(&source, 0, 99), Err(ERROR_POLICY_REFUSED));
        assert!(merge(&[1, 2, 3], 0, 1).is_err(), "not a BinTools shape");
    }

    /// The unique parts of `b` of `kind` (2 edges, 3 vertices) as `sub_objects_v1` rows.
    fn parts(b: &[u8], kind: u32) -> Vec<serde_json::Value> {
        let call = |out: *mut u8, cap: usize| unsafe {
            crate::sub_objects::narwhal_geometry_core_sub_objects_v1(
                b.as_ptr(),
                b.len(),
                kind,
                0,
                1024,
                out,
                cap,
            )
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        v["rows"].as_array().unwrap().clone()
    }

    fn xyz(v: &serde_json::Value) -> [f64; 3] {
        [0, 1, 2].map(|k| v[k].as_f64().unwrap())
    }

    fn near(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    /// The 0-based edge of `b` with ends `p` and `q` (either way round).
    fn edge_between(b: &[u8], p: [f64; 3], q: [f64; 3]) -> u32 {
        parts(b, 2)
            .iter()
            .position(|e| {
                let (s, t) = (xyz(&e["start"]), xyz(&e["end"]));
                (near(s, p) && near(t, q)) || (near(s, q) && near(t, p))
            })
            .expect("an edge there") as u32
    }

    const TOLERANCE: f64 = 0.001;

    fn split(b: &[u8], edge: u32, points: &[[f64; 3]]) -> (Result<Vec<u8>, i64>, Vec<u8>) {
        let flat: Vec<f64> = points.iter().flatten().copied().collect();
        let mut statuses = vec![9u8; points.len()];
        let mut call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_split_edge_v1(
                b.as_ptr(),
                b.len(),
                edge,
                flat.as_ptr(),
                points.len(),
                TOLERANCE,
                3,
                statuses.as_mut_ptr(),
                out,
                cap,
            )
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return (Err(n), statuses);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        (Ok(out), statuses)
    }

    /// A plain 2x3x4 box (12 edges), or the r=3 h=5 cylinder (3 edges).
    fn plain(kind: u32) -> Vec<u8> {
        mergeable_pairs(&fixture(kind)).remove(0).2
    }

    /// Everything the split must leave alone: `added` more edges and vertices, no more.
    fn assert_split_only(before: &[u8], after: &[u8], added: usize) {
        let (s0, s1) = (summary(before), summary(after));
        assert_eq!(s0[..15], s1[..15], "validity, airtightness and face types");
        assert_eq!(s0[22], s1[22], "face count");
        assert!((s0[21] - s1[21]).abs() <= 1e-9 * s0[21].abs(), "volume");
        assert_eq!(parts(after, 2).len(), parts(before, 2).len() + added);
        assert_eq!(parts(after, 3).len(), parts(before, 3).len() + added);
        let breaks =
            |b: &[u8]| unsafe { narwhal_occt_adapter_wire_order_breaks(b.as_ptr(), b.len()) };
        assert!(breaks(before) >= 0);
        assert_eq!(
            breaks(before),
            breaks(after),
            "the pieces are in walking order"
        );
    }

    #[test]
    fn a_box_edge_split_at_its_midpoint_gives_thirteen_edges_and_nine_vertices() {
        let source = plain(0);
        assert_eq!((parts(&source, 2).len(), parts(&source, 3).len()), (12, 8));
        let edge = edge_between(&source, [0.0; 3], [2.0, 0.0, 0.0]);
        let (out, statuses) = split(&source, edge, &[[1.0, 0.0, 0.0]]);
        let out = out.unwrap();
        assert_eq!(statuses, [0]);
        assert_eq!((parts(&out, 2).len(), parts(&out, 3).len()), (13, 9));
        assert_split_only(&source, &out, 1);
        let s = summary(&out);
        assert_eq!((s[1], s[2], s[PLANE], s[22]), (1.0, 1.0, 6.0, 6.0));
        assert!((s[21] - 24.0).abs() < 1e-9, "volume unchanged");
        // Both adjacent faces have both pieces and the new vertex.
        for (p, q) in [
            ([0.0; 3], [1.0, 0.0, 0.0]),
            ([1.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
        ] {
            let e = &parts(&out, 2)[edge_between(&out, p, q) as usize];
            assert_eq!(e["type"], "LINE");
            assert_eq!(e["faces"].as_array().unwrap().len(), 2);
        }
        // MergeEdge joins the two pieces again: the split is the exact inverse.
        let back = mergeable_pairs(&out);
        assert_eq!(back.len(), 1);
        assert_eq!(edges(&back[0].2), 12);
    }

    #[test]
    fn every_box_edge_splits_at_points_given_in_any_order() {
        let source = plain(0);
        for (k, e) in parts(&source, 2).iter().enumerate() {
            let (p, q) = (xyz(&e["start"]), xyz(&e["end"]));
            let at = |t: f64| [0, 1, 2].map(|i| p[i] + t * (q[i] - p[i]));
            let (out, statuses) = split(&source, k as u32, &[at(0.75), at(0.25), at(0.5)]);
            assert_eq!(statuses, [0, 0, 0]);
            let out = out.unwrap();
            assert_split_only(&source, &out, 3);
            for i in 0..4 {
                edge_between(&out, at(0.25 * i as f64), at(0.25 * (i + 1) as f64));
            }
        }
    }

    #[test]
    fn a_cylinder_rim_split_at_two_points_stays_on_its_exact_circle() {
        let source = plain(2);
        let rows = parts(&source, 2);
        assert_eq!(rows.len(), 3);
        let top = rows
            .iter()
            .position(|e| e["type"] == "CIRCLE" && e["center"][2] == 5.0)
            .unwrap();
        let (c, s) = (0.6, 0.8);
        let picks = [[-3.0 * c, 3.0 * s, 5.0], [-3.0 * c, -3.0 * s, 5.0]];
        let (out, statuses) = split(&source, top as u32, &picks);
        assert_eq!(statuses, [0, 0]);
        let out = out.unwrap();
        assert_split_only(&source, &out, 2);
        let arcs: Vec<_> = parts(&out, 2)
            .into_iter()
            .filter(|e| e["type"] == "CIRCLE" && e["center"][2] == 5.0)
            .collect();
        assert_eq!(arcs.len(), 3, "two picks and the seam vertex");
        for a in &arcs {
            for key in ["radius", "center", "axis_direction"] {
                assert_eq!(a[key], rows[top][key], "bit for bit the same circle");
            }
            assert_eq!(a["closed"], false);
            assert_eq!(a["faces"].as_array().unwrap().len(), 2);
        }
        for p in picks {
            assert!(parts(&out, 3).iter().any(|v| near(xyz(&v["point"]), p)));
        }
        let s = summary(&out);
        assert_eq!((s[2], s[CYLINDER], s[PLANE]), (1.0, 1.0, 2.0));
    }

    /// The seam is used twice by its one face; both uses are split.
    #[test]
    fn a_cylinder_seam_splits_in_both_of_its_uses() {
        let source = plain(2);
        let seam = parts(&source, 2)
            .iter()
            .position(|e| e["seam"] == true)
            .unwrap();
        let (out, _) = split(&source, seam as u32, &[[3.0, 0.0, 2.0]]);
        let out = out.unwrap();
        assert_split_only(&source, &out, 1);
        let seams = parts(&out, 2).iter().filter(|e| e["seam"] == true).count();
        assert_eq!(seams, 2);
    }

    #[test]
    fn points_at_ends_repeated_or_off_the_edge_are_named() {
        let source = plain(0);
        let edge = edge_between(&source, [0.0; 3], [2.0, 0.0, 0.0]);
        // Within the tolerance of an end: ignored, and alone nothing is left to split.
        let (out, statuses) = split(&source, edge, &[[0.0009, 0.0, 0.0]]);
        assert_eq!((out, statuses), (Err(ERROR_POLICY_REFUSED), vec![1]));
        let (out, statuses) = split(
            &source,
            edge,
            &[
                [2.0, 0.0, 0.0],
                [0.5, 0.0009, 0.0],
                [0.5005, 0.0, 0.0],
                [0.0011, 0.0, 0.0],
            ],
        );
        assert_eq!(statuses, [1, 0, 3, 0]);
        assert_split_only(&source, &out.unwrap(), 2);
        // Off the edge, beside it or past its end: the whole call is refused.
        for p in [[1.0, 0.0011, 0.0], [2.0011, 0.0, 0.0]] {
            let (out, statuses) = split(&source, edge, &[[0.5, 0.0, 0.0], p]);
            assert_eq!((out, statuses), (Err(ERROR_POLICY_REFUSED), vec![0, 2]));
        }
    }

    #[test]
    fn split_edge_refuses_bad_input() {
        let source = plain(0);
        let p = [[1.0, 0.0, 0.0]];
        assert_eq!(split(&source, 12, &p).0, Err(ERROR_POLICY_REFUSED));
        assert!(split(&[1, 2, 3], 0, &p).0.is_err(), "not a BinTools shape");
        let bad = [[f64::NAN, 0.0, 0.0]];
        assert_eq!(split(&source, 0, &bad).0, Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(split(&source, 0, &[]).0, Err(ERROR_INVALID_ARGUMENT));
        let many = vec![[1.0, 0.0, 0.0]; MAX_SPLIT_POINTS + 1];
        assert_eq!(split(&source, 0, &many).0, Err(ERROR_LIMIT_EXCEEDED));
        let mut status = 0u8;
        for tolerance in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let n = unsafe {
                narwhal_geometry_core_split_edge_v1(
                    source.as_ptr(),
                    source.len(),
                    0,
                    p[0].as_ptr(),
                    1,
                    tolerance,
                    3,
                    &mut status,
                    ptr::null_mut(),
                    0,
                )
            };
            assert_eq!(n, ERROR_INVALID_ARGUMENT, "{tolerance}");
        }
    }
}
