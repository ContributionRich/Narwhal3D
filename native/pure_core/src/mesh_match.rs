// SPDX-License-Identifier: GPL-3.0-or-later
//! The naked edges of meshes brought together (`MatchMeshEdge`, #1747).
//!
//! Vertices at one position, in one mesh or in several, are one corner and move together, so
//! nothing that meets now comes apart. An edge is naked when one face alone uses it, read by
//! position: a closed but unwelded seam is not a gap. Only corners on naked edges move.
//!
//! Between corners the nearest pairs are matched first; onto edges the later corners go
//! first, each to its nearest edge. A corner moves once, and one that something was moved to
//! stays where it is, so no chain forms and nothing moves farther than the distance. A corner
//! never moves onto another corner of its own faces, which would collapse the face.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::mesh_edit::{corners, Face, P3};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Onto the nearest corner of another naked edge.
    #[default]
    VertexToVertex,
    /// Onto the nearest point of another naked edge, or its end when that is right beside it.
    VertexToEdge,
    /// Whole edges only: both ends onto the ends of another naked edge.
    EdgeToEdge,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// The point of the segment `a`-`b` nearest to `p`; an end is that end exactly.
fn nearest_on(p: P3, a: P3, b: P3) -> P3 {
    let u = sub(b, a);
    let t = dot(sub(p, a), u) / dot(u, u);
    if t.is_nan() || t <= 0.0 {
        a
    } else if t >= 1.0 {
        b
    } else {
        [a[0] + t * u[0], a[1] + t * u[1], a[2] + t * u[2]]
    }
}

/// Where a corner at `p` goes on the segment `a`-`b`: the nearest point, or the end beside it
/// when that is no farther along the segment than the segment is away (and within
/// `distance`), so that corners facing each other over a skew gap meet.
fn landing(p: P3, a: P3, b: P3, distance: f64) -> P3 {
    let on = nearest_on(p, a, b);
    let end = if dist(on, a) <= dist(on, b) { a } else { b };
    if dist(on, end) <= dist(p, on) && dist(p, end) <= distance {
        end
    } else {
        on
    }
}

type Pair = (usize, usize);

/// The meshes read by position.
struct Corners {
    at: Vec<P3>,
    /// The corner of each vertex of each mesh.
    of: Vec<Vec<usize>>,
    /// The naked edges, low corner first, in order.
    naked: BTreeSet<Pair>,
    /// The other corners of the faces at each corner.
    mates: Vec<BTreeSet<usize>>,
}

impl Corners {
    fn new(meshes: &[(Vec<P3>, Vec<Face>)]) -> Self {
        let mut numbers = HashMap::new();
        let mut at = Vec::new();
        let mut of = Vec::new();
        for (v, _) in meshes {
            let mut mine = Vec::with_capacity(v.len());
            for p in v {
                // Adding 0.0 makes -0.0 equal to 0.0.
                let k = *numbers
                    .entry(p.map(|c| (c + 0.0).to_bits()))
                    .or_insert_with(|| {
                        at.push(*p);
                        at.len() - 1
                    });
                mine.push(k);
            }
            of.push(mine);
        }
        let mut uses: BTreeMap<Pair, usize> = BTreeMap::new();
        let mut mates = vec![BTreeSet::new(); at.len()];
        for ((_, faces), of) in meshes.iter().zip(&of) {
            for f in faces {
                let c: Vec<usize> = corners(f).iter().map(|&k| of[k as usize]).collect();
                for (i, &a) in c.iter().enumerate() {
                    let b = c[(i + 1) % c.len()];
                    if a != b {
                        *uses.entry((a.min(b), a.max(b))).or_default() += 1;
                    }
                    mates[a].extend(c.iter().copied().filter(|&m| m != a));
                }
            }
        }
        let naked = uses
            .into_iter()
            .filter(|(_, n)| *n == 1)
            .map(|(e, _)| e)
            .collect();
        Self {
            at,
            of,
            naked,
            mates,
        }
    }
}

/// The matching while it runs.
struct Matching {
    c: Corners,
    /// Where each corner is now.
    now: Vec<P3>,
    moved: Vec<bool>,
    target: Vec<bool>,
}

impl Matching {
    /// Whether corner `k` may go to `to`: it has not moved, nothing was moved to it, and no
    /// other corner of its faces is there.
    fn may_move(&self, k: usize, to: P3) -> bool {
        !self.moved[k] && !self.target[k] && self.c.mates[k].iter().all(|&m| self.now[m] != to)
    }

    fn put(&mut self, k: usize, to: P3) {
        self.now[k] = to;
        self.moved[k] = true;
    }

