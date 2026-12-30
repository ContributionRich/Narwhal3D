// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtendCrvOnSrf (#1559): curves lying on a surface extended along it to its boundary.
//!
//! Select the curves (several, Enter), then the surface. Each curve must lie on the surface
//! within the model tolerance, else the run is refused by name and nothing changes. In the
//! surface's parameter space each chosen end goes on straight along the curve's tangent
//! there until it meets the face's trim or the surface's domain boundary (the meeting point
//! solved on the exact trim curve). The whole is then composed onto the surface.
//!
//! The (u, v) curve of the input is fitted from its closest surface points and the result
//! on the surface is fitted to the composition within the tolerance (`mapped_fit::fit`,
//! degree at least 3), so the report says approximate with the largest measured deviation.
//! Each result replaces its input (same object, layer and attributes); all of a run are ONE
//! Undo step.
//!
//! OURS (flagged): the prompts' wording; `SubCrv` is refused as not implemented yet; closed
//! curves, polysurfaces and solids are refused by name; an end already on the boundary
//! stays where it is.
use super::*;
use crate::document::Face;
use narwhal_pure_core::evaluate_uv_pt::{point_from_uv, surface_domains};
use narwhal_pure_core::mapped_fit::{fit, Net};
use narwhal_pure_core::nearest::closest_on_nurbs_surface;
use narwhal_pure_core::nurbs_record::SurfaceRecord;

const NAME: &str = "ExtendCrvOnSrf";

/// Samples along a curve that check it lies on the surface.
const ON_SURFACE_SAMPLES: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Ends {
    #[default]
    Both,
    Start,
    End,
}

impl Ends {
    fn label(self) -> &'static str {
        match self {
            Ends::Both => "Both",
            Ends::Start => "Start",
            Ends::End => "End",
        }
    }
}

#[derive(Default)]
pub(super) struct Session {
    ends: Ends,
    /// The curves to extend (empty: at the curve step).
    curves: Vec<hd::Id>,
}

impl Session {
    pub(super) fn wants_surface(&self) -> bool {
        !self.curves.is_empty()
    }

    pub(super) fn options(&self) -> Vec<String> {
        vec![
            format!("EndToExtend={}", self.ends.label()),
            "SubCrv".into(),
        ]
    }

    pub(super) fn base_prompt(&self) -> &'static str {
        if self.curves.is_empty() {
            "Select curves to extend on the surface:"
        } else {
            "Select surface:"
        }
    }

    pub(super) fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        if opt == "SubCrv" {
            return Err(format!("{NAME}: SubCrv is not implemented yet"));
        }
        self.ends = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => match self.ends {
                Ends::Both => Ends::Start,
                Ends::Start => Ends::End,
                Ends::End => Ends::Both,
            },
            Some(v) if !v.is_empty() && "both".starts_with(v) => Ends::Both,
            Some(v) if !v.is_empty() && "start".starts_with(v) => Ends::Start,
            Some(v) if !v.is_empty() && "end".starts_with(v) => Ends::End,
            Some(_) => return Err(format!("{NAME}: EndToExtend is Start, End or Both")),
        };
        Ok(())
    }
}

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

/// How far along `d` (unit) from `p` the domain rectangle or a trim curve is met first;
/// None when nothing is met beyond `eps`.
pub(super) fn exit_distance(
    p: [f64; 2],
    d: [f64; 2],
    domains: &[[f64; 2]; 2],
    loops: &[Vec<NurbsCurve>],
    eps: f64,
) -> Option<f64> {
    let mut best = f64::INFINITY;
    for k in 0..2 {
        if d[k].abs() > 0.0 {
            for edge in domains[k] {
                let t = (edge - p[k]) / d[k];
                if t > eps {
                    best = best.min(t);
                }
            }
        }
    }
    for c in loops.iter().flatten() {
        let Some(n) = nurbs(c) else { continue };
        let (lo, hi) = n.domain();
        let parts = 64 * (c.cvs.len() / 4).max(2);
        let side = |t: f64| {
            let q = n.point(t);
            cross2([q[0] - p[0], q[1] - p[1]], d)
        };
        let at = |i: usize| lo + (hi - lo) * i as f64 / parts as f64;
        for i in 0..parts {
            let (mut a, mut b) = (at(i), at(i + 1));
            let (mut fa, fb) = (side(a), side(b));
            if fa * fb > 0.0 || (fa == 0.0 && fb == 0.0) {
                continue;
            }
            for _ in 0..80 {
                let m = 0.5 * (a + b);
                let fm = side(m);
                if (fm <= 0.0) == (fa <= 0.0) {
                    a = m;
                    fa = fm;
                } else {
                    b = m;
                }
            }
            let q = n.point(0.5 * (a + b));
            let t = (q[0] - p[0]) * d[0] + (q[1] - p[1]) * d[1];
            if t > eps {
                best = best.min(t);
            }
        }
    }
    best.is_finite().then_some(best)
}

