// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping planes and lights as the host shows them.
//!
//! Both are document objects (host_document `special`), drawn as wire widgets: they pick,
//! snap and move like any other object, and a move goes through the document's exact
//! transform. They are never manufacturable geometry.
//!
//! * A clipping plane clips the viewports it names on the GPU (the renderer discards every
//!   fragment on its clipped side, [`crate::render::MAX_CLIPS`] per view). MEASURED
//!   openNURBS ON_ClippingPlaneInfo: a point is visible where the plane equation is <= 0, so
//!   the side the normal points to is hidden. The widget is its rectangle and an arrow
//!   toward the visible side (the reference's direction indicator points to the visible
//!   side).
//! * A light that is on lights the Rendered display when the document has any (else the
//!   headlight does). OURS: the widgets' shapes and sizes (a point light's star, a spot
//!   light's cone to its target, a directional light's arrow, a rectangular light's
//!   rectangle with its direction).
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_host_document::display::{self as d, ClippingPlane, Light};

/// An enabled clipping plane: `equation` `(n, d)` with `n . p + d > 0` on the clipped side,
/// and the viewport ids it clips.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub id: [u8; 16],
    pub equation: [f64; 4],
    pub viewports: Vec<[u8; 16]>,
}

/// A light that is on, as Rendered uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLight {
    /// openNURBS ON::light_style.
    pub style: u32,
    pub location: [f64; 3],
    /// Unit direction (directional and spot lights).
    pub direction: [f64; 3],
    /// A spot light's cone half angle (radians); 0 otherwise.
    pub spot_angle: f64,
    /// Linear RGB times intensity.
    pub color: [f32; 3],
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = norm(a);
    if l > 0.0 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 0.0, -1.0]
    }
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
/// Two unit vectors perpendicular to unit `n` (and to each other).
fn frame(n: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let a = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let x = unit(cross(n, a));
    (x, cross(n, x))
}

/// A circle of radius `r` about `c` in the plane of `x`, `y`, as a closed polyline.
fn circle(c: [f64; 3], x: [f64; 3], y: [f64; 3], r: f64) -> Vec<[f64; 3]> {
    (0..=32)
        .map(|k| {
            let t = k as f64 / 32.0 * std::f64::consts::TAU;
            add(c, add(scale(x, r * t.cos()), scale(y, r * t.sin())))
        })
        .collect()
}

