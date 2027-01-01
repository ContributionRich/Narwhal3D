//! The ways of making an `Ellipsoid` other than from its centre (#59): `Corner`,
//! `Diameter`, `FromFoci`, `Vertical` and `AroundCurve`.
//!
//! OURS: the prompts and the geometry follow the native `Ellipse` where it has the same
//! mode; the third axis comes last, as in the plain `Ellipsoid`.

use crate::primitives::Mode;
use crate::protocol::{Arg, CPlane, StepKind};
use crate::text;

type P3 = [f64; 3];

/// Shorter than this, a picked axis has no direction.
const NO_LENGTH: f64 = 1e-9;

/// The axes known so far: the first `known` of `half` in the right-handed unit `frame`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Axes {
    pub center: P3,
    pub frame: [P3; 3],
    pub half: [f64; 3],
    pub known: usize,
}

/// The prompts of `mode`.
pub(crate) fn steps(mode: Mode) -> Vec<(String, StepKind)> {
    let (p, d) = (StepKind::Point, StepKind::DistanceOrPoint);
    let (first, second, third) = (
        ("End of first axis:", p),
        ("End of second axis:", d),
        ("End of third axis:", d),
    );
    let steps = match mode {
        Mode::Corner => vec![("First corner:", p), ("Other corner:", p), third],
        Mode::AxisEnds => vec![("Start of first axis:", p), first, second, third],
        Mode::FromFoci => vec![
            ("First focus:", p),
            ("Second focus:", p),
            ("Point on ellipsoid:", p),
        ],
        Mode::AroundCurve => vec![
            ("Select curve:", StepKind::Objects),
            ("Ellipsoid center on curve:", p),
            first,
            second,
            third,
        ],
        _ => vec![("Ellipsoid center:", p), first, second, third],
    };
    steps.into_iter().map(|(l, k)| (l.to_owned(), k)).collect()
}

/// The axes `args` give in `mode`, or `None` while the first one is still open. `around`
/// is the picked place on the curve and the tangent there.
pub(crate) fn axes(
    mode: Mode,
    args: &[Arg],
    around: Option<(P3, P3)>,
    cplane: &CPlane,
) -> Option<Result<Axes, &'static str>> {
    let pt = |i: usize| match args.get(i) {
        Some(Arg::Point(p)) => Some(*p),
        _ => None,
    };
    // The frame of the first axis, and the place of the second axis in `args`.
    let (center, frame, a, next) = match mode {
        Mode::Corner => {
            let [u1, v1, w] = cplane.from_world(pt(0)?);
            let [u2, v2, _] = cplane.from_world(pt(1)?);
            let (a, b) = ((u2 - u1).abs() / 2.0, (v2 - v1).abs() / 2.0);
            if !(a > NO_LENGTH && b > NO_LENGTH) {
                return Some(Err("the two corners must differ in both directions"));
            }
            let center = cplane.to_world((u1 + u2) / 2.0, (v1 + v2) / 2.0, w);
            let third = args.get(2).map(|v| length_from(v, center));
            return Some(Ok(Axes {
                center,
                frame: [cplane.x, cplane.y, cplane.z],
                half: [a, b, third.unwrap_or(0.0)],
                known: 2 + usize::from(third.is_some()),
            }));
        }
        Mode::FromFoci => {
            let (f1, f2, on) = (pt(0)?, pt(1)?, pt(2)?);
            let Some((x, apart)) = unit(sub(f2, f1)) else {
                return Some(Err("the two foci are the same point"));
            };
            let a = (text::dist(on, f1) + text::dist(on, f2)) / 2.0;
            let c = apart / 2.0;
            let outside = a - c > 1e-12 * a;
            if !outside {
                return Some(Err("the point lies between the foci"));
            }
            let b = ((a - c) * (a + c)).sqrt();
            // Round about the foci, so any frame does; this one holds the picked point.
            let (y, _) = unit(off(sub(on, f1), x)).unwrap_or((side(x, cplane), 1.0));
            return Some(Ok(Axes {
                center: mid(f1, f2),
                frame: [x, y, cross(x, y)],
                half: [a, b, b],
                known: 3,
            }));
        }
        Mode::AxisEnds => {
            let (from, to) = (pt(0)?, pt(1)?);
            let Some((x, whole)) = unit(sub(to, from)) else {
                return Some(Err("the two ends of the first axis are the same point"));
            };
            let y = side(x, cplane);
            (mid(from, to), [x, y, cross(x, y)], whole / 2.0, 2)
        }
        Mode::AroundCurve => {
            let (center, tangent) = around?;
            let end = pt(2)?;
            let Some((z, _)) = unit(tangent) else {
                return Some(Err("the curve has no direction there"));
            };
            let Some((x, a)) = unit(off(sub(end, center), z)) else {
                return Some(Err("the first axis has no length square to the curve"));
            };
            (center, [x, cross(z, x), z], a, 3)
        }
        _ => {
            let (center, end) = (pt(0)?, pt(1)?);
            let Some((x, a)) = unit(off(sub(end, center), cplane.z)) else {
                return Some(Err(
                    "the first axis has no length in the construction plane",
                ));
            };
            (center, [x, cplane.z, cross(x, cplane.z)], a, 2)
        }
    };
    let rest = |i: usize| args.get(i).map(|v| length_from(v, center));
    let (b, c) = (rest(next), rest(next + 1));
    Some(Ok(Axes {
        center,
        frame,
        half: [a, b.unwrap_or(0.0), c.unwrap_or(0.0)],
        known: 1 + usize::from(b.is_some()) + usize::from(c.is_some()),
    }))
}

/// A typed half-axis, or the distance of a picked point from the centre.
fn length_from(v: &Arg, center: P3) -> f64 {
    match v {
        Arg::Number(v) => *v,
        Arg::Point(p) => text::dist(center, *p),
        _ => 0.0,
    }
}

/// The second axis beside `x`: along the construction plane where it can be.
fn side(x: P3, cplane: &CPlane) -> P3 {
    unit(cross(cplane.z, x))
        .or_else(|| unit(off(cplane.y, x)))
        .map_or(cplane.y, |(y, _)| y)
}

/// `v` without its part along the unit vector `n`.
fn off(v: P3, n: P3) -> P3 {
    let k = dot(v, n);
    [v[0] - k * n[0], v[1] - k * n[1], v[2] - k * n[2]]
}

fn unit(v: P3) -> Option<(P3, f64)> {
    let l = dot(v, v).sqrt();
    (l.is_finite() && l > NO_LENGTH).then(|| (v.map(|k| k / l), l))
}

fn mid(a: P3, b: P3) -> P3 {
    [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0)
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
