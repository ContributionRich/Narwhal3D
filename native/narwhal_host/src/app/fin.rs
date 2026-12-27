// SPDX-License-Identifier: GPL-3.0-or-later
//! Fin (#1460), run by the host itself in the `shape_cmds` session: a curve lying on a
//! surface swept a typed height along the surface normal (Direction=Normal) or along the
//! surface tangent perpendicular to the curve (Direction=Tangent).
//!
//! The surface's exact OCCT shape answers, at samples along the curve, the foot and
//! normal of its nearest face (geometry_core `nearest_face_v1`, trim-aware -- never a
//! display mesh). The fin is built only where it is EXACT:
//! * the sweep direction is the same at every sample (any curve on a plane, or the
//!   tangent fin of an isocurve on a cylinder): the ruled surface between the curve and
//!   the curve translated -- a translational surface, exactly;
//! * the curve is a circle and the directions are radial in its plane (a circle isocurve
//!   on a cylinder, Normal): the ruled surface between the circle and the concentric
//!   circle scaled about the centre -- exactly the planar annulus.
//!
//! Anything else needs a fitted approximation and is refused by name (not implemented
//! yet), never faceted.
//!
//! OURS (flagged): a curve farther than 1e-5 of the surface size from it is refused;
//! a negative height sweeps the other way; the second (end) height pick and SetBasePoint
//! are not implemented yet and say so; the fin goes on the curve's layer.
use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
use crate::tess::P3;

/// Fin's sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) height: f64,
    pub(super) tangent: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: a height of 1, Direction=Normal.
        Self {
            height: 1.0,
            tangent: false,
        }
    }
}

pub(super) fn prompt(s: &Sticky) -> String {
    format!(
        "Height <{}> ( Direction={}  SetBasePoint ):",
        s.height,
        if s.tangent { "Tangent" } else { "Normal" }
    )
}

