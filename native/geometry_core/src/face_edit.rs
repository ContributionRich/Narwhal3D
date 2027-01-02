//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: exact face edits on an OCCT master (`cpp/face_edit.inc`): the picked faces'
//! border edges (DupFaceBorder), a face rebuilt on its surface's natural bounds (UntrimAll),
//! planar same-plane faces merged (MergeAllCoplanarFaces), holes removed (UntrimHoles),
//! one trim loop removed (Untrim) and developable faces unrolled flat (UnrollSrf).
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
/// The loop of the picked edge (`faces[0]`: 0-based `TopExp::MapShapes(TopAbs_EDGE)` order)
/// removed from its one face: a hole dropped, an outer loop replaced by natural bounds.
pub const OP_UNTRIM_LOOP: u32 = 5;
/// The picked edge's whole loop as a compound of the source's own edges.
pub const OP_LOOP_EDGES: u32 = 6;
/// UnrollSrf: the picked faces (all when none) developed isometrically into the XY plane,
/// side by side `limit` apart, as one compound of planar faces.
pub const OP_UNROLL: u32 = 7;
/// MergeCoplanarFace: the two picked faces (planar, one plane, sharing an edge) merged into
/// one; with `limit > 0` the one picked face's whole connected same-plane region.
pub const OP_MERGE_PICKED: u32 = 8;
/// RemoveEdge: the one picked EDGE (0-based edge order) between two faces on one exact
/// surface removed, the faces merged; the edges it split at its ends rejoin.
pub const OP_REMOVE_EDGE: u32 = 9;
/// MergeAllEdges: every pair of edges continuing each other on the same faces merged.
pub const OP_MERGE_ALL_EDGES: u32 = 10;
/// UntrimBorder: the one picked face on its own, its outer loop replaced by the natural
/// bounds of its surface, its holes kept, whichever faces shared its edges.
pub const OP_UNTRIM_OUTER: u32 = 11;
/// The one picked face's outer loop as a compound of the source's own edges.
pub const OP_OUTER_EDGES: u32 = 12;
/// UnjoinEdge: each picked EDGE (0-based edge order) shared by two faces split into two
/// naked edges, one per face; nothing moves. A solid comes back as its open shell.
pub const OP_UNJOIN_EDGES: u32 = 13;
/// RebuildUV ReTrim=Yes: face `faces[0]`'s trim loops, unchanged in (u, v), on the surface of
/// the untrimmed face `faces[1]` (same domain); the edges are built on the new surface.
pub const OP_RETRIM: u32 = 14;
/// UnrollSrf Explode=No: as [`OP_UNROLL`], but a face is kept joined to a face it shared an
/// edge with in the source wherever the edge's two developments coincide under a rigid
/// motion (reference help: "re-join along originally joined edges"); each connected set is
/// one shell, the sets laid out side by side `limit` apart.
pub const OP_UNROLL_JOINED: u32 = 15;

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
        || !(OP_BORDER..=OP_UNROLL_JOINED).contains(&op)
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
    fn narwhal_occt_adapter_unroll(
        input: *const u8,
        length: usize,
        faces: *const u32,
        count: usize,
        carry: *const u8,
        carry_length: usize,
        points: *const f64,
        point_count: usize,
        gap: f64,
        joined: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        points_out: *mut f64,
    ) -> i32;
}

