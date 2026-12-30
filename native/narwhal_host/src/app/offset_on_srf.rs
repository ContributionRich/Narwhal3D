// SPDX-License-Identifier: GPL-3.0-or-later
//! OffsetCrvOnSrf (#1638, NEW), run by the host itself in the `shape_cmds` session
//! (Fin's flow): curves lying on a surface, then the surface, then the distance or a
//! point for the side. The offset stays on the surface; the distance is measured on the
//! surface, perpendicular to the curve in the surface tangent plane.
//!
//! The surface's exact OCCT shape answers every query (geometry_core `nearest_face_v1`,
//! trim-aware -- never a display mesh). Routes, in order:
//! * EXACT, translated: the offset direction (surface normal x curve tangent) is the
//!   same along the whole curve and the straight segment to the translated curve lies on
//!   the surface (any line on a plane; an isocurve circle of a cylinder offset along its
//!   axis): the curve translated, its exact NURBS form kept;
//! * EXACT, concentric: a circle or arc on a plane: the concentric circle or arc;
//! * APPROX (named, deviation reported): a geodesic march from each sample of the curve
//!   on the surface, the points interpolated by the exact cubic through them; the
//!   reported deviation is the largest distance of the fitted curve from the marched
//!   offset points and from the surface between the samples.
//!
//! OURS (flagged): a curve farther than 1e-5 of the surface size from it is refused;
//! a positive distance offsets toward normal x tangent, a negative one the other way;
//! a picked or typed point chooses the side at the current distance; an offset that
//! reaches the surface edge is refused by name (trimming it to the edge is not
//! implemented yet); `BothSides=Yes` makes both offsets; the result goes on the curve's
//! layer; other options are not implemented yet and say so.
use crate::document::NurbsCurve;
use crate::tess::P3;

/// OffsetCrvOnSrf's sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) distance: f64,
    pub(super) both: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: a distance of 1, BothSides=No.
        Self {
            distance: 1.0,
            both: false,
        }
    }
}

pub(super) fn prompt(s: &Sticky) -> String {
    format!(
        "Offset distance or point for the side <{}> ( BothSides={} ):",
        s.distance,
        if s.both { "Yes" } else { "No" }
    )
}

/// One typed answer at the distance prompt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Input {
    /// Offset by this signed distance.
    Distance(f64),
    /// Offset at the sticky distance toward the side of this point.
    Side(P3),
    /// An option changed; ask again.
    Again,
}

pub(super) fn input(word: &str, s: &mut Sticky) -> Result<Input, String> {
    let word = word.trim();
    if word.is_empty() {
        return Ok(Input::Distance(s.distance));
    }
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    if key.eq_ignore_ascii_case("BothSides") {
        s.both = match value.map(str::to_ascii_lowercase).as_deref() {
            None => !s.both,
            Some("yes") => true,
            Some("no") => false,
            Some(v) => return Err(format!("OffsetCrvOnSrf: BothSides={v}: use Yes or No")),
        };
        return Ok(Input::Again);
    }
    if let Ok(d) = word.parse::<f64>() {
        if !d.is_finite() || d == 0.0 {
            return Err("OffsetCrvOnSrf: the offset distance must be a non-zero number".into());
        }
        s.distance = d;
        return Ok(Input::Distance(d));
    }
    if let Some(p) = super::round_hole::typed_point(word) {
        return Ok(Input::Side(p));
    }
    Err(format!("OffsetCrvOnSrf: {word}: not implemented yet"))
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
    let l = len(a);
    if l > 0.0 {
        mul(a, 1.0 / l)
    } else {
        a
    }
}

/// OURS: samples along the curve (and the geodesic march's steps per offset).
const SAMPLES: usize = 32;
const STEPS: usize = 16;

/// The surface query: the (foot, unit normal) of the surface nearest a point.
pub(super) type Frame<'a> = dyn FnMut(P3) -> Result<(P3, P3), String> + 'a;

/// How an offset was made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Route {
    Translated,
    Concentric,
    /// The named approximation and its measured deviation.
    Approx(f64),
}

/// A sample of the curve on the surface: point, unit tangent, unit normal, unit offset
/// direction (normal x tangent).
#[derive(Clone, Copy, Debug)]
pub(super) struct Sample {
    pub p: P3,
    pub t: P3,
    pub n: P3,
    pub w: P3,
}

