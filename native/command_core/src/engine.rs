//! Command sessions: the #205 protocol plus #203 effect acknowledgement.
//!
//! Every transition maps an immutable session to a NEW session and a reply. The
//! ABI layer publishes the new session only after the reply has been delivered,
//! so a refused or capacity-retried call never changes state.
//!
//! Compatibility source (MEASURED from `narwhal3d/commands.py` and `state.py`):
//! `Point` has one fixed POINT step "Location of point object:"; empty input on a
//! fixed step cancels with "<Name> cancelled"; Esc logs the same line; success
//! reports "Created <display name>"; an exception from the document ends the
//! command with "Error: <reason>". `Delete` (#234) has one OBJECTS_MULTI step
//! "Select objects to delete:" that a preselection fills (then runs at once); an
//! empty confirm cancels with "Delete cancelled"; success reports
//! "Deleted <n> object(s)". `Hide`/`Lock` (#234) take their OBJECTS_MULTI set the same
//! way but cancel silently and report nothing; `Show`/`Unlock` have no steps, act on
//! every Hidden/Locked object and report "Showing one hidden object." /
//! "Showing <n> hidden objects." / "No objects are hidden." (and the Unlocking/locked
//! forms), MEASURED Research13 #160/#161/#181. OURS: typed effect/acknowledgement records,
//! request ordering, revision binding and the explicit `Unsupported` refusals.
use crate::protocol::{
    Arg, Context, Descriptor, Match, ModeSwitch, Next, OptionKind, OptionSpec, Protocol, Step,
    StepKind, Value,
};
use crate::text;
use std::sync::{Arc, OnceLock};

/// Typed, stable command identifiers. Values are part of the C ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CommandId {
    Point = 1,
    Delete = 2,
    Hide = 3,
    Lock = 4,
    Show = 5,
    Unlock = 6,
    Move = 7,
    Line = 8,
    Copy = 9,
    Rotate = 10,
    Scale = 11,
    Mirror = 12,
    Circle = 13,
    FilletEdge = 14,
    ChamferEdge = 15,
}

