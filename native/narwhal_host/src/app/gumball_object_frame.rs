// SPDX-License-Identifier: GPL-3.0-or-later
//! "Align to Object": the selected object's own frame, ported from today's app
//! (`narwhal3d/native_gumball_frame.object_frame_for_geometry`); the frame maths is
//! the same Rust (`pure_core::gumball_frame`). Returns the widget axes or the refusal
//! reason the menu names (`gumball_policy::alignment_not_implemented_message`).
//!
//! Order, as in today's app:
//! 1. solid primitives with a recorded recipe `xform` (box / cylinder / sphere / cone /
//!    truncated_cone / tube / torus), origin at the primitive's canonical centre;
//! 2. a single planar face (or planar surface): mid-domain point, face normal, the
//!    surface's u direction as the reference;
//! 3. curves: an arc / circle by its centre and plane (X toward the start, like
//!    rhino3dm `TryGetCircle().Plane`); otherwise the sampled-points frame.
//!
//! Meshes, points, annotations, instances, multi-face breps and OCCT masters refuse.
use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
use narwhal_pure_core::gumball_frame as gf;
use narwhal_pure_core::nearest::Nurbs;

type P3 = [f64; 3];

/// Python `_CURVE_SAMPLES`.
const CURVE_SAMPLES: usize = 64;

const PRIMITIVES: [&str; 7] = [
    "box",
    "cylinder",
    "sphere",
    "cone",
    "truncated_cone",
    "tube",
    "torus",
];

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
fn norm(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn axes(f: gf::ObjectFrame) -> (P3, [P3; 3]) {
    (f.origin, [f.xaxis, f.yaxis, f.zaxis])
}

/// `(origin, [x, y, z])` of the object frame, or the reason there is none.
pub(crate) fn object_frame(g: &Geometry) -> Result<(P3, [P3; 3]), String> {
    match g {
        Geometry::Solid(crate::exact::Source::Recipe(json)) => recipe_frame(json),
        Geometry::Solid(crate::exact::Source::Master(_)) => Err("Brep (boolean)".into()),
        Geometry::Brep { faces, .. } if faces.len() == 1 => {
            face_frame(&faces[0]).ok_or_else(|| "Brep (non-planar surface)".into())
        }
        Geometry::Brep { .. } => Err("Brep".into()),
        Geometry::Curve(c) => curve_frame(c),
        Geometry::Mesh { .. } => Err("Mesh".into()),
        Geometry::Point(_) => Err("Point".into()),
        Geometry::Instance(_) => Err("InstanceReferenceGeometry".into()),
        Geometry::Annotation { .. } => Err("Annotation".into()),
    }
}

fn recipe_frame(json: &str) -> Result<(P3, [P3; 3]), String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "Brep (recipe)")?;
    let kind = v.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    if !PRIMITIVES.contains(&kind) {
        return Err(format!("Brep ({kind})"));
    }
    let num = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let local = match kind {
        "box" => [0.5 * num("dx"), 0.5 * num("dy"), 0.5 * num("dz")],
        "cylinder" | "cone" | "truncated_cone" | "tube" => [0.0, 0.0, 0.5 * num("height")],
        _ => [0.0; 3],
    };
    let xf: Option<[f64; 16]> = v
        .get("xform")
        .and_then(|x| x.as_array())
        .filter(|a| a.len() == 16)
        .and_then(|a| {
            let mut m = [0.0; 16];
            for (i, e) in a.iter().enumerate() {
                m[i] = e.as_f64()?;
            }
            Some(m)
        });
    xf.and_then(|m| gf::frame_from_xform(&m, local))
        .map(axes)
        .ok_or_else(|| format!("{kind} (invalid transform)"))
}

/// openNURBS B-spline basis: `knots` without the superfluous end knots.
fn basis(order: usize, knots: &[f64], count: usize, t: f64) -> Vec<f64> {
    let mut k = Vec::with_capacity(knots.len() + 2);
    k.push(knots[0]);
    k.extend_from_slice(knots);
    k.push(knots[knots.len() - 1]);
    let (lo, hi) = (knots[order - 2], knots[count - 1]);
    let t = t.clamp(lo, hi);
    // Degree-0 spans, the last non-empty span closed at the domain end.
    let mut n: Vec<f64> = (0..k.len() - 1)
        .map(|i| {
            let inside = k[i] <= t && t < k[i + 1];
            let end = t == hi && k[i] < k[i + 1] && k[i + 1] == hi;
            if inside || end {
                1.0
            } else {
                0.0
            }
        })
        .collect();
    if t == hi {
        // Only the LAST span ending at hi counts.
        if let Some(last) = n.iter().rposition(|&x| x == 1.0) {
            for (i, x) in n.iter_mut().enumerate() {
                if i != last {
                    *x = 0.0;
                }
            }
        }
    }
    for p in 1..order {
        for i in 0..k.len() - 1 - p {
            let a = if k[i + p] > k[i] {
                (t - k[i]) / (k[i + p] - k[i]) * n[i]
            } else {
                0.0
            };
            let b = if k[i + p + 1] > k[i + 1] {
                (k[i + p + 1] - t) / (k[i + p + 1] - k[i + 1]) * n[i + 1]
            } else {
                0.0
            };
            n[i] = a + b;
        }
    }
    n.truncate(count);
    n
}

