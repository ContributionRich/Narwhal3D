// SPDX-License-Identifier: GPL-3.0-or-later
//! RevolvedHole (#1640): holes with the profile of a curve, revolved a full turn about the
//! normal of a planar face at each picked point and taken from the solid by one exact Boolean
//! DIFFERENCE. `step_cmds` asks for the profile, its base point and its axis, the face and the
//! points on it; Enter cuts. All holes of a run are ONE Undo step.
//!
//! The profile is moved rigidly: its base point to the picked point, its axis to the face's
//! normal. Its straight pieces travel as lines and its arcs as arcs, so their walls are exact
//! planes, cylinders, cones, spheres and tori; the open rims are closed with flat discs by the
//! exact `cap` recipe. Never facets.
//!
//! OURS (flagged): the axis points OUT of the solid; the profile and its axis share a plane;
//! the profile stays on one side of the axis, starts at the height of the base point or
//! above it (a hole is open at its face) and ends below it. A base point picked ON the
//! profile takes the reference's form (B38.24, MEASURED): no axis is asked, the axis is
//! the line through the curve's ends, and the closed turn is a solid by itself. Flip
//! (MEASURED "Reverses the direction") turns the axis about the base point.
//! InfinitePlane is not implemented yet. Closed profiles, curved faces, surfaces and
//! meshes are refused by name. DeleteInput starts as No and is about the profile only.
use super::boolean_bg::{Build, Built, HostCmd};
use super::exactcmds::quiet;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::exact::Source;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::bounding_box::nurbs_curve_bounding_box;
use narwhal_pure_core::nearest::Nurbs;
use serde_json::{json, Value};

const CMD: &str = "RevolvedHole";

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
fn along(p: P3, d: P3, s: f64) -> P3 {
    [p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-12).then(|| a.map(|v| v / l))
}
/// A unit vector perpendicular to the unit `n`.
fn across(n: P3) -> P3 {
    let k = (0..3).fold(0, |k, i| if n[i].abs() < n[k].abs() { i } else { k });
    let mut w = [0.0; 3];
    w[k] = 1.0;
    unit(cross(w, n)).expect("w is not along n")
}

/// The profile in its own frame: X the distance from the axis, Z the height above the base
/// point; and the radial direction it was drawn along.
#[derive(Clone, Debug)]
pub(super) struct Profile {
    curve: NurbsCurve,
    axis: P3,
    radial: P3,
    /// Both ends on the axis: the full turn is closed by itself.
    closed: bool,
    /// The base point and the source curve, for Flip.
    base: P3,
    source: NurbsCurve,
}

/// The planar face the holes start on: a point of it and its outward normal.
#[derive(Clone, Copy, Debug)]
pub(super) struct Face {
    pub foot: P3,
    pub normal: P3,
}

impl Face {
    /// Where the ray `o + t d` meets the face's plane.
    pub fn meets(&self, o: P3, d: P3) -> Option<P3> {
        let slope = dot(d, self.normal);
        let t = dot(sub(self.foot, o), self.normal) / slope;
        (slope.abs() > 1e-12 && t.is_finite()).then(|| along(o, d, t))
    }
}

