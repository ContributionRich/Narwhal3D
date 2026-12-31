// SPDX-License-Identifier: GPL-3.0-or-later
//! One vertex put into a face of a mesh (`InsertPoint`, #1789), and one face put into a hole
//! (`PatchSingleFace`, #1791).
//!
//! Faces are drawn as the triangles (0, 1, 2) and (0, 2, 3) of their corners, and the new
//! vertex lies on one of these, so the shape stays. Edges go from it to every corner of the
//! face where that keeps the area. In a quad that is not flat it would not: there only the
//! triangle under the point is split and the other one stays.
use crate::mesh_edit::{corners, Face, P3};

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn area(t: [P3; 3]) -> f64 {
    let (u, w) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let n = [
        u[1] * w[2] - u[2] * w[1],
        u[2] * w[0] - u[0] * w[2],
        u[0] * w[1] - u[1] * w[0],
    ];
    dot(n, n).sqrt() / 2.0
}

/// OURS: a point closer to a side or corner than this share of the triangle is on it.
const ON_EDGE: f64 = 1e-6;
/// Two areas count as equal within this share.
const SAME_AREA: f64 = 1e-9;

/// A place on a face: the corners of the drawn triangle it lies on, and their weights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub corners: [u32; 3],
    /// Not negative, with the sum 1.
    pub weights: [f64; 3],
}

impl Place {
    pub fn point(&self, v: &[P3]) -> P3 {
        let [a, b, c] = self.corners.map(|k| v[k as usize]);
        let [s, t, u] = self.weights;
        [0, 1, 2].map(|k| s * a[k] + t * b[k] + u * c[k])
    }
}

/// The weights of the point of the triangle `t` nearest to `p`; `None` without an area.
fn nearest_weights(t: [P3; 3], p: P3) -> Option<[f64; 3]> {
    let [a, b, c] = t;
    let (u, w, q) = (sub(b, a), sub(c, a), sub(p, a));
    let (uu, uw, ww, qu, qw) = (dot(u, u), dot(u, w), dot(w, w), dot(q, u), dot(q, w));
    let det = uu * ww - uw * uw;
    // `is_nan`: coordinates that are no numbers.
    if det <= 1e-24 * uu * ww || det.is_nan() {
        return None;
    }
    let (y, z) = ((qu * ww - qw * uw) / det, (qw * uu - qu * uw) / det);
    if y >= 0.0 && z >= 0.0 && y + z <= 1.0 {
        return Some([1.0 - y - z, y, z]);
    }
    // Outside: the nearest point of the three sides.
    let side = |i: usize, j: usize| {
        let e = sub(t[j], t[i]);
        let s = (dot(sub(p, t[i]), e) / dot(e, e)).clamp(0.0, 1.0);
        let mut w = [0.0; 3];
        w[i] = 1.0 - s;
        w[j] = s;
        let at = [0, 1, 2].map(|k| t[i][k] + s * e[k]);
        let d = sub(p, at);
        (dot(d, d), w)
    };
    [side(0, 1), side(1, 2), side(2, 0)]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, w)| w)
}

/// The face nearest to `p`, the place on it and its distance; faces without an area and
/// `faces` that name missing vertices are passed over.
pub fn nearest_place(v: &[P3], faces: &[Face], p: P3) -> Option<(usize, Place, f64)> {
    let mut best: Option<(usize, Place, f64)> = None;
    for (k, f) in faces.iter().enumerate() {
        if let Some((place, d)) = place_on(v, f, p) {
            if best.is_none_or(|b| d < b.2) {
                best = Some((k, place, d));
            }
        }
    }
    best
}

