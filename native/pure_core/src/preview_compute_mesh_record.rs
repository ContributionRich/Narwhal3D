//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only mesh polygon flattening and unique valid-face accounting.
//! Never document or manufacturing geometry: preserves recorded polygon order
//! for runtime duplicate-face skip semantics while separately reporting the
//! count of unique valid faces (length >= 3, distinct vertices, unordered
//! vertex-set identity ignoring winding).

use std::collections::HashSet;
use std::mem::size_of;
use std::ptr;

/// Bounds matching `host_core::scene::check_part` so derived counts stay inside
/// the runtime's 32-bit mesh index limits.
pub const MAX_VERTICES: u64 = 0x1000_0000;
pub const MAX_CORNERS: usize = 0x2000_0000;

/// Raw polygon mode: `face_sizes` gives each polygon's vertex count and
/// `raw_indices` holds the concatenated polygon vertex indices.
pub const MODE_RAW_POLYGONS: u32 = 0;
/// Bulk triangle mode: `face_sizes` is null, `face_count` is the triangle
/// count, and `raw_indices` holds `face_count * 3` vertex indices.
pub const MODE_BULK_TRIANGLES: u32 = 1;

/// Full normalize + account mode (supports two-pass capacity query via `-3`).
pub const FLAG_NORMALIZE: u32 = 0;
/// Validate and compute metadata (`unique_valid_faces`, required lengths)
/// without writing output buffers.
pub const FLAG_COUNT_ONLY: u32 = 1;

