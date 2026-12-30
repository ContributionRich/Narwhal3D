// SPDX-License-Identifier: GPL-3.0-or-later
//! The Gumball for the native host: widget handles, picking, and drag / typed-value
//! math that ends in a TRANSFORM MATRIX. Applying it to the selection stays the host's
//! job (exact transforms of the document geometry, one Undo record).
//!
//! Reuses what is already Rust: `ui_core::ui_gumball_widget` (handle geometry, pick
//! choice) and `pure_core::gumball_extrude::route_drag_mode` (handle + modifiers ->
//! mode). The drag math is ported from `narwhal3d/gumball.py` and the drag loop in
//! `narwhal3d/ui.py` (`_gumball_update`), behaviour for behaviour; MEASURED / OURS
//! tags follow the app's.
// `!(x > 0.)` is deliberate: it also rejects NaN.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use narwhal_pure_core::gumball_extrude as gx;
use narwhal_ui_core::ui_gumball_widget::{self as w, BuildInput};
pub use narwhal_ui_core::ui_gumball_widget::{
    Handle, Proportions, KIND_EXTRUDE_HANDLE, KIND_MENU, KIND_MOVE, KIND_ORIGIN, KIND_PLANE,
    KIND_ROTATE, KIND_SCALE,
};

pub type P3 = [f64; 3];
/// Row-major 4x4, column vectors: p' = M p.
pub type M4 = [f64; 16];

/// MEASURED Radius 80 px (Gumball options).
pub const DEFAULT_SIZE_PX: f64 = 80.0;
/// OURS (the app's): no documented pick tolerance.
pub const PICK_TOLERANCE_PX: f64 = 11.0;
pub const MENU_PICK_MARGIN_PX: f64 = 2.0;
/// The app's plane visibility angle.
pub const PLANE_VISIBILITY_ANGLE_DEG: f64 = 50.0;
/// MEASURED default Shift rotate step (the app's SHIFT_ROTATE_STEP_DEG).
pub const SHIFT_ROTATE_STEP_DEG: f64 = 45.0;
/// Alt held this long is momentary copy; shorter is a tap toggle.
pub const ALT_HOLD_MS: f64 = 250.0;
pub const DEFAULT_DRAG_STRENGTH: f64 = 100.0;
pub const MIN_DRAG_STRENGTH: f64 = 1.0;
pub const MAX_DRAG_STRENGTH: f64 = 1000.0;
/// Scale factors never drop below this (flatten, never mirror).
pub const MIN_SCALE: f64 = 1e-4;

/// `gumball.PROPORTIONS`, with the app's MEASURED / OURS provenance kept there.
pub const PROPORTIONS: Proportions = Proportions {
    arrow_tip: 1.0,
    arc_radius: 0.85,
    head_len: 20.0 / 80.0,
    head_half: 5.0 / 80.0,
    scale_half: 4.0 / 80.0,
    plane_at: 40.0 / 80.0,
    plane_size: 20.0 / 80.0,
    menu_at: 30.0 / 80.0,
    menu_radius: 5.0 / 80.0,
    extrude_radius: 5.0 / 80.0,
    scale_at: 1.15,
    extrude_at: 0.62,
    arc_span: 90.0,
    arc_segments: 16.0,
    origin_half: 0.045,
    menu_segments: 12.0,
    leader_dash: 0.05,
};

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(v: P3) -> Option<P3> {
    let n = dot(v, v).sqrt();
    (n >= 1e-9 && n.is_finite()).then(|| mul(v, 1.0 / n))
}

/// The widget's handles in pick-priority order (ui_core `build`). `size` is the widget
/// radius in WORLD units at the origin (the host converts its pixel size).
pub fn handles(
    origin: P3,
    axes: [P3; 3],
    size: f64,
    view_dir: Option<P3>,
    extrude: bool,
) -> Vec<Handle> {
    w::build(&BuildInput {
        origin,
        axes,
        size,
        view_dir,
        plane_angle_deg: PLANE_VISIBILITY_ANGLE_DEG,
        extrude,
        proportions: PROPORTIONS,
    })
}

fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l2 = d[0] * d[0] + d[1] * d[1];
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1])
}

