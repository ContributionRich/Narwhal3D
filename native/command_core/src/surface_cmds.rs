//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Surface commands for the native host: `PlanarSrf`, `EdgeSrf`, `Cap`, `ExtrudeSrf`,
//! `ExtrudeCrvToPoint`, `ExtrudeCrvTapered`, `Sweep1` and `OffsetSrf`. MEASURED (steps,
//! prompts, options and defaults) from the Python twins: `commands.py` `PlanarSrfCmd`,
//! `EdgeSrfCmd`, `ExtrudeSrfCmd`, `ExtrudeCrvToPointCmd`, `ExtrudeCrvTaperedCmd`,
//! `OffsetSrfCmd` and `solid_commands.py` `CapCmd`, `Sweep1Cmd`.
//!
//! The session only collects the inputs; the host builds each result as an exact OCCT
//! recipe (`planar_face`, `edge_surface`, `cap`, `prism`, `extrude_to_point`, `extrusion`
//! with `draft`, `sweep1`, `offset`) and publishes it in one Undo record. Unported option
//! modes (ToBoundary, SetBasePoint, ThroughPoint, FlipAll; ExtrudeSrf runs its distance,
//! Direction and SetBasePoint through `extrude.rs`) answer
//! "not implemented yet" through the protocol and never act silently.

use crate::engine::{CommandId, EffectKind, Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use std::sync::{Arc, OnceLock};

pub const SURFACE_EDIT_THICKNESS: u32 = 32;
pub const SURFACE_SOLID: u32 = 1;
pub const SURFACE_BOTH_SIDES: u32 = 2;
pub const SURFACE_DELETE_INPUT: u32 = 4;
pub const SURFACE_FLIP_ANGLE: u32 = 8;
/// OffsetSrf ThroughPoint: `point` is the point to offset through (the host signs it).
pub const SURFACE_THROUGH_POINT: u32 = 16;
/// Sweep2 MaintainHeight=Yes: scale the section in width only.
pub const SURFACE_MAINTAIN_HEIGHT: u32 = 32;
/// Sweep2 RefitRails=Yes: refit both rails to a cubic NURBS within the document's
/// absolute tolerance before sweeping (the toggle reads that tolerance -- the
/// command-layer convention documented in pure_core `sweep_options`).
pub const SURFACE_REFIT_RAILS: u32 = 64;
/// MoveFace ToBoundary: the move target is the boundary object (`boundary`), not two points.
/// ExtrudeSrf ToBoundary: the extrusion ends at `boundary`, not at a distance.
pub const SURFACE_TO_BOUNDARY: u32 = 128;
/// MoveFace ToBoundary + DeleteBoundary=Yes: the host deletes the boundary object after
/// the move (a second history record; see effects_move_parts).
pub const SURFACE_DELETE_BOUNDARY: u32 = 256;
/// OrientOnSrf Flip=Yes: the placed objects' up direction is the reversed surface normal.
pub const SURFACE_FLIP: u32 = 512;
/// OrientOnSrf Copy=Yes: the placed objects are copies; the originals stay.
pub const SURFACE_COPY: u32 = 1024;
/// ClosestPt CreateLine=Yes (OURS default No): a line from the picked point to the result.
pub const SURFACE_CREATE_LINE: u32 = 2048;
/// WireCut: no depth was given, the cut passes through the whole solid.
pub const SURFACE_CUT_THROUGH: u32 = 4096;
/// ExtrudeSrf Direction: `point` is the picked unit extrusion axis (signed by `distance`).
pub const SURFACE_DIRECTION: u32 = 16384;
/// Sweep1 ClosedSweep: the surface goes on from the last section to the first.
pub const SURFACE_CLOSED_SWEEP: u32 = 32768;
/// WireCut KeepAll=Yes: every piece stays; without it `picks[0]` is on the part to cut away.
pub const SURFACE_KEEP_ALL: u32 = 8192;
/// ExtrudeSrfAlongCrv: the path was picked nearer its end, so it runs from there
/// (reference help: "Select the path curve near the start").
pub const SURFACE_PATH_REVERSED: u32 = 32768;

/// MEASURED `OffsetSrfCmd.FLIP_PROMPT`.
pub const FLIP_PROMPT: &str = "Select object to flip direction. Press Enter when done:";
pub const THROUGH_PROMPT: &str = "Point to offset through:";
/// MEASURED MoveFaceCmd.
pub const MOVEFACE_BOUNDARY_PROMPT: &str = "Select boundary object or face:";
/// MEASURED `ShellCmd.steps[1]`.
pub const SHELL_FACES_PROMPT: &str = "Select faces to remove from closed polysurface. Leave at least one face unselected. Press Enter when done:";
/// The host's face pick at the Shell face prompt: this prefix, the solid's name, a space and
/// the 1-based face id
/// (a viewport click on a face, never the CPlane point behind it; MEASURED `ShellCmd.pick_face`).
pub const FACE_PICK: &str = "\u{1}face ";
/// The host's edge pick at the MoveEdge edge prompts: this prefix, the solid's name, a space
/// and the 1-based edge id (MEASURED `MoveEdgeCmd.pick_edge`).
pub const EDGE_PICK: &str = "\u{1}edge ";
/// OrientOnSrf's first target prompt; later targets add "Press Enter when done".
pub const ORIENT_TARGET_PROMPT: &str = "Point on surface to orient to:";
/// OrientOnSrf: the rows per target in `SurfaceRequest::picks` after the two reference
/// points -- the target pick, the `[x, y, z]` scale, then `[angle_degrees, 0, 0]`.
pub const ORIENT_ROWS: usize = 3;
/// WireCut KeepAll=No: a viewport click here is a point on the solid's surface.
pub const CUT_AWAY_PROMPT: &str = "Select part to cut away";

/// Every surface command this module runs, in the brief's order.
pub const COMMANDS: [CommandId; 27] = [
    CommandId::PlanarSrf,
    CommandId::EdgeSrf,
    CommandId::Cap,
    CommandId::ExtrudeSrf,
    CommandId::ExtrudeCrvToPoint,
    CommandId::ExtrudeCrvTapered,
    CommandId::Sweep1,
    CommandId::OffsetSrf,
    CommandId::Shell,
    CommandId::SrfPt,
    CommandId::DupEdge,
    CommandId::DupBorder,
    CommandId::MoveFace,
    CommandId::MoveEdge,
    CommandId::Sweep2,
    CommandId::BooleanSplit,
    CommandId::CreateSolid,
    CommandId::OrientOnSrf,
    CommandId::Pull,
    CommandId::ClosestPt,
    CommandId::OffsetNormal,
    CommandId::ExtrudeSrfToPoint,
    CommandId::ExtrudeSrfAlongCrv,
    CommandId::Slab,
    CommandId::BlendSrf,
    CommandId::MatchSrf,
    CommandId::WireCut,
];

pub fn is_surface(c: CommandId) -> bool {
    COMMANDS.contains(&c)
}

/// One exact build request: what to build from and how.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceRequest {
    pub command: CommandId,
    /// Curves / surfaces / the rail, in selection order.
    pub names: Vec<String>,
    /// Sweep1's cross-section curves.
    pub sections: Vec<String>,
    /// ExtrudeCrvToPoint's apex.
    pub point: Option<[f64; 3]>,
    /// Extrusion distance (signed) or offset distance.
    pub distance: f64,
    /// ExtrudeCrvTapered's draft angle in degrees; Slab's offset width (its `Distance`).
    pub draft_deg: f64,
    /// ExtrudeCrvTapered's Corners (Sharp, Round, Smooth).
    pub corners: String,
    pub flags: u32,
    /// Shell: faces picked in the viewport (1-based topology ids) and picked points (each
    /// removes the face nearest it).
    pub faces: Vec<u32>,
    pub picks: Vec<[f64; 3]>,
    /// MoveFace ToBoundary (OURS): the boundary object the face is moved onto. ExtrudeSrf
    /// ToBoundary: the object that ends the extrusion. Set only with `SURFACE_TO_BOUNDARY`.
    pub boundary: Option<String>,
    /// The active CPlane normal: the default direction's side (`extrude_plan::default_direction`).
    pub cplane_z: [f64; 3],
}

impl SurfaceRequest {
    pub fn flag(&self, bit: u32) -> bool {
        self.flags & bit != 0
    }

    pub fn kind(&self) -> EffectKind {
        effect_kind(self.command)
    }

    /// `[distance, draft_deg, flags]`, then the apex when there is one.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut out = vec![[self.distance, self.draft_deg, f64::from(self.flags)]];
        out.push(self.cplane_z);
        out.extend(self.point);
        if matches!(
            self.command,
            CommandId::SrfPt
                | CommandId::MoveFace
                | CommandId::MoveEdge
                | CommandId::OrientOnSrf
                | CommandId::WireCut
        ) {
            out.extend(&self.picks);
        }
        out
    }

    pub fn all_names(&self) -> Vec<String> {
        self.names.iter().chain(&self.sections).cloned().collect()
    }
}

