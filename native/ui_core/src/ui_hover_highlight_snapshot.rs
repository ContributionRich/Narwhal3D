//! UI hover highlight snapshot: choice precedence, validity masks, and highlight geometry (#826).
//!
//! Pure Rust producer and additive C ABI 1 for viewport hover highlight geometry
//! (`narwhal3d/ui.py::draw_hover_pick`).
//!
//! Exports:
//! - `narwhal_ui_hover_highlight_abi`
//! - `narwhal_ui_hover_highlight_snapshot`
//!
//! Behaviour:
//! - Selection-menu `choice` overrides `base` when present; otherwise `base` is used.
//! - Extrusion ghost polylines (`supplied_ext_ghost`) are appended after the active target's
//!   polylines only when `guide_present` is `false`.
//! - Point markers emit physical-pixel squares `(x - 4, y - 4, x + 4, y + 4)` in input order
//!   for each valid projected point.
//! - Polylines emit neighboring line pairs `(a, b)` ONLY when both `a.valid` and `b.valid`
//!   hold (never filtering invalid points before pairing, never bridging a projection miss).
//! - Triangles emit 3 vertices ONLY when all 3 corners are valid; any invalid corner emits 0
//!   triangle vertices.
//! - Face fill color uses RGB from `style.color` with alpha `0.35`; point and line colors use
//!   `style.color` verbatim (preserving supplied line alpha).
//!
//! OURS error / revision / resource policy:
//! - `revision == 0` or `revision < min_valid_revision` is refused with `UiError::StaleRevision`
//!   (`STATUS_ERR_STALE = 2`) without writing outputs.
//! - Non-finite coordinates on valid points, non-finite/out-of-range style RGBA, invalid spans,
//!   bad flags/reserved fields, null/unaligned/overlapping pointers, or struct-size mismatches
//!   are refused with `STATUS_ERR_ARG = 1` without writing outputs.
//! - Oversized inputs/outputs are refused with `STATUS_ERR_BOUND = 4` without writing outputs.
//! - Short output geometry capacity writes exact required counts to `*out_meta` and returns
//!   `STATUS_ERR_SHORT = 3` while leaving all geometry buffers completely untouched.

use std::mem::{align_of, size_of};

pub const HOVER_HIGHLIGHT_ABI_VERSION: u32 = 1;

pub const POINT_SQUARE_HALF_PX: f64 = 4.0;
pub const FACE_FILL_ALPHA: f64 = 0.35;

/// OURS hard resource bounds to prevent unbounded allocations across the FFI boundary.
pub const MAX_PROJECTED_POINTS: usize = 1_048_576;
pub const MAX_POLYLINES: usize = 262_144;
pub const MAX_OUTPUT_ITEMS: usize = 2_097_152;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_STALE: u32 = 2;
pub const STATUS_ERR_SHORT: u32 = 3;
pub const STATUS_ERR_BOUND: u32 = 4;

pub const FLAG_HAS_CHOICE: u32 = 1 << 0;
pub const FLAG_GUIDE_PRESENT: u32 = 1 << 1;
const VALID_FLAGS: u32 = FLAG_HAS_CHOICE | FLAG_GUIDE_PRESENT;

/// A single 2D screen-space projected point paired with its projection validity flag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint {
    pub x: f64,
    pub y: f64,
    pub valid: bool,
}

impl ProjectedPoint {
    #[inline]
    pub const fn valid(x: f64, y: f64) -> Self {
        Self { x, y, valid: true }
    }

    #[inline]
    pub const fn invalid(placeholder_x: f64, placeholder_y: f64) -> Self {
        Self {
            x: placeholder_x,
            y: placeholder_y,
            valid: false,
        }
    }
}

/// Contiguous slice into a `ProjectedPoint` buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PolylineSpan {
    pub start: usize,
    pub len: usize,
}

/// Highlight target geometry expressed as spans into the caller's projected-point and
/// polyline buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HighlightInput<'a> {
    /// Range of indices in `projected_points` for point markers.
    pub point_start: usize,
    pub point_count: usize,
    /// Polylines belonging to this target.
    pub polylines: &'a [PolylineSpan],
    /// Start index in `projected_points` for `triangle_count` consecutive triples (3 points each).
    pub triangle_start: usize,
    pub triangle_count: usize,
}

