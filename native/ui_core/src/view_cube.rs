//! View-cube navigation widget: projection, 3x3 cell hit testing, view snapping,
//! and the panel's complete draw list (#1097).
//!
//! The cube is the scene's orientation seen from the camera: the six world-space
//! faces are projected with the viewport's `view_rotation` quaternion, the faces
//! turned toward the camera are marked visible, and a point inside one maps to a
//! 3x3 cell. A cell picks a camera direction (face centre, edge or corner) and
//! this module returns the quaternion that snaps the viewport to it.
//!
//! Rust owns all of that **and the drawing**: [`draw_list`] turns a projection
//! into a versioned [`crate::draw_list::DrawList`] carrying the face fills, the
//! 3x3 grid, the hover cell and the centred face labels. A host only paints the
//! returned bytes (native wgpu painter or a thin GPU adapter) and calls its
//! axis-view operator for a face-centre click. The panel is off by default:
//! [`enabled`] is false until View options turns it on. No host-side fallback
//! geometry, colours or label placement exists.

use crate::draw_list::{DrawList, DrawListError};
use crate::theme::{self, ThemeId};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub const FACE_COUNT: usize = 6;

/// No viewport face was hit (the widget's "nothing" value).
pub const NO_FACE: u32 = u32::MAX;

/// `axis` for a cell that is not a face centre (no native view-axis operator).
pub const AXIS_NONE: u32 = 0;

pub const FACE_RIGHT: u32 = 0; // +X
pub const FACE_LEFT: u32 = 1; // -X
pub const FACE_BACK: u32 = 2; // +Y
pub const FACE_FRONT: u32 = 3; // -Y
pub const FACE_TOP: u32 = 4; // +Z
pub const FACE_BOTTOM: u32 = 5; // -Z

const EPS: f64 = 1e-9;
/// Half the diagonal of the unit cube (half extent 1): the projection scale keeps
/// every corner inside the widget box at every orientation.
const CUBE_RADIUS: f64 = 1.732_050_807_568_877_2;

const NORMALS: [[f64; 3]; FACE_COUNT] = [
    [1.0, 0.0, 0.0],
    [-1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, -1.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 0.0, -1.0],
];

/// In-plane axes `(a, b)` of each face; the projected polygon runs
/// `(-a,-b), (+a,-b), (+a,+b), (-a,+b)`.
const TANGENTS: [([f64; 3], [f64; 3]); FACE_COUNT] = [
    ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
    ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
    ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
];

// Panel metrics. These lived in the host's `views.py`; they belong with the
// geometry they size, so a native wgpu host and any thin adapter paint the same
// cube without re-deriving placement or colours. `scale` is the host's logical
// pixel factor, applied before these reach the projection.
pub const VIEW_CUBE_SIZE: f64 = 58.0;
pub const VIEW_CUBE_MARGIN: f64 = 6.0;
pub const VIEW_CUBE_GAP: f64 = 6.0;
pub const VIEW_CUBE_FONT: f64 = 9.0;
pub const VIEW_CUBE_MIN_FONT: f64 = 5.0;
pub const VIEW_CUBE_LINE_WIDTH: f64 = 1.0;
/// A face shrinks its label when it would occupy more than this share of the
/// face's shorter projected edge.
pub const VIEW_CUBE_LABEL_FILL: f64 = 0.86;
/// Conservative uppercase advance for the six fixed labels, in ems. The painter
/// measures the actual glyphs; this only decides whether to shrink before paint.
const LABEL_ADVANCE: f64 = 0.62;

pub const FACE_NAMES: [&str; FACE_COUNT] = ["RIGHT", "LEFT", "BACK", "FRONT", "TOP", "BOTTOM"];

/// The panel's theme-backed colours, as plain sRGB byte ratios (the same space
/// the immediate-mode `gpu` shader and the native wgpu painter use).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCubeColors {
    pub face_fill: [f64; 4],
    pub edge: [f64; 4],
    pub text: [f64; 4],
    pub hover: [f64; 4],
}