fn curve_eval(c: &NurbsCurve) -> Result<narwhal_pure_core::nearest::Nurbs<'_>, String> {
    narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
        .ok_or_else(|| "the curve cannot be evaluated".into())
}

/// Where `q` meets the surface: Ok(foot, normal) when q lies on it within `tol`;
/// refused by name when q is past the surface edge.
fn on_surface(frame: &mut Frame, q: P3, tol: f64) -> Result<Option<(P3, P3)>, String> {
    let (foot, n) = frame(q)?;
    let r = sub(q, foot);
    let tangential = sub(r, mul(n, dot(r, n)));
    if len(tangential) > tol {
        return Err(
            "the offset reaches the surface edge -- trimming it to the edge is not \
                    implemented yet; nothing was made"
                .into(),
        );
    }
    Ok((len(r) <= tol).then_some((foot, n)))
}

/// The curve's samples on the surface (`count` + 1 of them, at `half` offset of a step
/// when `half`), refused when the curve does not lie on the surface.
fn samples_at(
    c: &NurbsCurve,
    frame: &mut Frame,
    tol: f64,
    half: bool,
) -> Result<Vec<Sample>, String> {
    let e = curve_eval(c)?;
    let (t0, t1) = e.domain();
    let k = if half { SAMPLES } else { SAMPLES + 1 };
    let mut out = Vec::with_capacity(k);
    for i in 0..k {
        let f = (i as f64 + if half { 0.5 } else { 0.0 }) / SAMPLES as f64;
        let [p, d] = e.point_and_tangent(t0 + (t1 - t0) * f);
        let (foot, n) = frame(p)?;
        if len(sub(p, foot)) > tol {
            return Err("the curve does not lie on the surface; nothing was made".into());
        }
        let t = unit(sub(d, mul(n, dot(d, n))));
        let w = unit(cross(n, t));
        if len(t) <= 0.5 || len(w) <= 0.5 {
            return Err("the surface direction is undefined along the curve".into());
        }
        out.push(Sample { p, t, n, w });
    }
    Ok(out)
}

/// The geodesic march from sample `s` by signed `d` on the surface.
fn march(s: &Sample, d: f64, frame: &mut Frame, tol: f64) -> Result<P3, String> {
    let step = d / STEPS as f64;
    let (mut x, mut n) = (s.p, s.n);
    for _ in 0..STEPS {
        let t = unit(sub(s.t, mul(n, dot(s.t, n))));
        let w = unit(cross(n, t));
        let target = add(x, mul(w, step));
        let (foot, n2) = frame(target)?;
        let r = sub(target, foot);
        if len(sub(r, mul(n2, dot(r, n2)))) > tol {
            return Err(
                "the offset reaches the surface edge -- trimming it to the edge is \
                        not implemented yet; nothing was made"
                    .into(),
            );
        }
        x = foot;
        n = n2;
    }
    Ok(x)
}

/// The curve with every control point moved by `f(point)` (weights kept).
fn mapped(c: &NurbsCurve, f: impl Fn(P3) -> P3) -> NurbsCurve {
    let mut out = c.clone();
    for h in out.cvs.chunks_exact_mut(4) {
        let w = h[3];
        let q = f([h[0] / w, h[1] / w, h[2] / w]);
        h[0] = q[0] * w;
        h[1] = q[1] * w;
        h[2] = q[2] * w;
    }
    out
}

