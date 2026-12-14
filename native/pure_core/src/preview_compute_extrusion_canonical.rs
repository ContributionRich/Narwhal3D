//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only canonical control-frame descriptor and vertex relocation for
//! native extrusion viewport mesh reuse.
//!
//! DISPLAY ONLY: no output from this module becomes document geometry, a new
//! exact surface, a solid recipe, or a measured solid.
//!
//! Transform conventions match `pointdisplay::apply_ride` (row-major 4x4
//! rigid affine frame) while preserving exact SDK rational `(x, y, z, w)`
//! descriptor controls without secondary unweighting and Python `round(v, 12)`
//! round-half-to-even ties.

use core::fmt::{self, Write as _};
use core::mem::size_of;
use core::ptr;

use crate::{checked_slice, raw_span_is_valid};

/// Status code: canonical rigid frame and descriptor computed.
pub const STATUS_OK: i32 = 0;
/// Status code: ordinary non-error refusal when rigid reuse is not provable
/// (e.g. degenerate path tangent, zero height, or collinear/short profile).
pub const STATUS_NOT_REUSABLE: i32 = 1;
/// Error code: null/misaligned pointer, address overflow, or overlapping output.
pub const ERR_NULL_OR_ALIGN: i32 = -1;
/// Error code: malformed input lengths, nonfinite values, unknown flags, or cap exceeded.
pub const ERR_INPUT: i32 = -2;
/// Error code: caller output buffer is smaller than required (required size written to metadata).
pub const ERR_CAPACITY: i32 = -3;

/// Direction constant for `narwhal_pure_core_extrusion_relocate_points_v1`: world -> local.
pub const DIRECTION_WORLD_TO_LOCAL: u32 = 0;
/// Direction constant for `narwhal_pure_core_extrusion_relocate_points_v1`: local -> world.
pub const DIRECTION_LOCAL_TO_WORLD: u32 = 1;

/// Number of `f64` values in a canonical frame:
/// `[ox, oy, oz, xx, xy, xz, yx, yy, yz, zx, zy, zz, height]`.
pub const FRAME_LEN: usize = 13;
/// Number of `f64` values in path geometry: `[start(3), end(3), tangent(3)]`.
pub const PATH_GEOM_LEN: usize = 9;
/// Number of `u32` values per profile header: `[degree, flags, knot_count, control_count]`.
pub const PROFILE_HEADER_STRIDE: usize = 4;

/// Extrusion flag bitmask constants.
pub const EXTRUSION_FLAG_CAPPED_BOTTOM: u32 = 1 << 0;
pub const EXTRUSION_FLAG_CAPPED_TOP: u32 = 1 << 1;
pub const EXTRUSION_FLAG_SOLID: u32 = 1 << 2;
pub const EXTRUSION_FLAG_MITERED_START: u32 = 1 << 3;
pub const EXTRUSION_FLAG_MITERED_END: u32 = 1 << 4;
const EXTRUSION_FLAGS_MASK: u32 = EXTRUSION_FLAG_CAPPED_BOTTOM
    | EXTRUSION_FLAG_CAPPED_TOP
    | EXTRUSION_FLAG_SOLID
    | EXTRUSION_FLAG_MITERED_START
    | EXTRUSION_FLAG_MITERED_END;

/// Profile flag bitmask constants.
pub const PROFILE_FLAG_RATIONAL: u32 = 1 << 0;
pub const PROFILE_FLAG_CLOSED: u32 = 1 << 1;
const PROFILE_FLAGS_MASK: u32 = PROFILE_FLAG_RATIONAL | PROFILE_FLAG_CLOSED;

/// Safety ceilings to bound allocations and reject pathological inputs.
pub const MAX_PROFILES: usize = 10_000;
pub const MAX_TOTAL_CONTROLS: usize = 2_000_000;
pub const MAX_TOTAL_KNOTS: usize = 2_000_000;
pub const MAX_RELOCATE_POINTS: usize = 10_000_000;
pub const KEY_HEADER_BYTES: usize = 24;
pub const KEY_PROFILE_HEADER_BYTES: usize = 16;

const KEY_SCHEMA_VERSION: u32 = 1;
const DEGENERATE_TOL: f64 = 1e-15;
/// Above `2^52`, every binary64 float is already an exact integer.
const EXACT_INTEGER_THRESHOLD: f64 = 4_503_599_627_370_496.0;