impl Profile {
    /// The open curve `c` with its base point and a point on its axis, or why it cannot be a
    /// profile. `tolerance`: the document's.
    pub fn new(c: &NurbsCurve, base: P3, to: P3, tolerance: f64) -> Result<Profile, String> {
        let axis = unit(sub(to, base)).ok_or("the axis has no length")?;
        let points: Vec<P3> = c
            .cvs
            .chunks_exact(4)
            .map(|h| sub([h[0] / h[3], h[1] / h[3], h[2] / h[3]], base))
            .collect();
        let off = |p: &P3| along(*p, axis, -dot(*p, axis));
        let far = points
            .iter()
            .map(off)
            .fold([0.0; 3], |a, b| if dot(b, b) > dot(a, a) { b } else { a });
        let size = points.iter().fold(1.0f64, |m, p| m.max(dot(*p, *p).sqrt()));
        let small = 1e-9 * size;
        if dot(far, far).sqrt() <= tolerance {
            return Err("the profile lies on its axis".into());
        }
        let radial = unit(far).ok_or("the profile lies on its axis")?;
        let normal = cross(axis, radial);
        if points.iter().any(|p| dot(*p, normal).abs() > small) {
            return Err("the profile and its axis are not in one plane".into());
        }
        let last = points.len() - 1;
        let mut cvs = Vec::with_capacity(c.cvs.len());
        let mut ends_on_axis = 0;
        for (i, (p, h)) in points.iter().zip(c.cvs.chunks_exact(4)).enumerate() {
            let mut r = dot(*p, radial);
            // An end this close to the axis is on it.
            if (i == 0 || i == last) && r.abs() <= small {
                r = 0.0;
                ends_on_axis += 1;
            }
            cvs.extend([r * h[3], 0.0, dot(*p, axis) * h[3], h[3]]);
        }
        let curve = NurbsCurve { cvs, ..c.clone() };
        let b = Nurbs::new(curve.order, &curve.knots, &curve.cvs, curve.rational)
            .and_then(|n| nurbs_curve_bounding_box(&n))
            .ok_or("the profile has invalid data")?;
        if b[0] < -small {
            return Err("the profile crosses its axis".into());
        }
        if b[2] >= -tolerance {
            return Err(
                "the profile does not go below its base point (the axis points out of the solid)"
                    .into(),
            );
        }
        if b[5] < -small {
            return Err(
                "the profile stays below its base point, so the hole would not be open at the \
                 face"
                    .into(),
            );
        }
        // Both ends on the axis: the turn closes on itself (the reference's form, B38.24).
        let closed = ends_on_axis == 2;
        Ok(Profile {
            curve,
            axis,
            radial,
            closed,
            base,
            source: c.clone(),
        })
    }

    /// Flip (MEASURED makehole.htm#RevolvedHole "Reverses the direction"): the axis turned
    /// the other way about the same base point, so the other side of the profile goes into
    /// the solid. Refused by name where that side gives no hole.
    pub fn flipped(&self, tolerance: f64) -> Result<Profile, String> {
        Profile::new(
            &self.source,
            self.base,
            sub(self.base, self.axis),
            tolerance,
        )
    }

    /// The reference's form (B38.24, MEASURED makehole.htm#RevolvedHole "The revolve axis
    /// is determined by the start and end of the profile curve"; "The base point determines
    /// the point on the curve that will intersect with the surface and depth of the hole"):
    /// the axis is the line through the curve's ends, its depth zero at the base point's
    /// height. Of its two directions the one pointing out of the solid is taken (the
    /// profile must go below the base point).
    pub fn from_ends(c: &NurbsCurve, base: P3, tolerance: f64) -> Result<Profile, String> {
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .ok_or("the profile has invalid data")?;
        let (t0, t1) = n.domain();
        let (s, e) = (n.point(t0), n.point(t1));
        let d = unit(sub(e, s)).ok_or("the profile's ends meet, so they give no axis")?;
        let on = along(s, d, dot(sub(base, s), d));
        // DERIVED: the hole goes into the solid along the direction in which more of the
        // profile lies below the base point than above it.
        let heights = c
            .cvs
            .chunks_exact(4)
            .map(|h| dot(sub([h[0] / h[3], h[1] / h[3], h[2] / h[3]], on), d));
        let (lo, hi) = heights.fold((0.0f64, 0.0f64), |(lo, hi), x| (lo.min(x), hi.max(x)));
        let sign = if -lo >= hi { 1.0 } else { -1.0 };
        Profile::new(c, on, along(on, d, sign), tolerance)
    }

