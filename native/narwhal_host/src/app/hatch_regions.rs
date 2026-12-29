// SPDX-License-Identifier: GPL-3.0-or-later
//! Hatch regions from closed coplanar boundary curves, by containment: a loop inside
//! an even number of others is a region's outer boundary, and the loops directly
//! inside it (one level deeper) are its holes. So two disjoint circles are two
//! regions, a ring is one region with a hole, and an island inside a hole is a region
//! of its own -- whatever order the curves were picked in. OURS (flagged): the
//! containment test uses each loop's display sampling; the hatch keeps the exact curves.
type P3 = [f64; 3];

/// Each region: its outer loop's index and its holes' indices.
pub(super) fn regions(loops: &[Vec<P3>]) -> Vec<(usize, Vec<usize>)> {
    let Some(frame) = loops.iter().find_map(|l| frame(l)) else {
        return Vec::new();
    };
    let flat: Vec<Vec<[f64; 2]>> = loops
        .iter()
        .map(|l| l.iter().map(&frame).collect())
        .collect();
    let n = flat.len();
    // contains[i][j]: loop j lies inside loop i.
    let contains = |i: usize, j: usize| {
        i != j
            && !flat[j].is_empty()
            && inside(flat[j][0], &flat[i])
            && area(&flat[i]) > area(&flat[j])
    };
    let depth: Vec<usize> = (0..n)
        .map(|j| (0..n).filter(|&i| contains(i, j)).count())
        .collect();
    (0..n)
        .filter(|&i| depth[i].is_multiple_of(2))
        .map(|i| {
            let holes = (0..n)
                .filter(|&j| depth[j] == depth[i] + 1 && contains(i, j))
                .collect();
            (i, holes)
        })
        .collect()
}

/// The region (an index into `regions`) whose outer loop contains `q` and none of
/// whose holes do -- the innermost region at `q` (islands are regions of their own).
pub(super) fn region_at(
    loops: &[Vec<P3>],
    regions: &[(usize, Vec<usize>)],
    q: P3,
) -> Option<usize> {
    let frame = loops.iter().find_map(|l| frame(l))?;
    let flat: Vec<Vec<[f64; 2]>> = loops
        .iter()
        .map(|l| l.iter().map(&frame).collect())
        .collect();
    let q = frame(&q);
    regions
        .iter()
        .position(|(o, holes)| inside(q, &flat[*o]) && !holes.iter().any(|h| inside(q, &flat[*h])))
}

/// The loop's plane as a projection to 2-D (Newell normal; None: degenerate).
fn frame(l: &[P3]) -> Option<impl Fn(&P3) -> [f64; 2]> {
    let mut nrm = [0.0; 3];
    for i in 0..l.len() {
        let (a, b) = (l[i], l[(i + 1) % l.len()]);
        nrm[0] += (a[1] - b[1]) * (a[2] + b[2]);
        nrm[1] += (a[2] - b[2]) * (a[0] + b[0]);
        nrm[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let len = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2]).sqrt();
    if len < 1e-300 {
        return None;
    }
    let z = nrm.map(|v| v / len);
    let t = if z[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let cross = |a: P3, b: P3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let x = cross(t, z);
    let xl = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    let x = x.map(|v| v / xl);
    let y = cross(z, x);
    Some(move |p: &P3| {
        [
            p[0] * x[0] + p[1] * x[1] + p[2] * x[2],
            p[0] * y[0] + p[1] * y[1] + p[2] * y[2],
        ]
    })
}

fn inside(q: [f64; 2], pg: &[[f64; 2]]) -> bool {
    let mut odd = false;
    for i in 0..pg.len() {
        let (a, b) = (pg[i], pg[(i + 1) % pg.len()]);
        if (a[1] > q[1]) != (b[1] > q[1])
            && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            odd = !odd;
        }
    }
    odd
}

fn area(pg: &[[f64; 2]]) -> f64 {
    let mut s = 0.0;
    for i in 0..pg.len() {
        let (a, b) = (pg[i], pg[(i + 1) % pg.len()]);
        s += a[0] * b[1] - b[0] * a[1];
    }
    (s / 2.0).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(c: [f64; 2], r: f64) -> Vec<P3> {
        vec![
            [c[0] - r, c[1] - r, 0.0],
            [c[0] + r, c[1] - r, 0.0],
            [c[0] + r, c[1] + r, 0.0],
            [c[0] - r, c[1] + r, 0.0],
        ]
    }

    #[test]
    fn disjoint_loops_are_separate_regions_and_rings_have_holes() {
        // Picked hole first: order must not matter.
        let l = vec![
            square([0.0, 0.0], 1.0),
            square([0.0, 0.0], 3.0),
            square([10.0, 0.0], 1.0),
        ];
        let mut r = regions(&l);
        r.sort();
        assert_eq!(r, vec![(1, vec![0]), (2, vec![])]);
        // An island inside the hole is a region of its own.
        let l = vec![
            square([0.0, 0.0], 3.0),
            square([0.0, 0.0], 2.0),
            square([0.0, 0.0], 1.0),
        ];
        let mut r = regions(&l);
        r.sort();
        assert_eq!(r, vec![(0, vec![1]), (2, vec![])]);
        // The region at a point: the ring between 2 and 3, the island inside 1, none
        // in the hole between 1 and 2 or outside.
        assert_eq!(region_at(&l, &r, [2.5, 0.0, 0.0]), Some(0));
        assert_eq!(region_at(&l, &r, [0.0, 0.0, 0.0]), Some(1));
        assert_eq!(region_at(&l, &r, [1.5, 0.0, 0.0]), None);
        assert_eq!(region_at(&l, &r, [9.0, 0.0, 0.0]), None);
    }
}
