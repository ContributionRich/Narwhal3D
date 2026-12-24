// SPDX-License-Identifier: GPL-3.0-or-later
//! Boxes over the display mesh and wires, so that a pick tests only what lies near the
//! cursor (#1265). Display data only. The boxes are rebuilt with the display data they
//! describe, and they only ever skip work: what is left goes through the same tests, in
//! the same order, as without them.
use crate::camera::Camera;
use crate::tess::P3;
use std::sync::OnceLock;

/// Consecutive triangles sharing one box. Tessellation order keeps them close together.
pub const CHUNK: usize = 64;
/// Chunks per outer box.
pub const GROUP: usize = 16;

/// An axis-aligned world box; empty until a point is added.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub lo: P3,
    pub hi: P3,
}

impl Bounds {
    pub const EMPTY: Self = Self {
        lo: [f64::INFINITY; 3],
        hi: [f64::NEG_INFINITY; 3],
    };

    pub fn add(&mut self, p: P3) {
        for (k, v) in p.into_iter().enumerate() {
            self.lo[k] = self.lo[k].min(v);
            self.hi[k] = self.hi[k].max(v);
        }
    }

    pub fn join(&mut self, b: &Self) {
        for k in 0..3 {
            self.lo[k] = self.lo[k].min(b.lo[k]);
            self.hi[k] = self.hi[k].max(b.hi[k]);
        }
    }

    fn is_empty(&self) -> bool {
        (0..3).any(|k| self.lo[k] > self.hi[k])
    }

    /// Whether the ray `o + t d` (unit `d`) may meet the box at `0 <= t <= far`. Grown
    /// by far more than the rounding of the ray-triangle test, so it never loses a hit.
    pub fn ray_may_hit(&self, o: P3, d: P3, far: f64) -> bool {
        if self.is_empty() {
            return false;
        }
        let size = (0..3)
            .map(|k| o[k].abs().max(self.lo[k].abs()).max(self.hi[k].abs()))
            .fold(0.0, f64::max);
        let pad = 1e-9 * size;
        let (mut t0, mut t1) = (-pad, far * (1.0 + 1e-9) + pad);
        for k in 0..3 {
            let (a, b) = (self.lo[k] - pad - o[k], self.hi[k] + pad - o[k]);
            if d[k] == 0.0 {
                if a > 0.0 || b < 0.0 {
                    return false;
                }
                continue;
            }
            let (a, b) = (a / d[k], b / d[k]);
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
        }
        t0 <= t1
    }
}

/// Built on first use and tied to the lengths of the arrays it describes: after a change
/// of length it is not used (the caller then searches everything).
#[derive(Debug)]
pub(crate) struct Lazy<T>(OnceLock<([usize; 2], T)>);