/// UnrollSrf with what goes along (OURS, `cpp/face_edit.inc` `face_edit_unroll_layout`):
/// the faces `faces[..count]` (all when none) of the master `input` developed flat
/// ([`OP_UNROLL`], or [`OP_UNROLL_JOINED`] with `joined != 0`), `gap` apart, written as the
/// BinTools compound `[flat result, carried curves]` at `format`. The curves of the BinTools
/// shape `carry` (`carry_length` 0: none) that lie on one picked face go with it exactly (a
/// plane: any curve; a cylinder or cone: rings and rulings), in order; any other is left out.
/// Each of the `point_count` points (`points`, 3 values each) lying on a picked face lands
/// at its place in `points_out` (NaN: on no picked face), written only when the result fits.
/// Two-pass buffer contract as [`narwhal_geometry_core_face_edit_v1`].
/// # Safety
/// `input` readable for `length` bytes, `faces` for `count` u32, `carry` for `carry_length`
/// bytes, `points` for `3 * point_count` f64 (each may be null when its count is 0);
/// `output` writable for `capacity` bytes and `points_out` for `3 * point_count` f64; the
/// output spans must not overlap the inputs or each other.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_unroll_v1(
    input: *const u8,
    length: usize,
    faces: *const u32,
    count: usize,
    carry: *const u8,
    carry_length: usize,
    points: *const f64,
    point_count: usize,
    gap: f64,
    joined: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
    points_out: *mut f64,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || carry_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || count > crate::delete_faces::MAX_FACES
        || point_count > MAX_BUFFER_BYTES / 24
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (count != 0 && !span_metadata_is_valid(faces, count))
        || (carry_length != 0 && !span_metadata_is_valid(carry, carry_length))
        || (point_count != 0 && !span_metadata_is_valid(points, 3 * point_count))
        || (point_count != 0 && !span_metadata_is_valid(points_out, 3 * point_count))
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || (count != 0 && spans_overlap(faces.cast::<u8>(), count * 4, output, capacity))
        || (carry_length != 0 && spans_overlap(carry, carry_length, output, capacity))
        || (point_count != 0
            && (spans_overlap(points_out.cast::<u8>(), point_count * 24, output, capacity)
                || spans_overlap(
                    points_out.cast::<u8>(),
                    point_count * 24,
                    points.cast::<u8>(),
                    point_count * 24,
                )
                || spans_overlap(points_out.cast::<u8>(), point_count * 24, input, length)))
        || !(1..=4).contains(&format)
        || !gap.is_finite()
    {
        return ERROR_INVALID_ARGUMENT;
    }
    if point_count != 0 && (0..3 * point_count).any(|i| !unsafe { *points.add(i) }.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let nil = |n: usize, p: *const u8| if n == 0 { std::ptr::null() } else { p };
        let status = unsafe {
            narwhal_occt_adapter_unroll(
                input,
                length,
                if count == 0 { std::ptr::null() } else { faces },
                count,
                nil(carry_length, carry),
                carry_length,
                if point_count == 0 {
                    std::ptr::null()
                } else {
                    points
                },
                point_count,
                gap,
                joined,
                format,
                output,
                capacity,
                &mut required,
                if point_count == 0 {
                    std::ptr::null_mut()
                } else {
                    points_out
                },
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
    fn narwhal_occt_adapter_edge_borders(
        input: *const u8,
        length: usize,
        edge: u32,
        output: *mut u32,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
}

/// OURS: what edge `edge` (0-based `TopExp::MapShapes(TopAbs_EDGE)` order) of the master
/// `input` (BinTools) is to each face it bounds, one value a face in face order: 4 times
/// the face's 0-based index, plus 1 when the edge is on its outer loop (else on a hole's),
/// plus 2 when it is a seam or a degenerate edge of it. Returns their number, writing nothing
/// when `capacity` is 0; `ERROR_POLICY_REFUSED`: no such edge.
/// # Safety
/// `input` readable for `length` bytes; `output` writable for `capacity` u32; the spans
/// must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_borders_v1(
    input: *const u8,
    length: usize,
    edge: u32,
    output: *mut u32,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES / 4 {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || (capacity != 0 && spans_overlap(input, length, output.cast::<u8>(), capacity * 4))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut count = 0;
        let status = unsafe {
            narwhal_occt_adapter_edge_borders(input, length, edge, output, capacity, &mut count)
        };
        if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
            count as i64
        } else if status == ADAPTER_BUFFER_TOO_SMALL {
            ERROR_BUFFER_TOO_SMALL
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

extern "C" {
    fn narwhal_occt_adapter_silhouette(
        input: *const u8,
        length: usize,
        direction: *const f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Silhouette (OURS, `cpp/face_edit.inc`): the outline of the master `input` (BinTools)
/// for a parallel view along `direction[0..3]` (camera to target) as one compound of exact
/// edges, written as BinTools at `format` (1..=4). `ERROR_POLICY_REFUSED`: nothing to
/// outline; `ERROR_SMOOTHNESS_CREASE` (reused): a curved face whose outline is no analytic
/// curve (not implemented yet). Two-pass buffer contract as `face_edit_v1`.
/// # Safety
/// `input` readable for `length` bytes, `direction` for 3 f64; `output` writable for
/// `capacity` bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_silhouette_v1(
    input: *const u8,
    length: usize,
    direction: *const f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(direction, 3)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let d = unsafe { [*direction, *direction.add(1), *direction.add(2)] };
    if d.iter().any(|v| !v.is_finite()) || d.iter().all(|v| *v == 0.0) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_silhouette(
                input,
                length,
                d.as_ptr(),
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
    fn narwhal_occt_adapter_silhouette_from(
        input: *const u8,
        length: usize,
        eye: *const f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Silhouette from an eye point (OURS, `cpp/face_edit.inc`): as `silhouette_v1` for a
/// perspective view from `eye[0..3]`, the outline where the cone of sight lines from the eye
/// touches each face (reference help: the direction comes from the current view). Exact
/// curves: a sphere gives one circle, a cylinder or a cone two rulings; a torus is refused
/// (`ERROR_SMOOTHNESS_CREASE`). Same buffer contract and refusals as `silhouette_v1`.
/// # Safety
/// `input` readable for `length` bytes, `eye` for 3 f64; `output` writable for `capacity`
/// bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_silhouette_from_v1(
    input: *const u8,
    length: usize,
    eye: *const f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(eye, 3)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let e = unsafe { [*eye, *eye.add(1), *eye.add(2)] };
    if e.iter().any(|v| !v.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_silhouette_from(
                input,
                length,
                e.as_ptr(),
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
    fn narwhal_occt_adapter_face_split(
        input: *const u8,
        length: usize,
        face: u32,
        point: *const f64,
        direction: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_face_split_polyline(
        input: *const u8,
        length: usize,
        face: u32,
        points: *const f64,
        count: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_shape_common(
        a: *const u8,
        a_length: usize,
        b: *const u8,
        b_length: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The adapter's two-pass status as a core return (as `face_edit_v1`).
fn two_pass(status: i32, required: usize, capacity: usize) -> i64 {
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

/// Most vertices a SplitFace polyline may carry.
pub const FACE_SPLIT_POLYLINE_MAX_POINTS: usize = 4096;

/// SplitFace by a drawn polyline (reference help: the default), `cpp/face_edit.inc`: face
/// `face` of the master `input` split in place along the polyline `points[0..3 * count]`
/// (2..=4096 vertices), written as BinTools at `format` (1..=4). Each segment is exact: the
/// face must be planar and every vertex on its plane. `ERROR_POLICY_REFUSED`: a curved face,
/// a vertex off the face's plane, a polyline that does not divide the face, or a result that
/// would be invalid or less closed. Two-pass buffer contract as `face_edit_v1`.
/// # Safety
/// `input` readable for `length` bytes, `points` for `3 * count` f64; `output` writable
/// for `capacity` bytes; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_face_split_polyline_v1(
    input: *const u8,
    length: usize,
    face: u32,
    points: *const f64,
    count: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !(2..=FACE_SPLIT_POLYLINE_MAX_POINTS).contains(&count)
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(points, 3 * count)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let p: Vec<f64> = unsafe { std::slice::from_raw_parts(points, 3 * count) }.to_vec();
    if p.iter().any(|v| !v.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_face_split_polyline(
                input,
                length,
                face,
                p.as_ptr(),
                count,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        two_pass(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// SplitFace (OURS, `cpp/face_edit.inc`): face `face` (0-based `TopExp::MapShapes(TopAbs_FACE)`
/// order) of the master `input` split in place along its own surface's isocurve(s) through
/// the point nearest `point[0..3]` (`direction` 0 U, 1 V, 2 both), written as BinTools at
/// `format` (1..=4). `ERROR_POLICY_REFUSED`: the point is off the face, the isocurve does
/// not divide it, another face would be cut, or the result would be invalid or less closed.
/// Two-pass buffer contract as `face_edit_v1`.
/// # Safety
/// `input` readable for `length` bytes, `point` for 3 f64; `output` writable for
/// `capacity` bytes; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_face_split_v1(
    input: *const u8,
    length: usize,
    face: u32,
    point: *const f64,
    direction: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(point, 3)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
        || direction > 2
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let p = unsafe { [*point, *point.add(1), *point.add(2)] };
    if p.iter().any(|v| !v.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_face_split(
                input,
                length,
                face,
                p.as_ptr(),
                direction,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        two_pass(status, required, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// CutVolume (OURS, `cpp/face_edit.inc`): the exact common part (BRepAlgoAPI_Common) of the
/// masters `a` and `b` (BinTools), written as BinTools at `format` (1..=4).
/// `ERROR_POLICY_REFUSED`: they have no common part. Two-pass buffer contract as `face_edit_v1`.
/// # Safety
/// `a` readable for `a_length` bytes, `b` for `b_length`; `output` writable for `capacity`
/// bytes; the output must not overlap either input.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_shape_common_v1(
    a: *const u8,
    a_length: usize,
    b: *const u8,
    b_length: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if a_length == 0
        || b_length == 0
        || a_length > MAX_BUFFER_BYTES
        || b_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(a, a_length)
        || !span_metadata_is_valid(b, b_length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(a, a_length, output, capacity)
        || spans_overlap(b, b_length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_shape_common(
                a,
                a_length,
                b,
                b_length,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        two_pass(status, required, capacity)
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

/// Test-only (host suites): face-edit inputs, BinTools v3 (kinds 0..=21, see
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
    if kind > 21 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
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

    fn split(b: &[u8], face: u32, p: [f64; 3], direction: u32) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_face_split_v1(
                b.as_ptr(),
                b.len(),
                face,
                p.as_ptr(),
                direction,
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

    fn common(a: &[u8], b: &[u8]) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_shape_common_v1(
                a.as_ptr(),
                a.len(),
                b.as_ptr(),
                b.len(),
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

    fn is_at_x(s: &[f64], lo: f64, hi: f64) -> bool {
        (s[15] - lo).abs() < 1e-9 && (s[18] - hi).abs() < 1e-9
    }

    #[test]
    fn merge_picked_merges_only_the_two_top_faces() {
        let pair = fixture(0);
        assert_eq!(summary(&pair)[FACES], 10.0);
        let left = face_where(&pair, |s| is_top(s, 1.0) && is_at_x(s, 0.0, 1.0));
        let right = face_where(&pair, |s| is_top(s, 1.0) && is_at_x(s, 1.0, 2.0));
        let s = summary(&edit(&pair, OP_MERGE_PICKED, &[left, right], 0.0).unwrap());
        assert_eq!(
            (s[FACES], s[PLANE], s[AIRTIGHT]),
            (9.0, 9.0, 1.0),
            "only the top merged"
        );
        assert!((s[VOLUME] - 2.0).abs() < 1e-9, "{}", s[VOLUME]);
        // The same pair in the other order merges the same way.
        let s = summary(&edit(&pair, OP_MERGE_PICKED, &[right, left], 0.0).unwrap());
        assert_eq!(s[FACES], 9.0);
        // A face and one on another plane (the bottom, the far end) is refused.
        let bottom = face_where(&pair, |s| is_top(s, 0.0) && is_at_x(s, 1.0, 2.0));
        let end = face_where(&pair, |s| is_at_x(s, 2.0, 2.0));
        for other in [bottom, end] {
            assert_eq!(
                edit(&pair, OP_MERGE_PICKED, &[left, other], 0.0),
                Err(ERROR_POLICY_REFUSED)
            );
        }
        // One face is not a pair; MergeAllCoplanar needs a neighbour on the plane.
        assert_eq!(
            edit(&pair, OP_MERGE_PICKED, &[left], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&pair, OP_MERGE_PICKED, &[end], 1.0),
            Err(ERROR_POLICY_REFUSED)
        );
        // Curved faces never merge, even two on one cylinder.
        let stacked = fixture(5);
        let low = face_where(&stacked, |s| s[CYLINDER] == 1.0 && (s[17]).abs() < 1e-9);
        let high = face_where(&stacked, |s| {
            s[CYLINDER] == 1.0 && (s[17] - 2.0).abs() < 1e-9
        });
        assert_eq!(
            edit(&stacked, OP_MERGE_PICKED, &[low, high], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&stacked, OP_MERGE_PICKED, &[low], 1.0),
            Err(ERROR_POLICY_REFUSED)
        );
        // MergeAllCoplanar: the connected same-plane region of the picked face only.
        let s = summary(&edit(&pair, OP_MERGE_PICKED, &[bottom], 1.0).unwrap());
        assert_eq!((s[FACES], s[AIRTIGHT]), (9.0, 1.0));
    }

    #[test]
    fn merge_picked_refuses_two_coplanar_faces_that_share_no_edge() {
        // A 3x1x1 bar with a slot across its middle top: its two top faces lie on one plane
        // (z = 1) but do not touch.
        let slotted = fixture(13);
        let left = face_where(&slotted, |s| is_top(s, 1.0) && is_at_x(s, 0.0, 1.0));
        let right = face_where(&slotted, |s| is_top(s, 1.0) && is_at_x(s, 2.0, 3.0));
        assert_eq!(
            edit(&slotted, OP_MERGE_PICKED, &[left, right], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&slotted, OP_MERGE_PICKED, &[left], 1.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    #[test]
    fn split_face_cuts_only_the_picked_face_and_stays_airtight() {
        let drilled = fixture(2);
        let s0 = summary(&drilled);
        let top = face_where(&drilled, |s| is_top(s, 4.0));
        // U isocurve (constant v) away from the hole: two pieces.
        let s = summary(&split(&drilled, top, [0.5, 0.5, 4.0], 0).unwrap());
        assert_eq!(
            (s[FACES], s[PLANE], s[CYLINDER], s[AIRTIGHT]),
            (s0[FACES] + 1.0, s0[PLANE] + 1.0, 1.0, 1.0)
        );
        assert!((s[VOLUME] - s0[VOLUME]).abs() < 1e-9);
        // Both directions: four pieces.
        let s = summary(&split(&drilled, top, [0.5, 0.5, 4.0], 2).unwrap());
        assert_eq!((s[FACES], s[AIRTIGHT]), (s0[FACES] + 3.0, 1.0));
        // Through the hole: the isocurve is cut to the face, still two pieces.
        let s = summary(&split(&drilled, top, [2.0, 2.0 + 1.5, 4.0], 0).unwrap());
        assert_eq!((s[FACES], s[AIRTIGHT]), (s0[FACES] + 1.0, 1.0));
        // A point off the face is refused.
        assert_eq!(
            split(&drilled, top, [0.5, 0.5, 3.0], 0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    fn split_polyline(b: &[u8], face: u32, points: &[[f64; 3]]) -> Result<Vec<u8>, i64> {
        let flat: Vec<f64> = points.iter().flatten().copied().collect();
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_face_split_polyline_v1(
                b.as_ptr(),
                b.len(),
                face,
                flat.as_ptr(),
                points.len(),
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

    #[test]
    fn split_face_by_a_drawn_polyline_keeps_planar_pieces_and_stays_airtight() {
        let drilled = fixture(2);
        let s0 = summary(&drilled);
        let top = face_where(&drilled, |s| is_top(s, 4.0));
        // One straight segment across the top: two planar pieces.
        let s =
            summary(&split_polyline(&drilled, top, &[[-1.0, 0.5, 4.0], [5.0, 0.5, 4.0]]).unwrap());
        assert_eq!(
            (s[FACES], s[PLANE], s[CYLINDER], s[AIRTIGHT]),
            (s0[FACES] + 1.0, s0[PLANE] + 1.0, 1.0, 1.0)
        );
        assert!((s[VOLUME] - s0[VOLUME]).abs() < 1e-9);
        // A bent polyline cutting a corner off: two pieces, not an isocurve.
        let corner = [[-1.0, 0.5, 4.0], [0.5, 0.5, 4.0], [0.5, -1.0, 4.0]];
        let s = summary(&split_polyline(&drilled, top, &corner).unwrap());
        assert_eq!(
            (s[FACES], s[PLANE], s[AIRTIGHT]),
            (s0[FACES] + 1.0, s0[PLANE] + 1.0, 1.0)
        );
        // A vertex off the face's plane, a polyline that divides nothing, a curved face.
        assert_eq!(
            split_polyline(&drilled, top, &[[-1.0, 0.5, 4.0], [5.0, 0.5, 3.0]]),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            split_polyline(&drilled, top, &[[0.2, 0.2, 4.0], [0.4, 0.4, 4.0]]),
            Err(ERROR_POLICY_REFUSED)
        );
        let cyl = fixture(10);
        let side = face_where(&cyl, |s| s[CYLINDER] == 1.0);
        assert_eq!(
            split_polyline(&cyl, side, &[[1.0, 0.0, 0.5], [1.0, 0.0, 2.5]]),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            split_polyline(&drilled, top, &[[0.0, 0.5, 4.0]]),
            Err(ERROR_INVALID_ARGUMENT)
        );
    }

    #[test]
    fn split_face_cuts_its_isocurves_to_the_face_and_leaves_a_coplanar_neighbour() {
        // The L top's isocurves through (0.5, 1.5) run on across the square beside it, on
        // the same plane: only the L is cut (into four), the square stays one face.
        let ell = fixture(14);
        let s0 = summary(&ell);
        let top = face_where(&ell, |s| is_top(s, 1.0) && is_at_x(s, 0.0, 2.0));
        let s = summary(&split(&ell, top, [0.5, 1.5, 1.0], 2).unwrap());
        assert_eq!((s[FACES], s[AIRTIGHT]), (s0[FACES] + 3.0, 1.0));
        assert!((s[VOLUME] - 4.0).abs() < 1e-9, "{}", s[VOLUME]);
    }
    #[test]
    fn split_face_of_a_cylinder_side_by_its_circle_but_not_its_ruling() {
        let cyl = fixture(10);
        let side = face_where(&cyl, |s| s[CYLINDER] == 1.0);
        let s = summary(&split(&cyl, side, [1.0, 0.0, 1.5], 0).unwrap());
        assert_eq!(
            (s[FACES], s[CYLINDER], s[PLANE], s[AIRTIGHT]),
            (4.0, 2.0, 2.0, 1.0)
        );
        assert!(
            (s[VOLUME] - 3.0 * std::f64::consts::PI).abs() < 1e-9,
            "{}",
            s[VOLUME]
        );
        // A ruling of the closed side does not divide it.
        assert_eq!(
            split(&cyl, side, [1.0, 0.0, 1.5], 1),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            split(&cyl, 99, [1.0, 0.0, 1.5], 0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    #[test]
    fn shape_common_is_the_exact_overlap_volume() {
        // A radius-1 cylinder (z 0..3) on the corner of the 4x4x4 box: a quarter cylinder.
        let s = summary(&common(&fixture(10), &fixture(2)).unwrap());
        let quarter = std::f64::consts::PI / 4.0 * 3.0;
        assert!(
            (s[VOLUME] - quarter).abs() < 1e-9,
            "{} vs {quarter}",
            s[VOLUME]
        );
        assert_eq!(s[AIRTIGHT], 1.0);
        // The torus (R 5, r 1) and the cylinder do not meet: no common part.
        assert_eq!(common(&fixture(9), &fixture(10)), Err(ERROR_POLICY_REFUSED));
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

    fn silhouette(b: &[u8], d: [f64; 3]) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_silhouette_v1(b.as_ptr(), b.len(), d.as_ptr(), 3, out, cap)
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
    }

    /// (degree, first pole, last pole) per edge.
    fn ends(b: &[u8]) -> Vec<(u64, [f64; 3], [f64; 3])> {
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
        let p = |q: &serde_json::Value| [0, 1, 2].map(|k| q[k].as_f64().unwrap());
        v.iter()
            .map(|e| {
                let poles = e["poles"].as_array().unwrap();
                (
                    e["degree"].as_u64().unwrap(),
                    p(&poles[0]),
                    p(poles.last().unwrap()),
                )
            })
            .collect()
    }

    fn radius(p: [f64; 3]) -> f64 {
        (p[0] * p[0] + p[1] * p[1]).sqrt()
    }

    #[test]
    fn silhouette_of_a_sphere_from_the_top_is_its_exact_equator() {
        let s = ends(&silhouette(&fixture(8), [0.0, 0.0, -1.0]).unwrap());
        assert!(!s.is_empty());
        for (degree, a, b) in &s {
            assert_eq!(*degree, 2, "rational circle arcs: {s:?}");
            for p in [a, b] {
                assert!(
                    (radius(*p) - 2.0).abs() < 1e-9 && p[2].abs() < 1e-9,
                    "{s:?}"
                );
            }
        }
        // Any view direction: the great circle square to it.
        let d = [1.0, 2.0, -3.0];
        let side = ends(&silhouette(&fixture(8), d).unwrap());
        let n = 14f64.sqrt();
        for (_, a, _) in side {
            let dot = (a[0] * d[0] + a[1] * d[1] + a[2] * d[2]) / n;
            let r = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            assert!(dot.abs() < 1e-9 && (r - 2.0).abs() < 1e-9);
        }
    }

    #[test]
    fn silhouette_of_a_torus_from_the_top_is_two_circles_and_off_axis_is_refused() {
        let s = ends(&silhouette(&fixture(9), [0.0, 0.0, -1.0]).unwrap());
        let mut radii: Vec<f64> = s.iter().map(|e| radius(e.1)).collect();
        assert!(s.iter().all(|e| e.0 == 2 && e.1[2].abs() < 1e-9), "{s:?}");
        radii.sort_by(f64::total_cmp);
        assert!((radii[0] - 4.0).abs() < 1e-9, "{radii:?}");
        assert!((radii[radii.len() - 1] - 6.0).abs() < 1e-9, "{radii:?}");
        assert!(radii
            .iter()
            .all(|r| (r - 4.0).abs() < 1e-9 || (r - 6.0).abs() < 1e-9));
        assert_eq!(
            silhouette(&fixture(9), [0.0, 1.0, 0.0]),
            Err(ERROR_SMOOTHNESS_CREASE)
        );
    }

    #[test]
    fn silhouette_of_a_cylinder_is_two_rulings_from_the_front_and_its_rim_from_the_top() {
        let s = ends(&silhouette(&fixture(10), [0.0, 1.0, 0.0]).unwrap());
        assert_eq!(s.len(), 2, "two lines, no seam, no rims: {s:?}");
        let mut xs: Vec<f64> = s.iter().map(|e| e.1[0]).collect();
        xs.sort_by(f64::total_cmp);
        for (degree, a, b) in &s {
            assert_eq!(*degree, 1);
            assert!(((a[2] - b[2]).abs() - 3.0).abs() < 1e-9, "length h: {s:?}");
            assert!(a[1].abs() < 1e-9 && (a[0] - b[0]).abs() < 1e-12);
        }
        assert!(
            (xs[0] + 1.0).abs() < 1e-9 && (xs[1] - 1.0).abs() < 1e-9,
            "{xs:?}"
        );
        let top = ends(&silhouette(&fixture(10), [0.0, 0.0, -1.0]).unwrap());
        assert!(!top.is_empty());
        assert!(
            top.iter().all(|e| e.0 == 2
                && (e.1[2] - 3.0).abs() < 1e-9
                && (radius(e.1) - 1.0).abs() < 1e-9),
            "the top rim only: {top:?}"
        );
    }

    #[test]
    fn silhouette_of_a_cone_is_two_generators_through_the_apex() {
        let s = ends(&silhouette(&fixture(11), [0.0, 1.0, 0.0]).unwrap());
        assert_eq!(s.len(), 2, "{s:?}");
        for (degree, a, b) in &s {
            assert_eq!(*degree, 1);
            let (apex, base) = if a[2] > b[2] { (a, b) } else { (b, a) };
            assert!(
                (apex[2] - 4.0).abs() < 1e-9 && radius(*apex) < 1e-9,
                "{s:?}"
            );
            assert!(
                base[2].abs() < 1e-9 && (base[0].abs() - 2.0).abs() < 1e-9,
                "{s:?}"
            );
        }
    }

    #[test]
    fn silhouette_of_boxes_from_the_top_is_the_outer_rim_and_a_flat_face_has_none() {
        let s = ends(&silhouette(&fixture(0), [0.0, 0.0, -1.0]).unwrap());
        assert_eq!(
            s.len(),
            6,
            "the 2x1 rim, not the edge between the tops: {s:?}"
        );
        assert!(s.iter().all(|e| e.0 == 1 && (e.1[2] - 1.0).abs() < 1e-12));
        assert_eq!(
            silhouette(&fixture(1), [0.0, 0.0, -1.0]),
            Err(ERROR_POLICY_REFUSED)
        );
        let b = fixture(8);
        assert_eq!(
            unsafe {
                narwhal_geometry_core_silhouette_v1(
                    b.as_ptr(),
                    b.len(),
                    [0.0; 3].as_ptr(),
                    3,
                    ptr::null_mut(),
                    0,
                )
            },
            ERROR_INVALID_ARGUMENT
        );
    }

    fn silhouette_from(b: &[u8], eye: [f64; 3]) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_silhouette_from_v1(b.as_ptr(), b.len(), eye.as_ptr(), 3, out, cap)
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
    }

    /// From an eye point: a radius-2 sphere seen from (0,0,10) is one circle at z = 0.4,
    /// radius 2*sqrt(96)/10; a cylinder gives its two tangent rulings and its rims; a torus
    /// and an eye inside the sphere are refused; a parallel view stays as it was.
    #[test]
    fn silhouette_from_an_eye_point_is_the_tangent_cone_outline() {
        let s = ends(&silhouette_from(&fixture(8), [0.0, 0.0, 10.0]).unwrap());
        assert_eq!(s.len(), 1, "{s:?}");
        let (deg, p, _) = s[0];
        assert_eq!(deg, 2, "an exact circle");
        assert!((p[2] - 0.4).abs() < 1e-12, "{p:?}");
        assert!(
            (narwhal_detmath::DetMath::dhypot(p[0], p[1]) - 0.2 * 96f64.sqrt()).abs() < 1e-12,
            "{p:?}"
        );
        assert_eq!(
            silhouette_from(&fixture(8), [0.0, 0.0, 1.0]),
            Err(ERROR_POLICY_REFUSED),
            "inside the sphere: nothing"
        );
        let c = ends(&silhouette_from(&fixture(10), [5.0, 0.0, 1.5]).unwrap());
        let rulings: Vec<_> = c.iter().filter(|e| e.0 == 1).collect();
        assert_eq!(rulings.len(), 2, "{c:?}");
        for (_, p, q) in rulings {
            assert!((p[0] - 0.2).abs() < 1e-12 && (p[1].abs() - 0.96f64.sqrt()).abs() < 1e-12);
            assert!(
                (p[0] - q[0]).abs() < 1e-12 && (p[1] - q[1]).abs() < 1e-12,
                "along Z"
            );
        }
        assert_eq!(
            silhouette_from(&fixture(9), [0.0, 0.0, 10.0]),
            Err(ERROR_SMOOTHNESS_CREASE)
        );
        let parallel = ends(&silhouette(&fixture(8), [0.0, 0.0, -1.0]).unwrap());
        assert!(
            (narwhal_detmath::DetMath::dhypot(parallel[0].1[0], parallel[0].1[1]) - 2.0).abs()
                < 1e-12
        );
    }

    /// The edge (0-based) whose loop is one degree-`degree` edge, of `count` edges.
    fn loop_edge(b: &[u8], count: u32, want: impl Fn(&[(u32, usize)]) -> bool) -> u32 {
        (0..count)
            .find(|&e| edit(b, OP_LOOP_EDGES, &[e], 0.0).is_ok_and(|l| want(&curves(&l))))
            .expect("such an edge")
    }

    #[test]
    fn untrim_loop_drops_the_picked_hole_and_refuses_a_natural_edge() {
        let square = fixture(1);
        let hole = loop_edge(&square, 5, |c| c.len() == 1 && c[0].0 == 2);
        let side = loop_edge(&square, 5, |c| c.len() == 4);
        let full = edit(&square, OP_UNTRIM_LOOP, &[hole], 0.0).unwrap();
        let s = summary(&full);
        assert_eq!((s[FACES], s[PLANE]), (1.0, 1.0));
        assert_eq!(&s[15..21], &[-2.0, -2.0, 0.0, 2.0, 2.0, 0.0]);
        assert_eq!(curves(&full).len(), 4, "the hole is gone");
        let area = area(&full);
        assert!((area - 16.0).abs() < 1e-9, "{area}");
        assert_eq!(
            edit(&square, OP_UNTRIM_LOOP, &[side], 0.0),
            Err(ERROR_POLICY_REFUSED),
            "the square's own edge is its natural bound"
        );
        let kept = curves(&edit(&square, OP_LOOP_EDGES, &[hole], 0.0).unwrap());
        assert!(
            kept.len() == 1 && kept[0].0 == 2,
            "the hole as one rational circle: {kept:?}"
        );
        // A shared edge of a solid is no trim of one surface: not even the hole rims.
        let drilled = fixture(2);
        for e in 0..32 {
            assert_eq!(
                edit(&drilled, OP_UNTRIM_LOOP, &[e], 0.0),
                Err(ERROR_POLICY_REFUSED),
                "edge {e}"
            );
        }
        assert_eq!(
            edit(&square, OP_UNTRIM_LOOP, &[99], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    /// Untrim on a face of a POLYSURFACE: a hole whose edges belong to that face alone is
    /// dropped and the neighbour kept untouched (the shared edge stays shared); the outer
    /// loop of a face sharing an edge is refused; an isolated face of a compound grows to
    /// its natural bounds with the other face kept.
    #[test]
    fn untrim_loop_on_a_polysurface_face_replaces_that_face_alone() {
        let joined = fixture(15);
        let n = curves(&joined).len() as u32;
        let s0 = summary(&joined);
        assert_eq!((s0[FACES], s0[PLANE]), (2.0, 2.0));
        let hole = loop_edge(&joined, n, |c| c.len() == 1 && c[0].0 == 2);
        let full = edit(&joined, OP_UNTRIM_LOOP, &[hole], 0.0).unwrap();
        let s = summary(&full);
        assert_eq!((s[FACES], s[PLANE]), (2.0, 2.0), "both faces kept");
        assert_eq!(&s[15..21], &[-2.0, -2.0, 0.0, 6.0, 2.0, 0.0]);
        assert!((area(&full) - 32.0).abs() < 1e-9, "{}", area(&full));
        assert_eq!(
            curves(&full).len(),
            7,
            "the hole gone, the shared edge once"
        );
        // Every other edge sits on an outer loop that shares the x = 2 edge: refused.
        for e in (0..n).filter(|&e| e != hole) {
            assert_eq!(
                edit(&joined, OP_UNTRIM_LOOP, &[e], 0.0),
                Err(ERROR_POLICY_REFUSED),
                "edge {e}"
            );
        }
        let apart = fixture(16);
        let m = curves(&apart).len() as u32;
        let rim = (0..m)
            .find(|&e| {
                edit(&apart, OP_LOOP_EDGES, &[e], 0.0)
                    .is_ok_and(|l| ends(&l).iter().all(|c| (radius(c.1) - 1.0).abs() < 1e-9))
            })
            .expect("the rim");
        let grown = edit(&apart, OP_UNTRIM_LOOP, &[rim], 0.0).unwrap();
        let s = summary(&grown);
        assert_eq!((s[FACES], s[PLANE]), (2.0, 2.0));
        let want = 4.0 - std::f64::consts::PI * 0.0625 + 1.0;
        assert!((area(&grown) - want).abs() < 1e-9, "{}", area(&grown));
    }

    fn area(b: &[u8]) -> f64 {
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

    #[test]
    fn untrim_loop_of_an_outer_trim_gives_the_natural_bounds_and_keeps_the_hole() {
        let disk = fixture(12);
        let n = curves(&disk).len() as u32;
        let rim = (0..n)
            .find(|&e| {
                edit(&disk, OP_LOOP_EDGES, &[e], 0.0)
                    .is_ok_and(|l| ends(&l).iter().all(|c| (radius(c.1) - 1.0).abs() < 1e-9))
            })
            .expect("the rim");
        let grown = edit(&disk, OP_UNTRIM_LOOP, &[rim], 0.0).unwrap();
        let s = summary(&grown);
        assert_eq!((s[FACES], s[PLANE]), (1.0, 1.0));
        assert_eq!(&s[15..21], &[-1.0, -1.0, 0.0, 1.0, 1.0, 0.0]);
        let want = 4.0 - std::f64::consts::PI * 0.0625;
        assert!(
            (area(&grown) - want).abs() < 1e-9,
            "2x2 keeping the hole: {}",
            area(&grown)
        );
        let disk_area = std::f64::consts::PI * (1.0 - 0.0625);
        assert!((area(&disk) - disk_area).abs() < 1e-9);
    }
    /// (face, outer, seam) of every face edge `e` bounds.
    fn borders(b: &[u8], e: u32) -> Result<Vec<(u32, bool, bool)>, i64> {
        let call = |out: *mut u32, cap: usize| unsafe {
            narwhal_geometry_core_edge_borders_v1(b.as_ptr(), b.len(), e, out, cap)
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u32; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out
            .iter()
            .map(|v| (v / 4, v & 1 != 0, v & 2 != 0))
            .collect())
    }

    #[test]
    fn an_edge_names_every_face_it_bounds_and_the_side() {
        // The disk with a square hole: the rim on the outer loop, the four others not.
        let disk = fixture(18);
        let all: Vec<_> = (0..5).map(|e| borders(&disk, e).unwrap()).collect();
        assert!(all.iter().all(|f| f.len() == 1 && f[0].0 == 0 && !f[0].2));
        assert_eq!(all.iter().filter(|f| f[0].1).count(), 1, "{all:?}");
        assert_eq!(borders(&disk, 5), Err(ERROR_POLICY_REFUSED));
        // A cylinder: two rims, each on the outer loop of a cap and of the side, and the
        // side's seam.
        let cylinder = fixture(10);
        let all: Vec<_> = (0..3).map(|e| borders(&cylinder, e).unwrap()).collect();
        let rims = all.iter().filter(|f| f.len() == 2);
        assert!(rims.clone().flatten().all(|f| f.1 && !f.2));
        assert_eq!(rims.count(), 2);
        assert_eq!(
            all.iter()
                .filter(|f| f.len() == 1 && f[0].1 && f[0].2)
                .count(),
            1,
            "the seam: {all:?}"
        );
        // One value too few to write into is refused.
        let rim = all.iter().position(|f| f.len() == 2).unwrap() as u32;
        let mut one = [0u32];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_edge_borders_v1(
                    cylinder.as_ptr(),
                    cylinder.len(),
                    rim,
                    one.as_mut_ptr(),
                    1,
                )
            },
            ERROR_BUFFER_TOO_SMALL
        );
    }

    #[test]
    fn untrim_outer_gives_the_natural_bounds_and_keeps_the_square_hole() {
        let disk = fixture(18);
        let grown = edit(&disk, OP_UNTRIM_OUTER, &[0], 0.0).unwrap();
        let s = summary(&grown);
        assert_eq!((s[FACES], s[PLANE]), (1.0, 1.0));
        assert_eq!(&s[15..21], &[-1.0, -1.0, 0.0, 1.0, 1.0, 0.0]);
        assert!((area(&grown) - 3.75).abs() < 1e-9, "{}", area(&grown));
        let mut hole = 0;
        for (degree, a, b) in ends(&grown) {
            assert_eq!(degree, 1, "only straight edges are left");
            hole += usize::from(
                [a, b]
                    .iter()
                    .all(|p| p[0].abs() == 0.25 && p[1].abs() == 0.25),
            );
        }
        assert_eq!(hole, 4, "the square hole is the source's own");
        let rim = curves(&edit(&disk, OP_OUTER_EDGES, &[0], 0.0).unwrap());
        assert!(
            rim.len() == 1 && rim[0].0 == 2,
            "one rational circle: {rim:?}"
        );
        // Nothing to grow: the square is natural already. More or fewer faces: refused.
        for (b, faces) in [
            (&fixture(1), &[0][..]),
            (&disk, &[]),
            (&fixture(0), &[0, 1]),
        ] {
            assert_eq!(
                edit(b, OP_UNTRIM_OUTER, faces, 0.0),
                Err(ERROR_POLICY_REFUSED)
            );
        }
        for (b, faces) in [(&disk, &[][..]), (&fixture(0), &[0, 1])] {
            assert_eq!(
                edit(b, OP_OUTER_EDGES, faces, 0.0),
                Err(ERROR_POLICY_REFUSED)
            );
        }
    }

    /// A shared rim is no obstacle: the cap of a cylinder is taken on its own.
    #[test]
    fn untrim_outer_takes_the_cap_of_a_cylinder_alone() {
        let cylinder = fixture(10);
        let grown: Vec<f64> = (0..3)
            .filter_map(|f| edit(&cylinder, OP_UNTRIM_OUTER, &[f], 0.0).ok())
            .map(|b| area(&b))
            .collect();
        assert_eq!(grown.len(), 2, "both caps, not the side");
        assert!(grown.iter().all(|a| (a - 4.0).abs() < 1e-9), "{grown:?}");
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

    fn replayed(json: &str) -> Vec<u8> {
        crate::recipe::replay_recipe(json.as_bytes(), 0).expect("the recipe replays")
    }

    const CONE: usize = 5;
    const SPHERE: usize = 6;

    /// The first face of type slot `slot`.
    fn face_of(b: &[u8], slot: usize) -> u32 {
        face_where(b, |s| s[slot] == 1.0)
    }

    #[test]
    fn unroll_a_cylinder_wall_is_an_exact_rectangle() {
        // Radius 2, so a development that forgot the radius (u, v) -> (u, v) fails.
        let cyl = replayed(r#"{"kind":"cylinder","radius":2,"height":2}"#);
        let flat = edit(&cyl, OP_UNROLL, &[face_of(&cyl, CYLINDER)], 0.0).unwrap();
        let s = summary(&flat);
        assert_eq!((s[PLANE], s[CYLINDER], s[FACES]), (1.0, 0.0, 1.0));
        let tau = 4.0 * std::f64::consts::PI;
        assert!(
            (area(&flat) - 2.0 * tau).abs() < 1e-12 * 2.0 * tau,
            "{}",
            area(&flat)
        );
        // bounds [15..21): the 2 pi x 2 rectangle at the origin in z = 0.
        let b = &s[15..21];
        for (got, want) in b.iter().zip([0.0, 0.0, 0.0, tau, 2.0, 0.0]) {
            assert!((got - want).abs() < 1e-9, "{b:?}");
        }
        // Its edges are straight (lines, or degree-1 pieces).
        assert!(
            curves(&flat).iter().all(|(d, _)| *d == 1),
            "{:?}",
            curves(&flat)
        );
    }

    #[test]
    fn unroll_a_cone_is_an_exact_sector_and_double_curvature_is_refused() {
        let cone = replayed(r#"{"kind":"cone","radius":2,"height":5}"#);
        let side = face_of(&cone, CONE);
        let flat = edit(&cone, OP_UNROLL, &[side], 0.0).unwrap();
        let s = summary(&flat);
        assert_eq!((s[PLANE], s[FACES]), (1.0, 1.0));
        let l = 29f64.sqrt();
        let lateral = std::f64::consts::PI * 2.0 * l;
        assert!(
            (area(&flat) - lateral).abs() < 1e-9 * lateral,
            "{}",
            area(&flat)
        );
        // Two radial lines and one rational arc of radius l (the slant length).
        let c = curves(&flat);
        assert_eq!(c.iter().filter(|(d, _)| *d == 1).count(), 2, "{c:?}");
        assert_eq!(c.iter().filter(|(d, _)| *d == 2).count(), 1, "{c:?}");
        // The whole cone: the side and the base disc, laid out side by side 1 apart.
        let both = edit(&cone, OP_UNROLL, &[], 1.0).unwrap();
        let s2 = summary(&both);
        assert_eq!((s2[PLANE], s2[FACES]), (2.0, 2.0));
        assert!((area(&both) - lateral - 4.0 * std::f64::consts::PI).abs() < 1e-9);
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        assert_eq!(summary(&sphere)[SPHERE], 1.0);
        assert_eq!(
            edit(&sphere, OP_UNROLL, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    /// UnrollSrf through `narwhal_geometry_core_unroll_v1`: (flat result, carried curves,
    /// points out).
    #[allow(clippy::type_complexity)]
    fn unroll(
        b: &[u8],
        faces: &[u32],
        carry: &[u8],
        points: &[f64],
        joined: bool,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<f64>), i64> {
        let mut moved = vec![0.0; points.len()];
        let mut call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_unroll_v1(
                b.as_ptr(),
                b.len(),
                faces.as_ptr(),
                faces.len(),
                carry.as_ptr(),
                carry.len(),
                points.as_ptr(),
                points.len() / 3,
                1.0,
                u32::from(joined),
                3,
                out,
                cap,
                moved.as_mut_ptr(),
            )
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        let both = parts(&out);
        assert_eq!(both.len(), 2, "[flat, carried]");
        Ok((both[0].clone(), both[1].clone(), moved))
    }

    /// Each face's own summary bounds [15..21).
    fn face_bounds(b: &[u8]) -> Vec<[f64; 6]> {
        let n = summary(b)[FACES] as u32;
        (0..n)
            .map(|k| {
                let others: Vec<u32> = (0..n).filter(|j| *j != k).collect();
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
                assert!(size > 0, "{size}");
                let mut one = vec![0u8; size as usize];
                call(one.as_mut_ptr(), one.len());
                let s = summary(&one);
                [s[15], s[16], s[17], s[18], s[19], s[20]]
            })
            .collect()
    }

    /// The top-level children of a BinTools compound.
    fn parts(b: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for index in 0.. {
            let call = |o: *mut u8, cap: usize| unsafe {
                crate::surface_split::narwhal_geometry_core_compound_part_v1(
                    b.as_ptr(),
                    b.len(),
                    index,
                    3,
                    o,
                    cap,
                )
            };
            let n = call(ptr::null_mut(), 0);
            if n <= 0 {
                break;
            }
            let mut part = vec![0u8; n as usize];
            assert_eq!(call(part.as_mut_ptr(), part.len()), n);
            out.push(part);
        }
        out
    }

    /// Explode=No keeps faces joined along the edges they shared: a box (with faces of both
    /// orientations, so a development that forgot to mirror a reversed face cannot match)
    /// stays one six-face net, exact area, in z = 0; Explode=Yes gives six pieces.
    #[test]
    fn unroll_joined_keeps_a_box_one_flat_net() {
        let box6 = replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#);
        let joined = edit(&box6, OP_UNROLL_JOINED, &[], 1.0).unwrap();
        let pieces = parts(&joined);
        assert_eq!(pieces.len(), 1, "one joined net");
        let s = summary(&pieces[0]);
        assert_eq!((s[FACES], s[PLANE]), (6.0, 6.0));
        assert!((area(&joined) - 52.0).abs() < 1e-9, "{}", area(&joined));
        assert!(
            s[17].abs() < 1e-9 && s[20].abs() < 1e-9,
            "flat in z = 0: {s:?}"
        );
        // Laid out, not stacked: no two faces' (axis-aligned) rectangles overlap, and the
        // net spans more than its largest face.
        let rects = face_bounds(&pieces[0]);
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let w = a[3].min(b[3]) - a[0].max(b[0]);
                let h = a[4].min(b[4]) - a[1].max(b[1]);
                assert!(w <= 1e-9 || h <= 1e-9, "faces overlap: {a:?} {b:?}");
            }
        }
        assert!((s[18] - s[15]).max(s[19] - s[16]) > 4.0 + 1e-9, "{s:?}");
        let (same, _, _) = unroll(&box6, &[], &[], &[], true).unwrap();
        assert_eq!(parts(&same).len(), 1);
        let exploded = edit(&box6, OP_UNROLL, &[], 1.0).unwrap();
        assert_eq!(parts(&exploded).len(), 6);
        // Two joined planar faces (the holed square beside a plain one): one polysurface.
        let two = fixture(15);
        let flat = edit(&two, OP_UNROLL_JOINED, &[], 1.0).unwrap();
        let p = parts(&flat);
        assert_eq!(p.len(), 1);
        assert_eq!(summary(&p[0])[FACES], 2.0);
        // A cylinder's wall and caps share circles that develop as a line and a circle:
        // they cannot rejoin flat, so three pieces; a sphere is still refused.
        let cyl = replayed(r#"{"kind":"cylinder","radius":2,"height":2}"#);
        assert_eq!(
            parts(&edit(&cyl, OP_UNROLL_JOINED, &[], 1.0).unwrap()).len(),
            3
        );
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        assert_eq!(
            edit(&sphere, OP_UNROLL_JOINED, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    /// Curves and points on the surface go along: a cylinder's two rim circles become two
    /// straight lines of the exact arc length 2 pi R, a point on the wall lands on the flat
    /// rectangle, a point off it is NaN; on a plane any curve is carried by a rigid motion.
    #[test]
    fn unroll_carries_curves_and_points_on_the_surface() {
        let cyl = replayed(r#"{"kind":"cylinder","radius":2,"height":2}"#);
        let wall = face_of(&cyl, CYLINDER);
        let rims = edit(&cyl, OP_BORDER, &[wall], 0.0).unwrap();
        // The bottom cap first: the wall (and all it carries) is placed after it, past
        // x = 4. A curve on two picked faces goes with the first: the bottom rim stays a
        // circle on the cap, the top rim becomes a line on the wall.
        let cap = face_where(&cyl, |s| s[PLANE] == 1.0 && s[20] == 0.0);
        let points = [0.0, 2.0, 1.0, 10.0, 10.0, 10.0];
        let (flat, carried, moved) = unroll(&cyl, &[cap, wall], &rims, &points, false).unwrap();
        let tau = 4.0 * std::f64::consts::PI;
        let e = ends(&carried);
        assert_eq!(e.len(), 2, "both rims: {e:?}");
        let lines: Vec<_> = e.iter().filter(|(d, _, _)| *d == 1).collect();
        assert_eq!(lines.len(), 1, "{e:?}");
        let (_, a, b) = lines[0];
        let len = narwhal_detmath::DetMath::dhypot(a[0] - b[0], a[1] - b[1]);
        assert!((len - tau).abs() < 1e-9, "arc length {len}");
        assert!(a[2].abs() < 1e-12 && b[2].abs() < 1e-12);
        assert!(
            a[0].min(b[0]) >= 5.0 - 1e-9,
            "on the placed wall: {a:?} {b:?}"
        );
        assert!(
            (a[1] - 2.0).abs() < 1e-9 && (b[1] - 2.0).abs() < 1e-9,
            "{a:?}"
        );
        let circle: Vec<_> = e.iter().filter(|(d, _, _)| *d == 2).collect();
        assert_eq!(circle.len(), 1, "the bottom rim, still exact: {e:?}");
        assert!(circle[0].1[0] <= 4.0 + 1e-9 && circle[0].1[2].abs() < 1e-12);
        // (0, 2, 1) is a quarter turn round the wall: R u = pi along it, 1 up.
        let wall_x = a[0].min(b[0]);
        let q = (moved[0] - wall_x).min(wall_x + tau - moved[0]);
        assert!(
            (q - std::f64::consts::PI).abs() < 1e-9,
            "{moved:?} {wall_x}"
        );
        assert!(
            (moved[1] - 1.0).abs() < 1e-9 && moved[2].abs() < 1e-12,
            "{moved:?}"
        );
        assert_eq!(summary(&flat)[FACES], 2.0);
        assert!(moved[3..].iter().all(|v| v.is_nan()), "{moved:?}");
        // A cone's base ring goes along as an exact arc (rational, degree 2).
        let cone2 = replayed(r#"{"kind":"cone","radius":2,"height":5}"#);
        let side = face_of(&cone2, CONE);
        let ring = edit(&cone2, OP_BORDER, &[side], 0.0).unwrap();
        let (_, arc, _) = unroll(&cone2, &[side], &ring, &[], false).unwrap();
        let c = curves(&arc);
        assert!(c.len() == 1 && c[0].0 == 2, "{c:?}");
        // A curve on no picked face (a wider cone's rim) is left out.
        let cone = replayed(r#"{"kind":"cone","radius":5,"height":5}"#);
        let far = edit(&cone, OP_BORDER, &[face_of(&cone, CONE)], 0.0).unwrap();
        let (_, none, _) = unroll(&cyl, &[wall], &far, &[], false).unwrap();
        assert!(curves_or_none(&none).is_empty());
        // A plane face and its own border: four lines, the same lengths as before.
        let box6 = replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#);
        let top = face_where(&box6, |s| s[PLANE] == 1.0 && s[17] == 4.0 && s[20] == 4.0);
        let border = edit(&box6, OP_BORDER, &[top], 0.0).unwrap();
        let (flat_top, lines, _) = unroll(&box6, &[top], &border, &[], false).unwrap();
        let t = summary(&flat_top);
        for (_, a, b) in ends(&lines) {
            for p in [a, b] {
                assert!(p[2].abs() < 1e-9, "on the flat face: {p:?} {t:?}");
                assert!((0..2).all(|k| p[k] >= t[15 + k] - 1e-9 && p[k] <= t[18 + k] + 1e-9));
            }
        }
        let mut lens: Vec<f64> = ends(&lines)
            .iter()
            .map(|(_, a, b)| narwhal_detmath::DetMath::dhypot(a[0] - b[0], a[1] - b[1]))
            .collect();
        lens.sort_by(f64::total_cmp);
        for (got, want) in lens.iter().zip([2.0, 2.0, 3.0, 3.0]) {
            assert!((got - want).abs() < 1e-9, "{lens:?}");
        }
        assert_eq!(lens.len(), 4);
    }

    fn curves_or_none(b: &[u8]) -> Vec<(u32, usize)> {
        let n = unsafe {
            crate::exact_conversion::narwhal_geometry_core_edge_curves_v1(
                b.as_ptr(),
                b.len(),
                ptr::null_mut(),
                0,
            )
        };
        if n <= 2 {
            Vec::new()
        } else {
            curves(b)
        }
    }

    extern "C" {
        fn narwhal_occt_adapter_edge_count(input: *const u8, length: usize) -> i32;
        fn narwhal_occt_adapter_merge_edges_fixture(
            kind: u32,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
    }

    fn edges(b: &[u8]) -> i32 {
        unsafe { narwhal_occt_adapter_edge_count(b.as_ptr(), b.len()) }
    }

    fn split_edge_fixture(kind: u32) -> Vec<u8> {
        let mut n = 0;
        unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, ptr::null_mut(), 0, &mut n) };
        let mut b = vec![0u8; n];
        assert_eq!(
            unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, b.as_mut_ptr(), n, &mut n) },
            0
        );
        b
    }

    /// The edges (0-based) RemoveEdge accepts, with each result.
    fn removable(b: &[u8]) -> Vec<(u32, Vec<u8>)> {
        (0..edges(b) as u32)
            .filter_map(|e| edit(b, OP_REMOVE_EDGE, &[e], 0.0).ok().map(|r| (e, r)))
            .collect()
    }

    /// A box whose top is split by one line: only that line's edge is removable, and the
    /// result is the airtight 6-face, 12-edge box of the same volume.
    #[test]
    fn remove_edge_restores_a_six_face_box() {
        let split = fixture(17);
        let s0 = summary(&split);
        assert_eq!((s0[PLANE], s0[FACES], s0[2]), (7.0, 7.0, 1.0), "{s0:?}");
        let ok = removable(&split);
        assert_eq!(ok.len(), 1, "only the split line between the two top faces");
        let s = summary(&ok[0].1);
        assert_eq!((s[1], s[2], s[PLANE], s[FACES]), (1.0, 1.0, 6.0, 6.0));
        assert!((s[21] - 24.0).abs() < 1e-9, "volume {}", s[21]);
        assert_eq!(edges(&ok[0].1), 12, "the split box edges rejoin");
        // A plain box: every edge is between two different planes.
        let box6 = replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#);
        assert!(removable(&box6).is_empty());
        assert_eq!(
            edit(&split, OP_REMOVE_EDGE, &[99], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&split, OP_REMOVE_EDGE, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    /// A box edge split in two merges back (13 -> 12 edges, faces unchanged); a second run
    /// has nothing to merge; a cylinder's split rim merges and keeps its CYLINDER face.
    #[test]
    fn merge_all_edges_merges_split_edges_once() {
        let split = split_edge_fixture(0);
        assert_eq!(edges(&split), 13);
        let merged = edit(&split, OP_MERGE_ALL_EDGES, &[], 0.0).unwrap();
        assert_eq!(edges(&merged), 12);
        let s = summary(&merged);
        assert_eq!((s[1], s[2], s[PLANE], s[FACES]), (1.0, 1.0, 6.0, 6.0));
        assert_eq!(
            edit(&merged, OP_MERGE_ALL_EDGES, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        let square = split_edge_fixture(4);
        assert_eq!(edges(&square), 6);
        assert_eq!(
            edges(&edit(&square, OP_MERGE_ALL_EDGES, &[], 0.0).unwrap()),
            4
        );
        let rim = split_edge_fixture(2);
        let after = edit(&rim, OP_MERGE_ALL_EDGES, &[], 0.0).unwrap();
        assert_eq!(edges(&after), edges(&rim) - 1);
        assert_eq!(summary(&after)[CYLINDER], 1.0);
        let l_shape = split_edge_fixture(3);
        assert_eq!(
            edit(&l_shape, OP_MERGE_ALL_EDGES, &[], 0.0),
            Err(ERROR_POLICY_REFUSED),
            "kinks never merge"
        );
    }

    /// Edges used by one face only (naked).
    fn naked(b: &[u8]) -> usize {
        use crate::document_master::narwhal_geometry_core_edge_face_counts_v1 as counts;
        let n = unsafe { counts(b.as_ptr(), b.len(), ptr::null_mut(), 0) };
        assert!(n > 0, "{n}");
        let mut out = vec![0u32; n as usize];
        unsafe { counts(b.as_ptr(), b.len(), out.as_mut_ptr(), out.len()) };
        out.iter().filter(|&&c| c == 1).count()
    }

    /// UnjoinEdge on a box: one edge becomes two naked edges, the six planes and the
    /// box's extents stay exactly; two edges give four. Naked edges, repeats and out of
    /// range indices are refused.
    #[test]
    fn unjoin_edge_opens_one_box_edge() {
        let box6 = replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#);
        let s0 = summary(&box6);
        assert_eq!(naked(&box6), 0);
        let one = edit(&box6, OP_UNJOIN_EDGES, &[0], 0.0).unwrap();
        let s = summary(&one);
        assert_eq!(
            (s[1], s[2], s[PLANE], s[FACES]),
            (1.0, 0.0, 6.0, 6.0),
            "{s:?}"
        );
        assert_eq!(&s[15..21], &s0[15..21], "nothing moved");
        assert_eq!(naked(&one), 2);
        assert_eq!(edges(&one), 13, "one edge more");
        let two = edit(&box6, OP_UNJOIN_EDGES, &[0, 5], 0.0).unwrap();
        assert_eq!(naked(&two), 4);
        // Unjoining the now naked edge again is refused.
        let naked_index = (0..edges(&one) as u32)
            .find(|&e| edit(&one, OP_UNJOIN_EDGES, &[e], 0.0).is_err())
            .expect("a naked edge");
        assert!(edit(&one, OP_UNJOIN_EDGES, &[naked_index], 0.0).is_err());
        assert_eq!(
            edit(&box6, OP_UNJOIN_EDGES, &[0, 0], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&box6, OP_UNJOIN_EDGES, &[99], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        assert_eq!(
            edit(&box6, OP_UNJOIN_EDGES, &[], 0.0),
            Err(ERROR_POLICY_REFUSED)
        );
        // A cylinder: the seam is never unjoined, and each rim would cut its cap loose
        // from the shell -- refused, never split into pieces silently.
        let cyl = replayed(r#"{"kind":"cylinder","radius":1,"height":2}"#);
        assert!((0..edges(&cyl) as u32).all(|e| edit(&cyl, OP_UNJOIN_EDGES, &[e], 0.0).is_err()));
    }
}
