// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact face commands (NEW in the native host; run through `exactcmds`' face picking):
//!
//! * DupFaceBorder: the picked faces' borders -- outer boundary and every hole -- as exact
//!   curves, each loop joined into one closed curve (seam and degenerate edges skipped, so
//!   a cylinder's side gives its two circles).
//! * UntrimAll: each picked face rebuilt on its own surface's natural bounds (a plane keeps
//!   its face's current UV rectangle). A one-face surface is replaced; a polysurface face
//!   is detached from the rest, which stays an open polysurface. `KeepTrimObjects=Yes`
//!   also keeps the old borders as curves.
//! * UntrimHoles: every hole of the picked faces (all faces of whole objects), up to
//!   `MaximumEdgeLength` loop length. A drilled or blind hole in a solid loses its walls
//!   and the solid closes exactly.
//! * MergeAllCoplanarFaces: adjacent faces on one plane become one face; curved faces
//!   never merge.
//! * UnrollSrf (#1440): the picked faces (whole objects: all faces) developed flat into
//!   the world XY plane, isometrically and exactly (planes, cylinders, cones; geometry_core
//!   face edit op 7), one planar surface per face beside the source. KeepProperties=Yes
//!   (reference help: keeps the original's properties) gives each result every attribute
//!   of its source; No (OURS default) only its layer.
//!
//! All OCCT work (geometry_core `face_edit_v1`) runs on the exact worker in a live
//! session; the result is ONE Undo record; nothing changed records none.
//!
//! OURS (intended, reported): the prompts; DupFaceBorder `OutputLayer=Current`; new faces
//! and kept trims on the source's layer; whole selected objects mean all their faces;
//! UntrimHoles `All=No` (picking single hole edges) and `KeepTrimObjects=Yes` are not
//! implemented yet and say so; meshes are refused by name. UnrollSrf: Explode=Yes (each face its own surface); Explode=No keeps faces joined
//! where their developments meet exactly; the second step carries curves (exact: any on
//! a plane, rings and rulings on a cylinder or cone) and points on the surface; Labels
//! and text dots are not implemented yet and say so; a surface with double curvature (sphere, torus)
//! or a free-form surface is refused by name; the layout is OURS (see
//! `hd::Document::faces_unrolled`).
use super::exactcmds::{face_count, quiet, Kind, Running, Step};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use std::sync::Arc;

// UntrimBorder (#1635): a child module, so it shares this module's face edits.
#[path = "untrim_border.rs"]
mod untrim_border;

/// One object's input to a face edit: its exact master and the picked faces
/// (empty: every face).
pub(super) struct FaceIn {
    id: hd::Id,
    label: String,
    bytes: Arc<[u8]>,
    format: u32,
    total: u32,
    faces: Vec<u32>,
}

/// A face edit's exact result, prepared on the worker: replacements (same id), deleted
/// objects, added objects and curves (each with the object it came from), and the report.
/// One Make2D curve: its output layer path, its archive and the object it is drawn from.
pub(super) struct Drawn {
    pub(super) path: String,
    pub(super) archive: Arc<[u8]>,
    pub(super) source: hd::Id,
    /// The settings of the layer when it has to be made.
    pub(super) settings: hd::Layer,
}

#[derive(Default)]
pub(super) struct FaceEditMade {
    pub(super) replace: Vec<(hd::Id, hd::PreparedObject)>,
    delete: Vec<hd::Id>,
    pub(super) add: Vec<(hd::Id, hd::PreparedObject)>,
    curves: Vec<(hd::Id, Arc<[u8]>)>,
    /// Make2D: its curves, each with the path of its layer.
    drawing: Vec<Drawn>,
    /// Make2D ObjectProperties=FromInputObjects: each curve takes its source's properties.
    pub(super) drawn_from_input: bool,
    /// Make2D GroupOutput=Yes: one new group per source object.
    pub(super) drawn_grouped: bool,
    pub(super) report: String,
    /// RebuildEdges: objects that stay as they are, but belong to the Undo step.
    pub(super) rewrite: Vec<hd::Id>,
    /// A line before the report.
    pub(super) said: Option<String>,
    /// SelVolumeObject: nothing changes, these objects are selected.
    pub(super) found: Option<super::sel_volume_object::Found>,
}

impl FaceEditMade {
    /// One object replaced by `p` (SplitFace).
    pub(super) fn replaced(id: hd::Id, p: hd::PreparedObject, report: String) -> Self {
        Self {
            replace: vec![(id, p)],
            report,
            ..Self::default()
        }
    }

    /// Objects replaced in place, plus curves added beside them (ConnectSrf,
    /// ExtractPipedCurve).
    pub(super) fn made(
        replace: Vec<(hd::Id, hd::PreparedObject)>,
        curves: Vec<(hd::Id, Arc<[u8]>)>,
        report: String,
    ) -> Self {
        Self {
            replace,
            delete: Vec::new(),
            add: Vec::new(),
            curves,
            report,
            ..Self::default()
        }
    }

    /// These objects deleted in the same Undo step (ReplaceEdge KeepTrimObjects=No).
    pub(super) fn deleting(mut self, ids: Vec<hd::Id>) -> Self {
        self.delete = ids;
        self
    }

    /// Nothing changes; what was found is selected (SelVolumeObject).
    pub(super) fn found(found: super::sel_volume_object::Found) -> Self {
        Self {
            found: Some(found),
            ..Self::default()
        }
    }

    /// Curves added on layers of their own (Make2D).
    pub(super) fn drawn(drawing: Vec<Drawn>, report: String) -> Self {
        Self {
            drawing,
            report,
            ..Self::default()
        }
    }

    /// Nothing changes; only the report (CutVolume).
    pub(super) fn report_only(report: String) -> Self {
        Self {
            report,
            ..Self::default()
        }
    }
}

/// UnrollSrf's second step: the curves (exact shape inputs, converted on the worker) and
/// points to carry onto the flat result.
#[derive(Default)]
pub(super) struct Carry {
    curves: Vec<hd::ShapeInput>,
    points: Vec<[f64; 3]>,
}

/// The edges of a BinTools shape (the curves to carry).
fn carry_curve_count(bytes: &[u8]) -> usize {
    crate::exact::edge_curves_of(bytes).map_or(0, |c| c.len())
}

const OP_BORDER: u32 = 1;
const OP_UNTRIM: u32 = 2;
const OP_MERGE_COPLANAR: u32 = 3;
const OP_REMOVE_HOLES: u32 = 4;
const OP_MERGE_PICKED: u32 = 8;
const OP_REMOVE_EDGE: u32 = 9;
const OP_UNJOIN_EDGES: u32 = 13;
const OP_MERGE_ALL_EDGES: u32 = 10;

