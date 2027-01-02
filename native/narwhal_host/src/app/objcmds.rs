// SPDX-License-Identifier: GPL-3.0-or-later
//! Object-selection commands the host runs itself (#1303 slice B): PlaneThroughPt,
//! ProjectToCPlane, TweenCurves, BlendCrv and TweenSurfaces (#1217).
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
//!   (equal-arc samples, then the cubic through them); Refit (`tween.refit_tweens`, an
//!   approximation within the document tolerance, named `tween_refit_approx`).
//! * BlendCrv: BlendStart=CurveEnd / PickPoint (pure_core `plan_pick` keeps the side
//!   facing the other pick; Trim=Yes cuts the inputs exactly) and Point mode, the exact
//!   Bezier of the lowest degree carrying the continuity; Join=Yes joins the (trimmed)
//!   inputs and the blend into ONE exact curve, all in one Undo step. Edges=Yes and
//!   SubCrv start it at a surface edge or a part of a curve (`blend_ends`);
//!   ShowCurvature=Yes turns the curvature graph of the result on.
//!
//! TweenCurves previews its curves at the accept step, and a click near an end of
//! either input curve there flips the direction (as the `Flip` option). OURS: the other
//! commands draw no live preview in the native host yet (display only; the result is
//! unaffected).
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

pub(super) fn to_core(c: &NurbsCurve) -> oc::Curve {
    oc::Curve {
        order: c.order,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    }
}

pub(super) fn from_core(c: oc::Curve) -> NurbsCurve {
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
        Geometry::Points(_) => ObjectClass::PointCloud,
        _ => ObjectClass::Other,
    }
}

/// `type(geom).__name__` for a refusal line.
/// ProjectToCPlane's translated block instance: its name, layer, moved display
/// geometry and the (source, translation) copy the authority makes.
type ProjectedInstance = (String, Option<hd::Id>, Geometry, (hd::Id, [f64; 16]));

