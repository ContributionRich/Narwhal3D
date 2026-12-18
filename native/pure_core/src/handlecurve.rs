//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Chained cubic Bézier handle-to-C1 NURBS control-net and knot construction.
//!
//! Takes alternating `(anchor_i, handle_i)` 3-D points (`point_count >= 4`, even)
//! and builds the non-rational clamped degree-3 (order-4) NURBS control net and
//! normalized knot vector. For each segment `i` from `(anchor[i], handle[i])` to
//! `(anchor[j], handle[j])` (`j = (i + 1) % anchor_count`), the incoming handle
//! at `anchor[j]` is `2.0 * anchor[j] - handle[j]` (separate multiply and subtract,
//! matching IEEE 754 `f64` evaluation without FMA), giving the C1 Bézier span
//! `(anchor[i], handle[i], incoming, anchor[j])`. Interior knot boundaries are
//! `boundary / segments` with multiplicity 3 on `[0.0, 1.0]`.
use crate::detmath::DetMath;

use std::mem::align_of;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_NONFINITE: i32 = -4;
const ERR_DEGENERATE_CLOSING_SPAN: i32 = -5;
const ERR_MISSING_HANDLE: i32 = -6;
const ERR_TOO_FEW_PAIRS: i32 = -7;
const ERR_NOTHING_TO_UNDO: i32 = -8;

/// Maximum input points accepted in one call (50,000 anchor/handle pairs).
const MAX_POINTS: usize = 100_000;

/// Maximum anchor/handle pairs accepted in one call; the single source of truth
/// for every HandleCurve pair limit (including `handlecurve_spec`).
pub const MAX_ANCHOR_PAIRS: usize = MAX_POINTS / 2;

/// OURS: geometric degeneracy threshold for `Sharp` closing-span coincidence.
pub const DEGENERATE_TOL: f64 = 1e-12;

/// Default `AutoClose` proximity tolerance matching `_document_tolerance` fallback.
pub const DEFAULT_AUTO_CLOSE_TOL: f64 = 0.01;

const MAX_PREVIEW_SAMPLES_PER_SPAN: usize = 1024;

pub const ACTION_QUERY: u8 = 0;
pub const ACTION_PICK_POINT: u8 = 1;
pub const ACTION_TOGGLE_PERSISTENT_CLOSE: u8 = 2;
pub const ACTION_CLOSE: u8 = 3;
pub const ACTION_SHARP: u8 = 4;
pub const ACTION_ENTER: u8 = 5;
pub const ACTION_UNDO: u8 = 6;

pub const PROMPT_CURVE_POINT: u8 = 0;
pub const PROMPT_HANDLE_LOCATION: u8 = 1;
pub const PROMPT_NEXT_CURVE_POINT: u8 = 2;

pub const SEAM_NONE: u8 = 255;

/// Closure / seam mode for a `HandleCurve` control net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HandleCurveSeamMode {
    /// Open `n - 1`-span chained cubic Bézier curve.
    Open = 0,
    /// Closed `n`-span non-periodic clamped curve with parametric `C1` seam.
    SmoothClosed = 1,
    /// Closed `n`-span non-periodic clamped curve whose closing seam permits a `G0` kink.
    SharpClosed = 2,
}

impl HandleCurveSeamMode {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Open),
            1 => Some(Self::SmoothClosed),
            2 => Some(Self::SharpClosed),
            _ => None,
        }
    }

    /// True when the curve closes back onto `A_0`.
    pub fn is_closed(self) -> bool {
        !matches!(self, Self::Open)
    }
}

/// Control-net and knot plan for one chained cubic Bézier handle curve.
#[derive(Debug, Clone, PartialEq)]
pub struct HandleCurvePlan {
    /// Packed `[x, y, z]` Euclidean control points (`3 * segments + 1` points).
    pub controls: Vec<f64>,
    /// Clamped degree-3 openNURBS knot vector (`3 * segments + 3` knots).
    pub knots: Vec<f64>,
    /// Number of cubic Bézier spans (`anchors` when closed, else `anchors - 1`).
    pub segments: usize,
}

/// Errors returned by [`plan_handle_curve`] and [`plan_handle_curve_with_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleCurveError {
    /// Fewer than 4 points, odd point count, or excessive input count.
    InvalidCount,
    /// Non-finite input coordinate or overflow while reflecting a handle.
    NonFinite,
    /// Closing span in `SharpClosed` mode is degenerate (`A_0`, `A_{n-1}`, and `H_{n-1}` coincide or round to `A_0`).
    DegenerateClosingSpan,
}

fn is_finite_pt(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).dhypot(a[1] - b[1]).dhypot(a[2] - b[2])
}

/// Separate multiply and subtract (never FMA) for exact IEEE 754 parity.
fn reflect_handle(anchor: [f64; 3], outgoing: [f64; 3]) -> Result<[f64; 3], HandleCurveError> {
    let incoming = [
        2.0 * anchor[0] - outgoing[0],
        2.0 * anchor[1] - outgoing[1],
        2.0 * anchor[2] - outgoing[2],
    ];
    if !is_finite_pt(incoming) {
        return Err(HandleCurveError::NonFinite);
    }
    Ok(incoming)
}

/// Compute `(2/3) * first_anchor + (1/3) * source`, preserving equal coordinates
/// exactly and avoiding overflow, returning `None` if non-finite or rounded back
/// to `first_anchor`.
fn try_sharp_control(first_anchor: [f64; 3], source: [f64; 3]) -> Option<[f64; 3]> {
    if dist(first_anchor, source) <= DEGENERATE_TOL {
        return None;
    }
    let ctrl = std::array::from_fn(|k| {
        if first_anchor[k] == source[k] {
            first_anchor[k]
        } else {
            let diff = source[k] - first_anchor[k];
            if diff.is_finite() {
                first_anchor[k] + diff / 3.0
            } else {
                first_anchor[k] * (2.0 / 3.0) + source[k] / 3.0
            }
        }
    });
    if !is_finite_pt(ctrl) || ctrl == first_anchor {
        return None;
    }
    Some(ctrl)
}

/// OURS: regular non-singular incoming handle for the `Sharp` closing span.
fn sharp_closing_incoming_handle(
    first_anchor: [f64; 3],
    last_anchor: [f64; 3],
    last_handle: [f64; 3],
) -> Result<[f64; 3], HandleCurveError> {
    if let Some(ctrl) = try_sharp_control(first_anchor, last_handle) {
        return Ok(ctrl);
    }
    if let Some(ctrl) = try_sharp_control(first_anchor, last_anchor) {
        return Ok(ctrl);
    }
    Err(HandleCurveError::DegenerateClosingSpan)
}