/// Is the openNURBS knot vector clamped (each end repeated `degree` times)?
fn clamped(order: usize, knots: &[f64]) -> bool {
    let p = order - 1;
    knots.len() >= 2 * p
        && knots[..p].iter().all(|k| *k == knots[0])
        && knots[knots.len() - p..]
            .iter()
            .all(|k| *k == knots[knots.len() - 1])
}

/// The (u, v) curve (z = 0, clamped, not rational) with straight tangent extensions at the
/// chosen ends up to the boundary, as one curve: each extension is a line segment raised
/// to the curve's degree and joined at a full-multiplicity knot.
pub(super) fn extend_uv(
    c: &NurbsCurve,
    ends: Ends,
    domains: &[[f64; 2]; 2],
    loops: &[Vec<NurbsCurve>],
) -> Result<NurbsCurve, String> {
    let p = c.order - 1;
    let n = c.cvs.len() / 4;
    if p < 1 || n < 2 || c.rational || !clamped(c.order, &c.knots) {
        return Err("its parameter curve is not a clamped curve".into());
    }
    let cv = |i: usize| [c.cvs[4 * i], c.cvs[4 * i + 1]];
    let size = (domains[0][1] - domains[0][0]).max(domains[1][1] - domains[1][0]);
    let eps = 1e-9 * size;
    let (a, b) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let chord: f64 = (1..n)
        .map(|i| {
            let (x, y) = (cv(i), cv(i - 1));
            (x[0] - y[0]).hypot(x[1] - y[1])
        })
        .sum::<f64>()
        .max(eps);
    // The far point of the extension from `from` along the tangent `toward - from`'s
    // opposite at the start or its own direction at the end.
    let reach = |from: [f64; 2], back: [f64; 2]| -> Result<Option<[f64; 2]>, String> {
        let t = [from[0] - back[0], from[1] - back[1]];
        let l = t[0].hypot(t[1]);
        if l.is_nan() || l <= 0.0 {
            return Err("its tangent at an end is not defined".into());
        }
        let d = [t[0] / l, t[1] / l];
        Ok(exit_distance(from, d, domains, loops, eps)
            .map(|s| [from[0] + s * d[0], from[1] + s * d[1]]))
    };
    let mut cvs: Vec<[f64; 2]> = (0..n).map(cv).collect();
    let mut knots = c.knots.clone();
    let along = |x: [f64; 2], y: [f64; 2]| (b - a) * (x[0] - y[0]).hypot(x[1] - y[1]) / chord;
    if ends != Ends::Start {
        if let Some(far) = reach(cv(n - 1), cv(n - 2))? {
            let e = cv(n - 1);
            let span = along(far, e);
            let last = *knots.last().expect("knots");
            cvs.extend((1..=p).map(|i| {
                let s = i as f64 / p as f64;
                [e[0] + s * (far[0] - e[0]), e[1] + s * (far[1] - e[1])]
            }));
            knots.extend(std::iter::repeat_n(last + span, p));
        }
    }
    if ends != Ends::End {
        if let Some(far) = reach(cv(0), cv(1))? {
            let s0 = cv(0);
            let span = along(far, s0);
            let first = knots[0];
            let head: Vec<[f64; 2]> = (0..p)
                .map(|i| {
                    let s = i as f64 / p as f64;
                    [far[0] + s * (s0[0] - far[0]), far[1] + s * (s0[1] - far[1])]
                })
                .collect();
            cvs.splice(0..0, head);
            knots.splice(0..0, std::iter::repeat_n(first - span, p));
        }
    }
    Ok(NurbsCurve {
        order: c.order,
        knots,
        cvs: cvs.iter().flat_map(|q| [q[0], q[1], 0.0, 1.0]).collect(),
        rational: false,
    })
}

