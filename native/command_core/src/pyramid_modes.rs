//! The bases of `Pyramid` and `TruncatedPyramid` (#59): from a centre and a corner, from one
//! side (`Edge`) or a star (`Star`), lying in the construction plane, standing on it
//! (`Vertical`) or square to a curve (`AroundCurve`).
//!
//! OURS: `Edge` and `Star` follow the native `Polygon`, `Vertical` the native `Ellipse`.

use crate::protocol::{CPlane, StepKind};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;

type P3 = [f64; 3];

/// Shorter than this, two picks give no direction.
const NO_LENGTH: f64 = 1e-9;

/// What the base is drawn from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Form {
    #[default]
    Centre,
    Edge,
    Star,
}

/// The plane the base lies in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Plane {
    Construction,
    Vertical,
    /// The picked place on the curve and a frame square to the curve there.
    Around([P3; 3]),
}

/// A base polygon: `ring` holds its corners in `x` and `y` about `center`, counterclockwise
/// seen from `z`; `radius` is the size that a top radius is compared with.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Base {
    pub center: P3,
    pub x: P3,
    pub y: P3,
    pub z: P3,
    pub radius: f64,
    pub ring: Vec<[f64; 2]>,
}

/// The prompts of `cmd`'s base and height, and how many of them give the base.
pub(crate) fn steps(form: Form, around: bool, truncated: bool) -> (Vec<(String, StepKind)>, usize) {
    let (p, d) = (StepKind::Point, StepKind::DistanceOrPoint);
    let noun = if truncated {
        "truncated pyramid"
    } else {
        "pyramid"
    };
    let on = if around { " on curve" } else { "" };
    let mut s: Vec<(String, StepKind)> = Vec::new();
    if around {
        s.push(("Select curve:".into(), StepKind::Objects));
    }
    match form {
        Form::Centre => {
            s.push((format!("Center of inscribed {noun}{on}:"), p));
            s.push((format!("Corner of {noun}:"), d));
        }
        Form::Edge => {
            s.push(("Start of edge:".into(), p));
            s.push(("End of edge:".into(), p));
        }
        Form::Star => {
            s.push((format!("Center of star{on}:"), p));
            s.push(("Corner of star:".into(), d));
            s.push(("Second star radius. Press Enter for automatic:".into(), d));
        }
    }
    let base = s.len();
    s.push((format!("End of {noun}:"), d));
    if truncated {
        s.push(("Radius at top:".into(), d));
    }
    (s, base)
}

/// The inner radius that lines up every second side of a star with `n` points (Polygon's
/// rule); below five points there is none.
pub(crate) fn automatic_inner(n: u32, outer: f64) -> Option<f64> {
    let n = f64::from(n);
    (n >= 5.0).then(|| outer * (2.0 * PI / n).dcos() / (PI / n).dcos())
}

/// The corners of a regular polygon: a corner on +x, or (circumscribed) a side's middle.
pub(crate) fn regular(n: u32, radius: f64, inscribed: bool) -> Vec<[f64; 2]> {
    let nf = f64::from(n);
    (0..n)
        .map(|k| {
            let t = 2.0 * PI * f64::from(k) / nf;
            let (r, t) = if inscribed {
                (radius, t)
            } else {
                (radius / (PI / nf).dcos(), PI / nf + t)
            };
            [r * t.dcos(), r * t.dsin()]
        })
        .collect()
}

/// The corners of a star with `n` points: an outer corner on +x, then an inner one.
pub(crate) fn star(n: u32, outer: f64, inner: f64) -> Vec<[f64; 2]> {
    (0..2 * n)
        .map(|k| {
            let r = if k % 2 == 0 { outer } else { inner };
            let t = PI * f64::from(k) / f64::from(n);
            [r * t.dcos(), r * t.dsin()]
        })
        .collect()
}

/// The frame of a base about `center` whose +x looks at `corner`, and how far that lies in
/// the base's plane. Without a direction to look in, +x stays the plane's own.
pub(crate) fn facing(
    plane: Plane,
    center: P3,
    corner: Option<P3>,
    cplane: &CPlane,
) -> ([P3; 3], f64) {
    let v = corner.map_or([0.0; 3], |p| sub(p, center));
    match plane {
        Plane::Vertical => {
            let (x, r) = flat(v, cplane.z).unwrap_or((cplane.x, 0.0));
            ([x, cplane.z, cross(x, cplane.z)], r)
        }
        Plane::Construction | Plane::Around(_) => {
            let [x, y, z] = match plane {
                Plane::Around(f) => f,
                _ => [cplane.x, cplane.y, cplane.z],
            };
            match flat(v, z) {
                Some((x, r)) => ([x, cross(z, x), z], r),
                None => ([x, y, z], 0.0),
            }
        }
    }
}

/// The base with one side from `start` towards `end`, to the left of it (or, `flip`, to the
/// right; above and below it when `plane` is upright).
pub(crate) fn from_edge(
    plane: Plane,
    n: u32,
    [start, end]: [P3; 2],
    flip: bool,
    cplane: &CPlane,
) -> Result<Base, &'static str> {
    let up = cplane.z;
    let Some((along, side)) = flat(sub(end, start), up) else {
        return Err("the two ends of the edge are the same point in the construction plane");
    };
    let (left, z) = if plane == Plane::Vertical {
        (up, cross(along, up))
    } else {
        (cross(up, along), up)
    };
    // Turned half round for the other side, so that z stays.
    let turn = if flip { -1.0 } else { 1.0 };
    let (x, y) = (along.map(|k| k * turn), left.map(|k| k * turn));
    let half = PI / f64::from(n);
    let radius = side / (2.0 * half.dsin());
    let middle = add(start, along, side / 2.0);
    let ring = (0..n)
        .map(|k| {
            let t = 2.0 * half * f64::from(k) - PI / 2.0 - half;
            [radius * t.dcos(), radius * t.dsin()]
        })
        .collect();
    Ok(Base {
        center: add(middle, y, radius * half.dcos()),
        x,
        y,
        z,
        radius,
        ring,
    })
}

/// `v` without its part along the unit vector `n`, as a direction and a length.
fn flat(v: P3, n: P3) -> Option<(P3, f64)> {
    let v = add(v, n, -(v[0] * n[0] + v[1] * n[1] + v[2] * n[2]));
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l.is_finite() && l > NO_LENGTH).then(|| (v.map(|k| k / l), l))
}

fn add(p: P3, v: P3, s: f64) -> P3 {
    [p[0] + v[0] * s, p[1] + v[1] * s, p[2] + v[2] * s]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
