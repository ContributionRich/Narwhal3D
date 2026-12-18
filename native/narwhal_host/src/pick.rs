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
use crate::tess::{Shaded, Wires, P3};
use narwhal_selection_core::narwhal_nearest_projected_polylines_f64;

/// `ui.CURVE_PICK_PX` (MEASURED at c240c9b0).
pub const CURVE_PICK_PX: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub object: u32,
    pub by_wire: bool,
}

fn ray_triangle(o: P3, d: P3, a: P3, b: P3, c: P3) -> Option<f64> {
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

pub fn first_hit(shaded: &Shaded, o: P3, d: P3) -> Option<(u32, f64)> {
    let mut best: Option<(u32, f64)> = None;
    for (k, t) in shaded.triangles.iter().enumerate() {
        let [a, b, c] = t.map(|i| shaded.positions[i as usize]);
        if let Some(hit) = ray_triangle(o, d, a, b, c) {
            if best.is_none_or(|(_, bt)| hit < bt) {
                best = Some((shaded.owner[k], hit));
            }
        }
    }
    best
}

/// Picks the object under window pixel `(x, y)` (y down). `shaded` enables occlusion.
pub fn pick(cam: &Camera, shaded: &Shaded, wires: &Wires, x: f64, y: f64) -> Option<Pick> {
    let face = pick_face(cam, shaded, x, y);
    let n = wires.owner.len();
    if n > 0 {
        let matrix = cam.view_projection();
        let flat: Vec<f64> = wires.points.iter().flatten().copied().collect();
        let mouse = [x, cam.height - y];
        let (mut seg, mut par, mut dist, mut valid) =
            (vec![0u64; n], vec![0.0; n], vec![0.0; n], vec![0u8; n]);
        // SAFETY: buffers sized as the ABI documents; nothing overlaps.
        let status = unsafe {
            narwhal_nearest_projected_polylines_f64(
                matrix.as_ptr(),
                flat.as_ptr(),
                wires.points.len(),
                wires.offsets.as_ptr(),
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
            let eye = cam.eye();
            let mut best: Option<(usize, f64)> = None;
            for k in 0..n {
                if valid[k] == 0 || dist[k] > CURVE_PICK_PX {
                    continue;
                }
                // Occlusion: the wire point's distance against the first face hit.
                let start = wires.offsets[k] as usize + seg[k] as usize;
                let (a, b) = (wires.points[start], wires.points[start + 1]);
                let p = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * par[k]);
                let depth =
                    ((p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2))
                        .sqrt();
                let dir = [0, 1, 2].map(|i| (p[i] - eye[i]) / depth);
                if let Some((_, t)) = first_hit(shaded, eye, dir) {
                    // OURS: 1e-4 relative slack; an edge lies on its own faces.
                    if t < depth * (1.0 - 1e-4) {
                        continue;
                    }
                }
                if best.is_none_or(|(_, bd)| dist[k] < bd) {
                    best = Some((k, dist[k]));
                }
            }
            if let Some((k, _)) = best {
                return Some(Pick {
                    object: wires.owner[k],
                    by_wire: true,
                });
            }
        }
    }
    face.map(|(object, _)| Pick {
        object,
        by_wire: false,
    })
}
