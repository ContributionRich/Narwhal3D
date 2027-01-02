// SPDX-License-Identifier: GPL-3.0-or-later
//! ArraySrf (#1523), Bounce (#1524), ContinueCurve (#1525), MoveCrv (#1526), Crv2View
//! (#1561), Match (#1562), OrientCrvToEdge (#1563), ApplyCrv (#1555, `apply_crv`),
//! RevolvedHole (#1640, `revolved_hole`), FilletSrfToRail (#1639, `fillet_to_rail`),
//! FilletSrfCrv (#1695, `fillet_srf_crv`), ExtrudeSrfToBoundary (#1842, `srf_to_boundary`),
//! FitCurveToSurface (#1887, `fit_crv_to_srf`) and PlaceHole (#1908, `place_hole`): stepped commands run by the host inside
//! `shape_cmds` (its `Stage::Step`); the exact geometry is `step_geom`. Every run that
//! changes the document is ONE Undo record.
//!
//! OURS (flagged): ArraySrf's source X is the CPlane X made perpendicular to the up
//! direction; Bounce's Reflections start at 10 and ArrowLength at 0; ContinueCurve and
//! MoveCrv take a typed object name optionally followed by a point ("name x,y,z") in place
//! of a click near the curve; MoveCrv's segment is the one nearest the move-from point.
//! Options without an implementation say "not implemented yet" and change nothing.
use super::step_geom as sg;
use super::{App, Changed};
use crate::document::{Face, Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::protocol::StepKind;
use narwhal_host_document as hd;

pub(super) const NAMES: &[&str] = &[
    // MeshPatch (#1903), MoveUntrimmedFace (#1872), MoveUntrimmedEdge (#1871): `mesh_patch`,
    // `move_untrimmed` (their steps run there, `feat39_*`).
    "MeshPatch",
    "MoveUntrimmedFace",
    "MoveUntrimmedEdge",
    "ApplyCrv",
    "FitCurveToSurface",
    "ArraySrf",
    "Bounce",
    "ContinueCurve",
    "ContinueInterpCrv",
    "MoveCrv",
    "Crv2View",
    "Match",
    "OrientCrvToEdge",
    "RevolvedHole",
    "FilletSrfToRail",
    "FilletSrfCrv",
    "ExtrudeSrfToBoundary",
    "PlaceHole",
    // SphereTangentToThreeSurfaces (#1866): `sphere_tangent`.
    "SphereTangentToThreeSurfaces",
    // SplitRefitSurface (#1890), FixedLengthCrvEdit (#1861), Splop (#1880): `split_refit`,
    // `fixed_length`, `splop`.
    "SplitRefitSurface",
    "FixedLengthCrvEdit",
    "Splop",
];

/// The stepped commands whose steps their own modules run (`feat_step_*`).
fn own_steps(name: &str) -> bool {
    matches!(name, "SplitRefitSurface" | "FixedLengthCrvEdit" | "Splop")
}

/// Does `name` run here (`takes_objects`: first its objects are picked, through `Objects`)?
pub(super) fn is_step(name: &str) -> bool {
    NAMES.contains(&name)
        || super::cliplight::STEPPED.contains(&name)
        || name == super::cliplight::CLIP_OBJECTS
}

/// Objects come first, a preselection too.
pub(super) fn takes_objects(name: &str) -> bool {
    matches!(
        name,
        "ArraySrf" | "Bounce" | "ApplyCrv" | "FitCurveToSurface" | "DisableClippingPlane" | "Splop"
    ) || name == super::cliplight::CLIP_OBJECTS
        || name == super::mesh_patch::CMD
}

/// MeshPatch, MoveUntrimmedFace and MoveUntrimmedEdge: their steps run in their modules.
fn feat39(name: &str) -> bool {
    matches!(
        name,
        super::mesh_patch::CMD | super::move_untrimmed::FACE | super::move_untrimmed::EDGE
    )
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Ask {
    /// ArraySrf: base point, up point, target surface (ApplyCrv too), U count, V count.
    Base,
    Up,
    Surface,
    CountU,
    CountV,
    /// ArraySrf Preview: Mode / UNumber / VNumber adjustable, Enter accepts.
    Preview,
    /// Bounce: ray start, then a point on its direction.
    Start,
    Direction,
    /// ContinueCurve / MoveCrv / Crv2View / Match: the (first) curve.
    Curve,
    /// Crv2View: the second curve; Match: the curve to match.
    Second,
    /// OrientCrvToEdge: the surface, picked near the edge; then points along it.
    EdgeSrf,
    EdgePt,
    /// ContinueCurve: the next control point.
    Next,
    /// MoveCrv: the point to move from, then to. RevolvedHole: the base point of the
    /// profile, then its axis.
    From,
    To,
    /// RevolvedHole: the face of a solid, then points on it.
    Face,
    Hole,
    /// `cliplight`: its point steps, numbered, and a spotlight pick.
    Special(u8),
    Light,
    /// ClippingPlane AroundCurve: the curve.
    ClipCurve,
}

#[derive(Clone, Debug)]
pub(super) struct State {
    pub ask: Ask,
    /// MeshPatch: the hole curves picked; MoveUntrimmed*: the solid and its part (1-based).
    pub(super) patch_holes: Vec<String>,
    pub(super) untrimmed: Option<(String, u32)>,
    base: P3,
    up: Option<P3>,
    pub(super) surface: Option<String>,
    count_u: usize,
    count_v: usize,
    start: P3,
    curve: Option<(String, NurbsCurve)>,
    at_start: bool,
    pub(super) points: Vec<P3>,
    from: P3,
    edge: Option<super::crv_match::Edge>,
    /// RevolvedHole: the profile, and the solid with the picked face.
    profile: Option<super::revolved_hole::Profile>,
    face: Option<(String, super::revolved_hole::Face)>,
    /// The layers of the objects a worker makes, in order (none: the current one).
    layers: Vec<Option<hd::Id>>,
    /// FilletSrfCrv: where the surface was picked.
    near: Option<P3>,
    /// ClippingPlane AroundCurve: the curve, then the tangent at the picked centre.
    pub(super) clip_curve: Option<crate::document::NurbsCurve>,
    pub(super) clip_tangent: P3,
    /// ContinueInterpCrv EndTangent: the direction's picked start (None: not asked).
    end_tan: Option<Vec<P3>>,
    /// SphereTangentToThreeSurfaces: the surfaces picked so far, each with its pick.
    pub(super) sphere_picks: Vec<(String, P3)>,
    /// ... and a surface typed by name, waiting for its point.
    pub(super) sphere_pending: Option<String>,
    /// FixedLengthCrvEdit: the curve as edited so far, the picked parameter, the drags.
    pub(super) flc: Option<(String, NurbsCurve)>,
    pub(super) flc_t: f64,
    pub(super) flc_drags: usize,
    /// Splop: the reference sphere's radius (its centre and the pick are `points`).
    pub(super) reference: f64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            ask: Ask::Base,
            patch_holes: Vec::new(),
            untrimmed: None,
            base: [0.0; 3],
            up: None,
            surface: None,
            count_u: 0,
            count_v: 0,
            start: [0.0; 3],
            curve: None,
            at_start: false,
            points: Vec::new(),
            from: [0.0; 3],
            edge: None,
            profile: None,
            face: None,
            layers: Vec::new(),
            near: None,
            clip_curve: None,
            clip_tangent: [0.0; 3],
            end_tan: None,
            sphere_picks: Vec::new(),
            sphere_pending: None,
            flc: None,
            flc_t: 0.0,
            flc_drags: 0,
            reference: 1.0,
        }
    }
}

/// How ContinueCurve ends (help: Enter, Sharp, Close).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Close {
    Open,
    Sharp,
    Smooth,
}

/// Sticky options between runs.
#[derive(Clone, Debug)]
pub(super) struct Sticky {
    /// MeshPatch AngleTolerance; MoveUntrimmed* Copy.
    pub(super) mesh_patch: super::mesh_patch::Sticky,
    pub(super) untrimmed: super::move_untrimmed::Sticky,
    /// ClippingPlane Viewports=; SetSpotlightToView NewSpotlight (`cliplight`).
    pub(super) clip_views: super::cliplight::Views,
    /// ClippingPlane 3Point, EdgeMidpoint, Vertical or Center (one run).
    pub(super) clip_mode: super::cliplight::ClipMode,
    /// ClippingPlane CustomDepth and Depth (sticky between runs; OURS).
    pub(super) clip_depth_on: bool,
    pub(super) clip_depth: f64,
    /// The clipping planes whose Objects list a Properties pick adds to.
    pub(super) clip_target: Vec<narwhal_host_document::Id>,
    pub(super) new_spot: bool,
    count_u: usize,
    count_v: usize,
    /// ArraySrf Mode=Isocurve (else UV) and the Preview step.
    isocurve: bool,
    preview: bool,
    reflections: usize,
    arrow: f64,
    end_only: bool,
    copy: bool,
    continuity: super::crv_match::Continuity,
    /// Match: PreserveOtherEnd (None: `None`), AverageCurves and Join.
    match_keep: Option<super::crv_match::Continuity>,
    match_average: bool,
    match_join: bool,
    orient_copy: bool,
    flip: bool,
    /// ContinueCurve: AutoClose and PersistentClose.
    auto_close: bool,
    persistent_close: bool,
    /// RevolvedHole: DeleteInput, the profile only.
    delete_profile: bool,
    /// FilletSrfToRail: ExtendToEdges and Trim.
    rail: super::fillet_to_rail::Sticky,
    /// FilletSrfCrv: Radius and Trim.
    ball: super::fillet_srf_crv::Sticky,
    /// ExtrudeSrfToBoundary: Solid and DeleteInput.
    pub(super) to_boundary: super::srf_to_boundary::Sticky,
    /// FitCurveToSurface: Tolerance and Deformation.
    pub(super) to_surface: super::fit_crv_to_srf::Sticky,
    /// PlaceHole: Depth, Through and RotationAngle.
    pub(super) place: super::place_hole::Sticky,
    /// SphereTangentToThreeSurfaces: Radius.
    pub(super) sphere: super::sphere_tangent::Sticky,
    /// SplitRefitSurface, FixedLengthCrvEdit, Splop.
    pub(super) split_refit: super::split_refit::Sticky,
    pub(super) fixed_length: super::fixed_length::Sticky,
    pub(super) splop: super::splop::Sticky,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: the first values offered.
        Self {
            mesh_patch: Default::default(),
            untrimmed: Default::default(),
            count_u: 3,
            count_v: 3,
            // OURS: Mode=UV and no Preview step at first.
            isocurve: false,
            preview: false,
            reflections: 10,
            arrow: 0.0,
            end_only: false,
            copy: false,
            // OURS: Tangency is offered first.
            continuity: super::crv_match::Continuity::Tangency,
            // OURS: what Match kept and did before it had these options.
            match_keep: Some(super::crv_match::Continuity::Position),
            match_average: false,
            match_join: false,
            // OURS: OrientCrvToEdge copies by default, on the normal's side.
            orient_copy: true,
            flip: false,
            // OURS: ContinueCurve's AutoClose and PersistentClose start off (as Curve's).
            auto_close: false,
            persistent_close: false,
            delete_profile: false,
            rail: Default::default(),
            ball: Default::default(),
            to_boundary: Default::default(),
            to_surface: Default::default(),
            place: Default::default(),
            clip_views: Default::default(),
            clip_mode: Default::default(),
            // OURS: custom depth starts off, 1 unit thick.
            clip_depth_on: false,
            clip_depth: 1.0,
            clip_target: Vec::new(),
            new_spot: false,
            sphere: Default::default(),
            split_refit: Default::default(),
            fixed_length: Default::default(),
            splop: Default::default(),
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn mode_word(isocurve: bool) -> &'static str {
    if isocurve {
        "Isocurve"
    } else {
        "UV"
    }
}

fn py_g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(if v == 0.0 { 0.0 } else { v })
}

/// The first step after the objects (`takes_objects`) or at the start (the others).
pub(super) fn first_ask(name: &str) -> Ask {
    if name == super::move_untrimmed::FACE || name == super::move_untrimmed::EDGE {
        return super::move_untrimmed::first_ask(name);
    }
    if super::cliplight::STEPPED.contains(&name) {
        return super::cliplight::first_ask(name);
    }
    match name {
        "ArraySrf" | "Splop" => Ask::Base,
        "SplitRefitSurface" => Ask::Surface,
        "Bounce" => Ask::Start,
        "ApplyCrv" | "FilletSrfCrv" | "ExtrudeSrfToBoundary" => Ask::Surface,
        "SphereTangentToThreeSurfaces" => Ask::Face,
        _ => Ask::Curve,
    }
}

pub(super) fn objects_prompt(name: &str, s: &Sticky) -> String {
    match name {
        super::mesh_patch::CMD => super::mesh_patch::objects_prompt(&s.mesh_patch),
        "DisableClippingPlane" => super::cliplight::objects_prompt(),
        "Splop" => super::splop::objects_prompt(),
        n if n == super::cliplight::CLIP_OBJECTS => {
            "Select objects for custom clipping. Press Enter when done".into()
        }
        "ArraySrf" => "Select objects to array on the surface. Press Enter when done".into(),
        "ApplyCrv" => {
            "Select curves and points on the world XY plane to apply. Press Enter when done".into()
        }
        _ => format!(
            "Select surfaces to reflect from ( InfinitePlane  Reflections={}  ArrowLength={} ). \
             Press Enter when done",
            s.reflections,
            py_g(s.arrow)
        ),
    }
}