fn net_of(c: &NurbsCurve) -> Net {
    Net {
        order: [c.order, 1],
        count: [c.cvs.len() / 4, 1],
        knots: [c.knots.clone(), Vec::new()],
        cvs: c.cvs.clone(),
    }
}

fn curve_of(net: Net) -> NurbsCurve {
    NurbsCurve {
        order: net.order[0],
        knots: net.knots[0].clone(),
        cvs: net.cvs,
        rational: false,
    }
}

fn refusal(e: narwhal_pure_core::mapped_fit::Refusal) -> String {
    match e {
        narwhal_pure_core::mapped_fit::Refusal::Invalid => "has invalid data".into(),
        narwhal_pure_core::mapped_fit::Refusal::TooFine => {
            "would need too many control points".into()
        }
    }
}

/// The surface of a face, ready to evaluate and to search.
pub(super) struct OnFace<'a> {
    face: &'a Face,
    record: SurfaceRecord,
    domains: [[f64; 2]; 2],
    tolerance: f64,
}

impl<'a> OnFace<'a> {
    pub(super) fn new(face: &'a Face, record: SurfaceRecord, tolerance: f64) -> Option<Self> {
        let domains = surface_domains(&record)?;
        Some(Self {
            face,
            record,
            domains,
            tolerance,
        })
    }

    fn closest(&self, q: P3) -> Option<(f64, [f64; 2])> {
        let s = &self.face.surface;
        let c = closest_on_nurbs_surface(
            s.order,
            s.count,
            s.knots.clone(),
            &s.cvs,
            s.rational,
            q,
            self.tolerance,
        )
        .ok()?;
        Some((c.distance, [c.u, c.v]))
    }

    fn point(&self, uv: [f64; 2]) -> Option<P3> {
        let [u, v] = [0, 1].map(|d| uv[d].clamp(self.domains[d][0], self.domains[d][1]));
        point_from_uv(&self.record, u, v)
    }

    /// The (u, v) tolerance that keeps the surface within a tenth of the tolerance.
    fn uv_tolerance(&self) -> f64 {
        let s = &self.face.surface;
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for h in s.cvs.chunks_exact(4) {
            for k in 0..3 {
                let x = if s.rational { h[k] / h[3] } else { h[k] };
                lo[k] = lo[k].min(x);
                hi[k] = hi[k].max(x);
            }
        }
        let diagonal = dist(lo, hi).max(1e-12);
        let width =
            (self.domains[0][1] - self.domains[0][0]).min(self.domains[1][1] - self.domains[1][0]);
        0.1 * self.tolerance * width / diagonal
    }

    /// The curve extended on the surface and the largest deviation measured, or why not.
    pub(super) fn extend(&self, c: &NurbsCurve, ends: Ends) -> Result<(NurbsCurve, f64), String> {
        let n = nurbs(c).ok_or("has invalid data")?;
        if is_closed(c) {
            return Err("is closed; a closed curve has no end to extend".into());
        }
        let (t0, t1) = n.domain();
        for i in 0..=ON_SURFACE_SAMPLES {
            let q = n.point(t0 + (t1 - t0) * i as f64 / ON_SURFACE_SAMPLES as f64);
            match self.closest(q) {
                Some((d, _)) if d <= self.tolerance => {}
                _ => return Err("is not on the surface".into()),
            }
        }
        let to_uv = |q: P3| match self.closest(q) {
            Some((_, uv)) => [uv[0], uv[1], 0.0],
            None => [f64::NAN; 3],
        };
        let uv = fit(&net_of(c), to_uv, self.uv_tolerance()).map_err(refusal)?;
        let uv = curve_of(uv.net);
        let loops: &[Vec<NurbsCurve>] = &self.face.uv_loops;
        let longer = extend_uv(&uv, ends, &self.domains, loops)?;
        let on = |q: P3| self.point([q[0], q[1]]).unwrap_or([f64::NAN; 3]);
        let made = fit(&net_of(&longer), on, self.tolerance).map_err(refusal)?;
        Ok((curve_of(made.net), made.deviation))
    }
}

