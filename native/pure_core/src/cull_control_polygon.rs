//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Which control points of a surface lie on its far side (`CullControlPolygon`, #1538): those
//! where the surface's unit normal, at the parameters that belong to the control point (its
//! Greville abscissae), points away from the viewer.
//!
//! OURS: a control point without a normal there (the pole of a sphere) is never on the far
//! side, and neither is one whose normal is square to the line of sight.
use crate::curvature::NurbsSurface;
use crate::offset_loose::greville_abscissae;

type P3 = [f64; 3];

/// Below this part of the shape's size a derivative over the whole domain has no direction;
/// below this sine two tangents have no normal, and a normal is square to the line of sight.
const FLAT: f64 = 1e-9;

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

fn unit(a: P3, least: f64) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l.is_finite() && l > least).then(|| a.map(|x| x / l))
}

/// The largest extent of the control points along an axis.
fn size(cvs: &[f64]) -> f64 {
    (0..3)
        .map(|k| {
            let all = cvs.chunks_exact(4).map(|h| h[k] / h[3]);
            let (lo, hi) = all.fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)));
            hi - lo
        })
        .fold(0.0, f64::max)
}

/// The unit normal that belongs to every control point, in the order of `cvs` (homogeneous,
/// four numbers each, the second direction running fastest); `None` for a point without one.
/// `reversed`: the face looks to the other side than its surface. `None` for malformed data.
pub fn normals(
    order: [usize; 2],
    knots: [&[f64]; 2],
    cvs: &[f64],
    reversed: bool,
) -> Option<Vec<Option<P3>>> {
    let [ku, kv] = knots.map(<[f64]>::to_vec);
    let s = NurbsSurface::new(order, ku, kv, cvs.to_vec(), true)?;
    let mut at = [Vec::new(), Vec::new()];
    let mut over = [0.0; 2];
    for d in 0..2 {
        let (a, b) = s.domain(d)?;
        over[d] = b - a;
        let count = (knots[d].len() + 2).checked_sub(order[d])?;
        at[d] = greville_abscissae(knots[d], count, order[d] - 1)?;
        for t in &mut at[d] {
            // Outside the domain only in a periodic direction: back into it by its period.
            if *t < a {
                *t += b - a;
            } else if *t > b {
                *t -= b - a;
            }
            *t = t.clamp(a, b);
        }
    }
    let least = FLAT * size(cvs);
    let side = if reversed { -1.0 } else { 1.0 };
    let mut out = Vec::with_capacity(cvs.len() / 4);
    for u in &at[0] {
        for v in &at[1] {
            let [_, su, sv, ..] = s.derivatives(*u, *v).ok()?;
            // A derivative over the whole domain has the size of the shape.
            let su = unit(su.map(|x| x * over[0]), least);
            let sv = unit(sv.map(|x| x * over[1]), least);
            let n = su.zip(sv).and_then(|(a, b)| unit(cross(a, b), FLAT));
            out.push(n.map(|n| n.map(|x| x * side)));
        }
    }
    Some(out)
}

/// The direction of a normal after the affine map `m` (row by row, 4 x 4), not of unit length:
/// the normal of the mapped surface, also when `m` scales unevenly or mirrors.
pub fn mapped(m: &[f64; 16], n: P3) -> P3 {
    let column = |k: usize| [m[k], m[4 + k], m[8 + k]];
    let [a, b, c] = [column(0), column(1), column(2)];
    let sides = [cross(b, c), cross(c, a), cross(a, b)];
    [0, 1, 2].map(|k| (0..3).map(|i| n[i] * sides[i][k]).sum())
}