fn yn(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

impl App {
    /// Starts a face command: preselected faces, else preselected objects, run at once.
    pub(super) fn face_edit_start(&mut self, mut r: Running) -> Changed {
        if !r.kind.objects_only() {
            for &(obj, part, index) in &self.sel_parts {
                if part == narwhal_host_select::PartKind::Face {
                    r.faces.push((hd::Id(obj.to_le_bytes()), index));
                }
            }
        }
        if r.faces.is_empty() {
            r.set = self.selected_ids();
        }
        let ready = !r.faces.is_empty() || !r.set.is_empty();
        r.step = if r.kind.objects_only() {
            Step::Objects
        } else {
            Step::Faces
        };
        self.exc = Some(r);
        if ready && self.exc.as_ref().is_some_and(|r| r.kind == Kind::UnrollSrf) {
            return self.unroll_carry_step();
        }
        if ready {
            return self.face_edit_run();
        }
        self.sync();
        quiet()
    }

    /// UnrollSrf's second step (reference help): the curves, text dots and points on the
    /// surface to unroll with it, picked fresh (the surfaces are deselected).
    fn unroll_carry_step(&mut self) -> Changed {
        if let Some(r) = self.exc.as_mut() {
            r.step = Step::Objects;
        }
        self.scene.selected.clear();
        self.sel_parts.clear();
        self.sync();
        quiet()
    }

    pub(super) fn face_edit_prompt(&self, r: &Running) -> String {
        match r.kind {
            Kind::DupFaceBorder => format!(
                "Select surfaces or polysurface faces for border curves. Press Enter when done \
                 ( OutputLayer={} ):",
                if r.output_input { "Input" } else { "Current" }
            ),
            Kind::UntrimAll => format!(
                "Select surfaces or polysurface faces to untrim. Press Enter when done \
                 ( KeepTrimObjects={} ):",
                yn(r.keep_trims)
            ),
            Kind::MergeCoplanarFace if r.all_coplanar => {
                "Select a face to merge its coplanar region ( MergeAllCoplanar=Yes ):".into()
            }
            Kind::MergeCoplanarFace if r.faces.is_empty() => {
                "Select first face to merge ( MergeAllCoplanar=No ):".into()
            }
            Kind::MergeCoplanarFace => "Select adjacent coplanar face to merge:".into(),
            Kind::SplitFace => format!(
                "Select a face of a polysurface to split ( Direction={} ):",
                super::face_split_merge::direction_name(r.direction)
            ),
            Kind::UnrollSrf => format!(
                "Select surfaces or polysurface faces to unroll. Press Enter when done \
                 ( Explode={}  KeepProperties={}  Labels=No ):",
                yn(r.explode),
                yn(r.keep_props)
            ),
            _ => format!(
                "Select surfaces or polysurface faces with holes. Press Enter when done \
                 ( All=Yes  MaximumEdgeLength={}  KeepTrimObjects=No ):",
                r.limit
            ),
        }
    }

    /// Typed input at a face command's prompt: Enter runs (nothing picked cancels), else an
    /// option.
    pub(super) fn face_edit_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let name = r.kind.name();
        if text.is_empty() && r.kind == Kind::SplitFace {
            return self
                .face_pick_advance()
                .unwrap_or_else(|| self.exc_end(format!("{name} cancelled"), false));
        }
        if text.is_empty() && r.kind == Kind::UnrollSrf && r.step == Step::Objects {
            let ids = self.selected_ids();
            let r = self.exc.as_mut().expect("running");
            r.carry = ids
                .into_iter()
                .filter(|id| !r.set.contains(id) && !r.faces.iter().any(|(f, _)| f == id))
                .collect();
            return self.face_edit_run();
        }
        if text.is_empty() {
            if r.kind.objects_only() {
                let ids = self.selected_ids();
                self.exc.as_mut().expect("running").set = ids;
            }
            let r = self.exc.as_ref().expect("running");
            if r.faces.is_empty() && r.set.is_empty() {
                return self.exc_end(format!("{name} cancelled"), false);
            }
            if r.kind == Kind::UnrollSrf {
                return self.unroll_carry_step();
            }
            return self.face_edit_run();
        }
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
            None => (text.to_string(), None),
        };
        let toggle = |v: Option<&str>, now: bool| match v {
            Some("yes") => true,
            Some("no") => false,
            _ => !now,
        };
        let is = |o: &str| opt.eq_ignore_ascii_case(o);
        match r.kind {
            Kind::DupFaceBorder if is("OutputLayer") => {
                r.output_input = match val.as_deref() {
                    Some("input") => true,
                    Some("current") => false,
                    _ => !r.output_input,
                }
            }
            Kind::UntrimAll if is("KeepTrimObjects") => {
                r.keep_trims = toggle(val.as_deref(), r.keep_trims)
            }
            Kind::UnrollSrf if is("Explode") => r.explode = toggle(val.as_deref(), r.explode),
            Kind::UnrollSrf if is("KeepProperties") => {
                r.keep_props = toggle(val.as_deref(), r.keep_props)
            }
            Kind::MergeCoplanarFace if is("MergeAllCoplanar") => {
                r.all_coplanar = toggle(val.as_deref(), r.all_coplanar);
                if let Some(c) = self.face_pick_advance() {
                    return c;
                }
            }
            Kind::SplitFace => return self.split_face_option(&opt, val.as_deref(), text),
            Kind::UnrollSrf if is("Labels") => {
                if toggle(val.as_deref(), false) {
                    return self.exc_say(format!("{name}: Labels=Yes is not implemented yet"));
                }
            }
            Kind::UntrimHoles if is("MaximumEdgeLength") => {
                match val.as_deref().map(str::parse::<f64>) {
                    Some(Ok(v)) if v >= 0.0 && v.is_finite() => r.limit = v,
                    _ => {
                        return self.exc_say(format!(
                            "{name}: MaximumEdgeLength must be a number >= 0 (0: every hole)"
                        ))
                    }
                }
            }
            Kind::UntrimHoles if is("All") => {
                if !toggle(val.as_deref(), true) {
                    return self.exc_say(format!(
                        "{name}: All=No (picking single hole edges) is not implemented yet"
                    ));
                }
            }
            Kind::UntrimHoles if is("KeepTrimObjects") => {
                if toggle(val.as_deref(), false) {
                    return self.exc_say(format!(
                        "{name}: KeepTrimObjects=Yes is not implemented yet"
                    ));
                }
            }
            _ => return self.exc_say(format!("{name}: unknown option {text}")),
        }
        self.sync();
        quiet()
    }

    /// What the face edit reads from the document (no OCCT work), then the worker job (or
    /// the work inline outside a live session).
    pub(super) fn face_edit_run(&mut self) -> Changed {
        let Some(r) = self.exc.as_ref() else {
            return Changed::default();
        };
        let (kind, keep, limit) = (r.kind, r.keep_trims, r.limit);
        let limit = match kind {
            Kind::UnrollSrf => f64::from(u8::from(r.explode)),
            Kind::MergeCoplanarFace => f64::from(u8::from(r.all_coplanar)),
            _ => limit,
        };
        let name = kind.name();
        let mut wanted: Vec<(hd::Id, Vec<u32>)> = Vec::new();
        for &(id, f) in &r.faces {
            match wanted.iter_mut().find(|(i, _)| *i == id) {
                Some((_, v)) if !v.contains(&f) => v.push(f),
                Some(_) => {}
                None => wanted.push((id, vec![f])),
            }
        }
        for &id in &r.set {
            if !wanted.iter().any(|(i, _)| *i == id) {
                wanted.push((id, Vec::new()));
            }
        }
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(
                format!("{name}: no document: edits need the native document"),
                false,
            );
        };
        if kind == Kind::ExtractPipedCurve {
            let ids: Vec<hd::Id> = wanted.iter().map(|(i, _)| *i).collect();
            return self.extract_piped_curve_run(&ids);
        }
        let mut skipped = Vec::new();
        let mut carry = Carry::default();
        for &id in &r.carry {
            let label = self.label_of(id);
            match (self.geometry_of(id), a.doc.object(id)) {
                (Some(Geometry::Point(p)), _) => carry.points.push(p),
                (_, Some(o)) if o.geometry.class == "ON_TextDot" => {
                    skipped.push(format!("{label} (text dots are not implemented yet)"))
                }
                (Some(Geometry::Curve(_)), _) => match a.doc.exact_shape_input(id) {
                    Ok(s) => carry.curves.push(s),
                    Err(e) => skipped.push(format!("{label} ({})", e.message())),
                },
                _ => skipped.push(format!("{label} (not a curve, text dot or point)")),
            }
        }
        let mut inputs = Vec::new();
        for (id, faces) in wanted {
            let label = self.label_of(id);
            if let Some(Geometry::Mesh { .. }) = self.geometry_of(id) {
                skipped.push(format!("{label} (meshes are not implemented yet)"));
                continue;
            }
            let Some(master) = a.doc.object(id).and_then(|o| o.master.as_ref()) else {
                skipped.push(format!(
                    "{label} (not a surface or polysurface with an exact master)"
                ));
                continue;
            };
            let total = face_count(master) as u32;
            match a.doc.master_source(id, name) {
                Ok((bytes, format)) => inputs.push(FaceIn {
                    id,
                    label,
                    bytes,
                    format,
                    total,
                    faces,
                }),
                Err(e) => skipped.push(format!("{label} ({})", e.message())),
            }
        }
        if inputs.is_empty() {
            let why = if skipped.is_empty() {
                "nothing selected".to_string()
            } else {
                format!("nothing to do: skipped {}", skipped.join(", "))
            };
            return self.exc_end(format!("{name}: {why}"), false);
        }
        self.face_edit_spawn(kind, move || {
            face_edit_made(kind, inputs, keep, limit, skipped, carry)
        })
    }

    /// Runs a face command's OCCT `work` on the exact worker in a live session (the
    /// command running until [`App::face_edit_publish`]), else inline.
    pub(super) fn face_edit_spawn(
        &mut self,
        kind: Kind,
        work: impl FnOnce() -> Result<FaceEditMade, String> + Send + 'static,
    ) -> Changed {
        let name = kind.name();
        if self.host_job_allowed() {
            let job =
                Box::new(move || work().map(|m| super::boolean_bg::Outcome::FaceEdit(Box::new(m))));
            if self.spawn_job(
                job,
                super::boolean_bg::Commit::Host(super::boolean_bg::HostCmd::FaceEdit(kind)),
            ) {
                self.hud.cmd.message(format!(
                    "{name}: computing the exact faces... (Esc cancels)"
                ));
                return quiet();
            }
            return self.exc_end(format!("{name}: no worker thread could start"), false);
        }
        self.face_edit_publish(work())
    }

    /// Commits a face edit as ONE Undo record (none when nothing changed).
    pub(super) fn face_edit_publish(&mut self, made: Result<FaceEditMade, String>) -> Changed {
        let Some(r) = self.exc.as_ref() else {
            return Changed::default();
        };
        let (name, input_layer) = (r.kind.name(), r.output_input);
        // UnrollSrf KeepProperties=Yes (reference help: the result keeps the original's
        // properties): every attribute of the source, else its layer only.
        let keep_props = r.kind == Kind::UnrollSrf && r.keep_props;
        let m = match made {
            Ok(m) => m,
            Err(e) => return self.exc_end(format!("{name}: {e}"), false),
        };
        if let Some(said) = m.said {
            self.hud.cmd.message(said);
        }
        if let Some(found) = m.found {
            return self.sel_volume_object_finish(&found);
        }
        if m.replace.is_empty()
            && m.rewrite.is_empty()
            && m.delete.is_empty()
            && m.add.is_empty()
            && m.curves.is_empty()
            && m.drawing.is_empty()
        {
            return self.exc_end(m.report, false);
        }
        let done = (|| -> Result<(), String> {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let err = |e: hd::Error| e.message().to_string();
            let current = a.layer()?;
            let layer_of = |id: hd::Id| a.doc.object(id).map_or(current, |o| o.attributes.layer);
            let mut replace = Vec::new();
            for (id, p) in m.replace {
                replace.push(a.doc.place_replacement(id, p).map_err(err)?);
            }
            let mut add = Vec::new();
            for (id, p) in m.add {
                let mut o = a.doc.place_prepared(p, layer_of(id)).map_err(err)?;
                if let (true, Some(src)) = (keep_props, a.doc.object(id)) {
                    o.attributes = src.attributes.clone();
                }
                add.push(o);
            }
            for (id, g) in m.curves {
                // DupFaceBorder honours OutputLayer, Silhouette curves go to the current
                // layer (OURS); kept trims stay with their surface.
                let layer = if (name == "DupFaceBorder" && !input_layer) || name == "Silhouette" {
                    current
                } else {
                    layer_of(id)
                };
                add.push(a.doc.new_object(g, layer).map_err(err)?);
            }
            let mut drawing = Vec::new();
            for d in m.drawing {
                let mut o = a.doc.new_object(d.archive, current).map_err(err)?;
                if let (true, Some(src)) = (m.drawn_from_input, a.doc.object(d.source)) {
                    // OURS: what "Copies properties from the input objects" copies.
                    let (s, t) = (&src.attributes, &mut o.attributes);
                    t.color_source = s.color_source;
                    t.color = s.color;
                    t.linetype_source = s.linetype_source;
                    t.linetype = s.linetype;
                    t.linetype_scale = s.linetype_scale;
                    t.print_color_source = s.print_color_source;
                    t.print_color = s.print_color;
                    t.print_width_source = s.print_width_source;
                    t.print_width = s.print_width;
                }
                drawing.push((d.path, d.source, d.settings, o));
            }
            let mut taken: Vec<String> = (a.doc.groups().iter())
                .map(|g| g.name.to_lowercase())
                .collect();
            let mut tx = a.doc.begin(name);
            let done = (|| {
                let mut groups: Vec<(hd::Id, hd::Id)> = Vec::new();
                for (path, source, settings, mut o) in drawing {
                    o.attributes.layer = match tx.document().layer_by_path(&path) {
                        Some(id) => id,
                        None => tx.add_layer_path(&path, &settings)?,
                    };
                    if m.drawn_grouped {
                        let g = match groups.iter().find(|(s, _)| *s == source) {
                            Some((_, g)) => *g,
                            None => {
                                let n = (1..)
                                    .map(|n| format!("Group{n:02}"))
                                    .find(|n| !taken.contains(&n.to_lowercase()))
                                    .expect("unbounded");
                                taken.push(n.to_lowercase());
                                let g = tx.add_group(&n)?;
                                groups.push((source, g));
                                g
                            }
                        };
                        o.attributes.groups = vec![g];
                    }
                    tx.add_object(o)?;
                }
                for o in replace {
                    tx.replace_object(o)?;
                }
                for id in &m.rewrite {
                    tx.rewrite_object(*id)?;
                }
                for id in &m.delete {
                    tx.delete_object(*id)?;
                }
                for o in add {
                    tx.add_object(o)?;
                }
                Ok::<_, hd::Error>(())
            })();
            done.map_err(err)?;
            tx.commit();
            Ok(())
        })();
        if let Err(e) = done {
            return self.exc_end(format!("{name}: {e}"), false);
        }
        if let Err(e) = self.history.refresh(&mut self.scene.doc) {
            return self.exc_end(format!("{name}: {e}"), false);
        }
        self.scene.rebuild();
        self.sel_parts.clear();
        self.exc_end(m.report, true)
    }
}