impl App {
    fn ecos(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").ecos
    }

    /// An object step answered: the curves, then the surface.
    pub(super) fn ecos_objects(&mut self, ids: &[hd::Id]) -> Changed {
        if !self.ecos().wants_surface() {
            for &id in ids {
                if !matches!(self.geometry_of(id), Some(Geometry::Curve(_))) {
                    let name = self.label_of(id);
                    let e = format!("{NAME}: '{name}' is not a curve");
                    return self.curve_tool_say(e, false);
                }
            }
            if ids.is_empty() {
                return self.curve_tool_cancel();
            }
            self.ecos().curves = ids.to_vec();
            self.scene.selected.clear();
            self.ask_curve_tool();
            return quiet();
        }
        let [id] = *ids else {
            return self.curve_tool_say(format!("{NAME}: select one surface"), false);
        };
        self.ecos_run(id)
    }

    /// The surface step's click: the object under the cursor is the surface.
    pub(super) fn ecos_click(&mut self, x: f64, y: f64) -> Option<Changed> {
        if !self.crv_tool.as_ref()?.ecos.wants_surface() {
            return None;
        }
        let k = self.pick_object(x, y)?;
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        Some(self.ecos_run(id))
    }

    pub(super) fn ecos_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        if let Err(e) = self.ecos().set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    fn ecos_run(&mut self, surface: hd::Id) -> Changed {
        let name = self.label_of(surface);
        let face = match self.geometry_of(surface) {
            Some(Geometry::Brep { faces, .. }) if faces.len() == 1 => faces[0].clone(),
            Some(Geometry::Brep { faces, .. }) if faces.len() > 1 => {
                let e = format!("{NAME}: '{name}' is a polysurface; select one surface");
                return self.curve_tool_say(e, false);
            }
            Some(Geometry::Solid(_)) => {
                let e = format!("{NAME}: '{name}' is a solid; its faces are not taken yet");
                return self.curve_tool_say(e, false);
            }
            _ => {
                let e = format!("{NAME}: '{name}' is not a surface");
                return self.curve_tool_say(e, false);
            }
        };
        let tolerance = self.model_tolerance();
        let record = Self::surface_record(&face.surface);
        let Some(on) = OnFace::new(&face, record, tolerance) else {
            return self.curve_tool_say(format!("{NAME}: '{name}' has invalid data"), false);
        };
        let (ends, ids) = {
            let s = self.ecos();
            (s.ends, s.curves.clone())
        };
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        let mut worst = 0.0f64;
        for id in &ids {
            let label = self.label_of(*id);
            let Some(Geometry::Curve(c)) = self.geometry_of(*id) else {
                return self.curve_tool_end(format!("{NAME}: '{label}' is not a curve"), false);
            };
            match on.extend(&c, ends) {
                Ok((curve, deviation)) => {
                    worst = worst.max(deviation);
                    made.push((id.0, Geometry::Curve(curve)));
                }
                Err(e) => {
                    let msg = format!("{NAME}: '{label}' {e}; nothing changed");
                    return self.curve_tool_end(msg, false);
                }
            }
        }
        let names: Vec<String> = (self.scene.doc.objects.iter())
            .filter(|o| ids.iter().any(|i| i.0 == o.id))
            .map(|o| o.id_string())
            .collect();
        let done = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let planned = made.iter().find(|(i, _)| i == id).expect("planned");
                *g = planned.1.clone();
                Ok(())
            });
        self.scene.rebuild();
        if let Err(e) = done {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let n = made.len();
        let s = if n == 1 { "" } else { "s" };
        let msg = format!(
            "{NAME}: {n} curve{s} extended on '{name}' ({})",
            approx_deviation(worst)
        );
        self.curve_tool_end(msg, true)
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

    /// The plane 0..10 by 0..10 at z 0, in its own coordinates.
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

    /// The side of the cylinder of radius 2 about z, from z 0 to 4 (seam at +x).
    fn cylinder() -> Face {
        let w = 0.5f64.sqrt();
        let ring = [
            (1., 0., 1.),
            (1., 1., w),
            (0., 1., 1.),
            (-1., 1., w),
            (-1., 0., 1.),
            (-1., -1., w),
            (0., -1., 1.),
            (1., -1., w),
            (1., 0., 1.),
        ];
        let cvs = ring
            .iter()
            .flat_map(|&(x, y, wt)| {
                [0.0, 4.0]
                    .into_iter()
                    .flat_map(move |z| [2.0 * x * wt, 2.0 * y * wt, z * wt, wt])
            })
            .collect();
        face(NurbsSurface {
            order: [3, 2],
            count: [9, 2],
            knots: [vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], vec![0., 4.]],
            cvs,
            rational: true,
        })
    }

    fn add(a: &mut App, g: Geometry) {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    fn brep(f: Face) -> Geometry {
        Geometry::Brep {
            faces: vec![f],
            edges: Vec::new(),
        }
    }

    /// The `k`th curve of the document.
    fn curve(a: &App, k: usize) -> NurbsCurve {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .nth(k)
            .expect("curve")
    }

    /// The display indices of the curves, then of the surface.
    fn picks(a: &App) -> (Vec<u32>, Vec<u32>) {
        let all = a.scene.doc.objects.iter().enumerate();
        let (c, s): (Vec<_>, Vec<_>) =
            all.partition(|(_, o)| matches!(o.geometry, Geometry::Curve(_)));
        let k = |v: Vec<(usize, _)>| v.into_iter().map(|(i, _)| i as u32).collect();
        (k(c), k(s))
    }

    fn ends(c: &NurbsCurve) -> (P3, P3) {
        let n = nurbs(c).unwrap();
        let (t0, t1) = n.domain();
        (n.point(t0), n.point(t1))
    }

    fn close(a: P3, b: P3) -> bool {
        dist(a, b) < 1e-9
    }

    /// Acceptance 1: an iso segment in the middle of a plane goes to exactly both edges;
    /// with EndToExtend=Start only its start moves. Undo restores it.
    #[test]
    fn extend_crv_on_srf_reaches_both_plane_edges() {
        let mut a = app();
        typed(&mut a, "Line\n4,5,0\n6,5,0\n");
        add(&mut a, brep(plane()));
        let n = undos(&a);
        let before = curve(&a, 0);
        let (cs, ss) = picks(&a);
        a.scene.selected = cs.clone();
        typed(&mut a, "ExtendCrvOnSrf\n");
        assert_eq!(a.prompt(), "Select surface ( EndToExtend=Both  SubCrv ):");
        a.scene.selected = ss.clone();
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let (s, e) = ends(&curve(&a, 0));
        assert!(
            close(s, [0., 5., 0.]) && close(e, [10., 5., 0.]),
            "{s:?} {e:?}"
        );
        assert!(said(&a).contains("1 curve extended on"), "{}", said(&a));
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
        // Start only.
        a.scene.selected.clear();
        typed(&mut a, "ExtendCrvOnSrf\n");
        assert_eq!(
            a.prompt(),
            "Select curves to extend on the surface ( EndToExtend=Both  SubCrv ):"
        );
        typed(&mut a, "EndToExtend=Start\n");
        a.scene.selected = cs;
        typed(&mut a, "\n");
        a.scene.selected = ss;
        typed(&mut a, "\n");
        let (s, e) = ends(&curve(&a, 0));
        assert!(
            close(s, [0., 5., 0.]) && close(e, [6., 5., 0.]),
            "{s:?} {e:?}"
        );
    }

    /// Acceptance 2: two curves on a cylinder, selected together, both reach its boundary
    /// and stay on it.
    #[test]
    fn extend_crv_on_srf_keeps_two_curves_on_a_cylinder() {
        let mut a = app();
        // A vertical line at 135 degrees from z 1 to 3, and an arc at z 2 from 30 to 60.
        let r = 2.0f64;
        let (c, s) = (135f64.to_radians().cos(), 135f64.to_radians().sin());
        typed(
            &mut a,
            &format!("Line\n{},{},1\n{},{},3\n", r * c, r * s, r * c, r * s),
        );
        let at = |deg: f64, rr: f64| [rr * deg.to_radians().cos(), rr * deg.to_radians().sin()];
        let w = 15f64.to_radians().cos();
        let (p0, p1, p2) = (at(30., r), at(45., r / w), at(60., r));
        add(
            &mut a,
            Geometry::Curve(NurbsCurve {
                order: 3,
                knots: vec![0., 0., 1., 1.],
                cvs: vec![
                    p0[0],
                    p0[1],
                    2.,
                    1.,
                    p1[0] * w,
                    p1[1] * w,
                    2. * w,
                    w,
                    p2[0],
                    p2[1],
                    2.,
                    1.,
                ],
                rational: true,
            }),
        );
        add(&mut a, brep(cylinder()));
        let (cs, ss) = picks(&a);
        a.scene.selected = cs;
        typed(&mut a, "ExtendCrvOnSrf\n");
        a.scene.selected = ss;
        typed(&mut a, "\n");
        assert!(said(&a).contains("2 curves extended on"), "{}", said(&a));
        let tol = a.model_tolerance();
        for k in 0..2 {
            let c = curve(&a, k);
            let n = nurbs(&c).unwrap();
            let (t0, t1) = n.domain();
            for i in 0..=100 {
                let p = n.point(t0 + (t1 - t0) * i as f64 / 100.0);
                assert!((p[0].hypot(p[1]) - r).abs() <= tol, "{k} {p:?}");
            }
        }
        // The line reaches the bottom and the top; the arc the seam at +x both ways.
        let (s, e) = ends(&curve(&a, 0));
        assert!(
            (s[2] - 0.0).abs() < 1e-9 && (e[2] - 4.0).abs() < 1e-9,
            "{s:?} {e:?}"
        );
        let (s, e) = ends(&curve(&a, 1));
        for q in [s, e] {
            assert!(dist(q, [2., 0., 2.]) <= tol, "{q:?}");
        }
    }

    /// Acceptance 3: a curve off the surface is refused and nothing changes; SubCrv is
    /// refused by name.
    #[test]
    fn extend_crv_on_srf_refuses_a_curve_off_the_surface() {
        let mut a = app();
        typed(&mut a, "Line\n4,5,0\n6,5,0\n");
        typed(&mut a, "Line\n4,5,1\n6,5,1\n");
        add(&mut a, brep(plane()));
        let n = undos(&a);
        let before = [curve(&a, 0), curve(&a, 1)];
        typed(&mut a, "ExtendCrvOnSrf\nSubCrv\n");
        assert!(said(&a).ends_with("ExtendCrvOnSrf: SubCrv is not implemented yet"));
        let (cs, ss) = picks(&a);
        a.scene.selected = cs;
        typed(&mut a, "\n");
        a.scene.selected = ss;
        typed(&mut a, "\n");
        assert!(
            said(&a).ends_with("is not on the surface; nothing changed"),
            "{}",
            said(&a)
        );
        assert_eq!(undos(&a), n);
        assert_eq!([curve(&a, 0), curve(&a, 1)], before);
    }

    /// A trim stops the extension on the exact trim curve.
    #[test]
    fn exit_distance_meets_the_trim() {
        let ring = |p: &[[f64; 2]]| -> Vec<NurbsCurve> {
            (0..p.len())
                .map(|k| {
                    let (a, b) = (p[k], p[(k + 1) % p.len()]);
                    crate::geom::polyline(&[[a[0], a[1], 0.0], [b[0], b[1], 0.0]])
                })
                .collect()
        };
        let domains = [[0.0, 10.0], [0.0, 10.0]];
        let loops = vec![ring(&[[0., 0.], [7., 0.], [7., 10.], [0., 10.]])];
        let t = exit_distance([5., 5.], [1., 0.], &domains, &loops, 1e-9).unwrap();
        assert!((t - 2.0).abs() < 1e-12, "{t}");
        let t = exit_distance([5., 5.], [-1., 0.], &domains, &[], 1e-9).unwrap();
        assert!((t - 5.0).abs() < 1e-12, "{t}");
    }
}
