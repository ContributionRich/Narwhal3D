//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure `Extend` curve-end geometry planning (Line and same-radius Arc extensions)
//! and C ABI exports.
//!
//! Python owns SDK curve reads (`rhino3dm` polyline/arc inspection, end-segment
//! lookup, endpoint/tangent evaluation) and exact SDK curve construction /
//! `PolyCurve` joining; Rust owns style and end normalization, `Natural` style
//! dispatch, polyline and tangent-line endpoint computation, same-radius arc
//! widening and continuation (including the full-turn guard), Merge-versus-joined
//! planning, and endpoint orientation verification.
//!
//! Preserves every documented refusal: `Smooth` and `Natural`-resolving-to-`Smooth`
//! are not implemented and are refused explicitly; `Arc` on a non-arc end, closed
//! curves, non-positive lengths, unknown ends/styles, zero-length end segments or
//! tangents, non-positive radii, and arc extensions reaching or exceeding a full
//! turn (`2 * pi`) are refused.

use crate::{checked_slice, raw_span_is_valid};
use std::f64::consts::TAU;
use std::mem::size_of;
use std::ptr;

pub const EXTEND_ABI_VERSION: u32 = 1;

pub const EXTEND_END_START: u32 = 0;
pub const EXTEND_END_END: u32 = 1;

pub const EXTEND_STYLE_NATURAL: u32 = 0;
pub const EXTEND_STYLE_LINE: u32 = 1;
pub const EXTEND_STYLE_ARC: u32 = 2;
pub const EXTEND_STYLE_SMOOTH: u32 = 3;

pub const EXTEND_JOIN_MODE_MERGE: u32 = 0;
pub const EXTEND_JOIN_MODE_YES: u32 = 1;
pub const EXTEND_JOIN_MODE_NO: u32 = 2;

pub const EXTEND_SEG_OTHER: u32 = 0;
pub const EXTEND_SEG_POLYLINE: u32 = 1;
pub const EXTEND_SEG_ARC: u32 = 2;

pub const EXTEND_ACTION_MERGE_LINE: u32 = 1;
pub const EXTEND_ACTION_MERGE_POLYLINE: u32 = 2;
pub const EXTEND_ACTION_JOIN_LINE: u32 = 3;
pub const EXTEND_ACTION_MERGE_ARC: u32 = 4;
pub const EXTEND_ACTION_JOIN_ARC: u32 = 5;
pub const EXTEND_ACTION_EXT_LINE: u32 = 6;
pub const EXTEND_ACTION_EXT_ARC: u32 = 7;

pub const EXTEND_JOIN_NONE: u32 = 0;
pub const EXTEND_JOIN_CURVE_THEN_EXT: u32 = 1;
pub const EXTEND_JOIN_EXT_THEN_CURVE: u32 = 2;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_UNKNOWN_END: i32 = -2;
pub const ERR_UNKNOWN_STYLE: i32 = -3;
pub const ERR_NON_POSITIVE_LENGTH: i32 = -4;
pub const ERR_CLOSED_CURVE: i32 = -5;
pub const ERR_SMOOTH_UNIMPLEMENTED: i32 = -6;
pub const ERR_ARC_NON_ARC_END: i32 = -7;
pub const ERR_ZERO_LENGTH_END_SEG: i32 = -8;
pub const ERR_ZERO_TANGENT: i32 = -9;
pub const ERR_NON_POSITIVE_RADIUS: i32 = -10;
pub const ERR_ARC_FULL_TURN: i32 = -11;
pub const ERR_ORIENT_MISMATCH: i32 = -12;
pub const ERR_INVALID_TOLERANCE: i32 = -13;
pub const ERR_UNKNOWN_JOIN: i32 = -14;

/// Maximum allowed total arc angle (a full turn is a circle or self-overlap).
/// OURS: The reference CAD application's help does not specify clamping behavior
/// at or past a full turn, so total angle >= 2*pi is refused rather than clamped.
pub const MAX_ARC_SPAN: f64 = TAU;

const UNIT_ZERO_TOL: f64 = 1e-300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendEnd {
    Start,
    End,
}