/// Highlight color style (RGBA in `[0.0, 1.0]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighlightStyle {
    pub color: [f64; 4],
}

/// OURS explicit revision policy for rejecting stale hover highlight requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverRevision {
    pub revision: u64,
    pub min_valid_revision: u64,
}

/// Ordered axis-aligned point marker square in physical pixels `(x0, y0, x1, y1)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalHoverPointSquare {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

/// 2D screen-space vertex in physical pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalHoverPoint2D {
    pub x: f64,
    pub y: f64,
}

/// Produced hover highlight snapshot ready for viewport painting or DrawList submission.
#[derive(Clone, Debug, PartialEq)]
pub struct HoverSnapshot {
    pub revision: u64,
    pub point_squares: Vec<NarwhalHoverPointSquare>,
    pub line_vertices: Vec<NarwhalHoverPoint2D>,
    pub tri_vertices: Vec<NarwhalHoverPoint2D>,
    pub point_color: [f64; 4],
    pub line_color: [f64; 4],
    pub face_color: [f64; 4],
}

/// OURS typed error enum for hover highlight snapshot construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiError {
    StaleRevision,
    NonFiniteInput,
    InvalidStyle,
    InvalidSpan,
    BoundExceeded,
}

fn validate_style(style: HighlightStyle) -> Result<(), UiError> {
    for c in style.color {
        if !c.is_finite() {
            return Err(UiError::NonFiniteInput);
        }
        if !(0.0..=1.0).contains(&c) {
            return Err(UiError::InvalidStyle);
        }
    }
    Ok(())
}

fn check_span(start: usize, len: usize, total: usize) -> Result<usize, UiError> {
    let end = start.checked_add(len).ok_or(UiError::InvalidSpan)?;
    if end > total {
        return Err(UiError::InvalidSpan);
    }
    Ok(end)
}

fn validate_valid_point(p: ProjectedPoint) -> Result<(), UiError> {
    if p.valid && (!p.x.is_finite() || !p.y.is_finite()) {
        return Err(UiError::NonFiniteInput);
    }
    Ok(())
}

