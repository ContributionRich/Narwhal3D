// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact-solid commands the host runs itself (NEW in the native host): ExtractSrf and
//! Contour, MergeEdge (and the face commands of `facecmds`: DupFaceBorder, UntrimAll,
//! UntrimHoles, MergeAllCoplanarFaces, Untrim, Silhouette, UnrollSrf; `rebuild_edges`:
//! RebuildEdges).
//!
//! * ExtractSrf: the picked faces of exact solids and polysurfaces become their own
//!   single-face surfaces. Every face is the source's own OCCT face (geometry_core
//!   `delete_faces_v1` removing all the OTHER faces: never refit, healed or tessellated),
//!   so a cylinder's side stays one CYLINDER face. With `Copy=No` the source becomes the
//!   open polysurface of the remaining faces (an exact open shell, never reported as a
//!   solid). ONE Undo record.
//! * Contour: the selected objects cut by a family of parallel planes `distance` apart
//!   through the base point, in BOTH directions, perpendicular to the picked direction.
//!   Surfaces and solids are sectioned by OCCT (geometry_core `shape_section_v1`: exact
//!   line / arc / NURBS edges, never a polyline from a display mesh), each plane's edges
//!   joined end to end into exact polycurves; curves give the exact points where they
//!   cross a plane. ONE Undo record; nothing found records none.
//! * Section: the selected objects cut by one plane per picked line, through the line and
//!   along the CPlane Z axis (Contour's exact OCCT section path); lines repeat until
//!   Enter, which cuts them all as ONE Undo record. `ExtendSection=No` bounds each plane
//!   to its line's length. OURS: ExtendSection=Yes default; the sections are made at
//!   Enter (the picked lines preview until then).
//!
//! * MergeEdge: two picked adjacent edges of one exact solid or polysurface become ONE
//!   exact edge (geometry_core `merge_edges_v1`: only that pair; faces untouched). A
//!   refused pair reports why and the prompt repeats. ONE Undo record.
//!
//! OURS (intended, reported): the prompt wording; ExtractSrf `Copy=No` and
//! `OutputLayer=Input` defaults; a face of an object with a recipe is its exact `face` recipe
//! replayed (and carries it); a recipe-less master has every other face removed; the
//! remainder keeps no recipe (no recipe kind removes faces); when the removed faces split
//! it so the rest is no single valid shell, each remaining face stays its own surface. Contour: distance default 1; at most `MAX_PLANES` planes;
//! `Range=Yes` keeps only the planes from the base point to the direction point (the
//! direction pick doubles as the range's end); meshes are not implemented yet and say so
//! by name. Contour's AssignProperties, Output and GroupObjectsByContourPlane (typed at
//! the base point prompt) take Section's output path: ByInputObject takes each input's
//! layer and properties, and grouping makes one group per contour plane.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::protocol::StepKind;
use narwhal_host_document as hd;
use serde_json::{json, Value};
use std::sync::Arc;

/// OURS: the most contour planes one run cuts (each is one exact OCCT section).
pub(super) const MAX_PLANES: i64 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    ExtractSrf,
    Contour,
    // PointCloudContour (#1930): `pc_contour`.
    PointCloudContour,
    // PointCloudSection (#96): `pc_section`.
    PointCloudSection,
    Section,
    MergeEdge,
    JoinEdge,
    RebuildEdges,
    RemoveAllNakedMicroEdges,
    DupFaceBorder,
    UntrimAll,
    UntrimHoles,
    MergeAllCoplanarFaces,
    Untrim,
    UntrimBorder,
    Silhouette,
    Make2D,
    EdgeContinuity,
    UnrollSrf,
    MergeCoplanarFace,
    SplitFace,
    CutVolume,
    // FoldFace, RefitTrim (#1726, #1713): `poly_edits`.
    FoldFace,
    RefitTrim,
    SelVolumeObject,
    RemoveEdge,
    UnjoinEdge,
    MergeAllEdges,
    ExtractPipedCurve,
    ConnectSrf,
    // Inset, SolidRepair, ReplaceEdge, ModelBasePoint (#1725, #1724, #1714, #1727):
    // `solid_edits`.
    Inset,
    SolidRepair,
    ReplaceEdge,
    ModelBasePoint,
    PushPull,
}

const NAMES: &[(&str, Kind)] = &[
    ("ExtractSrf", Kind::ExtractSrf),
    ("Contour", Kind::Contour),
    ("PointCloudContour", Kind::PointCloudContour),
    ("PointCloudSection", Kind::PointCloudSection),
    ("Section", Kind::Section),
    ("MergeEdge", Kind::MergeEdge),
    ("JoinEdge", Kind::JoinEdge),
    ("RebuildEdges", Kind::RebuildEdges),
    // RemoveAllNakedMicroEdges (#1913): `micro_edges`.
    ("RemoveAllNakedMicroEdges", Kind::RemoveAllNakedMicroEdges),
    ("DupFaceBorder", Kind::DupFaceBorder),
    ("UntrimAll", Kind::UntrimAll),
    ("UntrimHoles", Kind::UntrimHoles),
    ("MergeAllCoplanarFaces", Kind::MergeAllCoplanarFaces),
    ("Untrim", Kind::Untrim),
    ("UntrimBorder", Kind::UntrimBorder),
    ("Silhouette", Kind::Silhouette),
    // Make2D (#1750): `make2d`.
    ("Make2D", Kind::Make2D),
    ("EdgeContinuity", Kind::EdgeContinuity),
    ("UnrollSrf", Kind::UnrollSrf),
    ("MergeCoplanarFace", Kind::MergeCoplanarFace),
    ("SplitFace", Kind::SplitFace),
    ("CutVolume", Kind::CutVolume),
    // FoldFace, RefitTrim (#1726, #1713): `poly_edits`.
    ("FoldFace", Kind::FoldFace),
    ("RefitTrim", Kind::RefitTrim),
    // `sel_volume_object` (#1739).
    ("SelVolumeObject", Kind::SelVolumeObject),
    // RemoveEdge, MergeAllEdges, ExtractPipedCurve, ConnectSrf (#1701, #1702, #1696,
    // #1694): `srf_edges`.
    ("RemoveEdge", Kind::RemoveEdge),
    // UnjoinEdge (#1722): `srf_edges`.
    ("UnjoinEdge", Kind::UnjoinEdge),
    ("MergeAllEdges", Kind::MergeAllEdges),
    ("ExtractPipedCurve", Kind::ExtractPipedCurve),
    ("ConnectSrf", Kind::ConnectSrf),
    // Inset, SolidRepair, ReplaceEdge, ModelBasePoint (#1725, #1724, #1714, #1727):
    // `solid_edits`.
    ("Inset", Kind::Inset),
    ("SolidRepair", Kind::SolidRepair),
    ("ReplaceEdge", Kind::ReplaceEdge),
    ("ModelBasePoint", Kind::ModelBasePoint),
    // PushPull (#1721): `push_pull`.
    ("PushPull", Kind::PushPull),
];

impl Kind {
    pub(super) fn name(self) -> &'static str {
        NAMES
            .iter()
            .find(|(_, k)| *k == self)
            .map_or("", |(n, _)| n)
    }

    /// The face commands `facecmds` runs (faces picked, or whole objects).
    pub(super) fn is_face_edit(self) -> bool {
        matches!(
            self,
            Kind::DupFaceBorder
                | Kind::UntrimAll
                | Kind::UntrimHoles
                | Kind::MergeAllCoplanarFaces
                | Kind::UnrollSrf
                | Kind::MergeCoplanarFace
                | Kind::SplitFace
                | Kind::RemoveEdge
                | Kind::UnjoinEdge
                | Kind::MergeAllEdges
                | Kind::ExtractPipedCurve
        )
    }

    /// Inset, SolidRepair, ReplaceEdge and ModelBasePoint (`solid_edits`).
    pub(super) fn is_solid_edit(self) -> bool {
        matches!(
            self,
            Kind::Inset | Kind::SolidRepair | Kind::ReplaceEdge | Kind::ModelBasePoint
        )
    }

    /// FoldFace and RefitTrim (`poly_edits`).
    pub(super) fn is_poly_edit(self) -> bool {
        matches!(self, Kind::FoldFace | Kind::RefitTrim)
    }

    /// The face commands that take whole objects only (never picked faces).
    pub(super) fn objects_only(self) -> bool {
        matches!(
            self,
            Kind::MergeAllCoplanarFaces | Kind::MergeAllEdges | Kind::ExtractPipedCurve
        )
    }
}

/// The command names this module runs (for `HOST_RUN_COMMANDS`).
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    NAMES.iter().map(|(n, _)| *n).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Step {
    Faces,
    /// MergeEdge: the first, then the adjacent edge. JoinEdge: the first, then the second.
    /// EdgeContinuity: the first edges.
    Edges,
    /// JoinEdge: joined, but the edges are farther apart than the document tolerance.
    JoinAsk,
    /// EdgeContinuity: the edge that naked first edges are compared with.
    OtherEdge,
    /// EdgeContinuity: measured, the markers show.
    EdgeShown,
    Objects,
    Base,
    Direction(P3),
    Distance(P3, P3),
    /// Section: the start, then the end of a section line.
    SecStart,
    SecEnd(P3),
    /// SplitFace: the point on the picked face (object, 0-based face) its isocurves pass.
    SplitPoint(hd::Id, u32),
    /// FoldFace (object, 0-based face): the axis start, its end, the angle of face A, then
    /// (unless Symmetrical) the angle of face B.
    FoldAxisStart(hd::Id, u32),
    FoldAxisEnd(hd::Id, u32, P3),
    FoldAngleA(hd::Id, u32, P3, P3),
    FoldAngleB(hd::Id, u32, P3, P3, f64),
    /// CutVolume: the closed object, then the cutting box.
    CutObject,
    CutBox(hd::Id),
    /// SelVolumeObject: the closed object.
    Volume,
    /// RebuildEdges: the value of its option.
    Tolerance,
    /// Inset: the distance for the picked face (object, 0-based face).
    InsetDistance(hd::Id, u32),
    /// ReplaceEdge: the replacement curve for the picked edge (object, 0-based edge).
    ReplaceCurve(hd::Id, u32),
    /// ModelBasePoint: the point.
    BasePoint,
    /// PushPull: how far.
    Push,
}

/// Section's output options (MEASURED help: AssignProperties ByCurrentLayer /
/// ByInputObject, Output All / CurvesOnly, GroupObjectsBySectionPlane).
#[derive(Clone, Copy, Default)]
pub(super) struct SectionOpts {
    /// ByInputObject: each result takes its input object's layer and properties.
    by_input: bool,
    /// Output=CurvesOnly. OURS: no object here carries a section style, so Output=All
    /// makes no hatches either and both give curves and points (help: hatches come
    /// only from a section style).
    curves_only: bool,
    /// One new group per section plane.
    group: bool,
}

/// One typed Section/Contour output option (`opt`, its lower-cased value if any) applied
/// to `sec`; a bare name toggles. `group_word` is the command's own grouping option
/// (MEASURED help: Section `GroupObjectsBySectionPlane`, Contour
/// `GroupObjectsByContourPlane`). None: `opt` is not one of these options.
fn section_option(
    sec: &mut SectionOpts,
    opt: &str,
    val: Option<&str>,
    group_word: &str,
) -> Option<Result<(), String>> {
    let opt = opt.to_ascii_lowercase();
    let pick = |v: Option<&str>, yes: &str, no: &str, cur: bool| match v {
        Some(v) if v == yes => Some(true),
        Some(v) if v == no => Some(false),
        None => Some(!cur),
        Some(_) => None,
    };
    Some(match opt.as_str() {
        "assignproperties" => match pick(val, "byinputobject", "bycurrentlayer", sec.by_input) {
            Some(b) => {
                sec.by_input = b;
                Ok(())
            }
            None => Err("AssignProperties must be ByCurrentLayer or ByInputObject".into()),
        },
        "output" => match pick(val, "curvesonly", "all", sec.curves_only) {
            Some(b) => {
                sec.curves_only = b;
                Ok(())
            }
            None => Err("Output must be All or CurvesOnly".into()),
        },
        o if o == group_word => match pick(val, "yes", "no", sec.group) {
            Some(b) => {
                sec.group = b;
                Ok(())
            }
            None => Err(format!("{} must be Yes or No", group_name(group_word))),
        },
        _ => return None,
    })
}