fn label(g: &Geometry) -> &'static str {
    match g {
        Geometry::Brep { .. } | Geometry::Solid(_) => "Brep",
        Geometry::Instance(_) => "InstanceReference",
        Geometry::Annotation { .. } => "Annotation",
        Geometry::Point(_) => "Point",
        Geometry::Points(_) => "PointCloud",
        Geometry::Curve(_) => "NurbsCurve",
        Geometry::Mesh { .. } => "Mesh",
        Geometry::SubD(_) => "SubD",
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
        self.post_ask(text);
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
            Some(StepKind::Point) => match self.objc_edge_point(x, y).or(self.snapped(x, y)) {
                Some(p) => self.objc_point(p.point),
                None => Changed::default(),
            },
            _ if self.objc.as_ref().is_some_and(oc::Session::tween_accepting) => {
                self.objc_tween_end_click(x, y)
            }
            _ => Changed::default(),
        }
    }

    /// TweenCurves' accept step: a click within the pick distance of an end of either
    /// input curve flips the direction; anywhere else does nothing.
    fn objc_tween_end_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(Request::TweenCurves { first, second, .. }) =
            self.objc.as_ref().and_then(oc::Session::request)
        else {
            return Changed::default();
        };
        let Some(cam) = self.view_camera(x, y) else {
            return Changed::default();
        };
        let near = [first, second]
            .iter()
            .filter_map(|n| self.objc_curve(n))
            .flat_map(|c| {
                let k = to_core(&c);
                let (t0, t1) = k.domain();
                [k.point(t0), k.point(t1)]
            })
            .flatten()
            .filter_map(|p| crate::snap::project(cam, p))
            .any(|(u, v)| (u - x).hypot(v - y) <= narwhal_host_select::SUBOBJECT_PICK_PX);
        if !near {
            return Changed::default();
        }
        let s = self.objc.as_mut().expect("running");
        if let Some(m) = s.click_endpoint() {
            self.hud.cmd.message(m);
        }
        self.objc_ask();
        quiet()
    }

    /// The live preview of a running TweenCurves at its accept step: the curves Enter
    /// would make with the current options, as display polylines (nothing when the
    /// options cannot build).
    pub(super) fn objc_preview_wires(&self) -> Vec<Vec<P3>> {
        let Some(s) = self.objc.as_ref().filter(|s| s.tween_accepting()) else {
            return Vec::new();
        };
        let Some(r) = s.request() else {
            return Vec::new();
        };
        self.objc_tween_curves(&r)
            .map(|cs| {
                cs.iter()
                    .map(|c| crate::tess::sample_curve(c, 0.0))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// BlendCrv waits for a surface edge.
    pub(super) fn objc_wants_edge(&self) -> bool {
        self.objc.as_ref().is_some_and(oc::Session::wants_edge)
    }

    /// The point under the cursor on the surface edge there, unless a snap marks one.
    fn objc_edge_point(&self, x: f64, y: f64) -> Option<crate::snap::Snapped> {
        if !self.objc_wants_edge() || self.snapped(x, y).is_some_and(|s| s.kind.is_some()) {
            return None;
        }
        let (oi, k) = self.edge_hit_at(x, y)?;
        let line = self.edge_display_line(oi, k)?;
        let cam = self.view_camera(x, y)?;
        let on = |w: &[P3]| {
            let (a, b) = (
                crate::snap::project(cam, w[0])?,
                crate::snap::project(cam, w[1])?,
            );
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l2 = (dx * dx + dy * dy).max(1e-12);
            let t = (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0);
            let d = (a.0 + t * dx - x).hypot(a.1 + t * dy - y);
            Some((d, [0, 1, 2].map(|i| w[0][i] + t * (w[1][i] - w[0][i]))))
        };
        let near = line.windows(2).filter_map(on);
        let (_, point) = near.min_by(|a, b| a.0.total_cmp(&b.0))?;
        Some(crate::snap::Snapped { point, kind: None })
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
            Request::TweenCurves { first, second, .. }
            | Request::TweenSurfaces { first, second, .. } => vec![first.clone(), second.clone()],
            _ => Vec::new(),
        };
        for n in &picked {
            // An object whose control points are selected gives those points.
            if matches!(request, Request::PlaneThroughPt { .. })
                && self
                    .objc_object(n)
                    .is_some_and(|o| self.sel_points.iter().any(|(id, _)| id == &o.id))
            {
                continue;
            }
            let c = self
                .objc_object(n)
                .map_or(ObjectClass::Missing, |o| class(&o.geometry));
            if let Some(refusal) = oc::admit(kind, filter, n, c) {
                return self.objc_end(Some(refusal), false);
            }
        }
        let kept: Vec<[u8; 16]> = self.selected_ids().iter().map(|i| i.0).collect();
        let result = match &request {
            Request::PlaneThroughPt { names } => self.objc_plane_through(names),
            Request::ProjectToCPlane {
                names,
                delete_input,
            } => self.objc_project(names, *delete_input),
            Request::TweenCurves { .. } => self.objc_tween(&request),
            Request::TweenSurfaces { .. } => self.objc_tween_surfaces(&request),
            Request::BlendCrv { show_curvature, .. } => {
                let made = self.objc_blend(&request);
                made.map(|m| {
                    if *show_curvature {
                        self.objc_graph(m)
                    } else {
                        m
                    }
                })
            }
        };
        match result {
            Ok(msg) => {
                oc::remember(&mut self.objc_sticky, &request);
                // MEASURED (mouse_qa geom_ptp_dist): today's PlaneThroughPt keeps the
                // picked points selected, so a repeat (Enter) fits them again at once.
                self.scene.selected.clear();
                if !matches!(request, Request::PlaneThroughPt { .. }) {
                    return self.objc_end(Some(msg), true);
                }
                for (k, o) in self.scene.doc.objects.iter().enumerate() {
                    if kept.contains(&o.id) {
                        self.scene.selected.push(k as _);
                    }
                }
                // `objc_publish` already rebuilt the display: no second rebuild (which
                // would clear the kept selection), only the upload.
                Changed {
                    geometry: false,
                    ..self.objc_end(Some(msg), true)
                }
            }
            Err(e) => self.objc_end(Some(e), false),
        }
    }

    /// BlendCrv's ShowCurvature: the curvature graph of the blend just made, the newest
    /// object, is turned on. Display only.
    fn objc_graph(&mut self, made: String) -> String {
        if let Some(o) = self.scene.doc.objects.last() {
            self.curv_graph_add(&[o.id_string()]);
        }
        format!("{made}; its curvature graph is on (CurvatureGraphOff turns it off)")
    }

    fn objc_object(&self, name: &str) -> Option<&crate::document::Object> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
    }

    pub(super) fn objc_layer(&self, name: &str) -> Option<hd::Id> {
        let o = self.objc_object(name)?;
        self.layer_id_of(hd::Id(o.id))
    }

    /// Adds `items` (base name, layer, geometry) and removes `remove` as ONE record.
    pub(super) fn objc_publish(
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
        let points = self
            .fit_input_points(names)
            .map_err(|e| format!("PlaneThroughPt: {e}"))?;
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
        // Block instances: copied by a translation (reference help: the insertion point
        // is projected and the instance moves with it), so the definition stays exact.
        let mut moved: Vec<ProjectedInstance> = Vec::new();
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
                Geometry::Instance(_) => {
                    let id = hd::Id(o.id);
                    let at = self
                        .history
                        .authority
                        .as_ref()
                        .and_then(|a| a.doc.object(id))
                        .and_then(|h| h.geometry.instance.as_ref())
                        .map(|i| [i.xform[3], i.xform[7], i.xform[11]]);
                    match at {
                        Some(p) => {
                            let q = oc::project_point(&m, p);
                            let t =
                                crate::geom::translation([q[0] - p[0], q[1] - p[1], q[2] - p[2]]);
                            let mut g = o.geometry.clone();
                            match crate::geom::transform(&mut g, &t) {
                                Ok(()) => {
                                    let layer = self.layer_id_of(id);
                                    moved.push((name.clone(), layer, g, (id, t)));
                                    continue;
                                }
                                Err(e) => Err(format!("InstanceReference: {e}")),
                            }
                        }
                        None => Err("InstanceReference: its placement could not be read".into()),
                    }
                }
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
        // The translated instances go first: the authority pairs the first added objects
        // with the pending copy queue, one for one.
        let copies: Vec<(hd::Id, [f64; 16])> = moved.iter().map(|m| m.3).collect();
        let plan: Vec<(String, Option<hd::Id>, Geometry)> = moved
            .into_iter()
            .map(|(n, l, g, _)| (n, l, g))
            .chain(plan)
            .collect();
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
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_copies = copies;
        }
        let published = self.objc_publish(items, &remove);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_copies.clear();
        }
        published?;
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
            output_layer,
            ..
        } = r
        else {
            unreachable!()
        };
        let curves = self.objc_tween_curves(r)?;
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

    /// The exact tween curves a TweenCurves request makes (the result and the preview).
    fn objc_tween_curves(&self, r: &Request) -> Result<Vec<NurbsCurve>, String> {
        let Request::TweenCurves {
            first,
            second,
            number,
            method,
            sample_number,
            flip,
            ..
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
            // An approximation within the document's absolute tolerance, as today's app.
            "Refit" => oc::tween_refit_approx(
                &to_core(&a),
                &to_core(&b),
                n as usize,
                super::effects_sweeps::refit_tolerance(self.history.authority.as_ref()),
                *flip,
            )
            .map_err(err)?
            .into_iter()
            .map(from_core)
            .collect(),
            _ => oc::tween_controls(&to_core(&a), &to_core(&b), n as usize, *flip)
                .map_err(err)?
                .into_iter()
                .map(from_core)
                .collect(),
        };
        Ok(curves)
    }

    /// The single untrimmed surface an object is, exactly as the document stores it.
    fn objc_surface(
        &self,
        name: &str,
    ) -> Result<narwhal_pure_core::tween_surfaces::Surface, String> {
        let o = self.objc_object(name).ok_or("no such object")?;
        let authority = self.history.authority.as_ref().ok_or("no document")?;
        let whole = authority.doc.surface_snapshot(hd::Id(o.id)).map_err(|_| {
            format!(
                "'{}' is not one untrimmed surface; trimmed surfaces and polysurfaces are not \
                 implemented yet",
                self.label_of(hd::Id(o.id))
            )
        })?;
        match hd::display::decode(&whole.archive) {
            Ok(hd::display::DisplayGeometry::Surface(s)) => {
                Ok(narwhal_pure_core::tween_surfaces::Surface {
                    order: s.order,
                    count: s.count,
                    knots: s.knots,
                    cvs: s.cvs,
                    rational: s.rational,
                })
            }
            Ok(_) => Err("the document did not give the surface".into()),
            Err(e) => Err(e.message().to_string()),
        }
    }

    /// TweenSurfaces (#1217): `number` surfaces between two untrimmed ones as ONE Undo
    /// record, by their control points or through sample points
    /// (`narwhal_pure_core::tween_surfaces`).
    fn objc_tween_surfaces(&mut self, r: &Request) -> Result<String, String> {
        use narwhal_pure_core::tween_surfaces::{
            blends_evenly, by_controls, by_samples, Refused, MAX_SAMPLES,
        };
        let Request::TweenSurfaces {
            first,
            second,
            number,
            output_layer,
            method,
            sample_number,
        } = r
        else {
            unreachable!()
        };
        let whole = |name: &str, v: f64| {
            if v.fract() == 0.0 && (1.0..=1e9).contains(&v) {
                Ok(v as usize)
            } else {
                Err(format!("TweenSurfaces: {name} must be a whole number >= 1"))
            }
        };
        if first == second {
            return Err("TweenSurfaces: select two different surfaces".into());
        }
        let n = whole("Number", *number)?;
        let err = |e: String| format!("TweenSurfaces: {e}");
        let (a, b) = (
            self.objc_surface(first).map_err(err)?,
            self.objc_surface(second).map_err(err)?,
        );
        let sampled = method == "SamplePoints";
        let made = if sampled {
            by_samples(&a, &b, n, whole("SampleNumber", *sample_number)?)
        } else {
            by_controls(&a, &b, n)
        }
        .map_err(|e| {
            err(match e {
                Refused::Invalid | Refused::Number => "a surface has invalid data".into(),
                Refused::Degree([a, b]) => format!(
                    "the surfaces have degrees {} x {} and {} x {}; use MatchMethod=SamplePoints",
                    a[0], a[1], b[0], b[1]
                ),
                Refused::Samples(least) => {
                    format!("SampleNumber must be {least}..{MAX_SAMPLES} for these surfaces")
                }
                Refused::TooLarge => "the result would be too large".into(),
            })
        })?;
        let uneven = !sampled && blends_evenly(&a, &b) == Ok(false);
        let layer = match output_layer.as_str() {
            "StartSrf" => self.objc_layer(first),
            "EndSrf" => self.objc_layer(second),
            _ => None,
        };
        let items = made
            .into_iter()
            .map(|s| {
                let surface = crate::document::NurbsSurface {
                    order: s.order,
                    count: s.count,
                    knots: s.knots,
                    cvs: s.cvs,
                    rational: s.rational,
                };
                let face = crate::document::Face {
                    planar: false,
                    surface,
                    outer_loop: Vec::new(),
                    inner_loops: Vec::new(),
                    uv_loops: Vec::new(),
                };
                let (faces, edges) = (vec![face], Vec::new());
                ("Tween", layer, Geometry::Brep { faces, edges })
            })
            .collect();
        self.objc_publish(items, &[])?;
        Ok(format!(
            "Created {n} tween surface{}{}",
            if n != 1 { "s" } else { "" },
            if sampled {
                "; approximate between the sample points"
            } else if uneven {
                "; blended by control points and weights; not an even point-by-point blend \
                 because the weights differ (MatchMethod=SamplePoints blends points)"
            } else {
                ""
            }
        ))
    }

    /// `_curve_under_pick`: the visible curve nearest `point`, refused when the pick is
    /// farther from it than 5% of its tight bounding-box diagonal.
    pub(super) fn objc_curve_under_pick(&self, point: P3) -> Result<(String, NurbsCurve), String> {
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

    /// The exact closest parameter of `c` to `p` and the point and first derivative
    /// there (`nearest.closest_point_on_curve` + `DerivativeAt(t, 1)`).
    pub(super) fn objc_closest(c: &NurbsCurve, p: P3) -> Result<(f64, P3, P3), String> {
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .ok_or("BlendCrv: the curve cannot be evaluated")?;
        let s = crate::tess::sample_curve(c, 0.0);
        let closed = s.len() > 2 && narwhal_command_core::text::dist(s[0], s[s.len() - 1]) <= 1e-12;
        let t = narwhal_pure_core::nearest::search(&n, p, closed).t;
        let d =
            oc::derivatives(&to_core(c), t, 1).ok_or("BlendCrv: the curve cannot be evaluated")?;
        Ok((t, d[0], d[1]))
    }

    pub(super) fn objc_locked(&self, name: &str) -> bool {
        self.objc_object(name)
            .is_some_and(|o| self.scene.doc.locked.contains(&o.id))
    }

    /// Publishes ONE joined curve (its exact archive) replacing `remove`.
    pub(super) fn objc_publish_joined(
        &mut self,
        joined: (Geometry, std::sync::Arc<[u8]>),
        layer: Option<hd::Id>,
        remove: &[String],
    ) -> Result<String, String> {
        let (shown, archive) = joined;
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let out = self.objc_publish(vec![("Curve", layer, shown)], remove);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        Ok(out?.remove(0))
    }

    fn objc_blend(&mut self, r: &Request) -> Result<String, String> {
        let Request::BlendCrv {
            picks,
            cont,
            flip,
            trim,
            join,
            blend_start,
            ..
        } = r
        else {
            unreachable!()
        };
        if picks.from != [oc::BlendFrom::Curve; 2] {
            return self.blend_from_ends(r);
        }
        let err = |e: String| format!("BlendCrv: {e}");
        let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
        let conts = [cont[0].as_str(), cont[1].as_str()];
        let pick_point = blend_start == "PickPoint";
        let (n1, c1) = self.objc_curve_under_pick(picks.first).map_err(err)?;
        let k1 = to_core(&c1);
        let (d0, d1) = k1.domain();
        let locked = |_: &Self, n: &str| {
            format!("BlendCrv: {n} is locked and cannot be trimmed or joined (nothing changed)")
        };
        let bezier = |pts: &[P3]| from_core(oc::bezier(pts));
        if picks.point_mode {
            let target = picks.second;
            let (t1, sign1, plan) = if pick_point {
                let (t, p, tan) = Self::objc_closest(&c1, picks.first)?;
                let (lo, hi, sign, needs) =
                    narwhal_pure_core::blend_crv::plan_pick_pure(d0, d1, t, p, tan, target)
                        .map_err(|rc| format!("BlendCrv: invalid PickPoint input ({rc})"))?;
                (t, sign, Some((lo, hi, needs)))
            } else {
                let end1 = oc::nearer_end_is_end(&k1, picks.first)
                    .ok_or("BlendCrv: the curve cannot be evaluated")?;
                (
                    if end1 { d1 } else { d0 },
                    if end1 { 1.0 } else { -1.0 },
                    None,
                )
            };
            let pts = oc::blend((&k1, t1, sign1), None, target, conts, *flip).map_err(err)?;
            let degree = pts.len() - 1;
            let crv = bezier(&pts);
            let needs1 = plan.is_some_and(|p| p.2);
            if (*join || (*trim && needs1)) && self.objc_locked(&n1) {
                return Err(locked(self, &n1));
            }
            let kept1 = match plan {
                Some((lo, hi, true)) if *trim => super::effects_curves::cut(&c1, lo, hi)
                    .map_err(|_| "BlendCrv: could not trim the input curve (nothing changed)")?,
                _ => c1.clone(),
            };
            let layer = self.objc_layer(&n1);
            if *join {
                let Some(j) = super::effects_curves::join_all(&[kept1, crv], tol)? else {
                    return Err(
                        "BlendCrv: the blend did not join to the curve (nothing changed)".into(),
                    );
                };
                let new = self.objc_publish_joined(j, layer, std::slice::from_ref(&n1))?;
                return Ok(format!(
                    "BlendCrv: degree-{degree} point blend, joined -> {new}"
                ));
            }
            let trimmed = *trim && needs1;
            let mut items = Vec::new();
            let mut removes = Vec::new();
            if trimmed {
                items.push(("Curve", layer, Geometry::Curve(kept1)));
                removes.push(n1.clone());
            }
            items.push(("Blend", layer, Geometry::Curve(crv)));
            let made = self.objc_publish(items, &removes)?;
            return Ok(format!(
                "BlendCrv: degree-{degree} point blend -> {}{}",
                made.last().cloned().unwrap_or_default(),
                if trimmed { " (input trimmed)" } else { "" }
            ));
        }
        let (n2, c2) = self.objc_curve_under_pick(picks.second).map_err(err)?;
        let k2 = to_core(&c2);
        let (e0, e1) = k2.domain();
        let same = n1.eq_ignore_ascii_case(&n2);
        if pick_point {
            let (t1, p1, tan1) = Self::objc_closest(&c1, picks.first)?;
            let (t2, p2, tan2) = Self::objc_closest(&c2, picks.second)?;
            let bad = |rc: i32| format!("BlendCrv: invalid PickPoint input ({rc})");
            use narwhal_pure_core::blend_crv as bc;
            if same {
                let (lo, hi, s1, s2, needs) =
                    bc::plan_same_curve_pick_pure(d0, d1, t1, t2).map_err(bad)?;
                let pts = oc::blend((&k1, t1, s1), Some((&k1, t2, s2)), [0.0; 3], conts, *flip)
                    .map_err(err)?;
                let degree = pts.len() - 1;
                let crv = bezier(&pts);
                if (*join || (*trim && needs)) && self.objc_locked(&n1) {
                    return Err(locked(self, &n1));
                }
                let kept = if *trim && needs {
                    super::effects_curves::cut(&c1, lo, hi)
                        .map_err(|_| "BlendCrv: could not trim the input curve (nothing changed)")?
                } else {
                    c1.clone()
                };
                let layer = self.objc_layer(&n1);
                if *join {
                    let Some(j) = super::effects_curves::join_all(&[kept, crv], tol)? else {
                        return Err(
                            "BlendCrv: the blend did not join to the curve (nothing changed)"
                                .into(),
                        );
                    };
                    let new = self.objc_publish_joined(j, layer, std::slice::from_ref(&n1))?;
                    return Ok(format!("BlendCrv: degree-{degree} blend, joined -> {new}"));
                }
                let trimmed = *trim && needs;
                let mut items = Vec::new();
                let mut removes = Vec::new();
                if trimmed {
                    items.push(("Curve", layer, Geometry::Curve(kept)));
                    removes.push(n1.clone());
                }
                items.push(("Blend", layer, Geometry::Curve(crv)));
                let made = self.objc_publish(items, &removes)?;
                return Ok(format!(
                    "BlendCrv: degree-{degree} blend -> {}{}",
                    made.last().cloned().unwrap_or_default(),
                    if trimmed { " (input trimmed)" } else { "" }
                ));
            }
            let (lo1, hi1, s1, needs1) =
                bc::plan_pick_pure(d0, d1, t1, p1, tan1, p2).map_err(bad)?;
            let (lo2, hi2, out2, needs2) =
                bc::plan_pick_pure(e0, e1, t2, p2, tan2, p1).map_err(bad)?;
            let pts = oc::blend(
                (&k1, t1, s1),
                Some((&k2, t2, -out2)),
                [0.0; 3],
                conts,
                *flip,
            )
            .map_err(err)?;
            let degree = pts.len() - 1;
            let crv = bezier(&pts);
            if (*join || (*trim && needs1)) && self.objc_locked(&n1) {
                return Err(locked(self, &n1));
            }
            if (*join || (*trim && needs2)) && self.objc_locked(&n2) {
                return Err(locked(self, &n2));
            }
            let cut = |c: &NurbsCurve, lo, hi, needs: bool| {
                if *trim && needs {
                    super::effects_curves::cut(c, lo, hi).map_err(|_| {
                        "BlendCrv: could not trim the input curves (nothing changed)".to_string()
                    })
                } else {
                    Ok(c.clone())
                }
            };
            let kept1 = cut(&c1, lo1, hi1, needs1)?;
            let kept2 = cut(&c2, lo2, hi2, needs2)?;
            let (layer1, layer2) = (self.objc_layer(&n1), self.objc_layer(&n2));
            if *join {
                let Some(j) = super::effects_curves::join_all(&[kept1, crv, kept2], tol)? else {
                    return Err(
                        "BlendCrv: the blend did not join to the curves (nothing changed)".into(),
                    );
                };
                let new = self.objc_publish_joined(j, layer1, &[n1, n2])?;
                return Ok(format!("BlendCrv: degree-{degree} blend, joined -> {new}"));
            }
            let mut items = Vec::new();
            let mut removes = Vec::new();
            if *trim && needs1 {
                items.push(("Curve", layer1, Geometry::Curve(kept1)));
                removes.push(n1.clone());
            }
            if *trim && needs2 {
                items.push(("Curve", layer2, Geometry::Curve(kept2)));
                removes.push(n2.clone());
            }
            items.push(("Blend", layer1, Geometry::Curve(crv)));
            let trimmed = !removes.is_empty();
            let made = self.objc_publish(items, &removes)?;
            return Ok(format!(
                "BlendCrv: degree-{degree} blend -> {}{}",
                made.last().cloned().unwrap_or_default(),
                if trimmed { " (inputs trimmed)" } else { "" }
            ));
        }
        // BlendStart=CurveEnd: each pick chooses its curve's nearer end.
        let end1 = oc::nearer_end_is_end(&k1, picks.first)
            .ok_or("BlendCrv: the curve cannot be evaluated")?;
        let end2 = oc::nearer_end_is_end(&k2, picks.second)
            .ok_or("BlendCrv: the curve cannot be evaluated")?;
        if same && end1 == end2 {
            return Err("BlendCrv: pick the two curves (or two different ends)".into());
        }
        let first = (
            &k1,
            if end1 { d1 } else { d0 },
            if end1 { 1.0 } else { -1.0 },
        );
        let second = (
            &k2,
            if end2 { e1 } else { e0 },
            if end2 { -1.0 } else { 1.0 },
        );
        let pts = oc::blend(first, Some(second), [0.0; 3], conts, *flip).map_err(err)?;
        let degree = pts.len() - 1;
        let crv = bezier(&pts);
        let layer = self.objc_layer(&n1);
        if *join {
            let mut parts = vec![c1.clone(), crv];
            let mut removes = vec![n1.clone()];
            if !same {
                parts.push(c2.clone());
                removes.push(n2.clone());
            }
            let Some(j) = super::effects_curves::join_all(&parts, tol)? else {
                return Err(
                    "BlendCrv: the blend did not join to the curves (nothing changed)".into(),
                );
            };
            let new = self.objc_publish_joined(j, layer, &removes)?;
            return Ok(format!("BlendCrv: degree-{degree} blend, joined -> {new}"));
        }
        let made = self.objc_publish(vec![("Blend", layer, Geometry::Curve(crv))], &[])?;
        Ok(format!("BlendCrv: degree-{degree} blend -> {}", made[0]))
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

    /// Reference help: "point objects, control points, mesh vertices, or a point cloud".
    #[cfg(feature = "exact")]
    #[test]
    fn plane_through_pt_takes_point_clouds_mesh_vertices_and_control_points() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let cloud = vec![
            [0.0, 0.0, 1.0],
            [4.0, 0.0, 1.0],
            [4.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
        ];
        let archive = narwhal_host_document::build::point_cloud(&cloud, None, None).unwrap();
        a.history.authority.as_mut().unwrap().pending_archives = vec![archive].into();
        a.history
            .replace(&mut a.scene.doc, &[], vec![Geometry::Points(cloud)], [0; 4])
            .unwrap();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .pending_archives
            .clear();
        a.sync();
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "PlaneThroughPt\n");
        assert!(
            last(&a).ends_with("(planar surface, area 12)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        // Mesh vertices: a flat MeshPlane 5 x 2.
        typed(&mut a, "MeshPlane\nXCount=2\nYCount=2\n0,0,0\n5,2,0\n");
        let mesh = a.scene.doc.objects.len() - 1;
        assert!(matches!(
            a.scene.doc.objects[mesh].geometry,
            Geometry::Mesh { .. }
        ));
        a.scene.selected = vec![mesh as u32];
        a.sync();
        typed(&mut a, "PlaneThroughPt\n");
        assert!(
            last(&a).ends_with("(planar surface, area 10)"),
            "{}",
            last(&a)
        );
        // Control points of a closed polyline 2 x 3.
        typed(&mut a, "Polyline\n0,0,5\n2,0,5\n2,3,5\n0,3,5\nClose\n");
        let k = a.scene.doc.objects.len() - 1;
        let pid = a.scene.doc.objects[k].id;
        a.scene.selected = vec![k as u32];
        a.sync();
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sel_points = (0..4).map(|i| (pid, i)).collect();
        let n = a.scene.doc.objects.len();
        typed(&mut a, "PlaneThroughPt\n");
        assert!(
            last(&a).ends_with("(planar surface, area 6)"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), n + 1);
    }

    /// MEASURED in today's app (mouse_qa geom_ptp_dist): points (0,0,0) (10,1,0)
    /// (9,8,2) (1,7,-1) (5,3,1), SelPt, PlaneThroughPt, Enter -> "Created Plane1
    /// (planar surface, area 89.4748)", and the repeat makes Plane2 from the still
    /// selected points.
    #[cfg(feature = "exact")]
    #[test]
    fn plane_through_pt_matches_today_and_repeats_on_the_kept_selection() {
        let mut a = app();
        for q in [
            [0.0, 0.0, 0.0],
            [10.0, 1.0, 0.0],
            [9.0, 8.0, 2.0],
            [1.0, 7.0, -1.0],
            [5.0, 3.0, 1.0],
        ] {
            add(&mut a, Geometry::Point(q));
        }
        typed(&mut a, "SelPt\nPlaneThroughPt\n");
        assert!(
            last(&a).ends_with("(planar surface, area 89.4748)"),
            "{}",
            last(&a)
        );
        let before = a.scene.doc.objects.len();
        assert_eq!(a.scene.selected.len(), 5, "the points stay selected");
        typed(&mut a, "\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            before + 1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(
            last(&a).ends_with("(planar surface, area 89.4748)"),
            "{}",
            last(&a)
        );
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

    /// Reference help (ProjectToCPlane): a block instance's insertion point is projected
    /// and the instance moves with it -- a copy of the SAME definition, translated only.
    #[test]
    fn project_to_cplane_moves_a_block_instance_by_its_insertion_point() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        a.ensure_authority().unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let plane = hd::annotation::AnnotationPlane::WORLD_XY;
        let block = auth
            .step("Block", |t| {
                let p = t.add_text("inside", None, &plane)?;
                Ok(t.create_block("Tag", [9., 8., 5.], &[p])?.1)
            })
            .unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let v = add(&mut a, line([1.0, 1.0, 3.0], [2.0, 1.0, 4.0]));
        let b = block.to_uuid_string();
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, &format!("ProjectToCPlane\n{b}\n{v}\n\nNo\n"));
        let msg = last(&a);
        assert!(msg.starts_with("Projected 2 object(s)"), "{msg}");
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.undo_count(), n + 1, "one Undo step");
        let old = doc
            .object(block)
            .unwrap()
            .geometry
            .instance
            .clone()
            .unwrap();
        let copies: Vec<hd::Instance> = doc
            .objects()
            .filter(|o| o.id != block)
            .filter_map(|o| o.geometry.instance.clone())
            .collect();
        assert_eq!(copies.len(), 1, "{msg}");
        let new = &copies[0];
        assert_eq!(new.definition, old.definition, "the same definition");
        assert_eq!([new.xform[3], new.xform[7], new.xform[11]], [9.0, 8.0, 0.0]);
        let mut shifted = old.xform;
        shifted[11] -= 5.0;
        assert_eq!(new.xform, shifted, "translated only, by -5 in z");
        assert_eq!(a.scene.doc.objects.len(), 4, "inputs kept");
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
        // Refit: a cubic refitted within the document tolerance, halfway between a line
        // and a bent quadratic (y = 4 at the ends, 6 in the middle).
        let bent = add(
            &mut a,
            Geometry::Curve(NurbsCurve {
                order: 3,
                knots: vec![0.0, 0.0, 1.0, 1.0],
                cvs: vec![0.0, 4.0, 0.0, 1.0, 1.0, 8.0, 0.0, 1.0, 2.0, 4.0, 0.0, 1.0],
                rational: false,
            }),
        );
        let before = curves(&a).len();
        typed(
            &mut a,
            &format!("TweenCurves\n{c0}\n{bent}\nMatchMethod=Refit\n\n"),
        );
        assert_eq!(last(&a), "Created 1 tween curve");
        let t = curves(&a).pop().unwrap();
        assert_eq!(curves(&a).len(), before + 1);
        assert_eq!((t.order, t.rational), (4, false));
        let k = oc::Curve {
            order: t.order,
            knots: t.knots.clone(),
            cvs: t.cvs.clone(),
            rational: false,
        };
        let (t0, t1) = k.domain();
        let (s, e) = (k.point(t0).unwrap(), k.point(t1).unwrap());
        assert!(
            narwhal_command_core::text::dist(s, [0.0, 2.0, 0.0]) < 1e-9,
            "{s:?}"
        );
        assert!(
            narwhal_command_core::text::dist(e, [2.0, 2.0, 0.0]) < 1e-9,
            "{e:?}"
        );
        let mid = k.point((t0 + t1) / 2.0).unwrap();
        assert!(
            (mid[1] - 3.0).abs() < 0.05,
            "bulges toward the bent curve: {mid:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a).len(), before, "one Undo step");
        // A point is not a curve.
        let p = add(&mut a, Geometry::Point([0.0; 3]));
        typed(&mut a, &format!("TweenCurves\n{c0}\n{p}\n\n"));
        assert_eq!(last(&a), "TweenCurves: select two curves");
    }

    /// Help: at the accept step a preview of the tweens is shown, and clicking a curve
    /// endpoint changes the direction (the preview follows each click).
    #[test]
    fn tween_curves_previews_and_an_end_click_flips() {
        let mut a = app();
        let c0 = add(&mut a, line([0.0, 0.0, 0.0], [20.0, 0.0, 0.0]));
        let c1 = add(&mut a, line([0.0, 40.0, 0.0], [20.0, 40.0, 0.0]));
        assert!(a.objc_preview_wires().is_empty());
        typed(&mut a, &format!("TweenCurves\n{c0}\n{c1}\nNumber=3\n"));
        let wires = a.objc_preview_wires();
        assert_eq!(wires.len(), 3, "preview count = Number");
        let start = |w: &[Vec<P3>]| w[1][0];
        assert!(narwhal_command_core::text::dist(start(&wires), [0.0, 20.0, 0.0]) < 1e-9);
        // A click away from every end does nothing.
        let far = crate::snap::project(a.scene.camera(), [10.0, 10.0, 0.0]).unwrap();
        a.click(far.0, far.1);
        assert_eq!(a.objc_preview_wires(), wires);
        // A click on an end of the first curve flips the second: the middle tween now
        // starts halfway between (0,0) and (20,40).
        let end = crate::snap::project(a.scene.camera(), [0.0, 0.0, 0.0]).unwrap();
        a.click(end.0, end.1);
        let said = a.hud.cmd.transcript();
        assert!(
            said.iter()
                .rev()
                .take(2)
                .any(|l| l == "TweenCurves: Flip=Yes"),
            "{said:?}"
        );
        let flipped = a.objc_preview_wires();
        assert!(
            narwhal_command_core::text::dist(start(&flipped), [10.0, 20.0, 0.0]) < 1e-9,
            "{:?}",
            start(&flipped)
        );
        a.click(end.0, end.1);
        assert_eq!(a.objc_preview_wires(), wires, "a second click flips back");
        a.click(end.0, end.1);
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Created 3 tween curves");
        assert!(a.objc_preview_wires().is_empty(), "no preview after Enter");
        let t = &curves(&a)[3];
        assert_eq!(
            &t.cvs[..3],
            &[10.0, 20.0, 0.0],
            "the flip reached the result"
        );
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
        // Join=Yes: the two lines and the blend become ONE exact curve, one Undo step.
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Undo\n");
        let n0 = a.scene.doc.objects.len();
        assert_eq!(n0, n - 1);
        typed(
            &mut a,
            "BlendCrv\nContinuity1=Curvature\nJoin=Yes\n0.9,0,0\n3.1,1,0\n",
        );
        assert!(
            last(&a).starts_with("BlendCrv: degree-5 blend, joined -> "),
            "{}",
            last(&a)
        );
        assert_eq!(
            a.scene.doc.objects.len(),
            n0 - 1,
            "two inputs out, one joined in"
        );
        let j = curves(&a).pop().unwrap();
        let p = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        let ends = [p(&j.cvs[..4]), p(&j.cvs[j.cvs.len() - 4..])];
        assert!(
            ends.contains(&[0.0, 0.0, 0.0]) && ends.contains(&[4.0, 1.0, 0.0]),
            "{ends:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n0, "one Undo step");
    }

    /// BlendStart=PickPoint: the blend starts at the picked points, each curve keeps the
    /// side facing the other pick; Trim=Yes cuts both exactly; Join=Yes joins all three.
    #[test]
    fn blend_crv_pick_point_trim_and_join() {
        let mut a = app();
        add(&mut a, line([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]));
        add(&mut a, line([6.0, 2.0, 0.0], [6.0, 6.0, 0.0]));
        typed(
            &mut a,
            "BlendCrv\nBlendStart=PickPoint\nTrim=Yes\n2,0,0\n6,4,0\n",
        );
        assert!(
            last(&a).starts_with("BlendCrv: degree-5 blend -> Blend")
                && last(&a).ends_with(" (inputs trimmed)"),
            "{}",
            last(&a)
        );
        let all = curves(&a);
        assert_eq!(all.len(), 3);
        let p = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        let ends = |c: &NurbsCurve| (p(&c.cvs[..4]), p(&c.cvs[c.cvs.len() - 4..]));
        let found = |s: P3, e: P3| {
            all.iter().any(|c| {
                let (a, b) = ends(c);
                narwhal_command_core::text::dist(a, s) < 1e-9
                    && narwhal_command_core::text::dist(b, e) < 1e-9
            })
        };
        assert!(
            found([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            "first kept toward the pick"
        );
        assert!(
            found([6.0, 4.0, 0.0], [6.0, 6.0, 0.0]),
            "second kept away from it"
        );
        assert!(
            found([2.0, 0.0, 0.0], [6.0, 4.0, 0.0]),
            "the blend joins the picks"
        );
        let blend = all
            .iter()
            .find(|c| ends(c) == ([2.0, 0.0, 0.0], [6.0, 4.0, 0.0]))
            .unwrap();
        let q: Vec<P3> = blend.cvs.chunks_exact(4).map(p).collect();
        assert!(q[1][0] > 2.0 && q[1][1] == 0.0, "leaves along +x: {q:?}");
        let pen = q[q.len() - 2];
        assert!(
            pen[0] == 6.0 && pen[1] < 4.0,
            "arrives along +y into the kept side: {q:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a).len(), 2, "one Undo step");
        typed(
            &mut a,
            "BlendCrv\nBlendStart=PickPoint\nTrim=Yes\nJoin=Yes\n2,0,0\n6,4,0\n",
        );
        assert!(
            last(&a).starts_with("BlendCrv: degree-5 blend, joined -> "),
            "{}",
            last(&a)
        );
        let all = curves(&a);
        assert_eq!(all.len(), 1);
        let (s, e) = ends(&all[0]);
        let mut got = [s, e];
        got.sort_by(|x, y| x[0].total_cmp(&y[0]));
        assert!(
            narwhal_command_core::text::dist(got[0], [0.0; 3]) < 1e-9,
            "{got:?}"
        );
        assert!(
            narwhal_command_core::text::dist(got[1], [6.0, 6.0, 0.0]) < 1e-9,
            "{got:?}"
        );
    }

    /// #1217: two surfaces, 4 x 3 at height 0 and 8, on layers of their own.
    fn two_surfaces(a: &mut App, second: [usize; 2]) -> [String; 2] {
        a.ensure_authority().unwrap();
        for (z, count) in [(0.0, [2, 2]), (8.0, second)] {
            let knots = count.map(|n| (0..n).map(|k| k as f64 / (n - 1) as f64).collect());
            let cvs = (0..count[0])
                .flat_map(|i| (0..count[1]).map(move |j| (i, j)))
                .flat_map(|(i, j)| {
                    let at = |k: usize, d: usize| k as f64 / (count[d] - 1) as f64;
                    [4.0 * at(i, 0), 3.0 * at(j, 1), z, 1.0]
                })
                .collect();
            let surface = crate::document::NurbsSurface {
                order: [2, 2],
                count,
                knots,
                cvs,
                rational: false,
            };
            let face = crate::document::Face {
                surface,
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            };
            let (faces, edges) = (vec![face], Vec::new());
            let authority = a.history.authority.as_mut().unwrap();
            let layer = hd::Layer {
                id: hd::Id::new_random(),
                name: format!("At {z}"),
                ..authority.doc.layers()[0].clone()
            };
            let layer = authority.step("Layer", |t| t.add_layer(layer)).unwrap();
            authority.set_current_layer(layer).unwrap();
            a.history
                .add(&mut a.scene.doc, Geometry::Brep { faces, edges })
                .unwrap();
        }
        a.scene.rebuild();
        a.scene.selected.clear();
        [0, 1].map(|k| a.scene.doc.objects[k].id_string())
    }

    fn surface_of(a: &App, k: usize) -> narwhal_pure_core::tween_surfaces::Surface {
        a.objc_surface(&a.scene.doc.objects[k].id_string()).unwrap()
    }

    fn heights(a: &App) -> Vec<f64> {
        (2..a.scene.doc.objects.len())
            .map(|k| {
                let s = surface_of(a, k);
                assert_eq!(s.order, [2, 2]);
                assert!(s.cvs.chunks(4).all(|p| p[2] == s.cvs[2]), "level");
                s.cvs[2]
            })
            .collect()
    }

    /// #1217: three surfaces at quarter distances in one Undo step, on the asked layer.
    #[test]
    fn tween_surfaces_makes_the_asked_number_in_one_undo() {
        let mut a = app();
        let [s0, s1] = two_surfaces(&mut a, [2, 2]);
        let inputs = [surface_of(&a, 0), surface_of(&a, 1)];
        typed(&mut a, &format!("TweenSurfaces\n{s0}\n{s1}\nNumber=3\n\n"));
        assert_eq!(last(&a), "Created 3 tween surfaces");
        assert_eq!(heights(&a), [2.0, 4.0, 6.0]);
        assert_eq!([surface_of(&a, 0), surface_of(&a, 1)], inputs);
        let layer = |a: &App, k: usize| a.objc_layer(&a.scene.doc.objects[k].id_string());
        assert_eq!(layer(&a, 2), layer(&a, 1), "the current layer");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        // Selected first; on the first surface's layer; surfaces of unlike knots.
        let mut a = app();
        let [s0, s1] = two_surfaces(&mut a, [4, 3]);
        a.scene.selected = vec![0, 1];
        typed(&mut a, "TweenSurfaces\nOutputLayer=StartSrf\n\n");
        assert_eq!(last(&a), "Created 1 tween surface");
        assert_eq!(heights(&a), [4.0]);
        assert_eq!(surface_of(&a, 2).count, [4, 3]);
        assert_eq!(layer(&a, 2), layer(&a, 0));
        assert_ne!(layer(&a, 2), layer(&a, 1));
        a.scene.selected.clear();
        typed(
            &mut a,
            &format!("TweenSurfaces\n{s1}\n{s0}\nOutputLayer=EndSrf\n\n"),
        );
        assert_eq!(layer(&a, 3), layer(&a, 0));
    }

    #[test]
    fn tween_surfaces_through_sample_points() {
        let mut a = app();
        let [s0, s1] = two_surfaces(&mut a, [3, 3]);
        let start = format!("TweenSurfaces\n{s0}\n{s1}\nMatchMethod=SamplePoints\n");
        typed(
            &mut a,
            &format!("{start}SampleNumber=6\nOutputLayer=EndSrf\n\n"),
        );
        assert_eq!(
            last(&a),
            "Created 1 tween surface; approximate between the sample points"
        );
        let s = surface_of(&a, 2);
        assert_eq!(s.count, [6, 6]);
        assert!(s.cvs.chunks(4).all(|p| (p[2] - 4.0).abs() < 1e-12));
        for bad in ["1", "300", "2.5"] {
            typed(&mut a, &format!("{start}SampleNumber={bad}\n\n"));
            assert!(last(&a).contains("SampleNumber must be"), "{}", last(&a));
        }
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// Unlike weights: the surfaces are exact, but no even blend, and the message says so.
    #[test]
    fn tween_surfaces_says_when_the_weights_differ() {
        let mut a = app();
        let [s0, s1] = two_surfaces(&mut a, [2, 2]);
        let mut heavy = a.scene.doc.objects[1].geometry.clone();
        let Geometry::Brep { faces, .. } = &mut heavy else {
            panic!()
        };
        // The same sheet, with twice the weight along one side.
        faces[0].surface.rational = true;
        for p in faces[0].surface.cvs.chunks_mut(4).skip(2) {
            p.iter_mut().for_each(|x| *x *= 2.0);
        }
        a.history.add(&mut a.scene.doc, heavy).unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        let s2 = a.scene.doc.objects[2].id_string();
        assert!(surface_of(&a, 2).rational);
        let why = "not an even point-by-point blend because the weights differ";
        for (first, second, method, says) in [
            (&s0, &s2, "None", true),
            (&s2, &s0, "None", true),
            (&s0, &s1, "None", false),
            (&s0, &s2, "SamplePoints", false),
        ] {
            a.scene.selected.clear();
            typed(
                &mut a,
                &format!("TweenSurfaces\n{first}\n{second}\nMatchMethod={method}\n\n"),
            );
            assert!(last(&a).starts_with("Created 1 tween surface"));
            assert_eq!(last(&a).contains(why), says, "{method}: {}", last(&a));
        }
    }

    #[test]
    fn tween_surfaces_refuses_what_it_cannot_do_by_name() {
        let mut a = app();
        let [s0, s1] = two_surfaces(&mut a, [2, 2]);
        let mut bent = surface_of(&a, 1);
        // Degree 2 in u.
        bent.order[0] = 3;
        bent.count[0] = 3;
        bent.knots[0] = vec![0.0, 0.0, 1.0, 1.0];
        bent.cvs.extend([8.0, 0.0, 9.0, 1.0, 8.0, 3.0, 9.0, 1.0]);
        let g = {
            let Geometry::Brep { mut faces, edges } = a.scene.doc.objects[1].geometry.clone()
            else {
                panic!()
            };
            faces[0].surface = crate::document::NurbsSurface {
                order: bent.order,
                count: bent.count,
                knots: bent.knots,
                cvs: bent.cvs,
                rational: false,
            };
            Geometry::Brep { faces, edges }
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        let s2 = a.scene.doc.objects[2].id_string();
        typed(&mut a, "Box\n20,0,0\n24,4,0\n4\nLine\n0,0,0\n1,0,0\n");
        let n = a.scene.doc.objects.len();
        let (b, c) = (
            a.scene.doc.objects[n - 2].id_string(),
            a.scene.doc.objects[n - 1].id_string(),
        );
        for (input, reason) in [
            (format!("{s0}\n{s2}\n"), "degrees 1 x 1 and 2 x 1"),
            (format!("{s0}\n{b}\n"), "not one untrimmed surface"),
            (format!("{c}\n{s0}\n"), "is not a surface"),
            (
                format!("{s0}\n{s1}\nNumber=0\n"),
                "Number must be a whole number",
            ),
            (
                format!("{s0}\n{s1}\nNumber=1.5\n"),
                "Number must be a whole number",
            ),
            (format!("{s0}\n{s1}\nNumber=900000000\n"), "too large"),
        ] {
            a.scene.selected.clear();
            typed(&mut a, &format!("TweenSurfaces\n{input}\n"));
            assert!(
                last(&a).starts_with("TweenSurfaces: "),
                "{input}: {}",
                last(&a)
            );
            assert!(last(&a).contains(reason), "{input}: {}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), n);
            assert!(a.objc.is_none());
        }
        // The same surface twice: the second pick is refused and the command waits.
        a.scene.selected.clear();
        typed(&mut a, &format!("TweenSurfaces\n{s0}\n{s0}\n"));
        let said = a.hud.cmd.transcript().join("\n");
        assert!(
            said.contains(&format!("{s0} was already selected for an earlier prompt")),
            "{said}"
        );
        assert_eq!(a.scene.doc.objects.len(), n);
        assert!(a.objc.is_some());
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        // The message says what to do about the degrees, and that works.
        typed(
            &mut a,
            &format!("TweenSurfaces\n{s0}\n{s2}\nMatchMethod=SamplePoints\n\n"),
        );
        assert!(
            last(&a).starts_with("Created 1 tween surface"),
            "{}",
            last(&a)
        );
    }
}
