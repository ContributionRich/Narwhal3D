// SPDX-License-Identifier: GPL-3.0-or-later
//! Which faces of a polygon mesh the ExtractMeshFacesBy..., ExtractDuplicateMeshFaces and
//! ExtractConnectedMeshFaces commands take (#1665-#1670). Faces are those of
//! [`mesh_edit`](crate::mesh_edit): four vertex indices, a triangle repeating its last.
//! Each function returns face indices in ascending order; nothing is moved or re-meshed.
//! A quad's area and its normal are read on the two triangles cut from its first corner,
//! as the mesh is drawn.
use crate::mesh_edit::{corners, Face, P3};
use narwhal_detmath::DetMath;
use std::collections::HashMap;

/// OURS: the slack, in degrees, on an angle bound, for rounding in the normals.
const ANGLE_SLACK: f64 = 1e-9;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

fn points(v: &[P3], f: &Face) -> Vec<P3> {
    corners(f).iter().map(|&k| v[k as usize]).collect()
}

/// The vector areas of the face's triangles.
fn triangle_areas(p: &[P3]) -> impl Iterator<Item = P3> + '_ {
    (1..p.len() - 1).map(|i| {
        let n = cross(sub(p[i], p[0]), sub(p[i + 1], p[0]));
        [n[0] / 2.0, n[1] / 2.0, n[2] / 2.0]
    })
}

/// The area of a face: a quad is its two triangles.
pub fn face_area(v: &[P3], f: &Face) -> f64 {
    triangle_areas(&points(v, f)).map(len).sum()
}

/// The face normal (not unit length); zero for a face without one.
fn normal(v: &[P3], f: &Face) -> P3 {
    triangle_areas(&points(v, f)).fold([0.0; 3], add)
}

/// The angle between two vectors in degrees.
fn angle(a: P3, b: P3) -> f64 {
    len(cross(a, b)).datan2(dot(a, b)).to_degrees()
}

fn select(faces: &[Face], keep: impl Fn(&Face) -> bool) -> Vec<usize> {
    (0..faces.len()).filter(|&i| keep(&faces[i])).collect()
}

/// The faces whose area is from `min` to `max`, both included.
pub fn by_area(v: &[P3], faces: &[Face], min: f64, max: f64) -> Vec<usize> {
    select(faces, |f| (min..=max).contains(&face_area(v, f)))
}

/// Aspect ratio = longest edge / shortest altitude. The shortest altitude is the least,
/// over the face's edges, of the farthest corner's distance from that edge's line: a
/// triangle's shortest altitude, a rectangle's short side. An equilateral triangle has
/// 2/sqrt(3), a square 1. A face with no altitude has an infinite ratio.
pub fn aspect_ratio(v: &[P3], f: &Face) -> f64 {
    let p = points(v, f);
    let n = p.len();
    let mut longest: f64 = 0.0;
    let mut altitude = f64::INFINITY;
    for i in 0..n {
        let edge = sub(p[(i + 1) % n], p[i]);
        let l = len(edge);
        // A repeated corner is no edge.
        if l == 0.0 {
            continue;
        }
        longest = longest.max(l);
        let far = p
            .iter()
            .map(|&q| len(cross(edge, sub(q, p[i]))) / l)
            .fold(0.0, f64::max);
        altitude = altitude.min(far);
    }
    if longest > 0.0 && altitude > 0.0 {
        longest / altitude
    } else {
        f64::INFINITY
    }
}

/// The faces whose [`aspect_ratio`] exceeds `ratio`.
pub fn by_aspect_ratio(v: &[P3], faces: &[Face], ratio: f64) -> Vec<usize> {
    select(faces, |f| aspect_ratio(v, f) > ratio)
}

/// The draft angle of a face: 90 degrees minus the angle between its normal and `pull`, so
/// a wall along `pull` is 0, a face looking along it 90 and one looking back -90. `None`
/// for a face without a normal.
pub fn draft_angle(v: &[P3], f: &Face, pull: P3) -> Option<f64> {
    let n = normal(v, f);
    (len(n) > 0.0).then(|| 90.0 - angle(n, pull))
}

