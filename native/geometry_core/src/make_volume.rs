//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `CreateSolid` -- the closed solids a set of surfaces and polysurfaces encloses,
//! exactly through OCCT's `BOPAlgo_MakerVolume` (`cpp/make_volume.inc`). Every face of a
//! result is a trimmed piece of an input face's own surface; a region that is not closed
//! on every side is never made, and inputs that enclose nothing are refused
//! (`ERROR_POLICY_REFUSED`).
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_make_volume(
        input: *const u8,
        length: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The enclosed solids of the BinTools compound `input` (the surfaces and polysurfaces as
/// its children), as a BinTools compound of solids at `format` (1..=4). Two-pass buffer
/// contract as `compound_part_v1`; `ERROR_POLICY_REFUSED` when nothing is enclosed or a
/// result is not closed and valid.
/// # Safety
/// `input` readable for `length` bytes, `output` writable for `capacity` bytes, disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_make_volume_v1(
    input: *const u8,
    length: usize,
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
            narwhal_occt_adapter_make_volume(input, length, format, output, capacity, &mut required)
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
