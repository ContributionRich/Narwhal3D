// SPDX-License-Identifier: GPL-3.0-or-later
//! Triangle ray casting for shaded picking (display data only).
//!
//! Replaces the Blender Python BVH tree (`FromPolygons` + `ray_cast`) in
//! `narwhal3d/pick_candidates.py`. The triangles are the DRAWN display triangles and
//! exact-part face samples; no document geometry is read or changed.
//!
//! DERIVED from Blender's Python BVH ray cast (`py_bvhtree_raycast_cb` ->
//! `bvhtree_ray_tri_intersection` -> `isect_ray_tri_epsilon_v3(.., FLT_EPSILON)`):
//! triangles are two-sided, the barycentric test admits `-FLT_EPSILON`, the
//! direction is normalised, and the nearest hit with `0 <= t <= limit` wins.
//! OURS: the arithmetic is binary64 rather than Blender's binary32, so the
//! occlusion slack of `occlusion.rs` remains a conservative upper bound.

/// Barycentric admission tolerance, Blender's `FLT_EPSILON`.
const BARY_EPS: f64 = f32::EPSILON as f64;
const LEAF: usize = 4;

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

enum Node {
    Leaf {
        lo: V3,
        hi: V3,
        start: usize,
        end: usize,
    },
    Inner {
        lo: V3,
        hi: V3,
        left: usize,
        right: usize,
    },
}

impl Node {
    fn bounds(&self) -> (V3, V3) {
        match self {
            Node::Leaf { lo, hi, .. } | Node::Inner { lo, hi, .. } => (*lo, *hi),
        }
    }
}

/// A bounding-volume hierarchy over triangles `[a, b, c]`.
pub struct TriangleBvh {
    triangles: Vec<[V3; 3]>,
    nodes: Vec<Node>,
}

impl TriangleBvh {
    pub fn new(mut triangles: Vec<[V3; 3]>) -> Self {
        let mut nodes = Vec::new();
        if !triangles.is_empty() {
            let count = triangles.len();
            build(&mut triangles, 0, count, &mut nodes);
        }
        TriangleBvh { triangles, nodes }
    }

    /// Bounds of every triangle; `None` without any.
    pub(crate) fn bounds(&self) -> Option<(V3, V3)> {
        self.nodes.last().map(Node::bounds)
    }

    /// Nearest hit point of the ray `origin + t * unit(direction)`, `0 <= t <= limit`.
    pub fn ray_cast(&self, origin: V3, direction: V3, limit: f64) -> Option<V3> {
        let length = dot(direction, direction).sqrt();
        if self.nodes.is_empty() || length.is_nan() || length <= 0.0 {
            return None;
        }
        let d = direction.map(|v| v / length);
        let inv = d.map(|v| 1.0 / v);
        let mut best = limit;
        let mut found = false;
        // The root is the last node pushed by `build`.
        let mut stack = vec![self.nodes.len() - 1];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            let (lo, hi) = node.bounds();
            if !slab(origin, inv, lo, hi, best) {
                continue;
            }
            match *node {
                Node::Leaf { start, end, .. } => {
                    for tri in &self.triangles[start..end] {
                        if let Some(t) = intersect(origin, d, tri) {
                            if t <= best {
                                best = t;
                                found = true;
                            }
                        }
                    }
                }
                Node::Inner { left, right, .. } => {
                    stack.push(left);
                    stack.push(right);
                }
            }
        }
        found.then(|| {
            [
                origin[0] + d[0] * best,
                origin[1] + d[1] * best,
                origin[2] + d[2] * best,
            ]
        })
    }
}

fn tri_bounds(tris: &[[V3; 3]]) -> (V3, V3) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for tri in tris {
        for p in tri {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(p[axis]);
                hi[axis] = hi[axis].max(p[axis]);
            }
        }
    }
    (lo, hi)
}

fn build(tris: &mut [[V3; 3]], start: usize, end: usize, nodes: &mut Vec<Node>) -> usize {
    let (lo, hi) = tri_bounds(&tris[start..end]);
    if end - start <= LEAF {
        nodes.push(Node::Leaf { lo, hi, start, end });
        return nodes.len() - 1;
    }
    let extent = sub(hi, lo);
    let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
        0
    } else if extent[1] >= extent[2] {
        1
    } else {
        2
    };
    let centre = |t: &[V3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
    let mid = (start + end) / 2;
    tris[start..end].select_nth_unstable_by(mid - start, |a, b| centre(a).total_cmp(&centre(b)));
    let left = build(tris, start, mid, nodes);
    let right = build(tris, mid, end, nodes);
    nodes.push(Node::Inner {
        lo,
        hi,
        left,
        right,
    });
    nodes.len() - 1
}