/// The place of the face `f` nearest to `p` and its distance.
pub fn place_on(v: &[P3], f: &Face, p: P3) -> Option<(Place, f64)> {
    let c = corners(f);
    if c.iter().any(|&k| k as usize >= v.len()) {
        return None;
    }
    (1..c.len() - 1)
        .filter_map(|i| {
            let corners = [c[0], c[i], c[i + 1]];
            let weights = nearest_weights(corners.map(|k| v[k as usize]), p)?;
            let place = Place { corners, weights };
            let d = sub(place.point(v), p);
            Some((place, dot(d, d).sqrt()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// A vertex to append to the mesh, and the mesh's faces with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Inserted {
    pub place: Place,
    pub faces: Vec<Face>,
}

/// The faces of the mesh with a new vertex (its index is `v.len()`) at `place` on face
/// `face`. The face is split into triangles that keep its winding and take its place; at one
/// of its sides every face with that side is split. `None`: there is a vertex already.
pub fn insert_point(v: &[P3], faces: &[Face], face: usize, place: Place) -> Option<Inserted> {
    let mut place = place;
    for w in &mut place.weights {
        if *w <= ON_EDGE {
            *w = 0.0;
        }
    }
    let sum: f64 = place.weights.iter().sum();
    place.weights = place.weights.map(|w| w / sum);
    let used: Vec<u32> = (0..3)
        .filter(|&i| place.weights[i] > 0.0)
        .map(|i| place.corners[i])
        .collect();
    let on = |f: &Face, e: [u32; 2]| {
        let c = corners(f);
        (0..c.len()).any(|i| {
            let (p, q) = (c[i], c[(i + 1) % c.len()]);
            [p, q] == e || [q, p] == e
        })
    };
    let side = match used[..] {
        [_] => return None,
        // The line between the two triangles of a quad is no side.
        [a, b] if on(&faces[face], [a, b]) => Some([a, b]),
        _ => None,
    };
    let m = v.len() as u32;
    let mut all = v.to_vec();
    all.push(place.point(v));
    let mut out = Vec::with_capacity(faces.len() + 4);
    for (k, f) in faces.iter().enumerate() {
        match side {
            Some(e) if on(f, e) => out.extend(split(&all, f, m, &e)),
            None if k == face => out.extend(split(&all, f, m, &place.corners)),
            _ => out.push(*f),
        }
    }
    Some(Inserted { place, faces: out })
}

/// The face `f` split at the vertex `m`, which lies on a side with the ends `at` or inside
/// the drawn triangle with the corners `at`.
fn split(v: &[P3], f: &Face, m: u32, at: &[u32]) -> Vec<Face> {
    let c = corners(f);
    let size = |t: &[u32; 3]| area(t.map(|k| v[k as usize]));
    let fan = |ring: &[u32]| -> Vec<[u32; 3]> {
        (0..ring.len())
            .map(|i| [ring[i], ring[(i + 1) % ring.len()], m])
            // The side the vertex lies on makes no triangle.
            .filter(|t| at.len() != 2 || !(at.contains(&t[0]) && at.contains(&t[1])))
            .collect()
    };
    let drawn: Vec<[u32; 3]> = (1..c.len() - 1).map(|i| [c[0], c[i], c[i + 1]]).collect();
    let whole: f64 = drawn.iter().map(size).sum();
    let mut new = fan(c);
    if (new.iter().map(size).sum::<f64>() - whole).abs() > SAME_AREA * whole {
        new = (drawn.iter())
            .flat_map(|t| match at.iter().all(|k| t.contains(k)) {
                true => fan(t),
                false => vec![*t],
            })
            .collect();
    }
    new.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect()
}

/// The triangles that fill a hole as one face: a triangle, or a quad whose drawn triangles
/// are these two. `None`: the hole has more than four sides.
pub fn single_face(fill: &[[u32; 3]]) -> Option<Face> {
    match fill {
        [t] => Some([t[0], t[1], t[2], t[2]]),
        [s, t] => {
            // `s` runs a, b, c with its side a-b against `t`, whose third corner is d.
            let i = (0..3).find(|&i| t.contains(&s[i]) && t.contains(&s[(i + 1) % 3]))?;
            let (a, b, c) = (s[i], s[(i + 1) % 3], s[(i + 2) % 3]);
            let d = *t.iter().find(|&&k| k != a && k != b)?;
            Some([a, d, b, c])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_edit::edges;

    const SQUARE: [P3; 4] = [[0., 0., 0.], [4., 0., 0.], [4., 4., 0.], [0., 4., 0.]];

    fn total(v: &[P3], faces: &[Face]) -> f64 {
        (faces.iter())
            .flat_map(|f| {
                let c = corners(f);
                (1..c.len() - 1)
                    .map(|i| [c[0], c[i], c[i + 1]])
                    .collect::<Vec<_>>()
            })
            .map(|t| area(t.map(|k| v[k as usize])))
            .sum()
    }

    fn put(v: &[P3], faces: &[Face], p: P3) -> (Vec<P3>, Vec<Face>) {
        let (k, place, _) = nearest_place(v, faces, p).unwrap();
        let i = insert_point(v, faces, k, place).unwrap();
        let mut v = v.to_vec();
        v.push(i.place.point(&v));
        (v, i.faces)
    }

    #[test]
    fn a_point_in_a_quad_makes_four_triangles_of_the_same_area() {
        let (v, f) = put(&SQUARE, &[[0, 1, 2, 3]], [1., 3., 0.]);
        assert_eq!(v[4], [1., 3., 0.]);
        assert_eq!(f, [[0, 1, 4, 4], [1, 2, 4, 4], [2, 3, 4, 4], [3, 0, 4, 4]]);
        assert_eq!(total(&v, &f), 16.0);
        // A triangle gives three; the other face stays, and the order too.
        let two = [[0, 1, 2, 2], [0, 2, 3, 3]];
        let (v, f) = put(&SQUARE, &two, [3., 1., 0.]);
        assert_eq!(f, [[0, 1, 4, 4], [1, 2, 4, 4], [2, 0, 4, 4], [0, 2, 3, 3]]);
        assert_eq!(total(&v, &f), 16.0);
    }

    #[test]
    fn a_quad_that_is_not_flat_keeps_its_shape_and_area() {
        let mut bent = SQUARE;
        bent[3][2] = 3.0;
        let quad = [[0, 1, 2, 3]];
        let before = total(&bent, &quad);
        let (v, f) = put(&bent, &quad, [3., 1., 0.]);
        assert_eq!(f, [[0, 1, 4, 4], [1, 2, 4, 4], [2, 0, 4, 4], [0, 2, 3, 3]]);
        assert!((total(&v, &f) - before).abs() < 1e-12);
        // On the line between its two triangles both are split.
        let (v, f) = put(&bent, &quad, [2., 2., 0.]);
        assert_eq!(f.len(), 4);
        assert!((total(&v, &f) - before).abs() < 1e-12);
        // On a side of it only the triangle there.
        let (v, f) = put(&bent, &quad, [2., 0., 0.]);
        assert_eq!(f, [[1, 2, 4, 4], [2, 0, 4, 4], [0, 2, 3, 3]]);
        assert!((total(&v, &f) - before).abs() < 1e-12);
    }

    #[test]
    fn a_point_on_a_shared_side_splits_both_faces() {
        let v = [
            [0., 0., 0.],
            [2., 0., 0.],
            [2., 2., 0.],
            [0., 2., 0.],
            [4., 0., 0.],
            [4., 2., 0.],
        ];
        let f = [[0, 1, 2, 3], [1, 4, 5, 2]];
        // Beside the side by less than the limit: on it.
        let (nv, nf) = put(&v, &f, [2.0 - 1e-7, 1.5, 0.]);
        assert!(nv[6][0] == 2. && (nv[6][1] - 1.5).abs() < 1e-6, "{nv:?}");
        assert_eq!(nf.len(), 6);
        assert_eq!(total(&nv, &nf), 8.0);
        let e = edges(&nf);
        assert!(!e.contains_key(&[1, 2]) && e[&[1, 6]].len() == 2 && e[&[2, 6]].len() == 2);
    }

    #[test]
    fn a_corner_is_refused_and_the_distance_told() {
        let f = [[0, 1, 2, 3]];
        let (k, place, d) = nearest_place(&SQUARE, &f, [4., 4., 0.]).unwrap();
        assert_eq!(d, 0.0);
        assert_eq!(insert_point(&SQUARE, &f, k, place), None);
        let (_, place, d) = nearest_place(&SQUARE, &f, [2., -3., 4.]).unwrap();
        assert_eq!((place.point(&SQUARE), d), ([2., 0., 0.], 5.0));
        // No area, or a missing vertex: no place.
        assert_eq!(
            nearest_place(&SQUARE, &[[0, 1, 1, 1], [0, 1, 9, 9]], [0.; 3]),
            None
        );
    }

    #[test]
    fn a_fill_is_one_face_with_the_same_triangles() {
        assert_eq!(single_face(&[[3, 5, 7]]), Some([3, 5, 7, 7]));
        // 1-2-3-4 filled across 2-4.
        assert_eq!(single_face(&[[1, 2, 4], [2, 3, 4]]), Some([2, 3, 4, 1]));
        assert_eq!(single_face(&[[0, 1, 2], [0, 2, 3], [0, 3, 4]]), None);
        assert_eq!(single_face(&[]), None);
    }
}