/// Compute the chained cubic Bézier control net and clamped knot vector for the
/// requested [`HandleCurveSeamMode`].
///
/// `points` contains alternating `(anchor_i, handle_i)` 3-D coordinates.
/// Preserves exact IEEE 754 arithmetic (`2.0 * a1[k] - h1[k]` and
/// `boundary as f64 / segments as f64`) for `Open` and `SmoothClosed`.
pub fn plan_handle_curve_with_mode(
    points: &[[f64; 3]],
    seam_mode: HandleCurveSeamMode,
) -> Result<HandleCurvePlan, HandleCurveError> {
    if points.len() < 4 || !points.len().is_multiple_of(2) || points.len() > MAX_POINTS {
        return Err(HandleCurveError::InvalidCount);
    }
    if points.iter().flatten().any(|v| !v.is_finite()) {
        return Err(HandleCurveError::NonFinite);
    }
    let anchor_count = points.len() / 2;
    let segments = if seam_mode.is_closed() {
        anchor_count
    } else {
        anchor_count - 1
    };
    let cv_count = 3 * segments + 1;
    let mut controls = Vec::with_capacity(cv_count * 3);

    for i in 0..segments {
        let j = (i + 1) % anchor_count;
        let a0 = points[2 * i];
        let h0 = points[2 * i + 1];
        let a1 = points[2 * j];
        let h1 = points[2 * j + 1];
        let incoming = if matches!(seam_mode, HandleCurveSeamMode::SharpClosed) && i + 1 == segments
        {
            sharp_closing_incoming_handle(a1, a0, h0)?
        } else {
            reflect_handle(a1, h1)?
        };
        if i == 0 {
            controls.extend_from_slice(&a0);
        }
        controls.extend_from_slice(&h0);
        controls.extend_from_slice(&incoming);
        controls.extend_from_slice(&a1);
    }

    let knot_count = 3 * segments + 3;
    let mut knots = Vec::with_capacity(knot_count);
    knots.extend_from_slice(&[0.0; 3]);
    let seg_f = segments as f64;
    for boundary in 1..segments {
        let k = boundary as f64 / seg_f;
        knots.extend_from_slice(&[k; 3]);
    }
    knots.extend_from_slice(&[1.0; 3]);

    Ok(HandleCurvePlan {
        controls,
        knots,
        segments,
    })
}

/// Compute the chained cubic Bézier control net and clamped knot vector.
///
/// `points` contains alternating `(anchor_i, handle_i)` 3-D coordinates.
/// Preserves exact IEEE 754 arithmetic (`2.0 * a1[k] - h1[k]` and
/// `boundary as f64 / segments as f64`).
pub fn plan_handle_curve(
    points: &[[f64; 3]],
    closed: bool,
) -> Result<HandleCurvePlan, HandleCurveError> {
    let mode = if closed {
        HandleCurveSeamMode::SmoothClosed
    } else {
        HandleCurveSeamMode::Open
    };
    plan_handle_curve_with_mode(points, mode)
}

fn byte_span(addr: usize, count: usize, elem_size: usize) -> Option<(usize, usize)> {
    let bytes = count.checked_mul(elem_size)?;
    if bytes > isize::MAX as usize {
        return None;
    }
    if bytes == 0 {
        return Some((addr, 0));
    }
    let end = addr.checked_add(bytes)?;
    Some((addr, end))
}

