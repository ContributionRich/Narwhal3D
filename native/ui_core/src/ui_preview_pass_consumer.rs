//! Rust UI preview-pass consumer: ordered stroke geometry and layer-colour decision (#824).
//!
//! Flattens already-produced exact, dynamic, and section command-preview polylines
//! into ordered adjacent endpoint pairs (`E, D, S`) and decides per-pass RGBA colour
//! (reusing `curve_pass::curve_style` after classifying black `(0, 0, 0)` or missing
//! layer RGB as `None`).
//!
//! Newly explicit error, revision, and size-bound policies are `OURS`, not
//! reference-application behavior.
//!
//! Exports (Preview Pass ABI 1):
//! - `narwhal_ui_preview_pass_abi`
//! - `narwhal_ui_preview_pass_color`
//! - `narwhal_ui_preview_pass_build`
//!
//! Status codes:
//! - `0`: `STATUS_OK`
//! - `1`: `STATUS_ERR_ARG` (null/unaligned/overlapping pointer, wrong struct byte size,
//!   nonzero reserved field, invalid UTF-8/kind/flag, out-of-range span slice, or
//!   non-finite float; zero writes to any output)
//! - `3`: `STATUS_ERR_SHORT` (input bound exceeded or output capacity too small; when
//!   output capacity is too small, writes needed counts to `*out_stroke_count` and
//!   `*out_endpoint_count` and leaves `out_strokes` and `out_endpoints` untouched)

use crate::curve_pass::curve_style;

/// Preview Pass C ABI version.
pub const PREVIEW_PASS_ABI_VERSION: u32 = 1;

/// Exact preview stroke RGBA colour (matches `narwhal3d/ui.py` exact preview pass).
pub const EXACT_PREVIEW_COLOR: [f64; 4] = [0.92, 0.92, 0.92, 1.0];

/// `OURS` resource bounds for caller-supplied preview inputs and outputs.
pub const MAX_COMMAND_KIND_BYTES: usize = 128;
pub const MAX_POLYLINES: usize = 65_536;
pub const MAX_INPUT_POINTS: usize = 1_048_576;
pub const MAX_OUTPUT_ENDPOINTS: usize = 2_097_152;

/// C ABI status codes.
pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_SHORT: u32 = 3;

/// Sorted ASCII-lowercase sketch command names that preview in their destination
/// layer's wire colour (`narwhal3d/ui.py::_LAYER_COLOR_PREVIEW_COMMANDS`).
const LAYER_COLOR_PREVIEW_COMMANDS: &[&str] = &[
    "arc",
    "circle",
    "conic",
    "curve",
    "ellipse",
    "handlecurve",
    "helix",
    "interpcrv",
    "line",
    "parabola",
    "parabola3pt",
    "polygon",
    "polyline",
    "rectangle",
    "spiral",
    "tracepicture",
];

/// Pass kind of an emitted preview stroke.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewStrokeKind {
    Exact = 0,
    Dynamic = 1,
    Section = 2,
}

impl PreviewStrokeKind {
    fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Exact),
            1 => Some(Self::Dynamic),
            2 => Some(Self::Section),
            _ => None,
        }
    }
}

/// One ordered world-space stroke emitted by `preview_pass`.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewStroke {
    pub kind: PreviewStrokeKind,
    pub color: [f64; 4],
    /// Ordered adjacent endpoint pairs: `[p0, p1, p1, p2, ...]`.
    /// Always non-empty with an even number of 3D world-space endpoints.
    pub endpoints: Vec<[f64; 3]>,
    /// Caller-supplied snapshot revision (`OURS`).
    pub revision: u64,
}

/// Explicit fail-closed error variants for preview-pass validation (`OURS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiError {
    /// Any coordinate or colour channel is NaN or infinite.
    NonFiniteInput,
    /// Input or output size exceeds `OURS` resource bounds or overflows `usize`.
    BoundExceeded,
}