pub fn effect_kind(c: CommandId) -> EffectKind {
    match c {
        CommandId::PlanarSrf => EffectKind::CreatePlanarSrf,
        CommandId::EdgeSrf => EffectKind::CreateEdgeSrf,
        CommandId::Cap => EffectKind::CapObjects,
        CommandId::ExtrudeSrf => EffectKind::ExtrudeSrf,
        CommandId::ExtrudeCrvToPoint => EffectKind::ExtrudeCrvToPoint,
        CommandId::ExtrudeCrvTapered => EffectKind::ExtrudeCrvTapered,
        CommandId::Sweep1 => EffectKind::CreateSweep1,
        CommandId::Shell => EffectKind::ShellSolid,
        CommandId::SrfPt => EffectKind::CreateSrfPt,
        CommandId::DupEdge => EffectKind::DuplicateEdges,
        CommandId::DupBorder => EffectKind::DuplicateBorder,
        CommandId::MoveFace => EffectKind::MoveFace,
        CommandId::MoveEdge => EffectKind::MoveEdge,
        CommandId::Sweep2 => EffectKind::CreateSweep2,
        CommandId::BooleanSplit => EffectKind::BooleanSplit,
        CommandId::CreateSolid => EffectKind::CreateSolid,
        CommandId::OrientOnSrf => EffectKind::OrientOnSrf,
        CommandId::Pull => EffectKind::Pull,
        CommandId::ClosestPt => EffectKind::ClosestPt,
        CommandId::OffsetNormal => EffectKind::OffsetNormal,
        CommandId::ExtrudeSrfToPoint => EffectKind::ExtrudeSrfToPoint,
        CommandId::ExtrudeSrfAlongCrv => EffectKind::ExtrudeSrfAlongCrv,
        CommandId::Slab => EffectKind::CreateSlab,
        CommandId::BlendSrf => EffectKind::BlendSrf,
        CommandId::MatchSrf => EffectKind::MatchSrf,
        CommandId::WireCut => EffectKind::WireCut,
        _ => EffectKind::OffsetSrf,
    }
}

fn option(name: &str, kind: OptionKind, default: Option<Value>) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind,
        default,
    }
}

fn toggle(name: &str, on: bool) -> OptionSpec {
    option(name, OptionKind::Toggle, Some(Value::Bool(on)))
}

fn output_layer() -> OptionSpec {
    option(
        "OutputLayer",
        OptionKind::Enum(vec!["Current".into(), "Input".into()]),
        Some(Value::Text("Current".into())),
    )
}

/// An enum option whose default is its first choice.
fn choice(name: &str, choices: &[&str]) -> OptionSpec {
    option(
        name,
        OptionKind::Enum(choices.iter().map(|c| (*c).into()).collect()),
        Some(Value::Text(choices[0].into())),
    )
}

fn number_opt(name: &str, v: f64) -> OptionSpec {
    option(name, OptionKind::NumberValue, Some(Value::Number(v)))
}

fn mode(name: &str) -> OptionSpec {
    option(name, OptionKind::Mode, None)
}

fn build(name: &str, steps: &[(&str, StepKind)], options: Vec<OptionSpec>) -> Arc<Descriptor> {
    Arc::new(Descriptor {
        name: name.into(),
        steps: steps.iter().map(|(p, k)| ((*p).into(), *k)).collect(),
        variable_points: false,
        options,
        preselect_names: 1,
        cancel_on_empty_set: true,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    })
}

/// Sweep1 / Sweep2: the steps that Point and ChainEdges open.
const SWEEP_POINT_PROMPT: &str = "End point of the sweep:";
pub(crate) const SWEEP_CHAIN_PROMPT: &str = "Select edges for the rail. Press Enter when done:";
/// Most cross-sections of one Sweep1 ClosedSweep (`narwhal_pure_core::closed_sweep`).
pub const CLOSED_SWEEP_SECTIONS: usize = 32;
/// Between the edges of one chained rail; each edge is named as the host picked it.
pub const EDGE_CHAIN_SEPARATOR: char = '|';

/// FilletEdge's chain choices that an exact edge walk has.
pub(crate) fn chain_continuity() -> OptionSpec {
    option(
        "ChainContinuity",
        OptionKind::Enum(vec!["Position".into(), "Tangency".into()]),
        Some(Value::Text("Tangency".into())),
    )
}

pub(crate) fn chain_direction() -> OptionSpec {
    option(
        "Direction",
        OptionKind::Enum(vec!["Forward".into(), "Backward".into(), "Both".into()]),
        Some(Value::Text("Both".into())),
    )
}

/// The one name of a rail made of these picked edges, or why they are none.
pub(crate) fn chained_rail(edges: &[String]) -> Result<String, &'static str> {
    let owner = |n: &String| n.split_once("#edge").map(|(o, _)| o.to_string());
    let Some(first) = edges.first() else {
        return Err("pick the surface edges of the rail");
    };
    if owner(first).is_none() || edges.iter().any(|n| owner(n) != owner(first)) {
        return Err("ChainEdges takes the edges of one surface or solid");
    }
    Ok(edges.join(&EDGE_CHAIN_SEPARATOR.to_string()))
}

/// `d` with per-step visible options (`Descriptor::step_options`).
fn with_step_options(d: Arc<Descriptor>, step_options: Vec<Vec<usize>>) -> Arc<Descriptor> {
    let mut d = Arc::unwrap_or_clone(d);
    d.step_options = step_options;
    Arc::new(d)
}