fn token_rgba(theme: ThemeId, token: &str, alpha: f64) -> [f64; 4] {
    let [r, g, b] = theme::token_rgb(theme, token).unwrap_or([0, 0, 0]);
    theme::rgb01(r as f64, g as f64, b as f64, alpha)
}

impl ViewCubeColors {
    pub fn for_theme(theme: ThemeId) -> Self {
        Self {
            face_fill: token_rgba(theme, "TITLE_CHIP_BG", 0.72),
            edge: token_rgba(theme, "CHIP_TEXT", 0.35),
            text: token_rgba(theme, "CHIP_TEXT", 1.0),
            hover: token_rgba(theme, "ACCENT", 0.85),
        }
    }
}

impl Default for ViewCubeColors {
    fn default() -> Self {
        Self::for_theme(ThemeId::Light)
    }
}

/// View-options state for the cube. Off by default; the native View options
/// panel flips it through the C ABI, and both drawing and hit testing refuse
/// while it is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewCubeOptions {
    pub enabled: bool,
}

static ENABLED: OnceLock<AtomicBool> = OnceLock::new();

fn flag() -> &'static AtomicBool {
    ENABLED.get_or_init(|| AtomicBool::new(false))
}

/// Whether the view cube is currently enabled (false until View options turns it on).
pub fn enabled() -> bool {
    flag().load(Ordering::Relaxed)
}

/// Turn the cube on or off; returns the previous value.
pub fn set_enabled(enabled: bool) -> bool {
    flag().swap(enabled, Ordering::Relaxed)
}

/// The cube's square box in region pixels, just below the corner button.
///
/// `region_w` is the WINDOW region width, `corner_rect` the maximize/restore
/// button box `(x0, y0, x1, y1)` from the host's chrome snapshot, and `scale`
/// the logical-pixel factor. `None` when the cube cannot fit.
pub fn box_for_region(region_w: f64, corner_rect: [f64; 4], scale: f64) -> Option<[f64; 3]> {
    if !finite(&[region_w, scale]) || !finite(&corner_rect) || scale <= 0.0 {
        return None;
    }
    let size = VIEW_CUBE_SIZE * scale;
    let x1 = region_w - VIEW_CUBE_MARGIN * scale;
    let y1 = corner_rect[1] - VIEW_CUBE_GAP * scale;
    let (x0, y0) = (x1 - size, y1 - size);
    if x0 < 0.0 || y0 < 0.0 {
        return None;
    }
    Some([x0, y0, size])
}

