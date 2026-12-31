//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance tests for MergeFaces (`mesh_merge`, #1790).
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::mesh_edit::{Face, P3};
use narwhal_pure_core::mesh_merge::merge;
use std::collections::BTreeMap;

/// `n` x `m` unit squares, corner (x, y) at x + (n + 1) y, placed by `at`.
fn sheet(n: u32, m: u32, at: impl Fn(f64, f64) -> P3) -> (Vec<P3>, Vec<Face>) {
    let v = (0..(n + 1) * (m + 1))
        .map(|k| at(f64::from(k % (n + 1)), f64::from(k / (n + 1))))
        .collect();
    let f = (0..n * m)
        .map(|k| {
            let a = k % n + (n + 1) * (k / n);
            [a, a + 1, a + n + 2, a + n + 1]
        })
        .collect();
    (v, f)
}

fn flat(x: f64, y: f64) -> P3 {
    [x, y, 0.0]
}

fn cross(a: P3, b: P3, c: P3) -> P3 {
    let (u, w) = (
        [0, 1, 2].map(|k| b[k] - a[k]),
        [0, 1, 2].map(|k| c[k] - a[k]),
    );
    [
        u[1] * w[2] - u[2] * w[1],
        u[2] * w[0] - u[0] * w[2],
        u[0] * w[1] - u[1] * w[0],
    ]
}

/// The area, each face the sum of its two triangles, and none turned over against `up`.
fn area(v: &[P3], f: &[Face], up: P3) -> f64 {
    let mut sum = 0.0;
    for q in f {
        for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
            let n = cross(v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
            let d = n[0] * up[0] + n[1] * up[1] + n[2] * up[2];
            assert!(d >= 0.0, "{q:?} is turned over");
            sum += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0;
        }
    }
    sum
}

/// The length of the edges only one face has, by position.
fn open_length(v: &[P3], f: &[Face]) -> f64 {
    let mut edges: BTreeMap<[[u64; 3]; 2], (u32, f64)> = BTreeMap::new();
    for q in f {
        let n = if q[2] == q[3] { 3 } else { 4 };
        for i in 0..n {
            let (a, b) = (v[q[i] as usize], v[q[(i + 1) % n] as usize]);
            let mut key = [a, b].map(|p| p.map(|x| (x + 0.0).to_bits()));
            key.sort();
            let long = (0..3).map(|k| (a[k] - b[k]).dpowi(2)).sum::<f64>().sqrt();
            let e = edges.entry(key).or_insert((0, long));
            e.0 += 1;
        }
    }
    edges.values().filter(|e| e.0 == 1).map(|e| e.1).sum()
}

const UP: P3 = [0.0, 0.0, 1.0];

/// The issue's first test: a flat 4 x 4 grid is one face with the same area and outline.
#[test]
fn a_flat_grid_becomes_one_face() {
    let (v, f) = sheet(4, 4, flat);
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.before, m.after, m.regions), (16, 1, 1));
    let mut corners = m.faces[0].map(|i| v[i as usize]);
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let want = [[0., 0., 0.], [0., 4., 0.], [4., 0., 0.], [4., 4., 0.]];
    assert_eq!((corners, m.faces.len()), (want, 1));
    assert_eq!(area(&v, &m.faces, UP), 16.0);
    // Both ways round, and as triangles.
    let back: Vec<Face> = f.iter().map(|q| [q[3], q[2], q[1], q[0]]).collect();
    let m = merge(&v, &back, None).unwrap();
    assert_eq!(area(&v, &m.faces, [0., 0., -1.]), 16.0);
    let thirds: Vec<Face> = (f.iter())
        .flat_map(|q| [[q[0], q[1], q[2], q[2]], [q[0], q[2], q[3], q[3]]])
        .collect();
    assert_eq!(merge(&v, &thirds, None).unwrap().after, 1);
}

/// The issue's second test: nothing on a curved mesh merges, and nothing is called flat that
/// is only nearly so.
#[test]
fn a_curved_mesh_has_nothing_to_merge() {
    let (v, f) = sheet(4, 4, |x, y| [x, y, 0.1 * x * x + 0.07 * y * y]);
    assert_eq!(merge(&v, &f, None), None);
    let bump = |z: f64| {
        let (mut v, f) = sheet(2, 1, flat);
        v[2][2] = z;
        v[5][2] = z;
        merge(&v, &f, None)
    };
    assert_eq!(bump(1e-9), None);
    assert_eq!(bump(0.0).unwrap().after, 1);
    // One face, or none, has no neighbour.
    let (v, f) = sheet(1, 1, flat);
    assert_eq!(merge(&v, &f, None), None);
    assert_eq!(merge(&v, &[], None), None);
}