/// An arrow from `a` to `b` with a head of size `h`.
fn arrow(a: [f64; 3], b: [f64; 3], h: f64) -> Vec<Vec<[f64; 3]>> {
    let dir = unit([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
    let (x, y) = frame(dir);
    let back = add(b, scale(dir, -h));
    let mut out = vec![vec![a, b]];
    for s in [x, y, scale(x, -1.0), scale(y, -1.0)] {
        out.push(vec![b, add(back, scale(s, 0.4 * h))]);
    }
    out
}

fn widget(lines: Vec<Vec<[f64; 3]>>) -> Geometry {
    Geometry::Annotation {
        lines,
        text: None,
        strokes: Vec::new(),
        mask: None,
    }
}

/// A clipping plane's widget: its rectangle, its diagonals' centre cross and an arrow from
/// the centre toward the visible side.
pub fn clipping_plane_widget(c: &ClippingPlane) -> Geometry {
    let k = c.corners();
    let mut lines = vec![vec![k[0], k[1], k[2], k[3], k[0]]];
    let centre = scale(add(add(k[0], k[1]), add(k[2], k[3])), 0.25);
    let size = norm([k[2][0] - k[0][0], k[2][1] - k[0][1], k[2][2] - k[0][2]]);
    let n = unit(c.plane[3]);
    // The visible side is opposite the normal.
    let tip = add(centre, scale(n, -0.2 * size));
    lines.extend(arrow(centre, tip, 0.06 * size));
    widget(lines)
}

/// A light's widget (see the module notes).
pub fn light_widget(l: &Light) -> Geometry {
    let p = l.location;
    let dir = l.direction;
    let len = norm(dir);
    let mut lines = Vec::new();
    match l.style {
        d::LIGHT_SPOT | 6 => {
            let n = unit(dir);
            let (x, y) = frame(n);
            let base = add(p, dir);
            let r = len * l.spot_angle.clamp(0.0, 1.5).tan();
            let ring = circle(base, x, y, r);
            for q in [0, 8, 16, 24] {
                lines.push(vec![p, ring[q]]);
            }
            lines.push(ring);
            lines.push(vec![p, base]);
        }
        d::LIGHT_DIRECTIONAL | 4 => {
            let size = if len > 0.0 { len } else { 1.0 };
            let end = add(p, scale(unit(dir), size));
            lines.extend(arrow(p, end, 0.15 * size));
            let (x, y) = frame(unit(dir));
            lines.push(circle(p, x, y, 0.15 * size));
        }
        d::LIGHT_RECTANGULAR | d::LIGHT_LINEAR => {
            let (a, b) = (l.length, l.width);
            let k = [p, add(p, a), add(add(p, a), b), add(p, b)];
            lines.push(vec![k[0], k[1], k[2], k[3], k[0]]);
            let centre = add(p, scale(add(a, b), 0.5));
            let size = norm(a).max(norm(b)).max(1e-9);
            lines.extend(arrow(
                centre,
                add(centre, scale(unit(dir), 0.5 * size)),
                0.1 * size,
            ));
        }
        _ => {
            // A point light: three axis rays either way and three rings.
            let r = 0.5;
            for a in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
                lines.push(vec![add(p, scale(a, -r)), add(p, scale(a, r))]);
            }
            lines.push(circle(p, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.5 * r));
            lines.push(circle(p, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.5 * r));
            lines.push(circle(p, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 0.5 * r));
        }
    }
    widget(lines)
}

/// sRGB byte -> linear.
fn linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The shown clipping planes and lights of `doc` into `shown` (enabled planes and lights
/// that are on), and the opened file's viewport ids.
pub fn collect(doc: &hd::Document, shown: &mut crate::document::Document) {
    shown.clips.clear();
    shown.lights.clear();
    for o in &shown.objects {
        let id = hd::Id(o.id);
        if let Some(c) = doc.clipping_plane(id) {
            if c.enabled {
                // Custom depth adds the far side of the visible slab as a second plane.
                for equation in c.equations() {
                    shown.clips.push(Clip {
                        id: o.id,
                        equation,
                        viewports: c.viewports.iter().map(|v| v.0).collect(),
                    });
                }
            }
        } else if let Some(l) = doc.light(id) {
            if l.on && l.style != 10 {
                let i = l.intensity.max(0.0) as f32;
                shown.lights.push(SceneLight {
                    style: l.style,
                    location: match l.style {
                        d::LIGHT_RECTANGULAR | d::LIGHT_LINEAR => {
                            add(l.location, scale(add(l.length, l.width), 0.5))
                        }
                        _ => l.location,
                    },
                    direction: unit(l.direction),
                    spot_angle: if matches!(l.style, d::LIGHT_SPOT | 6) {
                        l.spot_angle
                    } else {
                        0.0
                    },
                    color: [
                        linear(l.color[0]) * i,
                        linear(l.color[1]) * i,
                        linear(l.color[2]) * i,
                    ],
                });
            }
        }
    }
    shown.view_ids = doc.viewport_views().iter().map(|v| v.id.0).collect();
}

/// The id the host gives pane `k` in a saved file's viewport table.
pub fn view_id(k: usize) -> [u8; 16] {
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&(k as u64 + 1).to_le_bytes());
    id[8..].copy_from_slice(b"nwview\x40\x80");
    id
}

/// The plane equations clipping pane `k` (its host id, or the opened file's id for it).
pub fn view_clips(doc: &crate::document::Document, k: usize) -> Vec<[f64; 4]> {
    let mine = view_id(k);
    let file = doc.view_ids.get(k).copied();
    doc.clips
        .iter()
        .filter(|c| c.viewports.iter().any(|v| *v == mine || Some(*v) == file))
        .map(|c| c.equation)
        .collect()
}
