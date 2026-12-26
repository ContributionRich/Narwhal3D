// SPDX-License-Identifier: GPL-3.0-or-later
//! Connect (#1435): two planar surfaces extended -- or trimmed back -- at their picked
//! edges so that both end exactly on the line where their planes cross.
//!
//! V1 (OURS, reported by the host): each surface is an untrimmed degree-1 patch with 2 x 2
//! control points whose corners lie in one plane (a planar rectangle or any planar
//! quadrilateral). The two corners of the picked edge slide along the patch's own side
//! lines onto the other plane, so the result is again a planar 2 x 2 patch: exactly the
//! same plane, the far edge unchanged, the picked edge ON the intersection line. Nothing
//! is approximated. Curved or trimmed surfaces are refused by name.
use crate::srf_extend::Surface;

type P3 = [f64; 3];

/// Why the surfaces cannot be connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not an untrimmed planar 2 x 2 degree-1 patch (curved surfaces: not implemented yet).
    NotPlanarPatch,
    /// The two surfaces lie in one plane: their extensions overlap in a region.
    Coplanar,
    /// The planes are parallel and never meet.
    Parallel,
    /// The picked edge slides parallel to the other plane and never reaches it.
    NeverMeets,
    /// The intersection line lies behind the surface's far edge: nothing would be left.
    Behind,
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
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The four corners of a planar 2 x 2 degree-1 patch (index `i * 2 + j`) and its unit
/// normal, or the refusal.
pub fn planar_corners(s: &Surface) -> Result<([P3; 4], P3), Refused> {
    if s.order != [2, 2] || s.count != [2, 2] || s.cvs.len() != 16 {
        return Err(Refused::NotPlanarPatch);
    }
    let w0 = s.cvs[3];
    if w0.is_nan() || w0 <= 0.0 || (0..4).any(|k| (s.cvs[k * 4 + 3] - w0).abs() > 1e-12 * w0) {
        return Err(Refused::NotPlanarPatch);
    }
    let c: [P3; 4] =
        std::array::from_fn(|k| [0, 1, 2].map(|i| s.cvs[k * 4 + i] / s.cvs[k * 4 + 3]));
    if c.iter().flatten().any(|v| !v.is_finite()) {
        return Err(Refused::NotPlanarPatch);
    }
    // Normal from the diagonals; every corner within 1e-10 of the size off the plane.
    let n = cross(sub(c[3], c[0]), sub(c[2], c[1]));
    let size = norm(sub(c[3], c[0])).max(norm(sub(c[2], c[1])));
    let len = norm(n);
    if len.is_nan() || len <= 1e-12 * size * size {
        return Err(Refused::NotPlanarPatch);
    }
    let n = n.map(|v| v / len);
    if c.iter()
        .any(|p| dot(sub(*p, c[0]), n).abs() > 1e-10 * size.max(1.0))
    {
        return Err(Refused::NotPlanarPatch);
    }
    Ok((c, n))
}

/// `s` with the edge where direction `dir` is at `end` (0: start, 1: end) slid along the
/// patch's side lines onto the plane through `origin` with unit normal `normal`.
fn moved(
    s: &Surface,
    corners: &[P3; 4],
    dir: usize,
    end: usize,
    origin: P3,
    normal: P3,
) -> Result<Surface, Refused> {
    let idx = |i: usize, j: usize| i * 2 + j;
    let mut out = s.clone();
    for k in 0..2 {
        // (edge corner, far corner) on side k.
        let (near, far) = if dir == 0 {
            (idx(end, k), idx(1 - end, k))
        } else {
            (idx(k, end), idx(k, 1 - end))
        };
        let (a, c) = (corners[near], corners[far]);
        let side = sub(a, c);
        let den = dot(side, normal);
        let scale = norm(side).max(1.0);
        if den.abs() <= 1e-12 * scale {
            return Err(Refused::NeverMeets);
        }
        let t = dot(sub(origin, c), normal) / den;
        if t.is_nan() || t <= 1e-9 {
            return Err(Refused::Behind);
        }
        let p = [0, 1, 2].map(|i| c[i] + side[i] * t);
        let w = s.cvs[near * 4 + 3];
        for (o, v) in out.cvs[near * 4..near * 4 + 3].iter_mut().zip(p) {
            *o = v * w;
        }
    }
    Ok(out)
}

