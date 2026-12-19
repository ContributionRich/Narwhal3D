//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure Rust projection helpers for the `Project` command:
//! - Direction resolution (`CPlaneZ` vs `View`) and plane-angle validation.
//! - `OutputLayer` target resolution (`Current`, `Input`, `TargetObject`, and
//!   case-insensitive named layer lookup).
//! - Exact rational NURBS surface evaluation and ray-surface projection of
//!   control points / single points for `Project` `Loose=Yes`.
//! - Exact Euclidean deviation measurement between a projected NURBS curve and
//!   a target NURBS surface.
//!
//! All FFI entry points validate pointer alignment, span bounds, finiteness,
//! and buffer disjointness before touching caller-owned output buffers.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

/// Minimum `|d · n|` for unit direction `d` and unit plane normal `n`.
/// Dimensionless numerical-degeneracy guard matching `narwhal3d/project.py`.
pub const MIN_DIRECTION_COSINE: f64 = 1e-12;

/// Direction mode constants for the C ABI.
pub const DIR_MODE_CPLANE_Z: u8 = 0;
pub const DIR_MODE_VIEW: u8 = 1;

/// C ABI status codes.
pub const OK: i32 = 0;
pub const ERR_SHORT_BUFFER: i32 = 1;
pub const ERR_NEEDS_TARGET: i32 = 1;
pub const ERR_UNKNOWN_LAYER: i32 = 2;
pub const ERR_INVALID: i32 = -1;
pub const ERR_NO_VIEW_CAMERA: i32 = -2;
pub const ERR_PARALLEL_TO_PLANE: i32 = -3;
pub const ERR_MISS: i32 = -4;
pub const ERR_DEGENERATE: i32 = -5;
pub const ERR_ZERO_NORMAL: i32 = -6;
pub const ERR_ZERO_DIRECTION: i32 = -7;
pub const ERR_PERSPECTIVE_VIEW: i32 = -8;

/// OURS: Conservative admission caps to bound pure-core allocations against
/// malformed or hostile inputs.
pub const MAX_LAYER_NAME_BYTES: usize = 1024 * 1024;
pub const MAX_POINTS: usize = 65_536;
pub const MAX_CVS_PER_DIR: usize = 4_096;
pub const MAX_TOTAL_SURFACE_CVS: usize = 262_144;
pub const MAX_DEGREE: usize = 16;
pub const MAX_SAMPLES: usize = 4_096;
pub const MAX_TRIM_LOOPS: usize = 256;
pub const MAX_TRIM_LOOP_PTS: usize = 65_536;
pub const MAX_BREP_FACES: usize = 4_096;
pub const MAX_TRIM_EDGES: usize = 65_536;
const MAX_TRIM_SUBDIV_DEPTH: u32 = 18;

