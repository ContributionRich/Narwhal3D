//! C ABI for bounded batch-native panel glyph triangle construction (Glyph ABI 1).

use crate::glyphs::{
    compute_bounds, validate_and_measure_batch, write_batch, GlyphError, GlyphSpan, GlyphSpec,
    Point, MAX_POINTS, MAX_SPECS, MAX_VERTICES,
};

#[no_mangle]
pub extern "C" fn narwhal_ui_glyph_abi() -> u32 {
    1
}

const _: () = {
    assert!(std::mem::size_of::<Point>() == 16);
    assert!(std::mem::align_of::<Point>() == 8);
    assert!(std::mem::size_of::<GlyphSpec>() == 72);
    assert!(std::mem::align_of::<GlyphSpec>() == 8);
    assert!(std::mem::size_of::<GlyphSpan>() == 8);
    assert!(std::mem::align_of::<GlyphSpan>() == 4);
};

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn byte_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if count == 0 || ptr.is_null() {
        return Some((0, 0));
    }
    let bytes = count.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn status_of(err: GlyphError) -> u32 {
    match err {
        GlyphError::BadArg => 1,
        GlyphError::Bound => 3,
    }
}

/// Generate triangles for a batch of panel glyph specs in one FFI call.
///
/// Sizing query: pass `spans = NULL, span_capacity = 0, vertices = NULL,
/// vertex_capacity = 0` with a valid nonnull `vertex_needed` to compute the exact
/// vertex count required without writing to `spans` or `vertices`.
///
/// Status: `0` success, `1` bad descriptor/pointer/alignment/aliasing/argument,
/// `3` capacity or batch bound exceeded (no partial writes to `spans`/`vertices`).
///
/// # Safety
/// Every nonnull pointer must be aligned and valid for its stated element count in
/// a single allocation for the duration of the call, with exclusive access to all
/// output buffers and no overlap between any output buffer and any other buffer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_glyph_batch(
    specs: *const GlyphSpec,
    spec_count: usize,
    points: *const Point,
    point_count: usize,
    spans: *mut GlyphSpan,
    span_capacity: usize,
    vertices: *mut Point,
    vertex_capacity: usize,
    vertex_needed: *mut usize,
) -> u32 {
    if vertex_needed.is_null() || !is_aligned(vertex_needed) {
        return 1;
    }

    let Some(specs_r) = byte_range(specs, spec_count) else {
        return 1;
    };
    let Some(points_r) = byte_range(points, point_count) else {
        return 1;
    };
    let Some(spans_r) = byte_range(spans, span_capacity) else {
        return 1;
    };
    let Some(verts_r) = byte_range(vertices, vertex_capacity) else {
        return 1;
    };
    let Some(needed_r) = byte_range(vertex_needed, 1) else {
        return 1;
    };

    for out_r in [spans_r, verts_r, needed_r] {
        for other in [specs_r, points_r] {
            if overlaps(out_r, other) {
                return 1;
            }
        }
    }
    if overlaps(spans_r, verts_r) || overlaps(spans_r, needed_r) || overlaps(verts_r, needed_r) {
        return 1;
    }

    *vertex_needed = 0;

    if spec_count > MAX_SPECS || point_count > MAX_POINTS {
        return 3;
    }
    if (spec_count > 0 && specs.is_null()) || (!specs.is_null() && !is_aligned(specs)) {
        return 1;
    }
    if (point_count > 0 && points.is_null()) || (!points.is_null() && !is_aligned(points)) {
        return 1;
    }
    if (span_capacity > 0 && spans.is_null()) || (!spans.is_null() && !is_aligned(spans)) {
        return 1;
    }
    if (vertex_capacity > 0 && vertices.is_null()) || (!vertices.is_null() && !is_aligned(vertices))
    {
        return 1;
    }

    let specs_slice = if spec_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(specs, spec_count)
    };
    let points_slice = if point_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(points, point_count)
    };

    let total_vertices = match validate_and_measure_batch(specs_slice, points_slice) {
        Ok(total) => total,
        Err(err) => return status_of(err),
    };
    *vertex_needed = total_vertices;

    if spans.is_null() && span_capacity == 0 && vertices.is_null() && vertex_capacity == 0 {
        return 0;
    }
    if span_capacity < spec_count || vertex_capacity < total_vertices {
        return 3;
    }
    if (spec_count > 0 && spans.is_null()) || (total_vertices > 0 && vertices.is_null()) {
        return 1;
    }

    let spans_slice = if spec_count == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(spans, spec_count)
    };
    let verts_slice = if total_vertices == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(vertices, total_vertices)
    };

    match write_batch(specs_slice, points_slice, spans_slice, verts_slice) {
        Ok(_) => 0,
        Err(err) => status_of(err),
    }
}

