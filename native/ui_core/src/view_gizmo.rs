//! Axis orientation gizmo: projection, depth-resolved endpoint picking, six axis
//! view targets, slerp/orbit math and the complete NWDL draw list (#1307).
//!
//! The widget is an orientation indicator, not document geometry. Six world
//! unit axes (+/-X, +/-Y, +/-Z) are rotated into view space; in region pixels
//! (origin bottom-left, +y up, like the viewport chrome and the view cube)
//! the screen is `centre + R * (v.x, v.y)` with depth `v.z` (larger is nearer).
//! With the identity view quaternion the camera looks from +Z (Top view), so
//! +X points right, +Y points up and +Z points toward the viewer. This widget
//! is separate from the view cube (`view_cube`): it draws axis endpoints only,
//! with no cube, face polygons or 3x3 grid.
//!
//! The module owns everything the host paints: the draw list carries the
//! tessellated discs, positive-axis spokes, hover backdrop/highlight and labels
//! with theme-token colours. A host paints the returned bytes and routes clicks
//! through [`hit`] / [`target_quat`]; it never re-derives geometry, colours or
//! hit testing. The feature is off by default and both drawing and the FFI hit
//! path fail closed while disabled.
//!
//! Geometry and colours are original to this project: no third-party gizmo
//! source, icon assets or colour table were copied or reused.

use crate::draw_list::{DrawList, DrawListError};
use crate::theme::{self, ThemeId};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub type Quat = [f64; 4];

pub const AXIS_COUNT: usize = 6;

/// No endpoint hit / no hovered endpoint.
pub const NO_AXIS: u32 = u32::MAX;

/// The six axis endpoints, in deterministic tie-break order.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GizmoAxis {
    PosX = 0,
    NegX = 1,
    PosY = 2,
    NegY = 3,
    PosZ = 4,
    NegZ = 5,
}

impl GizmoAxis {
    pub const ALL: [GizmoAxis; AXIS_COUNT] = [
        Self::PosX,
        Self::NegX,
        Self::PosY,
        Self::NegY,
        Self::PosZ,
        Self::NegZ,
    ];

    pub const fn code(self) -> u32 {
        self as u32
    }

    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.get(code as usize).copied()
    }

    pub const fn vector(self) -> [f64; 3] {
        match self {
            Self::PosX => [1.0, 0.0, 0.0],
            Self::NegX => [-1.0, 0.0, 0.0],
            Self::PosY => [0.0, 1.0, 0.0],
            Self::NegY => [0.0, -1.0, 0.0],
            Self::PosZ => [0.0, 0.0, 1.0],
            Self::NegZ => [0.0, 0.0, -1.0],
        }
    }

    pub const fn opposite(self) -> Self {
        match self {
            Self::PosX => Self::NegX,
            Self::NegX => Self::PosX,
            Self::PosY => Self::NegY,
            Self::NegY => Self::PosY,
            Self::PosZ => Self::NegZ,
            Self::NegZ => Self::PosZ,
        }
    }

    pub const fn is_positive(self) -> bool {
        matches!(self, Self::PosX | Self::PosY | Self::PosZ)
    }

    pub const fn axis_index(self) -> usize {
        match self {
            Self::PosX | Self::NegX => 0,
            Self::PosY | Self::NegY => 1,
            Self::PosZ | Self::NegZ => 2,
        }
    }

    /// Label drawn on a positive disc or on a hovered negative disc.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PosX => "X",
            Self::NegX => "-X",
            Self::PosY => "Y",
            Self::NegY => "-Y",
            Self::PosZ => "Z",
            Self::NegZ => "-Z",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Endpoint {
    pub axis: GizmoAxis,
    pub center: [f64; 2],
    pub radius: f64,
    pub depth: f64,
}