/// Per-point status codes returned by `narwhal_pure_core_project_points_brep_faces_v1`.
pub const TRIM_STATUS_MISS: u8 = 0;
pub const TRIM_STATUS_HIT: u8 = 1;
pub const TRIM_STATUS_OUTSIDE_TRIM: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionMode {
    CPlaneZ,
    View,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionError {
    InvalidInput,
    NoViewCamera,
    ParallelToPlane,
    PerspectiveView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputLayerError {
    NeedsTargetObject,
    UnknownLayer,
    InvalidInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceProjectError {
    InvalidInput,
    Miss { point_index: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneProjectError {
    InvalidInput,
    ZeroNormal,
    ZeroDirection,
    ParallelToPlane,
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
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
fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v.iter().all(|c| c.is_finite()) {
        return None;
    }
    let len = norm3(v);
    if !len.is_finite() || len <= 1e-15 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Build an orthonormal basis `(e1, e2)` perpendicular to unit vector `d`.
fn ortho_basis(d: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let ref_axis = if d[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let e1 = unit3(cross3(d, ref_axis)).unwrap_or([0.0, 1.0, 0.0]);
    let e2 = cross3(d, e1);
    (e1, e2)
}

/// Compute the exact 4x4 row-major affine projection matrix onto the plane
/// `(origin, normal)` along `direction` (or along `normal` when `None`).
///
/// Algebra for unit normal `n`, plane origin `o`, and unit direction `d` with
/// `k = d · n`:
///
/// `P(x) = x - ((x - o) · n / k) * d = A x + b`
/// `A = I - (1 / k) * d * n^T`, `b = ((o · n) / k) * d`.
pub fn plane_projection_matrix(
    origin: [f64; 3],
    normal: [f64; 3],
    direction: Option<[f64; 3]>,
) -> Result<[f64; 16], PlaneProjectError> {
    if !origin.iter().all(|c| c.is_finite()) || !normal.iter().all(|c| c.is_finite()) {
        return Err(PlaneProjectError::InvalidInput);
    }
    let n = unit3(normal).ok_or(PlaneProjectError::ZeroNormal)?;
    let d = match direction {
        None => n,
        Some(raw) => {
            if !raw.iter().all(|c| c.is_finite()) {
                return Err(PlaneProjectError::InvalidInput);
            }
            unit3(raw).ok_or(PlaneProjectError::ZeroDirection)?
        }
    };
    let k = dot3(d, n);
    if !k.is_finite() {
        return Err(PlaneProjectError::InvalidInput);
    }
    if k.abs() < MIN_DIRECTION_COSINE {
        return Err(PlaneProjectError::ParallelToPlane);
    }
    let on = dot3(origin, n);
    let on_over_k = on / k;
    let mut m = [0.0_f64; 16];
    for i in 0..3 {
        for j in 0..3 {
            let delta = if i == j { 1.0 } else { 0.0 };
            m[i * 4 + j] = delta - d[i] * n[j] / k;
        }
        m[i * 4 + 3] = on_over_k * d[i];
    }
    m[15] = 1.0;
    if !m.iter().all(|v| v.is_finite()) {
        return Err(PlaneProjectError::InvalidInput);
    }
    Ok(m)
}

/// Project a single 3D point onto the plane `(origin, normal)` along
/// `direction` (or along `normal` when `None`).
pub fn project_point_to_plane(
    point: [f64; 3],
    origin: [f64; 3],
    normal: [f64; 3],
    direction: Option<[f64; 3]>,
) -> Result<[f64; 3], PlaneProjectError> {
    if !point.iter().all(|c| c.is_finite())
        || !origin.iter().all(|c| c.is_finite())
        || !normal.iter().all(|c| c.is_finite())
    {
        return Err(PlaneProjectError::InvalidInput);
    }
    let n = unit3(normal).ok_or(PlaneProjectError::ZeroNormal)?;
    let d = match direction {
        None => n,
        Some(raw) => {
            if !raw.iter().all(|c| c.is_finite()) {
                return Err(PlaneProjectError::InvalidInput);
            }
            unit3(raw).ok_or(PlaneProjectError::ZeroDirection)?
        }
    };
    let k = dot3(d, n);
    if !k.is_finite() {
        return Err(PlaneProjectError::InvalidInput);
    }
    if k.abs() < MIN_DIRECTION_COSINE {
        return Err(PlaneProjectError::ParallelToPlane);
    }
    let s = dot3(sub3(point, origin), n) / k;
    let out = [
        point[0] - s * d[0],
        point[1] - s * d[1],
        point[2] - s * d[2],
    ];
    if !out.iter().all(|c| c.is_finite()) {
        return Err(PlaneProjectError::InvalidInput);
    }
    Ok(out)
}

/// Compute pre/post-projection bounding-box diagonals and whether projection
/// collapsed the curve to a point within `tolerance`.
///
/// Only a curve that the projection collapses is flagged: a curve already
/// smaller than `tolerance` lying flat in the plane projects to the same size
/// and is NOT flagged as collapsed.
pub fn check_bbox_collapse(
    before_min: [f64; 3],
    before_max: [f64; 3],
    after_min: [f64; 3],
    after_max: [f64; 3],
    tolerance: f64,
) -> Option<(f64, f64, bool)> {
    if !tolerance.is_finite()
        || tolerance < 0.0
        || !before_min.iter().all(|c| c.is_finite())
        || !before_max.iter().all(|c| c.is_finite())
        || !after_min.iter().all(|c| c.is_finite())
        || !after_max.iter().all(|c| c.is_finite())
    {
        return None;
    }
    let before = norm3(sub3(before_max, before_min));
    let after = norm3(sub3(after_max, after_min));
    if !before.is_finite() || !after.is_finite() {
        return None;
    }
    let collapsed = after <= tolerance && (before > tolerance || after <= before * 1e-6);
    Some((before, after, collapsed))
}

/// Compute the ambiguity separation figure (`2 * distance`, approximate ring
/// diameter for an axis query) when a closest-point foot is flagged ambiguous.
pub fn pull_foot_ambiguity(distance: f64, ambiguous: bool) -> Option<Option<f64>> {
    if !distance.is_finite() || distance < 0.0 {
        return None;
    }
    if !ambiguous {
        return Some(None);
    }
    let sep = 2.0 * distance;
    if !sep.is_finite() {
        return None;
    }
    Some(Some(sep))
}

/// Generate `samples + 1` uniformly spaced parameter values over `[t0, t1]`.
pub fn pull_sample_params(t0: f64, t1: f64, samples: usize) -> Option<Vec<f64>> {
    if !t0.is_finite() || !t1.is_finite() || t1 < t0 || !(1..=MAX_SAMPLES).contains(&samples) {
        return None;
    }
    let span = t1 - t0;
    if !span.is_finite() {
        return None;
    }
    let mut out = Vec::with_capacity(samples + 1);
    let denom = samples as f64;
    for i in 0..=samples {
        let t = t0 + span * (i as f64) / denom;
        if !t.is_finite() {
            return None;
        }
        out.push(t);
    }
    Some(out)
}

/// Scan the coarse subset (`step0 = max(1, samples / 16)`) of a sampled pull
/// locus for an ambiguous closest-point foot.
///
/// Returns `Ok(Some((index, t, separation)))` on the first ambiguous coarse
/// sample, or `Ok(None)` when every coarse sample has a unique foot.
pub fn pull_check_locus_ambiguity(
    params: &[f64],
    distances: &[f64],
    ambiguous_flags: &[u8],
) -> Option<Option<(usize, f64, f64)>> {
    if params.len() < 2
        || params.len() != distances.len()
        || params.len() != ambiguous_flags.len()
        || params.len() - 1 > MAX_SAMPLES
    {
        return None;
    }
    for i in 0..params.len() {
        if !params[i].is_finite()
            || !distances[i].is_finite()
            || distances[i] < 0.0
            || ambiguous_flags[i] > 1
        {
            return None;
        }
    }
    let samples = params.len() - 1;
    let step0 = (samples / 16).max(1);
    let mut k = 0;
    while k <= samples {
        if ambiguous_flags[k] == 1 {
            let sep = 2.0 * distances[k];
            if !sep.is_finite() {
                return None;
            }
            return Some(Some((k, params[k], sep)));
        }
        k += step0;
    }
    Some(None)
}

/// Compute worst Euclidean deviation across a pull fit's sampled locus and
/// decide whether it meets `tolerance`.
pub fn pull_evaluate_deviations(deviations: &[f64], tolerance: f64) -> Option<(f64, bool)> {
    if deviations.is_empty() || !tolerance.is_finite() || tolerance < 0.0 {
        return None;
    }
    let mut max_dev = 0.0_f64;
    for &d in deviations {
        if !d.is_finite() || d < 0.0 {
            return None;
        }
        if d > max_dev {
            max_dev = d;
        }
    }
    Some((max_dev, max_dev <= tolerance))
}

/// Resolve and validate the projection direction for `Project`.
///
/// - `DirectionMode::CPlaneZ` returns the unit `cplane_normal`.
/// - `DirectionMode::View` requires `view_dir = Some(...)`, normalizes it, and
///   when `check_plane_angle` is true verifies `|d · n| >= MIN_DIRECTION_COSINE`.
/// - `DirectionMode::View` refuses perspective viewports by name (`OURS:` the
///   reference documentation does not define a single view direction for a
///   perspective viewport, so it is refused rather than silently parallel).
pub fn resolve_project_direction(
    mode: DirectionMode,
    cplane_normal: [f64; 3],
    view_dir: Option<[f64; 3]>,
    check_plane_angle: bool,
    is_perspective: bool,
) -> Result<[f64; 3], DirectionError> {
    let n = unit3(cplane_normal).ok_or(DirectionError::InvalidInput)?;
    match mode {
        DirectionMode::CPlaneZ => Ok(n),
        DirectionMode::View => {
            if is_perspective {
                return Err(DirectionError::PerspectiveView);
            }
            let raw = view_dir.ok_or(DirectionError::NoViewCamera)?;
            let d = unit3(raw).ok_or(DirectionError::InvalidInput)?;
            if check_plane_angle && dot3(d, n).abs() < MIN_DIRECTION_COSINE {
                return Err(DirectionError::ParallelToPlane);
            }
            Ok(d)
        }
    }
}

/// Resolve `Project` `OutputLayer` across `Current`, `Input`, `TargetObject`,
/// and optional named document layers.
///
/// - `"Current"` -> `Ok(None)` (caller uses document's active current layer).
/// - `"Input"` -> `Ok(input_layer)` (non-negative index required when present).
/// - `"TargetObject"` -> `Ok(Some(target_layer))` when a target surface is
///   present, else `Err(OutputLayerError::NeedsTargetObject)`.
/// - Any other non-empty string is matched case-insensitively against
///   `layer_names` (document layer table order); returns `Ok(Some(index))` or
///   `Err(OutputLayerError::UnknownLayer)`.
///
/// `OURS:` Named layer routing is resolved case-insensitively against the
/// document layer table in ascending index order, matching Narwhal 3D's
/// case-insensitive object/layer name lookup policy.
pub fn resolve_project_output_layer_v2(
    mode: &str,
    input_layer: Option<i32>,
    target_layer: Option<i32>,
    layer_names: &[&str],
) -> Result<Option<i32>, OutputLayerError> {
    if mode.is_empty() {
        return Err(OutputLayerError::UnknownLayer);
    }
    match mode {
        "Current" => Ok(None),
        "Input" => match input_layer {
            None => Ok(None),
            Some(idx) if idx >= 0 => Ok(Some(idx)),
            Some(_) => Err(OutputLayerError::InvalidInput),
        },
        "TargetObject" => match target_layer {
            None => Err(OutputLayerError::NeedsTargetObject),
            Some(idx) if idx >= 0 => Ok(Some(idx)),
            Some(_) => Err(OutputLayerError::InvalidInput),
        },
        other => {
            let needle = other.to_lowercase();
            for (idx, &name) in layer_names.iter().enumerate() {
                if name.to_lowercase() == needle {
                    let narrowed =
                        i32::try_from(idx).map_err(|_| OutputLayerError::InvalidInput)?;
                    return Ok(Some(narrowed));
                }
            }
            Err(OutputLayerError::UnknownLayer)
        }
    }
}

/// Validate an `Offset` `OutputLayer` choice (`"Current"` or `"Input"` only).
pub fn validate_offset_output_layer(mode: &str) -> Result<&'static str, OutputLayerError> {
    match mode {
        "Current" => Ok("Current"),
        "Input" => Ok("Input"),
        _ => Err(OutputLayerError::UnknownLayer),
    }
}

/// Portable sticky `OutputLayer` state for `Offset` (`"Current"` initially).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffsetOutputLayerSticky {
    current: &'static str,
}

impl OffsetOutputLayerSticky {
    /// Create a sticky `OutputLayer` state initialized to `"Current"`.
    pub const fn new() -> Self {
        Self { current: "Current" }
    }

    /// Return the currently remembered `OutputLayer` value.
    pub fn current(&self) -> &'static str {
        self.current
    }

    /// Validate and store a new `OutputLayer` value, keeping the prior value on error.
    pub fn set(&mut self, mode: &str) -> Result<&'static str, OutputLayerError> {
        let valid = validate_offset_output_layer(mode)?;
        self.current = valid;
        Ok(valid)
    }

    /// Resolve the effective output layer for `Offset` from the remembered sticky mode.
    pub fn resolve(
        &self,
        cap_active: bool,
        output_layer_explicit: bool,
        input_layer: Option<i32>,
    ) -> Result<Option<i32>, OutputLayerError> {
        resolve_offset_output_layer(self.current, cap_active, output_layer_explicit, input_layer)
    }
}

impl Default for OffsetOutputLayerSticky {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolve `Offset` `OutputLayer` (`"Current"` or `"Input"`), delegating layer
/// routing to [`resolve_project_output_layer_v2`].
///
/// When `cap_active` is true and the user did not explicitly set `OutputLayer`
/// in the active command (`!output_layer_explicit`), `Cap=Flat|Round` defaults
/// output placement to `"Input"`.
pub fn resolve_offset_output_layer(
    mode: &str,
    cap_active: bool,
    output_layer_explicit: bool,
    input_layer: Option<i32>,
) -> Result<Option<i32>, OutputLayerError> {
    let valid_mode = validate_offset_output_layer(mode)?;
    let effective_mode = if cap_active && !output_layer_explicit {
        "Input"
    } else {
        valid_mode
    };
    resolve_project_output_layer_v2(effective_mode, input_layer, None, &[])
}

/// Resolve output layers for a batch of input curves under `Offset` `OutputLayer`.
pub fn resolve_offset_output_layers(
    mode: &str,
    cap_active: bool,
    output_layer_explicit: bool,
    input_layers: &[Option<i32>],
) -> Result<Vec<Option<i32>>, OutputLayerError> {
    if input_layers.len() > MAX_POINTS {
        return Err(OutputLayerError::InvalidInput);
    }
    let _ = validate_offset_output_layer(mode)?;
    let mut out = Vec::with_capacity(input_layers.len());
    for &inp in input_layers {
        out.push(resolve_offset_output_layer(
            mode,
            cap_active,
            output_layer_explicit,
            inp,
        )?);
    }
    Ok(out)
}

/// Resolve output layer assignments for `copy_count` curves produced from one
/// input (e.g. `BothSides=Yes` producing two curves on the same chosen layer).
pub fn resolve_offset_output_layer_copies(
    mode: &str,
    cap_active: bool,
    output_layer_explicit: bool,
    input_layer: Option<i32>,
    copy_count: usize,
) -> Result<Vec<Option<i32>>, OutputLayerError> {
    if copy_count > MAX_POINTS {
        return Err(OutputLayerError::InvalidInput);
    }
    let resolved =
        resolve_offset_output_layer(mode, cap_active, output_layer_explicit, input_layer)?;
    Ok(vec![resolved; copy_count])
}

// ---------------------------------------------------------------------------
// Exact rational NURBS curve and surface evaluation (openNURBS knot convention)
// ---------------------------------------------------------------------------

/// Validate an openNURBS knot vector of length `n + degree - 1` and expand it
/// to the standard Cox-de Boor knot vector of length `n + degree + 1`.
fn expand_opennurbs_knots(knots: &[f64], n: usize, degree: usize) -> Option<Vec<f64>> {
    if degree == 0 || degree > MAX_DEGREE || n <= degree || n > MAX_CVS_PER_DIR {
        return None;
    }
    let expected = n.checked_add(degree)?.checked_sub(1)?;
    if knots.len() != expected {
        return None;
    }
    if !knots.iter().all(|k| k.is_finite()) {
        return None;
    }
    if !knots.windows(2).all(|w| w[0] <= w[1]) {
        return None;
    }
    let t0 = knots[degree - 1];
    let t1 = knots[n - 1];
    if t1 <= t0 {
        return None;
    }
    let mut full = Vec::with_capacity(expected + 2);
    full.push(knots[0]);
    full.extend_from_slice(knots);
    full.push(*knots.last()?);
    Some(full)
}

/// Find span index `span` in `[degree, n - 1]` for parameter `u` in `[full[degree], full[n]]`.
fn find_span(n: usize, degree: usize, u: f64, full_knots: &[f64]) -> usize {
    if u >= full_knots[n] {
        return n - 1;
    }
    let mut low = degree;
    let mut high = n;
    let mut mid = (low + high) / 2;
    while u < full_knots[mid] || u >= full_knots[mid + 1] {
        if u < full_knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid
}

/// Compute non-vanishing B-spline basis values `N[0..=p]` and first derivatives
/// `dN[0..=p]` at parameter `u` in span `span` (Algorithm A2.3, Piegl & Tiller).
fn basis_and_first_deriv(
    span: usize,
    u: f64,
    p: usize,
    full_knots: &[f64],
) -> ([f64; MAX_DEGREE + 1], [f64; MAX_DEGREE + 1]) {
    let mut ndu = [[0.0_f64; MAX_DEGREE + 1]; MAX_DEGREE + 1];
    let mut left = [0.0_f64; MAX_DEGREE + 1];
    let mut right = [0.0_f64; MAX_DEGREE + 1];
    ndu[0][0] = 1.0;

    for j in 1..=p {
        left[j] = u - full_knots[span + 1 - j];
        right[j] = full_knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let temp = if ndu[j][r] != 0.0 {
                ndu[r][j - 1] / ndu[j][r]
            } else {
                0.0
            };
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }

    let mut n0 = [0.0_f64; MAX_DEGREE + 1];
    let mut n1 = [0.0_f64; MAX_DEGREE + 1];
    for j in 0..=p {
        n0[j] = ndu[j][p];
    }

    if p == 0 {
        return (n0, n1);
    }

    // First derivative: dN_{i,p}/du = p * (N_{i,p-1}/(u_{i+p}-u_i) - N_{i+1,p-1}/(u_{i+p+1}-u_{i+1}))
    let pf = p as f64;
    for r in 0..=p {
        let mut d = 0.0;
        if r >= 1 {
            let denom = ndu[p][r - 1];
            if denom != 0.0 {
                d += ndu[r - 1][p - 1] / denom;
            }
        }
        if r < p {
            let denom = ndu[p][r];
            if denom != 0.0 {
                d -= ndu[r][p - 1] / denom;
            }
        }
        n1[r] = pf * d;
    }
    (n0, n1)
}

/// Validated rational NURBS surface (unweighted `[x, y, z, w]` control points in
/// row-major `(i * cv_v + j)` order).
pub struct NurbsSurfaceData<'a> {
    pub degree_u: usize,
    pub degree_v: usize,
    pub cv_u: usize,
    pub cv_v: usize,
    pub full_knots_u: Vec<f64>,
    pub full_knots_v: Vec<f64>,
    pub cvs: &'a [f64],
}

impl<'a> NurbsSurfaceData<'a> {
    pub fn new(
        degree_u: usize,
        degree_v: usize,
        cv_u: usize,
        cv_v: usize,
        knots_u: &[f64],
        knots_v: &[f64],
        cvs: &'a [f64],
    ) -> Option<Self> {
        let total_cvs = cv_u.checked_mul(cv_v)?;
        if total_cvs == 0 || total_cvs > MAX_TOTAL_SURFACE_CVS {
            return None;
        }
        if cvs.len() != total_cvs.checked_mul(4)? {
            return None;
        }
        if !cvs.iter().all(|v| v.is_finite()) {
            return None;
        }
        if !cvs.chunks_exact(4).all(|p| p[3] > 0.0) {
            return None;
        }
        let full_knots_u = expand_opennurbs_knots(knots_u, cv_u, degree_u)?;
        let full_knots_v = expand_opennurbs_knots(knots_v, cv_v, degree_v)?;
        Some(Self {
            degree_u,
            degree_v,
            cv_u,
            cv_v,
            full_knots_u,
            full_knots_v,
            cvs,
        })
    }

    #[inline]
    pub fn domain_u(&self) -> (f64, f64) {
        (
            self.full_knots_u[self.degree_u],
            self.full_knots_u[self.cv_u],
        )
    }

    #[inline]
    pub fn domain_v(&self) -> (f64, f64) {
        (
            self.full_knots_v[self.degree_v],
            self.full_knots_v[self.cv_v],
        )
    }

    /// Evaluate `(S(u, v), Su(u, v), Sv(u, v))` using exact rational quotient rule.
    pub fn eval_with_derivs(&self, u: f64, v: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
        let (u0, u1) = self.domain_u();
        let (v0, v1) = self.domain_v();
        let uc = u.clamp(u0, u1);
        let vc = v.clamp(v0, v1);

        let su = find_span(self.cv_u, self.degree_u, uc, &self.full_knots_u);
        let sv = find_span(self.cv_v, self.degree_v, vc, &self.full_knots_v);
        let (nu, dnu) = basis_and_first_deriv(su, uc, self.degree_u, &self.full_knots_u);
        let (nv, dnv) = basis_and_first_deriv(sv, vc, self.degree_v, &self.full_knots_v);

        let mut a = [0.0_f64; 3];
        let mut au = [0.0_f64; 3];
        let mut av = [0.0_f64; 3];
        let mut w = 0.0_f64;
        let mut wu = 0.0_f64;
        let mut wv = 0.0_f64;

        for ku in 0..=self.degree_u {
            let ci = su - self.degree_u + ku;
            let bu = nu[ku];
            let dbu = dnu[ku];
            for kv in 0..=self.degree_v {
                let cj = sv - self.degree_v + kv;
                let bv = nv[kv];
                let dbv = dnv[kv];

                let base = (ci * self.cv_v + cj) * 4;
                let px = self.cvs[base];
                let py = self.cvs[base + 1];
                let pz = self.cvs[base + 2];
                let pw = self.cvs[base + 3];

                let b00 = bu * bv * pw;
                let b10 = dbu * bv * pw;
                let b01 = bu * dbv * pw;

                a[0] += b00 * px;
                a[1] += b00 * py;
                a[2] += b00 * pz;
                w += b00;

                au[0] += b10 * px;
                au[1] += b10 * py;
                au[2] += b10 * pz;
                wu += b10;

                av[0] += b01 * px;
                av[1] += b01 * py;
                av[2] += b01 * pz;
                wv += b01;
            }
        }

        let inv_w = if w > 0.0 { 1.0 / w } else { 1.0 };
        let s = [a[0] * inv_w, a[1] * inv_w, a[2] * inv_w];
        let du = [
            (au[0] - s[0] * wu) * inv_w,
            (au[1] - s[1] * wu) * inv_w,
            (au[2] - s[2] * wu) * inv_w,
        ];
        let dv = [
            (av[0] - s[0] * wv) * inv_w,
            (av[1] - s[1] * wv) * inv_w,
            (av[2] - s[2] * wv) * inv_w,
        ];
        (s, du, dv)
    }

    #[inline]
    pub fn eval_point(&self, u: f64, v: f64) -> [f64; 3] {
        self.eval_with_derivs(u, v).0
    }
}

/// Evaluate a rational NURBS curve (openNURBS knots, unweighted `[x, y, z, w]` CVs).
pub fn eval_nurbs_curve(degree: usize, full_knots: &[f64], cvs: &[f64], u: f64) -> [f64; 3] {
    let n = cvs.len() / 4;
    let uc = u.clamp(full_knots[degree], full_knots[n]);
    let span = find_span(n, degree, uc, full_knots);
    let (nu, _) = basis_and_first_deriv(span, uc, degree, full_knots);
    let mut a = [0.0_f64; 3];
    let mut w = 0.0_f64;
    for (k, &nk) in nu.iter().enumerate().take(degree + 1) {
        let base = (span - degree + k) * 4;
        let bw = nk * cvs[base + 3];
        a[0] += bw * cvs[base];
        a[1] += bw * cvs[base + 1];
        a[2] += bw * cvs[base + 2];
        w += bw;
    }
    let inv_w = if w > 0.0 { 1.0 / w } else { 1.0 };
    [a[0] * inv_w, a[1] * inv_w, a[2] * inv_w]
}

/// Intersect the infinite line `L(s) = origin + s * dir` with `surface`.
///
/// Uses a deterministic coarse grid over `(u, v)` followed by damped 2D
/// Newton-Raphson on the two perpendicular coordinates `((S - P)·e1, (S - P)·e2)`.
/// Among all converged hits within `hit_tol`, returns the one with smallest `|s|`
/// (nearest to `origin` along the projection line).
pub fn ray_project_point_onto_surface(
    surface: &NurbsSurfaceData<'_>,
    origin: [f64; 3],
    unit_dir: [f64; 3],
    hit_tol: f64,
) -> Option<([f64; 3], f64, f64, f64)> {
    let (e1, e2) = ortho_basis(unit_dir);
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let nu = (surface.cv_u * 4).clamp(16, 48);
    let nv = (surface.cv_v * 4).clamp(16, 48);

    // Collect top seeds with smallest perpendicular distance to the ray.
    let mut seeds: Vec<(f64, f64, f64)> = Vec::with_capacity(12);
    for iu in 0..=nu {
        let u = u0 + (u1 - u0) * (iu as f64) / (nu as f64);
        for iv in 0..=nv {
            let v = v0 + (v1 - v0) * (iv as f64) / (nv as f64);
            let s = surface.eval_point(u, v);
            let rel = sub3(s, origin);
            let r = dot3(rel, e1).hypot(dot3(rel, e2));
            if seeds.len() < 12 {
                seeds.push((r, u, v));
                if seeds.len() == 12 {
                    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
            } else if r < seeds[11].0 {
                seeds[11] = (r, u, v);
                seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
    }
    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut best: Option<([f64; 3], f64, f64, f64)> = None;
    for &(_r0, mut u, mut v) in &seeds {
        for _ in 0..24 {
            let (s, su, sv) = surface.eval_with_derivs(u, v);
            let rel = sub3(s, origin);
            let g1 = dot3(rel, e1);
            let g2 = dot3(rel, e2);
            let err = g1.hypot(g2);
            if err <= hit_tol * 1e-3 {
                break;
            }
            let j11 = dot3(su, e1);
            let j12 = dot3(sv, e1);
            let j21 = dot3(su, e2);
            let j22 = dot3(sv, e2);
            let det = j11 * j22 - j12 * j21;
            if !det.is_finite() || det.abs() < 1e-18 {
                break;
            }
            let du = -(j22 * g1 - j12 * g2) / det;
            let dv = -(-j21 * g1 + j11 * g2) / det;
            if !du.is_finite() || !dv.is_finite() {
                break;
            }
            // Backtracking line search to guarantee monotone residual reduction.
            let mut step = 1.0;
            let mut accepted = false;
            for _ in 0..8 {
                let nu_ = (u + step * du).clamp(u0, u1);
                let nv_ = (v + step * dv).clamp(v0, v1);
                let ns = surface.eval_point(nu_, nv_);
                let nrel = sub3(ns, origin);
                let nerr = dot3(nrel, e1).hypot(dot3(nrel, e2));
                if nerr < err || (nu_ - u).abs() + (nv_ - v).abs() < 1e-15 {
                    u = nu_;
                    v = nv_;
                    accepted = true;
                    break;
                }
                step *= 0.5;
            }
            if !accepted {
                break;
            }
        }
        let s = surface.eval_point(u, v);
        let rel = sub3(s, origin);
        let perp = dot3(rel, e1).hypot(dot3(rel, e2));
        if perp <= hit_tol {
            let dist_along = dot3(rel, unit_dir);
            let replace = match best {
                None => true,
                Some((_, _, _, best_s)) => dist_along.abs() < best_s.abs(),
            };
            if replace {
                best = Some((s, u, v, dist_along));
            }
        }
    }
    best
}

/// Outcome of projecting one point along a ray onto a (possibly trimmed) NURBS face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrimmedHit {
    /// Converged hit inside the face trim boundary: `(hit_3d, u, v, signed_dist)`.
    Hit([f64; 3], f64, f64, f64),
    /// The ray intersected the underlying untrimmed surface, but every hit lay
    /// outside the trimmed face domain.
    OutsideTrim,
    /// The ray missed the underlying surface altogether.
    Miss,
}

/// Outcome of projecting one point along a ray across all faces of a Brep.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrepFaceHit {
    /// Nearest valid hit inside a face's trim boundary.
    Hit { point: [f64; 3], face_index: usize },
    /// The ray intersected one or more underlying faces, but every hit lay
    /// outside their trim boundaries.
    OutsideTrim,
    /// The ray missed every face's underlying surface.
    Miss,
}

/// Validated exact rational NURBS 3D trim edge curve (openNURBS knots,
/// unweighted `[x, y, z, w]` control points).
pub struct TrimEdgeCurveData<'a> {
    pub degree: usize,
    pub full_knots: Vec<f64>,
    pub cvs: &'a [f64],
    pub reversed: bool,
}

impl<'a> TrimEdgeCurveData<'a> {
    pub fn new(degree: usize, knots: &[f64], cvs: &'a [f64], reversed: bool) -> Option<Self> {
        if !cvs.len().is_multiple_of(4) || cvs.is_empty() {
            return None;
        }
        let cv_count = cvs.len() / 4;
        if !cvs.iter().all(|v| v.is_finite()) || !cvs.chunks_exact(4).all(|p| p[3] > 0.0) {
            return None;
        }
        let full_knots = expand_opennurbs_knots(knots, cv_count, degree)?;
        Some(Self {
            degree,
            full_knots,
            cvs,
            reversed,
        })
    }

    #[inline]
    pub fn domain(&self) -> (f64, f64) {
        let n = self.cvs.len() / 4;
        (self.full_knots[self.degree], self.full_knots[n])
    }

    #[inline]
    pub fn is_linear(&self) -> bool {
        self.degree == 1 && self.cvs.len() == 8
    }

    /// Evaluate the edge at normalized parameter `s in [0.0, 1.0]`, honouring
    /// trim reversal.
    #[inline]
    pub fn eval(&self, s: f64) -> [f64; 3] {
        let (t0, t1) = self.domain();
        let sc = s.clamp(0.0, 1.0);
        let u = if self.reversed {
            t0 + (t1 - t0) * (1.0 - sc)
        } else {
            t0 + (t1 - t0) * sc
        };
        eval_nurbs_curve(self.degree, &self.full_knots, self.cvs, u)
    }
}

/// One face of a Brep target with its exact NURBS surface and optional exact
/// NURBS trim loops `(is_outer, edges)`.
pub struct BrepFaceSpec<'a> {
    pub surface: NurbsSurfaceData<'a>,
    pub trim_loops: Vec<(bool, Vec<TrimEdgeCurveData<'a>>)>,
}

#[derive(Clone, Copy)]
struct TrimSeg {
    edge_idx: usize,
    s_a: f64,
    s_b: f64,
    p_a: [f64; 3],
    p_b: [f64; 3],
    uv_a: [f64; 2],
    uv_b: [f64; 2],
    sag: f64,
}

struct TrimLoopPrepared<'a> {
    is_outer: bool,
    edges: Vec<TrimEdgeCurveData<'a>>,
    segs: Vec<TrimSeg>,
}

fn refine_closest_point_uv(
    surface: &NurbsSurfaceData<'_>,
    point: [f64; 3],
    mut u: f64,
    mut v: f64,
) -> (f64, f64, f64) {
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    u = u.clamp(u0, u1);
    v = v.clamp(v0, v1);
    for _ in 0..16 {
        let (s, su, sv) = surface.eval_with_derivs(u, v);
        let r = sub3(s, point);
        let aa = dot3(su, su);
        let bb = dot3(su, sv);
        let cc = dot3(sv, sv);
        let g1 = dot3(su, r);
        let g2 = dot3(sv, r);
        let det = aa * cc - bb * bb;
        if !det.is_finite() || det.abs() < 1e-18 {
            break;
        }
        let du = -(cc * g1 - bb * g2) / det;
        let dv = -(aa * g2 - bb * g1) / det;
        if !du.is_finite() || !dv.is_finite() {
            break;
        }
        let nu = (u + du).clamp(u0, u1);
        let nv = (v + dv).clamp(v0, v1);
        let moved = (nu - u).abs() + (nv - v).abs();
        u = nu;
        v = nv;
        if moved < 1e-13 {
            break;
        }
    }
    let dist = norm3(sub3(surface.eval_point(u, v), point));
    (u, v, dist)
}

fn closest_point_uv(
    surface: &NurbsSurfaceData<'_>,
    point: [f64; 3],
    hint: Option<(f64, f64)>,
    tol: f64,
) -> (f64, f64, f64) {
    if let Some((hu, hv)) = hint {
        let (u, v, d) = refine_closest_point_uv(surface, point, hu, hv);
        if d <= tol {
            return (u, v, d);
        }
    }
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let nu = (surface.cv_u * 4).clamp(12, 32);
    let nv = (surface.cv_v * 4).clamp(12, 32);
    let mut best_u = u0;
    let mut best_v = v0;
    let mut best_d = f64::INFINITY;
    for iu in 0..=nu {
        let u = u0 + (u1 - u0) * (iu as f64) / (nu as f64);
        for iv in 0..=nv {
            let v = v0 + (v1 - v0) * (iv as f64) / (nv as f64);
            let d = norm3(sub3(surface.eval_point(u, v), point));
            if d < best_d {
                best_d = d;
                best_u = u;
                best_v = v;
            }
        }
    }
    refine_closest_point_uv(surface, point, best_u, best_v)
}

fn dist_point_to_segment_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = sub3(b, a);
    let ap = sub3(p, a);
    let len2 = dot3(ab, ab);
    if len2 <= 1e-30 {
        return norm3(ap);
    }
    let t = (dot3(ap, ab) / len2).clamp(0.0, 1.0);
    let q = [a[0] + t * ab[0], a[1] + t * ab[1], a[2] + t * ab[2]];
    norm3(sub3(p, q))
}

fn chord_sagitta(
    edge: &TrimEdgeCurveData<'_>,
    s_a: f64,
    s_b: f64,
    p_a: [f64; 3],
    p_b: [f64; 3],
) -> f64 {
    if edge.is_linear() {
        return 0.0;
    }
    let p25 = edge.eval(0.75 * s_a + 0.25 * s_b);
    let p50 = edge.eval(0.5 * (s_a + s_b));
    let p75 = edge.eval(0.25 * s_a + 0.75 * s_b);
    dist_point_to_segment_3d(p25, p_a, p_b)
        .max(dist_point_to_segment_3d(p50, p_a, p_b))
        .max(dist_point_to_segment_3d(p75, p_a, p_b))
}

fn initial_edge_breaks(edge: &TrimEdgeCurveData<'_>) -> Vec<f64> {
    if edge.is_linear() {
        return vec![0.0, 1.0];
    }
    let (t0, t1) = edge.domain();
    let span = t1 - t0;
    let mut breaks = Vec::with_capacity(16);
    for k in 0..=8 {
        breaks.push((k as f64) / 8.0);
    }
    if span > 1e-15 {
        for &kt in &edge.full_knots {
            if kt > t0 && kt < t1 {
                let raw = (kt - t0) / span;
                let s = if edge.reversed { 1.0 - raw } else { raw };
                if s > 1e-9 && s < 1.0 - 1e-9 {
                    breaks.push(s);
                }
            }
        }
    }
    breaks.sort_by(f64::total_cmp);
    let mut dedup = Vec::with_capacity(breaks.len());
    for s in breaks {
        if dedup
            .last()
            .is_none_or(|&prev: &f64| (s - prev).abs() > 1e-9)
        {
            dedup.push(s);
        }
    }
    if dedup.last().copied().unwrap_or(0.0) < 1.0 {
        dedup.push(1.0);
    }
    dedup
}

fn prepare_trim_loops<'a>(
    surface: &NurbsSurfaceData<'_>,
    trim_loops: Vec<(bool, Vec<TrimEdgeCurveData<'a>>)>,
    uv_tol: f64,
) -> Vec<TrimLoopPrepared<'a>> {
    let mut prepared = Vec::with_capacity(trim_loops.len());
    for (is_outer, edges) in trim_loops {
        if edges.is_empty() {
            continue;
        }
        let mut segs = Vec::new();
        let mut hint: Option<(f64, f64)> = None;
        for (edge_idx, edge) in edges.iter().enumerate() {
            let breaks = initial_edge_breaks(edge);
            let mut s_prev = breaks[0];
            let mut p_prev = edge.eval(s_prev);
            let (u0, v0, _) = closest_point_uv(surface, p_prev, hint, uv_tol);
            let mut uv_prev = [u0, v0];
            hint = Some((u0, v0));
            for &s_next in &breaks[1..] {
                let p_next = edge.eval(s_next);
                let (u1, v1, _) = closest_point_uv(surface, p_next, hint, uv_tol);
                let uv_next = [u1, v1];
                hint = Some((u1, v1));
                let sag = chord_sagitta(edge, s_prev, s_next, p_prev, p_next);
                segs.push(TrimSeg {
                    edge_idx,
                    s_a: s_prev,
                    s_b: s_next,
                    p_a: p_prev,
                    p_b: p_next,
                    uv_a: uv_prev,
                    uv_b: uv_next,
                    sag,
                });
                s_prev = s_next;
                p_prev = p_next;
                uv_prev = uv_next;
            }
        }
        // Keep the UV chain watertight across adjacent edges.
        let n_segs = segs.len();
        if n_segs >= 2 {
            for i in 0..n_segs {
                let next = (i + 1) % n_segs;
                if norm3(sub3(segs[i].p_b, segs[next].p_a)) <= 1e-4 {
                    segs[next].uv_a = segs[i].uv_b;
                }
            }
        }
        if !segs.is_empty() {
            prepared.push(TrimLoopPrepared {
                is_outer,
                edges,
                segs,
            });
        }
    }
    prepared
}

/// Classify a single trim segment against `(hit_3d, u, v)`, locally subdividing
/// the exact NURBS trim edge whenever `hit_3d` falls within the chord's lune
/// (`d_chord <= 4 * sag + boundary_tol`).
///
/// Returns `true` if `hit_3d` lies on the exact trim curve within `boundary_tol`;
/// otherwise updates the UV ray-casting parity `inside` and returns `false`.
#[allow(clippy::too_many_arguments)]
fn classify_trim_segment(
    hit_3d: [f64; 3],
    u: f64,
    v: f64,
    surface: &NurbsSurfaceData<'_>,
    edge: &TrimEdgeCurveData<'_>,
    seg: TrimSeg,
    boundary_tol: f64,
    depth: u32,
    inside: &mut bool,
) -> bool {
    let d_chord = dist_point_to_segment_3d(hit_3d, seg.p_a, seg.p_b);
    if d_chord <= boundary_tol && seg.sag <= boundary_tol * 0.1 {
        return true;
    }
    if seg.sag > 1e-12 && depth < MAX_TRIM_SUBDIV_DEPTH && d_chord <= seg.sag * 4.0 + boundary_tol {
        let s_m = 0.5 * (seg.s_a + seg.s_b);
        let p_m = edge.eval(s_m);
        let hint = Some((
            0.5 * (seg.uv_a[0] + seg.uv_b[0]),
            0.5 * (seg.uv_a[1] + seg.uv_b[1]),
        ));
        let (um, vm, _) = closest_point_uv(surface, p_m, hint, boundary_tol.max(1e-6));
        let uv_m = [um, vm];
        let left = TrimSeg {
            edge_idx: seg.edge_idx,
            s_a: seg.s_a,
            s_b: s_m,
            p_a: seg.p_a,
            p_b: p_m,
            uv_a: seg.uv_a,
            uv_b: uv_m,
            sag: chord_sagitta(edge, seg.s_a, s_m, seg.p_a, p_m),
        };
        if classify_trim_segment(
            hit_3d,
            u,
            v,
            surface,
            edge,
            left,
            boundary_tol,
            depth + 1,
            inside,
        ) {
            return true;
        }
        let right = TrimSeg {
            edge_idx: seg.edge_idx,
            s_a: s_m,
            s_b: seg.s_b,
            p_a: p_m,
            p_b: seg.p_b,
            uv_a: uv_m,
            uv_b: seg.uv_b,
            sag: chord_sagitta(edge, s_m, seg.s_b, p_m, seg.p_b),
        };
        return classify_trim_segment(
            hit_3d,
            u,
            v,
            surface,
            edge,
            right,
            boundary_tol,
            depth + 1,
            inside,
        );
    }
    if d_chord <= boundary_tol {
        return true;
    }
    let (ui, vi) = (seg.uv_a[0], seg.uv_a[1]);
    let (uj, vj) = (seg.uv_b[0], seg.uv_b[1]);
    if ((vi > v) != (vj > v)) && (u < (uj - ui) * (v - vi) / (vj - vi) + ui) {
        *inside = !*inside;
    }
    false
}

fn point_inside_trim_loops(
    hit_3d: [f64; 3],
    u: f64,
    v: f64,
    surface: &NurbsSurfaceData<'_>,
    loops: &[TrimLoopPrepared<'_>],
    boundary_tol: f64,
) -> bool {
    if loops.is_empty() {
        return true;
    }
    let mut has_outer = false;
    let mut in_any_outer = false;
    let mut in_any_inner = false;
    for lp in loops {
        let mut inside = false;
        for &seg in &lp.segs {
            let edge = &lp.edges[seg.edge_idx];
            if classify_trim_segment(
                hit_3d,
                u,
                v,
                surface,
                edge,
                seg,
                boundary_tol,
                0,
                &mut inside,
            ) {
                return true;
            }
        }
        if lp.is_outer {
            has_outer = true;
            if inside {
                in_any_outer = true;
            }
        } else if inside {
            in_any_inner = true;
        }
    }
    if has_outer && !in_any_outer {
        return false;
    }
    !in_any_inner
}

#[inline]
fn prefer_signed_hit(cand_signed: f64, best_signed: f64) -> bool {
    let da = cand_signed.abs();
    let ba = best_signed.abs();
    da < ba - 1e-9 || ((da - ba).abs() <= 1e-9 && cand_signed >= 0.0 && best_signed < 0.0)
}

/// Intersect the line `L(s) = origin + s * unit_dir` with `surface`, accepting
/// only hits that lie inside `loops` (if non-empty).
fn ray_project_point_onto_trimmed_surface(
    surface: &NurbsSurfaceData<'_>,
    loops: &[TrimLoopPrepared<'_>],
    origin: [f64; 3],
    unit_dir: [f64; 3],
    hit_tol: f64,
    boundary_tol: f64,
) -> TrimmedHit {
    let (e1, e2) = ortho_basis(unit_dir);
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let nu = (surface.cv_u * 4).clamp(16, 48);
    let nv = (surface.cv_v * 4).clamp(16, 48);

    let mut seeds: Vec<(f64, f64, f64)> = Vec::with_capacity(12);
    for iu in 0..=nu {
        let u = u0 + (u1 - u0) * (iu as f64) / (nu as f64);
        for iv in 0..=nv {
            let v = v0 + (v1 - v0) * (iv as f64) / (nv as f64);
            let s = surface.eval_point(u, v);
            let rel = sub3(s, origin);
            let r = dot3(rel, e1).hypot(dot3(rel, e2));
            if seeds.len() < 12 {
                seeds.push((r, u, v));
                if seeds.len() == 12 {
                    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
            } else if r < seeds[11].0 {
                seeds[11] = (r, u, v);
                seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
    }
    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut best: Option<([f64; 3], f64, f64, f64)> = None;
    let mut saw_outside_trim = false;
    for &(_r0, mut u, mut v) in &seeds {
        for _ in 0..24 {
            let (s, su, sv) = surface.eval_with_derivs(u, v);
            let rel = sub3(s, origin);
            let g1 = dot3(rel, e1);
            let g2 = dot3(rel, e2);
            let err = g1.hypot(g2);
            if err <= hit_tol * 1e-3 {
                break;
            }
            let j11 = dot3(su, e1);
            let j12 = dot3(sv, e1);
            let j21 = dot3(su, e2);
            let j22 = dot3(sv, e2);
            let det = j11 * j22 - j12 * j21;
            if !det.is_finite() || det.abs() < 1e-18 {
                break;
            }
            let du = -(j22 * g1 - j12 * g2) / det;
            let dv = -(-j21 * g1 + j11 * g2) / det;
            if !du.is_finite() || !dv.is_finite() {
                break;
            }
            let mut step = 1.0;
            let mut accepted = false;
            for _ in 0..8 {
                let nu_ = (u + step * du).clamp(u0, u1);
                let nv_ = (v + step * dv).clamp(v0, v1);
                let ns = surface.eval_point(nu_, nv_);
                let nrel = sub3(ns, origin);
                let nerr = dot3(nrel, e1).hypot(dot3(nrel, e2));
                if nerr < err || (nu_ - u).abs() + (nv_ - v).abs() < 1e-15 {
                    u = nu_;
                    v = nv_;
                    accepted = true;
                    break;
                }
                step *= 0.5;
            }
            if !accepted {
                break;
            }
        }
        let s = surface.eval_point(u, v);
        let rel = sub3(s, origin);
        let perp = dot3(rel, e1).hypot(dot3(rel, e2));
        if perp <= hit_tol {
            if !point_inside_trim_loops(s, u, v, surface, loops, boundary_tol) {
                saw_outside_trim = true;
                continue;
            }
            let dist_along = dot3(rel, unit_dir);
            let replace = match best {
                None => true,
                Some((_, _, _, best_s)) => prefer_signed_hit(dist_along, best_s),
            };
            if replace {
                best = Some((s, u, v, dist_along));
            }
        }
    }
    match best {
        Some((s, u, v, dist_along)) => TrimmedHit::Hit(s, u, v, dist_along),
        None if saw_outside_trim => TrimmedHit::OutsideTrim,
        None => TrimmedHit::Miss,
    }
}

/// Project a batch of 3D points along `direction` across all faces of a Brep,
/// honouring exact NURBS face trims and selecting the nearest valid hit along
/// `direction` per point (ties prefer forward along `direction`).
pub fn project_points_onto_brep_faces(
    faces: Vec<BrepFaceSpec<'_>>,
    points: &[[f64; 3]],
    direction: [f64; 3],
    tolerance: f64,
) -> Result<Vec<BrepFaceHit>, SurfaceProjectError> {
    if faces.is_empty() || !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(SurfaceProjectError::InvalidInput);
    }
    let unit_dir = unit3(direction).ok_or(SurfaceProjectError::InvalidInput)?;
    for &p in points {
        if !p.iter().all(|c| c.is_finite()) {
            return Err(SurfaceProjectError::InvalidInput);
        }
    }
    let hit_tol = (tolerance * 1e-2).clamp(1e-9, 1e-3);
    let boundary_tol = (tolerance * 1e-3).clamp(1e-9, 1e-5);
    let uv_tol = tolerance.max(hit_tol);

    let mut best_hits: Vec<Option<([f64; 3], f64, usize)>> = vec![None; points.len()];
    let mut saw_outside = vec![false; points.len()];

    for (face_idx, face) in faces.into_iter().enumerate() {
        let loops = prepare_trim_loops(&face.surface, face.trim_loops, uv_tol);
        for (pt_idx, &p) in points.iter().enumerate() {
            match ray_project_point_onto_trimmed_surface(
                &face.surface,
                &loops,
                p,
                unit_dir,
                hit_tol,
                boundary_tol,
            ) {
                TrimmedHit::Hit(hit_pt, _, _, signed) => {
                    let replace = match best_hits[pt_idx] {
                        None => true,
                        Some((_, best_signed, _)) => prefer_signed_hit(signed, best_signed),
                    };
                    if replace {
                        best_hits[pt_idx] = Some((hit_pt, signed, face_idx));
                    }
                }
                TrimmedHit::OutsideTrim => {
                    saw_outside[pt_idx] = true;
                }
                TrimmedHit::Miss => {}
            }
        }
    }

    let mut out = Vec::with_capacity(points.len());
    for i in 0..points.len() {
        if let Some((point, _, face_index)) = best_hits[i] {
            out.push(BrepFaceHit::Hit { point, face_index });
        } else if saw_outside[i] {
            out.push(BrepFaceHit::OutsideTrim);
        } else {
            out.push(BrepFaceHit::Miss);
        }
    }
    Ok(out)
}

/// Project a batch of 3D points along `direction` onto `surface`.
///
/// Fails with `SurfaceProjectError::Miss { point_index }` if any point misses
/// the surface along `direction` (no closest-point fallback).
pub fn project_points_onto_nurbs_surface(
    surface: &NurbsSurfaceData<'_>,
    points: &[[f64; 3]],
    direction: [f64; 3],
    tolerance: f64,
) -> Result<Vec<[f64; 3]>, SurfaceProjectError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(SurfaceProjectError::InvalidInput);
    }
    let unit_dir = unit3(direction).ok_or(SurfaceProjectError::InvalidInput)?;
    let hit_tol = (tolerance * 1e-2).clamp(1e-9, 1e-3);
    let mut out = Vec::with_capacity(points.len());
    for (idx, &p) in points.iter().enumerate() {
        if !p.iter().all(|c| c.is_finite()) {
            return Err(SurfaceProjectError::InvalidInput);
        }
        let Some((hit, _, _, _)) = ray_project_point_onto_surface(surface, p, unit_dir, hit_tol)
        else {
            return Err(SurfaceProjectError::Miss { point_index: idx });
        };
        out.push(hit);
    }
    Ok(out)
}

/// Local Gauss-Newton closest-point distance from `point` to `surface` starting
/// from `(u, v)`.
fn refine_closest_point_dist(
    surface: &NurbsSurfaceData<'_>,
    point: [f64; 3],
    mut u: f64,
    mut v: f64,
) -> f64 {
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    for _ in 0..16 {
        let (s, su, sv) = surface.eval_with_derivs(u, v);
        let r = sub3(s, point);
        let aa = dot3(su, su);
        let bb = dot3(su, sv);
        let cc = dot3(sv, sv);
        let g1 = dot3(su, r);
        let g2 = dot3(sv, r);
        let det = aa * cc - bb * bb;
        if !det.is_finite() || det.abs() < 1e-18 {
            break;
        }
        let du = -(cc * g1 - bb * g2) / det;
        let dv = -(aa * g2 - bb * g1) / det;
        if !du.is_finite() || !dv.is_finite() {
            break;
        }
        let nu = (u + du).clamp(u0, u1);
        let nv = (v + dv).clamp(v0, v1);
        let moved = (nu - u).abs() + (nv - v).abs();
        u = nu;
        v = nv;
        if moved < 1e-13 {
            break;
        }
    }
    norm3(sub3(surface.eval_point(u, v), point))
}

/// Measure maximum Euclidean deviation from a NURBS curve to a NURBS surface
/// across `sample_count` uniformly spaced curve parameters (inclusive of ends).
pub fn measure_nurbs_curve_surface_deviation(
    curve_degree: usize,
    curve_knots: &[f64],
    curve_cvs: &[f64],
    surface: &NurbsSurfaceData<'_>,
    direction: [f64; 3],
    sample_count: usize,
) -> Option<f64> {
    if !(2..=MAX_SAMPLES).contains(&sample_count) {
        return None;
    }
    if !curve_cvs.len().is_multiple_of(4) || curve_cvs.is_empty() {
        return None;
    }
    if !curve_cvs.iter().all(|v| v.is_finite()) || !curve_cvs.chunks_exact(4).all(|p| p[3] > 0.0) {
        return None;
    }
    let n = curve_cvs.len() / 4;
    let full_curve_knots = expand_opennurbs_knots(curve_knots, n, curve_degree)?;
    let unit_dir = unit3(direction)?;

    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let grid_u = (surface.cv_u * 3).clamp(12, 32);
    let grid_v = (surface.cv_v * 3).clamp(12, 32);
    let mut grid = Vec::with_capacity((grid_u + 1) * (grid_v + 1));
    for iu in 0..=grid_u {
        let u = u0 + (u1 - u0) * (iu as f64) / (grid_u as f64);
        for iv in 0..=grid_v {
            let v = v0 + (v1 - v0) * (iv as f64) / (grid_v as f64);
            grid.push((u, v, surface.eval_point(u, v)));
        }
    }

    let t0 = full_curve_knots[curve_degree];
    let t1 = full_curve_knots[n];
    let mut max_dev = 0.0_f64;

    for k in 0..sample_count {
        let t = t0 + (t1 - t0) * (k as f64) / ((sample_count - 1) as f64);
        let p = eval_nurbs_curve(curve_degree, &full_curve_knots, curve_cvs, t);

        // Closest coarse grid seed.
        let mut best_u = u0;
        let mut best_v = v0;
        let mut best_d2 = f64::INFINITY;
        for &(gu, gv, gp) in &grid {
            let d = sub3(gp, p);
            let d2 = dot3(d, d);
            if d2 < best_d2 {
                best_d2 = d2;
                best_u = gu;
                best_v = gv;
            }
        }
        let mut dev = refine_closest_point_dist(surface, p, best_u, best_v);
        if let Some((_, ru, rv, _)) = ray_project_point_onto_surface(surface, p, unit_dir, 1e-4) {
            let ray_refined = refine_closest_point_dist(surface, p, ru, rv);
            if ray_refined < dev {
                dev = ray_refined;
            }
        }
        if dev > max_dev {
            max_dev = dev;
        }
    }
    Some(max_dev)
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Resolve `Project` direction (`CPlaneZ` or `View`) across the C ABI.
///
/// Returns `0` on success, `-1` on invalid input, `-2` when `View` has no
/// camera direction, `-3` when `View` direction is parallel to the CPlane,
/// `-8` when `View` is requested in a perspective viewport (`OURS:`).
///
/// # Safety
/// `cplane_normal` must reference 3 `f64` values; `view_dir` must reference 3
/// `f64` values when `has_view_dir != 0`; `out_dir` must reference 3 writable
/// `f64` values disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_direction_v2(
    mode: u8,
    cplane_normal: *const f64,
    has_view_dir: u8,
    view_dir: *const f64,
    check_plane_angle: u8,
    is_perspective: u8,
    out_dir: *mut f64,
) -> i32 {
    if has_view_dir > 1 || check_plane_angle > 1 || is_perspective > 1 {
        return ERR_INVALID;
    }
    let dir_mode = match mode {
        DIR_MODE_CPLANE_Z => DirectionMode::CPlaneZ,
        DIR_MODE_VIEW => DirectionMode::View,
        _ => return ERR_INVALID,
    };
    if out_dir.is_null()
        || !raw_span_is_valid(out_dir.cast_const(), 3)
        || ranges_overlap(cplane_normal, 3, out_dir.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    if has_view_dir == 1 && ranges_overlap(view_dir, 3, out_dir.cast_const(), 3) {
        return ERR_INVALID;
    }
    let Some(normal_slice) = (unsafe { checked_slice(cplane_normal, 3) }) else {
        return ERR_INVALID;
    };
    let view_opt = if has_view_dir == 1 {
        let Some(vs) = (unsafe { checked_slice(view_dir, 3) }) else {
            return ERR_INVALID;
        };
        Some([vs[0], vs[1], vs[2]])
    } else {
        None
    };

    let n = [normal_slice[0], normal_slice[1], normal_slice[2]];
    match resolve_project_direction(
        dir_mode,
        n,
        view_opt,
        check_plane_angle == 1,
        is_perspective == 1,
    ) {
        Ok(d) => {
            unsafe {
                std::ptr::copy_nonoverlapping(d.as_ptr(), out_dir, 3);
            }
            OK
        }
        Err(DirectionError::InvalidInput) => ERR_INVALID,
        Err(DirectionError::NoViewCamera) => ERR_NO_VIEW_CAMERA,
        Err(DirectionError::ParallelToPlane) => ERR_PARALLEL_TO_PLANE,
        Err(DirectionError::PerspectiveView) => ERR_PERSPECTIVE_VIEW,
    }
}

/// Resolve `Project` `OutputLayer` (`Current`, `Input`, `TargetObject`, or
/// named layer from NUL-separated `layer_names`) across the C ABI.
///
/// Returns `0` on success (`*out_layer` = `-1` for Current or `>= 0` for
/// explicit layer index), `1` if `TargetObject` lacks a target surface, `2` if
/// the mode/layer name is unrecognized, `-1` on invalid input/buffers.
///
/// # Safety
/// `mode_ptr` must reference `mode_len` UTF-8 bytes; `layer_names_ptr` must
/// reference `layer_names_len` UTF-8 bytes; `out_layer` must reference one
/// writable `i32` disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_output_layer_v2(
    mode_ptr: *const u8,
    mode_len: usize,
    has_input_layer: u8,
    input_layer: i32,
    has_target_layer: u8,
    target_layer: i32,
    layer_names_ptr: *const u8,
    layer_names_len: usize,
    out_layer: *mut i32,
) -> i32 {
    if has_input_layer > 1
        || has_target_layer > 1
        || mode_len > MAX_LAYER_NAME_BYTES
        || layer_names_len > MAX_LAYER_NAME_BYTES
    {
        return ERR_INVALID;
    }
    if out_layer.is_null() || !raw_span_is_valid(out_layer.cast_const(), 1) {
        return ERR_INVALID;
    }
    if ranges_overlap(mode_ptr, mode_len, out_layer.cast_const(), 1)
        || ranges_overlap(layer_names_ptr, layer_names_len, out_layer.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(mode_bytes) = (unsafe { checked_slice(mode_ptr, mode_len) }) else {
        return ERR_INVALID;
    };
    let Ok(mode_str) = std::str::from_utf8(mode_bytes) else {
        return ERR_INVALID;
    };
    let Some(names_bytes) = (unsafe { checked_slice(layer_names_ptr, layer_names_len) }) else {
        return ERR_INVALID;
    };
    let Ok(names_str) = std::str::from_utf8(names_bytes) else {
        return ERR_INVALID;
    };
    let names: Vec<&str> = if names_str.is_empty() {
        Vec::new()
    } else {
        names_str.split('\0').collect()
    };

    let inp = if has_input_layer == 1 {
        Some(input_layer)
    } else {
        None
    };
    let tgt = if has_target_layer == 1 {
        Some(target_layer)
    } else {
        None
    };

    match resolve_project_output_layer_v2(mode_str, inp, tgt, &names) {
        Ok(resolved) => {
            unsafe {
                out_layer.write(resolved.unwrap_or(-1));
            }
            OK
        }
        Err(OutputLayerError::NeedsTargetObject) => ERR_NEEDS_TARGET,
        Err(OutputLayerError::UnknownLayer) => ERR_UNKNOWN_LAYER,
        Err(OutputLayerError::InvalidInput) => ERR_INVALID,
    }
}

/// Resolve `Offset` `OutputLayer` (`Current` or `Input` only) across the C ABI.
///
/// Returns `0` on success (`*out_layer` = `-1` for Current or `>= 0` for
/// explicit input layer index), `2` (`ERR_UNKNOWN_LAYER`) if `mode` is not
/// `"Current"` or `"Input"`, or `-1` (`ERR_INVALID`) on invalid flags,
/// negative input layer index, bad UTF-8, or aliasing/null pointers.
///
/// # Safety
/// `mode_ptr` must reference `mode_len` UTF-8 bytes; `out_layer` must
/// reference one writable `i32` disjoint from `mode_ptr..mode_ptr + mode_len`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_offset_output_layer_v1(
    mode_ptr: *const u8,
    mode_len: usize,
    cap_active: u8,
    output_layer_explicit: u8,
    has_input_layer: u8,
    input_layer: i32,
    out_layer: *mut i32,
) -> i32 {
    if cap_active > 1
        || output_layer_explicit > 1
        || has_input_layer > 1
        || mode_len > MAX_LAYER_NAME_BYTES
    {
        return ERR_INVALID;
    }
    if out_layer.is_null() || !raw_span_is_valid(out_layer.cast_const(), 1) {
        return ERR_INVALID;
    }
    if ranges_overlap(mode_ptr, mode_len, out_layer.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(mode_bytes) = (unsafe { checked_slice(mode_ptr, mode_len) }) else {
        return ERR_INVALID;
    };
    let Ok(mode_str) = std::str::from_utf8(mode_bytes) else {
        return ERR_INVALID;
    };
    let inp = if has_input_layer == 1 {
        Some(input_layer)
    } else {
        None
    };
    match resolve_offset_output_layer(mode_str, cap_active == 1, output_layer_explicit == 1, inp) {
        Ok(resolved) => {
            unsafe {
                out_layer.write(resolved.unwrap_or(-1));
            }
            OK
        }
        Err(OutputLayerError::UnknownLayer) => ERR_UNKNOWN_LAYER,
        Err(OutputLayerError::InvalidInput | OutputLayerError::NeedsTargetObject) => ERR_INVALID,
    }
}

/// Project `point_count` 3D points along `direction` onto a rational NURBS
/// surface across the C ABI.
///
/// Returns:
/// - `0`: success; `out_points[..point_count * 3]` holds projected `[x, y, z]`.
/// - `1` (`ERR_SHORT_BUFFER`): `out_capacity < point_count * 3`; `out_points` untouched.
/// - `-4` (`ERR_MISS`): at least one point missed the surface; `*out_miss_index`
///   receives the 0-based index of the first missed point.
/// - `-1` (`ERR_INVALID`): invalid surface, direction, tolerance, or pointers.
///
/// # Safety
/// All input slices must be valid and readable for their stated lengths;
/// `out_points` and `out_miss_index` must be writable and disjoint from inputs
/// and each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_project_points_nurbs_surface_v1(
    degree_u: usize,
    degree_v: usize,
    cv_u: usize,
    cv_v: usize,
    knots_u: *const f64,
    knots_u_len: usize,
    knots_v: *const f64,
    knots_v_len: usize,
    srf_cvs: *const f64,
    srf_cvs_len: usize,
    points: *const f64,
    point_count: usize,
    direction: *const f64,
    tolerance: f64,
    out_points: *mut f64,
    out_capacity: usize,
    out_miss_index: *mut usize,
) -> i32 {
    if point_count == 0 || point_count > MAX_POINTS || out_capacity > MAX_POINTS * 3 {
        return ERR_INVALID;
    }
    if out_miss_index.is_null() || !raw_span_is_valid(out_miss_index.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_points.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    let Some(points_len) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if ranges_overlap(
        out_points.cast_const(),
        out_capacity,
        out_miss_index.cast_const(),
        1,
    ) || ranges_overlap(out_points.cast_const(), out_capacity, knots_u, knots_u_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, knots_v, knots_v_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, srf_cvs, srf_cvs_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, points, points_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, direction, 3)
        || ranges_overlap(out_miss_index.cast_const(), 1, knots_u, knots_u_len)
        || ranges_overlap(out_miss_index.cast_const(), 1, knots_v, knots_v_len)
        || ranges_overlap(out_miss_index.cast_const(), 1, srf_cvs, srf_cvs_len)
        || ranges_overlap(out_miss_index.cast_const(), 1, points, points_len)
        || ranges_overlap(out_miss_index.cast_const(), 1, direction, 3)
    {
        return ERR_INVALID;
    }
    let Some(ku) = (unsafe { checked_slice(knots_u, knots_u_len) }) else {
        return ERR_INVALID;
    };
    let Some(kv) = (unsafe { checked_slice(knots_v, knots_v_len) }) else {
        return ERR_INVALID;
    };
    let Some(scvs) = (unsafe { checked_slice(srf_cvs, srf_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(pts_flat) = (unsafe { checked_slice(points, points_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };

    let Some(surface) = NurbsSurfaceData::new(degree_u, degree_v, cv_u, cv_v, ku, kv, scvs) else {
        return ERR_INVALID;
    };
    if out_capacity < points_len {
        return ERR_SHORT_BUFFER;
    }

    let pts: Vec<[f64; 3]> = pts_flat
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];

    match project_points_onto_nurbs_surface(&surface, &pts, dir, tolerance) {
        Ok(projected) => {
            for (i, p) in projected.iter().enumerate() {
                unsafe {
                    out_points.add(3 * i).write(p[0]);
                    out_points.add(3 * i + 1).write(p[1]);
                    out_points.add(3 * i + 2).write(p[2]);
                }
            }
            OK
        }
        Err(SurfaceProjectError::Miss { point_index }) => {
            unsafe {
                out_miss_index.write(point_index);
            }
            ERR_MISS
        }
        Err(SurfaceProjectError::InvalidInput) => ERR_INVALID,
    }
}

/// Project a batch of 3D points along `direction` across all faces of a Brep
/// in a single native call, honouring exact NURBS face trims (with adaptive
/// local subdivision well below tolerance) and selecting the nearest valid hit
/// along `direction` per point across all faces.
///
/// `out_status[i]` receives:
/// - `TRIM_STATUS_MISS` (`0`): ray missed every face's underlying surface.
/// - `TRIM_STATUS_HIT` (`1`): hit inside trim; `out_points[3*i..3*i+3]` holds `[x, y, z]`
///   and `out_face_indices[i]` holds the winning face index (`>= 0`).
/// - `TRIM_STATUS_OUTSIDE_TRIM` (`2`): ray hit one or more underlying surfaces,
///   all outside their face trims (`out_face_indices[i] = -1`).
///
/// # Safety
/// All input slices must be valid and readable for their stated lengths;
/// `out_points`, `out_status`, and `out_face_indices` must be writable and
/// disjoint from all inputs and each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_project_points_brep_faces_v1(
    face_count: usize,
    face_deg_u: *const usize,
    face_deg_v: *const usize,
    face_cv_u: *const usize,
    face_cv_v: *const usize,
    face_knots_u_counts: *const usize,
    face_knots_v_counts: *const usize,
    face_loop_counts: *const usize,
    all_knots_u: *const f64,
    all_knots_u_len: usize,
    all_knots_v: *const f64,
    all_knots_v_len: usize,
    all_srf_cvs: *const f64,
    all_srf_cvs_len: usize,
    loop_count: usize,
    loop_is_outer: *const u8,
    loop_edge_counts: *const usize,
    edge_count: usize,
    edge_degrees: *const usize,
    edge_cv_counts: *const usize,
    edge_knot_counts: *const usize,
    edge_reversed: *const u8,
    all_edge_knots: *const f64,
    all_edge_knots_len: usize,
    all_edge_cvs: *const f64,
    all_edge_cvs_len: usize,
    points: *const f64,
    point_count: usize,
    direction: *const f64,
    tolerance: f64,
    out_points: *mut f64,
    out_points_capacity: usize,
    out_status: *mut u8,
    out_status_capacity: usize,
    out_face_indices: *mut i32,
    out_face_indices_capacity: usize,
) -> i32 {
    if face_count == 0
        || face_count > MAX_BREP_FACES
        || point_count == 0
        || point_count > MAX_POINTS
        || out_points_capacity > MAX_POINTS * 3
        || out_status_capacity > MAX_POINTS
        || out_face_indices_capacity > MAX_POINTS
        || loop_count > MAX_TRIM_LOOPS.saturating_mul(MAX_BREP_FACES)
        || edge_count > MAX_TRIM_EDGES
        || all_srf_cvs_len > MAX_TOTAL_SURFACE_CVS * 4
        || all_edge_cvs_len > MAX_TRIM_LOOP_PTS * 4
    {
        return ERR_INVALID;
    }
    let Some(points_len) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };

    if !raw_span_is_valid(out_points.cast_const(), out_points_capacity)
        || !raw_span_is_valid(out_status.cast_const(), out_status_capacity)
        || !raw_span_is_valid(out_face_indices.cast_const(), out_face_indices_capacity)
    {
        return ERR_INVALID;
    }

    // Disjointness between outputs and between every output and every input
    // before forming any input slices or writing any output slots.
    let out_p_raw = out_points.cast_const();
    let out_s_raw = out_status.cast_const();
    let out_f_raw = out_face_indices.cast_const();
    if ranges_overlap(
        out_p_raw,
        out_points_capacity,
        out_s_raw,
        out_status_capacity,
    ) || ranges_overlap(
        out_p_raw,
        out_points_capacity,
        out_f_raw,
        out_face_indices_capacity,
    ) || ranges_overlap(
        out_s_raw,
        out_status_capacity,
        out_f_raw,
        out_face_indices_capacity,
    ) {
        return ERR_INVALID;
    }
    macro_rules! check_no_overlap_in {
        ($in_ptr:expr, $in_len:expr) => {
            if ranges_overlap(out_p_raw, out_points_capacity, $in_ptr, $in_len)
                || ranges_overlap(out_s_raw, out_status_capacity, $in_ptr, $in_len)
                || ranges_overlap(out_f_raw, out_face_indices_capacity, $in_ptr, $in_len)
            {
                return ERR_INVALID;
            }
        };
    }
    check_no_overlap_in!(face_deg_u, face_count);
    check_no_overlap_in!(face_deg_v, face_count);
    check_no_overlap_in!(face_cv_u, face_count);
    check_no_overlap_in!(face_cv_v, face_count);
    check_no_overlap_in!(face_knots_u_counts, face_count);
    check_no_overlap_in!(face_knots_v_counts, face_count);
    check_no_overlap_in!(face_loop_counts, face_count);
    check_no_overlap_in!(all_knots_u, all_knots_u_len);
    check_no_overlap_in!(all_knots_v, all_knots_v_len);
    check_no_overlap_in!(all_srf_cvs, all_srf_cvs_len);
    check_no_overlap_in!(loop_is_outer, loop_count);
    check_no_overlap_in!(loop_edge_counts, loop_count);
    check_no_overlap_in!(edge_degrees, edge_count);
    check_no_overlap_in!(edge_cv_counts, edge_count);
    check_no_overlap_in!(edge_knot_counts, edge_count);
    check_no_overlap_in!(edge_reversed, edge_count);
    check_no_overlap_in!(all_edge_knots, all_edge_knots_len);
    check_no_overlap_in!(all_edge_cvs, all_edge_cvs_len);
    check_no_overlap_in!(points, points_len);
    check_no_overlap_in!(direction, 3);

    let Some(f_deg_u) = (unsafe { checked_slice(face_deg_u, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(f_deg_v) = (unsafe { checked_slice(face_deg_v, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(f_cv_u) = (unsafe { checked_slice(face_cv_u, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(f_cv_v) = (unsafe { checked_slice(face_cv_v, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(f_ku_cnt) = (unsafe { checked_slice(face_knots_u_counts, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(f_kv_cnt) = (unsafe { checked_slice(face_knots_v_counts, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(f_lp_cnt) = (unsafe { checked_slice(face_loop_counts, face_count) }) else {
        return ERR_INVALID;
    };
    let Some(ku_all) = (unsafe { checked_slice(all_knots_u, all_knots_u_len) }) else {
        return ERR_INVALID;
    };
    let Some(kv_all) = (unsafe { checked_slice(all_knots_v, all_knots_v_len) }) else {
        return ERR_INVALID;
    };
    let Some(scvs_all) = (unsafe { checked_slice(all_srf_cvs, all_srf_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(lp_outer) = (unsafe { checked_slice(loop_is_outer, loop_count) }) else {
        return ERR_INVALID;
    };
    let Some(lp_ecnt) = (unsafe { checked_slice(loop_edge_counts, loop_count) }) else {
        return ERR_INVALID;
    };
    let Some(e_deg) = (unsafe { checked_slice(edge_degrees, edge_count) }) else {
        return ERR_INVALID;
    };
    let Some(e_cv_cnt) = (unsafe { checked_slice(edge_cv_counts, edge_count) }) else {
        return ERR_INVALID;
    };
    let Some(e_k_cnt) = (unsafe { checked_slice(edge_knot_counts, edge_count) }) else {
        return ERR_INVALID;
    };
    let Some(e_rev) = (unsafe { checked_slice(edge_reversed, edge_count) }) else {
        return ERR_INVALID;
    };
    let Some(ek_all) = (unsafe { checked_slice(all_edge_knots, all_edge_knots_len) }) else {
        return ERR_INVALID;
    };
    let Some(ecvs_all) = (unsafe { checked_slice(all_edge_cvs, all_edge_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(pts_flat) = (unsafe { checked_slice(points, points_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };

    if out_points_capacity < points_len
        || out_status_capacity < point_count
        || out_face_indices_capacity < point_count
    {
        return ERR_SHORT_BUFFER;
    }

    let mut ku_cur = 0usize;
    let mut kv_cur = 0usize;
    let mut scv_cur = 0usize;
    let mut lp_cur = 0usize;
    let mut e_cur = 0usize;
    let mut ek_cur = 0usize;
    let mut ecv_cur = 0usize;

    let mut faces = Vec::with_capacity(face_count);
    for fi in 0..face_count {
        let ku_len = f_ku_cnt[fi];
        let kv_len = f_kv_cnt[fi];
        let Some(scv_len) = f_cv_u[fi]
            .checked_mul(f_cv_v[fi])
            .and_then(|n| n.checked_mul(4))
        else {
            return ERR_INVALID;
        };
        let Some(ku_end) = ku_cur.checked_add(ku_len) else {
            return ERR_INVALID;
        };
        let Some(kv_end) = kv_cur.checked_add(kv_len) else {
            return ERR_INVALID;
        };
        let Some(scv_end) = scv_cur.checked_add(scv_len) else {
            return ERR_INVALID;
        };
        if ku_end > all_knots_u_len || kv_end > all_knots_v_len || scv_end > all_srf_cvs_len {
            return ERR_INVALID;
        }
        let Some(surface) = NurbsSurfaceData::new(
            f_deg_u[fi],
            f_deg_v[fi],
            f_cv_u[fi],
            f_cv_v[fi],
            &ku_all[ku_cur..ku_end],
            &kv_all[kv_cur..kv_end],
            &scvs_all[scv_cur..scv_end],
        ) else {
            return ERR_INVALID;
        };
        ku_cur = ku_end;
        kv_cur = kv_end;
        scv_cur = scv_end;

        let n_loops = f_lp_cnt[fi];
        let Some(lp_end) = lp_cur.checked_add(n_loops) else {
            return ERR_INVALID;
        };
        if lp_end > loop_count {
            return ERR_INVALID;
        }
        let mut trim_loops = Vec::with_capacity(n_loops);
        for li in lp_cur..lp_end {
            let outer_flag = lp_outer[li];
            if outer_flag > 1 {
                return ERR_INVALID;
            }
            let n_edges = lp_ecnt[li];
            let Some(e_end) = e_cur.checked_add(n_edges) else {
                return ERR_INVALID;
            };
            if e_end > edge_count {
                return ERR_INVALID;
            }
            let mut edges = Vec::with_capacity(n_edges);
            for ei in e_cur..e_end {
                let rev_flag = e_rev[ei];
                if rev_flag > 1 {
                    return ERR_INVALID;
                }
                let ek_len = e_k_cnt[ei];
                let Some(ecv_len) = e_cv_cnt[ei].checked_mul(4) else {
                    return ERR_INVALID;
                };
                let Some(ek_end) = ek_cur.checked_add(ek_len) else {
                    return ERR_INVALID;
                };
                let Some(ecv_end) = ecv_cur.checked_add(ecv_len) else {
                    return ERR_INVALID;
                };
                if ek_end > all_edge_knots_len || ecv_end > all_edge_cvs_len {
                    return ERR_INVALID;
                }
                let Some(edge) = TrimEdgeCurveData::new(
                    e_deg[ei],
                    &ek_all[ek_cur..ek_end],
                    &ecvs_all[ecv_cur..ecv_end],
                    rev_flag != 0,
                ) else {
                    return ERR_INVALID;
                };
                ek_cur = ek_end;
                ecv_cur = ecv_end;
                edges.push(edge);
            }
            e_cur = e_end;
            trim_loops.push((outer_flag != 0, edges));
        }
        lp_cur = lp_end;
        faces.push(BrepFaceSpec {
            surface,
            trim_loops,
        });
    }

    if ku_cur != all_knots_u_len
        || kv_cur != all_knots_v_len
        || scv_cur != all_srf_cvs_len
        || lp_cur != loop_count
        || e_cur != edge_count
        || ek_cur != all_edge_knots_len
        || ecv_cur != all_edge_cvs_len
    {
        return ERR_INVALID;
    }

    let pts: Vec<[f64; 3]> = pts_flat
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];

    match project_points_onto_brep_faces(faces, &pts, dir, tolerance) {
        Ok(hits) => {
            for (i, h) in hits.iter().enumerate() {
                match *h {
                    BrepFaceHit::Hit { point, face_index } => unsafe {
                        out_points.add(3 * i).write(point[0]);
                        out_points.add(3 * i + 1).write(point[1]);
                        out_points.add(3 * i + 2).write(point[2]);
                        out_status.add(i).write(TRIM_STATUS_HIT);
                        out_face_indices
                            .add(i)
                            .write(i32::try_from(face_index).unwrap_or(-1));
                    },
                    BrepFaceHit::OutsideTrim => unsafe {
                        out_points.add(3 * i).write(0.0);
                        out_points.add(3 * i + 1).write(0.0);
                        out_points.add(3 * i + 2).write(0.0);
                        out_status.add(i).write(TRIM_STATUS_OUTSIDE_TRIM);
                        out_face_indices.add(i).write(-1);
                    },
                    BrepFaceHit::Miss => unsafe {
                        out_points.add(3 * i).write(0.0);
                        out_points.add(3 * i + 1).write(0.0);
                        out_points.add(3 * i + 2).write(0.0);
                        out_status.add(i).write(TRIM_STATUS_MISS);
                        out_face_indices.add(i).write(-1);
                    },
                }
            }
            OK
        }
        Err(_) => ERR_INVALID,
    }
}

/// Measure maximum Euclidean deviation between a projected NURBS curve and a
/// target NURBS surface across `sample_count` parameters.
///
/// Returns `0` on success (`*out_max_dev` written), `-1` on invalid inputs.
///
/// # Safety
/// All input slices must be valid and readable; `out_max_dev` must be writable
/// and disjoint from all input slices.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_project_loose_deviation_v1(
    curve_degree: usize,
    curve_knots: *const f64,
    curve_knots_len: usize,
    curve_cvs: *const f64,
    curve_cvs_len: usize,
    degree_u: usize,
    degree_v: usize,
    cv_u: usize,
    cv_v: usize,
    knots_u: *const f64,
    knots_u_len: usize,
    knots_v: *const f64,
    knots_v_len: usize,
    srf_cvs: *const f64,
    srf_cvs_len: usize,
    direction: *const f64,
    sample_count: usize,
    out_max_dev: *mut f64,
) -> i32 {
    if out_max_dev.is_null() || !raw_span_is_valid(out_max_dev.cast_const(), 1) {
        return ERR_INVALID;
    }
    if ranges_overlap(out_max_dev.cast_const(), 1, curve_knots, curve_knots_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, curve_cvs, curve_cvs_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, knots_u, knots_u_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, knots_v, knots_v_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, srf_cvs, srf_cvs_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, direction, 3)
    {
        return ERR_INVALID;
    }
    let Some(ck) = (unsafe { checked_slice(curve_knots, curve_knots_len) }) else {
        return ERR_INVALID;
    };
    let Some(ccvs) = (unsafe { checked_slice(curve_cvs, curve_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(ku) = (unsafe { checked_slice(knots_u, knots_u_len) }) else {
        return ERR_INVALID;
    };
    let Some(kv) = (unsafe { checked_slice(knots_v, knots_v_len) }) else {
        return ERR_INVALID;
    };
    let Some(scvs) = (unsafe { checked_slice(srf_cvs, srf_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    let Some(surface) = NurbsSurfaceData::new(degree_u, degree_v, cv_u, cv_v, ku, kv, scvs) else {
        return ERR_INVALID;
    };
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];
    let Some(dev) =
        measure_nurbs_curve_surface_deviation(curve_degree, ck, ccvs, &surface, dir, sample_count)
    else {
        return ERR_INVALID;
    };
    unsafe {
        out_max_dev.write(dev);
    }
    OK
}

/// Compute the exact 4x4 row-major affine projection matrix onto a plane
/// across the C ABI.
///
/// Returns `0` on success, `-6` if plane normal is zero-length, `-7` if
/// explicit direction is zero-length, `-3` if direction lies in the plane, or
/// `-1` on invalid pointers/overlap/non-finite inputs.
///
/// # Safety
/// `origin` and `normal` must each reference 3 `f64` values; `direction` must
/// reference 3 `f64` values when `has_direction != 0`; `out_matrix16` must
/// reference 16 writable `f64` values disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_plane_transform_v1(
    origin: *const f64,
    normal: *const f64,
    has_direction: u8,
    direction: *const f64,
    out_matrix16: *mut f64,
) -> i32 {
    if has_direction > 1 {
        return ERR_INVALID;
    }
    if out_matrix16.is_null()
        || !raw_span_is_valid(out_matrix16.cast_const(), 16)
        || ranges_overlap(origin, 3, out_matrix16.cast_const(), 16)
        || ranges_overlap(normal, 3, out_matrix16.cast_const(), 16)
    {
        return ERR_INVALID;
    }
    if has_direction == 1 && ranges_overlap(direction, 3, out_matrix16.cast_const(), 16) {
        return ERR_INVALID;
    }
    let Some(o_slice) = (unsafe { checked_slice(origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(n_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };
    let dir_opt = if has_direction == 1 {
        let Some(d_slice) = (unsafe { checked_slice(direction, 3) }) else {
            return ERR_INVALID;
        };
        Some([d_slice[0], d_slice[1], d_slice[2]])
    } else {
        None
    };
    let o = [o_slice[0], o_slice[1], o_slice[2]];
    let n = [n_slice[0], n_slice[1], n_slice[2]];
    match plane_projection_matrix(o, n, dir_opt) {
        Ok(m) => {
            unsafe {
                std::ptr::copy_nonoverlapping(m.as_ptr(), out_matrix16, 16);
            }
            OK
        }
        Err(PlaneProjectError::InvalidInput) => ERR_INVALID,
        Err(PlaneProjectError::ZeroNormal) => ERR_ZERO_NORMAL,
        Err(PlaneProjectError::ZeroDirection) => ERR_ZERO_DIRECTION,
        Err(PlaneProjectError::ParallelToPlane) => ERR_PARALLEL_TO_PLANE,
    }
}

/// Project a single 3D point onto a plane across the C ABI.
///
/// Returns `0` on success, `-6` if plane normal is zero-length, `-7` if
/// explicit direction is zero-length, `-3` if direction lies in the plane, or
/// `-1` on invalid pointers/overlap/non-finite inputs.
///
/// # Safety
/// `point`, `origin`, and `normal` must each reference 3 `f64` values;
/// `direction` must reference 3 `f64` values when `has_direction != 0`;
/// `out_point` must reference 3 writable `f64` values disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_point_plane_v1(
    point: *const f64,
    origin: *const f64,
    normal: *const f64,
    has_direction: u8,
    direction: *const f64,
    out_point: *mut f64,
) -> i32 {
    if has_direction > 1 {
        return ERR_INVALID;
    }
    if out_point.is_null()
        || !raw_span_is_valid(out_point.cast_const(), 3)
        || ranges_overlap(point, 3, out_point.cast_const(), 3)
        || ranges_overlap(origin, 3, out_point.cast_const(), 3)
        || ranges_overlap(normal, 3, out_point.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    if has_direction == 1 && ranges_overlap(direction, 3, out_point.cast_const(), 3) {
        return ERR_INVALID;
    }
    let Some(p_slice) = (unsafe { checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(o_slice) = (unsafe { checked_slice(origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(n_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };
    let dir_opt = if has_direction == 1 {
        let Some(d_slice) = (unsafe { checked_slice(direction, 3) }) else {
            return ERR_INVALID;
        };
        Some([d_slice[0], d_slice[1], d_slice[2]])
    } else {
        None
    };
    let p = [p_slice[0], p_slice[1], p_slice[2]];
    let o = [o_slice[0], o_slice[1], o_slice[2]];
    let n = [n_slice[0], n_slice[1], n_slice[2]];
    match project_point_to_plane(p, o, n, dir_opt) {
        Ok(res) => {
            unsafe {
                std::ptr::copy_nonoverlapping(res.as_ptr(), out_point, 3);
            }
            OK
        }
        Err(PlaneProjectError::InvalidInput) => ERR_INVALID,
        Err(PlaneProjectError::ZeroNormal) => ERR_ZERO_NORMAL,
        Err(PlaneProjectError::ZeroDirection) => ERR_ZERO_DIRECTION,
        Err(PlaneProjectError::ParallelToPlane) => ERR_PARALLEL_TO_PLANE,
    }
}

/// Compute pre/post-projection bounding-box diagonals and collapse flag across
/// the C ABI.
///
/// # Safety
/// `before_min`, `before_max`, `after_min`, `after_max` must each reference 3
/// `f64` values; output pointers must each reference 1 writable value and be
/// pairwise disjoint and disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_check_bbox_collapse_v1(
    before_min: *const f64,
    before_max: *const f64,
    after_min: *const f64,
    after_max: *const f64,
    tolerance: f64,
    out_before_diag: *mut f64,
    out_after_diag: *mut f64,
    out_collapsed: *mut u8,
) -> i32 {
    if out_before_diag.is_null()
        || out_after_diag.is_null()
        || out_collapsed.is_null()
        || !raw_span_is_valid(out_before_diag.cast_const(), 1)
        || !raw_span_is_valid(out_after_diag.cast_const(), 1)
        || !raw_span_is_valid(out_collapsed.cast_const(), 1)
        || ranges_overlap(
            out_before_diag.cast_const(),
            1,
            out_after_diag.cast_const(),
            1,
        )
        || ranges_overlap(
            out_before_diag.cast_const(),
            1,
            out_collapsed.cast_const(),
            1,
        )
        || ranges_overlap(
            out_after_diag.cast_const(),
            1,
            out_collapsed.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }
    let inputs = [before_min, before_max, after_min, after_max];
    for &inp in &inputs {
        if ranges_overlap(inp, 3, out_before_diag.cast_const(), 1)
            || ranges_overlap(inp, 3, out_after_diag.cast_const(), 1)
            || ranges_overlap(inp, 3, out_collapsed.cast_const(), 1)
        {
            return ERR_INVALID;
        }
    }
    let Some(bmin) = (unsafe { checked_slice(before_min, 3) }) else {
        return ERR_INVALID;
    };
    let Some(bmax) = (unsafe { checked_slice(before_max, 3) }) else {
        return ERR_INVALID;
    };
    let Some(amin) = (unsafe { checked_slice(after_min, 3) }) else {
        return ERR_INVALID;
    };
    let Some(amax) = (unsafe { checked_slice(after_max, 3) }) else {
        return ERR_INVALID;
    };
    let Some((before, after, collapsed)) = check_bbox_collapse(
        [bmin[0], bmin[1], bmin[2]],
        [bmax[0], bmax[1], bmax[2]],
        [amin[0], amin[1], amin[2]],
        [amax[0], amax[1], amax[2]],
        tolerance,
    ) else {
        return ERR_INVALID;
    };
    unsafe {
        out_before_diag.write(before);
        out_after_diag.write(after);
        out_collapsed.write(u8::from(collapsed));
    }
    OK
}

/// Evaluate single-point pull foot ambiguity across the C ABI.
///
/// # Safety
/// `out_is_ambiguous` and `out_separation` must each reference 1 writable value
/// and be disjoint from each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pull_foot_ambiguity_v1(
    distance: f64,
    ambiguous: u8,
    out_is_ambiguous: *mut u8,
    out_separation: *mut f64,
) -> i32 {
    if ambiguous > 1
        || out_is_ambiguous.is_null()
        || out_separation.is_null()
        || !raw_span_is_valid(out_is_ambiguous.cast_const(), 1)
        || !raw_span_is_valid(out_separation.cast_const(), 1)
        || ranges_overlap(
            out_is_ambiguous.cast_const(),
            1,
            out_separation.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }
    let Some(res) = pull_foot_ambiguity(distance, ambiguous == 1) else {
        return ERR_INVALID;
    };
    match res {
        Some(sep) => unsafe {
            out_is_ambiguous.write(1);
            out_separation.write(sep);
        },
        None => unsafe {
            out_is_ambiguous.write(0);
            out_separation.write(0.0);
        },
    }
    OK
}

/// Generate `samples + 1` uniformly spaced parameter values over `[t0, t1]`
/// across the C ABI.
///
/// Returns `0` on success, `1` (`ERR_SHORT_BUFFER`) if `out_cap < samples + 1`,
/// or `-1` on invalid input.
///
/// # Safety
/// `out_params` must reference `out_cap` writable `f64` values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pull_sample_params_v1(
    t0: f64,
    t1: f64,
    samples: usize,
    out_params: *mut f64,
    out_cap: usize,
) -> i32 {
    let Some(needed) = samples.checked_add(1) else {
        return ERR_INVALID;
    };
    if out_params.is_null() || !raw_span_is_valid(out_params.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    if out_cap < needed {
        return ERR_SHORT_BUFFER;
    }
    let Some(params) = pull_sample_params(t0, t1, samples) else {
        return ERR_INVALID;
    };
    unsafe {
        std::ptr::copy_nonoverlapping(params.as_ptr(), out_params, needed);
    }
    OK
}

/// Scan a sampled pull locus for coarse-grid foot ambiguity across the C ABI.
///
/// # Safety
/// `params`, `distances`, and `ambiguous_flags` must each reference `count`
/// values; output pointers must each reference 1 writable value and be pairwise
/// disjoint and disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pull_analyze_locus_v1(
    params: *const f64,
    distances: *const f64,
    ambiguous_flags: *const u8,
    count: usize,
    out_is_ambiguous: *mut u8,
    out_amb_index: *mut usize,
    out_amb_t: *mut f64,
    out_amb_sep: *mut f64,
) -> i32 {
    if out_is_ambiguous.is_null()
        || out_amb_index.is_null()
        || out_amb_t.is_null()
        || out_amb_sep.is_null()
        || !raw_span_is_valid(out_is_ambiguous.cast_const(), 1)
        || !raw_span_is_valid(out_amb_index.cast_const(), 1)
        || !raw_span_is_valid(out_amb_t.cast_const(), 1)
        || !raw_span_is_valid(out_amb_sep.cast_const(), 1)
        || ranges_overlap(
            out_is_ambiguous.cast_const(),
            1,
            out_amb_index.cast_const(),
            1,
        )
        || ranges_overlap(out_is_ambiguous.cast_const(), 1, out_amb_t.cast_const(), 1)
        || ranges_overlap(
            out_is_ambiguous.cast_const(),
            1,
            out_amb_sep.cast_const(),
            1,
        )
        || ranges_overlap(out_amb_index.cast_const(), 1, out_amb_t.cast_const(), 1)
        || ranges_overlap(out_amb_index.cast_const(), 1, out_amb_sep.cast_const(), 1)
        || ranges_overlap(out_amb_t.cast_const(), 1, out_amb_sep.cast_const(), 1)
        || ranges_overlap(params, count, out_is_ambiguous.cast_const(), 1)
        || ranges_overlap(params, count, out_amb_index.cast_const(), 1)
        || ranges_overlap(params, count, out_amb_t.cast_const(), 1)
        || ranges_overlap(params, count, out_amb_sep.cast_const(), 1)
        || ranges_overlap(distances, count, out_is_ambiguous.cast_const(), 1)
        || ranges_overlap(distances, count, out_amb_index.cast_const(), 1)
        || ranges_overlap(distances, count, out_amb_t.cast_const(), 1)
        || ranges_overlap(distances, count, out_amb_sep.cast_const(), 1)
        || ranges_overlap(ambiguous_flags, count, out_is_ambiguous.cast_const(), 1)
        || ranges_overlap(ambiguous_flags, count, out_amb_index.cast_const(), 1)
        || ranges_overlap(ambiguous_flags, count, out_amb_t.cast_const(), 1)
        || ranges_overlap(ambiguous_flags, count, out_amb_sep.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(p_slice) = (unsafe { checked_slice(params, count) }) else {
        return ERR_INVALID;
    };
    let Some(d_slice) = (unsafe { checked_slice(distances, count) }) else {
        return ERR_INVALID;
    };
    let Some(a_slice) = (unsafe { checked_slice(ambiguous_flags, count) }) else {
        return ERR_INVALID;
    };
    let Some(res) = pull_check_locus_ambiguity(p_slice, d_slice, a_slice) else {
        return ERR_INVALID;
    };
    match res {
        Some((idx, t, sep)) => unsafe {
            out_is_ambiguous.write(1);
            out_amb_index.write(idx);
            out_amb_t.write(t);
            out_amb_sep.write(sep);
        },
        None => unsafe {
            out_is_ambiguous.write(0);
            out_amb_index.write(0);
            out_amb_t.write(0.0);
            out_amb_sep.write(0.0);
        },
    }
    OK
}

/// Evaluate maximum deviation across a pull fit's sampled locus and tolerance
/// convergence across the C ABI.
///
/// # Safety
/// `deviations` must reference `count` `f64` values; `out_max_dev` and
/// `out_within_tol` must each reference 1 writable value, disjoint from each
/// other and from `deviations`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pull_evaluate_deviations_v1(
    deviations: *const f64,
    count: usize,
    tolerance: f64,
    out_max_dev: *mut f64,
    out_within_tol: *mut u8,
) -> i32 {
    if out_max_dev.is_null()
        || out_within_tol.is_null()
        || !raw_span_is_valid(out_max_dev.cast_const(), 1)
        || !raw_span_is_valid(out_within_tol.cast_const(), 1)
        || ranges_overlap(out_max_dev.cast_const(), 1, out_within_tol.cast_const(), 1)
        || ranges_overlap(deviations, count, out_max_dev.cast_const(), 1)
        || ranges_overlap(deviations, count, out_within_tol.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(d_slice) = (unsafe { checked_slice(deviations, count) }) else {
        return ERR_INVALID;
    };
    let Some((max_dev, within)) = pull_evaluate_deviations(d_slice, tolerance) else {
        return ERR_INVALID;
    };
    unsafe {
        out_max_dev.write(max_dev);
        out_within_tol.write(u8::from(within));
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planar_patch_z(z: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        // Bilinear NURBS surface on [-10, 10] x [-10, 10] at height z.
        let ku = vec![0.0, 1.0];
        let kv = vec![0.0, 1.0];
        let cvs = vec![
            -10.0, -10.0, z, 1.0, // (0, 0)
            -10.0, 10.0, z, 1.0, // (0, 1)
            10.0, -10.0, z, 1.0, // (1, 0)
            10.0, 10.0, z, 1.0, // (1, 1)
        ];
        (ku, kv, cvs)
    }

    fn parabolic_dome() -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        // Degree 2 x 2 NURBS surface: z(u, v) = 4 - (x^2 + y^2) / 25 on [-5, 5]^2.
        // Bezier control points for x in [-5, 0, 5], y in [-5, 0, 5]:
        // For f(t) = 1 - (2t-1)^2 = 4t(1-t), Bezier ordinates are [0, 2, 0] -> midpoint value 1.
        // Here z(x,y) = 4 - x^2/25 - y^2/25 = 2 + (1 - x^2/25) + (1 - y^2/25)
        // Bezier values for (1 - (2t-1)^2) are [0, 2, 0].
        let ku = vec![0.0, 0.0, 1.0, 1.0];
        let kv = vec![0.0, 0.0, 1.0, 1.0];
        let xs = [-5.0, 0.0, 5.0];
        let ys = [-5.0, 0.0, 5.0];
        let bx = [0.0, 2.0, 0.0];
        let by = [0.0, 2.0, 0.0];
        let mut cvs = Vec::new();
        for (i, &x) in xs.iter().enumerate() {
            for (j, &y) in ys.iter().enumerate() {
                let z = 2.0 + bx[i] + by[j];
                cvs.extend_from_slice(&[x, y, z, 1.0]);
            }
        }
        (ku, kv, cvs)
    }

    #[test]
    fn direction_cplane_z_normalizes_and_view_validates() {
        let d =
            resolve_project_direction(DirectionMode::CPlaneZ, [0.0, 0.0, 5.0], None, true, false)
                .expect("CPlaneZ should normalize");
        assert!((d[2] - 1.0).abs() < 1e-12);

        assert_eq!(
            resolve_project_direction(DirectionMode::View, [0.0, 0.0, 1.0], None, true, false),
            Err(DirectionError::NoViewCamera)
        );
        assert_eq!(
            resolve_project_direction(
                DirectionMode::View,
                [0.0, 0.0, 1.0],
                Some([1.0, 0.0, 0.0]),
                true,
                false
            ),
            Err(DirectionError::ParallelToPlane)
        );
        // On a general surface (`check_plane_angle = false`), horizontal view is valid.
        let horiz = resolve_project_direction(
            DirectionMode::View,
            [0.0, 0.0, 1.0],
            Some([3.0, 4.0, 0.0]),
            false,
            false,
        )
        .expect("horizontal view allowed for surface target");
        assert!((horiz[0] - 0.6).abs() < 1e-12 && (horiz[1] - 0.8).abs() < 1e-12);

        // CPlaneZ stays valid in a perspective viewport.
        let d_persp =
            resolve_project_direction(DirectionMode::CPlaneZ, [0.0, 0.0, 5.0], None, true, true)
                .expect("CPlaneZ should succeed in perspective viewport");
        assert_eq!(d_persp, [0.0, 0.0, 1.0]);
        // OURS: Direction=View refuses perspective viewports by name, even with
        // a valid camera direction that would otherwise be admitted.
        assert_eq!(
            resolve_project_direction(
                DirectionMode::View,
                [0.0, 0.0, 1.0],
                Some([0.0, 0.0, -1.0]),
                true,
                true
            ),
            Err(DirectionError::PerspectiveView)
        );
        let mut out = [7.0; 3];
        let n = [0.0, 0.0, 1.0];
        let v = [0.0, 0.0, -1.0];
        let code = unsafe {
            narwhal_pure_core_project_direction_v2(
                DIR_MODE_VIEW,
                n.as_ptr(),
                1,
                v.as_ptr(),
                1,
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, ERR_PERSPECTIVE_VIEW);
        assert_eq!(out, [7.0; 3], "refusal must not write the output");
        let code = unsafe {
            narwhal_pure_core_project_direction_v2(
                DIR_MODE_VIEW,
                n.as_ptr(),
                1,
                v.as_ptr(),
                1,
                2,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, ERR_INVALID, "is_perspective must be a strict boolean");
    }

    #[test]
    fn output_layer_v2_routes_current_input_target_and_named() {
        let layers = ["Default", "Curves", "Surfaces"];
        assert_eq!(
            resolve_project_output_layer_v2("Current", Some(1), Some(2), &layers),
            Ok(None)
        );
        assert_eq!(
            resolve_project_output_layer_v2("Input", Some(1), Some(2), &layers),
            Ok(Some(1))
        );
        assert_eq!(
            resolve_project_output_layer_v2("TargetObject", Some(1), Some(2), &layers),
            Ok(Some(2))
        );
        assert_eq!(
            resolve_project_output_layer_v2("TargetObject", Some(1), None, &layers),
            Err(OutputLayerError::NeedsTargetObject)
        );
        assert_eq!(
            resolve_project_output_layer_v2("surfaces", Some(1), None, &layers),
            Ok(Some(2))
        );
        assert_eq!(
            resolve_project_output_layer_v2("NonExistent", Some(1), Some(2), &layers),
            Err(OutputLayerError::UnknownLayer)
        );
    }

    #[test]
    fn ray_project_onto_planar_patch_orthogonal_and_oblique() {
        let (ku, kv, cvs) = planar_patch_z(3.0);
        let srf = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs).unwrap();

        let pts = [[1.0, 2.0, 10.0], [-4.0, 5.0, -2.0]];
        let got = project_points_onto_nurbs_surface(&srf, &pts, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert!((got[0][0] - 1.0).abs() < 1e-9);
        assert!((got[0][1] - 2.0).abs() < 1e-9);
        assert!((got[0][2] - 3.0).abs() < 1e-9);
        assert!((got[1][0] - (-4.0)).abs() < 1e-9);
        assert!((got[1][1] - 5.0).abs() < 1e-9);
        assert!((got[1][2] - 3.0).abs() < 1e-9);

        // Oblique direction (1, 0, -1): from (0, 2, 8) to z=3 travels s=5 -> (5, 2, 3).
        let ob =
            project_points_onto_nurbs_surface(&srf, &[[0.0, 2.0, 8.0]], [1.0, 0.0, -1.0], 1e-2)
                .unwrap();
        assert!((ob[0][0] - 5.0).abs() < 1e-9);
        assert!((ob[0][1] - 2.0).abs() < 1e-9);
        assert!((ob[0][2] - 3.0).abs() < 1e-9);

        // Ray outside the patch misses cleanly.
        let miss =
            project_points_onto_nurbs_surface(&srf, &[[25.0, 0.0, 10.0]], [0.0, 0.0, -1.0], 1e-2);
        assert_eq!(miss, Err(SurfaceProjectError::Miss { point_index: 0 }));
    }

    #[test]
    fn loose_projection_onto_curved_dome_measures_exact_hits_and_nonzero_deviation() {
        let (ku, kv, cvs) = parabolic_dome();
        let srf = NurbsSurfaceData::new(2, 2, 3, 3, &ku, &kv, &cvs).unwrap();

        // A degree-1 straight line from (-4, 0, 10) to (4, 0, 10):
        // At x = +-4, y = 0: z_surface = 4 - 16/25 = 3.36.
        // Loose moves the 2 endpoints to (-4, 0, 3.36) and (4, 0, 3.36).
        // The resulting straight chord sits at z = 3.36, while the dome center (0, 0) is at z = 4.0!
        // So deviation is strictly > 0 (~0.64 at the center).
        let pts = [[-4.0, 0.0, 10.0], [4.0, 0.0, 10.0]];
        let projected =
            project_points_onto_nurbs_surface(&srf, &pts, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert!((projected[0][2] - 3.36).abs() < 1e-6);
        assert!((projected[1][2] - 3.36).abs() < 1e-6);

        let curve_knots = [0.0, 1.0];
        let curve_cvs = [
            projected[0][0],
            projected[0][1],
            projected[0][2],
            1.0,
            projected[1][0],
            projected[1][1],
            projected[1][2],
            1.0,
        ];
        let dev = measure_nurbs_curve_surface_deviation(
            1,
            &curve_knots,
            &curve_cvs,
            &srf,
            [0.0, 0.0, -1.0],
            65,
        )
        .unwrap();
        // At x=0, y=0, dome is z=4.0, chord is z=3.36 -> true Euclidean distance <= 0.64, > 0.5.
        assert!(
            dev > 0.5 && dev <= 0.641,
            "expected ~0.64 deviation, got {dev}"
        );
    }

    #[test]
    fn ffi_guards_reject_null_short_buffer_and_overlap() {
        let n = [0.0, 0.0, 1.0];
        let mut out = [0.0; 3];
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_direction_v2(
                    DIR_MODE_VIEW,
                    n.as_ptr(),
                    0,
                    std::ptr::null(),
                    1,
                    0,
                    out.as_mut_ptr()
                ),
                ERR_NO_VIEW_CAMERA
            );
            // Overlap between cplane_normal and out_dir
            assert_eq!(
                narwhal_pure_core_project_direction_v2(
                    DIR_MODE_CPLANE_Z,
                    out.as_ptr(),
                    0,
                    std::ptr::null(),
                    1,
                    0,
                    out.as_mut_ptr()
                ),
                ERR_INVALID
            );
        }

        let (ku, kv, cvs) = planar_patch_z(0.0);
        let pts = [1.0, 2.0, 5.0];
        let dir = [0.0, 0.0, -1.0];
        let mut short = [0.0; 2];
        let mut miss_idx = 99usize;
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_points_nurbs_surface_v1(
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    pts.as_ptr(),
                    1,
                    dir.as_ptr(),
                    1e-2,
                    short.as_mut_ptr(),
                    2,
                    &mut miss_idx
                ),
                ERR_SHORT_BUFFER
            );
        }
    }

    /// Build an exact 9-CV degree-2 rational NURBS circle in the XY plane at `z`.
    fn nurbs_circle_xy(radius: f64, z: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let r = radius;
        // Standard 4-arc openNURBS circle: 9 CVs, degree 2, 10 openNURBS knots.
        let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let cvs = vec![
            r, 0.0, z, 1.0, // 0
            r, r, z, w, // 1
            0.0, r, z, 1.0, // 2
            -r, r, z, w, // 3
            -r, 0.0, z, 1.0, // 4
            -r, -r, z, w, // 5
            0.0, -r, z, 1.0, // 6
            r, -r, z, w, // 7
            r, 0.0, z, 1.0, // 8
        ];
        (knots, cvs)
    }

    fn line_edge_xy(a: [f64; 3], b: [f64; 3]) -> (Vec<f64>, Vec<f64>) {
        (
            vec![0.0, 1.0],
            vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        )
    }

    #[test]
    fn exact_nurbs_disc_accepts_sub_chord_interior_at_r3_and_r100() {
        // Disc r=3 on [-3, 3]^2: mid-chord angle pi/64, 1e-3 inside (r=2.999)
        // would be wrongly refused by a fixed 64-gon (chord sagitta 3.6e-3).
        let ku = vec![0.0, 1.0];
        let kv = vec![0.0, 1.0];
        let cvs3 = vec![
            -3.0, -3.0, 0.0, 1.0, -3.0, 3.0, 0.0, 1.0, 3.0, -3.0, 0.0, 1.0, 3.0, 3.0, 0.0, 1.0,
        ];
        let (ck3, ccvs3) = nurbs_circle_xy(3.0, 0.0);
        let srf3 = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs3).unwrap();
        let edge3 = TrimEdgeCurveData::new(2, &ck3, &ccvs3, false).unwrap();
        let face3 = BrepFaceSpec {
            surface: srf3,
            trim_loops: vec![(true, vec![edge3])],
        };

        let theta = std::f64::consts::PI / 64.0;
        let pts3 = [
            [1.0, 1.0, 10.0],
            [2.999 * theta.cos(), 2.999 * theta.sin(), 10.0], // 1e-3 inside at mid-chord
            [3.001 * theta.cos(), 3.001 * theta.sin(), 10.0], // 1e-3 outside at mid-chord
            [3.0, 0.0, 10.0],                                 // on exact boundary
            [2.7, 2.7, 10.0],                                 // outside disc, inside [-3,3]^2
            [10.0, 0.0, 10.0],                                // misses underlying surface
        ];
        let hits3 =
            project_points_onto_brep_faces(vec![face3], &pts3, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert!(matches!(hits3[0], BrepFaceHit::Hit { face_index: 0, .. }));
        assert!(
            matches!(hits3[1], BrepFaceHit::Hit { face_index: 0, .. }),
            "r=2.999 at mid-chord angle must be accepted on r=3 disc, got {:?}",
            hits3[1]
        );
        assert_eq!(hits3[2], BrepFaceHit::OutsideTrim);
        assert!(matches!(hits3[3], BrepFaceHit::Hit { face_index: 0, .. }));
        assert_eq!(hits3[4], BrepFaceHit::OutsideTrim);
        assert_eq!(hits3[5], BrepFaceHit::Miss);

        // Disc r=100 on [-100, 100]^2: 0.05 inside at mid-chord angle (r=99.95)
        // would be wrongly refused by a fixed 64-gon (chord sagitta 0.12).
        let cvs100 = vec![
            -100.0, -100.0, 0.0, 1.0, -100.0, 100.0, 0.0, 1.0, 100.0, -100.0, 0.0, 1.0, 100.0,
            100.0, 0.0, 1.0,
        ];
        let (ck100, ccvs100) = nurbs_circle_xy(100.0, 0.0);
        let srf100 = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs100).unwrap();
        let edge100 = TrimEdgeCurveData::new(2, &ck100, &ccvs100, false).unwrap();
        let face100 = BrepFaceSpec {
            surface: srf100,
            trim_loops: vec![(true, vec![edge100])],
        };
        let pts100 = [
            [99.95 * theta.cos(), 99.95 * theta.sin(), 10.0], // 0.05 inside at mid-chord
            [100.05 * theta.cos(), 100.05 * theta.sin(), 10.0], // 0.05 outside at mid-chord
        ];
        let hits100 =
            project_points_onto_brep_faces(vec![face100], &pts100, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert!(
            matches!(hits100[0], BrepFaceHit::Hit { face_index: 0, .. }),
            "r=99.95 at mid-chord angle must be accepted on r=100 disc, got {:?}",
            hits100[0]
        );
        assert_eq!(hits100[1], BrepFaceHit::OutsideTrim);
    }

    #[test]
    fn exact_nurbs_circular_hole_refuses_r2997_and_r2999() {
        // Planar face [-10, 10]^2 with outer square [-5, 5]^2 and circular hole r=3.
        let (ku, kv, cvs) = planar_patch_z(0.0);
        let srf = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs).unwrap();
        let (k0, c0) = line_edge_xy([-5.0, -5.0, 0.0], [5.0, -5.0, 0.0]);
        let (k1, c1) = line_edge_xy([5.0, -5.0, 0.0], [5.0, 5.0, 0.0]);
        let (k2, c2) = line_edge_xy([5.0, 5.0, 0.0], [-5.0, 5.0, 0.0]);
        let (k3, c3) = line_edge_xy([-5.0, 5.0, 0.0], [-5.0, -5.0, 0.0]);
        let (hk, hcvs) = nurbs_circle_xy(3.0, 0.0);

        let outer = vec![
            TrimEdgeCurveData::new(1, &k0, &c0, false).unwrap(),
            TrimEdgeCurveData::new(1, &k1, &c1, false).unwrap(),
            TrimEdgeCurveData::new(1, &k2, &c2, false).unwrap(),
            TrimEdgeCurveData::new(1, &k3, &c3, false).unwrap(),
        ];
        let hole = vec![TrimEdgeCurveData::new(2, &hk, &hcvs, true).unwrap()];
        let face = BrepFaceSpec {
            surface: srf,
            trim_loops: vec![(true, outer), (false, hole)],
        };

        let theta = std::f64::consts::PI / 64.0;
        let pts = [
            [0.2, 0.3, 10.0],                                 // deep inside hole -> OutsideTrim
            [2.997 * theta.cos(), 2.997 * theta.sin(), 10.0], // inside r=3 hole at mid-chord
            [2.999 * theta.cos(), 2.999 * theta.sin(), 10.0], // 1e-3 inside r=3 hole at mid-chord
            [2.999, 0.0, 10.0],                               // 1e-3 inside r=3 hole at angle 0
            [3.01 * theta.cos(), 3.01 * theta.sin(), 10.0],   // outside hole, inside outer square
        ];
        let hits =
            project_points_onto_brep_faces(vec![face], &pts, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert_eq!(hits[0], BrepFaceHit::OutsideTrim);
        assert_eq!(
            hits[1],
            BrepFaceHit::OutsideTrim,
            "r=2.997 inside r=3 hole must be refused"
        );
        assert_eq!(
            hits[2],
            BrepFaceHit::OutsideTrim,
            "r=2.999 inside r=3 hole must be refused"
        );
        assert_eq!(
            hits[3],
            BrepFaceHit::OutsideTrim,
            "r=2.999 at angle 0 inside r=3 hole must be refused"
        );
        assert!(matches!(hits[4], BrepFaceHit::Hit { face_index: 0, .. }));
    }

    #[test]
    fn brep_faces_ffi_nearest_hit_and_overlap_guards() {
        // Two parallel faces: face 0 at z=0 (farther), face 1 at z=4 (nearer to z=20).
        let (ku0, kv0, cvs0) = planar_patch_z(0.0);
        let (ku1, kv1, cvs1) = planar_patch_z(4.0);
        let f_deg_u = [1usize, 1];
        let f_deg_v = [1usize, 1];
        let f_cv_u = [2usize, 2];
        let f_cv_v = [2usize, 2];
        let f_ku_cnt = [ku0.len(), ku1.len()];
        let f_kv_cnt = [kv0.len(), kv1.len()];
        let f_lp_cnt = [0usize, 0];
        let mut all_ku = ku0;
        all_ku.extend_from_slice(&ku1);
        let mut all_kv = kv0;
        all_kv.extend_from_slice(&kv1);
        let mut all_scvs = cvs0;
        all_scvs.extend_from_slice(&cvs1);

        let pts = [1.0, 2.0, 20.0, 1.0, 2.0, 2.0];
        let dir = [0.0, 0.0, -1.0];
        let mut out_pts = [0.0_f64; 6];
        let mut out_status = [99u8; 2];
        let mut out_faces = [-9i32; 2];

        unsafe {
            assert_eq!(
                narwhal_pure_core_project_points_brep_faces_v1(
                    2,
                    f_deg_u.as_ptr(),
                    f_deg_v.as_ptr(),
                    f_cv_u.as_ptr(),
                    f_cv_v.as_ptr(),
                    f_ku_cnt.as_ptr(),
                    f_kv_cnt.as_ptr(),
                    f_lp_cnt.as_ptr(),
                    all_ku.as_ptr(),
                    all_ku.len(),
                    all_kv.as_ptr(),
                    all_kv.len(),
                    all_scvs.as_ptr(),
                    all_scvs.len(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    pts.as_ptr(),
                    2,
                    dir.as_ptr(),
                    1e-2,
                    out_pts.as_mut_ptr(),
                    out_pts.len(),
                    out_status.as_mut_ptr(),
                    out_status.len(),
                    out_faces.as_mut_ptr(),
                    out_faces.len(),
                ),
                OK
            );
            // Point 0 at z=20 hits nearer face 1 (z=4).
            // Point 1 at z=2 is equidistant from z=0 (forward along -Z) and z=4 (backward),
            // so tie-breaker picks forward face 0 (z=0).
            assert_eq!(out_status, [TRIM_STATUS_HIT, TRIM_STATUS_HIT]);
            assert_eq!(out_faces, [1, 0]);
            assert!((out_pts[2] - 4.0).abs() < 1e-6);
            assert!(out_pts[5].abs() < 1e-6);

            // Reject overlapping out_points and points.
            assert_eq!(
                narwhal_pure_core_project_points_brep_faces_v1(
                    2,
                    f_deg_u.as_ptr(),
                    f_deg_v.as_ptr(),
                    f_cv_u.as_ptr(),
                    f_cv_v.as_ptr(),
                    f_ku_cnt.as_ptr(),
                    f_kv_cnt.as_ptr(),
                    f_lp_cnt.as_ptr(),
                    all_ku.as_ptr(),
                    all_ku.len(),
                    all_kv.as_ptr(),
                    all_kv.len(),
                    all_scvs.as_ptr(),
                    all_scvs.len(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    out_pts.as_ptr(),
                    2,
                    dir.as_ptr(),
                    1e-2,
                    out_pts.as_mut_ptr(),
                    out_pts.len(),
                    out_status.as_mut_ptr(),
                    out_status.len(),
                    out_faces.as_mut_ptr(),
                    out_faces.len(),
                ),
                ERR_INVALID
            );

            // Reject short out_face_indices buffer.
            assert_eq!(
                narwhal_pure_core_project_points_brep_faces_v1(
                    2,
                    f_deg_u.as_ptr(),
                    f_deg_v.as_ptr(),
                    f_cv_u.as_ptr(),
                    f_cv_v.as_ptr(),
                    f_ku_cnt.as_ptr(),
                    f_kv_cnt.as_ptr(),
                    f_lp_cnt.as_ptr(),
                    all_ku.as_ptr(),
                    all_ku.len(),
                    all_kv.as_ptr(),
                    all_kv.len(),
                    all_scvs.as_ptr(),
                    all_scvs.len(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    pts.as_ptr(),
                    2,
                    dir.as_ptr(),
                    1e-2,
                    out_pts.as_mut_ptr(),
                    out_pts.len(),
                    out_status.as_mut_ptr(),
                    out_status.len(),
                    out_faces.as_mut_ptr(),
                    1,
                ),
                ERR_SHORT_BUFFER
            );
        }
    }

    #[test]
    fn ffi_maybe_uninit_outputs_ok_and_error_paths() {
        use std::mem::MaybeUninit;

        // 1. narwhal_pure_core_project_direction_v2: OK and error paths with uninit output.
        let normal = [0.0, 0.0, 2.0];
        let mut out_dir = MaybeUninit::<[f64; 3]>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_direction_v2(
                    DIR_MODE_CPLANE_Z,
                    normal.as_ptr(),
                    0,
                    std::ptr::null(),
                    1,
                    0,
                    out_dir.as_mut_ptr().cast::<f64>(),
                ),
                OK
            );
            assert_eq!(out_dir.assume_init(), [0.0, 0.0, 1.0]);

            let mut err_dir = MaybeUninit::<[f64; 3]>::uninit();
            assert_eq!(
                narwhal_pure_core_project_direction_v2(
                    DIR_MODE_VIEW,
                    normal.as_ptr(),
                    0,
                    std::ptr::null(),
                    1,
                    0,
                    err_dir.as_mut_ptr().cast::<f64>(),
                ),
                ERR_NO_VIEW_CAMERA
            );
        }

        // 2. narwhal_pure_core_project_output_layer_v2: OK and error paths with uninit output.
        let mode_ok = b"TargetObject";
        let mode_bad = b"NoSuchLayer";
        let names = b"Default\0Surfaces";
        let mut out_layer = MaybeUninit::<i32>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    mode_ok.as_ptr(),
                    mode_ok.len(),
                    1,
                    0,
                    1,
                    3,
                    names.as_ptr(),
                    names.len(),
                    out_layer.as_mut_ptr(),
                ),
                OK
            );
            assert_eq!(out_layer.assume_init(), 3);

            let mut err_layer = MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    mode_bad.as_ptr(),
                    mode_bad.len(),
                    1,
                    0,
                    0,
                    0,
                    names.as_ptr(),
                    names.len(),
                    err_layer.as_mut_ptr(),
                ),
                ERR_UNKNOWN_LAYER
            );
        }

        // 3. narwhal_pure_core_project_points_nurbs_surface_v1: OK and ERR_MISS with uninit outputs.
        let (ku, kv, cvs) = planar_patch_z(0.0);
        let dir = [0.0, 0.0, -1.0];
        let pt_hit = [1.0, 2.0, 5.0];
        let pt_miss = [100.0, 2.0, 5.0];
        let mut out_pt = MaybeUninit::<[f64; 3]>::uninit();
        let mut out_miss = MaybeUninit::<usize>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_points_nurbs_surface_v1(
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    pt_hit.as_ptr(),
                    1,
                    dir.as_ptr(),
                    1e-2,
                    out_pt.as_mut_ptr().cast::<f64>(),
                    3,
                    out_miss.as_mut_ptr(),
                ),
                OK
            );
            let p = out_pt.assume_init();
            assert!((p[0] - 1.0).abs() < 1e-6 && (p[1] - 2.0).abs() < 1e-6 && p[2].abs() < 1e-6);

            let mut out_pt_err = MaybeUninit::<[f64; 3]>::uninit();
            let mut out_miss_err = MaybeUninit::<usize>::uninit();
            assert_eq!(
                narwhal_pure_core_project_points_nurbs_surface_v1(
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    pt_miss.as_ptr(),
                    1,
                    dir.as_ptr(),
                    1e-2,
                    out_pt_err.as_mut_ptr().cast::<f64>(),
                    3,
                    out_miss_err.as_mut_ptr(),
                ),
                ERR_MISS
            );
            assert_eq!(out_miss_err.assume_init(), 0);
        }

        // 4. narwhal_pure_core_project_points_brep_faces_v1: OK and error paths with uninit outputs.
        let f_deg_u = [1usize];
        let f_deg_v = [1usize];
        let f_cv_u = [2usize];
        let f_cv_v = [2usize];
        let f_ku_cnt = [ku.len()];
        let f_kv_cnt = [kv.len()];
        let f_lp_cnt = [0usize];
        let mut out_brep_pts = MaybeUninit::<[f64; 3]>::uninit();
        let mut out_brep_status = MaybeUninit::<[u8; 1]>::uninit();
        let mut out_brep_faces = MaybeUninit::<[i32; 1]>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_points_brep_faces_v1(
                    1,
                    f_deg_u.as_ptr(),
                    f_deg_v.as_ptr(),
                    f_cv_u.as_ptr(),
                    f_cv_v.as_ptr(),
                    f_ku_cnt.as_ptr(),
                    f_kv_cnt.as_ptr(),
                    f_lp_cnt.as_ptr(),
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    pt_hit.as_ptr(),
                    1,
                    dir.as_ptr(),
                    1e-2,
                    out_brep_pts.as_mut_ptr().cast::<f64>(),
                    3,
                    out_brep_status.as_mut_ptr().cast::<u8>(),
                    1,
                    out_brep_faces.as_mut_ptr().cast::<i32>(),
                    1,
                ),
                OK
            );
            assert_eq!(out_brep_status.assume_init(), [TRIM_STATUS_HIT]);
            assert_eq!(out_brep_faces.assume_init(), [0]);
            let bp = out_brep_pts.assume_init();
            assert!((bp[0] - 1.0).abs() < 1e-6 && bp[2].abs() < 1e-6);

            let mut err_pts = MaybeUninit::<[f64; 3]>::uninit();
            let mut err_st = MaybeUninit::<[u8; 1]>::uninit();
            let mut err_fi = MaybeUninit::<[i32; 1]>::uninit();
            assert_eq!(
                narwhal_pure_core_project_points_brep_faces_v1(
                    0,
                    f_deg_u.as_ptr(),
                    f_deg_v.as_ptr(),
                    f_cv_u.as_ptr(),
                    f_cv_v.as_ptr(),
                    f_ku_cnt.as_ptr(),
                    f_kv_cnt.as_ptr(),
                    f_lp_cnt.as_ptr(),
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    pt_hit.as_ptr(),
                    1,
                    dir.as_ptr(),
                    1e-2,
                    err_pts.as_mut_ptr().cast::<f64>(),
                    3,
                    err_st.as_mut_ptr().cast::<u8>(),
                    1,
                    err_fi.as_mut_ptr().cast::<i32>(),
                    1,
                ),
                ERR_INVALID
            );
        }

        // 5. narwhal_pure_core_project_loose_deviation_v1: OK and error paths with uninit output.
        let ck = [0.0, 1.0];
        let ccvs = [-2.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0];
        let mut out_dev = MaybeUninit::<f64>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_loose_deviation_v1(
                    1,
                    ck.as_ptr(),
                    ck.len(),
                    ccvs.as_ptr(),
                    ccvs.len(),
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    dir.as_ptr(),
                    17,
                    out_dev.as_mut_ptr(),
                ),
                OK
            );
            assert!(out_dev.assume_init() <= 1e-9);

            let mut err_dev = MaybeUninit::<f64>::uninit();
            assert_eq!(
                narwhal_pure_core_project_loose_deviation_v1(
                    1,
                    ck.as_ptr(),
                    ck.len(),
                    ccvs.as_ptr(),
                    ccvs.len(),
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    dir.as_ptr(),
                    1, // invalid sample_count < 2
                    err_dev.as_mut_ptr(),
                ),
                ERR_INVALID
            );
        }
    }

    #[test]
    fn output_layer_v2_current_input_policy_and_ffi_safety() {
        use std::mem::MaybeUninit;

        // Pure Rust policy for Current vs Input (shared by Project, DupEdge, DupBorder).
        assert_eq!(
            resolve_project_output_layer_v2("Current", Some(2), None, &[]),
            Ok(None)
        );
        assert_eq!(
            resolve_project_output_layer_v2("Input", Some(2), None, &[]),
            Ok(Some(2))
        );
        assert_eq!(
            resolve_project_output_layer_v2("Input", None, None, &[]),
            Ok(None)
        );
        assert_eq!(
            resolve_project_output_layer_v2("Input", Some(-1), None, &[]),
            Err(OutputLayerError::InvalidInput)
        );
        assert_eq!(
            resolve_project_output_layer_v2("", Some(2), None, &[]),
            Err(OutputLayerError::UnknownLayer)
        );

        let cur = b"Current";
        let inp = b"Input";
        let bad_utf8 = [0xFFu8, 0xFEu8];

        unsafe {
            // Current -> OK and writes -1 into uninitialized out_layer.
            let mut out_cur = MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    cur.as_ptr(),
                    cur.len(),
                    1,
                    2,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    out_cur.as_mut_ptr(),
                ),
                OK
            );
            assert_eq!(out_cur.assume_init(), -1);

            // Input -> OK and writes layer index B (2) into uninitialized out_layer.
            let mut out_inp = MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    inp.as_ptr(),
                    inp.len(),
                    1,
                    2,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    out_inp.as_mut_ptr(),
                ),
                OK
            );
            assert_eq!(out_inp.assume_init(), 2);

            // Null out_layer -> ERR_INVALID.
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    inp.as_ptr(),
                    inp.len(),
                    1,
                    2,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                ),
                ERR_INVALID
            );

            // Invalid boolean flag (has_input_layer > 1) -> ERR_INVALID.
            let mut out_err = MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    inp.as_ptr(),
                    inp.len(),
                    2,
                    2,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    out_err.as_mut_ptr(),
                ),
                ERR_INVALID
            );

            // Negative input layer -> ERR_INVALID.
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    inp.as_ptr(),
                    inp.len(),
                    1,
                    -5,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    out_err.as_mut_ptr(),
                ),
                ERR_INVALID
            );

            // Invalid UTF-8 mode -> ERR_INVALID.
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    bad_utf8.as_ptr(),
                    bad_utf8.len(),
                    1,
                    2,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    out_err.as_mut_ptr(),
                ),
                ERR_INVALID
            );

            // Pointer overlap: mode_ptr aliases out_layer -> ERR_INVALID.
            let mut overlap_buf = [0i32; 4];
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    overlap_buf.as_ptr().cast::<u8>(),
                    std::mem::size_of::<i32>(),
                    1,
                    2,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    overlap_buf.as_mut_ptr(),
                ),
                ERR_INVALID
            );

            // Pointer overlap: layer_names_ptr aliases out_layer -> ERR_INVALID.
            assert_eq!(
                narwhal_pure_core_project_output_layer_v2(
                    inp.as_ptr(),
                    inp.len(),
                    1,
                    2,
                    0,
                    0,
                    overlap_buf.as_ptr().cast::<u8>(),
                    std::mem::size_of::<i32>(),
                    overlap_buf.as_mut_ptr(),
                ),
                ERR_INVALID
            );
        }
    }

    fn mat4_mul(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
        let mut out = [0.0_f64; 16];
        for i in 0..4 {
            for j in 0..4 {
                let mut sum = 0.0;
                for k in 0..4 {
                    sum += a[i * 4 + k] * b[k * 4 + j];
                }
                out[i * 4 + j] = sum;
            }
        }
        out
    }

    fn mat4_apply_point(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
        [
            m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
            m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
            m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
        ]
    }

    // Ported from spike/test_project_cmd.py (ProjectNativeCoreTests): oblique View
    // normalization, Front-view rational-circle control points and a rotated
    // parallel view checked against an independent closed form.
    #[test]
    fn view_direction_front_circle_and_rotated_view_closed_form() {
        let v = resolve_project_direction(
            DirectionMode::View,
            [0.0, 0.0, 1.0],
            Some([1.0, 0.0, -1.0]),
            true,
            false,
        )
        .unwrap();
        let s = 1.0 / 2.0_f64.sqrt();
        assert!((v[0] - s).abs() < 1e-12 && v[1].abs() < 1e-12 && (v[2] + s).abs() < 1e-12);

        let (r, c) = (3.0, [1.5, -5.0, 2.0]);
        let ring = [
            (r, 0.0),
            (r, r),
            (0.0, r),
            (-r, r),
            (-r, 0.0),
            (-r, -r),
            (0.0, -r),
            (r, -r),
            (r, 0.0),
        ];
        let y = [0.0, 1.0, 0.0];
        let front = plane_projection_matrix([0.0; 3], y, Some(y)).unwrap();
        for (dx, dz) in ring {
            let p = [c[0] + dx, c[1], c[2] + dz];
            let want = [p[0], p[1] + 5.0, p[2]];
            let m = mat4_apply_point(&front, p);
            let d = project_point_to_plane(p, [0.0; 3], y, Some(y)).unwrap();
            for k in 0..3 {
                assert!((m[k] - want[k]).abs() < 1e-12 && (d[k] - want[k]).abs() < 1e-12);
            }
        }

        let vd = [3.0, -4.0, -5.0];
        let z = [0.0, 0.0, 1.0];
        let rot = plane_projection_matrix([0.0; 3], z, Some(vd)).unwrap();
        for p in [[1.0, 2.0, 5.0], [-3.5, 4.25, 10.0], [0.0, -1.0, -2.5]] {
            let t = p[2] / vd[2];
            let want = [p[0] - t * vd[0], p[1] - t * vd[1], 0.0];
            let m = mat4_apply_point(&rot, p);
            let d = project_point_to_plane(p, [0.0; 3], z, Some(vd)).unwrap();
            for k in 0..3 {
                assert!((m[k] - want[k]).abs() < 1e-12 && (d[k] - want[k]).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn plane_projection_world_xy_tilted_oblique_idempotent_and_refusals() {
        // 1. World XY plane at z = 0, orthogonal projection.
        let m_xy = plane_projection_matrix([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        let p = [3.5, -2.25, 7.0];
        let proj = mat4_apply_point(&m_xy, p);
        assert!((proj[0] - 3.5).abs() < 1e-13);
        assert!((proj[1] + 2.25).abs() < 1e-13);
        assert!(proj[2].abs() < 1e-13);
        let direct = project_point_to_plane(p, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        for c in 0..3 {
            assert!((proj[c] - direct[c]).abs() < 1e-14);
        }
        // Idempotent: P * P == P.
        let m_xy_sq = mat4_mul(&m_xy, &m_xy);
        for i in 0..16 {
            assert!((m_xy_sq[i] - m_xy[i]).abs() < 1e-13);
        }

        // 2. Tilted plane with non-unit normal (1, 1, 1) through (1, 2, 3), orthogonal.
        let o_tilt = [1.0, 2.0, 3.0];
        let n_tilt = [1.0, 1.0, 1.0];
        let m_tilt = plane_projection_matrix(o_tilt, n_tilt, None).unwrap();
        let q = [4.0, 5.0, 6.0];
        // (q - o) = (3, 3, 3), parallel to n_tilt -> projects straight back to (1, 2, 3).
        let q_proj = mat4_apply_point(&m_tilt, q);
        let q_direct = project_point_to_plane(q, o_tilt, n_tilt, None).unwrap();
        for c in 0..3 {
            assert!((q_proj[c] - o_tilt[c]).abs() < 1e-13);
            assert!((q_direct[c] - o_tilt[c]).abs() < 1e-13);
        }
        // General point projects onto the plane: (P(x) - o) . n == 0.
        let r = [-2.0, 9.0, 1.5];
        let r_proj = mat4_apply_point(&m_tilt, r);
        assert!(dot3(sub3(r_proj, o_tilt), n_tilt).abs() < 1e-12);
        let m_tilt_sq = mat4_mul(&m_tilt, &m_tilt);
        for i in 0..16 {
            assert!((m_tilt_sq[i] - m_tilt[i]).abs() < 1e-13);
        }

        // 3. Oblique projection onto z = 2 along direction (1, 0, -1).
        let o_z2 = [0.0, 0.0, 2.0];
        let n_z = [0.0, 0.0, 1.0];
        let d_obl = [1.0, 0.0, -1.0];
        let m_obl = plane_projection_matrix(o_z2, n_z, Some(d_obl)).unwrap();
        // From (1, 5, 6) along (1, 0, -1) to z = 2 moves +4 in x -> (5, 5, 2).
        let s = [1.0, 5.0, 6.0];
        let s_proj = mat4_apply_point(&m_obl, s);
        let s_direct = project_point_to_plane(s, o_z2, n_z, Some(d_obl)).unwrap();
        assert!((s_proj[0] - 5.0).abs() < 1e-13);
        assert!((s_proj[1] - 5.0).abs() < 1e-13);
        assert!((s_proj[2] - 2.0).abs() < 1e-13);
        for c in 0..3 {
            assert!((s_proj[c] - s_direct[c]).abs() < 1e-14);
        }
        let m_obl_sq = mat4_mul(&m_obl, &m_obl);
        for i in 0..16 {
            assert!((m_obl_sq[i] - m_obl[i]).abs() < 1e-13);
        }

        // 4. Refusals: parallel direction, zero normal, zero direction, non-finite.
        assert_eq!(
            plane_projection_matrix([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], Some([1.0, 2.0, 0.0])),
            Err(PlaneProjectError::ParallelToPlane)
        );
        assert_eq!(
            project_point_to_plane(p, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], Some([1.0, 0.0, 0.0])),
            Err(PlaneProjectError::ParallelToPlane)
        );
        assert_eq!(
            plane_projection_matrix([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], None),
            Err(PlaneProjectError::ZeroNormal)
        );
        assert_eq!(
            plane_projection_matrix([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], Some([0.0, 0.0, 0.0])),
            Err(PlaneProjectError::ZeroDirection)
        );
        assert_eq!(
            plane_projection_matrix([f64::NAN, 0.0, 0.0], [0.0, 0.0, 1.0], None),
            Err(PlaneProjectError::InvalidInput)
        );
    }

    #[test]
    fn bbox_collapse_refuses_perpendicular_and_preserves_tiny_planar_curve() {
        // Vertical segment (length 10) collapsing to 0 -> collapsed = true.
        let (b, a, c) = check_bbox_collapse(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 10.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.01,
        )
        .unwrap();
        assert!((b - 10.0).abs() < 1e-12);
        assert!(a.abs() < 1e-12);
        assert!(c);

        // Tiny flat curve already lying in the plane (0.00023 < tol=0.01) -> NOT collapsed.
        let (b2, a2, c2) = check_bbox_collapse(
            [0.0, 0.0, 0.0],
            [0.00023, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.00023, 0.0, 0.0],
            0.01,
        )
        .unwrap();
        assert!((b2 - 0.00023).abs() < 1e-12);
        assert!((a2 - 0.00023).abs() < 1e-12);
        assert!(!c2);

        // Tiny vertical curve (0.00023) collapsing to 0 -> collapsed = true.
        let (_, _, c3) = check_bbox_collapse(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.00023],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.01,
        )
        .unwrap();
        assert!(c3);

        // Negative or NaN tolerance -> None.
        assert!(check_bbox_collapse([0.0; 3], [1.0; 3], [0.0; 3], [1.0; 3], -0.01).is_none());
        assert!(check_bbox_collapse([0.0; 3], [1.0; 3], [0.0; 3], [1.0; 3], f64::NAN).is_none());
    }

    #[test]
    fn pull_helpers_handle_ambiguity_sampling_and_deviations() {
        assert_eq!(pull_foot_ambiguity(5.0, false), Some(None));
        assert_eq!(pull_foot_ambiguity(5.0, true), Some(Some(10.0)));
        assert_eq!(pull_foot_ambiguity(-1.0, true), None);
        assert_eq!(pull_foot_ambiguity(f64::NAN, false), None);

        let params = pull_sample_params(0.0, 10.0, 16).unwrap();
        assert_eq!(params.len(), 17);
        assert!((params[0] - 0.0).abs() < 1e-14);
        assert!((params[8] - 5.0).abs() < 1e-14);
        assert!((params[16] - 10.0).abs() < 1e-14);
        assert!(pull_sample_params(5.0, 1.0, 16).is_none());
        assert!(pull_sample_params(0.0, 1.0, 0).is_none());

        let distances = vec![3.0; 17];
        let mut flags = vec![0u8; 17];
        assert_eq!(
            pull_check_locus_ambiguity(&params, &distances, &flags),
            Some(None)
        );
        flags[4] = 1;
        assert_eq!(
            pull_check_locus_ambiguity(&params, &distances, &flags),
            Some(Some((4, params[4], 6.0)))
        );

        let (max_d, ok) = pull_evaluate_deviations(&[0.001, 0.008, 0.004], 0.01).unwrap();
        assert!((max_d - 0.008).abs() < 1e-14);
        assert!(ok);
        let (max_d2, ok2) = pull_evaluate_deviations(&[0.001, 0.025, 0.004], 0.01).unwrap();
        assert!((max_d2 - 0.025).abs() < 1e-14);
        assert!(!ok2);
    }

    #[test]
    fn plane_and_pull_ffi_guards_reject_bad_pointers_and_preserve_outputs_on_error() {
        let origin = [0.0_f64, 0.0, 0.0];
        let normal = [0.0_f64, 0.0, 1.0];
        let parallel = [1.0_f64, 0.0, 0.0];
        let mut mat = [42.0_f64; 16];
        let mut pt = [99.0_f64; 3];

        unsafe {
            // Parallel direction leaves output untouched.
            assert_eq!(
                narwhal_pure_core_project_plane_transform_v1(
                    origin.as_ptr(),
                    normal.as_ptr(),
                    1,
                    parallel.as_ptr(),
                    mat.as_mut_ptr(),
                ),
                ERR_PARALLEL_TO_PLANE
            );
            assert!(mat.iter().all(|&v| v == 42.0));

            // Invalid flag and overlap rejected.
            assert_eq!(
                narwhal_pure_core_project_plane_transform_v1(
                    origin.as_ptr(),
                    normal.as_ptr(),
                    2,
                    std::ptr::null(),
                    mat.as_mut_ptr(),
                ),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_project_plane_transform_v1(
                    mat.as_ptr(),
                    normal.as_ptr(),
                    0,
                    std::ptr::null(),
                    mat.as_mut_ptr(),
                ),
                ERR_INVALID
            );

            // Point projection FFI error preserves output buffer.
            assert_eq!(
                narwhal_pure_core_project_point_plane_v1(
                    [1.0, 2.0, 3.0].as_ptr(),
                    origin.as_ptr(),
                    normal.as_ptr(),
                    1,
                    parallel.as_ptr(),
                    pt.as_mut_ptr(),
                ),
                ERR_PARALLEL_TO_PLANE
            );
            assert!(pt.iter().all(|&v| v == 99.0));

            // Collapse check FFI rejects overlapping output pointers.
            let mut b = 7.0_f64;
            let mut c = 0u8;
            assert_eq!(
                narwhal_pure_core_project_check_bbox_collapse_v1(
                    origin.as_ptr(),
                    normal.as_ptr(),
                    origin.as_ptr(),
                    origin.as_ptr(),
                    0.01,
                    &mut b,
                    &mut b,
                    &mut c,
                ),
                ERR_INVALID
            );

            // Pull sample params short buffer returns ERR_SHORT_BUFFER without writing.
            let mut short_buf = [123.0_f64; 4];
            assert_eq!(
                narwhal_pure_core_pull_sample_params_v1(0.0, 1.0, 8, short_buf.as_mut_ptr(), 4),
                ERR_SHORT_BUFFER
            );
            assert!(short_buf.iter().all(|&v| v == 123.0));

            // Pull foot ambiguity FFI.
            let mut is_amb = 9u8;
            let mut sep = -5.0_f64;
            assert_eq!(
                narwhal_pure_core_pull_foot_ambiguity_v1(4.0, 1, &mut is_amb, &mut sep),
                OK
            );
            assert_eq!(is_amb, 1);
            assert!((sep - 8.0).abs() < 1e-14);
        }
    }

    #[test]
    fn offset_output_layer_policy_sticky_bothsides_and_ffi_safety() {
        use std::mem::MaybeUninit;

        // Input curve on layer A (1), current layer B (2):
        // OutputLayer=Input -> Some(1); OutputLayer=Current -> None (current).
        assert_eq!(
            resolve_offset_output_layer("Input", false, true, Some(1)),
            Ok(Some(1))
        );
        assert_eq!(
            resolve_offset_output_layer("Current", false, true, Some(1)),
            Ok(None)
        );
        // Cap=Flat|Round without explicit OutputLayer routes to Input; explicit Current overrides.
        assert_eq!(
            resolve_offset_output_layer("Current", true, false, Some(1)),
            Ok(Some(1))
        );
        assert_eq!(
            resolve_offset_output_layer("Current", true, true, Some(1)),
            Ok(None)
        );
        // Offset rejects Project-only modes and arbitrary layer names.
        assert_eq!(
            resolve_offset_output_layer("TargetObject", false, true, Some(1)),
            Err(OutputLayerError::UnknownLayer)
        );
        assert_eq!(
            resolve_offset_output_layer("LayerA", false, true, Some(1)),
            Err(OutputLayerError::UnknownLayer)
        );
        assert_eq!(
            resolve_offset_output_layer("", false, true, Some(1)),
            Err(OutputLayerError::UnknownLayer)
        );
        assert_eq!(
            resolve_offset_output_layer("Input", false, true, Some(-1)),
            Err(OutputLayerError::InvalidInput)
        );

        // BothSides=Yes places BOTH results on the chosen layer.
        assert_eq!(
            resolve_offset_output_layer_copies("Input", false, true, Some(1), 2),
            Ok(vec![Some(1), Some(1)])
        );
        assert_eq!(
            resolve_offset_output_layer_copies("Current", false, true, Some(1), 2),
            Ok(vec![None, None])
        );

        // Multi-input batch preserves per-curve input layer when OutputLayer=Input.
        assert_eq!(
            resolve_offset_output_layers("Input", false, true, &[Some(1), Some(3)]),
            Ok(vec![Some(1), Some(3)])
        );
        assert_eq!(
            resolve_offset_output_layers("Current", false, true, &[Some(1), Some(3)]),
            Ok(vec![None, None])
        );

        // Sticky state starts at Current, remembers valid updates, and preserves state on invalid input.
        let mut sticky = OffsetOutputLayerSticky::new();
        assert_eq!(sticky.current(), "Current");
        assert_eq!(sticky.resolve(false, false, Some(1)), Ok(None));
        assert_eq!(sticky.set("Input"), Ok("Input"));
        assert_eq!(sticky.current(), "Input");
        assert_eq!(sticky.resolve(false, false, Some(1)), Ok(Some(1)));
        assert_eq!(sticky.set("Bogus"), Err(OutputLayerError::UnknownLayer));
        assert_eq!(sticky.current(), "Input");
        assert_eq!(sticky.set("Current"), Ok("Current"));
        assert_eq!(sticky.resolve(false, true, Some(1)), Ok(None));

        // C ABI: Current -> -1, Input -> 1, invalid mode -> ERR_UNKNOWN_LAYER, guard violations -> ERR_INVALID.
        let cur = b"Current";
        let inp = b"Input";
        let bad = b"TargetObject";
        let bad_utf8 = [0xFFu8, 0xFEu8];
        unsafe {
            let mut out = MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    cur.as_ptr(),
                    cur.len(),
                    0,
                    1,
                    1,
                    1,
                    out.as_mut_ptr(),
                ),
                OK
            );
            assert_eq!(out.assume_init(), -1);

            let mut out_inp = MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    inp.as_ptr(),
                    inp.len(),
                    0,
                    1,
                    1,
                    1,
                    out_inp.as_mut_ptr(),
                ),
                OK
            );
            assert_eq!(out_inp.assume_init(), 1);

            let mut untouched = 77i32;
            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    bad.as_ptr(),
                    bad.len(),
                    0,
                    1,
                    1,
                    1,
                    &mut untouched,
                ),
                ERR_UNKNOWN_LAYER
            );
            assert_eq!(untouched, 77);

            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    bad_utf8.as_ptr(),
                    bad_utf8.len(),
                    0,
                    1,
                    1,
                    1,
                    &mut untouched,
                ),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    inp.as_ptr(),
                    inp.len(),
                    2,
                    1,
                    1,
                    1,
                    &mut untouched,
                ),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    inp.as_ptr(),
                    inp.len(),
                    0,
                    1,
                    1,
                    1,
                    std::ptr::null_mut(),
                ),
                ERR_INVALID
            );

            let mut overlap = [0i32; 4];
            assert_eq!(
                narwhal_pure_core_offset_output_layer_v1(
                    overlap.as_ptr().cast::<u8>(),
                    std::mem::size_of::<i32>(),
                    0,
                    1,
                    1,
                    1,
                    overlap.as_mut_ptr(),
                ),
                ERR_INVALID
            );
        }
    }
}