    /// Which of two corners goes to the other: the later one if it can, else the earlier.
    fn choose(&self, a: usize, b: usize) -> Option<Pair> {
        let (low, high) = (a.min(b), a.max(b));
        [(high, low), (low, high)]
            .into_iter()
            .find(|&(k, to)| !self.moved[to] && self.may_move(k, self.now[to]))
    }

    fn join(&mut self, (k, to): Pair) {
        self.put(k, self.now[to]);
        self.target[to] = true;
    }
}

/// Calls `found(i, j)` for each corner of `points` and box of `boxes` closer than `distance`
/// along the axis the points spread most on.
fn sweep(points: &[P3], boxes: &[(P3, P3)], distance: f64, mut found: impl FnMut(usize, usize)) {
    let spread = |a: usize| {
        let (lo, hi) = points
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
                (l.min(p[a]), h.max(p[a]))
            });
        hi - lo
    };
    let axis = (1..3).fold(0, |m, a| if spread(a) > spread(m) { a } else { m });
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|&i, &j| points[i][axis].total_cmp(&points[j][axis]));
    // A little more than the distance: the exact test is the caller's.
    let reach = distance * (1.0 + 1e-9);
    for (j, (a, b)) in boxes.iter().enumerate() {
        let (lo, hi) = (a[axis].min(b[axis]), a[axis].max(b[axis]));
        let first = order.partition_point(|&i| lo - points[i][axis] > reach);
        for &i in order[first..]
            .iter()
            .take_while(|&&i| points[i][axis] - hi <= reach)
        {
            found(i, j);
        }
    }
}