#[inline]
fn is_finite_point(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

#[inline]
fn is_finite_rgb(c: [f64; 3]) -> bool {
    c[0].is_finite() && c[1].is_finite() && c[2].is_finite()
}

#[inline]
fn is_finite_rgba(c: [f64; 4]) -> bool {
    c[0].is_finite() && c[1].is_finite() && c[2].is_finite() && c[3].is_finite()
}

/// Returns true iff `command_kind` (ASCII case-insensitive) belongs to the sketch
/// command set whose dynamic/section preview adopts the destination layer colour.
pub fn is_layer_color_preview_command(command_kind: &str) -> bool {
    let lower = command_kind.to_ascii_lowercase();
    LAYER_COLOR_PREVIEW_COMMANDS
        .binary_search(&lower.as_str())
        .is_ok()
}

/// Pure preview colour decision matching `narwhal3d/ui.py::command_preview_color`.
///
/// - Commands outside the sketch command set use `operation_color`.
/// - Sketch commands classify black `[0, 0, 0]` or missing (`None`) layer RGB as
///   `None` and delegate to `curve_pass::curve_style` to select `theme_wire` with
///   alpha `1.0`.
/// - Non-black layer RGB `[r, g, b]` maps to `[r/255, g/255, b/255, 1.0]`.
/// - Non-finite `theme_wire` or `operation_color` fails atomically (`OURS`).
pub fn preview_command_color(
    supplied_command_kind: &str,
    supplied_layer_rgb: Option<[u8; 3]>,
    theme_wire: [f64; 3],
    operation_color: [f64; 4],
) -> Result<[f64; 4], UiError> {
    if !is_finite_rgb(theme_wire) || !is_finite_rgba(operation_color) {
        return Err(UiError::NonFiniteInput);
    }
    if !is_layer_color_preview_command(supplied_command_kind) {
        return Ok(operation_color);
    }
    let layer_rgba = match supplied_layer_rgb {
        Some([0, 0, 0]) | None => None,
        Some([r, g, b]) => Some([
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
            1.0,
        ]),
    };
    let (rgba, _width) = curve_style(layer_rgba, theme_wire);
    Ok(rgba)
}

fn validate_group(
    polylines: &[&[[f64; 3]]],
    total_polylines: &mut usize,
    total_points: &mut usize,
    total_endpoints: &mut usize,
) -> Result<(), UiError> {
    *total_polylines = total_polylines
        .checked_add(polylines.len())
        .ok_or(UiError::BoundExceeded)?;
    if *total_polylines > MAX_POLYLINES {
        return Err(UiError::BoundExceeded);
    }
    for poly in polylines {
        *total_points = total_points
            .checked_add(poly.len())
            .ok_or(UiError::BoundExceeded)?;
        if *total_points > MAX_INPUT_POINTS {
            return Err(UiError::BoundExceeded);
        }
        for &pt in *poly {
            if !is_finite_point(pt) {
                return Err(UiError::NonFiniteInput);
            }
        }
        if poly.len() >= 2 {
            let segs = poly.len() - 1;
            let eps = segs.checked_mul(2).ok_or(UiError::BoundExceeded)?;
            *total_endpoints = total_endpoints
                .checked_add(eps)
                .ok_or(UiError::BoundExceeded)?;
            if *total_endpoints > MAX_OUTPUT_ENDPOINTS {
                return Err(UiError::BoundExceeded);
            }
        }
    }
    Ok(())
}

fn append_group_strokes(
    polylines: &[&[[f64; 3]]],
    kind: PreviewStrokeKind,
    color: [f64; 4],
    revision: u64,
    out: &mut Vec<PreviewStroke>,
) {
    for poly in polylines {
        if poly.len() < 2 {
            continue;
        }
        let mut endpoints = Vec::with_capacity((poly.len() - 1) * 2);
        endpoints.push(poly[0]);
        endpoints.push(poly[1]);
        for pair in poly[1..].windows(2) {
            endpoints.push(pair[0]);
            endpoints.push(pair[1]);
        }
        out.push(PreviewStroke {
            kind,
            color,
            endpoints,
            revision,
        });
    }
}

/// Build the ordered world-space preview strokes (`Exact`, `Dynamic`, `Section`)
/// and per-pass colours for the active command preview.
///
/// Validates all colour channels, coordinates (including empty/singleton polylines),
/// and `OURS` resource bounds atomically before emitting any stroke. Empty and
/// singleton polylines contribute zero endpoints; separate polylines are never
/// connected.
#[allow(clippy::too_many_arguments)]
pub fn preview_pass(
    exact_polylines: &[&[[f64; 3]]],
    dynamic_polylines: &[&[[f64; 3]]],
    section_polylines: &[&[[f64; 3]]],
    supplied_command_kind: &str,
    supplied_layer_rgb: Option<[u8; 3]>,
    theme_wire: [f64; 3],
    operation_color: [f64; 4],
    revision: u64,
) -> Result<Vec<PreviewStroke>, UiError> {
    let dynamic_color = preview_command_color(
        supplied_command_kind,
        supplied_layer_rgb,
        theme_wire,
        operation_color,
    )?;

    let mut total_polylines = 0usize;
    let mut total_points = 0usize;
    let mut total_endpoints = 0usize;
    validate_group(
        exact_polylines,
        &mut total_polylines,
        &mut total_points,
        &mut total_endpoints,
    )?;
    validate_group(
        dynamic_polylines,
        &mut total_polylines,
        &mut total_points,
        &mut total_endpoints,
    )?;
    validate_group(
        section_polylines,
        &mut total_polylines,
        &mut total_points,
        &mut total_endpoints,
    )?;

    let mut strokes = Vec::with_capacity(total_polylines);
    append_group_strokes(
        exact_polylines,
        PreviewStrokeKind::Exact,
        EXACT_PREVIEW_COLOR,
        revision,
        &mut strokes,
    );
    append_group_strokes(
        dynamic_polylines,
        PreviewStrokeKind::Dynamic,
        dynamic_color,
        revision,
        &mut strokes,
    );
    append_group_strokes(
        section_polylines,
        PreviewStrokeKind::Section,
        dynamic_color,
        revision,
        &mut strokes,
    );
    Ok(strokes)
}

// ---------------------------------------------------------------------------
// C ABI (Preview Pass ABI 1)
// ---------------------------------------------------------------------------

/// Input descriptor for preview colour decision (64 bytes, zero implicit padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPreviewColorInput {
    pub theme_wire: [f64; 3],
    pub operation_color: [f64; 4],
    pub layer_rgb: [u8; 3],
    pub has_layer_rgb: u8,
    pub reserved: u32,
}