/// The faces whose [`draft_angle`] is from `min` to `max` degrees, both included.
pub fn by_draft_angle(v: &[P3], faces: &[Face], pull: P3, min: f64, max: f64) -> Vec<usize> {
    let range = min - ANGLE_SLACK..=max + ANGLE_SLACK;
    select(faces, |f| {
        draft_angle(v, f, pull).is_some_and(|d| range.contains(&d))
    })
}

/// The faces with an edge shorter (or, `longer`, longer) than `length`.
pub fn by_edge_length(v: &[P3], faces: &[Face], length: f64, longer: bool) -> Vec<usize> {
    select(faces, |f| {
        let p = points(v, f);
        (0..p.len()).any(|i| {
            let l = len(sub(p[(i + 1) % p.len()], p[i]));
            if longer {
                l > length
            } else {
                l < length
            }
        })
    })
}

/// Whether the mesh has an edge with one face only, corners at equal positions being one.
pub fn is_open(v: &[P3], faces: &[Face]) -> bool {
    let mut uses: HashMap<([u64; 3], [u64; 3]), usize> = HashMap::new();
    for f in faces {
        for e in edge_keys(v, f) {
            *uses.entry(e).or_default() += 1;
        }
    }
    uses.values().any(|&n| n == 1)
}

/// The face's edges by the positions of their ends; an edge of no length is none.
fn edge_keys(v: &[P3], f: &Face) -> Vec<([u64; 3], [u64; 3])> {
    // Adding 0.0 makes -0.0 equal to 0.0.
    let key = |k: u32| v[k as usize].map(|x| (x + 0.0).to_bits());
    let c = corners(f);
    (0..c.len())
        .map(|i| {
            let (a, b) = (key(c[i]), key(c[(i + 1) % c.len()]));
            (a.min(b), a.max(b))
        })
        .filter(|(a, b)| a != b)
        .collect()
}

/// Whether the corners of `a` and `b` pair off one to one within `tol`, in any order.
fn same_corners(a: &[P3], b: &[P3], tol: f64) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut used = vec![false; b.len()];
    a.iter().all(|&p| {
        let k = (0..b.len()).find(|&k| !used[k] && len(sub(p, b[k])) <= tol);
        k.inspect(|&k| used[k] = true).is_some()
    })
}

/// The faces that repeat an earlier face: the same corner positions within `tol`, however
/// wound or numbered. The first of each set is kept and is not returned.
pub fn duplicates(v: &[P3], faces: &[Face], tol: f64) -> Vec<usize> {
    // Kept faces by the grid cell of their centre; equal faces have centres within `tol`,
    // so in the same or a neighbouring cell.
    let size = if tol > 0.0 { 2.0 * tol } else { 1.0 };
    let mut grid: HashMap<[i64; 3], Vec<Vec<P3>>> = HashMap::new();
    let mut out = Vec::new();
    for (i, f) in faces.iter().enumerate() {
        let p = points(v, f);
        let sum = p.iter().copied().fold([0.0; 3], add);
        let cell = sum.map(|x| (x / p.len() as f64 / size).floor() as i64);
        let repeated = (0..27).any(|k| {
            let near = [
                cell[0].saturating_add(k / 9 - 1),
                cell[1].saturating_add(k / 3 % 3 - 1),
                cell[2].saturating_add(k % 3 - 1),
            ];
            grid.get(&near)
                .is_some_and(|kept| kept.iter().any(|q| same_corners(&p, q, tol)))
        });
        if repeated {
            out.push(i);
        } else {
            grid.entry(cell).or_default().push(p);
        }
    }
    out
}

/// Normals this close (degrees) count as coplanar for `connected` at angle 0.
const COPLANAR_DEGREES: f64 = 1e-6;

/// The faces reached from face `start` across shared edges (two corners at equal positions,
/// so unwelded seams connect too). With `max_angle` above 0 an edge is crossed only when
/// the normals of its two faces differ by less than that many degrees; at 0 only coplanar
/// neighbours (within [`COPLANAR_DEGREES`]) are crossed. 180 reaches every connected face.
pub fn connected(v: &[P3], faces: &[Face], start: usize, max_angle: f64) -> Vec<usize> {
    connected_by(v, faces, start, max_angle, false)
}

