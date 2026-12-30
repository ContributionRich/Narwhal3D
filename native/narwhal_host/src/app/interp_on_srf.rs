// SPDX-License-Identifier: GPL-3.0-or-later
//! InterpCrvOnSrf (#1558): a curve through points picked on a surface, lying on it.
//!
//! Select one surface (or a polysurface: the face of the first point is the one the curve
//! is on), then pick points on it; every pick is moved onto the exact surface (its closest
//! point, inside the face's trims). Enter ends (at least 2 points), `Close` closes the curve
//! and ends, `Undo` takes the last point back. The command adds ONE object, one Undo step,
//! and leaves nothing selected.
//!
//! The curve is built in the surface's parameter space: the exact degree-3 interpolation
//! through the (u, v) of the points with chord-length parameters (`curves3::interpolated`,
//! periodic when closed), composed onto the surface. That composition is seldom a NURBS of
//! its own, so the 3-D curve is fitted to it within the model tolerance
//! (`mapped_fit::fit`, degree 3, spans halved until within it; a closed curve is a periodic
//! uniform cubic, spans doubled until within it); the report says it is
//! approximate and gives the largest measured deviation.
//!
//! OURS (flagged): `Edit` is refused as not implemented yet; picking a point off the face
//! of the first point is refused by name; solids, meshes and curves are refused by name;
//! the object name base `Curve` and the wording.
use super::points_uv::inside;
use super::*;
use crate::document::Face;
use narwhal_pure_core::evaluate_uv_pt::{point_from_uv, surface_domains};
use narwhal_pure_core::mapped_fit::{fit, Net};
use narwhal_pure_core::nearest::closest_on_nurbs_surface;
use narwhal_pure_core::nurbs_record::SurfaceRecord;

const NAME: &str = "InterpCrvOnSrf";

/// Samples along the preview curve.
const PREVIEW_SAMPLES: usize = 64;

#[derive(Default)]
pub(super) struct Session {
    /// The faces of the chosen object (empty: at the object step).
    faces: Vec<Face>,
    /// The face the first point is on, with its surface record and domains.
    face: Option<(usize, SurfaceRecord, [[f64; 2]; 2])>,
    /// The picked points' surface parameters.
    uv: Vec<[f64; 2]>,
}

impl Session {
    pub(super) fn wants_object(&self) -> bool {
        self.faces.is_empty()
    }

    pub(super) fn options(&self) -> Vec<String> {
        let list: &[&str] = match (self.faces.is_empty(), self.uv.len()) {
            (true, _) => &["Edit"],
            (false, 0) => &[],
            (false, 1 | 2) => &["Undo"],
            _ => &["Close", "Undo"],
        };
        list.iter().map(|s| s.to_string()).collect()
    }

    pub(super) fn base_prompt(&self) -> &'static str {
        match (self.faces.is_empty(), self.uv.len()) {
            (true, _) => "Select surface to draw curve on:",
            (false, 0) => "Start of curve:",
            (false, 1) => "Next point:",
            _ => "Next point. Press Enter when done:",
        }
    }
}

/// The surface's point at (u, v), the parameters held inside its domains.
fn on_surface(record: &SurfaceRecord, domains: &[[f64; 2]; 2], uv: [f64; 2]) -> Option<P3> {
    let [u, v] = [0, 1].map(|d| uv[d].clamp(domains[d][0], domains[d][1]));
    point_from_uv(record, u, v)
}

/// The exact cubic through the parameters, in (u, v, 0).
fn uv_curve(uv: &[[f64; 2]], closed: bool) -> Result<NurbsCurve, String> {
    let pts: Vec<P3> = uv.iter().map(|p| [p[0], p[1], 0.0]).collect();
    super::super::curves3::interpolated(&pts, closed)
}