/// The offset of `c` on the surface by signed `d` (see the module doc).
/// `size`: the surface's extent, for the on-surface tolerance.
pub(super) fn offset_on_surface(
    c: &NurbsCurve,
    d: f64,
    size: f64,
    frame: &mut Frame,
) -> Result<(NurbsCurve, Route), String> {
    if !d.is_finite() || d == 0.0 {
        return Err("the offset distance must be a non-zero number".into());
    }
    let tol = 1e-5 * size.max(1.0);
    let at = samples_at(c, frame, tol, false)?;
    let mid = samples_at(c, frame, tol, true)?;
    let all: Vec<&Sample> = at.iter().chain(mid.iter()).collect();

    // EXACT, translated.
    let v = mul(at[0].w, d);
    if all
        .iter()
        .all(|s| len(sub(mul(s.w, d), v)) <= 1e-9 * d.abs().max(1.0))
    {
        let mut ok = true;
        'check: for s in &all {
            for f in [0.25, 0.5, 0.75, 1.0] {
                if on_surface(frame, add(s.p, mul(v, f)), tol)?.is_none() {
                    ok = false;
                    break 'check;
                }
            }
        }
        if ok {
            return Ok((mapped(c, |p| add(p, v)), Route::Translated));
        }
    }

    // EXACT, concentric: a circle or arc on a plane.
    let n0 = at[0].n;
    if all.iter().all(|s| len(sub(s.n, n0)) <= 1e-9) {
        let prof = super::curve_profile(c);
        let ctype = prof.get("ctype").and_then(|v| v.as_str());
        let xyz = |k: &str| -> Option<P3> {
            let a = prof.get(k)?.as_array()?;
            Some([
                a.first()?.as_f64()?,
                a.get(1)?.as_f64()?,
                a.get(2)?.as_f64()?,
            ])
        };
        if let (Some("circle" | "arc"), Some(centre), Some(axis), Some(r)) = (
            ctype,
            xyz("center"),
            xyz("normal"),
            prof.get("radius").and_then(|v| v.as_f64()),
        ) {
            if len(cross(unit(axis), n0)) <= 1e-9 {
                let s = dot(at[0].w, unit(sub(at[0].p, centre)));
                let r2 = r + s * d;
                if r2 <= tol {
                    return Err("the offset would pass through the circle's centre".into());
                }
                let k = r2 / r;
                for smp in &all {
                    let q = add(centre, mul(sub(smp.p, centre), k));
                    if on_surface(frame, q, tol)?.is_none() {
                        return Err("the plane does not hold the concentric offset".into());
                    }
                }
                return Ok((
                    mapped(c, |p| add(centre, mul(sub(p, centre), k))),
                    Route::Concentric,
                ));
            }
        }
    }

    // APPROX: the geodesic march, interpolated; the deviation measured.
    let closed = super::curves1::is_closed(c);
    let mut pts = Vec::with_capacity(at.len());
    for s in &at {
        pts.push(march(s, d, frame, tol)?);
    }
    if closed {
        pts.pop();
    }
    let fit = super::curves3::interpolated(&pts, closed)?;
    let e = curve_eval(&fit)?;
    let mut dev = 0.0f64;
    for s in &mid {
        let g = march(s, d, frame, tol)?;
        let near = narwhal_pure_core::nearest::search(&e, g, closed);
        dev = dev.max(near.distance);
        let (foot, _) = frame(near.point)?;
        dev = dev.max(len(sub(near.point, foot)));
    }
    Ok((fit, Route::Approx(dev)))
}