    /// Whether `base` lies on the curve `c` within `tolerance` (the reference picks the
    /// base point on the profile).
    pub fn on_curve(c: &NurbsCurve, base: P3, tolerance: f64) -> bool {
        Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).is_some_and(|n| {
            narwhal_pure_core::nearest::search(&n, base, false).distance <= tolerance
        })
    }

    /// The profile moved to the point `p` of a face with the outward `normal`.
    fn placed(&self, p: P3, normal: P3) -> NurbsCurve {
        // Straight above its place it only moves; else any direction does for a full turn.
        let u = match dot(self.axis, normal) >= 1.0 - 1e-15 {
            true => self.radial,
            false => across(normal),
        };
        let mut cvs = Vec::with_capacity(self.curve.cvs.len());
        for h in self.curve.cvs.chunks_exact(4) {
            let q = along(along(p, u, h[0] / h[3]), normal, h[2] / h[3]);
            cvs.extend([q[0] * h[3], q[1] * h[3], q[2] * h[3], h[3]]);
        }
        NurbsCurve {
            cvs,
            ..self.curve.clone()
        }
    }

    /// The closed solid of one hole at `p`.
    pub fn tool(&self, p: P3, normal: P3) -> Value {
        let placed = self.placed(p, normal);
        if self.closed {
            // Closed along the axis, the full turn is a solid by itself (the axis piece
            // turns into nothing).
            let mut profile = recipe(&placed);
            let ends = |c: &NurbsCurve| {
                let h = |k: usize| {
                    let w = c.cvs[4 * k + 3];
                    [c.cvs[4 * k] / w, c.cvs[4 * k + 1] / w, c.cvs[4 * k + 2] / w]
                };
                (h(0), h(c.cvs.len() / 4 - 1))
            };
            let (s, e) = ends(&placed);
            let close = json!({"ctype": "line", "a": e, "b": s});
            profile = match profile.get("segments").and_then(Value::as_array) {
                Some(seg) => {
                    let mut seg = seg.clone();
                    seg.push(close);
                    json!({"ctype": "polycurve", "segments": seg})
                }
                None => json!({"ctype": "polycurve", "segments": [profile, close]}),
            };
            return json!({"kind": "revolve", "profile": profile,
                "origin": p, "axis": normal, "angle": 360.0});
        }
        let revolve = json!({"kind": "revolve", "profile": recipe(&placed),
            "origin": p, "axis": normal, "angle": 360.0});
        json!({"kind": "cap", "a": revolve, "tolerance": crate::commands::DOCUMENT_TOLERANCE})
    }

    /// The profile and its widest circle at `p`, to show where a hole goes.
    pub fn wires(&self, p: P3, normal: P3) -> Vec<Vec<P3>> {
        let c = self.placed(p, normal);
        let shown = crate::tess::sample_curve(&c, 0.0);
        let from_axis = |q: &P3| {
            let d = sub(*q, p);
            along(d, normal, -dot(d, normal))
        };
        let wide =
            shown
                .iter()
                .map(from_axis)
                .fold([0.0; 3], |a, b| if dot(b, b) > dot(a, a) { b } else { a });
        let side = cross(normal, wide);
        let circle = (0..=48).map(|i| {
            let (s, c) = (f64::from(i) * std::f64::consts::TAU / 48.0).sin_cos();
            along(along(p, wide, c), side, s)
        });
        vec![circle.collect(), shown]
    }
}

/// The curve as a recipe profile BY TYPE, one segment for each piece between its corners.
fn recipe(c: &NurbsCurve) -> Value {
    let mut segments: Vec<Value> = super::crv_along::pieces(c)
        .iter()
        .filter_map(segment)
        .collect();
    match segments.len() {
        1 => segments.remove(0),
        _ => json!({"ctype": "polycurve", "segments": segments}),
    }
}

/// One smooth piece: a line where it is straight; none where it is a single point.
fn segment(c: &NurbsCurve) -> Option<Value> {
    let points: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let (a, b) = (*points.first()?, *points.last()?);
    let size = points.iter().flatten().fold(1.0f64, |m, v| m.max(v.abs()));
    let small = 1e-12 * size;
    let near = |p: &P3, q: P3| dot(sub(*p, q), sub(*p, q)).sqrt() <= small;
    if points.iter().all(|p| near(p, a)) {
        return None;
    }
    if let Some(d) = unit(sub(b, a)) {
        let mut before = 0.0;
        let straight = points.iter().all(|p| {
            let t = dot(sub(*p, a), d);
            let forward = t >= before - small;
            before = t;
            forward && near(p, along(a, d, t))
        });
        if straight {
            return Some(json!({"ctype": "line", "a": a, "b": b}));
        }
    }
    Some(super::curve_profile(c))
}