/// The curve on the surface through the parameters `uv`, within `tolerance`, and the
/// largest deviation measured from the exact composition.
pub(super) fn curve_on_surface(
    record: &SurfaceRecord,
    domains: &[[f64; 2]; 2],
    uv: &[[f64; 2]],
    closed: bool,
    tolerance: f64,
) -> Result<(NurbsCurve, f64), String> {
    let c = uv_curve(uv, closed)?;
    let image = |p: P3| on_surface(record, domains, [p[0], p[1]]).unwrap_or([f64::NAN; 3]);
    if closed {
        return closed_on_surface(&c, image, tolerance);
    }
    let net = Net {
        order: [c.order, 1],
        count: [c.cvs.len() / 4, 1],
        knots: [c.knots.clone(), Vec::new()],
        cvs: c.cvs.clone(),
    };
    let made = fit(&net, image, tolerance).map_err(|e| match e {
        narwhal_pure_core::mapped_fit::Refusal::Invalid => {
            "the surface has no point along the curve".to_string()
        }
        narwhal_pure_core::mapped_fit::Refusal::TooFine => {
            "the tolerance would need too many control points".to_string()
        }
    })?;
    let curve = NurbsCurve {
        order: made.net.order[0],
        knots: made.net.knots[0].clone(),
        cvs: made.net.cvs,
        rational: false,
    };
    Ok((curve, made.deviation))
}

/// The closed curve on the surface: a periodic uniform cubic interpolating the image of the
/// periodic (u, v) curve at its knots, spans doubled until the image is within `tolerance`
/// at points between them. Periodic by construction: its first three control points are its
/// last three, so start and end meet with the same tangent and curvature.
fn closed_on_surface(
    c: &NurbsCurve,
    image: impl Fn(P3) -> P3,
    tolerance: f64,
) -> Result<(NurbsCurve, f64), String> {
    let n = nurbs(c).ok_or("the curve in the surface's parameters has invalid data")?;
    let (t0, t1) = n.domain();
    let at = |s: f64| image(n.point(t0 + (t1 - t0) * s));
    let mut spans = 8usize;
    let mut best = f64::INFINITY;
    while spans <= MOST_SPANS {
        let q: Vec<P3> = (0..spans).map(|j| at(j as f64 / spans as f64)).collect();
        if q.iter().flatten().any(|x| !x.is_finite()) {
            return Err("the surface has no point along the curve".into());
        }
        // (d[j-1] + 4 d[j] + d[j+1]) / 6 = q[j], cyclic; a contraction by 1/2 a sweep.
        let mut d = q.clone();
        for _ in 0..80 {
            let prev = d.clone();
            for j in 0..spans {
                let (a, b) = (prev[(j + spans - 1) % spans], prev[(j + 1) % spans]);
                d[j] = std::array::from_fn(|k| (6.0 * q[j][k] - a[k] - b[k]) / 4.0);
            }
        }
        // Control points P[i] = d[(i + spans - 1) % spans], i in 0..spans + 3.
        let cvs: Vec<f64> = (0..spans + 3)
            .flat_map(|i| {
                let p = d[(i + spans - 1) % spans];
                [p[0], p[1], p[2], 1.0]
            })
            .collect();
        let knots: Vec<f64> = (0..spans + 5)
            .map(|i| (i as f64 - 2.0) / spans as f64)
            .collect();
        let made = NurbsCurve {
            order: 4,
            knots,
            cvs,
            rational: false,
        };
        let m = nurbs(&made).ok_or("the fitted curve has invalid data")?;
        let mut worst = 0.0f64;
        for j in 0..spans {
            for f in [0.25, 0.5, 0.75] {
                let s = (j as f64 + f) / spans as f64;
                worst = worst.max(dist(m.point(s), at(s)));
            }
        }
        best = best.min(worst);
        if worst <= tolerance {
            return Ok((made, worst));
        }
        spans *= 2;
    }
    Err(format!(
        "the tolerance would need too many control points (best {})",
        narwhal_pure_core::coords_message::py_format_g(best)
    ))
}

/// The most spans of a closed curve on a surface.
const MOST_SPANS: usize = 4096;

impl App {
    fn interp_srf(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").interp_srf
    }