pub const STATUS_OK: i32 = 0;
pub const STATUS_POINTER_ERROR: i32 = -1;
pub const STATUS_INVALID_INPUT: i32 = -2;
pub const STATUS_CAPACITY: i32 = -3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshRecordMetadata {
    pub recorded_polygons: usize,
    pub offsets_len: usize,
    pub indices_len: usize,
    pub unique_valid_faces: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshRecordNormalized {
    pub offsets: Vec<u32>,
    pub indices: Vec<u32>,
    pub unique_valid_faces: usize,
}

fn canonical_tri(mut tri: [u32; 3]) -> Option<[u32; 3]> {
    tri.sort_unstable();
    if tri[0] < tri[1] && tri[1] < tri[2] {
        Some(tri)
    } else {
        None
    }
}

fn canonical_quad(mut quad: [u32; 4]) -> Option<[u32; 4]> {
    quad.sort_unstable();
    if quad[0] < quad[1] && quad[1] < quad[2] && quad[2] < quad[3] {
        Some(quad)
    } else {
        None
    }
}

fn record_valid_face(
    poly: &[u32],
    seen_tri: &mut HashSet<[u32; 3]>,
    seen_quad: &mut HashSet<[u32; 4]>,
    seen_ngon: &mut HashSet<Box<[u32]>>,
    scratch: &mut Vec<u32>,
) {
    match poly {
        [] | [_] | [_, _] => {}
        &[a, b, c] => {
            if let Some(key) = canonical_tri([a, b, c]) {
                seen_tri.insert(key);
            }
        }
        &[a, b, c, d] => {
            if let Some(key) = canonical_quad([a, b, c, d]) {
                seen_quad.insert(key);
            }
        }
        _ => {
            scratch.clear();
            scratch.extend_from_slice(poly);
            scratch.sort_unstable();
            if scratch.windows(2).all(|w| matches!(w, [x, y] if x < y))
                && !seen_ngon.contains(scratch.as_slice())
            {
                seen_ngon.insert(scratch.as_slice().into());
            }
        }
    }
}

fn validate_and_count_raw(
    vertex_count: u64,
    face_sizes: &[u32],
    raw_indices: &[u32],
) -> Result<MeshRecordMetadata, i32> {
    if vertex_count > MAX_VERTICES
        || face_sizes.len() > MAX_CORNERS
        || raw_indices.len() > MAX_CORNERS
    {
        return Err(STATUS_INVALID_INPUT);
    }
    let Some(offsets_len) = face_sizes.len().checked_add(1) else {
        return Err(STATUS_INVALID_INPUT);
    };
    let mut total_corners: u32 = 0;
    for &size in face_sizes {
        let Some(next) = total_corners.checked_add(size) else {
            return Err(STATUS_INVALID_INPUT);
        };
        let Ok(next_usize) = usize::try_from(next) else {
            return Err(STATUS_INVALID_INPUT);
        };
        if next_usize > MAX_CORNERS {
            return Err(STATUS_INVALID_INPUT);
        }
        total_corners = next;
    }
    let Ok(total_corners_usize) = usize::try_from(total_corners) else {
        return Err(STATUS_INVALID_INPUT);
    };
    if total_corners_usize != raw_indices.len() {
        return Err(STATUS_INVALID_INPUT);
    }
    if raw_indices
        .iter()
        .any(|&idx| u64::from(idx) >= vertex_count)
    {
        return Err(STATUS_INVALID_INPUT);
    }

    let mut seen_tri = HashSet::new();
    let mut seen_quad = HashSet::new();
    let mut seen_ngon = HashSet::new();
    let mut scratch = Vec::new();
    let mut rest = raw_indices;
    for &size in face_sizes {
        let Ok(len) = usize::try_from(size) else {
            return Err(STATUS_INVALID_INPUT);
        };
        let Some((poly, tail)) = rest.split_at_checked(len) else {
            return Err(STATUS_INVALID_INPUT);
        };
        record_valid_face(
            poly,
            &mut seen_tri,
            &mut seen_quad,
            &mut seen_ngon,
            &mut scratch,
        );
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(STATUS_INVALID_INPUT);
    }
    let unique_valid_faces = seen_tri
        .len()
        .saturating_add(seen_quad.len())
        .saturating_add(seen_ngon.len());
    Ok(MeshRecordMetadata {
        recorded_polygons: face_sizes.len(),
        offsets_len,
        indices_len: raw_indices.len(),
        unique_valid_faces,
    })
}

fn validate_and_count_bulk(
    vertex_count: u64,
    triangle_count: usize,
    raw_indices: &[u32],
) -> Result<MeshRecordMetadata, i32> {
    if vertex_count > MAX_VERTICES || triangle_count > MAX_CORNERS {
        return Err(STATUS_INVALID_INPUT);
    }
    let Some(expected_corners) = triangle_count.checked_mul(3) else {
        return Err(STATUS_INVALID_INPUT);
    };
    if expected_corners > MAX_CORNERS || u32::try_from(expected_corners).is_err() {
        return Err(STATUS_INVALID_INPUT);
    }
    if raw_indices.len() != expected_corners {
        return Err(STATUS_INVALID_INPUT);
    }
    let Some(offsets_len) = triangle_count.checked_add(1) else {
        return Err(STATUS_INVALID_INPUT);
    };
    if raw_indices
        .iter()
        .any(|&idx| u64::from(idx) >= vertex_count)
    {
        return Err(STATUS_INVALID_INPUT);
    }

    let mut seen_tri = HashSet::new();
    for chunk in raw_indices.chunks_exact(3) {
        if let &[a, b, c] = chunk {
            if let Some(key) = canonical_tri([a, b, c]) {
                seen_tri.insert(key);
            }
        }
    }
    Ok(MeshRecordMetadata {
        recorded_polygons: triangle_count,
        offsets_len,
        indices_len: raw_indices.len(),
        unique_valid_faces: seen_tri.len(),
    })
}

fn emit_raw_offsets(face_sizes: &[u32], mut write_at: impl FnMut(usize, u32)) {
    let mut running: u32 = 0;
    write_at(0, 0);
    for (idx, &size) in face_sizes.iter().enumerate() {
        running = running.wrapping_add(size);
        write_at(idx + 1, running);
    }
}

fn emit_bulk_offsets(triangle_count: usize, mut write_at: impl FnMut(usize, u32)) {
    let mut running: u32 = 0;
    write_at(0, 0);
    for idx in 0..triangle_count {
        running = running.wrapping_add(3);
        write_at(idx + 1, running);
    }
}

/// Validate, flatten, and account for raw polygon records in pure Rust.
pub fn normalize_raw_polygons(
    vertex_count: u64,
    face_sizes: &[u32],
    raw_indices: &[u32],
) -> Result<MeshRecordNormalized, i32> {
    let meta = validate_and_count_raw(vertex_count, face_sizes, raw_indices)?;
    let mut offsets = Vec::with_capacity(meta.offsets_len);
    emit_raw_offsets(face_sizes, |_, val| offsets.push(val));
    Ok(MeshRecordNormalized {
        offsets,
        indices: raw_indices.to_vec(),
        unique_valid_faces: meta.unique_valid_faces,
    })
}

/// Validate, flatten, and account for bulk triangle records in pure Rust.
pub fn normalize_bulk_triangles(
    vertex_count: u64,
    triangle_count: usize,
    raw_indices: &[u32],
) -> Result<MeshRecordNormalized, i32> {
    let meta = validate_and_count_bulk(vertex_count, triangle_count, raw_indices)?;
    let mut offsets = Vec::with_capacity(meta.offsets_len);
    emit_bulk_offsets(triangle_count, |_, val| offsets.push(val));
    Ok(MeshRecordNormalized {
        offsets,
        indices: raw_indices.to_vec(),
        unique_valid_faces: meta.unique_valid_faces,
    })
}

/// Validate and count unique valid faces for raw polygon records without
/// allocating flattened output buffers.
pub fn count_unique_valid_raw_polygons(
    vertex_count: u64,
    face_sizes: &[u32],
    raw_indices: &[u32],
) -> Result<MeshRecordMetadata, i32> {
    validate_and_count_raw(vertex_count, face_sizes, raw_indices)
}

/// Validate and count unique valid faces for bulk triangle records without
/// allocating flattened output buffers.
pub fn count_unique_valid_bulk_triangles(
    vertex_count: u64,
    triangle_count: usize,
    raw_indices: &[u32],
) -> Result<MeshRecordMetadata, i32> {
    validate_and_count_bulk(vertex_count, triangle_count, raw_indices)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 || !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

/// Bounded two-pass C ABI for display mesh polygon flattening and face
/// accounting.
///
/// Transactional guarantees:
/// - `-1` (`STATUS_POINTER_ERROR`): null/unaligned/wrapping/overlapping spans
///   or non-null unused pointers; writes nothing to outputs or metadata.
/// - `-2` (`STATUS_INVALID_INPUT`): unknown mode/flags, out-of-range vertex
///   index, `u32` overflow, inconsistent lengths, or resource cap exceeded;
///   writes nothing to outputs or metadata.
/// - `-3` (`STATUS_CAPACITY`): output buffer capacity too small in
///   `FLAG_NORMALIZE` mode; publishes required lengths in `*metadata` and
///   writes nothing to `out_offsets` or `out_indices`.
/// - `0` (`STATUS_OK`): writes outputs (unless `FLAG_COUNT_ONLY`) and
///   publishes `*metadata`.
///
/// # Safety
/// Every non-empty input span must point to live, readable initialized values;
/// every non-empty output span must point to live, exclusively writable memory
/// (uninitialized output buffers such as `MaybeUninit` are supported);
/// `metadata` must point to live, exclusively writable memory for one
/// `MeshRecordMetadata`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_preview_mesh_record_v1(
    mode: u32,
    flags: u32,
    vertex_count: u64,
    face_sizes: *const u32,
    face_count: usize,
    raw_indices: *const u32,
    raw_index_count: usize,
    out_offsets: *mut u32,
    offsets_capacity: usize,
    out_indices: *mut u32,
    indices_capacity: usize,
    metadata: *mut MeshRecordMetadata,
) -> i32 {
    if !crate::raw_span_is_valid(metadata.cast_const(), 1) {
        return STATUS_POINTER_ERROR;
    }
    if mode != MODE_RAW_POLYGONS && mode != MODE_BULK_TRIANGLES {
        return STATUS_INVALID_INPUT;
    }
    if flags != FLAG_NORMALIZE && flags != FLAG_COUNT_ONLY {
        return STATUS_INVALID_INPUT;
    }
    if mode == MODE_BULK_TRIANGLES && !face_sizes.is_null() {
        return STATUS_POINTER_ERROR;
    }
    if (mode == MODE_RAW_POLYGONS && !crate::raw_span_is_valid(face_sizes, face_count))
        || !crate::raw_span_is_valid(raw_indices, raw_index_count)
    {
        return STATUS_POINTER_ERROR;
    }
    if flags == FLAG_COUNT_ONLY {
        if !out_offsets.is_null()
            || offsets_capacity != 0
            || !out_indices.is_null()
            || indices_capacity != 0
        {
            return STATUS_POINTER_ERROR;
        }
    } else if !crate::raw_span_is_valid(out_offsets.cast_const(), offsets_capacity)
        || !crate::raw_span_is_valid(out_indices.cast_const(), indices_capacity)
    {
        return STATUS_POINTER_ERROR;
    }

    let meta_range = byte_range(metadata.cast_const(), 1);
    let face_sizes_range = if mode == MODE_RAW_POLYGONS {
        byte_range(face_sizes, face_count)
    } else {
        None
    };
    let raw_indices_range = byte_range(raw_indices, raw_index_count);
    let out_offsets_range = if flags == FLAG_NORMALIZE {
        byte_range(out_offsets.cast_const(), offsets_capacity)
    } else {
        None
    };
    let out_indices_range = if flags == FLAG_NORMALIZE {
        byte_range(out_indices.cast_const(), indices_capacity)
    } else {
        None
    };

    let in_ranges = [face_sizes_range, raw_indices_range];
    let out_ranges = [meta_range, out_offsets_range, out_indices_range];
    for (i, &out_a) in out_ranges.iter().enumerate() {
        for &out_b in &out_ranges[i + 1..] {
            if ranges_overlap(out_a, out_b) {
                return STATUS_POINTER_ERROR;
            }
        }
        for &in_r in &in_ranges {
            if ranges_overlap(out_a, in_r) {
                return STATUS_POINTER_ERROR;
            }
        }
    }

    if vertex_count > MAX_VERTICES
        || face_count > MAX_CORNERS
        || raw_index_count > MAX_CORNERS
        || offsets_capacity > MAX_CORNERS.saturating_add(1)
        || indices_capacity > MAX_CORNERS
    {
        return STATUS_INVALID_INPUT;
    }

    let Some(raw_slice) = (unsafe { crate::checked_slice(raw_indices, raw_index_count) }) else {
        return STATUS_POINTER_ERROR;
    };

    let (meta, sizes_slice) = if mode == MODE_RAW_POLYGONS {
        let Some(sizes) = (unsafe { crate::checked_slice(face_sizes, face_count) }) else {
            return STATUS_POINTER_ERROR;
        };
        let meta = match validate_and_count_raw(vertex_count, sizes, raw_slice) {
            Ok(m) => m,
            Err(code) => return code,
        };
        (meta, Some(sizes))
    } else {
        let meta = match validate_and_count_bulk(vertex_count, face_count, raw_slice) {
            Ok(m) => m,
            Err(code) => return code,
        };
        (meta, None)
    };

    if flags == FLAG_COUNT_ONLY {
        // SAFETY: `metadata` was validated for non-null, alignment, and
        // disjointness from all inputs; `ptr::write` supports uninitialized storage.
        unsafe { metadata.write(meta) };
        return STATUS_OK;
    }

    if offsets_capacity < meta.offsets_len || indices_capacity < meta.indices_len {
        // SAFETY: `metadata` was validated for non-null, alignment, and
        // disjointness from all inputs and outputs; `ptr::write` supports
        // uninitialized storage.
        unsafe { metadata.write(meta) };
        return STATUS_CAPACITY;
    }

    // SAFETY: `out_offsets` (`offsets_capacity >= meta.offsets_len >= 1`),
    // `out_indices` (`indices_capacity >= meta.indices_len`), and `metadata` were
    // validated for non-null (when non-empty), alignment, non-wrapping length,
    // and pairwise disjointness from all inputs and other outputs. Writing via
    // `ptr::write` and `ptr::copy_nonoverlapping` avoids forming `&mut [u32]`
    // over potentially uninitialized (`MaybeUninit`) caller storage.
    unsafe {
        if let Some(sizes) = sizes_slice {
            emit_raw_offsets(sizes, |i, val| out_offsets.add(i).write(val));
        } else {
            emit_bulk_offsets(face_count, |i, val| out_offsets.add(i).write(val));
        }
        if meta.indices_len > 0 {
            ptr::copy_nonoverlapping(raw_slice.as_ptr(), out_indices, meta.indices_len);
        }
        metadata.write(meta);
    }
    STATUS_OK
}