/// The exact result (OCCT; on a worker in a live session): `target` with a hole at each of
/// `points`.
fn cut(target: &Source, profile: &Profile, face: Face, points: &[P3]) -> Result<Geometry, String> {
    let mut tools = Vec::with_capacity(points.len());
    for p in points {
        match super::exact_solid(CMD, profile.tool(*p, face.normal))
            .map_err(|e| format!("the revolved profile does not close to a solid ({e})"))?
        {
            Geometry::Solid(t) => tools.push(t),
            _ => return Err("the revolved profile is not a solid".into()),
        }
    }
    let mut operands = vec![target];
    operands.extend(&tools);
    let out = crate::exact::boolean("DIFFERENCE", &operands)?;
    let made = crate::exact::inspect_brep(&crate::exact::brep_bytes(&out)?)?;
    if made.face_count == 0 {
        return Err("nothing of the solid would be left".into());
    }
    if made.valid == 0 || made.airtight == 0 {
        return Err("the result is not a closed solid".into());
    }
    Ok(Geometry::Solid(out))
}

impl App {
    /// The face of the solid `id` nearest to `near`, if it is a plane.
    pub(super) fn revolved_hole_face(&self, id: &str, near: P3) -> Result<Face, String> {
        let bytes = self.revolved_hole_shape(id)?;
        let source = Source::Master(bytes.clone());
        let kind = crate::exact::nearest_face_radius(&source, near)?
            .ok_or("no face of the solid is near that point")?
            .kind;
        if crate::exact::FACE_TYPES.get(kind as usize) != Some(&"PLANE") {
            return Err("that face is not planar; pick a planar face".into());
        }
        let [foot, _, _, n] = crate::exact::nearest_face_frame(&bytes, near)?
            .ok_or("no face of the solid is near that point")?;
        let normal = unit(n).ok_or("the face has no normal")?;
        Ok(Face { foot, normal })
    }

    /// `q` brought onto the plane of the picked face, if the face is there.
    pub(super) fn revolved_hole_on_face(&self, id: &str, f: Face, q: P3) -> Result<P3, String> {
        let p = along(q, f.normal, -dot(sub(q, f.foot), f.normal));
        let bytes = self.revolved_hole_shape(id)?;
        let on = crate::exact::nearest_face_frame(&bytes, p)?
            .is_some_and(|[foot, ..]| dot(sub(foot, p), sub(foot, p)).sqrt() <= 1e-6);
        match on {
            true => Ok(p),
            false => Err("that point is not on the face".into()),
        }
    }

    fn revolved_hole_shape(&self, id: &str) -> Result<Vec<u8>, String> {
        let mut objects = self.scene.doc.objects.iter();
        let o = objects
            .find(|o| o.id_string() == id)
            .ok_or("the solid is no longer in the document")?;
        if !matches!(o.geometry, Geometry::Solid(_)) {
            return Err(format!(
                "'{}' is not an exact solid; surfaces and meshes are not implemented yet",
                self.label_of(hd::Id(o.id))
            ));
        }
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let bytes = a.doc.exact_shape_of(hd::Id(o.id));
        bytes
            .map(|b| b.to_vec())
            .map_err(|e| e.message().to_string())
    }

