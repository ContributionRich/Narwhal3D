//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure Gumball extrude-mode routing and face/polysurface extrusion planning.
//!
//! Computes:
//! - Drag-mode routing from `(handle_kind, shift, ctrl)` including Ctrl-drag
//!   on Move-2D plane handles (`EXTRUDE_PLANE`), scale handles
//!   (`EXTRUDE_SCALE`), and the Extrude dot (`EXTRUDE_OPEN`), while keeping
//!   Rotate+Ctrl (`EXTRUDE`) and Extrude-dot+Shift (`EXTRUDE_BOTH`) explicitly
//!   unimplemented.
//! - Exact extrusion vector and boolean op (`UNION` vs `DIFFERENCE`) for
//!   planar face push/pull across `EXTRUDE_AXIS`, `EXTRUDE_PLANE`, and
//!   `EXTRUDE_SCALE`.
//! - Whole-polysurface extrusion routing (`SINGLE_FACE`,
//!   `OPEN_POLYSURFACE_SOLID`, `OPEN_POLYSURFACE_OPEN`, or refusal of closed
//!   solids).
//!
//! Python owns only Blender/UI event glue, ctypes marshalling, OCCT BRep
//! execution, durable recipe construction, and single-step Undo recording.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_IN_PLANE: i32 = -2;
pub const ERR_CLOSED_SOLID: i32 = -3;

pub const HANDLE_MOVE: u32 = 1;
pub const HANDLE_ROTATE: u32 = 2;
pub const HANDLE_SCALE: u32 = 3;
pub const HANDLE_ORIGIN: u32 = 4;
pub const HANDLE_PLANE: u32 = 5;
pub const HANDLE_EXTRUDE_HANDLE: u32 = 6;
pub const HANDLE_MENU: u32 = 7;

pub const MODE_MOVE: u32 = 1;
pub const MODE_ROTATE: u32 = 2;
pub const MODE_SCALE: u32 = 3;
pub const MODE_ORIGIN: u32 = 4;
pub const MODE_PLANE: u32 = 5;
pub const MODE_SCALE_2D: u32 = 6;
pub const MODE_SCALE_3D: u32 = 7;
pub const MODE_MENU: u32 = 8;
pub const MODE_EXTRUDE: u32 = 9;
pub const MODE_EXTRUDE_AXIS: u32 = 10;
pub const MODE_EXTRUDE_PLANE: u32 = 11;
pub const MODE_EXTRUDE_SCALE: u32 = 12;
pub const MODE_EXTRUDE_OPEN: u32 = 13;
pub const MODE_EXTRUDE_BOTH: u32 = 14;
pub const MODE_CUT: u32 = 15;

pub const OP_UNION: u32 = 1;
pub const OP_DIFFERENCE: u32 = 2;

pub const STRATEGY_SINGLE_FACE: u32 = 1;
pub const STRATEGY_OPEN_POLYSURFACE_SOLID: u32 = 2;
pub const STRATEGY_OPEN_POLYSURFACE_OPEN: u32 = 3;

/// OURS: Conservative upper bound on faces in a single whole-polysurface
/// extrusion to prevent runaway boolean trees on malformed inputs.
pub const MAX_POLYSURFACE_FACES: usize = 4096;

const AXIS_EPS: f64 = 1e-12;
const IN_PLANE_EPS: f64 = 1e-9;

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