/// Both surfaces connected: `a` at its edge `(dir, end)` onto `b`'s plane, `b` at its edge
/// onto `a`'s plane. The picked edges of the results lie on the planes' intersection line.
pub fn connect(
    a: &Surface,
    edge_a: (usize, usize),
    b: &Surface,
    edge_b: (usize, usize),
) -> Result<(Surface, Surface), Refused> {
    if edge_a.0 > 1 || edge_a.1 > 1 || edge_b.0 > 1 || edge_b.1 > 1 {
        return Err(Refused::NotPlanarPatch);
    }
    let (ca, na) = planar_corners(a)?;
    let (cb, nb) = planar_corners(b)?;
    if norm(cross(na, nb)) <= 1e-12 {
        let size = ca.iter().chain(&cb).map(|p| norm(*p)).fold(1.0, f64::max);
        return Err(if dot(sub(cb[0], ca[0]), na).abs() <= 1e-10 * size {
            Refused::Coplanar
        } else {
            Refused::Parallel
        });
    }
    Ok((
        moved(a, &ca, edge_a.0, edge_a.1, cb[0], nb)?,
        moved(b, &cb, edge_b.0, edge_b.1, ca[0], na)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(c: [P3; 4]) -> Surface {
        Surface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs: c.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            rational: false,
        }
    }

    fn corners(s: &Surface) -> [P3; 4] {
        planar_corners(s).unwrap().0
    }

    /// A floor 0..4 x 0..3 at z=0 and a wall at x=6 (y 0..3, z 1..5): the floor's x=4 edge
    /// extends to x=6, the wall's z=1 edge to z=0.
    fn floor_and_wall() -> (Surface, Surface) {
        let floor = patch([[0., 0., 0.], [0., 3., 0.], [4., 0., 0.], [4., 3., 0.]]);
        let wall = patch([[6., 0., 1.], [6., 3., 1.], [6., 0., 5.], [6., 3., 5.]]);
        (floor, wall)
    }

    #[test]
    fn a_floor_and_a_wall_meet_on_the_corner_line_exactly() {
        let (floor, wall) = floor_and_wall();
        let (f, w) = connect(&floor, (0, 1), &wall, (0, 0)).unwrap();
        assert_eq!(
            corners(&f),
            [[0., 0., 0.], [0., 3., 0.], [6., 0., 0.], [6., 3., 0.]]
        );
        assert_eq!(
            corners(&w),
            [[6., 0., 0.], [6., 3., 0.], [6., 0., 5.], [6., 3., 5.]]
        );
        // Both still planar (same planes) and their picked edges coincide.
        assert_eq!(
            planar_corners(&f).unwrap().1,
            planar_corners(&floor).unwrap().1
        );
        assert_eq!(
            planar_corners(&w).unwrap().1,
            planar_corners(&wall).unwrap().1
        );
    }

    #[test]
    fn a_surface_crossing_the_other_plane_is_trimmed_back_to_the_line() {
        let floor = patch([[0., 0., 0.], [0., 3., 0.], [8., 0., 0.], [8., 3., 0.]]);
        let wall = patch([[6., 0., -2.], [6., 3., -2.], [6., 0., 5.], [6., 3., 5.]]);
        let (f, w) = connect(&floor, (0, 1), &wall, (0, 0)).unwrap();
        assert_eq!(corners(&f)[2], [6., 0., 0.]);
        assert_eq!(corners(&w)[0], [6., 0., 0.]);
    }

    #[test]
    fn a_slanted_plane_gives_an_exact_quadrilateral() {
        // Wall plane x + z = 6: the floor edge corners land at x = 6 (z = 0).
        let floor = patch([[0., 0., 0.], [0., 3., 0.], [4., 0., 0.], [4., 1., 0.]]);
        let wall = patch([
            [5.5, 0., 0.5],
            [5.5, 3., 0.5],
            [1.5, 0., 4.5],
            [1.5, 3., 4.5],
        ]);
        let (f, _) = connect(&floor, (0, 1), &wall, (0, 0)).unwrap();
        let c = corners(&f);
        assert_eq!(c[2], [6., 0., 0.]);
        // Side j=1 runs (0,3,0) -> (4,1,0): x = 6 at t = 1.5, y = 3 - 2 * 1.5 = 0.
        assert!(
            (c[3][0] - 6.0).abs() < 1e-12 && c[3][1].abs() < 1e-12,
            "{c:?}"
        );
    }

    #[test]
    fn coplanar_parallel_and_curved_inputs_are_refused_by_name() {
        let (floor, wall) = floor_and_wall();
        let beside = patch([[5., 0., 0.], [5., 3., 0.], [9., 0., 0.], [9., 3., 0.]]);
        assert_eq!(
            connect(&floor, (0, 1), &beside, (0, 0)),
            Err(Refused::Coplanar)
        );
        let above = patch([[0., 0., 2.], [0., 3., 2.], [4., 0., 2.], [4., 3., 2.]]);
        assert_eq!(
            connect(&floor, (0, 1), &above, (0, 0)),
            Err(Refused::Parallel)
        );
        // The floor's y=3 edge slides along x: parallel to the wall plane x=6.
        assert_eq!(
            connect(&floor, (1, 1), &wall, (0, 0)),
            Err(Refused::NeverMeets)
        );
        // The floor's x=0 edge would have to pass behind its own x=4 edge to reach x=6.
        assert_eq!(connect(&floor, (0, 0), &wall, (0, 0)), Err(Refused::Behind));
        let mut bent = floor.clone();
        bent.cvs[3 * 4 + 2] = 0.5;
        assert_eq!(
            connect(&bent, (0, 1), &wall, (0, 0)),
            Err(Refused::NotPlanarPatch)
        );
        let mut cubic = floor.clone();
        cubic.order = [3, 2];
        assert_eq!(
            connect(&cubic, (0, 1), &wall, (0, 0)),
            Err(Refused::NotPlanarPatch)
        );
    }
}