/// A hovered 3x3 cell (`NO_FACE` when none), carried to the draw list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewCubeCell {
    pub face: u32,
    pub u: u32,
    pub v: u32,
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
    if !len.is_finite() || len <= 1e-9 {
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

fn bilinear(quad: [[f64; 2]; 4], u: f64, v: f64) -> [f64; 2] {
    let top = [
        quad[0][0] + u * (quad[1][0] - quad[0][0]),
        quad[0][1] + u * (quad[1][1] - quad[0][1]),
    ];
    let bottom = [
        quad[3][0] + u * (quad[2][0] - quad[3][0]),
        quad[3][1] + u * (quad[2][1] - quad[3][1]),
    ];
    [
        top[0] + v * (bottom[0] - top[0]),
        top[1] + v * (bottom[1] - top[1]),
    ]
}

fn cell_quad(quad: [[f64; 2]; 4], u: u32, v: u32) -> [[f64; 2]; 4] {
    let (fu, fv) = (u as f64 / 3.0, v as f64 / 3.0);
    [
        bilinear(quad, fu, fv),
        bilinear(quad, fu + 1.0 / 3.0, fv),
        bilinear(quad, fu + 1.0 / 3.0, fv + 1.0 / 3.0),
        bilinear(quad, fu, fv + 1.0 / 3.0),
    ]
}

fn label_position(quad: [[f64; 2]; 4], label: &str, size: f64) -> Option<[f64; 3]> {
    let centre = [
        quad.iter().map(|p| p[0]).sum::<f64>() / 4.0,
        quad.iter().map(|p| p[1]).sum::<f64>() / 4.0,
    ];
    let span = (quad[0][0] - quad[1][0])
        .hypot(quad[0][1] - quad[1][1])
        .min((quad[1][0] - quad[2][0]).hypot(quad[1][1] - quad[2][1]));
    if !span.is_finite() || span <= 0.0 {
        return None;
    }
    let mut size = size;
    let mut width = label.len() as f64 * size * LABEL_ADVANCE;
    if width > span * VIEW_CUBE_LABEL_FILL && width > 0.0 {
        size *= span * VIEW_CUBE_LABEL_FILL / width;
        if size < VIEW_CUBE_MIN_FONT {
            return None;
        }
        width = label.len() as f64 * size * LABEL_ADVANCE;
    }
    // BLF's height is close to the requested size; centre the pen on the face.
    Some([centre[0] - width * 0.5, centre[1] - size * 0.5, size])
}

/// The whole panel as a versioned draw list, ready for a native wgpu painter or
/// a thin GPU adapter to paint without any host-side geometry or colours.
///
/// `box_` is `(x0, y0, size)` in region pixels and `region` the pixel size of
/// the target (the draw list's header). `hover` is the highlighted cell, if any.
/// An empty (valid) list is returned when the cube is off, the box is invalid or
/// no face is visible — there is no partial list to paint.
#[allow(clippy::too_many_arguments)]
pub fn draw_list(
    quat: [f64; 4],
    box_: [f64; 3],
    region: [u32; 2],
    hover: Option<ViewCubeCell>,
    colors: ViewCubeColors,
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
    let Some(cube) = layout(quat, [box_[0], box_[1]], box_[2]) else {
        return list.finish();
    };
    let mut visible: Vec<&CubeFace> = cube.faces.iter().filter(|f| f.visible).collect();
    visible.sort_by(|a, b| a.depth.total_cmp(&b.depth));

    let mut highlight = None;
    for face in &visible {
        let quad = face.polygon;
        quad_tris(&mut list, quad, colors.face_fill)?;
        // Outline, then the two internal 3x3 dividers, as thick quads.
        for i in 0..4 {
            if let Some(line) = thick_line(quad[i], quad[(i + 1) % 4], VIEW_CUBE_LINE_WIDTH) {
                quad_tris(&mut list, line, colors.edge)?;
            }
        }
        for k in [1.0 / 3.0, 2.0 / 3.0] {
            for (a, b) in [
                (bilinear(quad, k, 0.0), bilinear(quad, k, 1.0)),
                (bilinear(quad, 0.0, k), bilinear(quad, 1.0, k)),
            ] {
                if let Some(line) = thick_line(a, b, VIEW_CUBE_LINE_WIDTH) {
                    quad_tris(&mut list, line, colors.edge)?;
                }
            }
        }
        if let Some(cell) = hover {
            if cell.face == face.face && cell.u < 3 && cell.v < 3 {
                highlight = Some(cell_quad(quad, cell.u, cell.v));
            }
        }
    }
    if let Some(quad) = highlight {
        quad_tris(&mut list, quad, colors.hover)?;
    }
    // Labels last, over the fills and the grid.
    for face in &visible {
        let label = FACE_NAMES.get(face.face as usize).copied().unwrap_or("");
        if let Some([x, y, size]) = label_position(face.polygon, label, font_size) {
            list.text_raw(x, y, size, font_id, colors.text, label.as_bytes())?;
        }
    }
    list.finish()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubeFace {
    pub face: u32,
    pub visible: bool,
    /// Four region-pixel corners, in tangent order (see [`TANGENTS`]).
    pub polygon: [[f64; 2]; 4],
    /// Mean view-space depth: larger is nearer the camera.
    pub depth: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCubeLayout {
    pub faces: [CubeFace; FACE_COUNT],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCubeHit {
    pub face: u32,
    pub cell_u: u32,
    pub cell_v: u32,
    /// `face + 1` for a face-centre cell, else [`AXIS_NONE`].
    pub axis: u32,
    /// Unit view quaternion `(w, x, y, z)` snapping the viewport to this cell.
    pub quat: [f64; 4],
    /// The hovered 3x3 cell, for highlight drawing.
    pub polygon: [[f64; 2]; 4],
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn quat_normalize(q: [f64; 4]) -> Option<[f64; 4]> {
    let n2 = q.iter().map(|v| v * v).sum::<f64>();
    if !n2.is_finite() || n2 <= 1e-24 {
        return None;
    }
    let inv = 1.0 / n2.sqrt();
    Some([q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv])
}

fn quat_conj(q: [f64; 4]) -> [f64; 4] {
    [q[0], -q[1], -q[2], -q[3]]
}

fn quat_mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn quat_rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let r = quat_mul(quat_mul(q, [0.0, v[0], v[1], v[2]]), quat_conj(q));
    [r[1], r[2], r[3]]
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

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

/// Rotation mapping view axes to `(right, up, back)` world columns.
pub fn quat_from_columns(right: [f64; 3], up: [f64; 3], back: [f64; 3]) -> Option<[f64; 4]> {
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

/// Unit view quaternion for a camera sitting along `direction` and looking at the origin.
///
/// Matches Blender's own axis views: `+Z` is Top `(1,0,0,0)`, `-Y` is Front
/// `(0.7071,0.7071,0,0)` and `+X` is Right `(0.5,0.5,0.5,0.5)`.
pub fn quat_look_from(direction: [f64; 3]) -> Option<[f64; 4]> {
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

/// Project the unit cube for `quat` into a square `size` box whose lower-left corner
/// is `box_origin` (region pixels).
///
/// Returns `None` for a non-finite quaternion/box or a non-positive size.
pub fn layout(quat: [f64; 4], box_origin: [f64; 2], size: f64) -> Option<ViewCubeLayout> {
    if !finite(&quat) || !finite(&box_origin) || !size.is_finite() || size <= 0.0 {
        return None;
    }
    let q = quat_normalize(quat)?;
    let q_inv = quat_conj(q);
    let center = [box_origin[0] + size * 0.5, box_origin[1] + size * 0.5];
    let scale = (size * 0.5) / CUBE_RADIUS;
    let mut faces = [CubeFace {
        face: 0,
        visible: false,
        polygon: [[0.0; 2]; 4],
        depth: 0.0,
    }; FACE_COUNT];
    for (index, (&normal, &(a, b))) in NORMALS.iter().zip(TANGENTS.iter()).enumerate() {
        let corners = [
            [
                normal[0] - a[0] - b[0],
                normal[1] - a[1] - b[1],
                normal[2] - a[2] - b[2],
            ],
            [
                normal[0] + a[0] - b[0],
                normal[1] + a[1] - b[1],
                normal[2] + a[2] - b[2],
            ],
            [
                normal[0] + a[0] + b[0],
                normal[1] + a[1] + b[1],
                normal[2] + a[2] + b[2],
            ],
            [
                normal[0] - a[0] + b[0],
                normal[1] - a[1] + b[1],
                normal[2] - a[2] + b[2],
            ],
        ];
        let normal_view = quat_rotate(q_inv, normal);
        let mut polygon = [[0.0; 2]; 4];
        let mut depth = 0.0;
        for (corner, slot) in corners.iter().zip(polygon.iter_mut()) {
            let v = quat_rotate(q_inv, *corner);
            *slot = [center[0] + v[0] * scale, center[1] + v[1] * scale];
            depth += v[2];
        }
        faces[index] = CubeFace {
            face: index as u32,
            visible: normal_view[2] > EPS,
            polygon,
            depth: depth / 4.0,
        };
    }
    Some(ViewCubeLayout { faces })
}

/// Hit test region pixel `point` against the cube and resolve the picked view.
///
/// Returns `None` when the point misses every visible face; a centre cell also
/// fills [`ViewCubeHit::axis`] so the host can run its native axis-view operator.
pub fn hit(
    quat: [f64; 4],
    box_origin: [f64; 2],
    size: f64,
    point: [f64; 2],
) -> Option<ViewCubeHit> {
    if !finite(&point) {
        return None;
    }
    let cube = layout(quat, box_origin, size)?;
    let mut best: Option<(f64, usize, f64, f64)> = None;
    for (index, face) in cube.faces.iter().enumerate() {
        if !face.visible {
            continue;
        }
        let p0 = face.polygon[0];
        let e1 = sub2(face.polygon[1], p0);
        let e2 = sub2(face.polygon[3], p0);
        let det = cross2(e1, e2);
        if det.abs() <= EPS {
            continue;
        }
        let d = sub2(point, p0);
        let u = cross2(d, e2) / det;
        let v = cross2(e1, d) / det;
        if (-EPS..=1.0 + EPS).contains(&u)
            && (-EPS..=1.0 + EPS).contains(&v)
            && best.is_none_or(|b| face.depth > b.0)
        {
            best = Some((face.depth, index, u, v));
        }
    }
    let (_, index, u, v) = best?;
    let face = cube.faces[index];
    let cell_u = ((u.clamp(0.0, 1.0) * 3.0).floor() as u32).min(2);
    let cell_v = ((v.clamp(0.0, 1.0) * 3.0).floor() as u32).min(2);
    let normal = NORMALS[index];
    let (a, b) = TANGENTS[index];
    let p0 = face.polygon[0];
    let e1 = sub2(face.polygon[1], p0);
    let e2 = sub2(face.polygon[3], p0);
    let du = cell_u as i64 - 1;
    let dv = cell_v as i64 - 1;
    let mut offset = [0.0; 3];
    let axis;
    if du == 0 && dv == 0 {
        axis = index as u32 + 1;
    } else {
        axis = AXIS_NONE;
        // Pick the neighbour combination whose PROJECTION points the same way as
        // the cell does on screen, so the face that looks adjacent is the one
        // the new view includes. Falls back gracefully when one axis is nearly
        // edge-on and its projection is degenerate.
        let target = [
            du as f64 * e1[0] + dv as f64 * e2[0],
            du as f64 * e1[1] + dv as f64 * e2[1],
        ];
        let target_len = (target[0] * target[0] + target[1] * target[1]).sqrt();
        let mut best_score = f64::NEG_INFINITY;
        for i in -1..=1i64 {
            for j in -1..=1i64 {
                if i == 0 && j == 0 {
                    continue;
                }
                let projected = [
                    i as f64 * e1[0] + j as f64 * e2[0],
                    i as f64 * e1[1] + j as f64 * e2[1],
                ];
                let len = (projected[0] * projected[0] + projected[1] * projected[1]).sqrt();
                if len <= EPS || target_len <= EPS {
                    continue;
                }
                let score =
                    (projected[0] * target[0] + projected[1] * target[1]) / (len * target_len);
                if score > best_score {
                    best_score = score;
                    offset = [
                        i as f64 * a[0] + j as f64 * b[0],
                        i as f64 * a[1] + j as f64 * b[1],
                        i as f64 * a[2] + j as f64 * b[2],
                    ];
                }
            }
        }
    }
    let direction = normalize([
        normal[0] + offset[0],
        normal[1] + offset[1],
        normal[2] + offset[2],
    ])?;
    let cell_quat = quat_look_from(direction)?;
    let param = |cu: u32, cv: u32| {
        let u = cu as f64 / 3.0;
        let v = cv as f64 / 3.0;
        [p0[0] + u * e1[0] + v * e2[0], p0[1] + u * e1[1] + v * e2[1]]
    };
    Some(ViewCubeHit {
        face: index as u32,
        cell_u,
        cell_v,
        axis,
        quat: cell_quat,
        polygon: [
            param(cell_u, cell_v),
            param(cell_u + 1, cell_v),
            param(cell_u + 1, cell_v + 1),
            param(cell_u, cell_v + 1),
        ],
    })
}
