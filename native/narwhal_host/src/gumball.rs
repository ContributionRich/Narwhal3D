// SPDX-License-Identifier: GPL-3.0-or-later
//! The Gumball in the native host: `host_gumball` builds, picks and drags the widget
//! and ends in a matrix; the host draws it, previews the drag and applies the matrix
//! EXACTLY to the selection as one Undo record (`App`).

use crate::camera::Camera;
use crate::snap;
use narwhal_host_gumball as hg;

pub type P3 = [f64; 3];

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// The widget in one view.
#[derive(Clone, Debug)]
pub struct Widget {
    pub handles: Vec<hg::Handle>,
    pub frame: hg::Frame,
    /// Widget radius in world units.
    pub size: f64,
}

/// World units per pixel at `p` (the gap between the rays one pixel apart, taken at
/// `p`'s depth; right for parallel and perspective views).
pub fn world_per_pixel(cam: &Camera, p: P3) -> Option<f64> {
    let (sx, sy) = snap::project(cam, p)?;
    let at = |x: f64| {
        let (o, d) = cam.ray(x, sy);
        add(o, mul(d, dot(sub(p, o), d) / dot(d, d)))
    };
    let g = sub(at(sx + 1.0), at(sx));
    let w = dot(g, g).sqrt();
    (w.is_finite() && w > 0.0).then_some(w)
}

/// The Gumball at `origin`, aligned to the view's construction plane (MEASURED
/// default alignment CPlane), `DEFAULT_SIZE_PX` (80 px) on screen.
pub fn widget(cam: &Camera, origin: P3) -> Option<Widget> {
    let [_, x, y, n] = cam.cplane;
    widget_with(cam, origin, [x, y, n])
}

/// The Gumball at `origin` with the given axes (the menu's alignment or a turn).
pub fn widget_with(cam: &Camera, origin: P3, axes: [P3; 3]) -> Option<Widget> {
    let size = hg::DEFAULT_SIZE_PX * world_per_pixel(cam, origin)?;
    Some(Widget {
        handles: hg::handles(origin, axes, size, Some(cam.forward()), false),
        frame: hg::Frame { origin, axes },
        size,
    })
}

/// The handle under the mouse (index into `handles`).
/// MEASURED narwhal3d/gumball.py HIGHLIGHT_COLOR: the handle under the cursor or
/// being dragged.
pub const HIGHLIGHT_COLOR: [f64; 4] = [1.0, 0.85, 0.1, 1.0];

pub fn pick(cam: &Camera, w: &Widget, mouse: [f64; 2]) -> Option<usize> {
    let project = |p: P3| snap::project(cam, p).map(|(x, y)| [x, y]);
    hg::pick(&w.handles, &project, mouse, hg::DEFAULT_SIZE_PX)
}

/// Where the mouse ray meets the plane through `origin` with `normal`.
pub fn plane_hit(cam: &Camera, mouse: [f64; 2], origin: P3, normal: P3) -> Option<P3> {
    let (o, d) = cam.ray(mouse[0], mouse[1]);
    let den = dot(d, normal);
    if den.abs() < 1e-12 {
        return None;
    }
    let t = dot(sub(origin, o), normal) / den;
    Some(add(o, mul(d, t)))
}

/// The plane a drag needs for its pointer: the rotation plane (normal = the handle's
/// axis), the Move-2D / Scale-2D plane, or the CPlane for the origin handle.
pub fn drag_plane(w: &Widget, kind: u32, axis: usize, cplane_normal: P3) -> P3 {
    if kind == hg::KIND_ORIGIN {
        cplane_normal
    } else {
        w.frame.axes[axis.min(2)]
    }
}

/// Begins a drag on handle `i` (None: refused, with the app's message when it has one).
pub fn begin(
    cam: &Camera,
    w: &Widget,
    i: usize,
    mouse: [f64; 2],
    shift: bool,
    ctrl: bool,
) -> Result<(hg::Drag, usize), String> {
    let h = &w.handles[i];
    let axis = if (0..3).contains(&h.axis) {
        h.axis as usize
    } else {
        2
    };
    let o = w.frame.origin;
    let mut dir = w.frame.axes[axis];
    if h.kind == hg::KIND_SCALE {
        dir = mul(dir, narwhal_ui_core::ui_gumball_widget::SCALE_HANDLE_SIGN);
    }
    let a = snap::project(cam, o).ok_or("the Gumball is behind the eye")?;
    let b = snap::project(cam, add(o, mul(dir, w.size))).ok_or("the Gumball is behind the eye")?;
    let plane = drag_plane(w, h.kind, axis, cam.cplane[3]);
    let start = plane_hit(cam, mouse, o, plane);
    hg::Drag::begin(
        h.kind,
        h.axis,
        shift,
        ctrl,
        w.frame,
        [[a.0, a.1], [b.0, b.1]],
        w.size,
        hg::PROPORTIONS.scale_at * w.size,
        mouse,
        start,
    )
    .map(|d| (d, axis))
    .map_err(|e| {
        hg::drag_mode(h.kind, shift, ctrl)
            .and_then(|(m, _)| hg::not_implemented_message(m, h.kind))
            .map_or_else(|| format!("Gumball: {e:?}"), str::to_string)
    })
}

/// Screen polylines and filled quads of the widget (y down), with their colours.
pub type Strokes = Vec<([f64; 4], Vec<Vec<[f64; 2]>>, Vec<[[f64; 2]; 4]>)>;

pub fn strokes(cam: &Camera, w: &Widget) -> Strokes {
    let pr = |p: &P3| snap::project(cam, *p).map(|(x, y)| [x, y]);
    w.handles
        .iter()
        .map(|h| {
            let lines = h
                .polylines
                .iter()
                .map(|l| l.iter().filter_map(pr).collect())
                .collect();
            let solids = h
                .solids
                .iter()
                .filter_map(|q| Some([pr(&q[0])?, pr(&q[1])?, pr(&q[2])?, pr(&q[3])?]))
                .collect();
            (h.color, lines, solids)
        })
        .collect()
}