/// Metadata written by `narwhal_pure_core_extrusion_descriptor_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExtrusionDescriptorMeta {
    pub key_bytes: usize,
    pub total_controls: usize,
    pub total_knots: usize,
    pub rounded_height: f64,
}

/// Structured canonical profile in frame-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct CanonicalProfile {
    pub degree: u32,
    pub is_rational: bool,
    pub is_closed: bool,
    pub knots: Vec<f64>,
    pub controls: Vec<[f64; 4]>,
}

/// Complete canonical display descriptor and orthonormal frame.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrusionDescriptor {
    pub frame: [f64; FRAME_LEN],
    pub rounded_height: f64,
    pub profiles: Vec<CanonicalProfile>,
    pub key_bytes: Vec<u8>,
}

/// Result of descriptor computation distinguishing ordinary non-reusable geometry from errors.
#[derive(Clone, Debug, PartialEq)]
pub enum DescriptorOutcome {
    Reusable(ExtrusionDescriptor),
    NotReusable,
}

/// Fixed-capacity stack buffer for allocation-free exact decimal formatting.
struct StackBuf {
    buf: [u8; 64],
    len: usize,
}

impl StackBuf {
    const fn new() -> Self {
        Self {
            buf: [0u8; 64],
            len: 0,
        }
    }

    fn as_str(&self) -> Option<&str> {
        core::str::from_utf8(self.buf.get(..self.len)?).ok()
    }
}

impl fmt::Write for StackBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let end = self.len.checked_add(bytes.len()).ok_or(fmt::Error)?;
        let dst = self.buf.get_mut(self.len..end).ok_or(fmt::Error)?;
        dst.copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

/// Exact Python `round(v, 12)` round-half-to-even in binary64, normalizing `-0.0` to `+0.0`.
pub fn round_to_12(v: f64) -> Result<f64, i32> {
    if !v.is_finite() {
        return Err(ERR_INPUT);
    }
    let abs_v = v.abs();
    if abs_v < 1e-13 {
        return Ok(0.0);
    }
    if abs_v >= EXACT_INTEGER_THRESHOLD {
        return Ok(if v == 0.0 { 0.0 } else { v });
    }
    let mut sb = StackBuf::new();
    if write!(&mut sb, "{v:.12}").is_err() {
        return Err(ERR_INPUT);
    }
    let text = sb.as_str().ok_or(ERR_INPUT)?;
    let parsed = text.parse::<f64>().map_err(|_| ERR_INPUT)?;
    if !parsed.is_finite() {
        return Err(ERR_INPUT);
    }
    Ok(if parsed == 0.0 { 0.0 } else { parsed })
}

#[inline]
fn canonical_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if !len_sq.is_finite() {
        return None;
    }
    let length = len_sq.sqrt();
    if !length.is_finite() || length <= DEGENERATE_TOL {
        return None;
    }
    let out = [v[0] / length, v[1] / length, v[2] / length];
    if out.iter().all(|c| c.is_finite()) {
        Some(out)
    } else {
        None
    }
}