pub fn descriptor(c: CommandId) -> Arc<Descriptor> {
    static ALL: OnceLock<Vec<Arc<Descriptor>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        use StepKind::*;
        vec![
            build(
                "PlanarSrf",
                &[("Select planar curves to build surface:", ObjectsMulti)],
                Vec::new(),
            ),
            build(
                "EdgeSrf",
                &[("Select 2, 3, or 4 open curves:", ObjectsMulti)],
                Vec::new(),
            ),
            build(
                "Cap",
                &[("Select objects to cap:", ObjectsMulti)],
                Vec::new(),
            ),
            build(
                "ExtrudeSrf",
                &[
                    ("Select surfaces to Extrude:", Objects),
                    ("Extrusion distance:", DistanceOrPoint),
                ],
                vec![
                    mode("Direction"),
                    toggle("BothSides", false),
                    toggle("Solid", false),
                    toggle("DeleteInput", false),
                    mode("ToBoundary"),
                    mode("SetBasePoint"),
                ],
            ),
            build(
                "ExtrudeCrvToPoint",
                &[
                    ("Select curve to extrude:", Objects),
                    ("Point to extrude to:", Point),
                ],
                // Help: SplitAtTangents is offered; not built yet, so refused by name.
                vec![
                    toggle("Solid", true),
                    toggle("DeleteInput", false),
                    mode("ToBoundary"),
                    mode("SplitAtTangents"),
                ],
            ),
            build(
                "ExtrudeCrvTapered",
                &[
                    ("Select curves to extrude:", Objects),
                    ("Extrusion distance:", Distance),
                ],
                vec![
                    mode("Direction"),
                    option(
                        "DraftAngle",
                        OptionKind::NumberValue,
                        Some(Value::Number(5.0)),
                    ),
                    toggle("Solid", true),
                    option(
                        "Corners",
                        OptionKind::Enum(vec!["Sharp".into(), "Round".into(), "Smooth".into()]),
                        Some(Value::Text("Sharp".into())),
                    ),
                    toggle("DeleteInput", false),
                    toggle("FlipAngle", false),
                    mode("ToBoundary"),
                    mode("SplitAtTangents"),
                    mode("SetBasePoint"),
                ],
            ),
            // MEASURED (reference): "Select rail ( ChainEdges )"; the frame styles are
            // offered with the sections. The last two steps are entered only through Point
            // and ChainEdges (`SurfaceState::feed_sweep`).
            with_step_options(
                build(
                    "Sweep1",
                    &[
                        ("Select rail:", Objects),
                        (
                            "Select cross-section curves. Press Enter when done:",
                            ObjectsMulti,
                        ),
                        (SWEEP_POINT_PROMPT, Point),
                        (SWEEP_CHAIN_PROMPT, ObjectsMulti),
                    ],
                    vec![
                        mode("Freeform"),
                        mode("Roadlike"),
                        mode("ChainEdges"),
                        mode("Point"),
                        mode("ClosedSweep"),
                        chain_continuity(),
                        chain_direction(),
                    ],
                ),
                vec![vec![2], vec![0, 1, 3, 4], vec![], vec![5, 6]],
            ),
            build(
                "OffsetSrf",
                &[
                    ("Select surfaces or polysurfaces to offset:", Objects),
                    (FLIP_PROMPT, Text),
                ],
                vec![
                    option(
                        "Distance",
                        OptionKind::NumberValue,
                        Some(Value::Number(1.0)),
                    ),
                    toggle("Solid", true),
                    toggle("DeleteInput", true),
                    option(
                        "Corner",
                        OptionKind::Enum(vec!["Sharp".into(), "Round".into()]),
                        Some(Value::Text("Sharp".into())),
                    ),
                    mode("ThroughPoint"),
                    mode("FlipAll"),
                    toggle("Loose", false),
                    option(
                        "Tolerance",
                        OptionKind::NumberValue,
                        Some(Value::Number(0.0)),
                    ),
                    toggle("BothSides", false),
                ],
            ),
            build(
                "Shell",
                &[
                    ("Select the solid to shell:", Objects),
                    (SHELL_FACES_PROMPT, Point),
                ],
                vec![
                    option(
                        "Thickness",
                        OptionKind::NumberValue,
                        Some(Value::Number(1.0)),
                    ),
                    toggle("DeleteInput", true),
                    mode("EditThickness"),
                ],
            ),
            // MEASURED `SrfPtCmd.steps` (research_preview_14 P56 for the fourth prompt).
            Arc::new(Descriptor {
                preselect_names: 0,
                ..(*build(
                    "SrfPt",
                    &[
                        ("First corner of surface:", Point),
                        ("Second corner of surface:", Point),
                        ("Third corner of surface:", Point),
                        ("Fourth corner of surface:", Point),
                    ],
                    Vec::new(),
                ))
                .clone()
            }),
            // MEASURED `_DupEdgesBase` / `DupEdgeCmd` / `DupBorderCmd`.
            build(
                "DupEdge",
                &[("Select surfaces or polysurfaces:", ObjectsMulti)],
                vec![output_layer()],
            ),
            build(
                "DupBorder",
                &[("Select surfaces or polysurfaces:", ObjectsMulti)],
                vec![output_layer()],
            ),
            // MEASURED `MoveFaceCmd.steps` / `options` (research_preview_14 P46).
            // ToBoundary is offered only once the face is chosen (MEASURED: before that it
            // is "Unknown command"), so the face steps do not show it.
            with_step_options(
                build(
                    "MoveFace",
                    &[
                        ("Select faces:", Objects),
                        ("Select a face:", Point),
                        ("Point to move from:", Point),
                        ("To point:", Point),
                    ],
                    vec![
                        choice("DirectionConstraint", &["None", "Normal"]),
                        mode("ToBoundary"),
                        toggle("DeleteBoundary", false),
                    ],
                ),
                vec![vec![0, 2], vec![0, 2], vec![0, 1, 2], vec![0, 1, 2]],
            ),
            // MEASURED `MoveEdgeCmd.steps` / `options` (research_preview_14 P45).
            build(
                "MoveEdge",
                &[
                    ("Select edges:", Objects),
                    ("Select an edge:", Point),
                    ("Point to move from:", Point),
                    ("To point:", Point),
                ],
                vec![choice(
                    "DirectionConstraint",
                    &[
                        "None",
                        "FirstFaceNormal",
                        "SecondFaceNormal",
                        "AverageFacesNormal",
                        "Vertical",
                    ],
                )],
            ),
            // MEASURED `Sweep2Cmd.steps` / `options`; rails and sections are told apart, so
            // nothing is taken from a preselection (`preselect_names = 0`).
            Arc::new(Descriptor {
                preselect_names: 0,
                step_options: vec![
                    vec![0, 1, 2],
                    vec![0, 1, 2],
                    vec![0, 1, 3, 4],
                    vec![],
                    vec![5, 6],
                ],
                ..(*build(
                    "Sweep2",
                    &[
                        ("Select first rail:", Objects),
                        ("Select second rail:", Objects),
                        (
                            "Select cross-section curves. Press Enter when done:",
                            ObjectsMulti,
                        ),
                        (SWEEP_POINT_PROMPT, Point),
                        (SWEEP_CHAIN_PROMPT, ObjectsMulti),
                    ],
                    vec![
                        toggle("MaintainHeight", false),
                        toggle("RefitRails", false),
                        mode("ChainEdges"),
                        mode("Point"),
                        mode("ClosedSweep"),
                        chain_continuity(),
                        chain_direction(),
                    ],
                ))
                .clone()
            }),
            // OURS: two selection sets (the objects to split, then the cutters; the two
            // may be the same objects) and DeleteInput, as the other Booleans here.
            build(
                "BooleanSplit",
                &[
                    ("Select surfaces or polysurfaces to split:", ObjectsMulti),
                    ("Select cutting surfaces or polysurfaces:", ObjectsMulti),
                ],
                vec![toggle("DeleteInput", true)],
            ),
            // OURS: one selection set and DeleteInput.
            build(
                "CreateSolid",
                &[(
                    "Select surfaces and polysurfaces that enclose a volume:",
                    ObjectsMulti,
                )],
                vec![toggle("DeleteInput", true)],
            ),
            // Two reference points (origin, then the X direction; the active CPlane normal
            // is up), the target surface, then target points: with Copy=Yes one copy per
            // pick until Enter (`SurfaceState::feed_orient`). Flip reverses the normal;
            // Scale (None / Prompt / Uniform / XYZ) and Rotation (None / Prompt / Angle,
            // about the normal at the target) shape each copy. OURS: the option value
            // names, a typed scale factor / angle at the Prompt steps. OnSurface, Rigid,
            // ConstrainNormal and IP are not implemented yet and say so.
            build(
                "OrientOnSrf",
                &[
                    ("Select objects to orient:", ObjectsMulti),
                    ("Base point:", Point),
                    ("Reference point for scale and rotation:", Point),
                    ("Surface to orient on:", ObjectsMulti),
                    (ORIENT_TARGET_PROMPT, Point),
                ],
                vec![
                    toggle("Flip", false),
                    toggle("Copy", true),
                    choice("Scale", &["None", "Prompt", "Uniform", "XYZ"]),
                    number_opt("ScaleFactor", 1.0),
                    number_opt("XScale", 1.0),
                    number_opt("YScale", 1.0),
                    number_opt("ZScale", 1.0),
                    choice("Rotation", &["None", "Prompt", "Angle"]),
                    number_opt("Angle", 0.0),
                    mode("OnSurface"),
                    mode("Rigid"),
                    mode("ConstrainNormal"),
                    mode("IP"),
                ],
            ),
            // OURS: points first; the target is one surface or polysurface. DeleteInput
            // defaults to No (the pulled points are new objects).
            build(
                "Pull",
                &[
                    ("Select curves or points to pull:", ObjectsMulti),
                    ("Select surface or polysurface to pull to:", ObjectsMulti),
                ],
                vec![toggle("DeleteInput", false)],
            ),
            // OURS: the targets (points, curves, surfaces, polysurfaces), then the point;
            // CreateLine defaults to No.
            build(
                "ClosestPt",
                &[
                    ("Select objects for closest point:", ObjectsMulti),
                    ("Point to find closest point to:", Point),
                ],
                vec![toggle("CreateLine", false)],
            ),
            // OURS: one curve on the surface, the base surface, the signed distance; Flip
            // reverses the surface normal.
            build(
                "OffsetNormal",
                &[
                    ("Select curve on surface to offset:", Objects),
                    ("Select base surface:", Objects),
                    ("Offset distance:", Distance),
                ],
                vec![toggle("Flip", false)],
            ),
            // #1216 (OURS: Solid=Yes, DeleteInput=No; ToBoundary and SplitAtTangents are
            // not implemented yet and say so).
            build(
                "ExtrudeSrfToPoint",
                &[
                    ("Select surface to extrude:", Objects),
                    ("Point to extrude to:", Point),
                ],
                vec![
                    toggle("Solid", true),
                    toggle("DeleteInput", false),
                    mode("ToBoundary"),
                    mode("SplitAtTangents"),
                ],
            ),
            // #1375 (OURS: Solid=Yes, DeleteInput=No; SubCurve, ToBoundary and
            // SplitAtTangents are not implemented yet and say so).
            build(
                "ExtrudeSrfAlongCrv",
                &[
                    ("Select surface to extrude:", Objects),
                    ("Select path curve near its start:", Objects),
                ],
                vec![
                    toggle("Solid", true),
                    toggle("DeleteInput", false),
                    mode("SubCurve"),
                    mode("ToBoundary"),
                    mode("SplitAtTangents"),
                ],
            ),
            // #1218 (OURS: Distance 1, BothSides No; Loose and ThroughPoint are not
            // implemented yet and say so).
            build(
                "Slab",
                &[
                    ("Select curve:", Objects),
                    ("Side to offset:", Point),
                    ("Height:", Distance),
                ],
                vec![
                    option(
                        "Distance",
                        OptionKind::NumberValue,
                        Some(Value::Number(1.0)),
                    ),
                    toggle("BothSides", false),
                    mode("Loose"),
                    mode("ThroughPoint"),
                ],
            ),
            // #1413 (OURS V1: one edge per side, Continuity1/2 Tangency, Bulge1/2 1.0;
            // every other option is not implemented yet and says so).
            build(
                "BlendSrf",
                &[("Select first edge:", Text), ("Select second edge:", Text)],
                vec![
                    choice("Continuity1", &BLEND_CONTINUITY),
                    choice("Continuity2", &BLEND_CONTINUITY),
                    option("Bulge1", OptionKind::NumberValue, Some(Value::Number(1.0))),
                    option("Bulge2", OptionKind::NumberValue, Some(Value::Number(1.0))),
                    mode("ChainEdges"),
                    mode("Edit"),
                    mode("AddShapes"),
                    mode("RemoveShapes"),
                    mode("Straighten"),
                    mode("InteriorShapes"),
                    mode("Refine"),
                    mode("PlanarSections"),
                    mode("SameHeight"),
                    mode("Seam"),
                ],
            ),
            // #1414 (OURS V1: Continuity Tangency, PreserveOtherEnd None, Average No; every
            // other option is not implemented yet and says so).
            build(
                "MatchSrf",
                &[
                    ("Select untrimmed surface edge to change:", Text),
                    ("Select target surface edge:", Text),
                ],
                vec![
                    choice("Continuity", &BLEND_CONTINUITY),
                    choice("PreserveOtherEnd", &MATCH_PRESERVE),
                    mode("MultipleMatches"),
                    mode("OnSurface"),
                    mode("ChainEdges"),
                    mode("SubCrv"),
                    mode("AverageSurfaces"),
                    mode("MatchEdgesByClosestPoints"),
                    mode("RefineMatch"),
                    mode("IsocurveDirection"),
                ],
            ),
            // #1382 (OURS: KeepAll and DeleteInput default to Yes, as BooleanSplit). The
            // curve and the solids are told apart, so nothing is taken from a preselection.
            Arc::new(Descriptor {
                preselect_names: 0,
                ..(*build(
                    "WireCut",
                    &[
                        ("Select cutting curve:", Objects),
                        ("Select solids to cut:", ObjectsMulti),
                        ("Cut depth. Press Enter to cut through:", DistanceOrPoint),
                    ],
                    vec![toggle("KeepAll", true), toggle("DeleteInput", true)],
                ))
                .clone()
            }),
        ]
    });
    let i = COMMANDS.iter().position(|x| *x == c).unwrap_or(0);
    all[i].clone()
}

