// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands that place objects on exact surfaces: `OrientOnSrf` (OURS: a rigid placement
//! framed by the exact surface point, outward normal and U direction at a picked point)
//! and `Pull` (OURS: points copied to their exact closest points on a surface or
//! polysurface; pulling curves is refused as not implemented yet, never approximated)
//! and `ClosestPt` (OURS: one point at the exact closest location on the selection)
//! and `OffsetNormal` (OURS: a curve offset exactly along a plane, cylinder or sphere normal).
//!
//! The surface frame comes from the trim-aware exact closest-point query on the target's
//! OCCT shape (geometry_core `nearest_face_v1`, `exact::nearest_face_frame`), never from a
//! display mesh. The placement is one rigid matrix applied through the host's exact
//! transform path (`Effect::Transform`): exact solids keep their recipes and masters, and
//! the whole command is ONE Undo step.
use super::boolean_bg::Built;
use super::App;
use crate::commands::Effect;
use crate::document::{Document, Geometry};
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};

type P3 = [f64; 3];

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
fn scale(a: P3, k: f64) -> P3 {
    a.map(|v| v * k)
}
/// `a` without its component along the unit `z`, made unit; `None` when nothing is left.
fn unit_across(a: P3, z: P3) -> Option<P3> {
    let v = sub(a, scale(z, dot(a, z)));
    let l = dot(v, v).sqrt();
    (l > 1e-12 * dot(a, a).sqrt().max(1.0)).then(|| scale(v, 1.0 / l))
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l.is_finite() && l > 1e-12).then(|| scale(a, 1.0 / l))
}

/// The exact BinTools bytes of the surface or polysurface `name`.
fn target_bytes(doc: &Document, cmd: &str, name: &str) -> Result<Vec<u8>, String> {
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Solid(s) => crate::exact::brep_bytes(s),
            _ => Err(format!(
                "{cmd}: {name} is not a surface or polysurface -- placing on it is not \
                 implemented yet; nothing changed"
            )),
        },
        None => Err(format!("{cmd}: {name} is no longer in the document")),
    }
}

/// The row-major matrix taking the frame (`o_s`; `x_s`, `y_s`, `z_s`) onto
/// (`o_t`; `x_t`, `y_t`, `z_t`), scaling by `k[i]` along source axis `i`; both frames
/// orthonormal (`k` all 1: a rigid map).
fn frame_map(o_s: P3, s: [P3; 3], k: P3, o_t: P3, t: [P3; 3]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            m[r * 4 + c] = (0..3).map(|i| t[i][r] * k[i] * s[i][c]).sum();
        }
    }
    for r in 0..3 {
        m[r * 4 + 3] = o_t[r] - (0..3).map(|c| m[r * 4 + c] * o_s[c]).sum::<f64>();
    }
    m[15] = 1.0;
    m
}

/// OrientOnSrf's placements, one per target. The source frame: the base point, X toward
/// the reference point (across the CPlane normal), Z the CPlane normal (OURS). The target
/// frame: the exact closest point on the surface to the pick, Z its outward normal
/// (reversed by Flip), X the surface U direction there turned by the target's angle about
/// that normal. The target's `[x, y, z]` scale acts along the source frame's axes about
/// the base point. A degenerate frame is refused by name.
pub(super) fn orient_on_srf_matrices(
    doc: &Document,
    r: &SurfaceRequest,
) -> Result<Vec<[f64; 16]>, String> {
    const CMD: &str = "OrientOnSrf";
    let refused = || format!("{CMD}: pick the reference points and the target point");
    let (Some(&[base, reference]), Some(targets)) = (
        r.picks.get(..2).and_then(|p| <&[P3; 2]>::try_from(p).ok()),
        r.picks.get(2..),
    ) else {
        return Err(refused());
    };
    if targets.is_empty() || targets.len() % sc::ORIENT_ROWS != 0 {
        return Err(refused());
    }
    let surface = r
        .sections
        .first()
        .ok_or_else(|| format!("{CMD}: select one surface to orient on"))?;
    let z_s = unit(r.cplane_z).ok_or_else(|| format!("{CMD}: the CPlane has no normal"))?;
    let x_s = unit_across(sub(reference, base), z_s).ok_or_else(|| {
        format!(
            "{CMD}: the reference point gives no direction across the CPlane -- nothing changed"
        )
    })?;
    let bytes = target_bytes(doc, CMD, surface)?;
    let mut out = Vec::new();
    for t in targets.chunks_exact(sc::ORIENT_ROWS) {
        let (pick, k, angle) = (t[0], t[1], t[2][0].to_radians());
        let [foot, du, _, normal] = crate::exact::nearest_face_frame(&bytes, pick)?
            .ok_or_else(|| format!("{CMD}: the surface has no face near that point"))?;
        let mut z_t = unit(normal).ok_or_else(|| {
            format!("{CMD}: the surface normal at that point is degenerate -- nothing changed")
        })?;
        if r.flag(sc::SURFACE_FLIP) {
            z_t = scale(z_t, -1.0);
        }
        let u_t = unit_across(du, z_t).ok_or_else(|| {
            format!("{CMD}: the surface has no direction at that point -- nothing changed")
        })?;
        let v_t = cross(z_t, u_t);
        let (sin, cos) = angle.sin_cos();
        let x_t = [0, 1, 2].map(|i| cos * u_t[i] + sin * v_t[i]);
        out.push(frame_map(
            base,
            [x_s, cross(z_s, x_s), z_s],
            k,
            foot,
            [x_t, cross(z_t, x_t), z_t],
        ));
    }
    Ok(out)
}