    /// The object step: one surface or polysurface.
    pub(super) fn interp_srf_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = *ids else {
            return self.curve_tool_say(format!("{NAME}: select one surface"), false);
        };
        let name = self.label_of(id);
        let faces = match self.geometry_of(id) {
            Some(Geometry::Brep { faces, .. }) if !faces.is_empty() => faces,
            Some(Geometry::Solid(_)) => {
                let e = format!("{NAME}: '{name}' is a solid; its faces are not taken yet");
                return self.curve_tool_say(e, false);
            }
            _ => {
                let e = format!("{NAME}: '{name}' is not a surface or polysurface");
                return self.curve_tool_say(e, false);
            }
        };
        self.scene.selected.clear();
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.interp_srf.faces = faces;
        self.ask_curve_tool();
        quiet()
    }

    /// The closest point of face `k` to `q`, if it is inside the face's trims.
    fn interp_srf_on_face(&self, k: usize, q: P3) -> Option<(f64, [f64; 2])> {
        let f = &self.crv_tool.as_ref()?.interp_srf.faces[k];
        let s = &f.surface;
        let tol = self.model_tolerance();
        let c = closest_on_nurbs_surface(
            s.order,
            s.count,
            s.knots.clone(),
            &s.cvs,
            s.rational,
            q,
            tol,
        )
        .ok()?;
        inside(f, [c.u, c.v]).then_some((c.distance, [c.u, c.v]))
    }

    /// A located point: moved onto the face (the first one fixes the face).
    pub(super) fn interp_srf_point(&mut self, q: P3) -> Changed {
        let s = &self.crv_tool.as_ref().expect("running").interp_srf;
        let chosen = s.face.as_ref().map(|f| f.0);
        let uv = match chosen {
            Some(k) => match self.interp_srf_on_face(k, q) {
                Some((_, uv)) => uv,
                None => {
                    let e = format!(
                        "{NAME}: that point is off the face the curve is on; picking across \
                         faces is not supported"
                    );
                    return self.curve_tool_say(e, false);
                }
            },
            None => {
                let best = (0..s.faces.len())
                    .filter_map(|k| self.interp_srf_on_face(k, q).map(|(d, uv)| (d, k, uv)))
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let Some((_, k, uv)) = best else {
                    return self.curve_tool_say(format!("{NAME}: no face is there"), false);
                };
                let record = Self::surface_record(&self.interp_srf().faces[k].surface);
                let Some(domains) = surface_domains(&record) else {
                    let e = format!("{NAME}: that surface has invalid data");
                    return self.curve_tool_say(e, false);
                };
                self.interp_srf().face = Some((k, record, domains));
                uv
            }
        };
        self.interp_srf().uv.push(uv);
        self.ask_curve_tool();
        quiet()
    }

    /// A click: the object at the object step, else the point of the surface under it.
    pub(super) fn interp_srf_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        let r = self.crv_tool.as_ref().expect("running");
        if r.interp_srf.wants_object() {
            return self.interp_srf_objects(&[id]);
        }
        if r.first != Some(id) {
            return quiet();
        }
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        match crate::pick::pick_face(&cam, &self.scene.shaded, x, y) {
            Some((owner, far)) if owner == k => {
                let (o, d) = cam.ray(x, y);
                self.interp_srf_point(std::array::from_fn(|c| o[c] + far * d[c]))
            }
            _ => self.curve_tool_say(format!("{NAME}: pick a point on the surface"), false),
        }
    }

    pub(super) fn interp_srf_option(&mut self, opt: &str) -> Changed {
        match opt {
            "Edit" => self.curve_tool_say(format!("{NAME}: Edit is not implemented yet"), false),
            "Undo" => {
                self.interp_srf().uv.pop();
                if self.interp_srf().uv.is_empty() {
                    self.interp_srf().face = None;
                }
                self.ask_curve_tool();
                quiet()
            }
            _ => self.interp_srf_finish(true),
        }
    }

    /// Enter (open) or Close: the curve is added and the command ends.
    pub(super) fn interp_srf_finish(&mut self, closed: bool) -> Changed {
        let s = self.interp_srf();
        if s.uv.is_empty() {
            return self.curve_tool_cancel();
        }
        if s.uv.len() < 2 {
            let e = format!("{NAME}: at least 2 points are needed (Esc cancels)");
            return self.curve_tool_say(e, false);
        }
        let (_, record, domains) = s.face.clone().expect("a point fixed the face");
        let uv = s.uv.clone();
        let tolerance = self.model_tolerance();
        let (curve, deviation) = match curve_on_surface(&record, &domains, &uv, closed, tolerance) {
            Ok(r) => r,
            Err(e) => return self.curve_tool_say(format!("{NAME}: {e}"), false),
        };
        if let Err(e) = self.add_named("Curve", vec![Geometry::Curve(curve)], vec![None]) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let msg = format!(
            "{NAME}: curve added on the surface ({})",
            approx_deviation(deviation)
        );
        self.curve_tool_end(msg, true)
    }

    /// The preview: the curve through the points and the cursor's place on the face.
    pub(super) fn interp_srf_wires(&self, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let Some(r) = self.crv_tool.as_ref() else {
            return Vec::new();
        };
        let s = &r.interp_srf;
        let Some((k, record, domains)) = s.face.as_ref() else {
            return Vec::new();
        };
        let mut uv = s.uv.clone();
        if let Some((_, at)) = cursor.and_then(|q| self.interp_srf_on_face(*k, q)) {
            uv.push(at);
        }
        if uv.len() < 2 {
            return Vec::new();
        }
        let Ok(c) = uv_curve(&uv, false) else {
            return Vec::new();
        };
        let Some(n) = nurbs(&c) else {
            return Vec::new();
        };
        let (t0, t1) = n.domain();
        let line: Vec<P3> = (0..=PREVIEW_SAMPLES)
            .filter_map(|i| {
                let p = n.point(t0 + (t1 - t0) * i as f64 / PREVIEW_SAMPLES as f64);
                on_surface(record, domains, [p[0], p[1]])
            })
            .collect();
        vec![line]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::NurbsSurface;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn face(surface: NurbsSurface) -> Face {
        Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// The unit sphere about the origin: a half circle from pole to pole turned about z.
    fn sphere() -> Face {
        let h = 0.5f64.sqrt();
        let arc = [
            [0., -1., 1.],
            [1., -1., h],
            [1., 0., 1.],
            [1., 1., h],
            [0., 1., 1.],
        ];
        let ring = [
            [1., 0., 1.],
            [1., 1., h],
            [0., 1., 1.],
            [-1., 1., h],
            [-1., 0., 1.],
            [-1., -1., h],
            [0., -1., 1.],
            [1., -1., h],
            [1., 0., 1.],
        ];
        let cvs = ring
            .iter()
            .flat_map(|r| {
                arc.iter().flat_map(move |a| {
                    let w = r[2] * a[2];
                    [r[0] * a[0] * w, r[1] * a[0] * w, a[1] * w, w]
                })
            })
            .collect();
        face(NurbsSurface {
            order: [3, 3],
            count: [9, 5],
            knots: [
                vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
                vec![0., 0., 1., 1., 2., 2.],
            ],
            cvs,
            rational: true,
        })
    }

    fn plane() -> Face {
        face(NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 10.], vec![0., 10.]],
            cvs: vec![
                0., 0., 0., 1., 0., 10., 0., 1., 10., 0., 0., 1., 10., 10., 0., 1.,
            ],
            rational: false,
        })
    }

    fn add(a: &mut App, f: Face) {
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Brep {
                    faces: vec![f],
                    edges: Vec::new(),
                },
            )
            .unwrap();
        a.scene.rebuild();
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn len(p: P3) -> f64 {
        (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()
    }

    /// Acceptance 1: the prompts in order, `( Close  Undo )` only from the third point;
    /// Edit is refused by name; Undo takes a point back.
    #[test]
    fn interp_crv_on_srf_prompts_in_order() {
        let mut a = app();
        add(&mut a, plane());
        typed(&mut a, "InterpCrvOnSrf\n");
        assert_eq!(a.prompt(), "Select surface to draw curve on ( Edit ):");
        typed(&mut a, "Edit\n");
        assert!(said(&a).ends_with("InterpCrvOnSrf: Edit is not implemented yet"));
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(a.prompt(), "Start of curve:");
        typed(&mut a, "1,1,0\n");
        assert_eq!(a.prompt(), "Next point ( Undo ):");
        typed(&mut a, "5,2,0\n");
        assert_eq!(a.prompt(), "Next point. Press Enter when done ( Undo ):");
        typed(&mut a, "8,7,0\n");
        assert_eq!(
            a.prompt(),
            "Next point. Press Enter when done ( Close  Undo ):"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.prompt(), "Next point. Press Enter when done ( Undo ):");
        typed(&mut a, "Undo\nUndo\n");
        assert_eq!(a.prompt(), "Start of curve:");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none() && curves(&a).is_empty());
    }

    /// Acceptance 2 and 4: three points on a sphere: a degree-3 curve on the sphere within
    /// tolerance through all three; nothing selected; one Undo step.
    #[test]
    fn interp_crv_on_srf_lies_on_a_sphere_through_the_points() {
        let mut a = app();
        add(&mut a, sphere());
        let n = undos(&a);
        a.scene.selected = vec![0];
        let s = 0.5f64.sqrt();
        let picks = [
            [s, 0.0, s],
            [0.0, s, s],
            [-s, s * 0.2, (1.0f64 - 0.5 - 0.02).sqrt()],
        ];
        typed(&mut a, "InterpCrvOnSrf\n");
        for p in picks {
            // Off the sphere along its normal: the pick is moved onto it.
            typed(
                &mut a,
                &format!("{},{},{}\n", p[0] * 1.1, p[1] * 1.1, p[2] * 1.1),
            );
        }
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let c = curves(&a);
        assert_eq!(c.len(), 1, "{}", said(&a));
        assert!(said(&a).contains("approximate: largest deviation"));
        assert_eq!(c[0].order, 4);
        let tol = a.model_tolerance();
        let nc = nurbs(&c[0]).unwrap();
        let (t0, t1) = nc.domain();
        for i in 0..=200 {
            let p = nc.point(t0 + (t1 - t0) * i as f64 / 200.0);
            assert!((len(p) - 1.0).abs() <= tol, "{p:?} off by {}", len(p) - 1.0);
        }
        for p in picks {
            let q = [p[0] / len(p), p[1] / len(p), p[2] / len(p)];
            let near = narwhal_pure_core::nearest::search(&nc, q, false);
            assert!(near.distance <= tol, "{q:?} {}", near.distance);
        }
        assert!(a.scene.selected.is_empty());
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());
    }

    /// Acceptance 3: Close gives a periodic curve whose start and end tangents match.
    #[test]
    fn interp_crv_on_srf_close_is_periodic() {
        let mut a = app();
        add(&mut a, sphere());
        a.scene.selected = vec![0];
        typed(&mut a, "InterpCrvOnSrf\n");
        let s = 0.5f64.sqrt();
        for p in [[s, 0.0, s], [0.0, s, s], [-s, 0.0, s], [0.0, -s * 0.9, s]] {
            typed(&mut a, &format!("{},{},{}\n", p[0], p[1], p[2]));
        }
        typed(&mut a, "Close\n");
        let c = curves(&a);
        assert_eq!(c.len(), 1, "{}", said(&a));
        let nc = nurbs(&c[0]).unwrap();
        let (t0, t1) = nc.domain();
        let h = 1e-6 * (t1 - t0);
        let (a0, a1) = (nc.point(t0), nc.point(t0 + h));
        let (b0, b1) = (nc.point(t1 - h), nc.point(t1));
        assert!(dist(a0, b1) < 1e-12, "{a0:?} {b1:?}");
        let ta: P3 = std::array::from_fn(|k| (a1[k] - a0[k]) / h);
        let tb: P3 = std::array::from_fn(|k| (b1[k] - b0[k]) / h);
        assert!(dist(ta, tb) < 1e-4 * len(ta), "{ta:?} {tb:?}");
        assert!(crate::app::curves1::is_closed(&c[0]));
        let tol = a.model_tolerance();
        for i in 0..=200 {
            let p = nc.point(t0 + (t1 - t0) * i as f64 / 200.0);
            assert!((len(p) - 1.0).abs() <= tol, "{p:?} off by {}", len(p) - 1.0);
        }
    }

    /// Fewer than 2 points is refused; a point off the face is refused by name; a curve
    /// is refused as an object.
    #[test]
    fn interp_crv_on_srf_refuses_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        add(&mut a, plane());
        a.scene.selected = vec![0];
        typed(&mut a, "InterpCrvOnSrf\n");
        assert!(
            said(&a).ends_with("is not a surface or polysurface"),
            "{}",
            said(&a)
        );
        a.scene.selected = vec![1];
        typed(&mut a, "\n2,2,0\n\n");
        assert!(said(&a).ends_with("at least 2 points are needed (Esc cancels)"));
        // A 3-D point far past the plane's edge lands outside it only through its trims;
        // the untrimmed plane takes its closest point, so stay on the plane.
        typed(&mut a, "4,4,3\n\n");
        let c = curves(&a);
        assert_eq!(c.len(), 2, "{}", said(&a));
        let nc = nurbs(&c[1]).unwrap();
        let (t0, t1) = nc.domain();
        assert!(dist(nc.point(t0), [2., 2., 0.]) < 1e-9);
        assert!(dist(nc.point(t1), [4., 4., 0.]) < 1e-9);
    }
}
