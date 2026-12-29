//! CageEdit: a B-spline cage that deforms captive control points in displacement form.
//!
//! The cage is a frame (origin plus three mutually orthogonal edge vectors, where inactive
//! directions have zero length, count 1, and degree 0) carrying a
//! `counts[0] x counts[1] x counts[2]` lattice of control points with clamped uniform
//! knots of the given degrees. At rest every lattice point sits at its Greville
//! abscissa `q_rest`. Moving cage points to `q` maps each captive control point `p` in
//! the cage's active domain by the displacement form:
//!
//! `p' = p + sum_{i,j,k} B_i(u) B_j(v) B_k(w) (q_{ijk} - q_rest_{ijk})`
//!
//! For a 3D cage, B-splines reproduce linear functions so `sum B * q_rest == p` and the
//! displacement form equals `sum B * q` while giving exact zero-error rest identity
//! (`q == q_rest => p' == p`). For true 1D (`Line`: `nx x 1 x 1`) and 2D (`Rectangle`:
//! `nx x ny x 1`) control objects, displacement form preserves exact perpendicular /
//! out-of-plane offsets of 3D captives.
//!
//! Only CONTROL POINTS are mapped. A captive NURBS curve or surface therefore stays an
//! exact NURBS of the same degree and knots -- it is never sampled or tessellated.
//! `Cage::deform` leaves points outside the active domain where they are;
//! `Cage::deform_extrapolated` is the Global region, which moves them by the cage
//! polynomial continued past the box (MEASURED reference).

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SHORT_BUFFER: i32 = -3;
const ERR_NO_EXTENT: i32 = -4;
const ERR_COUNT: i32 = -5;
const MAX_COUNT: usize = 64;
const CONTROLLER_LINE: u32 = 1;
const CONTROLLER_RECTANGLE: u32 = 2;
const CONTROLLER_BOX: u32 = 3;

/// A validated cage frame and lattice shape.
#[derive(Clone, Copy, Debug)]
pub struct Cage {
    pub origin: [f64; 3],
    pub axes: [[f64; 3]; 3],
    pub degrees: [usize; 3],
    pub counts: [usize; 3],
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

fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn normalize_unit(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let norm2 = dot(v, v);
    if !norm2.is_finite() || norm2 <= 0.0 {
        return None;
    }
    let inv = 1.0 / norm2.sqrt();
    let out = scale(v, inv);
    if finite3(out) {
        Some(out)
    } else {
        None
    }
}

fn validate_orthonormal_axes(axes: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let u = [
        normalize_unit(axes[0])?,
        normalize_unit(axes[1])?,
        normalize_unit(axes[2])?,
    ];
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        if dot(u[a], u[b]).abs() > 1e-6 {
            return None;
        }
    }
    Some(u)
}

fn validate_active_axis(degree: usize, count: usize) -> bool {
    (2..=MAX_COUNT).contains(&count) && (1..MAX_COUNT).contains(&degree)
}

/// Full clamped uniform knot vector on [0, 1] for `n` control points of degree `p`.
fn knots(n: usize, p: usize) -> Vec<f64> {
    let spans = n - p;
    let mut k = vec![0.0; p + 1];
    for i in 1..spans {
        k.push(i as f64 / spans as f64);
    }
    k.extend(std::iter::repeat_n(1.0, p + 1));
    k
}

/// Greville abscissae: where each control point sits for the identity map.
fn greville(n: usize, p: usize) -> Vec<f64> {
    if p == 0 {
        return vec![0.0; n];
    }
    let k = knots(n, p);
    (0..n)
        .map(|i| k[i + 1..=i + p].iter().sum::<f64>() / p as f64)
        .collect()
}

/// All `n` basis values at `u` (zero outside the support).
fn basis(n: usize, p: usize, u: f64) -> Vec<f64> {
    basis_extended(n, p, u.clamp(0.0, 1.0))
}

/// All `n` basis values at `u`; outside [0, 1] the first (u < 0) or last (u > 1) span's
/// polynomials continued (MEASURED reference Global region: the cage polynomial is
/// extrapolated, never clamped).
fn basis_extended(n: usize, p: usize, u: f64) -> Vec<f64> {
    if p == 0 || n == 1 {
        return vec![1.0; 1].into_iter().chain(vec![0.0; n - 1]).collect();
    }
    let k = knots(n, p);
    // span index s with k[s] <= u < k[s+1], the last span closed at u = 1
    let mut s = p;
    while s < n - 1 && u >= k[s + 1] {
        s += 1;
    }
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    let mut values = vec![0.0; p + 1];
    values[0] = 1.0;
    for j in 1..=p {
        left[j] = u - k[s + 1 - j];
        right[j] = k[s + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let denominator = right[r + 1] + left[j - r];
            let term = if denominator == 0.0 {
                0.0
            } else {
                values[r] / denominator
            };
            values[r] = saved + right[r + 1] * term;
            saved = left[j - r] * term;
        }
        values[j] = saved;
    }
    let mut out = vec![0.0; n];
    for (j, v) in values.into_iter().enumerate() {
        out[s - p + j] = v;
    }
    out
}

