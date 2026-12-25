// SPDX-License-Identifier: GPL-3.0-or-later
//! How a mesh quad is cut into two triangles (TriangulateMesh, #1384): along its shorter
//! diagonal, unless only the other one lies inside the quad.

/// The two triangles of a cut quad, as corner numbers 0 to 3 of the quad. Both run the way
/// the quad runs.
pub type Cut = [[u8; 3]; 2];

/// Along the diagonal from corner 0 to corner 2.
pub const FIRST: Cut = [[0, 1, 2], [0, 2, 3]];
/// Along the diagonal from corner 1 to corner 3.
pub const SECOND: Cut = [[0, 1, 3], [1, 2, 3]];

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normal(corners: &[[f64; 3]; 4], t: [u8; 3]) -> [f64; 3] {
    let [a, b, c] = t.map(|k| corners[usize::from(k)]);
    let (u, v) = (sub(b, a), sub(c, a));
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}

/// The two triangles of the quad `corners`. A quad with an inward corner is cut from that
/// corner, so its triangles never overlap; any other quad along its shorter diagonal, and
/// along the first one when both are equally long (OURS).
pub fn cut(corners: &[[f64; 3]; 4]) -> Cut {
    let folds = |c: Cut| dot(normal(corners, c[0]), normal(corners, c[1])) < 0.0;
    let length2 = |a: usize, b: usize| {
        let d = sub(corners[a], corners[b]);
        dot(d, d)
    };
    match (folds(FIRST), folds(SECOND)) {
        (true, false) => SECOND,
        (false, true) => FIRST,
        // The margin keeps rounding from choosing between equal diagonals.
        _ if length2(1, 3) < length2(0, 2) * (1.0 - 1e-12) => SECOND,
        _ => FIRST,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(corners: &[[f64; 3]; 4], c: Cut) -> f64 {
        c.iter()
            .map(|t| 0.5 * dot(normal(corners, *t), normal(corners, *t)).sqrt())
            .sum()
    }

    fn flat(p: [[f64; 2]; 4]) -> [[f64; 3]; 4] {
        p.map(|[x, y]| [x, y, 1.0])
    }

    #[test]
    fn the_shorter_diagonal_is_cut() {
        // A square and a square with rounding noise: the first diagonal.
        assert_eq!(cut(&flat([[0., 0.], [1., 0.], [1., 1.], [0., 1.]])), FIRST);
        let noisy = [[0., 0.], [1., 0.], [1. + 1e-15, 1.], [0., 1.]];
        assert_eq!(cut(&flat(noisy)), FIRST);
        // Leaning to the right the diagonal 1-3 is the shorter one, to the left 0-2.
        let right = flat([[0., 0.], [2., 0.], [3., 1.], [1., 1.]]);
        let left = flat([[0., 0.], [2., 0.], [1., 1.], [-1., 1.]]);
        assert_eq!(cut(&right), SECOND);
        assert_eq!(cut(&left), FIRST);
        // A warped quad too.
        let mut warped = right;
        warped[2][2] = 1.5;
        assert_eq!(cut(&warped), SECOND);
    }

    /// The area of a kite is half the product of its diagonals; an arrowhead's triangles
    /// overlap when it is cut across its notch, although that diagonal is shorter.
    #[test]
    fn the_triangles_cover_the_quad_and_never_overlap() {
        for turned in 0..4 {
            // An arrowhead with its notch at (0, 3): area 2 * 6 / 2 = 6 (the outline's
            // shoelace sum), cut from the notch to the tip, 6 long. Its wings are 2 apart.
            let mut p = [[-1., 0.], [0., 3.], [1., 0.], [0., 9.]];
            p.rotate_left(turned);
            let q = flat(p);
            let c = cut(&q);
            assert!((area(&q, c) - 6.0).abs() < 1e-12, "{turned}: {c:?}");
            // Both triangles run the way the quad runs.
            assert!(c.iter().all(|t| normal(&q, *t)[2] > 0.0), "{turned}: {c:?}");
        }
        let trapezoid = flat([[0., 0.], [4., 0.], [3., 2.], [1., 2.]]);
        assert!((area(&trapezoid, cut(&trapezoid)) - 6.0).abs() < 1e-12);
    }

    /// Each side of the quad is a side of exactly one triangle, in the same direction, and
    /// the cut is used once each way.
    #[test]
    fn both_cuts_keep_the_outline() {
        for c in [FIRST, SECOND] {
            let sides: Vec<(u8, u8)> = c
                .iter()
                .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
                .collect();
            for k in 0..4 {
                let side = (k, (k + 1) % 4);
                assert_eq!(sides.iter().filter(|s| **s == side).count(), 1, "{c:?}");
            }
            let inner: Vec<_> = sides.iter().filter(|s| (4 + s.1 - s.0) % 4 == 2).collect();
            assert_eq!(inner.len(), 2, "{c:?}");
            assert_eq!((inner[0].0, inner[0].1), (inner[1].1, inner[1].0), "{c:?}");
        }
    }
}