/// Square/rectangular placement box in region pixels, origin at the top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn square(x: f64, y: f64, size: f64) -> Self {
        Self {
            x,
            y,
            width: size,
            height: size,
        }
    }

    pub fn center(self) -> [f64; 2] {
        [self.x + self.width * 0.5, self.y + self.height * 0.5]
    }

    pub fn unit(self) -> Option<f64> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
            || self.width <= 0.0
            || self.height <= 0.0
        {
            return None;
        }
        let unit = self.width.min(self.height) / GIZMO_SIZE;
        (unit.is_finite() && unit > 0.0).then_some(unit)
    }
}

/// View-options state for the gizmo. Off by default; drawing and hit testing
/// fail closed while it is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AxisGizmoOptions {
    pub enabled: bool,
}

/// Footprint diameter in logical pixels at 100% DPI (within the 80-100 px target).
pub const GIZMO_SIZE: f64 = 88.0;
pub const GIZMO_MARGIN: f64 = 6.0;
pub const GIZMO_GAP: f64 = 6.0;
/// Distance from the centre to an endpoint at `GIZMO_SIZE`.
pub const GIZMO_RING_RADIUS: f64 = 31.0;
pub const GIZMO_POSITIVE_RADIUS: f64 = 10.0;
pub const GIZMO_NEGATIVE_RADIUS: f64 = 7.0;
pub const GIZMO_HOVER_RING: f64 = 2.5;
pub const GIZMO_BACKDROP_RADIUS: f64 = 42.0;
pub const GIZMO_LINE_WIDTH: f64 = 1.5;
/// Logical label size at 100% DPI; the host passes the DPI-scaled pixel size.
pub const GIZMO_FONT: f64 = 11.0;
/// Tessellated fan segments per disc (the draw list has no circle primitive).
pub const GIZMO_DISC_SEGMENTS: usize = 32;
pub const GIZMO_TRANSITION_MS: f64 = 200.0;
/// Press-to-release travel below this is a click rather than an orbit drag.
pub const GIZMO_CLICK_SLOP_PX: f64 = 4.0;
/// Default turntable orbit sensitivity in radians per pixel.
pub const GIZMO_ORBIT_SENSITIVITY: f64 = 0.007;
/// Upper bound for a caller-supplied sensitivity (radians per pixel).
pub const GIZMO_MAX_ORBIT_SENSITIVITY: f64 = 0.05;
/// Upper bound on one orbit step's yaw/pitch delta (radians).
pub const GIZMO_MAX_ORBIT_STEP_RAD: f64 = std::f64::consts::FRAC_PI_2;

const EPS: f64 = 1e-9;
/// Conservative uppercase advance for the six fixed labels, in ems.
const LABEL_ADVANCE: f64 = 0.62;

static ENABLED: OnceLock<AtomicBool> = OnceLock::new();

fn flag() -> &'static AtomicBool {
    ENABLED.get_or_init(|| AtomicBool::new(false))
}

/// Whether the gizmo is enabled (false until View options turns it on).
pub fn enabled() -> bool {
    flag().load(Ordering::Relaxed)
}

/// Turn the gizmo on or off; returns the previous value.
pub fn set_enabled(enabled: bool) -> bool {
    flag().swap(enabled, Ordering::Relaxed)
}

/// The gizmo's square box in region pixels, just below the corner button.
///
/// `region_w` is the WINDOW region width, `corner_rect` the maximize/restore
/// button box `(x0, y0, x1, y1)` from the host's chrome snapshot, and `scale`
/// the logical-pixel factor. `None` when the box cannot fit (same rule as the
/// previous widget).
pub fn box_for_region(region_w: f64, corner_rect: [f64; 4], scale: f64) -> Option<[f64; 3]> {
    if !finite(&[region_w, scale]) || !finite(&corner_rect) || scale <= 0.0 {
        return None;
    }
    let size = GIZMO_SIZE * scale;
    let x1 = region_w - GIZMO_MARGIN * scale;
    let y1 = corner_rect[1] - GIZMO_GAP * scale;
    let (x0, y0) = (x1 - size, y1 - size);
    if x0 < 0.0 || y0 < 0.0 {
        return None;
    }
    Some([x0, y0, size])
}