/// The handle under `mouse` (index into `handles`), or None: each handle's distance is
/// the nearest projected hot polyline; ui_core `pick_scored` holds each to its own
/// tolerance (the menu ball to radius + 2 px) and keeps the earlier handle on ties.
pub fn pick(
    handles: &[Handle],
    project: &dyn Fn(P3) -> Option<[f64; 2]>,
    mouse: [f64; 2],
    size_px: f64,
) -> Option<usize> {
    let scored: Vec<(u32, f64)> = handles
        .iter()
        .map(|h| {
            let mut best = f64::INFINITY;
            for line in &h.hot {
                let pts: Vec<Option<[f64; 2]>> = line.iter().map(|p| project(*p)).collect();
                if pts.len() == 1 {
                    if let Some(a) = pts[0] {
                        best = best.min(seg_dist(mouse, a, a));
                    }
                }
                for pair in pts.windows(2) {
                    if let (Some(a), Some(b)) = (pair[0], pair[1]) {
                        best = best.min(seg_dist(mouse, a, b));
                    }
                }
            }
            (h.kind, best)
        })
        .collect();
    let menu_tol = w::menu_pick_tolerance_px(
        size_px,
        PROPORTIONS.menu_radius,
        MENU_PICK_MARGIN_PX,
        PICK_TOLERANCE_PX,
    );
    w::pick_scored(&scored, PICK_TOLERANCE_PX, menu_tol)
}

/// What a drag does (`gumball.drag_mode`, routed by pure_core).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Move,
    Rotate,
    Scale,
    Origin,
    Plane,
    Scale2D,
    Scale3D,
    Menu,
    /// Ctrl on Rotate: "straight loft between angles" -- not implemented.
    Extrude,
    ExtrudeAxis,
    ExtrudePlane,
    ExtrudeScale,
    ExtrudeOpen,
    /// Shift on the extrude dot: Both Sides -- not implemented.
    ExtrudeBoth,
    Cut,
}

fn ui_to_handle(kind: u32) -> Option<u32> {
    Some(match kind {
        KIND_MOVE => gx::HANDLE_MOVE,
        KIND_ROTATE => gx::HANDLE_ROTATE,
        KIND_SCALE => gx::HANDLE_SCALE,
        KIND_ORIGIN => gx::HANDLE_ORIGIN,
        KIND_PLANE => gx::HANDLE_PLANE,
        KIND_EXTRUDE_HANDLE => gx::HANDLE_EXTRUDE_HANDLE,
        KIND_MENU => gx::HANDLE_MENU,
        _ => return None,
    })
}

/// `(mode, implemented)` for a ui_core handle kind and the modifiers held.
pub fn drag_mode(kind: u32, shift: bool, ctrl: bool) -> Option<(Mode, bool)> {
    let (m, implemented) = gx::route_drag_mode(ui_to_handle(kind)?, shift, ctrl)?;
    let mode = match m {
        gx::MODE_MOVE => Mode::Move,
        gx::MODE_ROTATE => Mode::Rotate,
        gx::MODE_SCALE => Mode::Scale,
        gx::MODE_ORIGIN => Mode::Origin,
        gx::MODE_PLANE => Mode::Plane,
        gx::MODE_SCALE_2D => Mode::Scale2D,
        gx::MODE_SCALE_3D => Mode::Scale3D,
        gx::MODE_MENU => Mode::Menu,
        gx::MODE_EXTRUDE => Mode::Extrude,
        gx::MODE_EXTRUDE_AXIS => Mode::ExtrudeAxis,
        gx::MODE_EXTRUDE_PLANE => Mode::ExtrudePlane,
        gx::MODE_EXTRUDE_SCALE => Mode::ExtrudeScale,
        gx::MODE_EXTRUDE_OPEN => Mode::ExtrudeOpen,
        gx::MODE_EXTRUDE_BOTH => Mode::ExtrudeBoth,
        gx::MODE_CUT => Mode::Cut,
        _ => return None,
    };
    Some((mode, implemented))
}

/// The app's "not implemented" wording for refused modes.
pub fn not_implemented_message(mode: Mode, kind: u32) -> Option<&'static str> {
    match mode {
        Mode::ExtrudeBoth => {
            Some("Gumball: Shift-drag Both Sides from the dot is not implemented yet")
        }
        Mode::Extrude if kind == KIND_ROTATE => {
            Some("Gumball: Ctrl-drag Rotate (straight loft between angles) is not implemented yet")
        }
        Mode::Extrude => Some("Gumball: Ctrl-drag Extrude is not implemented yet"),
        Mode::Cut => Some("Gumball: the Cut handle is not implemented yet"),
        _ => None,
    }
}

// -- transforms --------------------------------------------------------------------

pub const IDENTITY: M4 = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