/// Whether a surface with this normal shows its far side along the line of sight `sight`
/// (from the viewer to the control point; both of any length but zero).
pub fn faces_away(normal: P3, sight: P3) -> bool {
    dot(normal, sight) > FLAT * (dot(normal, normal) * dot(sight, sight)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quarter cylinder of radius 5 about z from the x axis to the y axis, 8 high.
    fn cylinder() -> Vec<f64> {
        let w = 0.5f64.sqrt();
        let arc = [[5., 0., 1.], [5., 5., w], [0., 5., 1.]];
        arc.iter()
            .flat_map(|[x, y, w]| [0.0, 8.0].map(|z| [x * w, y * w, z * w, *w]))
            .flatten()
            .collect()
    }

    const ARC: [f64; 4] = [0., 0., 1., 1.];

    fn near(a: Option<P3>, b: P3) -> bool {
        a.is_some_and(|a| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-12))
    }

    #[test]
    fn a_cylinder_patch_has_its_radii_as_normals() {
        let r = 0.5f64.sqrt();
        let want = [[1., 0., 0.], [r, r, 0.], [0., 1., 0.]];
        for (reversed, side) in [(false, 1.0), (true, -1.0)] {
            let n = normals([3, 2], [&ARC, &[0., 1.]], &cylinder(), reversed).unwrap();
            assert_eq!(n.len(), 6);
            for (k, n) in n.iter().enumerate() {
                assert!(near(*n, want[k / 2].map(|x| x * side)), "{k} {n:?}");
            }
        }
        assert_eq!(normals([3, 2], [&ARC, &[0.]], &cylinder(), false), None);
    }

    /// A cone's row of points at its tip has no normal; its base has.
    #[test]
    fn a_tip_has_no_normal() {
        let mut cvs = cylinder();
        for h in cvs.chunks_exact_mut(8) {
            (h[4], h[5]) = (0.0, 0.0);
        }
        let n = normals([3, 2], [&ARC, &[0., 1.]], &cvs, false).unwrap();
        for (k, n) in n.iter().enumerate() {
            assert_eq!(n.is_none(), k % 2 == 1, "{k} {n:?}");
        }
    }

    /// Repeated points of a periodic tube have one normal, though the parameters of the last
    /// ones lie outside the domain.
    #[test]
    fn repeated_points_of_a_periodic_tube_have_one_normal() {
        let ring = [[5., 0.], [0., 5.], [-5., 0.], [0., -5.], [5., 0.], [0., 5.]];
        let cvs: Vec<f64> = ring
            .iter()
            .flat_map(|[x, y]| [0.0, 8.0].map(|z| [*x, *y, z, 1.0]))
            .flatten()
            .collect();
        let knots: Vec<f64> = (0..7).map(f64::from).collect();
        let n = normals([3, 2], [&knots, &[0., 1.]], &cvs, false).unwrap();
        assert_eq!(n.len(), 12);
        for k in 0..4 {
            assert!(
                near(n[k], n[8 + k].unwrap()),
                "{k}: {:?} {:?}",
                n[k],
                n[8 + k]
            );
        }
        for (k, [x, y]) in ring.iter().enumerate() {
            assert!(
                near(n[2 * k], [x / 5.0, y / 5.0, 0.0]),
                "{k}: {:?}",
                n[2 * k]
            );
        }
    }

    #[test]
    fn a_normal_square_to_the_line_of_sight_faces_nowhere() {
        let down = [0., 0., -3.];
        assert!(faces_away([0., 0., -0.5], down));
        assert!(!faces_away([0., 0., 0.5], down));
        assert!(!faces_away([1., 0., -1e-13], down));
        assert!(faces_away([1., 0., -1e-6], down));
    }

    #[test]
    fn a_mapped_normal_stays_square_to_the_mapped_surface() {
        // Scaled by 1, 2 and 4, turned a quarter about z, then mirrored in x.
        let m = [
            0., 2., 0., 7., 1., 0., 0., 8., 0., 0., 4., 9., 0., 0., 0., 1.,
        ];
        let by = |p: P3| [0, 1, 2].map(|r| (0..3).map(|c| m[4 * r + c] * p[c]).sum::<f64>());
        let (a, b) = ([1., 2., 0.5], [0., 1., -3.]);
        let (n, want) = (mapped(&m, cross(a, b)), cross(by(a), by(b)));
        assert!(
            (0..3).all(|k| (n[k] - want[k]).abs() < 1e-12),
            "{n:?} {want:?}"
        );
    }
}
