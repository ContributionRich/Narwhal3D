//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure deterministic planning for the Extrude command family:
//! - two-point Direction normalization;
//! - SetBasePoint signed projection distance;
//! - the unified `Extrude` parameter set (Straight/Tapered, Normal/axis/view/picked
//!   direction, BothSides, Flip), taper clamping and collapse detection.
//!
//! No document geometry is owned here; all FFI slices are validated before
//! forming Rust references and no output is written on error.

use std::mem::MaybeUninit;

const EXTRUDE_PLAN_ABI_VERSION: u32 = 1;
const DIR_EPS: f64 = 1e-12;

pub const ERR_OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_DEGENERATE: i32 = -4;

fn vec3_finite(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize3(v: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(v) {
        return Err(ERR_INVALID);
    }
    let len = dot3(v, v).sqrt();
    if !len.is_finite() || len <= DIR_EPS {
        return Err(ERR_DEGENERATE);
    }
    Ok([v[0] / len, v[1] / len, v[2] / len])
}

/// Normalize the direction vector from `base` to `second`.
pub fn direction_from_points(base: [f64; 3], second: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(base) || !vec3_finite(second) {
        return Err(ERR_INVALID);
    }
    normalize3([
        second[0] - base[0],
        second[1] - base[1],
        second[2] - base[2],
    ])
}

/// The unit normal of the plane a curve lies in, from points sampled along it (Newell's
/// method over the closed point loop), or `None` when the points are not planar within
/// `max(1e-7, extent * 1e-6)` or are collinear. Open planar curves have a plane too, so
/// ExtrudeCrv extrudes them perpendicular to it (MEASURED commands/extrudecrv.htm: the
/// default direction is the curve-plane normal; only a non-planar curve uses the CPlane).
pub fn curve_plane_normal(points: &[[f64; 3]]) -> Option<[f64; 3]> {
    if points.len() < 3 || points.iter().any(|p| !vec3_finite(*p)) {
        return None;
    }
    let mut n = [0.0; 3];
    for (i, a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let o = points[0];
    let extent = points
        .iter()
        .map(|p| {
            dot3(
                [p[0] - o[0], p[1] - o[1], p[2] - o[2]],
                [p[0] - o[0], p[1] - o[1], p[2] - o[2]],
            )
            .sqrt()
        })
        .fold(0.0_f64, f64::max);
    let len = dot3(n, n).sqrt();
    // Collinear points enclose (almost) no area: no plane.
    if !len.is_finite() || len <= 1e-9 * extent * extent || len <= DIR_EPS {
        return None;
    }
    let unit = [n[0] / len, n[1] / len, n[2] / len];
    let tol = (extent * 1e-6).max(1e-7);
    points
        .iter()
        .all(|p| dot3([p[0] - o[0], p[1] - o[1], p[2] - o[2]], unit).abs() <= tol)
        .then_some(unit)
}

/// The direction a curve extrudes along when none was picked: its plane normal turned to the
/// positive `cplane_z` side (a perpendicular one keeps its sign), else `cplane_z`.
pub fn default_direction(normal: Option<[f64; 3]>, cplane_z: [f64; 3]) -> Result<[f64; 3], i32> {
    if !vec3_finite(cplane_z) || normal.is_some_and(|n| !vec3_finite(n)) {
        return Err(ERR_INVALID);
    }
    Ok(match normal {
        None => cplane_z,
        Some(n) if dot3(n, cplane_z) < -1e-9 => [-n[0], -n[1], -n[2]],
        Some(n) => n,
    })
}

/// Compute the signed projection of `point - base` along unit `direction`.
pub fn signed_distance_from_base(
    base: [f64; 3],
    point: [f64; 3],
    direction: [f64; 3],
) -> Result<f64, i32> {
    if !vec3_finite(base) || !vec3_finite(point) {
        return Err(ERR_INVALID);
    }
    let unit = normalize3(direction)?;
    let delta = [point[0] - base[0], point[1] - base[1], point[2] - base[2]];
    let dist = dot3(delta, unit);
    if !dist.is_finite() {
        return Err(ERR_INVALID);
    }
    Ok(dist)
}

fn spans_overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_bytes) = a_len.checked_mul(std::mem::size_of::<A>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(std::mem::size_of::<B>()) else {
        return true;
    };
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn checked_uninit_slice_mut<'a, T>(
    ptr: *mut T,
    len: usize,
) -> Option<&'a mut [MaybeUninit<T>]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !crate::raw_span_is_valid(ptr.cast_const(), len) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<T>>(), len) })
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_extrude_plan_abi() -> u32 {
    EXTRUDE_PLAN_ABI_VERSION
}

/// Normalize the direction from 3D point `base` to `second`.
///
/// # Safety
/// `base` and `second` must point to 3 initialized `f64` values; `out_dir` must
/// point to 3 writable `f64` values not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_direction_v1(
    base: *const f64,
    second: *const f64,
    out_dir: *mut f64,
) -> i32 {
    if spans_overlap(base, 3, out_dir, 3) || spans_overlap(second, 3, out_dir, 3) {
        return ERR_INVALID;
    }
    let Some(a) = (unsafe { crate::checked_slice(base, 3) }) else {
        return ERR_INVALID;
    };
    let Some(b) = (unsafe { crate::checked_slice(second, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dir, 3) }) else {
        return ERR_INVALID;
    };
    match direction_from_points([a[0], a[1], a[2]], [b[0], b[1], b[2]]) {
        Ok(dir) => {
            for i in 0..3 {
                out[i].write(dir[i]);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// `default_direction`; a null `normal` is a curve without a plane.
///
/// # Safety
/// `normal` is null or points to 3 initialized `f64` values, `cplane_z` points to 3, and
/// `out_dir` points to 3 writable `f64` values not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_default_direction_v1(
    normal: *const f64,
    cplane_z: *const f64,
    out_dir: *mut f64,
) -> i32 {
    if spans_overlap(cplane_z, 3, out_dir, 3)
        || (!normal.is_null() && spans_overlap(normal, 3, out_dir, 3))
    {
        return ERR_INVALID;
    }
    let n = if normal.is_null() {
        None
    } else {
        match unsafe { crate::checked_slice(normal, 3) } {
            Some(n) => Some([n[0], n[1], n[2]]),
            None => return ERR_INVALID,
        }
    };
    let Some(z) = (unsafe { crate::checked_slice(cplane_z, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dir, 3) }) else {
        return ERR_INVALID;
    };
    match default_direction(n, [z[0], z[1], z[2]]) {
        Ok(dir) => {
            for i in 0..3 {
                out[i].write(dir[i]);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Compute signed projection of `point - base` along `direction`.
///
/// # Safety
/// `base`, `point`, and `direction` must point to 3 initialized `f64` values;
/// `out_dist` must point to 1 writable `f64` not overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_signed_distance_v1(
    base: *const f64,
    point: *const f64,
    direction: *const f64,
    out_dist: *mut f64,
) -> i32 {
    if spans_overlap(base, 3, out_dist, 1)
        || spans_overlap(point, 3, out_dist, 1)
        || spans_overlap(direction, 3, out_dist, 1)
    {
        return ERR_INVALID;
    }
    let Some(b) = (unsafe { crate::checked_slice(base, 3) }) else {
        return ERR_INVALID;
    };
    let Some(p) = (unsafe { crate::checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(d) = (unsafe { crate::checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dist, 1) }) else {
        return ERR_INVALID;
    };
    match signed_distance_from_base([b[0], b[1], b[2]], [p[0], p[1], p[2]], [d[0], d[1], d[2]]) {
        Ok(dist) => {
            out[0].write(dist);
            ERR_OK
        }
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Unified Extrude: one parameter set for straight and tapered extrusion.
// ---------------------------------------------------------------------------

/// The safe taper range, in degrees. A value outside it is CLAMPED and reported,
/// never silently applied.
pub const TAPER_LIMIT_DEG: f64 = 89.0;
/// Smallest accepted extrusion distance, in model units.
pub const MIN_EXTRUDE_DISTANCE: f64 = 1e-9;

/// The direction was requested before the host supplied the axis it needs.
pub const ERR_MISSING_AXIS: i32 = -5;
/// The taper would consume the profile before the end of the extrusion.
pub const ERR_TAPER_COLLAPSE: i32 = -6;

/// `ExtrudePlan::flags` bit 0: the taper was clamped into the safe range.
pub const PLAN_CLAMPED: u32 = 1 << 0;
/// `ExtrudePlan::flags` bit 1: tapered BothSides must be built as two halves and
/// joined (the exact kernel has no single drafted prism across the profile).
pub const PLAN_SPLIT_HALVES: u32 = 1 << 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtrudeMode {
    Straight,
    Tapered,
}

impl ExtrudeMode {
    pub fn from_code(code: u32) -> Result<Self, i32> {
        match code {
            0 => Ok(Self::Straight),
            1 => Ok(Self::Tapered),
            _ => Err(ERR_INVALID),
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Straight => 0,
            Self::Tapered => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectionMode {
    /// The selected face/surface's normal, or the sketch profile's plane normal.
    Normal,
    X,
    Y,
    Z,
    /// Toward the viewer (the camera's forward vector is into the scene).
    View,
    /// A user-picked edge/axis/two points, supplied by the host.
    PickAxis,
}

impl DirectionMode {
    pub fn from_code(code: u32) -> Result<Self, i32> {
        match code {
            0 => Ok(Self::Normal),
            1 => Ok(Self::X),
            2 => Ok(Self::Y),
            3 => Ok(Self::Z),
            4 => Ok(Self::View),
            5 => Ok(Self::PickAxis),
            _ => Err(ERR_INVALID),
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::X => 1,
            Self::Y => 2,
            Self::Z => 3,
            Self::View => 4,
            Self::PickAxis => 5,
        }
    }
}

/// Every value the Extrude popup edits, in one copyable object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtrudeParams {
    pub mode: ExtrudeMode,
    pub direction_mode: DirectionMode,
    pub distance: f64,
    /// Degrees. Positive grows outward, negative shrinks inward. Ignored when Straight.
    pub taper_deg: f64,
    pub both_sides: bool,
    pub flip: bool,
    pub cap_ends: bool,
    pub keep_original: bool,
}

impl Default for ExtrudeParams {
    fn default() -> Self {
        Self {
            mode: ExtrudeMode::Straight,
            direction_mode: DirectionMode::Normal,
            distance: 10.0,
            taper_deg: 5.0,
            both_sides: false,
            flip: false,
            cap_ends: true,
            keep_original: false,
        }
    }
}

impl ExtrudeParams {
    /// `(effective taper in degrees, was clamped)`. Straight is exactly taper 0.
    pub fn effective_taper_deg(&self) -> Result<(f64, bool), i32> {
        match self.mode {
            ExtrudeMode::Straight => Ok((0.0, false)),
            ExtrudeMode::Tapered => clamp_taper(self.taper_deg),
        }
    }

    /// Refuse a non-finite/zero distance and a non-finite taper. A taper outside
    /// the safe range is NOT refused: it is clamped by `effective_taper_deg`.
    pub fn validate(&self) -> Result<(), i32> {
        if !self.distance.is_finite() {
            return Err(ERR_INVALID);
        }
        if self.distance.abs() < MIN_EXTRUDE_DISTANCE {
            return Err(ERR_DEGENERATE);
        }
        self.effective_taper_deg().map(|_| ())
    }
}

/// Clamp a taper angle into `[-TAPER_LIMIT_DEG, TAPER_LIMIT_DEG]`.
/// Returns `(clamped, was_clamped)`; a non-finite angle is refused.
pub fn clamp_taper(deg: f64) -> Result<(f64, bool), i32> {
    if !deg.is_finite() {
        return Err(ERR_INVALID);
    }
    let clamped = deg.clamp(-TAPER_LIMIT_DEG, TAPER_LIMIT_DEG);
    Ok((clamped, clamped != deg))
}

/// What the host knows about the current selection when resolving a direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionContext {
    /// Outward normal of the profile face, or the sketch profile's plane normal.
    pub face_normal: Option<[f64; 3]>,
    /// Camera forward vector, pointing from the camera INTO the scene.
    pub camera_forward: [f64; 3],
    /// The vector from the host's "Pick axis" interaction, if any.
    pub picked_axis: Option<[f64; 3]>,
}

impl Default for DirectionContext {
    fn default() -> Self {
        Self {
            face_normal: None,
            camera_forward: [0.0, 1.0, 0.0],
            picked_axis: None,
        }
    }
}

/// Resolve the extrusion direction as a UNIT vector; `flip` negates it.
pub fn resolve_direction(
    mode: DirectionMode,
    flip: bool,
    ctx: &DirectionContext,
) -> Result<[f64; 3], i32> {
    let raw = match mode {
        DirectionMode::Normal => ctx.face_normal.ok_or(ERR_INVALID)?,
        DirectionMode::X => [1.0, 0.0, 0.0],
        DirectionMode::Y => [0.0, 1.0, 0.0],
        DirectionMode::Z => [0.0, 0.0, 1.0],
        DirectionMode::View => {
            let f = ctx.camera_forward;
            if !vec3_finite(f) {
                return Err(ERR_INVALID);
            }
            [-f[0], -f[1], -f[2]]
        }
        DirectionMode::PickAxis => ctx.picked_axis.ok_or(ERR_MISSING_AXIS)?,
    };
    let unit = normalize3(raw)?;
    Ok(if flip {
        [-unit[0], -unit[1], -unit[2]]
    } else {
        unit
    })
}

/// One planned extrusion along its resolved unit direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtrudePlan {
    pub direction: [f64; 3],
    /// Signed offset along `direction` where the extrusion starts.
    pub start: f64,
    /// Signed offset along `direction` where it ends.
    pub end: f64,
    /// The clamped taper actually used (0 when Straight).
    pub taper_deg: f64,
    /// Cross-section growth at the far end (`length * tan(taper)`), signed.
    pub taper_growth: f64,
    pub flags: u32,
}

impl ExtrudePlan {
    pub fn clamped(&self) -> bool {
        self.flags & PLAN_CLAMPED != 0
    }

    pub fn split_halves(&self) -> bool {
        self.flags & PLAN_SPLIT_HALVES != 0
    }
}

/// Plan one extrusion. `profile_extent` is the smallest distance from the profile's
/// interior reference to its boundary (see `profile_min_extent`); it is only used to
/// refuse a taper that would consume the profile. `f64::INFINITY` means the host has
/// not measured the profile, so that early refusal is skipped and the exact kernel
/// decides.
pub fn plan_extrusion(
    params: &ExtrudeParams,
    ctx: &DirectionContext,
    profile_extent: f64,
) -> Result<ExtrudePlan, i32> {
    params.validate()?;
    if profile_extent.is_nan() || profile_extent < 0.0 {
        return Err(ERR_INVALID);
    }
    let direction = resolve_direction(params.direction_mode, params.flip, ctx)?;
    let d = params.distance;
    let (start, end) = if params.both_sides { (-d, d) } else { (0.0, d) };
    let (taper_deg, clamped) = params.effective_taper_deg()?;
    // Each side of a BothSides extrusion runs the full distance from the profile.
    let side_length = d.abs();
    let taper_growth = side_length * narwhal_detmath::DetMath::dtan(taper_deg.to_radians());
    if taper_deg < 0.0 && profile_extent.is_finite() && profile_extent + taper_growth <= 1e-12 {
        return Err(ERR_TAPER_COLLAPSE);
    }
    let mut flags = 0;
    if clamped {
        flags |= PLAN_CLAMPED;
    }
    if params.both_sides && taper_deg != 0.0 {
        flags |= PLAN_SPLIT_HALVES;
    }
    Ok(ExtrudePlan {
        direction,
        start,
        end,
        taper_deg,
        taper_growth,
        flags,
    })
}

/// Distance from `point` to the segment `a`-`b`.
fn point_segment_distance(point: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len2 = dot3(ab, ab);
    let t = if len2 <= 0.0 {
        0.0
    } else {
        (dot3([point[0] - a[0], point[1] - a[1], point[2] - a[2]], ab) / len2).clamp(0.0, 1.0)
    };
    let q = [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t];
    let v = [point[0] - q[0], point[1] - q[1], point[2] - q[2]];
    dot3(v, v).sqrt()
}

/// The smallest distance from the sample centroid to the sampled polyline: a
/// conservative profile extent for taper-collapse detection.
pub fn profile_min_extent(points: &[[f64; 3]]) -> Result<f64, i32> {
    if points.len() < 2 {
        return Err(ERR_INVALID);
    }
    if points.iter().any(|p| !vec3_finite(*p)) {
        return Err(ERR_INVALID);
    }
    let n = points.len() as f64;
    let centroid = [
        points.iter().map(|p| p[0]).sum::<f64>() / n,
        points.iter().map(|p| p[1]).sum::<f64>() / n,
        points.iter().map(|p| p[2]).sum::<f64>() / n,
    ];
    let mut best = f64::INFINITY;
    for pair in points.windows(2) {
        best = best.min(point_segment_distance(centroid, pair[0], pair[1]));
    }
    // A closed profile repeats its first point; cover the closing segment too.
    let (first, last) = (points[0], points[points.len() - 1]);
    if dot3(
        [first[0] - last[0], first[1] - last[1], first[2] - last[2]],
        [first[0] - last[0], first[1] - last[1], first[2] - last[2]],
    ) > 1e-18
    {
        best = best.min(point_segment_distance(centroid, last, first));
    }
    if !best.is_finite() {
        return Err(ERR_INVALID);
    }
    Ok(best)
}

// ---- C ABI ----------------------------------------------------------------

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_extrude_unified_abi() -> u32 {
    1
}

/// `resolve_direction` over the C ABI. `normal` and `picked_axis` are null or
/// point to 3 initialized `f64` values; `camera_forward` points to 3; `out_dir`
/// points to 3 writable values not overlapping any input.
///
/// # Safety
/// See the pointer contract above.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_direction_mode_v1(
    mode: u32,
    flip: u32,
    normal: *const f64,
    camera_forward: *const f64,
    picked_axis: *const f64,
    out_dir: *mut f64,
) -> i32 {
    if spans_overlap(camera_forward, 3, out_dir, 3)
        || (!normal.is_null() && spans_overlap(normal, 3, out_dir, 3))
        || (!picked_axis.is_null() && spans_overlap(picked_axis, 3, out_dir, 3))
    {
        return ERR_INVALID;
    }
    let read = |ptr: *const f64| -> Option<Option<[f64; 3]>> {
        if ptr.is_null() {
            return Some(None);
        }
        unsafe { crate::checked_slice(ptr, 3) }.map(|v| Some([v[0], v[1], v[2]]))
    };
    let (Some(face_normal), Some(picked)) = (read(normal), read(picked_axis)) else {
        return ERR_INVALID;
    };
    let Some(camera) =
        (unsafe { crate::checked_slice(camera_forward, 3) }).map(|v| [v[0], v[1], v[2]])
    else {
        return ERR_INVALID;
    };
    let Ok(dir_mode) = DirectionMode::from_code(mode) else {
        return ERR_INVALID;
    };
    if flip > 1 {
        return ERR_INVALID;
    }
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_dir, 3) }) else {
        return ERR_INVALID;
    };
    let ctx = DirectionContext {
        face_normal,
        camera_forward: camera,
        picked_axis: picked,
    };
    match resolve_direction(dir_mode, flip == 1, &ctx) {
        Ok(dir) => {
            for (slot, value) in out.iter_mut().zip(dir) {
                slot.write(value);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// Eight output doubles: `direction xyz`, `start`, `end`, `effective taper`,
/// `taper growth`, `flags` (`PLAN_CLAMPED`, `PLAN_SPLIT_HALVES`).
///
/// # Safety
/// `normal`/`picked_axis` are null or 3 readable doubles, `camera_forward` 3
/// readable doubles, `out_plan` 8 writable doubles, none overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_unified_plan_v1(
    mode: u32,
    direction_mode: u32,
    distance: f64,
    taper_deg: f64,
    both_sides: u32,
    flip: u32,
    cap_ends: u32,
    keep_original: u32,
    normal: *const f64,
    camera_forward: *const f64,
    picked_axis: *const f64,
    profile_extent: f64,
    out_plan: *mut f64,
) -> i32 {
    if both_sides > 1 || flip > 1 || cap_ends > 1 || keep_original > 1 {
        return ERR_INVALID;
    }
    if spans_overlap(camera_forward, 3, out_plan, 8)
        || (!normal.is_null() && spans_overlap(normal, 3, out_plan, 8))
        || (!picked_axis.is_null() && spans_overlap(picked_axis, 3, out_plan, 8))
    {
        return ERR_INVALID;
    }
    let read = |ptr: *const f64| -> Option<Option<[f64; 3]>> {
        if ptr.is_null() {
            return Some(None);
        }
        unsafe { crate::checked_slice(ptr, 3) }.map(|v| Some([v[0], v[1], v[2]]))
    };
    let (Some(face_normal), Some(picked)) = (read(normal), read(picked_axis)) else {
        return ERR_INVALID;
    };
    let Some(camera) =
        (unsafe { crate::checked_slice(camera_forward, 3) }).map(|v| [v[0], v[1], v[2]])
    else {
        return ERR_INVALID;
    };
    let (Ok(extrude_mode), Ok(dir_mode)) = (
        ExtrudeMode::from_code(mode),
        DirectionMode::from_code(direction_mode),
    ) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_plan, 8) }) else {
        return ERR_INVALID;
    };
    let params = ExtrudeParams {
        mode: extrude_mode,
        direction_mode: dir_mode,
        distance,
        taper_deg,
        both_sides: both_sides == 1,
        flip: flip == 1,
        cap_ends: cap_ends == 1,
        keep_original: keep_original == 1,
    };
    let ctx = DirectionContext {
        face_normal,
        camera_forward: camera,
        picked_axis: picked,
    };
    match plan_extrusion(&params, &ctx, profile_extent) {
        Ok(plan) => {
            for (slot, value) in out.iter_mut().zip([
                plan.direction[0],
                plan.direction[1],
                plan.direction[2],
                plan.start,
                plan.end,
                plan.taper_deg,
                plan.taper_growth,
                f64::from(plan.flags),
            ]) {
                slot.write(value);
            }
            ERR_OK
        }
        Err(code) => code,
    }
}

/// `profile_min_extent` over the C ABI: `points` is `count` packed xyz triples.
///
/// # Safety
/// `points` points to `count * 3` readable `f64` values and `out_extent` to one
/// writable `f64` that does not overlap them.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extrude_profile_extent_v1(
    points: *const f64,
    count: usize,
    out_extent: *mut f64,
) -> i32 {
    if spans_overlap(points, count.saturating_mul(3), out_extent, 1) {
        return ERR_INVALID;
    }
    let Some(values) = (unsafe { crate::checked_slice(points, count.saturating_mul(3)) }) else {
        return ERR_INVALID;
    };
    let Some(out) = (unsafe { checked_uninit_slice_mut(out_extent, 1) }) else {
        return ERR_INVALID;
    };
    let pts: Vec<[f64; 3]> = values.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    match profile_min_extent(&pts) {
        Ok(extent) => {
            out[0].write(extent);
            ERR_OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    #[test]
    fn default_direction_faces_the_cplane_and_keeps_a_perpendicular_normal() {
        let z = [0.0, 0.0, 1.0];
        assert_eq!(
            default_direction(None, [0.0, -1.0, 0.0]),
            Ok([0.0, -1.0, 0.0])
        );
        assert_eq!(
            default_direction(Some([0.0, 0.6, -0.8]), z),
            Ok([0.0, -0.6, 0.8])
        );
        assert_eq!(
            default_direction(Some([0.0, 0.6, 0.8]), z),
            Ok([0.0, 0.6, 0.8])
        );
        assert_eq!(
            default_direction(Some([-1.0, 0.0, 0.0]), z),
            Ok([-1.0, 0.0, 0.0])
        );
        assert_eq!(
            default_direction(Some([f64::NAN, 0.0, 0.0]), z),
            Err(ERR_INVALID)
        );
        assert_eq!(
            default_direction(None, [f64::INFINITY, 0.0, 0.0]),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn curve_plane_normal_is_the_profile_plane_not_world_z() {
        let circle = |f: &dyn Fn(f64, f64) -> [f64; 3]| -> Vec<[f64; 3]> {
            (0..32)
                .map(|i| {
                    let t = i as f64 / 32.0 * std::f64::consts::TAU;
                    f(2.0 * t.dcos(), 2.0 * t.dsin())
                })
                .collect()
        };
        // Front (world XZ) circle: normal along Y.
        let n = curve_plane_normal(&circle(&|a, b| [a, 3.0, b])).unwrap();
        assert!(
            n[0].abs() < 1e-12 && (n[1].abs() - 1.0).abs() < 1e-12 && n[2].abs() < 1e-12,
            "{n:?}"
        );
        // Right (world YZ) open polyline: normal along X.
        let n = curve_plane_normal(&[[1.0, 0.0, 0.0], [1.0, 4.0, 0.0], [1.0, 4.0, 2.0]]).unwrap();
        assert!((n[0].abs() - 1.0).abs() < 1e-12, "{n:?}");
        // Top circle: along Z.
        let n = curve_plane_normal(&circle(&|a, b| [a, b, 0.0])).unwrap();
        assert!((n[2] - 1.0).abs() < 1e-12, "{n:?}");
        // Non-planar (a helix-like loop) and collinear points have no plane.
        assert_eq!(curve_plane_normal(&circle(&|a, b| [a, b, a * b])), None);
        assert_eq!(
            curve_plane_normal(&[[0.0; 3], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]),
            None
        );
    }

    #[test]
    fn direction_from_two_points_normalizes_and_rejects_degenerate() {
        let dir = direction_from_points([0.0, 0.0, 0.0], [1.0, 0.0, 1.0]).unwrap();
        let inv = std::f64::consts::FRAC_1_SQRT_2;
        assert!((dir[0] - inv).abs() < 1e-12);
        assert!(dir[1].abs() < 1e-12);
        assert!((dir[2] - inv).abs() < 1e-12);

        assert_eq!(
            direction_from_points([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            direction_from_points([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn signed_distance_measures_from_custom_base_point() {
        let d =
            signed_distance_from_base([0.0, 0.0, 2.0], [10.0, -5.0, 7.0], [0.0, 0.0, 3.0]).unwrap();
        assert!((d - 5.0).abs() < 1e-12);

        let neg =
            signed_distance_from_base([0.0, 0.0, 2.0], [0.0, 0.0, -1.0], [0.0, 0.0, 1.0]).unwrap();
        assert!((neg + 3.0).abs() < 1e-12);

        let oblique =
            signed_distance_from_base([1.0, 0.0, 1.0], [3.0, 0.0, 3.0], [1.0, 0.0, 1.0]).unwrap();
        assert!((oblique - 2.0 * std::f64::consts::SQRT_2).abs() < 1e-12);

        assert_eq!(
            signed_distance_from_base([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn c_abi_validates_buffers_and_aliasing() {
        assert_eq!(narwhal_pure_core_extrude_plan_abi(), 1);
        let a = [0.0_f64, 0.0, 0.0];
        let b = [0.0_f64, 3.0, 4.0];
        let mut out = [99.0_f64; 3];
        let rc = unsafe {
            narwhal_pure_core_extrude_direction_v1(a.as_ptr(), b.as_ptr(), out.as_mut_ptr())
        };
        assert_eq!(rc, ERR_OK);
        assert!((out[1] - 0.6).abs() < 1e-12 && (out[2] - 0.8).abs() < 1e-12);

        // Overlap rejected without writing.
        let mut aliased = [1.0_f64, 2.0, 3.0];
        let rc_alias = unsafe {
            narwhal_pure_core_extrude_direction_v1(
                aliased.as_ptr(),
                b.as_ptr(),
                aliased.as_mut_ptr(),
            )
        };
        assert_eq!(rc_alias, ERR_INVALID);
        assert_eq!(aliased, [1.0, 2.0, 3.0]);
    }

    // ---- unified Extrude ---------------------------------------------------

    fn ctx(normal: Option<[f64; 3]>) -> DirectionContext {
        DirectionContext {
            face_normal: normal,
            camera_forward: [0.0, 1.0, 0.0],
            picked_axis: None,
        }
    }

    #[test]
    fn unified_direction_modes_normalize_and_flip() {
        assert_eq!(
            resolve_direction(DirectionMode::Normal, false, &ctx(Some([0.0, 0.0, 2.0]))),
            Ok([0.0, 0.0, 1.0])
        );
        for (mode, want) in [
            (DirectionMode::X, [1.0, 0.0, 0.0]),
            (DirectionMode::Y, [0.0, 1.0, 0.0]),
            (DirectionMode::Z, [0.0, 0.0, 1.0]),
        ] {
            assert_eq!(resolve_direction(mode, false, &ctx(None)), Ok(want));
        }
        // View points toward the viewer: camera forward is into the scene.
        assert_eq!(
            resolve_direction(DirectionMode::View, false, &ctx(None)),
            Ok([0.0, -1.0, 0.0])
        );
        assert_eq!(
            resolve_direction(DirectionMode::X, true, &ctx(None)),
            Ok([-1.0, 0.0, 0.0])
        );
        assert_eq!(
            resolve_direction(DirectionMode::Normal, false, &ctx(Some([0.0, 0.0, 0.0]))),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            resolve_direction(DirectionMode::Normal, false, &ctx(None)),
            Err(ERR_INVALID)
        );
        assert_eq!(
            resolve_direction(DirectionMode::PickAxis, false, &ctx(None)),
            Err(ERR_MISSING_AXIS)
        );
        let mut picked = ctx(None);
        picked.picked_axis = Some([3.0, 0.0, 4.0]);
        assert_eq!(
            resolve_direction(DirectionMode::PickAxis, false, &picked),
            Ok([0.6, 0.0, 0.8])
        );
    }

    #[test]
    fn taper_is_clamped_to_the_safe_range() {
        assert_eq!(clamp_taper(5.0), Ok((5.0, false)));
        assert_eq!(clamp_taper(120.0), Ok((TAPER_LIMIT_DEG, true)));
        assert_eq!(clamp_taper(-120.0), Ok((-TAPER_LIMIT_DEG, true)));
        assert_eq!(clamp_taper(f64::NAN), Err(ERR_INVALID));

        let p = ExtrudeParams {
            mode: ExtrudeMode::Tapered,
            taper_deg: 120.0,
            ..Default::default()
        };
        assert_eq!(p.effective_taper_deg(), Ok((TAPER_LIMIT_DEG, true)));
        // Straight ignores the stored taper entirely.
        let straight = ExtrudeParams {
            taper_deg: 120.0,
            ..Default::default()
        };
        assert_eq!(straight.effective_taper_deg(), Ok((0.0, false)));
    }

    #[test]
    fn both_sides_and_flip_combinations_plan_offsets() {
        let base = ExtrudeParams {
            distance: 4.0,
            ..Default::default()
        };
        let plain = plan_extrusion(&base, &ctx(Some([0.0, 0.0, 1.0])), 10.0).unwrap();
        assert_eq!((plain.start, plain.end), (0.0, 4.0));
        assert_eq!(plain.direction, [0.0, 0.0, 1.0]);
        assert!(!plain.split_halves());

        let both = plan_extrusion(
            &ExtrudeParams {
                both_sides: true,
                ..base
            },
            &ctx(Some([0.0, 0.0, 1.0])),
            10.0,
        )
        .unwrap();
        assert_eq!((both.start, both.end), (-4.0, 4.0));

        let flipped = plan_extrusion(
            &ExtrudeParams { flip: true, ..base },
            &ctx(Some([0.0, 0.0, 1.0])),
            10.0,
        )
        .unwrap();
        assert_eq!((flipped.start, flipped.end), (0.0, 4.0));
        assert_eq!(flipped.direction, [0.0, 0.0, -1.0]);

        let tapered_both = plan_extrusion(
            &ExtrudeParams {
                mode: ExtrudeMode::Tapered,
                taper_deg: 5.0,
                both_sides: true,
                ..base
            },
            &ctx(Some([0.0, 0.0, 1.0])),
            10.0,
        )
        .unwrap();
        assert!(tapered_both.split_halves());
        assert!((tapered_both.taper_growth - 4.0 * 5.0_f64.to_radians().dtan()).abs() < 1e-12);
        assert!(!tapered_both.clamped());
    }

    #[test]
    fn zero_and_non_finite_distance_are_refused() {
        let c = ctx(Some([0.0, 0.0, 1.0]));
        assert_eq!(
            plan_extrusion(
                &ExtrudeParams {
                    distance: 0.0,
                    ..Default::default()
                },
                &c,
                1.0
            ),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            plan_extrusion(
                &ExtrudeParams {
                    distance: f64::NAN,
                    ..Default::default()
                },
                &c,
                1.0
            ),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn inward_taper_that_consumes_the_profile_is_refused() {
        let p = ExtrudeParams {
            mode: ExtrudeMode::Tapered,
            taper_deg: -30.0,
            distance: 10.0,
            ..Default::default()
        };
        let c = ctx(Some([0.0, 0.0, 1.0]));
        assert_eq!(plan_extrusion(&p, &c, 1.0), Err(ERR_TAPER_COLLAPSE));
        assert!(plan_extrusion(&p, &c, 20.0).is_ok());
        // Outward taper can never collapse.
        let outward = ExtrudeParams {
            taper_deg: 30.0,
            ..p
        };
        assert!(plan_extrusion(&outward, &c, 1.0).is_ok());
    }

    #[test]
    fn unknown_profile_extent_defers_the_collapse_check_to_the_kernel() {
        let p = ExtrudeParams {
            mode: ExtrudeMode::Tapered,
            taper_deg: -80.0,
            distance: 10.0,
            ..Default::default()
        };
        let c = ctx(Some([0.0, 0.0, 1.0]));
        assert_eq!(plan_extrusion(&p, &c, 5.0), Err(ERR_TAPER_COLLAPSE));
        // The command does not own the profile: the exact kernel refuses instead.
        let plan = plan_extrusion(&p, &c, f64::INFINITY).unwrap();
        assert_eq!(plan.taper_deg, -80.0);
    }

    #[test]
    fn profile_extent_measures_to_segments_not_only_vertices() {
        // A 4 x 2 rectangle: the nearest boundary is the long bottom edge, 0.8 away
        // from the sample centroid (1.6, 0.8) -- no vertex is that close.
        let square = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let extent = profile_min_extent(&square).unwrap();
        assert!((extent - 0.8).abs() < 1e-12, "{extent}");
        assert_eq!(profile_min_extent(&[[0.0, 0.0, 0.0]]), Err(ERR_INVALID));
        assert_eq!(
            profile_min_extent(&[[0.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0]]),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn unified_c_abi_writes_every_output_and_refuses_atomically() {
        assert_eq!(narwhal_pure_core_extrude_unified_abi(), 1);
        let normal = [0.0_f64, 0.0, 1.0];
        let camera = [0.0_f64, 1.0, 0.0];
        let mut out = [99.0_f64; 8];
        let rc = unsafe {
            narwhal_pure_core_extrude_unified_plan_v1(
                1,
                0,
                10.0,
                5.0,
                1,
                0,
                1,
                0,
                normal.as_ptr(),
                camera.as_ptr(),
                std::ptr::null(),
                2.0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_OK);
        assert_eq!(&out[..3], &[0.0, 0.0, 1.0]);
        assert_eq!((out[3], out[4], out[5]), (-10.0, 10.0, 5.0));
        assert_eq!(out[7] as u32, PLAN_SPLIT_HALVES);

        let kept = out;
        let rc_zero = unsafe {
            narwhal_pure_core_extrude_unified_plan_v1(
                0,
                0,
                0.0,
                0.0,
                0,
                0,
                1,
                0,
                normal.as_ptr(),
                camera.as_ptr(),
                std::ptr::null(),
                2.0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc_zero, ERR_DEGENERATE);
        assert_eq!(out, kept, "a refusal writes nothing");
    }

    #[test]
    fn direction_and_extent_c_abi_validate_their_inputs() {
        let camera = [0.0_f64, 1.0, 0.0];
        let mut out = [7.0_f64; 3];
        assert_eq!(
            unsafe {
                narwhal_pure_core_extrude_direction_mode_v1(
                    5,
                    0,
                    std::ptr::null(),
                    camera.as_ptr(),
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            },
            ERR_MISSING_AXIS
        );
        assert_eq!(out, [7.0; 3]);
        assert_eq!(
            unsafe {
                narwhal_pure_core_extrude_direction_mode_v1(
                    1,
                    1,
                    std::ptr::null(),
                    camera.as_ptr(),
                    std::ptr::null(),
                    out.as_mut_ptr(),
                )
            },
            ERR_OK
        );
        assert_eq!(out, [-1.0, 0.0, 0.0]);

        let points = [
            0.0_f64, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 2.0, 0.0, 0.0, 2.0, 0.0,
        ];
        let mut extent = 0.0_f64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_extrude_profile_extent_v1(
                    points.as_ptr(),
                    points.len() / 3,
                    &mut extent,
                )
            },
            ERR_OK
        );
        assert!((extent - 1.0).abs() < 1e-12, "{extent}");
        // Overlapping input and output is refused without writing.
        let mut aliased = points;
        assert_eq!(
            unsafe {
                narwhal_pure_core_extrude_profile_extent_v1(
                    aliased.as_ptr(),
                    aliased.len() / 3,
                    aliased.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(aliased, points);
    }
}
