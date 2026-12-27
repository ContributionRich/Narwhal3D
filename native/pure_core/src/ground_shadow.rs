//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Soft ground-shadow footprint geometry for Rendered display mode.
//!
//! Replaces the Python geometry engine in `narwhal3d/ground_shadow.py`.
//! Computes the 2D convex hull of each object's display vertices, the automatic
//! ground-plane altitude, camera top-side visibility, shadow spread, quadratic
//! alpha falloff, rounded-corner rings, and display-only triangle batches
//! (`positions` + `alphas`). Never touches document geometry.
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

const OK: i32 = 0;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;

const MAX_POINTS: usize = 1 << 20;
const MAX_OBJECTS: usize = 1 << 20;
const MAX_OUTPUT_VERTICES: usize = 1 << 24;
const COLLINEAR_EPS: f64 = 1e-12;
const VIEW_DIR_EPS: f64 = 1e-6;
const GROUND_Z_EPS: f64 = 1e-4;

/// Opacity of black directly under the object.
pub const MAX_ALPHA: f64 = 0.4;
/// Shadow spread beyond the footprint per unit of XY footprint size.
pub const SPREAD_XY: f64 = 0.25;
/// Shadow spread beyond the footprint per unit of object height.
pub const SPREAD_Z: f64 = 0.65;
/// Number of fade rings between the footprint edge and the fully faded edge.
pub const RINGS: usize = 10;
/// Largest angle one segment of a rounded corner may turn through (15 degrees).
pub const ARC_STEP: f64 = 15.0 * (std::f64::consts::PI / 180.0);

/// Display-only triangle batch returned by [`shadow_triangles`] and [`scene_shadow`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShadowBatch {
    pub positions: Vec<[f64; 3]>,
    pub alphas: Vec<f64>,
}

/// One meshable object's XY convex hull and vertical bounds.
#[derive(Clone, Copy, Debug)]
pub struct ShadowObject<'a> {
    pub hull: &'a [[f64; 2]],
    pub zmin: f64,
    pub zmax: f64,
}