/// [`connected`] with the reference's "Less than / Greater than" mode (MEASURED help: "Extract
/// faces connected with angle: Less than / Greater than ___ degrees"). With `greater` an edge
/// is crossed only when the normals of its two faces differ by MORE than `angle` (at 0: by
/// more than [`COPLANAR_DEGREES`]); DERIVED reading of the option, as the help gives no more.
pub fn connected_by(
    v: &[P3],
    faces: &[Face],
    start: usize,
    max_angle: f64,
    greater: bool,
) -> Vec<usize> {
    if start >= faces.len() {
        return Vec::new();
    }
    let mut at: HashMap<([u64; 3], [u64; 3]), Vec<usize>> = HashMap::new();
    for (i, f) in faces.iter().enumerate() {
        for e in edge_keys(v, f) {
            at.entry(e).or_default().push(i);
        }
    }
    let normals: Vec<P3> = faces.iter().map(|f| normal(v, f)).collect();
    // 0 (or less): only the faces coplanar with their neighbour, as the reference's
    // "a setting of 0 gives the connected faces planar with the one picked".
    let crossed = |a: usize, b: usize| {
        if len(normals[a]) <= 0.0 || len(normals[b]) <= 0.0 {
            return false;
        }
        let t = angle(normals[a], normals[b]);
        if greater {
            t > max_angle.max(COPLANAR_DEGREES)
        } else if max_angle <= 0.0 {
            t <= COPLANAR_DEGREES
        } else {
            t < max_angle
        }
    };
    let mut seen = vec![false; faces.len()];
    seen[start] = true;
    let mut stack = vec![start];
    while let Some(i) = stack.pop() {
        for e in edge_keys(v, &faces[i]) {
            for &k in &at[&e] {
                if !seen[k] && crossed(i, k) {
                    seen[k] = true;
                    stack.push(k);
                }
            }
        }
    }
    (0..faces.len()).filter(|&i| seen[i]).collect()
}

/// The angle in degrees between the normals of faces `a` and `b` (ExtractConnectedMeshFaces
/// "Select faces to measure angle", MEASURED help: "Select two mesh faces to specify the
/// angle"); `None` for a face without a normal or an index out of range.
pub fn face_angle(v: &[P3], faces: &[Face], a: usize, b: usize) -> Option<f64> {
    let (na, nb) = (normal(v, faces.get(a)?), normal(v, faces.get(b)?));
    (len(na) > 0.0 && len(nb) > 0.0).then(|| angle(na, nb))
}

