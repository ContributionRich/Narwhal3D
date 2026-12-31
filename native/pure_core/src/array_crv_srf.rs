// SPDX-License-Identifier: GPL-3.0-or-later
//! `ArrayCrvOnSrf` (#1646): rigid placements along a curve lying on a surface, each
//! oriented to the surface there.
//!
//! The source frame is the base point with X toward the reference point (made
//! perpendicular to the base Z, the CPlane Z) and that Z. At every station (equal ARC
//! LENGTH on the exact curve, `xform_affine::station_lengths`) the target frame has its
//! origin on the curve, Z the exact surface normal at the surface point nearest that curve
//! point (`nearest::closest_on_nurbs_surface`, normal from the exact first partials) and X
//! the curve tangent made perpendicular to that normal. Each placement is one rigid matrix,
//! which the host applies through the exact document transform.
//!
//! OURS: a station farther than `tol` from the surface refuses the whole array (the curve
//! is not on the surface), the wording of the refusals.
use crate::curvature::NurbsSurface;
use crate::nearest::Nurbs;
use crate::xform_affine::{frame_matrix, Frame, M4, P3};

/// Why no array is made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// The reference point gives no direction perpendicular to the base Z.
    NoReference,
    /// The curve cannot be measured or has no length.
    NoLength,
    /// The curve has no tangent at a station.
    NoTangent,
    /// The surface could not be evaluated.
    BadSurface,
    /// A station is `distance` off the surface.
    OffSurface { at: P3, distance: f64 },
    /// The surface has no normal at a station (a pole), or the tangent runs along it.
    NoNormal { at: P3 },
}

/// The surface: openNURBS layout, homogeneous control points (4 per point).
pub struct Surface<'a> {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [&'a [f64]; 2],
    pub cvs: &'a [f64],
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
    (l > 1e-12 && l.is_finite()).then(|| a.map(|v| v / l))
}
fn reject(a: P3, n: P3) -> P3 {
    let d = dot(a, n);
    [a[0] - d * n[0], a[1] - d * n[1], a[2] - d * n[2]]
}

/// The source frame at `base`: X toward `reference` perpendicular to `z`.
pub fn source_frame(base: P3, reference: P3, z: P3) -> Option<Frame> {
    let z = unit(z)?;
    let x = unit(reject(
        [
            reference[0] - base[0],
            reference[1] - base[1],
            reference[2] - base[2],
        ],
        z,
    ))?;
    Some([base, x, cross(z, x), z])
}

