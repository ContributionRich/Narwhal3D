// SPDX-License-Identifier: GPL-3.0-or-later
//! Display-only sub-object (face/edge/vertex) picking and selection toggle.
//!
//! Inputs are projected screen-space geometry `(x, y, depth)` and opaque IDs;
//! no document geometry crosses the boundary.

use std::{mem, ptr, slice};

use crate::{python_hypot2, valid_slice_len, ERR_INPUT, ERR_NULL, ERR_SIZE};

pub const SUBOBJECT_KIND_NONE: u8 = 0;
pub const SUBOBJECT_KIND_FACE: u8 = 1;
pub const SUBOBJECT_KIND_EDGE: u8 = 2;
pub const SUBOBJECT_KIND_VERTEX: u8 = 3;

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn overlaps_outputs(inputs: &[Option<(usize, usize)>], outputs: &[Option<(usize, usize)>]) -> bool {
    for (i, a) in outputs.iter().enumerate() {
        let Some((a0, a1)) = *a else { continue };
        for b in outputs.iter().skip(i + 1) {
            let Some((b0, b1)) = *b else { continue };
            if a0 < b1 && b0 < a1 {
                return true;
            }
        }
        for b in inputs {
            let Some((b0, b1)) = *b else { continue };
            if a0 < b1 && b0 < a1 {
                return true;
            }
        }
    }
    false
}

#[inline]
fn bary_depth(px: f64, py: f64, tri: &[f64]) -> Option<f64> {
    let (x1, y1, d1) = (tri[0], tri[1], tri[2]);
    let (x2, y2, d2) = (tri[3], tri[4], tri[5]);
    let (x3, y3, d3) = (tri[6], tri[7], tri[8]);
    let den = (y2 - y3) * (x1 - x3) + (x3 - x2) * (y1 - y3);
    if !den.is_finite() || den.abs() < 1e-12 {
        return None;
    }
    let a = ((y2 - y3) * (px - x3) + (x3 - x2) * (py - y3)) / den;
    let b = ((y3 - y1) * (px - x3) + (x1 - x3) * (py - y3)) / den;
    let c = 1.0 - a - b;
    let eps = -1e-9;
    if !a.is_finite() || !b.is_finite() || !c.is_finite() || a < eps || b < eps || c < eps {
        return None;
    }
    let depth = a * d1 + b * d2 + c * d3;
    depth.is_finite().then_some(depth)
}

#[inline]
fn closest_on_polyline(px: f64, py: f64, pts: &[f64]) -> Option<(f64, f64)> {
    let n = pts.len() / 3;
    if n == 0 {
        return None;
    }
    if n == 1 {
        let d = python_hypot2(px - pts[0], py - pts[1]);
        return Some((d, pts[2]));
    }
    let mut best: Option<(f64, f64)> = None;
    for i in 0..(n - 1) {
        let ax = pts[i * 3];
        let ay = pts[i * 3 + 1];
        let ad = pts[i * 3 + 2];
        let bx = pts[(i + 1) * 3];
        let by = pts[(i + 1) * 3 + 1];
        let bd = pts[(i + 1) * 3 + 2];
        let dx = bx - ax;
        let dy = by - ay;
        let ll = dx * dx + dy * dy;
        let t = if ll == 0.0 {
            0.0
        } else {
            let raw = ((px - ax) * dx + (py - ay) * dy) / ll;
            if raw.is_nan() {
                1.0
            } else {
                raw.clamp(0.0, 1.0)
            }
        };
        let d = python_hypot2(px - (ax + t * dx), py - (ay + t * dy));
        if best.is_none_or(|(best_d, _)| d < best_d) {
            best = Some((d, ad + t * (bd - ad)));
        }
    }
    best
}

#[inline]
fn distance_to_polyline_2d(px: f64, py: f64, pts: &[f64]) -> Option<f64> {
    let n = pts.len() / 2;
    if n == 0 {
        return None;
    }
    if n == 1 {
        return Some(python_hypot2(px - pts[0], py - pts[1]));
    }
    let mut best: Option<f64> = None;
    for i in 0..(n - 1) {
        let ax = pts[i * 2];
        let ay = pts[i * 2 + 1];
        let bx = pts[(i + 1) * 2];
        let by = pts[(i + 1) * 2 + 1];
        let dx = bx - ax;
        let dy = by - ay;
        let d = if dx == 0.0 && dy == 0.0 {
            python_hypot2(px - ax, py - ay)
        } else {
            let raw = ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy);
            let t = if raw.is_nan() {
                1.0
            } else {
                raw.clamp(0.0, 1.0)
            };
            python_hypot2(px - (ax + t * dx), py - (ay + t * dy))
        };
        if best.is_none_or(|best_d| d < best_d) {
            best = Some(d);
        }
    }
    best
}

