//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure construction-plane (CPlane) orthonormal frame builders, two-point axis
//! rotation math, and bounded per-viewport CPlane undo/redo history.
//!
//! Frame construction delegates to [`crate::gumball_frame::frame_from_plane`] and
//! [`crate::gumball_frame::frame_from_normal`] so right-handed orthonormal basis
//! math has a single Rust implementation.
//!
//! All frame outputs are right-handed orthonormal frames `(origin, xaxis, yaxis)`
//! where `zaxis = xaxis × yaxis` and `|xaxis · yaxis| <= 1e-6`.
//!
//! `OURS:` self-selected conventions where public docs are underspecified:
//! * `3Point`: origin at `p1`, X axis toward `p2`, Y axis in the `(p1, p2, p3)` half-plane
//!   toward `p3`, Z axis `xaxis × yaxis` (via `gumball_frame::frame_from_plane`).
//! * `Curve`: origin at the curve point, Z axis = unit tangent, X axis = projection of
//!   `hint_x` (current CPlane X) onto the plane perpendicular to Z, falling back to
//!   canonical `[1,0,0]`, `[0,1,0]`, `[0,0,1]` when parallel to Z
//!   (via `gumball_frame::frame_from_normal`).
//! * `Surface`: origin at the surface point, Z axis = unit normal, X axis = projection
//!   of `du` (else `dv`, else canonical fallback) onto the tangent plane, Y = `z × x`
//!   (via `gumball_frame::frame_from_normal`).
//! * `Through`: shifts origin along `zaxis` by `dot(through_pt - origin, zaxis)` so
//!   the plane passes through `through_pt` while preserving its orientation.
//! * `Rotate`: rigid right-handed rotation of `(origin, xaxis, yaxis)` around the
//!   line through `axis_start` toward `axis_end` by `angle_deg` (or the signed angle
//!   between `ref1` and `ref2` projected perpendicular to the axis).
use crate::detmath::DetMath;

use std::collections::{HashMap, VecDeque};
use std::ptr;

use crate::gumball_frame::{frame_from_normal, frame_from_plane, ObjectFrame};
use crate::raw_span_is_valid;

pub const CPLANE_ABI_VERSION: u32 = 2;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const STATUS_EMPTY: i32 = 2;
pub const ERR_ABI: i32 = -1;
pub const ERR_DEGENERATE: i32 = -2;

const NORM_EPS: f64 = 1.0e-9;
const ORTHO_TOL: f64 = 1.0e-6;
const FRAME_EQ_TOL: f64 = 1.0e-9;
const FRAME_DOUBLES: usize = 9;
const QUAT_DOUBLES: usize = 4;
const MAX_VIEWPORT_KEY_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CPlaneFrame {
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
}

impl CPlaneFrame {
    fn from_object_frame(frame: ObjectFrame) -> Self {
        Self {
            origin: frame.origin,
            xaxis: frame.xaxis,
            yaxis: frame.yaxis,
        }
    }

    pub fn to_array(self) -> [f64; 9] {
        [
            self.origin[0],
            self.origin[1],
            self.origin[2],
            self.xaxis[0],
            self.xaxis[1],
            self.xaxis[2],
            self.yaxis[0],
            self.yaxis[1],
            self.yaxis[2],
        ]
    }

    fn approx_eq(self, other: Self) -> bool {
        let a = self.to_array();
        let b = other.to_array();
        a.iter()
            .zip(b.iter())
            .all(|(x, y)| (x - y).abs() < FRAME_EQ_TOL)
    }
}

fn finite3(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let len = dot(v, v).sqrt();
    if !len.is_finite() || len < NORM_EPS {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Normalize a direction vector without an absolute length floor (scale-invariant).
/// Rejects only zero, subnormal-underflow, or non-finite vectors.
fn normalize_direction(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let max_abs = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if max_abs == 0.0 || !max_abs.is_finite() {
        return None;
    }
    let scaled = [v[0] / max_abs, v[1] / max_abs, v[2] / max_abs];
    let len = dot(scaled, scaled).sqrt();
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    let unit = [scaled[0] / len, scaled[1] / len, scaled[2] / len];
    if finite3(unit) {
        Some(unit)
    } else {
        None
    }
}

fn validate_frame(frame: &[f64; 9]) -> Result<CPlaneFrame, i32> {
    if !frame.iter().all(|c| c.is_finite()) {
        return Err(ERR_DEGENERATE);
    }
    let origin = [frame[0], frame[1], frame[2]];
    let x = normalize([frame[3], frame[4], frame[5]]).ok_or(ERR_DEGENERATE)?;
    let y = normalize([frame[6], frame[7], frame[8]]).ok_or(ERR_DEGENERATE)?;
    if dot(x, y).abs() > ORTHO_TOL {
        return Err(ERR_DEGENERATE);
    }
    Ok(CPlaneFrame {
        origin,
        xaxis: x,
        yaxis: y,
    })
}

fn rotate_vec_rodrigues(v: [f64; 3], unit_axis: [f64; 3], angle_rad: f64) -> [f64; 3] {
    let (s, c) = angle_rad.dsin_cos();
    let kxv = cross(unit_axis, v);
    let kdv = dot(unit_axis, v);
    [
        v[0] * c + kxv[0] * s + unit_axis[0] * kdv * (1.0 - c),
        v[1] * c + kxv[1] * s + unit_axis[1] * kdv * (1.0 - c),
        v[2] * c + kxv[2] * s + unit_axis[2] * kdv * (1.0 - c),
    ]
}

fn rotate_frame_about_line(
    f: CPlaneFrame,
    axis_start: [f64; 3],
    unit_axis: [f64; 3],
    angle_rad: f64,
) -> Result<CPlaneFrame, i32> {
    let rel = sub(f.origin, axis_start);
    let new_origin = add(axis_start, rotate_vec_rodrigues(rel, unit_axis, angle_rad));
    let x_rot = rotate_vec_rodrigues(f.xaxis, unit_axis, angle_rad);
    let y_rot = rotate_vec_rodrigues(f.yaxis, unit_axis, angle_rad);
    frame_from_plane(new_origin, x_rot, y_rot)
        .map(CPlaneFrame::from_object_frame)
        .ok_or(ERR_DEGENERATE)
}

/// `3Point`: origin at `p1`, X axis toward `p2`, plane through `p3`.
pub fn cplane_3point(p1: [f64; 3], p2: [f64; 3], p3: [f64; 3]) -> Result<CPlaneFrame, i32> {
    if !finite3(p1) || !finite3(p2) || !finite3(p3) {
        return Err(ERR_DEGENERATE);
    }
    let x_hint = sub(p2, p1);
    let y_hint = sub(p3, p1);
    if normalize(x_hint).is_none() || normalize(y_hint).is_none() {
        return Err(ERR_DEGENERATE);
    }
    frame_from_plane(p1, x_hint, y_hint)
        .map(CPlaneFrame::from_object_frame)
        .ok_or(ERR_DEGENERATE)
}

/// `Rotate` (typed angle): rigidly rotate `frame` around the line `(axis_start -> axis_end)`
/// by `angle_deg` degrees (right-handed about `axis_end - axis_start`).
pub fn cplane_rotate_axis(
    frame: &[f64; 9],
    axis_start: [f64; 3],
    axis_end: [f64; 3],
    angle_deg: f64,
) -> Result<CPlaneFrame, i32> {
    if !finite3(axis_start) || !finite3(axis_end) || !angle_deg.is_finite() {
        return Err(ERR_DEGENERATE);
    }
    let f = validate_frame(frame)?;
    let unit_axis = normalize(sub(axis_end, axis_start)).ok_or(ERR_DEGENERATE)?;
    rotate_frame_about_line(f, axis_start, unit_axis, angle_deg.to_radians())
}

/// `Rotate` (two reference points): rigidly rotate `frame` around `(axis_start -> axis_end)`
/// by the signed angle from `ref1` to `ref2` projected perpendicular to the rotation axis.
pub fn cplane_rotate_axis_ref(
    frame: &[f64; 9],
    axis_start: [f64; 3],
    axis_end: [f64; 3],
    ref1: [f64; 3],
    ref2: [f64; 3],
) -> Result<CPlaneFrame, i32> {
    if !finite3(axis_start) || !finite3(axis_end) || !finite3(ref1) || !finite3(ref2) {
        return Err(ERR_DEGENERATE);
    }
    let f = validate_frame(frame)?;
    let unit_axis = normalize(sub(axis_end, axis_start)).ok_or(ERR_DEGENERATE)?;
    let v1 = sub(ref1, axis_start);
    let v2 = sub(ref2, axis_start);
    let u = sub(v1, scale(unit_axis, dot(v1, unit_axis)));
    let w = sub(v2, scale(unit_axis, dot(v2, unit_axis)));
    let u_hat = normalize(u).ok_or(ERR_DEGENERATE)?;
    let w_hat = normalize(w).ok_or(ERR_DEGENERATE)?;
    let angle_rad = dot(cross(u_hat, w_hat), unit_axis).datan2(dot(u_hat, w_hat));
    if !angle_rad.is_finite() {
        return Err(ERR_DEGENERATE);
    }
    rotate_frame_about_line(f, axis_start, unit_axis, angle_rad)
}

/// `Curve` (and general perpendicular-to-vector frame): origin at `point`, Z along `z_axis`.
pub fn cplane_from_xz(
    origin: [f64; 3],
    x_hint: [f64; 3],
    z_axis: [f64; 3],
) -> Result<CPlaneFrame, i32> {
    if !finite3(origin) || !finite3(x_hint) || !finite3(z_axis) {
        return Err(ERR_DEGENERATE);
    }
    let z = normalize(z_axis).ok_or(ERR_DEGENERATE)?;
    frame_from_normal(origin, z, Some(x_hint))
        .map(CPlaneFrame::from_object_frame)
        .ok_or(ERR_DEGENERATE)
}

/// `Surface`: origin at `point`, Z along `normal` (or `du × dv` if `normal` is zero),
/// X along `du` projected onto tangent plane (else `dv`, else canonical fallback).
pub fn cplane_surface_tangent(
    point: [f64; 3],
    du: [f64; 3],
    dv: [f64; 3],
    normal: [f64; 3],
) -> Result<CPlaneFrame, i32> {
    if !finite3(point) || !finite3(du) || !finite3(dv) || !finite3(normal) {
        return Err(ERR_DEGENERATE);
    }
    let du_hat = normalize_direction(du);
    let dv_hat = normalize_direction(dv);
    let z_unit = if let Some(n_hat) = normalize_direction(normal) {
        n_hat
    } else {
        let u = du_hat.ok_or(ERR_DEGENERATE)?;
        let v = dv_hat.ok_or(ERR_DEGENERATE)?;
        // Cross product of unit derivatives has length |sin(theta)|; reject parallel tangents.
        normalize(cross(u, v)).ok_or(ERR_DEGENERATE)?
    };
    let ref_dir = du_hat
        .filter(|&u| normalize(sub(u, scale(z_unit, dot(u, z_unit)))).is_some())
        .or(dv_hat);
    frame_from_normal(point, z_unit, ref_dir)
        .map(CPlaneFrame::from_object_frame)
        .ok_or(ERR_DEGENERATE)
}

/// `Origin` / `All=Yes`: replace `frame.origin` with `new_origin`, preserving orientation.
pub fn cplane_move_origin(frame: &[f64; 9], new_origin: [f64; 3]) -> Result<CPlaneFrame, i32> {
    if !finite3(new_origin) {
        return Err(ERR_DEGENERATE);
    }
    let f = validate_frame(frame)?;
    Ok(CPlaneFrame {
        origin: new_origin,
        xaxis: f.xaxis,
        yaxis: f.yaxis,
    })
}

/// `Through`: translate `frame.origin` along `zaxis` so the plane passes through `point`.
pub fn cplane_through(frame: &[f64; 9], point: [f64; 3]) -> Result<CPlaneFrame, i32> {
    if !finite3(point) {
        return Err(ERR_DEGENERATE);
    }
    let f = validate_frame(frame)?;
    let z = normalize(cross(f.xaxis, f.yaxis)).ok_or(ERR_DEGENERATE)?;
    let dist = dot(sub(point, f.origin), z);
    let new_origin = add(f.origin, scale(z, dist));
    if !dist.is_finite() || !finite3(new_origin) {
        return Err(ERR_DEGENERATE);
    }
    Ok(CPlaneFrame {
        origin: new_origin,
        xaxis: f.xaxis,
        yaxis: f.yaxis,
    })
}

/// Bounded per-viewport CPlane undo/redo stack owned in Rust.
#[derive(Debug, Default)]
struct ViewportStacks {
    undo: VecDeque<CPlaneFrame>,
    redo: VecDeque<CPlaneFrame>,
}

/// Bounded per-viewport construction-plane history (`CPlane Undo` / `CPlane Redo`).
#[derive(Debug)]
pub struct CPlaneHistory {
    max_entries: usize,
    viewports: HashMap<String, ViewportStacks>,
}

impl CPlaneHistory {
    pub fn new(max_entries: usize) -> Option<Self> {
        if max_entries == 0 {
            return None;
        }
        Some(Self {
            max_entries,
            viewports: HashMap::new(),
        })
    }

    pub fn record(&mut self, viewport_key: &str, previous: CPlaneFrame, next: CPlaneFrame) -> bool {
        if previous.approx_eq(next) {
            return false;
        }
        let stacks = self.viewports.entry(viewport_key.to_owned()).or_default();
        if stacks.undo.len() >= self.max_entries {
            stacks.undo.pop_front();
        }
        stacks.undo.push_back(previous);
        stacks.redo.clear();
        true
    }

    pub fn can_undo(&self, viewport_key: &str) -> bool {
        self.viewports
            .get(viewport_key)
            .is_some_and(|s| !s.undo.is_empty())
    }

    pub fn can_redo(&self, viewport_key: &str) -> bool {
        self.viewports
            .get(viewport_key)
            .is_some_and(|s| !s.redo.is_empty())
    }

    pub fn peek_undo(&self, viewport_key: &str) -> Option<CPlaneFrame> {
        self.viewports
            .get(viewport_key)
            .and_then(|s| s.undo.back().copied())
    }

    pub fn commit_undo(&mut self, viewport_key: &str, current: CPlaneFrame) -> Option<CPlaneFrame> {
        let stacks = self.viewports.get_mut(viewport_key)?;
        let prev = stacks.undo.pop_back()?;
        if stacks.redo.len() >= self.max_entries {
            stacks.redo.pop_front();
        }
        stacks.redo.push_back(current);
        Some(prev)
    }

    pub fn peek_redo(&self, viewport_key: &str) -> Option<CPlaneFrame> {
        self.viewports
            .get(viewport_key)
            .and_then(|s| s.redo.back().copied())
    }

    pub fn commit_redo(&mut self, viewport_key: &str, current: CPlaneFrame) -> Option<CPlaneFrame> {
        let stacks = self.viewports.get_mut(viewport_key)?;
        let next = stacks.redo.pop_back()?;
        if stacks.undo.len() >= self.max_entries {
            stacks.undo.pop_front();
        }
        stacks.undo.push_back(current);
        Some(next)
    }

    pub fn clear(&mut self, viewport_key: Option<&str>) {
        match viewport_key {
            None => self.viewports.clear(),
            Some(key) => {
                self.viewports.remove(key);
            }
        }
    }
}

fn spans_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(std::mem::size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(std::mem::size_of::<U>()) else {
        return true;
    };
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn read_f64_array<const N: usize>(ptr: *const f64) -> Option<[f64; N]> {
    if !raw_span_is_valid(ptr, N) || ptr.is_null() {
        return None;
    }
    let mut out = [0.0_f64; N];
    unsafe { ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), N) };
    Some(out)
}

unsafe fn read_utf8_key<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if len == 0 || len > MAX_VIEWPORT_KEY_BYTES || ptr.is_null() || !raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).ok()
}