/// Compute `(x0, y0, x1, y1)` bounds for a triangle vertex buffer.
///
/// Status: `0` success (`*out_nonempty` is `1` when bounds written, `0` when empty),
/// `1` bad pointer/alignment/aliasing/argument or non-finite coordinate, `3` bound exceeded.
///
/// # Safety
/// `out_bounds` must be aligned and writable for `4` `f64` values (`out_len == 4`);
/// `out_nonempty` must be aligned and writable for one `u32`; for nonzero `vertex_count`,
/// `vertices` must be aligned and readable for `vertex_count` `Point` values. Output
/// buffers must be disjoint from each other and from `vertices`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_glyph_bounds(
    vertices: *const Point,
    vertex_count: usize,
    out_bounds: *mut f64,
    out_len: usize,
    out_nonempty: *mut u32,
) -> u32 {
    if out_bounds.is_null()
        || !is_aligned(out_bounds)
        || out_len != 4
        || out_nonempty.is_null()
        || !is_aligned(out_nonempty)
    {
        return 1;
    }
    if vertex_count > MAX_VERTICES {
        return 3;
    }
    if (vertex_count > 0 && vertices.is_null()) || (!vertices.is_null() && !is_aligned(vertices)) {
        return 1;
    }
    let Some(verts_r) = byte_range(vertices, vertex_count) else {
        return 1;
    };
    let Some(bounds_r) = byte_range(out_bounds, 4) else {
        return 1;
    };
    let Some(flag_r) = byte_range(out_nonempty, 1) else {
        return 1;
    };
    if overlaps(verts_r, bounds_r) || overlaps(verts_r, flag_r) || overlaps(bounds_r, flag_r) {
        return 1;
    }

    let slice = if vertex_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(vertices, vertex_count)
    };
    match compute_bounds(slice) {
        Ok(None) => {
            *out_nonempty = 0;
            0
        }
        Ok(Some(b)) => {
            std::slice::from_raw_parts_mut(out_bounds, 4).copy_from_slice(&b);
            *out_nonempty = 1;
            0
        }
        Err(err) => status_of(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::{FLAG_PRIMARY, KIND_EYE, KIND_PLUS, KIND_POLYLINE};

    #[test]
    fn ffi_sizing_batch_and_bounds_roundtrip() {
        assert_eq!(narwhal_ui_glyph_abi(), 1);
        let pts = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 10.0, y: 0.0 },
            Point { x: 10.0, y: 10.0 },
        ];
        let specs = [
            GlyphSpec {
                kind: KIND_PLUS,
                a: 5.0,
                b: 5.0,
                c: 12.0,
                ..Default::default()
            },
            GlyphSpec {
                kind: KIND_POLYLINE,
                flags: FLAG_PRIMARY,
                point_start: 0,
                point_count: 3,
                e: 2.0,
                ..Default::default()
            },
            GlyphSpec {
                kind: KIND_EYE,
                flags: FLAG_PRIMARY,
                a: 50.0,
                b: 50.0,
                c: 12.0,
                ..Default::default()
            },
        ];
        let mut needed = 999usize;
        let rc = unsafe {
            narwhal_ui_glyph_batch(
                specs.as_ptr(),
                specs.len(),
                pts.as_ptr(),
                pts.len(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(needed, 12 + 114 + 672);

        let mut spans = [GlyphSpan::default(); 3];
        let mut verts = vec![Point::default(); needed];
        let mut needed2 = 0usize;
        let rc = unsafe {
            narwhal_ui_glyph_batch(
                specs.as_ptr(),
                specs.len(),
                pts.as_ptr(),
                pts.len(),
                spans.as_mut_ptr(),
                spans.len(),
                verts.as_mut_ptr(),
                verts.len(),
                &mut needed2,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(needed2, needed);
        assert_eq!(spans[0].vertex_count, 12);
        assert_eq!(spans[1].vertex_count, 114);
        assert_eq!(spans[2].vertex_count, 672);

        let mut out_bounds = [0.0f64; 4];
        let mut nonempty = 0u32;
        let rc = unsafe {
            narwhal_ui_glyph_bounds(
                verts.as_ptr(),
                verts.len(),
                out_bounds.as_mut_ptr(),
                4,
                &mut nonempty,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(nonempty, 1);
        assert!(out_bounds[0] < 0.0 && out_bounds[2] > 55.0);

        let mut empty_flag = 99u32;
        let rc = unsafe {
            narwhal_ui_glyph_bounds(
                std::ptr::null(),
                0,
                out_bounds.as_mut_ptr(),
                4,
                &mut empty_flag,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(empty_flag, 0);
    }

    #[test]
    fn ffi_rejects_null_unaligned_aliasing_overflow_and_short_capacity() {
        let spec = GlyphSpec {
            kind: KIND_PLUS,
            a: 0.0,
            b: 0.0,
            c: 12.0,
            ..Default::default()
        };
        let mut spans = [GlyphSpan {
            vertex_start: 77,
            vertex_count: 88,
        }];
        let mut verts = [Point { x: 1.0, y: 2.0 }; 12];
        let mut needed = 123usize;

        // Null vertex_needed
        assert_eq!(
            unsafe {
                narwhal_ui_glyph_batch(
                    &spec,
                    1,
                    std::ptr::null(),
                    0,
                    spans.as_mut_ptr(),
                    1,
                    verts.as_mut_ptr(),
                    12,
                    std::ptr::null_mut(),
                )
            },
            1
        );

        // Unaligned specs pointer
        let raw = [0u8; 128];
        let unaligned_spec = unsafe { raw.as_ptr().add(1) } as *const GlyphSpec;
        assert_eq!(
            unsafe {
                narwhal_ui_glyph_batch(
                    unaligned_spec,
                    1,
                    std::ptr::null(),
                    0,
                    spans.as_mut_ptr(),
                    1,
                    verts.as_mut_ptr(),
                    12,
                    &mut needed,
                )
            },
            1
        );
        assert_eq!(needed, 0);
        assert_eq!(spans[0].vertex_start, 77);

        // Short vertex capacity leaves spans/verts untouched and returns 3
        let rc = unsafe {
            narwhal_ui_glyph_batch(
                &spec,
                1,
                std::ptr::null(),
                0,
                spans.as_mut_ptr(),
                1,
                verts.as_mut_ptr(),
                11,
                &mut needed,
            )
        };
        assert_eq!(rc, 3);
        assert_eq!(needed, 12);
        assert_eq!(spans[0].vertex_start, 77);
        assert_eq!(verts[0], Point { x: 1.0, y: 2.0 });

        // Overlapping spans and vertices rejected before writes
        let mut shared = [0u64; 32];
        let sp_ptr = shared.as_mut_ptr() as *mut GlyphSpan;
        let vt_ptr = shared.as_mut_ptr() as *mut Point;
        assert_eq!(
            unsafe {
                narwhal_ui_glyph_batch(
                    &spec,
                    1,
                    std::ptr::null(),
                    0,
                    sp_ptr,
                    1,
                    vt_ptr,
                    12,
                    &mut needed,
                )
            },
            1
        );

        // Overlapping vertex_needed and specs rejected without mutating specs
        let mut aliased_spec = GlyphSpec {
            kind: KIND_PLUS,
            a: 1.0,
            b: 2.0,
            c: 12.0,
            ..Default::default()
        };
        let aliased_needed = (&raw mut aliased_spec).cast::<usize>();
        assert_eq!(
            unsafe {
                narwhal_ui_glyph_batch(
                    &raw const aliased_spec,
                    1,
                    std::ptr::null(),
                    0,
                    spans.as_mut_ptr(),
                    1,
                    verts.as_mut_ptr(),
                    12,
                    aliased_needed,
                )
            },
            1
        );
        assert_eq!(aliased_spec.kind, KIND_PLUS);
        assert_eq!(aliased_spec.flags, 0);

        // Bounds rejects bad out_len, unaligned pointer, overlapping buffers, non-finite
        let mut b = [0.0f64; 4];
        let mut flag = 0u32;
        assert_eq!(
            unsafe { narwhal_ui_glyph_bounds(verts.as_ptr(), 1, b.as_mut_ptr(), 3, &mut flag) },
            1
        );
        let overlap_verts = b.as_ptr() as *const Point;
        assert_eq!(
            unsafe { narwhal_ui_glyph_bounds(overlap_verts, 1, b.as_mut_ptr(), 4, &mut flag) },
            1
        );
        let nan_pt = Point {
            x: f64::NAN,
            y: 1.0,
        };
        assert_eq!(
            unsafe { narwhal_ui_glyph_bounds(&nan_pt, 1, b.as_mut_ptr(), 4, &mut flag) },
            1
        );
    }
}
