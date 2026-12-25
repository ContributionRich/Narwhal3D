//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Which faces of a polygon mesh to turn so that its normals agree (`UnifyMeshNormals`,
//! #1224).
//!
//! Two faces agree across a shared edge when they run along it in opposite directions.
//! Corners are the same when their coordinates are equal, so a mesh with its own vertices
//! per face is read like a welded one; nothing is moved and no tolerance is used. An edge
//! with more than two faces cannot run in opposite directions in all of them, so it neither
//! links its faces nor counts as a conflict.
//!
//! OURS: which way a piece faces once its faces agree. A piece that agrees already stays. A
//! mesh that is one closed piece points outward (signed volume). Any other piece keeps the
//! direction most of its faces have, the first face's on a tie.

use std::collections::HashMap;

/// The mesh is one-sided (a Moebius strip): no choice of directions agrees everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OneSided;

/// The corners of a face: a triangle repeats its last index, as openNURBS stores it.
fn corners(f: &[u32; 4]) -> &[u32] {
    if f[2] == f[3] {
        &f[..3]
    } else {
        f
    }
}

/// One flag per face: `true` when it must be turned. Every index must be below
/// `vertices.len()`.
pub fn faces_to_turn(vertices: &[[f64; 3]], faces: &[[u32; 4]]) -> Result<Vec<bool>, OneSided> {
    // Equal positions share one number (adding 0.0 makes -0.0 equal to 0.0).
    let mut numbers = HashMap::new();
    let same: Vec<usize> = vertices
        .iter()
        .map(|v| {
            let next = numbers.len();
            *numbers
                .entry(v.map(|x| (x + 0.0).to_bits()))
                .or_insert(next)
        })
        .collect();
    // Per edge, its faces and whether each runs from the lower to the higher number.
    let mut edges: HashMap<(usize, usize), Vec<(usize, bool)>> = HashMap::new();
    for (i, f) in faces.iter().enumerate() {
        let c = corners(f);
        for k in 0..c.len() {
            let (a, b) = (same[c[k] as usize], same[c[(k + 1) % c.len()] as usize]);
            if a != b {
                edges
                    .entry((a.min(b), a.max(b)))
                    .or_default()
                    .push((i, a < b));
            }
        }
    }
    let mut next: Vec<Vec<(usize, bool)>> = vec![Vec::new(); faces.len()];
    let mut open = vec![false; faces.len()];
    for uses in edges.values() {
        match uses[..] {
            [(f, up), (g, other)] if f != g => {
                next[f].push((g, up == other));
                next[g].push((f, up == other));
            }
            _ => uses.iter().for_each(|(f, _)| open[*f] = true),
        }
    }
    let mut turn: Vec<Option<bool>> = vec![None; faces.len()];
    let mut pieces = Vec::new();
    for start in 0..faces.len() {
        if turn[start].is_some() {
            continue;
        }
        turn[start] = Some(false);
        let mut piece = vec![start];
        let mut at = 0;
        while at < piece.len() {
            let f = piece[at];
            at += 1;
            for &(g, differ) in &next[f] {
                let want = turn[f].expect("reached") != differ;
                match turn[g] {
                    None => {
                        turn[g] = Some(want);
                        piece.push(g);
                    }
                    Some(t) if t != want => return Err(OneSided),
                    Some(_) => {}
                }
            }
        }
        pieces.push(piece);
    }
    let mut turn: Vec<bool> = turn.into_iter().map(|t| t == Some(true)).collect();
    let one = pieces.len() == 1;
    for piece in pieces {
        let turned = piece.iter().filter(|f| turn[**f]).count();
        if turned == 0 {
            continue;
        }
        let volume = if one && !piece.iter().any(|f| open[*f]) {
            signed_volume(vertices, faces, &turn)
        } else {
            0.0
        };
        if volume < 0.0 || (volume == 0.0 && 2 * turned > piece.len()) {
            for f in piece {
                turn[f] = !turn[f];
            }
        }
    }
    Ok(turn)
}

/// Six times the volume the faces enclose, positive when they point outward.
fn signed_volume(vertices: &[[f64; 3]], faces: &[[u32; 4]], turn: &[bool]) -> f64 {
    let o = vertices[faces[0][0] as usize];
    let at = |i: u32| {
        let p = vertices[i as usize];
        [p[0] - o[0], p[1] - o[1], p[2] - o[2]]
    };
    let mut sum = 0.0;
    for (f, turned) in faces.iter().zip(turn) {
        let c = corners(f);
        for k in 2..c.len() {
            let (p, q, r) = (at(c[0]), at(c[k - 1]), at(c[k]));
            let v = p[0] * (q[1] * r[2] - q[2] * r[1])
                + p[1] * (q[2] * r[0] - q[0] * r[2])
                + p[2] * (q[0] * r[1] - q[1] * r[0]);
            sum += if *turned { -v } else { v };
        }
    }
    sum
}