pub(crate) fn names_at(protocol: &Protocol, i: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let raw = match protocol.args.get(i) {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(n)) => vec![n.clone()],
        _ => Vec::new(),
    };
    for n in raw {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// BlendSrf's per-end and MatchSrf's continuity choices (OURS V1: G3/G4 not offered).
pub const BLEND_CONTINUITY: [&str; 3] = ["Tangency", "Position", "Curvature"];
/// MatchSrf's PreserveOtherEnd choices.
pub const MATCH_PRESERVE: [&str; 4] = ["None", "Position", "Tangency", "Curvature"];

/// An edge pick at step `i`: the host's viewport pick ([`EDGE_PICK`] + owner + id) or the
/// same typed without the prefix (`<object> <1-based edge>` or `<object>:<edge>`, for
/// scripts and the AI).
fn edge_arg(protocol: &Protocol, i: usize) -> Option<(String, u32)> {
    let Some(Arg::Text(t)) = protocol.args.get(i) else {
        return None;
    };
    let t = t.strip_prefix(EDGE_PICK).unwrap_or(t).trim();
    let (owner, id) = t.rsplit_once([' ', ':'])?;
    let id: u32 = id.trim().parse().ok().filter(|k| *k >= 1)?;
    let owner = owner.trim();
    (!owner.is_empty()).then(|| (owner.to_string(), id))
}

fn on(protocol: &Protocol, name: &str) -> bool {
    matches!(protocol.option_value(name), Some(Value::Bool(true)))
}

fn number(protocol: &Protocol, name: &str, default: f64) -> f64 {
    match protocol.option_value(name) {
        Some(Value::Number(v)) => *v,
        _ => default,
    }
}

/// The effect for a completed session, or the refusal (MEASURED messages where Python has one).
pub fn payload(
    c: CommandId,
    state: &SurfaceState,
    protocol: &Protocol,
    cplane_z: [f64; 3],
) -> Result<Payload, String> {
    let name = descriptor(c).name.clone();
    let names = names_at(protocol, 0);
    if c == CommandId::SrfPt {
        // MEASURED `SrfPtCmd.execute`: the corners in pick order; Enter at the fourth makes
        // the triangle.
        let sections = Vec::new();
        let corners: Vec<[f64; 3]> = protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Point(p) => Some(*p),
                _ => None,
            })
            .collect();
        return Ok(Payload::Surface(Box::new(SurfaceRequest {
            command: c,
            names: Vec::new(),
            sections,
            point: None,
            distance: 0.0,
            draft_deg: 0.0,
            corners: String::new(),
            flags: 0,
            faces: Vec::new(),
            picks: corners,
            boundary: None,
            cplane_z,
        })));
    }
    if names.is_empty() {
        return Err(format!("{name}: nothing selected -- nothing changed"));
    }
    // DupEdge / DupBorder: `corners` carries OutputLayer (Current / Input).
    let output_layer = match protocol.option_value("OutputLayer") {
        Some(Value::Text(t)) => t.clone(),
        _ => "Current".into(),
    };
    let mut r = SurfaceRequest {
        command: c,
        names,
        sections: Vec::new(),
        point: None,
        distance: 0.0,
        draft_deg: 0.0,
        corners: String::new(),
        flags: 0,
        faces: Vec::new(),
        picks: Vec::new(),
        boundary: None,
        cplane_z,
    };
    let bit = |n: &str, b: u32| if on(protocol, n) { b } else { 0 };
    r.flags = bit("Solid", SURFACE_SOLID)
        | bit("BothSides", SURFACE_BOTH_SIDES)
        | bit("DeleteInput", SURFACE_DELETE_INPUT)
        | bit("FlipAngle", SURFACE_FLIP_ANGLE);
    match c {
        // EdgeSrf's count is checked by the host, AFTER "only curves can be edges"
        // (MEASURED commands.py EdgeSrfCmd.execute order; it needs the objects' kinds).
        CommandId::ExtrudeSrf | CommandId::ExtrudeCrvTapered => {
            r.distance = match protocol.args.get(1) {
                Some(Arg::Number(d)) if d.is_finite() => *d,
                _ => return Err(format!("{name}: the extrusion distance is not finite")),
            };
            if r.distance == 0.0 {
                return Err(format!("{name}: the extrusion distance must not be zero"));
            }
            if c == CommandId::ExtrudeCrvTapered {
                r.draft_deg = number(protocol, "DraftAngle", 5.0);
                r.corners = match protocol.option_value("Corners") {
                    Some(Value::Text(t)) => t.clone(),
                    _ => "Sharp".into(),
                };
                if !(r.draft_deg.is_finite() && r.draft_deg.abs() < 90.0) {
                    return Err(format!(
                        "{name}: DraftAngle must be between -90 and 90 degrees"
                    ));
                }
            }
        }
        CommandId::ExtrudeCrvToPoint | CommandId::ExtrudeSrfToPoint => {
            r.point = match protocol.args.get(1) {
                Some(Arg::Point(p)) => Some(*p),
                _ => return Err(format!("{name}: pick the point to extrude to")),
            };
        }
        CommandId::Sweep1 => {
            r.sections = names_at(protocol, 1);
            if r.sections.is_empty() {
                return Err("Sweep1: select at least one cross-section curve".into());
            }
            // MEASURED `Sweep1Cmd.execute`: two to four sections take the bounded
            // Freeform route; `corners` carries the frame style.
            r.corners = state.style.clone().unwrap_or_else(|| "Freeform".into());
            r.point = sweep_point(protocol, 2);
            if state.closed_sweep {
                r.flags |= SURFACE_CLOSED_SWEEP;
            }
            let n = r.sections.len();
            if state.closed_sweep && n < 2 {
                return Err(format!(
                    "Sweep1: ClosedSweep needs two or more cross-sections ({n} selected). \
                     Nothing was created."
                ));
            }
            if state.closed_sweep && r.corners == "Freeform" {
                if n > CLOSED_SWEEP_SECTIONS {
                    return Err(format!(
                        "Sweep1: ClosedSweep takes at most {CLOSED_SWEEP_SECTIONS} \
                         cross-sections ({n} selected). Nothing was created."
                    ));
                }
            } else if n > 1 && (r.corners != "Freeform" || n > 4) {
                return Err(format!(
                    "Sweep1: {} with {n} cross-sections is not implemented yet; bounded \
                     Freeform supports two to four. Nothing was created.",
                    r.corners
                ));
            }
        }
        CommandId::DupEdge | CommandId::DupBorder => r.corners = output_layer,
        CommandId::ExtrudeSrfAlongCrv => {
            // The path joins the names, so the exact worker's snapshot carries it.
            let path = names_at(protocol, 1);
            if r.names.len() != 1 || path.len() != 1 {
                return Err(format!("{name}: select one surface and one path curve"));
            }
            if path[0] == r.names[0] {
                return Err(format!("{name}: the path must be a curve, not the surface"));
            }
            r.names.extend(path);
        }
        CommandId::Slab => {
            r.point = match protocol.args.get(1) {
                Some(Arg::Point(p)) => Some(*p),
                _ => return Err(format!("{name}: pick the side to offset")),
            };
            r.distance = match protocol.args.get(2) {
                Some(Arg::Number(d)) if d.is_finite() && *d != 0.0 => *d,
                _ => return Err(format!("{name}: the height must be a nonzero number")),
            };
            r.draft_deg = number(protocol, "Distance", 1.0);
            if !(r.draft_deg.is_finite() && r.draft_deg > 0.0) {
                return Err(format!("{name}: the Distance must be a positive number"));
            }
        }
        CommandId::BlendSrf | CommandId::MatchSrf => {
            // `names` = the two edges' owners, `faces` = their 1-based edge ids; `corners`
            // carries the two continuity words, `draft_deg`/`distance` the two bulges.
            let mut owners = Vec::new();
            for i in 0..2 {
                let Some((owner, edge)) = edge_arg(protocol, i) else {
                    return Err(format!(
                        "{name}: pick a surface edge (or type <object>:<edge number>)"
                    ));
                };
                owners.push(owner);
                r.faces.push(edge);
            }
            if owners[0] == owners[1] && r.faces[0] == r.faces[1] {
                return Err(format!("{name}: pick two different edges"));
            }
            r.names = owners;
            let word = |o: &str, d: &str| match protocol.option_value(o) {
                Some(Value::Text(t)) => t.clone(),
                _ => d.to_string(),
            };
            if c == CommandId::BlendSrf {
                r.corners = format!(
                    "{} {}",
                    word("Continuity1", "Tangency"),
                    word("Continuity2", "Tangency")
                );
                r.draft_deg = number(protocol, "Bulge1", 1.0);
                r.distance = number(protocol, "Bulge2", 1.0);
                if ![r.draft_deg, r.distance]
                    .iter()
                    .all(|b| b.is_finite() && *b > 0.0)
                {
                    return Err(format!("{name}: the bulges must be positive numbers"));
                }
            } else {
                r.corners = format!(
                    "{} {}",
                    word("Continuity", "Tangency"),
                    word("PreserveOtherEnd", "None")
                );
            }
        }
        CommandId::Sweep2 => {
            // MEASURED `_SweepCmd._feed_objects_step` / `_curves` / `Sweep2Cmd`.
            let second = names_at(protocol, 1);
            if r.names.len() != 1 || second.len() != 1 {
                return Err(
                    "Sweep2: select one curve, segment or surface edge for this rail".into(),
                );
            }
            r.names.extend(second);
            r.sections = names_at(protocol, 2)
                .into_iter()
                .filter(|n| !r.names.contains(n))
                .collect();
            let n = r.sections.len();
            if n == 0 {
                return Err(
                    "Sweep2: no cross-section curve was selected. Nothing was created.".into(),
                );
            }
            if n > 1 {
                return Err(format!(
                    "Sweep2: sweeping through {n} cross-sections is not implemented yet -- one \
                     cross-section is. Nothing was created."
                ));
            }
            r.point = sweep_point(protocol, 3);
            r.flags |= bit("MaintainHeight", SURFACE_MAINTAIN_HEIGHT)
                | bit("RefitRails", SURFACE_REFIT_RAILS);
        }
        CommandId::OrientOnSrf => {
            let point = |i: usize| match protocol.args.get(i) {
                Some(Arg::Point(p)) => Some(*p),
                _ => None,
            };
            let (Some(base), Some(reference)) = (point(1), point(2)) else {
                return Err("OrientOnSrf: pick the reference points and the target point".into());
            };
            if state.orient.is_empty() {
                return Err("OrientOnSrf: pick the reference points and the target point".into());
            }
            r.sections = names_at(protocol, 3);
            if r.sections.len() != 1 {
                return Err("OrientOnSrf: select one surface to orient on".into());
            }
            r.picks = vec![base, reference];
            r.picks.extend(state.orient.iter().flatten());
            r.flags |= bit("Flip", SURFACE_FLIP) | bit("Copy", SURFACE_COPY);
        }
        CommandId::OffsetNormal => {
            r.sections = names_at(protocol, 1);
            if r.sections.len() != 1 {
                return Err("OffsetNormal: select one base surface".into());
            }
            r.distance = match protocol.args.get(2) {
                Some(Arg::Number(d)) if d.is_finite() && *d != 0.0 => *d,
                _ => {
                    return Err(
                        "OffsetNormal: the offset distance must be a non-zero number".into(),
                    )
                }
            };
            r.flags |= bit("Flip", SURFACE_FLIP);
        }
        CommandId::ClosestPt => {
            let Some(Arg::Point(p)) = protocol.args.get(1) else {
                return Err("ClosestPt: pick the point to find the closest point to".into());
            };
            r.point = Some(*p);
            r.flags |= bit("CreateLine", SURFACE_CREATE_LINE);
        }
        CommandId::Pull => {
            r.sections = names_at(protocol, 1);
            if r.sections.len() != 1 {
                return Err("Pull: select one surface or polysurface to pull to".into());
            }
        }
        CommandId::WireCut => {
            // `sections` = the cutting curve, `names` = the solids.
            let curve = std::mem::take(&mut r.names);
            r.names = names_at(protocol, 1)
                .into_iter()
                .filter(|n| !curve.contains(n))
                .collect();
            r.sections = curve;
            if r.sections.len() != 1 {
                return Err(format!("{name}: select one cutting curve"));
            }
            if r.names.is_empty() {
                return Err(format!(
                    "{name}: no solid to cut was selected -- nothing changed"
                ));
            }
            match protocol.args.get(2) {
                Some(Arg::Number(d)) if d.is_finite() && *d != 0.0 => r.distance = *d,
                Some(Arg::Number(_)) => {
                    return Err(format!("{name}: the cut depth must be a nonzero number"))
                }
                Some(Arg::Point(p)) => r.point = Some(*p),
                _ => r.flags |= SURFACE_CUT_THROUGH,
            }
            if on(protocol, "KeepAll") {
                r.flags |= SURFACE_KEEP_ALL;
            } else {
                if r.names.len() != 1 {
                    return Err(format!(
                        "{name}: KeepAll=No with several solids is not implemented yet -- \
                         nothing changed"
                    ));
                }
                let Some(Arg::Point(p)) = protocol.args.get(3) else {
                    return Err(format!("{name}: select the part to cut away"));
                };
                r.picks = vec![*p];
            }
        }
        CommandId::BooleanSplit => {
            r.sections = names_at(protocol, 1);
            if r.sections.is_empty() {
                return Err(
                    "BooleanSplit: no cutting object was selected -- nothing changed".into(),
                );
            }
        }
        CommandId::MoveFace | CommandId::MoveEdge => {
            // `faces`: the picked part id (a viewport pick); else `picks[0]` is the typed
            // point on the part. The last two picks are "from" and "to".
            r.faces = state.part.into_iter().collect();
            r.picks = protocol
                .args
                .iter()
                .filter_map(|a| match a {
                    Arg::Point(p) => Some(*p),
                    _ => None,
                })
                .collect();
            r.corners = match protocol.option_value("DirectionConstraint") {
                Some(Value::Text(t)) => t.clone(),
                _ => "None".into(),
            };
            // MoveFaceCmd constrains the resulting displacement in the host.
            if c == CommandId::MoveFace && state.to_boundary {
                let Some(boundary) = names_at(protocol, 2).into_iter().next() else {
                    return Err(format!("{name}: no boundary surface selected"));
                };
                if r.picks.len() != usize::from(r.faces.is_empty()) {
                    return Err(format!("{name}: nothing to move"));
                }
                r.boundary = Some(boundary);
                r.flags |= SURFACE_TO_BOUNDARY;
                if on(protocol, "DeleteBoundary") {
                    r.flags |= SURFACE_DELETE_BOUNDARY;
                }
                return Ok(Payload::Surface(Box::new(r)));
            }
            if r.picks.len() != 2 + usize::from(r.faces.is_empty()) {
                return Err(format!("{name}: nothing to move"));
            }
        }
        CommandId::Shell => {
            r.distance = number(protocol, "Thickness", 1.0);
            if state.edit_thickness {
                if r.names.len() != 1 {
                    return Err("Shell: select one shell with history".into());
                }
                if let Some(Arg::Number(t)) = protocol.args.get(1) {
                    r.distance = *t;
                }
                narwhal_pure_core::offset_shell::validate_shell_thickness(r.distance, 0.0)
                    .map_err(|_| "Shell: the shell thickness must be positive".to_string())?;
                r.flags |= SURFACE_EDIT_THICKNESS;
            }
            r.faces = state.faces.clone();
            r.picks = state.picks.clone();
        }
        CommandId::OffsetSrf => {
            if let Some(Arg::Point(p)) = protocol.args.get(1) {
                r.point = Some(*p);
                r.flags |= SURFACE_THROUGH_POINT;
            }
            r.distance = number(protocol, "Distance", 1.0) * if state.flip { -1.0 } else { 1.0 };
            if !r.distance.is_finite() || r.distance == 0.0 {
                return Err("OffsetSrf: the offset distance must not be zero".into());
            }
        }
        _ => {}
    }
    Ok(Payload::Surface(Box::new(r)))
}