fn surface_point(s: &NurbsSurface, u: f64, v: f64) -> P3 {
    let bu = basis(s.order[0], &s.knots[0], s.count[0], u);
    let bv = basis(s.order[1], &s.knots[1], s.count[1], v);
    let mut h = [0.0; 4];
    for (i, a) in bu.iter().enumerate() {
        for (j, b) in bv.iter().enumerate() {
            let c = &s.cvs[(i * s.count[1] + j) * 4..][..4];
            let w = if s.rational { c[3] } else { 1.0 };
            for k in 0..3 {
                h[k] += a * b * c[k];
            }
            h[3] += a * b * w;
        }
    }
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

fn domain(s: &NurbsSurface, d: usize) -> (f64, f64) {
    (s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1])
}

/// Python `_planar_surface_frame`.
fn face_frame(f: &Face) -> Option<(P3, [P3; 3])> {
    if !f.planar {
        return None;
    }
    let s = &f.surface;
    let ((u0, u1), (v0, v1)) = (domain(s, 0), domain(s, 1));
    let (um, vm) = (0.5 * (u0 + u1), 0.5 * (v0 + v1));
    let origin = surface_point(s, um, vm);
    let du = sub(surface_point(s, u1, vm), surface_point(s, u0, vm));
    let dv = sub(surface_point(s, um, v1), surface_point(s, um, v0));
    let normal = cross(du, dv);
    gf::frame_from_normal(origin, normal, Some(du)).map(axes)
}

/// Python `_curve_frame`.
fn curve_frame(c: &NurbsCurve) -> Result<(P3, [P3; 3]), String> {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or("Curve")?;
    let (t0, t1) = n.domain();
    let pts: Vec<P3> = (0..CURVE_SAMPLES)
        .map(|i| {
            let t = if i == CURVE_SAMPLES - 1 {
                t1
            } else {
                t0 + (t1 - t0) * i as f64 / (CURVE_SAMPLES - 1) as f64
            };
            n.point(t)
        })
        .collect();
    // TryGetCircle / TryGetArc: the plane at the centre, X toward the start point.
    if let (_, Some(centre)) = super::curves1::curvature_radius(c, t0) {
        let x = sub(pts[0], centre);
        let nrm = cross(x, sub(pts[CURVE_SAMPLES / 3], centre));
        if let Some(f) = gf::frame_from_plane(centre, x, cross(nrm, x)) {
            return Ok(axes(f));
        }
    }
    let cvs: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let chord = sub(cvs[cvs.len() - 1], cvs[0]);
    let span = cvs
        .iter()
        .map(|p| norm(sub(*p, cvs[0])))
        .fold(0.0, f64::max);
    let linear = norm(chord) > 0.0
        && cvs
            .iter()
            .all(|p| norm(cross(sub(*p, cvs[0]), chord)) / norm(chord) <= 1e-12 * span.max(1.0));
    let d = n.derivatives(t0);
    let (pts, tangent, normal, tol) = if linear {
        (vec![pts[0], pts[CURVE_SAMPLES - 1]], Some(d[1]), None, 0.0)
    } else {
        let ext = (0..3)
            .map(|k| {
                let (lo, hi) = pts
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(l, h), p| (l.min(p[k]), h.max(p[k])));
                hi - lo
            })
            .fold(0.0, f64::max);
        (pts, Some(d[1]), Some(d[2]), (1e-6f64).max(1e-6 * ext))
    };
    gf::frame_from_curve_points(&pts, tangent, normal, tol)
        .map(axes)
        .ok_or_else(|| "Curve".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    #[test]
    fn a_line_is_framed_by_its_start_tangent() {
        let c = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![1.0, 1.0, 0.0, 1.0, 1.0, 5.0, 0.0, 1.0],
            rational: false,
        };
        let (o, ax) = object_frame(&Geometry::Curve(c)).unwrap();
        assert!(close(o, [1.0, 1.0, 0.0]));
        assert!(close(ax[0], [0.0, 1.0, 0.0]), "{ax:?}");
    }

    #[test]
    fn a_rotated_box_recipe_gives_its_own_axes_and_centre() {
        // 90 degrees about Z, moved to (10, 0, 0).
        let json = r#"{"kind":"box","dx":2,"dy":4,"dz":6,
            "xform":[0,-1,0,10, 1,0,0,0, 0,0,1,0, 0,0,0,1]}"#;
        let g = Geometry::Solid(crate::exact::Source::Recipe(json.into()));
        let (o, ax) = object_frame(&g).unwrap();
        assert!(close(o, [8.0, 1.0, 3.0]), "{o:?}");
        assert!(close(ax[0], [0.0, 1.0, 0.0]) && close(ax[2], [0.0, 0.0, 1.0]));
    }

    #[test]
    fn meshes_and_points_refuse_by_name() {
        assert_eq!(
            object_frame(&Geometry::Point([0.0; 3])).unwrap_err(),
            "Point"
        );
        let m = Geometry::Mesh {
            vertices: vec![],
            triangles: vec![],
        };
        assert_eq!(object_frame(&m).unwrap_err(), "Mesh");
    }
}