const OP_UNTRIM_LOOP: u32 = 5;
const OP_LOOP_EDGES: u32 = 6;
const OP_OUTER_EDGES: u32 = 12;

/// Untrim (#1439) and Silhouette (#1433), NEW in the native host:
///
/// * Untrim: the loop of one picked trim edge removed from its surface -- a hole closes,
///   an outer trim gives way to the surface's natural bounds (a plane: the face's own UV
///   rectangle) with the holes kept. The surface is the source's own, never refit.
///   `KeepTrimObjects=Yes` also keeps the removed loop as one exact curve.
/// * Silhouette: the exact outline curves of surfaces and polysurfaces for the active
///   view, parallel or perspective (geometry_core `silhouette_v1` / `silhouette_from_v1`:
///   cylinder rulings, cone generators, sphere circles (in perspective the circle where the
///   eye's cone touches), an on-axis torus's two circles, cut to each face, and the edges
///   where a face toward the camera meets one that is not), on the current layer.
///
/// OURS (reported): Untrim on a polysurface face only takes a loop no other face shares;
/// Untrim `AllSimilar=Yes` on a polysurface face, Silhouette
/// `InternalEdges=Yes` and outlines that are no analytic curve (a torus seen off its axis or
/// in perspective, freeform faces) say "not implemented yet"; meshes are refused.
impl App {
    pub(super) fn untrim_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if text.is_empty() {
            return self.exc_end("Untrim cancelled".into(), false);
        }
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
            None => (text.to_string(), None),
        };
        if opt.eq_ignore_ascii_case("KeepTrimObjects") {
            r.keep_trims = match val.as_deref() {
                Some("yes") => true,
                Some("no") => false,
                _ => !r.keep_trims,
            };
        } else if !opt.is_empty()
            && "allsimilar".starts_with(&opt.to_ascii_lowercase())
            && opt.len() >= 2
        {
            r.all_similar = match val.as_deref() {
                Some("yes") => true,
                Some("no") => false,
                _ => !r.all_similar,
            };
        } else {
            return self.exc_say(format!(
                "Untrim: {text} -- typed edges are not implemented yet; pick the trim edge"
            ));
        }
        self.sync();
        quiet()
    }

    /// Untrim: edge `edge` (0-based OCCT edge order) of object `id` picked.
    pub(super) fn untrim_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let Some((keep, similar)) = self.exc.as_ref().map(|r| (r.keep_trims, r.all_similar)) else {
            return Changed::default();
        };
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(
                "Untrim: no document: edits need the native document".into(),
                false,
            );
        };
        let Some(master) = a.doc.object(id).and_then(|o| o.master.as_ref()) else {
            return self.exc_say(format!(
                "Untrim: {label} is not a surface with an exact master -- pick another edge"
            ));
        };
        // A polysurface face too: the kernel refuses a loop another face shares an edge
        // (or, for an outer loop, a vertex) of, and replaces the face in place otherwise.
        let faces = face_count(master);
        if faces == 0 {
            return self.exc_say(format!("Untrim: {label} has no faces -- pick another edge"));
        }
        if similar && faces > 1 {
            return self.exc_say(format!(
                "Untrim: AllSimilar=Yes on a polysurface face is not implemented yet -- \
                 {label} has {faces} faces; use AllSimilar=No"
            ));
        }
        let (bytes, format) = match a.doc.master_source(id, "Untrim") {
            Ok(s) => s,
            Err(e) => return self.exc_say(format!("Untrim: {label}: {}", e.message())),
        };
        self.face_edit_spawn(Kind::Untrim, move || {
            if similar {
                untrim_similar_made(id, label, &bytes, format, edge, keep)
            } else {
                untrim_made(id, label, &bytes, format, edge, keep)
            }
        })
    }

    /// Silhouette: preselected objects run at once.
    pub(super) fn silhouette_start(&mut self, mut r: Running) -> Changed {
        r.set = self.selected_ids();
        let ready = !r.set.is_empty();
        self.exc = Some(r);
        if ready {
            return self.silhouette_run();
        }
        self.sync();
        quiet()
    }

    pub(super) fn silhouette_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            let ids = self.selected_ids();
            if ids.is_empty() {
                return self.exc_end("Silhouette cancelled".into(), false);
            }
            self.exc.as_mut().expect("running").set = ids;
            return self.silhouette_run();
        }
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
            None => (text.to_string(), None),
        };
        if opt.eq_ignore_ascii_case("InternalEdges") {
            if val.as_deref() != Some("no") {
                return self.exc_say(
                    "Silhouette: InternalEdges=Yes is not implemented yet; use DupEdge for the \
                     edges"
                        .into(),
                );
            }
            self.sync();
            return quiet();
        }
        self.exc_say(format!("Silhouette: unknown option {text}"))
    }

    /// The active view: a parallel view's direction (camera to target), or a perspective
    /// view's eye point (reference help: the outline is based on the current view).
    fn silhouette_direction(&self) -> Result<SilhouetteView, String> {
        let v = (self.scene.views.get(self.scene.active)).ok_or("there is no active view")?;
        if !v.camera.parallel {
            return Ok(SilhouetteView::Eye(v.camera.eye()));
        }
        Ok(SilhouetteView::Along(crate::camera::rotate(
            v.camera.rotation,
            [0.0, 0.0, -1.0],
        )))
    }

    fn silhouette_run(&mut self) -> Changed {
        let direction = match self.silhouette_direction() {
            Ok(d) => d,
            Err(e) => return self.exc_end(format!("Silhouette: {e}"), false),
        };
        let set = self.exc.as_ref().map(|r| r.set.clone()).unwrap_or_default();
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(
                "Silhouette: no document: edits need the native document".into(),
                false,
            );
        };
        let mut inputs = Vec::new();
        let mut notes = Vec::new();
        for id in set {
            let label = self.label_of(id);
            match self.geometry_of(id) {
                Some(Geometry::Mesh { .. }) => {
                    notes.push(format!("{label} (meshes are not implemented yet)"));
                    continue;
                }
                Some(Geometry::Curve(_) | Geometry::Point(_)) | None => {
                    notes.push(format!("{label} (not a surface or polysurface)"));
                    continue;
                }
                _ => {}
            }
            match a.doc.master_source(id, "Silhouette") {
                Ok((bytes, format)) => inputs.push((id, label, bytes, format)),
                Err(e) => notes.push(format!("{label} ({})", e.message())),
            }
        }
        if inputs.is_empty() {
            let why = if notes.is_empty() {
                "nothing selected".to_string()
            } else {
                format!("nothing to do: skipped {}", notes.join(", "))
            };
            return self.exc_end(format!("Silhouette: {why}"), false);
        }
        self.face_edit_spawn(Kind::Silhouette, move || {
            silhouette_made(inputs, direction, notes)
        })
    }
}

