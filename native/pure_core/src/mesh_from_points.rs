// SPDX-License-Identifier: GPL-3.0-or-later
//! `MeshFromPoints` (#1653): a triangle mesh through a set of points.
//!
//! The points are projected to a plane (their orthogonal least-squares best-fit plane,
//! `plane_fit`, or a given plane such as the CPlane) and triangulated there by a Delaunay
//! triangulation: a lexicographic sweep that fans each new point to the hull edges it sees,
//! then Lawson edge flips until every interior edge passes the in-circle test. Each mesh
//! vertex is exactly one input point (never moved or smoothed); the plane only decides the
//! connectivity. Exact duplicates are kept once and counted.
//!
//! OURS: the plane's normal is turned to face `up` (the CPlane Z) so the triangles wind
//! counter-clockwise seen from there; cocircular points (a grid) are split along whichever
//! diagonal the sweep made first; the size limit.
use narwhal_detmath::DetMath;
use std::collections::{HashMap, HashSet};

pub type P3 = [f64; 3];

/// More points than this are refused by name (the flips are quadratic in the worst case).
pub const MAX_POINTS: usize = 20_000;

/// Why a set of points makes no mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Fewer than three distinct points.
    TooFew,
    /// All the points lie on one line (in the plane they are projected to).
    Collinear,
    /// A coordinate is not finite.
    NotFinite,
    /// More than [`MAX_POINTS`].
    TooMany,
}

impl Refused {
    pub fn reason(self) -> &'static str {
        match self {
            Refused::TooFew => "needs at least 3 distinct points",
            Refused::Collinear => "the points are collinear",
            Refused::NotFinite => "a point is not finite",
            Refused::TooMany => "more than 20000 points is not implemented yet",
        }
    }
}

/// The mesh: `vertices` are the distinct input points, unchanged, in input order.
#[derive(Clone, Debug, PartialEq)]
pub struct PointMesh {
    pub vertices: Vec<P3>,
    pub triangles: Vec<[u32; 3]>,
    /// The unit normal of the plane triangulated in (facing `up`).
    pub normal: P3,
    /// Input points dropped as exact duplicates of an earlier one.
    pub duplicates: usize,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-300 && l.is_finite()).then(|| a.map(|v| v / l))
}

