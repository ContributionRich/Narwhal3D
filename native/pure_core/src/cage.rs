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
//! Points outside the active domain are left where they are (OURS: inside-only behavior,
//! not reference parity). The documented Global region DOES affect points outside the
//! cage; that extrapolation is not implemented here.

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SHORT_BUFFER: i32 = -3;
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
    if p == 0 || n == 1 {
        return vec![1.0; 1].into_iter().chain(vec![0.0; n - 1]).collect();
    }
    let k = knots(n, p);
    let u = u.clamp(0.0, 1.0);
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
}