pub(super) fn prompt(name: &str, st: &State, s: &Sticky) -> String {
    if name == super::mesh_patch::CMD {
        return super::mesh_patch::prompt(st, &s.mesh_patch);
    }
    if feat39(name) {
        return super::move_untrimmed::prompt(name, st, &s.untrimmed);
    }
    if super::cliplight::STEPPED.contains(&name) {
        return super::cliplight::prompt(name, st, s);
    }
    if name == super::sphere_tangent::CMD {
        return super::sphere_tangent::prompt(st, &s.sphere);
    }
    match name {
        "SplitRefitSurface" => return super::split_refit::prompt(st, &s.split_refit),
        "FixedLengthCrvEdit" => return super::fixed_length::prompt(st, &s.fixed_length),
        "Splop" => return super::splop::prompt(st, &s.splop),
        _ => {}
    }
    let move_opts = || format!("( End={}  Copy={} )", yes(s.end_only), yes(s.copy));
    match st.ask {
        Ask::Base => format!(
            "Base point for the objects ( Mode={}  Preview={} )",
            mode_word(s.isocurve),
            yes(s.preview)
        ),
        Ask::Preview => format!(
            "Press Enter to accept ( Mode={}  UNumber={}  VNumber={} )",
            mode_word(s.isocurve),
            st.count_u,
            st.count_v
        ),
        Ask::Up => "Up direction for the objects. Press Enter for the CPlane Z axis".into(),
        Ask::Curve | Ask::Surface | Ask::Second if name == "FilletSrfToRail" => {
            let what = match st.ask {
                Ask::Curve => "Select the rail curve on the first surface",
                Ask::Surface => "Select the first surface, which the rail lies on",
                _ => "Select the second surface",
            };
            format!("{what} {}", super::fillet_to_rail::options(&s.rail))
        }
        Ask::Surface if name == "FilletSrfCrv" => format!(
            "Select the surface on the side to keep {}",
            super::fillet_srf_crv::options(&s.ball)
        ),
        Ask::Second if name == "FilletSrfCrv" => format!(
            "Select the curve {}",
            super::fillet_srf_crv::options(&s.ball)
        ),
        Ask::Surface if name == "ExtrudeSrfToBoundary" => format!(
            "Select the surface to extrude {}",
            super::srf_to_boundary::options(&s.to_boundary)
        ),
        Ask::Second if name == "ExtrudeSrfToBoundary" => format!(
            "Select the boundary surface {}",
            super::srf_to_boundary::options(&s.to_boundary)
        ),
        Ask::Surface if name == "ApplyCrv" => "Select the surface to apply them to".into(),
        Ask::Surface => "Select the target surface".into(),
        Ask::CountU => format!("Number in the u direction <{}>:", s.count_u),
        Ask::CountV => format!("Number in the v direction <{}>:", s.count_v),
        Ask::Start => format!(
            "Ray start point ( Reflections={}  ArrowLength={}  Object )",
            s.reflections,
            py_g(s.arrow)
        ),
        Ask::Direction => "Ray direction".into(),
        Ask::Curve if name == "MoveCrv" => {
            format!("Select the polyline segment to move {}", move_opts())
        }
        Ask::Curve if name == "Crv2View" => "Select the first curve ( Direction  SubCrv )".into(),
        Ask::Second if name == "Crv2View" => "Select the second curve ( Direction  SubCrv )".into(),
        Ask::Curve if name == "OrientCrvToEdge" => format!(
            "Select a curve near an end ( Copy={}  ReverseCurve  SubCrv )",
            yes(s.orient_copy)
        ),
        Ask::EdgeSrf => "Select a surface near the target edge".into(),
        Ask::EdgePt => format!(
            "Point on the edge ( Copy={}  FlipSurface={} ). Press Enter when done",
            yes(s.orient_copy),
            yes(s.flip)
        ),
        Ask::Curve if name == "Match" => {
            "Select an open curve to change, near the end to match ( SurfaceEdge )".into()
        }
        Ask::Second => format!(
            "Select the curve to match ( Continuity={}  PreserveOtherEnd={}  AverageCurves={}  \
             Join={}  Merge )",
            super::crv_match::word(s.continuity),
            super::crv_match::keep_word(s.match_keep),
            yes(s.match_average),
            yes(s.match_join)
        ),
        Ask::Curve if name == "PlaceHole" => format!(
            "Select a closed planar curve for the hole ( {} )",
            super::place_hole::options(&s.place)
        ),
        Ask::From if name == "PlaceHole" => format!(
            "Base point for the hole ( {} )",
            super::place_hole::options(&s.place)
        ),
        Ask::Face if name == "PlaceHole" => format!(
            "Select a planar face of a solid for the hole ( {}  InfinitePlane )",
            super::place_hole::options(&s.place)
        ),
        Ask::Hole if name == "PlaceHole" => format!(
            "Target point for hole {} ( {}{} ){}",
            st.points.len() + 1,
            super::place_hole::options(&s.place),
            if st.points.is_empty() { "" } else { "  Undo" },
            if st.points.is_empty() {
                ""
            } else {
                ". Press Enter when done"
            }
        ),
        Ask::Curve if name == "RevolvedHole" => {
            format!(
                "Select the profile curve ( DeleteInput={} )",
                yes(s.delete_profile)
            )
        }
        Ask::From if name == "RevolvedHole" => {
            format!(
                "Base point of the profile ( DeleteInput={} )",
                yes(s.delete_profile)
            )
        }
        Ask::To if name == "RevolvedHole" => format!(
            "Axis direction, out of the solid ( DeleteInput={} )",
            yes(s.delete_profile)
        ),
        Ask::Face => format!(
            "Select a planar face of a solid ( DeleteInput={}  Flip )",
            yes(s.delete_profile)
        ),
        Ask::Hole => format!(
            "Point on the face for hole {} ( DeleteInput={}  Flip{} ){}",
            st.points.len() + 1,
            yes(s.delete_profile),
            if st.points.is_empty() { "" } else { "  Undo" },
            if st.points.is_empty() {
                ""
            } else {
                ". Press Enter when done"
            }
        ),
        Ask::Curve => "Select an open curve near an end ( SubCrv )".into(),
        // MEASURED (help ContinueInterpCrv EndTangent): "tangent to a direction shown by
        // picking a start and end direction".
        Ask::Next if st.end_tan.as_ref().is_some_and(|v| v.is_empty()) => {
            "Start of end tangent direction".into()
        }
        Ask::Next if st.end_tan.is_some() => "End of end tangent direction".into(),
        Ask::Next => format!(
            "Next point ( Sharp  Close  AutoClose={}  PersistentClose={}{}  Undo ). Press \
             Enter when done",
            yes(s.auto_close),
            yes(s.persistent_close),
            if name == "ContinueInterpCrv" {
                "  EndTangent"
            } else {
                ""
            }
        ),
        Ask::From => format!("Point to move from {}", move_opts()),
        Ask::To => format!("Point to move to {}", move_opts()),
        Ask::Special(_) | Ask::Light | Ask::ClipCurve => String::new(),
    }
}

pub(super) fn kind(ask: &Ask) -> StepKind {
    match ask {
        Ask::Surface
        | Ask::Curve
        | Ask::Second
        | Ask::EdgeSrf
        | Ask::Face
        | Ask::Light
        | Ask::ClipCurve => StepKind::Objects,
        Ask::CountU | Ask::CountV => StepKind::Number,
        Ask::Preview => StepKind::Name,
        _ => StepKind::Point,
    }
}

/// A typed `name=value` option.
fn split_option(word: &str) -> (&str, Option<&str>) {
    match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (word, None),
    }
}