/// OffsetNormal's exact map. Every point of the curve moves `distance` along the base
/// surface's outward normal (reversed by Flip). Only where that is one exact affine map of
/// the curve: a plane (a translation), a cylinder (a scale across its axis), a sphere (a
/// uniform scale about its centre). The curve must lie on ONE such face; anything else is
/// refused by name as not implemented yet -- no approximate fit is made.
pub(super) fn offset_normal_matrix(
    doc: &Document,
    r: &SurfaceRequest,
) -> Result<[f64; 16], String> {
    const CMD: &str = "OffsetNormal";
    let [name] = &r.names[..] else {
        return Err(format!("{CMD}: select one curve on the surface"));
    };
    let surface = r
        .sections
        .first()
        .ok_or_else(|| format!("{CMD}: select one base surface"))?;
    let find = |n: &str| {
        doc.objects
            .iter()
            .find(|o| o.id_string() == n)
            .ok_or_else(|| format!("{CMD}: {n} is no longer in the document"))
    };
    let Geometry::Curve(c) = &find(name)?.geometry else {
        return Err(format!("{CMD}: {name} is not a curve -- nothing changed"));
    };
    let Geometry::Solid(source) = &find(surface)?.geometry else {
        return Err(format!(
            "{CMD}: {surface} is not a surface -- offsetting on it is not implemented yet; \
             nothing changed"
        ));
    };
    let bytes = crate::exact::brep_bytes(source)?;
    let samples = crate::tess::sample_curve(c, 0.0);
    let size = samples
        .iter()
        .map(|p| dot(*p, *p).sqrt())
        .fold(1.0f64, f64::max);
    // OURS: the on-surface tolerance, relative to the curve's extent.
    let tol = 1e-7 * size;
    let off_surface = || {
        format!(
            "{CMD}: {name} does not lie on one face of {surface} -- pulling it to the \
             surface first is not implemented yet; nothing changed"
        )
    };
    let not_exact = |kind: u32| {
        format!(
            "{CMD}: offsetting on a {} face is not implemented yet (no exact result) -- \
             nothing changed",
            crate::exact::FACE_TYPES
                .get(kind as usize)
                .copied()
                .unwrap_or("OTHERSURFACE")
                .to_ascii_lowercase()
        )
    };
    let mut d = r.distance;
    if r.flag(sc::SURFACE_FLIP) {
        d = -d;
    }
    let first = crate::exact::nearest_face_radius(source, samples[0])?.ok_or_else(off_surface)?;
    let [_, _, _, normal] =
        crate::exact::nearest_face_frame(&bytes, samples[0])?.ok_or_else(off_surface)?;
    let n0 = unit(normal).ok_or_else(off_surface)?;
    for p in &samples {
        let f = crate::exact::nearest_face_radius(source, *p)?.ok_or_else(off_surface)?;
        if f.distance > tol || f.kind != first.kind {
            return Err(off_surface());
        }
        let same = match (f.kind, f.center, f.axis, first.center, first.axis) {
            // PLANE: one normal everywhere.
            (0, ..) => {
                let [_, _, _, n] =
                    crate::exact::nearest_face_frame(&bytes, *p)?.ok_or_else(off_surface)?;
                unit(n).is_some_and(|n| dot(sub(n, n0), sub(n, n0)) <= 1e-18)
            }
            // CYLINDER: one radius, one axis line.
            (1, Some(cc), Some(a), Some(c0), Some(a0)) => {
                let x = cross(a, a0);
                let off = cross(sub(cc, c0), a0);
                f.radius == first.radius && dot(x, x) <= 1e-18 && dot(off, off).sqrt() <= tol
            }
            // SPHERE: one centre, one radius.
            (3, Some(cc), _, Some(c0), _) => {
                f.radius == first.radius && dot(sub(cc, c0), sub(cc, c0)).sqrt() <= tol
            }
            (k, ..) => return Err(not_exact(k)),
        };
        if !same {
            return Err(off_surface());
        }
    }
    let mut m = [0.0; 16];
    m[15] = 1.0;
    match (first.kind, first.center, first.axis, first.radius) {
        (0, ..) => {
            for i in 0..3 {
                m[i * 4 + i] = 1.0;
                m[i * 4 + 3] = d * n0[i];
            }
        }
        (kind @ (1 | 3), Some(c0), axis, Some(radius)) if radius > 0.0 => {
            // The radial direction at the first sample, and whether the outward normal
            // points away from the axis / centre.
            let a = if kind == 1 {
                unit(axis.ok_or_else(|| not_exact(kind))?).ok_or_else(|| not_exact(kind))?
            } else {
                [0.0; 3]
            };
            let rad = sub(sub(samples[0], c0), scale(a, dot(sub(samples[0], c0), a)));
            let s = if dot(rad, n0) >= 0.0 { 1.0 } else { -1.0 };
            let k = (radius + s * d) / radius;
            if k <= tol {
                return Err(format!(
                    "{CMD}: the offset passes through the surface's {} -- nothing changed",
                    if kind == 1 { "axis" } else { "centre" }
                ));
            }
            // p' = c + a(a.(p-c)) + k (I - a a^T)(p-c)
            for i in 0..3 {
                for j in 0..3 {
                    let id = if i == j { 1.0 } else { 0.0 };
                    m[i * 4 + j] = k * (id - a[i] * a[j]) + a[i] * a[j];
                }
            }
            for i in 0..3 {
                m[i * 4 + 3] = c0[i] - (0..3).map(|j| m[i * 4 + j] * c0[j]).sum::<f64>();
            }
        }
        (k, ..) => return Err(not_exact(k)),
    }
    Ok(m)
}