pub fn translation(d: P3) -> M4 {
    let mut m = IDENTITY;
    m[3] = d[0];
    m[7] = d[1];
    m[11] = d[2];
    m
}
/// Linear part `l` (row-major 3x3) about `center`.
fn about(l: [[f64; 3]; 3], c: P3) -> M4 {
    let mut m = IDENTITY;
    for r in 0..3 {
        for k in 0..3 {
            m[r * 4 + k] = l[r][k];
        }
        m[r * 4 + 3] = c[r] - (l[r][0] * c[0] + l[r][1] * c[1] + l[r][2] * c[2]);
    }
    m
}
/// Right-handed rotation by `angle` about `axis` through `center` (`bridge.rotation_xform`).
pub fn rotation(angle: f64, axis: P3, center: P3) -> M4 {
    let Some(k) = unit(axis) else { return IDENTITY };
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    about(
        [
            [
                t * k[0] * k[0] + c,
                t * k[0] * k[1] - s * k[2],
                t * k[0] * k[2] + s * k[1],
            ],
            [
                t * k[0] * k[1] + s * k[2],
                t * k[1] * k[1] + c,
                t * k[1] * k[2] - s * k[0],
            ],
            [
                t * k[0] * k[2] - s * k[1],
                t * k[1] * k[2] + s * k[0],
                t * k[2] * k[2] + c,
            ],
        ],
        center,
    )
}
/// Scale by `f` along `axis` only, anchored at `center` (Scale1D).
pub fn scale_1d(f: f64, axis: P3, center: P3) -> M4 {
    let Some(n) = unit(axis) else { return IDENTITY };
    about(
        std::array::from_fn(|r| {
            std::array::from_fn(|k| (r == k) as u8 as f64 + (f - 1.0) * n[r] * n[k])
        }),
        center,
    )
}
/// Scale by `f` in the plane of `a` and `b` (orthonormal), anchored at `center` (Scale2D).
pub fn scale_2d(f: f64, a: P3, b: P3, center: P3) -> M4 {
    let (Some(a), Some(b)) = (unit(a), unit(b)) else {
        return IDENTITY;
    };
    about(
        std::array::from_fn(|r| {
            std::array::from_fn(|k| (r == k) as u8 as f64 + (f - 1.0) * (a[r] * a[k] + b[r] * b[k]))
        }),
        center,
    )
}
/// Uniform scale about `center` (Scale3D).
pub fn scale_3d(f: f64, center: P3) -> M4 {
    about([[f, 0., 0.], [0., f, 0.], [0., 0., f]], center)
}
pub fn apply(m: &M4, p: P3) -> P3 {
    std::array::from_fn(|r| {
        m[r * 4] * p[0] + m[r * 4 + 1] * p[1] + m[r * 4 + 2] * p[2] + m[r * 4 + 3]
    })
}

// -- pure drag math (gumball.py) ----------------------------------------------------