/// The station frames (absolute) on `curve` at arc `lengths`, and the matrices carrying
/// `from` to each. `reversed` measures the lengths from the curve's end and runs the
/// copies toward its start (the path was picked nearer its end).
pub fn placements(
    curve: &Nurbs<'_>,
    lengths: &[f64],
    reversed: bool,
    surface: &Surface<'_>,
    from: Frame,
    tol: f64,
) -> Result<(Vec<Frame>, Vec<M4>), Refused> {
    let table = crate::arclength::ArcLengthTable::new(curve).ok_or(Refused::NoLength)?;
    let total = table.total();
    let (t0, t1) = curve.domain();
    let ltol = 1e-12 * total.max(1.0);
    let srf = NurbsSurface::new(
        surface.order,
        surface.knots[0].to_vec(),
        surface.knots[1].to_vec(),
        surface.cvs.to_vec(),
        true,
    )
    .ok_or(Refused::BadSurface)?;
    let mut frames = Vec::with_capacity(lengths.len());
    for &s in lengths {
        let s = if reversed { total - s } else { s };
        let t = if s <= 0.0 {
            t0
        } else if s >= total {
            t1
        } else {
            table.param_at(curve, s, ltol).ok_or(Refused::NoLength)?
        };
        let [p, d] = curve.point_and_tangent(t);
        let d = if reversed { [-d[0], -d[1], -d[2]] } else { d };
        let tangent = unit(d).ok_or(Refused::NoTangent)?;
        let near = crate::nearest::closest_on_nurbs_surface(
            surface.order,
            surface.count,
            [surface.knots[0].to_vec(), surface.knots[1].to_vec()],
            surface.cvs,
            true,
            p,
            tol.min(1e-10),
        )
        .map_err(|_| Refused::BadSurface)?;
        if near.distance.is_nan() || near.distance > tol {
            return Err(Refused::OffSurface {
                at: p,
                distance: near.distance,
            });
        }
        let [_, su, sv, ..] = srf
            .derivatives(near.u, near.v)
            .map_err(|_| Refused::BadSurface)?;
        let n = unit(cross(su, sv)).ok_or(Refused::NoNormal { at: p })?;
        let x = unit(reject(tangent, n)).ok_or(Refused::NoNormal { at: p })?;
        frames.push([p, x, cross(n, x), n]);
    }
    let ms = frames.iter().map(|f| frame_matrix(*f, from)).collect();
    Ok((frames, ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xform_affine::{apply, station_lengths};
    use narwhal_detmath::DetMath;

    const H: f64 = std::f64::consts::FRAC_1_SQRT_2;

    /// A rational quadratic circle of radius `r` at height `z` (9 homogeneous points).
    fn circle(r: f64, z: f64) -> Vec<f64> {
        let p = [
            (1., 0., 1.),
            (1., 1., H),
            (0., 1., 1.),
            (-1., 1., H),
            (-1., 0., 1.),
            (-1., -1., H),
            (0., -1., 1.),
            (1., -1., H),
            (1., 0., 1.),
        ];
        p.iter()
            .flat_map(|&(x, y, w)| [x * r * w, y * r * w, z * w, w])
            .collect()
    }
    const CK: [f64; 10] = [0., 0., 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1., 1.];

    /// The cylinder of radius 2 from z = 0 to 5: U around (the circle), V up.
    fn cylinder() -> (Vec<f64>, Vec<f64>) {
        let (lo, hi) = (circle(2.0, 0.0), circle(2.0, 5.0));
        let mut cvs = Vec::new();
        for i in 0..9 {
            cvs.extend_from_slice(&lo[4 * i..4 * i + 4]);
            cvs.extend_from_slice(&hi[4 * i..4 * i + 4]);
        }
        (cvs, vec![0., 1.])
    }

    /// Acceptance 1: 4 stations on the U-isocurve circle at z = 1 are equally spaced in arc
    /// length and each frame's Z is the cylinder's radial normal within 1e-9.
    #[test]
    fn four_on_a_cylinder_isocurve_follow_the_normal() {
        let (cvs, vk) = cylinder();
        let srf = Surface {
            order: [3, 2],
            count: [9, 2],
            knots: [&CK, &vk],
            cvs: &cvs,
        };
        let c = circle(2.0, 1.0);
        let curve = Nurbs::new(3, &CK, &c, true).unwrap();
        let total = crate::arclength::ArcLengthTable::new(&curve)
            .unwrap()
            .total();
        assert!((total - 4.0 * std::f64::consts::PI).abs() < 1e-9);
        let lengths = station_lengths(total, true, Some(4), None).unwrap();
        let from = source_frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        let (frames, ms) = placements(&curve, &lengths, false, &srf, from, 1e-6).unwrap();
        assert_eq!(frames.len(), 4);
        for (k, f) in frames.iter().enumerate() {
            let a = std::f64::consts::FRAC_PI_2 * k as f64;
            let radial = [a.dcos(), a.dsin(), 0.0];
            assert!(
                (f[0][0] - 2.0 * a.dcos()).abs() < 1e-9 && (f[0][1] - 2.0 * a.dsin()).abs() < 1e-9
            );
            // The normal of this parametrisation (U around, V up) points outward.
            for i in 0..3 {
                assert!((f[3][i] - radial[i]).abs() < 1e-9, "{k}: {:?}", f[3]);
            }
            // The copied base Z is the normal, the base point lands on the curve.
            let m = &ms[k];
            let z = apply(m, [0.0, 0.0, 1.0]);
            let o = apply(m, [0.0; 3]);
            for i in 0..3 {
                assert!((z[i] - o[i] - radial[i]).abs() < 1e-9);
                assert!((o[i] - f[0][i]).abs() < 1e-12);
            }
            // X follows the tangent.
            let tangent = [-a.dsin(), a.dcos(), 0.0];
            let x = apply(m, [1.0, 0.0, 0.0]);
            assert!((0..3).all(|i| (x[i] - o[i] - tangent[i]).abs() < 1e-9));
        }
    }

    /// Three stations sit at 120 degrees: equal ARC LENGTH, which on a rational circle is
    /// not equal parameter (a quarter-spaced input could not tell them apart).
    #[test]
    fn three_on_a_circle_are_equal_arc_length_not_parameter() {
        let (cvs, vk) = cylinder();
        let srf = Surface {
            order: [3, 2],
            count: [9, 2],
            knots: [&CK, &vk],
            cvs: &cvs,
        };
        let c = circle(2.0, 1.0);
        let curve = Nurbs::new(3, &CK, &c, true).unwrap();
        let total = crate::arclength::ArcLengthTable::new(&curve)
            .unwrap()
            .total();
        let lengths = station_lengths(total, true, Some(3), None).unwrap();
        let from = source_frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        let (frames, _) = placements(&curve, &lengths, false, &srf, from, 1e-6).unwrap();
        for (k, f) in frames.iter().enumerate() {
            let a = 2.0 * std::f64::consts::PI / 3.0 * k as f64;
            assert!(
                (f[0][0] - 2.0 * a.dcos()).abs() < 1e-9 && (f[0][1] - 2.0 * a.dsin()).abs() < 1e-9,
                "{k}: {:?}",
                f[0]
            );
        }
    }

    /// Picked nearer its end, the path runs from the end: the first copy is at the end
    /// and its X points back along the curve.
    #[test]
    fn reversed_starts_at_the_end_and_runs_back() {
        let cvs: Vec<f64> = [[0., 0.], [0., 10.], [10., 0.], [10., 10.]]
            .iter()
            .flat_map(|[x, y]| [*x, *y, 0.0, 1.0])
            .collect();
        let k = [0.0, 1.0];
        let srf = Surface {
            order: [2, 2],
            count: [2, 2],
            knots: [&k, &k],
            cvs: &cvs,
        };
        let line = [1.0, 1.0, 0.0, 1.0, 7.0, 1.0, 0.0, 1.0];
        let curve = Nurbs::new(2, &k, &line, true).unwrap();
        let lengths = station_lengths(6.0, false, None, Some(2.0)).unwrap();
        let from = source_frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        let (f, _) = placements(&curve, &lengths, true, &srf, from, 1e-6).unwrap();
        let xs: Vec<f64> = f.iter().map(|fr| fr[0][0]).collect();
        for (x, w) in xs.iter().zip([7.0, 5.0, 3.0, 1.0]) {
            assert!((x - w).abs() < 1e-12, "{xs:?}");
        }
        assert!(f.iter().all(|fr| (fr[1][0] + 1.0).abs() < 1e-12), "{f:?}");
    }

    /// Acceptance 2: Distance mode on a line on a plane spaces copies exactly d.
    #[test]
    fn distance_on_a_plane_is_exact() {
        let cvs: Vec<f64> = [[0., 0.], [0., 10.], [10., 0.], [10., 10.]]
            .iter()
            .flat_map(|[x, y]| [*x, *y, 0.0, 1.0])
            .collect();
        let k = [0.0, 1.0];
        let srf = Surface {
            order: [2, 2],
            count: [2, 2],
            knots: [&k, &k],
            cvs: &cvs,
        };
        let line = [1.0, 1.0, 0.0, 1.0, 8.0, 5.0, 0.0, 1.0];
        let lk = [0.0, 1.0];
        let curve = Nurbs::new(2, &lk, &line, true).unwrap();
        let lengths = station_lengths(65f64.sqrt(), false, None, Some(1.5)).unwrap();
        let from = source_frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        let (f, _) = placements(&curve, &lengths, false, &srf, from, 1e-6).unwrap();
        assert_eq!(f.len(), 6);
        for w in f.windows(2) {
            let d =
                ((w[1][0][0] - w[0][0][0]).dpowi(2) + (w[1][0][1] - w[0][0][1]).dpowi(2)).sqrt();
            assert!((d - 1.5).abs() < 1e-12, "{d}");
        }
    }

    /// Acceptance 3: a curve off the surface is refused, naming how far.
    #[test]
    fn a_curve_off_the_surface_is_refused() {
        let (cvs, vk) = cylinder();
        let srf = Surface {
            order: [3, 2],
            count: [9, 2],
            knots: [&CK, &vk],
            cvs: &cvs,
        };
        let c = circle(2.5, 1.0);
        let curve = Nurbs::new(3, &CK, &c, true).unwrap();
        let from = source_frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        match placements(&curve, &[0.0, 1.0], false, &srf, from, 1e-6) {
            Err(Refused::OffSurface { distance, .. }) => assert!((distance - 0.5).abs() < 1e-9),
            r => panic!("{r:?}"),
        }
        assert!(source_frame([0.0; 3], [0.0, 0.0, 3.0], [0.0, 0.0, 1.0]).is_none());
    }
}