/// The vertices of `meshes` with the gaps between naked edges no wider than `distance`
/// closed, in the same order. Where either side could move, the later one does. Vertices and
/// faces keep their number: a corner moved into the middle of an edge does not split it.
pub fn match_edges(meshes: &[(Vec<P3>, Vec<Face>)], distance: f64, mode: Mode) -> Vec<Vec<P3>> {
    let c = Corners::new(meshes);
    let rim: Vec<usize> = c
        .naked
        .iter()
        .flat_map(|&(a, b)| [a, b])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let points: Vec<P3> = rim.iter().map(|&k| c.at[k]).collect();
    // Gaps that differ by rounding alone count as equal, so that one side moves as a whole.
    let rank = |d: f64| (d / distance * 1e6).round() as u64;
    // Corners within the distance of each other, both ways round.
    let near = || {
        let mut out: Vec<(f64, usize, usize)> = Vec::new();
        let boxes: Vec<(P3, P3)> = points.iter().map(|&p| (p, p)).collect();
        sweep(&points, &boxes, distance, |i, j| {
            let d = dist(points[i], points[j]);
            if i != j && d <= distance {
                out.push((d, rim[i], rim[j]));
            }
        });
        out
    };
    let mut m = Matching {
        now: c.at.clone(),
        moved: vec![false; c.at.len()],
        target: vec![false; c.at.len()],
        c,
    };
    match mode {
        Mode::VertexToVertex => {
            let mut pairs: Vec<_> = near()
                .into_iter()
                .filter(|(_, a, b)| a < b)
                .map(|(d, a, b)| (rank(d), a, b))
                .collect();
            pairs.sort_unstable();
            for (_, a, b) in pairs {
                if let Some(j) = m.choose(a, b) {
                    m.join(j);
                }
            }
        }
        Mode::VertexToEdge => {
            let edges: Vec<Pair> = m.c.naked.iter().copied().collect();
            let boxes: Vec<(P3, P3)> = edges.iter().map(|&(a, b)| (m.now[a], m.now[b])).collect();
            let mut pairs = Vec::new();
            sweep(&points, &boxes, distance, |i, j| {
                let (k, (a, b)) = (rim[i], edges[j]);
                let d = dist(points[i], nearest_on(points[i], boxes[j].0, boxes[j].1));
                if k != a && k != b && d <= distance {
                    pairs.push((Reverse(k), rank(d), j));
                }
            });
            pairs.sort_unstable();
            for (Reverse(k), _, j) in pairs {
                let (a, b) = edges[j];
                let to = landing(m.now[k], m.now[a], m.now[b], distance);
                // The edge may have moved since: it can be too far now, or here already.
                let d = dist(m.now[k], to);
                if d > 0.0 && d <= distance && m.may_move(k, to) {
                    m.put(k, to);
                    // At an end, the other end stays free.
                    m.target[a] |= to != m.now[b];
                    m.target[b] |= to != m.now[a];
                }
            }
        }
        Mode::EdgeToEdge => {
            let mut by: BTreeMap<usize, Vec<(f64, usize)>> = BTreeMap::new();
            for (d, a, b) in near() {
                by.entry(a).or_default().push((d, b));
            }
            // Two edges may share an end already: a slit that is open at one end only.
            for &k in &rim {
                by.entry(k).or_default().push((0.0, k));
            }
            let mut pairs = Vec::new();
            for &(a, b) in &m.c.naked {
                for &(da, p) in &by[&a] {
                    for &(db, q) in &by[&b] {
                        let other = (p.min(q), p.max(q));
                        if (a, b) < other && m.c.naked.contains(&other) {
                            pairs.push((rank(da.max(db)), a, b, p, q));
                        }
                    }
                }
            }
            pairs.sort_unstable();
            for (_, a, b, p, q) in pairs {
                let met = |x: usize, y: usize| m.now[x] == m.now[y];
                let first = if met(a, p) {
                    None
                } else {
                    Some(m.choose(a, p))
                };
                let second = if met(b, q) {
                    None
                } else {
                    Some(m.choose(b, q))
                };
                // Both ends or neither.
                if first == Some(None) || second == Some(None) {
                    continue;
                }
                for j in [first, second].into_iter().flatten().flatten() {
                    m.join(j);
                }
            }
        }
    }
    meshes
        .iter()
        .zip(&m.c.of)
        .map(|((v, _), of)| {
            v.iter()
                .zip(of)
                .map(|(p, &k)| if m.moved[k] { m.now[k] } else { *p })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quad from `x0` to `x1` and 0 to 1 in y.
    fn quad(x0: f64, x1: f64) -> (Vec<P3>, Vec<Face>) {
        let v = vec![[x0, 0., 0.], [x1, 0., 0.], [x1, 1., 0.], [x0, 1., 0.]];
        (v, vec![[0, 1, 2, 3]])
    }

    /// One mesh of several.
    fn joined(parts: &[(Vec<P3>, Vec<Face>)]) -> (Vec<P3>, Vec<Face>) {
        let (mut v, mut f) = (Vec::new(), Vec::new());
        for (pv, pf) in parts {
            let n = v.len() as u32;
            v.extend(pv);
            f.extend(pf.iter().map(|q| q.map(|k| k + n)));
        }
        (v, f)
    }

    const ALL: [Mode; 3] = [Mode::VertexToVertex, Mode::VertexToEdge, Mode::EdgeToEdge];

    #[test]
    fn a_gap_closes_onto_the_earlier_side_in_every_mode() {
        let two = [quad(0., 1.), quad(1.01, 2.)];
        let want = quad(1., 2.).0;
        for mode in ALL {
            let to = match_edges(&two, 0.02, mode);
            assert_eq!(to, [two[0].0.clone(), want.clone()], "{mode:?}");
            let one = joined(&two);
            let to = match_edges(std::slice::from_ref(&one), 0.02, mode);
            assert_eq!(to[0], [two[0].0.clone(), want.clone()].concat(), "{mode:?}");
            // Too far: nothing moves.
            assert_eq!(match_edges(&two, 0.005, mode)[1], two[1].0, "{mode:?}");
        }
    }

    #[test]
    fn a_gap_as_wide_as_the_distance_closes() {
        let two = [quad(0., 1.), quad(1.25, 2.)];
        for mode in ALL {
            assert_eq!(match_edges(&two, 0.25, mode)[1], quad(1., 2.).0, "{mode:?}");
            assert_eq!(match_edges(&two, 0.2499, mode)[1], two[1].0, "{mode:?}");
        }
    }

    /// Along the seam, the second side has a corner where the first has none.
    #[test]
    fn only_vertex_to_edge_moves_a_corner_into_an_edge() {
        let g = 1.0 + 0.0078125;
        let right = (
            vec![
                [g, 0., 0.],
                [2., 0., 0.],
                [2., 1., 0.],
                [g, 1., 0.],
                [g, 0.5, 0.],
            ],
            vec![[0, 1, 4, 4], [1, 2, 4, 4], [2, 3, 4, 4]],
        );
        let two = [quad(0., 1.), right.clone()];
        let ends = |x: f64, mid: f64| {
            let mut v = right.0.clone();
            v[0][0] = x;
            v[3][0] = x;
            v[4][0] = mid;
            v
        };
        let run = |mode| match_edges(&two, 0.02, mode);
        assert_eq!(run(Mode::VertexToVertex)[1], ends(1., g));
        assert_eq!(run(Mode::VertexToEdge)[1], ends(1., 1.));
        assert_eq!(run(Mode::EdgeToEdge)[1], right.0, "no edge has a partner");
        for mode in ALL {
            assert_eq!(run(mode)[0], two[0].0);
        }
    }

    /// The side with the extra corner comes first and bulges: the straight side goes to its
    /// ends, then the corner to the straight side.
    #[test]
    fn a_corner_follows_an_edge_that_moved() {
        let left = (
            vec![
                [0., 0., 0.],
                [1., 0., 0.],
                [1.0078125, 0.5, 0.],
                [1., 1., 0.],
            ],
            vec![[0, 1, 2, 2], [0, 2, 3, 3]],
        );
        let to = match_edges(
            &[left.clone(), quad(1.015625, 2.)],
            0.02,
            Mode::VertexToEdge,
        );
        assert_eq!(to[1], quad(1., 2.).0);
        let mut want = left.0;
        want[2][0] = 1.0;
        assert_eq!(to[0], want);
    }

    /// The gap is a wedge: only one end is near enough.
    #[test]
    fn edge_to_edge_takes_both_ends_or_neither() {
        let mut far = quad(1.01, 2.);
        far.0[3][0] = 1.5;
        let two = [quad(0., 1.), far.clone()];
        assert_eq!(match_edges(&two, 0.02, Mode::EdgeToEdge)[1], far.0);
        let one_end = match_edges(&two, 0.02, Mode::VertexToVertex);
        assert_eq!(one_end[1][0], [1., 0., 0.]);
        assert_eq!(one_end[1][3], far.0[3]);
        // One end meets already: the slit closes at the other.
        far.0[0][0] = 1.0;
        far.0[3][0] = 1.01;
        let slit = [quad(0., 1.), far];
        for mode in ALL {
            assert_eq!(
                match_edges(&slit, 0.02, mode)[1],
                quad(1., 2.).0,
                "{mode:?}"
            );
        }
    }

    /// The second sheet's edge goes to the first; its next edge then has an end that moved, so
    /// the third sheet's edge stays whole where it is.
    #[test]
    fn an_edge_with_a_blocked_end_stays() {
        let tri = |v: [P3; 3]| (v.to_vec(), vec![[0u32, 1, 2, 2]]);
        let sheets = [
            tri([[0., 0., 0.], [0., 0., 9.], [-9., 0., 0.]]),
            tri([[1., 0., 0.], [1., 0., 9.], [1., 9., 9.]]),
            tri([[2., 0., 9.], [2., 9., 9.], [9., 9., 9.]]),
        ];
        let to = match_edges(&sheets, 1.0, Mode::EdgeToEdge);
        assert_eq!(to[1], [[0., 0., 0.], [0., 0., 9.], [1., 9., 9.]]);
        assert_eq!(to[2], sheets[2].0);
    }

    /// Unwelded seams, inner vertices and faces smaller than the distance stay.
    #[test]
    fn closed_seams_inner_vertices_and_small_faces_stay() {
        let small = [quad(0., 0.01)];
        let seam = [quad(0., 1.), quad(1., 2.)];
        // A pyramid: its top is in no naked edge and just above the middle of a quad.
        let top = (
            vec![
                [0., 0., 0.],
                [1., 0., 0.],
                [1., 1., 0.],
                [0., 1., 0.],
                [0.5, 0.5, 0.],
            ],
            vec![[0, 1, 4, 4], [1, 2, 4, 4], [2, 3, 4, 4], [3, 0, 4, 4]],
        );
        let near = (
            vec![[0.5, 0.5, 0.01], [0.5, 0.6, 5.], [0.6, 0.5, 5.]],
            vec![[0, 1, 2, 2]],
        );
        for mode in ALL {
            assert_eq!(match_edges(&small, 0.02, mode)[0], small[0].0, "{mode:?}");
            for (m, to) in seam.iter().zip(match_edges(&seam, 0.02, mode)) {
                assert_eq!(m.0, to, "{mode:?}");
            }
            let to = match_edges(&[top.clone(), near.clone()], 0.02, mode);
            assert_eq!(to, [top.0.clone(), near.0.clone()], "{mode:?}");
        }
    }

    /// Three sheets, each within the distance of the next. Between corners the middle goes to
    /// the first, and the third, too far from it, stays; onto edges the outer two go to the
    /// middle. What meets the moved side goes with it.
    #[test]
    fn no_chains_and_nothing_comes_apart() {
        let tri = |x: f64| {
            (
                vec![[x, 0., 0.], [x, 0., 9.], [x, 9., 0.]],
                vec![[0u32, 1, 2, 2]],
            )
        };
        for mode in ALL {
            let to = match_edges(&[tri(0.), tri(1.), tri(2.)], 1.0, mode);
            let x = if mode == Mode::VertexToEdge {
                [1., 1., 1.]
            } else {
                [0., 0., 2.]
            };
            assert_eq!(to, x.map(|x| tri(x).0), "{mode:?}");
            // An edge of the moved side is shared with a face of another mesh.
            let wing = (
                vec![[1., 0., 0.], [1., 0., 9.], [9., 0., 0.]],
                vec![[0u32, 1, 2, 2]],
            );
            let to = match_edges(&[tri(0.), tri(1.), wing], 1.0, mode);
            assert_eq!(to[1], tri(0.).0, "{mode:?}");
            assert_eq!(to[2][..2], tri(0.).0[..2], "{mode:?}");
        }
    }
}
