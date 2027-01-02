//! `Ellipsoid` `AroundCurve` (#59): the centre on a curve, the first two axes square to it.
//!
//! OURS: the prompts and the geometry follow the native `Ellipse` `AroundCurve`; the third
//! axis runs along the curve and comes last.

use crate::protocol::{Arg, StepKind};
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

pub(crate) fn steps() -> Vec<(String, StepKind)> {
    [
        ("Select curve:", StepKind::Objects),
        ("Ellipsoid center on curve:", StepKind::Point),
        ("End of first axis:", StepKind::Point),
        ("End of second axis:", StepKind::DistanceOrPoint),
        ("End of third axis:", StepKind::DistanceOrPoint),
    ]
    .map(|(l, k)| (l.to_owned(), k))
    .to_vec()
}

/// The axes `args` give, or `None` while the first one is still open. `around` is the
/// picked place on the curve and the tangent there.
pub(crate) fn axes(args: &[Arg], around: Option<(P3, P3)>) -> Option<Result<Axes, &'static str>> {
    let (center, tangent) = around?;
    let Some(Arg::Point(end)) = args.get(2) else {
        return None;
    };
    let Some((z, _)) = unit(tangent) else {
        return Some(Err("the curve has no direction there"));
    };
    let v = sub(*end, center);
    let k = dot(v, z);
    let Some((x, a)) = unit([v[0] - k * z[0], v[1] - k * z[1], v[2] - k * z[2]]) else {
        return Some(Err("the first axis has no length square to the curve"));
    };
    let rest = |i: usize| {
        args.get(i).map(|v| match v {
            Arg::Number(v) => *v,
            Arg::Point(p) => text::dist(center, *p),
            _ => 0.0,
        })
    };
    let (b, c) = (rest(3), rest(4));
    Some(Ok(Axes {
        center,
        frame: [x, cross(z, x), z],
        half: [a, b.unwrap_or(0.0), c.unwrap_or(0.0)],
        known: 1 + usize::from(b.is_some()) + usize::from(c.is_some()),
    }))
}

fn unit(v: P3) -> Option<(P3, f64)> {
    let l = dot(v, v).sqrt();
    (l.is_finite() && l > NO_LENGTH).then(|| (v.map(|k| k / l), l))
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