/// Compute the deterministic viewport hover highlight snapshot.
///
/// Selection-menu `choice` overrides `base` when `Some`. When `guide_present` is `false`,
/// `supplied_ext_ghost` polylines are appended after the active target's polylines.
#[allow(clippy::too_many_arguments)]
pub fn hover_snapshot(
    choice: Option<HighlightInput<'_>>,
    base: HighlightInput<'_>,
    supplied_ext_ghost: &[PolylineSpan],
    guide_present: bool,
    projected_points_with_validity: &[ProjectedPoint],
    style: HighlightStyle,
    revision: HoverRevision,
) -> Result<HoverSnapshot, UiError> {
    if revision.revision == 0 || revision.revision < revision.min_valid_revision {
        return Err(UiError::StaleRevision);
    }
    validate_style(style)?;

    if projected_points_with_validity.len() > MAX_PROJECTED_POINTS
        || supplied_ext_ghost.len() > MAX_POLYLINES
    {
        return Err(UiError::BoundExceeded);
    }

    let active = choice.unwrap_or(base);
    let total_pts = projected_points_with_validity.len();

    if active.polylines.len() > MAX_POLYLINES {
        return Err(UiError::BoundExceeded);
    }

    // Validate point marker span.
    let point_end = check_span(active.point_start, active.point_count, total_pts)?;
    let point_slice = &projected_points_with_validity[active.point_start..point_end];

    // Validate triangle span (each triangle is 3 consecutive projected points).
    let tri_point_count = active
        .triangle_count
        .checked_mul(3)
        .ok_or(UiError::BoundExceeded)?;
    let tri_end = check_span(active.triangle_start, tri_point_count, total_pts)?;
    let tri_slice = &projected_points_with_validity[active.triangle_start..tri_end];

    // Emit ordered point squares (x-4, y-4, x+4, y+4).
    let mut point_squares = Vec::with_capacity(point_slice.len());
    for &p in point_slice {
        validate_valid_point(p)?;
        if p.valid {
            let x0 = p.x - POINT_SQUARE_HALF_PX;
            let y0 = p.y - POINT_SQUARE_HALF_PX;
            let x1 = p.x + POINT_SQUARE_HALF_PX;
            let y1 = p.y + POINT_SQUARE_HALF_PX;
            if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
                return Err(UiError::NonFiniteInput);
            }
            if point_squares.len() >= MAX_OUTPUT_ITEMS {
                return Err(UiError::BoundExceeded);
            }
            point_squares.push(NarwhalHoverPointSquare { x0, y0, x1, y1 });
        }
    }

    // Emit valid neighboring line pairs WITHOUT bridging invalid points.
    let mut line_vertices = Vec::new();
    let ghost_slice: &[PolylineSpan] = if guide_present {
        &[]
    } else {
        supplied_ext_ghost
    };
    for span in active.polylines.iter().chain(ghost_slice.iter()) {
        let end = check_span(span.start, span.len, total_pts)?;
        let pl = &projected_points_with_validity[span.start..end];
        for &p in pl {
            validate_valid_point(p)?;
        }
        for pair in pl.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if a.valid && b.valid {
                if line_vertices
                    .len()
                    .checked_add(2)
                    .is_none_or(|n| n > MAX_OUTPUT_ITEMS)
                {
                    return Err(UiError::BoundExceeded);
                }
                line_vertices.push(NarwhalHoverPoint2D { x: a.x, y: a.y });
                line_vertices.push(NarwhalHoverPoint2D { x: b.x, y: b.y });
            }
        }
    }

    // Emit complete valid triangle triples (any invalid corner emits 0 vertices).
    let mut tri_vertices = Vec::new();
    for tri in tri_slice.chunks_exact(3) {
        let (p0, p1, p2) = (tri[0], tri[1], tri[2]);
        validate_valid_point(p0)?;
        validate_valid_point(p1)?;
        validate_valid_point(p2)?;
        if p0.valid && p1.valid && p2.valid {
            if tri_vertices
                .len()
                .checked_add(3)
                .is_none_or(|n| n > MAX_OUTPUT_ITEMS)
            {
                return Err(UiError::BoundExceeded);
            }
            tri_vertices.push(NarwhalHoverPoint2D { x: p0.x, y: p0.y });
            tri_vertices.push(NarwhalHoverPoint2D { x: p1.x, y: p1.y });
            tri_vertices.push(NarwhalHoverPoint2D { x: p2.x, y: p2.y });
        }
    }

    let point_color = style.color;
    let line_color = style.color;
    let face_color = [
        style.color[0],
        style.color[1],
        style.color[2],
        FACE_FILL_ALPHA,
    ];

    Ok(HoverSnapshot {
        revision: revision.revision,
        point_squares,
        line_vertices,
        tri_vertices,
        point_color,
        line_color,
        face_color,
    })
}