#[inline]
fn valid_offsets(offsets: &[u64], total: usize) -> bool {
    let Ok(total_u64) = u64::try_from(total) else {
        return false;
    };
    offsets.first() == Some(&0)
        && offsets.last() == Some(&total_u64)
        && !offsets.windows(2).any(|pair| pair[0] > pair[1])
}

#[allow(clippy::too_many_arguments)]
fn pick_part_core(
    tri_corners: &[f64],
    face_offsets: &[u64],
    face_count: usize,
    edge_points: &[f64],
    edge_offsets: &[u64],
    edge_count: usize,
    vertex_points: &[f64],
    vertex_valid: &[u8],
    cursor: [f64; 2],
    tolerance: f64,
    occlude: bool,
    depth_slack: f64,
) -> (u8, u64) {
    let mut front: Option<(f64, usize)> = None;
    for face_idx in 0..face_count {
        let start = face_offsets[face_idx] as usize;
        let end = face_offsets[face_idx + 1] as usize;
        for tri_idx in start..end {
            let tri = &tri_corners[tri_idx * 9..tri_idx * 9 + 9];
            if let Some(d) = bary_depth(cursor[0], cursor[1], tri) {
                if front.is_none_or(|(best_d, _)| d < best_d) {
                    front = Some((d, face_idx));
                }
            }
        }
    }

    let visible = |depth: f64| -> bool {
        if !occlude {
            return true;
        }
        let Some((front_d, _)) = front else {
            return true;
        };
        depth <= front_d + depth_slack * front_d.abs().max(1.0)
    };

    let mut best_vertex: Option<(f64, usize)> = None;
    for (v_idx, &valid) in vertex_valid.iter().enumerate() {
        if valid == 0 {
            continue;
        }
        let v = &vertex_points[v_idx * 3..v_idx * 3 + 3];
        let dist = python_hypot2(cursor[0] - v[0], cursor[1] - v[1]);
        if dist <= tolerance && visible(v[2]) && best_vertex.is_none_or(|(best_d, _)| dist < best_d)
        {
            best_vertex = Some((dist, v_idx));
        }
    }
    if let Some((_, v_idx)) = best_vertex {
        return (SUBOBJECT_KIND_VERTEX, v_idx as u64);
    }

    let mut best_edge: Option<(f64, usize)> = None;
    for edge_idx in 0..edge_count {
        let start = edge_offsets[edge_idx] as usize;
        let end = edge_offsets[edge_idx + 1] as usize;
        if let Some((dist, depth)) =
            closest_on_polyline(cursor[0], cursor[1], &edge_points[start * 3..end * 3])
        {
            if dist <= tolerance
                && visible(depth)
                && best_edge.is_none_or(|(best_d, _)| dist < best_d)
            {
                best_edge = Some((dist, edge_idx));
            }
        }
    }
    if let Some((_, e_idx)) = best_edge {
        return (SUBOBJECT_KIND_EDGE, e_idx as u64);
    }

    if let Some((_, f_idx)) = front {
        return (SUBOBJECT_KIND_FACE, f_idx as u64);
    }
    (SUBOBJECT_KIND_NONE, u64::MAX)
}

