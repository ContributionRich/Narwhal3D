//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Flow along a curved base or target curve (#1438): the map of space that carries a point
//! at arc length `s` along the base (from the end picked near) to arc length `s * stretch`
//! along the target, its offset kept in the curves' rotation-minimising frames (the ones
//! `xform_affine::flow_maps` and ArrayCrv's Freeform orientation use).
//!
//! The map is not affine, so the image of a NURBS curve or surface is seldom a NURBS: the
//! reference help describes Flow as refitting the deformed object, and so does this, with
//! `mapped_fit::fit` under a named tolerance. The result carries the largest deviation
//! measured from the exact image; none within the tolerance is refused, never faceted.
//!
//! OURS: the frames are propagated once over `SAMPLES` even stations of each curve and from
//! the nearest station below to the exact place by double reflection; a point's station is
//! that of its closest base point; a station past the target's end is refused by name.
use crate::arclength::ArcLengthTable;
use crate::mapped_fit::{self, Mapped, Net};
use crate::nearest::{search, Nurbs};
use crate::xform_affine::{apply, frame_matrix, frames, Frame, Orientation, P3};
use std::cell::Cell;

/// Even stations the frames are propagated over, along each curve.
const SAMPLES: usize = 512;
/// Double-reflection steps from a station to the exact place.
const STEPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A curve has no length, or a frame is undefined somewhere.
    Invalid,
    /// A point's station falls past the target curve's end.
    Past,
    /// The image cannot be fitted within the tolerance.
    TooFine,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
    (l > 1e-300 && l.is_finite()).then(|| scale(a, 1.0 / l))
}

struct Side<'c, 'a> {
    curve: &'c Nurbs<'a>,
    reversed: bool,
    table: ArcLengthTable,
    total: f64,
    frames: Vec<Frame>,
}

impl<'c, 'a> Side<'c, 'a> {
    fn new(curve: &'c Nurbs<'a>, reversed: bool, normal: P3, fallback_y: P3) -> Option<Self> {
        let table = ArcLengthTable::new(curve)?;
        let total = table.total();
        if !(total > 0.0 && total.is_finite()) {
            return None;
        }
        let lengths: Vec<f64> = (0..=SAMPLES)
            .map(|k| total * k as f64 / SAMPLES as f64)
            .collect();
        let (_, frames) = frames(
            curve,
            &lengths,
            reversed,
            Orientation::Freeform,
            None,
            normal,
            fallback_y,
        )?;
        Some(Self {
            curve,
            reversed,
            table,
            total,
            frames,
        })
    }

    /// Point and unit tangent (in the flow's direction) at arc length `s`.
    fn at(&self, s: f64) -> Option<(P3, P3)> {
        let s = if self.reversed { self.total - s } else { s }.clamp(0.0, self.total);
        let (t0, t1) = self.curve.domain();
        let t = if s <= 0.0 {
            t0
        } else if s >= self.total {
            t1
        } else {
            self.table
                .param_at(self.curve, s, 1e-12 * self.total.max(1.0))?
        };
        let [p, d] = self.curve.point_and_tangent(t);
        Some((p, unit(if self.reversed { scale(d, -1.0) } else { d })?))
    }