/// Theme-backed colours, as plain sRGB byte ratios (alpha last).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisGizmoColors {
    pub axis_x: [f64; 4],
    pub axis_y: [f64; 4],
    pub axis_z: [f64; 4],
    pub backdrop: [f64; 4],
    pub text: [f64; 4],
    pub hover: [f64; 4],
}

fn token_rgba(theme: ThemeId, token: &str, alpha: f64) -> [f64; 4] {
    let [r, g, b] = theme::token_rgb(theme, token).unwrap_or([0, 0, 0]);
    theme::rgb01(r as f64, g as f64, b as f64, alpha)
}

impl AxisGizmoColors {
    pub fn for_theme(theme: ThemeId) -> Self {
        Self {
            axis_x: token_rgba(theme, "AXIS_X", 1.0),
            axis_y: token_rgba(theme, "AXIS_Y", 1.0),
            axis_z: token_rgba(theme, "AXIS_Z", 1.0),
            backdrop: token_rgba(theme, "TITLE_CHIP_BG", 0.42),
            text: token_rgba(theme, "CHIP_TEXT", 1.0),
            hover: token_rgba(theme, "ACCENT", 0.78),
        }
    }
}

impl Default for AxisGizmoColors {
    fn default() -> Self {
        Self::for_theme(ThemeId::Light)
    }
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn quat_normalize(q: Quat) -> Option<Quat> {
    let n2 = q.iter().map(|v| v * v).sum::<f64>();
    if !n2.is_finite() || n2 <= 1e-24 {
        return None;
    }
    let inv = 1.0 / n2.sqrt();
    Some([q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv])
}

fn quat_conj(q: Quat) -> Quat {
    [q[0], -q[1], -q[2], -q[3]]
}

fn quat_mul(a: Quat, b: Quat) -> Quat {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn quat_rotate(q: Quat, v: [f64; 3]) -> [f64; 3] {
    let r = quat_mul(quat_mul(q, [0.0, v[0], v[1], v[2]]), quat_conj(q));
    [r[1], r[2], r[3]]
}

fn quat_from_axis_angle(axis: [f64; 3], angle_rad: f64) -> Quat {
    let half = 0.5 * angle_rad;
    let (s, c) = half.sin_cos();
    [c, axis[0] * s, axis[1] * s, axis[2] * s]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len <= EPS {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Rotation mapping view axes to `(right, up, back)` world columns.
fn quat_from_columns(right: [f64; 3], up: [f64; 3], back: [f64; 3]) -> Option<Quat> {
    let m = [
        [right[0], up[0], back[0]],
        [right[1], up[1], back[1]],
        [right[2], up[2], back[2]],
    ];
    let trace = m[0][0] + m[1][1] + m[2][2];
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            0.25 * s,
            (m[2][1] - m[1][2]) / s,
            (m[0][2] - m[2][0]) / s,
            (m[1][0] - m[0][1]) / s,
        ]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [
            (m[2][1] - m[1][2]) / s,
            0.25 * s,
            (m[0][1] + m[1][0]) / s,
            (m[0][2] + m[2][0]) / s,
        ]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [
            (m[0][2] - m[2][0]) / s,
            (m[0][1] + m[1][0]) / s,
            0.25 * s,
            (m[1][2] + m[2][1]) / s,
        ]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [
            (m[1][0] - m[0][1]) / s,
            (m[0][2] + m[2][0]) / s,
            (m[1][2] + m[2][1]) / s,
            0.25 * s,
        ]
    };
    // Canonical sign (w >= 0) keeps two equal orientations byte-identical.
    let q = if q[0] < 0.0 {
        [-q[0], -q[1], -q[2], -q[3]]
    } else {
        q
    };
    quat_normalize(q)
}

/// Unit view quaternion for a camera sitting along `direction` and looking at
/// the origin: `+Z` is Top `(1,0,0,0)`, `-Y` is Front
/// `(0.7071,0.7071,0,0)` and `+X` is Right `(0.5,0.5,0.5,0.5)`.
pub fn quat_look_from(direction: [f64; 3]) -> Option<Quat> {
    let back = normalize(direction)?;
    let mut right = cross([0.0, 0.0, 1.0], back);
    if (right[0] * right[0] + right[1] * right[1] + right[2] * right[2]).sqrt() <= EPS {
        // Looking straight down or up: roll is free, so keep world +X on screen.
        right = [1.0, 0.0, 0.0];
    }
    let right = normalize(right)?;
    let up = cross(back, right);
    quat_from_columns(right, up, back)
}

/// Project the six axis endpoints into `rect`, sorted back to front by depth.
///
/// Returns `None` while the options are disabled or for non-finite/non-positive
/// inputs. The widget uses the smaller side of `rect` so every endpoint and
/// disc stays inside the box at any DPI.
pub fn layout(cam: Quat, rect: Rect, opts: &AxisGizmoOptions) -> Option<[Endpoint; AXIS_COUNT]> {
    if !opts.enabled || !finite(&cam) {
        return None;
    }
    let unit = rect.unit()?;
    let q = quat_normalize(cam)?;
    let q_inv = quat_conj(q);
    let center = rect.center();
    let ring = GIZMO_RING_RADIUS * unit;
    let mut endpoints = [Endpoint {
        axis: GizmoAxis::PosX,
        center: [0.0; 2],
        radius: 0.0,
        depth: 0.0,
    }; AXIS_COUNT];
    for (index, axis) in GizmoAxis::ALL.iter().copied().enumerate() {
        let v = quat_rotate(q_inv, axis.vector());
        let radius = if axis.is_positive() {
            GIZMO_POSITIVE_RADIUS
        } else {
            GIZMO_NEGATIVE_RADIUS
        } * unit;
        endpoints[index] = Endpoint {
            axis,
            center: [center[0] + v[0] * ring, center[1] + v[1] * ring],
            radius,
            depth: v[2],
        };
    }
    endpoints.sort_by(|a, b| {
        a.depth
            .total_cmp(&b.depth)
            .then_with(|| a.axis.code().cmp(&b.axis.code()))
    });
    Some(endpoints)
}

/// True while the pointer lies inside the circular footprint where the hover
/// backdrop appears. Fails closed while the options are disabled.
pub fn pointer_inside(rect: Rect, opts: &AxisGizmoOptions, point: [f64; 2]) -> bool {
    if !opts.enabled || !finite(&point) {
        return false;
    }
    let Some(unit) = rect.unit() else {
        return false;
    };
    let center = rect.center();
    let dx = point[0] - center[0];
    let dy = point[1] - center[1];
    let radius = GIZMO_BACKDROP_RADIUS * unit;
    dx.is_finite() && dy.is_finite() && dx * dx + dy * dy <= radius * radius
}

/// Front-most endpoint whose disc contains `point`, or `None` on a miss.
/// Overlapping endpoints resolve by depth (nearer wins; ties by axis code).
pub fn hit(endpoints: &[Endpoint; AXIS_COUNT], point: [f64; 2]) -> Option<GizmoAxis> {
    if !finite(&point) {
        return None;
    }
    let mut best: Option<&Endpoint> = None;
    for endpoint in endpoints {
        if !finite(&[
            endpoint.center[0],
            endpoint.center[1],
            endpoint.radius,
            endpoint.depth,
        ]) || endpoint.radius < 0.0
        {
            continue;
        }
        let dx = point[0] - endpoint.center[0];
        let dy = point[1] - endpoint.center[1];
        if dx * dx + dy * dy <= endpoint.radius * endpoint.radius {
            let replace = match best {
                None => true,
                Some(current) => {
                    endpoint.depth > current.depth
                        || (endpoint.depth == current.depth
                            && endpoint.axis.code() > current.axis.code())
                }
            };
            if replace {
                best = Some(endpoint);
            }
        }
    }
    best.map(|endpoint| endpoint.axis)
}

/// Target view quaternion for clicking `axis` from `current`.
///
/// The six targets are the same face-centre views as before: +X Right,
/// -X Left, +Y Back, -Y Front, +Z Top, -Z Bottom. Clicking the endpoint of
/// the axis the camera is already looking along flips to the opposite view.
pub fn target_quat(axis: GizmoAxis, current: Quat) -> Option<Quat> {
    let current = quat_normalize(current)?;
    let camera_dir = quat_rotate(current, [0.0, 0.0, 1.0]);
    let axis_vec = axis.vector();
    let dot =
        camera_dir[0] * axis_vec[0] + camera_dir[1] * axis_vec[1] + camera_dir[2] * axis_vec[2];
    let target = if dot > 1.0 - 1e-6 {
        axis.opposite()
    } else {
        axis
    };
    quat_look_from(target.vector())
}

/// Shortest-path quaternion spherical interpolation. `t` is clamped to `0..=1`.
/// At the endpoints the (shortest-path signed) normalized input is returned.
pub fn slerp_step(from: Quat, to: Quat, t: f64) -> Option<Quat> {
    if !t.is_finite() {
        return None;
    }
    let a = quat_normalize(from)?;
    let mut b = quat_normalize(to)?;
    let t = t.clamp(0.0, 1.0);
    let mut dot = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f64>();
    if dot < 0.0 {
        b = b.map(|v| -v);
        dot = -dot;
    }
    if dot > 0.9995 {
        return quat_normalize([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        ]);
    }
    let dot = dot.clamp(-1.0, 1.0);
    let theta = dot.acos();
    let sin = theta.sin();
    if sin.abs() <= EPS {
        return Some(a);
    }
    let w1 = ((1.0 - t) * theta).sin() / sin;
    let w2 = (t * theta).sin() / sin;
    quat_normalize([
        a[0] * w1 + b[0] * w2,
        a[1] * w1 + b[1] * w2,
        a[2] * w1 + b[2] * w2,
        a[3] * w1 + b[3] * w2,
    ])
}

/// Smoothstep easing for the host's transition clock (`t` in `0..=1`).
pub fn ease_transition(t: f64) -> f64 {
    if !t.is_finite() {
        return if t > 0.0 { 1.0 } else { 0.0 };
    }
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Eased 200 ms slerp step for an elapsed time; instant when animations are off.
pub fn transition_quat(
    from: Quat,
    to: Quat,
    elapsed_ms: f64,
    animations_enabled: bool,
) -> Option<Quat> {
    if !animations_enabled {
        return quat_normalize(to);
    }
    if !elapsed_ms.is_finite() {
        return None;
    }
    let linear = (elapsed_ms / GIZMO_TRANSITION_MS).clamp(0.0, 1.0);
    slerp_step(from, to, ease_transition(linear))
}

/// Orbit the camera orientation around its target for a left-button gizmo drag.
///
/// Only the orientation changes: target and zoom are not inputs to this
/// function and can never be altered by the gizmo. Horizontal drag applies the
/// application's turntable yaw around world +Z (inverted when the camera is
/// upside down); vertical drag pitches around the camera's local +X. Inputs are
/// validated, sensitivity is capped and each step's yaw/pitch is clamped so a
/// large delta cannot spin the camera more than a quarter turn at once.
pub fn orbit_drag(cam: Quat, dx: f64, dy: f64, sensitivity: f64) -> Option<Quat> {
    if !dx.is_finite() || !dy.is_finite() || !sensitivity.is_finite() || sensitivity < 0.0 {
        return None;
    }
    let q0 = quat_normalize(cam)?;
    if dx == 0.0 && dy == 0.0 {
        return Some(q0);
    }
    let sensitivity = sensitivity.min(GIZMO_MAX_ORBIT_SENSITIVITY);
    let up_world = quat_rotate(q0, [0.0, 1.0, 0.0]);
    let yaw_sign = if up_world[2] < 0.0 { 1.0 } else { -1.0 };
    let yaw =
        (yaw_sign * dx * sensitivity).clamp(-GIZMO_MAX_ORBIT_STEP_RAD, GIZMO_MAX_ORBIT_STEP_RAD);
    let pitch = (dy * sensitivity).clamp(-GIZMO_MAX_ORBIT_STEP_RAD, GIZMO_MAX_ORBIT_STEP_RAD);
    let q_yaw = quat_from_axis_angle([0.0, 0.0, 1.0], yaw);
    let q_pitch = quat_from_axis_angle([1.0, 0.0, 0.0], pitch);
    quat_normalize(quat_mul(quat_mul(q_yaw, q0), q_pitch))
}

/// Press-to-release classification: true when the pointer moved within the
/// ~4 px click slop, false when it became a drag. Invalid inputs return `None`.
pub fn release_is_click(press: [f64; 2], release: [f64; 2]) -> Option<bool> {
    if !finite(&press) || !finite(&release) {
        return None;
    }
    let dx = release[0] - press[0];
    let dy = release[1] - press[1];
    let distance2 = dx * dx + dy * dy;
    if !distance2.is_finite() {
        return None;
    }
    Some(distance2 <= GIZMO_CLICK_SLOP_PX * GIZMO_CLICK_SLOP_PX)
}

fn quad_tris(
    list: &mut DrawList,
    quad: [[f64; 2]; 4],
    color: [f64; 4],
) -> Result<(), DrawListError> {
    let xy: Vec<f32> = [quad[0], quad[1], quad[2], quad[0], quad[2], quad[3]]
        .iter()
        .flat_map(|p| [p[0] as f32, p[1] as f32])
        .collect();
    list.tris(&xy, color)
}

fn thick_line(p0: [f64; 2], p1: [f64; 2], width: f64) -> Option<[[f64; 2]; 4]> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len = (dx * dx + dy * dy).sqrt();
    if !len.is_finite() || len <= EPS || !width.is_finite() || width <= 0.0 {
        return None;
    }
    let (nx, ny) = (-dy / len * width * 0.5, dx / len * width * 0.5);
    Some([
        [p0[0] + nx, p0[1] + ny],
        [p1[0] + nx, p1[1] + ny],
        [p1[0] - nx, p1[1] - ny],
        [p0[0] - nx, p0[1] - ny],
    ])
}

fn disc_vertices(center: [f64; 2], radius: f64, segments: usize) -> Vec<f32> {
    let segments = segments.max(3);
    let mut xy = Vec::with_capacity(segments * 6);
    for i in 0..segments {
        let a0 = std::f64::consts::TAU * i as f64 / segments as f64;
        let a1 = std::f64::consts::TAU * (i + 1) as f64 / segments as f64;
        xy.extend_from_slice(&[
            center[0] as f32,
            center[1] as f32,
            (center[0] + radius * a0.cos()) as f32,
            (center[1] + radius * a0.sin()) as f32,
            (center[0] + radius * a1.cos()) as f32,
            (center[1] + radius * a1.sin()) as f32,
        ]);
    }
    xy
}

fn axis_color(axis: GizmoAxis, colors: AxisGizmoColors) -> [f64; 4] {
    match axis.axis_index() {
        0 => colors.axis_x,
        1 => colors.axis_y,
        _ => colors.axis_z,
    }
}

fn depth_dim(depth: f64) -> f64 {
    let t = (depth.clamp(-1.0, 1.0) + 1.0) * 0.5;
    0.65 + 0.35 * t
}

fn label_font_size(chars: usize, radius: f64, font_size: f64) -> f64 {
    let max_height = radius * 1.3;
    let max_width = radius * 1.5;
    let fit_width = max_width / (chars.max(1) as f64 * LABEL_ADVANCE);
    font_size.min(max_height).min(fit_width).max(0.0)
}

/// The whole gizmo as a versioned NWDL draw list ready for a native painter.
///
/// `box_` is `(x0, y0, size)` in region pixels and `region` the target pixel
/// size recorded in the list header. `hover` is the front-most endpoint under
/// the pointer; `pointer_inside` controls the translucent circular backdrop.
/// An empty valid list is returned while disabled or for invalid/non-positive
/// inputs; there is no host-side geometry, colour or label placement.
#[allow(clippy::too_many_arguments)]
pub fn draw_list(
    quat: Quat,
    box_: [f64; 3],
    region: [u32; 2],
    hover: Option<GizmoAxis>,
    pointer_inside: bool,
    colors: AxisGizmoColors,
    font_id: u32,
    font_size: f64,
    enabled: bool,
) -> Result<Vec<u8>, DrawListError> {
    let mut list = DrawList::new(region[0].max(1), region[1].max(1), 0)?;
    if !enabled
        || !finite(&quat)
        || !finite(&box_)
        || !font_size.is_finite()
        || font_size <= 0.0
        || box_[2] <= 0.0
    {
        return list.finish();
    }
    let rect = Rect::square(box_[0], box_[1], box_[2]);
    let opts = AxisGizmoOptions { enabled: true };
    let Some(endpoints) = layout(quat, rect, &opts) else {
        return list.finish();
    };
    let Some(unit) = rect.unit() else {
        return list.finish();
    };
    let center = rect.center();

    if pointer_inside {
        let backdrop = disc_vertices(center, GIZMO_BACKDROP_RADIUS * unit, GIZMO_DISC_SEGMENTS);
        list.tris(&backdrop, colors.backdrop)?;
    }

    // Spokes to positive endpoints only, back to front by depth.
    for endpoint in endpoints.iter().filter(|e| e.axis.is_positive()) {
        let mut color = axis_color(endpoint.axis, colors);
        color[3] = (color[3] * depth_dim(endpoint.depth)).clamp(0.0, 1.0);
        if let Some(line) = thick_line(center, endpoint.center, GIZMO_LINE_WIDTH * unit) {
            quad_tris(&mut list, line, color)?;
        }
    }

    // Discs and labels back to front: nearer endpoints cover farther ones.
    for endpoint in &endpoints {
        let hovered = hover == Some(endpoint.axis);
        let dim = depth_dim(endpoint.depth);
        if hovered {
            let mut highlight = colors.hover;
            highlight[3] = (highlight[3] * dim).clamp(0.0, 1.0);
            let ring = disc_vertices(
                endpoint.center,
                endpoint.radius + GIZMO_HOVER_RING * unit,
                GIZMO_DISC_SEGMENTS,
            );
            list.tris(&ring, highlight)?;
        }
        let mut color = axis_color(endpoint.axis, colors);
        let mut alpha = color[3] * dim;
        if !endpoint.axis.is_positive() {
            alpha *= 0.55;
        }
        if hovered {
            alpha = alpha.max(0.95 * color[3]);
        }
        color[3] = alpha.clamp(0.0, 1.0);
        let disc = disc_vertices(endpoint.center, endpoint.radius, GIZMO_DISC_SEGMENTS);
        list.tris(&disc, color)?;

        if endpoint.axis.is_positive() || hovered {
            let label = endpoint.axis.label();
            let size = label_font_size(label.len(), endpoint.radius, font_size);
            if size > 0.0 {
                let width = label.len() as f64 * size * LABEL_ADVANCE;
                let x = endpoint.center[0] - width * 0.5;
                let y = endpoint.center[1] - size * 0.5;
                let mut text_color = colors.text;
                text_color[3] = (text_color[3] * dim.max(0.8)).clamp(0.0, 1.0);
                list.text_raw(x, y, size, font_id, text_color, label.as_bytes())?;
            }
        }
    }
    list.finish()
}