/// An option word of `name`'s current step: `Ok(true)` handled, `Ok(false)` not an option.
pub(super) fn option(name: &str, ask: &Ask, word: &str, s: &mut Sticky) -> Result<bool, String> {
    if name == super::mesh_patch::CMD {
        return super::mesh_patch::option(word, &mut s.mesh_patch);
    }
    if feat39(name) {
        return super::move_untrimmed::option(name, word, &mut s.untrimmed);
    }
    if super::cliplight::STEPPED.contains(&name) {
        return super::cliplight::option(name, ask, word, s);
    }
    let (key, value) = split_option(word);
    let is = |k: &str| key.eq_ignore_ascii_case(k);
    let not_yet = |k: &str| Err(format!("{name}: {k} is not implemented yet"));
    match name {
        "FilletSrfToRail" => return super::fillet_to_rail::option(word, &mut s.rail),
        "SphereTangentToThreeSurfaces" => {
            return super::sphere_tangent::option(word, &mut s.sphere)
        }
        "FilletSrfCrv" => return super::fillet_srf_crv::option(word, &mut s.ball),
        "ExtrudeSrfToBoundary" => return super::srf_to_boundary::option(word, &mut s.to_boundary),
        "FitCurveToSurface" => return super::fit_crv_to_srf::option(word, &mut s.to_surface),
        "PlaceHole" => return super::place_hole::option(word, &mut s.place),
        "SplitRefitSurface" => return super::split_refit::option(word, &mut s.split_refit),
        "FixedLengthCrvEdit" => return super::fixed_length::option(word, &mut s.fixed_length),
        "Splop" => return super::splop::option(word, &mut s.splop),
        "ArraySrf" => {
            if is("Mode") {
                s.isocurve = match value {
                    None => !s.isocurve,
                    Some(v) if v.eq_ignore_ascii_case("UV") => false,
                    Some(v) if v.eq_ignore_ascii_case("Isocurve") => true,
                    Some(_) => return Err("ArraySrf: Mode is UV or Isocurve".into()),
                };
                return Ok(true);
            }
            if is("Preview") && !matches!(ask, Ask::Preview) {
                s.preview = value.map_or(!s.preview, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
        }
        "Bounce" if matches!(ask, Ask::Start) || value.is_some() => {
            if is("InfinitePlane") || is("IP") {
                return not_yet("InfinitePlane");
            }
            if is("Object") {
                return not_yet("Object");
            }
            if is("Reflections") {
                let v = value.ok_or("Bounce: type Reflections=<count>")?;
                match v.parse::<usize>() {
                    Ok(n) if n >= 1 => s.reflections = n,
                    _ => {
                        return Err("Bounce: Reflections must be a whole number of 1 or more".into())
                    }
                }
                return Ok(true);
            }
            if is("ArrowLength") {
                let v = value.ok_or("Bounce: type ArrowLength=<length>")?;
                match v.parse::<f64>() {
                    Ok(a) if a.is_finite() && a >= 0.0 => s.arrow = a,
                    _ => return Err("Bounce: ArrowLength must be 0 or a positive length".into()),
                }
                return Ok(true);
            }
        }
        "ContinueCurve" | "ContinueInterpCrv" => {
            if name == "ContinueInterpCrv" && is("EndTangent") {
                // Handled at the step (it needs the run's points): see `step_input`.
                return Ok(false);
            }
            let flag = |cur: bool| value.map_or(!cur, |v| v.eq_ignore_ascii_case("Yes"));
            if is("AutoClose") {
                s.auto_close = flag(s.auto_close);
                return Ok(true);
            }
            if is("PersistentClose") {
                s.persistent_close = flag(s.persistent_close);
                return Ok(true);
            }
            if is("SubCrv") {
                return not_yet("SubCrv");
            }
        }
        "Crv2View" => {
            for k in ["Direction", "SubCrv"] {
                if is(k) {
                    return not_yet(k);
                }
            }
        }
        "OrientCrvToEdge" => {
            if is("Copy") {
                s.orient_copy = value.map_or(!s.orient_copy, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
            if is("FlipSurface") {
                s.flip = value.map_or(!s.flip, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
            for k in ["ReverseCurve", "SubCrv"] {
                if is(k) {
                    return not_yet(k);
                }
            }
        }
        "Match" => {
            if is("Continuity") {
                let v = value.ok_or("Match: type Continuity=Position, Tangency or Curvature")?;
                s.continuity = super::crv_match::parse(v)
                    .ok_or("Match: Continuity is Position, Tangency or Curvature")?;
                return Ok(true);
            }
            if is("PreserveOtherEnd") {
                s.match_keep = value
                    .and_then(super::crv_match::parse_keep)
                    .ok_or("Match: type PreserveOtherEnd=None, Position, Tangency or Curvature")?;
                return Ok(true);
            }
            for (k, on) in [
                ("AverageCurves", &mut s.match_average),
                ("Join", &mut s.match_join),
            ] {
                if is(k) {
                    *on = match value {
                        None => !*on,
                        Some(v) if v.eq_ignore_ascii_case("Yes") => true,
                        Some(v) if v.eq_ignore_ascii_case("No") => false,
                        Some(_) => return Err(format!("Match: {k} is Yes or No")),
                    };
                    return Ok(true);
                }
            }
            for k in ["SurfaceEdge", "Merge"] {
                if is(k) {
                    return not_yet(k);
                }
            }
        }
        "RevolvedHole" if is("DeleteInput") => {
            s.delete_profile = match value {
                None => !s.delete_profile,
                Some(v) if v.eq_ignore_ascii_case("Yes") => true,
                Some(v) if v.eq_ignore_ascii_case("No") => false,
                Some(_) => return Err("RevolvedHole: DeleteInput is Yes or No".into()),
            };
            return Ok(true);
        }
        "MoveCrv" => {
            if is("End") {
                s.end_only = value.map_or(!s.end_only, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
            if is("Copy") {
                s.copy = value.map_or(!s.copy, |v| v.eq_ignore_ascii_case("Yes"));
                return Ok(true);
            }
        }
        _ => {}
    }
    Ok(false)
}

fn typed_point(word: &str) -> Option<P3> {
    super::round_hole::typed_point(word)
}

impl App {
    pub(super) fn step_state(&mut self) -> Option<(&'static str, &mut State)> {
        let r = self.shapec.as_mut()?;
        Some((r.name, &mut r.step))
    }

    pub(super) fn step_say(&mut self, msg: String) -> Changed {
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.shapec_ask();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn step_faces(&self, name: &str, id: &str) -> Result<Vec<Face>, String> {
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return Err(format!("{name}: {id} is no longer in the document"));
        };
        let label = self.label_of(hd::Id(o.id));
        match &o.geometry {
            Geometry::Brep { faces, .. } if !faces.is_empty() => Ok(faces.clone()),
            Geometry::Solid(_) => Err(format!(
                "{name}: '{label}' is an exact solid; its faces are not implemented yet here"
            )),
            _ => Err(format!("{name}: '{label}' is not a surface")),
        }
    }

    /// Typed text at a step.
    pub(super) fn step_input(&mut self, word: &str) -> Changed {
        let Some((name, st)) = self.step_state() else {
            return Changed::default();
        };
        let ask = st.ask.clone();
        if super::cliplight::STEPPED.contains(&name) {
            let hook = if word.is_empty() {
                self.cliplight_enter()
            } else {
                self.cliplight_input(word)
            };
            if let Some(c) = hook {
                return c;
            }
        }
        if !word.is_empty() {
            match option(name, &ask, word, &mut self.shapec_sticky.step) {
                Ok(true) => return self.step_say(String::new()),
                Ok(false) => {}
                Err(e) => return self.step_say(e),
            }
        }
        if name == super::sphere_tangent::CMD {
            let st = self.step_state().expect("running").1;
            if let (Some(_), Some(p)) = (&st.sphere_pending, typed_point(word)) {
                let id = st.sphere_pending.take().expect("pending");
                return self.sphere_tangent_pick(id, Some(p));
            }
        }
        if own_steps(name) {
            return self.feat_step_input(name, ask, word);
        }
        if feat39(name) {
            return self.feat39_input(name, word);
        }
        match ask {
            Ask::Up if word.is_empty() => {
                self.step_state().expect("running").1.ask = Ask::Surface;
                self.scene.selected.clear();
                self.step_say(String::new())
            }
            Ask::CountU | Ask::CountV => {
                let sticky = &mut self.shapec_sticky.step;
                let old = if ask == Ask::CountU {
                    sticky.count_u
                } else {
                    sticky.count_v
                };
                let n = if word.is_empty() {
                    old
                } else {
                    match word.parse::<usize>() {
                        Ok(n) if n >= 1 => n,
                        _ => {
                            return self
                                .step_say(format!("{name}: type a whole number of 1 or more"))
                        }
                    }
                };
                if ask == Ask::CountU {
                    sticky.count_u = n;
                    let st = self.step_state().expect("running").1;
                    st.count_u = n;
                    st.ask = Ask::CountV;
                    self.step_say(String::new())
                } else {
                    sticky.count_v = n;
                    let preview = sticky.preview;
                    let st = self.step_state().expect("running").1;
                    st.count_v = n;
                    if preview {
                        st.ask = Ask::Preview;
                        return self.step_say(String::new());
                    }
                    self.array_srf_run(n)
                }
            }
            Ask::Preview => {
                if word.is_empty() {
                    let n = self.step_state().expect("running").1.count_v;
                    return self.array_srf_run(n);
                }
                let (key, value) = split_option(word);
                let count = value
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|n| *n >= 1);
                let st = self.step_state().expect("running").1;
                let msg =
                    if key.eq_ignore_ascii_case("UNumber") || key.eq_ignore_ascii_case("VNumber") {
                        match count {
                            Some(n) if key.eq_ignore_ascii_case("UNumber") => {
                                st.count_u = n;
                                String::new()
                            }
                            Some(n) => {
                                st.count_v = n;
                                String::new()
                            }
                            None => format!("{name}: {key} must be a whole number of 1 or more"),
                        }
                    } else {
                        format!("{name}: {word}: type Mode, UNumber or VNumber, or press Enter")
                    };
                self.step_say(msg)
            }
            Ask::EdgePt if word.is_empty() => self.orient_edge_finish(),
            Ask::Hole if word.is_empty() && name == "PlaceHole" => self.place_hole_finish(),
            Ask::Hole if word.is_empty() => self.revolved_hole_finish(),
            Ask::Face | Ask::Hole
                if name == "RevolvedHole" && word.eq_ignore_ascii_case("Flip") =>
            {
                let tolerance = self.model_tolerance();
                let st = self.step_state().expect("running").1;
                let flipped = st.profile.as_ref().expect("the profile").flipped(tolerance);
                match flipped {
                    Ok(p) => {
                        st.profile = Some(p);
                        self.step_say(String::new())
                    }
                    Err(e) => self.step_say(format!("{name}: Flip: {e}")),
                }
            }
            Ask::Hole if word.eq_ignore_ascii_case("Undo") => {
                let undone = self.step_state().expect("running").1.points.pop();
                self.step_say(match undone {
                    Some(_) => String::new(),
                    None => format!("{name}: no point to undo"),
                })
            }
            Ask::Surface
            | Ask::Curve
            | Ask::Second
            | Ask::EdgeSrf
            | Ask::Face
            | Ask::Light
            | Ask::ClipCurve => {
                if word.is_empty() {
                    return self.shapec_end(format!("{name} cancelled"), false);
                }
                let (id, near) = match word.split_once(' ') {
                    Some((a, b)) => (a.trim(), typed_point(b)),
                    None => (word, None),
                };
                if !self.scene.doc.objects.iter().any(|o| o.id_string() == id) {
                    return self.step_say(format!("{name}: pick an object, or type its name"));
                }
                self.step_object(id.to_string(), near)
            }
            Ask::Next if word.is_empty() => {
                let st = self
                    .shapec
                    .as_ref()
                    .map(|r| r.step.points.len())
                    .unwrap_or(0);
                if self.shapec_sticky.step.persistent_close && st >= 2 {
                    // Help: PersistentClose keeps the curve closed once two points are placed.
                    self.continue_finish(Close::Smooth)
                } else {
                    self.continue_finish(Close::Open)
                }
            }
            Ask::Next if name == "ContinueInterpCrv" && word.eq_ignore_ascii_case("EndTangent") => {
                let st = self.step_state().expect("running").1;
                if st.points.is_empty() {
                    return self.step_say(format!("{name}: EndTangent: place a point first"));
                }
                st.end_tan = Some(Vec::new());
                self.step_say(String::new())
            }
            Ask::Next if word.eq_ignore_ascii_case("Sharp") => self.continue_finish(Close::Sharp),
            Ask::Next if word.eq_ignore_ascii_case("Close") => self.continue_finish(Close::Smooth),
            Ask::Next if word.eq_ignore_ascii_case("Undo") => {
                let st = self.step_state().expect("running").1;
                let msg = if st.points.pop().is_some() {
                    String::new()
                } else {
                    format!("{name}: no point to undo")
                };
                self.step_say(msg)
            }
            _ if word.is_empty() => self.shapec_end(format!("{name} cancelled"), false),
            _ => match typed_point(word) {
                Some(p) => self.step_point(p),
                None => self.step_say(format!("{name}: {word}: type a point, as 1,2,0")),
            },
        }
    }

    /// A click at a step.
    pub(super) fn step_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(ask) = self.shapec.as_ref().map(|r| r.step.ask.clone()) else {
            return Changed::default();
        };
        if let Some(name) = self
            .shapec
            .as_ref()
            .map(|r| r.name)
            .filter(|n| own_steps(n))
        {
            return self.feat_step_click(name, ask, x, y);
        }
        if let Some(name) = (self.shapec.as_ref().map(|r| r.name)).filter(|n| feat39(n)) {
            return self.feat39_click(name, x, y);
        }
        match ask {
            Ask::Surface
            | Ask::Curve
            | Ask::Second
            | Ask::EdgeSrf
            | Ask::Light
            | Ask::ClipCurve => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                let id = self.scene.doc.objects[k as usize].id_string();
                let near = match self.shapec.as_ref().map(|r| r.name) {
                    // Where the pick ray meets the surface, for the side of the fillet.
                    Some("FilletSrfToRail" | "FilletSrfCrv") => self.surface_point(&id, x, y),
                    _ => self.snapped(x, y).map(|s| s.point),
                };
                self.step_object(id, near)
            }
            Ask::CountU | Ask::CountV | Ask::Preview => Changed::default(),
            // Where the pick ray meets the face under the cursor.
            Ask::Face => {
                let hit = self.face_hit(x, y).and_then(|(id, _, t)| {
                    let (o, d) = self.view_camera(x, y)?.ray(x, y);
                    Some((id, super::face_split_merge::ray_plane(o, d, t)?))
                });
                match hit {
                    Some((id, p)) => self.step_object(id, Some(p)),
                    None => {
                        let name = self.shapec.as_ref().map_or("RevolvedHole", |r| r.name);
                        self.step_say(format!("{name}: pick a face of a solid"))
                    }
                }
            }
            // An object snap, else where the pick ray meets the plane of the picked face.
            Ask::Hole => {
                let snap = self.snapped(x, y).filter(|s| s.kind.is_some());
                let face = self.shapec.as_ref().and_then(|r| r.step.face.as_ref());
                let on_plane = || {
                    let f = face?.1;
                    let (o, d) = self.view_camera(x, y)?.ray(x, y);
                    f.meets(o, d)
                };
                match snap.map(|s| s.point).or_else(on_plane) {
                    Some(p) => self.step_point(p),
                    None => Changed::default(),
                }
            }
            _ => match self.snapped(x, y) {
                Some(p) => self.step_point(p.point),
                None => Changed::default(),
            },
        }
    }

    fn step_object(&mut self, id: String, near: Option<P3>) -> Changed {
        let (name, st) = self.step_state().expect("running");
        let ask = st.ask.clone();
        if ask == Ask::Light {
            return self.cliplight_light(id);
        }
        if ask == Ask::ClipCurve {
            return self.cliplight_curve(id);
        }
        if ask == Ask::EdgeSrf {
            return self.orient_edge_surface(id, near);
        }
        if ask == Ask::Face && name == super::sphere_tangent::CMD {
            return self.sphere_tangent_pick(id, near);
        }
        if ask == Ask::Face {
            let Some(p) = near else {
                return self.step_say(format!(
                    "{name}: click the face, or type the solid's name and a point on the face"
                ));
            };
            return match self.revolved_hole_face(&id, p) {
                Ok(f) => {
                    let st = self.step_state().expect("running").1;
                    st.face = Some((id, f));
                    st.ask = Ask::Hole;
                    self.step_say(String::new())
                }
                Err(e) => self.step_say(format!("{name}: {e}")),
            };
        }
        if name == "ApplyCrv" {
            let picked = self.shapec.as_ref().expect("running").picked.clone();
            return self.apply_crv_surface(&picked, &id);
        }
        if name == "FitCurveToSurface" {
            let picked = self.shapec.as_ref().expect("running").picked.clone();
            return self.fit_crv_to_srf(&picked, &id);
        }
        if name == "FilletSrfToRail" && ask != Ask::Curve {
            return self.fillet_rail_surface(id, near);
        }
        if name == "FilletSrfCrv" && ask == Ask::Surface {
            if let Err(e) = self.fillet_rail_side(&id) {
                return self.step_say(format!("{name}: {e}"));
            }
            let st = self.step_state().expect("running").1;
            st.surface = Some(id);
            st.near = near;
            st.ask = Ask::Second;
            return self.step_say(String::new());
        }
        if name == "ExtrudeSrfToBoundary" {
            return self.srf_to_boundary_pick(id, ask == Ask::Surface);
        }
        if ask == Ask::Surface {
            let faces = match self.step_faces(name, &id) {
                Ok(f) => f,
                Err(e) => return self.step_say(e),
            };
            if faces.len() != 1 {
                return self.step_say(format!(
                    "{name}: select one surface -- a polysurface target is not implemented yet"
                ));
            }
            let st = self.step_state().expect("running").1;
            st.surface = Some(id);
            st.ask = Ask::CountU;
            return self.step_say(String::new());
        }
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return Changed::default();
        };
        let label = self.label_of(hd::Id(o.id));
        let Geometry::Curve(c) = &o.geometry else {
            return self.step_say(format!("{name}: '{label}' is not a curve"));
        };
        let c = c.clone();
        if ask == Ask::Second {
            return match name {
                "Crv2View" => self.crv2view_run(id, c),
                "FilletSrfCrv" => {
                    let sticky = self.shapec_sticky.step.ball;
                    let st = self.step_state().expect("running").1;
                    let (surface, near) = (st.surface.take().expect("the surface"), st.near);
                    self.fillet_srf_crv_run(surface, c, near, sticky)
                }
                _ => self.match_run(id, c),
            };
        }
        if name == "PlaceHole" && super::shape_cmds::curve_plane(&c).is_err() {
            return self.step_say(format!(
                "{name}: '{label}' is not closed and planar; select a closed planar curve"
            ));
        }
        if matches!(
            name,
            "ContinueCurve" | "ContinueInterpCrv" | "Match" | "RevolvedHole"
        ) && sg::is_closed(&c)
        {
            return self.step_say(format!("{name}: '{label}' is closed; select an open curve"));
        }
        if name == "MoveCrv" && c.order != 2 {
            return self.step_say(format!(
                "{name}: '{label}' has curved segments; moving them is not implemented yet"
            ));
        }
        let at_start = match (
            near,
            narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational),
        ) {
            (Some(q), Some(n)) => {
                let (a, b) = n.domain();
                let d = |p: P3| (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>();
                d(n.point(a)) < d(n.point(b))
            }
            _ => false,
        };
        let st = self.step_state().expect("running").1;
        st.curve = Some((id, c));
        st.at_start = at_start;
        st.ask = match name {
            "MoveCrv" | "RevolvedHole" | "PlaceHole" => Ask::From,
            "Crv2View" | "Match" => Ask::Second,
            "OrientCrvToEdge" => Ask::EdgeSrf,
            "FilletSrfToRail" => Ask::Surface,
            _ => Ask::Next,
        };
        self.step_say(String::new())
    }

    /// ExtrudeSrfToBoundary: the surface is picked; the boundary comes next.
    pub(super) fn srf_to_boundary_second(&mut self, id: String) -> Changed {
        let st = self.step_state().expect("running").1;
        st.surface = Some(id);
        st.ask = Ask::Second;
        self.step_say(String::new())
    }

    /// Where the pick ray at the cursor meets the shown surface `id`.
    fn surface_point(&self, id: &str, x: f64, y: f64) -> Option<P3> {
        let (hit, _, t) = self.face_hit(x, y)?;
        let (o, d) = self.view_camera(x, y)?.ray(x, y);
        (hit == id).then(|| super::face_split_merge::ray_plane(o, d, t))?
    }

    /// FilletSrfToRail: the surface the rail lies on, then the second one, which starts it.
    fn fillet_rail_surface(&mut self, id: String, near: Option<P3>) -> Changed {
        const NAME: &str = super::fillet_to_rail::CMD;
        if let Err(e) = self.fillet_rail_side(&id) {
            return self.step_say(format!("{NAME}: {e}"));
        }
        let sticky = self.shapec_sticky.step.rail;
        let st = self.step_state().expect("running").1;
        let Some(first) = st.surface.clone() else {
            st.surface = Some(id);
            st.ask = Ask::Second;
            return self.step_say(String::new());
        };
        if first == id {
            return self.step_say(format!("{NAME}: pick a different second surface"));
        }
        let (_, rail) = st.curve.clone().expect("the rail");
        self.fillet_rail_run(rail, [first, id], near, sticky)
    }

    /// The layers of what the worker makes next, in order.
    pub(super) fn step_layers(&mut self, layers: Vec<Option<hd::Id>>) {
        if let Some((_, st)) = self.step_state() {
            st.layers = layers;
        }
    }

    pub(super) fn step_take_layers(&mut self) -> Vec<Option<hd::Id>> {
        self.step_state()
            .map(|(_, st)| std::mem::take(&mut st.layers))
            .unwrap_or_default()
    }

    fn step_point(&mut self, p: P3) -> Changed {
        let tolerance = self.model_tolerance();
        let (name, st) = self.step_state().expect("running");
        match st.ask {
            Ask::Base => {
                st.base = p;
                st.ask = Ask::Up;
            }
            Ask::Up => {
                st.up = Some(p);
                st.ask = Ask::Surface;
                self.scene.selected.clear();
            }
            Ask::Start => {
                st.start = p;
                st.ask = Ask::Direction;
            }
            Ask::Direction => return self.bounce_run(p),
            Ask::Next => {
                // Help AutoClose: a pick near the curve's other end closes it (the closing
                // pick is not kept). OURS: "near" is the document tolerance.
                let far = st.curve.as_ref().and_then(|(_, c)| {
                    let n = narwhal_pure_core::nearest::Nurbs::new(
                        c.order, &c.knots, &c.cvs, c.rational,
                    )?;
                    let (a, b) = n.domain();
                    Some(n.point(if st.at_start { b } else { a }))
                });
                let auto = self.shapec_sticky.step.auto_close;
                let tol = self.model_tolerance();
                if let Some(f) = far.filter(|_| auto) {
                    let d = (0..3).map(|i| (p[i] - f[i]).powi(2)).sum::<f64>().sqrt();
                    if d <= tol {
                        return self.continue_finish(Close::Smooth);
                    }
                }
                let st = self.step_state().expect("running").1;
                if let Some(v) = st.end_tan.as_mut() {
                    v.push(p);
                    if v.len() < 2 {
                        return self.step_say(String::new());
                    }
                    return self.continue_finish(Close::Open);
                }
                st.points.push(p);
            }
            Ask::From if name == "RevolvedHole" => {
                st.from = p;
                st.ask = Ask::To;
                let (_, c) = st.curve.as_ref().expect("the profile");
                // A base point on the profile: the axis comes from the curve's ends
                // (MEASURED); else the axis is picked (OURS).
                if super::revolved_hole::Profile::on_curve(c, p, tolerance) {
                    match super::revolved_hole::Profile::from_ends(c, p, tolerance) {
                        Ok(made) => {
                            st.profile = Some(made);
                            st.ask = Ask::Face;
                        }
                        Err(e) => {
                            st.ask = Ask::From;
                            return self.step_say(format!("{name}: {e}"));
                        }
                    }
                }
            }
            Ask::From if name == "PlaceHole" => {
                st.from = p;
                st.ask = Ask::Face;
            }
            Ask::From => {
                st.from = p;
                st.ask = Ask::To;
            }
            Ask::To if name == "RevolvedHole" => {
                let (_, c) = st.curve.as_ref().expect("the profile");
                match super::revolved_hole::Profile::new(c, st.from, p, tolerance) {
                    Ok(made) => {
                        st.profile = Some(made);
                        st.ask = Ask::Face;
                    }
                    Err(e) => {
                        // Another base point or axis may do.
                        st.ask = Ask::From;
                        return self.step_say(format!("{name}: {e}"));
                    }
                }
            }
            Ask::Hole => {
                let (id, f) = st.face.clone().expect("the face");
                match self.revolved_hole_on_face(&id, f, p) {
                    Ok(q) => self.step_state().expect("running").1.points.push(q),
                    Err(e) => return self.step_say(format!("{name}: {e}")),
                }
            }
            Ask::To => return self.move_crv_run(p),
            Ask::Special(_) => return self.cliplight_point(p),
            Ask::EdgePt => {
                st.points.push(p);
                if !self.shapec_sticky.step.orient_copy {
                    return self.orient_edge_finish();
                }
            }
            _ => {}
        }
        self.step_say(String::new())
    }

    /// RevolvedHole: Enter at the points cuts the holes.
    fn revolved_hole_finish(&mut self) -> Changed {
        let delete = self.shapec_sticky.step.delete_profile;
        let st = self.step_state().expect("running").1;
        let (curve, _) = st.curve.clone().expect("the profile");
        let profile = st.profile.clone().expect("the profile");
        let (solid, face) = st.face.clone().expect("the face");
        let points = st.points.clone();
        if points.is_empty() {
            return self.shapec_end("RevolvedHole cancelled".into(), false);
        }
        self.revolved_hole_run(solid, (curve, profile), face, points, delete)
    }

    /// PlaceHole: Enter at the target points cuts the holes.
    fn place_hole_finish(&mut self) -> Changed {
        let st = self.step_state().expect("running").1;
        let (_, curve) = st.curve.clone().expect("the curve");
        let base = st.from;
        let (solid, face) = st.face.clone().expect("the face");
        let points = st.points.clone();
        if points.is_empty() {
            return self.shapec_end("PlaceHole cancelled".into(), false);
        }
        self.place_hole_run(solid, (curve, base), face, points)
    }

    /// Typed text at a SplitRefitSurface, FixedLengthCrvEdit or Splop step (options are
    /// taken before): an object's name, a point, a radius, or Enter.
    fn feat_step_input(&mut self, name: &'static str, ask: Ask, word: &str) -> Changed {
        if word.is_empty() {
            return match name {
                "FixedLengthCrvEdit" if ask != Ask::Curve => self.fixed_length_finish(),
                _ => self.shapec_end(format!("{name} cancelled"), false),
            };
        }
        if kind(&ask) == StepKind::Objects {
            let id = word.split_whitespace().next().unwrap_or(word);
            if !self.scene.doc.objects.iter().any(|o| o.id_string() == id) {
                return self.step_say(format!("{name}: pick an object, or type its name"));
            }
            return self.feat_step_object(name, ask, id.to_string());
        }
        if name == "Splop" {
            if let Some(c) = self.splop_input(word) {
                return c;
            }
        }
        match typed_point(word) {
            Some(p) => self.feat_step_point(name, p),
            None => self.step_say(format!("{name}: {word}: type a point, as 1,2,0")),
        }
    }

    fn feat_step_click(&mut self, name: &'static str, ask: Ask, x: f64, y: f64) -> Changed {
        if kind(&ask) == StepKind::Objects {
            let Some(k) = self.pick_object(x, y) else {
                return Changed::default();
            };
            let id = self.scene.doc.objects[k as usize].id_string();
            return self.feat_step_object(name, ask, id);
        }
        match self.snapped(x, y) {
            Some(p) => self.feat_step_point(name, p.point),
            None => Changed::default(),
        }
    }

    fn feat_step_object(&mut self, name: &'static str, ask: Ask, id: String) -> Changed {
        match name {
            "SplitRefitSurface" => self.split_refit_pick(id),
            "FixedLengthCrvEdit" => self.fixed_length_curve(id),
            _ if ask == Ask::Surface => self.splop_surface(id),
            _ => Changed::default(),
        }
    }

    fn feat_step_point(&mut self, name: &'static str, p: P3) -> Changed {
        match name {
            "FixedLengthCrvEdit" => self.fixed_length_point(p),
            "Splop" => self.splop_point(p),
            _ => self.step_say(format!("{name}: select an object")),
        }
    }

    /// Typed text at a MeshPatch or MoveUntrimmed* step (options are taken before).
    fn feat39_input(&mut self, name: &'static str, word: &str) -> Changed {
        if name != super::mesh_patch::CMD {
            if word.is_empty() {
                return self.shapec_end(format!("{name} cancelled"), false);
            }
            return self.untrimmed_typed(name, word);
        }
        if word.is_empty() {
            return self.mesh_patch_finish();
        }
        let id = word.split_whitespace().next().unwrap_or(word);
        if !self.scene.doc.objects.iter().any(|o| o.id_string() == id) {
            return self.step_say(format!("{name}: pick a closed curve, or type its name"));
        }
        self.mesh_patch_hole(id.to_string())
    }

    fn feat39_click(&mut self, name: &'static str, x: f64, y: f64) -> Changed {
        if name != super::mesh_patch::CMD {
            return self.untrimmed_click(name, x, y);
        }
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let id = self.scene.doc.objects[k as usize].id_string();
        self.mesh_patch_hole(id)
    }

    pub(super) fn step_finish(&mut self, made: Result<String, String>) -> Changed {
        match made {
            Ok(msg) => {
                self.scene.rebuild();
                self.scene.selected.clear();
                self.shapec_end(msg, true)
            }
            Err(e) => self.shapec_end(format!("{e}; nothing changed"), false),
        }
    }

    fn array_srf_run(&mut self, count_v: usize) -> Changed {
        let made = self.array_srf_make(count_v);
        self.step_finish(made)
    }

    fn array_srf_make(&mut self, count_v: usize) -> Result<String, String> {
        const CMD: &str = "ArraySrf";
        let (geometry, layers, count_u) = self.array_srf_copies(count_v)?;
        let k = geometry.len();
        let attrs = layers
            .into_iter()
            .map(|layer| crate::authority::NewAttrs {
                layer,
                name: None,
                group: None,
            })
            .collect();
        self.history.set_new_attrs(attrs, Vec::new());
        self.history
            .replace(
                &mut self.scene.doc,
                &[],
                geometry,
                crate::edit::DEFAULT_COLOR,
            )
            .map_err(|e| format!("{CMD}: {e}"))?;
        Ok(format!(
            "{CMD}: {k} cop{} on a {count_u} x {count_v} grid",
            if k == 1 { "y" } else { "ies" },
        ))
    }

    /// The Preview step's wires (display only): each copy's curves, and a short line
    /// along each copy's up direction (OURS) so points and solids show where they go.
    /// RevolvedHole: the profile and its widest circle at each picked point.
    pub(super) fn array_srf_preview(&self) -> Option<Vec<Vec<P3>>> {
        let r = self.shapec.as_ref()?;
        if let (Ask::Hole, Some(p), Some((_, f))) = (&r.step.ask, &r.step.profile, &r.step.face) {
            let wires = r.step.points.iter().flat_map(|q| p.wires(*q, f.normal));
            return Some(wires.collect());
        }
        // PlaceHole: the curve at each picked point.
        if let (Ask::Hole, Some((_, c)), Some((_, f))) = (&r.step.ask, &r.step.curve, &r.step.face)
        {
            if r.name == "PlaceHole" {
                let turn = self.shapec_sticky.step.place.rotation;
                let wires = r.step.points.iter().filter_map(|q| {
                    let placed = super::place_hole::placed(c, r.step.from, *q, f.normal, turn);
                    Some(crate::tess::sample_curve(&placed.ok()?, 0.0))
                });
                return Some(wires.collect());
            }
        }
        if r.name != "ArraySrf" || r.step.ask != Ask::Preview {
            return None;
        }
        let (geometry, _, _) = self.array_srf_copies(r.step.count_v).ok()?;
        let mut out = Vec::new();
        for g in &geometry {
            if let Geometry::Curve(c) = g {
                out.push(crate::tess::sample_curve(c, 0.0));
            }
        }
        out.extend(self.array_srf_ticks(r.step.count_v).unwrap_or_default());
        Some(out)
    }

    fn array_srf_ticks(&self, count_v: usize) -> Result<Vec<Vec<P3>>, String> {
        let r = self.shapec.as_ref().ok_or("not running")?;
        let id = r.step.surface.clone().ok_or("no surface")?;
        let face = self.step_faces("ArraySrf", &id)?.remove(0);
        let iso = self.shapec_sticky.step.isocurve;
        let frames = sg::array_frames(&face.surface, r.step.count_u, count_v, iso)?;
        let size = crate::geom::bounds(&Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        })
        .map_or(1.0, |(lo, hi)| {
            ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt()
        });
        let l = 0.05 * size.max(1e-9);
        Ok(frames
            .iter()
            .map(|t| {
                let (o, z) = (t[0], t[3]);
                vec![o, [o[0] + z[0] * l, o[1] + z[1] * l, o[2] + z[2] * l]]
            })
            .collect())
    }

    /// The copies (geometry, layers) and the U count: shared by the run and its preview.
    #[allow(clippy::type_complexity)]
    fn array_srf_copies(
        &self,
        count_v: usize,
    ) -> Result<(Vec<Geometry>, Vec<Option<hd::Id>>, usize), String> {
        const CMD: &str = "ArraySrf";
        let r = self.shapec.as_ref().ok_or("not running")?;
        let (names, st) = (r.picked.clone(), r.step.clone());
        let id = st.surface.clone().ok_or("no surface")?;
        let face = self.step_faces(CMD, &id)?.remove(0);
        let cplane = self.scene.camera().cplane;
        let z = match st.up {
            Some(u) => sg::unit([u[0] - st.base[0], u[1] - st.base[1], u[2] - st.base[2]])
                .ok_or(format!("{CMD}: the up point is the base point"))?,
            None => sg::unit(cplane[3]).ok_or(format!("{CMD}: the CPlane has no normal"))?,
        };
        let x = sg::unit_across(cplane[1], z)
            .or_else(|| sg::unit_across(cplane[2], z))
            .ok_or(format!("{CMD}: the up direction gives no frame"))?;
        let y = [
            z[1] * x[2] - z[2] * x[1],
            z[2] * x[0] - z[0] * x[2],
            z[0] * x[1] - z[1] * x[0],
        ];
        let source = [st.base, x, y, z];
        let iso = self.shapec_sticky.step.isocurve;
        let frames = sg::array_frames(&face.surface, st.count_u, count_v, iso)
            .map_err(|e| format!("{CMD}: {e}"))?;
        let mut geometry = Vec::new();
        let mut layers = Vec::new();
        for t in &frames {
            let m = sg::frame_map(&source, t);
            for n in &names {
                let o = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .find(|o| &o.id_string() == n)
                    .ok_or(format!("{CMD}: {n} is no longer in the document"))?;
                let mut g = o.geometry.clone();
                crate::geom::transform(&mut g, &m).map_err(|e| format!("{CMD}: {n}: {e}"))?;
                layers.push(self.layer_id_of(hd::Id(o.id)));
                geometry.push(g);
            }
        }
        Ok((geometry, layers, st.count_u))
    }

    fn bounce_run(&mut self, toward: P3) -> Changed {
        let made = self.bounce_make(toward);
        self.step_finish(made)
    }

    fn bounce_make(&mut self, toward: P3) -> Result<String, String> {
        const CMD: &str = "Bounce";
        let r = self.shapec.as_ref().ok_or("not running")?;
        let (names, start) = (r.picked.clone(), r.step.start);
        let mut faces = Vec::new();
        for n in &names {
            faces.extend(self.step_faces(CMD, n)?);
        }
        let s = self.shapec_sticky.step.clone();
        let d = [
            toward[0] - start[0],
            toward[1] - start[1],
            toward[2] - start[2],
        ];
        let refs: Vec<&Face> = faces.iter().collect();
        let path = sg::bounce_path(&refs, start, d, s.reflections, s.arrow)
            .ok_or(format!("{CMD}: the ray hits no selected surface"))?;
        let hits = path.len() - 1 - usize::from(s.arrow > 0.0);
        let line = Geometry::Curve(crate::geom::polyline(&path));
        let made = self.publish_curves("Polyline", vec![line], vec![None], &[])?;
        Ok(format!(
            "{CMD}: created {} with {hits} reflection{}",
            made[0],
            if hits == 1 { "" } else { "s" }
        ))
    }

    fn continue_finish(&mut self, close: Close) -> Changed {
        let made = self.continue_make(close);
        self.step_finish(made)
    }

    fn continue_make(&mut self, close: Close) -> Result<String, String> {
        let sharp = close == Close::Sharp;
        let run = self.shapec.as_ref().ok_or("not running")?;
        let interp = run.name == "ContinueInterpCrv";
        let cmd: &str = if interp {
            "ContinueInterpCrv"
        } else {
            "ContinueCurve"
        };
        let st = run.step.clone();
        let (id, c) = st.curve.clone().ok_or("no curve")?;
        let mut points = st.points.clone();
        if sharp {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .ok_or(format!("{cmd}: the curve has invalid data"))?;
            let (a, b) = n.domain();
            // The far end of the continued curve meets the other end with a kink.
            points.push(n.point(if st.at_start { b } else { a }));
        }
        if points.is_empty() {
            return Err(format!("{cmd}: no point was added"));
        }
        let tangent = match st.end_tan.as_deref() {
            Some([p, q]) => Some([q[0] - p[0], q[1] - p[1], q[2] - p[2]]),
            _ => None,
        };
        if tangent.is_some_and(|t| t.iter().all(|&x| x == 0.0)) {
            return Err(format!("{cmd}: EndTangent: the direction has no length"));
        }
        let mut out = if interp && close == Close::Smooth {
            sg::close_interp(&c, st.at_start, &points).map_err(|e| format!("{cmd}: {e}"))?
        } else if interp {
            sg::continue_interp(&c, st.at_start, &points, tangent)
                .map_err(|e| format!("{cmd}: {e}"))?
        } else {
            sg::continue_curve(&c, st.at_start, &points)
        };
        if close == Close::Smooth && !interp {
            out = sg::close_smoothly(&out).map_err(|e| format!("{cmd}: {e}"))?;
        }
        self.history
            .modify(&mut self.scene.doc, std::slice::from_ref(&id), |g| {
                *g = Geometry::Curve(out.clone());
                Ok(())
            })
            .map_err(|e| format!("{cmd}: {e}"))?;
        Ok(format!(
            "{cmd}: {} {}point{} added{}",
            points.len(),
            if interp { "" } else { "control " },
            if points.len() == 1 { "" } else { "s" },
            match close {
                Close::Sharp => "; the curve is closed",
                Close::Smooth if interp => {
                    "; the curve is closed smoothly (periodic); the old part is re-fitted through \
                     its knot points, not kept exactly"
                }
                Close::Smooth => "; the curve is closed smoothly (periodic)",
                Close::Open if tangent.is_some() => "; the end is tangent to the picked direction",
                Close::Open => "",
            }
        ))
    }

    fn move_crv_run(&mut self, to: P3) -> Changed {
        let made = self.move_crv_make(to);
        self.step_finish(made)
    }

    fn move_crv_make(&mut self, to: P3) -> Result<String, String> {
        const CMD: &str = "MoveCrv";
        let st = self.shapec.as_ref().ok_or("not running")?.step.clone();
        let (id, c) = st.curve.clone().ok_or("no curve")?;
        let s = self.shapec_sticky.step.clone();
        let delta = [to[0] - st.from[0], to[1] - st.from[1], to[2] - st.from[2]];
        let out =
            sg::move_segment(&c, st.from, delta, s.end_only).map_err(|e| format!("{CMD}: {e}"))?;
        if s.copy {
            let layer = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == id)
                .and_then(|o| self.layer_id_of(hd::Id(o.id)));
            let made =
                self.publish_curves("Polyline", vec![Geometry::Curve(out)], vec![layer], &[])?;
            return Ok(format!("{CMD}: copied as {}", made[0]));
        }
        self.history
            .modify(&mut self.scene.doc, std::slice::from_ref(&id), |g| {
                *g = Geometry::Curve(out.clone());
                Ok(())
            })
            .map_err(|e| format!("{CMD}: {e}"))?;
        Ok(format!(
            "{CMD}: {} moved",
            if s.end_only {
                "the segment end"
            } else {
                "the segment"
            }
        ))
    }

    /// OrientCrvToEdge: the surface picked near its edge (`near`, the pick point).
    fn orient_edge_surface(&mut self, id: String, near: Option<P3>) -> Changed {
        const CMD: &str = "OrientCrvToEdge";
        let faces = match self.step_faces(CMD, &id) {
            Ok(f) => f,
            Err(e) => return self.step_say(e),
        };
        if faces.len() != 1 || !faces[0].outer_loop.is_empty() || !faces[0].inner_loops.is_empty() {
            return self.step_say(format!(
                "{CMD}: select one untrimmed surface -- trimmed and polysurface edges are \
                 not implemented yet"
            ));
        }
        let Some(q) = near else {
            return self.step_say(format!(
                "{CMD}: pick the surface near the edge, or type \
                 its name and a point near the edge"
            ));
        };
        let Some(e) = super::crv_match::nearest_edge(&faces[0].surface, q) else {
            return self.step_say(format!("{CMD}: the surface has invalid data"));
        };
        let st = self.step_state().expect("running").1;
        st.surface = Some(id);
        st.edge = Some(e);
        st.ask = Ask::EdgePt;
        self.step_say(String::new())
    }

    fn orient_edge_finish(&mut self) -> Changed {
        let made = self.orient_edge_make();
        self.step_finish(made)
    }

    fn orient_edge_make(&mut self) -> Result<String, String> {
        const CMD: &str = "OrientCrvToEdge";
        let st = self.shapec.as_ref().ok_or("not running")?.step.clone();
        let (id, c) = st.curve.clone().ok_or("no curve")?;
        let sid = st.surface.clone().ok_or("no surface")?;
        let e = st.edge.ok_or("no edge")?;
        if st.points.is_empty() {
            return Err(format!("{CMD}: no point on the edge was picked"));
        }
        let face = self.step_faces(CMD, &sid)?.remove(0);
        let s = self.shapec_sticky.step.clone();
        let cplane = self.scene.camera().cplane;
        let maps = super::crv_match::orient_to_edge(
            &c,
            st.at_start,
            &face.surface,
            e,
            &st.points,
            s.flip,
            &cplane,
        )
        .map_err(|e| format!("{CMD}: {e}"))?;
        let placed = |m: &[f64; 16]| {
            let mut g = Geometry::Curve(c.clone());
            crate::geom::transform(&mut g, m).map(|_| g)
        };
        if !s.orient_copy {
            let g = placed(&maps[0]).map_err(|e| format!("{CMD}: {e}"))?;
            self.history
                .modify(&mut self.scene.doc, std::slice::from_ref(&id), |out| {
                    *out = g.clone();
                    Ok(())
                })
                .map_err(|e| format!("{CMD}: {e}"))?;
            return Ok(format!("{CMD}: the curve was moved onto the edge"));
        }
        let layer = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == id)
            .and_then(|o| self.layer_id_of(hd::Id(o.id)));
        let made: Vec<Geometry> = maps
            .iter()
            .map(placed)
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{CMD}: {e}"))?;
        let k = made.len();
        let names = self.publish_curves("Curve", made, vec![layer; k], &[])?;
        Ok(format!("{CMD}: created {}", names.join(", ")))
    }

    fn crv2view_run(&mut self, second: String, c2: NurbsCurve) -> Changed {
        let made = self.crv2view_make(second, c2);
        self.step_finish(made)
    }

    /// Crv2View: each planar curve extruded along its own plane normal, both ways, and the
    /// two exact extrusions sectioned by the exact kernel (`intersect::surface_surface`).
    fn crv2view_make(&mut self, second: String, c2: NurbsCurve) -> Result<String, String> {
        const CMD: &str = "Crv2View";
        let st = self.shapec.as_ref().ok_or("not running")?.step.clone();
        let (first, c1) = st.curve.clone().ok_or("no curve")?;
        if first == second {
            return Err(format!("{CMD}: select two different curves"));
        }
        let plane = |c: &NurbsCurve, which: &str| {
            super::crv_match::plane_normal(c).ok_or(format!(
                "{CMD}: the {which} curve is straight or not planar; a Direction for it is \
                 not implemented yet"
            ))
        };
        let (n1, n2) = (plane(&c1, "first")?, plane(&c2, "second")?);
        let x = [
            n1[1] * n2[2] - n1[2] * n2[1],
            n1[2] * n2[0] - n1[0] * n2[2],
            n1[0] * n2[1] - n1[1] * n2[0],
        ];
        if (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt() < 1e-6 {
            return Err(format!("{CMD}: the two curves lie in parallel planes"));
        }
        // OURS: twice the size of both curves together covers either extrusion's reach.
        let reach = 2.0 * super::crv_match::span_of(&[&c1, &c2]);
        let a = super::crv_match::extrusion_recipe(&c1, n1, reach);
        let b = super::crv_match::extrusion_recipe(&c2, n2, reach);
        let curves =
            super::intersect::surface_surface(&a, &b).map_err(|e| format!("{CMD}: {e}"))?;
        if curves.is_empty() {
            return Err(format!("{CMD}: the curves' extrusions do not meet"));
        }
        let layer = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == first)
            .and_then(|o| self.layer_id_of(hd::Id(o.id)));
        let k = curves.len();
        let made = self.publish_curves(
            "Curve",
            curves.into_iter().map(Geometry::Curve).collect(),
            vec![layer; k],
            &[],
        )?;
        Ok(format!("{CMD}: created {}", made.join(", ")))
    }

    fn match_run(&mut self, target: String, t: NurbsCurve) -> Changed {
        let made = self.match_make(target, t);
        self.step_finish(made)
    }

    /// Match: the picked end's control points moved exactly (`crv_match::match_end`), the
    /// other curve's too with AverageCurves; Join puts both in the first curve's place
    /// (OURS: it keeps its name, layer and colour). ONE Undo record.
    fn match_make(&mut self, target: String, t: NurbsCurve) -> Result<String, String> {
        const CMD: &str = "Match";
        let st = self.shapec.as_ref().ok_or("not running")?.step.clone();
        let (id, c) = st.curve.clone().ok_or("no curve")?;
        if id == target {
            return Err(format!(
                "{CMD}: matching a curve to itself is not implemented yet"
            ));
        }
        let sticky = &self.shapec_sticky.step;
        let (average, join) = (sticky.match_average, sticky.match_join);
        let o = super::crv_match::Options {
            make: sticky.continuity,
            keep: sticky.match_keep,
            average,
        };
        if average || join {
            let what = if average { "AverageCurves" } else { "Join" };
            let other = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == target);
            let other = other.ok_or("the curve to match is gone")?;
            let label = self.label_of(hd::Id(other.id));
            if sg::is_closed(&t) {
                return Err(format!(
                    "{CMD}: '{label}' is closed; {what} needs an open curve"
                ));
            }
            if self.scene.doc.locked.contains(&other.id) {
                return Err(format!(
                    "{CMD}: '{label}' is locked and {what} would change it"
                ));
            }
        }
        let m = super::crv_match::match_end(&c, st.at_start, &t, &o)
            .map_err(|e| format!("{CMD}: {e}"))?;
        let mut names = vec![id.clone()];
        let mut line = format!(
            "{CMD}: the {} matched with {} continuity",
            if st.at_start { "start" } else { "end" },
            super::crv_match::word(o.make)
        );
        if average {
            line += "; both curves changed and meet halfway";
        }
        if m.added > 0 {
            line += &format!(
                "; {} knot{} added first, to keep the rest",
                m.added,
                if m.added == 1 { "" } else { "s" }
            );
        }
        if m.far_moved {
            line += "; the other end moved too";
        }
        let made = if join {
            let other = m.other.as_ref().unwrap_or(&t);
            let parts = [m.curve.clone(), other.clone()];
            let (shown, archive) = super::effects_curves::join_all(&parts, self.model_tolerance())?
                .ok_or(format!("{CMD}: the curves could not be joined"))?;
            line += "; joined into one curve";
            let a = self.history.authority.as_mut().ok_or("no document")?;
            a.pending_archive = Some(archive);
            self.history.modify_and_delete(
                &mut self.scene.doc,
                &names,
                std::slice::from_ref(&target),
                |_, g| {
                    g.clone_from(&shown);
                    Ok(())
                },
            )
        } else {
            let objects = &self.scene.doc.objects;
            let first = objects.iter().find(|o| o.id_string() == id).map(|o| o.id);
            if m.other.is_some() {
                names.push(target);
            }
            self.history
                .modify_each(&mut self.scene.doc, &names, |k, g| {
                    let now = match &m.other {
                        Some(other) if first != Some(*k) => other,
                        _ => &m.curve,
                    };
                    *g = Geometry::Curve(now.clone());
                    Ok(())
                })
        };
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archive = None;
        }
        made.map_err(|e| format!("{CMD}: {e}"))?;
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
    use crate::tess::P3;

    fn said(a: &App, s: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(s))
    }

    fn add(a: &mut App, g: Geometry) -> String {
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        n
    }

    /// The plane z = `z` over [0, `a`] x [0, `b`] as a one-face surface.
    fn plane(z: f64, a: f64, b: f64) -> Geometry {
        let cvs = [[0.0, 0.0], [0.0, b], [a, 0.0], [a, b]]
            .iter()
            .flat_map(|p| [p[0], p[1], z, 1.0])
            .collect();
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                    cvs,
                    rational: false,
                },
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn points(a: &App) -> Vec<P3> {
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect()
    }

    fn curve(a: &App, name: &str) -> NurbsCurve {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        match &o.geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    fn cvs(c: &NurbsCurve) -> Vec<P3> {
        c.cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect()
    }

    fn close(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() <= 1e-12)
    }

    fn select(a: &mut App, names: &[&String]) {
        a.scene.selected = names
            .iter()
            .map(|n| {
                a.scene
                    .doc
                    .objects
                    .iter()
                    .position(|o| &o.id_string() == *n)
                    .unwrap() as u32
            })
            .collect();
        a.sync();
    }

    /// A point 1 above the base point lands 1 along the exact normal over each grid point;
    /// all six copies are ONE Undo record; Mode=Isocurve says not implemented yet.
    #[test]
    fn array_srf_places_copies_on_the_grid_along_the_normal() {
        let mut a = app();
        let srf = add(&mut a, plane(2.0, 4.0, 6.0));
        let p = add(&mut a, Geometry::Point([1.0, 1.0, 1.0]));
        select(&mut a, &[&p]);
        typed(&mut a, "ArraySrf\nMode=Bogus\n1,1,0\n\n");
        assert!(said(&a, "ArraySrf: Mode is UV or Isocurve"));
        typed(&mut a, &format!("{srf}\n3\n2\n"));
        assert!(
            said(&a, "ArraySrf: 6 copies on a 3 x 2 grid"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let got = points(&a);
        assert_eq!(got.len(), 7);
        for (k, (x, y)) in [(0., 0.), (0., 6.), (2., 0.), (2., 6.), (4., 0.), (4., 6.)]
            .iter()
            .enumerate()
        {
            assert!(close(got[k + 1], [*x, *y, 3.0]), "{k}: {:?}", got[k + 1]);
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(points(&a).len(), 1, "one Undo removes every copy");
        // A typed up direction pointing down: the point, 1 above the base, is 1 against
        // it, so it lands 1 BELOW the surface.
        select(&mut a, &[&p]);
        typed(&mut a, &format!("ArraySrf\n1,1,0\n1,1,-1\n{srf}\n1\n1\n"));
        let got = points(&a);
        assert_eq!(got.len(), 2);
        assert!(close(got[1], [2.0, 3.0, 1.0]), "{:?}", got[1]);
    }

    /// Preview=Yes stops after the counts at a step that shows the copies (display only)
    /// and takes Mode / UNumber / VNumber; Enter makes them, ONE Undo record. A plane
    /// is evenly parametrized, so Mode=Isocurve lands on the same grid as UV.
    #[test]
    fn array_srf_preview_step_adjusts_the_counts() {
        let mut a = app();
        let srf = add(&mut a, plane(2.0, 4.0, 6.0));
        let p = add(&mut a, Geometry::Point([1.0, 1.0, 1.0]));
        select(&mut a, &[&p]);
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(
            &mut a,
            &format!("ArraySrf\nPreview=Yes\n1,1,0\n\n{srf}\n2\n2\n"),
        );
        assert_eq!(points(&a).len(), 1, "nothing made at the preview step");
        assert!(said(
            &a,
            "Press Enter to accept ( Mode=UV  UNumber=2  VNumber=2 )"
        ));
        let wires = a.array_srf_preview().expect("a preview");
        assert_eq!(wires.len(), 4, "one up line per copy");
        typed(&mut a, "UNumber=3\nMode=Isocurve\nVNumber=1\n");
        assert!(said(
            &a,
            "Press Enter to accept ( Mode=Isocurve  UNumber=3  VNumber=1 )"
        ));
        assert_eq!(a.array_srf_preview().unwrap().len(), 3);
        typed(&mut a, "\n");
        assert!(
            said(&a, "ArraySrf: 3 copies on a 3 x 1 grid"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        assert!(
            a.array_srf_preview().is_none(),
            "the preview ends with the command"
        );
        let got = points(&a);
        for (k, x) in [0.0, 2.0, 4.0].iter().enumerate() {
            assert!(close(got[k + 1], [*x, 3.0, 3.0]), "{k}: {:?}", got[k + 1]);
        }
    }

    /// Between z = 0 and z = 4: start (1,5,2) heading down at 45 degrees hits (3,5,0), then
    /// (7,5,4); Reflections=2 stops there. One polyline, one Undo record.
    #[test]
    fn bounce_makes_the_exact_reflected_path() {
        let mut a = app();
        let lo = add(&mut a, plane(0.0, 100.0, 10.0));
        let hi = add(&mut a, plane(4.0, 100.0, 10.0));
        select(&mut a, &[&lo, &hi]);
        typed(
            &mut a,
            "Bounce\nInfinitePlane\nReflections=0\nReflections=2\n1,5,2\n2,5,1\n",
        );
        assert!(said(&a, "Bounce: InfinitePlane is not implemented yet"));
        assert!(said(
            &a,
            "Bounce: Reflections must be a whole number of 1 or more"
        ));
        assert!(
            said(&a, "with 2 reflections"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        };
        let p = cvs(&c);
        assert_eq!(p.len(), 3);
        for (p, q) in p
            .iter()
            .zip([[1.0, 5.0, 2.0], [3.0, 5.0, 0.0], [7.0, 5.0, 4.0]])
        {
            assert!(close(*p, q), "{p:?}");
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 2);
        // A ray that misses adds nothing.
        select(&mut a, &[&lo]);
        typed(&mut a, "Bounce\n1,5,2\n1,5,3\n");
        assert!(said(
            &a,
            "Bounce: the ray hits no selected surface; nothing changed"
        ));
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// ContinueInterpCrv (#1899): an InterpCrv through (0,0) (1,1) (2,0) (2.5,-0.5) continued
    /// from that end through (3,1) and (4,0): still degree 3, the old control points
    /// unchanged, the curve passes exactly through all six points and the joint is
    /// tangent (the first new control point on the old end tangent); ONE Undo step on the
    /// same object. A rational arc is refused by name and left unchanged.
    #[test]
    fn continue_interp_crv_passes_through_the_picked_points() {
        use narwhal_pure_core::nearest::{search, Nurbs};
        let mut a = app();
        let old = super::super::curves3::interpolated(
            &[[0.0; 3], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0], [2.5, -0.5, 0.0]],
            false,
        )
        .unwrap();
        let l = add(&mut a, Geometry::Curve(old.clone()));
        let steps = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(
            &mut a,
            &format!("ContinueInterpCrv\n{l} 2.4,-0.5,0\n3,1,0\n4,0,0\n\n"),
        );
        assert!(
            said(&a, "ContinueInterpCrv: 2 points added"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve(&a, &l);
        assert_eq!((c.order, c.rational), (4, false));
        let (o, n) = (cvs(&old), cvs(&c));
        assert_eq!(&n[..o.len()], &o[..], "the old part is unchanged");
        let n3 = |p: P3, q: P3, r: P3| {
            let (u, v) = (
                [q[0] - p[0], q[1] - p[1], q[2] - p[2]],
                [r[0] - q[0], r[1] - q[1], r[2] - q[2]],
            );
            let x = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt()
        };
        let j = o.len() - 1;
        assert!(n3(n[j - 1], n[j], n[j + 1]) < 1e-9, "tangent joint: {n:?}");
        let e = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        for p in [
            [0.0; 3],
            [1.0, 1.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.5, -0.5, 0.0],
            [3.0, 1.0, 0.0],
            [4.0, 0.0, 0.0],
        ] {
            let d = search(&e, p, false).distance;
            assert!(d < 1e-9, "{p:?} is {d} off");
        }
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            steps + 1
        );
        let arc = add(
            &mut a,
            Geometry::Curve(
                crate::geom::arc3([1.0, 0.0, 0.0], [0.6, 0.8, 0.0], [0.0, 1.0, 0.0]).unwrap(),
            ),
        );
        let before = curve(&a, &arc);
        typed(
            &mut a,
            &format!("ContinueInterpCrv\n{arc} 0,1,0\n0,3,0\n\n"),
        );
        assert!(said(
            &a,
            "ContinueInterpCrv: continuing a degree 2 curve is not implemented yet"
        ));
        assert_eq!(curve(&a, &arc), before);
    }

    /// B40.9 ContinueInterpCrv: MEASURED help "works best with curves that were drawn with
    /// the InterpCrv command" (others allowed), Close "creating a periodic curve" and
    /// EndTangent "tangent to a direction shown by picking a start and end direction".
    /// A RATIONAL cubic keeps its old shape exactly and passes through the picks; a degree-1
    /// polyline gains straight segments; Close is periodic (closed, C2 seam) through the
    /// old curve's ends and knot points and the picks; EndTangent ends along the picked direction.
    #[test]
    fn continue_interp_crv_close_end_tangent_and_other_curves() {
        use narwhal_pure_core::nearest::{search, Nurbs};
        fn ev(c: &NurbsCurve) -> Nurbs<'_> {
            Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap()
        }
        let on = |c: &NurbsCurve, p: P3| search(&ev(c), p, false).distance < 1e-9;
        let pts = [[0.0; 3], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0], [2.5, -0.5, 0.0]];
        let interp = super::super::curves3::interpolated(&pts, false).unwrap();
        // Rational: weight 2 on an interior control point.
        let mut rat = interp.clone();
        for v in &mut rat.cvs[4..8] {
            *v *= 2.0;
        }
        // The same curve with every homogeneous point scaled by 3: the end weight is 3.
        for v in &mut rat.cvs {
            *v *= 3.0;
        }
        rat.rational = true;
        let mut a = app();
        let r = add(&mut a, Geometry::Curve(rat.clone()));
        typed(
            &mut a,
            &format!("ContinueInterpCrv\n{r} 2.4,-0.5,0\n3,1,0\n4,0,0\n\n"),
        );
        assert!(
            said(&a, "ContinueInterpCrv: 2 points added"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve(&a, &r);
        assert!(c.rational && c.order == 4);
        let (old, new) = (ev(&rat), ev(&c));
        let (d0, d1) = old.domain();
        for i in 0..=20 {
            let p = old.point(d0 + (d1 - d0) * i as f64 / 20.0);
            let q = new.point(d0 + (d1 - d0) * i as f64 / 20.0);
            assert!(
                (0..3).all(|j| (p[j] - q[j]).abs() < 1e-12),
                "old part moved"
            );
        }
        assert!(on(&c, [3.0, 1.0, 0.0]) && on(&c, [4.0, 0.0, 0.0]));
        let [_, t0] = old.point_and_tangent(d1);
        let [_, t1] = new.point_and_tangent(d1 + 1e-9);
        let x = t0[0] * t1[1] - t0[1] * t1[0];
        assert!(
            x.abs() < 1e-6 * (t0[0].hypot(t0[1]) * t1[0].hypot(t1[1])),
            "tangent joint"
        );
        // Degree 1.
        let l = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[[0.0; 3], [1.0, 0.0, 0.0]])),
        );
        typed(
            &mut a,
            &format!("ContinueInterpCrv\n{l} 0.9,0,0\n2,1,0\n3,1,0\n\n"),
        );
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![[0.0; 3], [1.0, 0.0, 0.0], [2.0, 1.0, 0.0], [3.0, 1.0, 0.0]]
        );
        assert_eq!(curve(&a, &l).order, 2);
        // Close: periodic through the old knot points and the pick.
        let k = add(&mut a, Geometry::Curve(interp.clone()));
        typed(
            &mut a,
            &format!("ContinueInterpCrv\n{k} 2.4,-0.5,0\n1,-2,0\nClose\n"),
        );
        assert!(
            said(
                &a,
                "ContinueInterpCrv: 1 point added; the curve is closed smoothly (periodic); \
                 the old part is re-fitted through its knot points, not kept exactly"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve(&a, &k);
        let e = ev(&c);
        let (a0, b0) = e.domain();
        let [p, u] = e.point_and_tangent(a0);
        let [q, w] = e.point_and_tangent(b0);
        assert!((0..3).all(|i| (p[i] - q[i]).abs() < 1e-9 && (u[i] - w[i]).abs() < 1e-7));
        for p in [pts[0], pts[3], [1.0, -2.0, 0.0]] {
            assert!(on(&c, p), "{p:?}");
        }
        // EndTangent: the end runs along +Y.
        let m = add(&mut a, Geometry::Curve(interp.clone()));
        typed(
            &mut a,
            &format!("ContinueInterpCrv\n{m} 2.4,-0.5,0\n4,0,0\nEndTangent\n0,0,0\n0,5,0\n"),
        );
        assert!(
            said(&a, "the end is tangent to the picked direction"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve(&a, &m);
        let e = ev(&c);
        let [p, t] = e.point_and_tangent(e.domain().1);
        assert!((p[0] - 4.0).abs() < 1e-9 && p[1].abs() < 1e-9);
        assert!(t[0].abs() < 1e-9 * t[1].abs() && t[1] > 0.0, "{t:?}");
    }

    #[test]
    fn continue_curve_appends_points_at_the_picked_end_in_one_undo() {
        let mut a = app();
        let l = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[[0.0; 3], [1.0, 0.0, 0.0]])),
        );
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 0.1,0,0\n0,1,0\n5,5,5\nUndo\n-1,1,0\n\n"),
        );
        assert!(
            said(&a, "ContinueCurve: 2 control points added"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![
                [-1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0]
            ]
        );
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(cvs(&curve(&a, &l)), vec![[0.0; 3], [1.0, 0.0, 0.0]]);
        // Sharp closes at the other end.
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 0.9,0,0\n1,1,0\nSharp\n"),
        );
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0; 3]]
        );
        assert!(super::super::step_geom::is_closed(&curve(&a, &l)));
    }

    /// Help ContinueCurve Close / PersistentClose / AutoClose: Close makes the continued
    /// control polygon one periodic curve (closed, smooth: no kink at the seam);
    /// PersistentClose closes on Enter once two points are placed; AutoClose closes on a
    /// pick at the far end without keeping that pick; each is ONE Undo record.
    #[test]
    fn continue_curve_close_options_make_a_periodic_curve() {
        let periodic = |c: &NurbsCurve| {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .unwrap();
            let (a, b) = n.domain();
            let [p, u] = n.point_and_tangent(a);
            let [q, w] = n.point_and_tangent(b);
            let d = (0..3).map(|i| (p[i] - q[i]).abs()).fold(0.0, f64::max);
            let t = (0..3).map(|i| (u[i] - w[i]).abs()).fold(0.0, f64::max);
            d < 1e-12 && t < 1e-9
        };
        let start = || {
            Geometry::Curve(crate::app::curve_cmds::control_point_curve(
                &[[0.0; 3], [1.0, 0.0, 0.0], [2.0, 1.0, 0.0]],
                2,
            ))
        };
        let mut a = app();
        let l = add(&mut a, start());
        typed(&mut a, &format!("ContinueCurve\n{l} 2,1,0\n1,2,0\nClose\n"));
        assert!(
            said(
                &a,
                "ContinueCurve: 1 control point added; the curve is closed smoothly (periodic)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve(&a, &l);
        assert_eq!(c.order, 3);
        assert_eq!(cvs(&c).len(), 6, "4 control points + 2 wrapped");
        assert!(periodic(&c));
        assert!(a.history.undo(&mut a.scene.doc));
        assert!(!super::super::step_geom::is_closed(&curve(&a, &l)));
        // PersistentClose: Enter after two points closes.
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 2,1,0\nPersistentClose=Yes\n1,2,0\n\n"),
        );
        assert!(!periodic(&curve(&a, &l)), "one point is not enough");
        assert!(a.history.undo(&mut a.scene.doc));
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 2,1,0\n1,2,0\n0,2,0\n\n"),
        );
        assert!(periodic(&curve(&a, &l)));
        assert_eq!(cvs(&curve(&a, &l)).len(), 7);
        assert!(a.history.undo(&mut a.scene.doc));
        // AutoClose: a pick on the start point closes; that pick is not added.
        typed(
            &mut a,
            &format!("ContinueCurve\n{l} 2,1,0\nPersistentClose=No\nAutoClose=Yes\n1,2,0\n0,0,0\n"),
        );
        assert!(a.shapec.is_none(), "the AutoClose pick ends the command");
        let c = curve(&a, &l);
        assert!(periodic(&c));
        assert_eq!(cvs(&c).len(), 6);
        // A rational curve is refused by name.
        let mut a = app();
        let mut arc = crate::app::curve_cmds::control_point_curve(
            &[[0.0; 3], [1.0, 0.0, 0.0], [2.0, 1.0, 0.0]],
            2,
        );
        arc.rational = true;
        arc.cvs[7] = 0.5;
        arc.cvs[4] *= 0.5;
        let r = add(&mut a, Geometry::Curve(arc));
        typed(&mut a, &format!("ContinueCurve\n{r} 2,1,0\n1,2,0\nClose\n"));
        assert!(
            said(
                &a,
                "ContinueCurve: closing a rational curve smoothly is not implemented yet"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    /// Match on the picked END (the typed point is nearer it), Curvature continuity: the end
    /// lands exactly on the target's start; the start never moves; one Undo restores it;
    /// options with no implementation say so and change nothing.
    #[test]
    fn match_moves_the_picked_end_onto_the_target_in_one_undo() {
        let mut a = app();
        let src = [
            [0.0, 0.0, 0.0],
            [3.0, 1.0, 0.0],
            [6.0, -1.0, 0.0],
            [9.0, 2.0, 0.0],
            [11.0, 1.0, 0.0],
        ];
        let c = add(
            &mut a,
            Geometry::Curve(crate::app::curve_cmds::control_point_curve(&src, 3)),
        );
        let t = add(
            &mut a,
            Geometry::Curve(crate::app::curve_cmds::control_point_curve(
                &[
                    [12.0, 0.0, 0.0],
                    [14.0, 2.0, 0.0],
                    [15.0, 5.0, 0.0],
                    [15.0, 8.0, 0.0],
                ],
                3,
            )),
        );
        let before = curve(&a, &c);
        typed(
            &mut a,
            &format!("Match\n{c} 10,1,0\nMerge\nContinuity=Wobbly\nContinuity=Curvature\n{t}\n"),
        );
        assert!(said(&a, "Match: Merge is not implemented yet"));
        assert!(said(
            &a,
            "Match: Continuity is Position, Tangency or Curvature"
        ));
        assert!(
            said(&a, "Match: the end matched with Curvature continuity"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let p = cvs(&curve(&a, &c));
        assert!(close(p[4], [12.0, 0.0, 0.0]), "{p:?}");
        assert!(
            close(p[0], src[0]) && close(p[1], src[1]),
            "the start stays: {p:?}"
        );
        // G1: the second-last control point is on the target's tangent line, behind it.
        assert!(
            p[3][0] < 12.0 && (p[3][0] - 12.0 - p[3][1]).abs() < 1e-12,
            "{p:?}"
        );
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(curve(&a, &c), before);
        // A closed curve is refused by name.
        let o = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0; 3],
            ])),
        );
        typed(&mut a, &format!("Match\n{o}\n"));
        assert!(said(&a, "is closed; select an open curve"));
    }

    fn cubic(points: &[P3]) -> Geometry {
        Geometry::Curve(crate::app::curve_cmds::control_point_curve(points, 3))
    }

    /// A curve with just four control points, and one that starts near its end.
    fn two_curves(a: &mut App) -> (String, String) {
        // The one to match comes first in the document, so their order is not the picks'.
        let t = add(
            a,
            cubic(&[
                [12.0, 0.0, 0.0],
                [14.0, 2.0, 1.0],
                [15.0, 5.0, 0.0],
                [15.0, 8.0, 0.0],
            ]),
        );
        let c = add(
            a,
            cubic(&[
                [0.0, 0.0, 0.0],
                [3.0, 4.0, 0.0],
                [7.0, 4.0, 0.0],
                [10.0, 1.0, 0.0],
            ]),
        );
        (c, t)
    }

    /// `[point, unit direction, curvature vector]` along the curve at its start or end.
    fn frame(c: &NurbsCurve, start: bool) -> [P3; 3] {
        use narwhal_pure_core::match_curve as mc;
        let e = mc::end(
            &mc::Curve {
                order: c.order,
                knots: c.knots.clone(),
                cvs: c.cvs.clone(),
                rational: c.rational,
            },
            start,
        )
        .unwrap();
        let sign = if start { 1.0 } else { -1.0 };
        [e.point, e.into.map(|v| v * sign), e.curvature]
    }

    fn same(a: [P3; 3], b: [P3; 3]) -> bool {
        (0..3).all(|k| (0..3).all(|i| (a[k][i] - b[k][i]).abs() <= 1e-9))
    }

    fn undo_steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// PreserveOtherEnd keeps the far end's direction and curvature too, with knots added
    /// where the curve has too few control points; the prompt shows every option's value,
    /// and they stay for the next run.
    #[test]
    fn match_preserves_the_other_end_with_added_knots() {
        let mut a = app();
        let (c, t) = two_curves(&mut a);
        let (was, n) = (curve(&a, &c), undo_steps(&a));
        typed(
            &mut a,
            &format!("Match\n{c} 9,1,0\nContinuity=Curvature\nPreserveOtherEnd=Curvature\n"),
        );
        assert!(a.prompt().starts_with(
            "Select the curve to match ( Continuity=Curvature  PreserveOtherEnd=Curvature  \
             AverageCurves=No  Join=No  Merge )"
        ));
        typed(&mut a, &format!("{t}\n"));
        assert!(
            said(
                &a,
                "Match: the end matched with Curvature continuity; 2 knots added first, to keep \
                 the rest"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let now = curve(&a, &c);
        assert!(same(frame(&now, true), frame(&was, true)));
        assert!(same(frame(&now, false), frame(&curve(&a, &t), true)));
        assert_eq!(undo_steps(&a), n + 1);
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(curve(&a, &c), was);
        // With None nothing is added; a quadratic's far end then goes along.
        let q = add(
            &mut a,
            Geometry::Curve(crate::app::curve_cmds::control_point_curve(
                &[[0.0, 20.0, 0.0], [4.0, 24.0, 0.0], [9.0, 20.0, 0.0]],
                2,
            )),
        );
        typed(
            &mut a,
            &format!("Match\n{q} 9,20,0\nPreserveOtherEnd=None\n{t}\n"),
        );
        assert!(said(&a, "Curvature continuity; the other end moved too"));
        assert_eq!(cvs(&curve(&a, &q)).len(), 3);
    }

    /// A rational curve keeps its weights: an arc of three quarters changes in the quarter
    /// at the picked end only and stays the exact arc in the other two.
    #[test]
    fn match_takes_rational_curves() {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n5,0,0\n270\n");
        let arc = a.scene.doc.objects[0].id_string();
        let (_, t) = two_curves(&mut a);
        let was = curve(&a, &arc);
        assert!(was.rational && was.cvs.len() > 12);
        let picked = frame(&was, false)[0];
        typed(
            &mut a,
            &format!(
                "Match\n{arc} {},{},0\nContinuity=Curvature\n{t}\n",
                picked[0], picked[1]
            ),
        );
        let now = curve(&a, &arc);
        assert!(now.rational);
        assert!(
            same(frame(&now, false), frame(&curve(&a, &t), true)),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let view =
            narwhal_pure_core::nearest::Nurbs::new(now.order, &now.knots, &now.cvs, now.rational)
                .unwrap();
        let (lo, hi) = view.domain();
        for i in 0..=10 {
            let p = view.point(lo + (hi - lo) * 0.6 * i as f64 / 10.0);
            assert!((p[0].hypot(p[1]) - 5.0).abs() < 1e-9, "{i} {p:?}");
        }
    }

    /// AverageCurves: both curves change, meet halfway with equal curvature and keep their
    /// far ends, as one Undo step.
    #[test]
    fn match_average_changes_both_curves_in_one_undo() {
        let mut a = app();
        let (c, t) = two_curves(&mut a);
        let (wc, wt, n) = (curve(&a, &c), curve(&a, &t), undo_steps(&a));
        typed(
            &mut a,
            &format!("Match\n{c} 9,1,0\nContinuity=Curvature\nAverageCurves\n{t}\n"),
        );
        assert!(
            said(&a, "both curves changed and meet halfway"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let (nc, nt) = (curve(&a, &c), curve(&a, &t));
        let joint = frame(&nc, false);
        assert!(close(joint[0], [11.0, 0.5, 0.0]), "{joint:?}");
        assert!(same(joint, frame(&nt, true)));
        assert!(close(frame(&nc, true)[0], frame(&wc, true)[0]));
        assert!(close(frame(&nt, false)[0], frame(&wt, false)[0]));
        assert_eq!(undo_steps(&a), n + 1);
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!((curve(&a, &c), curve(&a, &t)), (wc, wt));
        // Knots and a far end that goes along are said for the other curve as well.
        typed(
            &mut a,
            &format!("Match\n{c} 9,1,0\nPreserveOtherEnd=Curvature\n{t}\n"),
        );
        assert!(
            said(&a, "; 4 knots added first, to keep the rest"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.history.undo(&mut a.scene.doc));
        let q = add(
            &mut a,
            Geometry::Curve(crate::app::curve_cmds::control_point_curve(
                &[[11.0, 1.0, 0.0], [14.0, 2.0, 0.0], [15.0, 6.0, 0.0]],
                2,
            )),
        );
        typed(
            &mut a,
            &format!("Match\n{c} 9,1,0\nPreserveOtherEnd=None\n{q}\n"),
        );
        assert!(said(&a, "; the other end moved too"));
    }

    /// Join: one curve is left, in the first one's place with its name, that runs through
    /// both; one Undo brings both back. It works with AverageCurves too.
    #[test]
    fn match_join_leaves_one_curve_in_the_first_ones_place() {
        for average in ["No", "Yes"] {
            let mut a = app();
            let (c, t) = two_curves(&mut a);
            let at = |a: &App, n: &str| {
                let o = a.scene.doc.objects.iter().find(|o| o.id_string() == n);
                narwhal_host_document::Id(o.unwrap().id)
            };
            let id = at(&a, &c);
            select(&mut a, &[&c]);
            typed(&mut a, "SetObjectName\nHull\n");
            a.scene.selected.clear();
            let n = undo_steps(&a);
            typed(
                &mut a,
                &format!("Match\n{c} 9,1,0\nJoin=Yes\nAverageCurves={average}\n{t}\n"),
            );
            assert!(
                said(&a, "joined into one curve"),
                "{:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(a.scene.doc.objects.len(), 1);
            let o = a
                .history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(id)
                .unwrap();
            assert_eq!(o.attributes.name, "Hull");
            assert_eq!(o.geometry.class, "ON_PolyCurve");
            let j = curve(&a, &c);
            let mut ends = [frame(&j, true)[0], frame(&j, false)[0]];
            ends.sort_by(|p, q| p[0].total_cmp(&q[0]));
            assert!(close(ends[0], [0.0; 3]) && close(ends[1], [15.0, 8.0, 0.0]));
            let meets = if average == "Yes" {
                [11.0, 0.5, 0.0]
            } else {
                [12.0, 0.0, 0.0]
            };
            assert!(cvs(&j).iter().any(|p| close(*p, meets)));
            assert_eq!(undo_steps(&a), n + 1);
            assert!(a.history.undo(&mut a.scene.doc));
            a.scene.rebuild();
            assert_eq!(a.scene.doc.objects.len(), 2);
            assert_eq!(at(&a, &c), id);
        }
    }

    /// What Match cannot do is said by name, and nothing changes.
    #[test]
    fn match_refuses_by_name() {
        let mut a = app();
        let (c, t) = two_curves(&mut a);
        let round = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[
                [20.0, 0.0, 0.0],
                [21.0, 0.0, 0.0],
                [20.0, 1.0, 0.0],
                [20.0, 0.0, 0.0],
            ])),
        );
        let line = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[[0.0, 9.0, 0.0], [5.0, 9.0, 0.0]])),
        );
        let n = undo_steps(&a);
        typed(
            &mut a,
            &format!(
                "Match\n{c} 9,1,0\nSurfaceEdge\nAverageCurves=Maybe\nJoin=Maybe\n\
                 PreserveOtherEnd\nPreserveOtherEnd=Some\nJoin=Yes\n{round}\n"
            ),
        );
        typed(
            &mut a,
            &format!("Match\n{c} 9,1,0\nJoin=No\nAverageCurves=Yes\n{round}\n"),
        );
        typed(
            &mut a,
            &format!("Match\n{line} 5,9,0\nAverageCurves=No\n{t}\n"),
        );
        typed(
            &mut a,
            &format!("Match\n{line} 5,9,0\nContinuity=Curvature\n{t}\n"),
        );
        for line in [
            "Match: SurfaceEdge is not implemented yet",
            "Match: AverageCurves is Yes or No",
            "Match: Join is Yes or No",
            "Match: type PreserveOtherEnd=None, Position, Tangency or Curvature",
            "is closed; Join needs an open curve; nothing changed",
            "is closed; AverageCurves needs an open curve; nothing changed",
            "cannot get Tangency continuity and keep Position at its other end; raise its \
             degree with ChangeDegree",
            "Curvature continuity needs a curve of degree 2 or more; ChangeDegree raises it",
        ] {
            assert!(said(&a, line), "{line}: {:?}", a.hud.cmd.transcript());
        }
        assert_eq!(undo_steps(&a), n);
        // A locked curve can be matched to, but not changed.
        select(&mut a, &[&t]);
        typed(&mut a, "Lock\n");
        let n = undo_steps(&a);
        for option in ["AverageCurves=Yes", "AverageCurves=No\nJoin=Yes"] {
            typed(
                &mut a,
                &format!("Match\n{c} 9,1,0\nContinuity=Tangency\n{option}\n{t}\n"),
            );
        }
        for what in ["AverageCurves", "Join"] {
            assert!(
                said(&a, &format!("is locked and {what} would change it")),
                "{:?}",
                a.hud.cmd.transcript()
            );
        }
        assert_eq!(undo_steps(&a), n);
        typed(&mut a, &format!("Match\n{c} 9,1,0\nJoin=No\n{t}\n"));
        assert_eq!(undo_steps(&a), n + 1);
    }

    #[test]
    fn match_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "match" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(
            crate::help_lines::help_line("Match").is_some_and(|l| l.contains("PreserveOtherEnd"))
        );
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("match");
        assert!(a.prompt().starts_with("Select an open curve to change"));
    }

    /// Crv2View: a circle r = 5 in the XY plane and a polyline in the XZ plane whose first
    /// segment is z = x / 2 give the exact section of a cylinder and a plane -- every
    /// point on x^2 + y^2 = 25 and z = x / 2. Inputs stay; one Undo removes the result.
    #[cfg(feature = "exact")]
    #[test]
    fn crv2view_is_the_exact_section_of_the_two_extrusions() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let circle = a.scene.doc.objects[0].id_string();
        let pl = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[
                [-10.0, 0.0, -5.0],
                [10.0, 0.0, 5.0],
                [10.0, 0.0, 8.0],
            ])),
        );
        typed(
            &mut a,
            &format!("Crv2View\nDirection\n{circle}\n{circle}\n"),
        );
        assert!(said(&a, "Crv2View: Direction is not implemented yet"));
        assert!(said(&a, "Crv2View: select two different curves"));
        typed(&mut a, &format!("Crv2View\n{circle}\n{pl}\n"));
        assert!(
            said(&a, "Crv2View: created"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 3);
        let made = match &a.scene.doc.objects[2].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        };
        let n = narwhal_pure_core::nearest::Nurbs::new(
            made.order,
            &made.knots,
            &made.cvs,
            made.rational,
        )
        .unwrap();
        let (t0, t1) = n.domain();
        for k in 0..=40 {
            let p = n.point(t0 + (t1 - t0) * f64::from(k) / 40.0);
            assert!((p[0] * p[0] + p[1] * p[1] - 25.0).abs() < 1e-6, "{p:?}");
            assert!((p[2] - 0.5 * p[0]).abs() < 1e-6, "{p:?}");
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 2);
        // Two curves in parallel planes: refused, nothing changes.
        let up = add(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[
                [0.0, 0.0, 3.0],
                [1.0, 0.0, 3.0],
                [1.0, 1.0, 3.0],
            ])),
        );
        typed(&mut a, &format!("Crv2View\n{circle}\n{up}\n"));
        assert!(said(
            &a,
            "Crv2View: the two curves lie in parallel planes; nothing changed"
        ));
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// OrientCrvToEdge onto the edge y = 0 of the plane z = 0: the picked end lands on each
    /// point, the curve leaves the edge across the surface (+y) and its plane becomes
    /// perpendicular to the edge (x = const). Both copies are ONE Undo record; FlipSurface
    /// puts it on the other side; a curve already on the edge keeps its placement.
    #[test]
    fn orient_crv_to_edge_places_exact_copies_on_the_edge() {
        let mut a = app();
        let srf = add(&mut a, plane(0.0, 4.0, 6.0));
        let src = [[10.0, 10.0, 5.0], [10.0, 13.0, 5.0], [12.0, 13.0, 5.0]];
        let c = add(&mut a, Geometry::Curve(crate::geom::polyline(&src)));
        typed(
            &mut a,
            &format!(
                "OrientCrvToEdge\nReverseCurve\n{c} 10,10.5,5\n{srf} 2,0.1,0\n1,0,0\n3,0,0\n\n"
            ),
        );
        assert!(said(
            &a,
            "OrientCrvToEdge: ReverseCurve is not implemented yet"
        ));
        assert!(
            said(&a, "OrientCrvToEdge: created"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 4);
        let copy = |a: &App, k: usize| match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => cvs(c),
            g => panic!("{g:?}"),
        };
        let first = copy(&a, 2);
        for (k, x) in [(2, 1.0), (3, 3.0)] {
            let p = copy(&a, k);
            assert!(
                close(p[0], [x, 0.0, 0.0]) && close(p[1], [x, 3.0, 0.0]),
                "{p:?}"
            );
            assert!(
                (p[2][0] - x).abs() < 1e-12 && (p[2][1] - 3.0).abs() < 1e-12,
                "{p:?}"
            );
            assert!((p[2][2].abs() - 2.0).abs() < 1e-12, "{p:?}");
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo removes both copies");
        // FlipSurface: the other side of the surface.
        typed(
            &mut a,
            &format!("OrientCrvToEdge\n{c} 10,10.5,5\n{srf} 2,0.1,0\nFlipSurface\n1,0,0\n\n"),
        );
        let flipped = copy(&a, 2);
        assert!(close(flipped[1], [1.0, 3.0, 0.0]), "{flipped:?}");
        assert!(
            (flipped[2][2] + first[2][2]).abs() < 1e-12,
            "{flipped:?} {first:?}"
        );
        typed(&mut a, "OrientCrvToEdge\nFlipSurface\n\n");
        // A curve already on the edge keeps its placement: the copy is a pure translation.
        let on = a.scene.doc.objects[2].id_string();
        typed(
            &mut a,
            &format!("OrientCrvToEdge\n{on} 1,0.1,0\n{srf} 2,0.1,0\n3,0,0\n\n"),
        );
        let moved = copy(&a, 3);
        for (p, q) in moved.iter().zip(&flipped) {
            assert!(close(*p, [q[0] + 2.0, q[1], q[2]]), "{moved:?} {flipped:?}");
        }
        // Copy=No moves the original itself and ends at the first point.
        typed(
            &mut a,
            &format!("OrientCrvToEdge\nCopy=No\n{c} 10,10.5,5\n{srf} 2,0.1,0\n2,0,0\n"),
        );
        assert!(said(
            &a,
            "OrientCrvToEdge: the curve was moved onto the edge"
        ));
        assert!(close(cvs(&curve(&a, &c))[0], [2.0, 0.0, 0.0]));
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    #[test]
    fn move_crv_moves_a_segment_or_its_end_and_copies() {
        let mut a = app();
        let pts = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
        ];
        let l = add(&mut a, Geometry::Curve(crate::geom::polyline(&pts)));
        typed(&mut a, &format!("MoveCrv\n{l}\n1.4,0.1,0\n1.4,2.1,0\n"));
        assert_eq!(
            cvs(&curve(&a, &l)),
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 2.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 0.0, 0.0]
            ]
        );
        assert!(a.history.undo(&mut a.scene.doc));
        typed(
            &mut a,
            &format!("MoveCrv\nEnd=Yes\nCopy=Yes\n{l}\n1.8,0,0\n1.8,2,0\n"),
        );
        assert_eq!(cvs(&curve(&a, &l)), pts.to_vec(), "Copy keeps the original");
        assert_eq!(a.scene.doc.objects.len(), 2);
        let made = a.scene.doc.objects[1].id_string();
        let p = cvs(&curve(&a, &made));
        assert_eq!(
            p,
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 0.0, 0.0]
            ]
        );
    }
}