fn orient(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// > 0 when `d` is strictly inside the circle through the counter-clockwise `a, b, c`.
fn in_circle(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    let r = |p: [f64; 2]| {
        let (x, y) = (p[0] - d[0], p[1] - d[1]);
        (x, y, x * x + y * y)
    };
    let (ax, ay, a2) = r(a);
    let (bx, by, b2) = r(b);
    let (cx, cy, c2) = r(c);
    ax * (by * c2 - b2 * cy) - ay * (bx * c2 - b2 * cx) + a2 * (bx * cy - by * cx)
}

/// The Delaunay triangulation (counter-clockwise) of distinct 2-D points, or `Collinear`.
pub fn delaunay(p: &[[f64; 2]]) -> Result<Vec<[u32; 3]>, Refused> {
    if p.len() < 3 {
        return Err(Refused::TooFew);
    }
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for q in p {
        for k in 0..2 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    if size.is_nan() || size <= 0.0 {
        return Err(Refused::Collinear);
    }
    let area_tol = 1e-12 * size * size;
    let circle_tol = 1e-12 * size.dpowi(4);
    let mut order: Vec<u32> = (0..p.len() as u32).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (p[a as usize], p[b as usize]);
        a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1]))
    });
    let at = |i: u32| p[i as usize];
    // The collinear prefix, then the first point off its line.
    let (a0, a1) = (order[0], order[1]);
    let Some(first) =
        (2..order.len()).find(|&k| orient(at(a0), at(a1), at(order[k])).abs() > area_tol)
    else {
        return Err(Refused::Collinear);
    };
    let q = order[first];
    let left = orient(at(a0), at(order[first - 1]), at(q)) > 0.0;
    let mut tris: Vec<[u32; 3]> = Vec::new();
    for k in 0..first - 1 {
        let (u, v) = (order[k], order[k + 1]);
        tris.push(if left { [u, v, q] } else { [v, u, q] });
    }
    let mut hull: Vec<u32> = if left {
        let mut h: Vec<u32> = order[..first].to_vec();
        h.push(q);
        h
    } else {
        let mut h = vec![order[0], q];
        h.extend(order[1..first].iter().rev());
        h
    };
    for &v in &order[first + 1..] {
        let n = hull.len();
        let vis: Vec<bool> = (0..n)
            .map(|e| orient(at(hull[e]), at(hull[(e + 1) % n]), at(v)) < -area_tol)
            .collect();
        let Some(e0) = (0..n).find(|&e| vis[e] && !vis[(e + n - 1) % n]) else {
            // On the hull's line extension only (cannot happen for a sorted sweep with a
            // 2-D hull); treat as collinear input rather than guess.
            return Err(Refused::Collinear);
        };
        let mut k = 0;
        while vis[(e0 + k) % n] {
            let (a, b) = (hull[(e0 + k) % n], hull[(e0 + k + 1) % n]);
            tris.push([b, a, v]);
            k += 1;
        }
        let mut next = vec![v];
        for j in 0..=(n - k) {
            next.push(hull[(e0 + k + j) % n]);
        }
        hull = next;
    }
    // Lawson flips.
    let mut edge: HashMap<(u32, u32), usize> = HashMap::new();
    for (t, tri) in tris.iter().enumerate() {
        for i in 0..3 {
            edge.insert((tri[i], tri[(i + 1) % 3]), t);
        }
    }
    let mut stack: Vec<(u32, u32)> = edge.keys().copied().filter(|(a, b)| a < b).collect();
    let mut queued: HashSet<(u32, u32)> = stack.iter().copied().collect();
    let mut budget = 64 * tris.len() * tris.len().max(16);
    while let Some((a, b)) = stack.pop() {
        queued.remove(&(a, b));
        budget = budget.saturating_sub(1);
        if budget == 0 {
            break;
        }
        let (Some(&t), Some(&u)) = (edge.get(&(a, b)), edge.get(&(b, a))) else {
            continue;
        };
        let third =
            |tri: [u32; 3], x: u32, y: u32| *tri.iter().find(|&&w| w != x && w != y).unwrap();
        let c = third(tris[t], a, b);
        let d = third(tris[u], a, b);
        // tris[t] runs a -> b -> c (or b -> a): orient so t is (x, y, c) with edge x -> y.
        let (x, y) = if edge.get(&(a, b)) == Some(&t) {
            (a, b)
        } else {
            (b, a)
        };
        if in_circle(at(x), at(y), at(c), at(d)) <= circle_tol {
            continue;
        }
        if orient(at(x), at(d), at(c)) <= area_tol || orient(at(d), at(y), at(c)) <= area_tol {
            continue;
        }
        for tri in [tris[t], tris[u]] {
            for i in 0..3 {
                edge.remove(&(tri[i], tri[(i + 1) % 3]));
            }
        }
        tris[t] = [x, d, c];
        tris[u] = [d, y, c];
        for (s, tri) in [(t, tris[t]), (u, tris[u])] {
            for i in 0..3 {
                edge.insert((tri[i], tri[(i + 1) % 3]), s);
            }
        }
        for (e0, e1) in [(x, d), (d, y), (y, c), (c, x)] {
            let key = (e0.min(e1), e0.max(e1));
            if queued.insert(key) {
                stack.push(key);
            }
        }
    }
    Ok(tris)
}