/// Pick the highest-priority sub-object (Vertex > Edge > Face) under `cursor`.
///
/// Inputs are packed projected `(x, y, depth)` geometry; depth grows away from the
/// viewer. In shaded modes (`occlude == 1`), vertices and edges hidden behind the
/// front-most face at `cursor` are rejected beyond relative `depth_slack`.
///
/// # Safety
///
/// Non-empty input buffers and all output pointers must be aligned, non-null, valid
/// for their declared counts, and non-overlapping with every output buffer.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_subobject_pick_part_v1(
    tri_corners_ptr: *const f64,
    tri_count: usize,
    face_offsets_ptr: *const u64,
    face_count: usize,
    edge_points_ptr: *const f64,
    edge_point_count: usize,
    edge_offsets_ptr: *const u64,
    edge_count: usize,
    vertex_points_ptr: *const f64,
    vertex_valid_ptr: *const u8,
    vertex_count: usize,
    cursor_ptr: *const f64,
    tolerance: f64,
    occlude: u8,
    depth_slack: f64,
    out_kind_ptr: *mut u8,
    out_index_ptr: *mut u64,
) -> i32 {
    if out_kind_ptr.is_null()
        || out_index_ptr.is_null()
        || cursor_ptr.is_null()
        || (tri_count > 0 && tri_corners_ptr.is_null())
        || (face_count > 0 && face_offsets_ptr.is_null())
        || (edge_point_count > 0 && edge_points_ptr.is_null())
        || (edge_count > 0 && edge_offsets_ptr.is_null())
        || (vertex_count > 0 && (vertex_points_ptr.is_null() || vertex_valid_ptr.is_null()))
    {
        return ERR_NULL;
    }

    let Some(tri_values) = tri_count
        .checked_mul(9)
        .filter(|&v| valid_slice_len::<f64>(v))
    else {
        return ERR_SIZE;
    };
    let Some(face_offset_count) = (if face_count > 0 {
        face_count.checked_add(1)
    } else {
        Some(0)
    })
    .filter(|&v| valid_slice_len::<u64>(v)) else {
        return ERR_SIZE;
    };
    let Some(edge_values) = edge_point_count
        .checked_mul(3)
        .filter(|&v| valid_slice_len::<f64>(v))
    else {
        return ERR_SIZE;
    };
    let Some(edge_offset_count) = (if edge_count > 0 {
        edge_count.checked_add(1)
    } else {
        Some(0)
    })
    .filter(|&v| valid_slice_len::<u64>(v)) else {
        return ERR_SIZE;
    };
    let Some(vertex_values) = vertex_count
        .checked_mul(3)
        .filter(|&v| valid_slice_len::<f64>(v) && valid_slice_len::<u8>(vertex_count))
    else {
        return ERR_SIZE;
    };

    if !raw_span_is_valid(out_kind_ptr.cast_const(), 1)
        || !raw_span_is_valid(out_index_ptr.cast_const(), 1)
        || !raw_span_is_valid(cursor_ptr, 2)
        || !raw_span_is_valid(tri_corners_ptr, tri_values)
        || !raw_span_is_valid(face_offsets_ptr, face_offset_count)
        || !raw_span_is_valid(edge_points_ptr, edge_values)
        || !raw_span_is_valid(edge_offsets_ptr, edge_offset_count)
        || !raw_span_is_valid(vertex_points_ptr, vertex_values)
        || !raw_span_is_valid(vertex_valid_ptr, vertex_count)
    {
        return ERR_INPUT;
    }

    if overlaps_outputs(
        &[
            byte_range(cursor_ptr, 2),
            byte_range(tri_corners_ptr, tri_values),
            byte_range(face_offsets_ptr, face_offset_count),
            byte_range(edge_points_ptr, edge_values),
            byte_range(edge_offsets_ptr, edge_offset_count),
            byte_range(vertex_points_ptr, vertex_values),
            byte_range(vertex_valid_ptr, vertex_count),
        ],
        &[
            byte_range(out_kind_ptr.cast_const(), 1),
            byte_range(out_index_ptr.cast_const(), 1),
        ],
    ) {
        return ERR_INPUT;
    }

    ptr::write(out_kind_ptr, SUBOBJECT_KIND_NONE);
    ptr::write(out_index_ptr, u64::MAX);

    let cursor_slice = slice::from_raw_parts(cursor_ptr, 2);
    let cursor = [cursor_slice[0], cursor_slice[1]];
    if !cursor.iter().all(|v| v.is_finite())
        || !tolerance.is_finite()
        || tolerance < 0.0
        || occlude > 1
        || !depth_slack.is_finite()
        || depth_slack < 0.0
    {
        return ERR_INPUT;
    }

    if (face_count == 0 && tri_count > 0) || (edge_count == 0 && edge_point_count > 0) {
        return ERR_INPUT;
    }

    let tri_corners = if tri_values == 0 {
        &[]
    } else {
        slice::from_raw_parts(tri_corners_ptr, tri_values)
    };
    let face_offsets = if face_offset_count == 0 {
        &[]
    } else {
        slice::from_raw_parts(face_offsets_ptr, face_offset_count)
    };
    let edge_points = if edge_values == 0 {
        &[]
    } else {
        slice::from_raw_parts(edge_points_ptr, edge_values)
    };
    let edge_offsets = if edge_offset_count == 0 {
        &[]
    } else {
        slice::from_raw_parts(edge_offsets_ptr, edge_offset_count)
    };
    let vertex_points = if vertex_values == 0 {
        &[]
    } else {
        slice::from_raw_parts(vertex_points_ptr, vertex_values)
    };
    let vertex_valid = if vertex_count == 0 {
        &[]
    } else {
        slice::from_raw_parts(vertex_valid_ptr, vertex_count)
    };

    if (face_count > 0 && !valid_offsets(face_offsets, tri_count))
        || (edge_count > 0 && !valid_offsets(edge_offsets, edge_point_count))
        || vertex_valid.iter().any(|&v| v > 1)
        || tri_corners.iter().any(|v| !v.is_finite())
        || edge_points.iter().any(|v| !v.is_finite())
    {
        return ERR_INPUT;
    }
    for (v_idx, &valid) in vertex_valid.iter().enumerate() {
        if valid == 1
            && !vertex_points[v_idx * 3..v_idx * 3 + 3]
                .iter()
                .all(|v| v.is_finite())
        {
            return ERR_INPUT;
        }
    }

    let (kind, index) = pick_part_core(
        tri_corners,
        face_offsets,
        face_count,
        edge_points,
        edge_offsets,
        edge_count,
        vertex_points,
        vertex_valid,
        cursor,
        tolerance,
        occlude == 1,
        depth_slack,
    );
    ptr::write(out_kind_ptr, kind);
    ptr::write(out_index_ptr, index);
    0
}