fn untrim_made(
    id: hd::Id,
    label: String,
    bytes: &[u8],
    format: u32,
    edge: u32,
    keep: bool,
) -> Result<FaceEditMade, String> {
    let err = |e: hd::Error| e.message().to_string();
    let face =
        hd::Document::face_edited(bytes, OP_UNTRIM_LOOP, &[edge], 0.0, format).map_err(err)?;
    let (p, _) = prepared(face)?;
    let mut curves = Vec::new();
    if keep {
        let lp =
            hd::Document::face_edited(bytes, OP_LOOP_EDGES, &[edge], 0.0, format).map_err(err)?;
        curves = joined_curves(&lp)?.into_iter().map(|c| (id, c)).collect();
    }
    let report = if keep {
        format!(
            "Untrim: removed a trim from {label}, kept it as {} curve(s)",
            curves.len()
        )
    } else {
        format!("Untrim: removed a trim from {label}")
    };
    Ok(FaceEditMade {
        replace: vec![(id, p)],
        curves,
        report,
        ..Default::default()
    })
}

/// Untrim AllSimilar=Yes on a one-face surface: a picked hole edge removes every hole,
/// a picked outer-trim edge replaces the whole outer trim by the natural bounds (holes kept).
fn untrim_similar_made(
    id: hd::Id,
    label: String,
    bytes: &[u8],
    format: u32,
    edge: u32,
    keep: bool,
) -> Result<FaceEditMade, String> {
    let err = |e: hd::Error| e.message().to_string();
    let edit = |op: u32, picks: &[u32]| {
        hd::Document::face_edited(bytes, op, picks, 0.0, format).map_err(err)
    };
    let edges = |op: u32, picks: &[u32]| crate::exact::edge_curves_of(&edit(op, picks)?);
    let picked = edges(OP_LOOP_EDGES, &[edge])?;
    let outer = edges(OP_OUTER_EDGES, &[0])?;
    let hole = picked.iter().any(|c| !outer.contains(c));
    if !hole {
        return untrim_made(id, label, bytes, format, edge, keep);
    }
    let (p, _) = prepared(edit(OP_REMOVE_HOLES, &[0])?)?;
    let hole_edges: Vec<NurbsCurve> = edges(OP_BORDER, &[0])?
        .into_iter()
        .filter(|c| !outer.contains(c))
        .collect();
    let removed = join_edge_curves(hole_edges)?;
    let n = removed.len();
    let curves = if keep {
        removed.into_iter().map(|c| (id, c)).collect()
    } else {
        Vec::new()
    };
    let report = if keep {
        format!("Untrim: removed {n} hole(s) from {label}, kept them as {n} curve(s)")
    } else {
        format!("Untrim: removed {n} hole(s) from {label}")
    };
    Ok(FaceEditMade {
        replace: vec![(id, p)],
        curves,
        report,
        ..Default::default()
    })
}

type SilhouetteIn = (hd::Id, String, Arc<[u8]>, u32);

/// How Silhouette looks at the objects.
#[derive(Clone, Copy)]
enum SilhouetteView {
    /// A parallel view along this direction (camera to target).
    Along([f64; 3]),
    /// A perspective view from this eye point.
    Eye([f64; 3]),
}

fn silhouette_made(
    inputs: Vec<SilhouetteIn>,
    direction: SilhouetteView,
    mut notes: Vec<String>,
) -> Result<FaceEditMade, String> {
    let mut curves = Vec::new();
    for (id, label, bytes, format) in inputs {
        let outline = match direction {
            SilhouetteView::Along(d) => hd::Document::silhouette_of(&bytes, d, format),
            SilhouetteView::Eye(e) => hd::Document::silhouette_from(&bytes, e, format),
        };
        match outline
            .map_err(|e| e.message().to_string())
            .and_then(|c| joined_curves(&c))
        {
            Ok(cs) => curves.extend(cs.into_iter().map(|c| (id, c))),
            Err(e) => notes.push(format!("{label}: {e}")),
        }
    }
    let tail = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join("; "))
    };
    let report = if curves.is_empty() {
        format!("Silhouette: no silhouette curves{tail}")
    } else {
        format!("Silhouette: created {} curve(s){tail}", curves.len())
    };
    Ok(FaceEditMade {
        curves,
        report,
        ..Default::default()
    })
}
/// The picked faces' border loops of the master `bytes` as exact curve archives: each loop
/// joined end to end into one curve where the edges join.
fn border_curves(bytes: &[u8], faces: &[u32], format: u32) -> Result<Vec<Arc<[u8]>>, String> {
    let err = |e: hd::Error| e.message().to_string();
    let compound = hd::Document::face_edited(bytes, OP_BORDER, faces, 0.0, format).map_err(err)?;
    joined_curves(&compound)
}

/// The edges of the BinTools compound `compound` as exact curve archives, each chain joined
/// end to end into one curve where the edges join.
fn joined_curves(compound: &[u8]) -> Result<Vec<Arc<[u8]>>, String> {
    join_edge_curves(crate::exact::edge_curves_of(compound)?)
}