/// The signed distance that offsets toward `side` at `distance` (the side of the curve
/// sample nearest the point).
pub(super) fn side_distance(
    c: &NurbsCurve,
    distance: f64,
    side: P3,
    size: f64,
    frame: &mut Frame,
) -> Result<f64, String> {
    let tol = 1e-5 * size.max(1.0);
    let at = samples_at(c, frame, tol, false)?;
    let s = at
        .iter()
        .min_by(|a, b| len(sub(a.p, side)).total_cmp(&len(sub(b.p, side))))
        .ok_or("the curve has no samples")?;
    let k = dot(sub(side, s.p), s.w);
    if k.abs() <= tol {
        return Err("the side point is on the curve; pick a point to one side".into());
    }
    Ok(distance.abs() * k.signum())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plane z = 0 over [-10, 10]^2 (edge-aware like the trimmed OCCT query).
    fn plane(q: P3) -> Result<(P3, P3), String> {
        Ok((
            [q[0].clamp(-10.0, 10.0), q[1].clamp(-10.0, 10.0), 0.0],
            [0.0, 0.0, 1.0],
        ))
    }

    /// The cylinder x^2 + y^2 = 25, 0 <= z <= 10, outward normal.
    fn cylinder(q: P3) -> Result<(P3, P3), String> {
        let r = (q[0] * q[0] + q[1] * q[1]).sqrt();
        let n = [q[0] / r, q[1] / r, 0.0];
        Ok(([5.0 * n[0], 5.0 * n[1], q[2].clamp(0.0, 10.0)], n))
    }

    fn line() -> NurbsCurve {
        crate::geom::polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]])
    }

    fn cart(c: &NurbsCurve) -> Vec<P3> {
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    }

    /// A line on a plane offset 2 -> the parallel line at distance 2 in the plane, exact
    /// (normal z x tangent x = +y); -2 the other side.
    #[test]
    fn a_line_on_a_plane_offsets_to_the_exact_parallel_line() {
        let (o, route) = offset_on_surface(&line(), 2.0, 20.0, &mut plane).unwrap();
        assert_eq!(route, Route::Translated);
        assert_eq!(cart(&o), [[0.0, 2.0, 0.0], [4.0, 2.0, 0.0]]);
        assert_eq!(o.knots, line().knots);
        let (o, _) = offset_on_surface(&line(), -2.0, 20.0, &mut plane).unwrap();
        assert_eq!(cart(&o), [[0.0, -2.0, 0.0], [4.0, -2.0, 0.0]]);
    }

    /// The circle isocurve r = 5 at z = 2 of a cylinder offset 3 along the axis -> the
    /// isocurve at z = 5 (or -1 refused: past the edge at z = 0 ... z = -1), exact.
    #[test]
    fn a_cylinder_isocurve_offsets_to_the_exact_isocurve() {
        let c = crate::geom::circle([0.0, 0.0, 2.0], 5.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        // Seen from outside (normal radial), normal x tangent of a CCW circle is +z.
        let (o, route) = offset_on_surface(&c, 3.0, 20.0, &mut cylinder).unwrap();
        assert_eq!(route, Route::Translated);
        assert_eq!(o.knots, c.knots);
        for (a, b) in cart(&o).iter().zip(cart(&c)) {
            assert_eq!(a[2], b[2] + 3.0);
            assert_eq!((a[0], a[1]), (b[0], b[1]));
        }
        let e = offset_on_surface(&c, -3.0, 20.0, &mut cylinder).unwrap_err();
        assert!(e.contains("reaches the surface edge"), "{e}");
    }

    /// A circle on a plane: the exact concentric circle.
    #[test]
    fn a_circle_on_a_plane_offsets_concentrically() {
        let c = crate::geom::circle([0.0, 0.0, 0.0], 3.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let (o, route) = offset_on_surface(&c, 1.0, 20.0, &mut plane).unwrap();
        assert_eq!(route, Route::Concentric);
        // Every point of the result at radius 2 or 4 (inward / outward by the side).
        let e = curve_eval(&o).unwrap();
        let (t0, t1) = e.domain();
        let r = len(e.point(t0 + 0.3 * (t1 - t0)));
        assert!((r - 2.0).abs() < 1e-9 || (r - 4.0).abs() < 1e-9, "{r}");
    }

    /// A line along the axis of a cylinder (a V ruling) offset around it: the normals
    /// turn, no exact route applies, so the named approximation reports its deviation and
    /// lands at the geodesic distance (arc length 2 on radius 5).
    #[test]
    fn a_ruling_around_a_cylinder_is_the_named_approximation() {
        let c = crate::geom::polyline(&[[5.0, 0.0, 1.0], [5.0, 0.0, 9.0]]);
        let (o, route) = offset_on_surface(&c, 2.0, 20.0, &mut cylinder).unwrap();
        let Route::Approx(dev) = route else {
            panic!("{route:?}")
        };
        assert!(dev < 1e-6, "{dev}");
        let e = curve_eval(&o).unwrap();
        let (t0, t1) = e.domain();
        let p = e.point(0.5 * (t0 + t1));
        let angle = p[1].atan2(p[0]).abs();
        assert!((angle * 5.0 - 2.0).abs() < 1e-3, "{p:?}");
    }

    #[test]
    fn options_and_the_side() {
        let mut s = Sticky::default();
        assert_eq!(input("", &mut s), Ok(Input::Distance(1.0)));
        assert_eq!(input("BothSides", &mut s), Ok(Input::Again));
        assert!(s.both);
        assert_eq!(input("2.5", &mut s), Ok(Input::Distance(2.5)));
        assert_eq!(input("1,-3,0", &mut s), Ok(Input::Side([1.0, -3.0, 0.0])));
        assert!(input("Corner", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert_eq!(
            prompt(&s),
            "Offset distance or point for the side <2.5> ( BothSides=Yes ):"
        );
        let d = side_distance(&line(), 2.5, [1.0, -3.0, 0.0], 20.0, &mut plane).unwrap();
        assert_eq!(d, -2.5);
    }
}