/// Compute the canonical orthonormal frame and value-only profile descriptor
/// from flat SDK rational controls, knots, path geometry, and flags.
#[allow(clippy::too_many_arguments)]
pub fn compute_extrusion_descriptor(
    path_geom: &[f64],
    cap_count: u32,
    extrusion_flags: u32,
    profile_headers: &[u32],
    knots: &[f64],
    controls: &[f64],
) -> Result<DescriptorOutcome, i32> {
    if path_geom.len() != PATH_GEOM_LEN || !path_geom.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    if (extrusion_flags & !EXTRUSION_FLAGS_MASK) != 0 {
        return Err(ERR_INPUT);
    }
    if !profile_headers.len().is_multiple_of(PROFILE_HEADER_STRIDE) {
        return Err(ERR_INPUT);
    }
    let profile_count = profile_headers.len() / PROFILE_HEADER_STRIDE;
    if profile_count > MAX_PROFILES {
        return Err(ERR_INPUT);
    }
    if !controls.len().is_multiple_of(4) {
        return Err(ERR_INPUT);
    }

    // Validate all profile headers and total knot/control counts upfront.
    let mut expected_knots: usize = 0;
    let mut expected_controls: usize = 0;
    for header in profile_headers.chunks_exact(PROFILE_HEADER_STRIDE) {
        let degree = *header.first().ok_or(ERR_INPUT)?;
        let flags = *header.get(1).ok_or(ERR_INPUT)?;
        let k_count = *header.get(2).ok_or(ERR_INPUT)? as usize;
        let c_count = *header.get(3).ok_or(ERR_INPUT)? as usize;
        if degree == 0 || (flags & !PROFILE_FLAGS_MASK) != 0 {
            return Err(ERR_INPUT);
        }
        expected_knots = expected_knots.checked_add(k_count).ok_or(ERR_INPUT)?;
        expected_controls = expected_controls.checked_add(c_count).ok_or(ERR_INPUT)?;
    }
    if expected_knots > MAX_TOTAL_KNOTS || expected_controls > MAX_TOTAL_CONTROLS {
        return Err(ERR_INPUT);
    }
    if knots.len() != expected_knots {
        return Err(ERR_INPUT);
    }
    let expected_control_f64s = expected_controls.checked_mul(4).ok_or(ERR_INPUT)?;
    if controls.len() != expected_control_f64s {
        return Err(ERR_INPUT);
    }
    if !knots.iter().all(|v| v.is_finite()) || !controls.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    // Ordinary non-reusable case: no profiles or first profile has fewer than 2 controls.
    if profile_count == 0 {
        return Ok(DescriptorOutcome::NotReusable);
    }
    let first_control_count = *profile_headers.get(3).ok_or(ERR_INPUT)? as usize;
    if first_control_count < 2 {
        return Ok(DescriptorOutcome::NotReusable);
    }

    let path_start = [
        *path_geom.first().ok_or(ERR_INPUT)?,
        *path_geom.get(1).ok_or(ERR_INPUT)?,
        *path_geom.get(2).ok_or(ERR_INPUT)?,
    ];
    let path_end = [
        *path_geom.get(3).ok_or(ERR_INPUT)?,
        *path_geom.get(4).ok_or(ERR_INPUT)?,
        *path_geom.get(5).ok_or(ERR_INPUT)?,
    ];
    let path_tangent = [
        *path_geom.get(6).ok_or(ERR_INPUT)?,
        *path_geom.get(7).ok_or(ERR_INPUT)?,
        *path_geom.get(8).ok_or(ERR_INPUT)?,
    ];

    let Some(z) = unit3(path_tangent) else {
        return Ok(DescriptorOutcome::NotReusable);
    };

    let origin = [
        *controls.first().ok_or(ERR_INPUT)?,
        *controls.get(1).ok_or(ERR_INPUT)?,
        *controls.get(2).ok_or(ERR_INPUT)?,
    ];

    let mut x_axis: Option<[f64; 3]> = None;
    for pt_idx in 1..first_control_count {
        let base = pt_idx.checked_mul(4).ok_or(ERR_INPUT)?;
        let pt = [
            *controls.get(base).ok_or(ERR_INPUT)?,
            *controls.get(base + 1).ok_or(ERR_INPUT)?,
            *controls.get(base + 2).ok_or(ERR_INPUT)?,
        ];
        let candidate = sub3(pt, origin);
        let normal_part = dot3(candidate, z);
        if !normal_part.is_finite() {
            return Err(ERR_INPUT);
        }
        let in_plane = [
            candidate[0] - normal_part * z[0],
            candidate[1] - normal_part * z[1],
            candidate[2] - normal_part * z[2],
        ];
        if let Some(u) = unit3(in_plane) {
            x_axis = Some(u);
            break;
        }
    }
    let Some(x) = x_axis else {
        return Ok(DescriptorOutcome::NotReusable);
    };

    // Proper right-handed frame: mirrors/non-uniform scales cannot match this
    // orthonormal construction and miss conservatively.
    let y = cross3(z, x);
    if !y.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    let delta = sub3(path_end, path_start);
    let height_sq = dot3(delta, delta);
    if !height_sq.is_finite() {
        return Err(ERR_INPUT);
    }
    let height = height_sq.sqrt();
    if !height.is_finite() {
        return Err(ERR_INPUT);
    }
    if height <= DEGENERATE_TOL {
        return Ok(DescriptorOutcome::NotReusable);
    }

    let rounded_height = round_to_12(height)?;

    let frame = [
        origin[0], origin[1], origin[2], x[0], x[1], x[2], y[0], y[1], y[2], z[0], z[1], z[2],
        height,
    ];
    if !frame.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }

    // Closed-form exact byte size of the injective binary descriptor key.
    let profile_header_bytes = profile_count
        .checked_mul(KEY_PROFILE_HEADER_BYTES)
        .ok_or(ERR_INPUT)?;
    let knot_bytes = expected_knots.checked_mul(8).ok_or(ERR_INPUT)?;
    let control_bytes = expected_controls.checked_mul(32).ok_or(ERR_INPUT)?;
    let key_len = KEY_HEADER_BYTES
        .checked_add(profile_header_bytes)
        .and_then(|n| n.checked_add(knot_bytes))
        .and_then(|n| n.checked_add(control_bytes))
        .ok_or(ERR_INPUT)?;

    let mut key_bytes = Vec::with_capacity(key_len);
    key_bytes.extend_from_slice(&KEY_SCHEMA_VERSION.to_le_bytes());
    key_bytes.extend_from_slice(&canonical_f64_bits(rounded_height).to_le_bytes());
    key_bytes.extend_from_slice(&(profile_count as u32).to_le_bytes());
    key_bytes.extend_from_slice(&cap_count.to_le_bytes());
    key_bytes.extend_from_slice(&extrusion_flags.to_le_bytes());

    let mut profiles = Vec::with_capacity(profile_count);
    let mut knot_cursor: usize = 0;
    let mut control_cursor: usize = 0;

    for header in profile_headers.chunks_exact(PROFILE_HEADER_STRIDE) {
        let degree = *header.first().ok_or(ERR_INPUT)?;
        let flags = *header.get(1).ok_or(ERR_INPUT)?;
        let k_count = *header.get(2).ok_or(ERR_INPUT)? as usize;
        let c_count = *header.get(3).ok_or(ERR_INPUT)? as usize;

        let knot_end = knot_cursor.checked_add(k_count).ok_or(ERR_INPUT)?;
        let control_end = control_cursor
            .checked_add(c_count.checked_mul(4).ok_or(ERR_INPUT)?)
            .ok_or(ERR_INPUT)?;
        let profile_knots_in = knots.get(knot_cursor..knot_end).ok_or(ERR_INPUT)?;
        let profile_controls_in = controls.get(control_cursor..control_end).ok_or(ERR_INPUT)?;
        knot_cursor = knot_end;
        control_cursor = control_end;

        key_bytes.extend_from_slice(&degree.to_le_bytes());
        key_bytes.extend_from_slice(&flags.to_le_bytes());
        key_bytes.extend_from_slice(&(k_count as u32).to_le_bytes());
        key_bytes.extend_from_slice(&(c_count as u32).to_le_bytes());

        let mut rounded_knots = Vec::with_capacity(k_count);
        for &k in profile_knots_in {
            let rk = round_to_12(k)?;
            rounded_knots.push(rk);
            key_bytes.extend_from_slice(&canonical_f64_bits(rk).to_le_bytes());
        }

        let mut canonical_controls = Vec::with_capacity(c_count);
        for ctrl in profile_controls_in.chunks_exact(4) {
            let px = *ctrl.first().ok_or(ERR_INPUT)?;
            let py = *ctrl.get(1).ok_or(ERR_INPUT)?;
            let pz = *ctrl.get(2).ok_or(ERR_INPUT)?;
            let pw = *ctrl.get(3).ok_or(ERR_INPUT)?;
            let d = sub3([px, py, pz], origin);
            let cx = round_to_12(dot3(d, x))?;
            let cy = round_to_12(dot3(d, y))?;
            let cz = round_to_12(dot3(d, z))?;
            let cw = round_to_12(pw)?;
            canonical_controls.push([cx, cy, cz, cw]);
            key_bytes.extend_from_slice(&canonical_f64_bits(cx).to_le_bytes());
            key_bytes.extend_from_slice(&canonical_f64_bits(cy).to_le_bytes());
            key_bytes.extend_from_slice(&canonical_f64_bits(cz).to_le_bytes());
            key_bytes.extend_from_slice(&canonical_f64_bits(cw).to_le_bytes());
        }

        profiles.push(CanonicalProfile {
            degree,
            is_rational: (flags & PROFILE_FLAG_RATIONAL) != 0,
            is_closed: (flags & PROFILE_FLAG_CLOSED) != 0,
            knots: rounded_knots,
            controls: canonical_controls,
        });
    }

    Ok(DescriptorOutcome::Reusable(ExtrusionDescriptor {
        frame,
        rounded_height,
        profiles,
        key_bytes,
    }))
}