impl Cage {
    /// Validate the frame: finite, mutually orthogonal axes, and each count/degree
    /// pair buildable (1 <= count <= 64, degree < count). A zero-length axis is a flat
    /// cage in that direction and must have count 1. OURS: a nonzero axis needs a
    /// positive finite squared length and degree >= 1 to reproduce linear functions;
    /// these are this implementation's identity invariants, not reference restrictions.
    pub fn new(
        origin: [f64; 3],
        axes: [[f64; 3]; 3],
        degrees: [usize; 3],
        counts: [usize; 3],
    ) -> Option<Cage> {
        let values = origin.iter().chain(axes.iter().flatten());
        if values.into_iter().any(|v| !v.is_finite()) {
            return None;
        }
        for d in 0..3 {
            if counts[d] == 0 || counts[d] > MAX_COUNT || degrees[d] >= counts[d] {
                return None;
            }
            let length2 = dot(axes[d], axes[d]);
            if !length2.is_finite() {
                return None;
            }
            if axes[d] == [0.0; 3] {
                if counts[d] != 1 {
                    return None;
                }
            } else if length2 == 0.0 || degrees[d] == 0 {
                return None;
            }
        }
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            let scale = (dot(axes[a], axes[a]) * dot(axes[b], axes[b])).sqrt();
            if dot(axes[a], axes[b]).abs() > 1e-9 * scale.max(f64::MIN_POSITIVE) {
                return None;
            }
        }
        Some(Cage {
            origin,
            axes,
            degrees,
            counts,
        })
    }

    pub fn point_count(&self) -> usize {
        self.counts[0] * self.counts[1] * self.counts[2]
    }

    /// Rest parameters (u, v, w) of a world point; None when it lies outside the box.
    #[allow(clippy::needless_range_loop)]
    pub fn local(&self, point: [f64; 3]) -> Option<[f64; 3]> {
        let rel = [
            point[0] - self.origin[0],
            point[1] - self.origin[1],
            point[2] - self.origin[2],
        ];
        let mut out = [0.0; 3];
        for d in 0..3 {
            let length2 = dot(self.axes[d], self.axes[d]);
            let t = if length2 == 0.0 {
                0.0
            } else {
                dot(rel, self.axes[d]) / length2
            };
            let slack = 1e-12;
            if t < -slack || t > 1.0 + slack {
                return None;
            }
            out[d] = t.clamp(0.0, 1.0);
        }
        Some(out)
    }

    /// Lattice point index for (i, j, k), i fastest.
    pub fn index(&self, i: usize, j: usize, k: usize) -> usize {
        i + self.counts[0] * (j + self.counts[1] * k)
    }

    /// The rest lattice: control points at their Greville positions.
    #[allow(clippy::needless_range_loop)]
    pub fn rest_points(&self) -> Vec<[f64; 3]> {
        let g: Vec<Vec<f64>> = (0..3)
            .map(|d| greville(self.counts[d], self.degrees[d]))
            .collect();
        let mut out = vec![[0.0; 3]; self.point_count()];
        for k in 0..self.counts[2] {
            for j in 0..self.counts[1] {
                for i in 0..self.counts[0] {
                    let (u, v, w) = (g[0][i], g[1][j], g[2][k]);
                    let mut p = self.origin;
                    for c in 0..3 {
                        p[c] += u * self.axes[0][c] + v * self.axes[1][c] + w * self.axes[2][c];
                    }
                    out[self.index(i, j, k)] = p;
                }
            }
        }
        out
    }

    /// Deform `point` in displacement form using a precomputed `rest_points` lattice:
    /// `p' = p + sum B_i(u) B_j(v) B_k(w) (q_ijk - q_rest_ijk)`.
    #[allow(clippy::needless_range_loop)]
    fn deform_with_rest(
        &self,
        rest_points: &[[f64; 3]],
        cage_points: &[[f64; 3]],
        point: [f64; 3],
    ) -> [f64; 3] {
        let Some(uvw) = self.local(point) else {
            return point;
        };
        let b: Vec<Vec<f64>> = (0..3)
            .map(|d| basis(self.counts[d], self.degrees[d], uvw[d]))
            .collect();
        self.displace(rest_points, cage_points, point, &b)
    }

    /// Unclamped rest parameters (u, v, w) of any world point (a flat direction is 0).
    pub fn local_extended(&self, point: [f64; 3]) -> [f64; 3] {
        let rel = sub(point, self.origin);
        [0, 1, 2].map(|d| {
            let length2 = dot(self.axes[d], self.axes[d]);
            if length2 == 0.0 {
                0.0
            } else {
                dot(rel, self.axes[d]) / length2
            }
        })
    }

    /// The deformed position of ANY `point`: inside the cage exactly [`Cage::deform`];
    /// outside, the cage polynomial extrapolated (each end span's basis continued, no
    /// clamping). MEASURED (reference Global region, Box 4x4x4 degree 3): raising the
    /// x = 10 face by 3 moves (x, 5, 5) by dz = 3 (x / 10)^3 also for x < 0 and x > 10.
    pub fn deform_extrapolated(&self, cage_points: &[[f64; 3]], point: [f64; 3]) -> [f64; 3] {
        let rest = self.rest_points();
        let uvw = self.local_extended(point);
        let b: Vec<Vec<f64>> = (0..3)
            .map(|d| basis_extended(self.counts[d], self.degrees[d], uvw[d]))
            .collect();
        self.displace(&rest, cage_points, point, &b)
    }

    /// `point + sum b0_i b1_j b2_k (q_ijk - q_rest_ijk)` for the per-axis basis values `b`.
    #[allow(clippy::needless_range_loop)]
    fn displace(
        &self,
        rest_points: &[[f64; 3]],
        cage_points: &[[f64; 3]],
        point: [f64; 3],
        b: &[Vec<f64>],
    ) -> [f64; 3] {
        let mut out = point;
        for k in 0..self.counts[2] {
            if b[2][k] == 0.0 {
                continue;
            }
            for j in 0..self.counts[1] {
                let wjk = b[1][j] * b[2][k];
                if wjk == 0.0 {
                    continue;
                }
                for i in 0..self.counts[0] {
                    let weight = b[0][i] * wjk;
                    if weight == 0.0 {
                        continue;
                    }
                    let idx = self.index(i, j, k);
                    let q = cage_points[idx];
                    let r = rest_points[idx];
                    for c in 0..3 {
                        out[c] += weight * (q[c] - r[c]);
                    }
                }
            }
        }
        out
    }

    /// The deformed position of `point` for the lattice `cage_points`, or the point
    /// unchanged when it is outside the cage's active domain.
    pub fn deform(&self, cage_points: &[[f64; 3]], point: [f64; 3]) -> [f64; 3] {
        let rest = self.rest_points();
        self.deform_with_rest(&rest, cage_points, point)
    }

    /// The exact affine map `p -> L p + t` (row-major 3x4) that the cage applies inside
    /// its active domain, or None when the lattice move is not affine.
    ///
    /// The displacement `q - q_rest` is fitted as `c + sum_d s_d g_d` over the active
    /// directions' Greville parameters `s_d`; B-splines reproduce linear functions, so
    /// when every lattice point fits, `sum B (q - q_rest)` equals that same affine field at
    /// every point of the domain, and `p' = p + c + sum_d g_d (a_d . (p - o)) / |a_d|^2`.
    /// A flat direction (count 1) contributes nothing: its rest points do not vary there.
    /// The fit is checked against EVERY lattice point with a relative tolerance of
    /// `1e-10 x` the frame scale, so a moved single point is never mistaken for affine.
    /// A singular result (the cage collapsed onto a plane) is refused: the caller cannot
    /// apply it as a rigid/affine transform of a solid.
    #[allow(clippy::needless_range_loop)]
    pub fn affine_map(&self, cage_points: &[[f64; 3]]) -> Option<[[f64; 4]; 3]> {
        if cage_points.len() != self.point_count() || cage_points.iter().any(|p| !finite3(*p)) {
            return None;
        }
        let rest = self.rest_points();
        let disp: Vec<[f64; 3]> = cage_points
            .iter()
            .zip(&rest)
            .map(|(q, r)| sub(*q, *r))
            .collect();
        let g: Vec<Vec<f64>> = (0..3)
            .map(|d| greville(self.counts[d], self.degrees[d]))
            .collect();
        let c = disp[0];
        let mut grads = [[0.0; 3]; 3];
        for d in 0..3 {
            if self.counts[d] < 2 {
                continue;
            }
            let mut ijk = [0usize; 3];
            ijk[d] = self.counts[d] - 1;
            let span = g[d][ijk[d]] - g[d][0];
            if span <= 0.0 {
                return None;
            }
            grads[d] = scale(sub(disp[self.index(ijk[0], ijk[1], ijk[2])], c), 1.0 / span);
        }
        let mut size = 0.0f64;
        for d in 0..3 {
            size = size.max(dot(self.axes[d], self.axes[d]).sqrt());
        }
        for p in cage_points.iter().chain(&rest) {
            for v in p {
                size = size.max(v.abs());
            }
        }
        let tol = 1e-10 * size.max(1.0);
        for k in 0..self.counts[2] {
            for j in 0..self.counts[1] {
                for i in 0..self.counts[0] {
                    let s = [g[0][i] - g[0][0], g[1][j] - g[1][0], g[2][k] - g[2][0]];
                    let mut want = c;
                    for d in 0..3 {
                        want = add(want, scale(grads[d], s[d]));
                    }
                    let got = disp[self.index(i, j, k)];
                    let err = sub(got, want);
                    if dot(err, err).sqrt() > tol {
                        return None;
                    }
                }
            }
        }
        // L = I + sum_d g_d a_d^T / |a_d|^2 ; t = c - (L - I) o
        let mut m = [[0.0; 4]; 3];
        for r in 0..3 {
            m[r][r] = 1.0;
        }
        for d in 0..3 {
            let len2 = dot(self.axes[d], self.axes[d]);
            if len2 == 0.0 {
                continue;
            }
            for r in 0..3 {
                for col in 0..3 {
                    m[r][col] += grads[d][r] * self.axes[d][col] / len2;
                }
            }
        }
        for r in 0..3 {
            let mut lo = 0.0;
            for col in 0..3 {
                let delta = if r == col { m[r][col] - 1.0 } else { m[r][col] };
                lo += delta * self.origin[col];
            }
            m[r][3] = c[r] - lo;
        }
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        if !det.is_finite() || det.abs() < 1e-12 || m.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        Some(m)
    }

    /// OURS: the BoundingBox controller -- the box around `points` (the captives' control
    /// points) in the orthonormal frame `plane_axes` (World or the active CPlane). The
    /// reference sizes the cage from the object bounding box; a control point outside the
    /// cage would not move, so the box must hold every control point. An exactly flat
    /// direction gets one cage point and degree 0 (small nonzero thickness is still
    /// geometry, not noise). Err: `ERR_NO_EXTENT` when every direction is flat,
    /// `ERR_COUNT` when an active direction asks for fewer than 2 points.
    pub fn bounding(
        points: &[[f64; 3]],
        plane_axes: [[f64; 3]; 3],
        degrees: [usize; 3],
        counts: [usize; 3],
    ) -> Result<Cage, i32> {
        let axes = validate_orthonormal_axes(plane_axes).ok_or(ERR_INPUT)?;
        if points.is_empty() || points.iter().any(|p| !finite3(*p)) {
            return Err(ERR_INPUT);
        }
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for p in points {
            for d in 0..3 {
                let t = dot(*p, axes[d]);
                lo[d] = lo[d].min(t);
                hi[d] = hi[d].max(t);
            }
        }
        let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        if size.iter().any(|s| !s.is_finite()) {
            return Err(ERR_INPUT);
        }
        if size.iter().all(|s| *s <= 0.0) {
            return Err(ERR_NO_EXTENT);
        }
        let mut origin = [0.0; 3];
        let mut out_axes = [[0.0; 3]; 3];
        let mut out_counts = [1usize; 3];
        let mut out_degrees = [0usize; 3];
        for d in 0..3 {
            origin = add(origin, scale(axes[d], lo[d]));
            if size[d] == 0.0 {
                continue;
            }
            if counts[d] < 2 || counts[d] > MAX_COUNT {
                return Err(ERR_COUNT);
            }
            out_axes[d] = scale(axes[d], size[d]);
            out_counts[d] = counts[d];
            out_degrees[d] = degrees[d].clamp(1, counts[d] - 1);
        }
        Cage::new(origin, out_axes, out_degrees, out_counts).ok_or(ERR_INPUT)
    }

    /// OURS: Build a true 1D Line-controller cage (`count x 1 x 1`, degree `(deg, 0, 0)`)
    /// spanning `start..end`. Displacement-form deformation preserves exact perpendicular
    /// offsets of arbitrary 3D captives while deforming along `u in [0, 1]`.
    pub fn from_line(start: [f64; 3], end: [f64; 3], degree: usize, count: usize) -> Option<Cage> {
        if !finite3(start) || !finite3(end) || !validate_active_axis(degree, count) {
            return None;
        }
        let axis0 = sub(end, start);
        let out_degree = degree.min(count - 1);
        Cage::new(
            start,
            [axis0, [0.0; 3], [0.0; 3]],
            [out_degree, 0, 0],
            [count, 1, 1],
        )
    }

    /// OURS: Build a true 2D Rectangle-controller cage (`nx x ny x 1`, degree `(dx, dy, 0)`)
    /// from two opposite corners in the active CPlane (`plane_axes = [x, y, z]`), with
    /// canonical non-negative X/Y extents. Displacement-form deformation preserves exact
    /// out-of-plane Z offsets of arbitrary 3D captives while deforming over `(u, v) in [0, 1]^2`.
    pub fn from_rectangle(
        corner1: [f64; 3],
        corner2: [f64; 3],
        plane_axes: [[f64; 3]; 3],
        degrees: [usize; 2],
        counts: [usize; 2],
    ) -> Option<Cage> {
        if !finite3(corner1)
            || !finite3(corner2)
            || !validate_active_axis(degrees[0], counts[0])
            || !validate_active_axis(degrees[1], counts[1])
        {
            return None;
        }
        let [px, py, _pz] = validate_orthonormal_axes(plane_axes)?;
        let delta = sub(corner2, corner1);
        let dx = dot(delta, px);
        let dy = dot(delta, py);
        if !dx.is_finite() || !dy.is_finite() || dx == 0.0 || dy == 0.0 {
            return None;
        }
        let ox = if dx < 0.0 { dx } else { 0.0 };
        let oy = if dy < 0.0 { dy } else { 0.0 };
        let origin = add(add(corner1, scale(px, ox)), scale(py, oy));
        let axis0 = scale(px, dx.abs());
        let axis1 = scale(py, dy.abs());
        let out_counts = [counts[0], counts[1], 1];
        let out_degrees = [
            degrees[0].min(counts[0] - 1),
            degrees[1].min(counts[1] - 1),
            0,
        ];
        Cage::new(origin, [axis0, axis1, [0.0; 3]], out_degrees, out_counts)
    }

    /// OURS: Build a Box-controller cage from two opposite base corners in the active
    /// CPlane (`plane_axes = [x, y, z]`) extruded by signed `height` along the normal.
    pub fn from_box(
        corner1: [f64; 3],
        corner2: [f64; 3],
        height: f64,
        plane_axes: [[f64; 3]; 3],
        degrees: [usize; 3],
        counts: [usize; 3],
    ) -> Option<Cage> {
        if !finite3(corner1)
            || !finite3(corner2)
            || !height.is_finite()
            || height == 0.0
            || !(0..3).all(|d| validate_active_axis(degrees[d], counts[d]))
        {
            return None;
        }
        let [px, py, pz] = validate_orthonormal_axes(plane_axes)?;
        let delta = sub(corner2, corner1);
        let dx = dot(delta, px);
        let dy = dot(delta, py);
        if !dx.is_finite() || !dy.is_finite() || dx == 0.0 || dy == 0.0 {
            return None;
        }
        let ox = if dx < 0.0 { dx } else { 0.0 };
        let oy = if dy < 0.0 { dy } else { 0.0 };
        let oz = if height < 0.0 { height } else { 0.0 };
        let origin = add(
            add(add(corner1, scale(px, ox)), scale(py, oy)),
            scale(pz, oz),
        );
        let axis0 = scale(px, dx.abs());
        let axis1 = scale(py, dy.abs());
        let axis2 = scale(pz, height.abs());
        let out_degrees = [
            degrees[0].min(counts[0] - 1),
            degrees[1].min(counts[1] - 1),
            degrees[2].min(counts[2] - 1),
        ];
        Cage::new(origin, [axis0, axis1, axis2], out_degrees, counts)
    }
}

unsafe fn read_cage(frame: *const f64, shape: *const u64) -> Option<Cage> {
    let f = crate::checked_slice(frame, 12)?;
    let s = crate::checked_slice(shape, 6)?;
    let mut sizes = [0usize; 6];
    for (slot, value) in sizes.iter_mut().zip(s) {
        *slot = usize::try_from(*value).ok()?;
    }
    Cage::new(
        [f[0], f[1], f[2]],
        [[f[3], f[4], f[5]], [f[6], f[7], f[8]], [f[9], f[10], f[11]]],
        [sizes[0], sizes[1], sizes[2]],
        [sizes[3], sizes[4], sizes[5]],
    )
}

unsafe fn read_points(ptr: *const f64, count: usize) -> Option<Vec<[f64; 3]>> {
    let flat = crate::checked_slice(ptr, count.checked_mul(3)?)?;
    if flat.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some(flat.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect())
}

/// Write the rest lattice. `frame` = origin + three edge vectors (12 doubles);
/// `shape` = degrees then counts (6 values). Returns the point count, or negative.
/// # Safety
/// `frame` holds 12 doubles, `shape` 6 values, `out` `capacity` doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cage_rest_points(
    frame: *const f64,
    shape: *const u64,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if frame.is_null() || shape.is_null() || out.is_null() {
        return i64::from(ERR_NULL);
    }
    let Some(cage) = read_cage(frame, shape) else {
        return i64::from(ERR_INPUT);
    };
    let rest = cage.rest_points();
    if capacity < rest.len() * 3 {
        return i64::from(ERR_INPUT);
    }
    let Some(slot) = crate::checked_slice_mut(out, rest.len() * 3) else {
        return i64::from(ERR_NULL);
    };
    for (chunk, p) in slot.chunks_exact_mut(3).zip(&rest) {
        chunk.copy_from_slice(p);
    }
    rest.len() as i64
}

/// Deform `count` points through the cage lattice `cage_points` (point_count xyz).
/// Returns how many points were inside the box, or negative.
/// # Safety
/// Buffers hold the declared number of xyz triples; `out` holds `count` triples.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cage_deform(
    frame: *const f64,
    shape: *const u64,
    cage_points: *const f64,
    points: *const f64,
    count: usize,
    out: *mut f64,
) -> i64 {
    if frame.is_null() || shape.is_null() || cage_points.is_null() || out.is_null() {
        return i64::from(ERR_NULL);
    }
    if count > 10_000_000 || (count > 0 && points.is_null()) {
        return i64::from(ERR_INPUT);
    }
    let Some(cage) = read_cage(frame, shape) else {
        return i64::from(ERR_INPUT);
    };
    let (Some(lattice), Some(input)) = (
        read_points(cage_points, cage.point_count()),
        read_points(points, count),
    ) else {
        return i64::from(ERR_INPUT);
    };
    let Some(slot) = crate::checked_slice_mut(out, count * 3) else {
        return i64::from(ERR_NULL);
    };
    let rest = cage.rest_points();
    let mut inside = 0i64;
    for (chunk, p) in slot.chunks_exact_mut(3).zip(&input) {
        if cage.local(*p).is_some() {
            inside += 1;
        }
        chunk.copy_from_slice(&cage.deform_with_rest(&rest, &lattice, *p));
    }
    inside
}