/// The APPLIED message: "Created X" (MEASURED `PlanarSrfCmd`/`EdgeSrfCmd` style), with the
/// command's own detail.
pub fn applied_message(r: &SurfaceRequest, text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    Some(match r.command {
        CommandId::EdgeSrf => format!("Created {text} from {} edge curves", r.names.len()),
        // MEASURED `_MoveSubObjectCmd._commit_move`; the host APPLIES "<id> of <name> by
        // <x>,<y>,<z>".
        CommandId::MoveFace => format!("Moved face {text}"),
        CommandId::MoveEdge => format!("Moved edge {text}"),
        CommandId::MatchSrf => format!("Matched {text}"),
        CommandId::Cap => format!("Capped: {text}"),
        CommandId::BooleanSplit => format!("Split into {text}"),
        CommandId::WireCut => format!("Cut into {text}"),
        CommandId::CreateSolid => format!("Created solid {text}"),
        CommandId::OrientOnSrf => format!("Oriented on surface: {text}"),
        CommandId::Pull => format!("Pulled to {text}"),
        CommandId::ClosestPt => format!("Closest point: {text}"),
        CommandId::OffsetNormal => format!("Offset normal: {text}"),
        // MEASURED `_DupEdgesBase.execute`: the host APPLIES the curve count.
        CommandId::DupEdge | CommandId::DupBorder => format!(
            "Duplicate {} -- {text} curve(s) from the selection",
            if r.command == CommandId::DupEdge {
                "Edge"
            } else {
                "Border"
            }
        ),
        // MEASURED `SrfPtCmd.execute`.
        CommandId::SrfPt => format!(
            "Created {text} ({} surface)",
            if r.picks.len() == 3 {
                "triangular"
            } else {
                "four-corner"
            }
        ),
        CommandId::ExtrudeSrf if r.flag(SURFACE_TO_BOUNDARY) => {
            format!("Created {text} (ToBoundary)")
        }
        CommandId::ExtrudeSrf | CommandId::ExtrudeCrvTapered => {
            format!("Created {text} (h={})", crate::text::format_g(r.distance))
        }
        // MEASURED `ShellCmd.execute`: f"Created {display} (thickness {t}, {n} face(s) removed)".
        CommandId::Shell if r.flag(SURFACE_EDIT_THICKNESS) => format!(
            "Updated {text} (thickness {})",
            crate::text::format_num(r.distance)
        ),
        CommandId::Shell => format!(
            "Created {text} (thickness {}, {} face(s) removed)",
            crate::text::format_num(r.distance),
            r.faces.len() + r.picks.len()
        ),
        // MEASURED `OffsetSrfCmd.execute`: "(offset +/-{span})" for BothSides, else
        // "(offset {d})", both through `_num`.
        CommandId::OffsetSrf if r.flag(SURFACE_BOTH_SIDES) => format!(
            "Created {text} (offset +/-{})",
            crate::text::format_num(r.distance.abs())
        ),
        // ThroughPoint: the host computes the distance and APPLIES "<names>\n<distance>".
        CommandId::OffsetSrf if r.flag(SURFACE_THROUGH_POINT) => {
            let (names, d) = text.split_once('\n')?;
            let d: f64 = d.parse().ok().filter(|d: &f64| d.is_finite())?;
            format!("Created {names} (offset {})", crate::text::format_num(d))
        }
        CommandId::OffsetSrf => {
            format!(
                "Created {text} (offset {})",
                crate::text::format_num(r.distance)
            )
        }
        _ => format!("Created {text}"),
    })
}