/// Relocate 3D points between world coordinates and the canonical extrusion frame.
///
/// `direction == 0` (`DIRECTION_WORLD_TO_LOCAL`):
///   `d = p - origin; (dot(d, x), dot(d, y), dot(d, z))`
/// `direction == 1` (`DIRECTION_LOCAL_TO_WORLD`):
///   `origin + lx * x + ly * y + lz * z` (same row-major rigid affine convention as
///   `pointdisplay::apply_ride`).
pub fn relocate_points(direction: u32, frame: &[f64], points: &[f64]) -> Result<Vec<f64>, i32> {
    if direction != DIRECTION_WORLD_TO_LOCAL && direction != DIRECTION_LOCAL_TO_WORLD {
        return Err(ERR_INPUT);
    }
    if frame.len() != FRAME_LEN || !frame.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    if !points.len().is_multiple_of(3) {
        return Err(ERR_INPUT);
    }
    let point_count = points.len() / 3;
    if point_count > MAX_RELOCATE_POINTS {
        return Err(ERR_INPUT);
    }
    let height = *frame.get(12).ok_or(ERR_INPUT)?;
    if height <= DEGENERATE_TOL {
        return Err(ERR_INPUT);
    }

    let origin = [
        *frame.first().ok_or(ERR_INPUT)?,
        *frame.get(1).ok_or(ERR_INPUT)?,
        *frame.get(2).ok_or(ERR_INPUT)?,
    ];
    let x = [
        *frame.get(3).ok_or(ERR_INPUT)?,
        *frame.get(4).ok_or(ERR_INPUT)?,
        *frame.get(5).ok_or(ERR_INPUT)?,
    ];
    let y = [
        *frame.get(6).ok_or(ERR_INPUT)?,
        *frame.get(7).ok_or(ERR_INPUT)?,
        *frame.get(8).ok_or(ERR_INPUT)?,
    ];
    let z = [
        *frame.get(9).ok_or(ERR_INPUT)?,
        *frame.get(10).ok_or(ERR_INPUT)?,
        *frame.get(11).ok_or(ERR_INPUT)?,
    ];

    let mut out = Vec::with_capacity(points.len());
    for pt in points.chunks_exact(3) {
        let px = *pt.first().ok_or(ERR_INPUT)?;
        let py = *pt.get(1).ok_or(ERR_INPUT)?;
        let pz = *pt.get(2).ok_or(ERR_INPUT)?;
        if !px.is_finite() || !py.is_finite() || !pz.is_finite() {
            return Err(ERR_INPUT);
        }
        let mapped = if direction == DIRECTION_WORLD_TO_LOCAL {
            let d = sub3([px, py, pz], origin);
            [dot3(d, x), dot3(d, y), dot3(d, z)]
        } else {
            [
                origin[0] + px * x[0] + py * y[0] + pz * z[0],
                origin[1] + px * x[1] + py * y[1] + pz * z[1],
                origin[2] + px * x[2] + py * y[2] + pz * z[2],
            ]
        };
        if !mapped.iter().all(|v| v.is_finite()) {
            return Err(ERR_INPUT);
        }
        out.extend_from_slice(&mapped);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// FFI byte-span aliasing checks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ByteSpan {
    start: usize,
    end: usize,
}

impl ByteSpan {
    fn from_typed<T>(ptr: *const T, len: usize) -> Option<Self> {
        if len == 0 {
            return Some(Self { start: 0, end: 0 });
        }
        if !raw_span_is_valid(ptr, len) {
            return None;
        }
        let bytes = len.checked_mul(size_of::<T>())?;
        let start = ptr as usize;
        let end = start.checked_add(bytes)?;
        Some(Self { start, end })
    }

    fn is_empty(self) -> bool {
        self.start == self.end
    }

    fn overlaps(self, other: Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.start < other.end && other.start < self.end
    }
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Compute the canonical frame and injective descriptor key for a native extrusion.
///
/// Supports two-pass sizing: when `frame_capacity < 13` or `key_capacity < key_bytes`,
/// writes required sizes into `*meta_out` and returns `ERR_CAPACITY` (-3) without
/// modifying `frame_out` or `key_out`.
///
/// # Safety
///
/// All non-empty input buffers (`path_geom`, `profile_headers`, `knots`, `controls`)
/// must point to valid, aligned, initialized memory for the duration of the call.
/// All output pointers (`frame_out`, `key_out`, `meta_out`) must point to valid,
/// aligned, writable, non-overlapping caller-owned storage (uninitialized output
/// buffers such as `MaybeUninit` are supported).
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_extrusion_descriptor_v1(
    path_geom: *const f64,
    path_geom_len: usize,
    cap_count: u32,
    extrusion_flags: u32,
    profile_headers: *const u32,
    profile_count: usize,
    knots: *const f64,
    knot_len: usize,
    controls: *const f64,
    control_len: usize,
    frame_out: *mut f64,
    frame_capacity: usize,
    key_out: *mut u8,
    key_capacity: usize,
    meta_out: *mut ExtrusionDescriptorMeta,
) -> i32 {
    if !raw_span_is_valid(meta_out.cast_const(), 1) {
        return ERR_NULL_OR_ALIGN;
    }
    let Some(header_len) = profile_count.checked_mul(PROFILE_HEADER_STRIDE) else {
        return ERR_INPUT;
    };

    let Some(path_span) = ByteSpan::from_typed(path_geom, path_geom_len) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(header_span) = ByteSpan::from_typed(profile_headers, header_len) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(knot_span) = ByteSpan::from_typed(knots, knot_len) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(control_span) = ByteSpan::from_typed(controls, control_len) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(meta_span) = ByteSpan::from_typed(meta_out.cast_const(), 1) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(frame_span) = ByteSpan::from_typed(frame_out.cast_const(), frame_capacity) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(key_span) = ByteSpan::from_typed(key_out.cast_const(), key_capacity) else {
        return ERR_NULL_OR_ALIGN;
    };

    let input_spans = [path_span, header_span, knot_span, control_span];
    if input_spans.iter().any(|s| meta_span.overlaps(*s))
        || input_spans
            .iter()
            .any(|s| frame_span.overlaps(*s) || key_span.overlaps(*s))
        || frame_span.overlaps(key_span)
        || frame_span.overlaps(meta_span)
        || key_span.overlaps(meta_span)
    {
        return ERR_NULL_OR_ALIGN;
    }

    let Some(path_slice) = (unsafe { checked_slice(path_geom, path_geom_len) }) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(header_slice) = (unsafe { checked_slice(profile_headers, header_len) }) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(knot_slice) = (unsafe { checked_slice(knots, knot_len) }) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(control_slice) = (unsafe { checked_slice(controls, control_len) }) else {
        return ERR_NULL_OR_ALIGN;
    };

    let desc = match compute_extrusion_descriptor(
        path_slice,
        cap_count,
        extrusion_flags,
        header_slice,
        knot_slice,
        control_slice,
    ) {
        Ok(DescriptorOutcome::Reusable(d)) => d,
        Ok(DescriptorOutcome::NotReusable) => {
            unsafe {
                ptr::write(meta_out, ExtrusionDescriptorMeta::default());
            }
            return STATUS_NOT_REUSABLE;
        }
        Err(code) => return code,
    };

    let meta = ExtrusionDescriptorMeta {
        key_bytes: desc.key_bytes.len(),
        total_controls: control_len / 4,
        total_knots: knot_len,
        rounded_height: desc.rounded_height,
    };

    if frame_capacity < FRAME_LEN || key_capacity < desc.key_bytes.len() {
        unsafe {
            ptr::write(meta_out, meta);
        }
        return ERR_CAPACITY;
    }

    if !raw_span_is_valid(frame_out.cast_const(), FRAME_LEN)
        || !raw_span_is_valid(key_out.cast_const(), desc.key_bytes.len())
    {
        return ERR_NULL_OR_ALIGN;
    }

    // SAFETY: `frame_out`, `key_out`, and `meta_out` have been validated for
    // non-null, alignment, non-wrapping byte spans, sufficient capacity, and
    // pairwise disjointness from all inputs and from each other. Writing via
    // `ptr::copy_nonoverlapping` and `ptr::write` supports uninitialized
    // (`MaybeUninit`) caller output storage without forming `&mut [T]`.
    unsafe {
        ptr::copy_nonoverlapping(desc.frame.as_ptr(), frame_out, FRAME_LEN);
        if !desc.key_bytes.is_empty() {
            ptr::copy_nonoverlapping(desc.key_bytes.as_ptr(), key_out, desc.key_bytes.len());
        }
        ptr::write(meta_out, meta);
    }
    STATUS_OK
}

/// Relocate 3D points between world coordinates and canonical extrusion frame coordinates.
///
/// Supports two-pass sizing: when `out_point_capacity < point_count`, writes `point_count`
/// to `*out_point_count` and returns `ERR_CAPACITY` (-3) without modifying `points_out`.
///
/// # Safety
///
/// All non-empty input buffers (`frame13`, `points_in`) must point to valid, aligned,
/// initialized memory for the duration of the call. All output pointers (`points_out`,
/// `out_point_count`) must point to valid, aligned, writable, non-overlapping
/// caller-owned storage (uninitialized output buffers such as `MaybeUninit` are
/// supported).
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_extrusion_relocate_points_v1(
    direction: u32,
    frame13: *const f64,
    frame_len: usize,
    points_in: *const f64,
    point_count: usize,
    points_out: *mut f64,
    out_point_capacity: usize,
    out_point_count: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_point_count.cast_const(), 1) {
        return ERR_NULL_OR_ALIGN;
    }
    let Some(in_f64_len) = point_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(out_cap_f64_len) = out_point_capacity.checked_mul(3) else {
        return ERR_INPUT;
    };

    let Some(frame_span) = ByteSpan::from_typed(frame13, frame_len) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(in_span) = ByteSpan::from_typed(points_in, in_f64_len) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(count_span) = ByteSpan::from_typed(out_point_count.cast_const(), 1) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(out_span) = ByteSpan::from_typed(points_out.cast_const(), out_cap_f64_len) else {
        return ERR_NULL_OR_ALIGN;
    };

    if count_span.overlaps(frame_span)
        || count_span.overlaps(in_span)
        || out_span.overlaps(frame_span)
        || out_span.overlaps(in_span)
        || out_span.overlaps(count_span)
    {
        return ERR_NULL_OR_ALIGN;
    }

    let Some(frame_slice) = (unsafe { checked_slice(frame13, frame_len) }) else {
        return ERR_NULL_OR_ALIGN;
    };
    let Some(in_slice) = (unsafe { checked_slice(points_in, in_f64_len) }) else {
        return ERR_NULL_OR_ALIGN;
    };

    let relocated = match relocate_points(direction, frame_slice, in_slice) {
        Ok(v) => v,
        Err(code) => return code,
    };

    if out_point_capacity < point_count {
        unsafe {
            ptr::write(out_point_count, point_count);
        }
        return ERR_CAPACITY;
    }

    if relocated.len() != in_f64_len {
        return ERR_INPUT;
    }

    if in_f64_len > 0 {
        if !raw_span_is_valid(points_out.cast_const(), in_f64_len) {
            return ERR_NULL_OR_ALIGN;
        }
        // SAFETY: `points_out` and `out_point_count` are validated for non-null,
        // alignment, non-wrapping byte spans, sufficient capacity, and pairwise
        // disjointness from all inputs and each other. `relocated.len() == in_f64_len`.
        // Using `ptr::copy_nonoverlapping` and `ptr::write` supports uninitialized
        // (`MaybeUninit`) caller output storage without forming `&mut [T]`.
        unsafe {
            ptr::copy_nonoverlapping(relocated.as_ptr(), points_out, in_f64_len);
        }
    }
    unsafe {
        ptr::write(out_point_count, point_count);
    }
    STATUS_OK
}