/// Does the ray reach the box within `[0, limit]`? Boxes are padded so that the
/// barycentric tolerance beyond a triangle on a box face is never culled.
fn slab(origin: V3, inv: V3, lo: V3, hi: V3, limit: f64) -> bool {
    let (mut near, mut far) = (0.0_f64, limit);
    for axis in 0..3 {
        // The barycentric tolerance reaches up to BARY_EPS times a triangle's extent
        // beyond the triangle; pad by a multiple of it.
        let pad = 4.0
            * BARY_EPS
            * (hi[axis] - lo[axis])
                .abs()
                .max(lo[axis].abs())
                .max(hi[axis].abs())
                .max(1.0);
        let a = (lo[axis] - pad - origin[axis]) * inv[axis];
        let b = (hi[axis] + pad - origin[axis]) * inv[axis];
        let (a, b) = if a.is_nan() || b.is_nan() {
            // Zero direction component with the origin on a slab plane.
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            (a.min(b), a.max(b))
        };
        near = near.max(a);
        far = far.min(b);
        if near > far {
            return false;
        }
    }
    true
}

/// Two-sided ray/triangle distance, Blender's `isect_ray_tri_epsilon_v3` rule.
fn intersect(origin: V3, d: V3, tri: &[V3; 3]) -> Option<f64> {
    let e1 = sub(tri[1], tri[0]);
    let e2 = sub(tri[2], tri[0]);
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det == 0.0 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(origin, tri[0]);
    let u = dot(s, p) * inv;
    if !(-BARY_EPS..=1.0 + BARY_EPS).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(d, q) * inv;
    if v < -BARY_EPS || u + v > 1.0 + BARY_EPS {
        return None;
    }
    let t = dot(e2, q) * inv;
    (t >= 0.0).then_some(t)
}

/// Build a BVH over `triangle_count` triangles of 9 f64 each. Null on invalid input.
///
/// # Safety
///
/// `vertices` must point to `9 * triangle_count` readable f64 values.
#[no_mangle]
pub unsafe extern "C" fn narwhal_triangle_bvh_build_f64(
    vertices: *const f64,
    triangle_count: usize,
) -> *mut TriangleBvh {
    let Some(total) = triangle_count.checked_mul(9) else {
        return std::ptr::null_mut();
    };
    if vertices.is_null() && total != 0 {
        return std::ptr::null_mut();
    }
    let values = if total == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(vertices, total)
    };
    if !values.iter().all(|v| v.is_finite()) {
        return std::ptr::null_mut();
    }
    let triangles = values
        .chunks_exact(9)
        .map(|c| [[c[0], c[1], c[2]], [c[3], c[4], c[5]], [c[6], c[7], c[8]]])
        .collect();
    Box::into_raw(Box::new(TriangleBvh::new(triangles)))
}

/// Cast a ray. 1 = hit written to `out[0..3]`, 0 = miss, negative = invalid input.
///
/// # Safety
///
/// `bvh` must come from [`narwhal_triangle_bvh_build_f64`] and not be freed;
/// `origin`/`direction` point to 3 readable f64 and `out` to 3 writable f64.
#[no_mangle]
pub unsafe extern "C" fn narwhal_triangle_bvh_ray_cast_f64(
    bvh: *const TriangleBvh,
    origin: *const f64,
    direction: *const f64,
    limit: f64,
    out: *mut f64,
) -> i32 {
    if bvh.is_null() || origin.is_null() || direction.is_null() || out.is_null() {
        return crate::ERR_NULL;
    }
    let o = std::slice::from_raw_parts(origin, 3);
    let d = std::slice::from_raw_parts(direction, 3);
    if !o.iter().chain(d).all(|v| v.is_finite()) || limit.is_nan() || limit < 0.0 {
        return crate::ERR_INPUT;
    }
    match (*bvh).ray_cast([o[0], o[1], o[2]], [d[0], d[1], d[2]], limit) {
        Some(point) => {
            std::slice::from_raw_parts_mut(out, 3).copy_from_slice(&point);
            1
        }
        None => 0,
    }
}

