//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: exact solid edits on one master (`cpp/solid_edit.inc`): Inset (op 1), SolidRepair
//! (op 2) and ReplaceEdge (op 3). Anything that cannot be done exactly is refused with
//! `ERROR_POLICY_REFUSED` and `*reason` set, never approximated.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_solid_edit(
        input: *const u8,
        length: usize,
        op: u32,
        index: u32,
        params: *const f64,
        extra: *const u8,
        extra_length: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        report: *mut f64,
        reason: *mut i32,
    ) -> i32;
}

pub const OP_INSET: u32 = 1;
pub const OP_SOLID_REPAIR: u32 = 2;
pub const OP_REPLACE_EDGE: u32 = 3;

/// Refusal reasons written to `*reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_PLANAR: i32 = 1;
pub const REASON_TOO_FAR: i32 = 2;
pub const REASON_NOT_SOLID: i32 = 3;
pub const REASON_HOLES: i32 = 4;
pub const REASON_NOT_ONE_CURVE: i32 = 5;
pub const REASON_ENDS: i32 = 6;
pub const REASON_OFF_SURFACE: i32 = 7;
pub const REASON_NO_SUCH_PART: i32 = 8;
pub const REASON_INVALID: i32 = 9;
pub const REASON_SEAM: i32 = 10;