fn parse_bool_flag(flag: u32) -> Option<bool> {
    match flag {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v.iter().all(|c| c.is_finite()) {
        return None;
    }
    // Scale by max-abs first so large finite vectors do not overflow sq-sum.
    let scale = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if scale <= AXIS_EPS {
        return None;
    }
    let sx = v[0] / scale;
    let sy = v[1] / scale;
    let sz = v[2] / scale;
    let norm = (sx * sx + sy * sy + sz * sz).sqrt();
    if !norm.is_finite() || norm <= 0.0 {
        return None;
    }
    let unit = [sx / norm, sy / norm, sz / norm];
    if !unit.iter().all(|c| c.is_finite()) {
        return None;
    }
    Some(unit)
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn scale3(v: [f64; 3], s: f64) -> Option<[f64; 3]> {
    if !s.is_finite() {
        return None;
    }
    let out = [v[0] * s, v[1] * s, v[2] * s];
    if !out.iter().all(|c| c.is_finite()) {
        return None;
    }
    Some(out)
}

/// Route `(handle_kind, shift, ctrl)` to `(mode, implemented)`.
///
/// OURS:
/// - `PLANE + ctrl` maps to `MODE_EXTRUDE_PLANE` (implemented: constrains
///   extrusion on the Move-2D handle plane along the in-plane drag vector).
/// - `SCALE + ctrl` maps to `MODE_EXTRUDE_SCALE` (implemented: measures drag
///   along the selected planar face's outward normal and extrudes it
///   inward/outward along that normal).
/// - `ROTATE + ctrl` remains `MODE_EXTRUDE` (unimplemented: straight loft
///   between angles is explicitly out of scope for issue #70).
pub fn route_drag_mode(handle_kind: u32, shift: bool, ctrl: bool) -> Option<(u32, bool)> {
    let mode = match handle_kind {
        HANDLE_MENU => MODE_MENU,
        HANDLE_EXTRUDE_HANDLE => {
            if ctrl {
                MODE_EXTRUDE_OPEN
            } else if shift {
                MODE_EXTRUDE_BOTH
            } else {
                MODE_EXTRUDE_AXIS
            }
        }
        HANDLE_MOVE => {
            if ctrl {
                MODE_EXTRUDE_AXIS
            } else {
                MODE_MOVE
            }
        }
        HANDLE_PLANE => {
            if ctrl {
                MODE_EXTRUDE_PLANE
            } else if shift {
                MODE_SCALE_2D
            } else {
                MODE_PLANE
            }
        }
        HANDLE_SCALE => {
            if ctrl {
                MODE_EXTRUDE_SCALE
            } else if shift {
                MODE_SCALE_3D
            } else {
                MODE_SCALE
            }
        }
        HANDLE_ROTATE => {
            if ctrl {
                MODE_EXTRUDE
            } else {
                MODE_ROTATE
            }
        }
        HANDLE_ORIGIN => MODE_ORIGIN,
        _ => return None,
    };
    let implemented = matches!(
        mode,
        MODE_MOVE
            | MODE_ROTATE
            | MODE_SCALE
            | MODE_ORIGIN
            | MODE_PLANE
            | MODE_SCALE_2D
            | MODE_SCALE_3D
            | MODE_MENU
            | MODE_EXTRUDE_AXIS
            | MODE_EXTRUDE_PLANE
            | MODE_EXTRUDE_SCALE
            | MODE_EXTRUDE_OPEN
    );
    Some((mode, implemented))
}

/// Plan the exact extrusion vector and boolean op (`OP_UNION` or
/// `OP_DIFFERENCE`) for pushing/pulling a planar face of a solid.
///
/// OURS:
/// - `MODE_EXTRUDE_AXIS` sweeps along the move-arrow `unit(axis_dir)` by
///   `distance`, refusing axes that lie in the face's plane
///   (`|dot(a_hat, n_hat)| < 1e-9`) with `ERR_IN_PLANE`.
/// - `MODE_EXTRUDE_PLANE` sweeps along the Move-2D handle's in-plane drag
///   direction `unit(axis_dir)` by `distance`, refusing coplanar drag vectors
///   (`|dot(a_hat, n_hat)| < 1e-9`) with `ERR_IN_PLANE`.
/// - `MODE_EXTRUDE_SCALE` sweeps along `unit(face_normal)` by `distance`
///   (measured along the face normal in the UI; positive outward -> `OP_UNION`,
///   negative inward -> `OP_DIFFERENCE`), reusing the exact extrusion/boolean
///   kernel rather than thick-solid offset.
pub fn plan_face_extrude(
    mode: u32,
    axis_dir: [f64; 3],
    face_normal: [f64; 3],
    distance: f64,
) -> Result<([f64; 3], u32), i32> {
    if !distance.is_finite() || distance == 0.0 {
        return Err(ERR_INVALID);
    }
    let n_hat = normalize3(face_normal).ok_or(ERR_INVALID)?;
    let a_hat = normalize3(axis_dir).ok_or(ERR_INVALID)?;

    let vec = match mode {
        MODE_EXTRUDE_AXIS | MODE_EXTRUDE_PLANE => {
            let along = dot3(a_hat, n_hat);
            if !along.is_finite() {
                return Err(ERR_INVALID);
            }
            if along.abs() < IN_PLANE_EPS {
                return Err(ERR_IN_PLANE);
            }
            scale3(a_hat, distance).ok_or(ERR_INVALID)?
        }
        MODE_EXTRUDE_SCALE => scale3(n_hat, distance).ok_or(ERR_INVALID)?,
        _ => return Err(ERR_INVALID),
    };

    let dot = dot3(vec, n_hat);
    if !dot.is_finite() {
        return Err(ERR_INVALID);
    }
    let op = if dot > 0.0 { OP_UNION } else { OP_DIFFERENCE };
    Ok((vec, op))
}

/// Plan whole-surface / whole-polysurface extrusion strategy and vector.
///
/// OURS:
/// - `face_count == 1` -> `STRATEGY_SINGLE_FACE` (existing single-surface path).
/// - `face_count > 1` and `!is_closed_solid`:
///   - `solid == true` -> `STRATEGY_OPEN_POLYSURFACE_SOLID` (per-face exact
///     `prism` folded by `UNION` into one airtight solid).
///   - `solid == false` -> `STRATEGY_OPEN_POLYSURFACE_OPEN` (open boundary
///     prism).
/// - `face_count > 1` and `is_closed_solid` -> `Err(ERR_CLOSED_SOLID)` (a
///   closed solid is already a 3-D volume; pick a face to push/pull instead).
pub fn plan_polysurface_extrude(
    face_count: usize,
    is_closed_solid: bool,
    solid: bool,
    axis_dir: [f64; 3],
    distance: f64,
) -> Result<([f64; 3], u32), i32> {
    if face_count == 0 || face_count > MAX_POLYSURFACE_FACES {
        return Err(ERR_INVALID);
    }
    if !distance.is_finite() || distance == 0.0 {
        return Err(ERR_INVALID);
    }
    let a_hat = normalize3(axis_dir).ok_or(ERR_INVALID)?;
    let vec = scale3(a_hat, distance).ok_or(ERR_INVALID)?;

    if face_count == 1 {
        return Ok((vec, STRATEGY_SINGLE_FACE));
    }
    if is_closed_solid {
        return Err(ERR_CLOSED_SOLID);
    }
    let strategy = if solid {
        STRATEGY_OPEN_POLYSURFACE_SOLID
    } else {
        STRATEGY_OPEN_POLYSURFACE_OPEN
    };
    Ok((vec, strategy))
}

/// Route a Gumball `(handle_kind, shift, ctrl)` triple across the C ABI.
///
/// # Safety
/// `out_mode` and `out_implemented` must point to distinct, aligned, writable
/// `u32` slots.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_gumball_drag_mode_v1(
    handle_kind: u32,
    shift: u32,
    ctrl: u32,
    out_mode: *mut u32,
    out_implemented: *mut u32,
) -> i32 {
    if out_mode.is_null()
        || out_implemented.is_null()
        || !raw_span_is_valid(out_mode.cast_const(), 1)
        || !raw_span_is_valid(out_implemented.cast_const(), 1)
        || ranges_overlap(out_mode.cast_const(), 1, out_implemented.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let (Some(shift_b), Some(ctrl_b)) = (parse_bool_flag(shift), parse_bool_flag(ctrl)) else {
        return ERR_INVALID;
    };
    let Some((mode, implemented)) = route_drag_mode(handle_kind, shift_b, ctrl_b) else {
        return ERR_INVALID;
    };
    unsafe {
        out_mode.write(mode);
        out_implemented.write(u32::from(implemented));
    }
    OK
}

/// Plan a planar-face Gumball extrusion vector and boolean op across the C ABI.
///
/// # Safety
/// `axis_dir` and `face_normal` must reference 3 readable `f64` values each;
/// `out_vec` must reference 3 writable `f64` slots; `out_op` must reference 1
/// writable `u32` slot. Outputs must be disjoint from all other buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_plan_face_extrude_v1(
    mode: u32,
    axis_dir: *const f64,
    face_normal: *const f64,
    distance: f64,
    out_vec: *mut f64,
    out_op: *mut u32,
) -> i32 {
    if axis_dir.is_null()
        || face_normal.is_null()
        || out_vec.is_null()
        || out_op.is_null()
        || !raw_span_is_valid(out_vec.cast_const(), 3)
        || !raw_span_is_valid(out_op.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(axis_dir, 3, out_vec.cast_const(), 3)
        || ranges_overlap(axis_dir, 3, out_op.cast_const(), 1)
        || ranges_overlap(face_normal, 3, out_vec.cast_const(), 3)
        || ranges_overlap(face_normal, 3, out_op.cast_const(), 1)
        || ranges_overlap(out_vec.cast_const(), 3, out_op.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(ax_slice) = (unsafe { checked_slice(axis_dir, 3) }) else {
        return ERR_INVALID;
    };
    let Some(n_slice) = (unsafe { checked_slice(face_normal, 3) }) else {
        return ERR_INVALID;
    };
    let ax = [ax_slice[0], ax_slice[1], ax_slice[2]];
    let n = [n_slice[0], n_slice[1], n_slice[2]];
    match plan_face_extrude(mode, ax, n, distance) {
        Ok((vec, op)) => {
            unsafe {
                std::ptr::copy_nonoverlapping(vec.as_ptr(), out_vec, 3);
                out_op.write(op);
            }
            OK
        }
        Err(code) => code,
    }
}

/// Plan whole-surface / whole-polysurface extrusion across the C ABI.
///
/// # Safety
/// `axis_dir` must reference 3 readable `f64` values; `out_vec` must reference
/// 3 writable `f64` slots; `out_strategy` must reference 1 writable `u32` slot.
/// Outputs must be disjoint from all other buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_plan_polysurface_extrude_v1(
    face_count: usize,
    is_closed_solid: u32,
    solid: u32,
    axis_dir: *const f64,
    distance: f64,
    out_vec: *mut f64,
    out_strategy: *mut u32,
) -> i32 {
    if axis_dir.is_null()
        || out_vec.is_null()
        || out_strategy.is_null()
        || !raw_span_is_valid(out_vec.cast_const(), 3)
        || !raw_span_is_valid(out_strategy.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(axis_dir, 3, out_vec.cast_const(), 3)
        || ranges_overlap(axis_dir, 3, out_strategy.cast_const(), 1)
        || ranges_overlap(out_vec.cast_const(), 3, out_strategy.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let (Some(closed_b), Some(solid_b)) =
        (parse_bool_flag(is_closed_solid), parse_bool_flag(solid))
    else {
        return ERR_INVALID;
    };
    let Some(ax_slice) = (unsafe { checked_slice(axis_dir, 3) }) else {
        return ERR_INVALID;
    };
    let ax = [ax_slice[0], ax_slice[1], ax_slice[2]];
    match plan_polysurface_extrude(face_count, closed_b, solid_b, ax, distance) {
        Ok((vec, strategy)) => {
            unsafe {
                std::ptr::copy_nonoverlapping(vec.as_ptr(), out_vec, 3);
                out_strategy.write(strategy);
            }
            OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
    }

    #[test]
    fn drag_mode_routing_matrix() {
        // Plain handles
        assert_eq!(
            route_drag_mode(HANDLE_MOVE, false, false),
            Some((MODE_MOVE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_ROTATE, false, false),
            Some((MODE_ROTATE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_SCALE, false, false),
            Some((MODE_SCALE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_ORIGIN, false, false),
            Some((MODE_ORIGIN, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_PLANE, false, false),
            Some((MODE_PLANE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_MENU, false, false),
            Some((MODE_MENU, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_EXTRUDE_HANDLE, false, false),
            Some((MODE_EXTRUDE_AXIS, true))
        );

        // Shift modes
        assert_eq!(
            route_drag_mode(HANDLE_PLANE, true, false),
            Some((MODE_SCALE_2D, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_SCALE, true, false),
            Some((MODE_SCALE_3D, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_MOVE, true, false),
            Some((MODE_MOVE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_ROTATE, true, false),
            Some((MODE_ROTATE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_EXTRUDE_HANDLE, true, false),
            Some((MODE_EXTRUDE_BOTH, false))
        );

        // Ctrl modes
        assert_eq!(
            route_drag_mode(HANDLE_MOVE, false, true),
            Some((MODE_EXTRUDE_AXIS, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_PLANE, false, true),
            Some((MODE_EXTRUDE_PLANE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_SCALE, false, true),
            Some((MODE_EXTRUDE_SCALE, true))
        );
        // Rotate+Ctrl stays explicitly unimplemented
        assert_eq!(
            route_drag_mode(HANDLE_ROTATE, false, true),
            Some((MODE_EXTRUDE, false))
        );
        assert_eq!(
            route_drag_mode(HANDLE_ORIGIN, false, true),
            Some((MODE_ORIGIN, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_EXTRUDE_HANDLE, false, true),
            Some((MODE_EXTRUDE_OPEN, true))
        );

        // Ctrl takes precedence over Shift on plane/scale/extrude_handle
        assert_eq!(
            route_drag_mode(HANDLE_PLANE, true, true),
            Some((MODE_EXTRUDE_PLANE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_SCALE, true, true),
            Some((MODE_EXTRUDE_SCALE, true))
        );
        assert_eq!(
            route_drag_mode(HANDLE_EXTRUDE_HANDLE, true, true),
            Some((MODE_EXTRUDE_OPEN, true))
        );

        // Unknown handle
        assert_eq!(route_drag_mode(0, false, false), None);
        assert_eq!(route_drag_mode(99, false, false), None);
    }

    #[test]
    fn face_extrude_axis_and_plane_outward_inward_and_in_plane_refusal() {
        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_PLANE, [0.0, 0.0, 2.0], [0.0, 0.0, 5.0], 4.5).unwrap();
        assert!(approx3(v, [0.0, 0.0, 4.5], 1e-12));
        assert_eq!(op, OP_UNION);

        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_PLANE, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], -3.0).unwrap();
        assert!(approx3(v, [0.0, 0.0, -3.0], 1e-12));
        assert_eq!(op, OP_DIFFERENCE);

        // Axis opposite to face normal: negative drag pushes outward -> UNION
        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_AXIS, [0.0, 0.0, -1.0], [0.0, 0.0, 1.0], -2.0).unwrap();
        assert!(approx3(v, [0.0, 0.0, 2.0], 1e-12));
        assert_eq!(op, OP_UNION);

        // Oblique axis at 45 degrees to face normal
        let (v, op) = plan_face_extrude(
            MODE_EXTRUDE_AXIS,
            [1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            2.0_f64.sqrt(),
        )
        .unwrap();
        assert!(approx3(v, [1.0, 0.0, 1.0], 1e-12));
        assert_eq!(op, OP_UNION);

        // Axis lying in face's plane is refused with ERR_IN_PLANE
        assert_eq!(
            plan_face_extrude(MODE_EXTRUDE_PLANE, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0),
            Err(ERR_IN_PLANE)
        );
        assert_eq!(
            plan_face_extrude(MODE_EXTRUDE_AXIS, [1.0, 0.0, 1e-10], [0.0, 0.0, 1.0], 5.0),
            Err(ERR_IN_PLANE)
        );
    }

    #[test]
    fn face_extrude_scale_uses_face_normal_even_for_perpendicular_handle() {
        // Dragging X scale handle outward (+3) on a +Z top face extrudes along +Z
        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_SCALE, [-1.0, 0.0, 0.0], [0.0, 0.0, 3.0], 3.0).unwrap();
        assert!(approx3(v, [0.0, 0.0, 3.0], 1e-12));
        assert_eq!(op, OP_UNION);

        // Dragging X scale handle inward (-2.5) on a +Z top face extrudes along -Z
        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_SCALE, [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], -2.5).unwrap();
        assert!(approx3(v, [0.0, 0.0, -2.5], 1e-12));
        assert_eq!(op, OP_DIFFERENCE);

        // Asymmetric tilted face normal (3, 4, 12) (norm 13) with perpendicular handle (4, -3, 0):
        // hand-derived exact sweep for d = 6.5 is (6.5 / 13) * (3, 4, 12) = (1.5, 2.0, 6.0).
        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_SCALE, [4.0, -3.0, 0.0], [3.0, 4.0, 12.0], 6.5).unwrap();
        assert!(approx3(v, [1.5, 2.0, 6.0], 1e-12));
        assert_eq!(op, OP_UNION);
        // Ported from spike/test_gumball_extrude_face.py: oblique PLANE axis (3, -4, 12)
        // against tilted normal (0, -1, 1): dot = 16 / (13 * sqrt(2)) > 0 -> UNION, and the
        // sweep follows the handle axis, (6.5 / 13) * (3, -4, 12) = (1.5, -2.0, 6.0).
        let (v, op) =
            plan_face_extrude(MODE_EXTRUDE_PLANE, [3.0, -4.0, 12.0], [0.0, -1.0, 1.0], 6.5)
                .unwrap();
        assert!(approx3(v, [1.5, -2.0, 6.0], 1e-12));
        assert_eq!(op, OP_UNION);
    }

    #[test]
    fn face_extrude_rejects_invalid_inputs() {
        assert_eq!(
            plan_face_extrude(MODE_MOVE, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 1.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_face_extrude(MODE_EXTRUDE_OPEN, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 1.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_face_extrude(MODE_EXTRUDE_PLANE, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 0.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_face_extrude(
                MODE_EXTRUDE_PLANE,
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
                f64::NAN
            ),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_face_extrude(MODE_EXTRUDE_PLANE, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_face_extrude(MODE_EXTRUDE_PLANE, [0.0, 0.0, 1.0], [0.0, 0.0, 0.0], 1.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_face_extrude(
                MODE_EXTRUDE_PLANE,
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
                f64::INFINITY
            ),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn polysurface_extrude_routing() {
        let (v, s) = plan_polysurface_extrude(1, false, true, [0.0, 0.0, 2.0], 5.0).unwrap();
        assert!(approx3(v, [0.0, 0.0, 5.0], 1e-12));
        assert_eq!(s, STRATEGY_SINGLE_FACE);

        let (v, s) = plan_polysurface_extrude(4, false, true, [0.0, 3.0, 0.0], -2.0).unwrap();
        assert!(approx3(v, [0.0, -2.0, 0.0], 1e-12));
        assert_eq!(s, STRATEGY_OPEN_POLYSURFACE_SOLID);

        let (v, s) = plan_polysurface_extrude(4, false, false, [1.0, 0.0, 0.0], 3.0).unwrap();
        assert!(approx3(v, [3.0, 0.0, 0.0], 1e-12));
        assert_eq!(s, STRATEGY_OPEN_POLYSURFACE_OPEN);

        assert_eq!(
            plan_polysurface_extrude(6, true, true, [0.0, 0.0, 1.0], 5.0),
            Err(ERR_CLOSED_SOLID)
        );
        assert_eq!(
            plan_polysurface_extrude(0, false, true, [0.0, 0.0, 1.0], 5.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_polysurface_extrude(MAX_POLYSURFACE_FACES + 1, false, true, [0.0, 0.0, 1.0], 5.0),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_polysurface_extrude(2, false, true, [0.0, 0.0, 1.0], 0.0),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn c_abi_validates_pointers_overlaps_and_flags() {
        let mut mode: u32 = 0xDEAD;
        let mut impl_flag: u32 = 0xBEEF;
        unsafe {
            assert_eq!(
                narwhal_pure_core_gumball_drag_mode_v1(
                    HANDLE_PLANE,
                    0,
                    1,
                    &mut mode,
                    &mut impl_flag
                ),
                OK
            );
            assert_eq!((mode, impl_flag), (MODE_EXTRUDE_PLANE, 1));

            // Overlapping outputs rejected without write
            let mut aliased: u32 = 0xCAFE;
            assert_eq!(
                narwhal_pure_core_gumball_drag_mode_v1(
                    HANDLE_PLANE,
                    0,
                    1,
                    &mut aliased,
                    &mut aliased
                ),
                ERR_INVALID
            );
            assert_eq!(aliased, 0xCAFE);

            // Invalid bool flag rejected without write
            mode = 0x1111;
            impl_flag = 0x2222;
            assert_eq!(
                narwhal_pure_core_gumball_drag_mode_v1(
                    HANDLE_PLANE,
                    2,
                    0,
                    &mut mode,
                    &mut impl_flag
                ),
                ERR_INVALID
            );
            assert_eq!((mode, impl_flag), (0x1111, 0x2222));

            // Null pointer rejected
            assert_eq!(
                narwhal_pure_core_gumball_drag_mode_v1(
                    HANDLE_PLANE,
                    0,
                    1,
                    std::ptr::null_mut(),
                    &mut impl_flag
                ),
                ERR_INVALID
            );
        }

        // Face extrude ABI overlap & success
        let mut buf = [0.0_f64, 0.0, 1.0];
        let mut out_vec = [99.0_f64; 3];
        let mut out_op: u32 = 77;
        let normal = [0.0_f64, 0.0, 1.0];
        unsafe {
            assert_eq!(
                narwhal_pure_core_plan_face_extrude_v1(
                    MODE_EXTRUDE_PLANE,
                    buf.as_ptr(),
                    normal.as_ptr(),
                    4.0,
                    buf.as_mut_ptr(),
                    &mut out_op
                ),
                ERR_INVALID
            );
            assert_eq!(out_op, 77);

            assert_eq!(
                narwhal_pure_core_plan_face_extrude_v1(
                    MODE_EXTRUDE_SCALE,
                    [1.0, 0.0, 0.0].as_ptr(),
                    normal.as_ptr(),
                    -2.0,
                    out_vec.as_mut_ptr(),
                    &mut out_op
                ),
                OK
            );
            assert!(approx3(out_vec, [0.0, 0.0, -2.0], 1e-12));
            assert_eq!(out_op, OP_DIFFERENCE);
        }

        // Polysurface extrude ABI overlap & closed solid refusal
        let mut strat: u32 = 55;
        let mut pvec = [88.0_f64; 3];
        unsafe {
            assert_eq!(
                narwhal_pure_core_plan_polysurface_extrude_v1(
                    6,
                    1,
                    1,
                    normal.as_ptr(),
                    3.0,
                    pvec.as_mut_ptr(),
                    &mut strat
                ),
                ERR_CLOSED_SOLID
            );
            assert_eq!(strat, 55);
            assert_eq!(pvec, [88.0; 3]);

            assert_eq!(
                narwhal_pure_core_plan_polysurface_extrude_v1(
                    3,
                    0,
                    1,
                    normal.as_ptr(),
                    3.0,
                    pvec.as_mut_ptr(),
                    &mut strat
                ),
                OK
            );
            assert!(approx3(pvec, [0.0, 0.0, 3.0], 1e-12));
            assert_eq!(strat, STRATEGY_OPEN_POLYSURFACE_SOLID);
        }
    }

    #[test]
    fn c_abi_writes_uninitialized_maybe_uninit_outputs() {
        use std::mem::MaybeUninit;

        // 1. narwhal_pure_core_gumball_drag_mode_v1 with MaybeUninit outputs
        let mut mode = MaybeUninit::<u32>::uninit();
        let mut impl_flag = MaybeUninit::<u32>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_gumball_drag_mode_v1(
                    HANDLE_SCALE,
                    0,
                    1,
                    mode.as_mut_ptr(),
                    impl_flag.as_mut_ptr(),
                ),
                OK
            );
            assert_eq!(mode.assume_init(), MODE_EXTRUDE_SCALE);
            assert_eq!(impl_flag.assume_init(), 1);
        }

        // 2. narwhal_pure_core_plan_face_extrude_v1 with MaybeUninit outputs and oblique normal
        // Normal (3, -4, 12) has norm 13; d = -6.5 -> (-1.5, 2.0, -6.0), OP_DIFFERENCE.
        let handle = [4.0_f64, 3.0, 0.0];
        let normal = [3.0_f64, -4.0, 12.0];
        let mut out_vec = MaybeUninit::<[f64; 3]>::uninit();
        let mut out_op = MaybeUninit::<u32>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_plan_face_extrude_v1(
                    MODE_EXTRUDE_SCALE,
                    handle.as_ptr(),
                    normal.as_ptr(),
                    -6.5,
                    out_vec.as_mut_ptr().cast::<f64>(),
                    out_op.as_mut_ptr(),
                ),
                OK
            );
            assert!(approx3(out_vec.assume_init(), [-1.5, 2.0, -6.0], 1e-12));
            assert_eq!(out_op.assume_init(), OP_DIFFERENCE);
        }

        // 3. narwhal_pure_core_plan_polysurface_extrude_v1 with MaybeUninit outputs
        // Axis (3, -4, 12) has norm 13; d = 6.5 -> (1.5, -2.0, 6.0), STRATEGY_OPEN_POLYSURFACE_SOLID.
        let axis = [3.0_f64, -4.0, 12.0];
        let mut pvec = MaybeUninit::<[f64; 3]>::uninit();
        let mut pstrat = MaybeUninit::<u32>::uninit();
        unsafe {
            assert_eq!(
                narwhal_pure_core_plan_polysurface_extrude_v1(
                    5,
                    0,
                    1,
                    axis.as_ptr(),
                    6.5,
                    pvec.as_mut_ptr().cast::<f64>(),
                    pstrat.as_mut_ptr(),
                ),
                OK
            );
            assert!(approx3(pvec.assume_init(), [1.5, -2.0, 6.0], 1e-12));
            assert_eq!(pstrat.assume_init(), STRATEGY_OPEN_POLYSURFACE_SOLID);
        }
    }
}