/// Sweep1 / Sweep2 Point: the answer at step `i`.
fn sweep_point(protocol: &Protocol, i: usize) -> Option<[f64; 3]> {
    match protocol.args.get(i) {
        Some(Arg::Point(p)) => Some(*p),
        _ => None,
    }
}

/// Per-session state of the commands with their own input rules (OffsetSrf).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceState {
    /// FlipAll / naming the surface at the flip prompt (MEASURED `OffsetSrfCmd._flip`).
    pub flip: bool,
    /// ThroughPoint chosen: the second step asks for a point.
    pub through: bool,
    pub edit_thickness: bool,
    /// Shell: picked face ids and points.
    pub faces: Vec<u32>,
    pub picks: Vec<[f64; 3]>,
    /// MoveFace / MoveEdge: the part picked in the viewport (1-based id).
    pub part: Option<u32>,
    /// MoveFace ToBoundary chosen: the move target is the boundary object, not two points.
    pub to_boundary: bool,
    /// Sweep1's frame style (Freeform / Roadlike), None until one is chosen.
    pub style: Option<String>,
    /// Sweep1 / Sweep2 Point: the sweep asks for the point it ends in.
    pub to_point: bool,
    /// Sweep1 ClosedSweep.
    pub closed_sweep: bool,
    /// Sweep1 / Sweep2 ChainEdges: the rail step the edges are collected for.
    pub chain_for: Option<usize>,
    /// OrientOnSrf: the completed targets, `ORIENT_ROWS` rows each.
    pub orient: Vec<[[f64; 3]; ORIENT_ROWS]>,
    /// OrientOnSrf: the target being completed at a Scale / Rotation Prompt step.
    pub orient_pending: Option<OrientPending>,
}

/// An OrientOnSrf target still waiting for its prompted scale and/or angle.
#[derive(Clone, Debug, PartialEq)]
pub struct OrientPending {
    pub target: [f64; 3],
    pub scale: Option<[f64; 3]>,
    pub angle: Option<f64>,
}

impl SurfaceState {
    /// Sweep1 and Sweep2. MEASURED `Sweep1Cmd.on_mode`: Freeform / Roadlike set the frame
    /// style. Point asks for the point the surface ends in, once there is a cross-section;
    /// ClosedSweep (Sweep1) needs two; ChainEdges collects surface edges for one rail.
    pub fn feed_sweep(
        &mut self,
        command: CommandId,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let (name, sections) = if command == CommandId::Sweep1 {
            ("Sweep1", 1)
        } else {
            ("Sweep2", 2)
        };
        let (point, chain) = (sections + 1, sections + 2);
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{name} cancelled")))),
            // The point is the last answer; the steps after it belong to ChainEdges.
            Input::Point(p) if protocol.step_index == point => {
                protocol.feed_point(p).ok_or(Error::Unsupported)?;
                return Ok(Step::execute());
            }
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        let say = |text: String| Ok(Step::stay(Some(format!("{name}: {text}"))));
        if !protocol.has_pending_option() {
            let at = protocol.step_index;
            let held = match protocol.pending_multi() {
                [] if at == sections => ctx.selection.len(),
                names => names.len(),
            };
            match protocol.peek_mode(line, ctx) {
                Some("ChainEdges") if at == chain => {
                    return say("pick the surface edges of the rail, then press Enter".into());
                }
                Some("ChainEdges") if at >= sections => {
                    return say("ChainEdges picks a rail; the rail is already chosen".into());
                }
                Some("ChainEdges") => {
                    self.chain_for = Some(at);
                    protocol.step_index = chain;
                    return Ok(Step {
                        clear_selection: true,
                        ..Step::stay(None)
                    });
                }
                Some(word @ ("Point" | "ClosedSweep")) if at != sections => {
                    let word = word.to_string();
                    return say(format!("select the cross-sections before choosing {word}"));
                }
                Some("Point") if self.closed_sweep => {
                    return say("Point and ClosedSweep cannot be used together".into());
                }
                Some("Point") if held != 1 => {
                    return say(format!(
                        "Point takes one cross-section ({held} selected); select it first"
                    ));
                }
                Some("Point") => {
                    self.to_point = true;
                    return Ok(protocol.feed_text("", ctx));
                }
                Some("ClosedSweep") if command == CommandId::Sweep2 => {
                    return say("the ClosedSweep option is not implemented yet".into());
                }
                Some("ClosedSweep") if !self.closed_sweep && held < 2 => {
                    return say(format!(
                        "ClosedSweep needs two or more cross-sections ({held} selected)"
                    ));
                }
                Some("ClosedSweep") => {
                    self.closed_sweep = !self.closed_sweep;
                    let state = if self.closed_sweep { "Yes" } else { "No" };
                    return say(format!("ClosedSweep={state}"));
                }
                Some(m @ ("Freeform" | "Roadlike")) => {
                    self.style = Some(m.to_string());
                    return say(format!("frame style {m}"));
                }
                _ => {}
            }
            if let (true, Some(rail)) = (at == chain, self.chain_for) {
                if strip(line).is_empty() {
                    let edges = match protocol.pending_multi() {
                        [] => ctx.selection.to_vec(),
                        names => names.to_vec(),
                    };
                    protocol.clear_pending_multi();
                    let chained = match chained_rail(&edges) {
                        Ok(name) => name,
                        Err(why) => return say(why.into()),
                    };
                    self.chain_for = None;
                    protocol.step_index = rail;
                    let step = protocol.advance_arg(Arg::Text(chained));
                    return Ok(Step {
                        clear_selection: true,
                        ..step
                    });
                }
            }
        }
        let step = protocol.feed_text(line, ctx);
        // Past the sections only Point goes on, and nothing goes on past the point.
        let finished = (protocol.step_index == point && !self.to_point)
            || (protocol.step_index == chain && self.chain_for.is_none());
        Ok(
            if finished && step.next == crate::protocol::Next::Continue {
                Step {
                    clear_selection: step.clear_selection,
                    ..Step::execute()
                }
            } else {
                step
            },
        )
    }