/// Free a BVH from [`narwhal_triangle_bvh_build_f64`]. Null is ignored.
///
/// # Safety
///
/// `bvh` must be null or an unfreed pointer from the build function.
#[no_mangle]
pub unsafe extern "C" fn narwhal_triangle_bvh_free(bvh: *mut TriangleBvh) {
    if !bvh.is_null() {
        drop(Box::from_raw(bvh));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(tris: &[[V3; 3]], o: V3, d: V3, limit: f64) -> Option<f64> {
        let n = dot(d, d).sqrt();
        let d = d.map(|v| v / n);
        tris.iter()
            .filter_map(|t| intersect(o, d, t))
            .filter(|t| *t <= limit)
            .min_by(f64::total_cmp)
    }

    #[test]
    fn nearest_two_sided_hit_within_limit() {
        let quad = |z: f64| {
            [
                [[0.0, 0.0, z], [1.0, 0.0, z], [1.0, 1.0, z]],
                [[0.0, 0.0, z], [1.0, 1.0, z], [0.0, 1.0, z]],
            ]
        };
        let mut tris = Vec::new();
        for z in [5.0, 2.0, 9.0] {
            tris.extend(quad(z));
        }
        let bvh = TriangleBvh::new(tris);
        // From above, pointing down (back faces still hit): nearest is z = 9.
        let hit = bvh
            .ray_cast([0.3, 0.6, 20.0], [0.0, 0.0, -3.0], 100.0)
            .unwrap();
        assert!((hit[2] - 9.0).abs() < 1e-12 && (hit[0] - 0.3).abs() < 1e-12);
        // From below, pointing up: nearest is z = 2.
        let hit = bvh
            .ray_cast([0.3, 0.6, -1.0], [0.0, 0.0, 1.0], 100.0)
            .unwrap();
        assert!((hit[2] - 2.0).abs() < 1e-12);
        // Limit excludes every face.
        assert!(bvh
            .ray_cast([0.3, 0.6, 20.0], [0.0, 0.0, -1.0], 10.9)
            .is_none());
        assert!(bvh
            .ray_cast([0.3, 0.6, 20.0], [0.0, 0.0, -1.0], 11.0)
            .is_some());
        // Behind the origin is not a hit.
        assert!(bvh
            .ray_cast([0.3, 0.6, 20.0], [0.0, 0.0, 1.0], 100.0)
            .is_none());
        // Outside the quads.
        assert!(bvh
            .ray_cast([1.5, 0.5, 20.0], [0.0, 0.0, -1.0], 100.0)
            .is_none());
        // On the shared diagonal and on the outer edge: Blender admits edges.
        assert!(bvh
            .ray_cast([0.5, 0.5, 20.0], [0.0, 0.0, -1.0], 100.0)
            .is_some());
        assert!(bvh
            .ray_cast([1.0, 0.5, 20.0], [0.0, 0.0, -1.0], 100.0)
            .is_some());
        // Blender's FLT_EPSILON barycentric admission: just outside the edge still hits,
        // clearly outside does not.
        assert!(bvh
            .ray_cast([1.0 + 1e-8, 0.5, 20.0], [0.0, 0.0, -1.0], 100.0)
            .is_some());
        assert!(bvh
            .ray_cast([-1e-8, 0.5, 20.0], [0.0, 0.0, -1.0], 100.0)
            .is_some());
        assert!(bvh
            .ray_cast([1.0 + 1e-4, 0.5, 20.0], [0.0, 0.0, -1.0], 100.0)
            .is_none());
    }

    #[test]
    fn bvh_matches_brute_force_on_a_dense_scene() {
        // Deterministic pseudo-random triangles; the BVH must find the same nearest t.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut tris = Vec::new();
        for _ in 0..2000 {
            let c = [next() * 100.0, next() * 100.0, next() * 100.0];
            let mut t = [[0.0; 3]; 3];
            for p in &mut t {
                *p = [
                    c[0] + next() * 6.0 - 3.0,
                    c[1] + next() * 6.0 - 3.0,
                    c[2] + next() * 6.0 - 3.0,
                ];
            }
            tris.push(t);
        }
        let bvh = TriangleBvh::new(tris.clone());
        let mut hits = 0;
        for _ in 0..500 {
            let o = [next() * 140.0 - 20.0, next() * 140.0 - 20.0, -10.0];
            let d = [next() - 0.5, next() - 0.5, 1.0];
            let expected = brute(&tris, o, d, 500.0);
            let got = bvh.ray_cast(o, d, 500.0);
            match (expected, got) {
                (None, None) => {}
                (Some(t), Some(p)) => {
                    let n = dot(d, d).sqrt();
                    let q = [
                        o[0] + d[0] / n * t,
                        o[1] + d[1] / n * t,
                        o[2] + d[2] / n * t,
                    ];
                    assert!(dot(sub(p, q), sub(p, q)).sqrt() < 1e-9);
                    hits += 1;
                }
                other => panic!("bvh disagrees with brute force: {other:?}"),
            }
        }
        assert!(hits > 50, "the scene must exercise hits, got {hits}");
    }

    #[test]
    fn c_abi_round_trip_and_refusals() {
        let v = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        unsafe {
            let bvh = narwhal_triangle_bvh_build_f64(v.as_ptr(), 1);
            assert!(!bvh.is_null());
            let mut out = [0.0; 3];
            let code = narwhal_triangle_bvh_ray_cast_f64(
                bvh,
                [0.2, 0.2, 1.0].as_ptr(),
                [0.0, 0.0, -1.0].as_ptr(),
                5.0,
                out.as_mut_ptr(),
            );
            assert_eq!(code, 1);
            assert_eq!(out, [0.2, 0.2, 0.0]);
            let code = narwhal_triangle_bvh_ray_cast_f64(
                bvh,
                [0.2, 0.2, 1.0].as_ptr(),
                [0.0, 0.0, f64::NAN].as_ptr(),
                5.0,
                out.as_mut_ptr(),
            );
            assert_eq!(code, crate::ERR_INPUT);
            narwhal_triangle_bvh_free(bvh);
            let bad = [f64::INFINITY; 9];
            assert!(narwhal_triangle_bvh_build_f64(bad.as_ptr(), 1).is_null());
            let empty = narwhal_triangle_bvh_build_f64(std::ptr::null(), 0);
            assert!(!empty.is_null());
            narwhal_triangle_bvh_free(empty);
        }
    }
}
