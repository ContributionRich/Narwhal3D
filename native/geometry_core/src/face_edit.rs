//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: exact face edits on an OCCT master (`cpp/face_edit.inc`): the picked faces'
//! border edges (DupFaceBorder), a face rebuilt on its surface's natural bounds (UntrimAll),
//! planar same-plane faces merged (MergeAllCoplanarFaces) and holes removed (UntrimHoles).
//! Every result face is the source's own surface; nothing is refit or tessellated. A
//! choice that changes nothing or would break the shape is refused (`ERROR_POLICY_REFUSED`).
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_face_edit(
        input: *const u8,
        length: usize,
        op: u32,
        faces: *const u32,
        count: usize,
        limit: f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The picked faces' border edges as one compound of the source's own edges.
pub const OP_BORDER: u32 = 1;
/// One picked face rebuilt on its surface's natural bounds.
pub const OP_UNTRIM: u32 = 2;
/// Adjacent planar faces on one plane merged; curved faces never.
pub const OP_MERGE_COPLANAR: u32 = 3;
/// The picked faces' holes (all faces when none) of loop length at most `limit` removed.
pub const OP_REMOVE_HOLES: u32 = 4;

/// Face edit `op` of the master `input` (BinTools) on the faces `faces[..count]` (0-based
/// `TopExp::MapShapes(TopAbs_FACE)` order), written as BinTools at `format` (1..=4).
/// `limit` is UntrimHoles' largest hole loop length (`<= 0`: every hole). Two-pass buffer
/// contract as `delete_faces_v1`.
/// # Safety
/// `input` readable for `length` bytes, `faces` for `count` u32 (may be null when 0);
/// `output` writable for `capacity` bytes; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_face_edit_v1(
    input: *const u8,
    length: usize,
    op: u32,
    faces: *const u32,
    count: usize,
    limit: f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || count > crate::delete_faces::MAX_FACES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (count != 0 && !span_metadata_is_valid(faces, count))
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || (count != 0 && spans_overlap(faces.cast::<u8>(), count * 4, output, capacity))
        || !(1..=4).contains(&format)
        || !(OP_BORDER..=OP_REMOVE_HOLES).contains(&op)
        || !limit.is_finite()
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let faces = if count == 0 { std::ptr::null() } else { faces };
        let status = unsafe {
            narwhal_occt_adapter_face_edit(
                input,
                length,
                op,
                faces,
                count,
                limit,
                format,
                output,
                capacity,
                &mut required,
            )
        };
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
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

extern "C" {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn narwhal_occt_adapter_face_edit_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): face-edit inputs, BinTools v3 (kinds 0..=7, see
/// `cpp/face_edit.inc`). Returns the byte count (with `capacity == 0`: the size needed) or
/// a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_edit_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 7 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_face_edit_fixture(kind, output, capacity, &mut required) };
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

    fn fixture(kind: u32) -> Vec<u8> {
        let n = unsafe { narwhal_geometry_core_face_edit_fixture_v1(kind, ptr::null_mut(), 0) };
        assert!(n > 0, "fixture {kind}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_face_edit_fixture_v1(kind, b.as_mut_ptr(), b.len()) },
            n
        );
        b
    }

    fn edit(b: &[u8], op: u32, faces: &[u32], limit: f64) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_face_edit_v1(
                b.as_ptr(),
                b.len(),
                op,
                faces.as_ptr(),
                faces.len(),
                limit,
                3,
                out,
                cap,
            )
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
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

    // Summary slots (document_master): airtight, face types (GeomAbs order), volume, faces.
    const AIRTIGHT: usize = 2;
    const PLANE: usize = 3;
    const CYLINDER: usize = 4;
    const VOLUME: usize = 21;
    const FACES: usize = 22;

    fn curves(b: &[u8]) -> Vec<(u32, usize)> {
        // (degree, pole count) per edge, from the exact edge records.
        let call = |out: *mut u8, cap: usize| unsafe {
            crate::exact_conversion::narwhal_geometry_core_edge_curves_v1(
                b.as_ptr(),
                b.len(),
                out,
                cap,
            )
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        let v: Vec<serde_json::Value> = serde_json::from_slice(&out).unwrap();
        v.iter()
            .map(|e| {
                (
                    e["degree"].as_u64().unwrap() as u32,
                    e["poles"].as_array().unwrap().len(),
                )
            })
            .collect()
    }

    /// The face (0-based) whose own summary bounds satisfy `f`.
    fn face_where(b: &[u8], f: impl Fn(&[f64]) -> bool) -> u32 {
        let n = summary(b)[FACES] as u32;
        (0..n)
            .find(|k| {
                let others: Vec<u32> = (0..n).filter(|j| j != k).collect();
                let call = |out: *mut u8, cap: usize| unsafe {
                    crate::delete_faces::narwhal_geometry_core_delete_faces_v1(
                        b.as_ptr(),
                        b.len(),
                        others.as_ptr(),
                        others.len(),
                        3,
                        out,
                        cap,
                    )
                };
                let size = call(ptr::null_mut(), 0);
                if size <= 0 {
                    return false;
                }
                let mut one = vec![0u8; size as usize];
                call(one.as_mut_ptr(), one.len());
                f(&summary(&one))
            })
            .expect("a face there")
    }

    fn is_top(s: &[f64], z: f64) -> bool {
        // bounds are slots 15..21: xmin ymin zmin xmax ymax zmax
        (s[17] - z).abs() < 1e-9 && (s[20] - z).abs() < 1e-9
    }

    #[test]
    fn border_of_a_box_face_is_four_lines_and_a_holed_face_adds_an_exact_circle() {
        let box_ = fixture(2);
        let bottom = face_where(&box_, |s| is_top(s, 0.0));
        let c = curves(&edit(&box_, OP_BORDER, &[bottom], 0.0).unwrap());
        assert_eq!(c.len(), 5, "4 sides + the hole circle: {c:?}");
        assert_eq!(c.iter().filter(|e| e.0 == 1).count(), 4);
        assert_eq!(c.iter().filter(|e| e.0 == 2).count(), 1, "rational circle");
        let square = fixture(1);
        let c = curves(&edit(&square, OP_BORDER, &[0], 0.0).unwrap());
        assert_eq!(c.len(), 5);
    }

    #[test]
    fn border_of_a_cylinder_side_skips_the_seam() {
        let drilled = fixture(2);
        let wall = face_where(&drilled, |s| s[CYLINDER] == 1.0);
        let c = curves(&edit(&drilled, OP_BORDER, &[wall], 0.0).unwrap());
        assert_eq!(c.len(), 2, "two circles, no seam line: {c:?}");
        assert!(c.iter().all(|e| e.0 == 2));
    }

    #[test]
    fn untrim_restores_the_full_square_and_refuses_an_untrimmed_face() {
        let square = fixture(1);
        assert_eq!(curves(&square).len(), 5, "4 sides and the hole");
        let full = edit(&square, OP_UNTRIM, &[0], 0.0).unwrap();
        let s = summary(&full);
        assert_eq!(s[FACES], 1.0);
        assert_eq!(s[PLANE], 1.0);
        assert_eq!(&s[15..21], &[-2.0, -2.0, 0.0, 2.0, 2.0, 0.0]);
        assert_eq!(curves(&full).len(), 4, "the hole is gone");
        assert_eq!(edit(&full, OP_UNTRIM, &[0], 0.0), Err(ERROR_POLICY_REFUSED));
        assert_eq!(
            edit(&square, OP_UNTRIM, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&square, OP_UNTRIM, &[1], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    #[test]
    fn merge_coplanar_gives_a_six_face_box_and_keeps_the_cylinder() {
        let pair = fixture(0);
        assert_eq!(summary(&pair)[FACES], 10.0);
        let merged = summary(&edit(&pair, OP_MERGE_COPLANAR, &[], 0.0).unwrap());
        assert_eq!(
            (merged[FACES], merged[PLANE], merged[AIRTIGHT]),
            (6.0, 6.0, 1.0)
        );
        assert!((merged[VOLUME] - 2.0).abs() < 1e-9);
        let drilled = fixture(6);
        assert_eq!(summary(&drilled)[FACES], 11.0);
        let merged = summary(&edit(&drilled, OP_MERGE_COPLANAR, &[], 0.0).unwrap());
        assert_eq!(
            (merged[FACES], merged[PLANE], merged[CYLINDER]),
            (7.0, 6.0, 1.0)
        );
        assert_eq!(merged[AIRTIGHT], 1.0);
    }

    #[test]
    fn merge_coplanar_never_merges_curved_faces() {
        let stacked = fixture(5);
        let s = summary(&stacked);
        assert_eq!(s[CYLINDER], 2.0, "two side faces on one cylinder");
        assert_eq!(
            edit(&stacked, OP_MERGE_COPLANAR, &[], 0.0),
            Err(ERROR_POLICY_REFUSED),
            "nothing planar to merge"
        );
        // Planar faces merge while the split wall stays two faces on its cylinder.
        let split_wall = fixture(7);
        let walls = summary(&split_wall)[CYLINDER];
        assert!(walls >= 2.0, "{walls}");
        let s = summary(&edit(&split_wall, OP_MERGE_COPLANAR, &[], 0.0).unwrap());
        assert_eq!((s[PLANE], s[CYLINDER], s[AIRTIGHT]), (6.0, walls, 1.0));
        let merged = edit(&fixture(0), OP_MERGE_COPLANAR, &[], 0.0).unwrap();
        assert_eq!(
            edit(&merged, OP_MERGE_COPLANAR, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    #[test]
    fn remove_holes_drills_back_to_the_box() {
        for kind in [2, 3] {
            let drilled = fixture(kind);
            let top = face_where(&drilled, |s| is_top(s, 4.0));
            let s = summary(&edit(&drilled, OP_REMOVE_HOLES, &[top], 0.0).unwrap());
            assert_eq!(
                (s[FACES], s[PLANE], s[CYLINDER], s[AIRTIGHT]),
                (6.0, 6.0, 0.0, 1.0),
                "kind {kind}"
            );
            assert!(
                (s[VOLUME] - 64.0).abs() < 1e-9,
                "kind {kind}: {}",
                s[VOLUME]
            );
        }
        let face = edit(&fixture(1), OP_REMOVE_HOLES, &[], 0.0).unwrap();
        assert_eq!(curves(&face).len(), 4, "the trim hole is dropped");
        assert_eq!(summary(&face)[PLANE], 1.0);
    }

    #[test]
    fn maximum_edge_length_keeps_the_big_hole() {
        let two = fixture(4);
        let top = face_where(&two, |s| is_top(s, 4.0));
        // small loop 2*pi*0.5 = 3.14, big 2*pi*1.5 = 9.42.
        let s = summary(&edit(&two, OP_REMOVE_HOLES, &[top], 5.0).unwrap());
        assert_eq!((s[FACES], s[CYLINDER], s[AIRTIGHT]), (7.0, 1.0, 1.0));
        let want = 160.0 - std::f64::consts::PI * 1.5 * 1.5 * 4.0;
        assert!((s[VOLUME] - want).abs() < 1e-9, "{}", s[VOLUME]);
        assert_eq!(
            edit(&two, OP_REMOVE_HOLES, &[top], 1.0),
            Err(ERROR_POLICY_REFUSED),
            "no hole that short"
        );
        assert_eq!(
            edit(&fixture(0), OP_REMOVE_HOLES, &[], 0.0),
            Err(ERROR_POLICY_REFUSED),
            "no holes at all"
        );
    }

    #[test]
    fn bad_arguments_are_refused() {
        let b = fixture(0);
        assert_eq!(edit(&b, 0, &[], 0.0), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(edit(&b, OP_BORDER, &[0, 0], 0.0), Err(ERROR_POLICY_REFUSED));
        assert_eq!(edit(&b, OP_BORDER, &[99], 0.0), Err(ERROR_POLICY_REFUSED));
        assert_eq!(
            edit(&b, OP_BORDER, &[0], f64::NAN),
            Err(ERROR_INVALID_ARGUMENT)
        );
        assert!(edit(&[1, 2, 3], OP_BORDER, &[0], 0.0).is_err());
    }
}