/// Input polyline slice into the flat `points` buffer (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarwhalPreviewPolylineSpan {
    /// `0` = exact, `1` = dynamic, `2` = section.
    pub kind: u32,
    /// Starting 3D point index in `points` (each point is 3 `f64` values).
    pub point_start: u32,
    /// Number of 3D points in this polyline.
    pub point_count: u32,
    /// Must be `0`.
    pub reserved: u32,
}

/// Output stroke descriptor referencing the flat `out_endpoints` buffer (56 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPreviewStrokeOut {
    /// `0` = exact, `1` = dynamic, `2` = section.
    pub kind: u32,
    /// Starting 3D endpoint index in `out_endpoints` (each endpoint is 3 `f64` values).
    pub endpoint_start: u32,
    /// Number of 3D endpoints in this stroke (always even and `>= 2`).
    pub endpoint_count: u32,
    pub reserved: u32,
    pub color: [f64; 4],
    pub revision: u64,
}

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[inline]
fn any_pairwise_overlap(ranges: &[(usize, usize)]) -> bool {
    for i in 0..ranges.len() {
        for j in (i + 1)..ranges.len() {
            if ranges_overlap(ranges[i], ranges[j]) {
                return true;
            }
        }
    }
    false
}

/// Preview Pass C ABI version getter.
#[no_mangle]
pub extern "C" fn narwhal_ui_preview_pass_abi() -> u32 {
    PREVIEW_PASS_ABI_VERSION
}

/// Decide the dynamic/section preview RGBA colour for a command and live layer RGB.
///
/// Validates all pointers, alignments, struct byte size, pairwise non-overlap,
/// UTF-8 command kind, reserved/flag fields, and finite floats before writing to
/// `out_rgba`. Performs zero writes on any error.
///
/// # Safety
/// - When `command_kind_len > 0`, `command_kind` must be readable for `command_kind_len`
///   initialized bytes.
/// - `input` must be non-null, aligned, and readable for one `NarwhalPreviewColorInput`.
/// - `out_rgba` must be non-null, aligned, and writable for 4 `f64` values.
/// - All buffers must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_preview_pass_color(
    command_kind: *const u8,
    command_kind_len: usize,
    input: *const NarwhalPreviewColorInput,
    input_bytes: usize,
    out_rgba: *mut f64,
    out_len: usize,
) -> u32 {
    if input_bytes != std::mem::size_of::<NarwhalPreviewColorInput>()
        || out_len != 4
        || command_kind_len > MAX_COMMAND_KIND_BYTES
        || !raw_span_is_valid(command_kind, command_kind_len)
        || !raw_span_is_valid(input, 1)
        || !raw_span_is_valid(out_rgba, 4)
    {
        return STATUS_ERR_ARG;
    }
    let (Some(cmd_r), Some(in_r), Some(out_r)) = (
        byte_range(command_kind, command_kind_len),
        byte_range(input, 1),
        byte_range(out_rgba, 4),
    ) else {
        return STATUS_ERR_ARG;
    };
    if any_pairwise_overlap(&[cmd_r, in_r, out_r]) {
        return STATUS_ERR_ARG;
    }

    let cmd_bytes = if command_kind_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(command_kind, command_kind_len)
    };
    let Ok(cmd_str) = std::str::from_utf8(cmd_bytes) else {
        return STATUS_ERR_ARG;
    };
    let req = std::ptr::read(input);
    if req.reserved != 0 || req.has_layer_rgb > 1 {
        return STATUS_ERR_ARG;
    }
    let layer_rgb = if req.has_layer_rgb == 1 {
        Some(req.layer_rgb)
    } else {
        None
    };

    match preview_command_color(cmd_str, layer_rgb, req.theme_wire, req.operation_color) {
        Ok(rgba) => {
            for (idx, val) in rgba.into_iter().enumerate() {
                std::ptr::write(out_rgba.add(idx), val);
            }
            STATUS_OK
        }
        Err(UiError::NonFiniteInput) => STATUS_ERR_ARG,
        Err(UiError::BoundExceeded) => STATUS_ERR_SHORT,
    }
}