/// World distance travelled along an axis, measured on SCREEN: the mouse travel
/// projected on the axis as drawn, scaled by world/screen length. 0 when the axis is
/// seen end-on.
pub fn move_distance(
    axis_2d: [[f64; 2]; 2],
    axis_world_length: f64,
    mouse0: [f64; 2],
    mouse: [f64; 2],
) -> f64 {
    let (sx, sy) = (axis_2d[1][0] - axis_2d[0][0], axis_2d[1][1] - axis_2d[0][1]);
    let len = sx.hypot(sy);
    if len < 1e-6 || !(axis_world_length > 0.0) {
        return 0.0;
    }
    let travel = ((mouse[0] - mouse0[0]) * sx + (mouse[1] - mouse0[1]) * sy) / len;
    travel * axis_world_length / len
}
/// Move-2D: motion with the plane-normal component removed.
pub fn plane_delta(normal: P3, start: P3, cursor: P3) -> P3 {
    let d = sub(cursor, start);
    match unit(normal) {
        Some(n) => sub(d, mul(n, dot(d, n))),
        None => d,
    }
}
/// Signed angle swept about `axis` (right-hand rule), both points on the rotation plane.
pub fn rotate_angle(origin: P3, axis: P3, start: P3, cursor: P3) -> f64 {
    let Some(n) = unit(axis) else { return 0.0 };
    let a = plane_delta(n, origin, start);
    let b = plane_delta(n, origin, cursor);
    let (la, lb) = (dot(a, a).sqrt(), dot(b, b).sqrt());
    if la < 1e-9 || lb < 1e-9 {
        return 0.0;
    }
    let angle = (dot(a, b) / (la * lb)).clamp(-1.0, 1.0).acos();
    if dot(cross(a, b), n) < 0.0 {
        -angle
    } else {
        angle
    }
}
/// Scale1D/3D factor from where the handle sat and how far the drag moved along it.
pub fn scale_from_distance(start_distance: f64, travelled: f64) -> f64 {
    if !(start_distance.abs() >= 1e-9) {
        return 1.0;
    }
    ((start_distance + travelled) / start_distance).max(MIN_SCALE)
}
/// `total` rounded to whole Shift steps.
pub fn shift_rotate_angle(total: f64, step_deg: f64) -> f64 {
    let inc = step_deg.to_radians();
    (total / inc).round() * inc
}
pub fn clamp_drag_strength(percent: f64) -> Option<f64> {
    percent
        .is_finite()
        .then(|| percent.clamp(MIN_DRAG_STRENGTH, MAX_DRAG_STRENGTH))
}
fn strength(percent: f64) -> f64 {
    clamp_drag_strength(percent).unwrap_or(DEFAULT_DRAG_STRENGTH) / 100.0
}
/// Grid Snap of a scalar (pure_core grid snap on a world frame; half away from zero).
pub fn grid_snap_scalar(v: f64, spacing: f64) -> Option<f64> {
    grid_snap_3d(
        [v, 0.0, 0.0],
        [0.0; 3],
        [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        spacing,
    )
    .map(|p| p[0])
}
/// Grid Snap of a point in all three CPlane coordinates (pure_core).
pub fn grid_snap_3d(p: P3, origin: P3, axes: [P3; 3], spacing: f64) -> Option<P3> {
    let mut out = [0.0; 3];
    // SAFETY: every pointer refers to a live [f64; 3]; out does not overlap them.
    let code = unsafe {
        narwhal_pure_core::gridsnap::narwhal_pure_core_grid_snap_3d(
            p.as_ptr(),
            origin.as_ptr(),
            axes[0].as_ptr(),
            axes[1].as_ptr(),
            axes[2].as_ptr(),
            spacing,
            out.as_mut_ptr(),
        )
    };
    (code == 0).then_some(out)
}
/// Copy while dragging is available for the move handles only.
pub fn copy_is_available(mode: Mode) -> bool {
    matches!(mode, Mode::Move | Mode::Plane | Mode::Origin)
}
/// Releasing Alt ends copy only after a HOLD (momentary); a tap toggles.
pub fn alt_release_ends_copy(held_ms: f64) -> bool {
    held_ms >= ALT_HOLD_MS
}

// -- typed values ------------------------------------------------------------------

/// What a typed number means for a clicked handle (`gumball.numeric_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Numeric {
    Distance,
    Angle,
    Factor,
}
pub fn numeric_kind(mode: Mode) -> Option<Numeric> {
    match mode {
        Mode::Move => Some(Numeric::Distance),
        Mode::Rotate => Some(Numeric::Angle),
        Mode::Scale | Mode::Scale2D | Mode::Scale3D => Some(Numeric::Factor),
        _ => None,
    }
}

/// The widget frame a drag works in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: P3,
    /// x, y, normal.
    pub axes: [P3; 3],
}

/// Why a typed value / drag was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The mode takes no typed value (plain Move-2D, origin, menu, extrudes).
    NoNumericValue,
    NotImplemented,
    BadValue,
    BadAxis,
}

/// The matrix for a typed value on handle `axis` (degrees for angles).
pub fn typed(mode: Mode, axis: usize, value: f64, f: &Frame) -> Result<M4, Refusal> {
    if axis > 2 {
        return Err(Refusal::BadAxis);
    }
    if !value.is_finite() {
        return Err(Refusal::BadValue);
    }
    let ax = f.axes[axis];
    match numeric_kind(mode) {
        None => Err(Refusal::NoNumericValue),
        Some(Numeric::Distance) => Ok(translation(mul(unit(ax).ok_or(Refusal::BadAxis)?, value))),
        Some(Numeric::Angle) => Ok(rotation(value.to_radians(), ax, f.origin)),
        Some(Numeric::Factor) if !(value > 0.0) => Err(Refusal::BadValue),
        Some(Numeric::Factor) => Ok(match mode {
            Mode::Scale => scale_1d(value, ax, f.origin),
            Mode::Scale3D => scale_3d(value, f.origin),
            _ => scale_2d(
                value,
                f.axes[(axis + 1) % 3],
                f.axes[(axis + 2) % 3],
                f.origin,
            ),
        }),
    }
}