unsafe fn write_frame_out(
    out_frame: *mut f64,
    out_len: usize,
    inputs: &[(*const f64, usize)],
    compute: impl FnOnce() -> Result<CPlaneFrame, i32>,
) -> i32 {
    if !raw_span_is_valid(out_frame.cast_const(), out_len) {
        return ERR_ABI;
    }
    for &(in_ptr, in_len) in inputs {
        if !raw_span_is_valid(in_ptr, in_len) || in_ptr.is_null() {
            return ERR_ABI;
        }
        if spans_overlap(in_ptr, in_len, out_frame.cast_const(), out_len) {
            return ERR_ABI;
        }
    }
    if out_len < FRAME_DOUBLES {
        return ERR_SHORT;
    }
    if out_frame.is_null() {
        return ERR_ABI;
    }
    match compute() {
        Ok(frame) => {
            let arr = frame.to_array();
            unsafe { ptr::copy_nonoverlapping(arr.as_ptr(), out_frame, FRAME_DOUBLES) };
            OK
        }
        Err(code) => code,
    }
}

/// Convert a right-handed CPlane `(xaxis, yaxis)` frame to a unit view quaternion
/// `[w, x, y, z]` for `Plan`:
///
/// `OURS:` Screen X follows CPlane X, screen Y follows CPlane Y, and the camera looks
/// straight down the CPlane Z axis (`view -Z -> -zaxis`, so `view +Z -> +zaxis`).
/// The rotation matrix columns are `[x_hat, y_hat, z_hat]` in world space, converted
/// via Shepperd's numerically stable 4-branch algorithm with canonical sign.
pub fn cplane_plan_quaternion(xaxis: [f64; 3], yaxis: [f64; 3]) -> Result<[f64; 4], i32> {
    let x = normalize(xaxis).ok_or(ERR_DEGENERATE)?;
    let y_raw = normalize(yaxis).ok_or(ERR_DEGENERATE)?;
    if dot(x, y_raw).abs() > ORTHO_TOL {
        return Err(ERR_DEGENERATE);
    }
    let z = normalize(cross(x, y_raw)).ok_or(ERR_DEGENERATE)?;
    let y = normalize(cross(z, x)).ok_or(ERR_DEGENERATE)?;

    // Columns of R are x, y, z: R[row][col].
    let r00 = x[0];
    let r10 = x[1];
    let r20 = x[2];
    let r01 = y[0];
    let r11 = y[1];
    let r21 = y[2];
    let r02 = z[0];
    let r12 = z[1];
    let r22 = z[2];

    let trace = r00 + r11 + r22;
    let (mut w, mut qx, mut qy, mut qz) = if trace > 0.0 {
        let s = 2.0 * (trace + 1.0).sqrt();
        (0.25 * s, (r21 - r12) / s, (r02 - r20) / s, (r10 - r01) / s)
    } else if r00 >= r11 && r00 >= r22 {
        let s = 2.0 * (1.0 + r00 - r11 - r22).sqrt();
        ((r21 - r12) / s, 0.25 * s, (r01 + r10) / s, (r02 + r20) / s)
    } else if r11 >= r22 {
        let s = 2.0 * (1.0 + r11 - r00 - r22).sqrt();
        ((r02 - r20) / s, (r01 + r10) / s, 0.25 * s, (r12 + r21) / s)
    } else {
        let s = 2.0 * (1.0 + r22 - r00 - r11).sqrt();
        ((r10 - r01) / s, (r02 + r20) / s, (r12 + r21) / s, 0.25 * s)
    };

    let norm = (w * w + qx * qx + qy * qy + qz * qz).sqrt();
    if !norm.is_finite() || norm < NORM_EPS {
        return Err(ERR_DEGENERATE);
    }
    w /= norm;
    qx /= norm;
    qy /= norm;
    qz /= norm;

    // Canonicalize sign so q and -q pick a deterministic representative.
    let flip = if w.abs() > 1.0e-12 {
        w < 0.0
    } else if qx.abs() > 1.0e-12 {
        qx < 0.0
    } else if qy.abs() > 1.0e-12 {
        qy < 0.0
    } else {
        qz < 0.0
    };
    if flip {
        w = -w;
        qx = -qx;
        qy = -qy;
        qz = -qz;
    }

    let quat = [w, qx, qy, qz];
    if !quat.iter().all(|c| c.is_finite()) {
        return Err(ERR_DEGENERATE);
    }
    Ok(quat)
}

unsafe fn write_quat_out(
    out_quat: *mut f64,
    out_len: usize,
    inputs: &[(*const f64, usize)],
    compute: impl FnOnce() -> Result<[f64; 4], i32>,
) -> i32 {
    if !raw_span_is_valid(out_quat.cast_const(), out_len) {
        return ERR_ABI;
    }
    for &(in_ptr, in_len) in inputs {
        if !raw_span_is_valid(in_ptr, in_len) || in_ptr.is_null() {
            return ERR_ABI;
        }
        if spans_overlap(in_ptr, in_len, out_quat.cast_const(), out_len) {
            return ERR_ABI;
        }
    }
    if out_len < QUAT_DOUBLES {
        return ERR_SHORT;
    }
    if out_quat.is_null() {
        return ERR_ABI;
    }
    match compute() {
        Ok(quat) => {
            unsafe { ptr::copy_nonoverlapping(quat.as_ptr(), out_quat, QUAT_DOUBLES) };
            OK
        }
        Err(code) => code,
    }
}

/// Convert a CPlane `(xaxis, yaxis)` frame to a unit view quaternion `[w, x, y, z]`.
///
/// # Safety
/// `xaxis` and `yaxis` must each point to 3 readable `f64`s; `out_quat` must point to
/// `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_plan_quaternion(
    xaxis: *const f64,
    yaxis: *const f64,
    out_quat: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_quat_out(out_quat, out_len, &[(xaxis, 3), (yaxis, 3)], || {
            let x = read_f64_array::<3>(xaxis).ok_or(ERR_ABI)?;
            let y = read_f64_array::<3>(yaxis).ok_or(ERR_ABI)?;
            cplane_plan_quaternion(x, y)
        })
    }
}

/// Stable ABI version for `cplane_ops`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_cplane_abi_version() -> u32 {
    CPLANE_ABI_VERSION
}