/// BorderOnly (MEASURED help: "Makes polylines out of the edges of the selected mesh faces"):
/// the border of the faces `take` -- the edges just one of them uses, compared by the
/// positions of their ends, so an unwelded seam inside the set is no border -- chained into
/// runs of vertex indices ([`chain`](crate::mesh_edit::chain), never broken by angle). The
/// points are the mesh vertices themselves: nothing is moved.
pub fn border(v: &[P3], faces: &[Face], take: &[usize]) -> Vec<Vec<u32>> {
    let key = |k: u32| v[k as usize].map(|x| (x + 0.0).to_bits());
    let mut first: HashMap<[u64; 3], u32> = HashMap::new();
    for k in 0..v.len() as u32 {
        first.entry(key(k)).or_insert(k);
    }
    let one = |k: u32| first[&key(k)];
    let mut uses: std::collections::BTreeMap<[u32; 2], usize> = Default::default();
    for &i in take.iter().filter(|&&i| i < faces.len()) {
        let c = corners(&faces[i]);
        for j in 0..c.len() {
            let (a, b) = (one(c[j]), one(c[(j + 1) % c.len()]));
            if a != b {
                *uses.entry([a.min(b), a.max(b)]).or_default() += 1;
            }
        }
    }
    let edges: Vec<[u32; 2]> = uses.into_iter().filter(|e| e.1 == 1).map(|e| e.0).collect();
    crate::mesh_edit::chain(v, &edges, 180.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box of side 1 as twelve triangles, wound outward, at x = `o`.
    fn tri_box(o: f64) -> (Vec<P3>, Vec<Face>) {
        let c = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
        let v = (0..8)
            .map(|i| {
                let [x, y] = c[i % 4];
                [o + x, y, if i < 4 { 0.0 } else { 1.0 }]
            })
            .collect();
        let quads = [
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ];
        let f = quads
            .iter()
            .flat_map(|q: &[u32; 4]| [[q[0], q[1], q[2], q[2]], [q[0], q[2], q[3], q[3]]])
            .collect();
        (v, f)
    }

    #[test]
    fn a_quad_area_is_its_two_triangles_and_the_range_includes_its_ends() {
        let v = [
            [0., 0., 0.],
            [2., 0., 0.],
            [2., 2., 0.],
            [0., 2., 0.],
            [3., 0., 0.],
        ];
        let f = [[0, 1, 2, 3], [1, 4, 2, 2]];
        assert_eq!(face_area(&v, &f[0]), 4.0);
        assert_eq!(face_area(&v, &f[1]), 1.0);
        assert_eq!(by_area(&v, &f, 4.0, 4.0), [0]);
        assert_eq!(by_area(&v, &f, 0.0, 1.0), [1]);
        assert_eq!(by_area(&v, &f, 1.5, 3.5), [0usize; 0]);
        assert_eq!(by_area(&v, &f, 4.0, 1.0), [0usize; 0]);
    }

    #[test]
    fn aspect_ratio_is_longest_edge_over_shortest_altitude() {
        let h = 3f64.sqrt() / 2.0;
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [0.5, h, 0.],
            [0.5, 0.01, 0.],
            [4., 0., 0.],
            [4., 1., 0.],
            [0., 1., 0.],
            [2., 0., 0.],
        ];
        let equilateral = [0, 1, 2, 2];
        let sliver = [0, 1, 3, 3];
        assert!((aspect_ratio(&v, &equilateral) - 2.0 / 3f64.sqrt()).abs() < 1e-12);
        assert!((aspect_ratio(&v, &sliver) - 100.0).abs() < 1e-9);
        assert_eq!(aspect_ratio(&v, &[0, 4, 5, 6]), 4.0, "a 4 by 1 rectangle");
        assert_eq!(aspect_ratio(&v, &[0, 1, 7, 7]), f64::INFINITY, "collinear");
        assert_eq!(by_aspect_ratio(&v, &[equilateral, sliver], 10.0), [1]);
        assert_eq!(by_aspect_ratio(&v, &[[0, 4, 5, 6]], 4.0), [0usize; 0]);
    }

    #[test]
    fn draft_angle_of_a_box_is_0_on_the_sides_90_on_top_and_minus_90_below() {
        let (v, f) = tri_box(0.0);
        let up = [0., 0., 2.];
        assert_eq!(
            by_draft_angle(&v, &f, up, -5.0, 5.0),
            (4..12).collect::<Vec<_>>()
        );
        assert_eq!(by_draft_angle(&v, &f, up, 85.0, 90.0), [2, 3]);
        assert_eq!(by_draft_angle(&v, &f, up, -90.0, -85.0), [0, 1]);
        assert_eq!(
            by_draft_angle(&v, &f, up, 0.0, 0.0).len(),
            8,
            "bounds included"
        );
        assert_eq!(by_draft_angle(&v, &f, [0., 0., -1.], 85.0, 90.0), [0, 1]);
        assert_eq!(draft_angle(&v, &[0, 0, 0, 0], up), None);
    }

    #[test]
    fn edge_length_is_strictly_shorter_or_longer() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1.005, 0., 0.],
        ];
        let f = [[0, 1, 2, 3], [1, 4, 2, 2]];
        assert_eq!(by_edge_length(&v, &f, 0.01, false), [1]);
        assert_eq!(by_edge_length(&v, &f, 1.0, false), [1]);
        assert_eq!(
            by_edge_length(&v, &f, 1.0, true),
            [1],
            "the slant edge only"
        );
    }

    #[test]
    fn duplicates_ignore_winding_and_numbering_and_keep_the_first() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1.0004, 0.9996, 0.],
            [0., 0., 0.],
        ];
        let f = [
            [0, 1, 2, 2],
            [0, 2, 3, 3],
            [2, 1, 0, 0],
            [5, 1, 4, 4],
            [0, 1, 2, 3],
        ];
        assert_eq!(duplicates(&v, &f, 0.001), [2, 3]);
        assert_eq!(duplicates(&v, &f, 0.0), [2]);
        let (v, f) = tri_box(0.0);
        assert!(duplicates(&v, &f, 0.001).is_empty());
    }

    #[test]
    fn connected_stops_at_the_angle_and_at_another_piece() {
        let (mut v, mut f) = tri_box(0.0);
        let (w, g) = tri_box(3.0);
        v.extend(w);
        f.extend(g.iter().map(|t| t.map(|k| k + 8)));
        // 0: the coplanar faces only (the picked face's side of the box).
        assert_eq!(connected(&v, &f, 3, 0.0), [2, 3]);
        assert_eq!(connected(&v, &f, 13, 0.0), [12, 13]);
        assert_eq!(connected(&v, &f, 3, 180.0), (0..12).collect::<Vec<_>>());
        assert_eq!(connected(&v, &f, 13, 180.0), (12..24).collect::<Vec<_>>());
        assert_eq!(connected(&v, &f, 3, 30.0), [2, 3]);
        assert_eq!(
            connected(&v, &f, 3, 90.0),
            [2, 3],
            "below, not at, the angle"
        );
        assert_eq!(connected(&v, &f, 3, 91.0).len(), 12);
        assert!(connected(&v, &f, 24, 0.0).is_empty());
    }

    #[test]
    fn a_box_is_closed_until_a_face_is_gone() {
        let (v, f) = tri_box(0.0);
        assert!(!is_open(&v, &f));
        assert!(is_open(&v, &f[1..]));
    }

    #[test]
    fn connected_crosses_an_unwelded_seam_but_not_a_bare_corner() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 1., 0.],
            [2., 1., 0.],
            [1., 2., 0.],
        ];
        let f = [[0, 1, 2, 2], [3, 5, 4, 4], [5, 6, 7, 7]];
        assert_eq!(connected(&v, &f, 0, 0.0), [0, 1]);
    }

    #[test]
    fn greater_than_crosses_only_the_sharper_edges() {
        let (v, f) = tri_box(0.0);
        // Every box edge is 90 degrees: more than 90 crosses none, more than 89 all.
        assert_eq!(connected_by(&v, &f, 3, 90.0, true), [3]);
        assert_eq!(connected_by(&v, &f, 3, 89.0, true).len(), 12);
        assert_eq!(connected_by(&v, &f, 3, 90.0, false), [2, 3]);
        assert_eq!(face_angle(&v, &f, 3, 4), Some(90.0));
        assert_eq!(face_angle(&v, &f, 2, 3), Some(0.0));
        assert_eq!(face_angle(&v, &f, 2, 99), None);
    }

    #[test]
    fn border_is_the_outline_of_the_taken_faces_and_skips_unwelded_seams() {
        let (v, f) = tri_box(0.0);
        let top = border(&v, &f, &[2, 3]);
        assert_eq!(top.len(), 1, "{top:?}");
        assert_eq!(top[0].len(), 5, "a closed square: {top:?}");
        assert_eq!(top[0].first(), top[0].last());
        assert!(top[0].iter().all(|&k| v[k as usize][2] == 1.0));
        // Two squares, unwelded along x = 1: one outline of six edges.
        let v = vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
            [1., 1., 0.],
        ];
        let f = [[0, 1, 2, 3], [4, 5, 6, 7]];
        let b = border(&v, &f, &[0, 1]);
        assert_eq!((b.len(), b[0].len()), (1, 7), "{b:?}");
        assert_eq!(border(&v, &f, &[1])[0].len(), 5);
    }
}