/// The affine map of a cage move (`out` = 12 doubles, row-major 3x4) when the lattice
/// `cage_points` is an affine image of the rest lattice. Returns 1 (affine, `out`
/// written), 0 (not affine), or negative on bad input.
/// # Safety
/// `frame` 12 doubles, `shape` 6 values, `cage_points` point_count triples, `out` 12 doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cage_affine(
    frame: *const f64,
    shape: *const u64,
    cage_points: *const f64,
    out: *mut f64,
) -> i32 {
    if frame.is_null() || shape.is_null() || cage_points.is_null() || out.is_null() {
        return ERR_NULL;
    }
    let Some(cage) = read_cage(frame, shape) else {
        return ERR_INPUT;
    };
    let Some(lattice) = read_points(cage_points, cage.point_count()) else {
        return ERR_INPUT;
    };
    let Some(m) = cage.affine_map(&lattice) else {
        return 0;
    };
    let Some(slot) = crate::checked_slice_mut(out, 12) else {
        return ERR_NULL;
    };
    for (chunk, row) in slot.chunks_exact_mut(4).zip(&m) {
        chunk.copy_from_slice(row);
    }
    1
}

/// How many of `count` points lie in the cage's active domain, or negative.
/// # Safety
/// `frame` 12 doubles, `shape` 6 values, `points` `count` triples.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cage_inside_count(
    frame: *const f64,
    shape: *const u64,
    points: *const f64,
    count: usize,
) -> i64 {
    if frame.is_null() || shape.is_null() {
        return i64::from(ERR_NULL);
    }
    if count > 10_000_000 || (count > 0 && points.is_null()) {
        return i64::from(ERR_INPUT);
    }
    let Some(cage) = read_cage(frame, shape) else {
        return i64::from(ERR_INPUT);
    };
    let Some(input) = read_points(points, count) else {
        return i64::from(ERR_INPUT);
    };
    input.iter().filter(|p| cage.local(**p).is_some()).count() as i64
}

/// The BoundingBox controller frame around `count` points in `plane_axes` (9 doubles).
/// `requested_shape` = degrees then counts (6 values). Writes `out_frame` (12 doubles)
/// and `out_shape` (6 values) and returns 0, or negative: -4 no extent, -5 a direction
/// needs at least 2 points, -2 bad input, -1 null.
/// # Safety
/// `points` holds `count` triples; the other buffers their declared sizes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cage_bounding_frame(
    points: *const f64,
    count: usize,
    plane_axes: *const f64,
    requested_shape: *const u64,
    out_frame: *mut f64,
    out_shape: *mut u64,
) -> i32 {
    if points.is_null()
        || plane_axes.is_null()
        || requested_shape.is_null()
        || out_frame.is_null()
        || out_shape.is_null()
    {
        return ERR_NULL;
    }
    if count == 0 || count > 10_000_000 {
        return ERR_INPUT;
    }
    let (Some(input), Some(plane), Some(shape)) = (
        read_points(points, count),
        crate::checked_slice(plane_axes, 9),
        crate::checked_slice(requested_shape, 6),
    ) else {
        return ERR_INPUT;
    };
    let mut sizes = [0usize; 6];
    for (slot, value) in sizes.iter_mut().zip(shape) {
        let Ok(v) = usize::try_from(*value) else {
            return ERR_INPUT;
        };
        *slot = v;
    }
    let axes = [
        [plane[0], plane[1], plane[2]],
        [plane[3], plane[4], plane[5]],
        [plane[6], plane[7], plane[8]],
    ];
    let cage = match Cage::bounding(
        &input,
        axes,
        [sizes[0], sizes[1], sizes[2]],
        [sizes[3], sizes[4], sizes[5]],
    ) {
        Ok(cage) => cage,
        Err(code) => return code,
    };
    let (Some(f), Some(s)) = (
        crate::checked_slice_mut(out_frame, 12),
        crate::checked_slice_mut(out_shape, 6),
    ) else {
        return ERR_NULL;
    };
    f[..3].copy_from_slice(&cage.origin);
    for d in 0..3 {
        f[3 + 3 * d..6 + 3 * d].copy_from_slice(&cage.axes[d]);
        s[d] = cage.degrees[d] as u64;
        s[3 + d] = cage.counts[d] as u64;
    }
    0
}

fn spans_overlap(a_ptr: usize, a_bytes: usize, b_ptr: usize, b_bytes: usize) -> bool {
    if a_bytes == 0 || b_bytes == 0 {
        return false;
    }
    let Some(a_end) = a_ptr.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_ptr.checked_add(b_bytes) else {
        return true;
    };
    a_ptr < b_end && b_ptr < a_end
}