/// Build ordered preview strokes (`Exact`, `Dynamic`, `Section`) into caller-owned buffers.
///
/// Validates all pointers, alignments, struct byte sizes, bounds, pairwise non-overlap,
/// UTF-8, span ranges, and finite floats atomically before any output write.
/// When `stroke_capacity < needed_strokes` or `endpoint_capacity < needed_endpoints`,
/// writes `needed_strokes` to `*out_stroke_count` and `needed_endpoints` to
/// `*out_endpoint_count`, leaves `out_strokes` and `out_endpoints` completely untouched,
/// and returns `STATUS_ERR_SHORT` (`3`).
///
/// # Safety
/// - `color_input`, `out_stroke_count`, and `out_endpoint_count` must be non-null,
///   aligned, and valid for one element each.
/// - Non-zero-length input buffers must be readable and properly aligned.
/// - Non-zero-capacity output buffers must be writable and properly aligned.
/// - All 8 pointer regions must be pairwise non-overlapping.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_preview_pass_build(
    command_kind: *const u8,
    command_kind_len: usize,
    color_input: *const NarwhalPreviewColorInput,
    color_input_bytes: usize,
    revision: u64,
    spans: *const NarwhalPreviewPolylineSpan,
    span_count: usize,
    points: *const f64,
    point_count: usize,
    out_strokes: *mut NarwhalPreviewStrokeOut,
    stroke_capacity: usize,
    out_stroke_count: *mut usize,
    out_endpoints: *mut f64,
    endpoint_capacity: usize,
    out_endpoint_count: *mut usize,
) -> u32 {
    if color_input_bytes != std::mem::size_of::<NarwhalPreviewColorInput>()
        || !raw_span_is_valid(color_input, 1)
        || !raw_span_is_valid(out_stroke_count, 1)
        || !raw_span_is_valid(out_endpoint_count, 1)
    {
        return STATUS_ERR_ARG;
    }
    if command_kind_len > MAX_COMMAND_KIND_BYTES
        || span_count > MAX_POLYLINES
        || point_count > MAX_INPUT_POINTS
        || stroke_capacity > MAX_POLYLINES
        || endpoint_capacity > MAX_OUTPUT_ENDPOINTS
    {
        return STATUS_ERR_SHORT;
    }
    let Some(point_doubles) = point_count.checked_mul(3) else {
        return STATUS_ERR_SHORT;
    };
    let Some(endpoint_doubles) = endpoint_capacity.checked_mul(3) else {
        return STATUS_ERR_SHORT;
    };

    if !raw_span_is_valid(command_kind, command_kind_len)
        || !raw_span_is_valid(spans, span_count)
        || !raw_span_is_valid(points, point_doubles)
        || !raw_span_is_valid(out_strokes, stroke_capacity)
        || !raw_span_is_valid(out_endpoints, endpoint_doubles)
    {
        return STATUS_ERR_ARG;
    }

    let (
        Some(r_cmd),
        Some(r_col),
        Some(r_spans),
        Some(r_pts),
        Some(r_out_s),
        Some(r_out_sc),
        Some(r_out_e),
        Some(r_out_ec),
    ) = (
        byte_range(command_kind, command_kind_len),
        byte_range(color_input, 1),
        byte_range(spans, span_count),
        byte_range(points, point_doubles),
        byte_range(out_strokes, stroke_capacity),
        byte_range(out_stroke_count, 1),
        byte_range(out_endpoints, endpoint_doubles),
        byte_range(out_endpoint_count, 1),
    )
    else {
        return STATUS_ERR_ARG;
    };

    if any_pairwise_overlap(&[
        r_cmd, r_col, r_spans, r_pts, r_out_s, r_out_sc, r_out_e, r_out_ec,
    ]) {
        return STATUS_ERR_ARG;
    }

    let cmd_bytes = if command_kind_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(command_kind, command_kind_len)
    };
    let Ok(cmd_str) = std::str::from_utf8(cmd_bytes) else {
        return STATUS_ERR_ARG;
    };

    let req = std::ptr::read(color_input);
    if req.reserved != 0 || req.has_layer_rgb > 1 {
        return STATUS_ERR_ARG;
    }
    let layer_rgb = if req.has_layer_rgb == 1 {
        Some(req.layer_rgb)
    } else {
        None
    };

    let raw_points = if point_doubles == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(points, point_doubles)
    };
    let mut pts_3d = Vec::with_capacity(point_count);
    for chunk in raw_points.chunks_exact(3) {
        let pt = [chunk[0], chunk[1], chunk[2]];
        if !is_finite_point(pt) {
            return STATUS_ERR_ARG;
        }
        pts_3d.push(pt);
    }

    let raw_spans = if span_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(spans, span_count)
    };

    let mut exact_slices: Vec<&[[f64; 3]]> = Vec::new();
    let mut dynamic_slices: Vec<&[[f64; 3]]> = Vec::new();
    let mut section_slices: Vec<&[[f64; 3]]> = Vec::new();

    for span in raw_spans {
        if span.reserved != 0 {
            return STATUS_ERR_ARG;
        }
        let Some(kind) = PreviewStrokeKind::from_u32(span.kind) else {
            return STATUS_ERR_ARG;
        };
        let start = span.point_start as usize;
        let count = span.point_count as usize;
        let Some(end) = start.checked_add(count) else {
            return STATUS_ERR_ARG;
        };
        if end > pts_3d.len() {
            return STATUS_ERR_ARG;
        }
        let slice = &pts_3d[start..end];
        match kind {
            PreviewStrokeKind::Exact => exact_slices.push(slice),
            PreviewStrokeKind::Dynamic => dynamic_slices.push(slice),
            PreviewStrokeKind::Section => section_slices.push(slice),
        }
    }

    let strokes = match preview_pass(
        &exact_slices,
        &dynamic_slices,
        &section_slices,
        cmd_str,
        layer_rgb,
        req.theme_wire,
        req.operation_color,
        revision,
    ) {
        Ok(s) => s,
        Err(UiError::NonFiniteInput) => return STATUS_ERR_ARG,
        Err(UiError::BoundExceeded) => return STATUS_ERR_SHORT,
    };

    let needed_strokes = strokes.len();
    let mut needed_endpoints = 0usize;
    for s in &strokes {
        let Some(sum) = needed_endpoints.checked_add(s.endpoints.len()) else {
            return STATUS_ERR_SHORT;
        };
        needed_endpoints = sum;
    }
    if needed_endpoints > MAX_OUTPUT_ENDPOINTS || needed_endpoints > u32::MAX as usize {
        return STATUS_ERR_SHORT;
    }

    if stroke_capacity < needed_strokes || endpoint_capacity < needed_endpoints {
        std::ptr::write(out_stroke_count, needed_strokes);
        std::ptr::write(out_endpoint_count, needed_endpoints);
        return STATUS_ERR_SHORT;
    }

    let mut ep_cursor = 0usize;
    for (idx, stroke) in strokes.iter().enumerate() {
        let ep_count = stroke.endpoints.len();
        for (k, pt) in stroke.endpoints.iter().enumerate() {
            let base = (ep_cursor + k) * 3;
            std::ptr::write(out_endpoints.add(base), pt[0]);
            std::ptr::write(out_endpoints.add(base + 1), pt[1]);
            std::ptr::write(out_endpoints.add(base + 2), pt[2]);
        }
        std::ptr::write(
            out_strokes.add(idx),
            NarwhalPreviewStrokeOut {
                kind: stroke.kind as u32,
                endpoint_start: ep_cursor as u32,
                endpoint_count: ep_count as u32,
                reserved: 0,
                color: stroke.color,
                revision: stroke.revision,
            },
        );
        ep_cursor += ep_count;
    }

    std::ptr::write(out_stroke_count, needed_strokes);
    std::ptr::write(out_endpoint_count, needed_endpoints);
    STATUS_OK
}