/// A face run the other way round, from the same first corner (so a quad keeps the diagonal
/// it is drawn with), as openNURBS turns it.
pub fn turned(f: [u32; 4]) -> [u32; 4] {
    if f[2] == f[3] {
        [f[0], f[2], f[1], f[1]]
    } else {
        [f[0], f[3], f[2], f[1]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORNERS: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 1.],
    ];
    /// A cube with its normals outward.
    const CUBE: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    /// `CUBE` with the faces in `turn` turned.
    fn cube(turn: &[usize]) -> Vec<[u32; 4]> {
        let mut f = CUBE.to_vec();
        for i in turn {
            f[*i] = turned(f[*i]);
        }
        f
    }

    fn found(v: &[[f64; 3]], f: &[[u32; 4]]) -> Vec<usize> {
        let t = faces_to_turn(v, f).unwrap();
        (0..t.len()).filter(|i| t[*i]).collect()
    }

    #[test]
    fn a_closed_mesh_points_outward_however_many_faces_were_wrong() {
        for wrong in [&[3][..], &[0], &[0, 1, 4], &[0, 1, 2, 3, 5]] {
            assert_eq!(found(&CORNERS, &cube(wrong)), wrong);
        }
    }

    #[test]
    fn a_consistent_mesh_stays_also_inside_out() {
        assert!(found(&CORNERS, &CUBE).is_empty());
        assert!(found(&CORNERS, &cube(&[0, 1, 2, 3, 4, 5])).is_empty());
        assert!(found(&CORNERS, &[]).is_empty());
    }

    /// Triangles, and four vertices of its own per face with a negative zero.
    #[test]
    fn split_vertices_and_triangles_read_like_a_welded_mesh() {
        let quads = cube(&[2]);
        let own: Vec<[f64; 3]> = quads
            .iter()
            .flat_map(|f| f.map(|i| CORNERS[i as usize]))
            .enumerate()
            .map(|(i, p)| p.map(|x| if x == 0.0 && i % 2 == 0 { -0.0 } else { x }))
            .collect();
        let faces: Vec<[u32; 4]> = (0..6).map(|i| [0, 1, 2, 3].map(|k| 4 * i + k)).collect();
        assert_eq!(found(&own, &faces), [2]);
        let mut tris: Vec<[u32; 4]> = CUBE
            .iter()
            .flat_map(|f| [[f[0], f[1], f[2], f[2]], [f[0], f[2], f[3], f[3]]])
            .collect();
        tris[7] = turned(tris[7]);
        assert_eq!(found(&CORNERS, &tris), [7]);
    }

    /// Two sheets of a triangle, one with a negative zero, still share their edge.
    #[test]
    fn a_negative_zero_is_the_same_place() {
        let v = [
            [0., 0., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [-0., 0., -0.],
            [0., 1., -0.],
            [-1., 0., 0.],
        ];
        assert_eq!(found(&v, &[[0, 1, 2, 2], [3, 4, 5, 5]]), [1]);
        assert!(found(&v, &[[0, 1, 2, 2], [4, 3, 5, 5]]).is_empty());
    }

    /// Two separate cubes, both inside out but for one face each, stay inside out: only a
    /// mesh in one piece is pointed outward.
    #[test]
    fn closed_pieces_of_one_mesh_keep_their_direction() {
        let mut v = CORNERS.to_vec();
        v.extend(CORNERS.map(|p| [p[0] + 5., p[1], p[2]]));
        let mut f = cube(&[0, 2, 3, 4, 5]);
        f.extend(cube(&[0, 1, 2, 3, 5]).iter().map(|q| q.map(|i| i + 8)));
        assert_eq!(found(&v, &f), [1, 10]);
    }

    /// Two open pieces: each goes with most of its faces.
    #[test]
    fn an_open_piece_keeps_the_direction_most_faces_have() {
        let v: Vec<[f64; 3]> = (0..16)
            .map(|i| {
                [
                    (i % 4) as f64,
                    (i / 4) as f64 + if i > 7 { 5. } else { 0. },
                    0.,
                ]
            })
            .collect();
        let quad = |i: u32| [i, i + 1, i + 5, i + 4];
        // The first face is the odd one in the first row, the last in the second.
        let faces = [
            turned(quad(0)),
            quad(1),
            quad(2),
            quad(8),
            quad(9),
            turned(quad(10)),
        ];
        assert_eq!(found(&v, &faces), [0, 5]);
    }

    /// A cavity inside a solid faces the other way; one wrong face in it goes with the rest.
    #[test]
    fn a_cavity_keeps_facing_inward() {
        let mut v = CORNERS.to_vec();
        v.extend(CORNERS.map(|p| p.map(|x| 0.25 + 0.5 * x)));
        let mut f = CUBE.to_vec();
        f.extend(CUBE.map(|q| turned(q.map(|i| i + 8))));
        assert!(found(&v, &f).is_empty());
        f[9] = turned(f[9]);
        assert_eq!(found(&v, &f), [9]);
    }

    /// Five quads in a ring with one twist have one side; without the twist they have two.
    #[test]
    fn a_moebius_strip_is_one_sided() {
        let v: Vec<[f64; 3]> = [[0., 0.], [2., 0.], [3., 2.], [1., 3.], [-1., 2.]]
            .iter()
            .flat_map(|p| [[p[0], p[1], 0.], [p[0], p[1], 1.]])
            .collect();
        let mut f: Vec<[u32; 4]> = (0..5)
            .map(|i| [2 * i, (2 * i + 2) % 10, (2 * i + 3) % 10, 2 * i + 1])
            .collect();
        assert!(found(&v, &f).is_empty());
        f[4] = [8, 1, 0, 9];
        assert_eq!(faces_to_turn(&v, &f), Err(OneSided));
    }

    /// Three sheets on one edge: that edge links nothing, the rest still agrees.
    #[test]
    fn an_edge_with_three_faces_is_no_conflict() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., -1., 0.],
            [0., 0., 1.],
            [1., 1., 0.],
        ];
        let fan = [[0, 1, 2, 2], [0, 1, 3, 3], [0, 1, 4, 4]];
        assert!(found(&v, &fan).is_empty());
        let more = [fan[0], fan[1], fan[2], [1, 2, 5, 5]];
        assert_eq!(found(&v, &more), [3]);
    }

    #[test]
    fn turning_twice_gives_the_face_back() {
        for f in [[4, 5, 6, 7], [4, 5, 6, 6]] {
            assert_ne!(turned(f), f);
            assert_eq!(turned(f)[0], f[0]);
            assert_eq!(turned(turned(f)), f);
        }
    }
}