/// Construct a CPlane from three points (`p1`=origin, `p2`=X direction, `p3`=plane point).
///
/// # Safety
/// `p1`, `p2`, `p3` must each point to 3 readable `f64`s; `out_frame` must point to
/// `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_3point(
    p1: *const f64,
    p2: *const f64,
    p3: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(out_frame, out_len, &[(p1, 3), (p2, 3), (p3, 3)], || {
            let v1 = read_f64_array::<3>(p1).ok_or(ERR_ABI)?;
            let v2 = read_f64_array::<3>(p2).ok_or(ERR_ABI)?;
            let v3 = read_f64_array::<3>(p3).ok_or(ERR_ABI)?;
            cplane_3point(v1, v2, v3)
        })
    }
}

/// Rigidly rotate `frame` (9 `f64`s) around the line `(axis_start -> axis_end)` by `angle_deg`.
///
/// # Safety
/// `frame` must point to 9 readable `f64`s; `axis_start` and `axis_end` must each point to
/// 3 readable `f64`s; `out_frame` must point to `out_len` writable `f64`s without overlapping
/// any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_rotate_axis(
    frame: *const f64,
    axis_start: *const f64,
    axis_end: *const f64,
    angle_deg: f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(frame, 9), (axis_start, 3), (axis_end, 3)],
            || {
                let f = read_f64_array::<9>(frame).ok_or(ERR_ABI)?;
                let a0 = read_f64_array::<3>(axis_start).ok_or(ERR_ABI)?;
                let a1 = read_f64_array::<3>(axis_end).ok_or(ERR_ABI)?;
                cplane_rotate_axis(&f, a0, a1, angle_deg)
            },
        )
    }
}

/// Rigidly rotate `frame` (9 `f64`s) around `(axis_start -> axis_end)` by the angle from
/// `ref1` to `ref2` projected perpendicular to the rotation axis.
///
/// # Safety
/// `frame` must point to 9 readable `f64`s; `axis_start`, `axis_end`, `ref1`, `ref2` must
/// each point to 3 readable `f64`s; `out_frame` must point to `out_len` writable `f64`s
/// without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_rotate_axis_ref(
    frame: *const f64,
    axis_start: *const f64,
    axis_end: *const f64,
    ref1: *const f64,
    ref2: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[
                (frame, 9),
                (axis_start, 3),
                (axis_end, 3),
                (ref1, 3),
                (ref2, 3),
            ],
            || {
                let f = read_f64_array::<9>(frame).ok_or(ERR_ABI)?;
                let a0 = read_f64_array::<3>(axis_start).ok_or(ERR_ABI)?;
                let a1 = read_f64_array::<3>(axis_end).ok_or(ERR_ABI)?;
                let r1 = read_f64_array::<3>(ref1).ok_or(ERR_ABI)?;
                let r2 = read_f64_array::<3>(ref2).ok_or(ERR_ABI)?;
                cplane_rotate_axis_ref(&f, a0, a1, r1, r2)
            },
        )
    }
}

/// Construct a CPlane perpendicular to a curve tangent at `point`.
///
/// # Safety
/// `point`, `tangent`, `hint_x` must each point to 3 readable `f64`s; `out_frame` must
/// point to `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_curve_perp(
    point: *const f64,
    tangent: *const f64,
    hint_x: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(point, 3), (tangent, 3), (hint_x, 3)],
            || {
                let p = read_f64_array::<3>(point).ok_or(ERR_ABI)?;
                let t = read_f64_array::<3>(tangent).ok_or(ERR_ABI)?;
                let h = read_f64_array::<3>(hint_x).ok_or(ERR_ABI)?;
                cplane_from_xz(p, h, t)
            },
        )
    }
}

/// Construct a CPlane tangent to a surface at `point` from `du`, `dv`, and `normal`.
///
/// # Safety
/// `point`, `du`, `dv`, `normal` must each point to 3 readable `f64`s; `out_frame` must
/// point to `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_surface_tangent(
    point: *const f64,
    du: *const f64,
    dv: *const f64,
    normal: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(point, 3), (du, 3), (dv, 3), (normal, 3)],
            || {
                let p = read_f64_array::<3>(point).ok_or(ERR_ABI)?;
                let u = read_f64_array::<3>(du).ok_or(ERR_ABI)?;
                let v = read_f64_array::<3>(dv).ok_or(ERR_ABI)?;
                let n = read_f64_array::<3>(normal).ok_or(ERR_ABI)?;
                cplane_surface_tangent(p, u, v, n)
            },
        )
    }
}

/// Replace `frame`'s origin with `new_origin` while preserving its orientation.
///
/// # Safety
/// `frame` must point to 9 readable `f64`s and `new_origin` to 3 readable `f64`s; `out_frame`
/// must point to `out_len` writable `f64`s without overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_move_origin(
    frame: *const f64,
    new_origin: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(out_frame, out_len, &[(frame, 9), (new_origin, 3)], || {
            let f = read_f64_array::<9>(frame).ok_or(ERR_ABI)?;
            let o = read_f64_array::<3>(new_origin).ok_or(ERR_ABI)?;
            cplane_move_origin(&f, o)
        })
    }
}

/// Move `frame` along its normal so it passes through `point`.
///
/// # Safety
/// `frame` must point to 9 readable `f64`s and `point` to 3 readable `f64`s; `out_frame`
/// must point to `out_len` writable `f64`s without overlapping inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_through(
    frame: *const f64,
    point: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(out_frame, out_len, &[(frame, 9), (point, 3)], || {
            let f = read_f64_array::<9>(frame).ok_or(ERR_ABI)?;
            let p = read_f64_array::<3>(point).ok_or(ERR_ABI)?;
            cplane_through(&f, p)
        })
    }
}

/// Construct an orthonormal right-handed CPlane from `origin`, `x_hint`, and `z_axis`.
///
/// # Safety
/// `origin`, `x_hint`, `z_axis` must each point to 3 readable `f64`s; `out_frame` must
/// point to `out_len` writable `f64`s without overlapping any input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_from_xz(
    origin: *const f64,
    x_hint: *const f64,
    z_axis: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    unsafe {
        write_frame_out(
            out_frame,
            out_len,
            &[(origin, 3), (x_hint, 3), (z_axis, 3)],
            || {
                let o = read_f64_array::<3>(origin).ok_or(ERR_ABI)?;
                let x = read_f64_array::<3>(x_hint).ok_or(ERR_ABI)?;
                let z = read_f64_array::<3>(z_axis).ok_or(ERR_ABI)?;
                cplane_from_xz(o, x, z)
            },
        )
    }
}

/// Allocate a bounded per-viewport `CPlaneHistory` handle. Returns null if `max_entries == 0`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_cplane_history_new(max_entries: usize) -> *mut CPlaneHistory {
    match CPlaneHistory::new(max_entries) {
        Some(hist) => Box::into_raw(Box::new(hist)),
        None => ptr::null_mut(),
    }
}

/// Free a `CPlaneHistory` handle created by `narwhal_pure_core_cplane_history_new`.
///
/// # Safety
/// `handle` must be null or a live pointer returned by `narwhal_pure_core_cplane_history_new`
/// that has not already been freed.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_free(handle: *mut CPlaneHistory) {
    if !handle.is_null() {
        unsafe { drop(Box::from_raw(handle)) };
    }
}

/// Record a CPlane transition for `vp_key`. Returns `1` if recorded, `0` if identical/no-op,
/// or negative error code on invalid handle/key/frame.
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8
/// bytes; `prev_frame` and `new_frame` must each point to 9 readable `f64`s.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_record(
    handle: *mut CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
    prev_frame: *const f64,
    new_frame: *const f64,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    let Some(prev_arr) = (unsafe { read_f64_array::<9>(prev_frame) }) else {
        return ERR_ABI;
    };
    let Some(new_arr) = (unsafe { read_f64_array::<9>(new_frame) }) else {
        return ERR_ABI;
    };
    let Ok(prev) = validate_frame(&prev_arr) else {
        return ERR_DEGENERATE;
    };
    let Ok(next) = validate_frame(&new_arr) else {
        return ERR_DEGENERATE;
    };
    let hist = unsafe { &mut *handle };
    i32::from(hist.record(key, prev, next))
}

/// Query whether `vp_key` has an undo entry (`1` = yes, `0` = no, `< 0` = error).
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_can_undo(
    handle: *const CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    i32::from(unsafe { &*handle }.can_undo(key))
}

/// Query whether `vp_key` has a redo entry (`1` = yes, `0` = no, `< 0` = error).
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_can_redo(
    handle: *const CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    i32::from(unsafe { &*handle }.can_redo(key))
}

/// Peek the top undo frame for `vp_key`. Returns `OK` (0), `STATUS_EMPTY` (2), `ERR_SHORT` (1), or `< 0`.
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8 bytes;
/// `out_frame` must point to `out_len` writable `f64`s.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_peek_undo(
    handle: *const CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    unsafe {
        write_frame_out(out_frame, out_len, &[], || {
            (&*handle).peek_undo(key).ok_or(STATUS_EMPTY)
        })
    }
}

/// Pop the top undo frame for `vp_key` and push `current_frame` to redo.
/// Returns `OK` (0), `STATUS_EMPTY` (2), `ERR_SHORT` (1), or `< 0`.
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8 bytes;
/// `current_frame` must point to 9 readable `f64`s; `out_frame` must point to `out_len` writable
/// `f64`s without overlapping `current_frame`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_commit_undo(
    handle: *mut CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
    current_frame: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    unsafe {
        write_frame_out(out_frame, out_len, &[(current_frame, 9)], || {
            let cur_arr = read_f64_array::<9>(current_frame).ok_or(ERR_ABI)?;
            let cur = validate_frame(&cur_arr)?;
            (&mut *handle).commit_undo(key, cur).ok_or(STATUS_EMPTY)
        })
    }
}

/// Peek the top redo frame for `vp_key`. Returns `OK` (0), `STATUS_EMPTY` (2), `ERR_SHORT` (1), or `< 0`.
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8 bytes;
/// `out_frame` must point to `out_len` writable `f64`s.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_peek_redo(
    handle: *const CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    unsafe {
        write_frame_out(out_frame, out_len, &[], || {
            (&*handle).peek_redo(key).ok_or(STATUS_EMPTY)
        })
    }
}

/// Pop the top redo frame for `vp_key` and push `current_frame` to undo.
/// Returns `OK` (0), `STATUS_EMPTY` (2), `ERR_SHORT` (1), or `< 0`.
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; `vp_key` must point to `vp_len` valid UTF-8 bytes;
/// `current_frame` must point to 9 readable `f64`s; `out_frame` must point to `out_len` writable
/// `f64`s without overlapping `current_frame`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_commit_redo(
    handle: *mut CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
    current_frame: *const f64,
    out_frame: *mut f64,
    out_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    unsafe {
        write_frame_out(out_frame, out_len, &[(current_frame, 9)], || {
            let cur_arr = read_f64_array::<9>(current_frame).ok_or(ERR_ABI)?;
            let cur = validate_frame(&cur_arr)?;
            (&mut *handle).commit_redo(key, cur).ok_or(STATUS_EMPTY)
        })
    }
}