/// One typed word at the height prompt: `Ok(Some(h))` builds at `h`.
pub(super) fn input(word: &str, s: &mut Sticky) -> Result<Option<f64>, String> {
    if word.is_empty() {
        return Ok(Some(s.height));
    }
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    if key.eq_ignore_ascii_case("Direction") {
        s.tangent = match value {
            None => !s.tangent,
            Some(v) if v.eq_ignore_ascii_case("Tangent") => true,
            Some(v) if v.eq_ignore_ascii_case("Normal") => false,
            Some(v) => return Err(format!("Fin: Direction={v}: Normal or Tangent")),
        };
        return Ok(None);
    }
    if key.eq_ignore_ascii_case("Normal") || key.eq_ignore_ascii_case("Tangent") {
        s.tangent = key.eq_ignore_ascii_case("Tangent");
        return Ok(None);
    }
    if key.eq_ignore_ascii_case("SetBasePoint") {
        return Err("Fin: SetBasePoint is not implemented yet".into());
    }
    match word.parse::<f64>() {
        Ok(h) if h.is_finite() && h != 0.0 => {
            s.height = h;
            Ok(Some(h))
        }
        _ => Err(format!(
            "Fin: {word}: not implemented yet -- type a non-zero height or an option"
        )),
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    mul(a, 1.0 / len(a))
}

/// OURS: samples along the curve the surface is queried at.
pub(super) const SAMPLES: usize = 32;

/// The curve's sample parameters, points and unit tangents.
pub(super) fn samples(c: &NurbsCurve) -> Result<Vec<(P3, P3)>, String> {
    let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
        .ok_or("the curve cannot be evaluated")?;
    let (t0, t1) = n.domain();
    Ok((0..=SAMPLES)
        .map(|k| {
            let [p, d] = n.point_and_tangent(t0 + (t1 - t0) * k as f64 / SAMPLES as f64);
            (p, d)
        })
        .collect())
}

/// The fin of `c` given, per sample of [`samples`], the surface's (foot, unit normal);
/// `size`: the surface's extent (for the on-surface tolerance).
pub(super) fn fin_surface(
    c: &NurbsCurve,
    at: &[(P3, P3)],
    frames: &[(P3, P3)],
    size: f64,
    height: f64,
    tangent: bool,
) -> Result<Geometry, String> {
    let tol = 1e-5 * size.max(1.0);
    if at.len() != frames.len() || at.is_empty() {
        return Err("the surface could not be queried along the curve".into());
    }
    let mut dirs = Vec::new();
    for ((p, t), (foot, nrm)) in at.iter().zip(frames) {
        if len(sub(*p, *foot)) > tol {
            return Err("the curve does not lie on the surface; nothing was built".into());
        }
        let d = if tangent { cross(*nrm, *t) } else { *nrm };
        if len(d) <= 1e-12 {
            return Err("the surface direction is undefined along the curve".into());
        }
        dirs.push(unit(d));
    }
    let cart: Vec<(P3, f64)> = c
        .cvs
        .chunks_exact(4)
        .map(|h| ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3]))
        .collect();
    let d0 = dirs[0];
    let top: Vec<(P3, f64)> = if dirs.iter().all(|d| len(sub(*d, d0)) <= 1e-9) {
        // One direction: the translational surface.
        let v = mul(d0, height);
        cart.iter().map(|(p, w)| (add(*p, v), *w)).collect()
    } else {
        // A circle with radial directions: the concentric circle (planar annulus).
        let prof = super::curve_profile(c);
        let circle = prof.get("ctype").and_then(|v| v.as_str()) == Some("circle")
            || prof.get("ctype").and_then(|v| v.as_str()) == Some("arc");
        let xyz = |k: &str| -> Option<P3> {
            let a = prof.get(k)?.as_array()?;
            Some([
                a.first()?.as_f64()?,
                a.get(1)?.as_f64()?,
                a.get(2)?.as_f64()?,
            ])
        };
        let (Some(centre), Some(axis), Some(r)) = (
            xyz("center"),
            xyz("normal"),
            prof.get("radius").and_then(|v| v.as_f64()),
        ) else {
            return Err(not_exact());
        };
        if !circle {
            return Err(not_exact());
        }
        let axis = unit(axis);
        let mut sign = 0.0;
        for ((p, _), d) in at.iter().zip(&dirs) {
            let radial = unit(sub(*p, centre));
            let s = dot(*d, radial);
            if dot(*d, axis).abs() > 1e-9 || (s.abs() - 1.0).abs() > 1e-9 {
                return Err(not_exact());
            }
            if sign == 0.0 {
                sign = s.signum();
            } else if sign != s.signum() {
                return Err(not_exact());
            }
        }
        let r2 = r + sign * height;
        if r2 <= 0.0 {
            return Err("the fin would pass through the circle's centre".into());
        }
        let k = r2 / r;
        cart.iter()
            .map(|(p, w)| (add(centre, mul(sub(*p, centre), k)), *w))
            .collect()
    };
    let n = cart.len();
    let mut cvs = Vec::with_capacity(8 * n);
    for i in 0..n {
        for (p, w) in [cart[i], top[i]] {
            cvs.extend_from_slice(&[p[0] * w, p[1] * w, p[2] * w, w]);
        }
    }
    let all: Vec<P3> = cart.iter().chain(top.iter()).map(|(p, _)| *p).collect();
    Ok(Geometry::Brep {
        faces: vec![Face {
            surface: NurbsSurface {
                order: [c.order, 2],
                count: [n, 2],
                knots: [c.knots.clone(), vec![0.0, height.abs()]],
                cvs,
                rational: c.rational,
            },
            planar: coplanar(&all),
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    })
}

fn not_exact() -> String {
    "on a surface whose normals turn along this curve the fin needs a fitted \
     approximation, which is not implemented yet"
        .into()
}

/// Whether the points lie in one plane.
fn coplanar(p: &[P3]) -> bool {
    let mut nrm = [0.0; 3];
    let o = p[0];
    let scale = p
        .iter()
        .map(|q| len(sub(*q, o)))
        .fold(0.0, f64::max)
        .max(1e-300);
    for a in p {
        for b in p {
            let c = cross(sub(*a, o), sub(*b, o));
            if len(c) > len(nrm) {
                nrm = c;
            }
        }
    }
    if len(nrm) <= 1e-12 * scale * scale {
        return true;
    }
    let nrm = unit(nrm);
    p.iter().all(|q| dot(sub(*q, o), nrm).abs() <= 1e-9 * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> NurbsCurve {
        crate::geom::polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]])
    }

    fn face(g: &Geometry) -> &Face {
        match g {
            Geometry::Brep { faces, .. } => &faces[0],
            g => panic!("{g:?}"),
        }
    }

    /// A line on the XY plane, height 3 Normal: the vertical 4 x 3 rectangle, planar.
    #[test]
    fn line_on_a_plane_gives_the_vertical_rectangle() {
        let c = line();
        let at = samples(&c).unwrap();
        let frames: Vec<(P3, P3)> = at.iter().map(|(p, _)| (*p, [0.0, 0.0, 1.0])).collect();
        let g = fin_surface(&c, &at, &frames, 10.0, 3.0, false).unwrap();
        let f = face(&g);
        assert!(f.planar);
        assert_eq!(f.surface.count, [2, 2]);
        let cv = |k: usize| &f.surface.cvs[4 * k..4 * k + 3];
        assert_eq!(cv(0), [0.0, 0.0, 0.0]);
        assert_eq!(cv(1), [0.0, 0.0, 3.0]);
        assert_eq!(cv(2), [4.0, 0.0, 0.0]);
        assert_eq!(cv(3), [4.0, 0.0, 3.0]);
        // Tangent: N x T = z x x = y, in the plane.
        let g = fin_surface(&c, &at, &frames, 10.0, 3.0, true).unwrap();
        assert_eq!(&face(&g).surface.cvs[4..7], [0.0, 3.0, 0.0]);
    }

    #[test]
    fn a_curve_off_the_surface_is_refused() {
        let c = line();
        let at = samples(&c).unwrap();
        let frames: Vec<(P3, P3)> = at
            .iter()
            .map(|(p, _)| ([p[0], p[1], p[2] - 0.5], [0.0, 0.0, 1.0]))
            .collect();
        let e = fin_surface(&c, &at, &frames, 10.0, 3.0, false).unwrap_err();
        assert!(e.contains("does not lie on the surface"), "{e}");
    }

    #[test]
    fn height_prompt_options() {
        let mut s = Sticky::default();
        assert_eq!(input("", &mut s), Ok(Some(1.0)));
        assert_eq!(input("Direction", &mut s), Ok(None));
        assert!(s.tangent);
        assert_eq!(input("2.5", &mut s), Ok(Some(2.5)));
        assert!(input("SetBasePoint", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert_eq!(
            prompt(&s),
            "Height <2.5> ( Direction=Tangent  SetBasePoint ):"
        );
    }
}