    /// MEASURED `_MoveSubObjectCmd._feed` / `pick_face` / `MoveEdgeCmd.pick_edge`: a viewport
    /// pick names the part (the click point is never stored); a typed point at "Select a
    /// face/edge" is resolved on the exact solid by the host.
    pub fn feed_move_part(
        &mut self,
        command: CommandId,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let (name, kind, prefix) = if command == CommandId::MoveFace {
            ("MoveFace", "face", FACE_PICK)
        } else {
            ("MoveEdge", "edge", EDGE_PICK)
        };
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{name} cancelled")))),
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        if let Some(pick) = line.strip_prefix(prefix) {
            let (owner, id) = pick.rsplit_once(' ').ok_or(Error::Malformed)?;
            let id: u32 = id.trim().parse().map_err(|_| Error::Malformed)?;
            let step = protocol.step_index;
            // MoveFace takes a face at "Select a face"; MoveEdge an edge at either prompt.
            let accepts = step == 1 || (step == 0 && command == CommandId::MoveEdge);
            if !accepts || protocol.has_pending_option() {
                return Ok(Step::stay(None));
            }
            if step == 0 {
                protocol.advance_arg(Arg::Names(vec![owner.to_string()]));
            }
            let solid = match protocol.args.first() {
                Some(Arg::Names(n)) => n.first().cloned(),
                Some(Arg::Text(n)) => Some(n.clone()),
                _ => None,
            }
            .unwrap_or_default();
            if solid != owner {
                return Ok(Step::stay(Some(format!(
                    "{name}: that {kind} belongs to {owner}, not to {solid}"
                ))));
            }
            self.part = Some(id);
            let mut s = protocol.advance_arg(Arg::Text(String::new()));
            s.message = Some(format!("{kind} {id} of {solid} selected"));
            return Ok(s);
        }
        if command == CommandId::MoveFace && protocol.peek_mode(line, ctx) == Some("ToBoundary") {
            // OURS (spec MoveFace-ToBoundary-DeleteBoundary §2/§4): ToBoundary replaces the
            // two move points -- the face moves onto the boundary object. It is offered once
            // the face is selected; MEASURED in the VM it is "Unknown command" at the first
            // prompt, so before a face is chosen the token is refused verbatim like that.
            let face_chosen = self.part.is_some() || protocol.step_index >= 2;
            if !face_chosen {
                return Ok(Step::stay(Some("Unknown command: ToBoundary".into())));
            }
            if self.to_boundary {
                return Ok(Step::stay(Some(format!(
                    "{name}: ToBoundary mode is already active"
                ))));
            }
            self.to_boundary = true;
            // Replace "Point to move from:" / "To point:" with the boundary-object step.
            let mut steps = protocol.active_steps().to_vec();
            steps.truncate(2);
            steps.push((MOVEFACE_BOUNDARY_PROMPT.to_string(), StepKind::Objects));
            protocol.set_steps(steps);
            return Ok(Step::stay(Some(format!(
                "{name}: ToBoundary mode -- select a planar boundary object or face"
            ))));
        }
        Ok(protocol.feed_text(line, ctx))
    }

    /// MEASURED `OffsetSrfCmd.on_mode` / `_feed` / `on_option_set`.
    pub fn feed_offset(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        const NAME: &str = "OffsetSrf";
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        let raw = strip(line);
        if let Some(mode) = protocol.peek_mode(line, ctx).map(str::to_owned) {
            return Ok(match mode.as_str() {
                "ThroughPoint" if protocol.step_index != 1 => Step::stay(Some(format!(
                    "{NAME}: select the surface first, then choose ThroughPoint"
                ))),
                "ThroughPoint" => {
                    self.through = true;
                    let mut steps = protocol.active_steps().to_vec();
                    steps[1] = (THROUGH_PROMPT.into(), StepKind::Point);
                    protocol.set_steps(steps);
                    Step::stay(None)
                }
                _ => {
                    self.flip = !self.flip;
                    Step::stay(None)
                }
            });
        }
        let at_flip = protocol.step_index == 1 && !protocol.has_pending_option() && !self.through;
        if at_flip {
            if raw.is_empty() {
                return Ok(protocol.advance_arg(Arg::Text(String::new())));
            }
            let first = match protocol.args.first() {
                Some(Arg::Names(n)) => n.first().cloned(),
                Some(Arg::Text(n)) => Some(n.clone()),
                _ => None,
            };
            if first.is_some_and(|n| n.eq_ignore_ascii_case(raw)) {
                self.flip = !self.flip;
                return Ok(Step::stay(None));
            }
            if let Ok(v) = crate::text::parse_number(raw, ctx.model_unit) {
                return Ok(self.distance(protocol, v));
            }
        }
        let before = protocol.option_value("Distance").cloned();
        let step = protocol.feed_text(line, ctx);
        if let Some(Value::Number(v)) = protocol.option_value("Distance").cloned() {
            if Some(Value::Number(v)) != before && v <= 0.0 {
                protocol.set_option_value("Distance", before.unwrap_or(Value::Number(1.0)));
                return Ok(Step::stay(Some(format!(
                    "{NAME}: the distance must be positive"
                ))));
            }
        }
        for name in ["Loose", "Tolerance"] {
            match protocol.option_value(name) {
                Some(Value::Bool(true)) => {
                    protocol.set_option_value(name, Value::Bool(false));
                }
                Some(Value::Number(v)) if *v != 0.0 => {
                    protocol.set_option_value(name, Value::Number(0.0));
                }
                _ => continue,
            }
            return Ok(Step::stay(Some(format!(
                "{NAME}: the {name} option is not implemented yet"
            ))));
        }
        if protocol.option_value("Corner") == Some(&Value::Text("Round".into())) {
            protocol.set_option_value("Corner", Value::Text("Sharp".into()));
            return Ok(Step::stay(Some(format!(
                "{NAME}: the Corner option is not implemented yet"
            ))));
        }
        Ok(step)
    }