/// `curves` joined end to end into one curve where they join.
fn join_edge_curves(curves: Vec<NurbsCurve>) -> Result<Vec<Arc<[u8]>>, String> {
    let tol = crate::commands::DOCUMENT_TOLERANCE;
    let mut out = Vec::new();
    for chain in super::effects_curves::chains(&curves, tol)? {
        let members: Vec<NurbsCurve> = chain.iter().map(|&(k, _)| curves[k].clone()).collect();
        match super::effects_curves::join_all(&members, tol)? {
            Some((_, archive)) => out.push(archive),
            None => {
                for c in members {
                    out.push(crate::authority::encode(&Geometry::Curve(c))?);
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn prepared(bytes: Vec<u8>) -> Result<(hd::PreparedObject, u64), String> {
    let err = |e: hd::Error| e.message().to_string();
    let m = hd::Master::measure(bytes.into()).map_err(err)?;
    let faces = face_count(&m);
    Ok((
        hd::Document::prepare_master_object(m, None).map_err(err)?,
        faces,
    ))
}

/// A face edit's whole OCCT work (the worker's in a live session).
fn face_edit_made(
    kind: Kind,
    inputs: Vec<FaceIn>,
    keep_trims: bool,
    limit: f64,
    mut notes: Vec<String>,
    carry: Carry,
) -> Result<FaceEditMade, String> {
    let name = kind.name();
    let err = |e: hd::Error| e.message().to_string();
    let mut m = FaceEditMade::default();
    // UnrollSrf: the curves to carry as exact shapes, and what went along.
    let carry_shapes = carry
        .curves
        .into_iter()
        .map(|s| s.shape())
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let carry_refs: Vec<&[u8]> = carry_shapes.iter().map(|s| &s[..]).collect();
    let curves_in = carry_refs
        .iter()
        .map(|s| carry_curve_count(s))
        .sum::<usize>();
    let mut carried_curves = 0usize;
    let mut point_placed = vec![false; carry.points.len()];
    let mut pieces = 0usize;
    let mut count = 0usize;
    let mut kept_trims = 0usize;
    let mut faces_before = 0u32;
    let mut faces_after = 0u64;
    let mut merged_edges = 0usize;
    let mut unjoined = 0usize;
    for i in inputs {
        let all: Vec<u32> = if i.faces.is_empty() {
            (0..i.total).collect()
        } else {
            i.faces.clone()
        };
        match kind {
            Kind::DupFaceBorder => match border_curves(&i.bytes, &all, i.format) {
                Ok(cs) => {
                    count += cs.len();
                    m.curves.extend(cs.into_iter().map(|c| (i.id, c)));
                }
                Err(e) => notes.push(format!("{}: {e}", i.label)),
            },
            Kind::UntrimAll => {
                let mut done = Vec::new();
                let mut trims = Vec::new();
                for &f in &all {
                    let face = hd::Document::face_edited(&i.bytes, OP_UNTRIM, &[f], 0.0, i.format);
                    match face.map_err(err).and_then(prepared) {
                        Ok((p, _)) => {
                            done.push((f, p));
                            if keep_trims {
                                trims.extend(border_curves(&i.bytes, &[f], i.format)?);
                            }
                        }
                        Err(e) => notes.push(format!("{} face {}: {e}", i.label, f + 1)),
                    }
                }
                if done.is_empty() {
                    continue;
                }
                count += done.len();
                kept_trims += trims.len();
                m.curves.extend(trims.into_iter().map(|c| (i.id, c)));
                if i.total == 1 {
                    let (_, p) = done.pop().expect("one face");
                    m.replace.push((i.id, p));
                } else if done.len() as u32 == i.total {
                    m.delete.push(i.id);
                    m.add.extend(done.into_iter().map(|(_, p)| (i.id, p)));
                } else {
                    let gone: Vec<u32> = done.iter().map(|(f, _)| *f).collect();
                    let rest =
                        hd::Document::faces_removed(&i.bytes, &gone, i.format).map_err(|_| {
                            format!(
                                "untrimming those faces would split {} -- not implemented yet",
                                i.label
                            )
                        })?;
                    m.replace.push((i.id, prepared(rest)?.0));
                    m.add.extend(done.into_iter().map(|(_, p)| (i.id, p)));
                }
            }
            Kind::UnrollSrf => {
                // Explode=No keeps the faces joined where their developments meet exactly.
                let joined = limit < 0.5;
                match hd::Document::faces_unrolled_with(
                    &i.bytes,
                    &all,
                    i.format,
                    joined,
                    &carry_refs,
                    &carry.points,
                ) {
                    Ok(u) => {
                        count += all.len();
                        for p in u.parts {
                            m.add.push((i.id, prepared(p)?.0));
                            pieces += 1;
                        }
                        if let Some(c) = u.curves {
                            // Each carried curve stays its own exact NURBS curve.
                            for curve in crate::exact::edge_curves_of(&c)? {
                                let g = Geometry::Curve(curve);
                                m.curves.push((i.id, crate::authority::encode(&g)?));
                                carried_curves += 1;
                            }
                        }
                        for (k, p) in u.points.iter().enumerate() {
                            if let (Some(p), false) = (p, point_placed[k]) {
                                point_placed[k] = true;
                                let g = Geometry::Point(*p);
                                m.curves.push((i.id, crate::authority::encode(&g)?));
                            }
                        }
                    }
                    Err(_) => {
                        let bad = all
                            .iter()
                            .find(|&&f| {
                                hd::Document::faces_unrolled(&i.bytes, &[f], i.format).is_err()
                            })
                            .map_or(String::new(), |f| format!(" face {}", f + 1));
                        notes.push(format!(
                            "{}{bad}: not developable exactly -- planes, cylinders and cones \
                             with straight or circular trims unroll; double curvature (sphere, \
                             torus) needs Smash, and free-form surfaces are not implemented \
                             yet",
                            i.label
                        ));
                    }
                }
            }
            Kind::UntrimHoles
            | Kind::MergeAllCoplanarFaces
            | Kind::MergeCoplanarFace
            | Kind::RemoveEdge
            | Kind::UnjoinEdge => {
                let (op, faces, lim) = match kind {
                    Kind::UntrimHoles => (OP_REMOVE_HOLES, i.faces.clone(), limit),
                    Kind::MergeCoplanarFace => (OP_MERGE_PICKED, i.faces.clone(), limit),
                    // RemoveEdge: `faces` holds the one picked EDGE (0-based edge order).
                    Kind::RemoveEdge => (OP_REMOVE_EDGE, i.faces.clone(), 0.0),
                    // UnjoinEdge: `faces` holds the picked EDGES (0-based edge order).
                    Kind::UnjoinEdge => (OP_UNJOIN_EDGES, i.faces.clone(), 0.0),
                    _ => (OP_MERGE_COPLANAR, Vec::new(), 0.0),
                };
                let r = hd::Document::face_edited(&i.bytes, op, &faces, lim, i.format);
                match r.map_err(err).and_then(prepared) {
                    Ok((p, after)) => {
                        count += 1;
                        if kind == Kind::UnjoinEdge {
                            unjoined += faces.len();
                        }
                        faces_before += i.total;
                        faces_after += after;
                        m.replace.push((i.id, p));
                    }
                    Err(e) => notes.push(format!("{}: {e}", i.label)),
                }
            }
            Kind::MergeAllEdges => {
                let before = hd::Document::edge_count(&i.bytes).map_err(err)?;
                let r = hd::Document::face_edited(&i.bytes, OP_MERGE_ALL_EDGES, &[], 0.0, i.format);
                match r.map_err(err) {
                    Ok(bytes) => {
                        let after = hd::Document::edge_count(&bytes).map_err(err)?;
                        count += 1;
                        merged_edges += before.saturating_sub(after);
                        m.replace.push((i.id, prepared(bytes)?.0));
                    }
                    Err(e) => notes.push(format!("{}: {e}", i.label)),
                }
            }
            _ => return Err("not a face command".into()),
        }
    }
    let tail = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join("; "))
    };
    m.report = match kind {
        Kind::DupFaceBorder if count == 0 => format!("{name}: no border curves{tail}"),
        Kind::DupFaceBorder => format!("{name}: created {count} curve(s){tail}"),
        Kind::UntrimAll if count == 0 => format!("{name}: nothing was untrimmed{tail}"),
        Kind::UntrimAll if keep_trims => format!(
            "{name}: untrimmed {count} face(s), kept {kept_trims} trim curve(s){tail}"
        ),
        Kind::UntrimAll => format!("{name}: untrimmed {count} face(s){tail}"),
        Kind::UnrollSrf if count == 0 => format!("{name}: nothing was unrolled{tail}"),
        Kind::UnrollSrf => {
            let placed = point_placed.iter().filter(|p| **p).count();
            let mut with = String::new();
            if pieces != count {
                with.push_str(&format!(" as {pieces} joined piece(s)"));
            }
            if carried_curves + placed > 0 {
                with.push_str(&format!(
                    ", carried {carried_curves} curve(s) and {placed} point(s)"
                ));
            }
            let left = curves_in.saturating_sub(carried_curves) + point_placed.len() - placed;
            if left > 0 {
                with.push_str(&format!(
                    ", {left} not on the surface (or not exactly developable: on a cylinder or \
                     cone only rings and rulings) left out"
                ));
            }
            format!("{name}: unrolled {count} face(s) flat{with}{tail}")
        }
        Kind::UntrimHoles if count == 0 => format!("{name}: no holes were removed{tail}"),
        Kind::UntrimHoles => format!(
            "{name}: removed holes from {count} object(s), {faces_before} faces to {faces_after}{tail}"
        ),
        Kind::RemoveEdge if count == 0 => format!("{name}: no edge was removed{tail}"),
        Kind::RemoveEdge => {
            format!("{name}: removed 1 edge, {faces_before} faces to {faces_after}{tail}")
        }
        Kind::UnjoinEdge if count == 0 => format!("{name}: no edge was unjoined{tail}"),
        Kind::UnjoinEdge => format!("{name}: unjoined {unjoined} edge(s){tail}"),
        Kind::MergeAllEdges if count == 0 => format!("{name}: no edges to merge{tail}"),
        Kind::MergeAllEdges => format!(
            "{name}: merged {merged_edges} edge(s) of {count} object(s){tail}"
        ),
        Kind::MergeCoplanarFace if count == 0 => format!("{name}: nothing was merged{tail}"),
        Kind::MergeCoplanarFace => {
            format!("{name}: merged faces, {faces_before} faces to {faces_after}{tail}")
        }
        _ if count == 0 => format!("{name}: no coplanar faces to merge{tail}"),
        _ => format!(
            "{name}: merged coplanar faces of {count} object(s), {faces_before} faces to {faces_after}{tail}"
        ),
    };
    Ok(m)
}

#[cfg(all(test, feature = "exact"))]
pub(super) mod tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::tests::{app, typed};
    use super::*;
    use serde_json::{json, Value};

    extern "C" {
        fn narwhal_geometry_core_face_edit_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    /// geometry_core's face-edit fixture `kind` as a recipe-less exact master object.
    pub(in crate::app) fn with_fixture(kind: u32, background: bool) -> (App, hd::Id) {
        let n =
            unsafe { narwhal_geometry_core_face_edit_fixture_v1(kind, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_face_edit_fixture_v1(kind, b.as_mut_ptr(), b.len()) },
            n
        );
        let mut a = app();
        a.ensure_authority().unwrap();
        a.background_exact = background;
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

    pub(in crate::app) fn summary(a: &App, id: hd::Id) -> serde_json::Map<String, Value> {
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

    pub(in crate::app) fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    pub(in crate::app) fn select(a: &mut App, id: hd::Id) {
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == id.0)
            .unwrap();
        a.scene.selected = vec![k as u32];
    }

    fn pick_face(a: &mut App, id: hd::Id, face: u32) {
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            face,
        )];
    }

    /// The 0-based face of `id` whose own summary passes `f`.
    pub(in crate::app) fn face_where(
        a: &App,
        id: hd::Id,
        f: impl Fn(&serde_json::Map<String, Value>) -> bool,
    ) -> u32 {
        let total = face_count(doc(a).object(id).unwrap().master.as_ref().unwrap()) as u32;
        (0..total)
            .find(|k| {
                let rest: Vec<u32> = (0..total).filter(|j| j != k).collect();
                doc(a)
                    .object_without_faces(id, &rest)
                    .ok()
                    .and_then(|o| o.master)
                    .is_some_and(|m| f(&m.summary))
            })
            .expect("a face there")
    }

    pub(in crate::app) fn at_z(s: &serde_json::Map<String, Value>, z: f64) -> bool {
        let b = &s["bounds"];
        (b[2].as_f64().unwrap() - z).abs() < 1e-9 && (b[5].as_f64().unwrap() - z).abs() < 1e-9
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

    fn eval(c: &NurbsCurve, t: f64) -> [f64; 3] {
        let n =
            narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        n.point(t0 + (t1 - t0) * t)
    }

    fn closed(c: &NurbsCurve) -> bool {
        let (p, q) = (eval(c, 0.0), eval(c, 1.0));
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    /// The top face of a drilled box: a closed 4-sided square and an exact circle, one Undo.
    #[test]
    fn dup_face_border_gives_the_square_and_the_exact_hole_circle() {
        let (mut a, id) = with_fixture(2, false);
        let top = face_where(&a, id, |s| at_z(s, 4.0));
        pick_face(&mut a, id, top);
        let undos = doc(&a).undo_count();
        typed(&mut a, "DupFaceBorder\n");
        assert_eq!(
            last(&a),
            "DupFaceBorder: created 2 curve(s)",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let cs = curves(&a);
        assert_eq!(cs.len(), 2);
        assert!(cs.iter().all(closed));
        let circle = cs
            .iter()
            .find(|c| c.rational)
            .expect("an exact (rational) circle");
        for k in 0..=12 {
            let p = eval(circle, k as f64 / 12.0);
            let r = ((p[0] - 2.0).powi(2) + (p[1] - 2.0).powi(2)).sqrt();
            assert!((r - 1.0).abs() < 1e-9 && (p[2] - 4.0).abs() < 1e-9, "{p:?}");
        }
        let square = cs.iter().find(|c| !c.rational).unwrap();
        assert_eq!(square.order, 2, "straight sides");
        assert_eq!(
            summary(&a, id)["face_types"],
            json!({"PLANE": 6, "CYLINDER": 1})
        );
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());
    }

    /// A cylinder side: its two rim circles, never the seam line.
    #[test]
    fn dup_face_border_of_a_cylinder_side_skips_the_seam() {
        let (mut a, id) = with_fixture(2, false);
        let wall = face_where(&a, id, |s| s["face_types"] == json!({"CYLINDER": 1}));
        pick_face(&mut a, id, wall);
        typed(&mut a, "DupFaceBorder\n");
        let cs = curves(&a);
        assert_eq!(cs.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert!(cs.iter().all(|c| c.rational && closed(c)));
    }

    /// A square face with a hole: the full square, one face; KeepTrimObjects keeps both
    /// borders as curves. Undo brings the hole back.
    #[test]
    fn untrim_all_restores_the_square_and_keeps_trims_on_request() {
        for keep in [false, true] {
            let (mut a, id) = with_fixture(1, false);
            select(&mut a, id);
            let undos = doc(&a).undo_count();
            if keep {
                a.scene.selected.clear();
                typed(&mut a, "UntrimAll\nKeepTrimObjects=Yes\n");
                assert!(a.prompt().contains("KeepTrimObjects=Yes"), "{}", a.prompt());
                select(&mut a, id);
                pick_face(&mut a, id, 0);
                a.exc.as_mut().unwrap().faces = vec![(id, 0)];
                typed(&mut a, "\n");
            } else {
                typed(&mut a, "UntrimAll\n");
            }
            assert!(
                last(&a).starts_with("UntrimAll: untrimmed 1 face(s)"),
                "{}",
                last(&a)
            );
            assert_eq!(doc(&a).undo_count(), undos + 1);
            let s = summary(&a, id);
            assert_eq!(s["face_types"], json!({"PLANE": 1}));
            assert_eq!(s["bounds"], json!([-2.0, -2.0, 0.0, 2.0, 2.0, 0.0]));
            let edges = crate::exact::edge_curves_of(
                &doc(&a)
                    .object(id)
                    .unwrap()
                    .master
                    .as_ref()
                    .unwrap()
                    .bintools,
            )
            .unwrap();
            assert_eq!(edges.len(), 4, "the hole is gone");
            assert_eq!(curves(&a).len(), if keep { 2 } else { 0 });
            // Running it again: nothing to untrim, no Undo record.
            let undos = doc(&a).undo_count();
            select(&mut a, id);
            typed(&mut a, "UntrimAll\n");
            assert!(last(&a).contains("nothing was untrimmed"), "{}", last(&a));
            assert_eq!(doc(&a).undo_count(), undos);
        }
    }

    /// A drilled box (through and blind): back to an airtight 6-face box of volume 64.
    #[test]
    fn untrim_holes_closes_drilled_boxes_exactly() {
        for kind in [2, 3] {
            let (mut a, id) = with_fixture(kind, false);
            select(&mut a, id);
            typed(&mut a, "UntrimHoles\n");
            assert!(
                last(&a).starts_with("UntrimHoles: removed holes"),
                "{}",
                last(&a)
            );
            let s = summary(&a, id);
            assert_eq!(s["face_types"], json!({"PLANE": 6}), "kind {kind}");
            assert_eq!(s["airtight"], Value::Bool(true));
            assert!((s["volume"].as_f64().unwrap() - 64.0).abs() < 1e-9);
            typed(&mut a, "Undo\n");
            assert_eq!(summary(&a, id)["face_types"]["CYLINDER"], json!(1));
        }
    }

    /// MaximumEdgeLength 5 removes the r=0.5 hole (loop 3.14) and keeps the r=1.5 one.
    #[test]
    fn untrim_holes_maximum_edge_length_keeps_the_big_hole() {
        let (mut a, id) = with_fixture(4, false);
        let top = face_where(&a, id, |s| at_z(s, 4.0));
        typed(&mut a, "UntrimHoles\nMaximumEdgeLength=5\n");
        assert!(a.prompt().contains("MaximumEdgeLength=5"), "{}", a.prompt());
        a.exc_pick_face(id, top + 1);
        typed(&mut a, "\n");
        let s = summary(&a, id);
        assert_eq!(
            s["face_types"],
            json!({"PLANE": 6, "CYLINDER": 1}),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(s["airtight"], Value::Bool(true));
        typed(&mut a, "UntrimHoles\nAll=No\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, "KeepTrimObjects=Yes\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "UntrimHoles cancelled");
    }

    /// Two unmerged abutting boxes (10 faces) merge to an airtight 6-face box; again: nothing
    /// to merge and no Undo record.
    #[test]
    fn merge_all_coplanar_faces_gives_six_faces_once() {
        let (mut a, id) = with_fixture(0, false);
        select(&mut a, id);
        let undos = doc(&a).undo_count();
        typed(&mut a, "MergeAllCoplanarFaces\n");
        assert_eq!(
            last(&a),
            "MergeAllCoplanarFaces: merged coplanar faces of 1 object(s), 10 faces to 6"
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let s = summary(&a, id);
        assert_eq!(s["face_types"], json!({"PLANE": 6}));
        assert_eq!(s["airtight"], Value::Bool(true));
        select(&mut a, id);
        typed(&mut a, "MergeAllCoplanarFaces\n");
        assert!(
            last(&a).contains("no coplanar faces to merge"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        // Picked after the command starts: the prompt, then Enter.
        let (mut b, id) = with_fixture(6, false);
        typed(&mut b, "MergeAllCoplanarFaces\n");
        assert!(
            b.prompt().starts_with("Select polysurfaces"),
            "{}",
            b.prompt()
        );
        select(&mut b, id);
        typed(&mut b, "\n");
        assert_eq!(
            summary(&b, id)["face_types"],
            json!({"PLANE": 6, "CYLINDER": 1})
        );
    }

    /// In a live session the OCCT work runs on the worker: the UI thread measures nothing
    /// before the commit, and the result equals the synchronous one.
    #[test]
    fn live_face_edits_run_on_the_worker() {
        let run = |background: bool| {
            let (mut a, id) = with_fixture(2, background);
            select(&mut a, id);
            let before = counters();
            typed(&mut a, "UntrimHoles\n");
            if background {
                assert!(a.exact_job_running());
                assert_eq!(counters(), before, "no OCCT work on the UI thread");
                wait(&mut a);
            }
            (summary(&a, id), last(&a), doc(&a).undo_count())
        };
        assert_eq!(run(true), run(false));
    }

    /// The edges (0-based) of `id` that Untrim takes, by trying each in a fresh app.
    fn untrimmable(kind: u32) -> Vec<u32> {
        (0..8)
            .filter(|&e| {
                let (mut a, id) = with_fixture(kind, false);
                typed(&mut a, "Untrim\n");
                a.untrim_pick(id, e);
                last(&a).starts_with("Untrim: removed a trim")
            })
            .collect()
    }

    #[test]
    fn untrim_closes_the_picked_hole_in_one_undo_and_refuses_natural_edges() {
        let ok = untrimmable(1);
        assert_eq!(
            ok.len(),
            1,
            "only the hole edge of the holed square: {ok:?}"
        );
        for keep in [false, true] {
            let (mut a, id) = with_fixture(1, false);
            let undos = doc(&a).undo_count();
            typed(&mut a, "Untrim\n");
            assert_eq!(
                a.prompt(),
                "Select edge to untrim ( KeepTrimObjects=No  AllSimilar=No ):"
            );
            if keep {
                typed(&mut a, "KeepTrimObjects=Yes\n");
                assert!(a.prompt().contains("KeepTrimObjects=Yes"), "{}", a.prompt());
            }
            a.untrim_pick(id, ok[0]);
            assert!(
                last(&a).starts_with("Untrim: removed a trim from"),
                "{}",
                last(&a)
            );
            assert_eq!(doc(&a).undo_count(), undos + 1, "one Undo record");
            let s = summary(&a, id);
            assert_eq!(s["face_types"], json!({"PLANE": 1}));
            assert_eq!(s["bounds"], json!([-2.0, -2.0, 0.0, 2.0, 2.0, 0.0]));
            let c = curves(&a);
            assert_eq!(c.len(), usize::from(keep));
            if keep {
                assert!(c[0].rational && c[0].order == 3 && closed(&c[0]));
                let p = eval(&c[0], 0.3);
                assert!((p[0].hypot(p[1]) - 1.0).abs() < 1e-9, "the r=1 hole: {p:?}");
            }
            typed(&mut a, "Undo\n");
            assert_eq!(doc(&a).undo_count(), undos);
        }
        // A natural edge: refused by name, nothing recorded.
        let (mut a, id) = with_fixture(1, false);
        let undos = doc(&a).undo_count();
        typed(&mut a, "Untrim\n");
        a.untrim_pick(id, (ok[0] + 1) % 5);
        assert!(
            last(&a).contains("not a trim of one surface"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos);
        // A face of a closed solid shares every edge: refused by name, nothing recorded.
        let (mut a, id) = with_fixture(2, false);
        let undos = doc(&a).undo_count();
        typed(&mut a, "Untrim\n");
        a.untrim_pick(id, 0);
        assert!(
            last(&a).contains("not a trim of one surface"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos);
    }

    /// Untrim AllSimilar: on a disk with two holes, a picked hole edge with AllSimilar=Yes
    /// removes both holes (one Undo record; KeepTrimObjects keeps both loops), with No only
    /// the picked one; a picked outer edge still gives the natural bounds with holes kept.
    #[test]
    fn untrim_all_similar_removes_every_hole_of_the_picked_kind() {
        let edge_count = |a: &App, id: hd::Id| {
            let (bytes, _) = doc(a).master_source(id, "test").unwrap();
            crate::exact::edge_curves_of(&bytes).unwrap().len()
        };
        let (a, id) = with_fixture(21, false);
        assert_eq!(edge_count(&a, id), 3, "the disk and its two holes");
        let run = |similar: &str, keep: bool, e: u32| {
            let (mut a, id) = with_fixture(21, false);
            let undos = doc(&a).undo_count();
            typed(&mut a, "Untrim\n");
            typed(&mut a, &format!("AllSimilar={similar}\n"));
            assert!(
                a.prompt().contains(&format!("AllSimilar={similar}")),
                "{}",
                a.prompt()
            );
            if keep {
                typed(&mut a, "KeepTrimObjects=Yes\n");
            }
            a.untrim_pick(id, e);
            let done = last(&a).starts_with("Untrim: removed");
            let n = done.then(|| edge_count(&a, id));
            if done {
                assert_eq!(doc(&a).undo_count(), undos + 1, "one Undo record");
            }
            (n, curves(&a).len(), last(&a))
        };
        let mut holes = 0;
        for e in 0..3 {
            let (no, _, _) = run("No", false, e);
            let (yes, _, msg) = run("Yes", false, e);
            if no == Some(2) {
                // A hole: No closes only it, Yes closes both.
                holes += 1;
                assert_eq!(yes, Some(1), "{msg}");
                let (_, kept, msg) = run("Yes", true, e);
                assert_eq!(kept, 2, "{msg}");
            } else {
                // The outer trim: the same natural bounds either way, holes kept.
                assert_eq!(yes, no, "{msg}");
            }
        }
        assert_eq!(holes, 2);
        // A polysurface face: AllSimilar=Yes is refused by name.
        let (mut a, id) = with_fixture(15, false);
        typed(&mut a, "Untrim\nAllSimilar=Yes\n");
        a.untrim_pick(id, 0);
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
    }

    /// Untrim on a POLYSURFACE face (#1439 follow-up): the hole of the holed square joined
    /// to a plain square closes, both faces kept and still joined, in one Undo record; the
    /// edges of the outer loops (which share the joining edge) are refused.
    #[test]
    fn untrim_closes_a_hole_in_a_polysurface_face_and_keeps_the_join() {
        let ok = untrimmable(15);
        assert_eq!(ok.len(), 1, "only the hole edge: {ok:?}");
        let (mut a, id) = with_fixture(15, false);
        let undos = doc(&a).undo_count();
        typed(&mut a, "Untrim\n");
        a.untrim_pick(id, ok[0]);
        assert!(
            last(&a).starts_with("Untrim: removed a trim from"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos + 1, "one Undo record");
        let s = summary(&a, id);
        assert_eq!(s["face_types"], json!({"PLANE": 2}));
        assert_eq!(s["bounds"], json!([-2.0, -2.0, 0.0, 6.0, 2.0, 0.0]));
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).undo_count(), undos);
        assert_eq!(summary(&a, id)["face_types"], json!({"PLANE": 2}));
    }

    fn view(a: &mut App, name: &str) {
        a.scene.active = a
            .scene
            .views
            .iter()
            .position(|v| v.name == name)
            .expect(name);
    }

    #[test]
    fn silhouette_of_a_sphere_from_the_top_is_one_exact_circle_on_the_current_layer() {
        let (mut a, id) = with_fixture(8, false);
        view(&mut a, "Top");
        select(&mut a, id);
        let undos = doc(&a).undo_count();
        typed(&mut a, "Silhouette\n");
        assert_eq!(last(&a), "Silhouette: created 1 curve(s)");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let c = curves(&a);
        assert_eq!(c.len(), 1);
        assert!(
            c[0].rational && c[0].order == 3 && closed(&c[0]),
            "a rational circle"
        );
        for t in [0.0, 0.2, 0.45, 0.8] {
            let p = eval(&c[0], t);
            assert!(
                (p[0].hypot(p[1]) - 2.0).abs() < 1e-9 && p[2].abs() < 1e-9,
                "{p:?}"
            );
        }
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());
    }

    /// Reference help: the outline comes from the current view, a perspective one too. A
    /// sphere gives ONE exact circle where the cone from the eye touches it: in the plane
    /// square to the eye line at r^2/D from the centre, radius r*sqrt(D^2-r^2)/D.
    #[test]
    fn silhouette_in_perspective_is_the_exact_circle_of_the_eye_cone() {
        let (mut a, id) = with_fixture(8, false);
        view(&mut a, "Perspective");
        select(&mut a, id);
        let eye = a.scene.views[a.scene.active].camera.eye();
        typed(&mut a, "Silhouette\n");
        assert_eq!(last(&a), "Silhouette: created 1 curve(s)");
        let c = curves(&a);
        assert_eq!(c.len(), 1);
        assert!(c[0].rational && c[0].order == 3 && closed(&c[0]));
        let d = eye.iter().map(|v| v * v).sum::<f64>().sqrt();
        let (r, u) = (2.0, eye.map(|v| v / d));
        let centre = u.map(|v| v * r * r / d);
        let radius = r * (d * d - r * r).sqrt() / d;
        for t in [0.0, 0.2, 0.45, 0.8] {
            let p = eval(&c[0], t);
            let q = [0, 1, 2].map(|i| p[i] - centre[i]);
            let along: f64 = (0..3).map(|i| q[i] * u[i]).sum();
            let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
            assert!(along.abs() < 1e-9, "in the tangent plane: {p:?}");
            assert!((len - radius).abs() < 1e-9, "{len} not {radius}");
            // And on the sphere itself.
            let on = p.iter().map(|v| v * v).sum::<f64>().sqrt();
            assert!((on - r).abs() < 1e-9, "{on}");
        }
    }

    /// A cylinder in perspective: the two rulings whose tangent planes hold the eye.
    #[test]
    fn silhouette_of_a_cylinder_in_perspective_is_two_tangent_rulings() {
        let (mut a, id) = with_fixture(10, false);
        view(&mut a, "Perspective");
        select(&mut a, id);
        let eye = a.scene.views[a.scene.active].camera.eye();
        typed(&mut a, "Silhouette\n");
        let c = curves(&a);
        let rulings: Vec<_> = c
            .iter()
            .filter(|c| {
                let (p, q) = (eval(c, 0.0), eval(c, 1.0));
                c.order == 2 && (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9
            })
            .collect();
        assert_eq!(rulings.len(), 2, "{}", last(&a));
        for l in rulings {
            let p = eval(l, 0.0);
            // The radius at p is square to the line from the eye to p (tangency).
            let dot = p[0] * (eye[0] - p[0]) + p[1] * (eye[1] - p[1]);
            assert!(
                (p[0].hypot(p[1]) - 1.0).abs() < 1e-9 && dot.abs() < 1e-9,
                "{p:?}"
            );
        }
    }

    #[test]
    fn silhouette_refuses_non_analytic_outlines_by_name() {
        let (mut a, id) = with_fixture(9, false);
        view(&mut a, "Top");
        select(&mut a, id);
        typed(&mut a, "Silhouette\n");
        assert_eq!(
            last(&a),
            "Silhouette: created 2 curve(s)",
            "torus: R+r and R-r"
        );
        let mut radii: Vec<f64> = curves(&a)
            .iter()
            .map(|c| {
                let p = eval(c, 0.1);
                p[0].hypot(p[1])
            })
            .collect();
        radii.sort_by(f64::total_cmp);
        assert!(
            (radii[0] - 4.0).abs() < 1e-9 && (radii[1] - 6.0).abs() < 1e-9,
            "{radii:?}"
        );
        let undos = doc(&a).undo_count();
        view(&mut a, "Front");
        select(&mut a, id);
        typed(&mut a, "Silhouette\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos, "nothing recorded");
        // A torus from an eye point has no analytic outline.
        view(&mut a, "Perspective");
        select(&mut a, id);
        typed(&mut a, "Silhouette\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos, "nothing recorded");
        a.scene.selected.clear();
        typed(&mut a, "Silhouette\nInternalEdges=Yes\n");
        assert!(
            last(&a).contains("InternalEdges=Yes is not implemented yet"),
            "{}",
            last(&a)
        );
    }

    #[test]
    fn live_silhouette_runs_on_the_worker() {
        let run = |background: bool| {
            let (mut a, id) = with_fixture(10, background);
            view(&mut a, "Front");
            select(&mut a, id);
            let before = counters();
            typed(&mut a, "Silhouette\n");
            if background {
                assert!(a.exact_job_running());
                assert_eq!(counters(), before, "no OCCT work on the UI thread");
                wait(&mut a);
            }
            (curves(&a).len(), last(&a), doc(&a).undo_count())
        };
        let done = run(false);
        assert_eq!(done.0, 2, "the two rulings: {}", done.1);
        assert_eq!(run(true), done);
    }
    fn replayed(a: &mut App, recipe: &str) -> hd::Id {
        let bytes = crate::exact::replay(recipe).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    /// A cylinder r=2 h=2 unrolls to three planar faces in ONE Undo record: the wall is the
    /// exact 4 pi x 2 rectangle in z = 0, beside the solid, which stays. A sphere is refused
    /// by name with no record.
    #[test]
    fn unroll_srf_lays_a_cylinder_flat_and_refuses_a_sphere() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let id = replayed(&mut a, r#"{"kind":"cylinder","radius":2,"height":2}"#);
        select(&mut a, id);
        let undos = doc(&a).undo_count();
        typed(&mut a, "UnrollSrf\n");
        assert!(
            a.prompt().contains("points on the surface"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\n");
        assert_eq!(
            last(&a),
            "UnrollSrf: unrolled 3 face(s) flat",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        assert_eq!(a.scene.doc.objects.len(), 4, "the solid stays");
        let tau = 4.0 * std::f64::consts::PI;
        let mut walls = 0;
        for o in &a.scene.doc.objects[1..] {
            let s = summary(&a, hd::Id(o.id));
            assert_eq!(s["face_types"], json!({"PLANE": 1}));
            let b: Vec<f64> = serde_json::from_value(s["bounds"].clone()).unwrap();
            assert!(
                b[2].abs() < 1e-12 && b[5].abs() < 1e-12,
                "flat in z = 0: {b:?}"
            );
            assert!(b[0] > 2.0, "beside the solid: {b:?}");
            if ((b[3] - b[0]) - tau).abs() < 1e-9 && ((b[4] - b[1]) - 2.0).abs() < 1e-9 {
                walls += 1;
            }
        }
        assert_eq!(walls, 1, "the wall is the 4 pi x 2 rectangle");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);

        let s = replayed(&mut a, r#"{"kind":"sphere","radius":2}"#);
        a.scene.selected.clear();
        a.sel_parts.clear();
        let undos = doc(&a).undo_count();
        typed(&mut a, "UnrollSrf\n");
        assert!(a.prompt().contains("Explode=Yes"), "{}", a.prompt());
        typed(&mut a, "Labels=Yes\n");
        assert!(
            last(&a).contains("Labels=Yes is not implemented yet"),
            "{}",
            last(&a)
        );
        a.exc_pick_face(s, 1);
        typed(&mut a, "\n");
        typed(&mut a, "\n");
        assert!(last(&a).contains("needs Smash"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos);
    }

    /// UnrollSrf KeepProperties (reference help: keeps the original's properties): No puts
    /// the flat face on the source layer only; Yes gives it the source's name and
    /// colour too.
    #[test]
    fn unroll_srf_keep_properties_copies_name_and_colour() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let id = replayed(&mut a, r#"{"kind":"cylinder","radius":2,"height":2}"#);
        let authority = a.history.authority.as_mut().unwrap();
        let mut named = authority.doc.object(id).unwrap().clone();
        named.attributes.name = "Can".into();
        named.attributes.color_source = 1;
        named.attributes.color = [255, 0, 0, 255];
        authority.step("Name", |t| t.replace_object(named)).unwrap();
        a.sync();
        let source = doc(&a).object(id).unwrap().attributes.clone();
        for keep in [false, true] {
            a.scene.selected.clear();
            a.sel_parts.clear();
            typed(&mut a, "UnrollSrf\n");
            if keep {
                typed(&mut a, "KeepProperties=Yes\n");
                assert!(a.prompt().contains("KeepProperties=Yes"), "{}", a.prompt());
            } else {
                assert!(a.prompt().contains("KeepProperties=No"), "{}", a.prompt());
            }
            a.exc_pick_face(id, 1);
            typed(&mut a, "\n");
            // The second step: no curves to carry.
            typed(&mut a, "\n");
            assert_eq!(last(&a), "UnrollSrf: unrolled 1 face(s) flat");
            let made: Vec<hd::Id> = a.scene.doc.objects[1..]
                .iter()
                .map(|o| hd::Id(o.id))
                .collect();
            assert_eq!(made.len(), 1);
            for m in made {
                let at = &doc(&a).object(m).unwrap().attributes;
                assert_eq!(at.layer, source.layer);
                if keep {
                    assert_eq!(at, &source, "the source's properties");
                } else {
                    assert!(at.name.is_empty() && at.color_source != 1, "{at:?}");
                }
            }
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 1);
        }
    }

    /// Reference help: the second step carries curves and points on the surface. A circle
    /// round a radius-2 cylinder's wall becomes a straight line of the exact arc length
    /// 4 pi, a point on the wall lands on the flat rectangle, a point off it is left out
    /// and said; all in ONE Undo record.
    #[test]
    fn unroll_srf_carries_a_circle_and_a_point_on_the_surface() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let cyl = replayed(&mut a, r#"{"kind":"cylinder","radius":2,"height":2}"#);
        typed(&mut a, "Circle\n0,0,1\n2\n");
        typed(&mut a, "Point\n0,2,1\n");
        typed(&mut a, "Point\n10,10,10\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
        let wall = face_where(&a, cyl, |s| s["face_types"] == json!({"CYLINDER": 1}));
        a.scene.selected.clear();
        pick_face(&mut a, cyl, wall);
        let undos = doc(&a).undo_count();
        typed(&mut a, "UnrollSrf\n");
        assert!(
            a.prompt()
                .starts_with("Select curves, text dots, or points on the surface to unroll"),
            "{}",
            a.prompt()
        );
        a.scene.selected = vec![1, 2, 3];
        typed(&mut a, "\n");
        let said = last(&a);
        assert!(
            said.starts_with("UnrollSrf: unrolled 1 face(s) flat, carried 1 curve(s) and 1 point(s), 1 not on the surface"),
            "{said}"
        );
        assert_eq!(doc(&a).undo_count(), undos + 1, "one Undo record");
        let tau = 4.0 * std::f64::consts::PI;
        let (mut lines, mut points) = (0, 0);
        for o in &a.scene.doc.objects[4..] {
            match a.geometry_of(hd::Id(o.id)) {
                Some(Geometry::Curve(c)) => {
                    let n = c.cvs.len();
                    let (p, q) = (&c.cvs[..3], &c.cvs[n - 4..n - 1]);
                    let len = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt();
                    assert_eq!(c.order, 2, "a straight line");
                    assert!((len - tau).abs() < 1e-9, "exact arc length: {len}");
                    assert!(p[2].abs() < 1e-12 && q[2].abs() < 1e-12);
                    // The layout starts level with the solid's lowest y (-2).
                    assert!((p[1] + 1.0).abs() < 1e-9, "1 up the wall: {p:?}");
                    lines += 1;
                }
                Some(Geometry::Point(p)) => {
                    assert!(p[2].abs() < 1e-12 && (p[1] + 1.0).abs() < 1e-9, "{p:?}");
                    points += 1;
                }
                _ => {}
            }
        }
        assert_eq!((lines, points), (1, 1));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// Explode=No keeps two joined planar faces one flat polysurface (reference help:
    /// re-joined along the originally joined edges); Explode=Yes gives two surfaces.
    #[test]
    fn unroll_srf_explode_no_keeps_joined_faces_joined() {
        for (explode, pieces) in [("No", 1usize), ("Yes", 2)] {
            let (mut a, id) = with_fixture(15, false);
            select(&mut a, id);
            typed(&mut a, "UnrollSrf\n");
            typed(&mut a, &format!("Explode={explode}\n"));
            typed(&mut a, "\n");
            assert!(
                last(&a).starts_with("UnrollSrf: unrolled 2 face(s) flat"),
                "{}",
                last(&a)
            );
            let made = &a.scene.doc.objects[1..];
            assert_eq!(made.len(), pieces, "Explode={explode}");
            let planes: u64 = made
                .iter()
                .map(|o| {
                    summary(&a, hd::Id(o.id))["face_types"]["PLANE"]
                        .as_u64()
                        .unwrap()
                })
                .sum();
            assert_eq!(planes, 2);
        }
    }

    #[test]
    fn every_face_command_is_wired() {
        for n in [
            "DupFaceBorder",
            "UntrimAll",
            "UntrimHoles",
            "MergeAllCoplanarFaces",
            "Untrim",
            "UntrimBorder",
            "Silhouette",
            "Connect",
            "Smash",
            "UnrollSrf",
        ] {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
            assert!(crate::help_lines::help_line(n).is_some(), "{n}");
        }
    }
}
