// SPDX-License-Identifier: GPL-3.0-or-later
//! Object-selection commands the host runs itself (#1303 slice B): PlaneThroughPt,
//! ProjectToCPlane, TweenCurves and BlendCrv.
//!
//! The session (steps, options, prompts, preselection, the selection filter and every
//! message) is command_core's `object_cmds`; this module routes typed lines and clicks
//! to it, resolves the picked names against the document, builds the exact result and
//! publishes it as ONE Undo record (`History::replace`). Ported from
//! `narwhal3d/commands.py` (`PlaneThroughPtCmd`, `ProjectToCPlaneCmd`, `TweenCurvesCmd`,
//! `BlendCrvCmd`):
//!
//! * PlaneThroughPt: pure_core `plane_fit`, then the rectangle as an exact `planar_face`
//!   recipe (the surface `bridge.make_planar_srf` makes), named `Plane<n>`.
//! * ProjectToCPlane: every control point of a curve (weights kept), a point, or a mesh's
//!   vertices under the exact affine projection onto the active CPlane, named
//!   `Projection<n>` on each input's layer; surfaces, polysurfaces and solids are refused
//!   by name and kept (`bridge.project_to_cplane_geometry`).
//! * TweenCurves: MatchMethod None (control-point tween, exact NURBS) and SamplePoints
//!   (equal-arc samples, then the cubic through them); Refit is refused by name.
//! * BlendCrv: BlendStart=CurveEnd and Point mode, the exact Bezier of the lowest degree
//!   carrying the continuity; Join=Yes and BlendStart=PickPoint are refused by name.
//!
//! OURS: these commands draw no live preview in the native host yet (display only; the
//! result is unaffected).
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::object_cmds::{self as oc, ObjectClass, Request};
use narwhal_command_core::protocol::{CPlane, Context, Next, Step, StepKind};
use narwhal_host_document as hd;
use serde_json::json;

/// `_document_tolerance(ctx)` with no model: the documented default.
const TOLERANCE: f64 = 0.01;

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        geometry: true,
        upload: true,
    }
}

/// The command names this module runs (for `HOST_RUN_COMMANDS`).
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    oc::NAMES.iter().map(|(n, _)| *n).collect()
}

fn to_core(c: &NurbsCurve) -> oc::Curve {
    oc::Curve {
        order: c.order,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    }
}

fn from_core(c: oc::Curve) -> NurbsCurve {
    NurbsCurve {
        order: c.order,
        knots: c.knots,
        cvs: c.cvs,
        rational: c.rational,
    }
}

fn class(g: &Geometry) -> ObjectClass {
    match g {
        Geometry::Point(_) => ObjectClass::Point,
        Geometry::Curve(_) => ObjectClass::Curve,
        Geometry::Brep { faces, .. } if faces.len() == 1 => ObjectClass::Surface,
        Geometry::Brep { .. } => ObjectClass::Polysurface,
        Geometry::Solid(_) => ObjectClass::Solid,
        Geometry::Mesh { .. } => ObjectClass::Mesh,
        _ => ObjectClass::Other,
    }
}

/// `type(geom).__name__` for a refusal line.
fn label(g: &Geometry) -> &'static str {
    match g {
        Geometry::Brep { .. } | Geometry::Solid(_) => "Brep",
        Geometry::Instance(_) => "InstanceReference",
        Geometry::Annotation { .. } => "Annotation",
        Geometry::Point(_) => "Point",
        Geometry::Curve(_) => "NurbsCurve",
        Geometry::Mesh { .. } => "Mesh",
    }
}

fn py_g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(if v == 0.0 { 0.0 } else { v })
}

impl App {
    fn objc_cplane(&self) -> CPlane {
        let [origin, x, y, z] = self.scene.camera().cplane;
        CPlane { origin, x, y, z }
    }

    fn objc_ctx_selection(&self) -> Vec<String> {
        self.selection_names()
    }