#[inline]
fn cross2(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

#[inline]
fn norm_zero(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

#[inline]
fn all_points_finite(points: &[[f64; 2]]) -> bool {
    points.iter().all(|p| p[0].is_finite() && p[1].is_finite())
}

/// 2D convex hull of `points`, counter-clockwise, stripping collinear and duplicate points,
/// with no repeated end point.
///
/// Uses Andrew's monotone chain. Fewer than three distinct non-collinear points give
/// what remains (0, 1, or 2 points). Non-finite input returns an empty hull.
pub fn convex_hull(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if points.is_empty() || !all_points_finite(points) {
        return Vec::new();
    }
    let mut pts: Vec<[f64; 2]> = points
        .iter()
        .map(|p| [norm_zero(p[0]), norm_zero(p[1])])
        .collect();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() <= 2 {
        return pts;
    }

    let mut lower: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 {
            let c = cross2(lower[lower.len() - 2], lower[lower.len() - 1], p);
            if !c.is_finite() {
                return Vec::new();
            }
            if c <= COLLINEAR_EPS {
                lower.pop();
            } else {
                break;
            }
        }
        lower.push(p);
    }

    let mut upper: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 {
            let c = cross2(upper[upper.len() - 2], upper[upper.len() - 1], p);
            if !c.is_finite() {
                return Vec::new();
            }
            if c <= COLLINEAR_EPS {
                upper.pop();
            } else {
                break;
            }
        }
        upper.push(p);
    }

    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// The ground plane's z: the lowest `zmin` among objects, or `None` when empty/non-finite.
pub fn ground_altitude(zmins: &[f64]) -> Option<f64> {
    if zmins.is_empty() || !zmins.iter().all(|z| z.is_finite()) {
        return None;
    }
    let mut best = zmins[0];
    for &z in &zmins[1..] {
        if z < best {
            best = z;
        }
    }
    Some(best)
}

/// Whether the top side of the ground plane at `ground_z` faces the camera.
///
/// Returns `None` if a supplied coordinate is non-finite.
pub fn visible_from(ground_z: f64, eye_z: Option<f64>, view_dir_z: Option<f64>) -> Option<bool> {
    if !ground_z.is_finite() {
        return None;
    }
    if let Some(ez) = eye_z {
        return ez.is_finite().then_some(ez > ground_z);
    }
    if let Some(vz) = view_dir_z {
        return vz.is_finite().then_some(vz > VIEW_DIR_EPS);
    }
    Some(false)
}

/// How far beyond its footprint one object's shadow reaches.
pub fn spread_of(hull: &[[f64; 2]], zmin: f64, zmax: f64) -> Option<f64> {
    if !zmin.is_finite() || !zmax.is_finite() || !all_points_finite(hull) {
        return None;
    }
    if hull.is_empty() {
        return Some(0.0);
    }
    let mut min_x = hull[0][0];
    let mut max_x = hull[0][0];
    let mut min_y = hull[0][1];
    let mut max_y = hull[0][1];
    for p in &hull[1..] {
        if p[0] < min_x {
            min_x = p[0];
        }
        if p[0] > max_x {
            max_x = p[0];
        }
        if p[1] < min_y {
            min_y = p[1];
        }
        if p[1] > max_y {
            max_y = p[1];
        }
    }
    let dx = max_x - min_x;
    let dy = max_y - min_y;
    let dz = if zmax - zmin > 0.0 { zmax - zmin } else { 0.0 };
    let spread = SPREAD_XY * dx.max(dy) + SPREAD_Z * dz;
    spread.is_finite().then_some(spread)
}

/// Quadratic opacity falloff at fraction `t` (0 = footprint edge, 1 = outer edge).
pub fn falloff(t: f64) -> Option<f64> {
    if !t.is_finite() {
        return None;
    }
    let u = 1.0 - t.clamp(0.0, 1.0);
    Some(MAX_ALPHA * (u * u))
}

/// Per-hull-vertex outward-normal angles its rounded corner sweeps through.
fn corner_angles(hull: &[[f64; 2]]) -> Option<Vec<Vec<f64>>> {
    let n = hull.len();
    let tau = 2.0 * std::f64::consts::PI;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let a = hull[(i + n - 1) % n];
        let b = hull[i];
        let c = hull[(i + 1) % n];
        // Outward normal of a CCW edge (dx, dy) is (dy, -dx).
        let a0 = (-(b[0] - a[0])).datan2(b[1] - a[1]);
        let a1 = (-(c[0] - b[0])).datan2(c[1] - b[1]);
        let turn = (a1 - a0).rem_euclid(tau);
        if !turn.is_finite() {
            return None;
        }
        let mut k = (turn / ARC_STEP).ceil().max(1.0) as usize;
        if turn / (k as f64) > ARC_STEP {
            k = k.saturating_add(1);
        }
        let mut arc = Vec::with_capacity(k + 1);
        for j in 0..=k {
            arc.push(a0 + turn * (j as f64) / (k as f64));
        }
        out.push(arc);
    }
    Some(out)
}

fn ring_vertices(hull: &[[f64; 2]], angles: &[Vec<f64>], d: f64, z: f64) -> Option<Vec<[f64; 3]>> {
    let total: usize = angles.iter().map(Vec::len).sum();
    let mut pts = Vec::with_capacity(total);
    for (p, arc) in hull.iter().zip(angles.iter()) {
        for &a in arc {
            let pt = [p[0] + d * a.dcos(), p[1] + d * a.dsin(), z];
            if !pt[0].is_finite() || !pt[1].is_finite() || !pt[2].is_finite() {
                return None;
            }
            pts.push(pt);
        }
    }
    Some(pts)
}