// -- the drag ---------------------------------------------------------------------

/// Pointer state for one update. `plane_point` is the mouse ray's hit on the plane the
/// mode needs (the rotation plane / Move-2D plane through the origin; the CPlane for the
/// origin handle), computed by the host; `snap` a Snappy-gumball object snap or a grid
/// snap point for the origin handle.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub mouse: [f64; 2],
    pub plane_point: Option<P3>,
    pub shift: bool,
    pub snap: Option<P3>,
}

/// Drag settings in force.
#[derive(Clone, Copy, Debug)]
pub struct DragSettings {
    pub strength_percent: f64,
    /// Grid snap spacing when Grid Snap is on.
    pub grid: Option<f64>,
    /// CPlane axes for 3-D grid snap of plane/origin drags.
    pub cplane: Frame,
    /// Object Snap on (and not suspended): the screen radius in pixels within which a
    /// scale handle dragged near the Gumball origin snaps to it. MEASURED help
    /// (gumball.htm): "When Object Snap is on, dragging a scale handle near the Gumball
    /// origin will snap to it. The object will be made flat in the scaling direction."
    pub origin_snap_px: Option<f64>,
}

/// A running drag: begin with the grabbed handle, feed pointers, read the TOTAL matrix
/// since the drag began (and the extrude distance for extrude modes).
#[derive(Clone, Debug)]
pub struct Drag {
    pub mode: Mode,
    kind: u32,
    axis: usize,
    frame: Frame,
    axis_2d: [[f64; 2]; 2],
    axis_len: f64,
    scale_at: f64,
    mouse0: [f64; 2],
    start_world: Option<P3>,
    last_world: Option<P3>,
    raw_angle: f64,
    moved: P3,
    ref_dist: f64,
    /// Scale factor, angle (radians) or distance, depending on the mode.
    pub total: f64,
}

/// One update's result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Update {
    /// Transform from the drag start to now (identity for extrude modes).
    pub total: M4,
    /// Extrude modes: the signed distance (axis/scale) or in-plane vector (plane).
    pub extrude: Option<P3>,
}

