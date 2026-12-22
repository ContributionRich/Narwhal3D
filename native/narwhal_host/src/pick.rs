// SPDX-License-Identifier: GPL-3.0-or-later
//! Click picking in object mode, display data only.
//!
//! As the app (`ui.pick_curve_object`, `CURVE_PICK_PX`): a curve or edge within 6 px of
//! the click wins over a surface; otherwise the front-most shaded face under the cursor.
//! The wire search is selection_core's `narwhal_nearest_projected_polylines_f64` (the
//! same coarse search the app uses); a wire hidden behind a nearer face is culled. Faces
//! are a ray cast against the display triangles (the app asks Blender's BVH of the drawn
//! faces for the same answer).

use crate::camera::Camera;
use crate::pick_index::{Window, CHUNK, GROUP};
use crate::tess::{Shaded, Wires, P3};
use narwhal_selection_core::narwhal_nearest_projected_polylines_f64;

/// `ui.CURVE_PICK_PX` (MEASURED at c240c9b0).
pub const CURVE_PICK_PX: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub object: u32,
    pub by_wire: bool,
}

pub(crate) fn ray_triangle(o: P3, d: P3, a: P3, b: P3, c: P3) -> Option<f64> {
    let s = |p: P3, q: P3| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let x = |p: P3, q: P3| {
        [
            p[1] * q[2] - p[2] * q[1],
            p[2] * q[0] - p[0] * q[2],
            p[0] * q[1] - p[1] * q[0],
        ]
    };
    let dt = |p: P3, q: P3| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let (e1, e2) = (s(b, a), s(c, a));
    let p = x(d, e2);
    let det = dt(e1, p);
    if det.abs() < 1e-300 {
        return None;
    }
    let tv = s(o, a);
    let u = dt(tv, p) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = x(tv, e1);
    let v = dt(d, q) / det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dt(e2, q) / det;
    (t > 0.0).then_some(t)
}

/// Front-most face hit: (object, distance along the ray).
pub fn pick_face(cam: &Camera, shaded: &Shaded, x: f64, y: f64) -> Option<(u32, f64)> {
    let (o, d) = cam.ray(x, y);
    first_hit(shaded, o, d)
}

/// Calls `f` with each triangle the unit ray meets within `far`, in order; `f` returns
/// the new `far`. Triangles in boxes the ray misses are skipped. (A ray in a triangle's
/// own plane has no meaningful hit there; one reported outside the triangle's box by
/// rounding alone is not found.)
fn each_hit(shaded: &Shaded, o: P3, d: P3, mut far: f64, mut f: impl FnMut(u32, f64) -> f64) {
    let boxes = shaded.boxes();
    let part = CHUNK * GROUP;
    for (g, group) in shaded.triangles.chunks(part).enumerate() {
        if boxes.is_some_and(|b| !b.groups[g].ray_may_hit(o, d, far)) {
            continue;
        }
        for (c, chunk) in group.chunks(CHUNK).enumerate() {
            if boxes.is_some_and(|b| !b.chunks[g * GROUP + c].ray_may_hit(o, d, far)) {
                continue;
            }
            for (k, t) in chunk.iter().enumerate() {
                let [a, b, c3] = t.map(|i| shaded.positions[i as usize]);
                if let Some(hit) = ray_triangle(o, d, a, b, c3).filter(|t| *t < far) {
                    far = f(shaded.owner[g * part + c * CHUNK + k], hit);
                }
            }
        }
    }
}

/// The nearest triangle along the unit ray, the first of equals.
pub fn first_hit(shaded: &Shaded, o: P3, d: P3) -> Option<(u32, f64)> {
    let mut best = None;
    each_hit(shaded, o, d, f64::INFINITY, |owner, t| {
        best = Some((owner, t));
        t
    });
    best
}

/// Whether a triangle meets the unit ray nearer than `far`; stops at the first.
pub fn blocked(shaded: &Shaded, o: P3, d: P3, far: f64) -> bool {
    let mut any = false;
    each_hit(shaded, o, d, far, |_, _| {
        any = true;
        f64::NEG_INFINITY
    });
    any
}

/// Picks the object under window pixel `(x, y)` (y down). `shaded` enables occlusion.
pub fn pick(cam: &Camera, shaded: &Shaded, wires: &Wires, x: f64, y: f64) -> Option<Pick> {
    // Only the polylines that may be drawn within the aperture, in document order.
    let near: Vec<usize> = match wires.boxes() {
        Some(b) if !b.finite => Vec::new(),
        Some(b) => {
            let window = Window::new(cam, [x, y], [x, y], CURVE_PICK_PX);
            (0..wires.owner.len())
                .filter(|&k| window.may_touch(&b.lines[k]))
                .collect()
        }
        None => (0..wires.owner.len()).collect(),
    };
    let n = near.len();
    if n > 0 {
        let matrix = cam.view_projection();
        let mut flat: Vec<f64> = Vec::new();
        let mut offsets = vec![0u64];
        for &k in &near {
            let line = &wires.points[wires.offsets[k] as usize..wires.offsets[k + 1] as usize];
            flat.extend(line.iter().flatten());
            offsets.push((flat.len() / 3) as u64);
        }
        let mouse = [x - cam.x0, cam.height - (y - cam.y0)];
        let (mut seg, mut par, mut dist, mut valid) =
            (vec![0u64; n], vec![0.0; n], vec![0.0; n], vec![0u8; n]);
        // SAFETY: buffers sized as the ABI documents; nothing overlaps.
        let status = unsafe {
            narwhal_nearest_projected_polylines_f64(
                matrix.as_ptr(),
                flat.as_ptr(),
                flat.len() / 3,
                offsets.as_ptr(),
                n,
                cam.width,
                cam.height,
                mouse.as_ptr(),
                seg.as_mut_ptr(),
                par.as_mut_ptr(),
                dist.as_mut_ptr(),
                valid.as_mut_ptr(),
            )
        };
        if status == 0 {
            // The nearest visible one, the first of equals: nearest first, so that hidden
            // wires farther from the pixel than the answer cost no occlusion ray.
            let mut order: Vec<usize> = (0..n)
                .filter(|&k| valid[k] != 0 && dist[k] <= CURVE_PICK_PX)
                .collect();
            order.sort_by(|&a, &b| dist[a].total_cmp(&dist[b]));
            let seen = order.into_iter().find(|&k| {
                // Occlusion: the wire point's distance against the faces before it.
                let start = wires.offsets[near[k]] as usize + seg[k] as usize;
                let (a, b) = (wires.points[start], wires.points[start + 1]);
                let p = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * par[k]);
                let (eye, dir) = cam.ray_to(p);
                let depth = (0..3).map(|i| (p[i] - eye[i]).powi(2)).sum::<f64>().sqrt();
                // OURS: 1e-4 relative slack; an edge lies on its own faces.
                !blocked(shaded, eye, dir, depth * (1.0 - 1e-4))
            });
            if let Some(k) = seen {
                return Some(Pick {
                    object: wires.owner[near[k]],
                    by_wire: true,
                });
            }
        }
    }
    pick_face(cam, shaded, x, y).map(|(object, _)| Pick {
        object,
        by_wire: false,
    })
}