    /// The arc length to parameter `t`, in the flow's direction.
    fn length_to(&self, t: f64) -> Option<f64> {
        let (t0, t1) = self.curve.domain();
        let tol = 1e-13 * self.total.max(1.0);
        let s = if t <= t0 {
            0.0
        } else if t >= t1 {
            self.total
        } else {
            let (mut lo, mut hi) = (0.0, self.total);
            while hi - lo > tol {
                let mid = 0.5 * (lo + hi);
                if self.table.param_at(self.curve, mid, tol)? < t {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            0.5 * (lo + hi)
        };
        Some(if self.reversed { self.total - s } else { s })
    }

    /// The rotation-minimising frame at arc length `s`: from the station below, by
    /// double reflection to the exact point and tangent.
    fn frame(&self, s: f64) -> Option<Frame> {
        let s = s.clamp(0.0, self.total);
        let step = self.total / SAMPLES as f64;
        let k = ((s / step).floor() as usize).min(SAMPLES);
        let s0 = step * k as f64;
        let [mut pp, mut tp, mut rp, _] = self.frames[k];
        if s > s0 {
            for j in 1..=STEPS {
                let (pk, tk) = self.at(s0 + (s - s0) * j as f64 / STEPS as f64)?;
                let v1 = sub(pk, pp);
                let c1 = dot(v1, v1);
                let (rl, tl) = if c1 > 0.0 {
                    (
                        sub(rp, scale(v1, 2.0 / c1 * dot(v1, rp))),
                        sub(tp, scale(v1, 2.0 / c1 * dot(v1, tp))),
                    )
                } else {
                    (rp, tp)
                };
                let v2 = sub(tk, tl);
                let c2 = dot(v2, v2);
                let r = if c2 > 0.0 {
                    sub(rl, scale(v2, 2.0 / c2 * dot(v2, rl)))
                } else {
                    rl
                };
                rp = unit(sub(r, scale(tk, dot(r, tk))))?;
                pp = pk;
                tp = tk;
            }
        }
        Some([pp, tp, rp, cross(tp, rp)])
    }
}

/// The flow from a base curve to a target curve.
pub struct CurveFlow<'c, 'a> {
    base: Side<'c, 'a>,
    target: Side<'c, 'a>,
    stretch: f64,
    closed: bool,
}

impl<'c, 'a> CurveFlow<'c, 'a> {
    /// `base` and `target` with `reversed` (picked near the end); `stretch` the factor along
    /// the target (1: lengths kept); `closed` whether the base is closed; `normal` and
    /// `fallback_y` the CPlane's z and y axes. `None`: a curve has no length or no frame.
    pub fn new(
        base: (&'c Nurbs<'a>, bool),
        target: (&'c Nurbs<'a>, bool),
        stretch: f64,
        closed: bool,
        normal: P3,
        fallback_y: P3,
    ) -> Option<Self> {
        Some(Self {
            base: Side::new(base.0, base.1, normal, fallback_y)?,
            target: Side::new(target.0, target.1, normal, fallback_y)?,
            stretch,
            closed,
        })
    }

    /// Where `p` flows to.
    pub fn point(&self, p: P3) -> Result<P3, Refusal> {
        let t = search(self.base.curve, p, self.closed).t;
        let sb = self.base.length_to(t).ok_or(Refusal::Invalid)?;
        let st = sb * self.stretch;
        let lt = self.target.total;
        if st > lt * (1.0 + 1e-9) + 1e-9 {
            return Err(Refusal::Past);
        }
        let fb = self.base.frame(sb).ok_or(Refusal::Invalid)?;
        let mut ft = self.target.frame(st.min(lt)).ok_or(Refusal::Invalid)?;
        ft[1] = scale(ft[1], self.stretch);
        Ok(apply(&frame_matrix(ft, fb), p))
    }

    /// The image of a curve or untrimmed surface, refitted within `tolerance`, with the
    /// largest deviation measured from the exact image.
    pub fn net(&self, net: &Net, tolerance: f64) -> Result<Mapped, Refusal> {
        let failed = Cell::new(None);
        let made = mapped_fit::fit(
            net,
            |p| match self.point(p) {
                Ok(q) => q,
                Err(e) => {
                    failed.set(failed.get().or(Some(e)));
                    p
                }
            },
            tolerance,
        );
        if let Some(e) = failed.get() {
            return Err(e);
        }
        made.map_err(|e| match e {
            mapped_fit::Refusal::TooFine => Refusal::TooFine,
            mapped_fit::Refusal::Invalid => Refusal::Invalid,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2};

    const W: f64 = FRAC_1_SQRT_2;
    const ARC_KNOTS: [f64; 4] = [0.0, 0.0, 1.0, 1.0];
    /// The quarter circle of radius 10 about z, from (10,0) to (0,10), homogeneous.
    const ARC: [f64; 12] = [10., 0., 0., 1., 10. * W, 10. * W, 0., W, 0., 10., 0., 1.];

    fn line(a: P3, b: P3) -> (Vec<f64>, Vec<f64>) {
        (
            vec![0.0, 1.0],
            vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        )
    }

    fn eval(net: &Net, t: f64) -> P3 {
        let n = Nurbs::new(net.order[0], &net.knots[0], &net.cvs, true).unwrap();
        n.point(t)
    }

    /// A line 2 beside a straight base becomes the concentric arc of radius 8 on a quarter
    /// circle target, within the tolerance, and says how far off it is.
    #[test]
    fn a_line_beside_a_straight_base_becomes_a_concentric_arc() {
        let q = FRAC_PI_2 * 10.0;
        let (bk, bc) = line([0., 0., 0.], [q, 0., 0.]);
        let base = Nurbs::new(2, &bk, &bc, false).unwrap();
        let target = Nurbs::new(3, &ARC_KNOTS, &ARC, true).unwrap();
        let flow = CurveFlow::new(
            (&base, false),
            (&target, false),
            1.0,
            false,
            [0., 0., 1.],
            [0., 1., 0.],
        )
        .unwrap();
        let (k, c) = line([0., 2., 0.], [q, 2., 0.]);
        let net = Net {
            order: [2, 1],
            count: [2, 1],
            knots: [k, Vec::new()],
            cvs: c,
        };
        let tol = 1e-3;
        let made = flow.net(&net, tol).unwrap();
        assert!(
            made.deviation > 0.0 && made.deviation <= tol,
            "{}",
            made.deviation
        );
        assert!(made.net.order[0] >= 4, "a smooth refit, not a polyline");
        let (t0, t1) = (made.net.knots[0][0], *made.net.knots[0].last().unwrap());
        for i in 0..=200 {
            let p = eval(&made.net, t0 + (t1 - t0) * i as f64 / 200.0);
            let r = p[0].dhypot(p[1]);
            assert!((r - 8.0).abs() <= tol, "{p:?} r={r}");
            assert!(p[2].abs() <= 1e-12 && p[0] >= -tol && p[1] >= -tol, "{p:?}");
        }
        // Ends exactly where the points go.
        let a = eval(&made.net, t0);
        assert!((a[0] - 8.0).abs() < 1e-9 && a[1].abs() < 1e-9, "{a:?}");
        let b = eval(&made.net, t1);
        assert!(b[0].abs() < 1e-9 && (b[1] - 8.0).abs() < 1e-9, "{b:?}");
    }

    /// Points land at their station in the target frames; past the end is refused.
    #[test]
    fn points_land_at_their_station_and_past_the_end_is_refused() {
        let q = FRAC_PI_2 * 10.0;
        let (bk, bc) = line([0., 0., 0.], [2. * q, 0., 0.]);
        let base = Nurbs::new(2, &bk, &bc, false).unwrap();
        let target = Nurbs::new(3, &ARC_KNOTS, &ARC, true).unwrap();
        let flow = CurveFlow::new(
            (&base, false),
            (&target, false),
            1.0,
            false,
            [0., 0., 1.],
            [0., 1., 0.],
        )
        .unwrap();
        for (s, y, z) in [(0.3, 1.0, 0.5), (q / 2.0, -1.0, 2.0), (q * 0.9, 3.0, -1.0)] {
            let p = flow.point([s, y, z]).unwrap();
            let th = s / 10.0;
            let r = 10.0 - y;
            let want = [r * th.dcos(), r * th.dsin(), z];
            assert!(
                (0..3).all(|k| (p[k] - want[k]).abs() < 1e-9),
                "{p:?} {want:?}"
            );
        }
        assert_eq!(flow.point([q * 1.5, 1.0, 0.0]), Err(Refusal::Past));
        let (k, c) = line([q * 0.5, 1., 0.], [q * 1.5, 1., 0.]);
        let net = Net {
            order: [2, 1],
            count: [2, 1],
            knots: [k, Vec::new()],
            cvs: c,
        };
        assert_eq!(flow.net(&net, 1e-3).err(), Some(Refusal::Past));
    }

    /// A flat surface beside the base becomes the annular sector of the target, within
    /// the tolerance, in a cubic refit (never planar facets).
    #[test]
    fn a_surface_wraps_round_within_the_tolerance() {
        let q = FRAC_PI_2 * 10.0;
        let (bk, bc) = line([0., 0., 0.], [q, 0., 0.]);
        let base = Nurbs::new(2, &bk, &bc, false).unwrap();
        let target = Nurbs::new(3, &ARC_KNOTS, &ARC, true).unwrap();
        let flow = CurveFlow::new(
            (&base, false),
            (&target, false),
            1.0,
            false,
            [0., 0., 1.],
            [0., 1., 0.],
        )
        .unwrap();
        let mut cvs = Vec::new();
        for x in [0.0, q] {
            for y in [1.0, 3.0] {
                cvs.extend([x, y, 0.0, 1.0]);
            }
        }
        let net = Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs,
        };
        let tol = 1e-4;
        let made = flow.net(&net, tol).unwrap();
        assert!(made.deviation <= tol && made.deviation > 0.0);
        assert!(made.net.order[0] >= 4);
    }
}