    /// Cuts the holes as ONE Undo step: at once, or on a worker in a live session.
    pub(super) fn revolved_hole_run(
        &mut self,
        solid: String,
        profile: (String, Profile),
        face: Face,
        points: Vec<P3>,
        delete_input: bool,
    ) -> Changed {
        let (curve, profile) = profile;
        let mut objects = self.scene.doc.objects.iter();
        let Some(o) = objects.find(|o| o.id_string() == solid) else {
            return self.shapec_finish(format!("{CMD}: the solid is no longer in the document"));
        };
        let color = o.color;
        let layer = self.layer_id_of(hd::Id(o.id));
        let Geometry::Solid(target) = o.geometry.clone() else {
            return self.shapec_finish(format!("{CMD}: that object is not a solid any more"));
        };
        self.shapec_layer = layer;
        let build: Build = Box::new(move || {
            let made = vec![cut(&target, &profile, face, &points)?];
            let mut remove = vec![solid];
            remove.extend(delete_input.then_some(curve));
            let k = points.len();
            Ok(Built {
                made,
                remove,
                color,
                extra: None,
                suffix: Some(format!(
                    "{CMD}: {k} hole{} cut",
                    if k == 1 { "" } else { "s" }
                )),
            })
        });
        if self.host_job_allowed() {
            if self.spawn_host_effect(build, HostCmd::RevolvedHole) {
                self.hud
                    .cmd
                    .message(format!("{CMD}: computing the exact holes... (Esc cancels)"));
                return quiet();
            }
            return self.shapec_finish(format!("{CMD}: no worker thread could start"));
        }
        self.shapec_hole_publish(build(), Vec::new(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polyline(points: &[P3]) -> NurbsCurve {
        let n = points.len();
        NurbsCurve {
            order: 2,
            knots: (0..n).map(|i| i as f64).collect(),
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        }
    }

    /// Radius 2 at the face, a cone to radius 1 at depth 1, a cylinder to depth 4.
    fn countersink() -> NurbsCurve {
        polyline(&[[22., 0., 0.], [21., 0., -1.], [21., 0., -4.]])
    }

    const BASE: P3 = [20., 0., 0.];
    const UP: P3 = [20., 0., 1.];

    #[test]
    fn a_profile_is_refused_by_name_where_no_hole_can_come_of_it() {
        let new = |c: &NurbsCurve, base, to| Profile::new(c, base, to, 1e-3);
        assert!(new(&countersink(), BASE, UP).is_ok());
        for (points, base, to, why) in [
            (vec![[22., 0., 0.], [21., 0., -4.]], BASE, BASE, "no length"),
            (vec![[20., 0., 0.], [20., 0., -4.]], BASE, UP, "on its axis"),
            (
                vec![[22., 0., 0.], [21., 1., -1.], [21., 0., -4.]],
                BASE,
                UP,
                "not in one plane",
            ),
            (
                vec![[22., 0., 0.], [19., 0., -4.]],
                BASE,
                UP,
                "crosses its axis",
            ),
            (
                vec![[22., 0., 0.], [21., 0., -4.]],
                BASE,
                [20., 0., -1.],
                "does not go below",
            ),
            (
                vec![[22., 0., -1.], [21., 0., -4.]],
                BASE,
                UP,
                "stays below",
            ),
        ] {
            let e = new(&polyline(&points), base, to).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
    }

    /// The tool keeps every distance and height of the profile, and its straight pieces are
    /// lines.
    #[test]
    fn the_profile_is_moved_rigidly_and_stays_exact() {
        let p = Profile::new(&countersink(), BASE, UP, 1e-3).unwrap();
        for normal in [[0., 0., 1.], [0., 0., -1.], [0.6, 0., 0.8]] {
            let at = [1.0, 2.0, 3.0];
            let t = p.tool(at, normal);
            let revolve = &t["a"];
            assert_eq!(revolve["angle"], 360.0);
            assert_eq!(revolve["axis"], json!(normal));
            let segments = revolve["profile"]["segments"].as_array().unwrap();
            assert_eq!(segments.len(), 2, "{t}");
            let place = |v: &Value| {
                let q: Vec<f64> = v
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect();
                let d = sub([q[0], q[1], q[2]], at);
                let h = dot(d, normal);
                let r = along(d, normal, -h);
                [dot(r, r).sqrt(), h]
            };
            for (s, want) in segments
                .iter()
                .zip([[[2., 0.], [1., -1.]], [[1., -1.], [1., -4.]]])
            {
                assert_eq!(s["ctype"], "line");
                for (end, w) in ["a", "b"].iter().zip(want) {
                    let got = place(&s[*end]);
                    assert!(
                        (0..2).all(|i| (got[i] - w[i]).abs() < 1e-12),
                        "{got:?} {w:?}"
                    );
                }
            }
        }
    }

    #[cfg(feature = "exact")]
    mod exact_tests {
        use super::super::super::tests::{app, solid, typed};
        use super::*;
        use std::f64::consts::PI;

        fn last(a: &App) -> String {
            a.hud.cmd.transcript().last().cloned().unwrap_or_default()
        }
        fn heard(a: &App, s: &str) -> bool {
            a.hud.cmd.transcript().iter().any(|l| l.contains(s))
        }
        /// A 10 box from the origin, its name, and the name of the profile `c`.
        fn setup(shape: &str, c: NurbsCurve) -> (App, String, String) {
            let mut a = app();
            a.ensure_authority().unwrap();
            let b = solid(&mut a, shape);
            let k = a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
            a.scene.rebuild();
            (a, b, k)
        }
        const BOX: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;

        fn undo_count(a: &App) -> usize {
            a.history.authority.as_ref().unwrap().doc.undo_count()
        }
        /// The facts of the only solid.
        fn facts(a: &App) -> crate::exact::Inspection {
            let mut solids = a
                .scene
                .doc
                .objects
                .iter()
                .filter_map(|o| match &o.geometry {
                    Geometry::Solid(s) => Some(s),
                    _ => None,
                });
            let s = solids.next().unwrap();
            assert!(solids.next().is_none());
            crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
        }
        fn curves(a: &App) -> usize {
            let is = |o: &&crate::document::Object| matches!(o.geometry, Geometry::Curve(_));
            a.scene.doc.objects.iter().filter(is).count()
        }
        fn near(got: f64, want: f64) {
            assert!((got - want).abs() <= 1e-9 * want, "{got} {want}");
        }
        /// The countersink: a frustum of 2 to 1 over 1, a cylinder of 1 over 3.
        const HOLE: f64 = PI * 7.0 / 3.0 + PI * 3.0;

        #[test]
        fn a_countersink_has_a_cone_and_a_cylinder_and_the_exact_volume() {
            let (mut a, b, c) = setup(BOX, countersink());
            let before = undo_count(&a);
            typed(
                &mut a,
                &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\n{b} 5,5,10\n5,5,10\n\n"),
            );
            assert!(last(&a).contains("1 hole cut"), "{}", last(&a));
            let f = facts(&a);
            assert_eq!((f.valid, f.airtight), (1, 1));
            // plane, cylinder, cone.
            assert_eq!(f.kinds[..3], [7, 1, 1], "{:?}", f.kinds);
            assert_eq!(f.face_count, 9);
            near(f.volume, 1000.0 - HOLE);
            assert_eq!(undo_count(&a), before + 1);
            assert_eq!(curves(&a), 1, "the profile stays");
        }

        /// B38.24: the reference's profile, a half section with both ends on the axis
        /// and the base point on the curve at the face: no axis is asked, and the hole is
        /// the same exact countersink.
        #[test]
        fn the_axis_comes_from_the_profile_ends() {
            let half = polyline(&[
                [20., 0., 1.],
                [22., 0., 1.],
                [22., 0., 0.],
                [21., 0., -1.],
                [21., 0., -4.],
                [20., 0., -4.],
            ]);
            let (mut a, b, c) = setup(BOX, half);
            typed(&mut a, &format!("RevolvedHole\n{c}\n22,0,0\n"));
            assert!(
                a.prompt().starts_with("Select a planar face"),
                "{}",
                a.prompt()
            );
            typed(&mut a, &format!("{b} 5,5,10\n5,5,10\n\n"));
            assert!(last(&a).contains("1 hole cut"), "{}", last(&a));
            let f = facts(&a);
            assert_eq!((f.valid, f.airtight), (1, 1));
            assert_eq!(f.kinds[..3], [7, 1, 1], "{:?}", f.kinds);
            near(f.volume, 1000.0 - HOLE);
        }

        /// B38.24 Flip (MEASURED "Reverses the direction"): a profile on both sides of its
        /// base point. As picked, the countersink below goes in; flipped, the radius 2 piece
        /// above goes in instead, 3 deep: exactly 12 pi.
        #[test]
        fn flip_turns_the_hole_the_other_way() {
            let both = polyline(&[[22., 0., 3.], [22., 0., 0.], [21., 0., -1.], [21., 0., -4.]]);
            let (mut a, b, c) = setup(BOX, both.clone());
            typed(&mut a, &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\n"));
            assert!(a.prompt().contains("Flip"), "{}", a.prompt());
            typed(&mut a, &format!("{b} 5,5,10\n5,5,10\n\n"));
            near(facts(&a).volume, 1000.0 - HOLE);
            let (mut a, b, c) = setup(BOX, both);
            typed(
                &mut a,
                &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\nFlip\n{b} 5,5,10\n"),
            );
            assert!(a.prompt().contains("Flip"), "{}", a.prompt());
            typed(&mut a, "5,5,10\n\n");
            assert!(last(&a).contains("1 hole cut"), "{}", last(&a));
            let f = facts(&a);
            assert_eq!((f.valid, f.airtight), (1, 1));
            near(f.volume, 1000.0 - 12.0 * PI);
            // A profile wholly below its base point has no side to flip to.
            let (mut a, _, c) = setup(BOX, countersink());
            typed(
                &mut a,
                &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\nFlip\n"),
            );
            assert!(
                heard(&a, "Flip: the profile"),
                "{:?}",
                a.hud.cmd.transcript()
            );
        }

        #[test]
        fn two_points_are_two_holes_in_one_undo_step() {
            let (mut a, b, c) = setup(BOX, countersink());
            let before = undo_count(&a);
            // The third point is taken back; the profile is preselected.
            a.scene.selected = vec![1];
            assert_eq!(a.scene.doc.objects[1].id_string(), c);
            typed(
                &mut a,
                &format!(
                    "RevolvedHole\n20,0,0\n20,0,1\n{b} 5,5,10\nDeleteInput=Yes\n3,3,10\n7,7,10\n\
                     3,7,10\nUndo\n\n"
                ),
            );
            assert!(last(&a).contains("2 holes cut"), "{}", last(&a));
            let f = facts(&a);
            assert_eq!(f.kinds[..3], [8, 2, 2], "{:?}", f.kinds);
            near(f.volume, 1000.0 - 2.0 * HOLE);
            assert_eq!(undo_count(&a), before + 1);
            assert_eq!(curves(&a), 0, "DeleteInput removes the profile");
            typed(&mut a, "Undo\n");
            near(facts(&a).volume, 1000.0);
            assert_eq!(curves(&a), 1);
        }

        /// On a side of the box the axis is the normal of that side, and a round piece of the
        /// profile stays a torus or a sphere.
        #[test]
        fn a_side_face_and_a_round_profile_stay_analytic() {
            // A quarter arc of radius 2 about the base point: a ball-shaped pocket.
            let w = 0.5f64.sqrt();
            let arc = NurbsCurve {
                order: 3,
                knots: vec![0., 0., 1., 1.],
                cvs: vec![22., 0., 0., 1., 22. * w, 0., -2. * w, w, 20., 0., -2., 1.],
                rational: true,
            };
            let (mut a, b, c) = setup(BOX, arc);
            typed(
                &mut a,
                &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\n{b} 10,5,5\n10,4,6\n\n"),
            );
            assert!(last(&a).contains("1 hole cut"), "{}", last(&a));
            let f = facts(&a);
            assert_eq!((f.kinds[0], f.kinds[3]), (6, 1), "{:?}", f.kinds);
            near(f.volume, 1000.0 - PI * 16.0 / 3.0);
        }

        #[test]
        fn curved_faces_and_points_off_the_face_are_refused() {
            let (mut a, b, c) = setup(
                r#"{"kind":"cylinder","radius":5,"height":10}"#,
                countersink(),
            );
            let before = undo_count(&a);
            typed(
                &mut a,
                &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\n{b} 5,0,5\n"),
            );
            assert!(heard(&a, "not planar"), "{}", last(&a));
            typed(&mut a, &format!("{c} 21,0,0\n"));
            assert!(heard(&a, "is not an exact solid"), "{}", last(&a));
            // The top is planar; a point beside it is not on it.
            typed(&mut a, &format!("{b} 0,0,10\n8,0,10\n"));
            assert!(heard(&a, "not on the face"), "{}", last(&a));
            typed(&mut a, "\n");
            assert!(last(&a).contains("cancelled"), "{}", last(&a));
            assert_eq!(undo_count(&a), before);
        }

        #[test]
        fn a_click_picks_the_face_and_the_point_under_the_cursor() {
            let (mut a, _, c) = setup(BOX, countersink());
            typed(&mut a, &format!("RevolvedHole\n{c}\n20,0,0\n20,0,1\n"));
            typed(&mut a, "");
            let at = |a: &App, p: P3| {
                let v = a
                    .scene
                    .views
                    .iter()
                    .position(|v| v.camera.cplane[3] == [0., 0., 1.])
                    .unwrap();
                crate::snap::project(&a.scene.views[v].camera, p).unwrap()
            };
            let (x, y) = at(&a, [4.0, 6.0, 10.0]);
            a.step_click(x, y);
            assert_eq!(
                a.shapec.as_ref().unwrap().step.ask,
                super::super::super::step_cmds::Ask::Hole
            );
            a.step_click(x, y);
            assert_eq!(
                a.array_srf_preview().unwrap().len(),
                2,
                "circle and profile"
            );
            typed(&mut a, "\n");
            assert!(last(&a).contains("1 hole cut"), "{}", last(&a));
            near(facts(&a).volume, 1000.0 - HOLE);
        }
    }
}
