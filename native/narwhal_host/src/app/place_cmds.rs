// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands that place objects on exact surfaces: `OrientOnSrf` (OURS: a rigid placement
//! framed by the exact surface point, outward normal and U direction at a picked point)
//! and `Pull` (OURS: points copied to their exact closest points on a surface or
//! polysurface; pulling curves is refused as not implemented yet, never approximated)
//! and `ClosestPt` (OURS: one point at the exact closest location on the selection).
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

/// The rigid row-major matrix taking the frame (`o_s`; `x_s`, `y_s`, `z_s`) onto
/// (`o_t`; `x_t`, `y_t`, `z_t`); both frames orthonormal.
fn frame_map(o_s: P3, s: [P3; 3], o_t: P3, t: [P3; 3]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            m[r * 4 + c] = (0..3).map(|k| t[k][r] * s[k][c]).sum();
        }
    }
    for r in 0..3 {
        m[r * 4 + 3] = o_t[r] - (0..3).map(|c| m[r * 4 + c] * o_s[c]).sum::<f64>();
    }
    m[15] = 1.0;
    m
}

/// OrientOnSrf's placement. The source frame: the base point, X toward the reference
/// point (across the CPlane normal), Z the CPlane normal (OURS). The target frame: the
/// exact closest point on the surface to the pick, Z its outward normal (reversed by
/// Flip), X the surface U direction there. A degenerate frame is refused by name.
pub(super) fn orient_on_srf_matrix(
    doc: &Document,
    r: &SurfaceRequest,
) -> Result<[f64; 16], String> {
    const CMD: &str = "OrientOnSrf";
    let [base, reference, pick] = match r.picks[..] {
        [a, b, c] => [a, b, c],
        _ => {
            return Err(format!(
                "{CMD}: pick the reference points and the target point"
            ))
        }
    };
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
    let [foot, du, _, normal] = crate::exact::nearest_face_frame(&bytes, pick)?
        .ok_or_else(|| format!("{CMD}: the surface has no face near that point"))?;
    let mut z_t = unit(normal).ok_or_else(|| {
        format!("{CMD}: the surface normal at that point is degenerate -- nothing changed")
    })?;
    if r.flag(sc::SURFACE_FLIP) {
        z_t = scale(z_t, -1.0);
    }
    let x_t = unit_across(du, z_t).ok_or_else(|| {
        format!("{CMD}: the surface has no direction at that point -- nothing changed")
    })?;
    Ok(frame_map(
        base,
        [x_s, cross(z_s, x_s), z_s],
        foot,
        [x_t, cross(z_t, x_t), z_t],
    ))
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
    /// OrientOnSrf: the placement as one exact transform (copies with Copy=Yes).
    pub(super) fn orient_on_srf_effect(
        &mut self,
        r: SurfaceRequest,
    ) -> Result<(String, bool), String> {
        let m = orient_on_srf_matrix(&self.scene.doc, &r)?;
        self.perform(Effect::Transform {
            names: r.names.clone(),
            m,
            copy: r.flag(sc::SURFACE_COPY),
        })
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, last, solid, typed};
    use super::super::*;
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
            &format!("OrientOnSrf\n{bx}\n\n0,0,0\n1,0,0\n{sphere}\n\n9,0,0\n"),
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
            &format!("OrientOnSrf\n{p}\n\n0,0,0\n1,0,0\n{sphere}\n\n0,0,9\n"),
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
            &format!("OrientOnSrf\n{p}\n\n0,0,0\n0,0,2\n{sphere}\n\n0,0,9\n"),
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
}