/// A mesh through `points`. `plane`: `None` for the best-fit plane, or `Some((x, y))` the
/// in-plane axes to project on (the CPlane's). `up` turns the normal (OURS).
pub fn mesh_from_points(
    points: &[P3],
    plane: Option<(P3, P3)>,
    up: P3,
) -> Result<PointMesh, Refused> {
    if points.len() > MAX_POINTS {
        return Err(Refused::TooMany);
    }
    if points.iter().flatten().any(|v| !v.is_finite()) {
        return Err(Refused::NotFinite);
    }
    let mut seen = HashSet::new();
    let vertices: Vec<P3> = points
        .iter()
        .copied()
        .filter(|p| seen.insert(p.map(|v| (v + 0.0).to_bits())))
        .collect();
    let duplicates = points.len() - vertices.len();
    if vertices.len() < 3 {
        return Err(Refused::TooFew);
    }
    let (mut x, mut y) = match plane {
        Some(axes) => axes,
        None => match crate::plane_fit::fit_plane_through_points(&vertices) {
            Ok(f) => (f.xaxis, f.yaxis),
            Err(crate::plane_fit::ERR_COLLINEAR) => return Err(Refused::Collinear),
            Err(crate::plane_fit::ERR_TOO_FEW_POINTS) => return Err(Refused::TooFew),
            Err(_) => return Err(Refused::NotFinite),
        },
    };
    let mut n = unit(cross(x, y)).ok_or(Refused::Collinear)?;
    if dot(n, up) < 0.0 {
        std::mem::swap(&mut x, &mut y);
        n = n.map(|v| -v);
    }
    let o = vertices[0];
    let flat: Vec<[f64; 2]> = vertices
        .iter()
        .map(|p| {
            let d = sub(*p, o);
            [dot(d, x), dot(d, y)]
        })
        .collect();
    let triangles = delaunay(&flat)?;
    Ok(PointMesh {
        vertices,
        triangles,
        normal: n,
        duplicates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Vec<P3> {
        (0..3)
            .flat_map(|i| (0..3).map(move |j| [i as f64, j as f64, 0.0]))
            .collect()
    }

    fn area2(m: &PointMesh) -> f64 {
        m.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| m.vertices[i as usize]);
                dot(cross(sub(b, a), sub(c, a)), m.normal)
            })
            .sum()
    }

    fn is_delaunay(p: &[[f64; 2]], t: &[[u32; 3]]) -> bool {
        t.iter().all(|t| {
            let [a, b, c] = t.map(|i| p[i as usize]);
            (0..p.len() as u32)
                .filter(|i| !t.contains(i))
                .all(|d| in_circle(a, b, c, p[d as usize]) <= 1e-9)
        })
    }

    /// Acceptance 1: a 3 x 3 grid gives 8 triangles over its whole area, all positive,
    /// on exactly the input points.
    #[test]
    fn grid_of_nine_points_gives_eight_triangles() {
        let m = mesh_from_points(&grid(), None, [0.0, 0.0, 1.0]).unwrap();
        assert_eq!(m.triangles.len(), 8);
        assert_eq!(m.vertices, grid());
        assert!((area2(&m) - 8.0).abs() < 1e-12, "{}", area2(&m));
        for t in &m.triangles {
            let [a, b, c] = t.map(|i| m.vertices[i as usize]);
            assert!(dot(cross(sub(b, a), sub(c, a)), [0.0, 0.0, 1.0]) > 0.5);
        }
        assert!((dot(m.normal, [0.0, 0.0, 1.0]) - 1.0).abs() < 1e-12);
    }

    /// Acceptance 2: on a tilted plane the mesh lies in it (vertices are the points and
    /// the normal is the plane's).
    #[test]
    fn tilted_points_mesh_in_their_plane() {
        let (u, v) = ([1.0, 0.0, 1.0], [0.0, 1.0, 0.5]);
        let pts: Vec<P3> = [
            [0.0, 0.0],
            [3.0, 0.2],
            [1.0, 2.0],
            [2.5, 2.7],
            [0.3, 3.1],
            [1.7, 1.1],
        ]
        .iter()
        .map(|[s, t]| {
            [
                s * u[0] + t * v[0] + 5.0,
                s * u[1] + t * v[1],
                s * u[2] + t * v[2] - 1.0,
            ]
        })
        .collect();
        let m = mesh_from_points(&pts, None, [0.0, 0.0, 1.0]).unwrap();
        let want = unit(cross(u, v)).unwrap();
        assert!(
            (dot(m.normal, want).abs() - 1.0).abs() < 1e-9,
            "{:?}",
            m.normal
        );
        assert_eq!(m.vertices, pts);
        // Euler: 6 points with a hull of h vertices give 2n - 2 - h triangles.
        assert_eq!(m.triangles.len(), 2 * 6 - 2 - 4, "a hull of 4");
    }

    /// Acceptance 3: collinear and coincident points are refused by name.
    #[test]
    fn collinear_and_coincident_are_refused() {
        let line: Vec<P3> = (0..5).map(|i| [i as f64, 2.0 * i as f64, 1.0]).collect();
        assert_eq!(
            mesh_from_points(&line, None, [0.0, 0.0, 1.0]),
            Err(Refused::Collinear)
        );
        let same = vec![[1.0, 1.0, 1.0]; 4];
        assert_eq!(
            mesh_from_points(&same, None, [0.0, 0.0, 1.0]),
            Err(Refused::TooFew)
        );
        // Collinear once projected to a given plane.
        let wall = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 0.0, 3.0]];
        let xy = Some(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]));
        assert_eq!(
            mesh_from_points(&wall, xy, [0.0, 0.0, 1.0]),
            Err(Refused::Collinear)
        );
        assert!(mesh_from_points(&wall, None, [0.0, 0.0, 1.0]).is_ok());
    }

    /// The flips make it Delaunay: the empty-circle property holds on scattered points.
    #[test]
    fn scattered_points_are_delaunay() {
        let mut s = 12345u64;
        let mut r = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        let p: Vec<[f64; 2]> = (0..200).map(|_| [r() * 10.0, r() * 7.0]).collect();
        let t = delaunay(&p).unwrap();
        assert!(is_delaunay(&p, &t));
        let used: HashSet<u32> = t.iter().flatten().copied().collect();
        assert_eq!(used.len(), p.len(), "every point is a vertex");
        // A long thin triangle fan that the sweep alone makes non-Delaunay.
        let p = [[0.0, 0.0], [1.0, 3.0], [2.0, -3.0], [3.0, 0.0], [1.5, 0.1]];
        assert!(is_delaunay(&p, &delaunay(&p).unwrap()));
    }

    #[test]
    fn duplicates_are_counted() {
        let mut g = grid();
        g.push([1.0, 1.0, 0.0]);
        let m = mesh_from_points(&g, None, [0.0, 0.0, 1.0]).unwrap();
        assert_eq!(
            (m.duplicates, m.vertices.len(), m.triangles.len()),
            (1, 9, 8)
        );
    }
}