    /// Starts one of this module's commands by name.
    pub(super) fn objc_command(&mut self, word: &str) -> Option<Changed> {
        let (name, kind) = oc::kind(word)?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let mut s = oc::Session::new(kind, &self.objc_sticky);
        let selection = self.objc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            cplane: self.objc_cplane(),
            ..Default::default()
        };
        let step = s.begin(&ctx);
        self.objc = Some(s);
        Some(self.objc_step(step))
    }

    fn objc_ask(&mut self) {
        let Some(s) = &self.objc else { return };
        let text = s.prompt();
        self.sync();
        self.hud.cmd.message(text);
    }

    fn objc_end(&mut self, msg: Option<String>, changed: bool) -> Changed {
        self.objc = None;
        if let Some(m) = msg.filter(|m| !m.is_empty()) {
            self.hud.cmd.message(m);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn objc_cancel(&mut self) -> Changed {
        let name = self
            .objc
            .as_ref()
            .map(oc::Session::name)
            .unwrap_or_default();
        self.objc_end(Some(format!("{name} cancelled")), false)
    }

    /// The kind of input the running command takes (clicks route by it).
    pub(super) fn objc_step_kind(&self) -> Option<StepKind> {
        self.objc.as_ref()?.step_kind()
    }

    fn objc_step(&mut self, step: Step) -> Changed {
        if step.clear_selection {
            self.scene.selected.clear();
        }
        match step.next {
            Next::Execute => self.objc_execute(),
            Next::Finish | Next::Done => self.objc_end(step.message, false),
            Next::Continue => {
                if let Some(m) = step.message.filter(|m| !m.is_empty()) {
                    self.hud.cmd.message(m);
                }
                self.objc_ask();
                quiet()
            }
        }
    }

    pub(super) fn objc_input(&mut self, line: &str) -> Changed {
        let selection = self.objc_ctx_selection();
        let ctx = Context {
            selection: &selection,
            cplane: self.objc_cplane(),
            ..Default::default()
        };
        let Some(s) = self.objc.as_mut() else {
            return Changed::default();
        };
        let step = s.feed_text(line, &ctx);
        self.objc_step(step)
    }

    pub(super) fn objc_click(&mut self, x: f64, y: f64) -> Changed {
        match self.objc_step_kind() {
            Some(StepKind::Objects | StepKind::ObjectsMulti) => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                if !self.scene.selected.contains(&k) {
                    self.scene.selected.push(k);
                    self.scene.selected.sort_unstable();
                }
                let name = self.scene.doc.objects[k as usize].id_string();
                let selection = self.objc_ctx_selection();
                let ctx = Context {
                    selection: &selection,
                    cplane: self.objc_cplane(),
                    ..Default::default()
                };
                let s = self.objc.as_mut().expect("running");
                let step = s.feed_pick(&name, &ctx);
                let mut c = self.objc_step(step);
                c.upload = true;
                c
            }
            Some(StepKind::Point) => match self.snapped(x, y) {
                Some(p) => self.objc_point(p.point),
                None => Changed::default(),
            },
            _ => Changed::default(),
        }
    }

    pub(super) fn objc_point(&mut self, p: P3) -> Changed {
        let Some(s) = self.objc.as_mut() else {
            return Changed::default();
        };
        match s.feed_point(p) {
            Some(step) => self.objc_step(step),
            None => Changed::default(),
        }
    }

    fn objc_execute(&mut self) -> Changed {
        let Some(s) = self.objc.as_ref() else {
            return Changed::default();
        };
        let (name, kind, filter) = (s.name(), s.kind, s.filter());
        let Some(request) = s.request() else {
            return self.objc_end(Some(format!("{name} cancelled")), false);
        };
        // The selection filter: every picked object of the wrong type is refused by name
        // (each Python `execute` does this before it builds anything).
        let picked: Vec<String> = match &request {
            Request::PlaneThroughPt { names } => names.clone(),
            Request::TweenCurves { first, second, .. } => vec![first.clone(), second.clone()],
            _ => Vec::new(),
        };
        for n in &picked {
            let c = self
                .objc_object(n)
                .map_or(ObjectClass::Missing, |o| class(&o.geometry));
            if let Some(refusal) = oc::admit(kind, filter, n, c) {
                return self.objc_end(Some(refusal), false);
            }
        }
        let result = match &request {
            Request::PlaneThroughPt { names } => self.objc_plane_through(names),
            Request::ProjectToCPlane {
                names,
                delete_input,
            } => self.objc_project(names, *delete_input),
            Request::TweenCurves { .. } => self.objc_tween(&request),
            Request::BlendCrv { .. } => self.objc_blend(&request),
        };
        match result {
            Ok(msg) => {
                oc::remember(&mut self.objc_sticky, &request);
                self.scene.selected.clear();
                self.objc_end(Some(msg), true)
            }
            Err(e) => self.objc_end(Some(e), false),
        }
    }

    fn objc_object(&self, name: &str) -> Option<&crate::document::Object> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
    }

    fn objc_layer(&self, name: &str) -> Option<hd::Id> {
        let o = self.objc_object(name)?;
        self.layer_id_of(hd::Id(o.id))
    }

    /// Adds `items` (base name, layer, geometry) and removes `remove` as ONE record.
    fn objc_publish(
        &mut self,
        items: Vec<(&str, Option<hd::Id>, Geometry)>,
        remove: &[String],
    ) -> Result<Vec<String>, String> {
        let mut attrs = Vec::new();
        let mut geometry = Vec::new();
        for (base, layer, g) in items {
            attrs.extend(self.history.named(base, [layer]));
            geometry.push(g);
        }
        let names: Vec<String> = attrs.iter().filter_map(|a| a.name.clone()).collect();
        self.history.set_new_attrs(attrs, Vec::new());
        self.history.replace(
            &mut self.scene.doc,
            remove,
            geometry,
            crate::edit::DEFAULT_COLOR,
        )?;
        self.scene.rebuild();
        Ok(names)
    }

    fn objc_plane_through(&mut self, names: &[String]) -> Result<String, String> {
        let points: Vec<P3> = names
            .iter()
            .filter_map(|n| match self.objc_object(n).map(|o| &o.geometry) {
                Some(Geometry::Point(p)) => Some(*p),
                _ => None,
            })
            .collect();
        let c = oc::plane_rectangle(&points).map_err(|e| format!("PlaneThroughPt: {e}"))?;
        let loop_ = json!([{"ctype": "polyline", "points": [c[0], c[1], c[2], c[3], c[0]]}]);
        let surface = super::exact_solid(
            "PlaneThroughPt",
            json!({"kind": "planar_face", "loops": [loop_]}),
        )?;
        let side = |a: P3, b: P3| narwhal_command_core::text::dist(a, b);
        let area = side(c[0], c[1]) * side(c[1], c[2]);
        let made = self.objc_publish(vec![("Plane", None, surface)], &[])?;
        Ok(format!(
            "Created {} (planar surface, area {})",
            made[0],
            py_g(area)
        ))
    }

    fn objc_project(&mut self, names: &[String], delete: bool) -> Result<String, String> {
        if names.is_empty() {
            return Err("ProjectToCPlane: select objects to project".into());
        }
        // Read the CPlane NOW: the viewport current when the command ends.
        let cp = self.objc_cplane();
        let m = oc::projection(cp.origin, cp.z).map_err(|e| format!("ProjectToCPlane: {e}"))?;
        let mut plan: Vec<(String, Option<hd::Id>, Geometry)> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        for name in names {
            let Some(o) = self.objc_object(name) else {
                skipped.push(format!("{name}: no such object"));
                continue;
            };
            let out = match &o.geometry {
                Geometry::Point(p) => Ok(Geometry::Point(oc::project_point(&m, *p))),
                Geometry::Curve(c) => {
                    let before = to_core(c);
                    let after = oc::Curve {
                        cvs: oc::project_cvs(&m, &before.cvs),
                        ..before.clone()
                    };
                    oc::curve_collapse(&before, &after, TOLERANCE)
                        .map(|()| Geometry::Curve(from_core(after)))
                        .map_err(|e| format!("NurbsCurve: {e}"))
                }
                Geometry::Mesh {
                    vertices,
                    triangles,
                } => Ok(Geometry::Mesh {
                    vertices: vertices.iter().map(|v| oc::project_point(&m, *v)).collect(),
                    triangles: triangles.clone(),
                }),
                g @ (Geometry::Brep { .. } | Geometry::Solid(_)) => Err(format!(
                    "{}: not implemented yet -- a singular projection invalidates its trims \
                     or solid topology",
                    label(g)
                )),
                g => Err(format!(
                    "{}: not implemented yet -- this document geometry type has not been \
                     proved safe to project",
                    label(g)
                )),
            };
            match out {
                Ok(g) => {
                    let layer = self.layer_id_of(hd::Id(o.id));
                    plan.push((name.clone(), layer, g));
                }
                Err(e) => skipped.push(format!("{name}: {e}")),
            }
        }
        if plan.is_empty() {
            return Err(format!(
                "ProjectToCPlane: nothing projected -- {}",
                skipped.join("; ")
            ));
        }
        let remove: Vec<String> = if delete {
            plan.iter().map(|(n, _, _)| n.clone()).collect()
        } else {
            Vec::new()
        };
        let count = plan.len();
        let items = plan
            .into_iter()
            .map(|(_, layer, g)| ("Projection", layer, g))
            .collect();
        self.objc_publish(items, &remove)?;
        let extra = if delete {
            "; inputs deleted"
        } else {
            "; inputs kept"
        };
        let mut message = format!("Projected {count} object(s) to the construction plane{extra}");
        if !skipped.is_empty() {
            message += &format!(
                ". Not projected ({}, kept as they were): {}",
                skipped.len(),
                skipped.join("; ")
            );
        }
        Ok(message)
    }

    fn objc_curve(&self, name: &str) -> Option<NurbsCurve> {
        match &self.objc_object(name)?.geometry {
            Geometry::Curve(c) => Some(c.clone()),
            _ => None,
        }
    }

    fn objc_tween(&mut self, r: &Request) -> Result<String, String> {
        let Request::TweenCurves {
            first,
            second,
            number,
            output_layer,
            method,
            sample_number,
            flip,
        } = r
        else {
            unreachable!()
        };
        let (Some(a), Some(b)) = (self.objc_curve(first), self.objc_curve(second)) else {
            return Err("TweenCurves: select two curves".into());
        };
        let n = number.trunc();
        if n != *number || n < 1.0 {
            return Err("TweenCurves: Number must be a whole number >= 1".into());
        }
        let err = |e: String| format!("TweenCurves: {e}");
        let curves: Vec<NurbsCurve> = match method.as_str() {
            "SamplePoints" => {
                let s = sample_number.trunc();
                if s != *sample_number {
                    return Err("TweenCurves: SampleNumber must be a whole number".into());
                }
                if !(2.0..=9999.0).contains(&s) {
                    return Err(
                        "TweenCurves: Number must be >=1 and SampleNumber must be 2..9999".into(),
                    );
                }
                oc::tween_samples(&to_core(&a), &to_core(&b), n as usize, s as usize, *flip)
                    .map_err(err)?
                    .iter()
                    .map(|row| super::curves3::interpolated(row, false))
                    .collect::<Result<_, _>>()
                    .map_err(err)?
            }
            "Refit" => {
                return Err(
                    "TweenCurves: MatchMethod=Refit is not implemented in the native host yet \
                     (nothing changed)"
                        .into(),
                )
            }
            _ => oc::tween_controls(&to_core(&a), &to_core(&b), n as usize, *flip)
                .map_err(err)?
                .into_iter()
                .map(from_core)
                .collect(),
        };
        let layer = match output_layer.as_str() {
            "StartCrv" => self.objc_layer(first),
            "EndCrv" => self.objc_layer(second),
            _ => None,
        };
        let count = curves.len();
        let items = curves
            .into_iter()
            .map(|c| ("Tween", layer, Geometry::Curve(c)))
            .collect();
        self.objc_publish(items, &[])?;
        Ok(format!(
            "Created {count} tween curve{}",
            if count != 1 { "s" } else { "" }
        ))
    }

    /// `_curve_under_pick`: the visible curve nearest `point`, refused when the pick is
    /// farther from it than 5% of its tight bounding-box diagonal.
    fn objc_curve_under_pick(&self, point: P3) -> Result<(String, NurbsCurve), String> {
        use narwhal_pure_core::{bounding_box, nearest};
        let mut best: Option<(f64, String, NurbsCurve, f64)> = None;
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            let Some(n) = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
                continue;
            };
            let p = crate::tess::sample_curve(c, 0.0);
            let closed =
                p.len() > 2 && narwhal_command_core::text::dist(p[0], p[p.len() - 1]) <= 1e-12;
            let d = nearest::search(&n, point, closed).distance;
            if !d.is_finite() {
                continue;
            }
            if best.as_ref().is_none_or(|b| d < b.0) {
                let diag = bounding_box::nurbs_curve_bounding_box(&n)
                    .map(|b| {
                        narwhal_command_core::text::dist([b[0], b[1], b[2]], [b[3], b[4], b[5]])
                    })
                    .unwrap_or(f64::INFINITY);
                best = Some((d, o.id_string(), c.clone(), diag));
            }
        }
        let Some((d, name, c, diag)) = best else {
            return Err("there is no curve to pick".into());
        };
        if d > (0.05 * diag).max(1e-9) {
            return Err(format!(
                "that point is not on a curve (nearest is {name}, {} away)",
                narwhal_pure_core::coords_message::py_format_g_prec(
                    if d == 0.0 { 0.0 } else { d },
                    10
                )
            ));
        }
        Ok((name, c))
    }

    fn objc_blend(&mut self, r: &Request) -> Result<String, String> {
        let Request::BlendCrv {
            picks,
            cont,
            flip,
            join,
            blend_start,
            ..
        } = r
        else {
            unreachable!()
        };
        if blend_start == "PickPoint" {
            return Err(
                "BlendCrv: BlendStart=PickPoint is not implemented in the native host yet \
                 (nothing changed)"
                    .into(),
            );
        }
        if *join {
            return Err(
                "BlendCrv: Join=Yes is not implemented in the native host yet (nothing changed)"
                    .into(),
            );
        }
        let err = |e: String| format!("BlendCrv: {e}");
        let (n1, c1) = self.objc_curve_under_pick(picks.first).map_err(err)?;
        let k1 = to_core(&c1);
        let end1 = oc::nearer_end_is_end(&k1, picks.first)
            .ok_or("BlendCrv: the curve cannot be evaluated")?;
        let (d0, d1) = k1.domain();
        let first = (
            &k1,
            if end1 { d1 } else { d0 },
            if end1 { 1.0 } else { -1.0 },
        );
        let conts = [cont[0].as_str(), cont[1].as_str()];
        let (pts, point_blend) = if picks.point_mode {
            (
                oc::blend(first, None, picks.second, conts, *flip).map_err(err)?,
                true,
            )
        } else {
            let (n2, c2) = self.objc_curve_under_pick(picks.second).map_err(err)?;
            let k2 = to_core(&c2);
            let end2 = oc::nearer_end_is_end(&k2, picks.second)
                .ok_or("BlendCrv: the curve cannot be evaluated")?;
            if n1 == n2 && end1 == end2 {
                return Err("BlendCrv: pick the two curves (or two different ends)".into());
            }
            let (e0, e1) = k2.domain();
            let second = (
                &k2,
                if end2 { e1 } else { e0 },
                if end2 { -1.0 } else { 1.0 },
            );
            (
                oc::blend(first, Some(second), [0.0; 3], conts, *flip).map_err(err)?,
                false,
            )
        };
        let degree = pts.len() - 1;
        let layer = self.objc_layer(&n1);
        let made = self.objc_publish(
            vec![("Blend", layer, Geometry::Curve(from_core(oc::bezier(&pts))))],
            &[],
        )?;
        Ok(format!(
            "BlendCrv: degree-{degree} {}blend -> {}",
            if point_blend { "point " } else { "" },
            made[0]
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn add(a: &mut App, g: Geometry) -> String {
        a.ensure_authority().unwrap();
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        n
    }

    fn line(a: P3, b: P3) -> Geometry {
        Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            rational: false,
        })
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::commands::refusal(&n.to_lowercase()).is_none(),
                "{n} is still refused"
            );
        }
    }

    #[cfg(feature = "exact")]
    #[test]
    fn plane_through_pt_is_one_exact_planar_face_and_one_undo() {
        let mut a = app();
        let p: Vec<String> = [
            [0.0, 0.0, 1.0],
            [4.0, 0.0, 1.0],
            [4.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
        ]
        .into_iter()
        .map(|q| add(&mut a, Geometry::Point(q)))
        .collect();
        let before = a.scene.doc.objects.len();
        typed(
            &mut a,
            &format!("PlaneThroughPt\n{}\n{}\n{}\n{}\n\n", p[0], p[1], p[2], p[3]),
        );
        assert!(last(&a).starts_with("Created Plane"), "{}", last(&a));
        assert!(
            last(&a).ends_with("(planar surface, area 12)"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), before + 1);
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(src) = &o.geometry else {
            panic!("not exact: {:?}", o.geometry)
        };
        let d = crate::exact::tessellate("t", src, 1.0).unwrap();
        assert_eq!(d.faces.len(), 1, "ONE face");
        assert_eq!(d.edges.len(), 4, "a rectangle");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), before, "one Undo step");
    }

    #[test]
    fn plane_through_pt_refuses_a_curve_by_name() {
        let mut a = app();
        let p = add(&mut a, Geometry::Point([0.0; 3]));
        let q = add(&mut a, Geometry::Point([1.0, 0.0, 0.0]));
        let c = add(&mut a, line([0.0; 3], [0.0, 1.0, 0.0]));
        let before = a.scene.doc.objects.len();
        typed(&mut a, &format!("PlaneThroughPt\n{p}\n{q}\n{c}\n\n"));
        assert_eq!(
            last(&a),
            format!("PlaneThroughPt: '{c}' is not a point object")
        );
        assert_eq!(a.scene.doc.objects.len(), before);
        // Collinear points: the plane fit's refusal.
        let r = add(&mut a, Geometry::Point([2.0, 0.0, 0.0]));
        typed(&mut a, &format!("PlaneThroughPt\n{p}\n{q}\n{r}\n\n"));
        assert_eq!(
            last(&a),
            "PlaneThroughPt: points are collinear or coincident, so no plane can be fit"
        );
    }

    #[test]
    fn project_to_cplane_flattens_curves_and_points_exactly_in_one_undo() {
        let mut a = app();
        // A rational arc lifted to z = 5 and a point at z = -2.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let arc = Geometry::Curve(NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![1.0, 0.0, 5.0, 1.0, w, w, 5.0 * w, w, 0.0, 1.0, 5.0, 1.0],
            rational: true,
        });
        let c = add(&mut a, arc);
        let p = add(&mut a, Geometry::Point([3.0, 4.0, -2.0]));
        let v = add(&mut a, line([7.0, 7.0, 0.0], [7.0, 7.0, 9.0]));
        typed(&mut a, &format!("ProjectToCPlane\n{c}\n{p}\n{v}\n\nYes\n"));
        let msg = last(&a);
        assert!(
            msg.starts_with("Projected 2 object(s) to the construction plane; inputs deleted. Not projected (1, kept as they were): "),
            "{msg}"
        );
        assert!(
            msg.contains("the curve is perpendicular to the plane"),
            "{msg}"
        );
        // The vertical line stays; the arc and point were replaced.
        assert_eq!(a.scene.doc.objects.len(), 3);
        let arc = curves(&a)
            .into_iter()
            .find(|c| c.order == 3)
            .expect("the projected arc");
        assert!(arc.rational, "weights kept");
        for h in arc.cvs.chunks_exact(4) {
            assert_eq!(h[2], 0.0, "on the Top CPlane");
        }
        assert_eq!(arc.cvs[7], w, "the middle weight is unchanged");
        assert!(a
            .scene
            .doc
            .objects
            .iter()
            .any(|o| o.geometry == Geometry::Point([3.0, 4.0, 0.0])));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
        assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == c));
        assert!(
            a.scene.doc.objects.iter().any(|o| o.id_string() == p),
            "one Undo step"
        );
    }

    #[test]
    fn tween_curves_control_point_and_sample_points() {
        let mut a = app();
        let c0 = add(&mut a, line([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]));
        let c1 = add(&mut a, line([0.0, 4.0, 0.0], [2.0, 4.0, 0.0]));
        typed(&mut a, &format!("TweenCurves\n{c0}\n{c1}\nNumber=3\n\n"));
        assert_eq!(last(&a), "Created 3 tween curves");
        let made = curves(&a);
        assert_eq!(made.len(), 5);
        assert_eq!(made[2].cvs, vec![0.0, 1.0, 0.0, 1.0, 2.0, 1.0, 0.0, 1.0]);
        assert_eq!(made[3].cvs, vec![0.0, 2.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0]);
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a).len(), 2, "one Undo step");
        // Flip, SamplePoints: a cubic through the equal-arc samples, reversed second.
        let c2 = add(&mut a, line([0.0, 4.0, 0.0], [4.0, 4.0, 0.0]));
        typed(
            &mut a,
            &format!("TweenCurves\n{c0}\n{c2}\nFlip\nMatchMethod=SamplePoints\nSampleNumber=5\n\n"),
        );
        assert_eq!(last(&a), "Created 1 tween curve");
        let t = curves(&a).pop().unwrap();
        assert_eq!(t.order, 4);
        let start = [t.cvs[0], t.cvs[1], t.cvs[2]];
        assert!(
            narwhal_command_core::text::dist(start, [2.0, 2.0, 0.0]) < 1e-12,
            "{start:?}"
        );
        // Refit is refused by name; a point is not a curve.
        typed(
            &mut a,
            &format!("TweenCurves\n{c0}\n{c1}\nMatchMethod=Refit\n\n"),
        );
        assert!(
            last(&a).contains("Refit is not implemented"),
            "{}",
            last(&a)
        );
        let p = add(&mut a, Geometry::Point([0.0; 3]));
        typed(&mut a, &format!("TweenCurves\n{c0}\n{p}\n\n"));
        assert_eq!(last(&a), "TweenCurves: select two curves");
    }

    #[test]
    fn blend_crv_curve_end_and_point_mode() {
        let mut a = app();
        add(&mut a, line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]));
        add(&mut a, line([3.0, 1.0, 0.0], [4.0, 1.0, 0.0]));
        // Picks near the first's END and the second's START; default Curvature/Curvature.
        typed(&mut a, "BlendCrv\n0.9,0,0\n3.1,1,0\n");
        assert!(
            last(&a).starts_with("BlendCrv: degree-5 blend -> Blend"),
            "{}",
            last(&a)
        );
        let b = curves(&a).pop().unwrap();
        assert_eq!((b.order, b.rational), (6, false));
        let pts: Vec<P3> = b.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
        assert_eq!(pts[0], [1.0, 0.0, 0.0]);
        assert_eq!(pts[5], [3.0, 1.0, 0.0]);
        assert_eq!(pts[1][1], 0.0, "G1 at the first end");
        assert_eq!(
            pts[2][1], 0.0,
            "G2 at the first end (a line: zero curvature)"
        );
        assert_eq!(pts[4][1], 1.0, "G1 at the second end");
        assert!(pts[4][0] < 3.0, "arrives along +x: {:?}", pts[4]);
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a).len(), 2, "one Undo step");
        // Point mode with Tangency: degree 2.
        typed(
            &mut a,
            "BlendCrv\nContinuity1=Tangency\n0.9,0,0\nPoint\n2,2,0\n",
        );
        assert!(
            last(&a).starts_with("BlendCrv: degree-2 point blend -> Blend"),
            "{}",
            last(&a)
        );
        // A pick off every curve is refused by name.
        typed(&mut a, "BlendCrv\n0,9,0\n3,1,0\n");
        assert!(
            last(&a).starts_with("BlendCrv: that point is not on a curve"),
            "{}",
            last(&a)
        );
        // Join is refused by name and changes nothing.
        let n = a.scene.doc.objects.len();
        typed(&mut a, "BlendCrv\nJoin=Yes\n0.9,0,0\n3.1,1,0\n");
        assert!(
            last(&a).contains("Join=Yes is not implemented"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), n);
    }
}