/// The display name of a grouping option word.
fn group_name(word: &str) -> &'static str {
    if word == CONTOUR_GROUP {
        "GroupObjectsByContourPlane"
    } else {
        "GroupObjectsBySectionPlane"
    }
}

/// Contour's grouping option, lower-cased (MEASURED help: GroupObjectsByContourPlane).
const CONTOUR_GROUP: &str = "groupobjectsbycontourplane";
/// Section's grouping option, lower-cased.
const SECTION_GROUP: &str = "groupobjectsbysectionplane";

/// The output options as the prompt shows them.
fn section_opts_text(sec: SectionOpts, group_word: &str) -> String {
    format!(
        "AssignProperties={}  Output={}  {}={}",
        if sec.by_input {
            "ByInputObject"
        } else {
            "ByCurrentLayer"
        },
        if sec.curves_only { "CurvesOnly" } else { "All" },
        group_name(group_word),
        if sec.group { "Yes" } else { "No" }
    )
}

pub(super) struct Running {
    pub(super) kind: Kind,
    pub(super) step: Step,
    /// ExtractSrf: (object, 0-based face) picked.
    pub(super) faces: Vec<(hd::Id, u32)>,
    /// MergeEdge, JoinEdge: (object, 0-based edge) picked so far.
    pub(super) edges: Vec<(hd::Id, u32)>,
    /// JoinEdge: what the picks refer to and the join waiting for an answer.
    pub(super) join: super::join_edge::Session,
    /// Make2D: its options.
    pub(super) make2d: super::make2d::Session,
    /// EdgeContinuity: the picks and what was measured.
    pub(super) continuity: super::edge_continuity::Session,
    /// Contour: the objects.
    pub(super) set: Vec<hd::Id>,
    /// Section: the picked lines (start, end, unit plane normal).
    pub(super) lines: Vec<(P3, P3, P3)>,
    /// Section: ExtendSection.
    extend: bool,
    /// Section: AssignProperties, Output and GroupObjectsBySectionPlane.
    sec: SectionOpts,
    pub(super) copy: bool,
    /// FoldFace: both faces at the same angle (MEASURED option Symmetrical).
    pub(super) symmetrical: bool,
    pub(super) output_input: bool,
    /// UntrimAll: also keep the removed trims as curves.
    pub(super) keep_trims: bool,
    /// Untrim AllSimilar=Yes: every trim of the picked kind (all holes, or the outer trim).
    pub(super) all_similar: bool,
    /// UntrimHoles: the longest hole loop removed (0: every hole).
    pub(super) limit: f64,
    /// UnrollSrf: Explode.
    pub(super) explode: bool,
    /// UnrollSrf: KeepProperties (the flat result takes the source's properties).
    pub(super) keep_props: bool,
    /// UnrollSrf: the curves and points picked to go along (the second step).
    pub(super) carry: Vec<hd::Id>,
    /// MergeCoplanarFace: MergeAllCoplanar.
    pub(super) all_coplanar: bool,
    /// SplitFace: IsoCurves Direction (0 U, 1 V, 2 Both). ReplaceEdge: Mode (0
    /// SelectCurve, 1 ReplaceWithLine, 2 ExtendSideEdges). RefitTrim: Degree (0 Default).
    pub(super) direction: u32,
    /// SplitFace: the drawn polyline's points so far (reference help: the default), and
    /// whether the IsoCurves option took over (a point then splits by isocurves).
    pub(super) split_points: Vec<P3>,
    pub(super) split_iso: bool,
    /// PushPull: DeleteInput.
    pub(super) delete_input: bool,
    /// PushPull: run as `-PushPull`, where a typed distance is along the outward normal
    /// whatever side the cursor is on (reference help).
    pub(super) dashed: bool,
    /// Contour: Range -- only the planes from the base point to the direction point.
    pub(super) range: bool,
    /// PointCloudSection: Output.
    pub(super) pc_output: super::pc_section::Output,
    /// PointCloudContour, PointCloudSection: MaxDistanceToPlane and MinDistanceBetweenPoints.
    pub(super) slab: f64,
    pub(super) min_gap: f64,
    /// Inset: Depth (its distance is `limit`).
    pub(super) depth: f64,
    /// Inset: the first of the two points picked for the distance.
    pub(super) first_point: Option<P3>,
}

pub(super) fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

pub(super) fn edited() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        geometry: true,
    }
}

pub(super) fn typed_point(text: &str) -> Option<P3> {
    let v: Vec<f64> = text
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    (v.len() == text.split(',').count() && (v.len() == 2 || v.len() == 3))
        .then(|| [v[0], v[1], v.get(2).copied().unwrap_or(0.0)])
}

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
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| [a[0] / l, a[1] / l, a[2] / l])
}
fn along(p: P3, d: P3, t: f64) -> P3 {
    [p[0] + d[0] * t, p[1] + d[1] * t, p[2] + d[2] * t]
}

pub(super) fn face_count(m: &hd::Master) -> u64 {
    m.summary
        .get("face_types")
        .and_then(Value::as_object)
        .map_or(0, |f| f.values().filter_map(Value::as_u64).sum())
}

/// The signed distances along `n` from `base` spanned by the box `lo`..`hi`.
fn span(lo: P3, hi: P3, base: P3, n: P3) -> (f64, f64) {
    let mut smin = f64::INFINITY;
    let mut smax = f64::NEG_INFINITY;
    for i in 0..8 {
        let c = [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ];
        let s = dot(sub(c, base), n);
        smin = smin.min(s);
        smax = smax.max(s);
    }
    (smin, smax)
}

/// The plane stations `k` (plane `base + k * distance * n`) that meet the box with
/// corners `lo`, `hi`: both directions from the base point. `None` past `MAX_PLANES`.
pub(super) fn stations(lo: P3, hi: P3, base: P3, n: P3, distance: f64) -> Option<(i64, i64)> {
    let (smin, smax) = span(lo, hi, base, n);
    let eps = 1e-9 * (smax - smin).abs().max(1.0);
    let k0 = ((smin - eps) / distance).ceil();
    let k1 = ((smax + eps) / distance).floor();
    if !(k0.is_finite() && k1.is_finite()) || k1 - k0 + 1.0 > MAX_PLANES as f64 {
        return None;
    }
    Some((k0 as i64, k1 as i64))
}

/// The first point step after the objects: Contour's base point, Section's line start.
fn first_point_step(kind: Kind) -> Step {
    if matches!(kind, Kind::Section | Kind::PointCloudSection) {
        Step::SecStart
    } else {
        Step::Base
    }
}

/// A planar rectangle face recipe centred on `c`, half-sizes `hu` along unit `u` and
/// `hv` along unit `v` (perpendicular to `u`).
fn rect_recipe(c: P3, u: P3, hu: f64, v: P3, hv: f64) -> Value {
    let p = |a: f64, b: f64| {
        let q = along(along(c, u, a * hu), v, b * hv);
        json!([q[0], q[1], q[2]])
    };
    let pts = vec![p(-1., -1.), p(1., -1.), p(1., 1.), p(-1., 1.), p(-1., -1.)];
    json!({"kind": "planar_face", "loops": [[{"ctype": "polyline", "points": pts}]]})
}

/// A planar square face recipe on the plane through `o` with normal `n`, half-size `r`.
fn plane_recipe(o: P3, n: P3, r: f64) -> Value {
    let seed = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = unit(cross(n, seed)).expect("n is a unit vector");
    let v = cross(n, u);
    let c = |a: f64, b: f64| {
        let p = along(along(o, u, a * r), v, b * r);
        json!([p[0], p[1], p[2]])
    };
    let pts = vec![c(-1., -1.), c(1., -1.), c(1., 1.), c(-1., 1.), c(-1., -1.)];
    json!({"kind": "planar_face", "loops": [[{"ctype": "polyline", "points": pts}]]})
}

impl App {
    pub(super) fn exc_command(&mut self, word: &str) -> Option<Changed> {
        let dashed = word.trim_start_matches('_').starts_with('-');
        let word = word.trim_start_matches(['_', '-']);
        let &(name, kind) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let mut r = Running {
            kind,
            step: Step::Objects,
            faces: Vec::new(),
            edges: Vec::new(),
            join: Default::default(),
            make2d: Default::default(),
            continuity: Default::default(),
            set: Vec::new(),
            lines: Vec::new(),
            // OURS: ExtendSection=Yes.
            extend: true,
            sec: SectionOpts::default(),
            copy: false,
            symmetrical: false,
            output_input: true,
            keep_trims: false,
            all_similar: false,
            limit: 0.0,
            // OURS: UnrollSrf Explode=Yes.
            explode: true,
            // OURS: UnrollSrf KeepProperties=No (the result on the source layer only).
            keep_props: false,
            carry: Vec::new(),
            all_coplanar: false,
            direction: 0,
            split_points: Vec::new(),
            split_iso: false,
            delete_input: true,
            dashed,
            range: false,
            // OURS defaults (the help gives none).
            pc_output: super::pc_section::Output::default(),
            slab: super::pc_contour::DEFAULT_SLAB,
            min_gap: 0.0,
            depth: 0.0,
            first_point: None,
        };
        match kind {
            Kind::ExtractSrf => {
                r.step = Step::Faces;
                for &(obj, part, index) in &self.sel_parts {
                    if part == narwhal_host_select::PartKind::Face {
                        r.faces.push((hd::Id(obj.to_le_bytes()), index));
                    }
                }
                if !r.faces.is_empty() {
                    // Preselected faces run at once (as every preselected command).
                    self.exc = Some(r);
                    return Some(self.exc_execute());
                }
            }
            Kind::DupFaceBorder
            | Kind::UntrimAll
            | Kind::UntrimHoles
            | Kind::MergeAllCoplanarFaces
            | Kind::MergeAllEdges
            | Kind::ExtractPipedCurve
            | Kind::UnrollSrf => {
                // OURS: DupFaceBorder output goes to the current layer by default.
                r.output_input = false;
                return Some(self.face_edit_start(r));
            }
            // NEW (#1503, #1504): picked faces of one object; preselected faces run.
            Kind::MergeCoplanarFace | Kind::SplitFace => return Some(self.face_pick_start(r)),
            // NEW (#1505): a closed object, then a box.
            Kind::CutVolume => return Some(self.cut_volume_start(r)),
            // NEW (#1726, #1713): a picked face; preselected faces answer the pick.
            Kind::FoldFace | Kind::RefitTrim => return Some(self.poly_edits_start(r)),
            // NEW (#1739): a preselected closed object answers the prompt.
            Kind::SelVolumeObject => return Some(self.sel_volume_object_start(r)),
            // NEW (#1439): one trim edge picked; KeepTrimObjects as UntrimAll.
            Kind::Untrim => r.step = Step::Edges,
            // NEW (#1635): one outer boundary edge; a preselected one runs at once.
            Kind::UntrimBorder => return Some(self.untrim_border_start(r)),
            // NEW (#1433): preselected objects run at once.
            Kind::Silhouette => return Some(self.silhouette_start(r)),
            // NEW (#1750): selected objects stay selected, Enter draws.
            Kind::Make2D => return Some(self.make2d_start(r)),
            // NEW (#1557): preselected objects run at once.
            Kind::RebuildEdges => return Some(self.rebuild_edges_start(r)),
            // NEW (#1913): preselected objects run at once.
            Kind::RemoveAllNakedMicroEdges => return Some(self.micro_edges_start(r)),
            Kind::MergeEdge => r.step = Step::Edges,
            Kind::RemoveEdge | Kind::UnjoinEdge => return Some(self.remove_edge_start(r)),
            Kind::ConnectSrf => r.step = Step::Edges,
            Kind::Inset | Kind::SolidRepair | Kind::ReplaceEdge | Kind::ModelBasePoint => {
                return Some(self.solid_edits_start(r))
            }
            // NEW (#1721): preselected faces are picked already.
            Kind::PushPull => return Some(self.push_pull_start(r)),
            // NEW (#1545): preselected edges answer the picks.
            Kind::JoinEdge => return Some(self.join_edge_start(r)),
            // NEW (#1560): preselected edges are the first ones.
            Kind::EdgeContinuity => return Some(self.edge_continuity_start(r)),
            Kind::Contour | Kind::Section | Kind::PointCloudContour | Kind::PointCloudSection => {
                let ids = self.selected_ids();
                if kind == Kind::PointCloudSection && !ids.is_empty() {
                    if let Err(e) = self.pc_section_points(&ids) {
                        self.hud.cmd.message(e);
                        return Some(quiet());
                    }
                }
                if !ids.is_empty() {
                    r.set = ids;
                    r.step = first_point_step(kind);
                }
            }
        }
        self.exc = Some(r);
        self.sync();
        Some(quiet())
    }

