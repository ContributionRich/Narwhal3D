// SPDX-License-Identifier: GPL-3.0-or-later
//! Inset (#1725), SolidRepair (#1724), ReplaceEdge (#1714) and ModelBasePoint (#1727), NEW
//! in the native host, run inside `exactcmds`.
//!
//! * Inset: one planar face of a solid or polysurface, then a distance; the inner face is
//!   the exact planar offset of the face's outer boundary (geometry_core `solid_edit_v1`
//!   op 1: straight edges stay lines, arcs stay concentric arcs). `Depth` (0) pushes the
//!   inner face out along the face normal (> 0) or into the solid (< 0) as an exact prism.
//!   A distance the face cannot take, a curved face and a face with holes are refused.
//! * SolidRepair: the naked edges of the selected objects within `Tolerance` (the document
//!   tolerance) are sewn; surfaces are not changed, only edge tolerances. Reports how many
//!   edges closed and how many stay naked; nothing to close records no Undo step.
//! * ReplaceEdge: one edge, then a curve that lies on the edge's faces within `Tolerance`
//!   and has the edge's ends; the edge's 3-D curve becomes that exact curve. Otherwise it is
//!   refused with the measured distance.
//! * ModelBasePoint: the document's base point, stored exactly with the document (saved
//!   and reopened). OURS: nothing reads it yet besides this command.
//!
//!   `KeepTrimObjects` (MEASURED trim.htm#ReplaceEdge "whether or not the original
//!   trimming objects are retained"): with No the picked curve is deleted in the same
//!   Undo step. OURS: Yes first (the curve stays, as before); a ReplaceWithLine line is
//!   made by the command and never was an object.
//!
//! OURS: prompt wording; Inset's distance default 1; SolidRepair and ReplaceEdge take the
//! document tolerance. Every change is ONE Undo record; Esc changes nothing.
use super::exactcmds::{quiet, Kind, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;

const OP_INSET: u32 = 1;
const OP_SOLID_REPAIR: u32 = 2;
const OP_REPLACE_EDGE: u32 = 3;
/// ReplaceEdge Mode (MEASURED trim.htm#ReplaceEdge); OURS default SelectCurve.
const REPLACE_MODES: [&str; 3] = ["SelectCurve", "ReplaceWithLine", "ExtendSideEdges"];

fn yes_no(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn typed_point(text: &str) -> Option<P3> {
    let v: Vec<f64> = text
        .split(',')
        .map(|t| t.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    (v.len() == 3 && v.iter().all(|x| x.is_finite())).then(|| [v[0], v[1], v[2]])
}

/// `opt=value` or a bare `opt`, `opt` lower-cased.
fn option(text: &str) -> (String, Option<&str>) {
    match text.split_once('=') {
        Some((o, v)) => (o.trim().to_ascii_lowercase(), Some(v.trim())),
        None => (text.trim().to_ascii_lowercase(), None),
    }
}

fn number(v: Option<&str>) -> Option<f64> {
    v.and_then(|v| v.parse::<f64>().ok())
        .filter(|x| x.is_finite())
}

impl App {
    fn doc_tolerance(&self) -> f64 {
        let t = self
            .history
            .authority
            .as_ref()
            .map_or(0.001, |a| a.doc.units().1);
        if t > 0.0 && t.is_finite() {
            t
        } else {
            0.001
        }
    }

    pub(super) fn solid_edits_start(&mut self, mut r: Running) -> Changed {
        match r.kind {
            Kind::Inset => {
                r.limit = 1.0;
                r.depth = 0.0;
                return self.face_pick_start(r);
            }
            Kind::SolidRepair => {
                r.limit = self.doc_tolerance();
                r.step = Step::Objects;
                r.set = self.selected_ids();
                let ready = !r.set.is_empty();
                self.exc = Some(r);
                if ready {
                    return self.solid_repair_run();
                }
            }
            Kind::ReplaceEdge => {
                r.limit = self.doc_tolerance();
                r.step = Step::Edges;
                self.exc = Some(r);
            }
            _ => {
                r.step = Step::BasePoint;
                self.exc = Some(r);
            }
        }
        self.sync();
        quiet()
    }

    pub(super) fn solid_edits_prompt(&self, r: &Running) -> String {
        let g = py_format_g;
        match (r.kind, r.step) {
            (Kind::Inset, Step::Faces) => "Select planar face to inset:".into(),
            (Kind::Inset, _) if r.first_point.is_some() => "Second point of the distance:".into(),
            (Kind::Inset, _) => {
                format!("Inset distance <{}> ( Depth={} ):", g(r.limit), g(r.depth))
            }
            (Kind::SolidRepair, _) => format!(
                "Select polysurfaces to repair. Press Enter when done ( Tolerance={} ):",
                g(r.limit)
            ),
            // MEASURED (trim.htm#ReplaceEdge): the step text and Mode.
            (Kind::ReplaceEdge, Step::Edges) => format!(
                "Select surface edges to delete ( KeepTrimObjects={}  Mode={}  Tolerance={} ):",
                yes_no(!r.keep_trims),
                REPLACE_MODES[r.direction as usize % 3],
                g(r.limit)
            ),
            (Kind::ReplaceEdge, _) => format!(
                "Select replacement curve ( KeepTrimObjects={}  Tolerance={} ):",
                yes_no(!r.keep_trims),
                g(r.limit)
            ),
            _ => {
                let p = self
                    .history
                    .authority
                    .as_ref()
                    .map_or([0.0; 3], |a| a.doc.model_base_point());
                format!("Model base point <{},{},{}>:", g(p[0]), g(p[1]), g(p[2]))
            }
        }
    }

    /// Enter, a value or an option at any of these commands' prompts.
    pub(super) fn solid_edits_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let name = r.kind.name();
        let (opt, val) = option(text);
        match (r.kind, r.step) {
            (Kind::ModelBasePoint, _) => match typed_point(text) {
                Some(p) => self.model_base_point_set(p),
                None if text.is_empty() => self.exc_end(format!("{name} cancelled"), false),
                None => self.exc_say(format!("{name}: {text} is not a point (x,y,z)")),
            },
            (Kind::Inset, Step::Faces) => {
                if text.is_empty() {
                    return self.exc_end(format!("{name} cancelled"), false);
                }
                self.exc_say(format!("{name}: pick a planar face"))
            }
            (Kind::Inset, _) => {
                if opt == "depth" {
                    match number(val) {
                        Some(d) => r.depth = d,
                        None => return self.exc_say(format!("{name}: Depth is a number")),
                    }
                    self.sync();
                    return quiet();
                }
                if let Some(p) = typed_point(text) {
                    return self.inset_point(p);
                }
                let d = if text.is_empty() {
                    Some(r.limit)
                } else if opt == "distance" {
                    number(val)
                } else {
                    number(Some(text))
                };
                match d {
                    Some(d) if d > 0.0 => {
                        r.limit = d;
                        self.inset_run()
                    }
                    _ => self.exc_say(format!("{name}: the distance must be a number above 0")),
                }
            }
            (Kind::ReplaceEdge, Step::Edges) if opt == "mode" => {
                let k = match val {
                    None => (r.direction as usize + 1) % 3,
                    Some(v) => match REPLACE_MODES.iter().position(|m| m.eq_ignore_ascii_case(v)) {
                        Some(k) => k,
                        None => {
                            return self.exc_say(format!(
                                "{name}: Mode is SelectCurve, ReplaceWithLine or ExtendSideEdges"
                            ))
                        }
                    },
                };
                r.direction = k as u32;
                self.sync();
                quiet()
            }
            // ReplaceEdge keeps its curve unless KeepTrimObjects=No: `keep_trims` here is
            // set when the curve is to be DELETED (the field starts false).
            (Kind::ReplaceEdge, _) if opt == "keeptrimobjects" => {
                r.keep_trims = match val.map(str::to_ascii_lowercase).as_deref() {
                    None => !r.keep_trims,
                    Some("yes") => false,
                    Some("no") => true,
                    Some(_) => {
                        return self.exc_say(format!("{name}: KeepTrimObjects is Yes or No"))
                    }
                };
                self.sync();
                quiet()
            }
            _ if opt == "tolerance" => {
                match number(val) {
                    Some(t) if t > 0.0 => r.limit = t,
                    _ => {
                        return self.exc_say(format!("{name}: Tolerance must be a number above 0"))
                    }
                }
                self.sync();
                quiet()
            }
            (Kind::SolidRepair, _) if text.is_empty() => {
                let set = self.selected_ids();
                if set.is_empty() {
                    return self.exc_end(format!("{name} cancelled"), false);
                }
                self.exc.as_mut().expect("running").set = set;
                self.solid_repair_run()
            }
            _ if text.is_empty() => self.exc_end(format!("{name} cancelled"), false),
            _ => self.exc_say(format!("{name}: unknown option {text}")),
        }
    }

    /// A viewport click at these commands' point and curve prompts.
    pub(super) fn solid_edits_click(&mut self, x: f64, y: f64) -> Changed {
        match self.exc.as_ref().map(|r| (r.kind, r.step)) {
            Some((Kind::Inset, _)) => match self.snapped(x, y).map(|s| s.point) {
                Some(p) => self.inset_point(p),
                None => Changed::default(),
            },
            Some((Kind::ModelBasePoint, _)) => match self.snapped(x, y).map(|s| s.point) {
                Some(p) => self.model_base_point_set(p),
                None => Changed::default(),
            },
            Some((Kind::ReplaceEdge, Step::ReplaceCurve(..))) => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                let id = hd::Id(self.scene.doc.objects[k as usize].id);
                self.replace_edge_curve(id)
            }
            _ => Changed::default(),
        }
    }

    /// Inset's distance as two points (MEASURED inset.htm "Enter a distance or pick two
    /// points"): the first is kept, the second gives the distance between them.
    fn inset_point(&mut self, p: P3) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let Some(a) = r.first_point.take() else {
            r.first_point = Some(p);
            self.sync();
            return quiet();
        };
        let d = ((p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2) + (p[2] - a[2]).powi(2)).sqrt();
        if !(d > 0.0 && d.is_finite()) {
            return self
                .exc_say("Inset: the two points are the same; pick two points apart".into());
        }
        r.limit = d;
        self.inset_run()
    }

    fn model_base_point_set(&mut self, p: P3) -> Changed {
        let Some(a) = self.history.authority.as_mut() else {
            return self.exc_end("ModelBasePoint: no document".into(), false);
        };
        let shown = |p: P3| {
            format!(
                "{},{},{}",
                py_format_g(p[0]),
                py_format_g(p[1]),
                py_format_g(p[2])
            )
        };
        if a.doc.model_base_point() == p {
            return self.exc_end(
                format!("ModelBasePoint: the base point is {} already", shown(p)),
                false,
            );
        }
        match a.step("ModelBasePoint", |t| t.set_model_base_point(p)) {
            Ok(()) => self.exc_end(
                format!("ModelBasePoint: base point set to {}", shown(p)),
                true,
            ),
            Err(e) => self.exc_end(format!("ModelBasePoint: {e}"), false),
        }
    }

    /// Inset on the picked face at the distance in `limit`.
    fn inset_run(&mut self) -> Changed {
        let Some((Step::InsetDistance(id, face), distance, depth)) =
            self.exc.as_ref().map(|r| (r.step, r.limit, r.depth))
        else {
            return Changed::default();
        };
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("Inset: no document".into(), false);
        };
        let (bytes, format) = match a.doc.master_source(id, "Inset") {
            Ok(s) => s,
            Err(e) => return self.exc_end(format!("Inset: {label}: {}", e.message()), false),
        };
        self.face_edit_spawn(Kind::Inset, move || {
            let r =
                hd::Document::solid_edited(&bytes, OP_INSET, face, [distance, depth], &[], format)
                    .map_err(|e| format!("{label}: {}", e.message()))?;
            let out = r.bytes.ok_or("nothing changed")?;
            let (p, faces) = prepared(out)?;
            Ok(FaceEditMade::replaced(
                id,
                p,
                format!(
                    "Inset: face {} of {label} inset by {}: inner face area {}, {faces} faces",
                    face + 1,
                    py_format_g(distance),
                    py_format_g(r.report[0])
                ),
            ))
        })
    }

    fn solid_repair_run(&mut self) -> Changed {
        let (set, tolerance) = self
            .exc
            .as_ref()
            .map_or((Vec::new(), 0.0), |r| (r.set.clone(), r.limit));
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("SolidRepair: no document".into(), false);
        };
        let mut inputs = Vec::new();
        let mut out = Vec::new();
        for id in set {
            let label = self.label_of(id);
            match a.doc.master_source(id, "SolidRepair") {
                Ok((b, f)) => inputs.push((id, label, b, f)),
                Err(e) => out.push(format!("'{label}': {}", e.message())),
            }
        }
        if inputs.is_empty() {
            return self.exc_end(format!("SolidRepair: {}", out.join("; ")), false);
        }
        self.face_edit_spawn(Kind::SolidRepair, move || {
            let mut m = FaceEditMade::default();
            let (mut closed, mut naked, mut solids) = (0.0, 0.0, 0usize);
            for (id, label, bytes, format) in inputs {
                let r = match hd::Document::solid_edited(
                    &bytes,
                    OP_SOLID_REPAIR,
                    0,
                    [tolerance, 0.0],
                    &[],
                    format,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        out.push(format!("'{label}': {}", e.message()));
                        continue;
                    }
                };
                closed += r.report[0];
                naked += r.report[1];
                if let Some(b) = r.bytes {
                    if r.report[2] == 1.0 {
                        solids += 1;
                    }
                    m.replace.push((id, prepared(b)?.0));
                }
            }
            let mut report =
                format!("SolidRepair: closed {closed} edge(s); {naked} naked edge(s) left");
            if solids > 0 {
                report.push_str(&format!("; {solids} object(s) closed into a solid"));
            }
            if !out.is_empty() {
                report.push_str(&format!("; left out: {}", out.join("; ")));
            }
            m.report = report;
            Ok(m)
        })
    }

    /// ReplaceEdge: edge `edge` (0-based OCCT edge order) of `id` picked.
    pub(super) fn replace_edge_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let has_master = (self.history.authority.as_ref())
            .and_then(|a| a.doc.object(id))
            .is_some_and(|o| o.master.is_some());
        if !has_master {
            let label = self.label_of(id);
            return self.exc_say(format!(
                "ReplaceEdge: {label} is not a surface with an exact master -- pick another edge"
            ));
        }
        let mode = self.exc.as_ref().map_or(0, |r| r.direction);
        if mode == 2 {
            return self.exc_say(
                "ReplaceEdge: Mode=ExtendSideEdges is not implemented yet -- use SelectCurve or \
                 ReplaceWithLine"
                    .into(),
            );
        }
        if mode == 1 {
            // MEASURED "Replace the edge with a line between the edge end points."
            let ends = self
                .scene
                .exact
                .get(&id.0)
                .and_then(|d| d.edges.get(edge as usize))
                .and_then(|l| Some((*l.first()?, *l.last()?)));
            let Some((p, q)) = ends else {
                return self.exc_say("ReplaceEdge: that edge has no end points".into());
            };
            if p == q {
                return self
                    .exc_say("ReplaceEdge: the edge is closed; a line cannot replace it".into());
            }
            let line = hd::build::nurbs_curve(
                3,
                false,
                2,
                2,
                &[p[0], p[1], p[2], q[0], q[1], q[2]],
                &[0.0, 1.0],
            )
            .and_then(|b| hd::ShapeInput::curve_archive(&b));
            return match line {
                Ok(input) => {
                    if let Some(r) = self.exc.as_mut() {
                        r.step = Step::ReplaceCurve(id, edge);
                    }
                    self.replace_edge_with(input)
                }
                Err(e) => self.exc_say(format!("ReplaceEdge: the line: {}", e.message())),
            };
        }
        if let Some(r) = self.exc.as_mut() {
            r.step = Step::ReplaceCurve(id, edge);
        }
        self.sync();
        quiet()
    }

    pub(super) fn replace_edge_curve(&mut self, curve: hd::Id) -> Changed {
        if !matches!(
            self.exc.as_ref().map(|r| r.step),
            Some(Step::ReplaceCurve(..))
        ) {
            return Changed::default();
        }
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("ReplaceEdge: no document".into(), false);
        };
        if !a
            .doc
            .object(curve)
            .is_some_and(|o| o.geometry.class.contains("Curve"))
        {
            return self.exc_say("ReplaceEdge: that is not a curve -- pick a curve".into());
        }
        let input = match a.doc.exact_shape_input(curve) {
            Ok(i) => i,
            Err(e) => return self.exc_say(format!("ReplaceEdge: that curve: {}", e.message())),
        };
        let drop = self.exc.as_ref().is_some_and(|r| r.keep_trims);
        if let Some(r) = self.exc.as_mut() {
            r.set = if drop { vec![curve] } else { Vec::new() };
        }
        self.replace_edge_with(input)
    }

    /// The picked edge becomes the exact curve `input` (it must lie on the edge's faces).
    fn replace_edge_with(&mut self, input: hd::ShapeInput) -> Changed {
        let Some((Step::ReplaceCurve(id, edge), tolerance, drop)) =
            self.exc.as_ref().map(|r| (r.step, r.limit, r.set.clone()))
        else {
            return Changed::default();
        };
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("ReplaceEdge: no document".into(), false);
        };
        let (bytes, format) = match a.doc.master_source(id, "ReplaceEdge") {
            Ok(s) => s,
            Err(e) => return self.exc_end(format!("ReplaceEdge: {label}: {}", e.message()), false),
        };
        self.face_edit_spawn(Kind::ReplaceEdge, move || {
            let err = |e: hd::Error| e.message().to_string();
            let c = input.shape().map_err(err)?;
            let r = hd::Document::solid_edited(
                &bytes,
                OP_REPLACE_EDGE,
                edge,
                [tolerance, 0.0],
                &c,
                format,
            )
            .map_err(|e| format!("{label}: {}", err(e)))?;
            let out = r.bytes.ok_or("nothing changed")?;
            Ok(FaceEditMade::replaced(
                id,
                prepared(out)?.0,
                format!(
                    "ReplaceEdge: edge {} of {label} replaced (curve within {} of the surface; \
                     edge length {})",
                    edge + 1,
                    py_format_g(r.report[0]),
                    py_format_g(r.report[1])
                ),
            )
            .deleting(drop))
        })
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::doc;
    use super::super::tests::typed;
    use super::*;
    use crate::document::Geometry;

    extern "C" {
        fn narwhal_geometry_core_solid_edit_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    fn with(kind: u32) -> (App, hd::Id) {
        let n =
            unsafe { narwhal_geometry_core_solid_edit_fixture_v1(kind, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        let p = b.as_mut_ptr();
        assert_eq!(
            unsafe { narwhal_geometry_core_solid_edit_fixture_v1(kind, p, b.len()) },
            n
        );
        let mut a = super::super::tests::app();
        a.ensure_authority().unwrap();
        a.background_exact = false;
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(b)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let id = hd::Id(a.scene.doc.objects.last().unwrap().id);
        (a, id)
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn summary(a: &App, id: hd::Id) -> serde_json::Map<String, serde_json::Value> {
        doc(a)
            .object(id)
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .summary
            .as_ref()
            .clone()
    }

    fn state(a: &App) -> Vec<([u8; 16], usize)> {
        doc(a)
            .objects()
            .map(|o| (o.id.0, o.master.as_ref().map_or(0, |m| m.bintools.len())))
            .collect()
    }

    /// #1725: the box's face inset by 1 is an exact 8 x 8 face; the box stays a solid; too
    /// large a distance is refused and records nothing.
    #[test]
    fn inset_box_face_gives_an_8_by_8_face_in_one_undo() {
        let (mut a, id) = with(0);
        let (undos, before) = (doc(&a).undo_count(), state(&a));
        typed(&mut a, "Inset\n");
        assert_eq!(a.prompt(), "Select planar face to inset:");
        a.exc_pick_face(id, 1);
        assert!(a.face_pick_advance().is_some());
        assert_eq!(a.prompt(), "Inset distance <1> ( Depth=0 ):");
        typed(&mut a, "6\n");
        assert!(last(&a).contains("too large for the face"), "{}", last(&a));
        assert_eq!((doc(&a).undo_count(), state(&a)), (undos, before.clone()));
        // The picked face stays picked: the next Inset asks for the distance at once.
        typed(&mut a, "Inset\n");
        assert_eq!(a.prompt(), "Inset distance <1> ( Depth=0 ):");
        typed(&mut a, "Depth=2\n");
        assert_eq!(a.prompt(), "Inset distance <1> ( Depth=2 ):");
        typed(&mut a, "1\n");
        assert!(last(&a).contains("inner face area 64,"), "{}", last(&a));
        assert!(a.exc.is_none());
        let s = summary(&a, id);
        assert_eq!(s["airtight"], serde_json::json!(true));
        assert_eq!(s["face_types"], serde_json::json!({"PLANE": 11}));
        assert!(
            (s["volume"].as_f64().unwrap() - 1128.0).abs() < 1e-7,
            "{s:?}"
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(state(&a), before);
    }

    /// B38.10 (MEASURED inset.htm "Enter a distance or pick two points"): two points 1
    /// apart give the same exact 8 x 8 inner face as a typed 1.
    #[test]
    fn inset_distance_from_two_points() {
        let (mut a, id) = with(0);
        typed(&mut a, "Inset\n");
        a.exc_pick_face(id, 1);
        assert!(a.face_pick_advance().is_some());
        typed(&mut a, "3,4,5\n");
        assert_eq!(a.prompt(), "Second point of the distance:");
        typed(&mut a, "3,4.6,5.8\n");
        assert!(last(&a).contains("inner face area 64,"), "{}", last(&a));
        assert!(a.exc.is_none());
    }

    /// #1724: a box whose top is 1e-5 off is closed into a solid; a closed box reports 0
    /// and records no Undo step.
    #[test]
    fn solid_repair_closes_the_gap_and_reports_nothing_to_do() {
        let (mut a, id) = with(1);
        let undos = doc(&a).undo_count();
        a.scene.selected = vec![0];
        assert_eq!(summary(&a, id)["airtight"], serde_json::json!(false));
        // A preselection runs at once; the document tolerance (0.001) covers the gap.
        typed(&mut a, "SolidRepair\n");
        assert!(a.exc.is_none());
        assert_eq!(summary(&a, id)["airtight"], serde_json::json!(true));
        assert!(
            last(&a).contains(
                "closed 8 edge(s); 0 naked edge(s) left; 1 object(s) closed into a solid"
            ),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let (mut b, _) = with(0);
        let undos = doc(&b).undo_count();
        b.scene.selected = vec![0];
        typed(&mut b, "SolidRepair\n");
        assert!(
            last(&b).contains("closed 0 edge(s); 0 naked edge(s) left"),
            "{}",
            last(&b)
        );
        assert_eq!(doc(&b).undo_count(), undos);
    }

    /// #1714: a coincident line replaces the square's edge (length 2, valid); a line one
    /// unit off is refused with the distance.
    #[test]
    fn replace_edge_takes_a_coincident_line_and_refuses_one_off_by_one() {
        let replaced = |curve: &str| -> Vec<String> {
            (0..4)
                .map(|e| {
                    let (mut a, id) = with(2);
                    typed(&mut a, &format!("Line\n{curve}\n"));
                    let line = hd::Id(a.scene.doc.objects.last().unwrap().id);
                    typed(&mut a, "ReplaceEdge\n");
                    a.replace_edge_pick(id, e);
                    assert_eq!(
                        a.prompt(),
                        "Select replacement curve ( KeepTrimObjects=Yes  Tolerance=0.01 ):"
                    );
                    a.replace_edge_curve(line);
                    last(&a)
                })
                .collect()
        };
        let on = replaced("0,0,0\n2,0,0");
        assert_eq!(
            on.iter().filter(|m| m.contains("edge length 2)")).count(),
            1,
            "{on:?}"
        );
        let off = replaced("0,0,1\n2,0,1");
        assert!(
            off.iter()
                .all(|m| m.contains("the curve is 1 from the surface")),
            "{off:?}"
        );
    }

    /// B38.9 KeepTrimObjects (MEASURED trim.htm#ReplaceEdge "whether or not the original
    /// trimming objects are retained"): Yes keeps the picked curve; No deletes it in the
    /// same Undo step, and Undo brings it back.
    #[test]
    fn replace_edge_keep_trim_objects() {
        let curves = |a: &App| {
            let is = |o: &&crate::document::Object| matches!(o.geometry, Geometry::Curve(_));
            a.scene.doc.objects.iter().filter(is).count()
        };
        for (keep, left) in [("Yes", 1), ("No", 0)] {
            let edge = (0..4)
                .find(|&e| {
                    let (mut a, id) = with(2);
                    typed(&mut a, "Line\n0,0,0\n2,0,0\n");
                    let line = hd::Id(a.scene.doc.objects.last().unwrap().id);
                    typed(&mut a, "ReplaceEdge\n");
                    a.replace_edge_pick(id, e);
                    a.replace_edge_curve(line);
                    last(&a).contains("edge length 2)")
                })
                .unwrap();
            let (mut a, id) = with(2);
            typed(&mut a, "Line\n0,0,0\n2,0,0\n");
            let line = hd::Id(a.scene.doc.objects.last().unwrap().id);
            let undos = doc(&a).undo_count();
            typed(&mut a, &format!("ReplaceEdge\nKeepTrimObjects={keep}\n"));
            assert!(
                a.prompt().contains(&format!("KeepTrimObjects={keep}")),
                "{}",
                a.prompt()
            );
            a.replace_edge_pick(id, edge);
            a.replace_edge_curve(line);
            assert!(last(&a).contains("edge length 2)"), "{}", last(&a));
            assert_eq!(curves(&a), left, "KeepTrimObjects={keep}");
            assert_eq!(doc(&a).undo_count(), undos + 1);
            typed(&mut a, "Undo\n");
            assert_eq!(curves(&a), 1);
        }
    }

    /// B38.9 (MEASURED trim.htm#ReplaceEdge): the step is "Select surface edges to delete"
    /// with Mode; ReplaceWithLine replaces the picked edge with the exact line between its
    /// end points at once; ExtendSideEdges is refused by name.
    #[test]
    fn replace_edge_mode_replace_with_line() {
        let (mut a, id) = with(2);
        typed(&mut a, "ReplaceEdge\n");
        assert_eq!(
            a.prompt(),
            "Select surface edges to delete ( KeepTrimObjects=Yes  Mode=SelectCurve  Tolerance=0.01 ):"
        );
        typed(&mut a, "Mode=ExtendSideEdges\n");
        a.replace_edge_pick(id, 0);
        assert!(
            last(&a).contains("ExtendSideEdges is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, "Mode=ReplaceWithLine\n");
        assert!(
            a.prompt().contains("Mode=ReplaceWithLine"),
            "{}",
            a.prompt()
        );
        let undos = doc(&a).undo_count();
        a.replace_edge_pick(id, 0);
        assert!(last(&a).contains("edge 1 of"), "{}", last(&a));
        assert!(last(&a).contains("edge length 2)"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos + 1);
    }

    /// #1727: base point 1,2,3 is kept exactly through a save and reopen; Esc and the same
    /// point record no Undo step.
    #[test]
    fn model_base_point_saves_and_reopens_exactly() {
        let mut a = super::super::tests::app();
        a.ensure_authority().unwrap();
        let undos = doc(&a).undo_count();
        typed(&mut a, "ModelBasePoint\n");
        assert_eq!(a.prompt(), "Model base point <0,0,0>:");
        a.exc_cancel();
        assert_eq!(doc(&a).undo_count(), undos);
        typed(&mut a, "ModelBasePoint\n1,2,3\n");
        assert_eq!(doc(&a).model_base_point(), [1.0, 2.0, 3.0]);
        assert_eq!(doc(&a).undo_count(), undos + 1);
        typed(&mut a, "ModelBasePoint\n1,2,3\n");
        assert_eq!(doc(&a).undo_count(), undos + 1, "unchanged: no Undo step");
        typed(&mut a, "ModelBasePoint\n0.1,-2.5e-7,3\n");
        let want = [0.1, -2.5e-7, 3.0];
        let dir = std::env::temp_dir().join(format!("nw-mbp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("base.3dm");
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        d.save_3dm_copy(&path).unwrap();
        let back = hd::Document::open_3dm(&path).unwrap();
        assert_eq!(back.model_base_point(), want);
        std::fs::remove_dir_all(&dir).unwrap();
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).model_base_point(), [1.0, 2.0, 3.0]);
    }
}