/// A turned plane far from the origin is flat to the rounding of its coordinates.
#[test]
fn a_turned_grid_is_flat_to_rounding() {
    let (s, c) = 0.7f64.dsin_cos();
    let at = |x: f64, y: f64| {
        let (x, y) = (0.3 * x, 0.3 * y);
        let (a, b) = (c * x - s * y, s * x + c * y);
        [1000.0 + a, 2000.0 + c * b, 3000.0 + s * b]
    };
    let (v, f) = sheet(9, 7, at);
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.before, m.after), (63, 1));
    let up = [0.0, -s, c];
    assert!((area(&v, &m.faces, up) - 63.0 * 0.09).abs() < 1e-9);
}

/// A box of 2 x 2 x 2 squares a side stays closed as six faces: the corners halfway along
/// an edge go from both sides. With one side out of the choice they stay on its edges.
#[test]
fn a_box_merges_to_six_faces_and_stays_closed() {
    let (mut v, mut f) = (Vec::new(), Vec::new());
    for side in 0..6 {
        let (w, g) = sheet(2, 2, |x, y| match side {
            0 => [y, x, 0.0],
            1 => [x, y, 2.0],
            2 => [x, 0.0, y],
            3 => [y, 2.0, x],
            4 => [0.0, y, x],
            _ => [2.0, x, y],
        });
        // Each side has its own vertices, as openNURBS stores a mesh box.
        let o = v.len() as u32;
        v.extend(w);
        f.extend(g.iter().map(|q| q.map(|i| i + o)));
    }
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.before, m.after, m.regions), (24, 6, 6));
    assert_eq!(open_length(&v, &m.faces), 0.0);
    // The bottom is faces 0 to 3.
    let rest: Vec<usize> = (4..24).collect();
    let m = merge(&v, &f, Some(&rest)).unwrap();
    assert_eq!(m.faces[..4], f[..4]);
    assert_eq!((m.before, m.regions), (20, 5));
    // One quad on top; a wall with five corners is a quad and a triangle.
    assert_eq!(m.after, 1 + 4 * 2);
    assert_eq!(open_length(&v, &m.faces), 0.0);
}

/// Holes and notches stay: a plate with two square holes and a missing corner.
#[test]
fn a_plate_keeps_its_holes_and_notches() {
    let (v, f) = sheet(8, 5, flat);
    // The squares (1, 1), (5, 2), (5, 3), (7, 4).
    let gone = [9, 21, 29, 39];
    let f: Vec<Face> = (0..f.len())
        .filter(|k| !gone.contains(k))
        .map(|k| f[k])
        .collect();
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.before, m.regions), (36, 1));
    assert_eq!(area(&v, &m.faces, UP), 36.0);
    assert_eq!(open_length(&v, &m.faces), 26.0 + 4.0 + 6.0);
    // 14 corners and two holes are 16 triangles; at best half as many quads.
    assert!((8..=10).contains(&m.after), "{}", m.after);
    assert_eq!(m.faces.len(), m.after);
}

/// A ring that touches itself at a corner, and faces that meet only there.
#[test]
fn faces_that_touch_at_a_corner_stay_apart() {
    // Without the middle square of 3 x 3 and a corner square: hole and outside touch.
    let (v, f) = sheet(3, 3, flat);
    let ring: Vec<Face> = (0..9)
        .filter(|k| ![0, 4].contains(k))
        .map(|k| f[k])
        .collect();
    let m = merge(&v, &ring, None).unwrap();
    assert_eq!((m.before, m.regions), (7, 1));
    assert_eq!(area(&v, &m.faces, UP), 7.0);
    assert_eq!(open_length(&v, &m.faces), 12.0 + 4.0);
    // Two strips of two squares that share one corner only.
    let (v, f) = sheet(4, 2, flat);
    let two = [f[0], f[1], f[6], f[7]];
    let m = merge(&v, &two, None).unwrap();
    assert_eq!((m.before, m.after, m.regions), (4, 2, 2));
    assert_eq!(area(&v, &m.faces, UP), 4.0);
}

/// The tip of a triangle on a straight side of its own region: the corner there stays.
#[test]
fn a_tip_on_a_straight_side_stays() {
    let (v, f) = sheet(3, 3, flat);
    let mut part = vec![f[0], f[1], f[2], [5, 9, 8, 8], [5, 10, 9, 9], f[5]];
    part.extend(&f[6..]);
    for _ in 0..2 {
        let m = merge(&v, &part, None).unwrap();
        assert_eq!((m.before, m.regions), (9, 1));
        assert_eq!(area(&v, &m.faces, UP), 8.0);
        assert!(m.faces.iter().filter(|q| q.contains(&5)).count() >= 3);
        assert!((open_length(&v, &m.faces) - open_length(&v, &part)).abs() < 1e-12);
        part.reverse();
    }
}

/// Faces that run the other way round, and three faces at one edge, are not joined.
#[test]
fn turned_faces_and_shared_edges_are_borders() {
    let (v, mut f) = sheet(4, 1, flat);
    f[2] = [f[2][3], f[2][2], f[2][1], f[2][0]];
    f[3] = [f[3][3], f[3][2], f[3][1], f[3][0]];
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.after, m.regions), (2, 2));
    // A wall across the middle of four squares: the floor stays two regions.
    let (mut v, mut f) = sheet(4, 1, flat);
    v.extend([[2., 0., 1.], [2., 1., 1.]]);
    f.push([2, 7, 11, 10]);
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.before, m.after, m.regions), (4, 2, 2));
    assert_eq!(m.faces[2], [2, 7, 11, 10]);
}