    pub(super) fn exc_prompt(&self) -> Option<String> {
        let r = self.exc.as_ref()?;
        let yn = |b: bool| if b { "Yes" } else { "No" };
        if r.kind.is_solid_edit() {
            return Some(self.solid_edits_prompt(r));
        }
        Some(match r.step {
            Step::Faces if r.kind.is_face_edit() => self.face_edit_prompt(r),
            Step::Faces if r.kind == Kind::PushPull => super::push_pull::FACES_PROMPT.into(),
            Step::Push => super::push_pull::distance_prompt(r),
            Step::SplitPoint(..) => self.split_face_point_prompt(r),
            Step::Faces if r.kind.is_poly_edit() => self.poly_edits_prompt(r),
            Step::FoldAxisStart(..)
            | Step::FoldAxisEnd(..)
            | Step::FoldAngleA(..)
            | Step::FoldAngleB(..) => self.poly_edits_prompt(r),
            Step::CutObject => "Select a closed surface or polysurface ( InfinitePlane ):".into(),
            Step::CutBox(_) => "Select cutting box:".into(),
            // `solid_edits` answers its own steps above.
            Step::InsetDistance(..) | Step::ReplaceCurve(..) | Step::BasePoint => String::new(),
            Step::Volume => "Select a closed surface or polysurface to select inside:".into(),
            // Reference help: UnrollSrf's second step.
            Step::Objects if r.kind == Kind::UnrollSrf => format!(
                "Select curves, text dots, or points on the surface to unroll. Press Enter \
                 when done ( Explode={} ):",
                yn(r.explode)
            ),
            Step::Objects if r.kind == Kind::MergeAllCoplanarFaces => {
                "Select polysurfaces to merge coplanar faces. Press Enter when done:".into()
            }
            Step::Objects if r.kind == Kind::MergeAllEdges => {
                "Select polysurfaces to merge all edges. Press Enter when done:".into()
            }
            Step::Objects if r.kind == Kind::ExtractPipedCurve => {
                "Select pipes to extract the rail curve from. Press Enter when done:".into()
            }
            Step::Edges if r.kind == Kind::RemoveEdge => "Select edge to remove:".into(),
            Step::Edges if r.kind == Kind::UnjoinEdge => "Select edge to unjoin:".into(),
            Step::Edges if r.kind == Kind::ConnectSrf => super::srf_edges::connect_prompt(r),
            Step::Faces => format!(
                "Select surfaces to extract. Press Enter when done ( Copy={}  OutputLayer={} ):",
                yn(r.copy),
                if r.output_input { "Input" } else { "Current" }
            ),
            Step::Edges if r.kind == Kind::Untrim => format!(
                "Select edge to untrim ( KeepTrimObjects={}  AllSimilar={} ):",
                yn(r.keep_trims),
                yn(r.all_similar)
            ),
            Step::Objects | Step::Tolerance if r.kind == Kind::RebuildEdges => {
                self.rebuild_edges_prompt(r.step)
            }
            Step::Objects if r.kind == Kind::RemoveAllNakedMicroEdges => {
                super::micro_edges::PROMPT.into()
            }
            Step::Edges if r.kind == Kind::UntrimBorder => format!(
                "Select outer boundary edge to untrim ( KeepTrimObjects={} ):",
                yn(r.keep_trims)
            ),
            Step::Objects if r.kind == Kind::Make2D => self.make2d_prompt(r),
            Step::Objects if r.kind == Kind::Silhouette => {
                "Select surfaces or polysurfaces for silhouette. Press Enter when done \
                 ( InternalEdges=No ):"
                    .into()
            }
            Step::Edges if r.kind == Kind::JoinEdge => super::join_edge::prompt(r),
            Step::JoinAsk => self.join_edge_question()?,
            _ if r.kind == Kind::EdgeContinuity => super::edge_continuity::prompt(r).into(),
            Step::OtherEdge | Step::EdgeShown => return None,
            Step::Edges if r.edges.is_empty() => "Select edge to merge:".into(),
            Step::Edges => "Select adjacent edge to merge:".into(),
            Step::Objects if r.kind == Kind::Section => {
                "Select objects for section creation. Press Enter when done:".into()
            }
            Step::Objects if r.kind == Kind::PointCloudContour => {
                "Select points or point clouds for contours. Press Enter when done:".into()
            }
            Step::Objects if r.kind == Kind::PointCloudSection => {
                "Select points or point clouds for sections. Press Enter when done:".into()
            }
            Step::Objects | Step::Tolerance => {
                "Select objects for contours. Press Enter when done:".into()
            }
            Step::Base if r.kind == Kind::PointCloudContour => super::pc_contour::base_prompt(r),
            Step::Base => format!(
                "Base point for contours ( {}  Range={} ):",
                section_opts_text(r.sec, CONTOUR_GROUP),
                yn(r.range)
            ),
            Step::Direction(_) => "Direction perpendicular to contour planes:".into(),
            Step::Distance(..) => "Distance between contours <1>:".into(),
            Step::SecStart if r.kind == Kind::PointCloudSection => {
                super::pc_section::start_prompt(r)
            }
            Step::SecStart => format!(
                "Start of section. Press Enter when done ( ExtendSection={}  {} ):",
                yn(r.extend),
                section_opts_text(r.sec, SECTION_GROUP)
            ),
            Step::SecEnd(_) => "End of section:".into(),
        })
    }

    pub(super) fn exc_step_kind(&self) -> Option<StepKind> {
        match self.exc.as_ref()?.step {
            Step::Base
            | Step::Direction(_)
            | Step::SplitPoint(..)
            | Step::SecStart
            | Step::SecEnd(_)
            | Step::BasePoint => Some(StepKind::Point),
            Step::Distance(..) | Step::Push => Some(StepKind::Distance),
            Step::Objects => Some(StepKind::ObjectsMulti),
            Step::Faces
            | Step::Edges
            | Step::JoinAsk
            | Step::CutObject
            | Step::CutBox(_)
            | Step::Tolerance
            | Step::InsetDistance(..)
            | Step::FoldAxisStart(..)
            | Step::FoldAxisEnd(..)
            | Step::FoldAngleA(..)
            | Step::FoldAngleB(..)
            | Step::ReplaceCurve(..)
            | Step::Volume
            | Step::OtherEdge
            | Step::EdgeShown => None,
        }
    }