/// Clear history for `vp_key` (or all viewports when `vp_key` is null and `vp_len == 0`).
///
/// # Safety
/// `handle` must be a live `CPlaneHistory` pointer; when `vp_len > 0`, `vp_key` must point
/// to `vp_len` valid UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cplane_history_clear(
    handle: *mut CPlaneHistory,
    vp_key: *const u8,
    vp_len: usize,
) -> i32 {
    if handle.is_null() {
        return ERR_ABI;
    }
    if vp_key.is_null() && vp_len == 0 {
        unsafe { (&mut *handle).clear(None) };
        return OK;
    }
    let Some(key) = (unsafe { read_utf8_key(vp_key, vp_len) }) else {
        return ERR_ABI;
    };
    unsafe { (&mut *handle).clear(Some(key)) };
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_orthonormal(f: CPlaneFrame) {
        let xlen = dot(f.xaxis, f.xaxis).sqrt();
        let ylen = dot(f.yaxis, f.yaxis).sqrt();
        assert!((xlen - 1.0).abs() < 1e-12);
        assert!((ylen - 1.0).abs() < 1e-12);
        assert!(dot(f.xaxis, f.yaxis).abs() < 1e-12);
    }

    #[test]
    fn three_point_builds_exact_right_handed_frame_and_rejects_degenerate() {
        let f = cplane_3point([1.0, 2.0, 3.0], [4.0, 2.0, 3.0], [1.0, 2.0, 8.0]).unwrap();
        assert_orthonormal(f);
        assert_eq!(f.origin, [1.0, 2.0, 3.0]);
        assert!((f.xaxis[0] - 1.0).abs() < 1e-12);
        assert!((f.yaxis[2] - 1.0).abs() < 1e-12);
        let z = cross(f.xaxis, f.yaxis);
        assert!((z[1] + 1.0).abs() < 1e-12);

        assert_eq!(
            cplane_3point([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_3point([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn rotate_about_two_point_axis_and_ref_points() {
        let top = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

        // Z axis through origin: +90 turns X->Y, Y->-X.
        let rz = cplane_rotate_axis(&top, [0.0, 0.0, 0.0], [0.0, 0.0, 5.0], 90.0).unwrap();
        assert_orthonormal(rz);
        assert_eq!(rz.origin, [0.0, 0.0, 0.0]);
        assert!((rz.xaxis[1] - 1.0).abs() < 1e-12);
        assert!((rz.yaxis[0] + 1.0).abs() < 1e-12);

        // Offset Z axis through (10, 0, 0): +90 rigidly rotates origin (0,0,0) -> (10, -10, 0).
        let r_off = cplane_rotate_axis(&top, [10.0, 0.0, 0.0], [10.0, 0.0, 1.0], 90.0).unwrap();
        assert_orthonormal(r_off);
        assert!((r_off.origin[0] - 10.0).abs() < 1e-12);
        assert!((r_off.origin[1] + 10.0).abs() < 1e-12);
        assert!(r_off.origin[2].abs() < 1e-12);

        // Two reference points about X axis: ref1=(0,1,0) -> ref2=(0,0,1) is +90 deg about +X.
        let r_ref = cplane_rotate_axis_ref(
            &top,
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        )
        .unwrap();
        assert_orthonormal(r_ref);
        assert!((r_ref.xaxis[0] - 1.0).abs() < 1e-12);
        assert!((r_ref.yaxis[2] - 1.0).abs() < 1e-12);

        // Coincident axis points and ref point on axis are rejected.
        assert_eq!(
            cplane_rotate_axis(&top, [1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 45.0),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_rotate_axis_ref(
                &top,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 5.0],
                [1.0, 0.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn curve_perp_and_surface_tangent_and_through_frames() {
        let cp = cplane_from_xz([2.0, 3.0, 4.0], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        assert_orthonormal(cp);
        assert!((dot(cross(cp.xaxis, cp.yaxis), [1.0, 0.0, 0.0]) - 1.0).abs() < 1e-12);

        let st = cplane_surface_tangent(
            [0.0, 0.0, 5.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
        )
        .unwrap();
        assert_orthonormal(st);
        assert!((st.xaxis[1] - 1.0).abs() < 1e-12);
        assert!((st.yaxis[2] - 1.0).abs() < 1e-12);

        let top = [1.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let th = cplane_through(&top, [9.0, -4.0, 7.5]).unwrap();
        assert_eq!(th.origin, [1.0, 2.0, 7.5]);
        assert_eq!(th.xaxis, [1.0, 0.0, 0.0]);
        assert_eq!(th.yaxis, [0.0, 1.0, 0.0]);

        // Regular surface with small derivatives (1e-5) and small normal (1e-10) succeeds,
        // preserving reversed normal orientation, while parallel derivatives are rejected.
        let small_srf = cplane_surface_tangent(
            [1.0, 2.0, 3.0],
            [1.0e-5, 0.0, 0.0],
            [0.0, 1.0e-5, 0.0],
            [0.0, 0.0, -1.0e-10],
        )
        .unwrap();
        assert_orthonormal(small_srf);
        assert!((small_srf.xaxis[0] - 1.0).abs() < 1e-12);
        assert!((cross(small_srf.xaxis, small_srf.yaxis)[2] + 1.0).abs() < 1e-12);

        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [1.0e-5, 0.0, 0.0],
                [2.0e-5, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );

        // Overflowing Through offset returns ERR_DEGENERATE rather than non-finite Ok.
        let huge = [0.0, 0.0, -1.0e308, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        assert_eq!(
            cplane_through(&huge, [0.0, 0.0, 1.0e308]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn surface_tangent_and_from_xz_reject_zero_or_non_finite_axes() {
        // Degenerate cone apex / sphere pole: zero normal and zero du.
        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 5.0],
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );
        // All-zero derivatives and normal.
        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );
        // Non-finite normal, du, dv, or point.
        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, f64::NAN],
            ),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [f64::INFINITY, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, f64::NEG_INFINITY, 0.0],
                [0.0, 0.0, 1.0],
            ),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_surface_tangent(
                [f64::NAN, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
            Err(ERR_DEGENERATE)
        );
        // cplane_from_xz rejects zero or non-finite z_axis and non-finite x_hint.
        assert_eq!(
            cplane_from_xz([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_from_xz([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, f64::NAN]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_from_xz([0.0, 0.0, 0.0], [f64::INFINITY, 0.0, 0.0], [0.0, 0.0, 1.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn history_enforces_bound_per_viewport_isolation_and_ffi_lifecycle() {
        let mut hist = CPlaneHistory::new(2).unwrap();
        let p0 = CPlaneFrame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let p1 = CPlaneFrame {
            origin: [1.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let p2 = CPlaneFrame {
            origin: [2.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let p3 = CPlaneFrame {
            origin: [3.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        assert!(!hist.record("vpA", p0, p0));
        assert!(hist.record("vpA", p0, p1));
        assert!(hist.record("vpA", p1, p2));
        assert!(hist.record("vpA", p2, p3)); // p0 evicted (bound=2)
        assert!(hist.record("vpB", p0, p2));

        assert_eq!(hist.peek_undo("vpA"), Some(p2));
        assert_eq!(hist.commit_undo("vpA", p3), Some(p2));
        assert_eq!(hist.commit_undo("vpA", p2), Some(p1));
        assert_eq!(hist.commit_undo("vpA", p1), None);
        assert_eq!(hist.commit_redo("vpA", p1), Some(p2));
        assert!(hist.can_undo("vpB"));
        assert!(!hist.can_redo("vpB"));

        // FFI handle lifecycle & STATUS_EMPTY
        assert!(narwhal_pure_core_cplane_history_new(0).is_null());
        let h = narwhal_pure_core_cplane_history_new(4);
        assert!(!h.is_null());
        let vp = b"Top";
        let mut out = [MaybeUninit::<f64>::uninit(); 9];
        let rc_empty = unsafe {
            narwhal_pure_core_cplane_history_peek_undo(
                h,
                vp.as_ptr(),
                vp.len(),
                out.as_mut_ptr().cast::<f64>(),
                9,
            )
        };
        assert_eq!(rc_empty, STATUS_EMPTY);
        let a0 = p0.to_array();
        let a1 = p1.to_array();
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_history_record(
                    h,
                    vp.as_ptr(),
                    vp.len(),
                    a0.as_ptr(),
                    a1.as_ptr(),
                )
            },
            1
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_history_commit_undo(
                    h,
                    vp.as_ptr(),
                    vp.len(),
                    a1.as_ptr(),
                    out.as_mut_ptr().cast::<f64>(),
                    9,
                )
            },
            OK
        );
        let init: [f64; 9] = unsafe { std::mem::transmute(out) };
        assert_eq!(init, a0);
        unsafe { narwhal_pure_core_cplane_history_free(h) };
    }

    #[test]
    fn record_after_undo_clears_redo_stack() {
        let mut hist = CPlaneHistory::new(4).unwrap();
        let p0 = CPlaneFrame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let p1 = CPlaneFrame {
            origin: [1.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let p2 = CPlaneFrame {
            origin: [2.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let p3 = CPlaneFrame {
            origin: [3.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };

        assert!(hist.record("vpA", p0, p1));
        assert!(hist.record("vpA", p1, p2));
        assert!(hist.record("vpB", p0, p1));

        // Undo both viewports so both have a populated Redo stack.
        assert_eq!(hist.commit_undo("vpA", p2), Some(p1));
        assert_eq!(hist.commit_undo("vpB", p1), Some(p0));
        assert!(hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), Some(p2));
        assert!(hist.can_redo("vpB"));

        // No-op record (previous == next) must not clear Redo.
        assert!(!hist.record("vpA", p1, p1));
        assert!(hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), Some(p2));

        // Recording a new distinct CPlane on vpA must clear vpA's Redo stack
        // while leaving vpB's Redo stack intact.
        assert!(hist.record("vpA", p1, p3));
        assert!(!hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), None);
        assert_eq!(hist.commit_redo("vpA", p3), None);
        assert_eq!(hist.peek_undo("vpA"), Some(p1));
        assert!(hist.can_redo("vpB"));
        assert_eq!(hist.peek_redo("vpB"), Some(p1));
    }

    #[test]
    fn abi_handles_maybe_uninit_short_ok_and_overlap_checks() {
        let p1 = [1.0, 0.0, 0.0];
        let p2 = [2.0, 0.0, 0.0];
        let p3 = [1.0, 1.0, 0.0];

        // Short MaybeUninit buffer returns ERR_SHORT without writing.
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 4];
        let rc_short = unsafe {
            narwhal_pure_core_cplane_3point(
                p1.as_ptr(),
                p2.as_ptr(),
                p3.as_ptr(),
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);

        // Full MaybeUninit buffer returns OK and initializes all 9 doubles.
        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 9];
        let rc_ok = unsafe {
            narwhal_pure_core_cplane_3point(
                p1.as_ptr(),
                p2.as_ptr(),
                p3.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                ok_buf.len(),
            )
        };
        assert_eq!(rc_ok, OK);
        let init: [f64; 9] = unsafe { std::mem::transmute(ok_buf) };
        assert_eq!(&init[0..3], &[1.0, 0.0, 0.0]);
        assert_eq!(&init[3..6], &[1.0, 0.0, 0.0]);
        assert_eq!(&init[6..9], &[0.0, 1.0, 0.0]);

        // Overlapping input and output buffer is refused before any read/write.
        let mut overlap = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let before = overlap;
        let a0 = [0.0, 0.0, 0.0];
        let a1 = [0.0, 0.0, 1.0];
        let rc_overlap = unsafe {
            narwhal_pure_core_cplane_rotate_axis(
                overlap.as_ptr(),
                a0.as_ptr(),
                a1.as_ptr(),
                90.0,
                overlap.as_mut_ptr(),
                overlap.len(),
            )
        };
        assert_eq!(rc_overlap, ERR_ABI);
        assert_eq!(overlap, before);

        // Null pointer is rejected cleanly.
        let rc_null = unsafe {
            narwhal_pure_core_cplane_through(
                std::ptr::null(),
                p1.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                9,
            )
        };
        assert_eq!(rc_null, ERR_ABI);
    }

    fn quat_rotate_vec(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
        let [w, qx, qy, qz] = q;
        let u = [qx, qy, qz];
        let t = scale(cross(u, v), 2.0);
        add(add(v, scale(t, w)), cross(u, t))
    }

    fn assert_quat_matches_frame(q: [f64; 4], xaxis: [f64; 3], yaxis: [f64; 3]) {
        let norm = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        assert!((norm - 1.0).abs() < 1.0e-12, "non-unit quat: {q:?}");
        let x = normalize(xaxis).unwrap();
        let y = normalize(yaxis).unwrap();
        let z = cross(x, y);
        let neg_z = [-z[0], -z[1], -z[2]];
        let got_right = quat_rotate_vec(q, [1.0, 0.0, 0.0]);
        let got_up = quat_rotate_vec(q, [0.0, 1.0, 0.0]);
        let got_dir = quat_rotate_vec(q, [0.0, 0.0, -1.0]);
        for i in 0..3 {
            assert!(
                (got_right[i] - x[i]).abs() < 1.0e-12,
                "right[{i}]: got {} want {}",
                got_right[i],
                x[i]
            );
            assert!(
                (got_up[i] - y[i]).abs() < 1.0e-12,
                "up[{i}]: got {} want {}",
                got_up[i],
                y[i]
            );
            assert!(
                (got_dir[i] - neg_z[i]).abs() < 1.0e-12,
                "dir[{i}]: got {} want {}",
                got_dir[i],
                neg_z[i]
            );
        }
    }

    #[test]
    fn plan_quaternion_matches_world_views_and_arbitrary_frames() {
        // World Top -> (1, 0, 0, 0)
        let q_top = cplane_plan_quaternion([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_quat_matches_frame(q_top, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        for (got, want) in q_top.iter().zip([1.0, 0.0, 0.0, 0.0]) {
            assert!((got - want).abs() < 1.0e-12, "Top: {q_top:?}");
        }

        // World Front (rotated +90 deg about world X) -> (sqrt(2)/2, sqrt(2)/2, 0, 0)
        let q_front = cplane_plan_quaternion([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        assert_quat_matches_frame(q_front, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let s = std::f64::consts::FRAC_1_SQRT_2;
        for (got, want) in q_front.iter().zip([s, s, 0.0, 0.0]) {
            assert!((got - want).abs() < 1.0e-12, "Front: {q_front:?}");
        }

        // World Right -> (0.5, 0.5, 0.5, 0.5)
        let q_right = cplane_plan_quaternion([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        assert_quat_matches_frame(q_right, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        for (got, want) in q_right.iter().zip([0.5, 0.5, 0.5, 0.5]) {
            assert!((got - want).abs() < 1.0e-12, "Right: {q_right:?}");
        }

        // World Bottom, Back, Left, plus 180 deg rotations (cover all Shepperd branches).
        let frames = [
            ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),  // Bottom (r11 max)
            ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),  // Back
            ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),  // Left
            ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),  // 180 about X (r00 max)
            ([-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]), // 180 about Z (r22 max)
        ];
        for (x, y) in frames {
            let q = cplane_plan_quaternion(x, y).unwrap();
            assert_quat_matches_frame(q, x, y);
        }

        // Arbitrary oblique frame rotated 37 deg about (1, 2, 3).
        let top = CPlaneFrame {
            origin: [5.0, 5.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
        };
        let oblique =
            cplane_rotate_axis(&top.to_array(), [0.0, 0.0, 0.0], [1.0, 2.0, 3.0], 37.0).unwrap();
        let q_oblique = cplane_plan_quaternion(oblique.xaxis, oblique.yaxis).unwrap();
        assert_quat_matches_frame(q_oblique, oblique.xaxis, oblique.yaxis);
    }

    #[test]
    fn plan_quaternion_rejects_degenerate_and_enforces_abi_safety() {
        assert_eq!(
            cplane_plan_quaternion([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_plan_quaternion([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_plan_quaternion([1.0, 0.0, 0.0], [0.1, 1.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_plan_quaternion([f64::NAN, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Err(ERR_DEGENERATE)
        );

        let x = [1.0, 0.0, 0.0];
        let y = [0.0, 0.0, 1.0];

        // Short MaybeUninit buffer returns ERR_SHORT without writing.
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 3];
        let rc_short = unsafe {
            narwhal_pure_core_cplane_plan_quaternion(
                x.as_ptr(),
                y.as_ptr(),
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);

        // Full MaybeUninit buffer succeeds and initializes all 4 doubles.
        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 4];
        let rc_ok = unsafe {
            narwhal_pure_core_cplane_plan_quaternion(
                x.as_ptr(),
                y.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                ok_buf.len(),
            )
        };
        assert_eq!(rc_ok, OK);
        let q: [f64; 4] = unsafe { std::mem::transmute(ok_buf) };
        assert_quat_matches_frame(q, x, y);

        // Overlapping input/output is rejected cleanly.
        let mut overlap = [1.0, 0.0, 0.0, 0.0];
        let before = overlap;
        let rc_overlap = unsafe {
            narwhal_pure_core_cplane_plan_quaternion(
                overlap.as_ptr(),
                y.as_ptr(),
                overlap.as_mut_ptr(),
                overlap.len(),
            )
        };
        assert_eq!(rc_overlap, ERR_ABI);
        assert_eq!(overlap, before);

        // Null pointer is rejected cleanly.
        let rc_null = unsafe {
            narwhal_pure_core_cplane_plan_quaternion(
                std::ptr::null(),
                y.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                4,
            )
        };
        assert_eq!(rc_null, ERR_ABI);
    }

    const TEST_10_TOL: f64 = 1e-12;

    fn test_10_vec_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
    }

    fn test_10_check_frame(
        label: &str,
        actual: CPlaneFrame,
        expected_origin: [f64; 3],
        expected_x: [f64; 3],
        expected_y: [f64; 3],
        expected_z: [f64; 3],
        tol: f64,
    ) -> Result<(), String> {
        let xlen = dot(actual.xaxis, actual.xaxis).sqrt();
        let ylen = dot(actual.yaxis, actual.yaxis).sqrt();
        let actual_z = cross(actual.xaxis, actual.yaxis);
        let zlen = dot(actual_z, actual_z).sqrt();
        if (xlen - 1.0).abs() > tol
            || (ylen - 1.0).abs() > tol
            || (zlen - 1.0).abs() > tol
            || dot(actual.xaxis, actual.yaxis).abs() > tol
        {
            return Err(format!("{label}: frame is not orthonormal"));
        }
        if !test_10_vec_close(actual.origin, expected_origin, tol) {
            return Err(format!(
                "{label}: origin mismatch: got {:?}, expected {:?}",
                actual.origin, expected_origin
            ));
        }
        if !test_10_vec_close(actual.xaxis, expected_x, tol) {
            return Err(format!(
                "{label}: xaxis mismatch: got {:?}, expected {:?}",
                actual.xaxis, expected_x
            ));
        }
        if !test_10_vec_close(actual.yaxis, expected_y, tol) {
            return Err(format!(
                "{label}: yaxis mismatch: got {:?}, expected {:?}",
                actual.yaxis, expected_y
            ));
        }
        if !test_10_vec_close(actual_z, expected_z, tol) {
            return Err(format!(
                "{label}: zaxis mismatch: got {:?}, expected {:?}",
                actual_z, expected_z
            ));
        }
        Ok(())
    }

    #[derive(Clone, Copy)]
    enum Test10RotateKind {
        Angle {
            axis_start: [f64; 3],
            axis_end: [f64; 3],
            angle_deg: f64,
        },
        RefPoints {
            axis_start: [f64; 3],
            axis_end: [f64; 3],
            ref1: [f64; 3],
            ref2: [f64; 3],
        },
    }

    #[derive(Clone, Copy)]
    struct Test10RotateRow {
        label: &'static str,
        frame: [f64; 9],
        op: Test10RotateKind,
        expected_origin: [f64; 3],
        expected_x: [f64; 3],
        expected_y: [f64; 3],
        expected_z: [f64; 3],
    }

    fn test_10_verify_rotation_table(
        rows: &[Test10RotateRow],
        expected_count: usize,
    ) -> Result<(), String> {
        if rows.len() != expected_count {
            return Err(format!(
                "row count mismatch: got {}, expected {expected_count}",
                rows.len()
            ));
        }
        for row in rows {
            let actual = match row.op {
                Test10RotateKind::Angle {
                    axis_start,
                    axis_end,
                    angle_deg,
                } => cplane_rotate_axis(&row.frame, axis_start, axis_end, angle_deg),
                Test10RotateKind::RefPoints {
                    axis_start,
                    axis_end,
                    ref1,
                    ref2,
                } => cplane_rotate_axis_ref(&row.frame, axis_start, axis_end, ref1, ref2),
            }
            .map_err(|code| format!("{}: unexpected error code {code}", row.label))?;
            test_10_check_frame(
                row.label,
                actual,
                row.expected_origin,
                row.expected_x,
                row.expected_y,
                row.expected_z,
                TEST_10_TOL,
            )?;
        }
        Ok(())
    }

    #[test]
    fn test_10_three_point_axis_aligned_and_tilted_calibrated_fixtures() {
        // Independent closed-form calibration for tilted plane (2,1,0), (5,5,0), (3,1,4):
        // p2 - p1 = (3, 4, 0), |p2 - p1| = 5 => X = (0.6, 0.8, 0.0).
        // p3 - p1 = (1, 0, 4); u3 = dot(p3 - p1, X) = 0.6.
        // y_perp = (1 - 0.36, 0 - 0.48, 4) = (0.64, -0.48, 4.0); |y_perp|^2 = 16.64.
        // Y = (0.64, -0.48, 4.0) / sqrt(16.64); Z = X x Y = (3.2, -2.4, -0.8) / sqrt(16.64).
        let tilted_v3 = 16.64_f64.sqrt();
        let rows = [
            (
                "axis_aligned_3point",
                [1.0, 2.0, 3.0],
                [4.0, 2.0, 3.0],
                [1.0, 2.0, 8.0],
                [1.0, 2.0, 3.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, -1.0, 0.0],
                [0.0, 5.0, 0.0],
            ),
            (
                "tilted_3point",
                [2.0, 1.0, 0.0],
                [5.0, 5.0, 0.0],
                [3.0, 1.0, 4.0],
                [2.0, 1.0, 0.0],
                [0.6, 0.8, 0.0],
                [0.64 / tilted_v3, -0.48 / tilted_v3, 4.0 / tilted_v3],
                [3.2 / tilted_v3, -2.4 / tilted_v3, -0.8 / tilted_v3],
                [0.6, tilted_v3, 0.0],
            ),
        ];
        assert_eq!(rows.len(), 2);

        for (label, p1, p2, p3, exp_o, exp_x, exp_y, exp_z, exp_p3_local) in rows {
            let frame = cplane_3point(p1, p2, p3).expect(label);
            test_10_check_frame(label, frame, exp_o, exp_x, exp_y, exp_z, TEST_10_TOL)
                .unwrap_or_else(|err| panic!("{err}"));

            let rel = sub(p3, frame.origin);
            let z = cross(frame.xaxis, frame.yaxis);
            let local = [dot(rel, frame.xaxis), dot(rel, frame.yaxis), dot(rel, z)];
            assert!(
                test_10_vec_close(local, exp_p3_local, TEST_10_TOL),
                "{label}: local p3 mismatch: got {local:?}, expected {exp_p3_local:?}"
            );
            assert!(local[1] > 0.0, "{label}: expected p3 on +Y half-plane");
            assert!(local[2].abs() < TEST_10_TOL, "{label}: expected w == 0");
        }
    }

    #[test]
    fn test_10_three_point_refuses_coincident_collinear_and_non_finite() {
        let cases = [
            (
                "coincident_p1_p2",
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
            (
                "coincident_p1_p3",
                [1.0, 2.0, 3.0],
                [4.0, 2.0, 3.0],
                [1.0, 2.0, 3.0],
            ),
            (
                "coincident_p2_p3",
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            (
                "collinear_p1_p2_p3",
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
            ),
            (
                "non_finite_nan_p3",
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, f64::NAN, 0.0],
            ),
            (
                "non_finite_inf_p1",
                [f64::INFINITY, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
            (
                "non_finite_neg_inf_p2",
                [0.0, 0.0, 0.0],
                [1.0, f64::NEG_INFINITY, 0.0],
                [0.0, 1.0, 0.0],
            ),
        ];
        assert_eq!(cases.len(), 7);
        for (label, p1, p2, p3) in cases {
            assert_eq!(
                cplane_3point(p1, p2, p3),
                Err(ERR_DEGENERATE),
                "{label}: expected ERR_DEGENERATE"
            );
        }
    }

    #[test]
    fn test_10_rotate_axis_and_ref_calibrated_fixtures() {
        let world_top = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let rows = [
            Test10RotateRow {
                label: "z_axis_origin_plus_90",
                frame: world_top,
                op: Test10RotateKind::Angle {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [0.0, 0.0, 5.0],
                    angle_deg: 90.0,
                },
                expected_origin: [0.0, 0.0, 0.0],
                expected_x: [0.0, 1.0, 0.0],
                expected_y: [-1.0, 0.0, 0.0],
                expected_z: [0.0, 0.0, 1.0],
            },
            Test10RotateRow {
                label: "offset_z_axis_plus_90_rigid_origin",
                frame: world_top,
                op: Test10RotateKind::Angle {
                    axis_start: [10.0, 0.0, 0.0],
                    axis_end: [10.0, 0.0, 1.0],
                    angle_deg: 90.0,
                },
                expected_origin: [10.0, -10.0, 0.0],
                expected_x: [0.0, 1.0, 0.0],
                expected_y: [-1.0, 0.0, 0.0],
                expected_z: [0.0, 0.0, 1.0],
            },
            Test10RotateRow {
                label: "x_axis_ref_points_world_front",
                frame: world_top,
                op: Test10RotateKind::RefPoints {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [2.0, 0.0, 0.0],
                    ref1: [0.0, 1.0, 0.0],
                    ref2: [0.0, 0.0, 1.0],
                },
                expected_origin: [0.0, 0.0, 0.0],
                expected_x: [1.0, 0.0, 0.0],
                expected_y: [0.0, 0.0, 1.0],
                expected_z: [0.0, -1.0, 0.0],
            },
            Test10RotateRow {
                label: "offset_z_axis_ref_points_rigid_origin",
                frame: world_top,
                op: Test10RotateKind::RefPoints {
                    axis_start: [10.0, 0.0, 0.0],
                    axis_end: [10.0, 0.0, 1.0],
                    ref1: [11.0, 0.0, 0.0],
                    ref2: [10.0, 1.0, 0.0],
                },
                expected_origin: [10.0, -10.0, 0.0],
                expected_x: [0.0, 1.0, 0.0],
                expected_y: [-1.0, 0.0, 0.0],
                expected_z: [0.0, 0.0, 1.0],
            },
        ];
        test_10_verify_rotation_table(&rows, 4).unwrap_or_else(|err| panic!("{err}"));
    }

    #[test]
    fn test_10_rotate_axis_and_ref_refusals_and_calibration_guard() {
        let world_top = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let refusals = [
            (
                "coincident_axis_angle",
                Test10RotateKind::Angle {
                    axis_start: [1.0, 2.0, 3.0],
                    axis_end: [1.0, 2.0, 3.0],
                    angle_deg: 45.0,
                },
            ),
            (
                "non_finite_angle",
                Test10RotateKind::Angle {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [0.0, 0.0, 1.0],
                    angle_deg: f64::NAN,
                },
            ),
            (
                "non_finite_axis_end",
                Test10RotateKind::Angle {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [0.0, 0.0, f64::INFINITY],
                    angle_deg: 90.0,
                },
            ),
            (
                "coincident_axis_ref",
                Test10RotateKind::RefPoints {
                    axis_start: [1.0, 2.0, 3.0],
                    axis_end: [1.0, 2.0, 3.0],
                    ref1: [2.0, 2.0, 3.0],
                    ref2: [1.0, 3.0, 3.0],
                },
            ),
            (
                "ref1_on_rotation_axis",
                Test10RotateKind::RefPoints {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [0.0, 0.0, 1.0],
                    ref1: [0.0, 0.0, 5.0],
                    ref2: [1.0, 0.0, 0.0],
                },
            ),
            (
                "ref2_on_rotation_axis",
                Test10RotateKind::RefPoints {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [0.0, 0.0, 1.0],
                    ref1: [1.0, 0.0, 0.0],
                    ref2: [0.0, 0.0, -3.0],
                },
            ),
        ];
        assert_eq!(refusals.len(), 6);
        for (label, op) in refusals {
            let res = match op {
                Test10RotateKind::Angle {
                    axis_start,
                    axis_end,
                    angle_deg,
                } => cplane_rotate_axis(&world_top, axis_start, axis_end, angle_deg),
                Test10RotateKind::RefPoints {
                    axis_start,
                    axis_end,
                    ref1,
                    ref2,
                } => cplane_rotate_axis_ref(&world_top, axis_start, axis_end, ref1, ref2),
            };
            assert_eq!(res, Err(ERR_DEGENERATE), "{label}: expected ERR_DEGENERATE");
        }

        // Calibration guard: prove both a truncated table and an edited expected coordinate fail.
        let mut guard_rows = [
            Test10RotateRow {
                label: "guard_offset_z",
                frame: world_top,
                op: Test10RotateKind::Angle {
                    axis_start: [10.0, 0.0, 0.0],
                    axis_end: [10.0, 0.0, 1.0],
                    angle_deg: 90.0,
                },
                expected_origin: [10.0, -10.0, 0.0],
                expected_x: [0.0, 1.0, 0.0],
                expected_y: [-1.0, 0.0, 0.0],
                expected_z: [0.0, 0.0, 1.0],
            },
            Test10RotateRow {
                label: "guard_world_front",
                frame: world_top,
                op: Test10RotateKind::RefPoints {
                    axis_start: [0.0, 0.0, 0.0],
                    axis_end: [2.0, 0.0, 0.0],
                    ref1: [0.0, 1.0, 0.0],
                    ref2: [0.0, 0.0, 1.0],
                },
                expected_origin: [0.0, 0.0, 0.0],
                expected_x: [1.0, 0.0, 0.0],
                expected_y: [0.0, 0.0, 1.0],
                expected_z: [0.0, -1.0, 0.0],
            },
        ];
        assert!(test_10_verify_rotation_table(&guard_rows, 2).is_ok());

        let trunc_err = test_10_verify_rotation_table(&guard_rows[..1], 2)
            .expect_err("truncated fixture table must fail calibration");
        assert!(trunc_err.contains("row count mismatch"));

        guard_rows[0].expected_origin[1] = -9.5;
        let edit_err = test_10_verify_rotation_table(&guard_rows, 2)
            .expect_err("edited expected coordinate must fail calibration");
        assert!(edit_err.contains("origin mismatch"));
    }

    #[derive(Clone, Copy)]
    struct Test16CurvePerpCase {
        origin: [f64; 3],
        tangent: [f64; 3],
        hint_x: [f64; 3],
        expected_origin: [f64; 3],
        expected_z: [f64; 3],
    }

    #[derive(Clone, Copy)]
    struct Test16SurfaceTangentCase {
        point: [f64; 3],
        du: [f64; 3],
        dv: [f64; 3],
        normal: [f64; 3],
        expected_origin: [f64; 3],
        expected_x: [f64; 3],
        expected_y: [f64; 3],
        expected_z: [f64; 3],
    }

    #[derive(Clone, Copy)]
    struct Test16ThroughCase {
        frame: [f64; 9],
        target: [f64; 3],
        expected_origin: [f64; 3],
        expected_x: [f64; 3],
        expected_y: [f64; 3],
        expected_z: [f64; 3],
    }

    const TEST_16_CURVE_PERP_CASES: [Test16CurvePerpCase; 1] = [Test16CurvePerpCase {
        origin: [3.0, 4.0, 5.0],
        tangent: [1.0, 0.0, 0.0],
        hint_x: [1.0, 0.0, 0.0],
        expected_origin: [3.0, 4.0, 5.0],
        expected_z: [1.0, 0.0, 0.0],
    }];

    const TEST_16_SURFACE_TANGENT_CASES: [Test16SurfaceTangentCase; 2] = [
        Test16SurfaceTangentCase {
            point: [1.0, 2.0, 3.0],
            du: [0.0, 1.0, 0.0],
            dv: [0.0, 0.0, 1.0],
            normal: [1.0, 0.0, 0.0],
            expected_origin: [1.0, 2.0, 3.0],
            expected_x: [0.0, 1.0, 0.0],
            expected_y: [0.0, 0.0, 1.0],
            expected_z: [1.0, 0.0, 0.0],
        },
        Test16SurfaceTangentCase {
            point: [1.0, 2.0, 3.0],
            du: [1.0e-5, 0.0, 0.0],
            dv: [0.0, 1.0e-5, 0.0],
            normal: [0.0, 0.0, -1.0e-10],
            expected_origin: [1.0, 2.0, 3.0],
            expected_x: [1.0, 0.0, 0.0],
            expected_y: [0.0, -1.0, 0.0],
            expected_z: [0.0, 0.0, -1.0],
        },
    ];

    const TEST_16_THROUGH_CASES: [Test16ThroughCase; 1] = [Test16ThroughCase {
        frame: [1.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        target: [9.0, -5.0, 6.25],
        expected_origin: [1.0, 2.0, 6.25],
        expected_x: [1.0, 0.0, 0.0],
        expected_y: [0.0, 1.0, 0.0],
        expected_z: [0.0, 0.0, 1.0],
    }];

    fn vec3_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (a[0] - b[0]).abs() < tol && (a[1] - b[1]).abs() < tol && (a[2] - b[2]).abs() < tol
    }

    fn verify_test_16_surface_calibration(
        cases: &[Test16SurfaceTangentCase],
    ) -> Result<(), String> {
        if cases.len() != TEST_16_SURFACE_TANGENT_CASES.len() {
            return Err(format!(
                "surface tangent fixture count mismatch: expected {}, got {}",
                TEST_16_SURFACE_TANGENT_CASES.len(),
                cases.len()
            ));
        }
        for (idx, c) in cases.iter().enumerate() {
            let f = cplane_surface_tangent(c.point, c.du, c.dv, c.normal)
                .map_err(|rc| format!("surface row {idx} returned Err({rc})"))?;
            let z = cross(f.xaxis, f.yaxis);
            if !vec3_close(f.origin, c.expected_origin, 1e-12) {
                return Err(format!(
                    "surface row {idx} origin mismatch: got {:?}, expected {:?}",
                    f.origin, c.expected_origin
                ));
            }
            if !vec3_close(f.xaxis, c.expected_x, 1e-12) {
                return Err(format!(
                    "surface row {idx} xaxis mismatch: got {:?}, expected {:?}",
                    f.xaxis, c.expected_x
                ));
            }
            if !vec3_close(f.yaxis, c.expected_y, 1e-12) {
                return Err(format!(
                    "surface row {idx} yaxis mismatch: got {:?}, expected {:?}",
                    f.yaxis, c.expected_y
                ));
            }
            if !vec3_close(z, c.expected_z, 1e-12) {
                return Err(format!(
                    "surface row {idx} zaxis mismatch: got {:?}, expected {:?}",
                    z, c.expected_z
                ));
            }
        }
        Ok(())
    }

    fn verify_test_16_through_calibration(cases: &[Test16ThroughCase]) -> Result<(), String> {
        if cases.len() != TEST_16_THROUGH_CASES.len() {
            return Err(format!(
                "through fixture count mismatch: expected {}, got {}",
                TEST_16_THROUGH_CASES.len(),
                cases.len()
            ));
        }
        for (idx, c) in cases.iter().enumerate() {
            let f = cplane_through(&c.frame, c.target)
                .map_err(|rc| format!("through row {idx} returned Err({rc})"))?;
            let z = cross(f.xaxis, f.yaxis);
            if !vec3_close(f.origin, c.expected_origin, 1e-12) {
                return Err(format!(
                    "through row {idx} origin mismatch: got {:?}, expected {:?}",
                    f.origin, c.expected_origin
                ));
            }
            if !vec3_close(f.xaxis, c.expected_x, 1e-12)
                || !vec3_close(f.yaxis, c.expected_y, 1e-12)
                || !vec3_close(z, c.expected_z, 1e-12)
            {
                return Err(format!("through row {idx} axes mismatch"));
            }
            let signed_dist = dot(sub(c.target, f.origin), z);
            if signed_dist.abs() >= 1e-12 {
                return Err(format!(
                    "through row {idx} target not on plane: signed_dist={signed_dist}"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn test_16_differential_frame_and_through_calibration() {
        assert_eq!(TEST_16_CURVE_PERP_CASES.len(), 1);
        for c in &TEST_16_CURVE_PERP_CASES {
            let f = cplane_from_xz(c.origin, c.hint_x, c.tangent).unwrap();
            assert_orthonormal(f);
            assert!(vec3_close(f.origin, c.expected_origin, 1e-12));
            let z = cross(f.xaxis, f.yaxis);
            assert!(vec3_close(z, c.expected_z, 1e-12));

            let mut out = [0.0_f64; 9];
            let rc = unsafe {
                narwhal_pure_core_cplane_curve_perp(
                    c.origin.as_ptr(),
                    c.tangent.as_ptr(),
                    c.hint_x.as_ptr(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            assert_eq!(rc, OK);
            assert!(vec3_close(
                [out[0], out[1], out[2]],
                c.expected_origin,
                1e-12
            ));
            let ffi_z = cross([out[3], out[4], out[5]], [out[6], out[7], out[8]]);
            assert!(vec3_close(ffi_z, c.expected_z, 1e-12));
        }

        assert_eq!(TEST_16_SURFACE_TANGENT_CASES.len(), 2);
        verify_test_16_surface_calibration(&TEST_16_SURFACE_TANGENT_CASES)
            .expect("pinned surface tangent fixtures must calibrate");
        for c in &TEST_16_SURFACE_TANGENT_CASES {
            let f = cplane_surface_tangent(c.point, c.du, c.dv, c.normal).unwrap();
            assert_orthonormal(f);
        }

        assert_eq!(TEST_16_THROUGH_CASES.len(), 1);
        verify_test_16_through_calibration(&TEST_16_THROUGH_CASES)
            .expect("pinned through fixtures must calibrate");
        for c in &TEST_16_THROUGH_CASES {
            let f = cplane_through(&c.frame, c.target).unwrap();
            assert_orthonormal(f);
        }
    }

    #[test]
    fn test_16_differential_frame_and_through_refusals() {
        // Curve perp zero tangent refuses via direct API and C ABI.
        assert_eq!(
            cplane_from_xz([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        let zero = [0.0_f64; 3];
        let hint = [1.0, 0.0, 0.0];
        let mut out = [0.0_f64; 9];
        let rc_zero_tan = unsafe {
            narwhal_pure_core_cplane_curve_perp(
                zero.as_ptr(),
                zero.as_ptr(),
                hint.as_ptr(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(rc_zero_tan, ERR_DEGENERATE);

        // Surface tangent parallel derivatives with zero normal refuse.
        assert_eq!(
            cplane_surface_tangent(
                [0.0, 0.0, 0.0],
                [1.0e-5, 0.0, 0.0],
                [2.0e-5, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );

        // Through overflowing coordinate offset refuses.
        let overflow_base = [0.0, 0.0, -1.0e308, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        assert_eq!(
            cplane_through(&overflow_base, [0.0, 0.0, 1.0e308]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn test_16_fixture_calibration_rejects_truncation_and_edits() {
        // Truncating the surface table fails row-count pin.
        let truncated_err = verify_test_16_surface_calibration(&TEST_16_SURFACE_TANGENT_CASES[..1])
            .expect_err("truncated surface fixture table must fail calibration");
        assert!(truncated_err.contains("count mismatch"));

        // Editing the reversed small-normal expected Z fails literal calibration.
        let mut edited_surface = TEST_16_SURFACE_TANGENT_CASES;
        edited_surface[1].expected_z = [0.0, 0.0, 1.0];
        let edited_surface_err = verify_test_16_surface_calibration(&edited_surface)
            .expect_err("edited reversed-normal literal must fail calibration");
        assert!(edited_surface_err.contains("zaxis mismatch"));

        // Truncating the through table fails row-count pin.
        let truncated_through_err = verify_test_16_through_calibration(&[])
            .expect_err("truncated through fixture table must fail calibration");
        assert!(truncated_through_err.contains("count mismatch"));

        // Editing the through expected origin fails literal calibration.
        let mut edited_through = TEST_16_THROUGH_CASES;
        edited_through[0].expected_origin[2] = 6.0;
        let edited_through_err = verify_test_16_through_calibration(&edited_through)
            .expect_err("edited through origin literal must fail calibration");
        assert!(edited_through_err.contains("origin mismatch"));
    }

    const TEST_18_P0: CPlaneFrame = CPlaneFrame {
        origin: [0.0, 0.0, 0.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
    };
    const TEST_18_P1: CPlaneFrame = CPlaneFrame {
        origin: [0.0, 0.0, 0.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 0.0, 1.0],
    };
    const TEST_18_P2: CPlaneFrame = CPlaneFrame {
        origin: [0.0, 0.0, 0.0],
        xaxis: [0.0, 1.0, 0.0],
        yaxis: [0.0, 0.0, 1.0],
    };
    const TEST_18_P3: CPlaneFrame = CPlaneFrame {
        origin: [1.0, 2.0, 3.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
    };
    const TEST_18_P4: CPlaneFrame = CPlaneFrame {
        origin: [4.0, 5.0, 6.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
    };

    fn test_18_verify_undo_redo_calibration(
        actual: &[Option<CPlaneFrame>],
        expected: &[Option<CPlaneFrame>],
    ) -> Result<(), &'static str> {
        if actual.len() != expected.len() {
            return Err("row count mismatch");
        }
        for (got, want) in actual.iter().zip(expected.iter()) {
            if got != want {
                return Err("frame state mismatch");
            }
        }
        Ok(())
    }

    #[test]
    fn test_18_bounded_capacity3_per_key_history_sequence() {
        assert!(CPlaneHistory::new(0).is_none());
        let mut hist = CPlaneHistory::new(3).unwrap();

        let transitions: [(&str, CPlaneFrame, CPlaneFrame, bool); 6] = [
            ("vpA", TEST_18_P0, TEST_18_P0, false),
            ("vpA", TEST_18_P0, TEST_18_P1, true),
            ("vpA", TEST_18_P1, TEST_18_P2, true),
            ("vpA", TEST_18_P2, TEST_18_P3, true),
            ("vpA", TEST_18_P3, TEST_18_P4, true),
            ("vpB", TEST_18_P0, TEST_18_P2, true),
        ];
        assert_eq!(transitions.len(), 6);

        for (idx, &(vp, prev, next, expected_recorded)) in transitions.iter().enumerate() {
            assert_eq!(hist.record(vp, prev, next), expected_recorded);
            if idx == 0 {
                assert!(!hist.can_undo("vpA"));
                assert!(!hist.can_redo("vpA"));
            }
        }

        let u1 = hist.commit_undo("vpA", TEST_18_P4);
        assert_eq!(
            u1,
            Some(CPlaneFrame {
                origin: [1.0, 2.0, 3.0],
                xaxis: [1.0, 0.0, 0.0],
                yaxis: [0.0, 1.0, 0.0],
            })
        );
        let u2 = hist.commit_undo("vpA", u1.unwrap());
        assert_eq!(
            u2,
            Some(CPlaneFrame {
                origin: [0.0, 0.0, 0.0],
                xaxis: [0.0, 1.0, 0.0],
                yaxis: [0.0, 0.0, 1.0],
            })
        );
        let u3 = hist.commit_undo("vpA", u2.unwrap());
        assert_eq!(
            u3,
            Some(CPlaneFrame {
                origin: [0.0, 0.0, 0.0],
                xaxis: [1.0, 0.0, 0.0],
                yaxis: [0.0, 0.0, 1.0],
            })
        );
        // Bound is 3, so P0 was evicted and the fourth undo must return None.
        let u4 = hist.commit_undo("vpA", u3.unwrap());
        assert_eq!(u4, None);

        let r1 = hist.commit_redo("vpA", u3.unwrap());
        assert_eq!(
            r1,
            Some(CPlaneFrame {
                origin: [0.0, 0.0, 0.0],
                xaxis: [0.0, 1.0, 0.0],
                yaxis: [0.0, 0.0, 1.0],
            })
        );

        let actual_rows = [u1, u2, u3, u4, r1];
        let expected_rows = [
            Some(TEST_18_P3),
            Some(TEST_18_P2),
            Some(TEST_18_P1),
            None,
            Some(TEST_18_P2),
        ];
        assert_eq!(expected_rows.len(), 5);
        assert_eq!(
            test_18_verify_undo_redo_calibration(&actual_rows, &expected_rows),
            Ok(())
        );
        // Prove truncated and edited fixtures fail calibration.
        assert_eq!(
            test_18_verify_undo_redo_calibration(&actual_rows, &expected_rows[..4]),
            Err("row count mismatch")
        );
        let mut edited_rows = expected_rows;
        edited_rows[3] = Some(TEST_18_P0);
        assert_eq!(
            test_18_verify_undo_redo_calibration(&actual_rows, &edited_rows),
            Err("frame state mismatch")
        );

        assert!(hist.can_undo("vpB"));
        assert!(!hist.can_redo("vpB"));
        assert_eq!(hist.peek_undo("vpB"), Some(TEST_18_P0));

        hist.clear(Some("vpB"));
        assert!(!hist.can_undo("vpB"));
        assert!(!hist.can_redo("vpB"));
        assert_eq!(hist.peek_undo("vpB"), None);
        assert!(hist.can_undo("vpA"));
        assert_eq!(hist.peek_undo("vpA"), Some(TEST_18_P1));
        assert!(hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), Some(TEST_18_P3));
    }

    #[test]
    fn test_18_per_key_isolation_independent_of_capacity() {
        let mut hist = CPlaneHistory::new(4).unwrap();
        assert!(hist.record("vpA", TEST_18_P0, TEST_18_P1));
        assert!(hist.record("vpB", TEST_18_P0, TEST_18_P2));

        assert_eq!(hist.commit_undo("vpA", TEST_18_P1), Some(TEST_18_P0));
        assert!(!hist.can_undo("vpA"));
        assert!(hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), Some(TEST_18_P1));

        // vpB must remain unaffected by vpA's undo.
        assert!(hist.can_undo("vpB"));
        assert!(!hist.can_redo("vpB"));
        assert_eq!(hist.peek_undo("vpB"), Some(TEST_18_P0));

        // Recording on vpB must not clear vpA's redo stack.
        assert!(hist.record("vpB", TEST_18_P2, TEST_18_P3));
        assert!(hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), Some(TEST_18_P1));

        // Clearing vpB must leave vpA intact; clearing None empties all keys.
        hist.clear(Some("vpB"));
        assert!(!hist.can_undo("vpB"));
        assert!(hist.can_redo("vpA"));
        assert_eq!(hist.peek_redo("vpA"), Some(TEST_18_P1));

        hist.clear(None);
        assert!(!hist.can_undo("vpA"));
        assert!(!hist.can_redo("vpA"));
    }

    #[test]
    fn test_18_ffi_history_capacity3_and_canaries() {
        let h = narwhal_pure_core_cplane_history_new(3);
        assert!(!h.is_null());

        let vp_a = b"vpA";
        let vp_b = b"vpB";
        let a0 = TEST_18_P0.to_array();
        let a1 = TEST_18_P1.to_array();
        let a2 = TEST_18_P2.to_array();
        let a3 = TEST_18_P3.to_array();
        let a4 = TEST_18_P4.to_array();

        unsafe {
            assert_eq!(
                narwhal_pure_core_cplane_history_record(
                    h,
                    vp_a.as_ptr(),
                    vp_a.len(),
                    a0.as_ptr(),
                    a0.as_ptr()
                ),
                0
            );
            assert_eq!(
                narwhal_pure_core_cplane_history_can_undo(h, vp_a.as_ptr(), vp_a.len()),
                0
            );
            for (prev, next) in [(a0, a1), (a1, a2), (a2, a3), (a3, a4)] {
                assert_eq!(
                    narwhal_pure_core_cplane_history_record(
                        h,
                        vp_a.as_ptr(),
                        vp_a.len(),
                        prev.as_ptr(),
                        next.as_ptr(),
                    ),
                    1
                );
            }
            assert_eq!(
                narwhal_pure_core_cplane_history_record(
                    h,
                    vp_b.as_ptr(),
                    vp_b.len(),
                    a0.as_ptr(),
                    a2.as_ptr(),
                ),
                1
            );

            let mut out = [MaybeUninit::<f64>::uninit(); 9];
            for (cur, expected) in [(a4, a3), (a3, a2), (a2, a1)] {
                assert_eq!(
                    narwhal_pure_core_cplane_history_commit_undo(
                        h,
                        vp_a.as_ptr(),
                        vp_a.len(),
                        cur.as_ptr(),
                        out.as_mut_ptr().cast::<f64>(),
                        9,
                    ),
                    OK
                );
                let got: [f64; 9] = std::mem::transmute(out);
                assert_eq!(got, expected);
            }

            // Fourth undo must return STATUS_EMPTY without touching the canary buffer.
            let mut canary = [999.0_f64; 9];
            assert_eq!(
                narwhal_pure_core_cplane_history_commit_undo(
                    h,
                    vp_a.as_ptr(),
                    vp_a.len(),
                    a1.as_ptr(),
                    canary.as_mut_ptr(),
                    9,
                ),
                STATUS_EMPTY
            );
            assert_eq!(canary, [999.0_f64; 9]);

            // Redo restores a2 while vpB remains undoable with no redo.
            assert_eq!(
                narwhal_pure_core_cplane_history_commit_redo(
                    h,
                    vp_a.as_ptr(),
                    vp_a.len(),
                    a1.as_ptr(),
                    out.as_mut_ptr().cast::<f64>(),
                    9,
                ),
                OK
            );
            let redo_got: [f64; 9] = std::mem::transmute(out);
            assert_eq!(redo_got, a2);
            assert_eq!(
                narwhal_pure_core_cplane_history_can_undo(h, vp_b.as_ptr(), vp_b.len()),
                1
            );
            assert_eq!(
                narwhal_pure_core_cplane_history_can_redo(h, vp_b.as_ptr(), vp_b.len()),
                0
            );

            // Clearing vpB leaves vpA undoable.
            assert_eq!(
                narwhal_pure_core_cplane_history_clear(h, vp_b.as_ptr(), vp_b.len()),
                OK
            );
            assert_eq!(
                narwhal_pure_core_cplane_history_can_undo(h, vp_b.as_ptr(), vp_b.len()),
                0
            );
            assert_eq!(
                narwhal_pure_core_cplane_history_can_undo(h, vp_a.as_ptr(), vp_a.len()),
                1
            );

            // Null-handle ABI guards and safe null free.
            assert_eq!(
                narwhal_pure_core_cplane_history_can_undo(
                    std::ptr::null(),
                    vp_a.as_ptr(),
                    vp_a.len()
                ),
                ERR_ABI
            );
            assert_eq!(
                narwhal_pure_core_cplane_history_clear(std::ptr::null_mut(), std::ptr::null(), 0),
                ERR_ABI
            );
            narwhal_pure_core_cplane_history_free(std::ptr::null_mut());
            narwhal_pure_core_cplane_history_free(h);
        }
    }

    #[test]
    fn move_origin_preserves_axes_and_rejects_invalid() {
        let target = [3.0, 4.0, 5.0];
        let standard = [
            // Top / Perspective
            [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            // Front
            [1.0, -2.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
            // Right
            [-4.0, 7.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        ];
        for frame in standard {
            let orig_z = cross(
                [frame[3], frame[4], frame[5]],
                [frame[6], frame[7], frame[8]],
            );
            let moved = cplane_move_origin(&frame, target).unwrap();
            assert_orthonormal(moved);
            assert_eq!(moved.origin, target);
            let new_z = cross(moved.xaxis, moved.yaxis);
            for i in 0..3 {
                assert!((moved.xaxis[i] - frame[3 + i]).abs() < 1e-12);
                assert!((moved.yaxis[i] - frame[6 + i]).abs() < 1e-12);
                assert!((new_z[i] - orig_z[i]).abs() < 1e-12);
            }
        }

        // Non-finite target origins are rejected.
        let top = standard[0];
        assert_eq!(
            cplane_move_origin(&top, [f64::NAN, 0.0, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_move_origin(&top, [0.0, f64::INFINITY, 0.0]),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            cplane_move_origin(&top, [0.0, 0.0, f64::NEG_INFINITY]),
            Err(ERR_DEGENERATE)
        );

        // Degenerate or non-finite input frames are rejected.
        let bad_non_ortho = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        assert_eq!(
            cplane_move_origin(&bad_non_ortho, target),
            Err(ERR_DEGENERATE)
        );
        let bad_nan = [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        assert_eq!(cplane_move_origin(&bad_nan, target), Err(ERR_DEGENERATE));
    }

    #[test]
    fn move_origin_ffi_maybe_uninit_overlap_null_and_non_finite() {
        let front = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let target = [3.0, 4.0, 5.0];

        // Short MaybeUninit buffer returns ERR_SHORT without writing.
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 4];
        let rc_short = unsafe {
            narwhal_pure_core_cplane_move_origin(
                front.as_ptr(),
                target.as_ptr(),
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);

        // Full MaybeUninit buffer returns OK and initializes all 9 doubles.
        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 9];
        let rc_ok = unsafe {
            narwhal_pure_core_cplane_move_origin(
                front.as_ptr(),
                target.as_ptr(),
                ok_buf.as_mut_ptr().cast::<f64>(),
                ok_buf.len(),
            )
        };
        assert_eq!(rc_ok, OK);
        let init: [f64; 9] = unsafe { std::mem::transmute(ok_buf) };
        assert_eq!(&init[0..3], &[3.0, 4.0, 5.0]);
        assert_eq!(&init[3..6], &[1.0, 0.0, 0.0]);
        assert_eq!(&init[6..9], &[0.0, 0.0, 1.0]);

        // Overlapping frame/out buffer is refused before any read/write.
        let mut overlap = front;
        let before = overlap;
        let rc_overlap = unsafe {
            narwhal_pure_core_cplane_move_origin(
                overlap.as_ptr(),
                target.as_ptr(),
                overlap.as_mut_ptr(),
                overlap.len(),
            )
        };
        assert_eq!(rc_overlap, ERR_ABI);
        assert_eq!(overlap, before);

        // Overlapping new_origin/out buffer is refused before any read/write.
        let mut overlap_origin = [3.0, 4.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let before_origin = overlap_origin;
        let rc_overlap_origin = unsafe {
            narwhal_pure_core_cplane_move_origin(
                front.as_ptr(),
                overlap_origin.as_ptr(),
                overlap_origin.as_mut_ptr(),
                overlap_origin.len(),
            )
        };
        assert_eq!(rc_overlap_origin, ERR_ABI);
        assert_eq!(overlap_origin, before_origin);

        // Null pointers are rejected cleanly.
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_move_origin(
                    std::ptr::null(),
                    target.as_ptr(),
                    ok_buf.as_mut_ptr().cast::<f64>(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_move_origin(
                    front.as_ptr(),
                    std::ptr::null(),
                    ok_buf.as_mut_ptr().cast::<f64>(),
                    9,
                )
            },
            ERR_ABI
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_move_origin(
                    front.as_ptr(),
                    target.as_ptr(),
                    std::ptr::null_mut(),
                    9,
                )
            },
            ERR_ABI
        );

        // Non-finite origin is rejected cleanly through FFI.
        let nan_target = [3.0, f64::NAN, 5.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_cplane_move_origin(
                    front.as_ptr(),
                    nan_target.as_ptr(),
                    ok_buf.as_mut_ptr().cast::<f64>(),
                    9,
                )
            },
            ERR_DEGENERATE
        );
    }
}