/// Op `op` on master `input` (BinTools) at face or edge `index` (0-based MapShapes order)
/// with `params[2]`, and for op 3 the one-curve shape `extra`. Writes BinTools at `format`
/// (1..=4); returns the byte count, 0 when nothing changed (SolidRepair with nothing to
/// close). `report[4]` as `cpp/solid_edit.inc`, written on refusals too. Two-pass buffer
/// contract as `delete_faces_v1`.
/// # Safety
/// `input`/`extra` readable for their lengths (`extra` may be null with length 0);
/// `params` readable for 2 values; `output` writable for `capacity` bytes; `report`
/// writable for 4 values; `reason` writable; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_solid_edit_v1(
    input: *const u8,
    length: usize,
    op: u32,
    index: u32,
    params: *const f64,
    extra: *const u8,
    extra_length: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
    report: *mut f64,
    reason: *mut i32,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || extra_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (extra_length != 0 && !span_metadata_is_valid(extra, extra_length))
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || (extra_length != 0 && spans_overlap(extra, extra_length, output, capacity))
        || params.is_null()
        || report.is_null()
        || reason.is_null()
        || !(OP_INSET..=OP_REPLACE_EDGE).contains(&op)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_solid_edit(
                input,
                length,
                op,
                index,
                params,
                extra,
                extra_length,
                format,
                output,
                capacity,
                &mut required,
                report,
                reason,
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
    fn narwhal_occt_adapter_solid_edit_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a solid-edit input, BinTools v3 (see `solid_edit.inc`).
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_solid_edit_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 6 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_solid_edit_fixture(kind, output, capacity, &mut required) };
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
    use narwhal_detmath::DetMath;
    use std::ptr;

    fn fixture(kind: u32) -> Vec<u8> {
        let n = unsafe { narwhal_geometry_core_solid_edit_fixture_v1(kind, ptr::null_mut(), 0) };
        assert!(n > 0);
        let mut b = vec![0u8; n as usize];
        let p = b.as_mut_ptr();
        assert_eq!(
            unsafe { narwhal_geometry_core_solid_edit_fixture_v1(kind, p, b.len()) },
            n
        );
        b
    }

    type Edited = Result<(Vec<u8>, [f64; 4]), (i64, i32, [f64; 4])>;

    fn edit(b: &[u8], op: u32, index: u32, params: [f64; 2], extra: &[u8]) -> Edited {
        let (mut report, mut reason) = ([0.0; 4], 0);
        let call = |out: *mut u8, cap: usize, report: &mut [f64; 4], reason: &mut i32| unsafe {
            narwhal_geometry_core_solid_edit_v1(
                b.as_ptr(),
                b.len(),
                op,
                index,
                params.as_ptr(),
                if extra.is_empty() {
                    ptr::null()
                } else {
                    extra.as_ptr()
                },
                extra.len(),
                3,
                out,
                cap,
                report.as_mut_ptr(),
                reason,
            )
        };
        let n = call(ptr::null_mut(), 0, &mut report, &mut reason);
        if n < 0 {
            return Err((n, reason, report));
        }
        let mut out = vec![0u8; n as usize];
        if n > 0 {
            assert_eq!(
                call(out.as_mut_ptr(), out.len(), &mut report, &mut reason),
                n
            );
        }
        Ok((out, report))
    }

    pub(super) fn area(b: &[u8]) -> f64 {
        let mut out = [0.0; 5];
        let s = unsafe {
            crate::narwhal_geometry_core_surface_properties_v1(
                b.as_ptr(),
                b.len(),
                1e-9,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(s, 0);
        out[0]
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        let s = unsafe {
            narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
        };
        assert_eq!(s, 0);
        out
    }

    #[test]
    fn inset_box_face_by_one_gives_an_exact_8_by_8_face() {
        let b = fixture(0);
        for depth in [0.0, 1.0, -1.0] {
            let (out, report) = edit(&b, OP_INSET, 0, [1.0, depth], &[]).unwrap();
            assert!((report[0] - 64.0).abs() < 1e-9, "{report:?}");
            let s = summary(&out);
            assert_eq!((s[1], s[2]), (1.0, 1.0), "valid and airtight");
            assert!(
                (s[21] - (1000.0 + 64.0 * depth)).abs() < 1e-7,
                "volume {}",
                s[21]
            );
        }
        assert_eq!(
            edit(&b, OP_INSET, 0, [6.0, 0.0], &[])
                .map(|_| ())
                .unwrap_err()
                .1,
            REASON_TOO_FAR
        );
        assert_eq!(
            edit(&b, OP_INSET, 0, [5.0, 0.0], &[]).unwrap_err().1,
            REASON_TOO_FAR
        );
        assert_eq!(
            edit(&b, OP_INSET, 99, [1.0, 0.0], &[]).unwrap_err().1,
            REASON_NO_SUCH_PART
        );
    }

    #[test]
    fn inset_refuses_a_face_with_a_hole() {
        let b = fixture(3);
        let holed = (0..12).find(|&f| {
            matches!(
                edit(&b, OP_INSET, f, [1.0, 0.0], &[]),
                Err((_, REASON_HOLES, _))
            )
        });
        assert!(holed.is_some());
    }

    #[test]
    fn solid_repair_closes_a_box_with_a_loose_top() {
        let b = fixture(1);
        assert_eq!(summary(&b)[2], 0.0, "not airtight before");
        let (out, report) = edit(&b, OP_SOLID_REPAIR, 0, [1e-4, 0.0], &[]).unwrap();
        assert_eq!(report[..3], [8.0, 0.0, 1.0]);
        let s = summary(&out);
        assert_eq!((s[1], s[2]), (1.0, 1.0));
        // Too tight a tolerance closes nothing and writes nothing.
        let (out, report) = edit(&b, OP_SOLID_REPAIR, 0, [1e-7, 0.0], &[]).unwrap();
        assert!(out.is_empty());
        assert_eq!(report[..2], [0.0, 8.0]);
        let (out, report) = edit(&fixture(0), OP_SOLID_REPAIR, 0, [1e-4, 0.0], &[]).unwrap();
        assert!(out.is_empty() && report[0] == 0.0);
    }

    #[test]
    fn replace_edge_takes_a_coincident_line_and_refuses_one_off_the_surface() {
        let (sq, on, off) = (fixture(2), fixture(4), fixture(5));
        let mut replaced = 0;
        for e in 0..4 {
            match edit(&sq, OP_REPLACE_EDGE, e, [1e-6, 0.0], &on) {
                Ok((out, report)) => {
                    replaced += 1;
                    assert!((report[1] - 2.0).abs() < 1e-12, "{report:?}");
                    assert_eq!(summary(&out)[1], 1.0, "valid");
                }
                Err((_, r, _)) => assert!(r == REASON_ENDS || r == REASON_OFF_SURFACE, "{r}"),
            }
        }
        assert_eq!(replaced, 1);
        let refused = edit(&sq, OP_REPLACE_EDGE, 0, [1e-6, 0.0], &off).unwrap_err();
        assert_eq!(refused.1, REASON_OFF_SURFACE);
        assert!((refused.2[0] - 1.0).abs() < 1e-9, "{:?}", refused.2);
        assert_eq!(
            edit(&sq, OP_REPLACE_EDGE, 0, [1e-6, 0.0], &sq)
                .unwrap_err()
                .1,
            REASON_NOT_ONE_CURVE
        );
        // An arc into the square: the trim follows it, the face loses the segment.
        let arc = fixture(6);
        let bent: Vec<_> = (0..4)
            .filter_map(|e| edit(&sq, OP_REPLACE_EDGE, e, [1e-6, 0.0], &arc).ok())
            .collect();
        assert_eq!(bent.len(), 1);
        let (out, report) = &bent[0];
        // Radius 1.25 (chord 2, sagitta 0.5), half-angle asin(0.8).
        let (r, half) = (1.25f64, 0.8f64.dasin());
        assert!((report[1] - 2.0 * r * half).abs() < 1e-9, "{report:?}");
        let segment = r * r * (2.0 * half - (2.0 * half).dsin()) / 2.0;
        let s = summary(out);
        assert_eq!(s[1], 1.0, "valid");
        let area = crate::solid_edit::tests::area(out);
        assert!(
            (area - (4.0 - segment)).abs() < 1e-9,
            "{area} vs {}",
            4.0 - segment
        );
    }
}