    pub(super) fn exc_end(&mut self, msg: String, changed: bool) -> Changed {
        self.exc = None;
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn exc_cancel(&mut self) -> Changed {
        let name = self.exc.as_ref().map_or("Contour", |r| r.kind.name());
        self.exc_end(format!("{name} cancelled"), false)
    }

    pub(super) fn exc_say(&mut self, msg: String) -> Changed {
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    /// Picks a face for ExtractSrf (`id`, 1-based face as `face_at` numbers them):
    /// a second pick of the same face removes it again.
    pub(super) fn exc_pick_face(&mut self, id: hd::Id, face1: u32) {
        let Some(r) = self.exc.as_mut() else { return };
        let f = (id, face1.saturating_sub(1));
        match r.faces.iter().position(|x| *x == f) {
            Some(k) => {
                r.faces.remove(k);
            }
            None => r.faces.push(f),
        }
        let part = (
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            f.1,
        );
        match self.sel_parts.iter().position(|p| *p == part) {
            Some(k) => {
                self.sel_parts.remove(k);
            }
            None => self.sel_parts.push(part),
        }
    }

    pub(super) fn exc_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(step) = self.exc.as_ref().map(|r| r.step) else {
            return Changed::default();
        };
        if let Some(
            (Kind::Inset, Step::InsetDistance(..))
            | (Kind::ReplaceEdge, Step::ReplaceCurve(..))
            | (Kind::ModelBasePoint, _),
        ) = self.exc.as_ref().map(|r| (r.kind, r.step))
        {
            return self.solid_edits_click(x, y);
        }
        if self
            .exc
            .as_ref()
            .is_some_and(|r| r.kind == Kind::EdgeContinuity)
        {
            return self.edge_continuity_click(x, y);
        }
        match step {
            Step::Edges if self.exc.as_ref().is_some_and(|r| r.kind == Kind::JoinEdge) => {
                self.join_edge_click(x, y)
            }
            // The question is answered by Yes, No or Enter, not by a click.
            Step::JoinAsk => quiet(),
            Step::Edges
                if self.exc.as_ref().is_some_and(|r| {
                    matches!(
                        r.kind,
                        Kind::RemoveEdge | Kind::UnjoinEdge | Kind::ConnectSrf
                    )
                }) =>
            {
                self.srf_edge_click(x, y)
            }
            Step::Edges => {
                let hit = self.edge_at(x, y).and_then(|(name, i)| {
                    let o = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id_string() == name)?;
                    Some((hd::Id(o.id), i as u32))
                });
                match hit {
                    Some((id, i)) => {
                        if self.exc.as_ref().is_some_and(|r| r.kind == Kind::Untrim) {
                            return self.untrim_pick(id, i.saturating_sub(1));
                        }
                        if (self.exc.as_ref()).is_some_and(|r| r.kind == Kind::UntrimBorder) {
                            return self.untrim_border_pick(id, i.saturating_sub(1));
                        }
                        if (self.exc.as_ref()).is_some_and(|r| r.kind == Kind::ReplaceEdge) {
                            return self.replace_edge_pick(id, i.saturating_sub(1));
                        }
                        self.merge_edge_pick(id, i.saturating_sub(1))
                    }
                    None => {
                        let name = self.exc.as_ref().map_or("MergeEdge", |r| r.kind.name());
                        self.exc_say(format!(
                            "{name}: there is no edge of a surface, solid or polysurface under \
                             the cursor"
                        ))
                    }
                }
            }
            // RefitTrim picks an edge at its Step::Faces prompt.
            Step::Faces if self.exc.as_ref().is_some_and(|r| r.kind == Kind::RefitTrim) => {
                self.poly_edits_click(x, y)
            }
            Step::Faces => {
                let hit = self.face_at(x, y).and_then(|(name, i)| {
                    let o = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id_string() == name)?;
                    Some((hd::Id(o.id), i))
                });
                match hit {
                    Some((id, i)) => {
                        self.exc_pick_face(id, i);
                        if let Some(c) = self.face_pick_advance() {
                            return c;
                        }
                        self.sync();
                        quiet()
                    }
                    None => {
                        let name = self.exc.as_ref().map_or("ExtractSrf", |r| r.kind.name());
                        self.exc_say(format!(
                            "{name}: there is no face of a solid or polysurface under the cursor"
                        ))
                    }
                }
            }
            Step::SplitPoint(..) => self.split_face_click(x, y),
            Step::FoldAxisStart(..)
            | Step::FoldAxisEnd(..)
            | Step::FoldAngleA(..)
            | Step::FoldAngleB(..) => self.poly_edits_click(x, y),
            Step::CutObject | Step::CutBox(_) => self.cut_volume_click(x, y),
            Step::Volume => self.sel_volume_object_click(x, y),
            Step::Push => self.push_pull_click(x, y),
            // Typed only.
            Step::Tolerance => quiet(),
            Step::Objects => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                if !self.scene.selected.contains(&k) {
                    self.scene.selected.push(k);
                    self.scene.selected.sort_unstable();
                }
                self.sync();
                quiet()
            }
            _ => match self.snapped(x, y).map(|s| s.point) {
                Some(p) => self.exc_point(p),
                None => Changed::default(),
            },
        }
    }

    pub(super) fn exc_point(&mut self, p: P3) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        match r.step {
            Step::Base => r.step = Step::Direction(p),
            Step::Direction(b) => {
                if unit(sub(p, b)).is_none() {
                    return self.exc_say(
                        "Contour: the direction point is on the base point -- pick another".into(),
                    );
                }
                r.step = Step::Distance(b, p);
            }
            Step::Distance(b, _) => {
                return self.exc_distance(dot(sub(p, b), sub(p, b)).sqrt());
            }
            Step::SecStart => r.step = Step::SecEnd(p),
            Step::SecEnd(a) => {
                let name = r.kind.name();
                let z = self.scene.camera().cplane[3];
                let Some(n) = unit(cross(sub(p, a), z)) else {
                    return self.exc_say(format!(
                        "{name}: the section line must not be on its start or along the \
                         CPlane Z axis -- pick another end"
                    ));
                };
                let r = self.exc.as_mut().expect("running");
                r.lines.push((a, p, n));
                r.step = Step::SecStart;
            }
            _ => {}
        }
        self.sync();
        quiet()
    }

    fn exc_distance(&mut self, dist: f64) -> Changed {
        if !(dist > 0.0 && dist.is_finite()) {
            return self.exc_say("Contour: the distance must be greater than 0".into());
        }
        let Some(Step::Distance(b, d)) = self.exc.as_ref().map(|r| r.step) else {
            return Changed::default();
        };
        let (set, opts) = self
            .exc
            .as_ref()
            .map(|r| (r.set.clone(), r.sec))
            .unwrap_or_default();
        let n = unit(sub(d, b)).expect("checked at the direction pick");
        // Range: the direction point is also the end of the range.
        let range = self
            .exc
            .as_ref()
            .is_some_and(|r| r.range)
            .then(|| dot(sub(d, b), n));
        if let Some(r) = self
            .exc
            .as_ref()
            .filter(|r| r.kind == Kind::PointCloudContour)
        {
            let (slab, gap) = (r.slab, r.min_gap);
            return self.pc_contour_run(&set, b, n, dist, range, slab, gap);
        }
        self.contour_run(&set, b, n, dist, range, opts)
    }

    pub(super) fn exc_input(&mut self, line: &str) -> Changed {
        let text = line.trim();
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if r.kind.is_solid_edit() {
            return self.solid_edits_input(text);
        }
        match r.step {
            // `solid_edits` takes its own input above.
            Step::InsetDistance(..) | Step::ReplaceCurve(..) | Step::BasePoint => quiet(),
            Step::JoinAsk => self.join_edge_input(text),
            _ if r.kind == Kind::EdgeContinuity => self.edge_continuity_input(text),
            Step::OtherEdge | Step::EdgeShown => self.exc_cancel(),
            Step::Edges => {
                if r.kind == Kind::JoinEdge {
                    return self.join_edge_input(text);
                }
                if r.kind == Kind::Untrim {
                    return self.untrim_input(text);
                }
                if matches!(
                    r.kind,
                    Kind::RemoveEdge | Kind::UnjoinEdge | Kind::ConnectSrf
                ) {
                    return self.srf_edge_input(text);
                }
                if r.kind == Kind::UntrimBorder {
                    return self.untrim_border_input(text);
                }
                if text.is_empty() {
                    return self.exc_end("MergeEdge cancelled".into(), false);
                }
                self.exc_say(format!(
                    "MergeEdge: {text} -- typed edges are not implemented yet; pick the edges"
                ))
            }
            Step::Faces if r.kind.is_face_edit() => self.face_edit_input(text),
            Step::Faces if r.kind.is_poly_edit() => self.poly_edits_input(text),
            Step::FoldAxisStart(..)
            | Step::FoldAxisEnd(..)
            | Step::FoldAngleA(..)
            | Step::FoldAngleB(..) => self.poly_edits_input(text),
            Step::Faces if r.kind == Kind::PushPull => self.push_pull_faces_input(text),
            Step::Push => self.push_pull_input(text),
            Step::SplitPoint(..) => self.split_face_input(text),
            Step::CutObject | Step::CutBox(_) => self.cut_volume_input(text),
            Step::Volume => self.sel_volume_object_input(text),
            Step::Faces => {
                if text.is_empty() {
                    if r.faces.is_empty() {
                        return self.exc_end("ExtractSrf cancelled".into(), false);
                    }
                    return self.exc_execute();
                }
                let (opt, val) = match text.split_once('=') {
                    Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
                    None => (text.to_string(), None),
                };
                if opt.eq_ignore_ascii_case("Copy") {
                    r.copy = match val.as_deref() {
                        Some("yes") => true,
                        Some("no") => false,
                        _ => !r.copy,
                    };
                } else if opt.eq_ignore_ascii_case("OutputLayer") {
                    r.output_input = match val.as_deref() {
                        Some("input") => true,
                        Some("current") => false,
                        _ => !r.output_input,
                    };
                } else {
                    return self.exc_say(format!("ExtractSrf: unknown option {text}"));
                }
                self.sync();
                quiet()
            }
            Step::Tolerance => self.rebuild_edges_input(text),
            Step::Objects => {
                if r.kind == Kind::RebuildEdges {
                    return self.rebuild_edges_input(text);
                }
                if r.kind == Kind::RemoveAllNakedMicroEdges {
                    return self.micro_edges_input(text);
                }
                if r.kind.objects_only() || r.kind == Kind::UnrollSrf {
                    return self.face_edit_input(text);
                }
                if r.kind == Kind::Make2D {
                    return self.make2d_input(text);
                }
                if r.kind == Kind::Silhouette {
                    return self.silhouette_input(text);
                }
                let name = r.kind.name();
                if !text.is_empty() {
                    return self.exc_say(format!(
                        "{name}: pick the objects, then press Enter (typed names are not \
                         implemented yet)"
                    ));
                }
                let ids = self.selected_ids();
                let r = self.exc.as_mut().expect("running");
                if ids.is_empty() {
                    return self.exc_end(format!("{name} cancelled"), false);
                }
                if r.kind == Kind::PointCloudSection {
                    if let Err(e) = self.pc_section_points(&ids) {
                        return self.exc_end(e, false);
                    }
                }
                let r = self.exc.as_mut().expect("running");
                r.set = ids;
                r.step = first_point_step(r.kind);
                self.sync();
                quiet()
            }
            Step::SecStart | Step::SecEnd(_) if r.kind == Kind::PointCloudSection => {
                self.pc_section_input(text)
            }
            Step::SecStart | Step::SecEnd(_) => self.section_input(text),
            Step::Base
                if text
                    .split('=')
                    .next()
                    .is_some_and(|w| w.trim().eq_ignore_ascii_case("range")) =>
            {
                r.range = match text
                    .split_once('=')
                    .map(|(_, v)| v.trim().to_ascii_lowercase())
                {
                    Some(v) if v == "yes" => true,
                    Some(v) if v == "no" => false,
                    _ => !r.range,
                };
                self.sync();
                quiet()
            }
            Step::Base
                if r.kind == Kind::PointCloudContour
                    && typed_point(text).is_none()
                    && !text.is_empty() =>
            {
                self.pc_contour_option(text)
            }
            Step::Base if typed_point(text).is_none() && !text.is_empty() => {
                let (opt, val) = match text.split_once('=') {
                    Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
                    None => (text.to_string(), None),
                };
                match section_option(&mut r.sec, &opt, val.as_deref(), CONTOUR_GROUP) {
                    Some(Ok(())) => {
                        self.sync();
                        quiet()
                    }
                    Some(Err(e)) => self.exc_say(format!("Contour: {e}")),
                    None => self.exc_say(format!("Contour: {text} is not a point")),
                }
            }
            Step::Base | Step::Direction(_) => match typed_point(text) {
                Some(p) => self.exc_point(p),
                None if text.is_empty() => self.exc_cancel(),
                None => self.exc_say(format!("Contour: {text} is not a point")),
            },
            Step::Distance(..) => {
                if text.is_empty() {
                    return self.exc_distance(1.0);
                }
                if let Some(p) = typed_point(text) {
                    return self.exc_point(p);
                }
                match text.parse::<f64>() {
                    Ok(v) => self.exc_distance(v),
                    Err(_) => self.exc_say(format!("Contour: {text} is not a distance")),
                }
            }
        }
    }

    /// ExtractSrf on the picked faces, ONE Undo record.
    fn exc_execute(&mut self) -> Changed {
        let Some(r) = self.exc.as_ref() else {
            return Changed::default();
        };
        let (faces, copy, input) = (r.faces.clone(), r.copy, r.output_input);
        let (msg, changed) = match self.extract_surfaces(&faces, copy, input) {
            Ok(n) => (format!("ExtractSrf: extracted {n} surface(s)"), true),
            Err(e) => (format!("ExtractSrf: {e}"), false),
        };
        if changed {
            self.sel_parts.clear();
        }
        self.exc_end(msg, changed)
    }

    /// The exact single-face surface objects and remainders for `faces`; returns how
    /// many faces were extracted. Nothing changes on any refusal.
    pub(super) fn extract_surfaces(
        &mut self,
        faces: &[(hd::Id, u32)],
        copy: bool,
        input_layer: bool,
    ) -> Result<usize, String> {
        let mut per: Vec<(hd::Id, Vec<u32>)> = Vec::new();
        for &(id, f) in faces {
            match per.iter_mut().find(|(i, _)| *i == id) {
                Some((_, v)) => {
                    if !v.contains(&f) {
                        v.push(f)
                    }
                }
                None => per.push((id, vec![f])),
            }
        }
        if per.is_empty() {
            return Err("pick faces first".into());
        }
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        let current = a.layer()?;
        let mut replace = Vec::new();
        let mut delete = Vec::new();
        let mut add = Vec::new();
        let mut made = 0;
        for (id, picked) in &per {
            let source = a.doc.object(*id).ok_or("the picked object is gone")?;
            let label = if source.attributes.name.is_empty() {
                "the object".to_string()
            } else {
                source.attributes.name.clone()
            };
            let master = source.master.as_ref().ok_or_else(|| {
                format!("{label} has no exact master (extracting its faces is not implemented yet)")
            })?;
            let total = face_count(master) as u32;
            if total <= 1 {
                return Err(format!(
                    "{label} is a single surface -- there is no face to extract from it"
                ));
            }
            if let Some(bad) = picked.iter().find(|f| **f >= total) {
                return Err(format!("{label} has no face {}", bad + 1));
            }
            let layer = if input_layer {
                source.attributes.layer
            } else {
                current
            };
            let recipe = source.geometry.recipe().map(str::to_string);
            // One face as its own exact master: with a recipe, the exact `face` recipe
            // replayed (the source's own OCCT face); without one, the master with every
            // OTHER face removed.
            let single = |f: u32| -> Result<(hd::Master, Option<String>), String> {
                let from_recipe = recipe.as_deref().and_then(|r| {
                    let fr = format!(r#"{{"kind":"face","a":{r},"index":{}}}"#, f + 1);
                    let bytes = crate::exact::replay(&fr).ok()?;
                    let m = hd::Master::measure(bytes.into()).ok()?;
                    (face_count(&m) == 1).then_some((m, fr))
                });
                if let Some((m, fr)) = from_recipe {
                    return Ok((m, Some(fr)));
                }
                let others: Vec<u32> = (0..total).filter(|k| *k != f).collect();
                let one = a
                    .doc
                    .object_without_faces(*id, &others)
                    .map_err(|e| e.message().to_string())?;
                Ok((
                    one.master.ok_or("the extracted face lost its master")?,
                    None,
                ))
            };
            for &f in picked {
                let (m, face_recipe) = single(f)?;
                let mut o = a
                    .doc
                    .object_from_master(m, layer, face_recipe.as_deref())
                    .map_err(|e| e.message().to_string())?;
                o.attributes.groups.clear();
                o.attributes.name.clear();
                add.push(o);
                made += 1;
            }
            if !copy {
                if picked.len() as u32 == total {
                    delete.push(*id);
                } else {
                    match a.doc.object_without_faces(*id, picked) {
                        Ok(rest) => replace.push(rest),
                        Err(_) => {
                            // OURS: the remaining faces are not one valid shell (the
                            // removed faces split it, as a cylinder's side parting its
                            // two discs): each remaining face stays its own exact surface.
                            delete.push(*id);
                            for f in (0..total).filter(|k| !picked.contains(k)) {
                                let (m, _) = single(f)?;
                                let mut o = a
                                    .doc
                                    .object_from_master(m, source.attributes.layer, None)
                                    .map_err(|e| e.message().to_string())?;
                                o.attributes = source.attributes.clone();
                                add.push(o);
                            }
                        }
                    }
                }
            }
        }
        let a = self.history.authority.as_mut().expect("checked");
        let mut tx = a.doc.begin("ExtractSrf");
        let done = (|| {
            for o in replace {
                tx.replace_object(o)?;
            }
            for id in delete {
                tx.delete_object(id)?;
            }
            for o in add {
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(made)
    }

    /// Ends the command with `msg`, nothing changed (Esc while its sections compute).
    pub(super) fn exc_finish(&mut self, msg: String) -> Changed {
        self.exc_end(msg, false)
    }

    /// Runs Contour: in a live session its OCCT work (bounds, sections, joins) on a
    /// worker, the command running until [`App::exact_jobs_poll`] commits it; else inline.
    /// `opts`: AssignProperties, Output and GroupObjectsByContourPlane -- Section's own
    /// output path (one group per contour plane).
    fn contour_run(
        &mut self,
        ids: &[hd::Id],
        base: P3,
        n: P3,
        distance: f64,
        range: Option<f64>,
        opts: SectionOpts,
    ) -> Changed {
        self.sections_run(
            ids,
            Planes::Family {
                base,
                n,
                distance,
                range,
            },
            opts,
        )
    }

    /// Runs Contour or Section's planes (a worker in a live session, else inline).
    fn sections_run(&mut self, ids: &[hd::Id], cut: Planes, opts: SectionOpts) -> Changed {
        let input = self.contour_input(ids);
        let name = cut.name();
        let ids = ids.to_vec();
        let made = move || {
            sections_made(input, cut, opts.by_input).map(|mut m| {
                m.inputs = ids;
                m.opts = opts;
                m
            })
        };
        if self.host_job_allowed() {
            let job = Box::new(move || made().map(super::boolean_bg::Outcome::Contour));
            let cmd = if name == "Section" {
                super::boolean_bg::HostCmd::Section
            } else {
                super::boolean_bg::HostCmd::Contour
            };
            if self.spawn_job(job, super::boolean_bg::Commit::Host(cmd)) {
                self.hud.cmd.message(format!(
                    "{name}: computing the exact sections... (Esc cancels)"
                ));
                return quiet();
            }
            return self.exc_end(format!("{name}: no worker thread could start"), false);
        }
        self.contour_publish(made())
    }

    /// Section at its line prompts: a point, an option, or Enter (runs the picked lines;
    /// none cancels).
    fn section_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if text.is_empty() {
            if r.lines.is_empty() {
                return self.exc_cancel();
            }
            let (set, lines, extend) = (r.set.clone(), r.lines.clone(), r.extend);
            let opts = r.sec;
            return self.sections_run(&set, Planes::Lines { lines, extend }, opts);
        }
        if let Some(p) = typed_point(text) {
            return self.exc_point(p);
        }
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
            None => (text.to_string(), None),
        };
        if opt.eq_ignore_ascii_case("ExtendSection") {
            r.extend = match val.as_deref() {
                Some("yes") => true,
                Some("no") => false,
                _ => !r.extend,
            };
            self.sync();
            return quiet();
        }
        let set = match section_option(&mut r.sec, &opt, val.as_deref(), SECTION_GROUP) {
            Some(set) => set,
            None => return self.exc_say(format!("Section: {text} is not a point or an option")),
        };
        if let Err(e) = set {
            return self.exc_say(format!("Section: {e}"));
        }
        self.sync();
        quiet()
    }

    /// Section's dynamic preview: the picked lines and the rubber band to the cursor.
    pub(super) fn section_preview(&self, cursor: P3) -> Option<Vec<Vec<P3>>> {
        let r = self
            .exc
            .as_ref()
            .filter(|r| matches!(r.kind, Kind::Section | Kind::PointCloudSection))?;
        let mut out: Vec<Vec<P3>> = r.lines.iter().map(|&(a, b, _)| vec![a, b]).collect();
        if let Step::SecEnd(a) = r.step {
            out.push(vec![a, cursor]);
        }
        Some(out)
    }

    /// Section is at a line prompt (its preview wants the snapped cursor).
    pub(super) fn section_live(&self) -> bool {
        self.exc
            .as_ref()
            .is_some_and(|r| matches!(r.step, Step::SecStart | Step::SecEnd(_)))
    }

    /// What Contour reads from the document (no OCCT work): each object's label and
    /// exact-shape input, or why it is skipped.
    fn contour_input(&self, ids: &[hd::Id]) -> Vec<(String, ContourIn)> {
        let a = self.history.authority.as_ref();
        ids.iter()
            .map(|&id| {
                let nm = self.label_of(id);
                let shape = a.and_then(|a| a.doc.exact_shape_input(id).ok());
                let input = match (self.geometry_of(id), shape) {
                    (Some(Geometry::Mesh { .. }), _) => ContourIn::Skip(format!(
                        "{nm} (contours of meshes are not implemented yet)"
                    )),
                    (Some(Geometry::Point(_)), _)
                    | (Some(Geometry::Annotation { .. }), _)
                    | (Some(Geometry::Instance(_)), _) => {
                        ContourIn::Skip(format!("{nm} (not a curve, surface or polysurface)"))
                    }
                    (Some(Geometry::Curve(c)), Some(s)) => ContourIn::Curve(c, s),
                    (Some(_), Some(s)) => ContourIn::Shape(s),
                    _ => ContourIn::Skip(format!("{nm} (no exact shape)")),
                };
                (nm, input)
            })
            .collect()
    }

    /// Commits Contour's result as ONE Undo record (none when nothing was found).
    pub(super) fn contour_publish(&mut self, made: Result<ContourMade, String>) -> Changed {
        let (msg, changed) = match made.and_then(|m| self.contour_commit(m)) {
            Ok(x) => x,
            Err(e) => (
                format!(
                    "{}: {e}",
                    self.exc.as_ref().map_or("Contour", |r| r.kind.name())
                ),
                false,
            ),
        };
        self.exc_end(msg, changed)
    }

    fn contour_commit(&mut self, m: ContourMade) -> Result<(String, bool), String> {
        if m.archives.is_empty() {
            return Ok((m.report, false));
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let layer = a.layer()?;
        let mut objects = Vec::new();
        for (k, g) in m.archives.into_iter().enumerate() {
            let source = m
                .source_of
                .get(k)
                .and_then(|&i| m.inputs.get(i))
                .and_then(|id| a.doc.object(*id));
            let mut o = match (m.opts.by_input, source) {
                (true, Some(src)) => {
                    let s = src.attributes.clone();
                    let mut o = a
                        .doc
                        .new_object(g, s.layer)
                        .map_err(|e| e.message().to_string())?;
                    let t = &mut o.attributes;
                    t.color_source = s.color_source;
                    t.color = s.color;
                    t.material_source = s.material_source;
                    t.material = s.material;
                    t.linetype_source = s.linetype_source;
                    t.linetype = s.linetype;
                    t.print_color_source = s.print_color_source;
                    t.print_color = s.print_color;
                    t.print_width_source = s.print_width_source;
                    t.print_width = s.print_width;
                    t.linetype_scale = s.linetype_scale;
                    o
                }
                _ => a
                    .doc
                    .new_object(g, layer)
                    .map_err(|e| e.message().to_string())?,
            };
            o.attributes.groups.clear();
            objects.push((m.plane_of.get(k).copied().unwrap_or(0), o));
        }
        let mut taken: Vec<String> = a
            .doc
            .groups()
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        let mut tx = a.doc.begin(m.name);
        let mut groups = 0usize;
        let done = (|| {
            let mut by_plane: Vec<(usize, hd::Id)> = Vec::new();
            for (plane, mut o) in objects {
                if m.opts.group {
                    let g = match by_plane.iter().find(|(p, _)| *p == plane) {
                        Some((_, g)) => *g,
                        None => {
                            let n = (1..)
                                .map(|n| format!("Group{n:02}"))
                                .find(|n| !taken.contains(&n.to_lowercase()))
                                .expect("unbounded");
                            taken.push(n.to_lowercase());
                            let g = tx.add_group(&n)?;
                            groups += 1;
                            by_plane.push((plane, g));
                            g
                        }
                    };
                    o.attributes.groups.push(g);
                }
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        let mut report = m.report;
        if groups > 0 {
            report += &format!(" in {groups} group(s)");
        }
        Ok((report, true))
    }
}

/// One Contour input: a curve (its NURBS form and exact shape), a surface or solid's
/// exact shape, or a reason it is skipped.
pub(super) enum ContourIn {
    Curve(NurbsCurve, hd::ShapeInput),
    Shape(hd::ShapeInput),
    Skip(String),
}

/// Contour's exact result: the new objects' archives (none: nothing found) and the
/// report line.
pub(super) struct ContourMade {
    /// The command (its Undo record and report).
    name: &'static str,
    archives: Vec<Arc<[u8]>>,
    report: String,
    /// Each archive's section plane (0-based) and its input (index into `inputs`;
    /// `usize::MAX`: joined across inputs).
    plane_of: Vec<usize>,
    source_of: Vec<usize>,
    /// The input objects, in `contour_input` order.
    inputs: Vec<hd::Id>,
    opts: SectionOpts,
}

/// An exact shape's OCCT bounds, as `Document::exact_bounds` reads them.
fn shape_bounds(s: &Arc<[u8]>) -> Option<[f64; 6]> {
    let m = hd::Master::measure(s.clone()).ok()?;
    let b = m.summary.get("bounds")?.as_array()?;
    let mut out = [0.0; 6];
    for (k, v) in b.iter().enumerate().take(6) {
        out[k] = v.as_f64()?;
    }
    Some(out)
}

/// Contour's and Section's whole OCCT work (a worker in a live session): the bounds,
/// each plane's exact sections joined into polycurves, and the curves' crossing points.
/// The cutting planes of Contour or Section.
pub(super) enum Planes {
    /// Contour: every plane `distance` apart through `base`, normal `n`; with Range,
    /// only those from `base` to `range` along `n` (the direction point's distance).
    Family {
        base: P3,
        n: P3,
        distance: f64,
        range: Option<f64>,
    },
    /// Section: one plane per picked line (start, end, unit normal), through the line and
    /// along the CPlane Z axis; `extend` false bounds it to the line's length.
    Lines {
        lines: Vec<(P3, P3, P3)>,
        extend: bool,
    },
}

impl Planes {
    fn name(&self) -> &'static str {
        match self {
            Planes::Family { .. } => "Contour",
            Planes::Lines { .. } => "Section",
        }
    }

    /// Each plane's point, unit normal and face recipe for the objects' box `lo`..`hi`.
    fn faces(&self, lo: P3, hi: P3) -> Result<Vec<(P3, P3, Value)>, String> {
        let diag = dot(sub(hi, lo), sub(hi, lo)).sqrt().max(1.0);
        let mid = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        match self {
            Planes::Family {
                base,
                n,
                distance,
                range,
            } => {
                let (mut k0, mut k1) = stations(lo, hi, *base, *n, *distance).ok_or_else(|| {
                    format!(
                        "more than {MAX_PLANES} contour planes at that distance -- use a \
                             larger distance"
                    )
                })?;
                if let Some(end) = range {
                    // OURS: inclusive of both range ends (to rounding).
                    let last = (end / distance + 1e-9).floor() as i64;
                    k0 = k0.max(0);
                    k1 = k1.min(last);
                }
                Ok((k0..=k1)
                    .map(|k| {
                        let o = along(*base, *n, k as f64 * distance);
                        // The plane square centred on the box centre's projection, larger
                        // than the box.
                        let c = along(mid, *n, -dot(sub(mid, o), *n));
                        (o, *n, plane_recipe(c, *n, diag))
                    })
                    .collect())
            }
            Planes::Lines { lines, extend } => Ok(lines
                .iter()
                .map(|&(a, b, n)| {
                    let face = if *extend {
                        let c = along(mid, n, -dot(sub(mid, a), n));
                        plane_recipe(c, n, diag + dot(sub(b, a), sub(b, a)).sqrt())
                    } else {
                        // The line's own span, the box's whole height along the plane.
                        let u = unit(sub(b, a)).expect("checked at the end pick");
                        let v = cross(n, u);
                        let m = [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0);
                        let c = along(m, v, dot(sub(mid, m), v));
                        let half = dot(sub(b, a), sub(b, a)).sqrt() / 2.0;
                        rect_recipe(c, u, half, v, diag)
                    };
                    (a, n, face)
                })
                .collect()),
        }
    }
}

fn sections_made(
    input: Vec<(String, ContourIn)>,
    cut: Planes,
    by_input: bool,
) -> Result<ContourMade, String> {
    let name = cut.name();
    let mut shapes: Vec<(String, Value, [f64; 6], usize)> = Vec::new();
    let mut curves: Vec<(String, NurbsCurve, [f64; 6], usize)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (src, (nm, i)) in input.into_iter().enumerate() {
        let (curve, s) = match i {
            ContourIn::Skip(why) => {
                skipped.push(why);
                continue;
            }
            ContourIn::Curve(c, s) => (Some(c), s),
            ContourIn::Shape(s) => (None, s),
        };
        let shape = s.shape().ok();
        match (curve, shape.as_ref().and_then(shape_bounds)) {
            (Some(c), Some(b)) => curves.push((nm, c, b, src)),
            (None, Some(b)) => {
                let bytes = shape.expect("bounds came from it");
                shapes.push((nm, super::intersect::native_master_recipe(&bytes), b, src))
            }
            _ => skipped.push(format!("{nm} (no exact shape)")),
        }
    }
    if shapes.is_empty() && curves.is_empty() {
        let mut m = if name == "Section" {
            "nothing to section".to_string()
        } else {
            "nothing to contour".to_string()
        };
        if !skipped.is_empty() {
            m += &format!(" ({})", skipped.join(", "));
        }
        return Err(m);
    }
    let mut points: Vec<(P3, usize, usize)> = Vec::new();
    // (plane, source or usize::MAX when joined across inputs, curves)
    let mut pieces: Vec<(usize, usize, Vec<NurbsCurve>)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut planes = 0usize;
    let all: Vec<[f64; 6]> = shapes
        .iter()
        .map(|s| s.2)
        .chain(curves.iter().map(|c| c.2))
        .collect();
    let lo = [0, 1, 2].map(|i| all.iter().map(|b| b[i]).fold(f64::INFINITY, f64::min));
    let hi = [3, 4, 5].map(|i| all.iter().map(|b| b[i]).fold(f64::NEG_INFINITY, f64::max));
    let diag = dot(sub(hi, lo), sub(hi, lo)).sqrt().max(1.0);
    for (o, n, plane) in cut.faces(lo, hi)? {
        let k_plane = planes;
        planes += 1;
        let mut here = Vec::new();
        for (nm, s, b, src) in &shapes {
            let (s0, s1) = span([b[0], b[1], b[2]], [b[3], b[4], b[5]], o, n);
            let eps = 1e-9 * diag;
            if s0 > eps || s1 < -eps {
                continue;
            }
            match super::intersect::surface_surface(s, &plane) {
                Ok(cs) if by_input => {
                    if !cs.is_empty() {
                        pieces.push((k_plane, *src, cs));
                    }
                }
                Ok(cs) => here.extend(cs),
                Err(e) => notes.push(format!("{nm}: {e}")),
            }
        }
        if !here.is_empty() {
            pieces.push((k_plane, usize::MAX, here));
        }
        for (nm, c, _, src) in &curves {
            let profile = super::curve_profile(c);
            match super::intersect::curve_shape(&profile, &plane) {
                Ok((_, edges)) if edges > 0 => notes.push(format!(
                    "{nm} lies in a {} plane -- an overlap curve is not implemented yet",
                    if name == "Section" {
                        "section"
                    } else {
                        "contour"
                    }
                )),
                Ok((hits, _)) => points.extend(hits.into_iter().map(|h| (h, k_plane, *src))),
                Err(e) => notes.push(format!("{nm}: {e}")),
            }
        }
    }
    let tol = crate::commands::DOCUMENT_TOLERANCE;
    let mut archives: Vec<Arc<[u8]>> = Vec::new();
    let (mut plane_of, mut source_of) = (Vec::new(), Vec::new());
    for (p, k, src) in &points {
        archives.push(crate::authority::encode(&Geometry::Point(*p))?);
        plane_of.push(*k);
        source_of.push(*src);
    }
    let mut curve_count = 0;
    for (k_plane, src, plane_curves) in &pieces {
        for chain in super::effects_curves::chains(plane_curves, tol)? {
            let members: Vec<NurbsCurve> = chain
                .iter()
                .map(|&(k, _)| plane_curves[k].clone())
                .collect();
            let archive = match super::effects_curves::join_all(&members, tol)? {
                Some((_, archive)) => vec![archive],
                None => members
                    .iter()
                    .map(|c| crate::authority::encode(&Geometry::Curve(c.clone())))
                    .collect::<Result<_, _>>()?,
            };
            curve_count += archive.len();
            plane_of.extend(std::iter::repeat_n(*k_plane, archive.len()));
            source_of.extend(std::iter::repeat_n(*src, archive.len()));
            archives.extend(archive);
        }
    }
    let mut tail = String::new();
    if !skipped.is_empty() {
        notes.push(format!("skipped {}", skipped.join(", ")));
    }
    if !notes.is_empty() {
        tail = format!(" ({})", notes.join("; "));
    }
    let report = if archives.is_empty() {
        if name == "Section" {
            format!("Section: no sections found on {planes} plane(s){tail}")
        } else {
            format!("Contour: no contours found on {planes} plane(s){tail}")
        }
    } else {
        format!(
            "{name}: created {curve_count} curve(s) and {} point(s) on {planes} plane(s){tail}",
            points.len()
        )
    };
    Ok(ContourMade {
        name,
        archives,
        report,
        plane_of,
        source_of,
        inputs: Vec::new(),
        opts: SectionOpts::default(),
    })
}

impl App {
    /// MergeEdge: picks edge `edge` (0-based OCCT edge order) of `id`; the second pick of
    /// an adjacent edge of the same object runs the merge.
    pub(super) fn merge_edge_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        match r.edges.first().copied() {
            None => {
                r.edges.push((id, edge));
                self.sync();
                quiet()
            }
            Some((first, _)) if first != id => self.exc_say(
                "MergeEdge: the adjacent edge must be on the same object -- pick another".into(),
            ),
            Some((_, e)) if e == edge => self
                .exc_say("MergeEdge: that edge is already picked -- pick an adjacent one".into()),
            Some((_, e)) => self.merge_edge_run(id, e, edge),
        }
    }

    /// Runs the merge: in a live session its OCCT work (merge, measure, exact document
    /// form) on a worker, the command running until [`App::exact_jobs_poll`] commits it;
    /// else inline. ONE Undo record.
    fn merge_edge_run(&mut self, id: hd::Id, a: u32, b: u32) -> Changed {
        let source = match self.history.authority.as_ref() {
            Some(au) => au
                .doc
                .merge_edges_source(id)
                .map_err(|e| e.message().to_string()),
            None => Err("no document: edits need the native document".to_string()),
        };
        let (bytes, format) = match source {
            Ok(s) => s,
            Err(e) => return self.merge_edge_refused(e),
        };
        let color = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map_or([0; 4], |o| o.color);
        let upp = self.scene.exact_target_units_per_pixel();
        let work = move || merge_edge_made(&bytes, a, b, format, color, upp);
        if self.host_job_allowed() {
            let job = Box::new(move || {
                work().map(|m| super::boolean_bg::Outcome::Replacement(Box::new(m)))
            });
            if self.spawn_job(
                job,
                super::boolean_bg::Commit::Host(super::boolean_bg::HostCmd::MergeEdge),
            ) {
                if let Some(r) = self.exc.as_mut() {
                    r.edges.push((id, b));
                }
                self.hud
                    .cmd
                    .message("MergeEdge: merging the exact edges... (Esc cancels)");
                return quiet();
            }
            return self.exc_end("MergeEdge: no worker thread could start".into(), false);
        }
        if let Some(r) = self.exc.as_mut() {
            r.edges.push((id, b));
        }
        self.merge_edge_publish(work())
    }

    /// A refused pair: the message, and the prompt repeats for a fresh first edge.
    fn merge_edge_refused(&mut self, e: String) -> Changed {
        if let Some(r) = self.exc.as_mut() {
            r.edges.clear();
        }
        self.exc_say(format!("MergeEdge: {e}"))
    }

    /// Commits MergeEdge's exact result as ONE Undo record replacing the object.
    pub(super) fn merge_edge_publish(
        &mut self,
        made: Result<(hd::PreparedObject, crate::exact::Prepared), String>,
    ) -> Changed {
        let id = self.exc.as_ref().and_then(|r| r.edges.first()).map(|e| e.0);
        let done = made.and_then(|(p, display)| {
            let id = id.ok_or("the picked object is gone")?;
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let o = a
                .doc
                .place_replacement(id, p)
                .map_err(|e| e.message().to_string())?;
            let mut tx = a.doc.begin("MergeEdge");
            if let Err(e) = tx.replace_object(o) {
                return Err(e.message().to_string());
            }
            tx.commit();
            self.scene.exact.prefill(display);
            self.history.refresh(&mut self.scene.doc)?;
            self.scene.rebuild();
            Ok(())
        });
        match done {
            Ok(()) => self.exc_end("MergeEdge: merged 2 edges into 1".into(), true),
            Err(e) => self.merge_edge_refused(e),
        }
    }
}

/// MergeEdge's exact work (the worker's in a live session): the merged master, its document
/// object and its display at `upp` -- so the commit measures and tessellates nothing.
fn merge_edge_made(
    bytes: &[u8],
    a: u32,
    b: u32,
    format: u32,
    color: [u8; 4],
    upp: f64,
) -> Result<(hd::PreparedObject, crate::exact::Prepared), String> {
    let err = |e: hd::Error| e.message().to_string();
    let merged = hd::Document::merged_edges(bytes, a, b, format).map_err(err)?;
    let master = hd::Master::measure(merged.clone().into()).map_err(err)?;
    let prepared = hd::Document::prepare_master_object(master, None).map_err(err)?;
    let shown = crate::document::Document {
        objects: vec![crate::document::Object {
            id: [0; 16],
            color,
            geometry: Geometry::Solid(crate::exact::Source::Master(merged)),
        }],
        ..Default::default()
    };
    Ok((prepared, crate::exact::Prepared::build(&shown, upp)))
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "exact")]
    use super::super::tests::{app, typed};
    use super::*;

    #[cfg(feature = "exact")]
    fn solid(a: &mut App, recipe: &str) -> hd::Id {
        a.ensure_authority().unwrap();
        let g = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }
    #[cfg(feature = "exact")]
    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    #[cfg(feature = "exact")]
    fn summary(a: &App, id: hd::Id) -> serde_json::Map<String, Value> {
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
    #[cfg(feature = "exact")]
    fn others(a: &App, id: hd::Id) -> Vec<hd::Id> {
        a.scene
            .doc
            .objects
            .iter()
            .map(|o| hd::Id(o.id))
            .filter(|i| *i != id)
            .collect()
    }
    #[cfg(feature = "exact")]
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }
    /// The 0-based face of `id` whose summary bounds are the plane z == `z`.
    #[cfg(feature = "exact")]
    fn face_at_z(a: &App, id: hd::Id, z: f64) -> u32 {
        let total = face_count(doc(a).object(id).unwrap().master.as_ref().unwrap()) as u32;
        (0..total)
            .find(|f| {
                let rest: Vec<u32> = (0..total).filter(|k| k != f).collect();
                let o = doc(a).object_without_faces(id, &rest).unwrap();
                let b = &o.master.unwrap().summary["bounds"];
                (b[2].as_f64().unwrap() - z).abs() < 1e-9
                    && (b[5].as_f64().unwrap() - z).abs() < 1e-9
            })
            .expect("a face there")
    }

    #[test]
    fn every_command_is_host_run() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            // CutVolume is on no toolbar or menu (typed only): no chrome key to dispatch.
            if n == "CutVolume" {
                continue;
            }
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
        }
    }

    /// One box face: a 1-face PLANE surface plus a 5-face OPEN polysurface, one Undo
    /// record; Undo gives the airtight 6-face solid back.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_one_box_face_exactly() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let top = face_at_z(&a, id, 4.0);
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            top,
        )];
        let n = doc(&a).undo_count();
        typed(&mut a, "ExtractSrf\n");
        assert_eq!(
            last(&a),
            "ExtractSrf: extracted 1 surface(s)",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(doc(&a).undo_count(), n + 1);
        let rest = summary(&a, id);
        assert_eq!(rest["face_types"], json!({"PLANE": 5}));
        assert_eq!(rest["airtight"], Value::Bool(false));
        let new = others(&a, id);
        assert_eq!(new.len(), 1);
        let f = summary(&a, new[0]);
        assert_eq!(f["face_types"], json!({"PLANE": 1}));
        let b = f["bounds"].as_array().unwrap();
        assert!((b[2].as_f64().unwrap() - 4.0).abs() < 1e-9, "{b:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let back = summary(&a, id);
        assert_eq!(back["face_types"], json!({"PLANE": 6}));
        assert_eq!(back["airtight"], Value::Bool(true));
    }

    /// Copy=Yes keeps the solid airtight; the picked face is added beside it.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_copy_keeps_the_solid() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let bottom = face_at_z(&a, id, 0.0);
        typed(&mut a, "ExtractSrf\nCopy=Yes\n");
        assert!(a.prompt().contains("Copy=Yes"), "{}", a.prompt());
        a.exc_pick_face(id, bottom + 1);
        typed(&mut a, "\n");
        assert_eq!(summary(&a, id)["airtight"], Value::Bool(true));
        assert_eq!(summary(&a, id)["face_types"], json!({"PLANE": 6}));
        assert_eq!(others(&a, id).len(), 1);
    }

    /// A cylinder's side comes out as ONE analytic CYLINDER face (never facets), with the
    /// exact `face` recipe that replays to it.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_cylinder_side_stays_analytic() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let total = face_count(doc(&a).object(id).unwrap().master.as_ref().unwrap()) as u32;
        assert_eq!(total, 3);
        let side = (0..total)
            .find(|f| {
                let rest: Vec<u32> = (0..total).filter(|k| k != f).collect();
                let o = doc(&a).object_without_faces(id, &rest).unwrap();
                o.master.unwrap().summary["face_types"] == json!({"CYLINDER": 1})
            })
            .unwrap();
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            side,
        )];
        typed(&mut a, "ExtractSrf\n");
        let new: Vec<_> = others(&a, id)
            .into_iter()
            .filter(|n| summary(&a, *n)["face_types"] == json!({"CYLINDER": 1}))
            .collect();
        assert_eq!(new.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(
            doc(&a).object(id).is_none(),
            "the source is replaced by its parts"
        );
        // The two discs no longer form one shell: each stays its own exact disc.
        let rest: Vec<_> = others(&a, new[0]);
        assert_eq!(rest.len(), 2);
        for r in rest {
            assert_eq!(summary(&a, r)["face_types"], json!({"PLANE": 1}));
        }
        let r = doc(&a)
            .object(new[0])
            .unwrap()
            .geometry
            .recipe()
            .map(str::to_string);
        assert!(
            r.as_deref().is_some_and(|r| r.contains(r#""kind":"face""#)),
            "{r:?}"
        );
    }

    /// A single-face surface has nothing to extract: refused, nothing changes.
    #[cfg(feature = "exact")]
    #[test]
    fn extract_refuses_the_only_face() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let top = face_at_z(&a, id, 4.0);
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            top,
        )];
        typed(&mut a, "ExtractSrf\n");
        let face = others(&a, id)[0];
        let n = doc(&a).undo_count();
        a.sel_parts = vec![(
            u128::from_le_bytes(face.0),
            narwhal_host_select::PartKind::Face,
            0,
        )];
        typed(&mut a, "ExtractSrf\n");
        assert!(last(&a).contains("single surface"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), n);
    }

    #[cfg(feature = "exact")]
    fn curves_of(a: &App) -> Vec<NurbsCurve> {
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
    #[cfg(feature = "exact")]
    fn at(c: &NurbsCurve, t: f64) -> P3 {
        let n =
            narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        n.point(t0 + (t1 - t0) * t)
    }

    /// Box 10 high, distance 2.5 along Z: five closed rectangles at z 0, 2.5, .. 10; the
    /// same five from a base point in the middle (planes go both ways). One Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn contour_box_gives_closed_rectangles_both_ways() {
        for base in ["0,0,0", "0,0,5"] {
            let mut a = app();
            solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
            a.scene.selected = vec![0];
            let n = doc(&a).undo_count();
            typed(&mut a, &format!("Contour\n{base}\n0,0,1\n2.5\n"));
            assert_eq!(doc(&a).undo_count(), n + 1, "{:?}", a.hud.cmd.transcript());
            let cs = curves_of(&a);
            assert_eq!(cs.len(), 5, "{:?}", a.hud.cmd.transcript());
            let mut zs: Vec<f64> = cs.iter().map(|c| at(c, 0.3)[2]).collect();
            zs.sort_by(f64::total_cmp);
            for (z, want) in zs.iter().zip([0.0, 2.5, 5.0, 7.5, 10.0]) {
                assert!((z - want).abs() < 1e-9, "{zs:?}");
            }
            for c in &cs {
                let (p, q) = (at(c, 0.0), at(c, 1.0));
                assert!(
                    (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9),
                    "open: {p:?} {q:?}"
                );
            }
        }
    }

    /// A cylinder contours to EXACT circles: rational, every sampled point at the radius.
    #[cfg(feature = "exact")]
    #[test]
    fn contour_cylinder_gives_exact_circles() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        a.scene.selected = vec![0];
        typed(&mut a, "Contour\n0,0,1\n0,0,3\n1.5\n");
        let cs = curves_of(&a);
        // Planes at z = 1, 2.5 and 4 (the top disc's boundary); -0.5 misses.
        assert_eq!(cs.len(), 3, "{:?}", a.hud.cmd.transcript());
        for c in &cs {
            assert!(c.rational, "a circle is rational, not a polyline");
            for k in 0..=16 {
                let p = at(c, k as f64 / 16.0);
                let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
                assert!((r - 2.0).abs() < 1e-9, "{p:?}");
            }
        }
    }

    /// Range=Yes: only the planes from the base point to the direction point. A box 10
    /// high from z 2 towards z 7 at 2.5: z 2, 4.5 and 7 (without Range also -0.5 .. 9.5).
    #[cfg(feature = "exact")]
    #[test]
    fn contour_range_keeps_the_planes_between_the_points() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
        a.scene.selected = vec![0];
        typed(&mut a, "Contour\n");
        assert_eq!(a.prompt(), "Base point for contours ( AssignProperties=ByCurrentLayer  Output=All  GroupObjectsByContourPlane=No  Range=No ):");
        typed(&mut a, "Range\n");
        assert_eq!(a.prompt(), "Base point for contours ( AssignProperties=ByCurrentLayer  Output=All  GroupObjectsByContourPlane=No  Range=Yes ):");
        let n = doc(&a).undo_count();
        typed(&mut a, "0,0,2\n0,0,7\n2.5\n");
        assert_eq!(doc(&a).undo_count(), n + 1, "{:?}", a.hud.cmd.transcript());
        let mut zs: Vec<f64> = curves_of(&a).iter().map(|c| at(c, 0.3)[2]).collect();
        zs.sort_by(f64::total_cmp);
        assert_eq!(zs.len(), 3, "{zs:?}");
        for (z, want) in zs.iter().zip([2.0, 4.5, 7.0]) {
            assert!((z - want).abs() < 1e-9, "{zs:?}");
        }
    }

    /// Distance <= 0 re-asks; nothing in range records no Undo.
    #[cfg(feature = "exact")]
    #[test]
    fn contour_refusals() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
        a.scene.selected = vec![0];
        typed(&mut a, "Contour\n0,0,0\n0,0,1\n0\n");
        assert!(last(&a).contains("greater than 0"), "{}", last(&a));
        assert!(a.prompt().starts_with("Distance between contours"));
        let n = doc(&a).undo_count();
        typed(&mut a, "0.0001\n");
        assert!(last(&a).contains("contour planes"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), n);
        assert!(curves_of(&a).is_empty());
    }

    /// Contour's AssignProperties / Output / GroupObjectsByContourPlane at the base point
    /// prompt take Section's output path: ByInputObject puts every contour on the input's
    /// layer with its colour, and grouping makes one group per contour plane. The
    /// defaults keep the current layer and make no groups. Range says it is not there.
    #[cfg(feature = "exact")]
    #[test]
    fn contour_options_assign_properties_group_and_output() {
        for by_input in [false, true] {
            let mut a = app();
            let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
            let authority = a.history.authority.as_mut().unwrap();
            let current = authority.layer().unwrap();
            let base = authority.doc.layers()[0].clone();
            let other = hd::Layer {
                id: hd::Id::new_random(),
                name: "Other".into(),
                ..base.clone()
            };
            let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
            authority
                .step("move", |t| {
                    t.set_object_layer(id, other)?;
                    t.set_object_color(id, hd::SOURCE_OBJECT, [200, 10, 20, 255])
                })
                .unwrap();
            a.history.refresh(&mut a.scene.doc).unwrap();
            a.scene.rebuild();
            a.scene.selected = vec![0];
            let groups = doc(&a).groups().len();
            typed(&mut a, "Contour\n");
            assert_eq!(
                a.prompt(),
                "Base point for contours ( AssignProperties=ByCurrentLayer  Output=All  \
                 GroupObjectsByContourPlane=No  Range=No ):"
            );
            if by_input {
                typed(
                    &mut a,
                    "AssignProperties\nGroupObjectsByContourPlane=Yes\nOutput=CurvesOnly\n",
                );
                assert_eq!(
                    a.prompt(),
                    "Base point for contours ( AssignProperties=ByInputObject  \
                     Output=CurvesOnly  GroupObjectsByContourPlane=Yes  Range=No ):"
                );
                typed(&mut a, "Output=Some\n");
                assert_eq!(last(&a), "Contour: Output must be All or CurvesOnly");
            }
            typed(&mut a, "0,0,2\n0,0,3\n5\n");
            let made: Vec<_> = doc(&a)
                .objects()
                .filter(|o| o.id != id)
                .map(|o| o.attributes.clone())
                .collect();
            // Planes at z = 2 and 7 (-3 and 12 miss the box).
            assert_eq!(made.len(), 2, "{:?}", a.hud.cmd.transcript());
            for at in &made {
                if by_input {
                    assert_eq!(at.layer, other);
                    assert_eq!(
                        (at.color_source, at.color),
                        (hd::SOURCE_OBJECT, [200, 10, 20, 255])
                    );
                    assert_eq!(at.groups.len(), 1);
                } else {
                    assert_eq!(at.layer, current);
                    assert!(at.groups.is_empty());
                }
            }
            if by_input {
                assert_ne!(made[0].groups, made[1].groups, "one group per plane");
                assert_eq!(doc(&a).groups().len(), groups + 2);
                assert!(last(&a).contains("in 2 group(s)"), "{}", last(&a));
            } else {
                assert_eq!(doc(&a).groups().len(), groups);
            }
        }
    }

    /// Section: each picked line is one plane perpendicular to the CPlane; Enter cuts them
    /// all as ONE Undo record (closed exact rectangles of a box, on each plane).
    #[cfg(feature = "exact")]
    #[test]
    fn section_box_gives_one_curve_per_line() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
        a.scene.selected = vec![0];
        let n = doc(&a).undo_count();
        typed(
            &mut a, "Section
",
        );
        assert!(a.prompt().starts_with("Start of section"), "{}", a.prompt());
        assert!(a.prompt().contains("ExtendSection=Yes"), "{}", a.prompt());
        typed(
            &mut a, "0,1,0
",
        );
        assert!(a.prompt().starts_with("End of section"), "{}", a.prompt());
        typed(
            &mut a,
            "4,1,0
2,-1,0
2,5,0
",
        );
        assert!(a.prompt().starts_with("Start of section"), "{}", a.prompt());
        assert_eq!(doc(&a).undo_count(), n, "nothing is made before Enter");
        typed(
            &mut a, "
",
        );
        assert!(a.exc.is_none());
        assert_eq!(doc(&a).undo_count(), n + 1, "{:?}", a.hud.cmd.transcript());
        assert!(
            last(&a).starts_with("Section: created 2 curve(s)"),
            "{}",
            last(&a)
        );
        let cs = curves_of(&a);
        assert_eq!(cs.len(), 2);
        let on_y = cs
            .iter()
            .filter(|c| (0..=8).all(|k| (at(c, k as f64 / 8.0)[1] - 1.0).abs() < 1e-9));
        let on_x = cs
            .iter()
            .filter(|c| (0..=8).all(|k| (at(c, k as f64 / 8.0)[0] - 2.0).abs() < 1e-9));
        assert_eq!((on_y.count(), on_x.count()), (1, 1));
        for c in &cs {
            let (p, q) = (at(c, 0.0), at(c, 1.0));
            assert!(
                (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9),
                "open: {p:?} {q:?}"
            );
            let zs: Vec<f64> = (0..=16).map(|k| at(c, k as f64 / 16.0)[2]).collect();
            assert!(
                zs.iter().any(|z| (z - 10.0).abs() < 1e-9),
                "full height: {zs:?}"
            );
        }
    }

    /// Section's AssignProperties=ByInputObject puts each section on its input's layer
    /// with its colour; GroupObjectsBySectionPlane makes one group per plane;
    /// Output=CurvesOnly is accepted and shown. The default keeps the current layer and
    /// makes no group.
    #[cfg(feature = "exact")]
    #[test]
    fn section_options_assign_properties_group_and_output() {
        for by_input in [false, true] {
            let mut a = app();
            let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
            let authority = a.history.authority.as_mut().unwrap();
            let current = authority.layer().unwrap();
            let base = authority.doc.layers()[0].clone();
            let other = hd::Layer {
                id: hd::Id::new_random(),
                name: "Other".into(),
                ..base.clone()
            };
            let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
            authority
                .step("move", |t| {
                    t.set_object_layer(id, other)?;
                    t.set_object_color(id, hd::SOURCE_OBJECT, [200, 10, 20, 255])
                })
                .unwrap();
            a.history.refresh(&mut a.scene.doc).unwrap();
            a.scene.rebuild();
            a.scene.selected = vec![0];
            let groups = doc(&a).groups().len();
            typed(&mut a, "Section\n");
            if by_input {
                typed(
                    &mut a,
                    "AssignProperties\nGroupObjectsBySectionPlane=Yes\nOutput\n",
                );
                let pr = a.prompt();
                assert!(pr.contains("AssignProperties=ByInputObject"), "{pr}");
                assert!(pr.contains("GroupObjectsBySectionPlane=Yes"), "{pr}");
                assert!(pr.contains("Output=CurvesOnly"), "{pr}");
            }
            typed(&mut a, "0,1,0\n4,1,0\n2,-1,0\n2,5,0\n\n");
            assert!(
                last(&a).starts_with("Section: created 2 curve(s)"),
                "{}",
                last(&a)
            );
            let made: Vec<_> = doc(&a)
                .objects()
                .filter(|o| o.id != id)
                .map(|o| o.attributes.clone())
                .collect();
            assert_eq!(made.len(), 2);
            for at in &made {
                if by_input {
                    assert_eq!(at.layer, other);
                    assert_eq!(
                        (at.color_source, at.color),
                        (hd::SOURCE_OBJECT, [200, 10, 20, 255])
                    );
                    assert_eq!(at.groups.len(), 1);
                } else {
                    assert_eq!(at.layer, current);
                    assert!(at.groups.is_empty());
                }
            }
            if by_input {
                assert_ne!(
                    made[0].groups, made[1].groups,
                    "one group per section plane"
                );
                assert_eq!(doc(&a).groups().len(), groups + 2);
                assert!(last(&a).contains("in 2 group(s)"), "{}", last(&a));
            } else {
                assert_eq!(doc(&a).groups().len(), groups);
            }
        }
    }

    /// ExtendSection=No bounds the plane to the picked line: a short line across the box's
    /// middle cuts only the top and bottom (two open pieces of the line's length).
    #[cfg(feature = "exact")]
    #[test]
    fn section_extend_no_bounds_the_plane_to_the_line() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
        a.scene.selected = vec![0];
        typed(
            &mut a,
            "Section
ExtendSection=No
",
        );
        assert!(a.prompt().contains("ExtendSection=No"), "{}", a.prompt());
        typed(
            &mut a,
            "1,1,0
2,1,0

",
        );
        let cs = curves_of(&a);
        assert_eq!(cs.len(), 2, "{:?}", a.hud.cmd.transcript());
        for c in &cs {
            let (p, q) = (at(c, 0.0), at(c, 1.0));
            assert!(((p[0] - q[0]).abs() - 1.0).abs() < 1e-9, "{p:?} {q:?}");
            assert!((p[1] - 1.0).abs() < 1e-9 && (p[2] - q[2]).abs() < 1e-9);
        }
    }

    /// The planes follow the CPlane: with its Z along world X, a line along world Y cuts a
    /// horizontal plane -- an upright cylinder gives an EXACT rational circle.
    #[cfg(feature = "exact")]
    #[test]
    fn section_follows_the_cplane_and_stays_exact() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        a.scene.selected = vec![0];
        a.scene.camera_mut().cplane = [[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        typed(
            &mut a,
            "Section
0,0,1
0,1,1

",
        );
        let cs = curves_of(&a);
        assert_eq!(cs.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(cs[0].rational, "a circle is rational, not a polyline");
        for k in 0..=16 {
            let p = at(&cs[0], k as f64 / 16.0);
            assert!(
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() < 1e-9,
                "{p:?}"
            );
            assert!((p[2] - 1.0).abs() < 1e-9, "{p:?}");
        }
    }

    /// Enter with no line cancels (no Undo); a line along the CPlane Z re-asks its end;
    /// unimplemented options say so; Esc mid-line cancels without a record.
    #[cfg(feature = "exact")]
    #[test]
    fn section_refusals_and_cancel() {
        let mut a = app();
        solid(&mut a, r#"{"kind":"box","dx":4,"dy":3,"dz":10}"#);
        a.scene.selected = vec![0];
        let n = doc(&a).undo_count();
        typed(
            &mut a,
            "Section

",
        );
        assert!(a.exc.is_none());
        assert!(last(&a).contains("Section cancelled"), "{}", last(&a));
        typed(
            &mut a,
            "Section
Output=Bogus
",
        );
        assert!(
            last(&a).contains("Output must be All or CurvesOnly"),
            "{}",
            last(&a)
        );
        typed(
            &mut a,
            "1,1,0
1,1,5
",
        );
        assert!(last(&a).contains("CPlane Z"), "{}", last(&a));
        assert!(a.prompt().starts_with("End of section"), "{}", a.prompt());
        let pv = a.section_preview([3.0, 1.0, 0.0]).unwrap();
        assert_eq!(pv, vec![vec![[1.0, 1.0, 0.0], [3.0, 1.0, 0.0]]]);
        assert!(a.section_live());
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.exc.is_none());
        assert_eq!(doc(&a).undo_count(), n);
        assert!(curves_of(&a).is_empty());
    }

    #[test]
    fn stations_cover_both_sides() {
        let s = stations(
            [0.0; 3],
            [1.0, 1.0, 10.0],
            [0.0, 0.0, 5.0],
            [0.0, 0.0, 1.0],
            2.5,
        );
        assert_eq!(s, Some((-2, 2)));
        assert_eq!(
            stations([0.0; 3], [1.0; 3], [0.0; 3], [0.0, 0.0, 1.0], 1e-6),
            None
        );
    }
}

/// MergeEdge: synchronous and live (worker) paths on a split-edge box master.
#[cfg(all(test, feature = "exact"))]
mod merge_edge_tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::tests::{app, typed};
    use super::*;

    extern "C" {
        fn narwhal_geometry_core_merge_edges_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    /// A 2x3x4 box master (no recipe) with one edge split in two: 13 edges.
    fn split_box(background: bool) -> (App, hd::Id) {
        let n = unsafe { narwhal_geometry_core_merge_edges_fixture_v1(0, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_merge_edges_fixture_v1(0, b.as_mut_ptr(), b.len()) },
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

    fn edge_lines(a: &App, id: hd::Id) -> usize {
        a.scene
            .exact
            .get(&id.0)
            .expect("displayed exact")
            .edges
            .len()
    }

    /// The one pair the core merges, found through the document (test-side search).
    fn the_pair(a: &App, id: hd::Id) -> (u32, u32) {
        let (bytes, format) = doc(a).merge_edges_source(id).unwrap();
        let n = edge_lines(a, id) as u32;
        let ok: Vec<(u32, u32)> = (0..n)
            .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
            .filter(|&(i, j)| hd::Document::merged_edges(&bytes, i, j, format).is_ok())
            .collect();
        assert_eq!(ok.len(), 1, "{ok:?}");
        ok[0]
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn merged(background: bool) -> (App, hd::Id, usize) {
        let (mut a, id) = split_box(background);
        let (i, j) = the_pair(&a, id);
        let undos = doc(&a).undo_count();
        typed(&mut a, "MergeEdge\n");
        assert_eq!(a.exc_prompt().as_deref(), Some("Select edge to merge:"));
        a.merge_edge_pick(id, i);
        assert_eq!(
            a.exc_prompt().as_deref(),
            Some("Select adjacent edge to merge:")
        );
        let before = counters();
        a.merge_edge_pick(id, j);
        if background {
            assert!(a.exact_job_running());
            wait(&mut a);
            assert_eq!(counters(), before, "no OCCT measure on the UI thread");
        }
        (a, id, undos)
    }

    #[test]
    fn merging_the_split_pair_gives_one_exact_edge_one_undo() {
        let (mut a, id, undos) = merged(false);
        assert_eq!(
            last(&a),
            "MergeEdge: merged 2 edges into 1",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.exc.is_none());
        assert_eq!(doc(&a).undo_count(), undos + 1);
        assert_eq!(edge_lines(&a, id), 12);
        let s = doc(&a)
            .object(id)
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .summary
            .clone();
        assert_eq!(s["face_types"], serde_json::json!({"PLANE": 6}));
        assert_eq!(s["airtight"], Value::Bool(true));
        typed(&mut a, "Undo\n");
        assert_eq!(edge_lines(&a, id), 13, "ONE Undo brings the split back");
    }

    #[test]
    fn a_live_merge_runs_on_the_worker_with_the_synchronous_result() {
        let (live, id, undos) = merged(true);
        let (sync, sid, _) = merged(false);
        assert_eq!(doc(&live).undo_count(), undos + 1);
        assert_eq!(edge_lines(&live, id), 12);
        let m = |a: &App, id| {
            doc(a)
                .object(id)
                .unwrap()
                .master
                .as_ref()
                .unwrap()
                .summary
                .clone()
        };
        assert_eq!(m(&live, id), m(&sync, sid));
        assert_eq!(last(&live), last(&sync));
    }

    #[test]
    fn a_refused_pair_says_why_and_the_prompt_repeats() {
        let (mut a, id) = split_box(false);
        let (i, j) = the_pair(&a, id);
        let other = (0..13).find(|k| *k != i && *k != j).unwrap();
        let undos = doc(&a).undo_count();
        typed(&mut a, "MergeEdge\n");
        a.merge_edge_pick(id, i);
        a.merge_edge_pick(id, i);
        assert!(last(&a).contains("already picked"), "{}", last(&a));
        a.merge_edge_pick(id, other);
        assert!(last(&a).contains("cannot be merged"), "{}", last(&a));
        assert_eq!(a.exc_prompt().as_deref(), Some("Select edge to merge:"));
        assert_eq!(doc(&a).undo_count(), undos);
        typed(&mut a, "x\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "MergeEdge cancelled");
    }
}