// ---------------------------------------------------------------------------
// C ABI 1
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalHoverProjectedPoint {
    pub x: f64,
    pub y: f64,
    pub valid: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarwhalHoverSpan {
    pub start: u32,
    pub len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarwhalHoverTargetDesc {
    pub point_start: u32,
    pub point_count: u32,
    pub polyline_start: u32,
    pub polyline_count: u32,
    pub triangle_start: u32,
    pub triangle_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalHoverRequest {
    pub revision: u64,
    pub min_revision: u64,
    pub color: [f64; 4],
    pub choice: NarwhalHoverTargetDesc,
    pub base: NarwhalHoverTargetDesc,
    pub ext_ghost_polyline_start: u32,
    pub ext_ghost_polyline_count: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalHoverSnapshotMeta {
    pub revision: u64,
    pub point_square_count: u64,
    pub line_vertex_count: u64,
    pub tri_vertex_count: u64,
    pub point_color: [f64; 4],
    pub line_color: [f64; 4],
    pub face_color: [f64; 4],
}

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_hover_highlight_abi() -> u32 {
    HOVER_HIGHLIGHT_ABI_VERSION
}

/// Compute viewport hover highlight geometry into caller-owned buffers.
///
/// All pointer, alignment, size, bound, and pairwise overlap checks run strictly before any
/// memory read or write. Never forms `&mut` over uninitialized caller buffers.
///
/// On `STATUS_ERR_SHORT` (when any geometry output capacity is smaller than required), writes
/// exact required counts into `*out_meta` and performs ZERO writes to `out_point_squares`,
/// `out_line_vertices`, or `out_tri_vertices`. On any other error status, performs ZERO writes
/// to all output pointers.
///
/// # Safety
/// - `request` must be non-null, aligned, and readable for one initialized `NarwhalHoverRequest`.
/// - `out_meta` must be non-null, aligned, and writable for one `NarwhalHoverSnapshotMeta`.
/// - When `projected_point_count > 0`, `projected_points` must be aligned and readable for
///   `projected_point_count` initialized `NarwhalHoverProjectedPoint` values.
/// - When `polyline_count > 0`, `polylines` must be aligned and readable for `polyline_count`
///   initialized `NarwhalHoverSpan` values.
/// - When any output capacity is `> 0`, its corresponding output pointer must be aligned and
///   writable for that many elements (may be uninitialized).
/// - All input and output ranges must be pairwise non-overlapping with every output range.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_hover_highlight_snapshot(
    request: *const NarwhalHoverRequest,
    request_bytes: usize,
    projected_points: *const NarwhalHoverProjectedPoint,
    projected_point_count: usize,
    polylines: *const NarwhalHoverSpan,
    polyline_count: usize,
    out_point_squares: *mut NarwhalHoverPointSquare,
    point_square_capacity: usize,
    out_line_vertices: *mut NarwhalHoverPoint2D,
    line_vertex_capacity: usize,
    out_tri_vertices: *mut NarwhalHoverPoint2D,
    tri_vertex_capacity: usize,
    out_meta: *mut NarwhalHoverSnapshotMeta,
    meta_bytes: usize,
) -> u32 {
    // 1. Validate struct byte sizes, pointers, alignment, and capacity bounds before any reads/writes.
    if request_bytes != size_of::<NarwhalHoverRequest>()
        || meta_bytes != size_of::<NarwhalHoverSnapshotMeta>()
        || !raw_span_is_valid(request, 1)
        || !raw_span_is_valid(out_meta, 1)
        || !raw_span_is_valid(projected_points, projected_point_count)
        || !raw_span_is_valid(polylines, polyline_count)
        || !raw_span_is_valid(out_point_squares, point_square_capacity)
        || !raw_span_is_valid(out_line_vertices, line_vertex_capacity)
        || !raw_span_is_valid(out_tri_vertices, tri_vertex_capacity)
    {
        return STATUS_ERR_ARG;
    }

    if projected_point_count > MAX_PROJECTED_POINTS
        || polyline_count > MAX_POLYLINES
        || point_square_capacity > MAX_OUTPUT_ITEMS
        || line_vertex_capacity > MAX_OUTPUT_ITEMS
        || tri_vertex_capacity > MAX_OUTPUT_ITEMS
    {
        return STATUS_ERR_BOUND;
    }

    // 2. Pairwise overlap checks between every output range and every other input/output range.
    let (Some(r_req), Some(r_pts), Some(r_pls), Some(r_sq), Some(r_ln), Some(r_tr), Some(r_meta)) = (
        byte_range(request, 1),
        byte_range(projected_points, projected_point_count),
        byte_range(polylines, polyline_count),
        byte_range(out_point_squares, point_square_capacity),
        byte_range(out_line_vertices, line_vertex_capacity),
        byte_range(out_tri_vertices, tri_vertex_capacity),
        byte_range(out_meta, 1),
    ) else {
        return STATUS_ERR_ARG;
    };

    let inputs = [r_req, r_pts, r_pls];
    let outputs = [r_sq, r_ln, r_tr, r_meta];
    for (i, &out_i) in outputs.iter().enumerate() {
        for &inp in &inputs {
            if ranges_overlap(inp, out_i) {
                return STATUS_ERR_ARG;
            }
        }
        for &out_j in &outputs[(i + 1)..] {
            if ranges_overlap(out_i, out_j) {
                return STATUS_ERR_ARG;
            }
        }
    }

    // 3. Read request descriptor and validate flags/reserved.
    let req = std::ptr::read(request);
    if (req.flags & !VALID_FLAGS) != 0 || req.reserved != 0 {
        return STATUS_ERR_ARG;
    }

    // 4. Convert projected points and polyline spans with strict validation.
    let raw_pts: &[NarwhalHoverProjectedPoint] = if projected_point_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(projected_points, projected_point_count)
    };
    let mut pts = Vec::with_capacity(raw_pts.len());
    for &p in raw_pts {
        if p.reserved != 0 || p.valid > 1 {
            return STATUS_ERR_ARG;
        }
        pts.push(ProjectedPoint {
            x: p.x,
            y: p.y,
            valid: p.valid == 1,
        });
    }

    let raw_pls: &[NarwhalHoverSpan] = if polyline_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(polylines, polyline_count)
    };
    let mut pls = Vec::with_capacity(raw_pls.len());
    for &s in raw_pls {
        pls.push(PolylineSpan {
            start: s.start as usize,
            len: s.len as usize,
        });
    }

    let resolve_target = |desc: NarwhalHoverTargetDesc| -> Option<HighlightInput<'_>> {
        let pl_start = desc.polyline_start as usize;
        let pl_count = desc.polyline_count as usize;
        let pl_end = pl_start.checked_add(pl_count)?;
        if pl_end > pls.len() {
            return None;
        }
        Some(HighlightInput {
            point_start: desc.point_start as usize,
            point_count: desc.point_count as usize,
            polylines: &pls[pl_start..pl_end],
            triangle_start: desc.triangle_start as usize,
            triangle_count: desc.triangle_count as usize,
        })
    };

    let has_choice = (req.flags & FLAG_HAS_CHOICE) != 0;
    let guide_present = (req.flags & FLAG_GUIDE_PRESENT) != 0;

    let Some(base_input) = resolve_target(req.base) else {
        return STATUS_ERR_ARG;
    };
    let choice_input = if has_choice {
        let Some(c) = resolve_target(req.choice) else {
            return STATUS_ERR_ARG;
        };
        Some(c)
    } else {
        None
    };

    let ghost_start = req.ext_ghost_polyline_start as usize;
    let ghost_count = req.ext_ghost_polyline_count as usize;
    let Some(ghost_end) = ghost_start.checked_add(ghost_count) else {
        return STATUS_ERR_ARG;
    };
    if ghost_end > pls.len() {
        return STATUS_ERR_ARG;
    }
    let ghost_slice = &pls[ghost_start..ghost_end];

    let snapshot = match hover_snapshot(
        choice_input,
        base_input,
        ghost_slice,
        guide_present,
        &pts,
        HighlightStyle { color: req.color },
        HoverRevision {
            revision: req.revision,
            min_valid_revision: req.min_revision,
        },
    ) {
        Ok(s) => s,
        Err(UiError::StaleRevision) => return STATUS_ERR_STALE,
        Err(UiError::BoundExceeded) => return STATUS_ERR_BOUND,
        Err(UiError::NonFiniteInput | UiError::InvalidStyle | UiError::InvalidSpan) => {
            return STATUS_ERR_ARG;
        }
    };

    let meta = NarwhalHoverSnapshotMeta {
        revision: snapshot.revision,
        point_square_count: snapshot.point_squares.len() as u64,
        line_vertex_count: snapshot.line_vertices.len() as u64,
        tri_vertex_count: snapshot.tri_vertices.len() as u64,
        point_color: snapshot.point_color,
        line_color: snapshot.line_color,
        face_color: snapshot.face_color,
    };

    if point_square_capacity < snapshot.point_squares.len()
        || line_vertex_capacity < snapshot.line_vertices.len()
        || tri_vertex_capacity < snapshot.tri_vertices.len()
    {
        std::ptr::write(out_meta, meta);
        return STATUS_ERR_SHORT;
    }

    if !snapshot.point_squares.is_empty() {
        std::ptr::copy_nonoverlapping(
            snapshot.point_squares.as_ptr(),
            out_point_squares,
            snapshot.point_squares.len(),
        );
    }
    if !snapshot.line_vertices.is_empty() {
        std::ptr::copy_nonoverlapping(
            snapshot.line_vertices.as_ptr(),
            out_line_vertices,
            snapshot.line_vertices.len(),
        );
    }
    if !snapshot.tri_vertices.is_empty() {
        std::ptr::copy_nonoverlapping(
            snapshot.tri_vertices.as_ptr(),
            out_tri_vertices,
            snapshot.tri_vertices.len(),
        );
    }
    std::ptr::write(out_meta, meta);
    STATUS_OK
}