    /// MEASURED `SrfPtCmd._feed`: Enter at the fourth corner makes the triangle; everything
    /// else is the ordinary point protocol.
    pub fn feed_srfpt(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let line = match input {
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Cancel => return Ok(Step::finish(Some("SrfPt cancelled".into()))),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        if protocol.step_index == 3 && strip(line).is_empty() {
            return Ok(protocol.advance_arg(Arg::Text(String::new())));
        }
        Ok(protocol.feed_text(line, ctx))
    }

    /// WireCut (#1382): Enter at the depth cuts through; KeepAll=No adds the pick of the part
    /// to cut away, and turning KeepAll back on there runs the command without it.
    pub fn feed_wire_cut(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        const NAME: &str = "WireCut";
        fn set_steps(protocol: &mut Protocol) {
            let tail = if on(protocol, "KeepAll") {
                Vec::new()
            } else {
                vec![(format!("{CUT_AWAY_PROMPT}:"), StepKind::Point)]
            };
            protocol.replace_steps_from(3, tail);
        }
        // A remembered KeepAll=No is in force from the first input.
        set_steps(protocol);
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        if strip(line).is_empty() && !protocol.has_pending_option() {
            match protocol.step_index {
                2 => return Ok(protocol.advance_arg(Arg::Text(String::new()))),
                3 => {
                    return Ok(Step::stay(Some(format!(
                        "{NAME}: select the part to cut away"
                    ))))
                }
                _ => {}
            }
        }
        let at_part = protocol.step_index == 3;
        let step = protocol.feed_text(line, ctx);
        if at_part && on(protocol, "KeepAll") {
            return Ok(protocol.advance_arg(Arg::Text(String::new())));
        }
        set_steps(protocol);
        Ok(step)
    }

    /// OrientOnSrf's target step (index 4): each target point is completed with its scale
    /// and rotation (asked for when the option is Prompt). Copy=No runs on the first
    /// completed target; Copy=Yes keeps asking until Enter, one copy per target, and
    /// the host places them all in one Undo record.
    pub fn feed_orient(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        const NAME: &str = "OrientOnSrf";
        if matches!(input, Input::Cancel) {
            return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
        }
        if protocol.step_index < 4 || protocol.has_pending_option() {
            let step = match input {
                Input::Point(p) => protocol.feed_point(p).ok_or(Error::Unsupported)?,
                Input::CurvePoint(..) => return Err(Error::Malformed),
                Input::Enter => protocol.feed_text("", ctx),
                Input::Text(t) | Input::TextWithCursor(t, _) => protocol.feed_text(t, ctx),
                Input::Cancel => unreachable!(),
            };
            self.orient_prompt(protocol);
            return Ok(step);
        }
        let line = match input {
            Input::Point(p) => return Ok(self.orient_point(protocol, p)),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
            Input::Cancel => unreachable!(),
        };
        let raw = strip(line);
        if raw.is_empty() {
            return Ok(match &self.orient_pending {
                // Enter keeps the default shown in the prompt.
                Some(p) if p.scale.is_none() => self.orient_number(protocol, 1.0),
                Some(_) => self.orient_number(protocol, 0.0),
                None if self.orient.is_empty() => Step::finish(Some(format!("{NAME} cancelled"))),
                None => Step::execute(),
            });
        }
        if let Some(step) = protocol.try_feed_option(line, ctx) {
            self.orient_prompt(protocol);
            return Ok(step);
        }
        if self.orient_pending.is_some() {
            return Ok(match crate::text::parse_number(raw, ctx.model_unit) {
                Ok(v) => self.orient_number(protocol, v),
                Err(e) => Step::stay(Some(e)),
            });
        }
        let last = self.orient.last().map(|t| t[0]);
        Ok(
            match crate::text::parse_point(raw, &ctx.cplane, last, ctx.model_unit) {
                Ok(p) => self.orient_point(protocol, p),
                Err(e) => Step::stay(Some(e)),
            },
        )
    }

    /// A target pick, or at the Scale Prompt step a point whose distance from the target
    /// over the reference distance is the factor (OURS).
    fn orient_point(&mut self, protocol: &mut Protocol, p: [f64; 3]) -> Step {
        match &self.orient_pending {
            Some(pend) if pend.scale.is_none() => {
                let pt = |i: usize| match protocol.args.get(i) {
                    Some(Arg::Point(q)) => Some(*q),
                    _ => None,
                };
                let d = |a: [f64; 3], b: [f64; 3]| crate::text::dist(a, b);
                let reference = match (pt(1), pt(2)) {
                    (Some(b), Some(r)) => d(b, r),
                    _ => 0.0,
                };
                if reference <= 0.0 {
                    return Step::stay(Some(
                        "OrientOnSrf: the reference points coincide -- type the scale factor"
                            .into(),
                    ));
                }
                let f = d(p, pend.target) / reference;
                self.orient_number(protocol, f)
            }
            Some(_) => Step::stay(Some("OrientOnSrf: type the rotation angle".into())),
            None => {
                let scale = match protocol.option_value("Scale") {
                    Some(Value::Text(t)) if t == "Prompt" => None,
                    Some(Value::Text(t)) if t == "Uniform" => {
                        Some([number(protocol, "ScaleFactor", 1.0); 3])
                    }
                    Some(Value::Text(t)) if t == "XYZ" => {
                        Some(["XScale", "YScale", "ZScale"].map(|n| number(protocol, n, 1.0)))
                    }
                    _ => Some([1.0; 3]),
                };
                let angle = match protocol.option_value("Rotation") {
                    Some(Value::Text(t)) if t == "Prompt" => None,
                    Some(Value::Text(t)) if t == "Angle" => Some(number(protocol, "Angle", 0.0)),
                    _ => Some(0.0),
                };
                self.orient_pending = Some(OrientPending {
                    target: p,
                    scale,
                    angle,
                });
                self.orient_complete(protocol)
            }
        }
    }

    /// The typed scale factor or angle for the pending target.
    fn orient_number(&mut self, protocol: &mut Protocol, v: f64) -> Step {
        let Some(pend) = self.orient_pending.as_mut() else {
            return Step::stay(None);
        };
        if pend.scale.is_none() {
            if !(v.is_finite() && v != 0.0) {
                return Step::stay(Some(
                    "OrientOnSrf: the scale factor must be a non-zero number".into(),
                ));
            }
            pend.scale = Some([v; 3]);
        } else if v.is_finite() {
            pend.angle = Some(v);
        } else {
            return Step::stay(Some("OrientOnSrf: the angle must be a number".into()));
        }
        self.orient_complete(protocol)
    }

    fn orient_complete(&mut self, protocol: &mut Protocol) -> Step {
        if let Some(OrientPending {
            target,
            scale: Some(scale),
            angle: Some(angle),
        }) = self.orient_pending.clone()
        {
            self.orient_pending = None;
            self.orient.push([target, scale, [angle, 0.0, 0.0]]);
            if !on(protocol, "Copy") {
                return Step::execute();
            }
        }
        self.orient_prompt(protocol);
        Step::stay(None)
    }

    /// The target step's prompt and input kind for where the session is.
    fn orient_prompt(&self, protocol: &mut Protocol) {
        if protocol.step_index < 4 {
            return;
        }
        let step = match &self.orient_pending {
            Some(p) if p.scale.is_none() => ("Scale factor or point <1>:".into(), StepKind::Point),
            Some(_) => ("Rotation angle <0>:".into(), StepKind::Number),
            None if self.orient.is_empty() => (ORIENT_TARGET_PROMPT.into(), StepKind::Point),
            None => (
                "Point on surface to orient to. Press Enter when done:".into(),
                StepKind::Point,
            ),
        };
        protocol.replace_steps_from(4, vec![step]);
    }

    /// MEASURED `ShellCmd._feed` / `pick_face` / `on_option_set`.
    pub fn feed_shell(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        const NAME: &str = "Shell";
        let at_faces =
            !self.edit_thickness && protocol.step_index == 1 && !protocol.has_pending_option();
        let picked = |s: &Self| {
            Step::stay(Some(format!(
                "{} face(s) picked -- press Enter when done",
                s.faces.len() + s.picks.len()
            )))
        };
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::Point(p) if at_faces => {
                self.picks.push(p);
                return Ok(picked(self));
            }
            Input::Point(p) => return protocol.feed_point(p).ok_or(Error::Unsupported),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
        };
        if let Some(pick) = line.strip_prefix(FACE_PICK) {
            let (owner, id) = pick.rsplit_once(' ').ok_or(Error::Malformed)?;
            let id: u32 = id.trim().parse().map_err(|_| Error::Malformed)?;
            if !at_faces {
                return Ok(Step::stay(None));
            }
            let solid = match protocol.args.first() {
                Some(Arg::Names(n)) => n.first().cloned(),
                Some(Arg::Text(n)) => Some(n.clone()),
                _ => None,
            };
            if solid.as_deref() != Some(owner) {
                return Ok(Step::stay(Some(format!(
                    "{NAME}: that face belongs to {owner}, not to the solid being shelled"
                ))));
            }
            if self.faces.contains(&id) {
                return Ok(Step::stay(Some(format!(
                    "{NAME}: face {id} is already picked"
                ))));
            }
            self.faces.push(id);
            return Ok(picked(self));
        }
        let raw = strip(line);
        if protocol.peek_mode(line, ctx) == Some("EditThickness") {
            // MATCH ShellCmd.on_mode: abandon creation, including any preselected solid.
            self.edit_thickness = true;
            self.faces.clear();
            self.picks.clear();
            protocol.args.clear();
            protocol.clear_pending_multi();
            protocol.step_index = 0;
            protocol.set_steps(vec![
                (
                    "Select shells with history for editing thickness:".into(),
                    StepKind::Objects,
                ),
                ("New shell thickness:".into(), StepKind::Number),
            ]);
            return Ok(Step::stay(None));
        }
        if at_faces && raw.is_empty() {
            if self.faces.is_empty() && self.picks.is_empty() {
                return Ok(Step::stay(Some(format!(
                    "{NAME}: pick at least one face to remove"
                ))));
            }
            return Ok(protocol.advance_arg(Arg::Text(String::new())));
        }
        if at_faces && protocol.peek_mode(line, ctx).is_none() {
            let v: Vec<f64> = raw
                .split(',')
                .filter_map(|x| crate::text::parse_number(x.trim(), ctx.model_unit).ok())
                .collect();
            if v.len() == 3 && raw.split(',').count() == 3 {
                self.picks.push(ctx.cplane.to_world(v[0], v[1], v[2]));
                return Ok(picked(self));
            }
        }
        let before = protocol.option_value("Thickness").cloned();
        let step = protocol.feed_text(line, ctx);
        if let Some(Value::Number(t)) = protocol.option_value("Thickness").cloned() {
            if Some(Value::Number(t)) != before
                && narwhal_pure_core::offset_shell::validate_shell_thickness(t, 0.0).is_err()
            {
                protocol.set_option_value("Thickness", Value::Number(1.0));
                return Ok(Step::stay(Some(format!(
                    "{NAME}: the shell thickness must be positive"
                ))));
            }
        }
        Ok(step)
    }

    fn distance(&self, protocol: &mut Protocol, v: f64) -> Step {
        if v > 0.0 {
            protocol.set_option_value("Distance", Value::Number(v));
            Step::stay(None)
        } else {
            Step::stay(Some("OffsetSrf: the distance must be positive".into()))
        }
    }
}