/// Find the nearest 2-D projected polyline candidate (or unbounded polyline distance).
///
/// When `has_tolerance == 1`, only candidates strictly closer than `tolerance` win,
/// with ties going to the earlier candidate. When `has_tolerance == 0`, returns the
/// minimum finite distance across non-empty candidates (used for `distance_to_polyline`).
///
/// # Safety
///
/// Input buffers and output pointers must be aligned, valid for their declared
/// lengths, and mutually non-overlapping with every output pointer.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_subobject_nearest_polyline_v1(
    points_ptr: *const f64,
    point_count: usize,
    offsets_ptr: *const u64,
    candidate_count: usize,
    cursor_ptr: *const f64,
    has_tolerance: u8,
    tolerance: f64,
    out_hit_ptr: *mut u8,
    out_index_ptr: *mut u64,
    out_distance_ptr: *mut f64,
) -> i32 {
    if out_hit_ptr.is_null()
        || out_index_ptr.is_null()
        || out_distance_ptr.is_null()
        || cursor_ptr.is_null()
        || (point_count > 0 && points_ptr.is_null())
        || (candidate_count > 0 && offsets_ptr.is_null())
    {
        return ERR_NULL;
    }

    let Some(point_values) = point_count
        .checked_mul(2)
        .filter(|&v| valid_slice_len::<f64>(v))
    else {
        return ERR_SIZE;
    };
    let Some(offset_count) = (if candidate_count > 0 {
        candidate_count.checked_add(1)
    } else {
        Some(0)
    })
    .filter(|&v| valid_slice_len::<u64>(v)) else {
        return ERR_SIZE;
    };

    if !raw_span_is_valid(out_hit_ptr.cast_const(), 1)
        || !raw_span_is_valid(out_index_ptr.cast_const(), 1)
        || !raw_span_is_valid(out_distance_ptr.cast_const(), 1)
        || !raw_span_is_valid(cursor_ptr, 2)
        || !raw_span_is_valid(points_ptr, point_values)
        || !raw_span_is_valid(offsets_ptr, offset_count)
    {
        return ERR_INPUT;
    }

    if overlaps_outputs(
        &[
            byte_range(cursor_ptr, 2),
            byte_range(points_ptr, point_values),
            byte_range(offsets_ptr, offset_count),
        ],
        &[
            byte_range(out_hit_ptr.cast_const(), 1),
            byte_range(out_index_ptr.cast_const(), 1),
            byte_range(out_distance_ptr.cast_const(), 1),
        ],
    ) {
        return ERR_INPUT;
    }

    ptr::write(out_hit_ptr, 0);
    ptr::write(out_index_ptr, u64::MAX);
    ptr::write(out_distance_ptr, f64::INFINITY);

    let cursor_slice = slice::from_raw_parts(cursor_ptr, 2);
    let cursor = [cursor_slice[0], cursor_slice[1]];
    if !cursor.iter().all(|v| v.is_finite())
        || has_tolerance > 1
        || (has_tolerance == 1 && !tolerance.is_finite())
    {
        return ERR_INPUT;
    }
    if candidate_count == 0 {
        return if point_count == 0 { 0 } else { ERR_INPUT };
    }

    let points = if point_values == 0 {
        &[]
    } else {
        slice::from_raw_parts(points_ptr, point_values)
    };
    let offsets = slice::from_raw_parts(offsets_ptr, offset_count);
    if !valid_offsets(offsets, point_count) || points.iter().any(|v| !v.is_finite()) {
        return ERR_INPUT;
    }

    if has_tolerance == 1 && tolerance <= 0.0 {
        return 0;
    }

    let mut best_index: Option<usize> = None;
    let mut best_distance = if has_tolerance == 1 {
        tolerance
    } else {
        f64::INFINITY
    };

    for idx in 0..candidate_count {
        let start = offsets[idx] as usize;
        let end = offsets[idx + 1] as usize;
        if let Some(d) = distance_to_polyline_2d(cursor[0], cursor[1], &points[start * 2..end * 2])
        {
            if (has_tolerance == 0 && best_index.is_none()) || d < best_distance {
                best_index = Some(idx);
                best_distance = d;
            }
        }
    }

    if let Some(idx) = best_index {
        ptr::write(out_hit_ptr, 1);
        ptr::write(out_index_ptr, idx as u64);
        ptr::write(out_distance_ptr, best_distance);
    }
    0
}