/// A copy may be edited in place, so it builds its own.
impl<T> Clone for Lazy<T> {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl<T> Default for Lazy<T> {
    fn default() -> Self {
        Self(OnceLock::new())
    }
}

impl<T> Lazy<T> {
    pub fn get(&self, lengths: [usize; 2], build: impl FnOnce() -> T) -> Option<&T> {
        let (at, value) = self.0.get_or_init(|| (lengths, build()));
        (*at == lengths).then_some(value)
    }
}

/// Boxes over a [`crate::tess::Shaded`].
#[derive(Debug)]
pub struct Triangles {
    /// One per [`CHUNK`] triangles, in order.
    pub chunks: Vec<Bounds>,
    /// One per [`GROUP`] chunks, in order.
    pub groups: Vec<Bounds>,
    /// One per owner (object index).
    pub owners: Vec<Bounds>,
    /// Consecutive triangles of one owner, with its index and their range.
    pub runs: Vec<(u32, std::ops::Range<usize>)>,
}

impl Triangles {
    pub fn new(positions: &[P3], triangles: &[[u32; 3]], owner: &[u32]) -> Self {
        let mut chunks = Vec::with_capacity(triangles.len().div_ceil(CHUNK));
        let mut owners = Vec::new();
        for (c, part) in triangles.chunks(CHUNK).enumerate() {
            let mut chunk = Bounds::EMPTY;
            for (k, t) in part.iter().enumerate() {
                let mut b = Bounds::EMPTY;
                t.iter().for_each(|&i| b.add(positions[i as usize]));
                chunk.join(&b);
                grow(&mut owners, owner[c * CHUNK + k], &b);
            }
            chunks.push(chunk);
        }
        let mut runs: Vec<(u32, std::ops::Range<usize>)> = Vec::new();
        for (k, &o) in owner.iter().enumerate() {
            match runs.last_mut() {
                Some((last, r)) if *last == o => r.end = k + 1,
                _ => runs.push((o, k..k + 1)),
            }
        }
        let groups = chunks
            .chunks(GROUP)
            .map(|part| {
                let mut all = Bounds::EMPTY;
                part.iter().for_each(|b| all.join(b));
                all
            })
            .collect();
        Self {
            chunks,
            groups,
            owners,
            runs,
        }
    }
}

/// Boxes over a [`crate::tess::Wires`].
#[derive(Debug)]
pub struct Lines {
    /// One per polyline.
    pub lines: Vec<Bounds>,
    /// One per owner (object index).
    pub owners: Vec<Bounds>,
    /// Every coordinate is finite (the projected search refuses other input).
    pub finite: bool,
}

impl Lines {
    pub fn new(points: &[P3], offsets: &[u64], owner: &[u32]) -> Self {
        let mut owners = Vec::new();
        let lines = owner
            .iter()
            .enumerate()
            .map(|(k, &o)| {
                let mut b = Bounds::EMPTY;
                points[offsets[k] as usize..offsets[k + 1] as usize]
                    .iter()
                    .for_each(|&p| b.add(p));
                grow(&mut owners, o, &b);
                b
            })
            .collect();
        Self {
            lines,
            owners,
            finite: points.iter().flatten().all(|v| v.is_finite()),
        }
    }
}

fn grow(owners: &mut Vec<Bounds>, owner: u32, b: &Bounds) {
    let k = owner as usize;
    if owners.len() <= k {
        owners.resize(k + 1, Bounds::EMPTY);
    }
    owners[k].join(b);
}

/// A pixel rectangle of one view, as four half-spaces in world space. What is drawn
/// inside the rectangle lies in all four, so a box outside one of them draws nothing in
/// it. Points behind the eye are never drawn and need no plane of their own.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    /// `n . p + n3 >= 0` inside.
    planes: [[f64; 4]; 4],
    /// The size of the terms behind each plane, for its rounding allowance.
    terms: [[f64; 4]; 4],
}

impl Window {
    /// Around the window-pixel corners `a` and `b` (y down), grown by `margin` pixels.
    /// (0.01 pixels more is allowed: the projected search rounds its pixels to f32.)
    pub fn new(cam: &Camera, a: [f64; 2], b: [f64; 2], margin: f64) -> Self {
        Self::sized(cam, a, b, margin + 0.01)
    }

    /// The rectangle less 0.01 pixels a side, for [`Window::contains`].
    pub fn inside(cam: &Camera, a: [f64; 2], b: [f64; 2]) -> Self {
        Self::sized(cam, a, b, -0.01)
    }

    fn sized(cam: &Camera, a: [f64; 2], b: [f64; 2], grow: f64) -> Self {
        let m = cam.view_projection();
        let x = |px: f64| (px - cam.x0) / cam.width * 2.0 - 1.0;
        let y = |py: f64| 1.0 - (py - cam.y0) / cam.height * 2.0;
        let mut w = Self {
            planes: [[0.0; 4]; 4],
            terms: [[0.0; 4]; 4],
        };
        for (i, (row, sign, at)) in [
            (0, 1.0, x(a[0].min(b[0]) - grow)),
            (0, -1.0, x(a[0].max(b[0]) + grow)),
            (1, 1.0, y(a[1].max(b[1]) + grow)),
            (1, -1.0, y(a[1].min(b[1]) - grow)),
        ]
        .into_iter()
        .enumerate()
        {
            for k in 0..4 {
                let (v, c) = (m[row * 4 + k], m[12 + k]);
                w.planes[i][k] = sign * (v - at * c);
                w.terms[i][k] = v.abs() + (at * c).abs();
            }
        }
        w
    }