/// A wall that stands inside a floor: the floor keeps an edge under it, in one piece.
#[test]
fn a_floor_keeps_the_foot_of_a_wall() {
    let (mut v, mut f) = sheet(4, 4, flat);
    // On (2, 1), (2, 2), (2, 3), which are the vertices 7, 12 and 17.
    v.extend([1., 2., 3.].map(|y| [2., y, 1.]));
    f.extend([[7, 12, 26, 25], [12, 17, 27, 26]]);
    let m = merge(&v, &f, None).unwrap();
    assert_eq!((m.before, m.regions), (18, 2));
    // The wall is one face on the edge from 7 to 17, with two of the floor on the same edge.
    let foot = |q: &&Face| q.contains(&7) && q.contains(&17);
    assert_eq!(m.faces.iter().filter(foot).count(), 3, "{:?}", m.faces);
    assert!(m.faces.iter().all(|q| !q.contains(&12)));
    let floor: Vec<Face> = (m.faces.iter().copied())
        .filter(|q| q.iter().all(|i| *i < 25))
        .collect();
    assert_eq!(area(&v, &floor, UP), 16.0);
    assert_eq!(open_length(&v, &m.faces), 16.0 + 4.0);
}

/// The nearest corner to a hole can be behind a gap, or behind another hole.
#[test]
fn holes_are_joined_past_gaps_and_other_holes() {
    let without = |gone: &dyn Fn(u32, u32) -> bool| {
        let (v, f) = sheet(12, 12, flat);
        let f: Vec<Face> = (0..144u32)
            .filter(|k| !gone(k % 12, k / 12))
            .map(|k| f[k as usize])
            .collect();
        let m = merge(&v, &f, None).unwrap();
        assert_eq!(m.regions, 1);
        assert_eq!(m.before, f.len(), "all of it");
        assert_eq!(area(&v, &m.faces, UP), f.len() as f64);
        assert_eq!(open_length(&v, &m.faces), open_length(&v, &f));
    };
    // A slot from the top with a pocket on its far side; the hole is left of the slot.
    without(&|x, y| (x == 5 && y > 0) || [(6, 5), (3, 5)].contains(&(x, y)));
    // The corner (1, 1), and two holes on the diagonal from it.
    without(&|x, y| [(0, 0), (2, 2), (4, 4)].contains(&(x, y)));
}

/// Only the chosen faces merge, and a vertex another face needs stays.
#[test]
fn only_the_chosen_faces_merge() {
    let (v, f) = sheet(4, 4, flat);
    let m = merge(&v, &f, Some(&[0, 1, 4, 5])).unwrap();
    // The square 2 x 2 keeps the corners (2, 1) and (1, 2) of its neighbours.
    assert_eq!(m.before, 4);
    // No face can have two of the four sides at those corners in one line, and the one
    // around (2, 2) leaves two pieces: three faces are the fewest.
    assert_eq!(m.after, 3);
    assert_eq!(m.faces.len(), 12 + m.after);
    assert_eq!(area(&v, &m.faces, UP), 16.0);
    assert_eq!(open_length(&v, &m.faces), 16.0);
    // Three in a row, with corners for three neighbours above, need three faces.
    assert_eq!(merge(&v, &f, Some(&[0, 1, 2])), None);
    assert_eq!(merge(&v, &f, Some(&[0, 2, 5])), None);
    assert_eq!(merge(&v, &f, Some(&[99])), None);
}

/// Random plates of squares and triangles keep their area and outline.
#[test]
fn random_plates_keep_their_area_and_outline() {
    let mut seed = 7u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 16
    };
    let mut fewer = 0;
    for _ in 0..200 {
        let (v, f) = sheet(7, 6, |x, y| [x, y, 2.0 * x - y]);
        let mut part: Vec<Face> = Vec::new();
        for q in &f {
            match next() % 8 {
                0 | 1 => {}
                2 => part.push([q[0], q[1], q[2], q[2]]),
                3 => part.push([q[1], q[2], q[3], q[3]]),
                4 => part.extend([[q[0], q[1], q[2], q[2]], [q[0], q[2], q[3], q[3]]]),
                _ => part.push(*q),
            }
        }
        let Some(m) = merge(&v, &part, None) else {
            continue;
        };
        let up = [-2.0, 1.0, 1.0];
        assert!((area(&v, &m.faces, up) - area(&v, &part, up)).abs() < 1e-9);
        assert!((open_length(&v, &m.faces) - open_length(&v, &part)).abs() < 1e-9);
        assert!(m.after < m.before && m.faces.len() < part.len());
        fewer += part.len() - m.faces.len();
    }
    // Most squares go: about 34 faces a plate before.
    assert!(fewer > 200 * 12, "{fewer}");
}
