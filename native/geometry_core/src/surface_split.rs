//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `Split` and `Trim` of one surface by cutting curves or surfaces, exactly through
//! OCCT's `BRepAlgoAPI_Splitter` (`cpp/surface_split.inc`): every piece keeps the source
//! face's own surface. A polysurface, cutters that do not separate the face, or a piece
//! OCCT's checker rejects is refused (`ERROR_POLICY_REFUSED`). Plus `compound_part_v1`,
//! one child of a compound (a Split's pieces, a Join's groups).
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_surface_split(
        input: *const u8,
        length: usize,
        tools: *const u8,
        tools_length: usize,
        pick: *const f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_isocurve_tools(
        input: *const u8,
        length: usize,
        points: *const f64,
        count: u32,
        direction: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_compound_part(
        input: *const u8,
        length: usize,
        index: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

fn finish(status: i32, required: usize, capacity: usize) -> i64 {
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

/// The face `input` (BinTools, one face) split by every child of the compound `tools`; with
/// `pick` (3 doubles) the piece nearest it is dropped (Trim). Output: a BinTools compound of
/// one-face shells at `format` (1..=4). Two-pass buffer contract as `delete_faces_v1`.
/// # Safety
/// `input`/`tools` readable for their lengths, `pick` null or readable for 3 doubles,
/// `output` writable for `capacity` bytes; spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_surface_split_v1(
    input: *const u8,
    length: usize,
    tools: *const u8,
    tools_length: usize,
    pick: *const f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0
        || tools_length == 0
        || length > MAX_BUFFER_BYTES
        || tools_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(tools, tools_length)
        || (!pick.is_null() && !span_metadata_is_valid(pick, 3))
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(tools, tools_length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    if !pick.is_null() && (0..3).any(|k| !unsafe { *pick.add(k) }.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_surface_split(
                input,
                length,
                tools,
                tools_length,
                pick,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        finish(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Child `index` of the BinTools compound `input`, alone, at `format`;
/// `ERROR_POLICY_REFUSED` past the last child or when `input` is not a compound.
/// # Safety
/// `input` readable for `length` bytes, `output` writable for `capacity` bytes, disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_compound_part_v1(
    input: *const u8,
    length: usize,
    index: u32,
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
            narwhal_occt_adapter_compound_part(
                input,
                length,
                index,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        finish(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Split Isocurve's cutters: the one face of `input` and, through each of `count` points
/// (3 doubles each), the face surface's own exact isocurve (`direction` 0 U, 1 V, 2 both)
/// over its parameter box, as a BinTools compound of edges at `format`. A point off the
/// surface, or more than one face, is `ERROR_POLICY_REFUSED`.
/// # Safety
/// `input` readable for `length` bytes, `points` for `3 * count` doubles, `output`
/// writable for `capacity` bytes; spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_isocurve_tools_v1(
    input: *const u8,
    length: usize,
    points: *const f64,
    count: u32,
    direction: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES || count > 4096 {
        return ERROR_LIMIT_EXCEEDED;
    }
    let n = 3 * count as usize;
    if count == 0
        || direction > 2
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(points, n)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    if (0..n).any(|k| !unsafe { *points.add(k) }.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_isocurve_tools(
                input,
                length,
                points,
                count,
                direction,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        finish(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}