/// Display-only shadow triangles for one object on `z = ground_z`.
///
/// `hull` is the object's CCW footprint. Degenerate footprints (fewer than 3 non-collinear
/// vertices) and non-finite inputs yield an empty batch.
pub fn shadow_triangles(hull: &[[f64; 2]], zmin: f64, zmax: f64, ground_z: f64) -> ShadowBatch {
    if hull.len() < 3
        || !zmin.is_finite()
        || !zmax.is_finite()
        || !ground_z.is_finite()
        || !all_points_finite(hull)
    {
        return ShadowBatch::default();
    }
    if convex_hull(hull).len() < 3 {
        return ShadowBatch::default();
    }

    let z = ground_z;
    let Some(a0) = falloff(0.0) else {
        return ShadowBatch::default();
    };
    let mut batch = ShadowBatch::default();
    let [x0, y0] = hull[0];
    for i in 1..(hull.len() - 1) {
        batch.positions.push([x0, y0, z]);
        batch.positions.push([hull[i][0], hull[i][1], z]);
        batch.positions.push([hull[i + 1][0], hull[i + 1][1], z]);
        batch.alphas.extend_from_slice(&[a0, a0, a0]);
    }

    let Some(spread) = spread_of(hull, zmin, zmax) else {
        return ShadowBatch::default();
    };
    if spread <= 0.0 {
        return batch;
    }

    let Some(angles) = corner_angles(hull) else {
        return ShadowBatch::default();
    };
    let mut rings = Vec::with_capacity(RINGS + 1);
    for i in 0..=RINGS {
        let d = spread * (i as f64) / (RINGS as f64);
        let Some(ring) = ring_vertices(hull, &angles, d, z) else {
            return ShadowBatch::default();
        };
        rings.push(ring);
    }

    let n = rings[0].len();
    for i in 0..RINGS {
        let inner = &rings[i];
        let outer = &rings[i + 1];
        let Some(ai) = falloff((i as f64) / (RINGS as f64)) else {
            return ShadowBatch::default();
        };
        let Some(ao) = falloff(((i + 1) as f64) / (RINGS as f64)) else {
            return ShadowBatch::default();
        };
        for k in 0..n {
            let k2 = (k + 1) % n;
            batch.positions.push(inner[k]);
            batch.positions.push(outer[k]);
            batch.positions.push(outer[k2]);
            batch.alphas.extend_from_slice(&[ai, ao, ao]);

            batch.positions.push(inner[k]);
            batch.positions.push(outer[k2]);
            batch.positions.push(inner[k2]);
            batch.alphas.extend_from_slice(&[ai, ao, ai]);
        }
    }
    batch
}

/// Every object's shadow on the shared automatic ground plane.
///
/// Empty or non-finite object lists yield an empty batch.
pub fn scene_shadow(objects: &[ShadowObject<'_>]) -> ShadowBatch {
    let Some(z) = scene_ground(objects) else {
        return ShadowBatch::default();
    };
    let mut out = ShadowBatch::default();
    for obj in objects {
        let sub = shadow_triangles(obj.hull, obj.zmin, obj.zmax, z);
        out.positions.extend(sub.positions);
        out.alphas.extend(sub.alphas);
    }
    out
}

/// The shared ground plane [`scene_shadow`] puts every object's shadow on (None: no
/// shadow at all). With it, `scene_shadow` is the concatenation of each object's
/// [`shadow_triangles`] at that ground, so a caller may keep an unchanged object's.
pub fn scene_ground(objects: &[ShadowObject<'_>]) -> Option<f64> {
    if objects.is_empty() {
        return None;
    }
    for obj in objects {
        if !obj.zmin.is_finite() || !obj.zmax.is_finite() || !all_points_finite(obj.hull) {
            return None;
        }
    }
    let zmins: Vec<f64> = objects.iter().map(|o| o.zmin).collect();
    let mut z = ground_altitude(&zmins)?;

    let mut max_size: f64 = 0.0;
    for obj in objects {
        let sp = spread_of(obj.hull, 0.0, 0.0)?;
        let obj_size = (obj.zmax - obj.zmin).max(sp / SPREAD_XY);
        if !obj_size.is_finite() {
            return None;
        }
        if obj_size > max_size {
            max_size = obj_size;
        }
    }
    z -= GROUND_Z_EPS * max_size.max(1.0);
    z.is_finite().then_some(z)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Compute the 2D CCW convex hull of packed `[x, y, ...]` points.
///
/// Returns `0` on success, `-1` on null/misaligned/overflowing/overlapping spans,
/// `-2` on non-finite coordinates or count exceeding bounds, or `-3` when
/// `out_capacity < required_points` (writing `required_points` to `out_len` and
/// leaving `out_points` untouched).
///
/// # Safety
/// `points` must be readable for `point_count * 2` `f64` values, `out_points` must
/// be writable for `out_capacity * 2` `f64` values (or null when `out_capacity == 0`),
/// `out_len` must be writable for one `usize`, and all non-empty spans must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_ground_shadow_convex_hull_v1(
    points: *const f64,
    point_count: usize,
    out_points: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if point_count > MAX_POINTS || out_capacity > MAX_POINTS {
        return ERR_INPUT;
    }
    let Some(in_len) = point_count.checked_mul(2) else {
        return ERR_INPUT;
    };
    let Some(out_f64_cap) = out_capacity.checked_mul(2) else {
        return ERR_INPUT;
    };
    if out_len.is_null() {
        return ERR_NULL;
    }
    let Some(in_range) = byte_range(points, in_len) else {
        return ERR_NULL;
    };
    let Some(out_range) = byte_range(out_points.cast_const(), out_f64_cap) else {
        return ERR_NULL;
    };
    let Some(len_range) = byte_range(out_len.cast_const(), 1) else {
        return ERR_NULL;
    };
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, len_range)
        || ranges_overlap(out_range, len_range)
    {
        return ERR_NULL;
    }

    let Some(raw) = (unsafe { checked_slice(points, in_len) }) else {
        return ERR_NULL;
    };
    if !raw.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }

    let (pairs, _) = raw.as_chunks::<2>();
    let hull = convex_hull(pairs);
    let needed = hull.len();
    unsafe {
        ptr::write(out_len, needed);
    }
    if out_capacity < needed {
        return ERR_SIZE;
    }
    if needed > 0 {
        let flat_len = needed * 2;
        unsafe {
            ptr::copy_nonoverlapping(hull.as_ptr().cast::<f64>(), out_points, flat_len);
        }
    }
    OK
}