/// Build a validated cage frame and shape for a Line (1, true 1D `nx x 1 x 1`),
/// Rectangle (2, true 2D `nx x ny x 1`), or Box (3, 3D `nx x ny x nz`) controller.
///
/// - `spec`: 7 doubles `[p0_x, p0_y, p0_z, p1_x, p1_y, p1_z, height]`.
/// - `plane_axes`: 9 doubles `[xaxis(3), yaxis(3), zaxis(3)]` (active CPlane for Rectangle/Box).
/// - `requested_shape`: 6 u64s `[deg_x, deg_y, deg_z, cnt_x, cnt_y, cnt_z]`.
/// - `out_frame`: caller buffer of at least 12 `f64`s (`[origin, axis0, axis1, axis2]`).
/// - `out_shape`: caller buffer of at least 6 `u64`s (`[deg0..2, cnt0..2]`).
///
/// Returns `0` on success, `ERR_NULL` (-1) for null/invalid/overlapping pointers,
/// `ERR_INPUT` (-2) for invalid inputs or degenerate geometry, or `ERR_SHORT_BUFFER` (-3)
/// when `out_frame_cap < 12` or `out_shape_cap < 6`.
/// # Safety
/// Buffers must be valid for their declared capacities and non-overlapping with outputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cage_controller_frame(
    controller_kind: u32,
    spec: *const f64,
    plane_axes: *const f64,
    requested_shape: *const u64,
    out_frame: *mut f64,
    out_frame_cap: usize,
    out_shape: *mut u64,
    out_shape_cap: usize,
) -> i32 {
    if spec.is_null()
        || plane_axes.is_null()
        || requested_shape.is_null()
        || out_frame.is_null()
        || out_shape.is_null()
    {
        return ERR_NULL;
    }
    if out_frame_cap < 12 || out_shape_cap < 6 {
        return ERR_SHORT_BUFFER;
    }
    if !crate::raw_span_is_valid(out_frame.cast_const(), 12)
        || !crate::raw_span_is_valid(out_shape.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let f64_size = std::mem::size_of::<f64>();
    let u64_size = std::mem::size_of::<u64>();
    let out_f_addr = out_frame as usize;
    let out_f_bytes = 12 * f64_size;
    let out_s_addr = out_shape as usize;
    let out_s_bytes = 6 * u64_size;
    let inputs = [
        (spec as usize, 7 * f64_size),
        (plane_axes as usize, 9 * f64_size),
        (requested_shape as usize, 6 * u64_size),
    ];
    if spans_overlap(out_f_addr, out_f_bytes, out_s_addr, out_s_bytes)
        || inputs.iter().any(|&(ptr, bytes)| {
            spans_overlap(out_f_addr, out_f_bytes, ptr, bytes)
                || spans_overlap(out_s_addr, out_s_bytes, ptr, bytes)
        })
    {
        return ERR_NULL;
    }

    let Some(spec_slice) = crate::checked_slice(spec, 7) else {
        return ERR_NULL;
    };
    let Some(plane_slice) = crate::checked_slice(plane_axes, 9) else {
        return ERR_NULL;
    };
    let Some(shape_slice) = crate::checked_slice(requested_shape, 6) else {
        return ERR_NULL;
    };
    let mut sizes = [0usize; 6];
    for (slot, value) in sizes.iter_mut().zip(shape_slice) {
        let Ok(v) = usize::try_from(*value) else {
            return ERR_INPUT;
        };
        *slot = v;
    }
    let degrees = [sizes[0], sizes[1], sizes[2]];
    let counts = [sizes[3], sizes[4], sizes[5]];
    let p0 = [spec_slice[0], spec_slice[1], spec_slice[2]];
    let p1 = [spec_slice[3], spec_slice[4], spec_slice[5]];
    let height = spec_slice[6];
    let axes = [
        [plane_slice[0], plane_slice[1], plane_slice[2]],
        [plane_slice[3], plane_slice[4], plane_slice[5]],
        [plane_slice[6], plane_slice[7], plane_slice[8]],
    ];

    let cage = match controller_kind {
        CONTROLLER_LINE => Cage::from_line(p0, p1, degrees[0], counts[0]),
        CONTROLLER_RECTANGLE => Cage::from_rectangle(
            p0,
            p1,
            axes,
            [degrees[0], degrees[1]],
            [counts[0], counts[1]],
        ),
        CONTROLLER_BOX => Cage::from_box(p0, p1, height, axes, degrees, counts),
        _ => None,
    };

    let Some(cage) = cage else {
        return ERR_INPUT;
    };

    let frame_vals = [
        cage.origin[0],
        cage.origin[1],
        cage.origin[2],
        cage.axes[0][0],
        cage.axes[0][1],
        cage.axes[0][2],
        cage.axes[1][0],
        cage.axes[1][1],
        cage.axes[1][2],
        cage.axes[2][0],
        cage.axes[2][1],
        cage.axes[2][2],
    ];
    let shape_vals = [
        cage.degrees[0] as u64,
        cage.degrees[1] as u64,
        cage.degrees[2] as u64,
        cage.counts[0] as u64,
        cage.counts[1] as u64,
        cage.counts[2] as u64,
    ];
    let out_f = std::slice::from_raw_parts_mut(out_frame.cast::<std::mem::MaybeUninit<f64>>(), 12);
    for (dst, src) in out_f.iter_mut().zip(frame_vals) {
        dst.write(src);
    }
    let out_s = std::slice::from_raw_parts_mut(out_shape.cast::<std::mem::MaybeUninit<u64>>(), 6);
    for (dst, src) in out_s.iter_mut().zip(shape_vals) {
        dst.write(src);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MEASURED (reference Global region, Box 0..10 control 4x4x4 degree 3): raising the
    /// x = 10 face by 3 moves (x, 5, 5) by 3 (x / 10)^3 inside AND outside the box.
    #[test]
    fn global_region_extrapolates_the_cage_polynomial() {
        let cage = Cage::new(
            [0.0; 3],
            [[10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0]],
            [3; 3],
            [4; 3],
        )
        .unwrap();
        let mut lat = cage.rest_points();
        for k in 0..4 {
            for j in 0..4 {
                lat[cage.index(3, j, k)][2] += 3.0;
            }
        }
        for (x, dz) in [(20.0, 24.0), (-5.0, -0.375), (5.0, 0.375), (11.0, 3.993)] {
            let q = cage.deform_extrapolated(&lat, [x, 5.0, 5.0]);
            assert!((q[2] - 5.0 - dz).abs() < 1e-9, "x={x}: {q:?}");
            assert!(
                (q[0] - x).abs() < 1e-9 && (q[1] - 5.0).abs() < 1e-9,
                "{q:?}"
            );
        }
        // Inside it is exactly `deform`; outside `deform` leaves the point alone.
        let inside = [3.0, 2.0, 7.0];
        assert_eq!(
            cage.deform_extrapolated(&lat, inside),
            cage.deform(&lat, inside)
        );
        assert_eq!(cage.deform(&lat, [20.0, 5.0, 5.0]), [20.0, 5.0, 5.0]);
    }

    fn apply(m: &[[f64; 4]; 3], p: [f64; 3]) -> [f64; 3] {
        let mut out = [0.0; 3];
        for r in 0..3 {
            out[r] = m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3];
        }
        out
    }

    fn affine_lattice(cage: &Cage, m: &[[f64; 4]; 3]) -> Vec<[f64; 3]> {
        cage.rest_points().iter().map(|p| apply(m, *p)).collect()
    }

    fn assert_map_matches_deform(cage: &Cage, lattice: &[[f64; 3]], m: &[[f64; 4]; 3]) {
        for p in samples() {
            if cage.local(p).is_none() {
                continue;
            }
            let want = cage.deform(lattice, p);
            let got = apply(m, p);
            for c in 0..3 {
                assert!(
                    (want[c] - got[c]).abs() < 1e-11,
                    "{p:?}: {want:?} vs {got:?}"
                );
            }
        }
    }

    #[test]
    fn an_affine_cage_move_is_detected_and_equals_the_deformation() {
        // shear + non-uniform scale + rotation-ish + translation
        let m = [
            [1.5, 0.2, 0.0, 3.0],
            [-0.3, 0.9, 0.1, -1.0],
            [0.0, 0.4, 2.0, 0.5],
        ];
        for (degrees, counts) in [
            ([1, 1, 1], [2, 2, 2]),
            ([3, 3, 3], [4, 4, 4]),
            ([2, 3, 1], [4, 5, 3]),
        ] {
            let cage = unit_cage(degrees, counts);
            let lattice = affine_lattice(&cage, &m);
            let got = cage
                .affine_map(&lattice)
                .expect("affine move must be detected");
            for r in 0..3 {
                for c in 0..4 {
                    assert!((got[r][c] - m[r][c]).abs() < 1e-12, "{got:?}");
                }
            }
            assert_map_matches_deform(&cage, &lattice, &got);
        }
    }

    #[test]
    fn bounding_frame_in_world_and_cplane() {
        let pts = [[1.0, -1.0, 2.0], [9.0, 7.0, 6.0], [5.0, 3.0, 4.0]];
        let world = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let c = Cage::bounding(&pts, world, [3, 3, 3], [4, 4, 4]).unwrap();
        assert_eq!(c.origin, [1.0, -1.0, 2.0]);
        assert_eq!(c.axes, [[8.0, 0.0, 0.0], [0.0, 8.0, 0.0], [0.0, 0.0, 4.0]]);
        // a flat captive collapses that direction to one point, degree 0
        let flat = [[0.0, 0.0, 2.0], [4.0, 3.0, 2.0]];
        let c = Cage::bounding(&flat, world, [3, 3, 3], [4, 4, 4]).unwrap();
        assert_eq!((c.counts, c.degrees), ([4, 4, 1], [3, 3, 0]));
        assert_eq!(c.axes[2], [0.0; 3]);
        // degree clamps to count - 1
        let c = Cage::bounding(&pts, world, [3, 3, 3], [2, 3, 4]).unwrap();
        assert_eq!(c.degrees, [1, 2, 3]);
        // a CPlane rotated 90 degrees about Z: its X is world Y
        let rot = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let c = Cage::bounding(&pts, rot, [1, 1, 1], [2, 2, 2]).unwrap();
        for p in &pts {
            assert!(c.local(*p).is_some(), "{p:?} must be inside");
        }
        assert_eq!(c.axes[0], [0.0, 8.0, 0.0]);
        assert_eq!(c.axes[1], [-8.0, 0.0, 0.0]);
        assert_eq!(
            Cage::bounding(&[[1.0, 1.0, 1.0]], world, [3, 3, 3], [4, 4, 4]).err(),
            Some(ERR_NO_EXTENT)
        );
        assert_eq!(
            Cage::bounding(&pts, world, [3, 3, 3], [1, 4, 4]).err(),
            Some(ERR_COUNT)
        );
        let skew = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(
            Cage::bounding(&pts, skew, [3, 3, 3], [4, 4, 4]).err(),
            Some(ERR_INPUT)
        );
        let flat_pts: Vec<f64> = pts.iter().flatten().copied().collect();
        let axes: Vec<f64> = world.iter().flatten().copied().collect();
        let shape = [3u64, 3, 3, 4, 4, 4];
        let (mut f, mut s) = ([0.0; 12], [0u64; 6]);
        let rc = unsafe {
            narwhal_pure_core_cage_bounding_frame(
                flat_pts.as_ptr(),
                3,
                axes.as_ptr(),
                shape.as_ptr(),
                f.as_mut_ptr(),
                s.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(&f[..6], &[1.0, -1.0, 2.0, 8.0, 0.0, 0.0]);
        assert_eq!(s, [3, 3, 3, 4, 4, 4]);
    }

    #[test]
    fn the_rest_lattice_is_the_identity_map() {
        let cage = unit_cage([3, 3, 3], [4, 4, 4]);
        let m = cage.affine_map(&cage.rest_points()).unwrap();
        assert_eq!(
            m,
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0]
            ]
        );
    }

    #[test]
    fn one_moved_cage_point_is_not_affine() {
        for (degrees, counts) in [([1, 1, 1], [2, 2, 2]), ([3, 3, 3], [4, 4, 4])] {
            let cage = unit_cage(degrees, counts);
            for idx in 0..cage.point_count() {
                let mut lattice = cage.rest_points();
                lattice[idx][2] += 1e-6;
                assert!(cage.affine_map(&lattice).is_none(), "point {idx}");
            }
        }
    }

    #[test]
    fn a_collapsed_cage_is_not_offered_as_an_affine_map() {
        let cage = unit_cage([1, 1, 1], [2, 2, 2]);
        let flat = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 3.0],
        ];
        assert!(cage.affine_map(&affine_lattice(&cage, &flat)).is_none());
    }

    #[test]
    fn flat_controllers_report_their_displacement_form_map() {
        let line = Cage::from_line([1.0, 0.0, 0.0], [9.0, 0.0, 0.0], 3, 4).unwrap();
        // every line point lifted in Z proportional to x: displacement affine in u
        let lattice: Vec<[f64; 3]> = line
            .rest_points()
            .iter()
            .map(|p| [p[0], p[1], p[2] + 0.5 * (p[0] - 1.0)])
            .collect();
        let m = line.affine_map(&lattice).expect("affine line move");
        assert_map_matches_deform(&line, &lattice, &m);
        let p = [5.0, 7.0, -2.0];
        let want = line.deform(&lattice, p);
        let got = apply(&m, p);
        for c in 0..3 {
            assert!((want[c] - got[c]).abs() < 1e-12);
        }
        let mut bent = lattice.clone();
        bent[1][2] += 0.25;
        assert!(line.affine_map(&bent).is_none());
    }

    #[test]
    fn affine_and_inside_count_abi() {
        let cage = unit_cage([1, 1, 1], [2, 2, 2]);
        let frame: Vec<f64> = cage
            .origin
            .iter()
            .chain(cage.axes.iter().flatten())
            .copied()
            .collect();
        let shape: Vec<u64> = [1u64, 1, 1, 2, 2, 2].to_vec();
        let lattice: Vec<f64> = cage
            .rest_points()
            .iter()
            .flat_map(|p| [p[0] + 1.0, p[1], p[2]])
            .collect();
        let mut out = [0.0; 12];
        let rc = unsafe {
            narwhal_pure_core_cage_affine(
                frame.as_ptr(),
                shape.as_ptr(),
                lattice.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 1);
        assert_eq!(out[3], 1.0);
        let mut bent = lattice.clone();
        bent[5] += 2.0;
        let mut out2 = [7.0; 12];
        let rc = unsafe {
            narwhal_pure_core_cage_affine(
                frame.as_ptr(),
                shape.as_ptr(),
                bent.as_ptr(),
                out2.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(
            out2, [7.0; 12],
            "a non-affine move must not write the output"
        );
        let rc = unsafe {
            narwhal_pure_core_cage_affine(
                std::ptr::null(),
                shape.as_ptr(),
                lattice.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_NULL);
        let pts = [1.0, 2.0, 3.0, 11.0, 6.0, 9.0, 11.5, 2.0, 3.0];
        let n = unsafe {
            narwhal_pure_core_cage_inside_count(frame.as_ptr(), shape.as_ptr(), pts.as_ptr(), 3)
        };
        assert_eq!(n, 2);
        let nan = [f64::NAN, 0.0, 0.0];
        let n = unsafe {
            narwhal_pure_core_cage_inside_count(frame.as_ptr(), shape.as_ptr(), nan.as_ptr(), 1)
        };
        assert_eq!(n, i64::from(ERR_INPUT));
    }

    fn unit_cage(degrees: [usize; 3], counts: [usize; 3]) -> Cage {
        Cage::new(
            [1.0, 2.0, 3.0],
            [[10.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0, 0.0, 6.0]],
            degrees,
            counts,
        )
        .unwrap()
    }

    fn samples() -> Vec<[f64; 3]> {
        let mut v = Vec::new();
        for a in 0..=4 {
            for b in 0..=3 {
                for c in 0..=2 {
                    v.push([
                        1.0 + 2.5 * a as f64,
                        2.0 + 4.0 * b as f64 / 3.0,
                        3.0 + 3.0 * c as f64,
                    ]);
                }
            }
        }
        v
    }

    #[test]
    fn an_unmoved_cage_is_the_identity_for_every_degree() {
        for (degrees, counts) in [
            ([1, 1, 1], [2, 2, 2]),
            ([2, 3, 1], [4, 5, 3]),
            ([3, 3, 3], [4, 6, 5]),
        ] {
            let cage = unit_cage(degrees, counts);
            let rest = cage.rest_points();
            for p in samples() {
                let q = cage.deform(&rest, p);
                for c in 0..3 {
                    assert!(
                        (p[c] - q[c]).abs() < 1e-12,
                        "{degrees:?} {counts:?} {p:?} -> {q:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn moving_every_cage_point_translates_the_captive() {
        let cage = unit_cage([2, 2, 2], [3, 4, 3]);
        let moved: Vec<[f64; 3]> = cage
            .rest_points()
            .iter()
            .map(|p| [p[0] + 1.5, p[1] - 2.0, p[2] + 0.25])
            .collect();
        for p in samples() {
            let q = cage.deform(&moved, p);
            assert!((q[0] - p[0] - 1.5).abs() < 1e-12 && (q[1] - p[1] + 2.0).abs() < 1e-12);
            assert!((q[2] - p[2] - 0.25).abs() < 1e-12);
        }
    }

    #[test]
    fn moving_one_corner_moves_only_points_it_influences() {
        let cage = unit_cage([1, 1, 1], [2, 2, 2]);
        let mut moved = cage.rest_points();
        let corner = cage.index(1, 1, 1);
        moved[corner][2] += 6.0;
        // Trilinear: the far corner (u,v,w)=(1,1,1) rises by 6, the near corner not at
        // all, and the centre by 6 * 1/8.
        let far = cage.deform(&moved, [11.0, 6.0, 9.0]);
        let near = cage.deform(&moved, [1.0, 2.0, 3.0]);
        let centre = cage.deform(&moved, [6.0, 4.0, 6.0]);
        assert!((far[2] - 15.0).abs() < 1e-12 && (near[2] - 3.0).abs() < 1e-12);
        assert!((centre[2] - 6.75).abs() < 1e-12);
    }

    #[test]
    fn points_outside_the_box_are_left_alone() {
        let cage = unit_cage([1, 1, 1], [2, 2, 2]);
        let moved: Vec<[f64; 3]> = cage
            .rest_points()
            .iter()
            .map(|p| [p[0] + 5.0, p[1], p[2]])
            .collect();
        assert_eq!(cage.deform(&moved, [50.0, 3.0, 4.0]), [50.0, 3.0, 4.0]);
    }

    #[test]
    fn a_flat_cage_needs_one_point_across_its_thickness() {
        let flat = [[10.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0, 0.0, 0.0]];
        assert!(Cage::new([0.0; 3], flat, [1, 1, 0], [2, 2, 1]).is_some());
        assert!(Cage::new([0.0; 3], flat, [1, 1, 1], [2, 2, 2]).is_none());
        let skew = [[10.0, 0.0, 0.0], [1.0, 4.0, 0.0], [0.0, 0.0, 6.0]];
        assert!(Cage::new([0.0; 3], skew, [1, 1, 1], [2, 2, 2]).is_none());
        assert!(Cage::new([0.0; 3], flat, [2, 1, 0], [2, 2, 1]).is_none());
    }

    #[test]
    fn nonzero_axes_require_positive_degree_and_multiple_points() {
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for d in 0..3 {
            let mut degrees = [1; 3];
            degrees[d] = 0;
            assert!(Cage::new([0.0; 3], axes, degrees, [2; 3]).is_none());
            let mut counts = [2; 3];
            counts[d] = 1;
            assert!(Cage::new([0.0; 3], axes, degrees, counts).is_none());
        }
    }

    #[test]
    fn squared_axis_lengths_must_be_finite_and_nonzero_unless_flat() {
        for magnitude in [1e200, 1e-200] {
            let axes = [[magnitude, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            assert!(Cage::new([0.0; 3], axes, [1; 3], [2; 3]).is_none());
            assert!(Cage::new([0.0; 3], axes, [0, 1, 1], [1, 2, 2]).is_none());
        }
    }

    #[test]
    fn flat_cages_preserve_identity_and_translation_in_their_plane() {
        let cage = Cage::new(
            [1.0, 2.0, 3.0],
            [[10.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0; 3]],
            [2, 1, 0],
            [4, 2, 1],
        )
        .unwrap();
        let rest = cage.rest_points();
        let moved: Vec<_> = rest
            .iter()
            .map(|p| [p[0] + 2.0, p[1], p[2] + 5.0])
            .collect();
        for point in [[1.0, 2.0, 3.0], [4.25, 3.5, 3.0], [11.0, 6.0, 3.0]] {
            let identity = cage.deform(&rest, point);
            let translated = cage.deform(&moved, point);
            for c in 0..3 {
                assert!((identity[c] - point[c]).abs() < 1e-12);
                let delta = [2.0, 0.0, 5.0][c];
                assert!((translated[c] - point[c] - delta).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn invalid_identity_frames_are_refused_by_both_abi_entries() {
        for (length, degree, count) in [(1.0, 0, 2), (1.0, 0, 1), (1e200, 1, 2)] {
            let frame = [
                0.0, 0.0, 0.0, length, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0,
            ];
            let shape = [degree, 1, 1, count, 2, 2];
            let lattice = [0.0; 24];
            let point = [0.5; 3];
            let mut out = [123.0; 24];
            unsafe {
                assert_eq!(
                    narwhal_pure_core_cage_rest_points(
                        frame.as_ptr(),
                        shape.as_ptr(),
                        out.as_mut_ptr(),
                        out.len()
                    ),
                    i64::from(ERR_INPUT)
                );
                assert_eq!(
                    narwhal_pure_core_cage_deform(
                        frame.as_ptr(),
                        shape.as_ptr(),
                        lattice.as_ptr(),
                        point.as_ptr(),
                        1,
                        out.as_mut_ptr()
                    ),
                    i64::from(ERR_INPUT)
                );
            }
            assert_eq!(out, [123.0; 24]);
        }
    }

    #[test]
    fn abi_round_trips_the_identity() {
        let frame = [1.0, 2.0, 3.0, 10.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 6.0];
        let shape = [2u64, 2, 1, 3, 4, 2];
        let mut rest = vec![0.0; 3 * 24];
        let points = [3.0, 3.0, 4.0, 100.0, 0.0, 0.0];
        let mut out = [0.0; 6];
        unsafe {
            let n = narwhal_pure_core_cage_rest_points(
                frame.as_ptr(),
                shape.as_ptr(),
                rest.as_mut_ptr(),
                rest.len(),
            );
            assert_eq!(n, 24);
            let inside = narwhal_pure_core_cage_deform(
                frame.as_ptr(),
                shape.as_ptr(),
                rest.as_ptr(),
                points.as_ptr(),
                2,
                out.as_mut_ptr(),
            );
            assert_eq!(inside, 1);
            assert_eq!(
                narwhal_pure_core_cage_rest_points(
                    frame.as_ptr(),
                    shape.as_ptr(),
                    std::ptr::null_mut(),
                    0
                ),
                i64::from(ERR_NULL)
            );
        }
        for c in 0..6 {
            assert!((out[c] - points[c]).abs() < 1e-12);
        }
    }

    const WORLD_TOP: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    #[test]
    fn line_controller_is_true_1d_and_preserves_3d_captive_offsets() {
        // True 1D cubic line: only 4 cage points, degrees = [3, 0, 0], counts = [4, 1, 1].
        let line_cubic = Cage::from_line([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], 3, 4).unwrap();
        assert_eq!(line_cubic.counts, [4, 1, 1]);
        assert_eq!(line_cubic.degrees, [3, 0, 0]);
        let rest_cubic = line_cubic.rest_points();
        assert_eq!(rest_cubic.len(), 4);

        // Genuinely 3D captive points: nonzero extent in BOTH perpendicular directions (Y and Z).
        let pts3d = [
            [0.0, -2.5, 1.25],
            [2.5, 4.0, -3.5],
            [5.0, -1.75, 6.0],
            [7.5, 3.25, -2.0],
            [10.0, 1.5, 4.5],
        ];
        // Rest identity: q == q_rest => p' == p to machine precision for arbitrary 3D points.
        for p in pts3d {
            let q = line_cubic.deform(&rest_cubic, p);
            for c in 0..3 {
                assert!(
                    (q[c] - p[c]).abs() < 1e-14,
                    "rest identity failed for {p:?}: {q:?}"
                );
            }
        }

        // Cubic basis closed form: lifting q[1] by (0, 2, 8) moves p by B_1(u) * (0, 2, 8)
        // where B_1(u) = 3 u (1 - u)^2, preserving exact perpendicular offsets (y, z).
        let mut moved_cubic = rest_cubic.clone();
        moved_cubic[1][1] += 2.0;
        moved_cubic[1][2] += 8.0;
        for p in pts3d {
            let u = p[0] / 10.0;
            let b1 = 3.0 * u * (1.0 - u) * (1.0 - u);
            let q = line_cubic.deform(&moved_cubic, p);
            assert!((q[0] - p[0]).abs() < 1e-12);
            assert!((q[1] - (p[1] + 2.0 * b1)).abs() < 1e-12);
            assert!((q[2] - (p[2] + 8.0 * b1)).abs() < 1e-12);
        }
        // Points outside u in [0, 1] are left unchanged.
        assert_eq!(
            line_cubic.deform(&moved_cubic, [12.0, 3.0, -4.0]),
            [12.0, 3.0, -4.0]
        );
        assert_eq!(
            line_cubic.deform(&moved_cubic, [-1.0, 3.0, -4.0]),
            [-1.0, 3.0, -4.0]
        );

        // Oblique 3D line (1, 2, 3) -> (7, 10, 3) (length 10, dir (0.6, 0.8, 0)) with 3D point
        // offset in both perpendicular directions: (-0.8, 0.6, 0) by +3.0 and (0, 0, 1) by -5.0.
        // At u = 0.25: p = (1,2,3) + 2.5*(0.6,0.8,0) + 3*(-0.8,0.6,0) + (0,0,-5) = (0.1, 5.8, -2.0).
        let oblique = Cage::from_line([1.0, 2.0, 3.0], [7.0, 10.0, 3.0], 1, 2).unwrap();
        assert_eq!(oblique.counts, [2, 1, 1]);
        assert_eq!(oblique.degrees, [1, 0, 0]);
        let mut moved_ob = oblique.rest_points();
        assert_eq!(moved_ob.len(), 2);
        moved_ob[1] = [
            moved_ob[1][0] + 4.0,
            moved_ob[1][1] - 8.0,
            moved_ob[1][2] + 12.0,
        ];
        let p_ob = [0.1, 5.8, -2.0];
        let q_ob = oblique.deform(&moved_ob, p_ob);
        assert!((q_ob[0] - (0.1 + 1.0)).abs() < 1e-12);
        assert!((q_ob[1] - (5.8 - 2.0)).abs() < 1e-12);
        assert!((q_ob[2] - (-2.0 + 3.0)).abs() < 1e-12);

        // Degenerate coincident endpoints or invalid count/degree refused.
        assert!(Cage::from_line([1.0, 1.0, 1.0], [1.0, 1.0, 1.0], 1, 2).is_none());
        assert!(Cage::from_line([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], 0, 2).is_none());
        assert!(Cage::from_line([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1, 1).is_none());
    }

    #[test]
    fn rectangle_controller_is_true_2d_and_preserves_3d_captive_z_offsets() {
        // Reversed corners canonicalize to positive axes; true 2D lattice (2 x 2 x 1, 4 points).
        let rect =
            Cage::from_rectangle([10.0, 8.0, 0.0], [2.0, 2.0, 0.0], WORLD_TOP, [1, 1], [2, 2])
                .unwrap();
        assert_eq!(rect.origin, [2.0, 2.0, 0.0]);
        assert_eq!(rect.axes, [[8.0, 0.0, 0.0], [0.0, 6.0, 0.0], [0.0; 3]]);
        assert_eq!(rect.counts, [2, 2, 1]);
        assert_eq!(rect.degrees, [1, 1, 0]);
        let rest = rect.rest_points();
        assert_eq!(rest.len(), 4);

        // Genuinely 3D captives spanning X, Y, AND both positive and negative Z offsets.
        let pts3d = [
            [4.0, 6.5, -3.25], // u=0.25, v=0.75, z=-3.25
            [6.0, 5.0, 4.5],   // u=0.50, v=0.50, z=+4.5
            [8.0, 3.5, 1.75],  // u=0.75, v=0.25, z=+1.75
        ];
        // Rest identity: exact for arbitrary 3D points regardless of Z offset.
        for p in pts3d {
            let q = rect.deform(&rest, p);
            for c in 0..3 {
                assert!((q[c] - p[c]).abs() < 1e-14);
            }
        }

        // Lift corner (1, 0, 0) (index 1) by (0, 0, +8) so swapping u and v fails:
        // p' = (x, y, z + 8 * u * (1 - v)), preserving exact out-of-plane z offset.
        let mut moved = rest.clone();
        moved[rect.index(1, 0, 0)][2] += 8.0;
        for p in pts3d {
            let u = (p[0] - 2.0) / 8.0;
            let v = (p[1] - 2.0) / 6.0;
            let q = rect.deform(&moved, p);
            assert!((q[0] - p[0]).abs() < 1e-12);
            assert!((q[1] - p[1]).abs() < 1e-12);
            assert!((q[2] - (p[2] + 8.0 * u * (1.0 - v))).abs() < 1e-12);
        }
        // Outside rectangle footprint stays untouched.
        assert_eq!(rect.deform(&moved, [20.0, 5.0, 4.5]), [20.0, 5.0, 4.5]);

        // Bicubic 4 x 4 x 1 rectangle has only 16 cage points (not 64) and preserves 3D Z offsets.
        let rect_cubic =
            Cage::from_rectangle([0.0, 0.0, 0.0], [8.0, 8.0, 0.0], WORLD_TOP, [3, 3], [4, 4])
                .unwrap();
        assert_eq!(rect_cubic.counts, [4, 4, 1]);
        assert_eq!(rect_cubic.degrees, [3, 3, 0]);
        let mut moved_c = rect_cubic.rest_points();
        assert_eq!(moved_c.len(), 16);
        moved_c[rect_cubic.index(1, 1, 0)][2] += 8.0;
        // At (u=0.5, v=0.5, z=-7.25): B_1(0.5) = 0.375 -> dz = 8 * 0.375^2 = 1.125.
        let q_c = rect_cubic.deform(&moved_c, [4.0, 4.0, -7.25]);
        assert!((q_c[0] - 4.0).abs() < 1e-12);
        assert!((q_c[1] - 4.0).abs() < 1e-12);
        assert!((q_c[2] - (-7.25 + 1.125)).abs() < 1e-12);

        // Front CPlane (x=+X, y=+Z, z=-Y) with 3D captive offset along CPlane normal (Y = -3.0).
        let front = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
        let rect_front =
            Cage::from_rectangle([0.0, 0.0, 0.0], [8.0, 0.0, 6.0], front, [1, 1], [2, 2]).unwrap();
        assert_eq!(rect_front.counts, [2, 2, 1]);
        let rest_f = rect_front.rest_points();
        let p_front_3d = [2.0, -3.0, 4.5]; // u=0.25, v=0.75, normal offset Y=-3.0
        assert_eq!(rect_front.deform(&rest_f, p_front_3d), p_front_3d);
        let mut moved_f = rest_f;
        moved_f[rect_front.index(1, 1, 0)][1] += 16.0;
        let q_f = rect_front.deform(&moved_f, p_front_3d);
        assert!((q_f[0] - 2.0).abs() < 1e-12);
        assert!((q_f[1] - (-3.0 + 16.0 * 0.25 * 0.75)).abs() < 1e-12);
        assert!((q_f[2] - 4.5).abs() < 1e-12);

        // Zero width or length refused.
        assert!(
            Cage::from_rectangle([0.0, 0.0, 0.0], [0.0, 5.0, 0.0], WORLD_TOP, [1, 1], [2, 2])
                .is_none()
        );
    }

    #[test]
    fn box_controller_handles_signed_height_and_cplanes() {
        let bx = Cage::from_box(
            [10.0, 6.0, 5.0],
            [2.0, 2.0, 5.0],
            -4.0,
            WORLD_TOP,
            [1, 1, 1],
            [2, 2, 2],
        )
        .unwrap();
        assert_eq!(bx.origin, [2.0, 2.0, 1.0]);
        assert_eq!(bx.axes, [[8.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0, 0.0, 4.0]]);
        let mut moved = bx.rest_points();
        moved[bx.index(1, 1, 1)][2] += 8.0;
        // Centre (6, 4, 3) has (u,v,w)=(0.5,0.5,0.5) -> rises by 8 * 1/8 = 1.0.
        let mid = bx.deform(&moved, [6.0, 4.0, 3.0]);
        assert!((mid[2] - 4.0).abs() < 1e-12);
        // Outside box stays untouched.
        assert_eq!(bx.deform(&moved, [6.0, 4.0, 20.0]), [6.0, 4.0, 20.0]);

        // Right CPlane: x = +Y, y = +Z, z = +X.
        let right = [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        let bx_r = Cage::from_box(
            [1.0, 0.0, 0.0],
            [1.0, 4.0, 6.0],
            3.0,
            right,
            [3, 3, 3],
            [4, 4, 4],
        )
        .unwrap();
        assert_eq!(bx_r.origin, [1.0, 0.0, 0.0]);
        assert_eq!(
            bx_r.axes,
            [[0.0, 4.0, 0.0], [0.0, 0.0, 6.0], [3.0, 0.0, 0.0]]
        );
        let rest_r = bx_r.rest_points();
        let q = bx_r.deform(&rest_r, [2.5, 2.0, 3.0]);
        for c in 0..3 {
            assert!((q[c] - [2.5, 2.0, 3.0][c]).abs() < 1e-12);
        }

        // Zero height or zero base side refused.
        assert!(Cage::from_box(
            [0.0, 0.0, 0.0],
            [4.0, 4.0, 0.0],
            0.0,
            WORLD_TOP,
            [1, 1, 1],
            [2, 2, 2]
        )
        .is_none());
        assert!(Cage::from_box(
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            2.0,
            WORLD_TOP,
            [1, 1, 1],
            [2, 2, 2]
        )
        .is_none());
    }

    #[test]
    fn controller_frame_abi_round_trips_and_enforces_soundness_guards() {
        let plane = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let req_shape = [3u64, 3, 3, 4, 4, 4];
        let mut out_frame = [99.0; 12];
        let mut out_shape = [99u64; 6];

        // Short buffer leaves outputs untouched.
        let box_spec = [0.0, 0.0, 0.0, 8.0, 8.0, 0.0, 4.0];
        unsafe {
            assert_eq!(
                narwhal_pure_core_cage_controller_frame(
                    CONTROLLER_BOX,
                    box_spec.as_ptr(),
                    plane.as_ptr(),
                    req_shape.as_ptr(),
                    out_frame.as_mut_ptr(),
                    11,
                    out_shape.as_mut_ptr(),
                    6,
                ),
                ERR_SHORT_BUFFER
            );
            assert_eq!(out_frame, [99.0; 12]);
            assert_eq!(out_shape, [99u64; 6]);

            // Overlapping output/input rejected.
            let mut aliased = [0.0; 12];
            assert_eq!(
                narwhal_pure_core_cage_controller_frame(
                    CONTROLLER_BOX,
                    aliased.as_ptr(),
                    plane.as_ptr(),
                    req_shape.as_ptr(),
                    aliased.as_mut_ptr(),
                    12,
                    out_shape.as_mut_ptr(),
                    6,
                ),
                ERR_NULL
            );

            // Unknown controller kind rejected without writing outputs.
            assert_eq!(
                narwhal_pure_core_cage_controller_frame(
                    99,
                    box_spec.as_ptr(),
                    plane.as_ptr(),
                    req_shape.as_ptr(),
                    out_frame.as_mut_ptr(),
                    12,
                    out_shape.as_mut_ptr(),
                    6,
                ),
                ERR_INPUT
            );
            assert_eq!(out_frame, [99.0; 12]);

            // Valid Line (1D), Rectangle (2D), and Box (3D) calls produce true 1D/2D/3D shapes.
            for (kind, spec, expected_shape) in [
                (
                    CONTROLLER_LINE,
                    [0.0, 0.0, 0.0, 8.0, 0.0, 0.0, 0.0],
                    [3u64, 0, 0, 4, 1, 1],
                ),
                (
                    CONTROLLER_RECTANGLE,
                    [0.0, 0.0, 0.0, 8.0, 8.0, 0.0, 0.0],
                    [3u64, 3, 0, 4, 4, 1],
                ),
                (CONTROLLER_BOX, box_spec, [3u64, 3, 3, 4, 4, 4]),
            ] {
                assert_eq!(
                    narwhal_pure_core_cage_controller_frame(
                        kind,
                        spec.as_ptr(),
                        plane.as_ptr(),
                        req_shape.as_ptr(),
                        out_frame.as_mut_ptr(),
                        12,
                        out_shape.as_mut_ptr(),
                        6,
                    ),
                    0
                );
                assert_eq!(out_shape, expected_shape);
                let total = (out_shape[3] * out_shape[4] * out_shape[5]) as usize;
                let mut rest = vec![0.0; total * 3];
                assert_eq!(
                    narwhal_pure_core_cage_rest_points(
                        out_frame.as_ptr(),
                        out_shape.as_ptr(),
                        rest.as_mut_ptr(),
                        rest.len(),
                    ),
                    total as i64
                );
            }
        }
    }

    #[test]
    fn line_1d_zero_axes_reload_round_trip_deforms_3d_captive() {
        // Construct a 1D Line cage via the controller ABI and verify its saved frame
        // has exact [0.0, 0.0, 0.0] perpendicular Y/Z axes and shape [3, 0, 0, 4, 1, 1].
        let plane = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let req_shape = [3u64, 3, 3, 4, 4, 4];
        let line_spec = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0];
        let mut saved_frame = [0.0; 12];
        let mut saved_shape = [0u64; 6];
        unsafe {
            assert_eq!(
                narwhal_pure_core_cage_controller_frame(
                    CONTROLLER_LINE,
                    line_spec.as_ptr(),
                    plane.as_ptr(),
                    req_shape.as_ptr(),
                    saved_frame.as_mut_ptr(),
                    12,
                    saved_shape.as_mut_ptr(),
                    6,
                ),
                0
            );
        }
        assert_eq!(&saved_frame[6..9], &[0.0, 0.0, 0.0]);
        assert_eq!(&saved_frame[9..12], &[0.0, 0.0, 0.0]);
        assert_eq!(saved_shape, [3, 0, 0, 4, 1, 1]);

        // Reload from saved frame + shape buffers via read_cage / C ABI:
        // must accept [0, 0, 0] Y/Z axes and treat 3D captives far off the line as inside.
        let mut rest = [0.0; 12];
        let reloaded = unsafe {
            let cage = read_cage(saved_frame.as_ptr(), saved_shape.as_ptr())
                .expect("read_cage must reload 1D Line cage with [0,0,0] Y/Z axes");
            assert_eq!(
                narwhal_pure_core_cage_rest_points(
                    saved_frame.as_ptr(),
                    saved_shape.as_ptr(),
                    rest.as_mut_ptr(),
                    rest.len(),
                ),
                4
            );
            cage
        };
        assert_eq!(reloaded.axes[1], [0.0, 0.0, 0.0]);
        assert_eq!(reloaded.axes[2], [0.0, 0.0, 0.0]);

        let mut moved = rest;
        // Move lattice point q[1] by (0, +2, +8).
        moved[3 + 1] += 2.0;
        moved[3 + 2] += 8.0;

        // 3D points far off the line in both Y and Z, plus one point outside u in [0, 1].
        let pts = [
            2.5, -7.5, 9.25, // u = 0.25 (inside)
            5.0, 11.0, -13.5, // u = 0.50 (inside)
            15.0, 1.0, 2.0, // u = 1.50 (outside)
        ];
        let mut out = [0.0; 9];
        let inside = unsafe {
            narwhal_pure_core_cage_deform(
                saved_frame.as_ptr(),
                saved_shape.as_ptr(),
                moved.as_ptr(),
                pts.as_ptr(),
                3,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(inside, 2, "both 3D points with u in [0,1] must be inside");
        for (i, u) in [(0, 0.25_f64), (1, 0.5_f64)] {
            let b1 = 3.0 * u * (1.0 - u) * (1.0 - u);
            assert!((out[3 * i] - pts[3 * i]).abs() < 1e-12);
            assert!((out[3 * i + 1] - (pts[3 * i + 1] + 2.0 * b1)).abs() < 1e-12);
            assert!((out[3 * i + 2] - (pts[3 * i + 2] + 8.0 * b1)).abs() < 1e-12);
        }
        assert_eq!(&out[6..9], &[15.0, 1.0, 2.0]);
    }

    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    fn fnv1a64_update(mut hash: u64, bytes: &[u8]) -> u64 {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash
    }

    fn fnv1a64(bytes: &[u8]) -> u64 {
        fnv1a64_update(FNV_OFFSET_BASIS, bytes)
    }

    #[derive(Clone, Copy, Debug)]
    struct MutationExperimentCase {
        name: &'static str,
        anchor: Option<&'static str>,
        replacement: Option<&'static str>,
        expected_pass: bool,
    }

    const MUTATION_EXPERIMENT_SCHEMA: &str =
        "cage_rust_mutations_v1:name|anchor|replacement|expected_pass";
    const MUTATION_EXPERIMENT_COUNT: usize = 5;
    const MUTATION_EXPERIMENT_CASES: [MutationExperimentCase; MUTATION_EXPERIMENT_COUNT] = [
        MutationExperimentCase {
            name: "baseline",
            anchor: None,
            replacement: None,
            expected_pass: true,
        },
        MutationExperimentCase {
            name: "positive degree",
            anchor: Some("length2 == 0.0 || degrees[d] == 0"),
            replacement: Some("length2 == 0.0"),
            expected_pass: false,
        },
        MutationExperimentCase {
            name: "finite squared length",
            anchor: Some("!length2.is_finite()"),
            replacement: Some("false"),
            expected_pass: false,
        },
        MutationExperimentCase {
            name: "underflowed nonzero axis",
            anchor: Some("length2 == 0.0 || degrees[d] == 0"),
            replacement: Some("degrees[d] == 0"),
            expected_pass: false,
        },
        MutationExperimentCase {
            name: "restored",
            anchor: None,
            replacement: None,
            expected_pass: true,
        },
    ];
    const MUTATION_EXPERIMENT_PINNED_HASH: u64 = 0xfff0_2994_22ba_546e;

    fn hash_mutation_fixture(cases: &[MutationExperimentCase]) -> u64 {
        let mut h = FNV_OFFSET_BASIS;
        h = fnv1a64_update(h, MUTATION_EXPERIMENT_SCHEMA.as_bytes());
        h = fnv1a64_update(h, &(cases.len() as u64).to_le_bytes());
        for case in cases {
            h = fnv1a64_update(h, b"\x1e");
            h = fnv1a64_update(h, case.name.as_bytes());
            h = fnv1a64_update(h, b"\x1f");
            h = fnv1a64_update(h, case.anchor.unwrap_or("").as_bytes());
            h = fnv1a64_update(h, b"\x1f");
            h = fnv1a64_update(h, case.replacement.unwrap_or("").as_bytes());
            h = fnv1a64_update(h, b"\x1f");
            h = fnv1a64_update(h, &[u8::from(case.expected_pass)]);
        }
        h
    }

    fn calibrate_mutation_fixture(
        cases: &[MutationExperimentCase],
        expected_hash: u64,
    ) -> Result<(), String> {
        if cases.len() != MUTATION_EXPERIMENT_COUNT {
            return Err(format!(
                "case count mismatch: got {}, expected {MUTATION_EXPERIMENT_COUNT}",
                cases.len()
            ));
        }
        for (idx, case) in cases.iter().enumerate() {
            if case.name.is_empty() {
                return Err(format!("row {idx} has empty name"));
            }
            match (case.anchor, case.replacement) {
                (None, None) => {
                    if !case.expected_pass {
                        return Err(format!(
                            "unmutated row {idx} (`{}`) must expect pass",
                            case.name
                        ));
                    }
                }
                (Some(anchor), Some(replacement)) => {
                    if anchor.is_empty() || replacement.is_empty() || anchor == replacement {
                        return Err(format!(
                            "mutated row {idx} (`{}`) has invalid anchor/replacement",
                            case.name
                        ));
                    }
                    if case.expected_pass {
                        return Err(format!(
                            "mutated row {idx} (`{}`) must expect failure",
                            case.name
                        ));
                    }
                }
                _ => {
                    return Err(format!(
                        "row {idx} (`{}`) must specify both anchor and replacement or neither",
                        case.name
                    ));
                }
            }
        }
        let actual_hash = hash_mutation_fixture(cases);
        if actual_hash != expected_hash {
            return Err(format!(
                "fixture hash mismatch: got {actual_hash:#018x}, expected {expected_hash:#018x}"
            ));
        }
        Ok(())
    }

    fn replace_once_in_production(source: &str, anchor: &str, replacement: &str) -> String {
        let mut boundary: Option<usize> = None;
        let mut offset = 0usize;
        for line in source.split_inclusive('\n') {
            if line.trim_end_matches(['\r', '\n']) == "#[cfg(test)]" {
                assert!(
                    boundary.is_none(),
                    "cage.rs must contain a single top-level test module attribute"
                );
                boundary = Some(offset);
            }
            offset += line.len();
        }
        let split_at = boundary.expect("cage.rs missing top-level test module attribute");
        let (prod, tests_tail) = source.split_at(split_at);
        let count = prod.matches(anchor).count();
        assert_eq!(
            count, 1,
            "production mutation anchor `{anchor}` must occur exactly once (found {count})"
        );
        let mutated_prod = prod.replacen(anchor, replacement, 1);
        format!("{mutated_prod}{tests_tail}")
    }

    struct TempBinaryGuard(std::path::PathBuf);

    impl Drop for TempBinaryGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let pdb = self.0.with_extension("pdb");
            if pdb != self.0 {
                let _ = std::fs::remove_file(pdb);
            }
        }
    }

    const MAX_COMMAND_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
    const READER_CHUNK_BYTES: usize = 16 * 1024;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum OutputStreamKind {
        Stdout,
        Stderr,
    }

    impl OutputStreamKind {
        fn label(self) -> &'static str {
            match self {
                Self::Stdout => "stdout",
                Self::Stderr => "stderr",
            }
        }
    }

    #[derive(Debug)]
    enum StreamEvent {
        StdoutEof(Vec<u8>),
        StderrEof(Vec<u8>),
        StdinDone,
        OutputLimitExceeded {
            stream: OutputStreamKind,
            limit_bytes: usize,
        },
        IoError(String),
    }

    #[derive(Debug, PartialEq, Eq)]
    enum BoundedCommandError {
        OutputLimitExceeded {
            stream: OutputStreamKind,
            limit_bytes: usize,
        },
        TimedOut {
            timeout_secs: u64,
        },
        Io(String),
    }

    impl std::fmt::Display for BoundedCommandError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::OutputLimitExceeded {
                    stream,
                    limit_bytes,
                } => write!(
                    f,
                    "process {} output exceeded limit of {limit_bytes} bytes",
                    stream.label()
                ),
                Self::TimedOut { timeout_secs } => {
                    write!(f, "process timed out after {timeout_secs}s")
                }
                Self::Io(msg) => f.write_str(msg),
            }
        }
    }

    #[derive(Debug)]
    enum IsolatedRunError {
        CompileFailed(String),
        OutputLimitExceeded {
            phase: &'static str,
            stream: OutputStreamKind,
            limit_bytes: usize,
        },
        Infra(String),
    }

    impl IsolatedRunError {
        fn detail(&self) -> String {
            match self {
                Self::CompileFailed(msg) | Self::Infra(msg) => msg.clone(),
                Self::OutputLimitExceeded {
                    phase,
                    stream,
                    limit_bytes,
                } => format!(
                    "{phase} {} output exceeded limit of {limit_bytes} bytes",
                    stream.label()
                ),
            }
        }

        fn from_bounded(phase: &'static str, err: BoundedCommandError) -> Self {
            match err {
                BoundedCommandError::OutputLimitExceeded {
                    stream,
                    limit_bytes,
                } => Self::OutputLimitExceeded {
                    phase,
                    stream,
                    limit_bytes,
                },
                other => Self::Infra(other.to_string()),
            }
        }
    }

    #[derive(Debug)]
    enum IsolatedRunOutcome {
        Passed(String),
        Failed {
            exit_code: i32,
            stdout: String,
            stderr: String,
        },
    }

    fn spawn_bounded_reader<R: std::io::Read + Send + 'static>(
        mut pipe: R,
        stream: OutputStreamKind,
        max_output_bytes: usize,
        tx: std::sync::mpsc::Sender<StreamEvent>,
    ) {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut chunk = [0u8; READER_CHUNK_BYTES];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => {
                        let event = match stream {
                            OutputStreamKind::Stdout => StreamEvent::StdoutEof(captured),
                            OutputStreamKind::Stderr => StreamEvent::StderrEof(captured),
                        };
                        let _ = tx.send(event);
                        return;
                    }
                    Ok(n) => {
                        if captured.len().saturating_add(n) > max_output_bytes {
                            drop(captured);
                            drop(pipe);
                            let _ = tx.send(StreamEvent::OutputLimitExceeded {
                                stream,
                                limit_bytes: max_output_bytes,
                            });
                            return;
                        }
                        captured.extend_from_slice(&chunk[..n]);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        let _ = tx.send(StreamEvent::IoError(format!(
                            "{} read failed: {err}",
                            stream.label()
                        )));
                        return;
                    }
                }
            }
        });
    }

    fn kill_and_reap(child: &mut std::process::Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    fn handle_stream_event(
        event: StreamEvent,
        child: &mut std::process::Child,
        stdout_bytes: &mut Option<Vec<u8>>,
        stderr_bytes: &mut Option<Vec<u8>>,
        stdin_done: &mut bool,
    ) -> Result<(), BoundedCommandError> {
        match event {
            StreamEvent::StdoutEof(bytes) => {
                *stdout_bytes = Some(bytes);
                Ok(())
            }
            StreamEvent::StderrEof(bytes) => {
                *stderr_bytes = Some(bytes);
                Ok(())
            }
            StreamEvent::StdinDone => {
                *stdin_done = true;
                Ok(())
            }
            StreamEvent::OutputLimitExceeded {
                stream,
                limit_bytes,
            } => {
                kill_and_reap(child);
                Err(BoundedCommandError::OutputLimitExceeded {
                    stream,
                    limit_bytes,
                })
            }
            StreamEvent::IoError(err) => {
                kill_and_reap(child);
                Err(BoundedCommandError::Io(err))
            }
        }
    }

    fn run_command_bounded(
        program: &std::ffi::OsStr,
        args: &[&std::ffi::OsStr],
        stdin_bytes: Option<&[u8]>,
        timeout_secs: u64,
    ) -> Result<(i32, String, String), BoundedCommandError> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::sync::mpsc;
        use std::thread;
        use std::time::{Duration, Instant};

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin_bytes.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = cmd
            .spawn()
            .map_err(|e| BoundedCommandError::Io(format!("failed to spawn {:?}: {e}", program)))?;

        let Some(stdout_pipe) = child.stdout.take() else {
            kill_and_reap(&mut child);
            return Err(BoundedCommandError::Io(
                "missing child stdout pipe".to_string(),
            ));
        };
        let Some(stderr_pipe) = child.stderr.take() else {
            kill_and_reap(&mut child);
            return Err(BoundedCommandError::Io(
                "missing child stderr pipe".to_string(),
            ));
        };

        let (tx, rx) = mpsc::channel::<StreamEvent>();
        spawn_bounded_reader(
            stdout_pipe,
            OutputStreamKind::Stdout,
            MAX_COMMAND_OUTPUT_BYTES,
            tx.clone(),
        );
        spawn_bounded_reader(
            stderr_pipe,
            OutputStreamKind::Stderr,
            MAX_COMMAND_OUTPUT_BYTES,
            tx.clone(),
        );

        let expect_stdin = stdin_bytes.is_some();
        if let Some(data) = stdin_bytes {
            let Some(mut stdin_pipe) = child.stdin.take() else {
                kill_and_reap(&mut child);
                return Err(BoundedCommandError::Io(
                    "missing child stdin pipe".to_string(),
                ));
            };
            let owned = data.to_vec();
            let tx_in = tx.clone();
            thread::spawn(move || {
                let event = match stdin_pipe.write_all(&owned) {
                    Ok(()) => StreamEvent::StdinDone,
                    Err(e) => StreamEvent::IoError(format!("stdin write failed: {e}")),
                };
                drop(stdin_pipe);
                let _ = tx_in.send(event);
            });
        }
        drop(tx);

        let begin = Instant::now();
        let mut status = None;
        let mut stdout_bytes: Option<Vec<u8>> = None;
        let mut stderr_bytes: Option<Vec<u8>> = None;
        let mut stdin_done = !expect_stdin;
        let mut channel_open = true;

        loop {
            while let Ok(event) = rx.try_recv() {
                handle_stream_event(
                    event,
                    &mut child,
                    &mut stdout_bytes,
                    &mut stderr_bytes,
                    &mut stdin_done,
                )?;
            }

            if status.is_none() {
                status = child
                    .try_wait()
                    .map_err(|e| BoundedCommandError::Io(format!("try_wait failed: {e}")))?;
            }
            let all_streams_done = stdout_bytes.is_some() && stderr_bytes.is_some() && stdin_done;
            if status.is_some() && all_streams_done {
                break;
            }
            if begin.elapsed() > Duration::from_secs(timeout_secs) {
                kill_and_reap(&mut child);
                return Err(BoundedCommandError::TimedOut { timeout_secs });
            }

            if channel_open && !all_streams_done {
                let remaining = Duration::from_secs(timeout_secs).saturating_sub(begin.elapsed());
                match rx.recv_timeout(remaining.min(Duration::from_millis(10))) {
                    Ok(event) => {
                        handle_stream_event(
                            event,
                            &mut child,
                            &mut stdout_bytes,
                            &mut stderr_bytes,
                            &mut stdin_done,
                        )?;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        channel_open = false;
                        if stdout_bytes.is_none() || stderr_bytes.is_none() || !stdin_done {
                            kill_and_reap(&mut child);
                            return Err(BoundedCommandError::Io(
                                "stream worker terminated unexpectedly".to_string(),
                            ));
                        }
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }

        let code = status
            .expect("loop exited with status")
            .code()
            .unwrap_or(-1);
        let stdout = String::from_utf8_lossy(stdout_bytes.as_deref().unwrap_or(&[])).into_owned();
        let stderr = String::from_utf8_lossy(stderr_bytes.as_deref().unwrap_or(&[])).into_owned();
        Ok((code, stdout, stderr))
    }

    fn compile_and_run_isolated_cage(
        slug: &str,
        wrapper: &str,
    ) -> Result<IsolatedRunOutcome, IsolatedRunError> {
        use std::ffi::{OsStr, OsString};
        use std::sync::atomic::{AtomicUsize, Ordering};

        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let binary_path = std::env::temp_dir().join(format!(
            "narwhal-cage-safety-{}-{}-{slug}{}",
            std::process::id(),
            seq,
            std::env::consts::EXE_SUFFIX
        ));
        let _guard = TempBinaryGuard(binary_path.clone());

        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
        let compile_args: [&OsStr; 9] = [
            OsStr::new("--edition=2021"),
            OsStr::new("--test"),
            OsStr::new("-C"),
            OsStr::new("codegen-units=1"),
            OsStr::new("-A"),
            OsStr::new("dead_code"),
            OsStr::new("-o"),
            binary_path.as_os_str(),
            OsStr::new("-"),
        ];
        let (compile_code, _compile_out, compile_err) = run_command_bounded(
            rustc.as_os_str(),
            &compile_args,
            Some(wrapper.as_bytes()),
            30,
        )
        .map_err(|err| IsolatedRunError::from_bounded("compile", err))?;
        if compile_code != 0 {
            return Err(IsolatedRunError::CompileFailed(compile_err));
        }

        let test_args: [&OsStr; 8] = [
            OsStr::new("cage::tests"),
            OsStr::new("--skip"),
            OsStr::new("test_25_isolated_rust_mutation_driver"),
            OsStr::new("--skip"),
            OsStr::new("test_25_compiler_failure_is_driver_error_not_killed_mutant"),
            OsStr::new("--skip"),
            OsStr::new("test_25_output_limit_exceeded_is_driver_error_not_killed_mutant"),
            OsStr::new("--test-threads=1"),
        ];
        let (test_code, test_out, test_err) =
            run_command_bounded(binary_path.as_os_str(), &test_args, None, 10)
                .map_err(|err| IsolatedRunError::from_bounded("test", err))?;
        match test_code {
            0 => Ok(IsolatedRunOutcome::Passed(test_out)),
            101 => Ok(IsolatedRunOutcome::Failed {
                exit_code: test_code,
                stdout: test_out,
                stderr: test_err,
            }),
            other => Err(IsolatedRunError::Infra(format!(
                "unexpected test binary exit code {other}: stdout={test_out}\nstderr={test_err}"
            ))),
        }
    }

    #[test]
    fn test_25_literal_zero_degree_and_underflow_nonfinite_controls() {
        type ControlCase<'a> = (&'a str, [[f64; 3]; 3], [usize; 3], [usize; 3]);
        let unit = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let invalid_cases: [ControlCase<'_>; 15] = [
            ("zero-degree X (count 2)", unit, [0, 1, 1], [2, 2, 2]),
            ("zero-degree Y (count 2)", unit, [1, 0, 1], [2, 2, 2]),
            ("zero-degree Z (count 2)", unit, [1, 1, 0], [2, 2, 2]),
            ("zero-degree X (count 1)", unit, [0, 1, 1], [1, 2, 2]),
            ("zero-degree Y (count 1)", unit, [1, 0, 1], [2, 1, 2]),
            ("zero-degree Z (count 1)", unit, [1, 1, 0], [2, 2, 1]),
            (
                "overflow length2 X (1e200)",
                [[1e200, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "overflow length2 Y (1e308)",
                [[1.0, 0.0, 0.0], [0.0, 1e308, 0.0], [0.0, 0.0, 1.0]],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "underflow nonzero X (1e-200)",
                [[1e-200, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "underflow nonzero X flat-shape (1e-200)",
                [[1e-200, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [0, 1, 1],
                [1, 2, 2],
            ),
            (
                "underflow nonzero Y (MIN_POSITIVE)",
                [
                    [1.0, 0.0, 0.0],
                    [0.0, f64::MIN_POSITIVE, 0.0],
                    [0.0, 0.0, 1.0],
                ],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "underflow nonzero Z (1e-200)",
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1e-200]],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "nonfinite NaN axis",
                [[f64::NAN, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "nonfinite +Inf axis",
                [[f64::INFINITY, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [1, 1, 1],
                [2, 2, 2],
            ),
            (
                "nonfinite -Inf axis",
                [
                    [1.0, 0.0, 0.0],
                    [0.0, f64::NEG_INFINITY, 0.0],
                    [0.0, 0.0, 1.0],
                ],
                [1, 1, 1],
                [2, 2, 2],
            ),
        ];

        for (label, axes, degrees, counts) in invalid_cases {
            assert!(
                Cage::new([0.0; 3], axes, degrees, counts).is_none(),
                "Cage::new must reject `{label}`"
            );
            let frame = [
                0.0, 0.0, 0.0, axes[0][0], axes[0][1], axes[0][2], axes[1][0], axes[1][1],
                axes[1][2], axes[2][0], axes[2][1], axes[2][2],
            ];
            let shape = [
                degrees[0] as u64,
                degrees[1] as u64,
                degrees[2] as u64,
                counts[0] as u64,
                counts[1] as u64,
                counts[2] as u64,
            ];
            let lattice = [0.0; 24];
            let point = [0.5; 3];
            let mut out = [77.0; 24];
            unsafe {
                assert_eq!(
                    narwhal_pure_core_cage_rest_points(
                        frame.as_ptr(),
                        shape.as_ptr(),
                        out.as_mut_ptr(),
                        out.len(),
                    ),
                    i64::from(ERR_INPUT),
                    "rest_points ABI must reject `{label}`"
                );
                assert_eq!(
                    narwhal_pure_core_cage_deform(
                        frame.as_ptr(),
                        shape.as_ptr(),
                        lattice.as_ptr(),
                        point.as_ptr(),
                        1,
                        out.as_mut_ptr(),
                    ),
                    i64::from(ERR_INPUT),
                    "deform ABI must reject `{label}`"
                );
            }
            assert_eq!(out, [77.0; 24], "output buffer mutated on `{label}`");
        }

        // Valid controls: 3D unit cage, 2D flat cage, and 1D line cage.
        let valid_cases = [
            ("3D unit cage", unit, [1, 1, 1], [2, 2, 2]),
            (
                "2D flat Z cage",
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]],
                [1, 1, 0],
                [2, 2, 1],
            ),
            (
                "1D line cage",
                [[1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
                [1, 0, 0],
                [2, 1, 1],
            ),
        ];
        for (label, axes, degrees, counts) in valid_cases {
            assert!(
                Cage::new([0.0; 3], axes, degrees, counts).is_some(),
                "Cage::new must accept valid control `{label}`"
            );
        }
    }

    #[test]
    fn test_25_mutation_experiment_fixture_calibration_and_tamper_rejection() {
        calibrate_mutation_fixture(&MUTATION_EXPERIMENT_CASES, MUTATION_EXPERIMENT_PINNED_HASH)
            .expect("pinned mutation fixture must calibrate cleanly");

        // Truncated copy must fail calibration.
        let truncated = &MUTATION_EXPERIMENT_CASES[..MUTATION_EXPERIMENT_COUNT - 1];
        assert!(
            calibrate_mutation_fixture(truncated, MUTATION_EXPERIMENT_PINNED_HASH).is_err(),
            "truncated fixture copy must fail calibration"
        );

        // Edited copy (mutated replacement string) must fail calibration.
        let mut edited_replacement = MUTATION_EXPERIMENT_CASES;
        edited_replacement[1].replacement = Some("false");
        assert!(
            calibrate_mutation_fixture(&edited_replacement, MUTATION_EXPERIMENT_PINNED_HASH)
                .is_err(),
            "edited replacement copy must fail calibration"
        );

        // Edited copy (flipped expected outcome) must fail calibration.
        let mut edited_expected = MUTATION_EXPERIMENT_CASES;
        edited_expected[2].expected_pass = true;
        assert!(
            calibrate_mutation_fixture(&edited_expected, MUTATION_EXPERIMENT_PINNED_HASH).is_err(),
            "edited expected_pass copy must fail calibration"
        );
    }

    #[test]
    fn test_25_compiler_failure_is_driver_error_not_killed_mutant() {
        let broken = "fn broken_syntax( { let x = ; }";
        let result = compile_and_run_isolated_cage("compile-error-control", broken);
        match result {
            Err(err @ IsolatedRunError::CompileFailed(_)) => {
                assert!(
                    !err.detail().trim().is_empty(),
                    "compiler failure must capture rustc diagnostics"
                );
            }
            other => {
                panic!(
                    "compiler failure must be reported as IsolatedRunError::CompileFailed, got {other:?}"
                );
            }
        }
    }

    #[test]
    fn test_25_output_limit_exceeded_is_driver_error_not_killed_mutant() {
        let make_noisy_wrapper = |target: &str| -> String {
            format!(
                r#"
mod cage {{
    #[cfg(test)]
    mod tests {{
        #[test]
        fn noisy_stream_exceeds_cap() {{
            use std::io::Write;
            let mut stream = std::io::{target}().lock();
            let chunk = [b'x'; 65_536];
            // Write past 8 MiB directly to the OS pipe, then block past the 10s
            // test timeout so only streaming enforcement (not post-EOF) triggers.
            for _ in 0..136 {{
                if stream.write_all(&chunk).is_err() {{
                    return;
                }}
            }}
            let _ = stream.flush();
            std::thread::sleep(std::time::Duration::from_secs(30));
        }}
    }}
}}
"#
            )
        };

        for (slug, target, expected_stream) in [
            (
                "output-limit-stdout-control",
                "stdout",
                OutputStreamKind::Stdout,
            ),
            (
                "output-limit-stderr-control",
                "stderr",
                OutputStreamKind::Stderr,
            ),
        ] {
            let wrapper = make_noisy_wrapper(target);
            let result = compile_and_run_isolated_cage(slug, &wrapper);
            match result {
                Err(IsolatedRunError::OutputLimitExceeded {
                    phase: "test",
                    stream,
                    limit_bytes,
                }) => {
                    assert_eq!(stream, expected_stream);
                    assert_eq!(limit_bytes, MAX_COMMAND_OUTPUT_BYTES);
                }
                other => {
                    panic!(
                        "over-limit {target} must be reported as IsolatedRunError::OutputLimitExceeded, got {other:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_25_isolated_rust_mutation_driver_kills_all_three_mutants() {
        calibrate_mutation_fixture(&MUTATION_EXPERIMENT_CASES, MUTATION_EXPERIMENT_PINNED_HASH)
            .expect("mutation fixture must calibrate before running driver");

        let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") else {
            panic!("CARGO_MANIFEST_DIR must be set when running under cargo test");
        };
        let src_dir = std::path::Path::new(manifest_dir).join("src");
        let cage_path = src_dir.join("cage.rs");
        let lib_path = src_dir.join("lib.rs");

        let cage_source = std::fs::read_to_string(&cage_path).expect("read cage.rs");
        let live_hash_before = fnv1a64(cage_source.as_bytes());
        let lib_source = std::fs::read_to_string(&lib_path).expect("read lib.rs");

        let helpers_start = lib_source
            .find("use std::mem::{")
            .expect("lib.rs missing ABI helper start anchor");
        let helpers_end = lib_source
            .find("/// Return the stable ABI version")
            .expect("lib.rs missing ABI helper end anchor");
        assert!(
            helpers_start < helpers_end,
            "lib.rs ABI helper slice markers are out of order"
        );
        let helpers = &lib_source[helpers_start..helpers_end];

        for case in &MUTATION_EXPERIMENT_CASES {
            let text = match (case.anchor, case.replacement) {
                (Some(anchor), Some(replacement)) => {
                    replace_once_in_production(&cage_source, anchor, replacement)
                }
                (None, None) => cage_source.clone(),
                _ => unreachable!("calibrated fixture enforces paired anchor/replacement"),
            };
            let wrapper = format!("{helpers}\nmod cage {{\n{text}\n}}\n");
            let slug: String = case
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let outcome = compile_and_run_isolated_cage(&slug, &wrapper).unwrap_or_else(|err| {
                panic!(
                    "driver error on case `{}` (compiler/infra failures are never killed mutants): {err:?}",
                    case.name
                )
            });
            match (case.expected_pass, outcome) {
                (true, IsolatedRunOutcome::Passed(stdout)) => {
                    assert!(
                        stdout.contains("test result: ok."),
                        "expected passing summary for `{}`, got:\n{stdout}",
                        case.name
                    );
                }
                (
                    false,
                    IsolatedRunOutcome::Failed {
                        exit_code: 101,
                        stdout,
                        stderr,
                    },
                ) => {
                    assert!(
                        stdout.contains("test result: FAILED."),
                        "expected semantic test failure summary for `{}`, got stdout:\n{stdout}\nstderr:\n{stderr}",
                        case.name
                    );
                }
                (expected, actual) => {
                    panic!(
                        "unexpected mutation outcome for `{}` (expected_pass={expected}): {actual:?}",
                        case.name
                    );
                }
            }
        }

        let cage_after = std::fs::read(&cage_path).expect("re-read cage.rs");
        assert_eq!(
            fnv1a64(&cage_after),
            live_hash_before,
            "live cage.rs on disk must remain byte-identical"
        );
    }
}