fn state_summary(point_count: usize, persistent_close: bool) -> (u8, u8, u8) {
    let pending = !point_count.is_multiple_of(2);
    let pairs = point_count / 2;
    let prompt_kind = if pending {
        PROMPT_HANDLE_LOCATION
    } else if pairs == 0 {
        PROMPT_CURVE_POINT
    } else {
        PROMPT_NEXT_CURVE_POINT
    };
    let can_close = u8::from(!pending && pairs >= 2);
    let preview_seam = if pairs < 2 {
        SEAM_NONE
    } else if persistent_close {
        HandleCurveSeamMode::SmoothClosed as u8
    } else {
        HandleCurveSeamMode::Open as u8
    };
    (prompt_kind, can_close, preview_seam)
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn any_disjoint_overlap(spans: &[(usize, usize)]) -> bool {
    for i in 0..spans.len() {
        for j in (i + 1)..spans.len() {
            if spans_overlap(spans[i], spans[j]) {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
unsafe fn handlecurve_plan_ffi(
    points: *const f64,
    point_count: usize,
    mode: HandleCurveSeamMode,
    out_controls: *mut f64,
    control_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_control_count: *mut u64,
    out_knot_count: *mut u64,
    out_segment_count: *mut u64,
) -> i32 {
    if out_control_count.is_null()
        || out_knot_count.is_null()
        || out_segment_count.is_null()
        || !(out_control_count as usize).is_multiple_of(align_of::<u64>())
        || !(out_knot_count as usize).is_multiple_of(align_of::<u64>())
        || !(out_segment_count as usize).is_multiple_of(align_of::<u64>())
    {
        return ERR_NULL;
    }

    let Some(in_doubles) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(in_span) = byte_span(points as usize, in_doubles, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let Some(ctrl_span) = byte_span(out_controls as usize, control_capacity, size_of::<f64>())
    else {
        return ERR_NULL;
    };
    let Some(knot_span) = byte_span(out_knots as usize, knot_capacity, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let Some(occ_span) = byte_span(out_control_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };
    let Some(okc_span) = byte_span(out_knot_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };
    let Some(osc_span) = byte_span(out_segment_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };

    if !crate::raw_span_is_valid(out_controls.cast_const(), control_capacity)
        || !crate::raw_span_is_valid(out_knots.cast_const(), knot_capacity)
    {
        return ERR_NULL;
    }

    let spans = [in_span, ctrl_span, knot_span, occ_span, okc_span, osc_span];
    if any_disjoint_overlap(&spans) {
        return ERR_NULL;
    }

    if point_count < 4 || !point_count.is_multiple_of(2) || point_count > MAX_POINTS {
        return ERR_INPUT;
    }

    let Some(raw) = (unsafe { crate::checked_slice(points, in_doubles) }) else {
        return ERR_NULL;
    };

    let pts: Vec<[f64; 3]> = raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let plan = match plan_handle_curve_with_mode(&pts, mode) {
        Ok(p) => p,
        Err(HandleCurveError::InvalidCount) => return ERR_INPUT,
        Err(HandleCurveError::NonFinite) => return ERR_NONFINITE,
        Err(HandleCurveError::DegenerateClosingSpan) => return ERR_DEGENERATE_CLOSING_SPAN,
    };

    let needed_controls = plan.controls.len();
    let needed_knots = plan.knots.len();

    if control_capacity < needed_controls || knot_capacity < needed_knots {
        unsafe {
            *out_control_count = needed_controls as u64;
            *out_knot_count = needed_knots as u64;
            *out_segment_count = plan.segments as u64;
        }
        return ERR_SIZE;
    }

    if !crate::raw_span_is_valid(out_controls.cast_const(), needed_controls)
        || !crate::raw_span_is_valid(out_knots.cast_const(), needed_knots)
    {
        return ERR_NULL;
    }

    unsafe {
        std::ptr::copy_nonoverlapping(plan.controls.as_ptr(), out_controls, needed_controls);
        std::ptr::copy_nonoverlapping(plan.knots.as_ptr(), out_knots, needed_knots);
        *out_control_count = needed_controls as u64;
        *out_knot_count = needed_knots as u64;
        *out_segment_count = plan.segments as u64;
    }
    0
}

/// Plan a chained cubic Bézier C1 NURBS curve into caller-owned buffers.
///
/// `points` points to `point_count` alternating `(anchor_i, handle_i)` 3-D
/// points (`point_count * 3` `f64` values). `closed` must be `0` (open) or `1`
/// (closed).
///
/// Supports two-pass capacity querying: when `control_capacity` or
/// `knot_capacity` is smaller than required (including `0` with null output
/// pointers), `*out_control_count`, `*out_knot_count`, and `*out_segment_count`
/// receive the required lengths and `ERR_SIZE` (`-3`) is returned without
/// touching `out_controls` or `out_knots`.
///
/// Return codes:
/// - `0`: success
/// - `-1`: null, misaligned, overflowing, or overlapping pointer/span
/// - `-2`: invalid `closed` flag, `point_count < 4`, odd `point_count`, or exceeds limit
/// - `-3`: output capacity too small (sizes written to `out_*_count`)
/// - `-4`: non-finite input coordinate or handle reflection overflow
///
/// # Safety
///
/// For non-zero counts/capacities, `points` must be readable for
/// `point_count * 3` doubles, `out_controls` writable for `control_capacity`
/// doubles, `out_knots` writable for `knot_capacity` doubles, and
/// `out_control_count`, `out_knot_count`, `out_segment_count` each writable for
/// one `u64`. All non-empty buffers must be pairwise disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_handlecurve_plan_v1(
    points: *const f64,
    point_count: usize,
    closed: u8,
    out_controls: *mut f64,
    control_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_control_count: *mut u64,
    out_knot_count: *mut u64,
    out_segment_count: *mut u64,
) -> i32 {
    if closed > 1 {
        return ERR_INPUT;
    }
    let mode = if closed == 1 {
        HandleCurveSeamMode::SmoothClosed
    } else {
        HandleCurveSeamMode::Open
    };
    unsafe {
        handlecurve_plan_ffi(
            points,
            point_count,
            mode,
            out_controls,
            control_capacity,
            out_knots,
            knot_capacity,
            out_control_count,
            out_knot_count,
            out_segment_count,
        )
    }
}

/// Plan a chained cubic Bézier NURBS curve with explicit [`HandleCurveSeamMode`].
///
/// `seam_mode` must be `0` (`Open`), `1` (`SmoothClosed`), or `2` (`SharpClosed`).
/// Returns `-5` (`ERR_DEGENERATE_CLOSING_SPAN`) when a `SharpClosed` closing
/// span is degenerate (`A_0`, `A_{n-1}`, and `H_{n-1}` coincide or round to `A_0`).
///
/// # Safety
///
/// Same pointer, sizing, and disjointness requirements as
/// [`narwhal_pure_core_handlecurve_plan_v1`].
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_handlecurve_plan_v2(
    points: *const f64,
    point_count: usize,
    seam_mode: u8,
    out_controls: *mut f64,
    control_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_control_count: *mut u64,
    out_knot_count: *mut u64,
    out_segment_count: *mut u64,
) -> i32 {
    let Some(mode) = HandleCurveSeamMode::from_u8(seam_mode) else {
        return ERR_INPUT;
    };
    unsafe {
        handlecurve_plan_ffi(
            points,
            point_count,
            mode,
            out_controls,
            control_capacity,
            out_knots,
            knot_capacity,
            out_control_count,
            out_knot_count,
            out_segment_count,
        )
    }
}

/// Evaluate one `HandleCurve` interactive session step or query in Rust.
///
/// `points` contains `point_count` 3-D coordinates (`point_count * 3` doubles).
/// `out_state` must point to 6 writable `u8` bytes receiving:
/// `[prompt_kind, can_close, preview_seam, done, commit_seam, keep_point]`.
///
/// Return codes:
/// - `0`: valid step/query
/// - `-1`: null, misaligned, overflowing, or overlapping pointer/span
/// - `-2`: invalid flags, action, tolerance, or point count exceeding limit
/// - `-4`: non-finite coordinate or overflowing handle reflection
/// - `-5`: `Sharp` closing span is degenerate (session stays active)
/// - `-6`: missing handle for pending anchor (`done = 0` on `Close`/`Sharp`, `1` on `Enter`)
/// - `-7`: fewer than 2 complete pairs (`done = 0` on `Close`/`Sharp`, `1` on `Enter`)
/// - `-8`: `Undo` on empty session (`done = 0`)
///
/// # Safety
///
/// `points` must be readable for `point_count * 3` doubles when `point_count > 0`,
/// `event_point` readable for 3 doubles when `action == ACTION_PICK_POINT`, and
/// `out_state` writable for 6 bytes. All non-empty buffers must be pairwise disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_handlecurve_state_v1(
    points: *const f64,
    point_count: usize,
    auto_close: u8,
    persistent_close: u8,
    auto_close_tol: f64,
    action: u8,
    event_point: *const f64,
    out_state: *mut u8,
) -> i32 {
    let Some(in_doubles) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(in_span) = byte_span(points as usize, in_doubles, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let ev_doubles = if action == ACTION_PICK_POINT { 3 } else { 0 };
    let Some(ev_span) = byte_span(event_point as usize, ev_doubles, size_of::<f64>()) else {
        return ERR_NULL;
    };
    if out_state.is_null() {
        return ERR_NULL;
    }
    let Some(out_span) = byte_span(out_state as usize, 6, size_of::<u8>()) else {
        return ERR_NULL;
    };
    if any_disjoint_overlap(&[in_span, ev_span, out_span]) {
        return ERR_NULL;
    }

    if auto_close > 1
        || persistent_close > 1
        || action > ACTION_UNDO
        || point_count > MAX_POINTS
        || !auto_close_tol.is_finite()
        || auto_close_tol <= 0.0
    {
        return ERR_INPUT;
    }

    let Some(raw) = (unsafe { crate::checked_slice(points, in_doubles) }) else {
        return ERR_NULL;
    };
    let ev_raw = if action == ACTION_PICK_POINT {
        let Some(slice) = (unsafe { crate::checked_slice(event_point, 3) }) else {
            return ERR_NULL;
        };
        Some([slice[0], slice[1], slice[2]])
    } else {
        None
    };
    if !crate::raw_span_is_valid(out_state.cast_const(), 6) {
        return ERR_NULL;
    }

    let pts: Vec<[f64; 3]> = raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    if pts.iter().any(|&p| !is_finite_pt(p)) {
        return ERR_NONFINITE;
    }

    let persistent = persistent_close == 1;
    let auto = auto_close == 1;
    let (pk, cc, ps) = state_summary(point_count, persistent);
    let pending = !point_count.is_multiple_of(2);
    let pairs = point_count / 2;

    let write_out = |state: [u8; 6]| unsafe {
        std::ptr::copy_nonoverlapping(state.as_ptr(), out_state, 6);
    };

    match action {
        ACTION_QUERY => {
            write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
            0
        }
        ACTION_PICK_POINT => {
            let pt = ev_raw.unwrap_or([0.0, 0.0, 0.0]);
            if !is_finite_pt(pt) {
                write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                return ERR_NONFINITE;
            }
            if pending {
                if pairs >= MAX_ANCHOR_PAIRS {
                    return ERR_INPUT;
                }
                let anchor = pts[point_count - 1];
                if (pairs > 0 || persistent) && reflect_handle(anchor, pt).is_err() {
                    write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                    return ERR_NONFINITE;
                }
                let (pk2, cc2, ps2) = state_summary(point_count + 1, persistent);
                write_out([pk2, cc2, ps2, 0, SEAM_NONE, 1]);
                0
            } else {
                if auto && pairs >= 2 && dist(pt, pts[0]) <= auto_close_tol {
                    match plan_handle_curve_with_mode(&pts, HandleCurveSeamMode::SmoothClosed) {
                        Ok(_) => {
                            write_out([pk, cc, ps, 1, HandleCurveSeamMode::SmoothClosed as u8, 0]);
                            return 0;
                        }
                        Err(HandleCurveError::NonFinite) => {
                            write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                            return ERR_NONFINITE;
                        }
                        Err(
                            HandleCurveError::InvalidCount
                            | HandleCurveError::DegenerateClosingSpan,
                        ) => return ERR_INPUT,
                    }
                }
                if pairs >= MAX_ANCHOR_PAIRS {
                    return ERR_INPUT;
                }
                let (pk2, cc2, ps2) = state_summary(point_count + 1, persistent);
                write_out([pk2, cc2, ps2, 0, SEAM_NONE, 1]);
                0
            }
        }
        ACTION_TOGGLE_PERSISTENT_CLOSE => {
            if persistent && pairs >= 1 && reflect_handle(pts[0], pts[1]).is_err() {
                let (pk0, cc0, ps0) = state_summary(point_count, false);
                write_out([pk0, cc0, ps0, 0, SEAM_NONE, 0]);
                return ERR_NONFINITE;
            }
            write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
            0
        }
        ACTION_CLOSE | ACTION_SHARP => {
            if pending {
                write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                return ERR_MISSING_HANDLE;
            }
            if pairs < 2 {
                write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                return ERR_TOO_FEW_PAIRS;
            }
            let mode = if action == ACTION_SHARP {
                HandleCurveSeamMode::SharpClosed
            } else {
                HandleCurveSeamMode::SmoothClosed
            };
            match plan_handle_curve_with_mode(&pts, mode) {
                Ok(_) => {
                    write_out([pk, cc, ps, 1, mode as u8, 0]);
                    0
                }
                Err(HandleCurveError::NonFinite) => {
                    write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                    ERR_NONFINITE
                }
                Err(HandleCurveError::DegenerateClosingSpan) => {
                    write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                    ERR_DEGENERATE_CLOSING_SPAN
                }
                Err(HandleCurveError::InvalidCount) => ERR_INPUT,
            }
        }
        ACTION_ENTER => {
            if pending {
                write_out([pk, cc, ps, 1, SEAM_NONE, 0]);
                return ERR_MISSING_HANDLE;
            }
            if pairs < 2 {
                write_out([pk, cc, ps, 1, SEAM_NONE, 0]);
                return ERR_TOO_FEW_PAIRS;
            }
            let mode = if persistent {
                HandleCurveSeamMode::SmoothClosed
            } else {
                HandleCurveSeamMode::Open
            };
            match plan_handle_curve_with_mode(&pts, mode) {
                Ok(_) => {
                    write_out([pk, cc, ps, 1, mode as u8, 0]);
                    0
                }
                Err(HandleCurveError::NonFinite) => {
                    write_out([pk, cc, ps, 1, SEAM_NONE, 0]);
                    ERR_NONFINITE
                }
                Err(HandleCurveError::InvalidCount | HandleCurveError::DegenerateClosingSpan) => {
                    ERR_INPUT
                }
            }
        }
        ACTION_UNDO => {
            if point_count == 0 {
                write_out([pk, cc, ps, 0, SEAM_NONE, 0]);
                return ERR_NOTHING_TO_UNDO;
            }
            let (pk2, cc2, ps2) = state_summary(point_count - 1, persistent);
            write_out([pk2, cc2, ps2, 0, SEAM_NONE, 0]);
            0
        }
        _ => ERR_INPUT,
    }
}

/// Sample the live preview cubic Bézier polyline for `HandleCurve`.
///
/// Honors `PersistentClose` (closing smoothly once 2 complete pairs exist,
/// including mid-pair `"Handle location:"` cursor previews when `point_count >= 5`).
/// Writes `needed_doubles` (`3 * point_count_out`, or `0` when no spans exist yet)
/// into `*out_point_count` and supports two-pass capacity querying (`ERR_SIZE = -3`).
///
/// # Safety
///
/// For non-zero counts/capacities, `points` must be readable for `point_count * 3`
/// doubles, `cursor` readable for 3 doubles when `has_cursor != 0`, `out_points`
/// writable for `point_capacity` doubles, and `out_point_count` writable for one `u64`.
/// All non-empty buffers must be pairwise disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_handlecurve_preview_v1(
    points: *const f64,
    point_count: usize,
    has_cursor: u8,
    cursor: *const f64,
    persistent_close: u8,
    samples_per_span: usize,
    out_points: *mut f64,
    point_capacity: usize,
    out_point_count: *mut u64,
) -> i32 {
    if out_point_count.is_null() || !(out_point_count as usize).is_multiple_of(align_of::<u64>()) {
        return ERR_NULL;
    }
    let Some(in_doubles) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(in_span) = byte_span(points as usize, in_doubles, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let cur_doubles = if has_cursor == 1 { 3 } else { 0 };
    let Some(cur_span) = byte_span(cursor as usize, cur_doubles, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let Some(out_span) = byte_span(out_points as usize, point_capacity, size_of::<f64>()) else {
        return ERR_NULL;
    };
    let Some(opc_span) = byte_span(out_point_count as usize, 1, size_of::<u64>()) else {
        return ERR_NULL;
    };
    if !crate::raw_span_is_valid(out_points.cast_const(), point_capacity) {
        return ERR_NULL;
    }
    if any_disjoint_overlap(&[in_span, cur_span, out_span, opc_span]) {
        return ERR_NULL;
    }

    if has_cursor > 1
        || persistent_close > 1
        || samples_per_span == 0
        || samples_per_span > MAX_PREVIEW_SAMPLES_PER_SPAN
        || point_count > MAX_POINTS
    {
        return ERR_INPUT;
    }

    let Some(raw) = (unsafe { crate::checked_slice(points, in_doubles) }) else {
        return ERR_NULL;
    };
    let cur_pt = if has_cursor == 1 {
        let Some(slice) = (unsafe { crate::checked_slice(cursor, 3) }) else {
            return ERR_NULL;
        };
        Some([slice[0], slice[1], slice[2]])
    } else {
        None
    };

    let mut effective: Vec<[f64; 3]> = raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    if effective.iter().any(|&p| !is_finite_pt(p)) {
        return ERR_NONFINITE;
    }
    if let Some(c) = cur_pt {
        if !is_finite_pt(c) {
            return ERR_NONFINITE;
        }
    }

    let pending = !point_count.is_multiple_of(2);
    let mode = if pending {
        if let Some(c) = cur_pt {
            if point_count < 3 {
                unsafe {
                    *out_point_count = 0;
                }
                return 0;
            }
            effective.push(c);
            if persistent_close == 1 && point_count >= 5 {
                HandleCurveSeamMode::SmoothClosed
            } else {
                HandleCurveSeamMode::Open
            }
        } else {
            if point_count < 5 {
                unsafe {
                    *out_point_count = 0;
                }
                return 0;
            }
            effective.pop();
            if persistent_close == 1 {
                HandleCurveSeamMode::SmoothClosed
            } else {
                HandleCurveSeamMode::Open
            }
        }
    } else {
        if point_count < 4 {
            unsafe {
                *out_point_count = 0;
            }
            return 0;
        }
        if persistent_close == 1 {
            HandleCurveSeamMode::SmoothClosed
        } else {
            HandleCurveSeamMode::Open
        }
    };

    let plan = match plan_handle_curve_with_mode(&effective, mode) {
        Ok(p) => p,
        Err(HandleCurveError::InvalidCount) => return ERR_INPUT,
        Err(HandleCurveError::NonFinite) => return ERR_NONFINITE,
        Err(HandleCurveError::DegenerateClosingSpan) => return ERR_DEGENERATE_CLOSING_SPAN,
    };

    let total_points = samples_per_span * plan.segments + 1;
    let needed_doubles = total_points * 3;
    if point_capacity < needed_doubles {
        unsafe {
            *out_point_count = needed_doubles as u64;
        }
        return ERR_SIZE;
    }

    if !crate::raw_span_is_valid(out_points.cast_const(), needed_doubles) {
        return ERR_NULL;
    }

    let cvs = &plan.controls;
    let mut out_idx = 0usize;
    for seg in 0..plan.segments {
        let base = seg * 9;
        let b0 = [cvs[base], cvs[base + 1], cvs[base + 2]];
        let b1 = [cvs[base + 3], cvs[base + 4], cvs[base + 5]];
        let b2 = [cvs[base + 6], cvs[base + 7], cvs[base + 8]];
        let b3 = [cvs[base + 9], cvs[base + 10], cvs[base + 11]];
        let start_sample = usize::from(seg > 0);
        for sample in start_sample..=samples_per_span {
            let t = sample as f64 / samples_per_span as f64;
            let s = 1.0 - t;
            let w0 = s * s * s;
            let w1 = 3.0 * s * s * t;
            let w2 = 3.0 * s * t * t;
            let w3 = t * t * t;
            for k in 0..3 {
                unsafe {
                    out_points
                        .add(out_idx + k)
                        .write(w0 * b0[k] + w1 * b1[k] + w2 * b2[k] + w3 * b3[k]);
                }
            }
            out_idx += 3;
        }
    }
    unsafe {
        *out_point_count = needed_doubles as u64;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent cubic Bernstein evaluation on segment `seg` at local `u in [0, 1]`.
    fn eval_bezier_point(c: &[[f64; 3]; 4], u: f64) -> [f64; 3] {
        let s = 1.0 - u;
        let b0 = s * s * s;
        let b1 = 3.0 * s * s * u;
        let b2 = 3.0 * s * u * u;
        let b3 = u * u * u;
        std::array::from_fn(|k| b0 * c[0][k] + b1 * c[1][k] + b2 * c[2][k] + b3 * c[3][k])
    }

    /// Independent cubic Bernstein derivative w.r.t. global `t` (`du/dt = segments`).
    fn eval_bezier_deriv(c: &[[f64; 3]; 4], u: f64, segments: usize) -> [f64; 3] {
        let s = 1.0 - u;
        let scale = 3.0 * segments as f64;
        let d0 = s * s;
        let d1 = 2.0 * s * u;
        let d2 = u * u;
        std::array::from_fn(|k| {
            scale * (d0 * (c[1][k] - c[0][k]) + d1 * (c[2][k] - c[1][k]) + d2 * (c[3][k] - c[2][k]))
        })
    }

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        let dz = a[2] - b[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    #[test]
    fn open_single_segment_exact_net_and_knots() {
        let pts = [[0., 0., 0.], [1., 0., 0.], [3., 2., 0.], [4., 2., 0.]];
        let plan = plan_handle_curve(&pts, false).unwrap();
        assert_eq!(plan.segments, 1);
        assert_eq!(plan.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        // incoming at a1=(3,2,0) with h1=(4,2,0) -> (2*3-4, 2*2-2, 0) = (2, 2, 0)
        assert_eq!(
            plan.controls,
            vec![0., 0., 0., 1., 0., 0., 2., 2., 0., 3., 2., 0.]
        );
    }

    #[test]
    fn open_three_anchor_c1_join_and_linear_reproduction() {
        // Matches spike/test_handlecurve.py main fixture.
        let pts = [
            [0., 0., 0.],
            [1., 0., 0.],
            [3., 2., 0.],
            [4., 2., 0.],
            [6., 0., 0.],
            [7., 0., 0.],
        ];
        let plan = plan_handle_curve(&pts, false).unwrap();
        assert_eq!(plan.segments, 2);
        assert_eq!(
            plan.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );
        assert_eq!(
            plan.controls,
            vec![
                0., 0., 0., 1., 0., 0., 2., 2., 0., 3., 2., 0., 4., 2., 0., 5., 0., 0., 6., 0., 0.,
            ]
        );
        assert_eq!(plan.controls.len(), 7 * 3);
        let cvs: Vec<[f64; 3]> = plan
            .controls
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        let seg0 = [cvs[0], cvs[1], cvs[2], cvs[3]];
        let seg1 = [cvs[3], cvs[4], cvs[5], cvs[6]];
        assert_eq!(eval_bezier_point(&seg0, 0.0), [0., 0., 0.]);
        assert_eq!(eval_bezier_point(&seg0, 1.0), [3., 2., 0.]);
        assert_eq!(eval_bezier_point(&seg1, 0.0), [3., 2., 0.]);
        assert_eq!(eval_bezier_point(&seg1, 1.0), [6., 0., 0.]);
        assert_eq!(
            eval_bezier_deriv(&seg0, 1.0, 2),
            eval_bezier_deriv(&seg1, 0.0, 2)
        );

        // Collinear uniform handles reproduce linear parameterization x(t) = 3 * t.
        let linear = [
            [0., 0., 0.],
            [1.0 / 3.0, 0., 0.],
            [1., 0., 0.],
            [4.0 / 3.0, 0., 0.],
            [2., 0., 0.],
            [7.0 / 3.0, 0., 0.],
            [3., 0., 0.],
            [10.0 / 3.0, 0., 0.],
        ];
        let lin_plan = plan_handle_curve(&linear, false).unwrap();
        assert_eq!(lin_plan.segments, 3);
        assert_eq!(
            lin_plan.knots,
            vec![
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                1.0,
                1.0,
                1.0,
            ]
        );
        let lcvs: Vec<[f64; 3]> = lin_plan
            .controls
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        for s in 0..3 {
            let seg = [
                lcvs[3 * s],
                lcvs[3 * s + 1],
                lcvs[3 * s + 2],
                lcvs[3 * s + 3],
            ];
            for step in 0..=4 {
                let u = step as f64 / 4.0;
                let p = eval_bezier_point(&seg, u);
                assert!(dist(p, [s as f64 + u, 0.0, 0.0]) < 1e-14);
            }
        }
    }

    #[test]
    fn closed_three_anchor_3d_is_c1_across_all_joins_and_seam() {
        let pts = [
            [0.0, 0.0, 0.5],
            [1.2, -0.4, 0.9],
            [3.1, 2.5, -1.2],
            [4.0, 2.1, -0.5],
            [5.8, -1.0, 2.3],
            [4.9, -2.0, 1.7],
        ];
        let plan = plan_handle_curve(&pts, true).unwrap();
        assert_eq!(plan.segments, 3);
        assert_eq!(plan.controls.len(), 10 * 3);
        assert_eq!(
            plan.knots,
            vec![
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                2.0 / 3.0,
                1.0,
                1.0,
                1.0,
            ]
        );
        let cvs: Vec<[f64; 3]> = plan
            .controls
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        assert_eq!(cvs[0], cvs[9]);
        for s in 0..3 {
            let next = (s + 1) % 3;
            let seg_a = [cvs[3 * s], cvs[3 * s + 1], cvs[3 * s + 2], cvs[3 * s + 3]];
            let seg_b = [
                cvs[3 * next],
                cvs[3 * next + 1],
                cvs[3 * next + 2],
                cvs[3 * next + 3],
            ];
            let da = eval_bezier_deriv(&seg_a, 1.0, 3);
            let db = eval_bezier_deriv(&seg_b, 0.0, 3);
            assert!(dist(da, db) < 1e-12, "seam/join {s}: {da:?} vs {db:?}");
        }
    }

    #[test]
    fn degenerate_zero_handles_and_two_anchor_closed() {
        let pts = [[0., 0., 0.], [0., 0., 0.], [2., 0., 0.], [2., 0., 0.]];
        let open = plan_handle_curve(&pts, false).unwrap();
        assert_eq!(open.segments, 1);
        assert_eq!(
            open.controls,
            vec![0., 0., 0., 0., 0., 0., 2., 0., 0., 2., 0., 0.]
        );
        let closed = plan_handle_curve(&pts, true).unwrap();
        assert_eq!(closed.segments, 2);
        assert_eq!(closed.controls.len(), 7 * 3);
        assert_eq!(
            closed.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn invalid_counts_and_nonfinite_inputs_are_refused() {
        assert_eq!(
            plan_handle_curve(&[], false),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(&[[0., 0., 0.]; 2], false),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(&[[0., 0., 0.]; 3], false),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(&[[0., 0., 0.]; 5], true),
            Err(HandleCurveError::InvalidCount)
        );
        assert_eq!(
            plan_handle_curve(
                &[[0., 0., 0.], [f64::NAN, 0., 0.], [1., 0., 0.], [2., 0., 0.]],
                false,
            ),
            Err(HandleCurveError::NonFinite)
        );
        assert_eq!(
            plan_handle_curve(
                &[
                    [0., 0., 0.],
                    [1., 0., 0.],
                    [1., f64::INFINITY, 0.],
                    [2., 0., 0.]
                ],
                false,
            ),
            Err(HandleCurveError::NonFinite)
        );
        // 2.0 * f64::MAX - 0.0 overflows to +inf
        assert_eq!(
            plan_handle_curve(
                &[[0., 0., 0.], [1., 0., 0.], [f64::MAX, 0., 0.], [0., 0., 0.]],
                false,
            ),
            Err(HandleCurveError::NonFinite)
        );
    }

    #[test]
    fn ffi_two_pass_and_safety_contracts() {
        let pts = [
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0, 4.0, 2.0, 0.0, 6.0, 0.0, 0.0, 7.0, 0.0,
            0.0,
        ];
        let mut ctrl_n = 777u64;
        let mut knot_n = 888u64;
        let mut seg_n = 999u64;

        // Pass 1: size query with null output buffers.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_plan_v1(
                pts.as_ptr(),
                6,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut ctrl_n,
                &mut knot_n,
                &mut seg_n,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!((ctrl_n, knot_n, seg_n), (30, 12, 3));

        // Short buffers write sizes without mutating output arrays.
        let mut ctrls = [-7.0; 30];
        let mut knots = [-8.0; 12];
        let rc = unsafe {
            narwhal_pure_core_handlecurve_plan_v1(
                pts.as_ptr(),
                6,
                1,
                ctrls.as_mut_ptr(),
                29,
                knots.as_mut_ptr(),
                12,
                &mut ctrl_n,
                &mut knot_n,
                &mut seg_n,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert!(ctrls.iter().all(|&v| v == -7.0));
        assert!(knots.iter().all(|&v| v == -8.0));

        // Pass 2: exact fit succeeds.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_plan_v1(
                pts.as_ptr(),
                6,
                1,
                ctrls.as_mut_ptr(),
                ctrls.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut ctrl_n,
                &mut knot_n,
                &mut seg_n,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((ctrl_n, knot_n, seg_n), (30, 12, 3));
        assert_eq!(&ctrls[..3], &[0.0, 0.0, 0.0]);
        assert_eq!(&ctrls[27..30], &[0.0, 0.0, 0.0]);

        // Refusals: null output count, unaligned, invalid closed, bad count, overlap, nonfinite.
        let mut sentinel_c = [-1.0; 30];
        let mut sentinel_k = [-2.0; 12];
        let mut sc = 55u64;
        let mut sk = 66u64;
        let mut ss = 77u64;

        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    std::ptr::null_mut(),
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    std::ptr::null(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        let unaligned_u64 = unsafe { (&raw mut sc).cast::<u8>().add(1) }.cast::<u64>();
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    unaligned_u64,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    2,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    5,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    usize::MAX,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
        // Overlapping out_controls and out_knots.
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_c.as_mut_ptr().add(2),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        // Overlapping input and output.
        let mut aliased = pts;
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    aliased.as_ptr(),
                    6,
                    0,
                    aliased.as_mut_ptr(),
                    18,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NULL
        );
        let mut bad_pts = pts;
        bad_pts[1] = f64::NAN;
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v1(
                    bad_pts.as_ptr(),
                    6,
                    0,
                    sentinel_c.as_mut_ptr(),
                    30,
                    sentinel_k.as_mut_ptr(),
                    12,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_NONFINITE
        );
        assert!(sentinel_c.iter().all(|&v| v == -1.0));
        assert!(sentinel_k.iter().all(|&v| v == -2.0));
        assert_eq!((sc, sk, ss), (55, 66, 77));
    }

    #[test]
    fn sharp_closed_plan_v2_and_degenerate_fallbacks() {
        // Two-anchor teardrop: A0=(0,0,0), H0=(1,2,0), A1=(4,0,0), H1=(4,-2,0)
        let teardrop = [
            [0.0, 0.0, 0.0],
            [1.0, 2.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, -2.0, 0.0],
        ];
        let plan =
            plan_handle_curve_with_mode(&teardrop, HandleCurveSeamMode::SharpClosed).unwrap();
        assert_eq!(plan.segments, 2);
        assert_eq!(plan.controls.len(), 7 * 3);
        // C5 = (2/3)*A0 + (1/3)*H1 = (4/3, -2/3, 0)
        let c5 = [plan.controls[15], plan.controls[16], plan.controls[17]];
        assert!(dist(c5, [4.0 / 3.0, -2.0 / 3.0, 0.0]) < 1e-12);
        assert_eq!(&plan.controls[18..21], &[0.0, 0.0, 0.0]);
        assert_eq!(&plan.controls[0..3], &[0.0, 0.0, 0.0]);
        assert_eq!(
            plan.knots,
            vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0]
        );

        // Degenerate H_{n-1} coinciding with A0 falls back to A_{n-1}.
        let deg_h = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [3.0, 3.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let fb = plan_handle_curve_with_mode(&deg_h, HandleCurveSeamMode::SharpClosed).unwrap();
        assert!(
            dist(
                [fb.controls[15], fb.controls[16], fb.controls[17]],
                [1.0, 1.0, 0.0]
            ) < 1e-12
        );

        // Double-degenerate closing span is refused explicitly via Rust and FFI v2.
        let both_deg = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut sc = 0u64;
        let mut sk = 0u64;
        let mut ss = 0u64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v2(
                    both_deg.as_ptr(),
                    4,
                    HandleCurveSeamMode::SharpClosed as u8,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_DEGENERATE_CLOSING_SPAN
        );
        // Invalid seam_mode is rejected.
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_plan_v2(
                    both_deg.as_ptr(),
                    4,
                    3,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut sc,
                    &mut sk,
                    &mut ss,
                )
            },
            ERR_INPUT
        );
    }

    #[test]
    fn state_v1_persistent_close_sharp_autoclose_undo_and_enter() {
        let mut out = [0u8; 6];

        // Empty query -> Curve point, cannot close.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_state_v1(
                std::ptr::null(),
                0,
                0,
                0,
                DEFAULT_AUTO_CLOSE_TOL,
                ACTION_QUERY,
                std::ptr::null(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(out, [PROMPT_CURVE_POINT, 0, SEAM_NONE, 0, SEAM_NONE, 0]);

        // Early Sharp/Close on empty or pending anchor refuse non-terminatingly (done = 0).
        for action in [ACTION_CLOSE, ACTION_SHARP] {
            let rc = unsafe {
                narwhal_pure_core_handlecurve_state_v1(
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    DEFAULT_AUTO_CLOSE_TOL,
                    action,
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            };
            assert_eq!(rc, ERR_TOO_FEW_PAIRS);
            assert_eq!(out[3], 0);
        }

        // 1 pair + pending A1: Sharp/Close return ERR_MISSING_HANDLE with done = 0.
        let three_pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0];
        let rc = unsafe {
            narwhal_pure_core_handlecurve_state_v1(
                three_pts.as_ptr(),
                3,
                0,
                1,
                DEFAULT_AUTO_CLOSE_TOL,
                ACTION_SHARP,
                std::ptr::null(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_MISSING_HANDLE);
        assert_eq!(out[0], PROMPT_HANDLE_LOCATION);
        assert_eq!(out[1], 0);
        assert_eq!(out[2], SEAM_NONE);
        assert_eq!(out[3], 0);

        // Enter on pending anchor returns ERR_MISSING_HANDLE with done = 1.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_state_v1(
                three_pts.as_ptr(),
                3,
                0,
                1,
                DEFAULT_AUTO_CLOSE_TOL,
                ACTION_ENTER,
                std::ptr::null(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_MISSING_HANDLE);
        assert_eq!(out[3], 1);

        // Enter on 1 complete pair returns ERR_TOO_FEW_PAIRS with done = 1.
        let rc = unsafe {
            narwhal_pure_core_handlecurve_state_v1(
                three_pts.as_ptr(),
                2,
                0,
                1,
                DEFAULT_AUTO_CLOSE_TOL,
                ACTION_ENTER,
                std::ptr::null(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_TOO_FEW_PAIRS);
        assert_eq!(out[3], 1);

        // Completing pair 2 with PersistentClose=1 switches preview to SmoothClosed and can_close=1.
        let h1 = [4.0, 2.0, 0.0];
        let rc = unsafe {
            narwhal_pure_core_handlecurve_state_v1(
                three_pts.as_ptr(),
                3,
                0,
                1,
                DEFAULT_AUTO_CLOSE_TOL,
                ACTION_PICK_POINT,
                h1.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(
            out,
            [
                PROMPT_NEXT_CURVE_POINT,
                1,
                HandleCurveSeamMode::SmoothClosed as u8,
                0,
                SEAM_NONE,
                1
            ]
        );

        // 2 complete pairs: Enter commits SmoothClosed when persistent_close=1, Open when 0.
        let four_pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0, 4.0, 2.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_state_v1(
                    four_pts.as_ptr(),
                    4,
                    0,
                    1,
                    DEFAULT_AUTO_CLOSE_TOL,
                    ACTION_ENTER,
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            },
            0
        );
        assert_eq!(out[3], 1);
        assert_eq!(out[4], HandleCurveSeamMode::SmoothClosed as u8);

        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_state_v1(
                    four_pts.as_ptr(),
                    4,
                    0,
                    0,
                    DEFAULT_AUTO_CLOSE_TOL,
                    ACTION_ENTER,
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            },
            0
        );
        assert_eq!(out[3], 1);
        assert_eq!(out[4], HandleCurveSeamMode::Open as u8);

        // Sharp commits SharpClosed even with persistent_close=1.
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_state_v1(
                    four_pts.as_ptr(),
                    4,
                    0,
                    1,
                    DEFAULT_AUTO_CLOSE_TOL,
                    ACTION_SHARP,
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            },
            0
        );
        assert_eq!(out[3], 1);
        assert_eq!(out[4], HandleCurveSeamMode::SharpClosed as u8);

        // AutoClose fires on anchor near A0 even when PersistentClose=1, without keeping pick.
        let near_a0 = [0.005, 0.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_state_v1(
                    four_pts.as_ptr(),
                    4,
                    1,
                    1,
                    DEFAULT_AUTO_CLOSE_TOL,
                    ACTION_PICK_POINT,
                    near_a0.as_ptr(),
                    out.as_mut_ptr(),
                )
            },
            0
        );
        assert_eq!(out[3], 1);
        assert_eq!(out[4], HandleCurveSeamMode::SmoothClosed as u8);
        assert_eq!(out[5], 0);

        // Enabling PersistentClose with overflowing first-handle reflection refuses cleanly.
        let bad_first = [1e308, 0.0, 0.0, -1e308, 0.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_state_v1(
                    bad_first.as_ptr(),
                    2,
                    0,
                    1,
                    DEFAULT_AUTO_CLOSE_TOL,
                    ACTION_TOGGLE_PERSISTENT_CLOSE,
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            },
            ERR_NONFINITE
        );
        assert_eq!(out[2], SEAM_NONE);
        assert_eq!(out[3], 0);
    }

    #[test]
    fn preview_v1_covers_open_persistent_close_and_mid_pair_cursor() {
        let mut count = 0u64;
        // 2 complete pairs, PersistentClose=0 -> 1 open span -> 17 points = 51 doubles.
        let four_pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0, 4.0, 2.0, 0.0];
        let rc = unsafe {
            narwhal_pure_core_handlecurve_preview_v1(
                four_pts.as_ptr(),
                4,
                0,
                std::ptr::null(),
                0,
                16,
                std::ptr::null_mut(),
                0,
                &mut count,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(count, 17 * 3);

        let mut buf = vec![0.0; count as usize];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_preview_v1(
                    four_pts.as_ptr(),
                    4,
                    0,
                    std::ptr::null(),
                    0,
                    16,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut count,
                )
            },
            0
        );
        assert_eq!(&buf[..3], &[0.0, 0.0, 0.0]);
        assert_eq!(&buf[48..51], &[3.0, 2.0, 0.0]);

        // Same 2 pairs with PersistentClose=1 -> 2 SmoothClosed spans -> 33 points, ends at A0.
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_preview_v1(
                    four_pts.as_ptr(),
                    4,
                    0,
                    std::ptr::null(),
                    1,
                    16,
                    std::ptr::null_mut(),
                    0,
                    &mut count,
                )
            },
            ERR_SIZE
        );
        assert_eq!(count, 33 * 3);
        let mut closed_buf = vec![0.0; count as usize];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_preview_v1(
                    four_pts.as_ptr(),
                    4,
                    0,
                    std::ptr::null(),
                    1,
                    16,
                    closed_buf.as_mut_ptr(),
                    closed_buf.len(),
                    &mut count,
                )
            },
            0
        );
        assert_eq!(&closed_buf[..3], &[0.0, 0.0, 0.0]);
        assert_eq!(&closed_buf[96..99], &[0.0, 0.0, 0.0]);

        // Mid-pair Handle location at pair 2 (len=3, pending A1) with PersistentClose=1 stays Open (17 pts).
        let three_pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0];
        let cursor = [4.0, 2.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_preview_v1(
                    three_pts.as_ptr(),
                    3,
                    1,
                    cursor.as_ptr(),
                    1,
                    16,
                    std::ptr::null_mut(),
                    0,
                    &mut count,
                )
            },
            ERR_SIZE
        );
        assert_eq!(count, 17 * 3);

        // Mid-pair Handle location at pair 3 (len=5, pending A2) with PersistentClose=1 previews 3-span SmoothClosed (49 pts).
        let five_pts = [
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 2.0, 0.0, 4.0, 2.0, 0.0, 6.0, 0.0, 0.0,
        ];
        let cursor2 = [7.0, 0.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_handlecurve_preview_v1(
                    five_pts.as_ptr(),
                    5,
                    1,
                    cursor2.as_ptr(),
                    1,
                    16,
                    std::ptr::null_mut(),
                    0,
                    &mut count,
                )
            },
            ERR_SIZE
        );
        assert_eq!(count, 49 * 3);
    }
}