/// Compute the automatic ground plane altitude across `zmins[0..count]`.
///
/// Writes `out_has_z = 0` and `out_z = 0.0` when `count == 0`, or `out_has_z = 1`
/// and the minimum `zmin` otherwise. Non-finite inputs return `-2` without writing outputs.
///
/// # Safety
/// `zmins` must be readable for `count` `f64` values, `out_z` and `out_has_z` must be
/// writable for one value each, and all non-empty spans must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_ground_shadow_ground_altitude_v1(
    zmins: *const f64,
    count: usize,
    out_z: *mut f64,
    out_has_z: *mut u8,
) -> i32 {
    if count > MAX_OBJECTS {
        return ERR_INPUT;
    }
    if out_z.is_null() || out_has_z.is_null() {
        return ERR_NULL;
    }
    let Some(in_range) = byte_range(zmins, count) else {
        return ERR_NULL;
    };
    let Some(z_range) = byte_range(out_z.cast_const(), 1) else {
        return ERR_NULL;
    };
    let Some(has_range) = byte_range(out_has_z.cast_const(), 1) else {
        return ERR_NULL;
    };
    if ranges_overlap(in_range, z_range)
        || ranges_overlap(in_range, has_range)
        || ranges_overlap(z_range, has_range)
    {
        return ERR_NULL;
    }

    let Some(vals) = (unsafe { checked_slice(zmins, count) }) else {
        return ERR_NULL;
    };
    if !vals.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    match ground_altitude(vals) {
        Some(z) => unsafe {
            ptr::write(out_z, z);
            ptr::write(out_has_z, 1);
        },
        None => unsafe {
            ptr::write(out_z, 0.0);
            ptr::write(out_has_z, 0);
        },
    }
    OK
}

/// Test whether the top of the ground plane at `ground_z` faces the camera.
///
/// # Safety
/// `out_visible` must be writable for one `u8`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_ground_shadow_visible_from_v1(
    ground_z: f64,
    has_eye_z: u8,
    eye_z: f64,
    has_view_dir_z: u8,
    view_dir_z: f64,
    out_visible: *mut u8,
) -> i32 {
    if has_eye_z > 1 || has_view_dir_z > 1 {
        return ERR_INPUT;
    }
    if out_visible.is_null() || !raw_span_is_valid(out_visible.cast_const(), 1) {
        return ERR_NULL;
    }
    let eye = (has_eye_z == 1).then_some(eye_z);
    let view = (has_view_dir_z == 1).then_some(view_dir_z);
    let Some(seen) = visible_from(ground_z, eye, view) else {
        return ERR_INPUT;
    };
    unsafe {
        ptr::write(out_visible, u8::from(seen));
    }
    OK
}

fn write_batch_outputs(
    batch: &ShadowBatch,
    out_positions: *mut f64,
    out_alphas: *mut f64,
    out_vertex_capacity: usize,
    out_vertex_count: *mut usize,
) -> i32 {
    let needed = batch.alphas.len();
    if needed > MAX_OUTPUT_VERTICES {
        return ERR_INPUT;
    }
    unsafe {
        ptr::write(out_vertex_count, needed);
    }
    if out_vertex_capacity < needed {
        return ERR_SIZE;
    }
    if needed > 0 {
        let pos_len = needed * 3;
        unsafe {
            ptr::copy_nonoverlapping(
                batch.positions.as_ptr().cast::<f64>(),
                out_positions,
                pos_len,
            );
            ptr::copy_nonoverlapping(batch.alphas.as_ptr(), out_alphas, needed);
        }
    }
    OK
}