/// Toggle `hit` (when `has_hit == 1`) in `current` and write sorted unique `u32` IDs.
///
/// Two-pass sizing: `out_cap == 0` writes the required length to `out_count_ptr` and
/// returns `0`. A nonzero `out_cap < needed` writes the required length and returns
/// `ERR_SIZE`.
///
/// # Safety
///
/// `out_count_ptr` must be valid for one `u64`; nonzero `current_count` / `out_cap`
/// buffers must be non-null, aligned, valid, and mutually non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_subobject_toggle_v1(
    current_ptr: *const u32,
    current_count: usize,
    has_hit: u8,
    hit: u32,
    out_ptr: *mut u32,
    out_cap: usize,
    out_count_ptr: *mut u64,
) -> i32 {
    if out_count_ptr.is_null()
        || (current_count > 0 && current_ptr.is_null())
        || (out_cap > 0 && out_ptr.is_null())
    {
        return ERR_NULL;
    }
    if !valid_slice_len::<u32>(current_count) || !valid_slice_len::<u32>(out_cap) {
        return ERR_SIZE;
    }
    if !raw_span_is_valid(out_count_ptr.cast_const(), 1)
        || !raw_span_is_valid(current_ptr, current_count)
        || !raw_span_is_valid(out_ptr.cast_const(), out_cap)
    {
        return ERR_INPUT;
    }
    if overlaps_outputs(
        &[byte_range(current_ptr, current_count)],
        &[
            byte_range(out_count_ptr.cast_const(), 1),
            byte_range(out_ptr.cast_const(), out_cap),
        ],
    ) {
        return ERR_INPUT;
    }
    if has_hit > 1 {
        return ERR_INPUT;
    }

    let current = if current_count == 0 {
        &[]
    } else {
        slice::from_raw_parts(current_ptr, current_count)
    };
    let mut items = current.to_vec();
    items.sort_unstable();
    items.dedup();
    if has_hit == 1 {
        match items.binary_search(&hit) {
            Ok(pos) => {
                items.remove(pos);
            }
            Err(pos) => {
                items.insert(pos, hit);
            }
        }
    }

    let Ok(needed_u64) = u64::try_from(items.len()) else {
        return ERR_SIZE;
    };
    ptr::write(out_count_ptr, needed_u64);
    if out_cap == 0 {
        return 0;
    }
    if out_cap < items.len() {
        return ERR_SIZE;
    }
    if !items.is_empty() {
        ptr::copy_nonoverlapping(items.as_ptr(), out_ptr, items.len());
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    struct ProjectedCube {
        tris: Vec<f64>,
        foff: Vec<u64>,
        epts: Vec<f64>,
        eoff: Vec<u64>,
        vpts: Vec<f64>,
        vval: Vec<u8>,
    }

    /// Build a unit cube [0, 1]^3 seen orthogonally from +Z (depth = -z so z=1 is front with depth -1,
    /// z=0 is back with depth 0) mapped into screen pixels [100, 200] x [100, 200].
    fn unit_cube_projected() -> ProjectedCube {
        // Project (x, y, z) -> (100 + 100*x, 100 + 100*y, -z)
        let proj =
            |x: f64, y: f64, z: f64| -> [f64; 3] { [100.0 + 100.0 * x, 100.0 + 100.0 * y, -z] };
        let corners = [
            proj(0.0, 0.0, 0.0), // 0: back-bottom-left
            proj(1.0, 0.0, 0.0), // 1: back-bottom-right
            proj(1.0, 1.0, 0.0), // 2: back-top-right
            proj(0.0, 1.0, 0.0), // 3: back-top-left
            proj(0.0, 0.0, 1.0), // 4: front-bottom-left
            proj(1.0, 0.0, 1.0), // 5: front-bottom-right
            proj(1.0, 1.0, 1.0), // 6: front-top-right
            proj(0.0, 1.0, 1.0), // 7: front-top-left
        ];
        // Face 0 = front (z=1), Face 1 = back (z=0)
        let quads = [[4, 5, 6, 7], [0, 3, 2, 1]];
        let mut tri_corners = Vec::new();
        let mut face_offsets = vec![0u64];
        for q in quads {
            for tri in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
                for vi in tri {
                    tri_corners.extend_from_slice(&corners[vi]);
                }
            }
            face_offsets.push((tri_corners.len() / 9) as u64);
        }

        // Edges:
        // 0: front top edge (7 -> 6)
        // 1: front right edge (5 -> 6)
        // 2: back diagonal/interior edge (0 -> 2) across center of back face (hidden by front face!)
        // 3: front bottom edge (4 -> 5)
        let edge_defs = [[7, 6], [5, 6], [0, 2], [4, 5]];
        let mut edge_points = Vec::new();
        let mut edge_offsets = vec![0u64];
        for [a, b] in edge_defs {
            edge_points.extend_from_slice(&corners[a]);
            edge_points.extend_from_slice(&corners[b]);
            edge_offsets.push((edge_points.len() / 3) as u64);
        }

        // Vertices: 0..8
        let mut vertex_points = Vec::new();
        for c in corners {
            vertex_points.extend_from_slice(&c);
        }
        let vertex_valid = vec![1u8; 8];
        ProjectedCube {
            tris: tri_corners,
            foff: face_offsets,
            epts: edge_points,
            eoff: edge_offsets,
            vpts: vertex_points,
            vval: vertex_valid,
        }
    }

    #[test]
    fn cube_edge_wins_over_face_and_vertex_wins_over_edge() {
        let ProjectedCube {
            tris,
            foff,
            epts,
            eoff,
            vpts,
            vval,
        } = unit_cube_projected();
        // Cursor inside front face (center = 150, 150) -> Face 0 wins.
        let mut kind = MaybeUninit::<u8>::uninit();
        let mut index = MaybeUninit::<u64>::uninit();
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                tris.len() / 9,
                foff.as_ptr(),
                foff.len() - 1,
                epts.as_ptr(),
                epts.len() / 3,
                eoff.as_ptr(),
                eoff.len() - 1,
                vpts.as_ptr(),
                vval.as_ptr(),
                vval.len(),
                [150.0, 140.0].as_ptr(),
                8.0,
                1,
                1e-3,
                kind.as_mut_ptr(),
                index.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(
            unsafe { (kind.assume_init(), index.assume_init()) },
            (SUBOBJECT_KIND_FACE, 0)
        );

        // Cursor at (150, 197): inside front face AND within 8px of front top edge 0 (y=200).
        // Edge 0 MUST beat Face 0.
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                tris.len() / 9,
                foff.as_ptr(),
                foff.len() - 1,
                epts.as_ptr(),
                epts.len() / 3,
                eoff.as_ptr(),
                eoff.len() - 1,
                vpts.as_ptr(),
                vval.as_ptr(),
                vval.len(),
                [150.0, 197.0].as_ptr(),
                8.0,
                1,
                1e-3,
                kind.as_mut_ptr(),
                index.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(
            unsafe { (kind.assume_init(), index.assume_init()) },
            (SUBOBJECT_KIND_EDGE, 0)
        );

        // Cursor at (196, 196): 4*sqrt(2) ~= 5.66px from front top-right vertex 6 (200, 200)
        // and only 4px from edge 0/1. Vertex 6 MUST beat Edge 0/1 and Face 0.
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                tris.len() / 9,
                foff.as_ptr(),
                foff.len() - 1,
                epts.as_ptr(),
                epts.len() / 3,
                eoff.as_ptr(),
                eoff.len() - 1,
                vpts.as_ptr(),
                vval.as_ptr(),
                vval.len(),
                [196.0, 196.0].as_ptr(),
                8.0,
                1,
                1e-3,
                kind.as_mut_ptr(),
                index.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(
            unsafe { (kind.assume_init(), index.assume_init()) },
            (SUBOBJECT_KIND_VERTEX, 6)
        );
    }

    #[test]
    fn cube_back_edge_hidden_with_occlusion_and_pickable_in_wireframe() {
        let ProjectedCube {
            tris,
            foff,
            epts,
            eoff,
            vpts,
            vval,
        } = unit_cube_projected();
        // Cursor at (150, 150) lies directly on back edge 2 (0 -> 2, depth 0.0),
        // behind front face 0 (depth -1.0).
        let mut kind = SUBOBJECT_KIND_NONE;
        let mut index = u64::MAX;
        // Shaded mode (occlude = 1): back edge 2 is occluded, so front face 0 wins.
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                tris.len() / 9,
                foff.as_ptr(),
                foff.len() - 1,
                epts.as_ptr(),
                epts.len() / 3,
                eoff.as_ptr(),
                eoff.len() - 1,
                vpts.as_ptr(),
                vval.as_ptr(),
                vval.len(),
                [150.0, 150.0].as_ptr(),
                8.0,
                1,
                1e-3,
                &mut kind,
                &mut index,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((kind, index), (SUBOBJECT_KIND_FACE, 0));

        // Wireframe mode (occlude = 0): back edge 2 is NOT occluded, so edge 2 wins.
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                tris.len() / 9,
                foff.as_ptr(),
                foff.len() - 1,
                epts.as_ptr(),
                epts.len() / 3,
                eoff.as_ptr(),
                eoff.len() - 1,
                vpts.as_ptr(),
                vval.as_ptr(),
                vval.len(),
                [150.0, 150.0].as_ptr(),
                8.0,
                0,
                1e-3,
                &mut kind,
                &mut index,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((kind, index), (SUBOBJECT_KIND_EDGE, 2));
    }

    #[test]
    fn front_face_boundary_edge_passes_via_depth_slack() {
        // Front face at large depth (front = 100.0) and its own boundary edge slightly
        // deeper by 0.05 (due to float32 projection / interpolation jitter):
        // depth_slack = 1e-3 allows 100.0 + 1e-3 * 100.0 = 100.1, so 100.05 passes,
        // whereas depth_slack = 0.0 rejects 100.05 and picks the face instead.
        let tris = [
            100.0, 100.0, 100.0, 200.0, 100.0, 100.0, 150.0, 200.0, 100.0,
        ];
        let face_offsets = [0u64, 1];
        let edge_pts = [100.0, 100.0, 100.05, 200.0, 100.0, 100.05];
        let edge_offsets = [0u64, 1];
        // Wait: edge_offsets[1] must be 2 points!
        let _ = edge_offsets;
        let edge_offsets = [0u64, 2];

        let mut kind = SUBOBJECT_KIND_NONE;
        let mut index = u64::MAX;
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                1,
                face_offsets.as_ptr(),
                1,
                edge_pts.as_ptr(),
                2,
                edge_offsets.as_ptr(),
                1,
                ptr::null(),
                ptr::null(),
                0,
                [150.0, 101.0].as_ptr(),
                5.0,
                1,
                1e-3,
                &mut kind,
                &mut index,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((kind, index), (SUBOBJECT_KIND_EDGE, 0));

        // With zero depth_slack, the slightly deeper edge is occluded and Face 0 wins.
        let rc = unsafe {
            narwhal_subobject_pick_part_v1(
                tris.as_ptr(),
                1,
                face_offsets.as_ptr(),
                1,
                edge_pts.as_ptr(),
                2,
                edge_offsets.as_ptr(),
                1,
                ptr::null(),
                ptr::null(),
                0,
                [150.0, 101.0].as_ptr(),
                5.0,
                1,
                0.0,
                &mut kind,
                &mut index,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((kind, index), (SUBOBJECT_KIND_FACE, 0));
    }

    #[test]
    fn toggle_miss_leaves_selection_unchanged_and_output_sorted_with_maybe_uninit() {
        unsafe {
            // Miss (has_hit = 0) with unsorted duplicates in input -> unique sorted output.
            let current = [5u32, 1, 3, 1];
            let mut out_count = MaybeUninit::<u64>::uninit();
            // Sizing pass (out_cap = 0, null out_ptr)
            let rc = narwhal_subobject_toggle_v1(
                current.as_ptr(),
                current.len(),
                0,
                0,
                ptr::null_mut(),
                0,
                out_count.as_mut_ptr(),
            );
            assert_eq!(rc, 0);
            assert_eq!(out_count.assume_init(), 3);

            // Short buffer -> ERR_SIZE, out_count still written
            let mut short = [MaybeUninit::<u32>::uninit(); 2];
            let mut short_count = MaybeUninit::<u64>::uninit();
            let rc = narwhal_subobject_toggle_v1(
                current.as_ptr(),
                current.len(),
                0,
                0,
                short.as_mut_ptr().cast(),
                short.len(),
                short_count.as_mut_ptr(),
            );
            assert_eq!(rc, ERR_SIZE);
            assert_eq!(short_count.assume_init(), 3);

            // Exact buffer -> OK, sorted [1, 3, 5]
            let mut full = [MaybeUninit::<u32>::uninit(); 4];
            let mut full_count = MaybeUninit::<u64>::uninit();
            let rc = narwhal_subobject_toggle_v1(
                ptr::null(),
                0,
                1,
                0,
                full.as_mut_ptr().cast(),
                1,
                full_count.as_mut_ptr(),
            );
            assert_eq!(rc, 0);
            assert_eq!(full_count.assume_init(), 1);
            assert_eq!(full[0].assume_init(), 0);

            let rc = narwhal_subobject_toggle_v1(
                current.as_ptr(),
                current.len(),
                0,
                99,
                full.as_mut_ptr().cast(),
                full.len(),
                full_count.as_mut_ptr(),
            );
            assert_eq!(rc, 0);
            assert_eq!(full_count.assume_init(), 3);
            let got: Vec<u32> = full[..3].iter().map(|v| v.assume_init()).collect();
            assert_eq!(got, vec![1, 3, 5]);

            // Toggle-on new element 2 -> [1, 2, 3, 5]
            let rc = narwhal_subobject_toggle_v1(
                current.as_ptr(),
                current.len(),
                1,
                2,
                full.as_mut_ptr().cast(),
                full.len(),
                full_count.as_mut_ptr(),
            );
            assert_eq!(rc, 0);
            assert_eq!(full_count.assume_init(), 4);
            let got: Vec<u32> = full[..4].iter().map(|v| v.assume_init()).collect();
            assert_eq!(got, vec![1, 2, 3, 5]);

            // Toggle-off existing element 3 -> [1, 5]
            let rc = narwhal_subobject_toggle_v1(
                current.as_ptr(),
                current.len(),
                1,
                3,
                full.as_mut_ptr().cast(),
                full.len(),
                full_count.as_mut_ptr(),
            );
            assert_eq!(rc, 0);
            assert_eq!(full_count.assume_init(), 2);
            let got: Vec<u32> = full[..2].iter().map(|v| v.assume_init()).collect();
            assert_eq!(got, vec![1, 5]);
        }
    }

    #[test]
    fn nearest_polyline_handles_single_point_ties_and_unbounded_mode() {
        let points = [
            10.0, 10.0, // cand 0: 1 point at (10, 10)
            0.0, 0.0, 20.0, 0.0, // cand 1: segment (0,0)-(20,0)
            0.0, 0.0, 20.0, 0.0, // cand 2: identical tie with cand 1
        ];
        let offsets = [0u64, 1, 3, 5];
        let mut hit = MaybeUninit::<u8>::uninit();
        let mut idx = MaybeUninit::<u64>::uninit();
        let mut dist = MaybeUninit::<f64>::uninit();

        // Cursor (10, 8): dist to cand 0 is 2.0, dist to cand 1 is 8.0.
        let rc = unsafe {
            narwhal_subobject_nearest_polyline_v1(
                points.as_ptr(),
                5,
                offsets.as_ptr(),
                3,
                [10.0, 8.0].as_ptr(),
                1,
                5.0,
                hit.as_mut_ptr(),
                idx.as_mut_ptr(),
                dist.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        unsafe {
            assert_eq!(hit.assume_init(), 1);
            assert_eq!(idx.assume_init(), 0);
            assert!((dist.assume_init() - 2.0).abs() < 1e-12);
        }

        // Strict < tolerance: dist == 2.0 with tolerance == 2.0 is a miss!
        let rc = unsafe {
            narwhal_subobject_nearest_polyline_v1(
                points.as_ptr(),
                5,
                offsets.as_ptr(),
                3,
                [10.0, 8.0].as_ptr(),
                1,
                2.0,
                hit.as_mut_ptr(),
                idx.as_mut_ptr(),
                dist.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        unsafe {
            assert_eq!(hit.assume_init(), 0);
            assert_eq!(idx.assume_init(), u64::MAX);
            assert!(dist.assume_init().is_infinite());
        }

        // Tie at (10, 2) between cand 1 and cand 2 -> earlier cand 1 wins.
        let rc = unsafe {
            narwhal_subobject_nearest_polyline_v1(
                points.as_ptr(),
                3, // wait: slice up to cand 2
                offsets.as_ptr(),
                3,
                [10.0, 2.0].as_ptr(),
                1,
                5.0,
                hit.as_mut_ptr(),
                idx.as_mut_ptr(),
                dist.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_INPUT); // offsets[3] = 5 > point_count = 3

        let rc = unsafe {
            narwhal_subobject_nearest_polyline_v1(
                points.as_ptr(),
                5,
                offsets.as_ptr(),
                3,
                [10.0, 2.0].as_ptr(),
                1,
                5.0,
                hit.as_mut_ptr(),
                idx.as_mut_ptr(),
                dist.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        unsafe {
            assert_eq!(hit.assume_init(), 1);
            assert_eq!(idx.assume_init(), 1);
            assert!((dist.assume_init() - 2.0).abs() < 1e-12);
        }

        // Unbounded mode (has_tolerance = 0) finds distance even when large.
        let rc = unsafe {
            narwhal_subobject_nearest_polyline_v1(
                points.as_ptr(),
                1,
                [0u64, 1].as_ptr(),
                1,
                [10.0, 1000.0].as_ptr(),
                0,
                0.0,
                hit.as_mut_ptr(),
                idx.as_mut_ptr(),
                dist.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        unsafe {
            assert_eq!(hit.assume_init(), 1);
            assert_eq!(idx.assume_init(), 0);
            assert!((dist.assume_init() - 990.0).abs() < 1e-12);
        }
    }

    #[test]
    fn ffi_rejects_overlapping_buffers_before_reads_or_writes() {
        unsafe {
            // Overlap between current_ptr and out_ptr in toggle
            let mut shared = [3u32, 1, 2];
            let mut count = 999u64;
            let rc = narwhal_subobject_toggle_v1(
                shared.as_ptr(),
                shared.len(),
                1,
                4,
                shared.as_mut_ptr(),
                shared.len(),
                &mut count,
            );
            assert_eq!(rc, ERR_INPUT);
            assert_eq!(shared, [3, 1, 2]);
            assert_eq!(count, 999);

            // Overlap between out_kind and out_index (via shared u64 storage)
            let mut slot = [0u64; 1];
            let kind_ptr = slot.as_mut_ptr().cast::<u8>();
            let idx_ptr = slot.as_mut_ptr();
            let rc = narwhal_subobject_pick_part_v1(
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null(),
                0,
                [0.0, 0.0].as_ptr(),
                5.0,
                1,
                1e-3,
                kind_ptr,
                idx_ptr,
            );
            assert_eq!(rc, ERR_INPUT);
            assert_eq!(slot[0], 0);

            // Overlap between cursor_ptr and out_distance_ptr in nearest_polyline
            let mut cursor_and_out = [1.0_f64, 2.0_f64];
            let mut hit = 7u8;
            let mut idx = 77u64;
            let rc = narwhal_subobject_nearest_polyline_v1(
                ptr::null(),
                0,
                ptr::null(),
                0,
                cursor_and_out.as_ptr(),
                1,
                5.0,
                &mut hit,
                &mut idx,
                cursor_and_out.as_mut_ptr(),
            );
            assert_eq!(rc, ERR_INPUT);
            assert_eq!(cursor_and_out, [1.0, 2.0]);
            assert_eq!(hit, 7);
            assert_eq!(idx, 77);
        }
    }
}