/// Pull: each selected point's exact closest point on the target (trim-aware, every
/// face of a polysurface), as a new point; DeleteInput=Yes consumes the inputs. Anything
/// else selected -- a curve included -- refuses the whole command and nothing changes.
pub(super) fn pull_built(doc: &Document, r: &SurfaceRequest) -> Result<Built, String> {
    const CMD: &str = "Pull";
    let target = r
        .sections
        .first()
        .ok_or_else(|| format!("{CMD}: select one surface or polysurface to pull to"))?;
    let mut points = Vec::new();
    let mut color = None;
    for name in &r.names {
        let o = doc
            .objects
            .iter()
            .find(|o| o.id_string() == *name)
            .ok_or_else(|| format!("{CMD}: {name} is no longer in the document"))?;
        match o.geometry {
            Geometry::Point(p) => {
                color.get_or_insert(o.color);
                points.push(p);
            }
            Geometry::Curve(_) => {
                return Err(format!(
                    "{CMD}: pulling curves is not implemented yet ({name}) -- nothing changed"
                ))
            }
            _ => {
                return Err(format!(
                    "{CMD}: {name} is not a point or a curve -- nothing changed"
                ))
            }
        }
    }
    if r.names.contains(target) {
        return Err(format!(
            "{CMD}: the target cannot also be pulled -- nothing changed"
        ));
    }
    let bytes = target_bytes(doc, CMD, target)?;
    let made = points
        .into_iter()
        .map(|p| {
            crate::exact::nearest_face_frame(&bytes, p)?
                .map(|[foot, ..]| Geometry::Point(foot))
                .ok_or_else(|| format!("{CMD}: the target has no face near a point"))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Built {
        made,
        remove: if r.flag(sc::SURFACE_DELETE_INPUT) {
            r.names.clone()
        } else {
            Vec::new()
        },
        color: color.unwrap_or(crate::edit::DEFAULT_COLOR),
        extra: None,
        suffix: None,
    })
}

/// The exact closest point on one curve to `p` (`nearest::search` on its NURBS form).
fn curve_closest(c: &crate::document::NurbsCurve, p: P3) -> Option<P3> {
    let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let s = crate::tess::sample_curve(c, 0.0);
    let closed = s.len() > 2 && dot(sub(s[0], s[s.len() - 1]), sub(s[0], s[s.len() - 1])) <= 1e-24;
    Some(narwhal_pure_core::nearest::search(&n, p, closed).point)
}

/// ClosestPt (OURS): ONE point at the exact closest location to the picked point over
/// every target -- points as they are, curves by their exact NURBS closest point,
/// surfaces and polysurfaces by the trim-aware exact face query. Equal distances keep the
/// first target in selection order. CreateLine adds the exact line from the picked point.
/// Meshes and other kinds are refused by name; nothing is approximated.
pub(super) fn closest_pt_built(doc: &Document, r: &SurfaceRequest) -> Result<Built, String> {
    const CMD: &str = "ClosestPt";
    let base = r
        .point
        .ok_or_else(|| format!("{CMD}: pick the point to find the closest point to"))?;
    if r.names.is_empty() {
        return Err(format!("{CMD}: select objects for closest point"));
    }
    let mut best: Option<(f64, P3)> = None;
    for name in &r.names {
        let o = doc
            .objects
            .iter()
            .find(|o| o.id_string() == *name)
            .ok_or_else(|| format!("{CMD}: {name} is no longer in the document"))?;
        let q = match &o.geometry {
            Geometry::Point(p) => *p,
            Geometry::Curve(c) => curve_closest(c, base)
                .ok_or_else(|| format!("{CMD}: {name} cannot be evaluated -- nothing changed"))?,
            Geometry::Solid(_) => {
                let bytes = target_bytes(doc, CMD, name)?;
                crate::exact::nearest_face_frame(&bytes, base)?
                    .map(|[foot, ..]| foot)
                    .ok_or_else(|| format!("{CMD}: {name} has no face near the point"))?
            }
            _ => {
                return Err(format!(
                    "{CMD}: closest point on {name} is not implemented yet for that kind of \
                     object -- nothing changed"
                ))
            }
        };
        let d = dot(sub(q, base), sub(q, base)).sqrt();
        if best.as_ref().is_none_or(|(b, ..)| d < *b) {
            best = Some((d, q));
        }
    }
    let (d, q) = best.expect("at least one target");
    let mut made = vec![Geometry::Point(q)];
    if r.flag(sc::SURFACE_CREATE_LINE) && d > 0.0 {
        made.push(Geometry::Curve(crate::edit::line_curve(base, q)));
    }
    Ok(Built {
        made,
        remove: Vec::new(),
        color: crate::edit::DEFAULT_COLOR,
        extra: None,
        suffix: Some(format!(
            "Distance = {}",
            narwhal_pure_core::coords_message::py_format_g(d)
        )),
    })
}

impl App {
    /// OffsetNormal: the offset curve as one exact copy-transform of the input.
    pub(super) fn offset_normal_effect(
        &mut self,
        r: SurfaceRequest,
    ) -> Result<(String, bool), String> {
        let m = offset_normal_matrix(&self.scene.doc, &r)?;
        self.perform(Effect::Transform {
            names: r.names.clone(),
            m,
            copy: true,
        })
    }
    /// OrientOnSrf: the placement as one exact transform (copies with Copy=Yes).
    pub(super) fn orient_on_srf_effect(
        &mut self,
        r: SurfaceRequest,
    ) -> Result<(String, bool), String> {
        let ms = orient_on_srf_matrices(&self.scene.doc, &r)?;
        let copy = r.flag(sc::SURFACE_COPY);
        if let [m] = ms[..] {
            return self.perform(Effect::Transform {
                names: r.names.clone(),
                m,
                copy,
            });
        }
        if !copy {
            return Err("OrientOnSrf: Copy=No places the objects at one target".into());
        }
        // Every target's copies in ONE Undo record.
        self.perform(Effect::CopyEach(r.names.clone(), ms))
            .map(|(n, changed)| (format!("{n} copies"), changed))
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, last, solid, typed};
    use super::super::*;
    use super::{dot, sub};
    use crate::exact::{inspect_brep, Inspection};

    fn add_point(a: &mut App, p: [f64; 3]) -> String {
        let n = a.history.add(&mut a.scene.doc, Geometry::Point(p)).unwrap();
        a.scene.rebuild();
        n
    }

    fn point_of(a: &App, name: &str) -> [f64; 3] {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap_or_else(|| panic!("{name} gone"));
        match o.geometry {
            Geometry::Point(p) => p,
            ref g => panic!("{g:?}"),
        }
    }

    fn near(p: [f64; 3], q: [f64; 3]) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() <= 1e-9)
    }

    fn inspect(a: &App, name: &str) -> Inspection {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        let Geometry::Solid(s) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    const SPHERE5: &str = r#"{"kind":"sphere","radius":5}"#;

    /// A base point and an "up" point oriented onto a sphere: the base lands on the exact
    /// sphere point under the pick and "up" lies along the radial normal there; Flip
    /// reverses it; ONE Undo restores the originals (Copy=No moves them).
    #[test]
    fn points_placed_on_a_sphere_follow_its_exact_radial_normal() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let base = add_point(&mut a, [1.0, 2.0, 0.0]);
        let up = add_point(&mut a, [1.0, 2.0, 3.0]);
        let side = add_point(&mut a, [3.0, 2.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        typed(
            &mut a,
            &format!(
                "OrientOnSrf\n{base}\n{up}\n{side}\n\nCopy=No\n1,2,0\n4,2,0\n{sphere}\n\n10,0,10\n"
            ),
        );
        assert!(
            last(&a).starts_with("Oriented on surface: "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let k = 5.0 / 2f64.sqrt();
        assert!(
            near(point_of(&a, &base), [k, 0.0, k]),
            "{:?}",
            point_of(&a, &base)
        );
        let n = 3.0 / 2f64.sqrt();
        assert!(
            near(point_of(&a, &up), [k + n, 0.0, k + n]),
            "{:?}",
            point_of(&a, &up)
        );
        // X (toward `side`) lies in the tangent plane, a distance 2 from the base.
        let s = point_of(&a, &side);
        let d = [s[0] - k, s[1], s[2] - k];
        assert!(
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2] - 4.0).abs() < 1e-9,
            "{s:?}"
        );
        assert!((d[0] + d[2]).abs() < 1e-9, "X is not tangent: {s:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.scene.doc.objects, before,
            "one Undo restores the originals"
        );

        typed(
            &mut a,
            &format!("OrientOnSrf\n{up}\n\nCopy=No\nFlip=Yes\n1,2,0\n4,2,0\n{sphere}\n\n10,0,10\n"),
        );
        assert!(
            near(point_of(&a, &up), [k - n, 0.0, k - n]),
            "Flip: {:?} {:?}",
            point_of(&a, &up),
            a.hud.cmd.transcript()
        );
    }

    /// Copy=Yes (the default) leaves the box and adds an exact copy: six PLANE faces,
    /// airtight, the volume unchanged; its base corner sits on the sphere.
    #[test]
    fn an_oriented_box_copy_stays_an_exact_airtight_solid() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let bx = solid(&mut a, r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#);
        let n = a.scene.doc.objects.len();
        typed(
            &mut a,
            &format!("OrientOnSrf\n{bx}\n\n0,0,0\n1,0,0\n{sphere}\n\n9,0,0\n\n"),
        );
        assert!(
            last(&a).starts_with("Oriented on surface: "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), n + 1, "a copy is added");
        let copy = a.scene.doc.objects[n].id_string();
        let (orig, made) = (inspect(&a, &bx), inspect(&a, &copy));
        assert_eq!((made.valid, made.airtight, made.face_count), (1, 1, 6));
        assert_eq!(made.kinds[0], 6, "six PLANE faces");
        assert!((made.volume - orig.volume).abs() < 1e-9 * orig.volume);
        // The pick is on the equator's side: the base corner (0,0,0) lands on (5,0,0) and
        // the box stands along the normal there, x 5 to 9.
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == copy)
            .unwrap();
        let Geometry::Solid(s) = &o.geometry else {
            unreachable!()
        };
        let bytes = crate::exact::brep_bytes(s).unwrap();
        let foot = |p| {
            crate::exact::nearest_face_frame(&bytes, p)
                .unwrap()
                .unwrap()[0]
        };
        assert!(
            near(foot([-100.0, 0.0, 0.0]), [5.0, 0.0, 0.0]),
            "{:?}",
            foot([-100.0, 0.0, 0.0])
        );
        assert!(
            near(foot([100.0, 0.0, 0.0]), [9.0, 0.0, 0.0]),
            "{:?}",
            foot([100.0, 0.0, 0.0])
        );
    }

    /// Copy=Yes takes target points until Enter: three picks on a box top give three
    /// copies in ONE Undo record. Rotation=Angle turns each copy about the surface normal
    /// at its target; Scale=Uniform scales about the base point.
    #[test]
    fn orient_on_srf_copies_at_every_target_turned_and_scaled() {
        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":2}"#);
        // The object sits one unit along the reference direction from the base.
        let p = add_point(&mut a, [1.0, 0.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        let n = before.len();
        let place = |a: &mut App, opts: &str, targets: &[[f64; 3]]| -> Vec<[f64; 3]> {
            let k = a.scene.doc.objects.len();
            let picks: String = targets
                .iter()
                .map(|t| format!("{},{},{}\n", t[0], t[1], t[2]))
                .collect();
            typed(
                a,
                &format!("OrientOnSrf\n{p}\n\n{opts}0,0,0\n2,0,0\n{bx}\n\n{picks}\n"),
            );
            assert!(
                last(a).starts_with("Oriented on surface: "),
                "{:?}",
                a.hud.cmd.transcript()
            );
            (k..a.scene.doc.objects.len())
                .map(|i| match a.scene.doc.objects[i].geometry {
                    Geometry::Point(q) => q,
                    ref g => panic!("{g:?}"),
                })
                .collect()
        };
        let t = [[3.0, 3.0, 2.0], [5.0, 7.0, 2.0], [8.0, 2.0, 2.0]];
        let plain = place(&mut a, "", &t);
        assert_eq!(plain.len(), 3, "one copy per target");
        assert!(
            near(point_of(&a, &p), [1.0, 0.0, 0.0]),
            "the original stays"
        );
        // Each copy is one unit from its target in the top face (the U direction there).
        let x: Vec<[f64; 3]> = (0..3).map(|i| sub(plain[i], t[i])).collect();
        for v in &x {
            assert!(
                (dot(*v, *v) - 1.0).abs() < 1e-9 && v[2].abs() < 1e-12,
                "{v:?}"
            );
        }
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.scene.doc.objects, before,
            "one Undo removes all three copies"
        );

        let turned = place(
            &mut a,
            "Rotation=Angle\nAngle=90\nScale=Uniform\nScaleFactor=3\n",
            &t,
        );
        assert_eq!(a.scene.doc.objects.len(), n + 3);
        for i in 0..3 {
            // Turned 90 degrees about the top face's +Z normal and scaled by 3.
            let want = [t[i][0] - 3.0 * x[i][1], t[i][1] + 3.0 * x[i][0], 2.0];
            assert!(near(turned[i], want), "{i}: {:?} vs {want:?}", turned[i]);
        }
    }

    /// A pick over the sphere's pole has no surface normal there (OURS: refused by name);
    /// nothing changes.
    #[test]
    fn a_pick_at_a_pole_is_refused_and_nothing_changes() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let p = add_point(&mut a, [0.0, 0.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        typed(
            &mut a,
            &format!("OrientOnSrf\n{p}\n\n0,0,0\n1,0,0\n{sphere}\n\n0,0,9\n\n"),
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("normal at that point is degenerate")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects, before);
    }

    fn line(a: &mut App) -> String {
        let n = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(crate::document::NurbsCurve {
                    order: 2,
                    knots: vec![0.0, 1.0],
                    cvs: vec![0.0, 0.0, 9.0, 1.0, 1.0, 0.0, 9.0, 1.0],
                    rational: false,
                }),
            )
            .unwrap();
        a.scene.rebuild();
        n
    }

    /// Points above a sphere and above a box land on their exact foot points (the radial
    /// projection; the plane's perpendicular foot, trimmed to the face); the inputs stay
    /// (DeleteInput=No); ONE Undo removes every pulled point.
    #[test]
    fn points_pull_to_their_exact_foot_points() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let p = add_point(&mut a, [3.0, 4.0, 12.0]);
        let q = add_point(&mut a, [0.0, -7.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("Pull\n{p}\n{q}\n\n{sphere}\n\n"));
        assert!(
            last(&a).starts_with("Pulled to "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let n = before.len();
        assert_eq!(
            a.scene.doc.objects.len(),
            n + 2,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let at = |a: &App, k: usize| match a.scene.doc.objects[k].geometry {
            Geometry::Point(p) => p,
            ref g => panic!("{g:?}"),
        };
        let k = 5.0 / 13.0; // |(3,4,12)| = 13
        assert!(
            near(at(&a, n), [3.0 * k, 4.0 * k, 12.0 * k]),
            "{:?}",
            at(&a, n)
        );
        assert!(near(at(&a, n + 1), [0.0, -5.0, 0.0]), "{:?}", at(&a, n + 1));
        assert!(near(point_of(&a, &p), [3.0, 4.0, 12.0]), "the input stays");
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.scene.doc.objects, before,
            "one Undo removes the pulled points"
        );

        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":2}"#);
        let over = add_point(&mut a, [4.0, 6.0, 7.0]);
        let beside = add_point(&mut a, [13.0, 5.0, 1.0]);
        typed(
            &mut a,
            &format!("Pull\n{over}\n{beside}\n\nDeleteInput=Yes\n{bx}\n\n"),
        );
        assert!(
            last(&a).starts_with("Pulled to "),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            a.scene.doc.objects.len(),
            3,
            "DeleteInput consumes the inputs"
        );
        assert!(near(at(&a, 1), [4.0, 6.0, 2.0]), "{:?}", at(&a, 1));
        assert!(near(at(&a, 2), [10.0, 5.0, 1.0]), "{:?}", at(&a, 2));
    }

    /// A curve is refused by name as not implemented yet; nothing changes.
    #[test]
    fn pulling_a_curve_is_refused_as_not_implemented() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let c = line(&mut a);
        let p = add_point(&mut a, [0.0, 0.0, 9.0]);
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("Pull\n{p}\n{c}\n\n{sphere}\n\n"));
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.starts_with("Error: Pull: pulling curves is not implemented yet")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects, before);
    }

    /// A reference point straight above the base gives no X direction: refused by name,
    /// nothing changes.
    #[test]
    fn a_vertical_reference_is_refused_and_nothing_changes() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let p = add_point(&mut a, [0.0, 0.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        typed(
            &mut a,
            &format!("OrientOnSrf\n{p}\n\n0,0,0\n0,0,2\n{sphere}\n\n0,0,9\n\n"),
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("gives no direction")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects, before);
    }
    fn said(a: &App, s: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(s))
    }

    /// Three targets (a circle r=5, a far sphere, a far point): ONE point is made, at the
    /// circle's exact closest point, and the distance is reported; ONE Undo removes it.
    #[test]
    fn closest_pt_makes_one_point_at_the_exact_nearest_target() {
        let mut a = app();
        let circle = a
            .history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(crate::geom::circle(
                    [0.0, 0.0, 0.0],
                    5.0,
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                )),
            )
            .unwrap();
        a.scene.rebuild();
        let far = solid(&mut a, r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        let p = add_point(&mut a, [-40.0, 0.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        typed(
            &mut a,
            &format!("ClosestPt\n{far}\n{p}\n{circle}\n\n8,6,3\n"),
        );
        assert!(said(&a, "Closest point: "), "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.scene.doc.objects.len(), before.len() + 1);
        let n = before.len();
        let Geometry::Point(q) = a.scene.doc.objects[n].geometry else {
            panic!("{:?}", a.scene.doc.objects[n].geometry)
        };
        assert!(near(q, [4.0, 3.0, 0.0]), "{q:?}");
        let d = 34f64.sqrt();
        assert!(
            said(
                &a,
                &format!(
                    "Distance = {}",
                    narwhal_pure_core::coords_message::py_format_g(d)
                )
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "one Undo removes the point");
    }

    /// Beyond a box corner the result is the corner (the trimmed face), never the foot on
    /// the untrimmed top plane; CreateLine adds the exact line from the picked point, and
    /// ONE Undo removes both.
    #[test]
    fn closest_pt_respects_trims_and_create_line_adds_a_line() {
        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":2}"#);
        let before = a.scene.doc.objects.clone();
        typed(
            &mut a,
            &format!("ClosestPt\n{bx}\n\nCreateLine=Yes\n13,14,5\n"),
        );
        assert!(said(&a, "Closest point: "), "{:?}", a.hud.cmd.transcript());
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        let Geometry::Point(q) = objs[1].geometry else {
            panic!("{:?}", objs[1].geometry)
        };
        assert!(near(q, [10.0, 10.0, 2.0]), "{q:?}");
        let Geometry::Curve(ref l) = objs[2].geometry else {
            panic!("{:?}", objs[2].geometry)
        };
        let s = crate::tess::sample_curve(l, 0.0);
        assert!(
            near(s[0], [13.0, 14.0, 5.0]) && near(s[s.len() - 1], q),
            "{s:?}"
        );
        assert!(
            said(&a, "Distance = 5.83095"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before);
    }

    /// Two equidistant point targets: the first in selection order wins.
    #[test]
    fn closest_pt_ties_keep_the_first_target() {
        let mut a = app();
        let p = add_point(&mut a, [1.0, 0.0, 0.0]);
        let q = add_point(&mut a, [-1.0, 0.0, 0.0]);
        typed(&mut a, &format!("ClosestPt\n{q}\n{p}\n\n0,0,0\n"));
        let Geometry::Point(r) = a.scene.doc.objects[2].geometry else {
            panic!("{:?}", a.hud.cmd.transcript())
        };
        assert!(near(r, [-1.0, 0.0, 0.0]), "{r:?}");
    }
    fn add_curve(a: &mut App, c: crate::document::NurbsCurve) -> String {
        let n = a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.scene.rebuild();
        n
    }

    fn ring(z: f64, r: f64) -> crate::document::NurbsCurve {
        crate::geom::circle([0.0, 0.0, z], r, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
    }

    /// Samples of the newest curve in the document.
    fn newest_curve(a: &App) -> Vec<[f64; 3]> {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Curve(c) => crate::tess::sample_curve(c, 0.0),
            g => panic!("{g:?}"),
        }
    }

    /// A circle r=5 on a cylinder r=5 offset 1: an exact circle r=6 at the same height
    /// (Flip: r=4); the input stays; ONE Undo removes the offset.
    #[test]
    fn offset_normal_on_a_cylinder_is_an_exact_larger_circle() {
        for (flip, want) in [("", 6.0), ("Flip=Yes\n", 4.0)] {
            let mut a = app();
            let cyl = solid(&mut a, r#"{"kind":"cylinder","radius":5,"height":10}"#);
            let c = add_curve(&mut a, ring(3.0, 5.0));
            let before = a.scene.doc.objects.clone();
            typed(&mut a, &format!("OffsetNormal\n{c}\n{cyl}\n{flip}1\n"));
            assert!(said(&a, "Offset normal: "), "{:?}", a.hud.cmd.transcript());
            assert_eq!(a.scene.doc.objects.len(), before.len() + 1);
            let Geometry::Curve(ref k) = a.scene.doc.objects.last().unwrap().geometry else {
                unreachable!()
            };
            assert!(
                k.rational && k.order == 3 && k.cvs.len() / 4 == 9,
                "still an exact circle"
            );
            for p in newest_curve(&a) {
                let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
                assert!(
                    (r - want).abs() <= 1e-9 && (p[2] - 3.0).abs() <= 1e-9,
                    "{p:?}"
                );
            }
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects, before, "one Undo");
        }
    }

    /// A latitude circle on a sphere r=5 offset 1 scales about the centre by 6/5; a line
    /// on a box top translates along the face normal.
    #[test]
    fn offset_normal_on_a_sphere_and_a_plane_is_exact() {
        let mut a = app();
        let sphere = solid(&mut a, SPHERE5);
        let c = add_curve(&mut a, ring(3.0, 4.0));
        typed(&mut a, &format!("OffsetNormal\n{c}\n{sphere}\n1\n"));
        assert!(said(&a, "Offset normal: "), "{:?}", a.hud.cmd.transcript());
        for p in newest_curve(&a) {
            let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!(
                (r - 4.8).abs() <= 1e-9 && (p[2] - 3.6).abs() <= 1e-9,
                "{p:?}"
            );
        }

        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":2}"#);
        let l = add_curve(
            &mut a,
            crate::edit::line_curve([1.0, 1.0, 2.0], [8.0, 5.0, 2.0]),
        );
        typed(&mut a, &format!("OffsetNormal\n{l}\n{bx}\n1.5\n"));
        assert!(said(&a, "Offset normal: "), "{:?}", a.hud.cmd.transcript());
        let s = newest_curve(&a);
        assert!(
            near(s[0], [1.0, 1.0, 3.5]) && near(s[s.len() - 1], [8.0, 5.0, 3.5]),
            "{s:?}"
        );
    }

    /// A cone has no exact normal offset here and a curve off the surface is not pulled:
    /// both are refused by name and nothing changes.
    #[test]
    fn offset_normal_refuses_without_an_exact_result() {
        let mut a = app();
        let cone = solid(&mut a, r#"{"kind":"cone","radius":2,"height":2}"#);
        let c = add_curve(&mut a, ring(1.0, 1.0));
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("OffsetNormal\n{c}\n{cone}\n1\n"));
        assert!(
            said(&a, "is not implemented yet (no exact result)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects, before);

        let mut a = app();
        let cyl = solid(&mut a, r#"{"kind":"cylinder","radius":5,"height":10}"#);
        let c = add_curve(&mut a, ring(3.0, 4.0));
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("OffsetNormal\n{c}\n{cyl}\n1\n"));
        assert!(
            said(&a, "pulling it to the surface first is not implemented yet"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects, before);
    }
}