type ByteRange = (usize, usize);

fn validate_batch_outputs(
    out_positions: *mut f64,
    out_alphas: *mut f64,
    out_vertex_capacity: usize,
    out_vertex_count: *mut usize,
) -> Option<[ByteRange; 3]> {
    if out_vertex_count.is_null() {
        return None;
    }
    let pos_cap = out_vertex_capacity.checked_mul(3)?;
    let pos_r = byte_range(out_positions.cast_const(), pos_cap)?;
    let alpha_r = byte_range(out_alphas.cast_const(), out_vertex_capacity)?;
    let count_r = byte_range(out_vertex_count.cast_const(), 1)?;
    if ranges_overlap(pos_r, alpha_r)
        || ranges_overlap(pos_r, count_r)
        || ranges_overlap(alpha_r, count_r)
    {
        return None;
    }
    Some([pos_r, alpha_r, count_r])
}

/// Generate every object's shadow triangles on the shared automatic ground plane.
///
/// Empty, degenerate, or non-finite inputs yield `0` vertices (`OK`).
/// Returns `-3` (`ERR_SIZE`) when `out_vertex_capacity < needed`, writing `needed`
/// to `out_vertex_count` and leaving `out_positions` and `out_alphas` untouched.
///
/// # Safety
/// `hull_counts`, `zmins`, and `zmaxs` must be readable for `object_count` elements;
/// `hull_coords` must be readable for `sum(hull_counts) * 2` `f64` values;
/// `out_positions`, `out_alphas`, and `out_vertex_count` must satisfy the output
/// contracts; and all non-empty spans must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_ground_shadow_scene_v1(
    hull_coords: *const f64,
    hull_counts: *const usize,
    zmins: *const f64,
    zmaxs: *const f64,
    object_count: usize,
    out_positions: *mut f64,
    out_alphas: *mut f64,
    out_vertex_capacity: usize,
    out_vertex_count: *mut usize,
) -> i32 {
    if object_count > MAX_OBJECTS || out_vertex_capacity > MAX_OUTPUT_VERTICES {
        return ERR_INPUT;
    }
    let Some(counts_r) = byte_range(hull_counts, object_count) else {
        return ERR_NULL;
    };
    let Some(zmins_r) = byte_range(zmins, object_count) else {
        return ERR_NULL;
    };
    let Some(zmaxs_r) = byte_range(zmaxs, object_count) else {
        return ERR_NULL;
    };
    let Some([pos_r, alpha_r, count_r]) = validate_batch_outputs(
        out_positions,
        out_alphas,
        out_vertex_capacity,
        out_vertex_count,
    ) else {
        return ERR_NULL;
    };
    for in_r in [counts_r, zmins_r, zmaxs_r] {
        if ranges_overlap(in_r, pos_r)
            || ranges_overlap(in_r, alpha_r)
            || ranges_overlap(in_r, count_r)
        {
            return ERR_NULL;
        }
    }

    let Some(counts) = (unsafe { checked_slice(hull_counts, object_count) }) else {
        return ERR_NULL;
    };
    let Some(zmin_slice) = (unsafe { checked_slice(zmins, object_count) }) else {
        return ERR_NULL;
    };
    let Some(zmax_slice) = (unsafe { checked_slice(zmaxs, object_count) }) else {
        return ERR_NULL;
    };

    let mut total_points: usize = 0;
    for &c in counts {
        if c > MAX_POINTS {
            return ERR_INPUT;
        }
        let Some(next) = total_points.checked_add(c) else {
            return ERR_INPUT;
        };
        if next > MAX_POINTS {
            return ERR_INPUT;
        }
        total_points = next;
    }
    let Some(coord_len) = total_points.checked_mul(2) else {
        return ERR_INPUT;
    };
    let Some(coords_r) = byte_range(hull_coords, coord_len) else {
        return ERR_NULL;
    };
    if ranges_overlap(coords_r, pos_r)
        || ranges_overlap(coords_r, alpha_r)
        || ranges_overlap(coords_r, count_r)
    {
        return ERR_NULL;
    }

    let Some(raw_coords) = (unsafe { checked_slice(hull_coords, coord_len) }) else {
        return ERR_NULL;
    };
    let (all_pairs, _) = raw_coords.as_chunks::<2>();

    let mut objects = Vec::with_capacity(object_count);
    let mut offset = 0usize;
    for i in 0..object_count {
        let len = counts[i];
        let hull = &all_pairs[offset..offset + len];
        offset += len;
        objects.push(ShadowObject {
            hull,
            zmin: zmin_slice[i],
            zmax: zmax_slice[i],
        });
    }

    let batch = scene_shadow(&objects);
    write_batch_outputs(
        &batch,
        out_positions,
        out_alphas,
        out_vertex_capacity,
        out_vertex_count,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn polygon_signed_area(poly: &[[f64; 2]]) -> f64 {
        let n = poly.len();
        let mut s = 0.0;
        for i in 0..n {
            let [x0, y0] = poly[i];
            let [x1, y1] = poly[(i + 1) % n];
            s += x0 * y1 - x1 * y0;
        }
        0.5 * s
    }

    #[test]
    fn convex_hull_square_with_interior_collinear_and_duplicate_points_is_ccw_square() {
        let pts = [
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            // Interior points
            [0.5, 0.5],
            [0.2, 0.8],
            [0.7, 0.3],
            // Collinear edge points
            [0.5, 0.0],
            [0.25, 0.0],
            [1.0, 0.5],
            [0.5, 1.0],
            [0.0, 0.5],
            // Duplicate corners and interior points (including -0.0)
            [0.0, -0.0],
            [-0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [0.5, 0.5],
        ];
        let hull = convex_hull(&pts);
        assert_eq!(hull, vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        assert!(polygon_signed_area(&hull) > 0.0, "hull must be CCW");
    }

    #[test]
    fn convex_hull_collinear_and_duplicate_degenerate_inputs() {
        assert_eq!(convex_hull(&[]), Vec::<[f64; 2]>::new());
        assert_eq!(
            convex_hull(&[[2.0, 3.0], [2.0, 3.0], [2.0, 3.0]]),
            vec![[2.0, 3.0]]
        );
        assert_eq!(
            convex_hull(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [3.0, 0.0], [1.0, 0.0]]),
            vec![[0.0, 0.0], [3.0, 0.0]]
        );
        assert_eq!(
            convex_hull(&[[0.0, 0.0], [1.0, 2.0], [2.0, 4.0], [3.0, 6.0]]),
            vec![[0.0, 0.0], [3.0, 6.0]]
        );
    }

    #[test]
    fn degenerate_and_non_finite_footprints_give_no_triangles() {
        for degenerate in [
            &[][..],
            &[[0.0, 0.0]][..],
            &[[0.0, 0.0], [1.0, 0.0]][..],
            &[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]][..],
            &[[0.0, 0.0], [0.0, 0.0], [1.0, 0.0]][..],
        ] {
            let batch = shadow_triangles(degenerate, 0.0, 1.0, 0.0);
            assert!(batch.positions.is_empty());
            assert!(batch.alphas.is_empty());
        }

        let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let bad_hull = [[0.0, 0.0], [bad, 0.0], [1.0, 1.0], [0.0, 1.0]];
            assert!(shadow_triangles(&bad_hull, 0.0, 1.0, 0.0)
                .positions
                .is_empty());
            assert!(shadow_triangles(&square, bad, 1.0, 0.0)
                .positions
                .is_empty());
            assert!(shadow_triangles(&square, 0.0, bad, 0.0)
                .positions
                .is_empty());
            assert!(shadow_triangles(&square, 0.0, 1.0, bad)
                .positions
                .is_empty());

            let objs = [
                ShadowObject {
                    hull: &square,
                    zmin: 0.0,
                    zmax: 1.0,
                },
                ShadowObject {
                    hull: &bad_hull,
                    zmin: 0.0,
                    zmax: 1.0,
                },
            ];
            let scene = scene_shadow(&objs);
            assert!(scene.positions.is_empty());
            assert!(scene.alphas.is_empty());
        }
    }

    #[test]
    fn alphas_fall_quadratically_from_max_alpha_to_zero_across_rings() {
        assert!((falloff(0.0).unwrap() - MAX_ALPHA).abs() < 1e-15);
        assert!(falloff(1.0).unwrap().abs() < 1e-15);
        assert!((falloff(0.5).unwrap() - MAX_ALPHA * 0.25).abs() < 1e-15);

        let square = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]];
        let batch = shadow_triangles(&square, 0.0, 1.0, 0.0);
        assert_eq!(batch.positions.len(), batch.alphas.len());
        assert_eq!(batch.positions.len() % 3, 0);

        let min_alpha = batch.alphas.iter().copied().fold(f64::INFINITY, f64::min);
        let max_alpha = batch
            .alphas
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((max_alpha - MAX_ALPHA).abs() < 1e-15);
        assert!(min_alpha.abs() < 1e-15);

        // Ring alphas step monotonically across RINGS: check inner fan and ring bands.
        let fan_verts = (square.len() - 2) * 3;
        for &a in &batch.alphas[..fan_verts] {
            assert!((a - MAX_ALPHA).abs() < 1e-15);
        }
        let angles = corner_angles(&square).unwrap();
        let ring_n: usize = angles.iter().map(Vec::len).sum();
        let band_verts = ring_n * 6;
        let mut prev_outer = MAX_ALPHA;
        for i in 0..RINGS {
            let start = fan_verts + i * band_verts;
            let expected_inner = falloff(i as f64 / RINGS as f64).unwrap();
            let expected_outer = falloff((i + 1) as f64 / RINGS as f64).unwrap();
            assert!((expected_inner - prev_outer).abs() < 1e-15);
            assert!(expected_outer < expected_inner);
            for k in 0..ring_n {
                let v = start + k * 6;
                assert!((batch.alphas[v] - expected_inner).abs() < 1e-15);
                assert!((batch.alphas[v + 1] - expected_outer).abs() < 1e-15);
                assert!((batch.alphas[v + 2] - expected_outer).abs() < 1e-15);
                assert!((batch.alphas[v + 3] - expected_inner).abs() < 1e-15);
                assert!((batch.alphas[v + 4] - expected_outer).abs() < 1e-15);
                assert!((batch.alphas[v + 5] - expected_inner).abs() < 1e-15);
            }
            prev_outer = expected_outer;
        }
        assert!(prev_outer.abs() < 1e-15);
    }

    #[test]
    fn corner_arcs_never_exceed_arc_step() {
        let hulls: [&[[f64; 2]]; 3] = [
            &[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            &[[0.0, 0.0], [10.0, 0.0], [0.1, 0.2]],
            &[[0.0, 0.0], [3.0, 0.5], [4.0, 2.5], [2.5, 4.5], [-1.0, 3.0]],
        ];
        for hull in hulls {
            let arcs = corner_angles(hull).unwrap();
            assert_eq!(arcs.len(), hull.len());
            for arc in arcs {
                assert!(arc.len() >= 2);
                for win in arc.windows(2) {
                    let step = win[1] - win[0];
                    assert!(step > 0.0);
                    assert!(
                        step <= ARC_STEP + 1e-15,
                        "corner arc step {step} exceeded ARC_STEP {ARC_STEP}"
                    );
                }
            }
        }
    }

    #[test]
    fn ground_altitude_visibility_and_scene_shadow_contracts() {
        assert_eq!(ground_altitude(&[]), None);
        assert_eq!(ground_altitude(&[2.5, -1.25, 0.0]), Some(-1.25));
        assert_eq!(visible_from(0.0, Some(1.0), None), Some(true));
        assert_eq!(visible_from(0.0, Some(0.0), None), Some(false));
        assert_eq!(visible_from(0.0, Some(-1.0), None), Some(false));
        assert_eq!(visible_from(0.0, None, Some(1.0)), Some(true));
        assert_eq!(visible_from(0.0, None, Some(0.0)), Some(false));
        assert_eq!(visible_from(0.0, None, Some(-1.0)), Some(false));
        assert_eq!(visible_from(0.0, None, None), Some(false));

        let sq1 = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let sq2 = [[5.0, 0.0], [7.0, 0.0], [7.0, 2.0], [5.0, 2.0]];
        let scene = scene_shadow(&[
            ShadowObject {
                hull: &sq1,
                zmin: 0.0,
                zmax: 1.0,
            },
            ShadowObject {
                hull: &sq2,
                zmin: 2.0,
                zmax: 5.0,
            },
        ]);
        assert!(!scene.positions.is_empty());
        assert_eq!(scene.positions.len(), scene.alphas.len());
        // Ground plane sits at 0.0 - 1e-4 * max(3.0, 1.0) = -0.0003
        for p in &scene.positions {
            assert!((p[2] - (-0.0003)).abs() < 1e-12);
        }
    }

    #[test]
    fn ffi_uninit_short_ok_and_overlap_contracts() {
        let pts = [
            0.0_f64, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.5, 0.5, 0.5, 0.0,
        ];
        // Short buffer into MaybeUninit
        let mut short_hull = [MaybeUninit::<f64>::uninit(); 4];
        let mut hull_len = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_ground_shadow_convex_hull_v1(
                pts.as_ptr(),
                6,
                short_hull.as_mut_ptr().cast::<f64>(),
                2,
                hull_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(unsafe { hull_len.assume_init() }, 4);

        // Full OK into MaybeUninit
        let mut ok_hull = [MaybeUninit::<f64>::uninit(); 8];
        let mut hull_len_ok = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_ground_shadow_convex_hull_v1(
                pts.as_ptr(),
                6,
                ok_hull.as_mut_ptr().cast::<f64>(),
                4,
                hull_len_ok.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        let n = unsafe { hull_len_ok.assume_init() };
        assert_eq!(n, 4);
        let hull_vals: Vec<f64> = ok_hull[..8]
            .iter()
            .map(|v| unsafe { v.assume_init() })
            .collect();
        assert_eq!(hull_vals, vec![0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0]);

        // Overlap refusal on convex_hull
        let mut overlap = [0.0_f64, 0.0, 1.0, 0.0, 1.0, 1.0];
        let mut out_n = MaybeUninit::<usize>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_convex_hull_v1(
                    overlap.as_ptr(),
                    3,
                    overlap.as_mut_ptr(),
                    3,
                    out_n.as_mut_ptr(),
                )
            },
            ERR_NULL
        );

        // ground_altitude MaybeUninit + overlap
        let zmins = [3.0_f64, -2.5, 1.0];
        let mut out_z = MaybeUninit::<f64>::uninit();
        let mut out_has_z = MaybeUninit::<u8>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_ground_altitude_v1(
                    zmins.as_ptr(),
                    3,
                    out_z.as_mut_ptr(),
                    out_has_z.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(unsafe { out_has_z.assume_init() }, 1);
        assert_eq!(unsafe { out_z.assume_init() }, -2.5);

        let mut z_alias = [1.0_f64];
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_ground_altitude_v1(
                    z_alias.as_ptr(),
                    1,
                    z_alias.as_mut_ptr(),
                    out_has_z.as_mut_ptr(),
                )
            },
            ERR_NULL
        );

        // visible_from MaybeUninit
        let mut out_vis = MaybeUninit::<u8>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_visible_from_v1(
                    -1.0,
                    1,
                    0.5,
                    0,
                    0.0,
                    out_vis.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(unsafe { out_vis.assume_init() }, 1);

        // scene_shadow two-pass MaybeUninit (ERR_SIZE then OK) + overlap refusal
        let counts = [4usize];
        let zmins_s = [0.0_f64];
        let zmaxs_s = [1.0_f64];
        let mut scene_count = MaybeUninit::<usize>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_scene_v1(
                    hull_vals.as_ptr(),
                    counts.as_ptr(),
                    zmins_s.as_ptr(),
                    zmaxs_s.as_ptr(),
                    1,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    scene_count.as_mut_ptr(),
                )
            },
            ERR_SIZE
        );
        let s_needed = unsafe { scene_count.assume_init() };
        assert!(s_needed > 0);

        let mut s_pos = vec![MaybeUninit::<f64>::uninit(); s_needed * 3];
        let mut s_alpha = vec![MaybeUninit::<f64>::uninit(); s_needed];
        let mut s_count_ok = MaybeUninit::<usize>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_scene_v1(
                    hull_vals.as_ptr(),
                    counts.as_ptr(),
                    zmins_s.as_ptr(),
                    zmaxs_s.as_ptr(),
                    1,
                    s_pos.as_mut_ptr().cast::<f64>(),
                    s_alpha.as_mut_ptr().cast::<f64>(),
                    s_needed,
                    s_count_ok.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(unsafe { s_count_ok.assume_init() }, s_needed);
        assert!((unsafe { s_pos[2].assume_init() } - (-0.0001)).abs() < 1e-12);

        // Overlap between out_positions and out_alphas is refused
        let mut shared = vec![0.0_f64; s_needed * 3];
        assert_eq!(
            unsafe {
                narwhal_pure_core_ground_shadow_scene_v1(
                    hull_vals.as_ptr(),
                    counts.as_ptr(),
                    zmins_s.as_ptr(),
                    zmaxs_s.as_ptr(),
                    1,
                    shared.as_mut_ptr(),
                    shared.as_mut_ptr(),
                    s_needed,
                    s_count_ok.as_mut_ptr(),
                )
            },
            ERR_NULL
        );
    }
}