    /// Whether anything in the box may be drawn inside the rectangle.
    pub fn may_touch(&self, b: &Bounds) -> bool {
        if b.is_empty() {
            return false;
        }
        self.planes.iter().zip(&self.terms).all(|(n, s)| {
            let (mut most, mut size) = (n[3], s[3]);
            for k in 0..3 {
                most += (n[k] * b.lo[k]).max(n[k] * b.hi[k]);
                size += s[k] * b.lo[k].abs().max(b.hi[k].abs());
            }
            // The projected search works in f32: allow several of its roundings. Not a
            // number (a coordinate that is not finite) keeps the box.
            let outside = most + 1e-6 * size < 0.0;
            !outside
        })
    }

    /// Whether the whole box is drawn inside the rectangle.
    pub fn contains(&self, b: &Bounds) -> bool {
        !b.is_empty()
            && self.planes.iter().zip(&self.terms).all(|(n, s)| {
                let (mut least, mut size) = (n[3], s[3]);
                for k in 0..3 {
                    least += (n[k] * b.lo[k]).min(n[k] * b.hi[k]);
                    size += s[k] * b.lo[k].abs().max(b.hi[k].abs());
                }
                least > 1e-12 * size
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(points: &[P3]) -> Bounds {
        let mut b = Bounds::EMPTY;
        points.iter().for_each(|&p| b.add(p));
        b
    }

    /// Worked out by hand: a ray along x against the box 1..2.
    #[test]
    fn a_ray_meets_a_box_only_ahead_and_in_reach() {
        let b = boxed(&[[1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]);
        let x = [1.0, 0.0, 0.0];
        assert!(b.ray_may_hit([0.0, 1.5, 1.5], x, f64::INFINITY));
        assert!(
            b.ray_may_hit([0.0, 1.0, 2.0], x, 1.0),
            "edge, just in reach"
        );
        assert!(b.ray_may_hit([1.5, 1.5, 1.5], x, 0.1), "from inside");
        assert!(!b.ray_may_hit([0.0, 1.5, 1.5], x, 0.9), "out of reach");
        assert!(!b.ray_may_hit([3.0, 1.5, 1.5], x, f64::INFINITY), "behind");
        assert!(!b.ray_may_hit([0.0, 2.1, 1.5], x, f64::INFINITY), "beside");
        assert!(!Bounds::EMPTY.ray_may_hit([0.0; 3], x, f64::INFINITY));
    }

    /// A 200 x 100 view from 25 above: 36 units (50 mm lens, 36 mm sensor, x2 viewport
    /// zoom) across the 200 pixels, so pixel (100 + 100/18, 49) is x = 1 (today's framing
    /// centres the view one pixel up: `Camera::view_projection`). The view starts at
    /// (30, 40).
    #[test]
    fn a_window_keeps_what_is_drawn_in_it() {
        for parallel in [true, false] {
            let mut cam = Camera::named("Top", 200.0, 100.0).unwrap();
            (cam.x0, cam.y0, cam.distance, cam.parallel) = (30.0, 40.0, 25.0, parallel);
            let at = [30.0 + 100.0 + 100.0 / 18.0, 40.0 + 49.0];
            let w = Window::new(&cam, at, at, 1.0);
            let point = |x: f64, y: f64| boxed(&[[x, y, 0.0]]);
            // One pixel is 0.18 units.
            for (x, y, inside) in [
                (1.0, 0.0, true),
                (1.16, -0.16, true),
                (1.22, 0.0, false),
                (0.78, 0.0, false),
                (1.0, 0.22, false),
                (1.0, -0.22, false),
            ] {
                assert_eq!(w.may_touch(&point(x, y)), inside, "{parallel} {x} {y}");
            }
            assert!(w.may_touch(&boxed(&[[-9.0, -9.0, 0.0], [9.0, 9.0, 0.0]])));
            assert!(!w.may_touch(&Bounds::EMPTY));
        }
    }

    /// The boxes are not used for arrays of another length than they were built from.
    #[test]
    fn boxes_are_dropped_when_the_mesh_changes_length() {
        let lazy = Lazy::default();
        assert_eq!(lazy.get([3, 1], || 7), Some(&7));
        assert_eq!(lazy.get([3, 1], || 8), Some(&7), "built once");
        assert_eq!(lazy.get([3, 0], || 8), None);
    }
}