impl CommandId {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Point),
            2 => Some(Self::Delete),
            3 => Some(Self::Hide),
            4 => Some(Self::Lock),
            5 => Some(Self::Show),
            6 => Some(Self::Unlock),
            7 => Some(Self::Move),
            8 => Some(Self::Line),
            9 => Some(Self::Copy),
            10 => Some(Self::Rotate),
            11 => Some(Self::Scale),
            12 => Some(Self::Mirror),
            13 => Some(Self::Circle),
            14 => Some(Self::FilletEdge),
            15 => Some(Self::ChamferEdge),
            _ => None,
        }
    }

    /// The catalog descriptor, MEASURED from the Python class of the same name.
    pub fn descriptor(self) -> Arc<Descriptor> {
        static POINT: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static DELETE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static HIDE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static LOCK: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static SHOW: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static UNLOCK: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static MOVE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static LINE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static COPY: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static ROTATE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static SCALE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static MIRROR: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static CIRCLE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static FILLET_EDGE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static CHAMFER_EDGE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        // MEASURED: solid_commands.py _EdgeBevelCmd / FilletEdgeCmd / ChamferEdgeCmd.
        let bevel = |name: &str,
                     verb: &str,
                     noun: &str,
                     show_name: &str,
                     size_name: &str|
         -> Arc<Descriptor> {
            let option = |n: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
                name: n.into(),
                kind,
                default,
            };
            let mode = |n: &str| option(n, OptionKind::Mode, None);
            Arc::new(Descriptor {
                name: name.into(),
                steps: vec![
                    (
                        format!("Select edges to {verb}. Press Enter when done:"),
                        StepKind::Point,
                    ),
                    (
                        format!("Select {noun} handle to edit. Press Enter when done:"),
                        StepKind::Point,
                    ),
                ],
                variable_points: false,
                options: vec![
                    option(show_name, OptionKind::Toggle, Some(Value::Bool(true))),
                    option(size_name, OptionKind::NumberValue, Some(Value::Number(1.0))),
                    mode("ChainEdges"),
                    option("AutoChain", OptionKind::Toggle, Some(Value::Bool(true))),
                    option(
                        "ChainContinuity",
                        OptionKind::Enum(vec![
                            "Position".into(),
                            "Tangency".into(),
                            "Curvature".into(),
                        ]),
                        Some(Value::Text("Tangency".into())),
                    ),
                    option(
                        "Direction",
                        OptionKind::Enum(vec!["Forward".into(), "Backward".into(), "Both".into()]),
                        Some(Value::Text("Both".into())),
                    ),
                    option("AngleTolerance", OptionKind::NumberValue, None),
                    option("GapTolerance", OptionKind::NumberValue, None),
                    mode("FaceEdges"),
                    mode("PreviousEdgeSelection"),
                    option("Preview", OptionKind::Toggle, Some(Value::Bool(false))),
                    mode("Edit"),
                    option("TrimAndJoin", OptionKind::Toggle, Some(Value::Bool(true))),
                    mode("History"),
                    mode("SelectEdges"),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                // Step 0 (SELECT_EDGES): Show*, Next*, ChainEdges, FaceEdges,
                // PreviousEdgeSelection, Preview, Edit.
                // Step 1 (EDIT_HANDLES): Show*, Preview, TrimAndJoin, SelectEdges.
                step_options: vec![vec![0, 1, 2, 8, 9, 10, 11], vec![0, 10, 12, 14]],
            })
        };
        // MEASURED: commands.py RotateCmd / ScaleCmd / MirrorCmd (_TransformCmd: preselect 1,
        // cancel_on_empty_set; options in order; `Copy` defaults No, Mirror's Yes).
        let transform =
            |name: &str, steps: [(&str, StepKind); 3], options: &[(&str, Option<bool>)]| {
                Arc::new(Descriptor {
                    name: name.into(),
                    steps: steps.iter().map(|(p, k)| (p.to_string(), *k)).collect(),
                    variable_points: false,
                    options: options
                        .iter()
                        .map(|(o, toggle)| OptionSpec {
                            name: o.to_string(),
                            kind: if toggle.is_some() {
                                OptionKind::Toggle
                            } else {
                                OptionKind::Mode
                            },
                            default: toggle.map(Value::Bool),
                        })
                        .collect(),
                    preselect_names: 1,
                    cancel_on_empty_set: true,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                })
            };
        // MEASURED: commands.py HideCmd/LockCmd (one OBJECTS_MULTI step, preselect 1,
        // cancel_on_empty_set, silent_empty_cancel) and ShowCmd/UnlockCmd (no steps).
        let set = |name: &str, prompt: &str| {
            Arc::new(Descriptor {
                name: name.into(),
                steps: vec![(prompt.into(), StepKind::ObjectsMulti)],
                variable_points: false,
                options: Vec::new(),
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: true,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        };
        let all = |name: &str| {
            Arc::new(Descriptor {
                name: name.into(),
                steps: Vec::new(),
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        };
        match self {
            Self::Point => POINT
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Point".into(),
                        steps: vec![("Location of point object:".into(), StepKind::Point)],
                        variable_points: false,
                        options: Vec::new(),
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            // MEASURED: commands.py DeleteCmd (steps, preselect_names = 1,
            // cancel_on_empty_set = True). Control-point deletion stays in the host.
            Self::Delete => DELETE
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Delete".into(),
                        steps: vec![("Select objects to delete:".into(), StepKind::ObjectsMulti)],
                        variable_points: false,
                        options: Vec::new(),
                        preselect_names: 1,
                        cancel_on_empty_set: true,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::Hide => HIDE
                .get_or_init(|| set("Hide", "Select objects to hide:"))
                .clone(),
            Self::Lock => LOCK
                .get_or_init(|| set("Lock", "Select objects to lock:"))
                .clone(),
            Self::Show => SHOW.get_or_init(|| all("Show")).clone(),
            Self::Unlock => UNLOCK.get_or_init(|| all("Unlock")).clone(),
            // MEASURED: commands.py MoveCmd (_FromToTransformCmd: preselect 1,
            // cancel_on_empty_set). Vertical is implemented natively (on_mode); Normal is
            // handed to the host (`Unsupported`); SubCrv is declared only, so the base
            // refusal answers it.
            Self::Move => MOVE
                .get_or_init(|| {
                    let mode = |name: &str| OptionSpec {
                        name: name.into(),
                        kind: OptionKind::Mode,
                        default: None,
                    };
                    Arc::new(Descriptor {
                        name: "Move".into(),
                        steps: vec![
                            ("Select objects to move:".into(), StepKind::ObjectsMulti),
                            (
                                "Point to move from. Press Enter to use bounding box center:"
                                    .into(),
                                StepKind::Point,
                            ),
                            ("Point to move to:".into(), StepKind::Point),
                        ],
                        variable_points: false,
                        options: vec![mode("Vertical"), mode("Normal"), mode("SubCrv")],
                        preselect_names: 1,
                        cancel_on_empty_set: true,
                        silent_empty_cancel: false,
                        mode_switches: vec![ModeSwitch {
                            option: "Vertical".into(),
                            last_step: StepKind::DistanceOrPoint,
                            message: "Move: Vertical -- the move is along the CPlane normal".into(),
                        }],
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            // MEASURED: commands.py LineCmd (steps, options and their order). Only the
            // two-point line and BothSides run natively; the host performs the modes in
            // LINE_HOST_MODES (`Unsupported` before the start point).
            Self::Line => LINE
                .get_or_init(|| {
                    let mode = |name: &str| OptionSpec {
                        name: name.into(),
                        kind: OptionKind::Mode,
                        default: None,
                    };
                    let mut options = vec![OptionSpec {
                        name: "BothSides".into(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    }];
                    options.extend(
                        [
                            "Normal",
                            "Angled",
                            "Vertical",
                            "FourPoint",
                            "Bisector",
                            "Perpendicular",
                            "Tangent",
                            "Extension",
                        ]
                        .map(mode),
                    );
                    Arc::new(Descriptor {
                        name: "Line".into(),
                        steps: vec![
                            ("Start of line:".into(), StepKind::Point),
                            ("End of line:".into(), StepKind::Point),
                        ],
                        variable_points: false,
                        options,
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::Rotate => ROTATE
                .get_or_init(|| {
                    transform(
                        "Rotate",
                        [
                            ("Select objects to rotate:", StepKind::ObjectsMulti),
                            ("Center of rotation:", StepKind::Point),
                            ("Angle or first reference point:", StepKind::DistanceOrPoint),
                        ],
                        &[("Copy", Some(false)), ("UseLastCenter", None)],
                    )
                })
                .clone(),
            Self::Scale => SCALE
                .get_or_init(|| {
                    transform(
                        "Scale",
                        [
                            ("Select objects to scale:", StepKind::ObjectsMulti),
                            ("Base point. Press Enter for automatic.:", StepKind::Point),
                            (
                                "Scale factor or first reference point:",
                                StepKind::DistanceOrPoint,
                            ),
                        ],
                        &[
                            ("Copy", Some(false)),
                            ("Rigid", Some(false)),
                            ("SubCrv", None),
                        ],
                    )
                })
                .clone(),
            Self::Mirror => MIRROR
                .get_or_init(|| {
                    transform(
                        "Mirror",
                        [
                            ("Select objects to mirror:", StepKind::ObjectsMulti),
                            ("Start of mirror plane:", StepKind::Point),
                            ("End of mirror plane:", StepKind::Point),
                        ],
                        &[
                            ("3Point", None),
                            ("Copy", Some(true)),
                            ("XAxis", None),
                            ("YAxis", None),
                            ("ZAxis", None),
                            ("Object", None),
                            ("SubCrv", None),
                        ],
                    )
                })
                .clone(),
            // MEASURED: commands.py CircleCmd (steps and options in order; the Enter default
            // `Radius <r>` is the host's sticky state, fed as typed text). Only the plain
            // centre-radius circle runs natively; CIRCLE_HOST_OPTIONS (including AroundCurve
            // and FitPoints) are handed off at either step, while Orientation hands off at
            // the Radius step (`Unsupported`) and refuses before the centre natively.
            Self::Circle => CIRCLE
                .get_or_init(|| {
                    let option =
                        |name: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
                            name: name.into(),
                            kind,
                            default,
                        };
                    let mode = |name: &str| option(name, OptionKind::Mode, None);
                    Arc::new(Descriptor {
                        name: "Circle".into(),
                        steps: vec![
                            ("Center of circle:".into(), StepKind::Point),
                            ("Radius:".into(), StepKind::Distance),
                        ],
                        variable_points: false,
                        options: vec![
                            option("Deformable", OptionKind::Toggle, Some(Value::Bool(false))),
                            mode("2Point"),
                            mode("3Point"),
                            mode("AroundCurve"),
                            mode("FitPoints"),
                            mode("Tangent"),
                            mode("Vertical"),
                            option(
                                "Radius/Diameter",
                                OptionKind::Enum(vec!["Radius".into(), "Diameter".into()]),
                                Some(Value::Text("Radius".into())),
                            ),
                            mode("Orientation"),
                            option("Circumference", OptionKind::NumberValue, None),
                            option("Area", OptionKind::NumberValue, None),
                        ],
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        // MEASURED in the reference CAD application: the centre prompt offers the
                        // construction modes (in this order), the Radius prompt the size options.
                        step_options: vec![vec![0, 6, 1, 2, 5, 3, 4], vec![7, 8, 9, 10]],
                    })
                })
                .clone(),
            // MEASURED: commands.py CopyCmd (_FromToTransformCmd: preselect 1,
            // cancel_on_empty_set; options in order). The TO step repeats (`Session::
            // copy_to`). Every option is the host's compatibility path (`Unsupported`).
            Self::Copy => COPY
                .get_or_init(|| {
                    let option = |name: &str, kind: OptionKind| OptionSpec {
                        name: name.into(),
                        default: (kind == OptionKind::Toggle).then_some(Value::Bool(false)),
                        kind,
                    };
                    Arc::new(Descriptor {
                        name: "Copy".into(),
                        steps: vec![
                            ("Select objects to copy:".into(), StepKind::ObjectsMulti),
                            (
                                "Point to copy from. Press Enter to use bounding box center:"
                                    .into(),
                                StepKind::Point,
                            ),
                            ("Point to copy to:".into(), StepKind::Point),
                        ],
                        variable_points: false,
                        options: vec![
                            option("Vertical", OptionKind::Mode),
                            option("InPlace", OptionKind::Mode),
                            option("FromLastPoint", OptionKind::Toggle),
                            option("UseLastDistance", OptionKind::Toggle),
                            option("UseLastDirection", OptionKind::Toggle),
                        ],
                        preselect_names: 1,
                        cancel_on_empty_set: true,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::FilletEdge => FILLET_EDGE
                .get_or_init(|| bevel("FilletEdge", "fillet", "fillet", "ShowRadius", "NextRadius"))
                .clone(),
            Self::ChamferEdge => CHAMFER_EDGE
                .get_or_init(|| {
                    bevel(
                        "ChamferEdge",
                        "chamfer",
                        "chamfer distance",
                        "ShowChamferDistance",
                        "NextChamferDistance",
                    )
                })
                .clone(),
        }
    }
}

/// Host-normalized input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input<'a> {
    /// Enter with nothing typed.
    Enter,
    /// Esc.
    Cancel,
    /// One typed command-line line.
    Text(&'a str),
    /// A host-resolved WORLD point (a viewport pick).
    Point([f64; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Transition {
    /// Waiting for the next input; `prompt` is the current prompt.
    Prompt = 1,
    /// The host must perform `effect` and report its outcome before any input.
    Effect = 2,
    /// Finished after an acknowledged effect.
    Done = 3,
    /// Finished with no document change (Enter/Esc/unknown option/host-cancelled).
    Cancelled = 4,
    /// Finished because the host reported the effect failed; nothing published.
    Failed = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EffectKind {
    CreatePoint = 1,
    /// Remove the named objects; the names are read with `nc_session_effect_names`.
    DeleteObjects = 2,
    /// Set Mode Hidden on the named objects (every object with that name).
    HideObjects = 3,
    /// Set Mode Locked on the named objects (every object with that name).
    LockObjects = 4,
    /// Set Mode Normal on every Hidden object.
    ShowHidden = 5,
    /// Set Mode Normal on every Locked object.
    UnlockLocked = 6,
    /// Translate the named objects (first object per name) by the effect's vector,
    /// carried in the reply/claim `point` field.
    TranslateObjects = 7,
    /// One exact line curve from the first point to the second (both read with
    /// `nc_session_effect_points`; the reply/claim `point` is the start).
    CreateLine = 8,
    /// Duplicate the named objects (first object per name) once per vector, read with
    /// `nc_session_effect_points`; the reply/claim `point` is the first vector.
    CopyObjects = 9,
    /// Transform the named objects (first object per name) in place by an affine matrix:
    /// `nc_session_effect_points` gives its four columns (the bottom row is 0 0 0 1), then
    /// the command's defining points (Rotate: the centre). APPLIED(count) as TRANSLATE.
    TransformObjects = 10,
    /// Copies of the named objects transformed by an affine matrix (columns as
    /// TRANSFORM_OBJECTS); Mirror's default. APPLIED(names) as COPY_OBJECTS.
    CopyTransformed = 11,
    /// One exact rational circle (#220): `nc_session_effect_points` gives the centre, the
    /// frame's x and y axes and `[radius, 0, 0]`; the reply/claim `point` is the centre.
    CreateCircle = 12,
    /// Exact edge fillet (#232): `effect_names` gives `[owner]`, `effect_points` gives
    /// `[[default_size, trim_and_join, edge_count], [edge_id, r0, r1], ...]`.
    FilletEdges = 13,
    /// Exact edge chamfer (#232): same payload layout as `FilletEdges`.
    ChamferEdges = 14,
    /// A non-catalog command's `execute`; Rust-level only, never on the C ABI.
    Execute = 1000,
}

/// Validated edge bevel effect payload (#232).
#[derive(Clone, Debug, PartialEq)]
pub struct BevelEffect {
    pub owner: String,
    pub default_size: f64,
    pub trim_and_join: bool,
    pub edges: Vec<(u64, f64, f64)>,
}

impl BevelEffect {
    pub fn summary_point(&self) -> [f64; 3] {
        [
            self.default_size,
            if self.trim_and_join { 1.0 } else { 0.0 },
            self.edges.len() as f64,
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    CreatePoint([f64; 3]),
    DeleteObjects(Vec<String>),
    HideObjects(Vec<String>),
    LockObjects(Vec<String>),
    ShowHidden,
    UnlockLocked,
    TranslateObjects(Vec<String>, [f64; 3]),
    CreateLine([f64; 3], [f64; 3]),
    CopyObjects(Vec<String>, Vec<[f64; 3]>),
    /// Names, the affine matrix's columns, and the command's defining points.
    TransformObjects(Vec<String>, [[f64; 3]; 4], Vec<[f64; 3]>),
    CopyTransformed(Vec<String>, [[f64; 3]; 4]),
    /// Centre, radius and the frame's x and y axes (the active CPlane's).
    CreateCircle([f64; 3], f64, [[f64; 3]; 2]),
    /// Validated edge fillet (#232).
    FilletEdges(BevelEffect),
    /// Validated edge chamfer (#232).
    ChamferEdges(BevelEffect),
    Execute(Vec<Arg>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    /// Nonzero, unique within its session, never reused.
    pub id: u64,
    /// The input request that produced this effect.
    pub request: u64,
    /// The document revision the effect was computed against.
    pub base_revision: u64,
    pub payload: Payload,
}

impl Effect {
    pub fn kind(&self) -> EffectKind {
        match self.payload {
            Payload::CreatePoint(_) => EffectKind::CreatePoint,
            Payload::DeleteObjects(_) => EffectKind::DeleteObjects,
            Payload::HideObjects(_) => EffectKind::HideObjects,
            Payload::LockObjects(_) => EffectKind::LockObjects,
            Payload::ShowHidden => EffectKind::ShowHidden,
            Payload::UnlockLocked => EffectKind::UnlockLocked,
            Payload::TranslateObjects(..) => EffectKind::TranslateObjects,
            Payload::CreateLine(..) => EffectKind::CreateLine,
            Payload::CopyObjects(..) => EffectKind::CopyObjects,
            Payload::TransformObjects(..) => EffectKind::TransformObjects,
            Payload::CopyTransformed(..) => EffectKind::CopyTransformed,
            Payload::CreateCircle(..) => EffectKind::CreateCircle,
            Payload::FilletEdges(_) => EffectKind::FilletEdges,
            Payload::ChamferEdges(_) => EffectKind::ChamferEdges,
            Payload::Execute(_) => EffectKind::Execute,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome<'a> {
    /// The host published exactly this effect. For CREATE_POINT the revision must
    /// advance and `text` is the display name. For DELETE_OBJECTS `text` is the
    /// removed count in canonical decimal (at most the effect's name count); the
    /// revision advances exactly when that count is nonzero. For EXECUTE it may stay
    /// (a non-document command) and `text` is the command's message.
    Applied { revision: u64, text: &'a str },
    /// The host published nothing; the document is still at the base revision.
    Failed { revision: u64, reason: &'a str },
    /// The host aborted before publication; the document is still at the base revision.
    Cancelled { revision: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub request: u64,
    pub revision: u64,
    pub transition: Transition,
    pub effect: Option<Effect>,
    pub prompt: String,
    pub message: String,
    pub clear_selection: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Contract violation: non-finite values, incoherent outcome revisions, bad text.
    Malformed,
    /// Revision older than one the session already observed, or an unknown effect.
    Stale,
    /// The same request or an already-resolved effect was delivered again.
    Duplicate,
    /// A request id lower than one already accepted.
    OutOfOrder,
    /// An effect is pending; only its outcome is accepted.
    Busy,
    /// A valid input this command does not implement. No state change.
    Unsupported,
    /// The session finished; it accepts nothing further.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Active,
    Awaiting(Effect),
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BevelPhase {
    SelectEdges,
    EditHandles,
}

#[derive(Clone, Debug, PartialEq)]
struct BevelState {
    phase: BevelPhase,
    owner: Option<String>,
    edges: Vec<(u64, f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    command: Option<CommandId>,
    protocol: Protocol,
    state: State,
    last_request: u64,
    revision: u64,
    last_effect: u64,
    /// The pending effect was claimed by a native executor (`claim`); reset per effect.
    claimed: bool,
    /// The active CPlane's normal at the latest input (MEASURED: `_plane`, captured by
    /// the transforms' `begin`/`feed`).
    normal: [f64; 3],
    /// Copy: the collected copy vectors (to - from) and the last TO point.
    copies: Vec<[f64; 3]>,
    copy_last: Option<[f64; 3]>,
    /// Rotate/Scale: the "Second reference point" step was added (MEASURED `_next_step`).
    second: Option<Arg>,
    awaiting_second: bool,
    /// The active CPlane's x and y axes at the latest input (MEASURED: `CircleCmd.execute`
    /// builds the circle in `_active_cplane(ctx)` when the radius arrives).
    frame: [[f64; 3]; 2],
    /// FilletEdge/ChamferEdge two-phase edge selection & handle radius state (#232).
    bevel: Option<BevelState>,
}

pub const MAX_TEXT: usize = 4096;

impl Session {
    /// A catalog session, `begin` already run (reply request 0).
    pub fn new(command: CommandId, revision: u64, ctx: &Context) -> (Self, Reply) {
        Self::start(
            Some(command),
            Protocol::new(command.descriptor()),
            revision,
            ctx,
        )
    }

    /// A session for a validated non-catalog descriptor (Rust callers only).
    pub fn with_descriptor(desc: Arc<Descriptor>, revision: u64, ctx: &Context) -> (Self, Reply) {
        Self::start(None, Protocol::new(desc), revision, ctx)
    }

    fn start(
        command: Option<CommandId>,
        mut protocol: Protocol,
        revision: u64,
        ctx: &Context,
    ) -> (Self, Reply) {
        let step = protocol.begin(ctx);
        let bevel = matches!(
            command,
            Some(CommandId::FilletEdge | CommandId::ChamferEdge)
        )
        .then(|| BevelState {
            phase: BevelPhase::SelectEdges,
            owner: None,
            edges: Vec::new(),
        });
        let session = Self {
            command,
            protocol,
            state: State::Active,
            last_request: 0,
            revision,
            last_effect: 0,
            claimed: false,
            normal: ctx.cplane.z,
            copies: Vec::new(),
            copy_last: None,
            second: None,
            awaiting_second: false,
            frame: [ctx.cplane.x, ctx.cplane.y],
            bevel,
        };
        session.after(0, step)
    }

    pub fn command(&self) -> Option<CommandId> {
        self.command
    }

    pub fn protocol(&self) -> &Protocol {
        &self.protocol
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn finished(&self) -> bool {
        self.state == State::Finished
    }

    fn name(&self) -> &str {
        &self.protocol.descriptor().name
    }

    fn reply(
        &self,
        request: u64,
        transition: Transition,
        message: Option<String>,
        clear: bool,
    ) -> Reply {
        let effect = match &self.state {
            State::Awaiting(e) if transition == Transition::Effect => Some(e.clone()),
            _ => None,
        };
        let prompt = if self.state == State::Active {
            if let Some(p) = self.bevel_pending_prompt() {
                p
            } else {
                self.protocol.prompt_with_base(self.first_prompt())
            }
        } else {
            String::new()
        };
        Reply {
            request,
            revision: self.revision,
            transition,
            effect,
            prompt,
            message: message.unwrap_or_default(),
            clear_selection: clear,
        }
    }

    /// Turns a protocol step into the next session state and its reply.
    fn after(mut self, request: u64, step: Step) -> (Self, Reply) {
        let Step {
            message,
            next,
            clear_selection,
        } = step;
        let transition = match next {
            Next::Continue => Transition::Prompt,
            Next::Finish => {
                self.state = State::Finished;
                Transition::Cancelled
            }
            Next::Execute => {
                let payload = match self.command {
                    Some(CommandId::Point) => match self.protocol.args.first() {
                        Some(Arg::Point(p)) => Payload::CreatePoint(*p),
                        _ => unreachable!("Point's only step is a point"),
                    },
                    Some(CommandId::Delete) => Payload::DeleteObjects(self.object_set()),
                    Some(CommandId::Hide) => Payload::HideObjects(self.object_set()),
                    Some(CommandId::Lock) => Payload::LockObjects(self.object_set()),
                    Some(CommandId::Show) => Payload::ShowHidden,
                    Some(CommandId::Unlock) => Payload::UnlockLocked,
                    Some(CommandId::Move) => match self.move_vector() {
                        Some(delta) => Payload::TranslateObjects(self.object_set(), delta),
                        None => {
                            // Non-finite input cannot become an effect.
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some("Move: the move is not a finite vector".into()),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    Some(CommandId::Line) => match self.line() {
                        LineEnd::Line(start, end) => Payload::CreateLine(start, end),
                        LineEnd::ZeroLength => {
                            // MEASURED `LineCmd._reprompt_end`: re-prompt "End of line"
                            // with NO message.
                            self.protocol.retract();
                            let reply = self.reply(request, Transition::Prompt, None, false);
                            return (self, reply);
                        }
                        LineEnd::NotFinite => {
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some("Line: the line is not finite".into()),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    Some(CommandId::Copy) => {
                        Payload::CopyObjects(self.object_set(), self.copies.clone())
                    }
                    Some(CommandId::Circle) => match self.circle() {
                        Ok(payload) => payload,
                        Err(reason) => {
                            // MEASURED `CircleCmd.execute`: "Radius must be positive" ENDS the
                            // command (done=True) rather than re-prompting.
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some(reason),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    Some(c @ (CommandId::Rotate | CommandId::Scale | CommandId::Mirror)) => {
                        match self.transform(c) {
                            Ok(Some((m, defining))) if c == CommandId::Mirror => {
                                let _ = defining;
                                Payload::CopyTransformed(self.object_set(), m)
                            }
                            Ok(Some((m, defining))) => {
                                Payload::TransformObjects(self.object_set(), m, defining)
                            }
                            Ok(None) => {
                                // MEASURED `_TransformCmd.execute`: a reference point asks for
                                // a second one, with no message.
                                self.awaiting_second = true;
                                let reply = self.reply(request, Transition::Prompt, None, false);
                                return (self, reply);
                            }
                            Err(reason) => {
                                self.state = State::Finished;
                                let message = format!("{}: {reason}", self.name());
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(message),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(c @ (CommandId::FilletEdge | CommandId::ChamferEdge)) => {
                        match self.bevel_effect() {
                            Some(bevel) if c == CommandId::FilletEdge => {
                                Payload::FilletEdges(bevel)
                            }
                            Some(bevel) => Payload::ChamferEdges(bevel),
                            None => {
                                self.state = State::Finished;
                                let msg = format!(
                                    "{}: no edges selected -- nothing changed",
                                    self.name()
                                );
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(msg),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    None => Payload::Execute(self.protocol.args.clone()),
                };
                let effect = Effect {
                    id: self.last_effect + 1,
                    request,
                    base_revision: self.revision,
                    payload,
                };
                self.last_effect = effect.id;
                self.claimed = false;
                self.state = State::Awaiting(effect);
                Transition::Effect
            }
        };
        let reply = self.reply(request, transition, message, clear_selection);
        (self, reply)
    }

    /// MEASURED `_FromToTransformCmd._delta_of`: `to - from`, or under Vertical the
    /// CPlane normal times a typed distance or the picked point's normal component.
    fn move_vector(&self) -> Option<[f64; 3]> {
        let from = match self.protocol.args.get(1) {
            Some(Arg::Point(p)) => *p,
            _ => return None,
        };
        let n = self.normal;
        let delta = match (self.protocol.active_mode(), self.protocol.args.get(2)) {
            (Some("Vertical"), Some(Arg::Number(d))) => [n[0] * d, n[1] * d, n[2] * d],
            (Some("Vertical"), Some(Arg::Point(to))) => {
                let d =
                    (to[0] - from[0]) * n[0] + (to[1] - from[1]) * n[1] + (to[2] - from[2]) * n[2];
                [n[0] * d, n[1] * d, n[2] * d]
            }
            (_, Some(Arg::Point(to))) => [to[0] - from[0], to[1] - from[1], to[2] - from[2]],
            _ => return None,
        };
        delta.iter().all(|v| v.is_finite()).then_some(delta)
    }

    /// MEASURED `LineCmd._sync_middle_prompt`: with BothSides on, the first prompt of
    /// the plain line is "Middle of line".
    fn first_prompt(&self) -> Option<&'static str> {
        let both = matches!(
            self.protocol.option_value("BothSides"),
            Some(Value::Bool(true))
        );
        if self.awaiting_second {
            return Some("Second reference point:");
        }
        if self.command == Some(CommandId::Copy) {
            // MEASURED `CopyCmd.prompt`: after a placed copy the TO step says when to stop.
            return (self.protocol.step_index == 2 && !self.copies.is_empty())
                .then_some("Point to copy to. Press Enter when done:");
        }
        (self.command == Some(CommandId::Line) && self.protocol.step_index == 0 && both)
            .then_some("Middle of line:")
    }

    /// The affine matrix (columns) of Rotate/Scale/Mirror from the collected answers, with
    /// Python's exact float evaluation order (commands.py `_rotation_m3`, `_affine`,
    /// `_mirror_xform`, `_ScaleBase._factor`, and openNURBS `ON_Xform::ScaleTransformation`
    /// for `r3.Transform.Scale`). `Ok(None)`: a second reference point is needed.
    #[allow(clippy::type_complexity)]
    fn transform(
        &self,
        command: CommandId,
    ) -> Result<Option<([[f64; 3]; 4], Vec<[f64; 3]>)>, String> {
        let point = |i: usize| match self.protocol.args.get(i) {
            Some(Arg::Point(p)) => *p,
            _ => unreachable!("a transform's anchor step is a point"),
        };
        let origin = point(1);
        let z = self.normal;
        let matrix = match command {
            CommandId::Rotate => {
                let angle = match (self.protocol.args.get(2), &self.second) {
                    (Some(Arg::Number(deg)), _) => deg * (std::f64::consts::PI / 180.0),
                    (Some(Arg::Point(_)), None) => return Ok(None),
                    (Some(Arg::Point(a)), Some(Arg::Point(b))) => {
                        let flat = |p: &[f64; 3]| {
                            let v = sub(*p, origin);
                            let k = dot(v, z);
                            [v[0] - k * z[0], v[1] - k * z[1], v[2] - k * z[2]]
                        };
                        let (u, w) = (flat(a), flat(b));
                        if dot(u, u) <= 1e-24 || dot(w, w) <= 1e-24 {
                            return Err("a reference point lies on the rotation axis".into());
                        }
                        dot(cross(u, w), z).atan2(dot(u, w))
                    }
                    _ => unreachable!("Rotate's angle is a number or two points"),
                };
                affine(rotation(z, angle), origin)
            }
            CommandId::Scale => {
                let f = match (self.protocol.args.get(2), &self.second) {
                    (Some(Arg::Number(f)), _) => *f,
                    (Some(Arg::Point(_)), None) => return Ok(None),
                    (Some(Arg::Point(a)), Some(b)) => {
                        let reference = text::dist(origin, *a);
                        if reference <= 1e-12 {
                            return Err("the first reference point is at the base point".into());
                        }
                        let new = match b {
                            Arg::Number(n) => *n,
                            Arg::Point(p) => text::dist(origin, *p),
                            _ => unreachable!("a distance-or-point answer"),
                        };
                        new / reference
                    }
                    _ => unreachable!("Scale's factor is a number or two points"),
                };
                if f == 0.0 {
                    return Err("a scale factor of 0 would collapse the objects to a point".into());
                }
                scaling(origin, f)
            }
            CommandId::Mirror => {
                let normal = cross(sub(point(2), origin), z);
                let length =
                    (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
                        .powf(0.5);
                if length < 1e-9 {
                    return Err("those points do not define a mirror plane".into());
                }
                let n = [normal[0] / length, normal[1] / length, normal[2] / length];
                let mut m3 = [[0.0; 3]; 3];
                for (r, row) in m3.iter_mut().enumerate() {
                    for (c, v) in row.iter_mut().enumerate() {
                        *v = (if r == c { 1.0 } else { 0.0 }) - 2.0 * n[r] * n[c];
                    }
                }
                affine(m3, origin)
            }
            _ => unreachable!("not a transform command"),
        };
        if !matrix.iter().flatten().all(|v| v.is_finite()) {
            return Err("the transform is not finite".into()); // OURS
        }
        Ok(Some((
            matrix,
            if command == CommandId::Rotate {
                vec![origin]
            } else {
                Vec::new()
            },
        )))
    }

    /// MEASURED `_TransformCmd`: the added "Second reference point" step. Rotate's is a
    /// POINT step, Scale's a number (the new size) or a point; relative input is read from
    /// the first reference point. Enter cancels, a typo re-prompts.
    fn second_reference(&mut self, input: Input, ctx: &Context) -> Step {
        let first = match self.protocol.args.get(2) {
            Some(Arg::Point(p)) => *p,
            _ => unreachable!("a second reference follows a first reference point"),
        };
        let typed = match input {
            Input::Text(t) => crate::protocol::strip(t),
            _ => "",
        };
        let parsed = match input {
            Input::Point(p) => Ok(Arg::Point(p)),
            _ if typed.is_empty() => {
                return Step {
                    message: Some(format!("{} cancelled", self.name())),
                    next: Next::Finish,
                    clear_selection: false,
                }
            }
            _ if self.command == Some(CommandId::Scale) => {
                match text::parse_number(typed, ctx.model_unit) {
                    Ok(n) => Ok(Arg::Number(n)),
                    Err(_) => text::parse_point(typed, &ctx.cplane, Some(first), ctx.model_unit)
                        .map(Arg::Point),
                }
            }
            _ => text::parse_point(typed, &ctx.cplane, Some(first), ctx.model_unit).map(Arg::Point),
        };
        match parsed {
            Ok(arg) => {
                self.second = Some(arg);
                self.awaiting_second = false;
                Step {
                    message: None,
                    next: Next::Execute,
                    clear_selection: false,
                }
            }
            Err(e) => Step {
                message: Some(e),
                next: Next::Continue,
                clear_selection: false,
            },
        }
    }

    /// MEASURED `CopyCmd._feed` at the repeated TO step: a point adds one copy vector
    /// (to - from) and re-prompts; Enter (or blank text) builds every copy set at once,
    /// or ends with "Copy: no destination point given" when there is none; a typo
    /// re-prompts with the parser's message. OURS: a relative point is read from the
    /// previous TO point (Python reads it from the previous copy VECTOR).
    fn copy_to(&mut self, input: Input, ctx: &Context) -> Step {
        let Some(Arg::Point(from)) = self.protocol.args.get(1).cloned() else {
            unreachable!("Copy's FROM step is a point")
        };
        let typed = match input {
            Input::Text(t) => crate::protocol::strip(t),
            _ => "",
        };
        let point = match input {
            Input::Point(p) => p,
            _ if typed.is_empty() => {
                if self.copies.is_empty() {
                    return Step {
                        message: Some("Copy: no destination point given".into()),
                        next: Next::Finish,
                        clear_selection: false,
                    };
                }
                return Step {
                    message: None,
                    next: Next::Execute,
                    clear_selection: false,
                };
            }
            _ => {
                let base = self.copy_last.unwrap_or(from);
                match text::parse_point(typed, &ctx.cplane, Some(base), ctx.model_unit) {
                    Ok(p) => p,
                    Err(e) => {
                        return Step {
                            message: Some(e),
                            next: Next::Continue,
                            clear_selection: false,
                        }
                    }
                }
            }
        };
        let vector = [point[0] - from[0], point[1] - from[1], point[2] - from[2]];
        let message = if vector.iter().all(|v| v.is_finite()) {
            self.copies.push(vector);
            self.copy_last = Some(point);
            "pick another point to copy to, or Enter to end"
        } else {
            "Copy: the copy is not a finite vector" // OURS: never a non-finite copy
        };
        Step {
            message: Some(message.into()),
            next: Next::Continue,
            clear_selection: false,
        }
    }

    /// MEASURED `LineCmd.execute` (plain line): `math.dist(p1, p2) <= 0` re-prompts the
    /// end; BothSides mirrors the start through the picked middle (`2 * p1 - p2`).
    /// OURS: a line whose ends or length are not finite is refused, never created
    /// (Python builds a NaN curve there).
    fn line(&self) -> LineEnd {
        let (Some(Arg::Point(p1)), Some(Arg::Point(p2))) =
            (self.protocol.args.first(), self.protocol.args.get(1))
        else {
            unreachable!("Line's two steps are points")
        };
        let (mut p1, p2) = (*p1, *p2);
        if text::dist(p1, p2) <= 0.0 {
            return LineEnd::ZeroLength;
        }
        if matches!(
            self.protocol.option_value("BothSides"),
            Some(Value::Bool(true))
        ) {
            p1 = [
                2.0 * p1[0] - p2[0],
                2.0 * p1[1] - p2[1],
                2.0 * p1[2] - p2[2],
            ];
        }
        if !p1.iter().all(|v| v.is_finite()) || !text::dist(p1, p2).is_finite() {
            return LineEnd::NotFinite;
        }
        LineEnd::Line(p1, p2)
    }

    /// MEASURED `CircleCmd.execute` (centre and radius): `typed <= 0` ends with "Radius must
    /// be positive"; otherwise the circle lies in the active CPlane at the centre
    /// (`bridge.make_circle(center, radius, cplane)`). The radius-equivalent size modes are
    /// the host's, so the typed value IS the radius (`radius_from(v, "radius")`). OURS: a
    /// circle whose centre, radius or frame is not finite is refused (Python builds a
    /// non-finite curve there), as is a degenerate frame.
    fn circle(&self) -> Result<Payload, String> {
        let (Some(Arg::Point(center)), Some(Arg::Number(radius))) =
            (self.protocol.args.first(), self.protocol.args.get(1))
        else {
            unreachable!("Circle's steps are a point and a distance")
        };
        let radius = *radius;
        if radius <= 0.0 {
            return Err("Radius must be positive".into());
        }
        let finite = |v: &[f64; 3]| v.iter().all(|c| c.is_finite());
        if !radius.is_finite() || !finite(center) || !self.frame.iter().all(finite) {
            return Err("Circle: the circle is not finite".into());
        }
        Ok(Payload::CreateCircle(*center, radius, self.frame))
    }

    /// The single OBJECTS_MULTI set a selection command collected.
    fn object_set(&self) -> Vec<String> {
        match self.protocol.args.first() {
            Some(Arg::Names(names)) => names.clone(),
            _ => unreachable!("a selection command's only step is an object set"),
        }
    }

    fn is_chamfer(&self) -> bool {
        self.command == Some(CommandId::ChamferEdge)
    }

    fn bevel_size(&self) -> f64 {
        match self.protocol.option_value_at(1) {
            Some(Value::Number(v)) if v.is_finite() && *v > 0.0 => *v,
            _ => 1.0,
        }
    }

    fn bevel_trim_and_join(&self) -> bool {
        matches!(self.protocol.option_value_at(12), Some(Value::Bool(true)))
    }

    fn bevel_pending_prompt(&self) -> Option<String> {
        self.bevel.as_ref()?;
        if self.protocol.pending_option_index() == Some(1) {
            let size_prompt = if self.is_chamfer() {
                "Chamfer distance"
            } else {
                "Fillet radius"
            };
            return Some(format!(
                "{size_prompt} <{}>:",
                text::format_g(self.bevel_size())
            ));
        }
        None
    }

    fn bevel_effect(&self) -> Option<BevelEffect> {
        let bevel = self.bevel.as_ref()?;
        let owner = bevel.owner.clone()?;
        if bevel.edges.is_empty() {
            return None;
        }
        Some(BevelEffect {
            owner,
            default_size: self.bevel_size(),
            trim_and_join: self.bevel_trim_and_join(),
            edges: bevel.edges.clone(),
        })
    }

    /// Operand, option, phase and handle-radius policy for FilletEdge / ChamferEdge (#232).
    fn feed_bevel(&mut self, input: Input, ctx: &Context) -> Result<Step, Error> {
        let cmd_name = self.name().to_owned();
        let chamfer = self.is_chamfer();
        let size_word = if chamfer { "distance" } else { "radius" };
        if input == Input::Cancel {
            return Ok(Step {
                message: Some(format!("{cmd_name} cancelled")),
                next: Next::Finish,
                clear_selection: false,
            });
        }
        if let Some(pending_idx) = self.protocol.pending_option_index() {
            return match input {
                Input::Point(_) => Err(Error::Unsupported),
                Input::Enter => {
                    self.protocol.set_pending_option(None);
                    Ok(Step {
                        message: None,
                        next: Next::Continue,
                        clear_selection: false,
                    })
                }
                Input::Text(t) => {
                    let raw = crate::protocol::strip(t);
                    if raw.is_empty() {
                        self.protocol.set_pending_option(None);
                        return Ok(Step {
                            message: None,
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    match text::parse_number(raw, ctx.model_unit) {
                        Err(msg) => Ok(Step {
                            message: Some(msg),
                            next: Next::Continue,
                            clear_selection: false,
                        }),
                        Ok(val) => {
                            self.protocol.set_pending_option(None);
                            Ok(self.apply_bevel_size(pending_idx, val, &cmd_name, size_word))
                        }
                    }
                }
                Input::Cancel => unreachable!("handled above"),
            };
        }
        match input {
            Input::Point([edge_id_f, op_f, val]) => {
                if !edge_id_f.is_finite()
                    || edge_id_f < 1.0
                    || edge_id_f.fract() != 0.0
                    || edge_id_f > 9_007_199_254_740_992.0
                {
                    return Err(Error::Malformed);
                }
                let edge_id = edge_id_f as u64;
                let incoming_owner = ctx.selection.first().ok_or(Error::Malformed)?;
                let default_size = self.bevel_size();
                let Some(bevel) = self.bevel.as_mut() else {
                    return Err(Error::Malformed);
                };
                if op_f == 1.0 {
                    if bevel.phase != BevelPhase::SelectEdges {
                        return Ok(Step {
                            message: Some(format!(
                                "{cmd_name}: choose SelectEdges before changing edge selection"
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    if let Some(ref existing) = bevel.owner {
                        if existing != incoming_owner {
                            return Ok(Step {
                                message: Some(format!(
                                    "{cmd_name}: edge {edge_id} belongs to {incoming_owner}, but the first edge belongs to {existing}"
                                )),
                                next: Next::Continue,
                                clear_selection: false,
                            });
                        }
                    } else {
                        bevel.owner = Some(incoming_owner.clone());
                    }
                    if !bevel.edges.iter().any(|(id, _, _)| *id == edge_id) {
                        bevel.edges.push((edge_id, default_size, default_size));
                    }
                    return Ok(Step {
                        message: Some(format!(
                            "{} edge(s) selected -- press Enter when done",
                            bevel.edges.len()
                        )),
                        next: Next::Continue,
                        clear_selection: false,
                    });
                }
                if op_f == -1.0 {
                    if bevel.phase != BevelPhase::SelectEdges {
                        return Ok(Step {
                            message: Some(format!(
                                "{cmd_name}: choose SelectEdges before changing edge selection"
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    if let Some(ref existing) = bevel.owner {
                        if existing != incoming_owner {
                            return Ok(Step {
                                message: Some(format!(
                                    "{cmd_name}: edge {edge_id} belongs to {incoming_owner}, but the first edge belongs to {existing}"
                                )),
                                next: Next::Continue,
                                clear_selection: false,
                            });
                        }
                    }
                    let Some(pos) = bevel.edges.iter().position(|(id, _, _)| *id == edge_id) else {
                        return Ok(Step {
                            message: Some("that edge is not selected".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    };
                    bevel.edges.remove(pos);
                    return Ok(Step {
                        message: Some(format!(
                            "{} edge(s) selected -- press Enter when done",
                            bevel.edges.len()
                        )),
                        next: Next::Continue,
                        clear_selection: false,
                    });
                }
                if op_f == 2.0 || op_f == 3.0 || op_f == 4.0 || op_f == 5.0 || op_f == 6.0 {
                    let owner_matches = bevel.owner.as_deref() == Some(incoming_owner.as_str());
                    let Some(entry) = bevel.edges.iter_mut().find(|(id, _, _)| *id == edge_id)
                    else {
                        return Ok(Step {
                            message: Some(format!("{cmd_name}: handle is not on a selected edge")),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    };
                    if !owner_matches {
                        return Ok(Step {
                            message: Some(format!("{cmd_name}: handle is not on a selected edge")),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    if (op_f == 3.0 || op_f == 4.0)
                        && (bevel.phase != BevelPhase::EditHandles || chamfer)
                    {
                        return Ok(Step {
                            message: Some(format!(
                                "{cmd_name}: handle does not belong to the current phase"
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    if !val.is_finite() || val <= 0.0 {
                        return Ok(Step {
                            message: Some(format!(
                                "{cmd_name}: the {size_word} must be finite and positive"
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    if op_f == 2.0 {
                        entry.1 = val;
                        entry.2 = val;
                    } else if op_f == 3.0 || op_f == 5.0 {
                        entry.1 = val;
                    } else {
                        entry.2 = val;
                    }
                    return Ok(Step {
                        message: Some(format!("{cmd_name}: {size_word} {}", text::format_g(val))),
                        next: Next::Continue,
                        clear_selection: false,
                    });
                }
                Err(Error::Unsupported)
            }
            Input::Enter => Ok(self.bevel_enter(&cmd_name, size_word)),
            Input::Text(t) => {
                let raw = crate::protocol::strip(t);
                if raw.is_empty() {
                    return Ok(self.bevel_enter(&cmd_name, size_word));
                }
                match self.protocol.match_option(raw) {
                    Match::None => Ok(Step {
                        message: Some(format!(
                            "{cmd_name}: select an edge in the viewport; whole-object and point input are not accepted"
                        )),
                        next: Next::Continue,
                        clear_selection: false,
                    }),
                    Match::Message(msg) => Ok(Step {
                        message: Some(msg),
                        next: Next::Continue,
                        clear_selection: false,
                    }),
                    Match::Branch(i) => {
                        let opt_name = self
                            .protocol
                            .option_spec(i)
                            .map(|o| o.name.as_str())
                            .unwrap_or("");
                        if BEVEL_HOST_OPTIONS.contains(&opt_name) {
                            return Err(Error::Unsupported);
                        }
                        if opt_name == "SelectEdges" {
                            if let Some(bevel) = self.bevel.as_mut() {
                                bevel.phase = BevelPhase::SelectEdges;
                            }
                            self.protocol.step_index = 0;
                            return Ok(Step {
                                message: Some("Select more edges. Press Enter when done.".into()),
                                next: Next::Continue,
                                clear_selection: false,
                            });
                        }
                        Ok(Step {
                            message: Some(format!("{cmd_name}: {opt_name} is not implemented yet")),
                            next: Next::Continue,
                            clear_selection: false,
                        })
                    }
                    Match::NeedsValue(i) => {
                        let opt_name = self
                            .protocol
                            .option_spec(i)
                            .map(|o| o.name.as_str())
                            .unwrap_or("");
                        if BEVEL_HOST_OPTIONS.contains(&opt_name) {
                            return Err(Error::Unsupported);
                        }
                        self.protocol.set_pending_option(Some(i));
                        Ok(Step {
                            message: None,
                            next: Next::Continue,
                            clear_selection: false,
                        })
                    }
                    Match::Set(i, val) => {
                        let opt_name = self
                            .protocol
                            .option_spec(i)
                            .map(|o| o.name.as_str())
                            .unwrap_or("");
                        if BEVEL_HOST_OPTIONS.contains(&opt_name) {
                            return Err(Error::Unsupported);
                        }
                        if i == 1 {
                            if let Value::Number(v) = val {
                                return Ok(self.apply_bevel_size(i, v, &cmd_name, size_word));
                            }
                        }
                        self.protocol.set_option_value(i, Some(val));
                        Ok(Step {
                            message: Some(format!(
                                "{cmd_name}: {}",
                                self.protocol.format_option_at(i)
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        })
                    }
                }
            }
            Input::Cancel => unreachable!("handled above"),
        }
    }

    fn apply_bevel_size(
        &mut self,
        option_index: usize,
        val: f64,
        cmd_name: &str,
        size_word: &str,
    ) -> Step {
        if !val.is_finite() || val <= 0.0 {
            let default = self
                .protocol
                .option_spec(option_index)
                .and_then(|o| o.default.clone());
            self.protocol.set_option_value(option_index, default);
            return Step {
                message: Some(format!(
                    "{cmd_name}: the {size_word} must be positive and finite (got {})",
                    text::format_g(val)
                )),
                next: Next::Continue,
                clear_selection: false,
            };
        }
        self.protocol
            .set_option_value(option_index, Some(Value::Number(val)));
        Step {
            message: Some(format!(
                "{cmd_name}: next edge {size_word} {}",
                text::format_g(val)
            )),
            next: Next::Continue,
            clear_selection: false,
        }
    }

    fn bevel_enter(&mut self, cmd_name: &str, size_word: &str) -> Step {
        let Some(bevel) = self.bevel.as_mut() else {
            return Step {
                message: None,
                next: Next::Finish,
                clear_selection: false,
            };
        };
        match bevel.phase {
            BevelPhase::SelectEdges => {
                if bevel.edges.is_empty() {
                    return Step {
                        message: Some(format!("{cmd_name}: no edges selected")),
                        next: Next::Continue,
                        clear_selection: false,
                    };
                }
                bevel.phase = BevelPhase::EditHandles;
                self.protocol.step_index = 1;
                Step {
                    message: Some(format!(
                        "Edit {size_word} handles, then press Enter to accept"
                    )),
                    next: Next::Continue,
                    clear_selection: false,
                }
            }
            BevelPhase::EditHandles => {
                if bevel.edges.is_empty() || bevel.owner.is_none() {
                    return Step {
                        message: Some(format!("{cmd_name}: no edges selected -- nothing changed")),
                        next: Next::Finish,
                        clear_selection: false,
                    };
                }
                Step {
                    message: None,
                    next: Next::Execute,
                    clear_selection: false,
                }
            }
        }
    }

    fn admit(&self, request: u64, revision: u64) -> Result<(), Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if request == 0 {
            return Err(Error::Malformed);
        }
        if request == self.last_request {
            return Err(Error::Duplicate);
        }
        if request < self.last_request {
            return Err(Error::OutOfOrder);
        }
        if let State::Awaiting(_) = self.state {
            return Err(Error::Busy);
        }
        if revision < self.revision {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Feed one normalized input. Returns the next session and its reply; the
    /// caller publishes the session only if it delivers the reply.
    pub fn feed(
        &self,
        request: u64,
        revision: u64,
        input: Input,
        ctx: &Context,
    ) -> Result<(Self, Reply), Error> {
        self.admit(request, revision)?;
        match input {
            Input::Point(p) if !p.iter().all(|v| v.is_finite()) => return Err(Error::Malformed),
            Input::Text(t) if t.len() > MAX_TEXT || t.contains('\0') => {
                return Err(Error::Malformed)
            }
            _ => {}
        }
        let mut next = Self {
            last_request: request,
            revision,
            normal: ctx.cplane.z,
            frame: [ctx.cplane.x, ctx.cplane.y],
            ..self.clone()
        };
        if next.bevel.is_some() {
            let step = next.feed_bevel(input, ctx)?;
            return Ok(next.after(request, step));
        }
        if let Some(hosted) = self.host_options() {
            if let Input::Text(t) = input {
                // MEASURED `CircleCmd._feed`: a bare "diameter"/"radius" sets the size mode
                // before any option matching; that mode is the host's.
                let word = crate::protocol::strip(t).to_lowercase();
                if self.command == Some(CommandId::Circle)
                    && (word == "diameter" || word == "radius")
                {
                    return Err(Error::Unsupported);
                }
                if let Some(option) = self.protocol.peek_option(t, ctx) {
                    if hosted.contains(&option) {
                        return Err(Error::Unsupported); // the host's compatibility path
                    }
                    // MEASURED (research_all_13 #021): Circle Orientation belongs at the
                    // Radius prompt (step 1, after the center is picked). Hand off to the
                    // host at the radius step; before the center, answer natively as
                    // Python's `CircleCmd.on_mode` does.
                    if self.command == Some(CommandId::Circle) && option == "Orientation" {
                        if self.protocol.step_index == 1 {
                            return Err(Error::Unsupported);
                        }
                        let step = Step {
                            message: Some(
                                "Circle: Orientation is chosen at the Radius prompt (pick the center first)"
                                    .into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                }
            }
            if self.awaiting_second && input != Input::Cancel {
                let step = next.second_reference(input, ctx);
                return Ok(next.after(request, step));
            }
            // MEASURED `_ScaleBase._enter_default`: Enter at the factor step takes the
            // session's last typed factor, which the host owns.
            let blank = matches!(input, Input::Enter)
                || matches!(input, Input::Text(t) if crate::protocol::strip(t).is_empty());
            if self.command == Some(CommandId::Scale) && self.protocol.step_index == 2 && blank {
                return Err(Error::Unsupported);
            }
        }
        if self.command == Some(CommandId::Copy)
            && self.protocol.step_index == 2
            && input != Input::Cancel
        {
            let step = next.copy_to(input, ctx);
            return Ok(next.after(request, step));
        }
        let step = match input {
            Input::Cancel => Step {
                message: Some(format!("{} cancelled", self.name())),
                next: Next::Finish,
                clear_selection: false,
            },
            Input::Enter => next.protocol.feed_text("", ctx),
            Input::Text(t) => match self.host_mode(t, ctx) {
                // The host performs this mode: refuse before the start point (nothing
                // changes) so it runs its compatibility path; afterwards answer exactly
                // as Python's `on_mode` does.
                Some(_) if self.protocol.args.is_empty() => return Err(Error::Unsupported),
                Some(mode) => Step {
                    message: Some(format!("Line: {mode} is chosen before the start point")),
                    next: Next::Continue,
                    clear_selection: false,
                },
                None => next.protocol.feed_text(t, ctx),
            },
            Input::Point(p) => next.protocol.feed_point(p).ok_or(Error::Unsupported)?,
        };
        Ok(next.after(request, step))
    }

    /// The options the host performs (`Unsupported`, nothing changed), per command.
    fn host_options(&self) -> Option<&'static [&'static str]> {
        Some(match self.command? {
            CommandId::Move => &["Normal"],
            CommandId::Copy => &[
                "Vertical",
                "InPlace",
                "FromLastPoint",
                "UseLastDistance",
                "UseLastDirection",
            ],
            CommandId::Rotate => &["Copy", "UseLastCenter"],
            CommandId::Scale => &["Copy", "Rigid"],
            CommandId::Mirror => &["3Point", "Copy", "XAxis", "YAxis", "ZAxis", "Object"],
            CommandId::Circle => &CIRCLE_HOST_OPTIONS,
            _ => return None,
        })
    }

    /// The Line mode `text` selects when the host, not this crate, performs it.
    fn host_mode(&self, text: &str, ctx: &Context) -> Option<&'static str> {
        if self.command != Some(CommandId::Line) {
            return None;
        }
        let mode = self.protocol.peek_mode(text, ctx)?;
        LINE_HOST_MODES.iter().copied().find(|m| *m == mode)
    }

    /// A native executor takes exclusive charge of the pending effect before
    /// touching the document, so a repeated or stale delivery is refused BEFORE
    /// any publication rather than detected after it. Returns the session's own
    /// copy of the effect (never caller-supplied values). `revision` is the
    /// host's current document revision and must equal the effect's base.
    /// Refusals change nothing; the effect stays pending for `resolve`.
    pub fn claim(&self, request: u64, effect: u64, revision: u64) -> Result<(Self, Effect), Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                Error::Duplicate
            } else {
                Error::Stale
            });
        }
        if self.claimed {
            return Err(Error::Duplicate);
        }
        if revision != pending.base_revision {
            return Err(Error::Stale);
        }
        let next = Self {
            claimed: true,
            ..self.clone()
        };
        Ok((next, pending))
    }

    pub fn claimed(&self) -> bool {
        self.claimed
    }

    /// The object names of the pending DELETE_OBJECTS effect `{request, effect}`
    /// (empty for an effect that carries none). Read-only; refusals as `resolve`.
    pub fn effect_names(&self, request: u64, effect: u64) -> Result<&[String], Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        Ok(match &pending.payload {
            Payload::DeleteObjects(names)
            | Payload::HideObjects(names)
            | Payload::LockObjects(names)
            | Payload::TranslateObjects(names, _)
            | Payload::CopyObjects(names, _)
            | Payload::TransformObjects(names, ..)
            | Payload::CopyTransformed(names, _) => names,
            Payload::FilletEdges(b) | Payload::ChamferEdges(b) => std::slice::from_ref(&b.owner),
            _ => &[],
        })
    }

    /// The points of the pending effect `{request, effect}`: CREATE_POINT's location,
    /// CREATE_LINE's start and end, none otherwise. Read-only; refusals as `resolve`.
    pub fn effect_points(&self, request: u64, effect: u64) -> Result<Vec<[f64; 3]>, Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        Ok(match pending.payload {
            Payload::CreatePoint(p) => vec![p],
            Payload::CreateLine(start, end) => vec![start, end],
            Payload::CopyObjects(_, ref vectors) => vectors.clone(),
            Payload::TransformObjects(_, m, ref defining) => {
                m.iter().chain(defining.iter()).copied().collect()
            }
            Payload::CopyTransformed(_, m) => m.to_vec(),
            Payload::CreateCircle(center, radius, [x, y]) => {
                vec![center, x, y, [radius, 0.0, 0.0]]
            }
            Payload::FilletEdges(ref b) | Payload::ChamferEdges(ref b) => {
                let mut pts = Vec::with_capacity(1 + b.edges.len());
                pts.push(b.summary_point());
                for &(edge_id, r0, r1) in &b.edges {
                    pts.push([edge_id as f64, r0, r1]);
                }
                pts
            }
            _ => Vec::new(),
        })
    }

    /// Accept the host's outcome for the pending effect.
    pub fn resolve(
        &self,
        request: u64,
        effect: u64,
        outcome: Outcome,
    ) -> Result<(Self, Reply), Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != 0 && effect < pending.id {
            return Err(Error::Duplicate);
        }
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        let mut next = Self {
            state: State::Finished,
            ..self.clone()
        };
        let creates = matches!(
            pending.kind(),
            EffectKind::CreatePoint | EffectKind::CreateLine | EffectKind::CreateCircle
        );
        let (transition, message) = match (&pending.payload, outcome) {
            (
                Payload::FilletEdges(b) | Payload::ChamferEdges(b),
                Outcome::Applied { revision, text },
            ) => {
                if revision <= pending.base_revision || !valid_text(text) || text.is_empty() {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let chamfer = matches!(pending.payload, Payload::ChamferEdges(_));
                let past = if chamfer { "Chamfered" } else { "Filleted" };
                let size_word = if chamfer { "distance" } else { "radius" };
                let size_text = bevel_size_text(&b.edges, b.default_size);
                (
                    Transition::Done,
                    format!(
                        "{past} {} edge(s) of {} at {size_word} {size_text}: {text}",
                        b.edges.len(),
                        b.owner
                    ),
                )
            }
            (
                Payload::FilletEdges(b) | Payload::ChamferEdges(b),
                Outcome::Failed { revision, reason },
            ) => {
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(Error::Malformed);
                }
                let chamfer = matches!(pending.payload, Payload::ChamferEdges(_));
                let verb = if chamfer { "chamfer" } else { "fillet" };
                let size_word = if chamfer { "distance" } else { "radius" };
                let size_text = bevel_size_text(&b.edges, b.default_size);
                let why = if reason.is_empty() {
                    "the kernel declined"
                } else {
                    reason
                };
                (
                    Transition::Failed,
                    format!(
                        "{}: unable to {verb} {} at {size_word} {size_text} -- {why}. Nothing was changed.",
                        self.name(),
                        b.owner
                    ),
                )
            }
            (_, Outcome::Applied { revision, text })
                if matches!(
                    pending.kind(),
                    EffectKind::CopyObjects | EffectKind::CopyTransformed
                ) =>
            {
                let (names, sets) = match &pending.payload {
                    Payload::CopyObjects(names, vectors) => (names, vectors.len()),
                    Payload::CopyTransformed(names, _) => (names, 1),
                    _ => unreachable!("kind matches payload"),
                };
                // Text: the created display names, ", "-separated (MEASURED message).
                let made = if text.is_empty() {
                    0
                } else {
                    text.split(", ").count()
                };
                let coherent = if made == 0 {
                    revision == pending.base_revision
                } else {
                    revision > pending.base_revision
                };
                if !valid_text(text)
                    || text.split(", ").any(str::is_empty) && made != 0
                    || made > names.len() * sets
                    || !coherent
                {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let verb = if pending.kind() == EffectKind::CopyTransformed {
                    "Mirrored" // MEASURED `_TransformCmd._commit` with Copy (Mirror's verb)
                } else {
                    "Created"
                };
                (Transition::Done, format!("{verb} {made} copy(ies): {text}"))
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::DeleteObjects =>
            {
                let Payload::DeleteObjects(names) = &pending.payload else {
                    unreachable!("kind matches payload")
                };
                let removed = canonical_count(text).ok_or(Error::Malformed)?;
                // Exactly one publication when anything was removed; none otherwise.
                let coherent = if removed == 0 {
                    revision == pending.base_revision
                } else {
                    revision > pending.base_revision
                };
                if removed > names.len() || !coherent {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                (Transition::Done, format!("Deleted {removed} object(s)"))
            }
            (_, Outcome::Applied { revision, text }) if pending.kind().sets_mode() => {
                // Attribute edits are journalled and published by the next observed
                // capture, so the revision may stay; a count bounds a named set.
                let changed = canonical_count(text).ok_or(Error::Malformed)?;
                let bound = match &pending.payload {
                    Payload::HideObjects(names)
                    | Payload::LockObjects(names)
                    | Payload::TranslateObjects(names, _)
                    | Payload::TransformObjects(names, ..) => names.len(),
                    _ => usize::MAX,
                };
                if changed > bound || revision < pending.base_revision {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let message = match self.command {
                    // MEASURED `_TransformCmd._commit`: "<verb> <n> object(s)".
                    Some(CommandId::Rotate) => format!("Rotated {changed} object(s)"),
                    Some(CommandId::Scale) => format!("Scaled {changed} object(s)"),
                    _ => mode_message(pending.kind(), changed),
                };
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text }) => {
                // A document creation publishes exactly once: the revision advances.
                let advanced = if creates {
                    revision > pending.base_revision
                } else {
                    revision >= pending.base_revision
                };
                if !advanced || !valid_text(text) || (creates && text.is_empty()) {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let message = if let Payload::CreateCircle(_, radius, _) = pending.payload {
                    // MEASURED `CircleCmd.execute`: f"Created {name} (r={radius:g})".
                    format!("Created {text} (r={})", text::format_g(radius))
                } else if creates {
                    format!("Created {text}")
                } else {
                    text.to_owned()
                };
                (Transition::Done, message)
            }
            (_, Outcome::Failed { revision, reason }) => {
                // No partial publication: a failed effect leaves the base revision.
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(Error::Malformed);
                }
                let reason = if reason.is_empty() {
                    "the document refused the change"
                } else {
                    reason
                };
                (Transition::Failed, format!("Error: {reason}"))
            }
            (_, Outcome::Cancelled { revision }) => {
                if revision != pending.base_revision {
                    return Err(Error::Malformed);
                }
                (Transition::Cancelled, format!("{} cancelled", self.name()))
            }
        };
        let reply = next.reply(pending.request, transition, Some(message), false);
        Ok((next, reply))
    }
}

impl EffectKind {
    /// The four visibility effects: an object `Mode` attribute change.
    pub fn sets_mode(self) -> bool {
        matches!(
            self,
            Self::HideObjects
                | Self::LockObjects
                | Self::ShowHidden
                | Self::UnlockLocked
                | Self::TranslateObjects
                | Self::TransformObjects
        )
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `cplane.dot` / `cplane.cross`, same evaluation order.
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `commands._rotation_m3` (Rodrigues), same evaluation order.
fn rotation(axis: [f64; 3], angle: f64) -> [[f64; 3]; 3] {
    let [x, y, z] = axis;
    let (c, s) = (angle.cos(), angle.sin());
    let k = 1.0 - c;
    [
        [c + x * x * k, x * y * k - z * s, x * z * k + y * s],
        [y * x * k + z * s, c + y * y * k, y * z * k - x * s],
        [z * x * k - y * s, z * y * k + x * s, c + z * z * k],
    ]
}

/// `commands._affine`: x -> m3 (x - origin) + origin, as matrix COLUMNS. The translation is
/// Python's `o[r] - sum(m3[r][c] * o[c])` (an int-0-started sum, so `0.0 + ...`).
fn affine(m3: [[f64; 3]; 3], o: [f64; 3]) -> [[f64; 3]; 4] {
    let mut columns = [[0.0; 3]; 4];
    for r in 0..3 {
        for c in 0..3 {
            columns[c][r] = m3[r][c];
        }
        columns[3][r] = o[r] - (0.0 + m3[r][0] * o[0] + m3[r][1] * o[1] + m3[r][2] * o[2]);
    }
    columns
}

/// openNURBS `ON_Xform::ScaleTransformation(fixed_point, f)` (`r3.Transform.Scale`):
/// t1 * s * t0 with `operator*`'s exact four-term sums, as COLUMNS.
fn scaling(p: [f64; 3], f: f64) -> [[f64; 3]; 4] {
    let mut s = [[0.0; 4]; 4];
    for (i, row) in s.iter_mut().enumerate() {
        row[i] = if i < 3 { f } else { 1.0 };
    }
    let mut columns = [[0.0; 3]; 4];
    if p != [0.0; 3] {
        let translation = |d: f64| {
            let mut t = [[0.0; 4]; 4];
            for (i, row) in t.iter_mut().enumerate() {
                row[i] = 1.0;
                if i < 3 {
                    row[3] = d * p[i];
                }
            }
            t
        };
        let times = |a: &[[f64; 4]; 4], b: &[[f64; 4]; 4]| {
            let mut m = [[0.0; 4]; 4];
            for (i, row) in m.iter_mut().enumerate() {
                for (j, v) in row.iter_mut().enumerate() {
                    *v = a[i][0] * b[0][j]
                        + a[i][1] * b[1][j]
                        + a[i][2] * b[2][j]
                        + a[i][3] * b[3][j];
                }
            }
            m
        };
        s = times(&times(&translation(1.0), &s), &translation(-1.0));
    }
    for (c, column) in columns.iter_mut().enumerate() {
        for r in 0..3 {
            column[r] = s[r][c];
        }
    }
    columns
}

/// MEASURED `LineCmd.on_mode`: the Line modes the host performs (its compatibility
/// path) when chosen before the start point.
pub const LINE_HOST_MODES: [&str; 8] = [
    "Normal",
    "Vertical",
    "Angled",
    "FourPoint",
    "Bisector",
    "Perpendicular",
    "Tangent",
    "Extension",
];

/// MEASURED `CircleCmd`: the options the host performs (its compatibility path) at any
/// step: Deformable (Python stores it and still draws the exact circle), the 2Point,
/// 3Point, AroundCurve, FitPoints, Tangent and Vertical constructions, and the
/// radius-equivalent size options. `Orientation` is handed off at the Radius step only.
pub const CIRCLE_HOST_OPTIONS: [&str; 10] = [
    "Deformable",
    "2Point",
    "3Point",
    "AroundCurve",
    "FitPoints",
    "Tangent",
    "Vertical",
    "Radius/Diameter",
    "Circumference",
    "Area",
];

/// MEASURED `_EdgeBevelCmd`: options the host compatibility path performs (`Unsupported`,
/// nothing changed) because they require interactive host sub-modes or OCCT face/chain/recipe
/// queries.
pub const BEVEL_HOST_OPTIONS: [&str; 9] = [
    "ChainEdges",
    "AutoChain",
    "ChainContinuity",
    "Direction",
    "AngleTolerance",
    "GapTolerance",
    "FaceEdges",
    "PreviousEdgeSelection",
    "Edit",
];

fn bevel_size_text(edges: &[(u64, f64, f64)], default_size: f64) -> String {
    let mut min_r = f64::INFINITY;
    let mut max_r = f64::NEG_INFINITY;
    for &(_, r0, r1) in edges {
        if r0 < min_r {
            min_r = r0;
        }
        if r1 < min_r {
            min_r = r1;
        }
        if r0 > max_r {
            max_r = r0;
        }
        if r1 > max_r {
            max_r = r1;
        }
    }
    if !min_r.is_finite() || !max_r.is_finite() {
        return text::format_g(default_size);
    }
    if min_r == max_r {
        text::format_g(min_r)
    } else {
        format!("{}..{}", text::format_g(min_r), text::format_g(max_r))
    }
}

enum LineEnd {
    Line([f64; 3], [f64; 3]),
    ZeroLength,
    NotFinite,
}

/// MEASURED (Research13 #160, #161, #181): Hide/Lock are silent; Show/Unlock count.
fn mode_message(kind: EffectKind, count: usize) -> String {
    let counted = |verb: &str, noun: &str| match count {
        1 => format!("{verb} one {noun}."),
        n => format!("{verb} {n} {noun}s."),
    };
    match kind {
        EffectKind::ShowHidden if count == 0 => "No objects are hidden.".into(),
        EffectKind::ShowHidden => counted("Showing", "hidden object"),
        EffectKind::UnlockLocked if count == 0 => "No objects are locked.".into(),
        EffectKind::UnlockLocked => counted("Unlocking", "object"),
        // MEASURED: MoveCmd.execute.
        EffectKind::TranslateObjects => format!("Moved {count} object(s)"),
        _ => String::new(),
    }
}

/// A decimal count with no sign, padding or leading zero ("0" itself allowed).
fn canonical_count(text: &str) -> Option<usize> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.contains('\0')
}