impl Drag {
    /// `axis_2d`: the screen projection of origin and origin + axis * `axis_len` for the
    /// grabbed axis (the scale handle's axis for Scale). `scale_at`: where the scale
    /// handle sits along its axis (world units). `start_world`: the pointer's plane hit.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        kind: u32,
        axis: i32,
        shift: bool,
        ctrl: bool,
        frame: Frame,
        axis_2d: [[f64; 2]; 2],
        axis_len: f64,
        scale_at: f64,
        mouse0: [f64; 2],
        start_world: Option<P3>,
    ) -> Result<Drag, Refusal> {
        let (mode, implemented) = drag_mode(kind, shift, ctrl).ok_or(Refusal::BadAxis)?;
        if !implemented || mode == Mode::Menu {
            return Err(Refusal::NotImplemented);
        }
        let ax = if (0..3).contains(&axis) {
            axis as usize
        } else {
            2
        };
        let ref_dist = match (mode, start_world) {
            (Mode::Scale2D, Some(p)) => {
                let d = plane_delta(frame.axes[ax], frame.origin, p);
                dot(d, d).sqrt()
            }
            _ => 0.0,
        };
        Ok(Drag {
            mode,
            kind,
            axis: ax,
            frame,
            axis_2d,
            axis_len,
            scale_at,
            mouse0,
            start_world,
            last_world: start_world,
            raw_angle: 0.0,
            moved: [0.0; 3],
            ref_dist,
            total: if matches!(mode, Mode::Scale | Mode::Scale2D | Mode::Scale3D) {
                1.0
            } else {
                0.0
            },
        })
    }

    fn axis_dir(&self) -> P3 {
        let a = self.frame.axes[self.axis];
        if self.kind == KIND_SCALE {
            mul(a, w::SCALE_HANDLE_SIGN)
        } else {
            a
        }
    }

    pub fn update(&mut self, p: &Pointer, s: &DragSettings) -> Option<Update> {
        let f = &self.frame;
        let o = f.origin;
        let ident = |extrude| {
            Some(Update {
                total: IDENTITY,
                extrude,
            })
        };
        match self.mode {
            Mode::Scale | Mode::Scale3D => {
                // Shift switches Scale1D <-> Scale3D live on a scale handle
                self.mode = if p.shift { Mode::Scale3D } else { Mode::Scale };
                let d = move_distance(self.axis_2d, self.axis_len, self.mouse0, p.mouse);
                let o2 = self.axis_2d[0];
                let near_origin = s
                    .origin_snap_px
                    .is_some_and(|r| (p.mouse[0] - o2[0]).hypot(p.mouse[1] - o2[1]) <= r);
                // snapped to the origin: flat in the scaling direction
                self.total = if near_origin {
                    MIN_SCALE
                } else {
                    scale_from_distance(self.scale_at, d)
                };
                Some(Update {
                    total: if self.mode == Mode::Scale3D {
                        scale_3d(self.total, o)
                    } else {
                        scale_1d(self.total, self.axis_dir(), o)
                    },
                    extrude: None,
                })
            }
            Mode::Move => {
                let raw = move_distance(self.axis_2d, self.axis_len, self.mouse0, p.mouse);
                let dir = unit(self.axis_dir())?;
                // Snappy Dragging: an object snap puts the widget centre on the snap
                // point's projection onto the arrow's axis (DERIVED from the constraint).
                self.total = match (p.snap, s.grid.and_then(|g| grid_snap_scalar(raw, g))) {
                    (Some(q), _) => dot(sub(q, o), dir),
                    (None, Some(g)) => g,
                    (None, None) => raw * strength(s.strength_percent),
                };
                Some(Update {
                    total: translation(mul(dir, self.total)),
                    extrude: None,
                })
            }
            Mode::Rotate => {
                let pt = p.plane_point?;
                // no object snaps while rotating; Shift gives angle steps
                self.raw_angle += rotate_angle(o, self.axis_dir(), self.last_world?, pt);
                self.last_world = Some(pt);
                self.total = if p.shift {
                    shift_rotate_angle(self.raw_angle, SHIFT_ROTATE_STEP_DEG)
                } else {
                    self.raw_angle
                };
                Some(Update {
                    total: rotation(self.total, self.axis_dir(), o),
                    extrude: None,
                })
            }
            Mode::Scale2D => {
                let pt = p.plane_point?;
                if self.ref_dist <= 1e-9 {
                    return None; // grabbed at the origin: no ratio
                }
                let now = plane_delta(f.axes[self.axis], o, pt);
                self.total = (dot(now, now).sqrt() / self.ref_dist).max(MIN_SCALE);
                Some(Update {
                    total: scale_2d(
                        self.total,
                        f.axes[(self.axis + 1) % 3],
                        f.axes[(self.axis + 2) % 3],
                        o,
                    ),
                    extrude: None,
                })
            }
            Mode::Plane | Mode::Origin => {
                let pt = p.plane_point?;
                let grid = s
                    .grid
                    .and_then(|g| grid_snap_3d(pt, s.cplane.origin, s.cplane.axes, g));
                // Snappy Dragging: object snaps win over grid snap for plane drags too;
                // the plane constraint keeps only the in-plane part (below).
                let snapped = p.snap.or(grid);
                let centre = add(o, self.moved);
                let delta = match (snapped, self.mode) {
                    // a snap puts the widget centre ON the snap point
                    (Some(q), Mode::Plane) => plane_delta(f.axes[self.axis], centre, q),
                    (Some(q), _) => sub(q, centre),
                    (None, Mode::Plane) => mul(
                        plane_delta(f.axes[self.axis], self.last_world?, pt),
                        strength(s.strength_percent),
                    ),
                    (None, _) => mul(sub(pt, self.last_world?), strength(s.strength_percent)),
                };
                self.last_world = Some(pt);
                self.moved = add(self.moved, delta);
                self.total = dot(self.moved, self.moved).sqrt();
                Some(Update {
                    total: translation(self.moved),
                    extrude: None,
                })
            }
            Mode::ExtrudePlane => {
                let pt = p.plane_point?;
                let d = mul(
                    plane_delta(f.axes[self.axis], self.start_world?, pt),
                    strength(s.strength_percent),
                );
                self.total = dot(d, d).sqrt();
                ident(Some(d))
            }
            Mode::ExtrudeAxis | Mode::ExtrudeScale | Mode::ExtrudeOpen => {
                let d = move_distance(self.axis_2d, self.axis_len, self.mouse0, p.mouse)
                    * strength(s.strength_percent);
                self.total = d;
                ident(Some(mul(unit(self.axis_dir())?, d)))
            }
            _ => None,
        }
    }
}