impl ExtendEnd {
    pub fn from_code(code: u32) -> Result<Self, ExtendError> {
        match code {
            EXTEND_END_START => Ok(Self::Start),
            EXTEND_END_END => Ok(Self::End),
            _ => Err(ExtendError::UnknownEnd),
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Start => EXTEND_END_START,
            Self::End => EXTEND_END_END,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendStyle {
    Natural,
    Line,
    Arc,
    Smooth,
}

impl ExtendStyle {
    pub fn from_code(code: u32) -> Result<Self, ExtendError> {
        match code {
            EXTEND_STYLE_NATURAL => Ok(Self::Natural),
            EXTEND_STYLE_LINE => Ok(Self::Line),
            EXTEND_STYLE_ARC => Ok(Self::Arc),
            EXTEND_STYLE_SMOOTH => Ok(Self::Smooth),
            _ => Err(ExtendError::UnknownStyle),
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Natural => EXTEND_STYLE_NATURAL,
            Self::Line => EXTEND_STYLE_LINE,
            Self::Arc => EXTEND_STYLE_ARC,
            Self::Smooth => EXTEND_STYLE_SMOOTH,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendJoinMode {
    Merge,
    Yes,
    No,
}

impl ExtendJoinMode {
    pub fn from_code(code: u32) -> Result<Self, ExtendError> {
        match code {
            EXTEND_JOIN_MODE_MERGE => Ok(Self::Merge),
            EXTEND_JOIN_MODE_YES => Ok(Self::Yes),
            EXTEND_JOIN_MODE_NO => Ok(Self::No),
            _ => Err(ExtendError::UnknownJoin),
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Merge => EXTEND_JOIN_MODE_MERGE,
            Self::Yes => EXTEND_JOIN_MODE_YES,
            Self::No => EXTEND_JOIN_MODE_NO,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    Other,
    Polyline,
    Arc,
}

impl SegmentKind {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            EXTEND_SEG_OTHER => Some(Self::Other),
            EXTEND_SEG_POLYLINE => Some(Self::Polyline),
            EXTEND_SEG_ARC => Some(Self::Arc),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendError {
    UnknownEnd,
    UnknownStyle,
    NonPositiveLength,
    ClosedCurve,
    SmoothUnimplemented,
    ArcNonArcEnd,
    ZeroLengthEndSegment,
    ZeroTangent,
    NonPositiveRadius,
    ArcFullTurn,
    OrientMismatch,
    InvalidTolerance,
    UnknownJoin,
}

impl ExtendError {
    pub fn code(self) -> i32 {
        match self {
            Self::UnknownEnd => ERR_UNKNOWN_END,
            Self::UnknownStyle => ERR_UNKNOWN_STYLE,
            Self::NonPositiveLength => ERR_NON_POSITIVE_LENGTH,
            Self::ClosedCurve => ERR_CLOSED_CURVE,
            Self::SmoothUnimplemented => ERR_SMOOTH_UNIMPLEMENTED,
            Self::ArcNonArcEnd => ERR_ARC_NON_ARC_END,
            Self::ZeroLengthEndSegment => ERR_ZERO_LENGTH_END_SEG,
            Self::ZeroTangent => ERR_ZERO_TANGENT,
            Self::NonPositiveRadius => ERR_NON_POSITIVE_RADIUS,
            Self::ArcFullTurn => ERR_ARC_FULL_TURN,
            Self::OrientMismatch => ERR_ORIENT_MISMATCH,
            Self::InvalidTolerance => ERR_INVALID_TOLERANCE,
            Self::UnknownJoin => ERR_UNKNOWN_JOIN,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExtendPlan {
    /// Merged single line (`LineCurve`) with 2 endpoints.
    MergeLine { p0: [f64; 3], p1: [f64; 3] },
    /// Merged single polyline (`PolylineCurve`) with >= 3 vertices.
    MergePolyline { points: Vec<[f64; 3]> },
    /// Tangent line segment joined as a `PolyCurve` segment.
    JoinLine {
        p0: [f64; 3],
        p1: [f64; 3],
        join_order: u32,
    },
    /// Merged single widened arc on the same circle.
    MergeArc {
        lo: f64,
        hi: f64,
        keep_end: ExtendEnd,
    },
    /// Same-radius continuation arc joined as a `PolyCurve` segment.
    JoinArc {
        lo: f64,
        hi: f64,
        keep_end: ExtendEnd,
        join_order: u32,
    },
    /// Tangent line extension segment only (`Join=No`).
    ExtLine { p0: [f64; 3], p1: [f64; 3] },
    /// Same-radius continuation arc extension segment only (`Join=No`).
    ExtArc {
        lo: f64,
        hi: f64,
        keep_end: ExtendEnd,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct ExtendInput<'a> {
    pub end: ExtendEnd,
    pub style: ExtendStyle,
    pub join_mode: ExtendJoinMode,
    pub length: f64,
    pub is_closed: bool,
    pub end_seg_kind: SegmentKind,
    pub whole_polyline: Option<&'a [f64]>,
    pub end_point_and_tangent: Option<([f64; 3], [f64; 3])>,
    pub whole_arc: Option<(f64, f64, f64)>,
    pub end_arc: Option<(f64, f64, f64)>,
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let (Some((a0, a1)), Some((b0, b1))) = (byte_range(a, a_len), byte_range(b, b_len)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Normalize an end string (`"Start"` or `"End"`, case-insensitive, trimmed).
pub fn parse_end(text: &str) -> Result<ExtendEnd, ExtendError> {
    let key = text.trim();
    if key.eq_ignore_ascii_case("start") {
        Ok(ExtendEnd::Start)
    } else if key.eq_ignore_ascii_case("end") {
        Ok(ExtendEnd::End)
    } else {
        Err(ExtendError::UnknownEnd)
    }
}

/// Normalize a style string (`"Natural"`, `"Line"`, `"Arc"`, or `"Smooth"`, case-insensitive, trimmed).
pub fn parse_style(text: &str) -> Result<ExtendStyle, ExtendError> {
    let key = text.trim();
    if key.eq_ignore_ascii_case("natural") {
        Ok(ExtendStyle::Natural)
    } else if key.eq_ignore_ascii_case("line") {
        Ok(ExtendStyle::Line)
    } else if key.eq_ignore_ascii_case("arc") {
        Ok(ExtendStyle::Arc)
    } else if key.eq_ignore_ascii_case("smooth") {
        Ok(ExtendStyle::Smooth)
    } else {
        Err(ExtendError::UnknownStyle)
    }
}

/// Normalize a join mode string (`"Merge"`, `"Yes"`, or `"No"`, case-insensitive, trimmed).
pub fn parse_join(text: &str) -> Result<ExtendJoinMode, ExtendError> {
    let key = text.trim();
    if key.eq_ignore_ascii_case("merge") {
        Ok(ExtendJoinMode::Merge)
    } else if key.eq_ignore_ascii_case("yes") {
        Ok(ExtendJoinMode::Yes)
    } else if key.eq_ignore_ascii_case("no") {
        Ok(ExtendJoinMode::No)
    } else {
        Err(ExtendError::UnknownJoin)
    }
}

/// Resolve `Natural` style from the kind of the curve's end segment.
pub fn natural_style_for(end_seg_kind: SegmentKind) -> ExtendStyle {
    match end_seg_kind {
        SegmentKind::Polyline => ExtendStyle::Line,
        SegmentKind::Arc => ExtendStyle::Arc,
        SegmentKind::Other => ExtendStyle::Smooth,
    }
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub3(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
        return None;
    }
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !n.is_finite() || n < UNIT_ZERO_TOL {
        return None;
    }
    Some([v[0] / n, v[1] / n, v[2] / n])
}

fn extend_polyline(
    flat_verts: &[f64],
    end: ExtendEnd,
    length: f64,
) -> Result<ExtendPlan, ExtendError> {
    if !flat_verts.len().is_multiple_of(3) || flat_verts.len() < 6 {
        return Err(ExtendError::ZeroLengthEndSegment);
    }
    let n = flat_verts.len() / 3;
    let mut pts = Vec::with_capacity(n);
    for chunk in flat_verts.chunks_exact(3) {
        let p = [chunk[0], chunk[1], chunk[2]];
        if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
            return Err(ExtendError::ZeroLengthEndSegment);
        }
        pts.push(p);
    }

    let (tip, prev) = match end {
        ExtendEnd::End => (pts[n - 1], pts[n - 2]),
        ExtendEnd::Start => (pts[0], pts[1]),
    };
    let dir = unit3(sub3(tip, prev)).ok_or(ExtendError::ZeroLengthEndSegment)?;
    let moved = [
        tip[0] + dir[0] * length,
        tip[1] + dir[1] * length,
        tip[2] + dir[2] * length,
    ];
    if !moved[0].is_finite() || !moved[1].is_finite() || !moved[2].is_finite() {
        return Err(ExtendError::NonPositiveLength);
    }
    match end {
        ExtendEnd::End => pts[n - 1] = moved,
        ExtendEnd::Start => pts[0] = moved,
    }
    if n == 2 {
        Ok(ExtendPlan::MergeLine {
            p0: pts[0],
            p1: pts[1],
        })
    } else {
        Ok(ExtendPlan::MergePolyline { points: pts })
    }
}

fn extend_tangent_line(
    p: [f64; 3],
    raw_tangent: [f64; 3],
    end: ExtendEnd,
    length: f64,
    join_mode: ExtendJoinMode,
) -> Result<ExtendPlan, ExtendError> {
    if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
        return Err(ExtendError::ZeroTangent);
    }
    let outward = match end {
        ExtendEnd::End => unit3(raw_tangent),
        ExtendEnd::Start => unit3([-raw_tangent[0], -raw_tangent[1], -raw_tangent[2]]),
    }
    .ok_or(ExtendError::ZeroTangent)?;

    let far = [
        p[0] + outward[0] * length,
        p[1] + outward[1] * length,
        p[2] + outward[2] * length,
    ];
    if !far[0].is_finite() || !far[1].is_finite() || !far[2].is_finite() {
        return Err(ExtendError::NonPositiveLength);
    }
    let (p0, p1, join_order) = match end {
        ExtendEnd::End => (p, far, EXTEND_JOIN_CURVE_THEN_EXT),
        ExtendEnd::Start => (far, p, EXTEND_JOIN_EXT_THEN_CURVE),
    };
    if join_mode == ExtendJoinMode::No {
        Ok(ExtendPlan::ExtLine { p0, p1 })
    } else {
        Ok(ExtendPlan::JoinLine { p0, p1, join_order })
    }
}

fn arc_delta_checked(radius: f64, a0: f64, a1: f64, length: f64) -> Result<f64, ExtendError> {
    if !radius.is_finite() || radius <= 0.0 || !a0.is_finite() || !a1.is_finite() {
        return Err(ExtendError::NonPositiveRadius);
    }
    let delta = length / radius;
    let span = (a1 - a0).abs();
    let total = span + delta;
    if !delta.is_finite() || !span.is_finite() || !total.is_finite() || total >= MAX_ARC_SPAN {
        return Err(ExtendError::ArcFullTurn);
    }
    Ok(delta)
}

fn widen_arc(
    radius: f64,
    a0: f64,
    a1: f64,
    end: ExtendEnd,
    length: f64,
) -> Result<ExtendPlan, ExtendError> {
    let delta = arc_delta_checked(radius, a0, a1, length)?;
    let (lo, hi, keep_end) = match end {
        ExtendEnd::End => (a0, a1 + delta, ExtendEnd::Start),
        ExtendEnd::Start => (a0 - delta, a1, ExtendEnd::End),
    };
    Ok(ExtendPlan::MergeArc { lo, hi, keep_end })
}

fn continuation_arc(
    radius: f64,
    a0: f64,
    a1: f64,
    end: ExtendEnd,
    length: f64,
    join_mode: ExtendJoinMode,
) -> Result<ExtendPlan, ExtendError> {
    let delta = arc_delta_checked(radius, a0, a1, length)?;
    let (lo, hi, keep_end, join_order) = match end {
        ExtendEnd::End => (a1, a1 + delta, ExtendEnd::Start, EXTEND_JOIN_CURVE_THEN_EXT),
        ExtendEnd::Start => (a0 - delta, a0, ExtendEnd::End, EXTEND_JOIN_EXT_THEN_CURVE),
    };
    if join_mode == ExtendJoinMode::No {
        Ok(ExtendPlan::ExtArc { lo, hi, keep_end })
    } else {
        Ok(ExtendPlan::JoinArc {
            lo,
            hi,
            keep_end,
            join_order,
        })
    }
}

/// Plan an exact curve extension according to the documented `Extend` rules.
pub fn plan_extend(input: &ExtendInput<'_>) -> Result<ExtendPlan, ExtendError> {
    if !input.length.is_finite() || input.length <= 0.0 {
        return Err(ExtendError::NonPositiveLength);
    }
    if input.is_closed {
        return Err(ExtendError::ClosedCurve);
    }
    let resolved = match input.style {
        ExtendStyle::Natural => natural_style_for(input.end_seg_kind),
        other => other,
    };

    match resolved {
        ExtendStyle::Smooth | ExtendStyle::Natural => Err(ExtendError::SmoothUnimplemented),
        ExtendStyle::Line => {
            if input.join_mode == ExtendJoinMode::Merge {
                if let Some(verts) = input.whole_polyline {
                    if verts.len() >= 6 {
                        return extend_polyline(verts, input.end, input.length);
                    }
                }
            }
            let (p, t) = input
                .end_point_and_tangent
                .ok_or(ExtendError::ZeroTangent)?;
            extend_tangent_line(p, t, input.end, input.length, input.join_mode)
        }
        ExtendStyle::Arc => {
            if input.join_mode == ExtendJoinMode::Merge {
                if let Some((r, a0, a1)) = input.whole_arc {
                    return widen_arc(r, a0, a1, input.end, input.length);
                }
            }
            if let Some((r, a0, a1)) = input.whole_arc.or(input.end_arc) {
                return continuation_arc(r, a0, a1, input.end, input.length, input.join_mode);
            }
            Err(ExtendError::ArcNonArcEnd)
        }
    }
}

/// Check whether a built arc curve matches the anchor `keep_pt` as-is (`Ok(false)`)
/// or after reversal (`Ok(true)`), refusing when neither endpoint is within `tol`.
pub fn check_orient(
    keep_pt: [f64; 3],
    orig_pt: [f64; 3],
    rev_pt: [f64; 3],
    tol: f64,
) -> Result<bool, ExtendError> {
    if !tol.is_finite() || tol < 0.0 {
        return Err(ExtendError::InvalidTolerance);
    }
    for pt in [keep_pt, orig_pt, rev_pt] {
        if !pt[0].is_finite() || !pt[1].is_finite() || !pt[2].is_finite() {
            return Err(ExtendError::OrientMismatch);
        }
    }
    let d_orig = dist3(orig_pt, keep_pt);
    if d_orig.is_finite() && d_orig <= tol {
        return Ok(false);
    }
    let d_rev = dist3(rev_pt, keep_pt);
    if d_rev.is_finite() && d_rev <= tol {
        return Ok(true);
    }
    Err(ExtendError::OrientMismatch)
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Stable ABI version for the `Extend` exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_extend_abi_version() -> u32 {
    EXTEND_ABI_VERSION
}

/// Normalize an end string (`"Start"` / `"End"`) into an `EXTEND_END_*` code.
///
/// # Safety
///
/// - If `text_len > 0`, `text_ptr` must reference `text_len` readable UTF-8 bytes.
/// - `out_end` must be a valid, aligned, non-overlapping writable `u32` pointer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_parse_end_v1(
    text_ptr: *const u8,
    text_len: usize,
    out_end: *mut u32,
) -> i32 {
    if !raw_span_is_valid(text_ptr, text_len)
        || out_end.is_null()
        || !raw_span_is_valid(out_end.cast_const(), 1)
    {
        return ERR_ABI;
    }
    if ranges_overlap(text_ptr, text_len, out_end.cast_const(), 1) {
        return ERR_ABI;
    }
    let Some(bytes) = (unsafe { checked_slice(text_ptr, text_len) }) else {
        return ERR_ABI;
    };
    let Ok(end_text) = std::str::from_utf8(bytes) else {
        return ERR_UNKNOWN_END;
    };
    match parse_end(end_text) {
        Ok(end) => {
            unsafe { ptr::write(out_end, end.code()) };
            OK
        }
        Err(err) => err.code(),
    }
}

/// Normalize a style string (`"Natural"` / `"Line"` / `"Arc"` / `"Smooth"`) into an `EXTEND_STYLE_*` code.
///
/// # Safety
///
/// - If `text_len > 0`, `text_ptr` must reference `text_len` readable UTF-8 bytes.
/// - `out_style` must be a valid, aligned, non-overlapping writable `u32` pointer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_parse_style_v1(
    text_ptr: *const u8,
    text_len: usize,
    out_style: *mut u32,
) -> i32 {
    if !raw_span_is_valid(text_ptr, text_len)
        || out_style.is_null()
        || !raw_span_is_valid(out_style.cast_const(), 1)
    {
        return ERR_ABI;
    }
    if ranges_overlap(text_ptr, text_len, out_style.cast_const(), 1) {
        return ERR_ABI;
    }
    let Some(bytes) = (unsafe { checked_slice(text_ptr, text_len) }) else {
        return ERR_ABI;
    };
    let Ok(style_text) = std::str::from_utf8(bytes) else {
        return ERR_UNKNOWN_STYLE;
    };
    match parse_style(style_text) {
        Ok(style) => {
            unsafe { ptr::write(out_style, style.code()) };
            OK
        }
        Err(err) => err.code(),
    }
}

/// Normalize a join mode string (`"Merge"` / `"Yes"` / `"No"`) into an `EXTEND_JOIN_MODE_*` code.
///
/// # Safety
///
/// - If `text_len > 0`, `text_ptr` must reference `text_len` readable UTF-8 bytes.
/// - `out_join` must be a valid, aligned, non-overlapping writable `u32` pointer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_parse_join_v1(
    text_ptr: *const u8,
    text_len: usize,
    out_join: *mut u32,
) -> i32 {
    if !raw_span_is_valid(text_ptr, text_len)
        || out_join.is_null()
        || !raw_span_is_valid(out_join.cast_const(), 1)
    {
        return ERR_ABI;
    }
    if ranges_overlap(text_ptr, text_len, out_join.cast_const(), 1) {
        return ERR_ABI;
    }
    let Some(bytes) = (unsafe { checked_slice(text_ptr, text_len) }) else {
        return ERR_ABI;
    };
    let Ok(join_text) = std::str::from_utf8(bytes) else {
        return ERR_UNKNOWN_JOIN;
    };
    match parse_join(join_text) {
        Ok(mode) => {
            unsafe { ptr::write(out_join, mode.code()) };
            OK
        }
        Err(err) => err.code(),
    }
}

/// Resolve `Natural` style for an `EXTEND_SEG_*` end-segment kind.
///
/// # Safety
///
/// `out_style` must be a valid, aligned writable `u32` pointer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_natural_style_v1(
    end_seg_kind: u32,
    out_style: *mut u32,
) -> i32 {
    if out_style.is_null() || !raw_span_is_valid(out_style.cast_const(), 1) {
        return ERR_ABI;
    }
    let Some(kind) = SegmentKind::from_code(end_seg_kind) else {
        return ERR_ABI;
    };
    unsafe { ptr::write(out_style, natural_style_for(kind).code()) };
    OK
}

/// Plan an exact curve extension into caller-owned output buffers.
///
/// Returns:
/// - `0` (`OK`): plan written to all output pointers and `out_points[..*out_points_needed]`.
/// - `1` (`ERR_SHORT`): `out_points_cap < needed`; only `*out_points_needed` is written.
/// - `-1` (`ERR_ABI`): malformed pointer, flag, alignment, or buffer overlap; nothing written.
/// - `-2..-13`: domain/refusal error; nothing written.
///
/// # Safety
///
/// All non-empty input spans must be readable for their lengths and all output
/// pointers must be valid, aligned, writable, and mutually non-overlapping with
/// each other and with every input span.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_curve_plan_v1(
    end_code: u32,
    style_code: u32,
    join_mode_code: u32,
    length: f64,
    is_closed: u8,
    end_seg_kind: u32,
    has_whole_polyline: u8,
    poly_verts_ptr: *const f64,
    poly_vert_count: usize,
    has_end_tangent: u8,
    end_point_ptr: *const f64,
    end_tangent_ptr: *const f64,
    has_whole_arc: u8,
    has_end_arc: u8,
    arc_radius: f64,
    arc_a0: f64,
    arc_a1: f64,
    out_action: *mut u32,
    out_join_order: *mut u32,
    out_points: *mut f64,
    out_points_cap: usize,
    out_points_needed: *mut usize,
    out_arc_domain: *mut f64,
    out_keep_end: *mut u32,
) -> i32 {
    // 1. Validate flags and pointer metadata BEFORE any reads or writes.
    if is_closed > 1
        || has_whole_polyline > 1
        || has_end_tangent > 1
        || has_whole_arc > 1
        || has_end_arc > 1
    {
        return ERR_ABI;
    }
    if out_action.is_null()
        || out_join_order.is_null()
        || out_points_needed.is_null()
        || out_arc_domain.is_null()
        || out_keep_end.is_null()
        || !raw_span_is_valid(out_action.cast_const(), 1)
        || !raw_span_is_valid(out_join_order.cast_const(), 1)
        || !raw_span_is_valid(out_points.cast_const(), out_points_cap)
        || !raw_span_is_valid(out_points_needed.cast_const(), 1)
        || !raw_span_is_valid(out_arc_domain.cast_const(), 2)
        || !raw_span_is_valid(out_keep_end.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let poly_f64_len = if has_whole_polyline == 1 {
        let Some(n) = poly_vert_count.checked_mul(3) else {
            return ERR_ABI;
        };
        if !raw_span_is_valid(poly_verts_ptr, n) {
            return ERR_ABI;
        }
        n
    } else {
        0
    };

    let tan_len = if has_end_tangent == 1 {
        if end_point_ptr.is_null()
            || end_tangent_ptr.is_null()
            || !raw_span_is_valid(end_point_ptr, 3)
            || !raw_span_is_valid(end_tangent_ptr, 3)
        {
            return ERR_ABI;
        }
        3
    } else {
        0
    };

    // 2. Check ALL output-vs-output overlaps BEFORE any reads or writes.
    let out_ranges: [Option<(usize, usize)>; 6] = [
        byte_range(out_action.cast_const(), 1),
        byte_range(out_join_order.cast_const(), 1),
        byte_range(out_points.cast_const(), out_points_cap),
        byte_range(out_points_needed.cast_const(), 1),
        byte_range(out_arc_domain.cast_const(), 2),
        byte_range(out_keep_end.cast_const(), 1),
    ];
    for (i, out_a) in out_ranges.iter().enumerate() {
        let Some((a0, a1)) = *out_a else {
            continue;
        };
        for out_b in out_ranges.iter().skip(i + 1) {
            if let Some((b0, b1)) = *out_b {
                if a0 < b1 && b0 < a1 {
                    return ERR_ABI;
                }
            }
        }
    }

    // 3. Check ALL input-vs-output overlaps BEFORE any reads or writes.
    let in_ranges: [Option<(usize, usize)>; 3] = [
        if poly_f64_len > 0 {
            byte_range(poly_verts_ptr, poly_f64_len)
        } else {
            None
        },
        if tan_len > 0 {
            byte_range(end_point_ptr, tan_len)
        } else {
            None
        },
        if tan_len > 0 {
            byte_range(end_tangent_ptr, tan_len)
        } else {
            None
        },
    ];
    for in_r in in_ranges.into_iter().flatten() {
        for out_r in out_ranges.into_iter().flatten() {
            if in_r.0 < out_r.1 && out_r.0 < in_r.1 {
                return ERR_ABI;
            }
        }
    }

    // 4. Parse validated enum codes and read inputs.
    let Some(seg_kind) = SegmentKind::from_code(end_seg_kind) else {
        return ERR_ABI;
    };
    let end = match ExtendEnd::from_code(end_code) {
        Ok(e) => e,
        Err(err) => return err.code(),
    };
    let style = match ExtendStyle::from_code(style_code) {
        Ok(s) => s,
        Err(err) => return err.code(),
    };
    let join_mode = match ExtendJoinMode::from_code(join_mode_code) {
        Ok(m) => m,
        Err(err) => return err.code(),
    };

    let whole_polyline = if has_whole_polyline == 1 {
        let Some(slice) = (unsafe { checked_slice(poly_verts_ptr, poly_f64_len) }) else {
            return ERR_ABI;
        };
        Some(slice)
    } else {
        None
    };

    let end_point_and_tangent = if has_end_tangent == 1 {
        let (Some(p), Some(t)) = (unsafe { checked_slice(end_point_ptr, 3) }, unsafe {
            checked_slice(end_tangent_ptr, 3)
        }) else {
            return ERR_ABI;
        };
        Some(([p[0], p[1], p[2]], [t[0], t[1], t[2]]))
    } else {
        None
    };

    let whole_arc = if has_whole_arc == 1 {
        Some((arc_radius, arc_a0, arc_a1))
    } else {
        None
    };
    let end_arc = if has_end_arc == 1 {
        Some((arc_radius, arc_a0, arc_a1))
    } else {
        None
    };

    let input = ExtendInput {
        end,
        style,
        join_mode,
        length,
        is_closed: is_closed == 1,
        end_seg_kind: seg_kind,
        whole_polyline,
        end_point_and_tangent,
        whole_arc,
        end_arc,
    };

    let plan = match plan_extend(&input) {
        Ok(plan) => plan,
        Err(err) => return err.code(),
    };

    // 5. Write outputs using ptr::write / ptr::copy_nonoverlapping (never &mut [T] over uninit).
    let (action, join_order, flat_pts, arc_dom, keep_end_code): (
        u32,
        u32,
        Vec<f64>,
        [f64; 2],
        u32,
    ) = match plan {
        ExtendPlan::MergeLine { p0, p1 } => (
            EXTEND_ACTION_MERGE_LINE,
            EXTEND_JOIN_NONE,
            vec![p0[0], p0[1], p0[2], p1[0], p1[1], p1[2]],
            [0.0, 0.0],
            EXTEND_END_START,
        ),
        ExtendPlan::MergePolyline { points } => {
            let mut flat = Vec::with_capacity(points.len() * 3);
            for p in points {
                flat.extend_from_slice(&p);
            }
            (
                EXTEND_ACTION_MERGE_POLYLINE,
                EXTEND_JOIN_NONE,
                flat,
                [0.0, 0.0],
                EXTEND_END_START,
            )
        }
        ExtendPlan::JoinLine { p0, p1, join_order } => (
            EXTEND_ACTION_JOIN_LINE,
            join_order,
            vec![p0[0], p0[1], p0[2], p1[0], p1[1], p1[2]],
            [0.0, 0.0],
            EXTEND_END_START,
        ),
        ExtendPlan::MergeArc { lo, hi, keep_end } => (
            EXTEND_ACTION_MERGE_ARC,
            EXTEND_JOIN_NONE,
            Vec::new(),
            [lo, hi],
            keep_end.code(),
        ),
        ExtendPlan::JoinArc {
            lo,
            hi,
            keep_end,
            join_order,
        } => (
            EXTEND_ACTION_JOIN_ARC,
            join_order,
            Vec::new(),
            [lo, hi],
            keep_end.code(),
        ),
        ExtendPlan::ExtLine { p0, p1 } => (
            EXTEND_ACTION_EXT_LINE,
            EXTEND_JOIN_NONE,
            vec![p0[0], p0[1], p0[2], p1[0], p1[1], p1[2]],
            [0.0, 0.0],
            EXTEND_END_START,
        ),
        ExtendPlan::ExtArc { lo, hi, keep_end } => (
            EXTEND_ACTION_EXT_ARC,
            EXTEND_JOIN_NONE,
            Vec::new(),
            [lo, hi],
            keep_end.code(),
        ),
    };

    let needed = flat_pts.len();
    if out_points_cap < needed {
        unsafe { ptr::write(out_points_needed, needed) };
        return ERR_SHORT;
    }

    unsafe {
        if needed > 0 {
            ptr::copy_nonoverlapping(flat_pts.as_ptr(), out_points, needed);
        }
        ptr::write(out_points_needed, needed);
        ptr::write(out_action, action);
        ptr::write(out_join_order, join_order);
        ptr::copy_nonoverlapping(arc_dom.as_ptr(), out_arc_domain, 2);
        ptr::write(out_keep_end, keep_end_code);
    }
    OK
}

/// Verify arc curve orientation against the anchor point `keep_pt`.
///
/// Writes `0` to `*out_should_reverse` if `orig_pt` is within `tol` of `keep_pt`,
/// or `1` if `rev_pt` is within `tol` of `keep_pt`. Returns `ERR_ORIENT_MISMATCH`
/// without writing when neither matches.
///
/// # Safety
///
/// `keep_pt`, `orig_pt`, and `rev_pt` must each reference 3 readable `f64` values,
/// and `out_should_reverse` must be a valid writable `u8` pointer non-overlapping
/// with all input pointers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_check_orient_v1(
    keep_pt: *const f64,
    orig_pt: *const f64,
    rev_pt: *const f64,
    tol: f64,
    out_should_reverse: *mut u8,
) -> i32 {
    if keep_pt.is_null()
        || orig_pt.is_null()
        || rev_pt.is_null()
        || out_should_reverse.is_null()
        || !raw_span_is_valid(keep_pt, 3)
        || !raw_span_is_valid(orig_pt, 3)
        || !raw_span_is_valid(rev_pt, 3)
        || !raw_span_is_valid(out_should_reverse.cast_const(), 1)
    {
        return ERR_ABI;
    }
    if ranges_overlap(keep_pt, 3, out_should_reverse.cast_const(), 1)
        || ranges_overlap(orig_pt, 3, out_should_reverse.cast_const(), 1)
        || ranges_overlap(rev_pt, 3, out_should_reverse.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let (Some(k), Some(o), Some(r)) = (
        unsafe { checked_slice(keep_pt, 3) },
        unsafe { checked_slice(orig_pt, 3) },
        unsafe { checked_slice(rev_pt, 3) },
    ) else {
        return ERR_ABI;
    };
    match check_orient(
        [k[0], k[1], k[2]],
        [o[0], o[1], o[2]],
        [r[0], r[1], r[2]],
        tol,
    ) {
        Ok(should_rev) => {
            unsafe { ptr::write(out_should_reverse, u8::from(should_rev)) };
            OK
        }
        Err(err) => err.code(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, PI};
    use std::mem::MaybeUninit;

    fn approx_eq(a: f64, b: f64, eps: f64) {
        assert!(
            (a - b).abs() <= eps,
            "expected {a} to be within {eps} of {b} (diff = {})",
            (a - b).abs()
        );
    }

    fn approx_pt(a: [f64; 3], b: [f64; 3], eps: f64) {
        for i in 0..3 {
            approx_eq(a[i], b[i], eps);
        }
    }

    #[test]
    fn parse_end_and_style_normalize_and_refuse_unknowns() {
        assert_eq!(parse_end("Start"), Ok(ExtendEnd::Start));
        assert_eq!(parse_end("  end \t"), Ok(ExtendEnd::End));
        assert_eq!(parse_end("Middle"), Err(ExtendError::UnknownEnd));

        assert_eq!(parse_style("Natural"), Ok(ExtendStyle::Natural));
        assert_eq!(parse_style(" line "), Ok(ExtendStyle::Line));
        assert_eq!(parse_style("ARC"), Ok(ExtendStyle::Arc));
        assert_eq!(parse_style("smooth"), Ok(ExtendStyle::Smooth));
        assert_eq!(parse_style("Cubic"), Err(ExtendError::UnknownStyle));
    }

    #[test]
    fn natural_style_dispatch_matches_end_segment_kind() {
        assert_eq!(natural_style_for(SegmentKind::Polyline), ExtendStyle::Line);
        assert_eq!(natural_style_for(SegmentKind::Arc), ExtendStyle::Arc);
        assert_eq!(natural_style_for(SegmentKind::Other), ExtendStyle::Smooth);
    }

    #[test]
    fn line_extended_by_l_is_one_merged_longer_line() {
        // 3-4-5 diagonal line in 3D: (1, 2, 3) -> (4, 6, 3), length 5, dir (0.6, 0.8, 0).
        // Extending End by L = 10 moves tip to (10, 14, 3).
        let verts = [1.0, 2.0, 3.0, 4.0, 6.0, 3.0];
        let plan = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Merge,
            length: 10.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Polyline,
            whole_polyline: Some(&verts),
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: None,
        })
        .expect("line extend at End");
        match plan {
            ExtendPlan::MergeLine { p0, p1 } => {
                approx_pt(p0, [1.0, 2.0, 3.0], 1e-12);
                approx_pt(p1, [10.0, 14.0, 3.0], 1e-12);
            }
            other => panic!("expected MergeLine, got {other:?}"),
        }

        // Extending Start by L = 2.5 moves start to (1 - 1.5, 2 - 2.0, 3) = (-0.5, 0.0, 3.0).
        let plan_start = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Line,
            join_mode: ExtendJoinMode::Merge,
            length: 2.5,
            is_closed: false,
            end_seg_kind: SegmentKind::Polyline,
            whole_polyline: Some(&verts),
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: None,
        })
        .expect("line extend at Start");
        match plan_start {
            ExtendPlan::MergeLine { p0, p1 } => {
                approx_pt(p0, [-0.5, 0.0, 3.0], 1e-12);
                approx_pt(p1, [4.0, 6.0, 3.0], 1e-12);
            }
            other => panic!("expected MergeLine, got {other:?}"),
        }
    }

    #[test]
    fn polyline_end_segment_grows_by_l_without_moving_interior_vertices() {
        // 3-vertex polyline: (0,0,0) -> (0,5,0) -> (3,9,0).
        // End segment is (0,5,0) -> (3,9,0) with direction (0.6, 0.8, 0).
        // Extend End by L = 5 -> last vertex becomes (6, 13, 0); first two unchanged.
        let verts = [0.0, 0.0, 0.0, 0.0, 5.0, 0.0, 3.0, 9.0, 0.0];
        let plan = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Merge,
            length: 5.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Polyline,
            whole_polyline: Some(&verts),
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: None,
        })
        .expect("polyline extend End");
        match plan {
            ExtendPlan::MergePolyline { points } => {
                assert_eq!(points.len(), 3);
                approx_pt(points[0], [0.0, 0.0, 0.0], 1e-12);
                approx_pt(points[1], [0.0, 5.0, 0.0], 1e-12);
                approx_pt(points[2], [6.0, 13.0, 0.0], 1e-12);
            }
            other => panic!("expected MergePolyline, got {other:?}"),
        }

        // Extend Start by L = 3 -> start segment (0,5,0)->(0,0,0) dir (0,-1,0) -> (0,-3,0).
        let plan_start = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Merge,
            length: 3.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Polyline,
            whole_polyline: Some(&verts),
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: None,
        })
        .expect("polyline extend Start");
        match plan_start {
            ExtendPlan::MergePolyline { points } => {
                assert_eq!(points.len(), 3);
                approx_pt(points[0], [0.0, -3.0, 0.0], 1e-12);
                approx_pt(points[1], [0.0, 5.0, 0.0], 1e-12);
                approx_pt(points[2], [3.0, 9.0, 0.0], 1e-12);
            }
            other => panic!("expected MergePolyline, got {other:?}"),
        }
    }

    #[test]
    fn tangent_line_on_non_polyline_returns_joined_line_with_exact_orientation() {
        // Non-unit tangent (0, 6, 8) -> unit (0, 0.6, 0.8).
        let plan_end = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Line,
            join_mode: ExtendJoinMode::Merge,
            length: 5.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Other,
            whole_polyline: None,
            end_point_and_tangent: Some(([1.0, 2.0, 3.0], [0.0, 6.0, 8.0])),
            whole_arc: None,
            end_arc: None,
        })
        .expect("tangent line End");
        match plan_end {
            ExtendPlan::JoinLine { p0, p1, join_order } => {
                assert_eq!(join_order, EXTEND_JOIN_CURVE_THEN_EXT);
                approx_pt(p0, [1.0, 2.0, 3.0], 1e-12);
                approx_pt(p1, [1.0, 5.0, 7.0], 1e-12);
            }
            other => panic!("expected JoinLine, got {other:?}"),
        }

        // At Start, outward tangent is NEGATED: (0, -0.6, -0.8), and segment runs far -> p.
        let plan_start = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Line,
            join_mode: ExtendJoinMode::Merge,
            length: 5.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Other,
            whole_polyline: None,
            end_point_and_tangent: Some(([1.0, 2.0, 3.0], [0.0, 6.0, 8.0])),
            whole_arc: None,
            end_arc: None,
        })
        .expect("tangent line Start");
        match plan_start {
            ExtendPlan::JoinLine { p0, p1, join_order } => {
                assert_eq!(join_order, EXTEND_JOIN_EXT_THEN_CURVE);
                approx_pt(p0, [1.0, -1.0, -1.0], 1e-12);
                approx_pt(p1, [1.0, 2.0, 3.0], 1e-12);
            }
            other => panic!("expected JoinLine, got {other:?}"),
        }
    }

    #[test]
    fn arc_of_radius_r_extended_by_l_widens_sweep_by_l_over_r() {
        // Radius r = 4.0 (deliberately != 1.0 so L/r != L), initial domain [0.25, 0.25 + pi/2].
        // Extending by L = 2.0 widens angle by delta = 2.0 / 4.0 = 0.5 rad.
        let plan_end = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Merge,
            length: 2.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Arc,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: Some((4.0, 0.25, 0.25 + FRAC_PI_2)),
            end_arc: Some((4.0, 0.25, 0.25 + FRAC_PI_2)),
        })
        .expect("whole arc merge End");
        match plan_end {
            ExtendPlan::MergeArc { lo, hi, keep_end } => {
                approx_eq(lo, 0.25, 1e-15);
                approx_eq(hi, 0.25 + FRAC_PI_2 + 0.5, 1e-15);
                assert_eq!(keep_end, ExtendEnd::Start);
            }
            other => panic!("expected MergeArc, got {other:?}"),
        }

        // Start end widens lo downward by delta = 0.5 rad, keeping End fixed.
        let plan_start = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Arc,
            join_mode: ExtendJoinMode::Merge,
            length: 2.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Arc,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: Some((4.0, 0.25, 0.25 + FRAC_PI_2)),
            end_arc: Some((4.0, 0.25, 0.25 + FRAC_PI_2)),
        })
        .expect("whole arc merge Start");
        match plan_start {
            ExtendPlan::MergeArc { lo, hi, keep_end } => {
                approx_eq(lo, -0.25, 1e-15);
                approx_eq(hi, 0.25 + FRAC_PI_2, 1e-15);
                assert_eq!(keep_end, ExtendEnd::End);
            }
            other => panic!("expected MergeArc, got {other:?}"),
        }
    }

    #[test]
    fn polycurve_with_arc_end_returns_joined_continuation_arc() {
        // PolyCurve whose end segment is an arc (whole_arc = None, end_arc = Some((5.0, 0.0, pi/2))).
        // L = 2.5 -> delta = 0.5 rad.
        let plan_end = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Merge,
            length: 2.5,
            is_closed: false,
            end_seg_kind: SegmentKind::Arc,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: Some((5.0, 0.0, FRAC_PI_2)),
        })
        .expect("polycurve arc continuation End");
        match plan_end {
            ExtendPlan::JoinArc {
                lo,
                hi,
                keep_end,
                join_order,
            } => {
                approx_eq(lo, FRAC_PI_2, 1e-15);
                approx_eq(hi, FRAC_PI_2 + 0.5, 1e-15);
                assert_eq!(keep_end, ExtendEnd::Start);
                assert_eq!(join_order, EXTEND_JOIN_CURVE_THEN_EXT);
            }
            other => panic!("expected JoinArc, got {other:?}"),
        }

        let plan_start = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Arc,
            join_mode: ExtendJoinMode::Merge,
            length: 2.5,
            is_closed: false,
            end_seg_kind: SegmentKind::Arc,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: Some((5.0, 0.0, FRAC_PI_2)),
        })
        .expect("polycurve arc continuation Start");
        match plan_start {
            ExtendPlan::JoinArc {
                lo,
                hi,
                keep_end,
                join_order,
            } => {
                approx_eq(lo, -0.5, 1e-15);
                approx_eq(hi, 0.0, 1e-15);
                assert_eq!(keep_end, ExtendEnd::End);
                assert_eq!(join_order, EXTEND_JOIN_EXT_THEN_CURVE);
            }
            other => panic!("expected JoinArc, got {other:?}"),
        }
    }

    #[test]
    fn all_documented_refusals_are_enforced() {
        let base_line = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];

        // Non-positive length (0, negative, NaN, inf)
        for bad_len in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                plan_extend(&ExtendInput {
                    end: ExtendEnd::End,
                    style: ExtendStyle::Natural,
                    join_mode: ExtendJoinMode::Merge,
                    length: bad_len,
                    is_closed: false,
                    end_seg_kind: SegmentKind::Polyline,
                    whole_polyline: Some(&base_line),
                    end_point_and_tangent: None,
                    whole_arc: None,
                    end_arc: None,
                }),
                Err(ExtendError::NonPositiveLength)
            );
        }

        // Closed curve
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Natural,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: true,
                end_seg_kind: SegmentKind::Polyline,
                whole_polyline: Some(&base_line),
                end_point_and_tangent: None,
                whole_arc: None,
                end_arc: None,
            }),
            Err(ExtendError::ClosedCurve)
        );

        // Explicit Smooth
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Smooth,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: false,
                end_seg_kind: SegmentKind::Polyline,
                whole_polyline: Some(&base_line),
                end_point_and_tangent: None,
                whole_arc: None,
                end_arc: None,
            }),
            Err(ExtendError::SmoothUnimplemented)
        );

        // Natural resolving to Smooth on free-form curve
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Natural,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: false,
                end_seg_kind: SegmentKind::Other,
                whole_polyline: None,
                end_point_and_tangent: Some(([0.0, 0.0, 0.0], [1.0, 0.0, 0.0])),
                whole_arc: None,
                end_arc: None,
            }),
            Err(ExtendError::SmoothUnimplemented)
        );

        // Arc on non-arc end
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Arc,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: false,
                end_seg_kind: SegmentKind::Polyline,
                whole_polyline: Some(&base_line),
                end_point_and_tangent: None,
                whole_arc: None,
                end_arc: None,
            }),
            Err(ExtendError::ArcNonArcEnd)
        );

        // Arc wrap reaching or passing full turn (2*pi)
        // Semicircle (span = pi) of radius 2.0: L = 2.0 * pi adds pi -> total = 2*pi (refused).
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Arc,
                join_mode: ExtendJoinMode::Merge,
                length: 2.0 * PI,
                is_closed: false,
                end_seg_kind: SegmentKind::Arc,
                whole_polyline: None,
                end_point_and_tangent: None,
                whole_arc: Some((2.0, 0.0, PI)),
                end_arc: Some((2.0, 0.0, PI)),
            }),
            Err(ExtendError::ArcFullTurn)
        );

        // Zero-length polyline end segment
        let degen_poly = [0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 5.0, 0.0, 0.0];
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Line,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: false,
                end_seg_kind: SegmentKind::Polyline,
                whole_polyline: Some(&degen_poly),
                end_point_and_tangent: None,
                whole_arc: None,
                end_arc: None,
            }),
            Err(ExtendError::ZeroLengthEndSegment)
        );

        // Zero tangent on non-polyline Line extension
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Line,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: false,
                end_seg_kind: SegmentKind::Other,
                whole_polyline: None,
                end_point_and_tangent: Some(([0.0, 0.0, 0.0], [0.0, 0.0, 0.0])),
                whole_arc: None,
                end_arc: None,
            }),
            Err(ExtendError::ZeroTangent)
        );

        // Non-positive arc radius
        assert_eq!(
            plan_extend(&ExtendInput {
                end: ExtendEnd::End,
                style: ExtendStyle::Arc,
                join_mode: ExtendJoinMode::Merge,
                length: 1.0,
                is_closed: false,
                end_seg_kind: SegmentKind::Arc,
                whole_polyline: None,
                end_point_and_tangent: None,
                whole_arc: Some((0.0, 0.0, 1.0)),
                end_arc: None,
            }),
            Err(ExtendError::NonPositiveRadius)
        );
    }

    #[test]
    fn check_orient_accepts_direct_or_reversed_and_refuses_mismatch() {
        let keep = [10.0, 0.0, 0.0];
        assert_eq!(
            check_orient(keep, [10.0, 0.0005, 0.0], [0.0, 0.0, 0.0], 0.01),
            Ok(false)
        );
        assert_eq!(
            check_orient(keep, [0.0, 0.0, 0.0], [10.0, -0.0005, 0.0], 0.01),
            Ok(true)
        );
        assert_eq!(
            check_orient(keep, [0.0, 0.0, 0.0], [5.0, 0.0, 0.0], 0.01),
            Err(ExtendError::OrientMismatch)
        );
        assert_eq!(
            check_orient(keep, keep, keep, -0.01),
            Err(ExtendError::InvalidTolerance)
        );
    }

    #[test]
    fn ffi_maybe_uninit_err_short_ok_and_overlap_soundness() {
        assert_eq!(narwhal_pure_core_extend_abi_version(), EXTEND_ABI_VERSION);

        // parse_end & parse_style with MaybeUninit outputs and overlap rejection
        let mut out_end = MaybeUninit::<u32>::uninit();
        let end_bytes = b" Start ";
        let rc = unsafe {
            narwhal_pure_core_extend_parse_end_v1(
                end_bytes.as_ptr(),
                end_bytes.len(),
                out_end.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_end.assume_init() }, EXTEND_END_START);

        let mut alias_buf = [b'E', b'n', b'd', b' '];
        let rc_overlap = unsafe {
            narwhal_pure_core_extend_parse_end_v1(
                alias_buf.as_ptr(),
                alias_buf.len(),
                alias_buf.as_mut_ptr().cast::<u32>(),
            )
        };
        assert_eq!(rc_overlap, ERR_ABI);

        let mut out_style = MaybeUninit::<u32>::uninit();
        let style_bytes = b"Arc";
        let rc = unsafe {
            narwhal_pure_core_extend_parse_style_v1(
                style_bytes.as_ptr(),
                style_bytes.len(),
                out_style.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_style.assume_init() }, EXTEND_STYLE_ARC);

        let mut nat_style = MaybeUninit::<u32>::uninit();
        let rc = unsafe {
            narwhal_pure_core_extend_natural_style_v1(EXTEND_SEG_ARC, nat_style.as_mut_ptr())
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { nat_style.assume_init() }, EXTEND_STYLE_ARC);

        // plan_v1: ERR_SHORT into uninitialized buffers must write ONLY out_points_needed.
        let poly = [0.0, 0.0, 0.0, 0.0, 5.0, 0.0, 3.0, 9.0, 0.0];
        let mut out_action = MaybeUninit::<u32>::uninit();
        let mut out_join = MaybeUninit::<u32>::uninit();
        let mut out_pts = [MaybeUninit::<f64>::uninit(); 9];
        let mut out_needed = MaybeUninit::<usize>::uninit();
        let mut out_arc_dom = [MaybeUninit::<f64>::uninit(); 2];
        let mut out_keep = MaybeUninit::<u32>::uninit();

        let rc_short = unsafe {
            narwhal_pure_core_extend_curve_plan_v1(
                EXTEND_END_END,
                EXTEND_STYLE_NATURAL,
                EXTEND_JOIN_MODE_MERGE,
                5.0,
                0,
                EXTEND_SEG_POLYLINE,
                1,
                poly.as_ptr(),
                3,
                0,
                ptr::null(),
                ptr::null(),
                0,
                0,
                0.0,
                0.0,
                0.0,
                out_action.as_mut_ptr(),
                out_join.as_mut_ptr(),
                out_pts.as_mut_ptr().cast::<f64>(),
                4, // too small (needs 9)
                out_needed.as_mut_ptr(),
                out_arc_dom.as_mut_ptr().cast::<f64>(),
                out_keep.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_needed.assume_init() }, 9);

        // plan_v1: OK into MaybeUninit buffers writes all outputs cleanly.
        let rc_ok = unsafe {
            narwhal_pure_core_extend_curve_plan_v1(
                EXTEND_END_END,
                EXTEND_STYLE_NATURAL,
                EXTEND_JOIN_MODE_MERGE,
                5.0,
                0,
                EXTEND_SEG_POLYLINE,
                1,
                poly.as_ptr(),
                3,
                0,
                ptr::null(),
                ptr::null(),
                0,
                0,
                0.0,
                0.0,
                0.0,
                out_action.as_mut_ptr(),
                out_join.as_mut_ptr(),
                out_pts.as_mut_ptr().cast::<f64>(),
                9,
                out_needed.as_mut_ptr(),
                out_arc_dom.as_mut_ptr().cast::<f64>(),
                out_keep.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(
            unsafe { out_action.assume_init() },
            EXTEND_ACTION_MERGE_POLYLINE
        );
        assert_eq!(unsafe { out_join.assume_init() }, EXTEND_JOIN_NONE);
        assert_eq!(unsafe { out_needed.assume_init() }, 9);
        let written: Vec<f64> = out_pts
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        approx_pt(
            [written[6], written[7], written[8]],
            [6.0, 13.0, 0.0],
            1e-12,
        );

        // plan_v1: input-vs-output overlap (poly_verts aliased with out_points) -> ERR_ABI
        let mut shared_poly = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let rc_in_out_overlap = unsafe {
            narwhal_pure_core_extend_curve_plan_v1(
                EXTEND_END_END,
                EXTEND_STYLE_LINE,
                EXTEND_JOIN_MODE_MERGE,
                2.0,
                0,
                EXTEND_SEG_POLYLINE,
                1,
                shared_poly.as_ptr(),
                2,
                0,
                ptr::null(),
                ptr::null(),
                0,
                0,
                0.0,
                0.0,
                0.0,
                out_action.as_mut_ptr(),
                out_join.as_mut_ptr(),
                shared_poly.as_mut_ptr(),
                6,
                out_needed.as_mut_ptr(),
                out_arc_dom.as_mut_ptr().cast::<f64>(),
                out_keep.as_mut_ptr(),
            )
        };
        assert_eq!(rc_in_out_overlap, ERR_ABI);

        // plan_v1: output-vs-output overlap (out_action aliased with out_join_order) -> ERR_ABI
        let rc_out_out_overlap = unsafe {
            narwhal_pure_core_extend_curve_plan_v1(
                EXTEND_END_END,
                EXTEND_STYLE_LINE,
                EXTEND_JOIN_MODE_MERGE,
                2.0,
                0,
                EXTEND_SEG_POLYLINE,
                1,
                poly.as_ptr(),
                3,
                0,
                ptr::null(),
                ptr::null(),
                0,
                0,
                0.0,
                0.0,
                0.0,
                out_action.as_mut_ptr(),
                out_action.as_mut_ptr(),
                out_pts.as_mut_ptr().cast::<f64>(),
                9,
                out_needed.as_mut_ptr(),
                out_arc_dom.as_mut_ptr().cast::<f64>(),
                out_keep.as_mut_ptr(),
            )
        };
        assert_eq!(rc_out_out_overlap, ERR_ABI);

        // check_orient_v1 with MaybeUninit output and overlap rejection
        let keep = [1.0, 2.0, 3.0];
        let orig = [0.0, 0.0, 0.0];
        let rev = [1.0, 2.0, 3.0];
        let mut out_rev = MaybeUninit::<u8>::uninit();
        let rc_orient = unsafe {
            narwhal_pure_core_extend_check_orient_v1(
                keep.as_ptr(),
                orig.as_ptr(),
                rev.as_ptr(),
                1e-6,
                out_rev.as_mut_ptr(),
            )
        };
        assert_eq!(rc_orient, OK);
        assert_eq!(unsafe { out_rev.assume_init() }, 1);

        let mut alias_pt = [1.0, 2.0, 3.0];
        let rc_orient_overlap = unsafe {
            narwhal_pure_core_extend_check_orient_v1(
                alias_pt.as_ptr(),
                orig.as_ptr(),
                rev.as_ptr(),
                1e-6,
                alias_pt.as_mut_ptr().cast::<u8>(),
            )
        };
        assert_eq!(rc_orient_overlap, ERR_ABI);
    }

    #[test]
    fn parse_join_and_yes_no_modes() {
        assert_eq!(parse_join("Merge"), Ok(ExtendJoinMode::Merge));
        assert_eq!(parse_join("  yes "), Ok(ExtendJoinMode::Yes));
        assert_eq!(parse_join("NO"), Ok(ExtendJoinMode::No));
        assert_eq!(parse_join("Maybe"), Err(ExtendError::UnknownJoin));

        // Join=Yes on a line returns JoinLine (does not merge)
        let line_yes = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Yes,
            length: 5.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Polyline,
            whole_polyline: Some(&[0.0, 0.0, 0.0, 10.0, 0.0, 0.0]),
            end_point_and_tangent: Some(([10.0, 0.0, 0.0], [1.0, 0.0, 0.0])),
            whole_arc: None,
            end_arc: None,
        })
        .unwrap();
        assert_eq!(
            line_yes,
            ExtendPlan::JoinLine {
                p0: [10.0, 0.0, 0.0],
                p1: [15.0, 0.0, 0.0],
                join_order: EXTEND_JOIN_CURVE_THEN_EXT,
            }
        );

        // Join=No on a line returns ExtLine
        let line_no = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::No,
            length: 5.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Polyline,
            whole_polyline: Some(&[0.0, 0.0, 0.0, 10.0, 0.0, 0.0]),
            end_point_and_tangent: Some(([0.0, 0.0, 0.0], [1.0, 0.0, 0.0])),
            whole_arc: None,
            end_arc: None,
        })
        .unwrap();
        assert_eq!(
            line_no,
            ExtendPlan::ExtLine {
                p0: [-5.0, 0.0, 0.0],
                p1: [0.0, 0.0, 0.0],
            }
        );

        // Join=Yes / Join=No on a whole arc returns continuation arc (JoinArc / ExtArc)
        let arc_yes = plan_extend(&ExtendInput {
            end: ExtendEnd::End,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::Yes,
            length: 2.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Arc,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: Some((4.0, 0.0, FRAC_PI_2)),
            end_arc: Some((4.0, 0.0, FRAC_PI_2)),
        })
        .unwrap();
        match arc_yes {
            ExtendPlan::JoinArc {
                lo,
                hi,
                keep_end,
                join_order,
            } => {
                approx_eq(lo, FRAC_PI_2, 1e-12);
                approx_eq(hi, FRAC_PI_2 + 0.5, 1e-12);
                assert_eq!(keep_end, ExtendEnd::Start);
                assert_eq!(join_order, EXTEND_JOIN_CURVE_THEN_EXT);
            }
            other => panic!("expected JoinArc, got {other:?}"),
        }

        let arc_no = plan_extend(&ExtendInput {
            end: ExtendEnd::Start,
            style: ExtendStyle::Natural,
            join_mode: ExtendJoinMode::No,
            length: 2.0,
            is_closed: false,
            end_seg_kind: SegmentKind::Arc,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: Some((4.0, 0.0, FRAC_PI_2)),
            end_arc: Some((4.0, 0.0, FRAC_PI_2)),
        })
        .unwrap();
        match arc_no {
            ExtendPlan::ExtArc { lo, hi, keep_end } => {
                approx_eq(lo, -0.5, 1e-12);
                approx_eq(hi, 0.0, 1e-12);
                assert_eq!(keep_end, ExtendEnd::End);
            }
            other => panic!("expected ExtArc, got {other:?}"),
        }
    }
}
