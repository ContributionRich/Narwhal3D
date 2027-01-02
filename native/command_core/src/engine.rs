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
use crate::arc_blend;
use crate::array;
use crate::array_linear;
use crate::array_polar;
use crate::convert_to_single_spans;
use crate::crv_deviation;
use crate::curvature;
use crate::curve_cmds;
use crate::divide;
use crate::ellipse;
use crate::evaluate_uv_pt::{self, EvaluateUvPtOptions, EvaluateUvPtRequest};
use crate::extend;
use crate::extrude;
use crate::fillet;
use crate::join;
use crate::make_nonperiodic;
use crate::make_periodic;
use crate::make_uniform;
use crate::offset;
use crate::pipe;
use crate::polygon::{self, PolygonState};
use crate::protocol::{
    strip, Arg, CPlane, Context, Descriptor, ModeSwitch, Next, OptionEvent, OptionHit, OptionKind,
    OptionSpec, Protocol, Step, StepKind, Value,
};
use crate::rectangle::{self, RectangleState};
use crate::revolve;
use crate::split;
use crate::surface_cmds;
use crate::text;
use crate::trim;
use narwhal_pure_core::bevel_options;
use narwhal_pure_core::detmath::DetMath;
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
    FilletEdge = 24,
    ChamferEdge = 25,
    ExtrudeCrv = 18,
    Loft = 23,
    Polygon = 19,
    BooleanUnion = 20,
    BooleanDifference = 21,
    BooleanIntersection = 22,
    Box = 14,
    Cylinder = 15,
    Arc = 16,
    Ellipse = 17,
    Rectangle = 26,
    /// #713: the planar-surface twin of `Rectangle` (the same corner machine).
    Plane = 27,
    Polyline = 39,
    /// #231: exact constant, tapered, thick or station-radius pipes along rail curves.
    Pipe = 28,
    /// #52: an exact surface of revolution of a profile curve about an axis.
    Revolve = 29,
    /// #006: the rectangular X x Y x Z array in the active CPlane.
    Array = 30,
    /// #705: copies about the active CPlane normal.
    ArrayPolar = 31,
    /// Points along curves, or the curves split, at exact stations.
    Divide = 32,
    /// Curves lengthened to boundaries, by a length or dynamically, exactly.
    Extend = 33,
    Split = 34,
    /// Copies along one reference vector (`ArrayLinear`).
    ArrayLinear = 35,
    /// `Scale2D`: Scale's protocol, uniform in the active CPlane's x and y only.
    Scale2D = 36,
    /// `Scale1D`: scaling along one direction (reference points, or a factor then a direction).
    Scale1D = 37,
    /// `Rotate3D`: rotation about an axis through two picked points.
    Rotate3D = 38,
    /// `Trim` (curves): remove the picked part of a curve between its crossings with cutting
    /// curves; each pick trims and the command continues.
    Trim = 43,
    /// `Offset`: one curve offset to a picked side by Distance.
    Offset = 44,
    /// #978: exact curve/surface curvature evaluation and MarkCurvature.
    Curvature = 45,
    /// Report minimum and maximum deviation between two curves, with markers.
    CrvDeviation = 46,
    /// `Orient`: two reference points onto two target points (Scale No/1D/3D).
    Orient = 71,
    /// `Orient3Pt`: a reference frame of three points onto a target frame.
    Orient3Pt = 72,
    /// `ArcBlend`: a two-arc blend between two curve ends (NEW: no compatibility twin).
    ArcBlend = 73,
    /// #1287: split multi-span NURBS curves into exact single-span Beziers.
    ConvertToSingleSpans = 93,
    Join = 42,
    /// `Fillet` (curves): a tangent arc of a radius between two curves, trimming them.
    Fillet = 40,
    Sphere = 47,
    Cone = 48,
    Torus = 49,
    Ellipsoid = 50,
    TruncatedCone = 51,
    Pyramid = 52,
    TruncatedPyramid = 53,
    Tube = 54,
    /// `Chamfer` (curves): a straight line cutting the corner between two curves.
    Chamfer = 41,
    PlanarSrf = 57,
    EdgeSrf = 58,
    Cap = 59,
    ExtrudeSrf = 60,
    ExtrudeCrvToPoint = 61,
    ExtrudeCrvTapered = 62,
    Sweep1 = 63,
    OffsetSrf = 64,
    Shell = 65,
    SrfPt = 66,
    DupEdge = 67,
    DupBorder = 68,
    /// #979: surface `(u, v)` inverse evaluation at a picked location.
    EvaluateUVPt = 91,
    Curve = 84,
    CurveThroughPt = 85,
    CurveThroughPolyline = 86,
    ExtractWireframe = 87,
    Catenary = 88,
    Conic = 89,
    CurveThroughSrfControlPt = 90,
    MoveFace = 55,
    MoveEdge = 56,
    Sweep2 = 69,
    /// The unified Extrude: curves and surfaces, straight or tapered, with the
    /// popup's parameters planned by `narwhal_pure_core::extrude_plan`.
    Extrude = 92,
    /// #1223: a mesh sphere from centre and radius with vertical/around counts.
    MeshSphere = 94,
    /// #1207: a periodic curve as a clamped curve of the same shape.
    MakeNonPeriodic = 95,
    /// #1288: make a closed non-periodic NURBS curve periodic, same shape.
    MakePeriodic = 96,
    /// #1222: a quad mesh box with typed face counts.
    MeshBox = 97,
    /// #1486: a closed mesh ellipsoid from its centre and three axes.
    MeshEllipsoid = 305,
    /// #1487: a closed mesh truncated cone from its base and top circles.
    MeshTruncatedCone = 306,
    /// #91: a curve with uniform knots and the same control points.
    MakeUniform = 98,
    /// OURS: the exact pieces of solids split by cutters (their difference and their
    /// common part, each separated into solids).
    BooleanSplit = 99,
    /// OURS: the closed solids that surfaces and polysurfaces enclose.
    CreateSolid = 102,
    /// OURS: objects placed rigidly on a surface at a picked point, framed by the exact
    /// surface point, outward normal and U direction there.
    OrientOnSrf = 100,
    /// OURS: points copied to their exact closest points on a surface or polysurface;
    /// curves are refused until an exact pull exists.
    Pull = 101,
    /// OURS: one point at the exact closest location on the selected points, curves,
    /// surfaces or polysurfaces to a picked point, with the distance reported.
    ClosestPt = 120,
    /// OURS: a curve on a surface offset exactly along the surface normal, only where an
    /// exact result exists (planes, cylinders, spheres); other surfaces are refused.
    OffsetNormal = 121,
    /// #1216: a planar surface extruded to an apex point (exact cone/pyramid solid).
    ExtrudeSrfToPoint = 145,
    /// #1375: a planar surface translated along a path curve into an exact solid.
    ExtrudeSrfAlongCrv = 146,
    /// #1218: a slab solid of a typed width and height beside a planar polyline.
    Slab = 147,
    /// #1413: an exact NURBS blend surface between two surface edges.
    BlendSrf = 215,
    /// #1414: an untrimmed surface edge matched exactly to another surface edge.
    MatchSrf = 216,
    /// #1382: solids cut by a curve swept through them.
    WireCut = 217,
}

impl CommandId {
    /// `_ScaleBase`'s commands: a factor or two reference points, the sticky Enter
    /// factor, a number-or-point second reference, and `Rigid`.
    pub(crate) fn is_scale_family(self) -> bool {
        matches!(self, Self::Scale | Self::Scale2D | Self::Scale1D)
    }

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
            24 => Some(Self::FilletEdge),
            25 => Some(Self::ChamferEdge),
            18 => Some(Self::ExtrudeCrv),
            23 => Some(Self::Loft),
            19 => Some(Self::Polygon),
            20 => Some(Self::BooleanUnion),
            21 => Some(Self::BooleanDifference),
            22 => Some(Self::BooleanIntersection),
            14 => Some(Self::Box),
            15 => Some(Self::Cylinder),
            16 => Some(Self::Arc),
            17 => Some(Self::Ellipse),
            26 => Some(Self::Rectangle),
            27 => Some(Self::Plane),
            39 => Some(Self::Polyline),
            28 => Some(Self::Pipe),
            29 => Some(Self::Revolve),
            30 => Some(Self::Array),
            31 => Some(Self::ArrayPolar),
            32 => Some(Self::Divide),
            33 => Some(Self::Extend),
            34 => Some(Self::Split),
            35 => Some(Self::ArrayLinear),
            36 => Some(Self::Scale2D),
            37 => Some(Self::Scale1D),
            38 => Some(Self::Rotate3D),
            40 => Some(Self::Fillet),
            41 => Some(Self::Chamfer),
            43 => Some(Self::Trim),
            44 => Some(Self::Offset),
            45 => Some(Self::Curvature),
            46 => Some(Self::CrvDeviation),
            73 => Some(Self::ArcBlend),
            93 => Some(Self::ConvertToSingleSpans),
            57 => Some(Self::PlanarSrf),
            58 => Some(Self::EdgeSrf),
            59 => Some(Self::Cap),
            60 => Some(Self::ExtrudeSrf),
            61 => Some(Self::ExtrudeCrvToPoint),
            62 => Some(Self::ExtrudeCrvTapered),
            63 => Some(Self::Sweep1),
            64 => Some(Self::OffsetSrf),
            65 => Some(Self::Shell),
            66 => Some(Self::SrfPt),
            67 => Some(Self::DupEdge),
            68 => Some(Self::DupBorder),
            84 => Some(Self::Curve),
            85 => Some(Self::CurveThroughPt),
            86 => Some(Self::CurveThroughPolyline),
            87 => Some(Self::ExtractWireframe),
            88 => Some(Self::Catenary),
            89 => Some(Self::Conic),
            90 => Some(Self::CurveThroughSrfControlPt),
            55 => Some(Self::MoveFace),
            56 => Some(Self::MoveEdge),
            69 => Some(Self::Sweep2),
            71 => Some(Self::Orient),
            72 => Some(Self::Orient3Pt),
            42 => Some(Self::Join),
            47 => Some(Self::Sphere),
            48 => Some(Self::Cone),
            49 => Some(Self::Torus),
            50 => Some(Self::Ellipsoid),
            51 => Some(Self::TruncatedCone),
            52 => Some(Self::Pyramid),
            53 => Some(Self::TruncatedPyramid),
            54 => Some(Self::Tube),
            91 => Some(Self::EvaluateUVPt),
            92 => Some(Self::Extrude),
            94 => Some(Self::MeshSphere),
            97 => Some(Self::MeshBox),
            305 => Some(Self::MeshEllipsoid),
            306 => Some(Self::MeshTruncatedCone),
            95 => Some(Self::MakeNonPeriodic),
            98 => Some(Self::MakeUniform),
            96 => Some(Self::MakePeriodic),
            99 => Some(Self::BooleanSplit),
            102 => Some(Self::CreateSolid),
            100 => Some(Self::OrientOnSrf),
            101 => Some(Self::Pull),
            120 => Some(Self::ClosestPt),
            121 => Some(Self::OffsetNormal),
            145 => Some(Self::ExtrudeSrfToPoint),
            146 => Some(Self::ExtrudeSrfAlongCrv),
            147 => Some(Self::Slab),
            215 => Some(Self::BlendSrf),
            216 => Some(Self::MatchSrf),
            217 => Some(Self::WireCut),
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
        static SCALE2D: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static SCALE1D: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static ROTATE3D: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static ORIENT: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static ORIENT3PT: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static CIRCLE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static FILLET_EDGE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static CHAMFER_EDGE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        // MEASURED: solid_commands.py _EdgeBevelCmd / FilletEdgeCmd / ChamferEdgeCmd.
        let bevel = |name: &str,
                     verb: &str,
                     past: &str,
                     noun: &str,
                     show_name: &str,
                     size_name: &str|
         -> Arc<Descriptor> {
            let handle_options = name == "FilletEdge";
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
                    // The ChainEdges, FaceEdges and Edit variants of step 0.
                    (
                        format!("Select edges to {verb}. Press Enter when done:"),
                        StepKind::Point,
                    ),
                    (
                        format!("Select face whose edges to {verb}. Press Enter when done:"),
                        StepKind::Point,
                    ),
                    (format!("Select {past} object to edit:"), StepKind::Name),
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
                ]
                .into_iter()
                .chain(
                    handle_options
                        .then(|| {
                            vec![
                                // The handle-edit options (MEASURED live handle prompt). SetAll applies
                                // one size to every handle; the others are refused by name.
                                mode("AddHandle"),
                                mode("CopyHandle"),
                                option("SetAll", OptionKind::NumberValue, None),
                                option("LinkHandles", OptionKind::Toggle, Some(Value::Bool(false))),
                                option(
                                    "RailType",
                                    OptionKind::Enum(vec![
                                        "RollingBall".into(),
                                        "DistFromEdge".into(),
                                        "DistBetweenRails".into(),
                                    ]),
                                    Some(Value::Text("RollingBall".into())),
                                ),
                                // FromTwoPoints (#1704): the host picks the two points and
                                // feeds their distance as NextRadius.
                                mode("FromTwoPoints"),
                            ]
                        })
                        .into_iter()
                        .flatten(),
                )
                .collect(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                // Step 0 (SELECT_EDGES): Show*, Next*, ChainEdges, FaceEdges,
                // PreviousEdgeSelection, Preview, Edit.
                // Step 1 (EDIT_HANDLES): FilletEdge shows the MEASURED handle prompt
                // (ShowRadius AddHandle CopyHandle SetAll LinkHandles RailType SelectEdges
                // TrimAndJoin Preview); ChamferEdge keeps Show*, Preview, TrimAndJoin,
                // SelectEdges.
                // Steps 2-4: ChainEdges adds its options; FaceEdges keeps the sizes and Preview;
                // Edit takes only an object.
                step_options: vec![
                    if handle_options {
                        vec![0, 1, 20, 2, 8, 9, 10, 11]
                    } else {
                        vec![0, 1, 2, 8, 9, 10, 11]
                    },
                    if handle_options {
                        vec![0, 15, 16, 17, 18, 19, 14, 12, 10]
                    } else {
                        vec![0, 10, 12, 14]
                    },
                    (0..=11).collect(),
                    vec![0, 1, 10],
                    Vec::new(),
                ],
            })
        };
        static EXTRUDE_CRV: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static EXTRUDE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static LOFT: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static BOOLEAN_UNION: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static BOOLEAN_DIFFERENCE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static BOOLEAN_INTERSECTION: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static BOX: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static RECTANGLE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static PLANE: OnceLock<Arc<Descriptor>> = OnceLock::new();
        // MEASURED: commands.py RotateCmd / ScaleCmd / MirrorCmd (_TransformCmd: preselect 1,
        // cancel_on_empty_set; options in order; `Copy` defaults No, Mirror's Yes).
        let transform =
            |name: &str, steps: &[(&str, StepKind)], options: &[(&str, Option<bool>)]| {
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
            // cancel_on_empty_set). Vertical, Normal and SubCrv refusal are all native.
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
                        // MEASURED (live session 3): the from-point prompt offers
                        // "( Normal  Vertical )" and "Point to move to:" offers nothing.
                        // SubCrv stays at the selection prompt and by full name.
                        step_options: vec![vec![0, 1, 2], vec![1, 0], Vec::new()],
                    })
                })
                .clone(),
            // MEASURED: commands.py LineCmd (steps, options and their order). Plain
            // two-point, BothSides, Vertical, Angled, FourPoint and Bisector run
            // natively; the host performs the curve/surface query modes in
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
                        &[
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
                    let mut d = (*transform(
                        "Scale",
                        &[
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
                    ))
                    .clone();
                    // MEASURED (live session 3): both point prompts offer
                    // "( Copy=No  Rigid=No )"; SubCrv only at selection / by full name.
                    d.step_options = vec![vec![0, 1, 2], vec![0, 1], vec![0, 1]];
                    Arc::new(d)
                })
                .clone(),
            Self::Mirror => MIRROR
                .get_or_init(|| {
                    let mut d = (*transform(
                        "Mirror",
                        &[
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
                    ))
                    .clone();
                    // MEASURED (live session 3): "Start of mirror plane ( 3Point  Copy=Yes
                    // XAxis  YAxis  ZAxis  Object )" then "End of mirror plane ( Copy=Yes )".
                    d.step_options = vec![(0..7).collect(), (0..6).collect(), vec![1]];
                    Arc::new(d)
                })
                .clone(),
            // MEASURED: commands.py Scale2DCmd (ScaleCmd's steps and options).
            Self::Scale2D => SCALE2D
                .get_or_init(|| {
                    transform(
                        "Scale2D",
                        &[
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
            // MEASURED: commands.py Scale1DCmd (ScaleCmd's steps and options; `_AXES` are
            // offered only at the "Scale direction" prompt, see `SCALE1D_SHOWN`).
            Self::Scale1D => SCALE1D
                .get_or_init(|| {
                    transform(
                        "Scale1D",
                        &[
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
                            ("XAxis", None),
                            ("YAxis", None),
                            ("ZAxis", None),
                        ],
                    )
                })
                .clone(),
            // MEASURED: commands.py Rotate3DCmd (steps and options in order).
            // MEASURED: commands.py OrientCmd (steps and options in order; Scale No/1D/3D).
            Self::Orient => ORIENT
                .get_or_init(|| {
                    let mut d = (*transform(
                        "Orient",
                        &[
                            ("Select objects to orient:", StepKind::ObjectsMulti),
                            ("Reference point 1:", StepKind::Point),
                            ("Reference point 2:", StepKind::Point),
                            ("Target point 1 <Reference point 1>:", StepKind::Point),
                            ("Target point 2:", StepKind::Point),
                        ],
                        &[("Copy", Some(false))],
                    ))
                    .clone();
                    d.options.push(OptionSpec {
                        name: "Scale".into(),
                        kind: OptionKind::Enum(vec!["No".into(), "1D".into(), "3D".into()]),
                        default: Some(Value::Text("No".into())),
                    });
                    Arc::new(d)
                })
                .clone(),
            // MEASURED: commands.py Orient3PtCmd (steps and options in order).
            Self::Orient3Pt => ORIENT3PT
                .get_or_init(|| {
                    transform(
                        "Orient3Pt",
                        &[
                            ("Select objects to orient:", StepKind::ObjectsMulti),
                            ("Reference point 1:", StepKind::Point),
                            ("Reference point 2:", StepKind::Point),
                            ("Reference point 3:", StepKind::Point),
                            ("Target point 1:", StepKind::Point),
                            ("Target point 2:", StepKind::Point),
                            ("Target point 3:", StepKind::Point),
                        ],
                        &[("Copy", Some(false)), ("Scale", Some(false))],
                    )
                })
                .clone(),
            Self::Rotate3D => ROTATE3D
                .get_or_init(|| {
                    transform(
                        "Rotate3D",
                        &[
                            ("Select objects to rotate:", StepKind::ObjectsMulti),
                            ("Start of rotation axis:", StepKind::Point),
                            ("End of rotation axis:", StepKind::Point),
                            ("Angle or first reference point:", StepKind::DistanceOrPoint),
                        ],
                        &[
                            ("Copy", Some(false)),
                            ("SurfaceNormal", None),
                            ("UseLastAxis", None),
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
            Self::FilletEdge => FILLET_EDGE
                .get_or_init(|| {
                    bevel(
                        "FilletEdge",
                        "fillet",
                        "filleted",
                        "fillet",
                        "ShowRadius",
                        "NextRadius",
                    )
                })
                .clone(),
            Self::ChamferEdge => CHAMFER_EDGE
                .get_or_init(|| {
                    bevel(
                        "ChamferEdge",
                        "chamfer",
                        "chamfered",
                        "chamfer distance",
                        "ShowChamferDistance",
                        "NextChamferDistance",
                    )
                })
                .clone(),
            // MEASURED: commands.py ExtrudeCmd (steps, preselect_names = 1, options and
            // their order; Solid defaults Yes per owner report 121). `extrude.rs` owns the
            // steps Direction, SetBasePoint and ToBoundary add or replace.
            Self::ExtrudeCrv => EXTRUDE_CRV
                .get_or_init(|| {
                    let option =
                        |name: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
                            name: name.into(),
                            kind,
                            default,
                        };
                    let mode = |name: &str| option(name, OptionKind::Mode, None);
                    Arc::new(Descriptor {
                        name: "ExtrudeCrv".into(),
                        steps: vec![
                            ("Select curves to Extrude:".into(), StepKind::ObjectsMulti),
                            ("Extrusion distance:".into(), StepKind::DistanceOrPoint),
                        ],
                        variable_points: false,
                        options: vec![
                            option(
                                "Output",
                                OptionKind::Enum(vec!["Surface".into(), "SubD".into()]),
                                Some(Value::Text("Surface".into())),
                            ),
                            mode("Direction"),
                            option("BothSides", OptionKind::Toggle, Some(Value::Bool(false))),
                            option("Solid", OptionKind::Toggle, Some(Value::Bool(true))),
                            option("DeleteInput", OptionKind::Toggle, Some(Value::Bool(false))),
                            mode("ToBoundary"),
                            option(
                                "SplitAtTangents",
                                OptionKind::Toggle,
                                Some(Value::Bool(false)),
                            ),
                            mode("SetBasePoint"),
                        ],
                        preselect_names: 1,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            // The unified Extrude (#1219): one command for curves and surfaces, straight
            // or tapered. The options are the popup's parameter set.
            Self::Extrude => EXTRUDE
                .get_or_init(|| {
                    let option =
                        |name: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
                            name: name.into(),
                            kind,
                            default,
                        };
                    let mode = |name: &str| option(name, OptionKind::Mode, None);
                    Arc::new(Descriptor {
                        name: "Extrude".into(),
                        steps: vec![
                            (
                                "Select curves or surfaces to Extrude:".into(),
                                StepKind::ObjectsMulti,
                            ),
                            ("Extrusion distance:".into(), StepKind::DistanceOrPoint),
                        ],
                        variable_points: false,
                        options: vec![
                            option(
                                "Mode",
                                OptionKind::Enum(vec!["Straight".into(), "Tapered".into()]),
                                Some(Value::Text("Straight".into())),
                            ),
                            mode("Direction"),
                            option("BothSides", OptionKind::Toggle, Some(Value::Bool(false))),
                            // Solid defaults No, as ExtrudeSrf today (MEASURED: "Solid=No  DeleteInput=No").
                            option("Solid", OptionKind::Toggle, Some(Value::Bool(false))),
                            option("DeleteInput", OptionKind::Toggle, Some(Value::Bool(false))),
                            option(
                                "DraftAngle",
                                OptionKind::NumberValue,
                                Some(Value::Number(5.0)),
                            ),
                            option(
                                "Corners",
                                OptionKind::Enum(vec![
                                    "Sharp".into(),
                                    "Round".into(),
                                    "Smooth".into(),
                                ]),
                                Some(Value::Text("Sharp".into())),
                            ),
                            option("FlipAngle", OptionKind::Toggle, Some(Value::Bool(false))),
                            // OURS: KeepOriginal is not a reference option; it vetoes DeleteInput
                            // (ExtrudeCommandRequest::removes_input).
                            option("KeepOriginal", OptionKind::Toggle, Some(Value::Bool(false))),
                            mode("SetBasePoint"),
                        ],
                        preselect_names: 1,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            // MEASURED: commands.py LoftCmd (one OBJECTS_MULTI step, preselect 1,
            // cancel_on_empty_set; Style ENUM, Closed TOGGLE, Point MODE).
            Self::Loft => LOFT
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Loft".into(),
                        steps: vec![("Select curves to loft:".into(), StepKind::ObjectsMulti)],
                        variable_points: false,
                        options: vec![
                            OptionSpec {
                                name: "Style".into(),
                                kind: OptionKind::Enum(vec![
                                    "Normal".into(),
                                    "Loose".into(),
                                    "Tight".into(),
                                    "Straight".into(),
                                    "Uniform".into(),
                                ]),
                                default: Some(Value::Text("Normal".into())),
                            },
                            OptionSpec {
                                name: "Closed".into(),
                                kind: OptionKind::Toggle,
                                default: Some(Value::Bool(false)),
                            },
                            OptionSpec {
                                name: "Point".into(),
                                kind: OptionKind::Mode,
                                default: None,
                            },
                        ],
                        preselect_names: 1,
                        cancel_on_empty_set: true,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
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
            Self::Polygon => polygon::descriptor(),
            Self::Sphere
            | Self::Cone
            | Self::Torus
            | Self::Ellipsoid
            | Self::TruncatedCone
            | Self::Pyramid
            | Self::TruncatedPyramid
            | Self::Tube => crate::primitives::descriptor(self),
            Self::Polyline => crate::polyline::descriptor(),
            // MEASURED (research_all_13 #035, research_preview_14 P03): "Base of cylinder",
            // "Radius <r>", "End of cylinder <5.000>"; radius and height each take a picked
            // location or typed number; Diameter/Circumference/Area link to the circle-size
            // spec where Area is the base circle's area (r = sqrt(A/pi)), not total surface
            // area. Every size mode is native (#222); construction modes stay on the host
            // compatibility path (`Unsupported`).
            Self::Cylinder => crate::primitives::descriptor(self),
            Self::Ellipse => ellipse::descriptor(),
            // MEASURED: commands.py PipeCmd (#231); `pipe::PipeState` owns the dynamic steps.
            Self::Pipe => pipe::descriptor(),
            // MEASURED: commands.py RevolveCmd (#52); `revolve::RevolveState` owns the hooks.
            Self::Revolve => revolve::descriptor(),
            // MEASURED: commands.py ArrayLinearCmd (#006); `array::ArrayState` owns the steps.
            Self::Array => array::descriptor(),
            // MEASURED: commands.py ArrayPolarCmd (#705); `array_polar::ArrayPolarState` owns the steps.
            Self::ArrayPolar => array_polar::descriptor(),
            // MEASURED: commands.py DivideCmd; `divide::DivideState` owns the steps.
            Self::Divide => divide::descriptor(),
            // MEASURED: commands.py ExtendCmd; `extend::ExtendState` owns the phases.
            Self::Extend => extend::descriptor(),
            // MEASURED: commands.py OffsetCmd; `offset::OffsetState` owns the hooks.
            Self::Offset => offset::descriptor(),
            Self::Join => join::descriptor(),
            c @ (Self::PlanarSrf
            | Self::EdgeSrf
            | Self::Cap
            | Self::ExtrudeSrf
            | Self::ExtrudeCrvToPoint
            | Self::ExtrudeCrvTapered
            | Self::Sweep1
            | Self::OffsetSrf
            | Self::Shell
            | Self::SrfPt
            | Self::DupEdge
            | Self::DupBorder
            | Self::MoveFace
            | Self::MoveEdge
            | Self::Sweep2
            | Self::BooleanSplit
            | Self::CreateSolid
            | Self::OrientOnSrf
            | Self::Pull
            | Self::ClosestPt
            | Self::OffsetNormal
            | Self::ExtrudeSrfToPoint
            | Self::ExtrudeSrfAlongCrv
            | Self::Slab
            | Self::BlendSrf
            | Self::MatchSrf
            | Self::WireCut) => surface_cmds::descriptor(c),
            c @ (Self::Curve
            | Self::CurveThroughPt
            | Self::CurveThroughPolyline
            | Self::ExtractWireframe
            | Self::Catenary
            | Self::Conic
            | Self::CurveThroughSrfControlPt) => curve_cmds::descriptor(c),
            // MEASURED: commands.py SplitCmd; `split::SplitState` owns the steps.
            Self::Split => split::descriptor(),
            // MEASURED: commands.py TrimCmd; `trim::TrimState` owns the picks.
            Self::Trim => trim::descriptor(),
            // MEASURED: commands.py FilletCmd / ChamferCmd; `fillet::CornerState` owns them.
            Self::Fillet => fillet::fillet_descriptor(),
            Self::Chamfer => fillet::chamfer_descriptor(),
            // MEASURED (research R29); `array_linear::ArrayLinearState` owns the steps.
            Self::ArrayLinear => array_linear::descriptor(),
            Self::CrvDeviation => crv_deviation::descriptor(),
            // NEW: the reference app's page documents the command; `arc_blend::ArcBlendState` owns the steps.
            Self::ArcBlend => arc_blend::descriptor(),
            // NEW (#1287): `convert_to_single_spans::ConvertToSingleSpansState` owns the steps.
            Self::ConvertToSingleSpans => convert_to_single_spans::descriptor(),
            // NEW (#1207): `make_nonperiodic::MakeNonPeriodicState` owns the steps.
            Self::MakeNonPeriodic => make_nonperiodic::descriptor(),
            // NEW (#91): `make_uniform::MakeUniformState` owns the steps.
            Self::MakeUniform => make_uniform::descriptor(),
            // NEW (#1288): `make_periodic::MakePeriodicState` owns the steps.
            Self::MakePeriodic => make_periodic::descriptor(),
            // MEASURED: commands.py RectangleCmd (#320). Dynamic steps/modes are owned by
            // `rectangle::RectangleState`; the descriptor supplies the canonical option list
            // and initial steps.
            // MEASURED: commands.py PlaneCmd (#713): Rectangle's corner modes without
            // Rounded, in Python's option order; Center is declared and refused by name.
            Self::Plane => PLANE
                .get_or_init(|| {
                    let mode = |name: &str| OptionSpec {
                        name: name.into(),
                        kind: OptionKind::Mode,
                        default: None,
                    };
                    Arc::new(Descriptor {
                        name: "Plane".into(),
                        steps: vec![
                            (rectangle::PLANE_FIRST_PROMPT.into(), StepKind::Point),
                            (rectangle::OTHER_PROMPT.into(), StepKind::Distance),
                        ],
                        variable_points: false,
                        options: vec![
                            mode("3Point"),
                            mode("EdgeMidpoint"),
                            mode("Vertical"),
                            mode("Center"),
                            mode("AroundCurve"),
                        ],
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::Rectangle => RECTANGLE
                .get_or_init(|| {
                    let mode = |name: &str| OptionSpec {
                        name: name.into(),
                        kind: OptionKind::Mode,
                        default: None,
                    };
                    Arc::new(Descriptor {
                        name: "Rectangle".into(),
                        steps: vec![
                            (rectangle::FIRST_PROMPT.into(), StepKind::Point),
                            (rectangle::OTHER_PROMPT.into(), StepKind::Distance),
                        ],
                        variable_points: false,
                        options: vec![
                            mode("3Point"),
                            mode("EdgeMidpoint"),
                            mode("Vertical"),
                            mode("Center"),
                            mode("AroundCurve"),
                            mode("Rounded"),
                        ],
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            // MEASURED: commands.py CopyCmd (_FromToTransformCmd: preselect 1,
            // cancel_on_empty_set; options in order). The TO step repeats (`Session::
            // copy_to`). All options (Vertical, InPlace, FromLastPoint, UseLastDistance,
            // UseLastDirection) are implemented natively.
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
            // MEASURED: commands.py BooleanUnionCmd / BooleanDifferenceCmd / BooleanIntersectionCmd
            // (_BooleanCmd: preselect 1, cancel_on_empty_set = False so empty Enter says
            // "Nothing selected" and stays on the prompt).
            Self::BooleanUnion => BOOLEAN_UNION
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "BooleanUnion".into(),
                        steps: vec![(
                            "Select surfaces or polysurfaces to union:".into(),
                            StepKind::ObjectsMulti,
                        )],
                        variable_points: false,
                        options: vec![
                            OptionSpec {
                                name: "DeleteInput".into(),
                                kind: OptionKind::Toggle,
                                default: Some(Value::Bool(true)),
                            },
                            // MEASURED (live): offered, default Yes. Yes is what the exact
                            // union does (coplanar faces are merged); No is refused.
                            OptionSpec {
                                name: "MergeCoplanarFaces".into(),
                                kind: OptionKind::Toggle,
                                default: Some(Value::Bool(true)),
                            },
                        ],
                        preselect_names: 1,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::BooleanDifference => BOOLEAN_DIFFERENCE
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "BooleanDifference".into(),
                        steps: vec![
                            (
                                "Select surfaces or polysurfaces to subtract from:".into(),
                                StepKind::ObjectsMulti,
                            ),
                            (
                                "Select surfaces or polysurfaces to subtract with:".into(),
                                StepKind::ObjectsMulti,
                            ),
                        ],
                        variable_points: false,
                        options: vec![
                            OptionSpec {
                                name: "DeleteInput".into(),
                                kind: OptionKind::Toggle,
                                default: Some(Value::Bool(true)),
                            },
                            OptionSpec {
                                name: "DeleteCutters".into(),
                                kind: OptionKind::Toggle,
                                default: Some(Value::Bool(false)),
                            },
                        ],
                        preselect_names: 1,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::BooleanIntersection => BOOLEAN_INTERSECTION
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "BooleanIntersection".into(),
                        steps: vec![
                            (
                                "Select first set of surfaces or polysurfaces:".into(),
                                StepKind::ObjectsMulti,
                            ),
                            (
                                // MEASURED (reference, with a preselected first set).
                                "Select second set of surfaces or polysurfaces. Press Enter to \
                                 find the common intersection of a single set:"
                                    .into(),
                                StepKind::ObjectsMulti,
                            ),
                        ],
                        variable_points: false,
                        options: vec![OptionSpec {
                            name: "DeleteInput".into(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(true)),
                        }],
                        preselect_names: 1,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            // MEASURED: commands.py BoxCmd (#487): first corner, other corner or length
            // (which inserts "Width. Press Enter to use length:"), then height. The modes
            // (#221) are chosen at the first prompt; `rectangle::Family::Box` owns their base.
            Self::Box => BOX
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Box".into(),
                        steps: vec![
                            ("First corner of base:".into(), StepKind::Point),
                            (
                                "Other corner of base or length:".into(),
                                StepKind::DistanceOrPoint,
                            ),
                            (
                                "Height. Press Enter to use width:".into(),
                                StepKind::Distance,
                            ),
                        ],
                        variable_points: false,
                        options: [
                            "Diagonal",
                            "Cube",
                            "3Point",
                            "EdgeMidpoint",
                            "Vertical",
                            "Center",
                        ]
                        .map(|name| OptionSpec {
                            name: name.into(),
                            kind: OptionKind::Mode,
                            default: None,
                        })
                        .into(),
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: vec![vec![0, 1, 2, 3, 4, 5], Vec::new(), Vec::new()],
                    })
                })
                .clone(),
            Self::Arc => crate::arc::descriptor(),
            Self::Curvature => curvature::descriptor(false),
            Self::EvaluateUVPt => evaluate_uv_pt::descriptor(EvaluateUvPtOptions::default()),
            Self::MeshSphere => crate::primitives::descriptor(self),
            Self::MeshBox => crate::mesh_box::descriptor(),
            Self::MeshEllipsoid => crate::mesh_quadrics::ellipsoid_descriptor(),
            Self::MeshTruncatedCone => crate::mesh_quadrics::truncated_cone_descriptor(),
        }
    }
}

/// The point `d` beyond `p`.
fn along(p: [f64; 3], d: [f64; 3]) -> [f64; 3] {
    [p[0] + d[0], p[1] + d[1], p[2] + d[2]]
}

/// A step that needs a surface's exact plane or normal ([`Session::surface_step`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurfaceStep {
    /// Mirror Object: a planar surface, its plane the mirror plane.
    MirrorPlane,
    /// Move Normal and Rotate3D SurfaceNormal: the surface.
    NormalSurface,
    /// Then the point on the named surface where its normal is taken.
    NormalPoint(String),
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
    /// One typed command-line line (empty for Enter) with the live viewport cursor (WORLD).
    TextWithCursor(&'a str, [f64; 3]),
    /// A host-resolved WORLD point ON a selected curve and the curve tangent there
    /// (Rectangle AroundCurve centre, #564). Only Rectangle accepts it.
    CurvePoint([f64; 3], [f64; 3]),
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
    /// The host's outcome for the pending effect was accepted (applied or refused) and the
    /// session CONTINUES: `prompt` is the next prompt and input is accepted again. Commands that
    /// change the document repeatedly in one run (Trim's picks) end with `Done` only later.
    Continue = 6,
}

/// C ABI numbers RESERVED for command families still under review (gate 31, OURS). They are
/// NOT implemented: `CommandId::from_raw` refuses each one, so `nc_session_create` answers
/// `NC_UNSUPPORTED`. A PR that implements a family adds the variant with exactly this value and
/// moves its row out of these tables; the numbering is written down in the crate README.
/// 55-56 and 69-70: the remaining native-parity reservations (worker B: MoveFace,
/// MoveEdge; then the rest of its range); the branch that implements one removes its row.
pub const RESERVED_COMMAND_IDS: &[(u32, &str)] = &[
    (70, "parity worker B range"),
    (74, "unassigned"),
    (75, "unassigned"),
    (76, "unassigned"),
    (77, "unassigned"),
    (78, "unassigned"),
    (79, "unassigned"),
    (80, "unassigned"),
    (81, "unassigned"),
    (82, "unassigned"),
    (83, "unassigned"),
    (103, "parallel command worker range"),
    (104, "parallel command worker range"),
    (105, "parallel command worker range"),
    (106, "parallel command worker range"),
    (107, "parallel command worker range"),
    (108, "parallel command worker range"),
    (109, "parallel command worker range"),
    (110, "parallel command worker range"),
    (111, "parallel command worker range"),
    (112, "parallel command worker range"),
    (113, "parallel command worker range"),
    (114, "parallel command worker range"),
    (115, "parallel command worker range"),
    (116, "parallel command worker range"),
    (117, "parallel command worker range"),
    (118, "parallel command worker range"),
    (119, "parallel command worker range"),
    (122, "parallel command worker range"),
    (123, "parallel command worker range"),
    (124, "parallel command worker range"),
    (125, "parallel command worker range"),
    (126, "parallel command worker range"),
    (127, "parallel command worker range"),
    (128, "parallel command worker range"),
    (129, "parallel command worker range"),
    (130, "parallel command worker range"),
    (131, "parallel command worker range"),
    (132, "parallel command worker range"),
    (133, "parallel command worker range"),
    (134, "parallel command worker range"),
    (135, "parallel command worker range"),
    (136, "parallel command worker range"),
    (137, "parallel command worker range"),
    (138, "parallel command worker range"),
    (139, "parallel command worker range"),
    (140, "parallel command worker range"),
    (141, "parallel command worker range"),
    (142, "parallel command worker range"),
    (143, "parallel command worker range"),
    (144, "parallel command worker range"),
    (148, "parallel command worker range"),
    (149, "parallel command worker range"),
    (150, "parallel command worker range"),
    (151, "parallel command worker range"),
    (152, "parallel command worker range"),
    (153, "parallel command worker range"),
    (154, "parallel command worker range"),
    (155, "parallel command worker range"),
    (156, "parallel command worker range"),
    (157, "parallel command worker range"),
    (158, "parallel command worker range"),
    (159, "parallel command worker range"),
    (160, "parallel command worker range"),
    (161, "parallel command worker range"),
    (162, "parallel command worker range"),
    (163, "parallel command worker range"),
    (164, "parallel command worker range"),
    (165, "parallel command worker range"),
    (166, "parallel command worker range"),
    (167, "parallel command worker range"),
    (168, "parallel command worker range"),
    (169, "parallel command worker range"),
    (170, "parallel command worker range"),
    (171, "parallel command worker range"),
    (172, "parallel command worker range"),
    (173, "parallel command worker range"),
    (174, "parallel command worker range"),
    (175, "parallel command worker range"),
    (176, "parallel command worker range"),
    (177, "parallel command worker range"),
    (178, "parallel command worker range"),
    (179, "parallel command worker range"),
    (180, "parallel command worker range"),
    (181, "parallel command worker range"),
    (182, "parallel command worker range"),
    (183, "parallel command worker range"),
    (184, "parallel command worker range"),
    (185, "parallel command worker range"),
    (186, "parallel command worker range"),
    (187, "parallel command worker range"),
    (188, "parallel command worker range"),
    (189, "parallel command worker range"),
    (190, "parallel command worker range"),
    (191, "parallel command worker range"),
    (192, "parallel command worker range"),
    (193, "parallel command worker range"),
    (194, "parallel command worker range"),
    (195, "parallel command worker range"),
    (196, "parallel command worker range"),
    (197, "parallel command worker range"),
    (198, "parallel command worker range"),
    (199, "parallel command worker range"),
    (200, "parallel command worker range"),
    (201, "parallel command worker range"),
    (202, "parallel command worker range"),
    (203, "parallel command worker range"),
    (204, "parallel command worker range"),
    (205, "parallel command worker range"),
    (206, "parallel command worker range"),
    (207, "parallel command worker range"),
    (208, "parallel command worker range"),
    (209, "parallel command worker range"),
    (210, "parallel command worker range"),
    (211, "parallel command worker range"),
    (212, "parallel command worker range"),
    (213, "parallel command worker range"),
    (214, "parallel command worker range"),
    (218, "parallel command worker range"),
    (219, "parallel command worker range"),
    (220, "parallel command worker range"),
    (221, "parallel command worker range"),
    (222, "parallel command worker range"),
    (223, "parallel command worker range"),
    (224, "parallel command worker range"),
    (225, "parallel command worker range"),
    (226, "parallel command worker range"),
    (227, "parallel command worker range"),
    (228, "parallel command worker range"),
    (229, "parallel command worker range"),
    (230, "parallel command worker range"),
    (231, "parallel command worker range"),
    (232, "parallel command worker range"),
    (233, "parallel command worker range"),
    (234, "parallel command worker range"),
    (235, "parallel command worker range"),
    (236, "parallel command worker range"),
    (237, "parallel command worker range"),
    (238, "parallel command worker range"),
    (239, "parallel command worker range"),
    (240, "parallel command worker range"),
    (241, "parallel command worker range"),
    (242, "parallel command worker range"),
    (243, "parallel command worker range"),
    (244, "parallel command worker range"),
    (245, "parallel command worker range"),
    (246, "parallel command worker range"),
    (247, "parallel command worker range"),
    (248, "parallel command worker range"),
    (249, "parallel command worker range"),
    (250, "parallel command worker range"),
    (251, "parallel command worker range"),
    (252, "parallel command worker range"),
    (253, "parallel command worker range"),
    (254, "parallel command worker range"),
    (255, "parallel command worker range"),
    (256, "parallel command worker range"),
    (257, "parallel command worker range"),
    (258, "parallel command worker range"),
    (259, "parallel command worker range"),
    (260, "parallel command worker range"),
    (261, "parallel command worker range"),
    (262, "parallel command worker range"),
    (263, "parallel command worker range"),
    (264, "parallel command worker range"),
    (265, "parallel command worker range"),
    (266, "parallel command worker range"),
    (267, "parallel command worker range"),
    (268, "parallel command worker range"),
    (269, "parallel command worker range"),
    (270, "parallel command worker range"),
    (271, "parallel command worker range"),
    (272, "parallel command worker range"),
    (273, "parallel command worker range"),
    (274, "parallel command worker range"),
    (275, "parallel command worker range"),
    (276, "parallel command worker range"),
    (277, "parallel command worker range"),
    (278, "parallel command worker range"),
    (279, "parallel command worker range"),
    (280, "parallel command worker range"),
    (281, "parallel command worker range"),
    (282, "parallel command worker range"),
    (283, "parallel command worker range"),
    (284, "parallel command worker range"),
    (285, "parallel command worker range"),
    (286, "parallel command worker range"),
    (287, "parallel command worker range"),
    (288, "parallel command worker range"),
    (289, "parallel command worker range"),
    (290, "parallel command worker range"),
    (291, "parallel command worker range"),
    (292, "parallel command worker range"),
    (293, "parallel command worker range"),
    (294, "parallel command worker range"),
    (295, "parallel command worker range"),
    (296, "parallel command worker range"),
    (297, "parallel command worker range"),
    (298, "parallel command worker range"),
    (299, "parallel command worker range"),
    (300, "parallel command worker range"),
    (301, "parallel command worker range"),
    (302, "parallel command worker range"),
    (303, "parallel command worker range"),
    (304, "parallel command worker range"),
];

/// Effect kinds reserved alongside [`RESERVED_COMMAND_IDS`]; no session emits one yet.
pub const RESERVED_EFFECT_KINDS: &[(u32, &str)] = &[
    (69, "unassigned"),
    (70, "unassigned"),
    (71, "unassigned"),
    (72, "unassigned"),
    (73, "unassigned"),
    (74, "unassigned"),
    (75, "unassigned"),
    (76, "unassigned"),
    (77, "unassigned"),
    (78, "unassigned"),
    (79, "unassigned"),
    (97, "parallel command worker range"),
    (98, "parallel command worker range"),
    (99, "parallel command worker range"),
    (102, "parallel command worker range"),
    (103, "parallel command worker range"),
    (104, "parallel command worker range"),
    (105, "parallel command worker range"),
    (106, "parallel command worker range"),
    (107, "parallel command worker range"),
    (108, "parallel command worker range"),
    (109, "parallel command worker range"),
    (110, "parallel command worker range"),
    (111, "parallel command worker range"),
    (112, "parallel command worker range"),
    (113, "parallel command worker range"),
    (114, "parallel command worker range"),
    (115, "parallel command worker range"),
    (116, "parallel command worker range"),
    (117, "parallel command worker range"),
    (118, "parallel command worker range"),
    (119, "parallel command worker range"),
    (122, "parallel command worker range"),
    (123, "parallel command worker range"),
    (124, "parallel command worker range"),
    (125, "parallel command worker range"),
    (126, "parallel command worker range"),
    (127, "parallel command worker range"),
    (128, "parallel command worker range"),
    (129, "parallel command worker range"),
    (130, "parallel command worker range"),
    (131, "parallel command worker range"),
    (132, "parallel command worker range"),
    (133, "parallel command worker range"),
    (134, "parallel command worker range"),
    (135, "parallel command worker range"),
    (136, "parallel command worker range"),
    (137, "parallel command worker range"),
    (138, "parallel command worker range"),
    (139, "parallel command worker range"),
    (140, "parallel command worker range"),
    (141, "parallel command worker range"),
    (142, "parallel command worker range"),
    (143, "parallel command worker range"),
    (144, "parallel command worker range"),
    (148, "parallel command worker range"),
    (149, "parallel command worker range"),
    (150, "parallel command worker range"),
    (151, "parallel command worker range"),
    (152, "parallel command worker range"),
    (153, "parallel command worker range"),
    (154, "parallel command worker range"),
    (155, "parallel command worker range"),
    (156, "parallel command worker range"),
    (157, "parallel command worker range"),
    (158, "parallel command worker range"),
    (159, "parallel command worker range"),
    (160, "parallel command worker range"),
    (161, "parallel command worker range"),
    (162, "parallel command worker range"),
    (163, "parallel command worker range"),
    (164, "parallel command worker range"),
    (165, "parallel command worker range"),
    (166, "parallel command worker range"),
    (167, "parallel command worker range"),
    (168, "parallel command worker range"),
    (169, "parallel command worker range"),
    (170, "parallel command worker range"),
    (171, "parallel command worker range"),
    (172, "parallel command worker range"),
    (173, "parallel command worker range"),
    (174, "parallel command worker range"),
    (175, "parallel command worker range"),
    (176, "parallel command worker range"),
    (177, "parallel command worker range"),
    (178, "parallel command worker range"),
    (179, "parallel command worker range"),
    (180, "parallel command worker range"),
    (181, "parallel command worker range"),
    (182, "parallel command worker range"),
    (183, "parallel command worker range"),
    (184, "parallel command worker range"),
    (185, "parallel command worker range"),
    (186, "parallel command worker range"),
    (187, "parallel command worker range"),
    (188, "parallel command worker range"),
    (189, "parallel command worker range"),
    (190, "parallel command worker range"),
    (191, "parallel command worker range"),
    (192, "parallel command worker range"),
    (193, "parallel command worker range"),
    (194, "parallel command worker range"),
    (195, "parallel command worker range"),
    (196, "parallel command worker range"),
    (197, "parallel command worker range"),
    (198, "parallel command worker range"),
    (199, "parallel command worker range"),
    (200, "parallel command worker range"),
    (201, "parallel command worker range"),
    (202, "parallel command worker range"),
    (203, "parallel command worker range"),
    (204, "parallel command worker range"),
    (205, "parallel command worker range"),
    (206, "parallel command worker range"),
    (207, "parallel command worker range"),
    (208, "parallel command worker range"),
    (209, "parallel command worker range"),
    (210, "parallel command worker range"),
    (211, "parallel command worker range"),
    (212, "parallel command worker range"),
    (213, "parallel command worker range"),
    (214, "parallel command worker range"),
    (218, "parallel command worker range"),
    (219, "parallel command worker range"),
    (220, "parallel command worker range"),
    (221, "parallel command worker range"),
    (222, "parallel command worker range"),
    (223, "parallel command worker range"),
    (224, "parallel command worker range"),
    (225, "parallel command worker range"),
    (226, "parallel command worker range"),
    (227, "parallel command worker range"),
    (228, "parallel command worker range"),
    (229, "parallel command worker range"),
    (230, "parallel command worker range"),
    (231, "parallel command worker range"),
    (232, "parallel command worker range"),
    (233, "parallel command worker range"),
    (234, "parallel command worker range"),
    (235, "parallel command worker range"),
    (236, "parallel command worker range"),
    (237, "parallel command worker range"),
    (238, "parallel command worker range"),
    (239, "parallel command worker range"),
    (240, "parallel command worker range"),
    (241, "parallel command worker range"),
    (242, "parallel command worker range"),
    (243, "parallel command worker range"),
    (244, "parallel command worker range"),
    (245, "parallel command worker range"),
    (246, "parallel command worker range"),
    (247, "parallel command worker range"),
    (248, "parallel command worker range"),
    (249, "parallel command worker range"),
    (250, "parallel command worker range"),
    (251, "parallel command worker range"),
    (252, "parallel command worker range"),
    (253, "parallel command worker range"),
    (254, "parallel command worker range"),
    (255, "parallel command worker range"),
    (256, "parallel command worker range"),
    (257, "parallel command worker range"),
    (258, "parallel command worker range"),
    (259, "parallel command worker range"),
    (260, "parallel command worker range"),
    (261, "parallel command worker range"),
    (262, "parallel command worker range"),
    (263, "parallel command worker range"),
    (264, "parallel command worker range"),
    (265, "parallel command worker range"),
    (266, "parallel command worker range"),
    (267, "parallel command worker range"),
    (268, "parallel command worker range"),
    (269, "parallel command worker range"),
    (270, "parallel command worker range"),
    (271, "parallel command worker range"),
    (272, "parallel command worker range"),
    (273, "parallel command worker range"),
    (274, "parallel command worker range"),
    (275, "parallel command worker range"),
    (276, "parallel command worker range"),
    (277, "parallel command worker range"),
    (278, "parallel command worker range"),
    (279, "parallel command worker range"),
    (280, "parallel command worker range"),
    (281, "parallel command worker range"),
    (282, "parallel command worker range"),
    (283, "parallel command worker range"),
    (284, "parallel command worker range"),
    (285, "parallel command worker range"),
    (286, "parallel command worker range"),
    (287, "parallel command worker range"),
    (288, "parallel command worker range"),
    (289, "parallel command worker range"),
    (290, "parallel command worker range"),
    (291, "parallel command worker range"),
    (292, "parallel command worker range"),
    (293, "parallel command worker range"),
    (294, "parallel command worker range"),
    (295, "parallel command worker range"),
    (296, "parallel command worker range"),
    (297, "parallel command worker range"),
    (298, "parallel command worker range"),
    (299, "parallel command worker range"),
    (300, "parallel command worker range"),
    (301, "parallel command worker range"),
    (302, "parallel command worker range"),
    (303, "parallel command worker range"),
    (304, "parallel command worker range"),
];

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
    /// TRANSFORM_OBJECTS, plus any defining points such as Rotate's centre). APPLIED(names) as COPY_OBJECTS.
    CopyTransformed = 11,
    /// One exact rational circle (#220): `nc_session_effect_points` gives the centre, the
    /// frame's x and y axes and `[radius, 0, 0]`; the reply/claim `point` is the centre.
    CreateCircle = 12,
    /// Exact edge fillet (#232): `effect_names` gives `[owner]`, `effect_points` gives
    /// `[[default_size, flags, edge_count], [edge_id, r0, r1], ...]` (`BEVEL_EFFECT_*`).
    FilletEdges = 26,
    /// Exact edge chamfer (#232): same payload layout as `FilletEdges`.
    ChamferEdges = 27,
    /// Exact curve extrusion (#229): operand curve names via `nc_session_effect_names`;
    /// `nc_session_effect_points` gives `[[distance_or_0, flags, 0], cplane_z, picked_pt]`.
    ExtrudeCrv = 19,
    /// One exact lofted NURBS surface (#230): `nc_session_effect_names` gives the curve
    /// names in pick order; `nc_session_effect_points` gives `[style, closed, point_flags]`
    /// followed by the optional start and end taper points.
    CreateLoft = 25,
    /// Rigid scaling in place (#226): `nc_session_effect_points` gives the scale matrix's four
    /// columns; each object translates by the image of its bounding-box centre. APPLIED(count).
    RigidTransformObjects = 13,
    /// Rigid scaling copies (#226): `nc_session_effect_points` gives the scale matrix's four
    /// columns; each copy translates by the image of its bounding-box centre. APPLIED(names).
    CopyRigidTransformed = 14,
    /// One exact regular polygon (#321, center Inscribed/Circumscribed): `nc_session_effect_points`
    /// gives `{center, frame x axis, frame y axis, {radius, sides, inscribed_flag}}`;
    /// the reply/claim `point` is `center`.
    CreatePolygon = 20,
    /// One exact closed polygon polyline (#321, Edge or Star): `nc_session_effect_points`
    /// gives the closed world vertices (`n + 1` for Edge, `2*n + 1` for Star);
    /// the reply/claim `point` is the first vertex.
    CreatePolygonPolyline = 21,
    /// Exact Boolean union (#228): ordered deduplicated operand names via `nc_session_effect_names`;
    /// `point` = `[operands.len(), delete_input, 0.0]`.
    BooleanUnion = 22,
    /// Exact Boolean difference (#228): targets followed by cutters via `nc_session_effect_names`;
    /// `point` = `[target_count, delete_input, delete_cutters]`.
    BooleanDifference = 23,
    /// Exact Boolean intersection (#228): ordered deduplicated operand names via
    /// `nc_session_effect_names`; `point` = `[operands.len(), delete_input, 0.0]`.
    BooleanIntersection = 24,
    /// One exact box (#487): `nc_session_effect_points` gives `{corner1, corner2, [height, 0, 0],
    /// plane.origin, plane.x, plane.y, plane.z}`; the reply/claim `point` is `corner1`.
    CreateBox = 15,
    /// One exact cylinder (#488): `nc_session_effect_points` gives the centre, the frame's
    /// x and y axes and `[radius, height, 0]`; the reply/claim `point` is the centre.
    CreateCylinder = 16,
    /// Exact solid primitives (Sphere..Tube): `nc_session_effect_points` gives
    /// `PrimitiveRequest::points` (`{center, x, y, z, params...}`).
    CreateSphere = 45,
    CreateCone = 46,
    CreateTorus = 47,
    CreateEllipsoid = 48,
    CreateTruncatedCone = 49,
    CreatePyramid = 50,
    CreateTruncatedPyramid = 51,
    CreateTube = 52,
    /// One exact rational arc (#322): `nc_session_effect_points` gives `[start, on_arc, end]`
    /// in world coordinates; the reply/claim `point` is `start`.
    CreateArc = 17,
    /// One exact rational ellipse (#323): `nc_session_effect_points` gives
    /// `[center, axis1, axis2]` (or `[center, axis1, axis2, focus1, focus2]` when
    /// `FromFoci` + `MarkFoci=Yes`); the reply/claim `point` is `center`.
    CreateEllipse = 18,
    /// One exact rectangle (#320): `nc_session_effect_points` gives the four ordered world
    /// corners `{c0, c1, c2, c3}` and, when Rounded is active, a fifth entry `[radius, 0, 0]`;
    /// the reply/claim `point` is `c0`.
    CreateRectangle = 28,
    /// One exact planar surface (#713 Plane): `nc_session_effect_points` gives the four
    /// ordered world corners `{c0, c1, c2, c3}` of its rectangular boundary; the host caps
    /// that closed boundary into ONE planar face. The reply/claim `point` is `c0`.
    CreatePlanarSurface = 29,
    /// One exact degree-1 polyline curve: `nc_session_effect_points` gives the ordered
    /// world vertices (a closed polyline repeats its start as the last vertex); the
    /// reply/claim `point` is the first vertex.
    CreatePolyline = 38,
    /// Exact pipes along rail curves (#231): `nc_session_effect_names` gives the rails in
    /// order; `nc_session_effect_points` gives `[cap, blend, flags]`, `[outer_start,
    /// outer_end, inner_start]`, `[inner_end, station_count, 0]`, then `[t, radius, 0]` per
    /// station (`pipe::PipeRequest::rows`). APPLIED text = the display names joined by ", ".
    CreatePipe = 30,
    /// An exact surface of revolution (#52): `nc_session_effect_names` gives the profile;
    /// `nc_session_effect_points` gives the axis start, the axis end, `[start, end,
    /// revolution]` in degrees and `[flags, 0, 0]` (`revolve::RevolveRequest::rows`).
    /// APPLIED text = the created display name.
    CreateRevolve = 31,
    /// Rectangular array copies (#006): `nc_session_effect_names` gives the objects;
    /// `nc_session_effect_points` gives the translation of every copy (original excluded).
    /// APPLIED text = the number of created copies in canonical decimal.
    CreateArray = 32,
    /// Polar array copies (#705): `nc_session_effect_names` gives the objects;
    /// `nc_session_effect_points` gives four rows per copy (the three rows of its rotation,
    /// then its translation). APPLIED text = the number of created copies in canonical decimal.
    CreateArrayPolar = 33,
    /// Divide: `nc_session_effect_names` gives the divided curves; `nc_session_effect_points`
    /// gives `[curves, flags, 0]`, then per curve `[items, marks, delete_last]`, its points
    /// (or `[t, 0, 0]` cut parameters on the fed curve when splitting) and its end marks.
    /// APPLIED text = `"<pieces>"` or `"<pieces> <group>"`.
    CreateDivide = 34,
    /// Extend: `nc_session_effect_names` gives the extended curves; `nc_session_effect_points`
    /// gives `[replace, length, 0]` per curve; `nc_session_effect_curve` the exact output
    /// curves (group = index of the extended curve). APPLIED text = the added objects' display
    /// names, one line per extended curve.
    CreateExtend = 35,
    /// Split: `nc_session_effect_names` gives the split objects (then, when a surface is cut,
    /// the cutting curves); `nc_session_effect_points` gives `[items, mode, flags]`, then per
    /// object `[kind, rows, 0]` and its rows (cut parameters `[t, 0, 0]` on the fed curve, or
    /// isocurve points). APPLIED/FAILED text = one line per object: its piece count, or `!`
    /// and a refusal.
    CreateSplit = 36,
    /// Linear array copies: `nc_session_effect_names` gives the objects;
    /// `nc_session_effect_points` gives the translation of every copy (original excluded).
    /// APPLIED text = the number of created copies in canonical decimal.
    CreateArrayLinear = 37,
    /// Trim of one picked object: `nc_session_effect_names` gives the object (then, for a
    /// surface, the cutting curves); `nc_session_effect_points` gives `[kind, spans, flags]`,
    /// the kept spans `[a, b, 0]` on the fed NURBS, `[removed_lo, removed_hi, 0]` and the pick
    /// (`trim::TrimRequest::rows`). APPLIED text = the replacement pieces' display names, one per
    /// line (empty: nothing left); FAILED text = the refusal. Either way the session continues
    /// (`Transition::Continue`).
    TrimCurves = 42,
    /// Offset: `nc_session_effect_names` gives the curve; `nc_session_effect_points` gives the
    /// side point, `[distance, tolerance, flags]`, `[corner, cap, 0]` and the InCPlane normal
    /// (`offset::OffsetRequest::rows`). APPLIED text = the host's result line; FAILED reason
    /// is reported verbatim.
    CreateOffsetCurve = 43,
    /// Add point + curvature circle(s) for `Curvature` with `MarkCurvature=Yes` (#978).
    MarkCurvature = 44,
    JoinCurves = 41,
    /// One fillet: `nc_session_effect_names` gives the first and second curve;
    /// `nc_session_effect_points` row 0 is `[action_a, action_b, flags]` (`fillet::KEEP`,
    /// `REPLACE`, `DELETE`; `ADD_CORNER`); `nc_session_effect_curve` gives group 0/1 (each
    /// name's replacement, joined in order) and group 2 (the new arc). APPLIED text = the
    /// display name the message shows.
    CreateFilletCurves = 39,
    /// One chamfer, laid out as [`EffectKind::CreateFilletCurves`] (group 2 is the line).
    CreateChamferCurves = 40,
    /// One arc blend: `nc_session_effect_names` gives the first and second curve;
    /// `nc_session_effect_points` row 0 is `[action_a, action_b, flags]`
    /// (`arc_blend::KEEP`, `REPLACE`, `DELETE`; `ADD_BLEND`, `ADD_BLEND2`);
    /// `nc_session_effect_curve` gives group 0/1 (each name's replacement) and group
    /// 2/3 (the new arcs). APPLIED text = the display name the message shows.
    CreateArcBlend = 68,
    /// One ConvertToSingleSpans run (#1287): names via `nc_session_effect_names`, exact
    /// single-span pieces via `nc_session_effect_curve`; `rows()` carries the piece counts.
    ConvertToSingleSpans = 89,
    /// One MakePeriodic run (#1288): names via `nc_session_effect_names`, exact
    /// periodic curves via `nc_session_effect_curve`; `rows()` carries the counts.
    MakePeriodic = 92,
    /// Surface commands (`surface_cmds`): names = inputs (Sweep1: rail then sections);
    /// points = `SurfaceRequest::rows`. APPLIED text = the created display names.
    CreatePlanarSrf = 55,
    CreateEdgeSrf = 56,
    CapObjects = 57,
    ExtrudeSrf = 58,
    ExtrudeCrvToPoint = 59,
    ExtrudeCrvTapered = 60,
    CreateSweep1 = 61,
    OffsetSrf = 62,
    ShellSolid = 63,
    CreateSrfPt = 64,
    DuplicateEdges = 65,
    DuplicateBorder = 66,
    /// Surface `(u, v)` evaluation (#979): `nc_session_effect_names` gives `[target_name]`;
    /// `nc_session_effect_points` gives `[point, [create_point, normalized, 0]]`;
    /// reply/claim `point` is `point`.
    EvaluateUVPt = 87,
    CreateControlCurve = 80,
    CreateCurveThroughPt = 81,
    CreateCurveThroughPolyline = 82,
    ExtractWireframe = 83,
    CreateCatenary = 84,
    CreateConic = 85,
    CreateCurveThroughSrfControlPt = 86,
    MoveFace = 53,
    MoveEdge = 54,
    CreateSweep2 = 67,
    /// The unified Extrude (#1219): `nc_session_effect_names` gives the profiles in
    /// selection order; `nc_session_effect_points` gives `[[distance, flags, taper_deg],
    /// unit direction]` (`EXTRUDE_CMD_*`; corners in bits 8-9).
    Extrude = 88,
    /// A mesh sphere (#1223): `nc_session_effect_points` gives
    /// `{center, x, y, z, {radius, vertical_count, around_count}}`;
    /// reply/claim `point` is the center.
    CreateMeshSphere = 90,
    /// MakeNonPeriodic (#1207): `nc_session_effect_names` gives the converted curves, then
    /// the selected surfaces, which the host clamps; `nc_session_effect_curve` the clamped
    /// curve for each converted curve; the one point is `[converted curves, unchanged curves,
    /// delete input]`. APPLIED text = how many objects were added (a surface that is not
    /// periodic is not).
    MakeNonPeriodic = 91,
    /// A mesh box (#1222): `nc_session_effect_points` gives
    /// `{corner, x, y, z, size, counts}`; reply/claim `point` is the corner.
    CreateMeshBox = 93,
    /// A mesh ellipsoid (#1486): `nc_session_effect_points` gives
    /// `{center, first, second, {third, vertical_count, around_count}}`; reply/claim
    /// `point` is the center.
    CreateMeshEllipsoid = 305,
    /// A mesh truncated cone (#1487): `nc_session_effect_points` gives `{base, top, x,
    /// {base_radius, top_radius, 0}, {vertical_count, around_count, 0}}`; reply/claim
    /// `point` is the base centre.
    CreateMeshTruncatedCone = 306,
    /// MakeUniform (#91): `nc_session_effect_names` gives the replaced curves and
    /// `nc_session_effect_curve` the uniform curve for each; the one point is
    /// `[changed, unchanged, 0]`. APPLIED text = how many curves were replaced.
    MakeUniform = 94,
    /// BooleanSplit (OURS): `nc_session_effect_names` gives the objects to split then the
    /// cutters (`SurfaceRequest::sections`); APPLIED text = the pieces made.
    BooleanSplit = 95,
    /// CreateSolid (OURS): `nc_session_effect_names` gives the bounding surfaces and
    /// polysurfaces; APPLIED text = the solids made.
    CreateSolid = 96,
    /// OrientOnSrf (OURS): `nc_session_effect_names` gives the objects to place then the
    /// target surface (`SurfaceRequest::sections`); the points are `[_, _, flags]`, the
    /// CPlane normal, then the two reference points and the target pick. APPLIED text =
    /// the objects placed.
    OrientOnSrf = 100,
    /// Pull (OURS): `nc_session_effect_names` gives the points to pull then the target
    /// (`SurfaceRequest::sections`); APPLIED text = the points made.
    Pull = 101,
    /// ClosestPt (OURS): `nc_session_effect_names` gives the targets; the picked point is
    /// `SurfaceRequest::point`; APPLIED text = the point (and line) made.
    ClosestPt = 120,
    /// OffsetNormal (OURS): the curve, then the base surface (`SurfaceRequest::sections`)
    /// and the signed distance; APPLIED text = the offset curve made.
    OffsetNormal = 121,
    /// ExtrudeSrfToPoint (#1216): `nc_session_effect_names` gives the surface; rows as
    /// ExtrudeCrvToPoint. APPLIED text = the created display names.
    ExtrudeSrfToPoint = 145,
    /// ExtrudeSrfAlongCrv (#1375): `nc_session_effect_names` gives the surface then the path.
    ExtrudeSrfAlongCrv = 146,
    /// Slab (#1218): `nc_session_effect_names` gives the curve; rows `[height, width, flags]`,
    /// the CPlane Z and the side point.
    CreateSlab = 147,
    /// BlendSrf (#1413): `nc_session_effect_names` gives the two surfaces; rows as the
    /// surface rows. APPLIED text = the created display name.
    BlendSrf = 215,
    /// MatchSrf (#1414): `nc_session_effect_names` gives the changed surface then the target.
    MatchSrf = 216,
    /// WireCut (#1382): `nc_session_effect_names` gives the solids, then the cutting curve;
    /// rows as the surface rows. APPLIED text = the created display names.
    WireCut = 217,
    /// A non-catalog command's `execute`; Rust-level only, never on the C ABI.
    Execute = 1000,
}

/// Validated edge bevel effect payload (#232).
#[derive(Clone, Debug, PartialEq)]
pub struct BevelEffect {
    pub owner_name: String,
    pub default_size: f64,
    pub trim_and_join: bool,
    /// Publication policy, decided here: the result replaces `owner`, or is added beside it.
    pub replace_input: bool,
    /// The host remembers these edges for PreviousEdgeSelection.
    pub remember_selection: bool,
    pub edges: Vec<(u64, f64, f64)>,
}

impl BevelEffect {
    /// `[default_size, NC_BEVEL_EFFECT_* flags, edge_count]`.
    pub fn summary_point(&self) -> [f64; 3] {
        let flags = u32::from(self.trim_and_join) * BEVEL_EFFECT_TRIM_AND_JOIN
            + u32::from(self.replace_input) * BEVEL_EFFECT_REPLACE_INPUT
            + u32::from(self.remember_selection) * BEVEL_EFFECT_REMEMBER_SELECTION;
        [self.default_size, f64::from(flags), self.edges.len() as f64]
    }
}

/// What a Loft host reads instead of the prompt or message text (#230).
#[derive(Clone, Debug, PartialEq)]
pub struct LoftSnapshot {
    /// 0 the curves, 1 the start point, 2 the end point.
    pub step: u32,
    pub pending_option: Option<usize>,
    pub style: LoftStyle,
    pub closed: bool,
    /// A taper point is set or being asked.
    pub point: bool,
    pub start: Option<[f64; 3]>,
    /// The names typed so far for the curve set.
    pub names: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoftStyle {
    Normal = 0,
    Loose = 1,
    Tight = 2,
    Straight = 3,
    Uniform = 4,
}

impl LoftStyle {
    pub fn from_name(name: &str) -> Self {
        match name {
            "Loose" => Self::Loose,
            "Tight" => Self::Tight,
            "Straight" => Self::Straight,
            "Uniform" => Self::Uniform,
            _ => Self::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Loose => "Loose",
            Self::Tight => "Tight",
            Self::Straight => "Straight",
            Self::Uniform => "Uniform",
        }
    }

    pub fn code(self) -> f64 {
        (self as u32) as f64
    }
}

pub fn loft_meta(
    style: LoftStyle,
    closed: bool,
    start_point: Option<[f64; 3]>,
    end_point: Option<[f64; 3]>,
) -> [f64; 3] {
    let flags = u32::from(start_point.is_some()) | (u32::from(end_point.is_some()) << 1);
    [style.code(), if closed { 1.0 } else { 0.0 }, flags as f64]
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
    /// Ordered world vertices; closed when the last repeats the first.
    CreatePolyline(Vec<[f64; 3]>),
    CopyObjects(Vec<String>, Vec<[f64; 3]>),
    /// Names, the affine matrix's columns, and the command's defining points.
    TransformObjects(Vec<String>, [[f64; 3]; 4], Vec<[f64; 3]>),
    CopyTransformed(Vec<String>, [[f64; 3]; 4], Vec<[f64; 3]>),
    /// Centre, radius and the frame's x and y axes (the active CPlane's).
    CreateCircle([f64; 3], f64, [[f64; 3]; 2], bool),
    /// First corner, second corner, height and the active CPlane when the height arrived.
    CreateBox([f64; 3], [f64; 3], f64, CPlane),
    /// Centre, radius, height and the frame's x and y axes (the active CPlane's).
    CreateCylinder([f64; 3], f64, f64, [[f64; 3]; 2]),
    CreatePrimitive(Box<crate::primitives::PrimitiveRequest>),
    /// Arc start, a point on the arc and end, world coordinates (#322).
    CreateArc([f64; 3], [f64; 3], [f64; 3]),
    /// Names and the scale matrix's columns for Rigid scaling in place / copied (#226).
    RigidTransformObjects(Vec<String>, [[f64; 3]; 4]),
    CopyRigidTransformed(Vec<String>, [[f64; 3]; 4]),
    /// Center-mode regular polygon: center, oriented x/y axes, planar radius, side count, inscribed.
    CreatePolygon {
        center: [f64; 3],
        x: [f64; 3],
        y: [f64; 3],
        radius: f64,
        sides: u32,
        inscribed: bool,
    },
    /// Edge or Star closed polygon polyline vertices, side count, and whether it is a star.
    CreatePolygonPolyline {
        points: Vec<[f64; 3]>,
        sides: u32,
        star: bool,
    },
    /// Ordered deduplicated operands and validated DeleteInput flag (#228).
    BooleanUnion {
        operands: Vec<String>,
        delete_input: bool,
    },
    /// Targets followed by cutters (disjoint from targets), split at `target_count`,
    /// with validated deletion flags (`delete_cutters` implies `delete_input`) (#228).
    BooleanDifference {
        names: Vec<String>,
        target_count: usize,
        delete_input: bool,
        delete_cutters: bool,
    },
    /// Ordered deduplicated operands across both sets and validated DeleteInput flag (#228).
    BooleanIntersection {
        operands: Vec<String>,
        delete_input: bool,
    },
    /// Exact world-space ellipse (center, axis1, axis2) and optional focus markers.
    CreateEllipse(ellipse::EllipseGeometry),
    /// Validated edge fillet (#232).
    FilletEdges(BevelEffect),
    /// Validated edge chamfer (#232).
    ChamferEdges(BevelEffect),
    /// One exact extrusion: names, distance, flags and direction (#229).
    ExtrudeCrv(extrude::ExtrudeRequest),
    /// Curve names in pick order, validated style, closed flag, and optional taper points.
    CreateLoft {
        names: Vec<String>,
        style: LoftStyle,
        closed: bool,
        start_point: Option<[f64; 3]>,
        end_point: Option<[f64; 3]>,
    },
    /// Four ordered world corners and optional Rounded corner radius.
    CreateRectangle([[f64; 3]; 4], Option<f64>),
    /// Four ordered world corners of a planar surface's rectangular boundary (#713).
    CreatePlanarSurface([[f64; 3]; 4]),
    /// Validated rails, plan and stations of exact pipes (#231).
    CreatePipe(pipe::PipeRequest),
    /// Validated profile, axis, angles and flags of one revolve (#52).
    CreateRevolve(revolve::RevolveRequest),
    /// The objects and copy offsets of one rectangular array (#006).
    CreateArray(array::ArrayRequest),
    /// The objects and copy transforms of one polar array (#705).
    CreateArrayPolar(array_polar::ArrayPolarRequest),
    /// The exact stations of one Divide run.
    CreateDivide(divide::DivideRequest),
    /// The exact output curves of one Extend run.
    CreateExtend(extend::ExtendRequest),
    /// The exact cut parameters of one Split run.
    CreateSplit(split::SplitRequest),
    /// The objects and copy offsets of one linear array.
    CreateArrayLinear(array_linear::ArrayLinearRequest),
    /// One pick's trim.
    TrimCurves(trim::TrimRequest),
    /// The validated curve, side, distance and options of one Offset.
    CreateOffsetCurve(offset::OffsetRequest),
    /// Evaluated point, 0..=2 curvature circles, and formatted report (#978).
    MarkCurvature {
        point: [f64; 3],
        circles: Vec<narwhal_pure_core::curvature::CurvatureCircle>,
        report: String,
    },
    /// Join: the selected names in selection order.
    JoinCurves(Vec<String>),
    /// One fillet's document change.
    CreateFilletCurves(fillet::CornerRequest),
    /// One chamfer's document change.
    CreateChamferCurves(fillet::CornerRequest),
    /// One arc blend's document change.
    CreateArcBlend(arc_blend::ArcBlendRequest),
    /// One ConvertToSingleSpans run: the exact single-span pieces, grouped per source.
    ConvertToSingleSpans(convert_to_single_spans::ConvertToSingleSpansRequest),
    /// The clamped curve for each periodic input.
    MakeNonPeriodic(make_nonperiodic::MakeNonPeriodicRequest),
    /// The uniform curve for each changed input.
    MakeUniform(make_uniform::MakeUniformRequest),
    /// One MakePeriodic run: the exact periodic curve per converted source.
    MakePeriodic(make_periodic::MakePeriodicRequest),
    /// One surface command's exact build (`surface_cmds`).
    Surface(Box<surface_cmds::SurfaceRequest>),
    /// Surface `(u, v)` evaluation request (#979).
    EvaluateUVPt(EvaluateUvPtRequest),
    /// One curve command's exact build (`curve_cmds`).
    Curves(Box<curve_cmds::CurveRequest>),
    /// One unified Extrude build: names, direction, distance and popup parameters.
    Extrude(extrude::ExtrudeCommandRequest),
    /// One mesh sphere (#1223): centre, frame, radius and vertical/around counts.
    CreateMeshSphere(crate::mesh_sphere::MeshSphereRequest),
    /// One mesh box (#1222): frame, size and face counts.
    CreateMeshBox(crate::mesh_box::MeshBoxRequest),
    /// One mesh ellipsoid (#1486).
    CreateMeshEllipsoid(crate::mesh_quadrics::MeshEllipsoidRequest),
    /// One mesh truncated cone (#1487).
    CreateMeshTruncatedCone(crate::mesh_quadrics::MeshTruncatedConeRequest),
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
            Payload::CreatePolyline(_) => EffectKind::CreatePolyline,
            Payload::CopyObjects(..) => EffectKind::CopyObjects,
            Payload::TransformObjects(..) => EffectKind::TransformObjects,
            Payload::CopyTransformed(..) => EffectKind::CopyTransformed,
            Payload::CreateCircle(..) => EffectKind::CreateCircle,
            Payload::FilletEdges(_) => EffectKind::FilletEdges,
            Payload::ChamferEdges(_) => EffectKind::ChamferEdges,
            Payload::ExtrudeCrv(_) => EffectKind::ExtrudeCrv,
            Payload::CreateLoft { .. } => EffectKind::CreateLoft,
            Payload::RigidTransformObjects(..) => EffectKind::RigidTransformObjects,
            Payload::CopyRigidTransformed(..) => EffectKind::CopyRigidTransformed,
            Payload::CreatePolygon { .. } => EffectKind::CreatePolygon,
            Payload::CreatePolygonPolyline { .. } => EffectKind::CreatePolygonPolyline,
            Payload::BooleanUnion { .. } => EffectKind::BooleanUnion,
            Payload::BooleanDifference { .. } => EffectKind::BooleanDifference,
            Payload::BooleanIntersection { .. } => EffectKind::BooleanIntersection,
            Payload::CreateBox(..) => EffectKind::CreateBox,
            Payload::CreateCylinder(..) => EffectKind::CreateCylinder,
            Payload::CreatePrimitive(ref r) => match r.command {
                CommandId::Cylinder => EffectKind::CreateCylinder,
                CommandId::Sphere => EffectKind::CreateSphere,
                CommandId::Cone => EffectKind::CreateCone,
                CommandId::Torus => EffectKind::CreateTorus,
                CommandId::Ellipsoid => EffectKind::CreateEllipsoid,
                CommandId::TruncatedCone => EffectKind::CreateTruncatedCone,
                CommandId::Pyramid => EffectKind::CreatePyramid,
                CommandId::TruncatedPyramid => EffectKind::CreateTruncatedPyramid,
                _ => EffectKind::CreateTube,
            },
            Payload::CreateArc(..) => EffectKind::CreateArc,
            Payload::CreateEllipse(..) => EffectKind::CreateEllipse,
            Payload::CreateRectangle(..) => EffectKind::CreateRectangle,
            Payload::CreatePlanarSurface(_) => EffectKind::CreatePlanarSurface,
            Payload::CreatePipe(_) => EffectKind::CreatePipe,
            Payload::CreateRevolve(_) => EffectKind::CreateRevolve,
            Payload::CreateArray(_) => EffectKind::CreateArray,
            Payload::CreateArrayPolar(_) => EffectKind::CreateArrayPolar,
            Payload::CreateDivide(_) => EffectKind::CreateDivide,
            Payload::CreateExtend(_) => EffectKind::CreateExtend,
            Payload::CreateSplit(_) => EffectKind::CreateSplit,
            Payload::CreateArrayLinear(_) => EffectKind::CreateArrayLinear,
            Payload::TrimCurves(_) => EffectKind::TrimCurves,
            Payload::CreateOffsetCurve(_) => EffectKind::CreateOffsetCurve,
            Payload::MarkCurvature { .. } => EffectKind::MarkCurvature,
            Payload::JoinCurves(_) => EffectKind::JoinCurves,
            Payload::CreateFilletCurves(_) => EffectKind::CreateFilletCurves,
            Payload::CreateChamferCurves(_) => EffectKind::CreateChamferCurves,
            Payload::CreateArcBlend(_) => EffectKind::CreateArcBlend,
            Payload::ConvertToSingleSpans(_) => EffectKind::ConvertToSingleSpans,
            Payload::MakeNonPeriodic(_) => EffectKind::MakeNonPeriodic,
            Payload::MakeUniform(_) => EffectKind::MakeUniform,
            Payload::MakePeriodic(_) => EffectKind::MakePeriodic,
            Payload::Surface(ref r) => r.kind(),
            Payload::EvaluateUVPt(_) => EffectKind::EvaluateUVPt,
            Payload::Curves(ref r) => r.kind(),
            Payload::Extrude(_) => EffectKind::Extrude,
            Payload::CreateMeshSphere(_) => EffectKind::CreateMeshSphere,
            Payload::CreateMeshBox(_) => EffectKind::CreateMeshBox,
            Payload::CreateMeshEllipsoid(_) => EffectKind::CreateMeshEllipsoid,
            Payload::CreateMeshTruncatedCone(_) => EffectKind::CreateMeshTruncatedCone,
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
enum CircleMode {
    CenterRadius,
    TwoPoint,
    ThreePoint,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CircleSizeMode {
    Radius,
    Diameter,
    Circumference,
    Area,
}

impl CircleSizeMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Radius => "radius",
            Self::Diameter => "diameter",
            Self::Circumference => "circumference",
            Self::Area => "area",
        }
    }

    fn step_label(self) -> &'static str {
        match self {
            Self::Radius => "Radius:",
            Self::Diameter => "Diameter:",
            Self::Circumference => "Circumference:",
            Self::Area => "Area:",
        }
    }

    /// The size value whose `radius_from` is `radius` (a preview's cursor radius).
    fn value_from_radius(self, radius: f64) -> f64 {
        match self {
            Self::Radius => radius,
            Self::Diameter => radius * 2.0,
            Self::Circumference => radius * 2.0 * std::f64::consts::PI,
            Self::Area => radius * radius * std::f64::consts::PI,
        }
    }

    fn radius_from(self, value: f64) -> f64 {
        match self {
            Self::Radius => value,
            Self::Diameter => value / 2.0,
            Self::Circumference => value / (2.0 * std::f64::consts::PI),
            Self::Area => (value / std::f64::consts::PI).sqrt(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct CircleState {
    mode: CircleMode,
    size_mode: CircleSizeMode,
    pending_size_value: Option<f64>,
    locked_radius: Option<f64>,
    vertical_result: Option<([f64; 3], f64, [[f64; 3]; 2])>,
    /// MEASURED `_StickySizeMixin` (`_sticky_defaults = {1: 1.0}`): the plain Radius
    /// step's `<default>`, the radius last USED by Circle. The host keeps it and opts in
    /// with `set_primitive_sticky`; without it Enter at the radius cancels (a host that
    /// substitutes its own default before feeding).
    sticky: Option<f64>,
}

impl Default for CircleState {
    fn default() -> Self {
        Self {
            mode: CircleMode::CenterRadius,
            size_mode: CircleSizeMode::Radius,
            pending_size_value: None,
            locked_radius: None,
            vertical_result: None,
            sticky: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MirrorMode {
    TwoPoint,
    ThreePoint,
    Object,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BevelPhase {
    SelectEdges = 0,
    EditHandles = 1,
}

/// What the next viewport pick answers while edges are being selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BevelPick {
    /// One edge, or its chain while ChainEdges is open.
    Edges = 0,
    /// FaceEdges: a face whose edges the host feeds back.
    Face = 1,
    /// Edit: an existing bevel whose recipe the host feeds back.
    Edit = 2,
    /// PreviousEdgeSelection: the host feeds the remembered edges back at once.
    Previous = 3,
}

#[derive(Clone, Debug, PartialEq)]
struct BevelState {
    phase: BevelPhase,
    pick: BevelPick,
    /// ChainEdges was entered; its options are shown and picks follow chains.
    chain_open: bool,
    /// The owner is an existing bevel being edited in place.
    editing: bool,
    owner_name: Option<String>,
    edges: Vec<(u64, f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoftPointRole {
    Start,
    End,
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
    /// Move Normal: active flag and the surface unit normal captured at step 2.
    move_normal: bool,
    move_normal_dir: Option<[f64; 3]>,
    /// The host answers Rotate3D's SurfaceNormal ([`Session::enable_surface_normal`]).
    surface_normal_host: bool,
    /// Rotate3D's axis is a surface's normal at a picked point (`SurfaceNormal`).
    axis_normal: bool,
    /// The two ends of the last axis Rotate or Rotate3D turned about, kept by the host.
    last_axis: Option<[[f64; 3]; 2]>,
    /// Copy: the collected copy vectors, last destination point, last copy vector,
    /// and mode flags (Vertical, InPlace).
    copies: Vec<[f64; 3]>,
    copy_last: Option<[f64; 3]>,
    copy_last_vector: Option<[f64; 3]>,
    copy_vertical: bool,
    copy_in_place: bool,
    /// Rotate Copy=Yes: the rotations placed so far (rows, as `CreateArrayPolar`). MEASURED
    /// (reference): Rotate with Copy=Yes asks for another angle until Enter, and one Undo
    /// removes every copy, so they are built by ONE effect at Enter.
    rotate_copies: Vec<[[f64; 4]; 3]>,
    /// Rotate/Scale: the "Second reference point" step (or Mirror 3Point's third point).
    second: Option<Arg>,
    awaiting_second: bool,
    /// Mirror: plane definition mode (default 2-point, 3Point, or Object).
    mirror_mode: MirrorMode,
    /// Mirror: explicit (origin, normal) from XAxis/YAxis/ZAxis or host-resolved Object.
    mirror_plane: Option<([f64; 3], [f64; 3])>,
    /// The active CPlane's x and y axes at the latest input (MEASURED: `CircleCmd.execute`
    /// builds the circle in `_active_cplane(ctx)` when the radius arrives).
    frame: [[f64; 3]; 2],
    /// FilletEdge/ChamferEdge two-phase edge selection & handle radius state (#232).
    bevel: Option<BevelState>,
    /// Loft: optional start/end taper points and which point prompt is active (#230).
    loft_start: Option<[f64; 3]>,
    loft_end: Option<[f64; 3]>,
    loft_picking: Option<LoftPointRole>,
    /// Circle (#220): mode, size-mode and Vertical state.
    circle: CircleState,
    /// The active CPlane at the latest input (used by `Polygon` for planar projection).
    cplane: CPlane,
    /// `Polygon` family state (#321).
    polygon: PolygonState,
    /// Scale / Scale2D / Scale1D: the host's remembered factor (the Enter `<default>` at
    /// "Scale factor or first reference point"); `None`: Enter takes 1.
    scale_sticky: Option<f64>,
    /// The factor of the transform this session built (what the host remembers once applied).
    scale_used: Option<f64>,
    prims: crate::primitives::PrimState,
    /// Box: signed typed length (from "Other corner of base or length:") and width.
    box_length: Option<f64>,
    box_width: Option<f64>,
    /// Box: the base built by a mode (#221); `None` for the default corners.
    box_base: Option<rectangle::BoxBase>,
    /// Active `Arc` native construction flow (#322).
    arc_flow: crate::arc::ArcFlow,
    /// Active construction mode for `Ellipse` (#323).
    ellipse_mode: ellipse::Mode,
    /// State machine for `CommandId::Rectangle` (#320) and `CommandId::Plane` (#713).
    rectangle: Option<RectangleState>,
    /// Line: active native mode (`Vertical`, `Angled`, `FourPoint`, `Bisector`), if any.
    line_mode: Option<LineMode>,
    /// `Polyline` autoclose tolerance.
    polyline: crate::polyline::PolylineState,
    /// `ExtrudeCrv` steps, axis and remembered distance (#229).
    extrude: extrude::ExtrudeState,
    /// `Pipe` options, steps and radius stations (#231).
    pipe: pipe::PipeState,
    /// `Revolve`'s FullCircle commitment (#52).
    revolve: revolve::RevolveState,
    /// `Array` counts, spacing steps and unit cell (#006).
    array: array::ArrayState,
    /// `ArrayPolar` steps (#705).
    array_polar: array_polar::ArrayPolarState,
    /// `Divide` mode, value, SubCrv and fed curves.
    divide: divide::DivideState,
    /// `Extend` phase, boundaries, curves and fed data.
    extend: extend::ExtendState,
    /// `Offset`'s OutputLayer bookkeeping.
    offset: offset::OffsetState,
    surface: surface_cmds::SurfaceState,
    curves: curve_cmds::CurveState,
    /// `Split` mode, chosen objects and fed curves.
    split: split::SplitState,
    /// `Trim` cutters, fed data, the pending pick and the trim count.
    trim: trim::TrimState,
    /// `Fillet` / `Chamfer` picks, fed curves and the planned corner.
    corner: fillet::CornerState,
    /// The live viewport cursor for `preview_curves` (Rectangle, Plane, Box; display only).
    preview_cursor: Option<[f64; 3]>,
    /// `ArrayLinear` count, reference points and sticky options.
    array_linear: array_linear::ArrayLinearState,
    /// `Curvature` state, live cursor evaluation, and `MarkCurvature` option (#978).
    curvature: curvature::CurvatureState,
    /// `CrvDeviation` curve selection, SubCrv state, and computed deviation/markers.
    crv_deviation: crv_deviation::CrvDeviationState,
    /// `ArcBlend` curve selection, SubCrv state and the planned blend.
    arc_blend: arc_blend::ArcBlendState,
    /// `ConvertToSingleSpans` fed curves and their planned single-span pieces.
    convert_to_single_spans: convert_to_single_spans::ConvertToSingleSpansState,
    /// `MakeNonPeriodic` fed curves.
    make_nonperiodic: make_nonperiodic::MakeNonPeriodicState,
    /// `MakeUniform` fed curves.
    make_uniform: make_uniform::MakeUniformState,
    /// `MakePeriodic` fed curves and their planned periodic curves.
    make_periodic: make_periodic::MakePeriodicState,
}

/// Display polylines as exact degree-1 output curves (preview only).
fn polyline_curves(lines: Vec<Vec<[f64; 3]>>) -> Vec<crate::curve_output::OutputCurve> {
    use crate::curve_output::{OutputCurve, JOIN_NEW, KIND_LINE, KIND_POLYLINE};
    lines
        .into_iter()
        .filter(|l| l.len() >= 2)
        .filter_map(|l| {
            let kind = if l.len() == 2 {
                KIND_LINE
            } else {
                KIND_POLYLINE
            };
            let knots: Vec<f64> = (0..l.len()).map(|i| i as f64).collect();
            let cvs: Vec<f64> = l.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
            OutputCurve::new(kind, JOIN_NEW, 0, 1, false, &knots, &cvs).ok()
        })
        .collect()
}

pub const MAX_TEXT: usize = 4096;

impl Session {
    /// A catalog session, `begin` already run (reply request 0).
    pub fn new(command: CommandId, revision: u64, ctx: &Context) -> (Self, Reply) {
        Self::new_with_extrude_distance(command, revision, ctx, 0.0)
    }

    /// `new`, with the distance the last acknowledged `ExtrudeCrv` used (its Enter default).
    pub fn new_with_extrude_distance(
        command: CommandId,
        revision: u64,
        ctx: &Context,
        extrude_distance: f64,
    ) -> (Self, Reply) {
        Self::new_with_defaults(command, revision, ctx, extrude_distance, false)
    }

    /// `new`, with sticky session defaults (`ExtrudeCrv` distance and `Curvature` `MarkCurvature`).
    pub fn new_with_defaults(
        command: CommandId,
        revision: u64,
        ctx: &Context,
        extrude_distance: f64,
        mark_curvature: bool,
    ) -> (Self, Reply) {
        let desc = if command == CommandId::Curvature {
            curvature::descriptor(mark_curvature)
        } else {
            command.descriptor()
        };
        let protocol = Protocol::new(desc);
        Self::start(
            Some(command),
            protocol,
            revision,
            ctx,
            extrude_distance,
            mark_curvature,
        )
    }

    /// Start an `EvaluateUVPt` session pre-populated with persisted `CreatePoint`/`Normalized`
    /// option defaults from prior invocations.
    pub fn new_with_evaluate_uv_pt_options(
        revision: u64,
        ctx: &Context,
        options: EvaluateUvPtOptions,
    ) -> (Self, Reply) {
        let protocol = Protocol::new(evaluate_uv_pt::descriptor(options));
        Self::start(
            Some(CommandId::EvaluateUVPt),
            protocol,
            revision,
            ctx,
            0.0,
            false,
        )
    }

    /// Read the persisted `EvaluateUVPt` options from the current session state.
    pub fn evaluate_uv_pt_options(&self) -> Result<EvaluateUvPtOptions, Error> {
        if self.command != Some(CommandId::EvaluateUVPt) {
            return Err(Error::Unsupported);
        }
        Ok(evaluate_uv_pt::options_from_protocol(&self.protocol))
    }

    /// A session for a validated non-catalog descriptor (Rust callers only).
    pub fn with_descriptor(desc: Arc<Descriptor>, revision: u64, ctx: &Context) -> (Self, Reply) {
        Self::start(None, Protocol::new(desc), revision, ctx, 0.0, false)
    }

    fn start(
        command: Option<CommandId>,
        mut protocol: Protocol,
        revision: u64,
        ctx: &Context,
        extrude_distance: f64,
        mark_curvature: bool,
    ) -> (Self, Reply) {
        let mut step = protocol.begin(ctx);
        if matches!(
            command,
            Some(CommandId::ConvertToSingleSpans | CommandId::MakePeriodic)
        ) && step.next == Next::Execute
        {
            // The selection step is the only step: the session still has to receive each
            // selected curve's exact NURBS form (`nc_session_feed_curve`) before it runs.
            step = Step {
                clear_selection: step.clear_selection,
                ..Step::stay(None)
            };
        }
        if command == Some(CommandId::MakeNonPeriodic) {
            step = make_nonperiodic::wait_for_curves(step);
        }
        if command == Some(CommandId::MakeUniform) {
            step = make_uniform::wait_for_curves(step);
        }
        let bevel = matches!(
            command,
            Some(CommandId::FilletEdge | CommandId::ChamferEdge)
        )
        .then(|| BevelState {
            phase: BevelPhase::SelectEdges,
            pick: BevelPick::Edges,
            chain_open: false,
            editing: false,
            owner_name: None,
            edges: Vec::new(),
        });
        let curvature_state = {
            let mut st = curvature::CurvatureState::new(mark_curvature);
            if command == Some(CommandId::Curvature) {
                if let Some(Arg::Text(name)) = protocol.args.first() {
                    st.selected_name = Some(name.clone());
                }
            }
            st
        };
        let mut session = Self {
            command,
            protocol,
            state: State::Active,
            last_request: 0,
            revision,
            last_effect: 0,
            claimed: false,
            normal: ctx.cplane.z,
            move_normal: false,
            move_normal_dir: None,
            surface_normal_host: false,
            axis_normal: false,
            last_axis: None,
            copies: Vec::new(),
            rotate_copies: Vec::new(),
            copy_last: None,
            copy_last_vector: None,
            copy_vertical: false,
            copy_in_place: false,
            second: None,
            awaiting_second: false,
            mirror_mode: MirrorMode::TwoPoint,
            mirror_plane: None,
            frame: [ctx.cplane.x, ctx.cplane.y],
            circle: CircleState::default(),
            cplane: ctx.cplane,
            polygon: PolygonState::default(),
            scale_sticky: None,
            scale_used: None,
            prims: crate::primitives::PrimState::default(),
            box_length: None,
            box_width: None,
            box_base: None,
            arc_flow: crate::arc::ArcFlow::Center,
            ellipse_mode: ellipse::Mode::Default,
            bevel,
            loft_start: None,
            loft_end: None,
            loft_picking: None,
            rectangle: match command {
                Some(CommandId::Rectangle) => Some(RectangleState::new()),
                Some(CommandId::Plane) => {
                    Some(RectangleState::for_family(rectangle::Family::Plane))
                }
                _ => None,
            },
            line_mode: None,
            polyline: crate::polyline::PolylineState::default(),
            extrude: {
                let mut extrude = extrude::ExtrudeState::new(extrude_distance);
                if command == Some(CommandId::Extrude) {
                    extrude.set_unified_active(true);
                }
                if command == Some(CommandId::ExtrudeSrf) {
                    extrude.set_srf_active(true);
                }
                extrude
            },
            pipe: pipe::PipeState::default(),
            revolve: revolve::RevolveState::default(),
            array: array::ArrayState::default(),
            array_polar: array_polar::ArrayPolarState::default(),
            divide: divide::DivideState::default(),
            extend: extend::ExtendState::default(),
            offset: offset::OffsetState::default(),
            surface: surface_cmds::SurfaceState::default(),
            curves: curve_cmds::CurveState::default(),
            split: split::SplitState::default(),
            trim: trim::TrimState::default(),
            corner: fillet::CornerState::new(command == Some(CommandId::Chamfer)),
            preview_cursor: None,
            array_linear: array_linear::ArrayLinearState::default(),
            curvature: curvature_state,
            crv_deviation: crv_deviation::CrvDeviationState::default(),
            arc_blend: arc_blend::ArcBlendState::default(),
            convert_to_single_spans: convert_to_single_spans::ConvertToSingleSpansState::default(),
            make_nonperiodic: make_nonperiodic::MakeNonPeriodicState::default(),
            make_uniform: make_uniform::MakeUniformState::default(),
            make_periodic: make_periodic::MakePeriodicState::default(),
        };
        if command == Some(CommandId::Array) {
            session.array.sync(&mut session.protocol);
        }
        session.after(0, step)
    }

    /// Set the host's sticky `(radius, height)` `<default>`s for Sphere, Cone, Cylinder or Circle (radius)
    /// (MEASURED `_StickySizeMixin`: the values last USED by that command).
    pub fn set_primitive_sticky(&self, radius: f64, height: f64) -> Result<Self, Error> {
        if self.command == Some(CommandId::Cylinder) {
            return self.set_cylinder_sticky(radius, height);
        }
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command == Some(CommandId::Circle) {
            if !(radius.is_finite() && radius > 0.0) {
                return Err(Error::Malformed);
            }
            let mut next = self.clone();
            next.circle.sticky = Some(radius);
            return Ok(next);
        }
        if !matches!(self.command, Some(CommandId::Sphere | CommandId::Cone)) {
            return Err(Error::Unsupported);
        }
        if !(radius.is_finite() && height.is_finite()) {
            return Err(Error::Malformed);
        }
        let mut next = self.clone();
        next.prims.set_sticky([radius, height]);
        Ok(next)
    }

    /// Set per-session Cylinder sticky `(radius, height)` defaults supplied by the host
    /// (single source of truth while the host compatibility path exists, #488).
    pub fn set_cylinder_sticky(&self, radius: f64, height: f64) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if let State::Awaiting(_) = self.state {
            return Err(Error::Busy);
        }
        if self.command != Some(CommandId::Cylinder) {
            return Err(Error::Unsupported);
        }
        if !(radius.is_finite() && height.is_finite() && radius > 0.0 && height > 0.0) {
            return Err(Error::Malformed);
        }
        let mut next = self.clone();
        next.prims.set_sticky([radius, height]);
        Ok(next)
    }

    /// Set the document's absolute tolerance, the distance at which picking the start
    /// point again autocloses a `Polyline` (MEASURED `_document_tolerance`).
    pub fn set_polyline_tolerance(&self, tolerance: f64) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if !matches!(self.command, Some(CommandId::Polyline | CommandId::Curve)) {
            return Err(Error::Unsupported);
        }
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err(Error::Malformed);
        }
        let mut next = self.clone();
        next.polyline.tolerance = tolerance;
        next.curves.tolerance = tolerance;
        Ok(next)
    }

    /// The document's absolute tolerance for a session that measures with it (Extend).
    pub fn set_document_tolerance(&self, tolerance: f64) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if let State::Awaiting(_) = self.state {
            return Err(Error::Busy);
        }
        let mut next = self.clone();
        match self.command {
            Some(CommandId::Extend) => next.extend.set_tolerance(tolerance)?,
            Some(CommandId::Fillet | CommandId::Chamfer) => next.corner.set_tolerance(tolerance)?,
            _ => return Err(Error::Unsupported),
        }
        Ok(next)
    }

    pub fn command(&self) -> Option<CommandId> {
        self.command
    }

    pub fn protocol(&self) -> &Protocol {
        &self.protocol
    }

    /// Every MODE option in effect, by option name: the protocol's last mode switch
    /// plus the modes each engine keeps itself (Circle, Rectangle/Box, Arc, Ellipse,
    /// Line, Mirror, Polygon, Move/Copy flags). The host underlines these at the
    /// prompt, as the old app's `active_modes` did. A name the prompt does not show
    /// is simply never drawn.
    pub fn active_modes(&self) -> Vec<String> {
        let mut out: Vec<&str> = Vec::new();
        if let Some(m) = self.protocol.active_mode() {
            out.push(m);
        }
        match self.command {
            Some(CommandId::Circle) => {
                out.extend(match self.circle.mode {
                    CircleMode::CenterRadius => None,
                    CircleMode::TwoPoint => Some("2Point"),
                    CircleMode::ThreePoint => Some("3Point"),
                    CircleMode::Vertical => Some("Vertical"),
                });
                out.extend(match self.circle.size_mode {
                    CircleSizeMode::Radius => None,
                    CircleSizeMode::Diameter => Some("Diameter"),
                    CircleSizeMode::Circumference => Some("Circumference"),
                    CircleSizeMode::Area => Some("Area"),
                });
            }
            Some(CommandId::Arc) => out.extend(match self.arc_flow {
                crate::arc::ArcFlow::Center => None,
                crate::arc::ArcFlow::CenterLength => Some("Length"),
                crate::arc::ArcFlow::StartPoint => Some("StartPoint"),
                crate::arc::ArcFlow::Direction => Some("Direction"),
                crate::arc::ArcFlow::Midpoint => Some("Midpoint"),
            }),
            Some(CommandId::Ellipse) => out.extend(match self.ellipse_mode {
                ellipse::Mode::Default => vec![],
                ellipse::Mode::Vertical => vec!["Vertical"],
                ellipse::Mode::Corner => vec!["Corner"],
                ellipse::Mode::Diameter => vec!["Diameter"],
                ellipse::Mode::DiameterVertical => vec!["Diameter", "Vertical"],
                ellipse::Mode::FromFoci => vec!["FromFoci"],
            }),
            Some(CommandId::Polygon) => out.extend(match self.polygon.variant {
                crate::polygon::Variant::Center => None,
                crate::polygon::Variant::Edge => Some("Edge"),
                crate::polygon::Variant::Star => Some("Star"),
            }),
            Some(CommandId::Mirror) => out.extend(match self.mirror_mode {
                MirrorMode::TwoPoint => None,
                MirrorMode::ThreePoint => Some("3Point"),
                MirrorMode::Object => Some("Object"),
            }),
            _ => {}
        }
        if let Some(r) = &self.rectangle {
            out.extend(r.mode_names());
        }
        if let Some(m) = self.line_mode {
            out.push(m.name());
        }
        if self.move_normal {
            out.push("Normal");
        }
        if self.axis_normal {
            out.push("SurfaceNormal");
        }
        if self.copy_vertical {
            out.push("Vertical");
        }
        if self.copy_in_place {
            out.push("InPlace");
        }
        let mut names: Vec<String> = Vec::new();
        for n in out {
            if !names.iter().any(|m| m == n) {
                names.push(n.to_string());
            }
        }
        names
    }

    /// [`Protocol::pop_pending_multi`] on the running session.
    pub fn pop_pending_multi(&mut self) -> Option<String> {
        self.protocol.pop_pending_multi()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn finished(&self) -> bool {
        self.state == State::Finished
    }

    /// Snapshot of live `Polygon` session state for host preview/UI constraint glue.
    pub fn polygon_state(&self) -> Result<polygon::StateSnapshot, Error> {
        if self.command != Some(CommandId::Polygon) {
            return Err(Error::Unsupported);
        }
        Ok(self.polygon.snapshot(&self.protocol))
    }

    /// Read-only snapshot of an active/awaiting Rectangle session's mode, step,
    /// ortho/distance flags, and accepted points/scalar for host preview & UI (#320).
    pub fn rectangle_state(&self) -> Result<rectangle::RectSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        match &self.rectangle {
            Some(rect) if !self.box_family() => Ok(rect.snapshot()),
            _ => Err(Error::Unsupported),
        }
    }

    /// Read-only Loft session state for the host's prompt, options and picks (#230).
    pub fn loft_state(&self) -> Result<LoftSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::Loft) {
            return Err(Error::Unsupported);
        }
        let Payload::CreateLoft { style, closed, .. } = self.loft_options(Vec::new()) else {
            unreachable!("loft_options builds CreateLoft")
        };
        Ok(LoftSnapshot {
            step: match self.loft_picking {
                None => 0,
                Some(LoftPointRole::Start) => 1,
                Some(LoftPointRole::End) => 2,
            },
            pending_option: self.protocol.pending_option(),
            style,
            closed,
            point: self.loft_point_active(),
            start: self.loft_start,
            names: self.protocol.pending_multi().to_vec(),
        })
    }

    /// The host's exact curve data for one named object (`nc_session_feed_curve`). Only a
    /// family that measures curves accepts it, and only at the step that asks for curves;
    /// everywhere else it is `Unsupported`, so no session silently ignores geometry.
    pub fn feed_curve(
        &self,
        request: u64,
        revision: u64,
        curve: crate::curve_input::CurveData,
    ) -> Result<(Self, Reply), Error> {
        self.admit(request, revision)?;
        if self.command == Some(CommandId::Extend) {
            let mut next = Self {
                last_request: request,
                revision,
                ..self.clone()
            };
            let step = next.extend.feed_curve(&mut next.protocol, curve)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Split) {
            let mut next = Self {
                last_request: request,
                revision,
                ..self.clone()
            };
            let step = next.split.feed_curve(&next.protocol, curve)?;
            return Ok(next.after(request, step));
        }
        if matches!(self.command, Some(CommandId::Fillet | CommandId::Chamfer)) {
            let mut next = Self {
                last_request: request,
                revision,
                ..self.clone()
            };
            let step = next.corner.feed_curve(&next.protocol, curve)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Trim) {
            let mut next = Self {
                last_request: request,
                revision,
                ..self.clone()
            };
            let step = next.trim.feed_curve(&mut next.protocol, curve)?;
            return Ok(next.after(request, step));
        }
        let mut next = Self {
            last_request: request,
            revision,
            ..self.clone()
        };
        let step = match self.command {
            Some(CommandId::Divide) => next.divide.feed_curve(&next.protocol, curve)?,
            Some(CommandId::CrvDeviation) => {
                next.crv_deviation
                    .feed_curve(&next.protocol, revision, curve)?
            }
            Some(CommandId::ArcBlend) => {
                next.arc_blend
                    .feed_curve(&mut next.protocol, revision, curve)?
            }
            Some(CommandId::ConvertToSingleSpans) => next
                .convert_to_single_spans
                .feed_curve(&next.protocol, curve)?,
            Some(CommandId::MakeNonPeriodic) => {
                next.make_nonperiodic.feed_curve(&next.protocol, curve)?
            }
            Some(CommandId::MakeUniform) => next.make_uniform.feed_curve(&next.protocol, curve)?,
            Some(CommandId::MakePeriodic) => {
                next.make_periodic.feed_curve(&next.protocol, curve)?
            }
            _ => return Err(Error::Unsupported),
        };
        Ok(next.after(request, step))
    }

    /// The host's answer that typed operand names are not in the document (BH-0003): they are
    /// refused by name, the typed set is dropped and the prompt stays open. Only Loft's curve
    /// step asks for it; every name must be one the session holds.
    pub fn refuse_names(
        &self,
        request: u64,
        revision: u64,
        missing: &[String],
    ) -> Result<(Self, Reply), Error> {
        self.admit(request, revision)?;
        let held = self.protocol.pending_multi();
        if self.command != Some(CommandId::Loft)
            || self.loft_picking.is_some()
            || self.protocol.has_pending_option()
            || missing.is_empty()
            || !missing.iter().all(|name| held.contains(name))
        {
            return Err(Error::Malformed);
        }
        let mut next = Self {
            last_request: request,
            revision,
            ..self.clone()
        };
        next.protocol.clear_pending_multi();
        let listed: Vec<_> = missing.iter().map(|name| text::repr(name)).collect();
        let step = Step {
            message: Some(format!(
                "Loft: no object{} named {}",
                if missing.len() == 1 { "" } else { "s" },
                listed.join(", ")
            )),
            next: Next::Continue,
            clear_selection: false,
        };
        Ok(next.after(request, step))
    }

    /// Snapshot of live `Line` session state for host preview/axis-constraint glue (#219).
    pub fn line_state(&self) -> Result<LineStateSnapshot, Error> {
        if self.command != Some(CommandId::Line) {
            return Err(Error::Unsupported);
        }
        let mut flags = 0u32;
        if matches!(
            self.protocol.option_value("BothSides"),
            Some(Value::Bool(true))
        ) {
            flags |= LINE_FLAG_BOTH_SIDES;
        }
        let mode = match self.line_mode {
            None => LINE_MODE_PLAIN,
            Some(LineMode::Vertical) => LINE_MODE_VERTICAL,
            Some(LineMode::Angled) => LINE_MODE_ANGLED,
            Some(LineMode::FourPoint) => LINE_MODE_FOUR_POINT,
            Some(LineMode::Bisector) => LINE_MODE_BISECTOR,
        };
        let mut arg_kinds = [LINE_ARG_NONE; 4];
        let mut args = [[0.0; 3]; 4];
        let arg_count = self.protocol.args.len().min(4);
        for (i, arg) in self.protocol.args.iter().take(4).enumerate() {
            match arg {
                Arg::Point(p) => {
                    arg_kinds[i] = LINE_ARG_POINT;
                    args[i] = *p;
                }
                Arg::Number(v) => {
                    arg_kinds[i] = LINE_ARG_NUMBER;
                    args[i] = [*v, 0.0, 0.0];
                }
                _ => {}
            }
        }
        let mut axis_origin = [0.0; 3];
        let mut axis_dir = [0.0; 3];
        if self.state == State::Active {
            if let Some(lm) = self.line_mode {
                let expected_args = match lm {
                    LineMode::Vertical => 1,
                    LineMode::Angled | LineMode::FourPoint | LineMode::Bisector => 3,
                };
                if self.protocol.step_index == expected_args
                    && self.protocol.args.len() == expected_args
                {
                    if let Ok((origin, dir)) = self.line_axis(lm) {
                        flags |= LINE_FLAG_HAS_AXIS;
                        axis_origin = origin;
                        axis_dir = dir;
                    }
                }
            }
        }
        Ok(LineStateSnapshot {
            step_index: self.protocol.step_index as u32,
            pending_option: self.protocol.pending_option().map_or(0, |i| i as u32 + 1),
            mode,
            flags,
            arg_count: arg_count as u32,
            arg_kinds,
            args,
            axis_origin,
            axis_dir,
        })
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
        let scale = self.scale_prompt();
        let prompt = if self.state == State::Active {
            if self.command == Some(CommandId::Polyline) {
                crate::polyline::prompt(&self.protocol)
            } else if self.command == Some(CommandId::Curve) {
                curve_cmds::curve_prompt(&self.protocol)
            } else if self.command == Some(CommandId::Conic) {
                curve_cmds::conic_prompt(&self.curves, &self.protocol)
            } else if let Some(c) = self.command.filter(|c| crate::primitives::owns(*c)) {
                let base = self.prims.prompt(c, &self.protocol);
                self.protocol.prompt_with_base_and_options(
                    base.as_deref(),
                    self.prims.shown_options(c, self.protocol.step_index),
                )
            } else if self.command == Some(CommandId::Ellipse) {
                self.protocol.prompt_with_base_and_options(
                    self.first_prompt(),
                    Some(ellipse::shown_options(
                        self.ellipse_mode,
                        self.protocol.step_index,
                    )),
                )
            } else if self.command == Some(CommandId::Polygon) {
                self.protocol.prompt_with_base_and_options(
                    self.polygon.step_prompt(&self.protocol),
                    Some(self.polygon.shown_options(&self.protocol)),
                )
            } else if let Some(v) = self.circle_enter_default() {
                // MEASURED `_StickySizeMixin.prompt`: "Radius <1.000> ( ... ):".
                self.protocol
                    .prompt_with_base(Some(&format!("Radius <{v:.3}>:")))
            } else if self.command == Some(CommandId::Offset) {
                self.offset.prompt(&self.protocol)
            } else if let Some(p) = self.bevel_pending_prompt() {
                p
            } else if let Some(p) = (self.command == Some(CommandId::Extend))
                .then(|| self.extend.prompt(&self.protocol))
                .flatten()
            {
                p
            } else if let Some(p) = (self.command == Some(CommandId::Split))
                .then(|| self.split.prompt(&self.protocol))
                .flatten()
            {
                p
            } else if let Some(p) = (self.command == Some(CommandId::Trim))
                .then(|| self.trim.prompt(&self.protocol))
                .flatten()
            {
                p
            } else if let Some(p) = (self.command == Some(CommandId::Chamfer))
                .then(|| self.corner.prompt(&self.protocol))
                .flatten()
            {
                p
            } else if self.command == Some(CommandId::Scale1D) {
                let shown: &[usize] = if self.scale1d_direction() {
                    &[0, 1, 2, 3, 4, 5]
                } else {
                    &[0, 1, 2]
                };
                self.protocol.prompt_with_base_and_options(
                    scale.as_deref().or_else(|| self.first_prompt()),
                    Some(shown),
                )
            } else if let (Some(CommandId::Box | CommandId::MeshBox), Some(rect)) =
                (self.command, &self.rectangle)
            {
                // A Box mode is chosen before the first point.
                let shown: &[usize] = if rect.is_started() {
                    &[]
                } else {
                    &[0, 1, 2, 3, 4, 5]
                };
                self.protocol
                    .prompt_with_base_and_options(self.first_prompt(), Some(shown))
            } else {
                let dynamic = if matches!(
                    self.command,
                    Some(CommandId::ExtrudeCrv | CommandId::Extrude | CommandId::ExtrudeSrf)
                ) {
                    self.extrude.prompt(&self.protocol)
                } else if self.command == Some(CommandId::ArrayLinear) {
                    self.array_linear.prompt(&self.protocol)
                } else if scale.is_some() {
                    scale.clone()
                } else {
                    None
                };
                self.protocol
                    .prompt_with_base(dynamic.as_deref().or_else(|| self.first_prompt()))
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
            Next::Done => {
                self.state = State::Finished;
                Transition::Done
            }
            Next::Execute => {
                let payload = match self.command {
                    Some(CommandId::Point) => match self.protocol.args.first() {
                        Some(Arg::Point(p)) => Payload::CreatePoint(*p),
                        _ => unreachable!("Point's only step is a point"),
                    },
                    Some(CommandId::Polyline) => {
                        Payload::CreatePolyline(crate::polyline::points(&self.protocol))
                    }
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
                        LineEnd::Refused(reason) => {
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
                    Some(CommandId::Rectangle | CommandId::Plane) => match self
                        .rectangle
                        .as_ref()
                        .expect("Rectangle/Plane session owns RectangleState")
                        .build_payload(&self.cplane)
                    {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(
                        c @ (CommandId::Sphere
                        | CommandId::Cone
                        | CommandId::Cylinder
                        | CommandId::Torus
                        | CommandId::Ellipsoid
                        | CommandId::TruncatedCone
                        | CommandId::Pyramid
                        | CommandId::TruncatedPyramid
                        | CommandId::Tube),
                    ) => match self.prims.build(c, &self.protocol, &self.cplane) {
                        Ok(r) => Payload::CreatePrimitive(Box::new(r)),
                        Err(reason) => {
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
                    Some(CommandId::Polygon) => {
                        match self.polygon.build_effect(&self.protocol, &self.cplane) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Arc) => {
                        match crate::arc::compute_arc(
                            self.arc_flow,
                            &self.protocol.args,
                            self.normal,
                            crate::arc::clockwise(&self.protocol),
                        ) {
                            Ok([start, on_arc, end]) => Payload::CreateArc(start, on_arc, end),
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Ellipse) => {
                        let mark_foci = matches!(
                            self.protocol.option_value("MarkFoci"),
                            Some(Value::Bool(true))
                        );
                        match ellipse::build(
                            self.ellipse_mode,
                            &self.protocol.args,
                            &self.cplane,
                            mark_foci,
                        ) {
                            Ok(geom) => Payload::CreateEllipse(geom),
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Box) => match self.box_payload() {
                        Ok(payload) => payload,
                        Err(reason) => {
                            // MEASURED `BoxCmd.execute`: positive-height and zero-area refusals
                            // END the command (done=True) rather than re-prompting.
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
                    Some(CommandId::Array) => match self.array.payload(
                        &self.protocol,
                        [self.cplane.x, self.cplane.y, self.cplane.z],
                    ) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::Extend) => match self.extend.payload() {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::Fillet | CommandId::Chamfer) => match self.corner.payload() {
                        Some(payload) => payload,
                        None => {
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some("nothing to fillet".into()),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    Some(CommandId::ArcBlend) => match self.arc_blend.payload() {
                        Some(payload) => payload,
                        None => {
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some("ArcBlend: nothing to blend".into()),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    Some(CommandId::Trim) => match self.trim.payload() {
                        Some(payload) => payload,
                        None => {
                            // Execute comes only from a fed target that planned a trim.
                            self.state = State::Finished;
                            let reply = self.reply(
                                request,
                                Transition::Cancelled,
                                Some("Trim: nothing to trim".into()),
                                clear_selection,
                            );
                            return (self, reply);
                        }
                    },
                    Some(CommandId::Split) => match self.split.payload(&self.protocol) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::Divide) => match self.divide.payload(&self.protocol) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::ConvertToSingleSpans) => {
                        match self.convert_to_single_spans.payload(&self.protocol) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::MakeNonPeriodic) => {
                        match self.make_nonperiodic.payload(&self.protocol) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::MakeUniform) => {
                        match self.make_uniform.payload(&self.protocol) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::MakePeriodic) => {
                        match self.make_periodic.payload(&self.protocol) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::ArrayLinear) => match self.array_linear.payload(&self.protocol)
                    {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::ArrayPolar) => {
                        match self.array_polar.payload(&self.protocol, self.cplane.z) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Join) => match join::payload(&self.protocol) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::Offset) => {
                        match self.offset.payload(&self.protocol, self.cplane.z) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Revolve) => match self.revolve.payload(&self.protocol) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::Pipe) => match self.pipe.payload(&self.protocol) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(CommandId::ExtrudeCrv) => {
                        match self.extrude.payload(&self.protocol, self.normal) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::ExtrudeSrf) => {
                        match self.extrude.srf_payload(&self.protocol, self.normal) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Extrude) => {
                        match self.extrude.unified_payload(&self.protocol, self.normal) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(
                        c @ (CommandId::Rotate
                        | CommandId::Scale
                        | CommandId::Mirror
                        | CommandId::Scale2D
                        | CommandId::Scale1D
                        | CommandId::Rotate3D
                        | CommandId::Orient
                        | CommandId::Orient3Pt),
                    ) if c == CommandId::Rotate
                        && !self.rotate_copies.is_empty()
                        && self.protocol.args.len() <= 2 =>
                    {
                        Payload::CreateArrayPolar(array_polar::ArrayPolarRequest {
                            names: self.object_set(),
                            transforms: std::mem::take(&mut self.rotate_copies),
                        })
                    }
                    Some(
                        c @ (CommandId::Rotate
                        | CommandId::Scale
                        | CommandId::Mirror
                        | CommandId::Scale2D
                        | CommandId::Scale1D
                        | CommandId::Rotate3D
                        | CommandId::Orient
                        | CommandId::Orient3Pt),
                    ) => {
                        match self.transform_and_factor(c) {
                            Ok(Some((m, _, _)))
                                if c == CommandId::Rotate
                                    && matches!(
                                        self.protocol.option_value("Copy"),
                                        Some(Value::Bool(true))
                                    ) =>
                            {
                                // Keep this rotation and ask for the next angle.
                                self.rotate_copies.push(std::array::from_fn(|i| {
                                    [m[0][i], m[1][i], m[2][i], m[3][i]]
                                }));
                                self.protocol.args.truncate(2);
                                self.protocol.step_index = 2;
                                self.second = None;
                                self.awaiting_second = false;
                                let reply = self.reply(request, Transition::Prompt, None, false);
                                return (self, reply);
                            }
                            Ok(Some((m, defining, factor))) => {
                                self.scale_used = factor;
                                let copy = matches!(
                                    self.protocol.option_value("Copy"),
                                    Some(Value::Bool(true))
                                );
                                let rigid = matches!(
                                    self.protocol.option_value("Rigid"),
                                    Some(Value::Bool(true))
                                );
                                if c.is_scale_family() && rigid {
                                    let _ = defining;
                                    if copy {
                                        Payload::CopyRigidTransformed(self.object_set(), m)
                                    } else {
                                        Payload::RigidTransformObjects(self.object_set(), m)
                                    }
                                } else if copy {
                                    Payload::CopyTransformed(self.object_set(), m, defining)
                                } else {
                                    Payload::TransformObjects(self.object_set(), m, defining)
                                }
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
                                let message = (!reason.is_empty())
                                    .then(|| format!("{}: {reason}", self.name()));
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    message,
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(
                        c @ (CommandId::BooleanUnion
                        | CommandId::BooleanDifference
                        | CommandId::BooleanIntersection),
                    ) => match self.boolean(c) {
                        Ok(payload) => payload,
                        Err(reason) => {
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
                    Some(
                        c @ (CommandId::Curve
                        | CommandId::CurveThroughPt
                        | CommandId::CurveThroughPolyline
                        | CommandId::ExtractWireframe
                        | CommandId::Catenary
                        | CommandId::Conic
                        | CommandId::CurveThroughSrfControlPt),
                    ) => {
                        match curve_cmds::payload(c, &self.curves, &self.protocol, self.cplane.z) {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(
                        c @ (CommandId::PlanarSrf
                        | CommandId::EdgeSrf
                        | CommandId::Cap
                        | CommandId::ExtrudeCrvToPoint
                        | CommandId::ExtrudeCrvTapered
                        | CommandId::Sweep1
                        | CommandId::OffsetSrf
                        | CommandId::Shell
                        | CommandId::SrfPt
                        | CommandId::DupEdge
                        | CommandId::DupBorder
                        | CommandId::MoveFace
                        | CommandId::MoveEdge
                        | CommandId::Sweep2
                        | CommandId::BooleanSplit
                        | CommandId::CreateSolid
                        | CommandId::OrientOnSrf
                        | CommandId::Pull
                        | CommandId::ClosestPt
                        | CommandId::OffsetNormal
                        | CommandId::ExtrudeSrfToPoint
                        | CommandId::ExtrudeSrfAlongCrv
                        | CommandId::Slab
                        | CommandId::BlendSrf
                        | CommandId::MatchSrf
                        | CommandId::WireCut),
                    ) => {
                        match surface_cmds::payload(c, &self.surface, &self.protocol, self.cplane.z)
                        {
                            Ok(payload) => payload,
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::Loft) => self.loft(),
                    Some(CommandId::Curvature) => {
                        unreachable!("Curvature handles picks in feed_curvature")
                    }
                    Some(CommandId::CrvDeviation) => {
                        self.state = State::Finished;
                        let reply = self.reply(request, Transition::Done, message, clear_selection);
                        return (self, reply);
                    }
                    Some(CommandId::EvaluateUVPt) => {
                        match evaluate_uv_pt::build_request(&self.protocol) {
                            Ok(req) => Payload::EvaluateUVPt(req),
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::MeshBox) => match self.mesh_box_request() {
                        Ok(req) => Payload::CreateMeshBox(req),
                        Err(reason) => {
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
                    Some(CommandId::MeshEllipsoid) => {
                        match crate::mesh_quadrics::build_ellipsoid_request(&self.protocol) {
                            Ok(req) => Payload::CreateMeshEllipsoid(req),
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::MeshTruncatedCone) => {
                        match crate::mesh_quadrics::build_truncated_cone_request(
                            &self.protocol,
                            &self.cplane,
                        ) {
                            Ok(req) => Payload::CreateMeshTruncatedCone(req),
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
                                    clear_selection,
                                );
                                return (self, reply);
                            }
                        }
                    }
                    Some(CommandId::MeshSphere) => {
                        match self
                            .prims
                            .build(CommandId::MeshSphere, &self.protocol, &self.cplane)
                            .and_then(|r| crate::mesh_sphere::from_primitive(&r, &self.protocol))
                        {
                            Ok(req) => Payload::CreateMeshSphere(req),
                            Err(reason) => {
                                self.state = State::Finished;
                                let reply = self.reply(
                                    request,
                                    Transition::Cancelled,
                                    Some(reason),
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

    /// MEASURED `_FromToTransformCmd._delta_of` and `MoveCmd._delta_of`: `to - from`,
    /// under Vertical the CPlane normal times a typed distance or projected point, and
    /// under Normal the captured surface normal via `narwhal_pure_core::transform_normal`.
    fn move_vector(&self) -> Option<[f64; 3]> {
        if self.move_normal {
            let origin = match self.protocol.args.get(2) {
                Some(Arg::Point(p)) => *p,
                _ => return None,
            };
            let n = self.move_normal_dir?;
            return match self.protocol.args.get(3) {
                Some(Arg::Number(d)) => {
                    narwhal_pure_core::transform_normal::normal_displacement_distance(n, *d)
                }
                Some(Arg::Point(to)) => {
                    narwhal_pure_core::transform_normal::normal_displacement_to_point(
                        origin, *to, n,
                    )
                }
                _ => None,
            };
        }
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
    /// MEASURED `_StickySizeMixin._sticky_key` / `_enter_default`: Circle's own plain
    /// Radius step (centre-radius flow, radius size mode, no option sub-prompt) shows
    /// and accepts on Enter the radius last used.
    fn circle_enter_default(&self) -> Option<f64> {
        (self.state == State::Active
            && self.command == Some(CommandId::Circle)
            && self.circle.mode == CircleMode::CenterRadius
            && self.circle.size_mode == CircleSizeMode::Radius
            && self.circle.vertical_result.is_none()
            && self.protocol.step_index == 1
            && !self.protocol.has_pending_option()
            && self.protocol.steps().get(1).map(|(l, _)| l.as_str()) == Some("Radius:"))
        .then_some(self.circle.sticky)
        .flatten()
    }

    /// The axis a Rotate or Rotate3D session remembers once its pending effect applies, as
    /// two points (Rotate: the centre, then the centre moved along the CPlane normal). It
    /// answers the next UseLastCenter or UseLastAxis of that command.
    pub fn axis_remembers(&self) -> Option<[[f64; 3]; 2]> {
        if !matches!(self.state, State::Awaiting(_)) {
            return None;
        }
        let point = |k: usize| match self.protocol.args.get(k) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        };
        let start = point(1)?;
        match self.command? {
            CommandId::Rotate => Some([start, along(start, self.cplane.z)]),
            CommandId::Rotate3D => Some([start, point(2)?]),
            _ => None,
        }
    }

    /// Give a Rotate or Rotate3D session the axis the last such command turned about
    /// ([`Self::axis_remembers`]).
    pub fn set_last_axis(&self, axis: [[f64; 3]; 2]) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if !matches!(self.command, Some(CommandId::Rotate | CommandId::Rotate3D)) {
            return Err(Error::Unsupported);
        }
        if !axis.iter().flatten().all(|v| v.is_finite()) {
            return Err(Error::Malformed);
        }
        let mut next = self.clone();
        next.last_axis = Some(axis);
        Ok(next)
    }

    /// The host resolves surface normals ([`Self::surface_step`]), so Rotate3D's
    /// SurfaceNormal runs here instead of handing off (`Unsupported`).
    pub fn enable_surface_normal(&self) -> Self {
        let mut next = self.clone();
        next.surface_normal_host = true;
        next
    }

    /// The surface the current step asks for, whose exact plane or normal only the host
    /// knows. It answers a plane or a normal as `Input::Point` with `ctx.cplane.z` the
    /// normal there.
    pub fn surface_step(&self) -> Option<SurfaceStep> {
        if self.state != State::Active {
            return None;
        }
        let step = self.protocol.step_index;
        if self.command == Some(CommandId::Mirror) {
            return (self.mirror_mode == MirrorMode::Object && step == 1)
                .then_some(SurfaceStep::MirrorPlane);
        }
        if !(self.move_normal || self.axis_normal) {
            return None;
        }
        match (step, self.protocol.args.get(1)) {
            (1, _) => Some(SurfaceStep::NormalSurface),
            (2, Some(Arg::Text(name))) => Some(SurfaceStep::NormalPoint(name.clone())),
            _ => None,
        }
    }

    /// Set the host's remembered scale factor for a Scale-family session: the Enter
    /// `<default>` at "Scale factor or first reference point" (MEASURED help: the factor
    /// used becomes the next default of that scale command).
    pub fn set_scale_sticky(&self, factor: f64) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if !self.command.is_some_and(CommandId::is_scale_family) {
            return Err(Error::Unsupported);
        }
        if !(factor.is_finite() && factor != 0.0) {
            return Err(Error::Malformed);
        }
        let mut next = self.clone();
        next.scale_sticky = Some(factor);
        Ok(next)
    }

    /// The factor a Scale-family session remembers once its pending effect applies.
    pub fn scale_remembers(&self) -> Option<f64> {
        match &self.state {
            State::Awaiting(_) => self.scale_used,
            _ => None,
        }
    }

    /// "Scale factor or first reference point <f>:", `f` the remembered factor or 1
    /// before any for Scale (MEASURED reference: a fresh Scale shows `<1>`).
    fn scale_prompt(&self) -> Option<String> {
        // Only Scale is measured fresh; the other scale commands show no default yet.
        let fresh = (self.command == Some(CommandId::Scale)).then_some(1.0);
        let f = self.scale_sticky.or(fresh)?;
        (self.command.is_some_and(CommandId::is_scale_family)
            && self.protocol.step_index == 2
            && !self.awaiting_second)
            .then(|| format!("Scale factor or first reference point <{f}>:"))
    }

    /// The radius Circle remembers for its next `<default>` once this effect applies:
    /// MEASURED `_StickySizeMixin._feed` records only the plain flow's typed or picked
    /// size (not 2Point/3Point/Vertical).
    pub fn circle_remembers(&self) -> Option<f64> {
        if self.command != Some(CommandId::Circle)
            || self.circle.mode != CircleMode::CenterRadius
            || self.circle.vertical_result.is_some()
        {
            return None;
        }
        match &self.state {
            State::Awaiting(e) => match e.payload {
                Payload::CreateCircle(_, r, _, false) if r.is_finite() => Some(r.abs()),
                _ => None,
            },
            _ => None,
        }
    }

    fn first_prompt(&self) -> Option<&'static str> {
        if let Some(rect) = &self.rectangle {
            return rect.current_prompt();
        }
        let both = matches!(
            self.protocol.option_value("BothSides"),
            Some(Value::Bool(true))
        );
        if self.awaiting_second {
            return Some(if self.command == Some(CommandId::Mirror) {
                "Third point of mirror plane:"
            } else if self.scale1d_direction() {
                "Scale direction:"
            } else {
                "Second reference point:"
            });
        }
        if self.command == Some(CommandId::Mirror) {
            return match (self.mirror_mode, self.protocol.step_index) {
                (MirrorMode::ThreePoint, 1) => Some("First point of mirror plane:"),
                (MirrorMode::ThreePoint, 2) => Some("Second point of mirror plane:"),
                (MirrorMode::Object, 1) => Some("Select planar surface for the mirror plane:"),
                _ => None,
            };
        }
        if self.command == Some(CommandId::Copy) {
            // MEASURED `CopyCmd.prompt`: after a placed copy the TO step says when to stop.
            return (self.protocol.step_index == 2 && !self.copies.is_empty())
                .then_some("Point to copy to. Press Enter when done:");
        }
        if self.box_family() && self.box_length.is_some() && self.box_width.is_none() {
            return Some("Width. Press Enter to use length:");
        }
        if self.command == Some(CommandId::Arc) {
            return crate::arc::step_prompt(self.arc_flow, self.protocol.step_index);
        }
        if self.command == Some(CommandId::Ellipse) {
            return ellipse::step_prompt(self.ellipse_mode, self.protocol.step_index);
        }
        if self.command == Some(CommandId::Loft) {
            return match self.loft_picking {
                Some(LoftPointRole::Start) => Some("Start point for loft:"),
                Some(LoftPointRole::End) => Some("End point for loft:"),
                None => None,
            };
        }
        (self.command == Some(CommandId::Line)
            && self.line_mode.is_none()
            && self.protocol.step_index == 0
            && both)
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
        Ok(self.transform_and_factor(command)?.map(|(m, d, _)| (m, d)))
    }

    /// [`Self::transform`] and, for the Scale family, the factor it applied.
    fn transform_and_factor(
        &self,
        command: CommandId,
    ) -> Result<Option<TransformAndFactor>, String> {
        let point = |i: usize| match self.protocol.args.get(i) {
            Some(Arg::Point(p)) => *p,
            _ => unreachable!("a transform's anchor step is a point"),
        };
        let z = self.normal;
        let mut factor = None;
        let (matrix, defining) = match command {
            CommandId::Rotate => {
                let origin = point(1);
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
                        dot(cross(u, w), z).datan2(dot(u, w))
                    }
                    _ => unreachable!("Rotate's angle is a number or two points"),
                };
                (affine(rotation(z, angle), origin), vec![origin])
            }
            CommandId::Scale => {
                let origin = point(1);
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
                factor = Some(f);
                (scaling(origin, f), Vec::new())
            }
            CommandId::Mirror => {
                let (mirror_origin, normal) = if let Some((o, n)) = self.mirror_plane {
                    (o, n)
                } else if self.mirror_mode == MirrorMode::ThreePoint {
                    let Some(Arg::Point(third)) = &self.second else {
                        return Ok(None);
                    };
                    let origin = point(1);
                    (origin, cross(sub(point(2), origin), sub(*third, origin)))
                } else {
                    let origin = point(1);
                    (origin, cross(sub(point(2), origin), z))
                };
                let length =
                    (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
                        .dpowf(0.5);
                if length < 1e-9 {
                    // MEASURED (live session 3): a mirror line parallel to the CPlane
                    // normal ends the command with nothing made, no message, no Undo record.
                    // Other degenerate planes (3Point, Object) keep their message (OURS).
                    if self.mirror_plane.is_none() && self.mirror_mode != MirrorMode::ThreePoint {
                        return Err(String::new());
                    }
                    return Err("those points do not define a mirror plane".into());
                }
                let n = [normal[0] / length, normal[1] / length, normal[2] / length];
                let mut m3 = [[0.0; 3]; 3];
                for (r, row) in m3.iter_mut().enumerate() {
                    for (c, v) in row.iter_mut().enumerate() {
                        *v = (if r == c { 1.0 } else { 0.0 }) - 2.0 * n[r] * n[c];
                    }
                }
                (affine(m3, mirror_origin), Vec::new())
            }
            CommandId::Scale2D => {
                // MEASURED `Scale2DCmd`: reference distances are measured IN the CPlane;
                // the matrix is f in the plane and 1 along its normal.
                let origin = point(1);
                let planar = |p: [f64; 3]| {
                    let v = sub(p, origin);
                    let k = dot(v, z);
                    (dot(v, v) - k * k).max(0.0).sqrt()
                };
                let f = match (self.protocol.args.get(2), &self.second) {
                    (Some(Arg::Number(f)), _) => *f,
                    (Some(Arg::Point(_)), None) => return Ok(None),
                    (Some(Arg::Point(a)), Some(b)) => {
                        let reference = planar(*a);
                        if reference <= 1e-12 {
                            return Err("the first reference point is at the base point".into());
                        }
                        let new = match b {
                            Arg::Number(n) => *n,
                            Arg::Point(p) => planar(*p),
                            _ => unreachable!("a distance-or-point answer"),
                        };
                        new / reference
                    }
                    _ => unreachable!("Scale2D's factor is a number or two points"),
                };
                if f == 0.0 {
                    return Err("a scale factor of 0 would flatten the objects to a line".into());
                }
                let mut m3 = [[0.0; 3]; 3];
                for (r, row) in m3.iter_mut().enumerate() {
                    for (c, v) in row.iter_mut().enumerate() {
                        *v = (if r == c { f } else { 0.0 }) + (1.0 - f) * z[r] * z[c];
                    }
                }
                factor = Some(f);
                (affine(m3, origin), Vec::new())
            }
            CommandId::Scale1D => {
                // MEASURED `Scale1DCmd._compute`: a typed factor then a direction point (or a
                // CPlane axis); or reference points, the size measured ALONG base -> first.
                // A factor of 0 flattens (the help: "Typing 0 ... flattens the object").
                let origin = point(1);
                let (d, f) = match (self.protocol.args.get(2), &self.second) {
                    (Some(_), None) => return Ok(None),
                    (Some(Arg::Number(f)), Some(Arg::Point(p))) => {
                        let Some(d) = normalize_cplane(sub(*p, origin)) else {
                            return Err("the direction point is at the base point".into());
                        };
                        (d, *f)
                    }
                    (Some(Arg::Point(a)), Some(b)) => {
                        let v = sub(*a, origin);
                        let reference = dot(v, v).sqrt();
                        if reference <= 1e-12 {
                            return Err("the first reference point is at the base point".into());
                        }
                        let d = [v[0] / reference, v[1] / reference, v[2] / reference];
                        let new = match b {
                            Arg::Number(n) => *n,
                            Arg::Point(p) => dot(sub(*p, origin), d),
                            _ => unreachable!("a distance-or-point answer"),
                        };
                        (d, new / reference)
                    }
                    _ => unreachable!("Scale1D's factor is a number or two points"),
                };
                let mut m3 = [[0.0; 3]; 3];
                for (r, row) in m3.iter_mut().enumerate() {
                    for (c, v) in row.iter_mut().enumerate() {
                        *v = (if r == c { 1.0 } else { 0.0 }) + (f - 1.0) * d[r] * d[c];
                    }
                }
                factor = Some(f);
                (affine(m3, origin), Vec::new())
            }
            CommandId::Rotate3D => {
                // MEASURED `Rotate3DCmd._axis_and_origin` + `_AngleCmd._compute`: positive is
                // right-handed about start -> end; reference points are flattened onto the
                // plane through the start normal to the axis. The axis ends follow the
                // matrix (the host's UseLastAxis history).
                let (start, end) = (point(1), point(2));
                let Some(axis) = normalize_cplane(sub(end, start)) else {
                    return Err("the two ends of the rotation axis are the same point".into());
                };
                let angle = match (self.protocol.args.get(3), &self.second) {
                    (Some(Arg::Number(deg)), _) => deg * (std::f64::consts::PI / 180.0),
                    (Some(Arg::Point(_)), None) => return Ok(None),
                    (Some(Arg::Point(a)), Some(Arg::Point(b))) => {
                        let flat = |p: &[f64; 3]| {
                            let v = sub(*p, start);
                            let k = dot(v, axis);
                            [v[0] - k * axis[0], v[1] - k * axis[1], v[2] - k * axis[2]]
                        };
                        let (u, w) = (flat(a), flat(b));
                        if dot(u, u) <= 1e-24 || dot(w, w) <= 1e-24 {
                            return Err("a reference point lies on the rotation axis".into());
                        }
                        dot(cross(u, w), axis).datan2(dot(u, w))
                    }
                    _ => unreachable!("Rotate3D's angle is a number or two points"),
                };
                (affine(rotation(axis, angle), start), vec![start, end])
            }
            CommandId::Orient | CommandId::Orient3Pt => {
                let pts: Vec<[f64; 3]> = (1..self.protocol.args.len()).map(point).collect();
                let scale = self.protocol.option_value("Scale");
                match orient_matrix(command, &pts, scale, false)? {
                    Some(m) => (m, Vec::new()),
                    None => return Ok(None),
                }
            }
            _ => unreachable!("not a transform command"),
        };
        if !matrix.iter().flatten().all(|v| v.is_finite()) {
            return Err("the transform is not finite".into()); // OURS
        }
        Ok(Some((matrix, defining, factor)))
    }

    /// Scale1D after a typed factor: the added step is "Scale direction", not a reference.
    fn scale1d_direction(&self) -> bool {
        self.command == Some(CommandId::Scale1D)
            && self.awaiting_second
            && matches!(self.protocol.args.get(2), Some(Arg::Number(_)))
    }

    /// Scale1D's `XAxis`/`YAxis`/`ZAxis` and Rotate3D's `SurfaceNormal`, `UseLastAxis` and
    /// `SubCrv`. `Ok(None)`: not one of these; the ordinary protocol answers.
    fn transform_family_mode(
        &mut self,
        input: Input,
        ctx: &Context,
    ) -> Result<Option<Step>, Error> {
        let Input::Text(t) = input else {
            return Ok(None);
        };
        let Some(mode) = self.protocol.peek_mode(t, ctx) else {
            return Ok(None);
        };
        let say = |m: String| {
            Ok(Some(Step {
                message: Some(m),
                next: Next::Continue,
                clear_selection: false,
            }))
        };
        match (self.command, mode) {
            (Some(CommandId::Scale1D), "XAxis" | "YAxis" | "ZAxis") => {
                if !self.scale1d_direction() {
                    // OURS: Python offers the axes only at "Scale direction"; elsewhere the
                    // word is not an option there, so say where it belongs.
                    return say(format!("Scale1D: {mode} answers the scale direction prompt"));
                }
                // MEASURED (research_all_13 note 132): XAxis finishes the command, scaling
                // along X. DERIVED: the active CPlane's axes (`Scale1DCmd.on_mode`).
                let axis = match mode {
                    "XAxis" => ctx.cplane.x,
                    "YAxis" => ctx.cplane.y,
                    _ => ctx.cplane.z,
                };
                let Some(Arg::Point(o)) = self.protocol.args.get(1) else {
                    unreachable!("Scale1D's base step is a point")
                };
                self.second = Some(Arg::Point([o[0] + axis[0], o[1] + axis[1], o[2] + axis[2]]));
                self.awaiting_second = false;
                Ok(Some(Step {
                    message: None,
                    next: Next::Execute,
                    clear_selection: false,
                }))
            }
            // MEASURED `Rotate3DCmd.on_mode`: SurfaceNormal picks a surface and a point on it;
            // the host resolves the exact surface normal, so it owns that branch.
            (Some(CommandId::Rotate3D), "SurfaceNormal") => {
                if self.protocol.args.is_empty() {
                    return say("Rotate3D: select the objects before SurfaceNormal".into());
                }
                if self.protocol.step_index != 1 || self.awaiting_second {
                    return say("Rotate3D: SurfaceNormal answers the rotation axis prompt".into());
                }
                if !self.surface_normal_host {
                    return Err(Error::Unsupported);
                }
                self.axis_normal = true;
                self.protocol.replace_steps_from(
                    1,
                    vec![
                        (
                            "Select surface for rotation axis:".into(),
                            StepKind::Objects,
                        ),
                        (
                            "Point on surface for rotation axis:".into(),
                            StepKind::Point,
                        ),
                        ("Angle or first reference point:".into(), StepKind::DistanceOrPoint),
                    ],
                );
                say("Rotate3D: SurfaceNormal -- select a surface and a point on it".into())
            }
            // MEASURED `_AngleCmd.on_mode`: both axis points come from the previous axis,
            // which the host keeps (`set_last_axis`).
            (Some(CommandId::Rotate3D), "UseLastAxis") => {
                if self.protocol.step_index != 1 || self.awaiting_second {
                    return say("Rotate3D: UseLastAxis answers the rotation axis prompt".into());
                }
                let Some([start, end]) = self.last_axis else {
                    return say("Rotate3D: there is no previous rotation axis yet".into());
                };
                self.axis_normal = false;
                self.protocol.replace_steps_from(
                    1,
                    vec![
                        ("Start of rotation axis:".into(), StepKind::Point),
                        ("End of rotation axis:".into(), StepKind::Point),
                        ("Angle or first reference point:".into(), StepKind::DistanceOrPoint),
                    ],
                );
                self.protocol.feed_point(start).ok_or(Error::Unsupported)?;
                Ok(Some(self.protocol.feed_point(end).ok_or(Error::Unsupported)?))
            }
            // MEASURED `Rotate3DCmd.subcrv_refusal`.
            (Some(CommandId::Rotate3D), "SubCrv") => say(
                "Rotate3D: SubCrv is not implemented yet (Rotate3D transforms document objects rather than an ephemeral sub-curve)".into(),
            ),
            _ => Ok(None),
        }
    }

    /// MEASURED `_TransformCmd`: the added "Second reference point" step. Rotate's is a
    /// POINT step, Scale's a number (the new size) or a point; relative input is read from
    /// the first reference point. Enter cancels, a typo re-prompts.
    fn second_reference(&mut self, input: Input, ctx: &Context) -> Step {
        if let Input::Text(t) = input {
            if let Some(step) = self.protocol.feed_option(t, ctx) {
                return step;
            }
        }
        let index = if self.command == Some(CommandId::Rotate3D) {
            3
        } else {
            2
        };
        let direction = self.scale1d_direction();
        let first = match self.protocol.args.get(index) {
            Some(Arg::Point(p)) => *p,
            // Scale1D's "Scale direction" step reads relative input from the base point.
            Some(Arg::Number(_)) if direction => match self.protocol.args.get(1) {
                Some(Arg::Point(p)) => *p,
                _ => unreachable!("Scale1D's base step is a point"),
            },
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
            _ if self.command.is_some_and(CommandId::is_scale_family) && !direction => {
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
        let from_last = matches!(
            self.protocol.option_value("FromLastPoint"),
            Some(Value::Bool(true))
        );
        let base = if from_last {
            self.copy_last.unwrap_or(from)
        } else {
            from
        };
        let raw = sub(point, base);
        let mut vector = if self.copy_vertical {
            let n = self.normal;
            let scalar = dot(raw, n);
            [n[0] * scalar, n[1] * scalar, n[2] * scalar]
        } else {
            raw
        };
        if let Some(previous) = self.copy_last_vector {
            if matches!(
                self.protocol.option_value("UseLastDistance"),
                Some(Value::Bool(true))
            ) {
                let length = dot(vector, vector).sqrt();
                let old_length = dot(previous, previous).sqrt();
                if length > 1e-12 && old_length > 1e-12 {
                    vector = [
                        vector[0] * old_length / length,
                        vector[1] * old_length / length,
                        vector[2] * old_length / length,
                    ];
                }
            }
            if matches!(
                self.protocol.option_value("UseLastDirection"),
                Some(Value::Bool(true))
            ) {
                let length = dot(vector, vector).sqrt();
                let old_length = dot(previous, previous).sqrt();
                if length > 1e-12 && old_length > 1e-12 {
                    vector = [
                        previous[0] * length / old_length,
                        previous[1] * length / old_length,
                        previous[2] * length / old_length,
                    ];
                }
            }
        }
        let destination = [
            base[0] + vector[0],
            base[1] + vector[1],
            base[2] + vector[2],
        ];
        let message =
            if vector.iter().all(|v| v.is_finite()) && destination.iter().all(|v| v.is_finite()) {
                self.copies.push(vector);
                self.copy_last = Some(destination);
                self.copy_last_vector = Some(vector);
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

    /// MEASURED `LineCmd.execute` (plain line and native modes Vertical/Angled/FourPoint/
    /// Bisector): zero-length re-prompts the end silently; BothSides mirrors the start
    /// through the origin (`2 * origin - end`). OURS: a line whose ends or length are not
    /// finite is refused, never created (Python builds a NaN curve there).
    fn line(&self) -> LineEnd {
        let both_sides = matches!(
            self.protocol.option_value("BothSides"),
            Some(Value::Bool(true))
        );
        if let Some(mode) = self.line_mode {
            return self.line_with_mode(mode, both_sides);
        }
        let (Some(Arg::Point(p1)), Some(Arg::Point(p2))) =
            (self.protocol.args.first(), self.protocol.args.get(1))
        else {
            return LineEnd::Refused("Line: the line is not finite".into());
        };
        let (mut p1, p2) = (*p1, *p2);
        if text::dist(p1, p2) <= 0.0 {
            return LineEnd::ZeroLength;
        }
        if both_sides {
            p1 = [
                2.0 * p1[0] - p2[0],
                2.0 * p1[1] - p2[1],
                2.0 * p1[2] - p2[2],
            ];
        }
        if !p1.iter().all(|v| v.is_finite()) || !text::dist(p1, p2).is_finite() {
            return LineEnd::Refused("Line: the line is not finite".into());
        }
        LineEnd::Line(p1, p2)
    }

    /// Compute `(origin, unit_direction)` for `Vertical`, `Angled`, `FourPoint`, or
    /// `Bisector` from the collected arguments and `self.normal`.
    fn line_axis(&self, mode: LineMode) -> Result<([f64; 3], [f64; 3]), String> {
        let args = &self.protocol.args;
        match mode {
            LineMode::Vertical => match args.first() {
                Some(Arg::Point(p0)) => Ok((*p0, self.normal)),
                _ => Err("Line: the line is not finite".into()),
            },
            LineMode::Angled => {
                let (Some(Arg::Point(b0)), Some(Arg::Point(b1)), Some(Arg::Number(deg))) =
                    (args.first(), args.get(1), args.get(2))
                else {
                    return Err("Line: the line is not finite".into());
                };
                let delta = sub(*b1, *b0);
                if !delta.iter().all(|v| v.is_finite()) || !deg.is_finite() {
                    return Err("Line: the line is not finite".into());
                }
                let Some(base) = normalize_cplane(delta) else {
                    return Err("Line: the base line has no length".into());
                };
                let n = self.normal;
                let t = *deg * (std::f64::consts::PI / 180.0);
                let (c, s) = (t.dcos(), t.dsin());
                let k = dot(n, base);
                let cr = cross(n, base);
                let d = [
                    base[0] * c + cr[0] * s + n[0] * k * (1.0 - c),
                    base[1] * c + cr[1] * s + n[1] * k * (1.0 - c),
                    base[2] * c + cr[2] * s + n[2] * k * (1.0 - c),
                ];
                if !d.iter().all(|v| v.is_finite()) {
                    return Err("Line: the line is not finite".into());
                }
                Ok((*b0, d))
            }
            LineMode::FourPoint => {
                let (Some(Arg::Point(b0)), Some(Arg::Point(b1)), Some(Arg::Point(start))) =
                    (args.first(), args.get(1), args.get(2))
                else {
                    return Err("Line: the line is not finite".into());
                };
                let delta = sub(*b1, *b0);
                if !delta.iter().all(|v| v.is_finite()) {
                    return Err("Line: the line is not finite".into());
                }
                let Some(base) = normalize_cplane(delta) else {
                    return Err("Line: the base line has no length".into());
                };
                Ok((*start, base))
            }
            LineMode::Bisector => {
                let (Some(Arg::Point(v0)), Some(Arg::Point(a1)), Some(Arg::Point(a2))) =
                    (args.first(), args.get(1), args.get(2))
                else {
                    return Err("Line: the line is not finite".into());
                };
                let d1 = sub(*a1, *v0);
                let d2 = sub(*a2, *v0);
                if !d1.iter().all(|v| v.is_finite()) || !d2.iter().all(|v| v.is_finite()) {
                    return Err("Line: the line is not finite".into());
                }
                let (Some(u), Some(v)) = (normalize_cplane(d1), normalize_cplane(d2)) else {
                    return Err("Line: an arm of the angle has no length".into());
                };
                let sum = [u[0] + v[0], u[1] + v[1], u[2] + v[2]];
                let Some(d) = normalize_cplane(sum) else {
                    return Err("Line: a straight (180 degree) angle has no single bisector".into());
                };
                Ok((*v0, d))
            }
        }
    }

    /// MEASURED `LineCmd._direction` + `native_line_modes.project_end` for Vertical,
    /// Angled, FourPoint and Bisector.
    fn line_with_mode(&self, mode: LineMode, both_sides: bool) -> LineEnd {
        let (origin, dir) = match self.line_axis(mode) {
            Ok(pair) => pair,
            Err(reason) => return LineEnd::Refused(reason),
        };
        let (end_input, is_point) = match self.protocol.args.last() {
            Some(Arg::Point(p)) => (*p, true),
            Some(Arg::Number(len)) => ([*len, 0.0, 0.0], false),
            _ => return LineEnd::Refused("Line: the line is not finite".into()),
        };
        match narwhal_pure_core::line_modes::project_end(
            origin, dir, end_input, is_point, both_sides,
        ) {
            Ok((p1, p2)) => LineEnd::Line(p1, p2),
            Err(2) => LineEnd::ZeroLength,
            Err(1) => LineEnd::Refused(format!("Line: degenerate direction for {}", mode.name())),
            Err(_) => LineEnd::Refused("Line: the line is not finite".into()),
        }
    }

    /// MEASURED `CircleCmd.execute` (#220): centre-and-radius (with Radius/Diameter,
    /// Circumference and Area size modes), 2Point, 3Point and Vertical circles.
    /// OURS: any circle whose centre, radius or frame is not finite is refused.
    fn circle(&self) -> Result<Payload, String> {
        let finite = |v: &[f64; 3]| v.iter().all(|c| c.is_finite());
        if let Some((center, radius, frame)) = self.circle.vertical_result {
            if !radius.is_finite() || !finite(&center) || !frame.iter().all(finite) {
                return Err("Circle: the circle is not finite".into());
            }
            return Ok(Payload::CreateCircle(center, radius, frame, true));
        }
        match self.circle.mode {
            CircleMode::TwoPoint => {
                let (Some(Arg::Point(a)), Some(Arg::Point(b))) =
                    (self.protocol.args.first(), self.protocol.args.get(1))
                else {
                    return Err("Circle: the circle is not finite".into());
                };
                let d = text::dist(*a, *b);
                if d <= 0.0 {
                    return Err("Circle: the two ends of the diameter are the same point".into());
                }
                let center = [
                    (a[0] + b[0]) / 2.0,
                    (a[1] + b[1]) / 2.0,
                    (a[2] + b[2]) / 2.0,
                ];
                let radius = d / 2.0;
                if !radius.is_finite() || !finite(&center) || !self.frame.iter().all(finite) {
                    return Err("Circle: the circle is not finite".into());
                }
                Ok(Payload::CreateCircle(center, radius, self.frame, false))
            }
            CircleMode::ThreePoint => {
                let (Some(Arg::Point(p1)), Some(Arg::Point(p2)), Some(Arg::Point(p3))) = (
                    self.protocol.args.first(),
                    self.protocol.args.get(1),
                    self.protocol.args.get(2),
                ) else {
                    return Err("Circle: the circle is not finite".into());
                };
                let u = [p2[0] - p1[0], p2[1] - p1[1], p2[2] - p1[2]];
                let v = [p3[0] - p1[0], p3[1] - p1[1], p3[2] - p1[2]];
                let n = cross(u, v);
                let nn = dot(n, n);
                let uu = dot(u, u);
                let vv = dot(v, v);
                if !nn.is_finite() || !uu.is_finite() || !vv.is_finite() {
                    return Err("Circle: the circle is not finite".into());
                }
                if nn <= 1e-24 * (uu * vv).max(1e-300) {
                    return Err(
                        "Circle: the three points are in a line, so no circle passes through them"
                            .into(),
                    );
                }
                let a = cross(v, n);
                let b = cross(n, u);
                let center = [
                    p1[0] + (uu * a[0] + vv * b[0]) / (2.0 * nn),
                    p1[1] + (uu * a[1] + vv * b[1]) / (2.0 * nn),
                    p1[2] + (uu * a[2] + vv * b[2]) / (2.0 * nn),
                ];
                let radius = text::dist(center, *p1);
                let Some(x) = normalize3([p1[0] - center[0], p1[1] - center[1], p1[2] - center[2]])
                else {
                    return Err("Circle: the circle is not finite".into());
                };
                let Some(n_unit) = normalize3(n) else {
                    return Err("Circle: the circle is not finite".into());
                };
                let Some(y) = normalize3(cross(n_unit, x)) else {
                    return Err("Circle: the circle is not finite".into());
                };
                let frame = [x, y];
                if !radius.is_finite() || !finite(&center) || !frame.iter().all(finite) {
                    return Err("Circle: the circle is not finite".into());
                }
                Ok(Payload::CreateCircle(center, radius, frame, false))
            }
            CircleMode::CenterRadius | CircleMode::Vertical => {
                let (Some(Arg::Point(center)), Some(Arg::Number(typed))) =
                    (self.protocol.args.first(), self.protocol.args.get(1))
                else {
                    return Err("Circle: the circle is not finite".into());
                };
                let typed = *typed;
                if typed <= 0.0 {
                    return Err("Radius must be positive".into());
                }
                let radius = self.circle.size_mode.radius_from(typed);
                if !radius.is_finite() || !finite(center) || !self.frame.iter().all(finite) {
                    return Err("Circle: the circle is not finite".into());
                }
                Ok(Payload::CreateCircle(*center, radius, self.frame, false))
            }
        }
    }

    fn apply_circle_size_label(&mut self) {
        self.protocol
            .set_step_label(1, self.circle.size_mode.step_label().into());
    }

    /// MEASURED `CircleCmd._vertical_circle_at`.
    fn circle_vertical_at(&mut self, pick: [f64; 3], ctx: &Context) -> Step {
        let Some(Arg::Point(center)) = self.protocol.args.first() else {
            return Step {
                message: Some("Circle: the circle is not finite".into()),
                next: Next::Finish,
                clear_selection: false,
            };
        };
        let center = *center;
        let n = ctx.cplane.z;
        let d = [
            pick[0] - center[0],
            pick[1] - center[1],
            pick[2] - center[2],
        ];
        let dn = dot(d, n);
        let d_proj = [d[0] - dn * n[0], d[1] - dn * n[1], d[2] - dn * n[2]];
        let Some(u) = normalize3(d_proj) else {
            return Step {
                message: Some(
                    "Circle: pick away from the centre to set the circle's direction".into(),
                ),
                next: Next::Continue,
                clear_selection: false,
            };
        };
        let r_raw = self
            .circle
            .locked_radius
            .unwrap_or_else(|| text::dist(center, pick));
        let r = self.circle.size_mode.radius_from(r_raw);
        if r <= 0.0 || r.is_nan() {
            return Step {
                message: Some("Radius must be positive".into()),
                next: Next::Continue,
                clear_selection: false,
            };
        }
        let finite = |v: &[f64; 3]| v.iter().all(|c| c.is_finite());
        if !r.is_finite() || !finite(&center) || !finite(&u) || !finite(&n) {
            return Step {
                message: Some("Circle: the circle is not finite".into()),
                next: Next::Finish,
                clear_selection: false,
            };
        }
        self.protocol.args.push(Arg::Number(r));
        self.protocol.step_index = 2;
        self.circle.vertical_result = Some((center, r, [u, n]));
        Step {
            message: None,
            next: Next::Execute,
            clear_selection: false,
        }
    }

    /// MEASURED `CircleCmd`: handle option set/mode events and bare `"diameter"`/`"radius"`.
    fn circle_handle_option_event(&mut self, event: OptionEvent, default_step: Step) -> Step {
        match event {
            OptionEvent::Mode(name) => match name.as_str() {
                "2Point" | "3Point" => {
                    if !self.protocol.args.is_empty() {
                        return Step {
                            message: Some(format!(
                                "Circle: {name} is chosen before the first point"
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                    }
                    self.circle.pending_size_value = None;
                    self.circle.locked_radius = None;
                    self.circle.vertical_result = None;
                    if name == "2Point" {
                        self.circle.mode = CircleMode::TwoPoint;
                        self.protocol.set_steps(vec![
                            ("Start of diameter:".into(), StepKind::Point),
                            ("End of diameter:".into(), StepKind::Point),
                        ]);
                    } else {
                        self.circle.mode = CircleMode::ThreePoint;
                        self.protocol.set_steps(vec![
                            ("First point:".into(), StepKind::Point),
                            ("Second point:".into(), StepKind::Point),
                            ("Third point:".into(), StepKind::Point),
                        ]);
                    }
                    Step {
                        message: Some(format!("Circle: {name} mode")),
                        next: Next::Continue,
                        clear_selection: false,
                    }
                }
                "Vertical" => {
                    if !self.protocol.args.is_empty() {
                        return Step {
                            message: Some(
                                "Circle: Vertical is chosen before the first point".into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                    }
                    self.circle.mode = CircleMode::Vertical;
                    self.circle.locked_radius = None;
                    self.circle.vertical_result = None;
                    self.protocol.reset_steps();
                    self.apply_circle_size_label();
                    Step {
                        message: None,
                        next: Next::Continue,
                        clear_selection: false,
                    }
                }
                _ => default_step,
            },
            OptionEvent::Set(name, value) => match name.as_str() {
                "Radius/Diameter" => {
                    let is_diam =
                        matches!(&value, Value::Text(t) if t.eq_ignore_ascii_case("diameter"));
                    self.circle.size_mode = if is_diam {
                        CircleSizeMode::Diameter
                    } else {
                        CircleSizeMode::Radius
                    };
                    self.apply_circle_size_label();
                    Step {
                        message: Some(format!(
                            "Circle: Radius/Diameter set -- the size step now accepts a {} value.",
                            self.circle.size_mode.as_str()
                        )),
                        next: Next::Continue,
                        clear_selection: false,
                    }
                }
                "Circumference" | "Area" => {
                    let pm = match self.circle.mode {
                        CircleMode::TwoPoint => Some("2Point"),
                        CircleMode::ThreePoint => Some("3Point"),
                        CircleMode::CenterRadius | CircleMode::Vertical => None,
                    };
                    if let Some(pm) = pm {
                        return Step {
                            message: Some(format!(
                                "Circle: {name} sets the size of a centre-and-radius circle; in {pm} mode the points fix the size"
                            )),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                    }
                    let Value::Number(v) = value else {
                        return default_step;
                    };
                    self.circle.size_mode = if name == "Circumference" {
                        CircleSizeMode::Circumference
                    } else {
                        CircleSizeMode::Area
                    };
                    if !self.protocol.args.is_empty() {
                        self.protocol.args.push(Arg::Number(v));
                        self.protocol.step_index += 1;
                        return Step {
                            message: None,
                            next: Next::Execute,
                            clear_selection: false,
                        };
                    }
                    self.circle.pending_size_value = Some(v);
                    Step {
                        message: Some(format!(
                            "Circle: {name}={} noted -- now pick the centre.",
                            text::format_g(v)
                        )),
                        next: Next::Continue,
                        clear_selection: false,
                    }
                }
                _ => default_step,
            },
        }
    }

    /// MEASURED `_LengthWidthMixin._corner2`: second corner from either a picked corner or
    /// typed length + width in `plane`.
    fn box_corner2(&self, c1: [f64; 3], plane: &CPlane) -> [f64; 3] {
        if let (Some(length), Some(width)) = (self.box_length, self.box_width) {
            return [
                c1[0] + length * plane.x[0] + width * plane.y[0],
                c1[1] + length * plane.x[1] + width * plane.y[1],
                c1[2] + length * plane.x[2] + width * plane.y[2],
            ];
        }
        match self.protocol.args.get(1) {
            Some(Arg::Point(c2)) => *c2,
            _ => unreachable!("Box's second base argument is a corner point or length/width"),
        }
    }

    /// Box's modes (#221): the option at the first prompt, then the base picks. `None`: the
    /// input belongs to the default corners. OURS: an answer that leaves no base is refused
    /// and asked for again.
    fn box_mode_step(&mut self, input: Input, ctx: &Context) -> Option<Step> {
        let mut rect = match (&self.rectangle, input) {
            (Some(rect), _) => rect.clone(),
            (None, Input::Text(t) | Input::TextWithCursor(t, _))
                if self.protocol.step_index == 0
                    && self
                        .protocol
                        .match_mode_option(crate::protocol::strip(t))
                        .is_some_and(|hit| {
                            hit.map_or(true, |n| !crate::mesh_box::COUNT_OPTIONS.contains(&n))
                        }) =>
            {
                RectangleState::for_family(rectangle::Family::Box)
            }
            _ => return None,
        };
        let mut step = rect.feed(&self.protocol, input, ctx);
        if step.next != Next::Execute {
            if rect.edge_is_a_point(&ctx.cplane) {
                step.message =
                    Some("Box: the edge must have a length in the construction plane".into());
                return Some(step);
            }
            // Nothing chosen (an ambiguous name): still the default corners.
            if rect != RectangleState::for_family(rectangle::Family::Box) {
                self.rectangle = Some(rect);
            }
            return Some(step);
        }
        match rect.box_base(&ctx.cplane) {
            Err(message) => {
                step.message = Some(message);
                step.next = Next::Continue;
            }
            Ok(base) => {
                self.rectangle = None;
                self.box_base = Some(base);
                self.protocol.args = vec![Arg::Point(base.corner), Arg::Point(base.opposite)];
                self.protocol.step_index = 2;
                match base.height {
                    Some(height) => {
                        self.protocol.args.push(Arg::Number(height));
                        self.protocol.step_index = 3;
                    }
                    None => step.next = Next::Continue,
                }
            }
        }
        Some(step)
    }

    /// MEASURED `BoxCmd` steps 1..3 (other corner or length, optional width, height).
    fn box_step(&mut self, input: Input, ctx: &Context) -> Step {
        let stay = |message: Option<String>| Step {
            message,
            next: Next::Continue,
            clear_selection: false,
        };
        let finish = |message: Option<String>| Step {
            message,
            next: Next::Finish,
            clear_selection: false,
        };
        let Some(&Arg::Point(c1)) = self.protocol.args.first() else {
            unreachable!("Box's first step is a corner point")
        };
        let cursor = match input {
            Input::TextWithCursor(_, p) => Some(p),
            _ => None,
        };
        let typed = match input {
            Input::Text(t) | Input::TextWithCursor(t, _) => crate::protocol::strip(t),
            _ => "",
        };
        let is_blank = matches!(input, Input::Enter)
            || (matches!(input, Input::Text(_) | Input::TextWithCursor(..)) && typed.is_empty());
        if !is_blank && text::parse_number(typed, ctx.model_unit).is_err() {
            if let Some(Ok(name)) = self.protocol.match_mode_option(typed) {
                return stay(Some(format!(
                    "Box: {name} is chosen before the first point"
                )));
            }
        }

        // Step 1b: "Width. Press Enter to use length:"
        if let (Some(length), None) = (self.box_length, self.box_width) {
            if is_blank {
                let w = length.abs() * cursor_sign(cursor, c1, ctx.cplane.y);
                self.box_width = Some(w);
                self.protocol.args.push(Arg::Number(length));
                self.protocol.step_index = 2;
                return stay(None);
            }
            let width = match input {
                Input::Point(p) => dot(sub(p, c1), ctx.cplane.y),
                _ => match text::parse_number(typed, ctx.model_unit) {
                    Ok(v) => v * cursor_sign(cursor, c1, ctx.cplane.y),
                    Err(_) => match text::parse_point(typed, &ctx.cplane, Some(c1), ctx.model_unit)
                    {
                        Ok(p) => dot(sub(p, c1), ctx.cplane.y),
                        Err(e) => return stay(Some(e)),
                    },
                },
            };
            if width.abs() < 1e-12 {
                return stay(Some("Box: the width must not be zero".into()));
            }
            self.box_width = Some(width);
            self.protocol.args.push(Arg::Number(length));
            self.protocol.step_index = 2;
            return stay(None);
        }

        // Step 1: "Other corner of base or length:"
        if self.protocol.step_index == 1 {
            if is_blank {
                return finish(Some("Box cancelled".into()));
            }
            if let Input::Point(p) = input {
                self.protocol.args.push(Arg::Point(p));
                self.protocol.step_index = 2;
                return stay(None);
            }
            if let Ok(value) = text::parse_number(typed, ctx.model_unit) {
                if value.abs() < 1e-12 {
                    return stay(Some("Box: the length must not be zero".into()));
                }
                self.box_length = Some(value * cursor_sign(cursor, c1, ctx.cplane.x));
                return stay(None);
            }
            return match text::parse_point(typed, &ctx.cplane, Some(c1), ctx.model_unit) {
                Ok(c2) => {
                    self.protocol.args.push(Arg::Point(c2));
                    self.protocol.step_index = 2;
                    stay(None)
                }
                Err(e) => stay(Some(e)),
            };
        }

        // Step 2: "Height. Press Enter to use width:"
        if let Some(base) = self.box_base.filter(|b| b.upright) {
            // An upright base grows to the side of the pick, the cursor or the sign.
            let z = base.frame.z;
            let depth = match input {
                Input::Point(p) => dot(sub(p, c1), z),
                _ if is_blank => {
                    dot(sub(base.opposite, c1), base.frame.y).abs() * cursor_sign(cursor, c1, z)
                }
                _ => match text::parse_number(typed, ctx.model_unit) {
                    Ok(v) => v * cursor_sign(cursor, c1, z),
                    Err(_) => {
                        match text::parse_point(typed, &ctx.cplane, Some(base.pick), ctx.model_unit)
                        {
                            Ok(p) => dot(sub(p, c1), z),
                            Err(e) => return stay(Some(e)),
                        }
                    }
                },
            };
            if depth.abs() < 1e-12 {
                return stay(Some("Box: the height must not be zero".into()));
            }
            if depth < 0.0 {
                self.box_base = Some(base.flipped());
            }
            self.protocol.args.push(Arg::Number(depth.abs()));
            self.protocol.step_index = 3;
            return Step {
                message: None,
                next: Next::Execute,
                clear_selection: false,
            };
        }
        let plane = self.box_base.map_or(ctx.cplane, |b| b.frame);
        if is_blank {
            let c2 = self.box_corner2(c1, &plane);
            let width = dot(sub(c2, c1), plane.y).abs();
            if !width.is_finite() {
                return finish(Some("Box: the box is not finite".into()));
            }
            if width > 0.0 {
                self.protocol.args.push(Arg::Number(width));
                self.protocol.step_index = 3;
                return Step {
                    message: None,
                    next: Next::Execute,
                    clear_selection: false,
                };
            }
            return finish(Some("Box cancelled".into()));
        }
        let last = self.protocol.args.iter().rev().find_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        });
        let base = self.box_base.map(|b| b.pick).or(last).unwrap_or(c1);
        // MeshBox measures a height point from the base plane, signed (reference help: the
        // box may go below the base); Box keeps its distance from the last pick.
        let mesh = self.command == Some(CommandId::MeshBox);
        let from = |p: [f64; 3]| {
            if mesh {
                dot(sub(p, c1), plane.z)
            } else {
                text::dist(base, p)
            }
        };
        let height = match input {
            Input::Point(p) => from(p),
            _ => match text::parse_number(typed, ctx.model_unit) {
                Ok(v) => v,
                Err(_) => match text::parse_point(typed, &ctx.cplane, Some(base), ctx.model_unit) {
                    Ok(p) => from(p),
                    Err(e) => return stay(Some(e)),
                },
            },
        };
        self.protocol.args.push(Arg::Number(height));
        self.protocol.step_index = 3;
        Step {
            message: None,
            next: Next::Execute,
            clear_selection: false,
        }
    }

    /// Box and MeshBox share the base modes, the corners and the height step.
    fn box_family(&self) -> bool {
        matches!(self.command, Some(CommandId::Box | CommandId::MeshBox))
    }

    /// Reference help (MeshBox): at the first prompt a number other than 0 sets all three
    /// counts; 0 is a point at the CPlane origin.
    fn mesh_box_first_number(&mut self, input: Input, ctx: &Context) -> Option<Step> {
        let (Input::Text(t) | Input::TextWithCursor(t, _)) = input else {
            return None;
        };
        if self.protocol.step_index != 0
            || self.rectangle.is_some()
            || self.protocol.has_pending_option()
        {
            return None;
        }
        let n = text::parse_number(crate::protocol::strip(t), ctx.model_unit).ok()?;
        let mut step = Step {
            message: None,
            next: Next::Continue,
            clear_selection: false,
        };
        if n == 0.0 {
            self.protocol.args.push(Arg::Point(ctx.cplane.origin));
            self.protocol.step_index = 1;
            return Some(step);
        }
        match crate::mesh_box::count_value(n, "the count") {
            Ok(_) => {
                for name in crate::mesh_box::COUNT_OPTIONS {
                    self.protocol.set_option_value(name, Value::Number(n));
                }
            }
            Err(e) => step.message = Some(e),
        }
        Some(step)
    }

    /// A MeshBox count option (or its pending value) typed at a corner or height step.
    fn mesh_box_option_input(&self, input: Input, ctx: &Context) -> bool {
        if self.command != Some(CommandId::MeshBox) {
            return false;
        }
        if self.protocol.has_pending_option() {
            return true;
        }
        match input {
            Input::Text(t) | Input::TextWithCursor(t, _) => self
                .protocol
                .peek_option(t, ctx)
                .is_some_and(|n| crate::mesh_box::COUNT_OPTIONS.contains(&n)),
            _ => false,
        }
    }

    /// MeshBox: Box's corners and height, the counts from the options. Reference help: a
    /// negative height builds the box below the base.
    fn mesh_box_request(&self) -> Result<crate::mesh_box::MeshBoxRequest, String> {
        let (Some(Arg::Point(c1)), Some(Arg::Number(height))) =
            (self.protocol.args.first(), self.protocol.args.get(2))
        else {
            return Err("MeshBox: the corners and height were not given".into());
        };
        let plane = self.box_base.map_or(self.cplane, |b| b.frame);
        let c2 = self.box_corner2(*c1, &plane);
        let mut counts = [0u32; 3];
        for (slot, name) in counts.iter_mut().zip(crate::mesh_box::COUNT_OPTIONS) {
            let v = match self.protocol.option_value(name) {
                Some(Value::Number(v)) => *v,
                _ => return Err(format!("MeshBox: {name} was not given")),
            };
            *slot = crate::mesh_box::count_value(v, name)?;
        }
        crate::mesh_box::from_corners(*c1, c2, *height, &plane, counts)
    }

    /// MEASURED `BoxCmd.execute`: positive height, then zero-area refusal; OURS: non-finite
    /// corners, height or plane are refused, never published.
    fn box_payload(&self) -> Result<Payload, String> {
        let (Some(Arg::Point(c1)), Some(Arg::Number(height))) =
            (self.protocol.args.first(), self.protocol.args.get(2))
        else {
            unreachable!("Box collects first corner, base and height")
        };
        let height = *height;
        let plane = self.box_base.map_or(self.cplane, |b| b.frame);
        let finite3 = |v: &[f64; 3]| v.iter().all(|c| c.is_finite());
        let plane_ok =
            finite3(&plane.origin) && finite3(&plane.x) && finite3(&plane.y) && finite3(&plane.z);
        let c2 = self.box_corner2(*c1, &plane);
        if !height.is_finite() || !finite3(c1) || !finite3(&c2) || !plane_ok {
            return Err("Box: the box is not finite".into());
        }
        if height <= 0.0 {
            return Err("Height must be positive".into());
        }
        let [u1, v1, _] = plane.from_world(*c1);
        let [u2, v2, _] = plane.from_world(c2);
        if !(u1 - u2).is_finite() || !(v1 - v2).is_finite() {
            return Err("Box: the box is not finite".into());
        }
        if (u1 - u2).abs() < 1e-9 || (v1 - v2).abs() < 1e-9 {
            return Err(
                "Box: the two corners must differ in both directions -- that rectangle would have no area"
                    .into(),
            );
        }
        Ok(Payload::CreateBox(*c1, c2, height, plane))
    }

    /// The distance to remember once an `ExtrudeCrv` effect was acknowledged (#229).
    /// Read-only `Pipe` session state for the host's prompt, preview and Esc (#231).
    pub fn pipe_state(&self) -> Result<pipe::PipeSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::Pipe) {
            return Err(Error::Unsupported);
        }
        Ok(self.pipe.snapshot(&self.protocol))
    }

    /// Read-only `Revolve` session state for the host's angle query, options and preview.
    pub fn revolve_state(&self) -> Result<revolve::RevolveSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::Revolve) {
            return Err(Error::Unsupported);
        }
        Ok(self.revolve.snapshot(&self.protocol))
    }

    /// Read-only `Array` session state for the host's prompt mirror and preview (#006).
    pub fn array_state(&self) -> Result<array::ArraySnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::Array) {
            return Err(Error::Unsupported);
        }
        Ok(self.array.snapshot(&self.protocol))
    }

    /// Read-only `Divide` session state for the host's prompt mirror and curve feed.
    pub fn divide_state(&self) -> Result<divide::DivideSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command == Some(CommandId::Extend) {
            // Extend shares the record: role, the step, and the one name to feed.
            return Ok(divide::DivideSnapshot {
                step_index: self.protocol.step_index,
                step_count: self.protocol.active_steps().len(),
                role: self.extend.role(),
                flags: 0,
                curve_count: 0,
                value: 0.0,
                names: self.extend.names(),
            });
        }
        if self.command == Some(CommandId::Split) {
            return Ok(self.split.snapshot(&self.protocol));
        }
        if self.command == Some(CommandId::Trim) {
            return Ok(self.trim.snapshot(&self.protocol));
        }
        if self.command == Some(CommandId::Offset) {
            // Offset shares the record: role = pending option + 1, flags, Distance, the curve.
            let (role, flags, value, names) = self.offset.snapshot(&self.protocol);
            return Ok(divide::DivideSnapshot {
                step_index: self.protocol.step_index,
                step_count: self.protocol.active_steps().len(),
                role,
                flags,
                curve_count: 0,
                value,
                names,
            });
        }
        if matches!(self.command, Some(CommandId::Fillet | CommandId::Chamfer)) {
            return Ok(self.corner.snapshot(&self.protocol));
        }
        if self.command == Some(CommandId::ArcBlend) {
            // ArcBlend shares the record: role, the step, and the next curve to feed.
            let st = self.arc_blend.snapshot(&self.protocol);
            return Ok(divide::DivideSnapshot {
                step_index: st.step_index,
                step_count: st.step_count,
                role: st.role,
                flags: st.flags,
                curve_count: st.curve_count,
                value: 0.0,
                names: st.names,
            });
        }
        if self.command != Some(CommandId::Divide) {
            return Err(Error::Unsupported);
        }
        Ok(self.divide.snapshot(&self.protocol))
    }

    /// Read-only `ConvertToSingleSpans` session state for the host's curve feed.
    pub fn convert_to_single_spans_state(
        &self,
    ) -> Result<convert_to_single_spans::ConvertToSingleSpansSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::ConvertToSingleSpans) {
            return Err(Error::Unsupported);
        }
        Ok(self.convert_to_single_spans.snapshot(&self.protocol))
    }

    /// The curve `MakeNonPeriodic` needs next as exact data (`nc_session_feed_curve`).
    pub fn make_nonperiodic_wants(&self) -> Option<String> {
        (self.command == Some(CommandId::MakeNonPeriodic) && self.state != State::Finished)
            .then(|| self.make_nonperiodic.wanted(&self.protocol))
            .flatten()
    }

    /// The curve `MakeUniform` needs next as exact data (`nc_session_feed_curve`).
    pub fn make_uniform_wants(&self) -> Option<String> {
        (self.command == Some(CommandId::MakeUniform) && self.state != State::Finished)
            .then(|| self.make_uniform.wanted(&self.protocol))
            .flatten()
    }

    /// Read-only `MakePeriodic` session state for the host's curve feed.
    pub fn make_periodic_state(&self) -> Result<make_periodic::MakePeriodicSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::MakePeriodic) {
            return Err(Error::Unsupported);
        }
        Ok(self.make_periodic.snapshot(&self.protocol))
    }

    /// Read-only `ArrayLinear` session state for the host's prompt mirror and preview.
    pub fn array_linear_state(&self) -> Result<array_linear::ArrayLinearSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::ArrayLinear) {
            return Err(Error::Unsupported);
        }
        Ok(self.array_linear.snapshot(&self.protocol))
    }

    /// The copies the `ArrayLinear` live preview draws for the WORLD `cursor`.
    pub fn array_linear_preview(&self, cursor: [f64; 3]) -> Result<Vec<[f64; 3]>, Error> {
        self.array_linear_state()?;
        if !cursor.iter().all(|v| v.is_finite()) {
            return Err(Error::Malformed);
        }
        Ok(self.array_linear.preview_offsets(&self.protocol, cursor))
    }

    /// The selection's names with the copies' offsets the `ArrayLinear` live preview
    /// draws for `cursor` (`None` when there is nothing to draw: not at the second
    /// reference point, Preview=No, or a degenerate vector).
    pub fn array_linear_preview_copies(
        &self,
        cursor: [f64; 3],
    ) -> Option<(Vec<String>, Vec<[f64; 3]>)> {
        if self.state != State::Active {
            return None;
        }
        let offsets = self.array_linear_preview(cursor).ok()?;
        if offsets.is_empty() {
            return None;
        }
        Some((
            array_linear::ArrayLinearState::names(&self.protocol),
            offsets,
        ))
    }

    /// `(count, preview)` to remember: only once an `ArrayLinear` array was created.
    pub fn remembered_array_linear(&self) -> Option<(u32, bool)> {
        if self.command == Some(CommandId::ArrayLinear) {
            self.array_linear.remembered(&self.protocol)
        } else {
            None
        }
    }

    /// An `ArrayLinear` session seeded with the registry's sticky `(count, preview)`.
    pub fn new_array_linear(revision: u64, ctx: &Context, sticky: (u32, bool)) -> (Self, Reply) {
        let (session, reply) = Self::new(CommandId::ArrayLinear, revision, ctx);
        if reply.transition != Transition::Prompt {
            return (session, reply);
        }
        let mut next = session;
        next.array_linear = array_linear::ArrayLinearState::new(sticky.0);
        next.array_linear.seed(&mut next.protocol, sticky.1);
        let message = (!reply.message.is_empty()).then(|| reply.message.clone());
        let reply = next.reply(0, Transition::Prompt, message, reply.clear_selection);
        (next, reply)
    }

    /// Read-only `CrvDeviation` session state for prompt mirror, curve feed, and markers.
    pub fn crv_deviation_state(&self) -> Result<crv_deviation::CrvDeviationSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::CrvDeviation) {
            return Err(Error::Unsupported);
        }
        Ok(self.crv_deviation.snapshot(&self.protocol))
    }

    /// Read-only `ArrayPolar` session state for the host's prompt mirror and preview (#705).
    pub fn array_polar_state(&self) -> Result<array_polar::ArrayPolarSnapshot, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command != Some(CommandId::ArrayPolar) {
            return Err(Error::Unsupported);
        }
        Ok(self.array_polar.snapshot(&self.protocol))
    }

    /// The counts an `Array` session entered (the next session's Enter defaults).
    pub fn remembered_array_counts(&self) -> Option<[u32; 3]> {
        if self.command == Some(CommandId::Array) {
            self.array.remembered()
        } else {
            None
        }
    }

    /// The options this command remembers across sessions (OURS: per-command list; MEASURED
    /// for Extend: Type and Join persist only when the command completes, Esc discards).
    pub fn sticky_option_names(&self) -> &'static [&'static str] {
        match self.command {
            Some(CommandId::Extend) => &["Type", "Join"],
            // MEASURED (R5 Fillet item 5, R5 Chamfer): the radius and distances carry over;
            // MEASURED (live, R28 pattern): ExtendArcsBy and the other options persist across
            // runs of Fillet and of Chamfer.
            Some(CommandId::Fillet) => &[
                "Radius",
                "Join",
                "Trim",
                "ExtendArcsBy",
                "ExtendOtherCurvesBy",
            ],
            Some(CommandId::Chamfer) => &[
                "Distances",
                "Join",
                "Trim",
                "ExtendArcsBy",
                "ExtendOtherCurvesBy",
            ],
            // MEASURED `OffsetSrfCmd._sticky_distance`.
            Some(CommandId::OffsetSrf) => &["Distance"],
            // #502: "Remember the chosen value for the session". MEASURED (live): the next
            // Offset prompt starts with the Distance a completed one used.
            Some(CommandId::Offset) => &["Distance", "OutputLayer"],
            // MEASURED `_DupEdgesBase._sticky_output_layer` (per command).
            Some(CommandId::DupEdge | CommandId::DupBorder) => &["OutputLayer"],
            // MEASURED (live): Solid carries to the next ExtrudeCrv once one commits (the
            // distance is remembered separately, `remembered_extrude_distance`).
            Some(CommandId::ExtrudeCrv) => &["Solid"],
            // MEASURED `CurveCmd._recorded`: the degree persists after a commit.
            Some(CommandId::Curve) => &["Degree"],
            // MEASURED (live): NumSides persists after a committed polygon, not after Esc.
            // Mode memory is unconfirmed, so it is not remembered.
            Some(CommandId::Polygon) => &["NumSides"],
            // Reference help: XCount/YCount/ZCount are options; OURS: they carry to the next
            // run once a box is made, as the other mesh counts do.
            Some(CommandId::MeshBox) => &crate::mesh_box::COUNT_OPTIONS,
            // Reference help: Style and its counts; OURS: they carry to the next run.
            Some(CommandId::MeshSphere) => &crate::mesh_sphere::STYLE_OPTIONS,
            // MEASURED (live): Rotate keeps Copy=Yes after a committed rotation; Scale
            // does not (per command).
            Some(CommandId::Rotate) => &["Copy"],
            _ => &[],
        }
    }

    /// The current values of the sticky options (what a completed session hands on).
    pub fn sticky_values(&self) -> Vec<(&'static str, Value)> {
        self.sticky_option_names()
            .iter()
            .filter_map(|name| Some((*name, self.protocol.option_value(name)?.clone())))
            .collect()
    }

    /// Start from the remembered sticky values (`reply` is the session's first reply). Names
    /// this command does not remember are ignored.
    pub fn seed_sticky(self, reply: Reply, values: &[(&'static str, Value)]) -> (Self, Reply) {
        let names = self.sticky_option_names();
        let wanted: Vec<_> = values.iter().filter(|(n, _)| names.contains(n)).collect();
        if reply.transition != Transition::Prompt || wanted.is_empty() {
            return (self, reply);
        }
        let mut next = self;
        for (name, value) in wanted {
            next.protocol.set_option_value(name, value.clone());
        }
        if next.command == Some(CommandId::Polygon) {
            next.polygon.sync_num_sides(&mut next.protocol);
        }
        let message = (!reply.message.is_empty()).then(|| reply.message.clone());
        let reply = next.reply(0, Transition::Prompt, message, reply.clear_selection);
        (next, reply)
    }

    /// An `Array` session whose count prompts default to `counts` (the last ones used).
    pub fn new_array(revision: u64, ctx: &Context, counts: [u32; 3]) -> (Self, Reply) {
        let (session, reply) = Self::new(CommandId::Array, revision, ctx);
        if reply.transition != Transition::Prompt {
            return (session, reply);
        }
        let mut next = session;
        next.array = array::ArrayState::new(counts);
        next.array.sync(&mut next.protocol);
        let message = (!reply.message.is_empty()).then(|| reply.message.clone());
        let reply = next.reply(0, Transition::Prompt, message, reply.clear_selection);
        (next, reply)
    }

    pub fn remembered_extrude_distance(&self) -> Option<f64> {
        self.extrude.remembered()
    }

    /// The `MarkCurvature` option to remember once a `Curvature` session completes (#978).
    pub fn remembered_mark_curvature(&self) -> Option<bool> {
        (self.command == Some(CommandId::Curvature)
            && self.state == State::Finished
            && self.curvature.completed)
            .then_some(self.curvature.mark_curvature)
    }

    /// Attach an exact curve or surface target to a `Curvature` session (#978).
    pub fn set_curvature_target(&self, target: curvature::CurvatureTarget) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if let State::Awaiting(_) = self.state {
            return Err(Error::Busy);
        }
        if self.command != Some(CommandId::Curvature) {
            return Err(Error::Unsupported);
        }
        let mut next = self.clone();
        next.curvature.target = Some(target);
        Ok(next)
    }

    /// Circle and Arc hand `Tangent` to the host (`Unsupported`): the command's name, and
    /// before its first point the radius that Arc was given (`Some(None)`: none).
    pub fn tangent_of(&self) -> Option<(&'static str, Option<Option<f64>>)> {
        let name = match self.command? {
            CommandId::Circle => "Circle",
            CommandId::Arc => "Arc",
            _ => return None,
        };
        let radius = match self.protocol.option_value("Radius") {
            Some(Value::Number(r)) if *r > 0.0 => Some(*r),
            _ => None,
        };
        Some((name, self.protocol.args.is_empty().then_some(radius)))
    }

    /// Read-only `Curvature` session state (#978).
    pub fn curvature_state(&self) -> Result<&curvature::CurvatureState, Error> {
        if self.command != Some(CommandId::Curvature) {
            return Err(Error::Unsupported);
        }
        Ok(&self.curvature)
    }

    fn feed_curvature(
        mut self,
        request: u64,
        input: Input,
        ctx: &Context,
    ) -> Result<(Self, Reply), Error> {
        if input == Input::Cancel {
            return Ok(self.after(request, Step::finish(Some("Curvature cancelled".into()))));
        }
        if let Input::CurvePoint(..) = input {
            return Err(Error::Malformed);
        }

        // Handle live cursor movement at the pick step before option/text parsing.
        if self.protocol.step_index == 1 {
            if let Input::TextWithCursor(t, cursor) = input {
                let _ = self.curvature.update_cursor(cursor);
                if crate::protocol::strip(t).is_empty() && !self.protocol.has_pending_option() {
                    return Ok(self.after(request, Step::stay(None)));
                }
            }
        }

        let plain_input = match input {
            Input::TextWithCursor(t, _) => Input::Text(t),
            other => other,
        };

        let blank = matches!(plain_input, Input::Enter)
            || matches!(plain_input, Input::Text(t) if crate::protocol::strip(t).is_empty());

        if blank && !self.protocol.has_pending_option() {
            if self.protocol.step_index == 0 {
                if ctx.selection.is_empty() {
                    return Ok(
                        self.after(request, Step::finish(Some("Curvature cancelled".into())))
                    );
                }
            } else if self.protocol.step_index == 1 {
                if self.curvature.reported_count > 0 {
                    self.curvature.completed = true;
                    self.state = State::Finished;
                    let reply = self.reply(request, Transition::Done, None, false);
                    return Ok((self, reply));
                }
                return Ok(self.after(request, Step::finish(Some("Curvature cancelled".into()))));
            }
        }

        let (step, event) = match plain_input {
            Input::Enter => self.protocol.feed_text_with_option_event("", ctx),
            Input::Text(t) => self.protocol.feed_text_with_option_event(t, ctx),
            Input::Point(p) => (self.protocol.feed_point(p).ok_or(Error::Unsupported)?, None),
            Input::Cancel | Input::TextWithCursor(..) | Input::CurvePoint(..) => {
                unreachable!("handled above")
            }
        };

        if let Some(OptionEvent::Set(name, Value::Bool(b))) = event {
            if name == "MarkCurvature" {
                self.curvature.mark_curvature = b;
            }
        }

        if self.protocol.step_index == 1 && self.curvature.selected_name.is_none() {
            if let Some(Arg::Text(name)) = self.protocol.args.first() {
                self.curvature.selected_name = Some(name.clone());
            }
        }

        if step.next == Next::Execute {
            let pick = match self.protocol.args.last() {
                Some(Arg::Point(p)) => *p,
                _ => return Err(Error::Malformed),
            };
            self.protocol.retract();

            let (point, circles, report) = if let Some(target) = &self.curvature.target {
                match target.evaluate_nearest(pick) {
                    Ok(sample) => {
                        let report = sample.report();
                        let plan = curvature::MarkCurvaturePlan::from_sample(&sample);
                        self.curvature.reported_count += 1;
                        self.curvature.last_pick = Some(sample);
                        self.curvature.last_report = Some(report.clone());
                        self.curvature.mark_plan = Some(plan.clone());
                        (plan.point, plan.circles, report)
                    }
                    Err(err) => {
                        return Ok(self.after(
                            request,
                            Step::stay(Some(format!("Curvature: evaluation failed ({err:?})"))),
                        ));
                    }
                }
            } else {
                let report = format!(
                    "Point = ({}, {}, {})",
                    text::format_g(pick[0]),
                    text::format_g(pick[1]),
                    text::format_g(pick[2])
                );
                self.curvature.reported_count += 1;
                self.curvature.last_report = Some(report.clone());
                self.curvature.mark_plan = Some(curvature::MarkCurvaturePlan {
                    point: pick,
                    circles: Vec::new(),
                });
                (pick, Vec::new(), report)
            };

            if self.curvature.mark_curvature {
                let effect = Effect {
                    id: self.last_effect + 1,
                    request,
                    base_revision: self.revision,
                    payload: Payload::MarkCurvature {
                        point,
                        circles,
                        report,
                    },
                };
                self.last_effect = effect.id;
                self.claimed = false;
                self.state = State::Awaiting(effect);
                let reply = self.reply(request, Transition::Effect, None, step.clear_selection);
                return Ok((self, reply));
            }
            return Ok(self.after(request, Step::stay(Some(report))));
        }

        Ok(self.after(request, step))
    }

    /// Live `ExtrudeCrv` state for the host's preview and pick constraint (#229).
    pub fn extrude_state(&self) -> Result<extrude::ExtrudeSnapshot, Error> {
        if !matches!(
            self.command,
            Some(CommandId::ExtrudeCrv | CommandId::Extrude | CommandId::ExtrudeSrf)
        ) {
            return Err(Error::Unsupported);
        }
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        Ok(self.extrude.snapshot(&self.protocol))
    }

    /// MEASURED `LoftCmd`: builds the typed `CreateLoft` effect carrying the collected
    /// curve names in pick order and the validated Style, Closed, and Point options.
    fn loft(&self) -> Payload {
        self.loft_options(self.object_set())
    }

    fn loft_options(&self, names: Vec<String>) -> Payload {
        let style = match self.protocol.option_value("Style") {
            Some(Value::Text(name)) => LoftStyle::from_name(name),
            _ => LoftStyle::Normal,
        };
        Payload::CreateLoft {
            names,
            style,
            closed: self.loft_closed(),
            start_point: self.loft_start,
            end_point: self.loft_end,
        }
    }

    /// Sweep1 / Sweep2 while ChainEdges collects a rail: tangent edges only, and whether the
    /// chain leaves the picked edge at its start and at its end.
    pub fn sweep_chain(&self) -> Option<(bool, [bool; 2])> {
        self.surface.chain_for?;
        let word = |name: &str| match self.protocol.option_value(name) {
            Some(Value::Text(t)) => t.as_str(),
            _ => "",
        };
        let leave = match word("Direction") {
            "Forward" => [false, true],
            "Backward" => [true, false],
            _ => [true, true],
        };
        Some((word("ChainContinuity") == "Tangency", leave))
    }

    fn loft_point_active(&self) -> bool {
        self.loft_start.is_some() || self.loft_end.is_some() || self.loft_picking.is_some()
    }

    fn loft_closed(&self) -> bool {
        matches!(
            self.protocol.option_value("Closed"),
            Some(Value::Bool(true))
        )
    }

    /// MEASURED `LoftCmd` (`on_option_set`, `on_mode`, `_feed`): enforces Closed/Point
    /// mutual exclusion, start/end taper point prompts, and all-point refusal.
    fn loft_feed(&mut self, input: Input, ctx: &Context) -> Result<Step, Error> {
        if input == Input::Cancel {
            return Ok(Step {
                message: Some("Loft cancelled".into()),
                next: Next::Finish,
                clear_selection: false,
            });
        }
        if let Some(role) = self.loft_picking {
            if !self.protocol.has_pending_option() {
                return match input {
                    Input::Text(t) | Input::TextWithCursor(t, _) => {
                        let raw = crate::protocol::strip(t);
                        if !raw.is_empty() && self.protocol.matches_option(t, ctx) {
                            if self.protocol.peek_mode(t, ctx) == Some("Point") {
                                return Ok(Step {
                                    message: Some(
                                        "Loft: pick the taper point or press Enter to cancel"
                                            .into(),
                                    ),
                                    next: Next::Continue,
                                    clear_selection: false,
                                });
                            }
                            let step = self.protocol.feed_text(t, ctx);
                            if self.loft_closed() {
                                self.protocol.set_option_value("Closed", Value::Bool(false));
                                return Ok(Step {
                                    message: Some(
                                        "Loft: Closed and Point cannot be used together".into(),
                                    ),
                                    next: Next::Continue,
                                    clear_selection: false,
                                });
                            }
                            return Ok(step);
                        }
                        if raw.is_empty() {
                            return Ok(Step {
                                message: Some("Loft cancelled".into()),
                                next: Next::Finish,
                                clear_selection: false,
                            });
                        }
                        match text::parse_point(raw, &ctx.cplane, self.loft_start, ctx.model_unit) {
                            Ok(pt) => Ok(self.loft_apply_point(role, pt)),
                            Err(e) => Ok(Step {
                                message: Some(e),
                                next: Next::Continue,
                                clear_selection: false,
                            }),
                        }
                    }
                    Input::Enter | Input::Cancel => Ok(Step {
                        message: Some("Loft cancelled".into()),
                        next: Next::Finish,
                        clear_selection: false,
                    }),
                    Input::Point(pt) => Ok(self.loft_apply_point(role, pt)),
                    // Refused before dispatch: only Rectangle AroundCurve takes a curve point.
                    Input::CurvePoint(..) => Err(Error::Malformed),
                };
            }
        }
        if !self.protocol.has_pending_option() {
            if let Input::Text(t) = input {
                if self.protocol.peek_mode(t, ctx) == Some("Point") {
                    if self.loft_closed() {
                        return Ok(Step {
                            message: Some("Loft: Closed and Point cannot be used together".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    let mut clear = false;
                    if self.protocol.pending_multi().is_empty() && !ctx.selection.is_empty() {
                        self.protocol.extend_pending_multi(ctx.selection);
                        clear = true;
                    }
                    if self.protocol.pending_multi().is_empty() {
                        if self.loft_start.is_some() {
                            return Ok(Step {
                                message: Some(
                                    "Loft: select at least one curve before picking the end point"
                                        .into(),
                                ),
                                next: Next::Continue,
                                clear_selection: false,
                            });
                        }
                        self.loft_picking = Some(LoftPointRole::Start);
                        return Ok(Step {
                            message: None,
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    if self.loft_end.is_some() {
                        return Ok(Step {
                            message: Some("Loft: an end point has already been picked".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        });
                    }
                    self.loft_picking = Some(LoftPointRole::End);
                    return Ok(Step {
                        message: None,
                        next: Next::Continue,
                        clear_selection: clear,
                    });
                }
            }
            let blank = matches!(input, Input::Enter)
                || matches!(input, Input::Text(t) if crate::protocol::strip(t).is_empty());
            if self.loft_start.is_some()
                && blank
                && self.protocol.pending_multi().is_empty()
                && ctx.selection.is_empty()
            {
                return Ok(Step {
                    message: Some(
                        "Loft: select at least one curve (all-point loft is invalid)".into(),
                    ),
                    next: Next::Finish,
                    clear_selection: false,
                });
            }
        }
        let step = match input {
            Input::Enter => self.protocol.feed_text("", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.protocol.feed_text(t, ctx),
            Input::Point(p) => self.protocol.feed_point(p).ok_or(Error::Unsupported)?,
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Cancel => Step {
                message: Some("Loft cancelled".into()),
                next: Next::Finish,
                clear_selection: false,
            },
        };
        if self.loft_point_active() && self.loft_closed() {
            self.protocol.set_option_value("Closed", Value::Bool(false));
            return Ok(Step {
                message: Some("Loft: Closed and Point cannot be used together".into()),
                next: Next::Continue,
                clear_selection: false,
            });
        }
        Ok(step)
    }

    fn loft_apply_point(&mut self, role: LoftPointRole, pt: [f64; 3]) -> Step {
        self.loft_picking = None;
        match role {
            LoftPointRole::Start => {
                self.loft_start = Some(pt);
                Step {
                    message: Some(format!(
                        "Loft start point set ({}, {}, {}) -- select curves to loft",
                        text::format_g(pt[0]),
                        text::format_g(pt[1]),
                        text::format_g(pt[2]),
                    )),
                    next: Next::Continue,
                    clear_selection: false,
                }
            }
            LoftPointRole::End => {
                self.loft_end = Some(pt);
                self.protocol.finish_pending_multi();
                Step {
                    message: None,
                    next: Next::Execute,
                    clear_selection: false,
                }
            }
        }
    }

    /// The single OBJECTS_MULTI set a selection command collected.
    fn object_set(&self) -> Vec<String> {
        match self.protocol.args.first() {
            Some(Arg::Names(names)) => names.clone(),
            _ => unreachable!("a selection command's only step is an object set"),
        }
    }

    /// MEASURED `_BooleanCmd`: deduplicate operands in order, separate target/cutter sets
    /// for Difference (stripping targets from cutters), enforce minimum operand counts,
    /// and carry validated `DeleteInput`/`DeleteCutters` options into the typed payload.
    fn boolean(&self, command: CommandId) -> Result<Payload, String> {
        let delete_input = matches!(
            self.protocol.option_value("DeleteInput"),
            Some(Value::Bool(true))
        );
        let dedupe = |iter: &[String]| {
            let mut out = Vec::new();
            for name in iter {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
            out
        };
        let set_at = |i: usize| match self.protocol.args.get(i) {
            Some(Arg::Names(names)) => names.as_slice(),
            _ => &[],
        };
        match command {
            CommandId::BooleanUnion => {
                let operands = dedupe(set_at(0));
                if operands.len() < 2 {
                    return Err(format!(
                        "{} needs at least two objects ({} given)",
                        self.name(),
                        operands.len()
                    ));
                }
                Ok(Payload::BooleanUnion {
                    operands,
                    delete_input,
                })
            }
            CommandId::BooleanIntersection => {
                let mut operands = dedupe(set_at(0));
                for name in set_at(1) {
                    if !operands.contains(name) {
                        operands.push(name.clone());
                    }
                }
                if operands.len() < 2 {
                    return Err(format!(
                        "{} needs at least two objects ({} given)",
                        self.name(),
                        operands.len()
                    ));
                }
                Ok(Payload::BooleanIntersection {
                    operands,
                    delete_input,
                })
            }
            CommandId::BooleanDifference => {
                let targets = dedupe(set_at(0));
                let mut cutters = Vec::new();
                for name in set_at(1) {
                    if !targets.contains(name) && !cutters.contains(name) {
                        cutters.push(name.clone());
                    }
                }
                if targets.is_empty() || cutters.is_empty() {
                    return Err(format!(
                        "{} needs target and cutter sets -- nothing changed",
                        self.name()
                    ));
                }
                let delete_cutters = delete_input
                    && matches!(
                        self.protocol.option_value("DeleteCutters"),
                        Some(Value::Bool(true))
                    );
                let target_count = targets.len();
                let mut names = targets;
                names.extend(cutters);
                Ok(Payload::BooleanDifference {
                    names,
                    target_count,
                    delete_input,
                    delete_cutters,
                })
            }
            _ => Err(format!("{}: not a boolean command", self.name())),
        }
    }

    fn is_chamfer(&self) -> bool {
        self.command == Some(CommandId::ChamferEdge)
    }

    fn bevel_size(&self) -> f64 {
        match self.protocol.option_value_at(BEVEL_OPT_SIZE) {
            Some(Value::Number(v)) if v.is_finite() && *v > 0.0 => *v,
            _ => 1.0,
        }
    }

    fn bevel_toggle(&self, index: usize) -> bool {
        matches!(
            self.protocol.option_value_at(index),
            Some(Value::Bool(true))
        )
    }

    fn bevel_choice(&self, index: usize, choices: &[&str]) -> u32 {
        match self.protocol.option_value_at(index) {
            Some(Value::Text(t)) => choices.iter().position(|c| c == t).unwrap_or(0) as u32,
            _ => 0,
        }
    }

    fn bevel_number(&self, index: usize) -> Option<f64> {
        match self.protocol.option_value_at(index) {
            Some(Value::Number(v)) => Some(*v),
            _ => None,
        }
    }

    fn bevel_pending_prompt(&self) -> Option<String> {
        self.bevel.as_ref()?;
        // OURS wording: SetAll's value prompt defaults to the next-edge size.
        if self.protocol.pending_option_index() == Some(BEVEL_OPT_SET_ALL) {
            let word = if self.is_chamfer() {
                "distance"
            } else {
                "radius"
            };
            return Some(format!(
                "New {word} for all handles <{}>:",
                text::format_g(self.bevel_size())
            ));
        }
        if self.protocol.pending_option_index() == Some(BEVEL_OPT_SIZE) {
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

    /// Typed snapshot of a live FilletEdge / ChamferEdge session (#232): the host's only
    /// source of phase, option and edge-law state.
    pub fn bevel_state(&self) -> Result<BevelStateSnapshot, Error> {
        let bevel = self.bevel.as_ref().ok_or(Error::Unsupported)?;
        let angle = self.bevel_number(BEVEL_OPT_ANGLE);
        let gap = self.bevel_number(BEVEL_OPT_GAP);
        let mut flags = 0;
        for (on, flag) in [
            (self.bevel_toggle(BEVEL_OPT_SHOW), BEVEL_STATE_SHOW),
            (self.bevel_toggle(BEVEL_OPT_PREVIEW), BEVEL_STATE_PREVIEW),
            (self.bevel_toggle(BEVEL_OPT_TRIM), BEVEL_STATE_TRIM_AND_JOIN),
            (
                self.bevel_toggle(BEVEL_OPT_AUTO_CHAIN),
                BEVEL_STATE_AUTO_CHAIN,
            ),
            (bevel.editing, BEVEL_STATE_EDITING),
            (bevel.chain_open, BEVEL_STATE_CHAIN_OPEN),
            (angle.is_some(), BEVEL_STATE_HAS_ANGLE),
            (gap.is_some(), BEVEL_STATE_HAS_GAP),
        ] {
            if on {
                flags |= flag;
            }
        }
        Ok(BevelStateSnapshot {
            phase: bevel.phase as u32,
            pick: bevel.pick as u32,
            pending_option: self
                .protocol
                .pending_option_index()
                .map_or(0, |i| i as u32 + 1),
            flags,
            continuity: self.bevel_choice(BEVEL_OPT_CONTINUITY, &BEVEL_CONTINUITIES),
            direction: self.bevel_choice(BEVEL_OPT_DIRECTION, &BEVEL_DIRECTIONS),
            next_size: self.bevel_size(),
            angle_tolerance: angle.unwrap_or(0.0),
            gap_tolerance: gap.unwrap_or(0.0),
            edges: bevel
                .edges
                .iter()
                .map(|&(id, a, b)| [id as f64, a, b])
                .collect(),
        })
    }

    fn bevel_effect(&self) -> Option<BevelEffect> {
        let bevel = self.bevel.as_ref()?;
        let owner = bevel.owner_name.clone()?;
        let trim_and_join = self.bevel_toggle(BEVEL_OPT_TRIM);
        // No edges, or TrimAndJoin=No while editing in place: there is no policy to publish.
        let plan = bevel_options::plan_trim_and_join(
            u32::from(trim_and_join),
            u32::from(bevel.editing),
            u32::from(self.is_chamfer()),
            bevel.edges.len(),
        )
        .ok()?;
        Some(BevelEffect {
            owner_name: owner,
            default_size: self.bevel_size(),
            trim_and_join,
            replace_input: plan.action == bevel_options::TRIM_ACTION_REPLACE_SOLID,
            remember_selection: plan.keep_previous_selection == 1,
            edges: bevel.edges.clone(),
        })
    }

    /// The descriptor step (prompt and visible options) the bevel state shows.
    fn sync_bevel_step(&mut self) {
        let Some(bevel) = self.bevel.as_ref() else {
            return;
        };
        self.protocol.step_index = match (bevel.phase, bevel.pick) {
            (BevelPhase::EditHandles, _) => 1,
            (_, BevelPick::Face) => 3,
            (_, BevelPick::Edit) => 4,
            _ if bevel.chain_open => 2,
            _ => 0,
        };
    }

    /// Operand, option, phase and edge-law policy for FilletEdge / ChamferEdge (#232).
    /// Every input is decided here; the host only answers geometry queries (which edges a
    /// face, chain, earlier selection or recipe has) and feeds the answers back.
    fn feed_bevel(&mut self, input: Input, ctx: &Context) -> Result<Step, Error> {
        let step = self.bevel_step(input, ctx)?;
        self.sync_bevel_step();
        Ok(step)
    }

    fn bevel_step(&mut self, input: Input, ctx: &Context) -> Result<Step, Error> {
        let cmd_name = self.name().to_owned();
        let raw = match input {
            Input::Cancel => {
                return Ok(Step {
                    message: Some(format!("{cmd_name} cancelled")),
                    next: Next::Finish,
                    clear_selection: false,
                })
            }
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Point(p) => return self.bevel_point(p, ctx, &cmd_name).map(stay),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => crate::protocol::strip(t),
        };
        if let Some(pending) = self.protocol.pending_option_index() {
            if raw.is_empty() {
                self.protocol.set_pending_option(None);
                return Ok(Step::stay(None));
            }
            return Ok(match self.protocol.coerce(pending, raw) {
                Err(message) => stay(message),
                Ok(value) => {
                    self.protocol.set_pending_option(None);
                    stay(self.set_bevel_option(pending, value, &cmd_name))
                }
            });
        }
        if raw.is_empty() {
            return self.bevel_enter(&cmd_name);
        }
        if self
            .bevel
            .as_ref()
            .is_some_and(|b| b.pick == BevelPick::Edit)
        {
            // The host resolves a typed object name and answers with the edit operations.
            let past = if self.is_chamfer() {
                "chamfered"
            } else {
                "filleted"
            };
            return Ok(stay(format!("{cmd_name}: select a {past} solid to edit")));
        }
        Ok(match self.protocol.match_option(raw) {
            OptionHit::None => stay(format!(
                "{cmd_name}: select an edge in the viewport; whole-object and point input are not accepted"
            )),
            OptionHit::Message(message) => stay(message),
            OptionHit::Branch(i) => stay(self.bevel_mode(i, &cmd_name)?),
            OptionHit::NeedsValue(i) => {
                self.protocol.set_pending_option(Some(i));
                Step::stay(None)
            }
            OptionHit::Set(i, value) => stay(self.set_bevel_option(i, value, &cmd_name)),
        })
    }

    /// One typed host operation, `[edge_id, op, value]` (`NC_BEVEL_OP_*`). A refusal is a
    /// message that changes nothing; a shape no host sends is `Malformed`.
    fn bevel_point(
        &mut self,
        [edge_f, op_f, value]: [f64; 3],
        ctx: &Context,
        cmd_name: &str,
    ) -> Result<String, Error> {
        let chamfer = self.is_chamfer();
        let size_word = if chamfer { "distance" } else { "radius" };
        let default_size = self.bevel_size();
        let bevel = self.bevel.as_mut().ok_or(Error::Unsupported)?;
        if op_f.fract() != 0.0 || !(-1.0..=11.0).contains(&op_f) || op_f == 0.0 {
            return Err(Error::Malformed);
        }
        let op = op_f as i32;
        if op >= BEVEL_OP_END_QUERY {
            if edge_f != 0.0 {
                return Err(Error::Malformed);
            }
            return match op {
                BEVEL_OP_END_QUERY => {
                    if !matches!(bevel.pick, BevelPick::Face | BevelPick::Previous) {
                        return Ok(format!("{cmd_name}: no edge query is open"));
                    }
                    bevel.pick = BevelPick::Edges;
                    Ok(edge_count_text(bevel.edges.len()))
                }
                BEVEL_OP_BEGIN_EDIT => {
                    let owner = ctx.selection.first().ok_or(Error::Malformed)?;
                    if bevel.pick != BevelPick::Edit {
                        return Ok(format!("{cmd_name}: choose Edit first"));
                    }
                    if value <= 0.0 {
                        return Ok(format!(
                            "{cmd_name}: the {size_word} must be finite and positive"
                        ));
                    }
                    bevel.owner_name = Some(owner.clone());
                    bevel.edges.clear();
                    bevel.editing = true;
                    self.protocol
                        .set_option_slot(BEVEL_OPT_SIZE, Some(Value::Number(value)));
                    self.protocol
                        .set_option_slot(BEVEL_OPT_TRIM, Some(Value::Bool(true)));
                    Ok(format!("{cmd_name}: editing {owner}"))
                }
                BEVEL_OP_COMMIT_EDIT => {
                    if bevel.pick != BevelPick::Edit || !bevel.editing {
                        return Ok(format!("{cmd_name}: choose Edit first"));
                    }
                    if bevel.edges.is_empty() || value != bevel.edges.len() as f64 {
                        return Err(Error::Malformed);
                    }
                    bevel.pick = BevelPick::Edges;
                    bevel.phase = BevelPhase::EditHandles;
                    Ok(format!(
                        "Editing {} ({} edge(s)); edit {size_word} handles or press Enter to accept",
                        bevel.owner_name.as_deref().unwrap_or_default(),
                        bevel.edges.len()
                    ))
                }
                // The document's tolerance, taken only while the user has not set one.
                _ => {
                    let (index, limit) = if op == BEVEL_OP_DOCUMENT_ANGLE {
                        (BEVEL_OPT_ANGLE, 180.0)
                    } else {
                        (BEVEL_OPT_GAP, f64::INFINITY)
                    };
                    if !(0.0..=limit).contains(&value) {
                        return Err(Error::Malformed);
                    }
                    if self.bevel_number(index).is_none() {
                        self.protocol
                            .set_option_slot(index, Some(Value::Number(value)));
                    }
                    Ok(String::new())
                }
            };
        }
        if edge_f < 1.0 || edge_f.fract() != 0.0 || edge_f > 9_007_199_254_740_992.0 {
            return Err(Error::Malformed);
        }
        let edge_id = edge_f as u64;
        let owner = ctx.selection.first().ok_or(Error::Malformed)?;
        if op == BEVEL_OP_ADD || op == BEVEL_OP_REMOVE {
            if bevel.phase != BevelPhase::SelectEdges {
                return Ok(format!(
                    "{cmd_name}: choose SelectEdges before changing edge selection"
                ));
            }
            if bevel.pick == BevelPick::Edit && !bevel.editing {
                return Ok(format!("{cmd_name}: choose the solid to edit first"));
            }
            if let Some(existing) = bevel.owner_name.as_ref().filter(|o| *o != owner) {
                return Ok(format!(
                    "{cmd_name}: edge {edge_id} belongs to {owner}, but the first edge belongs to {existing}"
                ));
            }
            let at = bevel.edges.iter().position(|(id, _, _)| *id == edge_id);
            match (op, at) {
                (BEVEL_OP_ADD, None) => {
                    bevel.owner_name = Some(owner.clone());
                    bevel.edges.push((edge_id, default_size, default_size));
                }
                // A re-pick never resets an edited law.
                (BEVEL_OP_ADD, Some(_)) => {}
                (_, Some(at)) => {
                    bevel.edges.remove(at);
                }
                (_, None) => return Ok("that edge is not selected".into()),
            }
            return Ok(edge_count_text(bevel.edges.len()));
        }
        let owned = bevel.owner_name.as_ref() == Some(owner);
        let Some(entry) = bevel
            .edges
            .iter_mut()
            .find(|(id, _, _)| owned && *id == edge_id)
        else {
            return Ok(format!("{cmd_name}: handle is not on a selected edge"));
        };
        // A chamfer has one distance per edge; a fillet's grips are endpoints only in
        // EDIT_HANDLES. 5/6 restore a whole fillet pair in either phase.
        if op != BEVEL_OP_SET_BOTH
            && (chamfer
                || (matches!(op, BEVEL_OP_SET_START | BEVEL_OP_SET_END)
                    && bevel.phase != BevelPhase::EditHandles))
        {
            return Ok(format!(
                "{cmd_name}: handle does not belong to the current phase"
            ));
        }
        if value <= 0.0 {
            return Ok(format!(
                "{cmd_name}: the {size_word} must be finite and positive"
            ));
        }
        if op != BEVEL_OP_SET_END && op != BEVEL_OP_RESTORE_END {
            entry.1 = value;
        }
        if op != BEVEL_OP_SET_START && op != BEVEL_OP_RESTORE_START {
            entry.2 = value;
        }
        Ok(format!("{cmd_name}: {size_word} {}", text::format_g(value)))
    }

    fn bevel_mode(&mut self, option: usize, cmd_name: &str) -> Result<String, Error> {
        let past = if self.is_chamfer() {
            "chamfered"
        } else {
            "filleted"
        };
        let opened = format!(
            "{cmd_name}: {}, {}, {} -- pick an edge to add its chain",
            self.protocol.format_option_at(BEVEL_OPT_AUTO_CHAIN),
            self.protocol.format_option_at(BEVEL_OPT_CONTINUITY),
            self.protocol.format_option_at(BEVEL_OPT_DIRECTION),
        );
        let bevel = self.bevel.as_mut().ok_or(Error::Unsupported)?;
        if option == BEVEL_OPT_SELECT_EDGES {
            bevel.phase = BevelPhase::SelectEdges;
            bevel.pick = BevelPick::Edges;
            return Ok("Select more edges. Press Enter when done.".into());
        }
        if option == BEVEL_OPT_HISTORY {
            return Ok(format!("{cmd_name}: History is not implemented yet"));
        }
        // The host takes FromTwoPoints' points itself; a session without a host that does
        // says so rather than doing something else.
        if option == BEVEL_OPT_FROM_TWO_POINTS {
            return Ok(format!(
                "{cmd_name}: FromTwoPoints needs the host to pick the two points; type \
                 NextRadius=<distance> instead"
            ));
        }
        // Variable-radius handles are not built: refused by name, nothing changes.
        if option == BEVEL_OPT_ADD_HANDLE || option == BEVEL_OPT_COPY_HANDLE {
            let word = if option == BEVEL_OPT_ADD_HANDLE {
                "AddHandle"
            } else {
                "CopyHandle"
            };
            return Ok(format!(
                "{cmd_name}: the {word} option is not implemented yet"
            ));
        }
        if bevel.phase != BevelPhase::SelectEdges {
            return Ok(format!("{cmd_name}: choose SelectEdges first"));
        }
        Ok(match option {
            BEVEL_OPT_CHAIN => {
                bevel.pick = BevelPick::Edges;
                bevel.chain_open = true;
                opened
            }
            BEVEL_OPT_FACE => {
                bevel.pick = BevelPick::Face;
                bevel.chain_open = false;
                format!("{cmd_name}: pick a face to select its edges")
            }
            BEVEL_OPT_PREVIOUS => {
                bevel.pick = BevelPick::Previous;
                String::new()
            }
            BEVEL_OPT_EDIT => {
                bevel.pick = BevelPick::Edit;
                bevel.chain_open = false;
                format!("{cmd_name}: select a {past} solid to edit")
            }
            _ => return Err(Error::Malformed),
        })
    }

    fn set_bevel_option(&mut self, index: usize, value: Value, cmd_name: &str) -> String {
        let size_word = if self.is_chamfer() {
            "distance"
        } else {
            "radius"
        };
        match (index, &value) {
            (BEVEL_OPT_SIZE, Value::Number(v)) => {
                if !v.is_finite() || *v <= 0.0 {
                    let default = self
                        .protocol
                        .option_spec(index)
                        .and_then(|o| o.default.clone());
                    self.protocol.set_option_slot(index, default);
                    return format!(
                        "{cmd_name}: the {size_word} must be positive and finite (got {})",
                        text::format_g(*v)
                    );
                }
                let message = format!("{cmd_name}: next edge {size_word} {}", text::format_g(*v));
                self.protocol.set_option_slot(index, Some(value));
                return message;
            }
            (BEVEL_OPT_CONTINUITY, Value::Text(t)) if t == "Curvature" => {
                let kept = match self.protocol.option_value_at(index) {
                    Some(Value::Text(kept)) => kept.clone(),
                    _ => "Tangency".into(),
                };
                return format!(
                    "{cmd_name}: ChainContinuity=Curvature is not implemented yet -- kept {kept}"
                );
            }
            (BEVEL_OPT_ANGLE | BEVEL_OPT_GAP, Value::Number(v)) => {
                let (name, limit, need) = if index == BEVEL_OPT_ANGLE {
                    ("AngleTolerance", 180.0, "between 0 and 180 degrees")
                } else {
                    ("GapTolerance", f64::MAX, "zero or positive")
                };
                if !(0.0..=limit).contains(v) {
                    self.protocol.set_option_slot(index, None);
                    return format!(
                        "{cmd_name}: {name} must be {need} (got {}); the document value is used",
                        text::format_g(*v)
                    );
                }
            }
            (BEVEL_OPT_SET_ALL, Value::Number(v)) => {
                if !v.is_finite() || *v <= 0.0 {
                    return format!(
                        "{cmd_name}: the {size_word} must be positive and finite (got {})",
                        text::format_g(*v)
                    );
                }
                let Some(bevel) = self.bevel.as_mut() else {
                    return String::new();
                };
                if bevel.phase != BevelPhase::EditHandles || bevel.edges.is_empty() {
                    return format!("{cmd_name}: select edges before SetAll");
                }
                for entry in &mut bevel.edges {
                    entry.1 = *v;
                    entry.2 = *v;
                }
                return format!("{cmd_name}: all handles {size_word} {}", text::format_g(*v));
            }
            (BEVEL_OPT_LINK_HANDLES, Value::Bool(true)) => {
                return format!("{cmd_name}: LinkHandles=Yes is not implemented yet -- kept No");
            }
            (BEVEL_OPT_RAIL_TYPE, Value::Text(t)) if t != "RollingBall" => {
                return format!(
                    "{cmd_name}: RailType={t} is not implemented yet -- kept RollingBall"
                );
            }
            (BEVEL_OPT_TRIM, Value::Bool(false))
                if self.bevel.as_ref().is_some_and(|b| b.editing) =>
            {
                return format!(
                    "{cmd_name}: TrimAndJoin=No is not supported while editing an existing solid bevel in place"
                );
            }
            _ => {}
        }
        self.protocol.set_option_slot(index, Some(value));
        format!("{cmd_name}: {}", self.protocol.format_option_at(index))
    }

    fn bevel_enter(&mut self, cmd_name: &str) -> Result<Step, Error> {
        let chamfer = self.is_chamfer();
        let (verb, size_word) = if chamfer {
            ("chamfer", "distance")
        } else {
            ("fillet", "radius")
        };
        let bevel = self.bevel.as_mut().ok_or(Error::Unsupported)?;
        if bevel.phase == BevelPhase::EditHandles {
            return Ok(Step {
                message: None,
                next: Next::Execute,
                clear_selection: false,
            });
        }
        let left = std::mem::replace(&mut bevel.pick, BevelPick::Edges);
        Ok(stay(match left {
            BevelPick::Face | BevelPick::Previous => {
                format!("{cmd_name}: returned to edge selection")
            }
            BevelPick::Edit => format!("{cmd_name}: edit cancelled; select edges to {verb}"),
            BevelPick::Edges if bevel.edges.is_empty() => {
                format!("{cmd_name}: no edges selected")
            }
            BevelPick::Edges => {
                bevel.phase = BevelPhase::EditHandles;
                format!("Edit {size_word} handles, then press Enter to accept")
            }
        }))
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
            Input::Point(p) | Input::TextWithCursor(_, p) if !p.iter().all(|v| v.is_finite()) => {
                return Err(Error::Malformed)
            }
            Input::Text(t) | Input::TextWithCursor(t, _)
                if t.len() > MAX_TEXT || t.contains('\0') =>
            {
                return Err(Error::Malformed)
            }
            Input::CurvePoint(p, t)
                if ((self.rectangle.is_none() || self.box_family())
                    && !matches!(
                        self.command,
                        Some(
                            CommandId::ExtrudeCrv
                                | CommandId::Extrude
                                | CommandId::ExtrudeSrf
                                | CommandId::Pipe
                                | CommandId::Revolve
                        )
                    ))
                    || !p.iter().chain(t.iter()).all(|v| v.is_finite()) =>
            {
                return Err(Error::Malformed)
            }
            _ => {}
        }
        // OURS: only Box, Rectangle/Plane (the side of a typed length or width), ExtrudeCrv,
        // Extend (the pick point of an object answer) Fillet, Curvature and Extrude read the live cursor; every other family
        // sees the typed line.
        let input = match input {
            Input::TextWithCursor(t, _)
                if !matches!(
                    self.command,
                    Some(
                        CommandId::Box
                            | CommandId::Rectangle
                            | CommandId::Plane
                            | CommandId::ExtrudeCrv
                            | CommandId::ExtrudeSrf
                            | CommandId::Extend
                            | CommandId::Curvature
                            | CommandId::Fillet
                            | CommandId::Extrude
                    )
                ) =>
            {
                Input::Text(t)
            }
            other => other,
        };
        let mut next = Self {
            last_request: request,
            revision,
            normal: ctx.cplane.z,
            frame: [ctx.cplane.x, ctx.cplane.y],
            cplane: ctx.cplane,
            ..self.clone()
        };
        if self.command == Some(CommandId::Curvature) {
            return next.feed_curvature(request, input, ctx);
        }
        if matches!(
            self.command,
            Some(CommandId::ExtrudeCrv | CommandId::Extrude | CommandId::ExtrudeSrf)
        ) {
            let step = next.extrude.feed(&mut next.protocol, input, ctx)?;
            if self.command == Some(CommandId::Extrude) {
                next.extrude.sync_unified(&next.protocol);
            }
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Polyline) {
            let step = next.polyline.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Curve) {
            let step = next.curves.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if let Some(
            c @ (CommandId::Catenary | CommandId::Conic | CommandId::CurveThroughSrfControlPt),
        ) = self.command
        {
            let step = next.curves.feed_fixed(c, &mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Pipe) {
            let step = next.pipe.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Divide) {
            let step = next.divide.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Extend) {
            let step = next.extend.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Split) {
            let step = next.split.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if matches!(self.command, Some(CommandId::Fillet | CommandId::Chamfer)) {
            let step = next.corner.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Trim) {
            let step = next.trim.feed(&mut next.protocol, input, ctx)?;
            let (next, mut reply) = next.after(request, step);
            if next.trim.done() {
                // Enter after at least one trim: an acknowledged finish, not a cancel.
                reply.transition = Transition::Done;
            }
            return Ok((next, reply));
        }
        // DOCUMENTED (command help, BooleanIntersection): the first prompt takes "the first
        // set of objects or a set of intersecting objects"; Enter with no second set
        // intersects the first set's own members when it holds two or more.
        if self.command == Some(CommandId::BooleanIntersection)
            && next.protocol.step_index == 1
            && next.protocol.pending_multi().is_empty()
            && ctx.selection.is_empty()
            && match input {
                Input::Enter => true,
                Input::Text(t) | Input::TextWithCursor(t, _) => strip(t).is_empty(),
                _ => false,
            }
        {
            let mut first: Vec<&String> = Vec::new();
            if let Some(Arg::Names(names)) = next.protocol.args.first() {
                for n in names {
                    if !first.contains(&n) {
                        first.push(n);
                    }
                }
            }
            if first.len() >= 2 {
                let step = next.protocol.advance_arg(Arg::Names(Vec::new()));
                return Ok(next.after(request, step));
            }
        }
        if self.command == Some(CommandId::ArrayLinear) {
            let step = next.array_linear.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::CrvDeviation) {
            let step = next.crv_deviation.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::ArcBlend) {
            let step = next.arc_blend.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::ConvertToSingleSpans) {
            let step = next
                .convert_to_single_spans
                .feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::MakeNonPeriodic) {
            let step = next.make_nonperiodic.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::MakeUniform) {
            let step = next.make_uniform.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::MakePeriodic) {
            let step = next.make_periodic.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::ArrayPolar) {
            let step = next.array_polar.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Array) {
            let step = next.array.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if let Some(c @ (CommandId::MoveFace | CommandId::MoveEdge)) = self.command {
            let step = next
                .surface
                .feed_move_part(c, &mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if let Some(c @ (CommandId::Sweep1 | CommandId::Sweep2)) = self.command {
            let step = next.surface.feed_sweep(c, &mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::SrfPt) {
            let step = next.surface.feed_srfpt(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::WireCut) {
            let step = next.surface.feed_wire_cut(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::OrientOnSrf) {
            let step = next.surface.feed_orient(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Shell) {
            let step = next.surface.feed_shell(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::OffsetSrf) {
            let step = next.surface.feed_offset(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Offset) {
            let step = next.offset.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Revolve) {
            let step = next.revolve.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if let Some(c) = self.command.filter(|c| crate::primitives::owns(*c)) {
            let step = next.prims.feed(c, &mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Polygon) {
            let step = next.polygon.feed(&mut next.protocol, input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Ellipse) {
            if let Input::Text(t) = input {
                if let Some(mode_name) = self.protocol.peek_mode(t, ctx) {
                    let (new_mode, message) = ellipse::handle_mode(
                        self.ellipse_mode,
                        mode_name,
                        !self.protocol.args.is_empty(),
                    )?;
                    if let Some(m) = new_mode {
                        next.ellipse_mode = m;
                    }
                    let step = Step {
                        message,
                        next: Next::Continue,
                        clear_selection: false,
                    };
                    return Ok(next.after(request, step));
                }
            }
        }
        if next.bevel.is_some() {
            let step = next.feed_bevel(input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::MeshBox) {
            if let Some(step) = next.mesh_box_first_number(input, ctx) {
                return Ok(next.after(request, step));
            }
        }
        if self.box_family() {
            if let Some(step) = next.box_mode_step(input, ctx) {
                return Ok(next.after(request, step));
            }
        }
        if let Some(rect) = next.rectangle.as_mut() {
            let step = rect.feed(&next.protocol, input, ctx);
            return Ok(next.after(request, step));
        }
        if let Some(hosted) = self.host_options() {
            if let Input::Text(t) = input {
                if let Some(option) = self.protocol.peek_option(t, ctx) {
                    if hosted.contains(&option) {
                        return Err(Error::Unsupported); // the host's compatibility path
                    }
                    // MEASURED (research_all_13 #021): Circle Orientation belongs at the
                    // Radius prompt (step 1, after the center is picked in plain mode). Hand
                    // off to the host there; otherwise answer natively as Python's
                    // `CircleCmd.on_mode` does.
                    if self.command == Some(CommandId::Circle) && option == "Orientation" {
                        if self.circle.mode == CircleMode::CenterRadius
                            && self.protocol.args.len() == 1
                        {
                            return Err(Error::Unsupported);
                        }
                        let msg = if self.protocol.args.is_empty() {
                            "Circle: Orientation is chosen at the Radius prompt (pick the center first)"
                        } else {
                            "Circle: Orientation is only available at the Radius prompt after picking the center"
                        };
                        let step = Step {
                            message: Some(msg.into()),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                }
            }
        }
        if let Some(step) = next.transform_family_mode(input, ctx)? {
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Rotate)
            && !self.rotate_copies.is_empty()
            && self.protocol.step_index == 2
            && !self.awaiting_second
            && (input == Input::Enter
                || matches!(input, Input::Text(t) if crate::protocol::strip(t).is_empty()))
        {
            // MEASURED (reference): Enter ends the Copy=Yes angle loop and keeps the copies.
            let step = Step {
                message: None,
                next: Next::Execute,
                clear_selection: false,
            };
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Rotate) {
            if let Input::Text(t) = input {
                // MEASURED `_AngleCmd.on_mode`: UseLastCenter answers the centre prompt
                // (when the host has a previous centre it feeds that point directly).
                if self.protocol.peek_mode(t, ctx) == Some("UseLastCenter") {
                    let message = if self.protocol.step_index != 1 || self.awaiting_second {
                        "Rotate: UseLastCenter answers the center of rotation prompt"
                    } else if let Some([center, _]) = self.last_axis {
                        let step = next.protocol.feed_point(center).ok_or(Error::Unsupported)?;
                        return Ok(next.after(request, step));
                    } else {
                        "Rotate: there is no previous center of rotation yet"
                    };
                    let step = Step {
                        message: Some(message.into()),
                        next: Next::Continue,
                        clear_selection: false,
                    };
                    return Ok(next.after(request, step));
                }
            }
        }
        if self.command != Some(CommandId::Mirror) && self.awaiting_second && input != Input::Cancel
        {
            let step = next.second_reference(input, ctx);
            return Ok(next.after(request, step));
        }
        // Enter takes the host's remembered factor (`set_scale_sticky`), else 1. Rust's
        // shortest round-trip formatting feeds the exact remembered value.
        let blank = matches!(input, Input::Enter)
            || matches!(input, Input::Text(t) if crate::protocol::strip(t).is_empty());
        if self.command.is_some_and(CommandId::is_scale_family)
            && self.protocol.step_index == 2
            && blank
        {
            let factor = format!("{}", self.scale_sticky.unwrap_or(1.0));
            let step = next.protocol.feed_text(&factor, ctx);
            return Ok(next.after(request, step));
        }
        // MEASURED `OrientCmd._enter_default` (research_all_13 #097): Enter at
        // "Target point 1 <Reference point 1>" takes reference point 1.
        if self.command == Some(CommandId::Orient) && self.protocol.step_index == 3 && blank {
            if let Some(Arg::Point(r1)) = self.protocol.args.get(1).cloned() {
                let step = next.protocol.feed_point(r1).ok_or(Error::Unsupported)?;
                return Ok(next.after(request, step));
            }
        }
        if self.command == Some(CommandId::Move) {
            if let Input::Text(t) = input {
                if let Some(mode) = self.protocol.peek_mode(t, ctx) {
                    if mode == "SubCrv" {
                        let step = Step {
                            message: Some(
                                "Move: SubCrv is not implemented yet (Move transforms document objects rather than an ephemeral sub-curve)"
                                    .into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                    if mode == "Vertical" && self.move_normal {
                        let step = Step {
                            message: Some("Move: Vertical cannot be combined with Normal".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                    if mode == "Normal" {
                        let message = if self.protocol.active_mode() == Some("Vertical") {
                            "Move: Normal cannot be combined with Vertical"
                        } else if self.protocol.args.is_empty() {
                            "Move: select the objects before Normal"
                        } else if self.protocol.step_index > 1 || self.protocol.args.len() > 1 {
                            "Move: Normal is chosen before the point to move from"
                        } else {
                            next.move_normal = true;
                            next.protocol.replace_steps_from(
                                1,
                                vec![
                                    (
                                        "Select surface for normal direction:".into(),
                                        StepKind::Objects,
                                    ),
                                    (
                                        "Point on surface for normal direction:".into(),
                                        StepKind::Point,
                                    ),
                                    ("Point to move to:".into(), StepKind::DistanceOrPoint),
                                ],
                            );
                            "Move: Normal -- select a surface and point to define the normal direction"
                        };
                        let step = Step {
                            message: Some(message.into()),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                }
            }
        }
        // The surface whose normal is asked for may be one of the objects being moved or
        // turned, so a name here isn't refused as an earlier pick.
        if (self.move_normal || self.axis_normal) && self.protocol.step_index == 1 {
            if let Input::Text(t) = input {
                let name = crate::protocol::strip(t);
                if !name.is_empty() {
                    let step = match next.protocol.try_feed_option(t, ctx) {
                        Some(step) => step,
                        None => next.protocol.advance_arg(Arg::Text(name.into())),
                    };
                    return Ok(next.after(request, step));
                }
            }
        }
        if self.command == Some(CommandId::Copy) {
            if let Input::Text(t) = input {
                if let Some(mode) = self.protocol.peek_mode(t, ctx) {
                    if mode == "Vertical" {
                        next.copy_vertical = true;
                        next.copy_in_place = false;
                        let step = Step {
                            message: Some(
                                "Copy: Vertical -- copies are constrained along the CPlane normal"
                                    .into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                    if mode == "InPlace" {
                        next.copy_in_place = true;
                        if self.protocol.step_index >= 1 && !self.protocol.args.is_empty() {
                            next.copies = vec![[0.0, 0.0, 0.0]];
                            let step = Step {
                                message: None,
                                next: Next::Execute,
                                clear_selection: false,
                            };
                            return Ok(next.after(request, step));
                        }
                        let step = Step {
                            message: Some(
                                "Copy: InPlace -- duplicate at the original location".into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                        return Ok(next.after(request, step));
                    }
                }
            }
            if self.protocol.step_index == 2 && input != Input::Cancel {
                if let Input::Text(t) = input {
                    if let Some(step) = next.protocol.try_feed_option(t, ctx) {
                        return Ok(next.after(request, step));
                    }
                }
                let step = next.copy_to(input, ctx);
                return Ok(next.after(request, step));
            }
        }
        if self.command == Some(CommandId::Circle) && input != Input::Cancel {
            // MEASURED `CircleCmd._feed`: a bare "diameter"/"radius" sets the size mode
            // before option matching when no option sub-prompt is open.
            if !next.protocol.has_pending_option() {
                if let Input::Text(t) = input {
                    let word = crate::protocol::strip(t).to_lowercase();
                    if word == "diameter" || word == "radius" {
                        let chosen = if word == "diameter" {
                            "Diameter"
                        } else {
                            "Radius"
                        };
                        let value = Value::Text(chosen.into());
                        next.protocol
                            .set_option_value("Radius/Diameter", value.clone());
                        let step = next.circle_handle_option_event(
                            OptionEvent::Set("Radius/Diameter".into(), value),
                            Step {
                                message: None,
                                next: Next::Continue,
                                clear_selection: false,
                            },
                        );
                        return Ok(next.after(request, step));
                    }
                }
            }
            // MEASURED `CircleCmd._feed` (Vertical mode at step 1): Enter keeps the prompt,
            // a typed number locks the radius and stays, and a point sets the vertical plane.
            if next.circle.mode == CircleMode::Vertical
                && next.protocol.step_index == 1
                && !next.protocol.has_pending_option()
            {
                match input {
                    // Refused before dispatch: only Rectangle accepts a curve point (#564).
                    Input::CurvePoint(..) => return Err(Error::Malformed),
                    Input::Enter => {
                        return Ok(next.after(
                            request,
                            Step {
                                message: None,
                                next: Next::Continue,
                                clear_selection: false,
                            },
                        ));
                    }
                    Input::Point(pick) => {
                        let step = next.circle_vertical_at(pick, ctx);
                        return Ok(next.after(request, step));
                    }
                    Input::Text(t) | Input::TextWithCursor(t, _) => {
                        let raw = crate::protocol::strip(t);
                        if raw.is_empty() {
                            return Ok(next.after(
                                request,
                                Step {
                                    message: None,
                                    next: Next::Continue,
                                    clear_selection: false,
                                },
                            ));
                        }
                        if !next.protocol.matches_any_option(raw) {
                            if let Ok(v) = text::parse_number(raw, ctx.model_unit) {
                                next.circle.locked_radius = Some(v);
                                return Ok(next.after(
                                    request,
                                    Step {
                                        message: None,
                                        next: Next::Continue,
                                        clear_selection: false,
                                    },
                                ));
                            }
                            let center = match next.protocol.args.first() {
                                Some(Arg::Point(c)) => Some(*c),
                                _ => None,
                            };
                            let step =
                                match text::parse_point(raw, &ctx.cplane, center, ctx.model_unit) {
                                    Ok(pick) => next.circle_vertical_at(pick, ctx),
                                    Err(e) => Step {
                                        message: Some(e),
                                        next: Next::Continue,
                                        clear_selection: false,
                                    },
                                };
                            return Ok(next.after(request, step));
                        }
                    }
                    Input::Cancel => {}
                }
            }
            // MEASURED `_enter_default`: Enter at the plain Radius step takes the default.
            let default_text = next.circle_enter_default().map(|v| format!("{v}"));
            let blank = match input {
                Input::Enter => true,
                Input::Text(t) | Input::TextWithCursor(t, _) => {
                    crate::protocol::strip(t).is_empty()
                }
                _ => false,
            };
            let input = match (&default_text, blank) {
                (Some(t), true) => Input::Text(t.as_str()),
                _ => input,
            };
            let (mut step, event) = match input {
                // Refused before dispatch: only Rectangle accepts a curve point (#564).
                Input::CurvePoint(..) => return Err(Error::Malformed),
                Input::Enter => next.protocol.feed_text_with_option_event("", ctx),
                Input::Text(t) | Input::TextWithCursor(t, _) => {
                    next.protocol.feed_text_with_option_event(t, ctx)
                }
                Input::Point(p) => (next.protocol.feed_point(p).ok_or(Error::Unsupported)?, None),
                Input::Cancel => unreachable!("handled above"),
            };
            if let Some(ev) = event {
                step = next.circle_handle_option_event(ev, step);
            }
            // MEASURED `Command._feed`: if a VALUE size option (Circumference / Area) was
            // parked before the centre, consume it as soon as the centre arrives.
            if step.next == Next::Continue
                && next.protocol.step_index == 1
                && next.protocol.args.len() == 1
            {
                if let Some(pending) = next.circle.pending_size_value.take() {
                    next.protocol.args.push(Arg::Number(pending));
                    next.protocol.step_index += 1;
                    step = Step {
                        message: None,
                        next: Next::Execute,
                        clear_selection: false,
                    };
                }
            }
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Mirror) && input != Input::Cancel {
            if let Some(step) = next.mirror_feed(input, ctx)? {
                return Ok(next.after(request, step));
            }
        }
        if self.box_family()
            && self.protocol.step_index >= 1
            && input != Input::Cancel
            && !self.mesh_box_option_input(input, ctx)
        {
            let step = next.box_step(input, ctx);
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Loft) {
            let step = next.loft_feed(input, ctx)?;
            return Ok(next.after(request, step));
        }
        if self.command == Some(CommandId::Arc) {
            if let Input::Text(t) = input {
                if let Some(mode) = self.protocol.peek_mode(t, ctx) {
                    let step =
                        crate::arc::handle_mode(&mut next.arc_flow, &mut next.protocol, mode)?;
                    return Ok(next.after(request, step));
                }
            }
        }
        let mut step = match input {
            // Refused before dispatch: only Rectangle accepts a curve point (#564).
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Cancel => Step {
                message: Some(format!("{} cancelled", self.name())),
                next: Next::Finish,
                clear_selection: false,
            },
            Input::Enter => next.protocol.feed_text("", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => match self.line_mode_option(t, ctx) {
                // Host curve/surface modes: refuse before the start point (nothing
                // changes) so the host runs its compatibility path; afterwards answer
                // exactly as Python's `on_mode` does.
                Some(LineModeChoice::Host(_)) if self.protocol.args.is_empty() => {
                    return Err(Error::Unsupported);
                }
                Some(LineModeChoice::Host(mode)) => Step {
                    message: Some(format!("Line: {mode} is chosen before the start point")),
                    next: Next::Continue,
                    clear_selection: false,
                },
                Some(LineModeChoice::Native(mode)) if self.protocol.args.is_empty() => {
                    next.line_mode = Some(mode);
                    next.protocol.set_steps(mode.steps());
                    Step {
                        message: mode.switch_message().map(str::to_owned),
                        next: Next::Continue,
                        clear_selection: false,
                    }
                }
                Some(LineModeChoice::Native(mode)) => Step {
                    message: Some(format!(
                        "Line: {} is chosen before the start point",
                        mode.name()
                    )),
                    next: Next::Continue,
                    clear_selection: false,
                },
                None => {
                    let peeked = self.protocol.peek_option(t, ctx);
                    let (step, event) = next.protocol.feed_text_with_option_event(t, ctx);
                    // MEASURED in VM (2026-12-18): `subcrv` at CurveThroughPolyline's
                    // selection prompt enters the sub-curve picker
                    // ("Select curve to temporarily shorten:"); its two raw picks are
                    // projected, trimmed and fitted by the host (curve_cmds::subcrv_enter).
                    if self.command == Some(CommandId::CurveThroughPolyline) {
                        if let Some(OptionEvent::Mode(name)) = &event {
                            if name == "SubCrv" {
                                let step =
                                    curve_cmds::subcrv_enter(&mut next.curves, &mut next.protocol);
                                return Ok(next.after(request, step));
                            }
                        }
                    }
                    if self.command == Some(CommandId::BooleanUnion)
                        && peeked == Some("MergeCoplanarFaces")
                        && matches!(
                            next.protocol.option_value("MergeCoplanarFaces"),
                            Some(Value::Bool(false))
                        )
                    {
                        next.protocol = self.protocol.clone();
                        return Ok(next.after(
                            request,
                            Step {
                                message: Some(
                                    "BooleanUnion: MergeCoplanarFaces=No is not implemented yet"
                                        .into(),
                                ),
                                next: Next::Continue,
                                clear_selection: false,
                            },
                        ));
                    }
                    // MEASURED `BooleanDifferenceCmd.on_option_set`: DeleteCutters=Yes
                    // requires DeleteInput=Yes; refuse without changing DeleteCutters.
                    if self.command == Some(CommandId::BooleanDifference)
                        && peeked == Some("DeleteCutters")
                        && matches!(
                            next.protocol.option_value("DeleteCutters"),
                            Some(Value::Bool(true))
                        )
                        && !matches!(
                            next.protocol.option_value("DeleteInput"),
                            Some(Value::Bool(true))
                        )
                    {
                        next.protocol = self.protocol.clone();
                        Step {
                            message: Some(
                                "BooleanDifference: DeleteCutters requires DeleteInput=Yes".into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        }
                    } else {
                        step
                    }
                }
            },
            Input::Point(p) => next.protocol.feed_point(p).ok_or(Error::Unsupported)?,
        };
        if self.command == Some(CommandId::Move)
            && self.move_normal
            && self.protocol.step_index == 2
            && next.protocol.step_index == 3
        {
            next.move_normal_dir = Some(ctx.cplane.z);
        }
        // SurfaceNormal: the picked point and the normal there are the axis' two ends, so
        // the angle steps and UseLastAxis read them as an axis picked point by point.
        if self.axis_normal && self.protocol.step_index == 2 && next.protocol.step_index == 3 {
            if let Some(Arg::Point(p)) = next.protocol.args.get(2).cloned() {
                next.protocol.args[1] = Arg::Point(p);
                next.protocol.args[2] = Arg::Point(along(p, ctx.cplane.z));
            }
        }
        if self.command == Some(CommandId::Copy)
            && self.copy_in_place
            && self.protocol.step_index == 0
            && step.next == Next::Continue
            && next.protocol.step_index == 1
        {
            next.copies = vec![[0.0, 0.0, 0.0]];
            step.next = Next::Execute;
            step.message = None;
        }
        if self.command == Some(CommandId::Arc) {
            step =
                crate::arc::guard_options(next.arc_flow, &self.protocol, &mut next.protocol, step);
        }
        if self.command == Some(CommandId::Arc) && step.next == Next::Execute {
            if let Some(reprompt) =
                crate::arc::validate_angle_step(next.arc_flow, &mut next.protocol)
            {
                step = reprompt;
            }
        }
        if self.command == Some(CommandId::Ellipse)
            && step.next == Next::Continue
            && next.protocol.args.len() >= ellipse::step_count(next.ellipse_mode)
        {
            step.next = Next::Execute;
        }
        Ok(next.after(request, step))
    }

    /// The options the host performs (`Unsupported`, nothing changed), per command.
    fn host_options(&self) -> Option<&'static [&'static str]> {
        Some(match self.command? {
            CommandId::Circle => &CIRCLE_HOST_OPTIONS,
            _ => return None,
        })
    }

    /// MEASURED `MirrorCmd.on_mode` / `MirrorCmd._compute` (#227): 3Point, XAxis/YAxis/ZAxis,
    /// Object, and the 3Point third-point step. `Copy` is handled natively by `Protocol`.
    /// At `Object`'s planar-surface prompt, a non-option surface name (or Enter with a
    /// selection) returns `Unsupported` so the host resolves the planar face's frame via OCCT
    /// and feeds `Input::Point(origin)` with `ctx.cplane.z = normal`.
    fn mirror_feed(&mut self, input: Input, ctx: &Context) -> Result<Option<Step>, Error> {
        if let Input::Text(t) = input {
            if let Some(mode) = self.protocol.peek_mode(t, ctx) {
                match mode {
                    "Object" => {
                        if self.protocol.args.is_empty() {
                            return Ok(Some(Step {
                                message: Some("Mirror: select the objects before Object".into()),
                                next: Next::Continue,
                                clear_selection: false,
                            }));
                        }
                        if self.protocol.args.len() > 1 {
                            return Ok(Some(Step {
                                message: Some(
                                    "Mirror: Object is chosen before the first plane point".into(),
                                ),
                                next: Next::Continue,
                                clear_selection: false,
                            }));
                        }
                        self.mirror_mode = MirrorMode::Object;
                        return Ok(Some(Step {
                            message: None,
                            next: Next::Continue,
                            clear_selection: false,
                        }));
                    }
                    "3Point" => {
                        if self.protocol.args.len() > 1 {
                            return Ok(Some(Step {
                                message: Some(
                                    "Mirror: 3Point is chosen before the first plane point".into(),
                                ),
                                next: Next::Continue,
                                clear_selection: false,
                            }));
                        }
                        self.mirror_mode = MirrorMode::ThreePoint;
                        return Ok(Some(Step {
                            message: Some(
                                "Mirror: 3Point -- pick three points on the mirror plane".into(),
                            ),
                            next: Next::Continue,
                            clear_selection: false,
                        }));
                    }
                    axis @ ("XAxis" | "YAxis" | "ZAxis") => {
                        if self.protocol.args.is_empty() {
                            return Ok(Some(Step {
                                message: Some(format!("Mirror: select the objects before {axis}")),
                                next: Next::Continue,
                                clear_selection: false,
                            }));
                        }
                        let normal = match axis {
                            "XAxis" => ctx.cplane.y,
                            "YAxis" => ctx.cplane.x,
                            _ => ctx.cplane.z,
                        };
                        self.mirror_plane = Some((ctx.cplane.origin, normal));
                        self.awaiting_second = false;
                        return Ok(Some(Step {
                            message: None,
                            next: Next::Execute,
                            clear_selection: false,
                        }));
                    }
                    _ => {}
                }
            }
        }
        if self.awaiting_second {
            if let Input::Text(t) = input {
                if let Some(step) = self.protocol.feed_option(t, ctx) {
                    return Ok(Some(step));
                }
            }
            return Ok(Some(self.second_reference(input, ctx)));
        }
        if self.mirror_mode == MirrorMode::Object && self.protocol.step_index == 1 {
            return match input {
                // Refused before dispatch: only Rectangle accepts a curve point (#564).
                Input::CurvePoint(..) => return Err(Error::Malformed),
                Input::Point(origin) => {
                    self.mirror_plane = Some((origin, ctx.cplane.z));
                    Ok(Some(Step {
                        message: None,
                        next: Next::Execute,
                        clear_selection: false,
                    }))
                }
                Input::Text(t) | Input::TextWithCursor(t, _) => {
                    if let Some(step) = self.protocol.feed_option(t, ctx) {
                        return Ok(Some(step));
                    }
                    if crate::protocol::strip(t).is_empty() && ctx.selection.is_empty() {
                        return Ok(Some(Step {
                            message: Some("Nothing selected".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        }));
                    }
                    Err(Error::Unsupported)
                }
                Input::Enter => {
                    if ctx.selection.is_empty() {
                        return Ok(Some(Step {
                            message: Some("Nothing selected".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        }));
                    }
                    Err(Error::Unsupported)
                }
                Input::Cancel => Ok(None),
            };
        }
        Ok(None)
    }

    /// The Line mode `text` selects (native pure-point-arithmetic or host curve/surface).
    fn line_mode_option(&self, text: &str, ctx: &Context) -> Option<LineModeChoice> {
        if self.command != Some(CommandId::Line) {
            return None;
        }
        let mode = self.protocol.peek_mode(text, ctx)?;
        if let Some(native) = LineMode::from_name(mode) {
            return Some(LineModeChoice::Native(native));
        }
        LINE_HOST_MODES
            .iter()
            .copied()
            .find(|m| *m == mode)
            .map(LineModeChoice::Host)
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
            | Payload::CopyTransformed(names, ..)
            | Payload::RigidTransformObjects(names, _)
            | Payload::CopyRigidTransformed(names, _)
            | Payload::BooleanUnion {
                operands: names, ..
            }
            | Payload::BooleanDifference { names, .. }
            | Payload::BooleanIntersection {
                operands: names, ..
            } => names,
            Payload::FilletEdges(b) | Payload::ChamferEdges(b) => {
                std::slice::from_ref(&b.owner_name)
            }
            Payload::ExtrudeCrv(extrude::ExtrudeRequest { names, .. }) => names,
            Payload::Extrude(request) => &request.names,
            Payload::CreateLoft { names, .. } => names,
            Payload::CreatePipe(request) => &request.names,
            Payload::CreateRevolve(request) => std::slice::from_ref(&request.name),
            Payload::CreateArray(request) => &request.names,
            Payload::CreateArrayPolar(request) => &request.names,
            Payload::CreateDivide(request) => &request.names,
            Payload::CreateExtend(request) => &request.names,
            Payload::CreateSplit(request) => &request.names,
            Payload::CreateArrayLinear(request) => &request.names,
            Payload::TrimCurves(request) => &request.names,
            Payload::CreateOffsetCurve(request) => std::slice::from_ref(&request.name),
            Payload::JoinCurves(names) => names,
            Payload::Surface(r) if r.sections.is_empty() => &r.names,
            Payload::CreateFilletCurves(request) | Payload::CreateChamferCurves(request) => {
                &request.names
            }
            Payload::EvaluateUVPt(ref req) => std::slice::from_ref(&req.target_name),
            Payload::CreateArcBlend(request) => &request.names,
            Payload::ConvertToSingleSpans(request) => &request.names,
            Payload::MakeNonPeriodic(request) => &request.names,
            Payload::MakeUniform(request) => &request.names,
            Payload::MakePeriodic(request) => &request.names,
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
            Payload::CreatePolyline(ref points) => points.clone(),
            Payload::CopyObjects(_, ref vectors) => vectors.clone(),
            Payload::TransformObjects(_, m, ref defining)
            | Payload::CopyTransformed(_, m, ref defining) => {
                m.iter().chain(defining.iter()).copied().collect()
            }
            Payload::RigidTransformObjects(_, m) | Payload::CopyRigidTransformed(_, m) => {
                m.to_vec()
            }
            Payload::CreateCircle(center, radius, [x, y], _) => {
                vec![center, x, y, [radius, 0.0, 0.0]]
            }
            Payload::CreatePolygon {
                center,
                x,
                y,
                radius,
                sides,
                inscribed,
            } => vec![
                center,
                x,
                y,
                [radius, sides as f64, if inscribed { 1.0 } else { 0.0 }],
            ],
            Payload::CreatePolygonPolyline { ref points, .. } => points.clone(),
            Payload::BooleanUnion {
                ref operands,
                delete_input,
            }
            | Payload::BooleanIntersection {
                ref operands,
                delete_input,
            } => vec![[
                operands.len() as f64,
                f64::from(u8::from(delete_input)),
                0.0,
            ]],
            Payload::BooleanDifference {
                target_count,
                delete_input,
                delete_cutters,
                ..
            } => vec![[
                target_count as f64,
                f64::from(u8::from(delete_input)),
                f64::from(u8::from(delete_cutters)),
            ]],
            Payload::CreateBox(c1, c2, height, plane) => vec![
                c1,
                c2,
                [height, 0.0, 0.0],
                plane.origin,
                plane.x,
                plane.y,
                plane.z,
            ],
            Payload::CreateCylinder(center, radius, height, [x, y]) => {
                vec![center, x, y, [radius, height, 0.0]]
            }
            Payload::CreatePrimitive(ref r) => r.points(),
            Payload::CreateArc(start, on_arc, end) => vec![start, on_arc, end],
            Payload::CreateEllipse(geom) => match geom.foci {
                Some([f1, f2]) => vec![geom.center, geom.axis1, geom.axis2, f1, f2],
                None => vec![geom.center, geom.axis1, geom.axis2],
            },
            Payload::FilletEdges(ref b) | Payload::ChamferEdges(ref b) => {
                let mut pts = Vec::with_capacity(1 + b.edges.len());
                pts.push(b.summary_point());
                for &(edge_id, r0, r1) in &b.edges {
                    pts.push([edge_id as f64, r0, r1]);
                }
                pts
            }
            Payload::ExtrudeCrv(ref request) => vec![
                [request.distance, f64::from(request.flags), 0.0],
                request.direction,
            ],
            Payload::Extrude(ref request) => vec![
                [
                    request.distance,
                    f64::from(request.flags),
                    request.taper_deg,
                ],
                request.direction,
            ],
            Payload::CreateLoft {
                style,
                closed,
                start_point,
                end_point,
                ..
            } => {
                let mut out = vec![loft_meta(style, closed, start_point, end_point)];
                if let Some(p) = start_point {
                    out.push(p);
                }
                if let Some(p) = end_point {
                    out.push(p);
                }
                out
            }
            Payload::CreatePlanarSurface(corners) => corners.to_vec(),
            Payload::CreatePipe(ref request) => request.rows(),
            Payload::Surface(ref request) => request.rows(),
            Payload::CreateRevolve(ref request) => request.rows(),
            Payload::CreateArray(ref request) => request.offsets.clone(),
            Payload::CreateArrayPolar(ref request) => request.rows(),
            Payload::CreateDivide(ref request) => request.rows(),
            Payload::CreateExtend(ref request) => request.rows(),
            Payload::CreateSplit(ref request) => request.rows(),
            Payload::CreateArrayLinear(ref request) => request.offsets.clone(),
            Payload::TrimCurves(ref request) => request.rows(),
            Payload::CreateOffsetCurve(ref request) => request.rows(),
            Payload::CreateFilletCurves(ref request)
            | Payload::CreateChamferCurves(ref request) => request.rows(),
            Payload::EvaluateUVPt(ref req) => vec![
                req.point,
                [
                    f64::from(u8::from(req.create_point)),
                    f64::from(u8::from(req.normalized)),
                    0.0,
                ],
            ],
            Payload::CreateArcBlend(ref request) => request.rows(),
            Payload::ConvertToSingleSpans(ref request) => request.rows(),
            Payload::CreateMeshSphere(ref request) => request.rows(),
            Payload::CreateMeshBox(ref request) => request.rows(),
            Payload::CreateMeshEllipsoid(ref request) => request.rows(),
            Payload::CreateMeshTruncatedCone(ref request) => request.rows(),
            Payload::MakeNonPeriodic(ref request) => vec![request.row()],
            Payload::MakeUniform(ref request) => vec![request.row()],
            Payload::MakePeriodic(ref request) => request.rows(),
            Payload::CreateRectangle(corners, radius) => {
                let mut pts = corners.to_vec();
                if let Some(r) = radius {
                    pts.push([r, 0.0, 0.0]);
                }
                pts
            }
            Payload::MarkCurvature {
                point, ref circles, ..
            } => curvature::MarkCurvaturePlan {
                point,
                circles: circles.clone(),
            }
            .to_effect_points(),
            _ => Vec::new(),
        })
    }

    /// The exact curves of a pending effect, in order (`nc_session_effect_curve`). Refused
    /// exactly as `effect_points`; an effect that makes no curves has none.
    pub fn effect_curves(
        &self,
        request: u64,
        effect: u64,
    ) -> Result<Vec<crate::curve_output::OutputCurve>, Error> {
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
            Payload::CreateExtend(request) => request.curves.clone(),
            Payload::CreateFilletCurves(request) | Payload::CreateChamferCurves(request) => {
                request.curves.clone()
            }
            Payload::CreateArcBlend(request) => request.curves.clone(),
            Payload::ConvertToSingleSpans(request) => request.curves.clone(),
            Payload::MakeNonPeriodic(request) => request.curves.clone(),
            Payload::MakeUniform(request) => request.curves.clone(),
            Payload::MakePeriodic(request) => request.curves.clone(),
            _ => Vec::new(),
        })
    }

    /// The session's live preview curves for the last cursor input (display only; empty when
    /// the current step has nothing to preview). Read-only.
    pub fn preview_curves(&self) -> Vec<crate::curve_output::OutputCurve> {
        match (&self.state, self.command) {
            (State::Awaiting(_) | State::Finished, _) => Vec::new(),
            (_, Some(CommandId::Extend)) => self.extend.preview_curves(&self.protocol),
            (_, Some(CommandId::Rectangle | CommandId::Plane)) => {
                match (self.preview_cursor, &self.rectangle) {
                    (Some(cursor), Some(rect)) => {
                        polyline_curves(rect.preview_polylines(cursor, &self.cplane))
                    }
                    _ => Vec::new(),
                }
            }
            (_, Some(CommandId::Box | CommandId::MeshBox)) => match self.preview_cursor {
                Some(cursor) => polyline_curves(self.box_preview(cursor)),
                None => Vec::new(),
            },
            // Fillet Dynamic=Yes: the arc, then the trimmed curves.
            (_, Some(CommandId::Fillet)) => polyline_curves(
                self.corner
                    .preview(&self.protocol, self.preview_cursor)
                    .unwrap_or_default(),
            ),
            _ => Vec::new(),
        }
    }

    /// MEASURED retired `preview.preview_box` (research_preview_14 P01): the base rectangle
    /// to the cursor while the other corner (or, after a typed length, the width) is picked,
    /// then the box wireframe whose height is the cursor's signed distance from the base
    /// along the CPlane normal; just the base when that distance is zero.
    fn box_preview(&self, cursor: [f64; 3]) -> Vec<Vec<[f64; 3]>> {
        let diagonal = self
            .rectangle
            .as_ref()
            .and_then(|r| r.diagonal_preview(cursor, &self.cplane));
        if let (Some(rect), None) = (&self.rectangle, &diagonal) {
            return rect.preview_polylines(cursor, &self.cplane);
        }
        let mode_base = diagonal.or(self.box_base);
        let plane = mode_base.map_or(self.cplane, |b| b.frame);
        let c1 = match (mode_base, self.protocol.args.first()) {
            (Some(base), _) => base.corner,
            (None, Some(&Arg::Point(c1))) => c1,
            _ => return Vec::new(),
        };
        let rect = |a: [f64; 3], b: [f64; 3]| {
            let [u1, v1, w1] = plane.from_world(a);
            let [u2, v2, _] = plane.from_world(b);
            vec![
                plane.to_world(u1, v1, w1),
                plane.to_world(u2, v1, w1),
                plane.to_world(u2, v2, w1),
                plane.to_world(u1, v2, w1),
                plane.to_world(u1, v1, w1),
            ]
        };
        if mode_base.is_none() && self.protocol.step_index < 2 {
            return vec![rect(c1, cursor)];
        }
        let c2 = mode_base.map_or_else(|| self.box_corner2(c1, &plane), |b| b.opposite);
        let base = rect(c1, c2);
        let height = diagonal
            .and_then(|b| b.height)
            .unwrap_or_else(|| dot(sub(cursor, c1), plane.z));
        if height == 0.0 || !height.is_finite() {
            return vec![base];
        }
        let lift = |p: [f64; 3]| {
            [
                p[0] + plane.z[0] * height,
                p[1] + plane.z[1] * height,
                p[2] + plane.z[2] * height,
            ]
        };
        let top: Vec<[f64; 3]> = base.iter().map(|p| lift(*p)).collect();
        let mut out = vec![base.clone(), top.clone()];
        out.extend((0..4).map(|i| vec![base[i], top[i]]));
        out
    }

    /// The live viewport cursor (WORLD) for `preview_curves`; display only, it answers
    /// nothing and touches no document state (Extend's dynamic end).
    pub fn set_preview_cursor(&self, cursor: [f64; 3]) -> Result<Self, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if let State::Awaiting(_) = self.state {
            return Err(Error::Busy);
        }
        let mut next = self.clone();
        match self.command {
            Some(CommandId::Extend) => next.extend.set_preview_cursor(cursor)?,
            Some(
                CommandId::Rectangle
                | CommandId::Plane
                | CommandId::Box
                | CommandId::MeshBox
                | CommandId::Fillet,
            ) => {
                if cursor.iter().any(|v| !v.is_finite()) {
                    return Err(Error::Malformed);
                }
                next.preview_cursor = Some(cursor);
            }
            _ => return Err(Error::Unsupported),
        }
        Ok(next)
    }

    /// The live-preview matrix (COLUMNS, as the TRANSFORM_OBJECTS effect) the transform
    /// family would apply if the WORLD `cursor` answered the current point step: Move and
    /// Copy at the TO step, Rotate/Scale/Scale2D/Scale1D/Rotate3D/Mirror once every anchor
    /// is in. MEASURED `_TransformCmd.live_xform` / `_FromToTransformCmd.live_xform`: the
    /// cursor is appended to the answers so far; anything incomplete or refused (a zero
    /// factor, a point on the axis) previews nothing. `Ok(None)`: no preview now.
    pub fn transform_preview(&self, cursor: [f64; 3]) -> Result<Option<[[f64; 3]; 4]>, Error> {
        if !cursor.iter().all(|v| v.is_finite()) {
            return Err(Error::Malformed);
        }
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        let command = self.command.ok_or(Error::Unsupported)?;
        let translation =
            |d: [f64; 3]| Some([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], d]);
        if self.state != State::Active {
            return Ok(None);
        }
        let last = self.protocol.steps().len().saturating_sub(1);
        let at_last = self.protocol.step_index == last && self.protocol.args.len() == last;
        Ok(match command {
            CommandId::Move => {
                if !at_last || last < 2 {
                    return Ok(None);
                }
                let mut probe = self.clone();
                probe.protocol.args.push(Arg::Point(cursor));
                probe.move_vector().and_then(translation)
            }
            CommandId::Copy => match self.protocol.args.get(1) {
                Some(Arg::Point(from)) => translation(sub(cursor, *from)),
                _ => None,
            },
            // ExtrudeSrf: the selected surface ghosts at the live extrusion distance.
            CommandId::ExtrudeSrf => self
                .extrude
                .preview_vector(&self.protocol, cursor, self.normal)
                .and_then(translation),
            CommandId::Rotate
            | CommandId::Scale
            | CommandId::Mirror
            | CommandId::Scale2D
            | CommandId::Scale1D
            | CommandId::Rotate3D => {
                let mut probe = self.clone();
                if self.awaiting_second {
                    probe.second = Some(Arg::Point(cursor));
                } else if self.protocol.step_index >= 1 && at_last {
                    probe.protocol.args.push(Arg::Point(cursor));
                } else {
                    return Ok(None);
                }
                match probe.transform(command) {
                    Ok(Some((m, _))) => Some(m),
                    _ => None,
                }
            }
            // MEASURED `OrientCmd/Orient3PtCmd._compute(live=True)`: the cursor answers the
            // current point step.
            CommandId::Orient | CommandId::Orient3Pt => {
                if self.protocol.step_index == 0 {
                    return Ok(None);
                }
                let mut pts: Vec<[f64; 3]> = self.protocol.args[1..]
                    .iter()
                    .filter_map(|a| match a {
                        Arg::Point(p) => Some(*p),
                        _ => None,
                    })
                    .collect();
                pts.push(cursor);
                let scale = self.protocol.option_value("Scale");
                orient_matrix(command, &pts, scale, true).ok().flatten()
            }
            _ => return Err(Error::Unsupported),
        })
    }

    /// The world points collected so far in this session (read-only, for host preview).
    /// MEASURED `preview.preview_cylinder`: the base circle (radius from the cursor until
    /// typed) and the radius line, then the base and top circles and four side lines.
    /// Circle: the circle the commit would build with the cursor as the pending input,
    /// in the commit's frame (the active CPlane, or the 3Point plane) and by the active
    /// mode -- centre+radius (plus the radius line), 2Point diameter, 3Point. Vertical
    /// keeps the host's generic preview (`None`).
    fn circle_preview(&self, cursor: [f64; 3]) -> Option<Vec<Vec<[f64; 3]>>> {
        use narwhal_pure_core::preview_primitives::sample;
        if self.circle.vertical_result.is_some() || !cursor.iter().all(|v| v.is_finite()) {
            return None;
        }
        let a = &self.protocol.args;
        let first = match a.first() {
            Some(Arg::Point(p)) => *p,
            _ => return None,
        };
        let pending = match (self.circle.mode, a.len()) {
            (CircleMode::CenterRadius, 1) => Arg::Number(
                self.circle
                    .size_mode
                    .value_from_radius(text::dist(first, cursor)),
            ),
            (CircleMode::TwoPoint, 1) | (CircleMode::ThreePoint, 2) => Arg::Point(cursor),
            (CircleMode::ThreePoint, 1) => return Some(vec![vec![first, cursor]]),
            _ => return None,
        };
        let mut probe = self.clone();
        probe.protocol.args.push(pending);
        let Ok(Payload::CreateCircle(c, r, [x, y], _)) = probe.circle() else {
            return Some(Vec::new());
        };
        let d = [c[0], c[1], c[2], x[0], x[1], x[2], y[0], y[1], y[2], r];
        let ring = sample(1, &d, crate::primitives::PREVIEW_SEGMENTS, 0)
            .ok()
            .and_then(|mut w| w.pop())
            .unwrap_or_default();
        let mut out = vec![ring];
        if self.circle.mode == CircleMode::CenterRadius {
            out.push(vec![first, cursor]);
        }
        Some(out)
    }

    fn cylinder_preview(&self, cursor: [f64; 3]) -> Vec<Vec<[f64; 3]>> {
        use narwhal_pure_core::preview_primitives::sample;
        const N: usize = crate::primitives::PREVIEW_SEGMENTS;
        let a = &self.protocol.args;
        let base =
            self.prims
                .preview_base(CommandId::Cylinder, &self.protocol, cursor, &self.cplane);
        let c = match (base, a.first()) {
            (Some(f), _) => f.center,
            (None, Some(Arg::Point(c))) => *c,
            _ => return Vec::new(),
        };
        let (x, y, z) = base.map_or((self.cplane.x, self.cplane.y, self.cplane.z), |f| {
            (f.xaxis, f.yaxis, f.zaxis)
        });
        let radius = match a.get(1) {
            _ if base.is_some() => base.map_or(0.0, |f| f.radius),
            Some(Arg::Number(v)) => self.prims.radius_from(*v),
            // A PICKED radius stays the picked one while the height follows the cursor
            // (Python's DISTANCE step holds it as its float; the commit reads it so too).
            Some(Arg::Point(p)) => self.prims.radius_from(text::dist(c, *p)),
            _ => text::dist(c, cursor),
        };
        let circle = |o: [f64; 3]| {
            let d = [o[0], o[1], o[2], x[0], x[1], x[2], y[0], y[1], y[2], radius];
            sample(1, &d, N, 0)
                .ok()
                .and_then(|mut r| r.pop())
                .unwrap_or_default()
        };
        let solved = base.is_some();
        let base = circle(c);
        if base.is_empty() {
            return Vec::new();
        }
        if a.len() == 1 && !solved {
            return vec![base, vec![c, cursor]];
        }
        let h = text::dist(c, cursor);
        if h <= 0.0 {
            return vec![base];
        }
        let top = circle([c[0] + z[0] * h, c[1] + z[1] * h, c[2] + z[2] * h]);
        // BothSides: the solid spans `-h..h`, so the preview's base is mirrored below.
        let base = if matches!(
            self.protocol.option_value("BothSides"),
            Some(Value::Bool(true))
        ) {
            circle([c[0] - z[0] * h, c[1] - z[1] * h, c[2] - z[2] * h])
        } else {
            base
        };
        let mut out = Vec::new();
        for i in [0, N / 4, N / 2, 3 * N / 4] {
            if let (Some(&b), Some(&t)) = (base.get(i), top.get(i)) {
                out.push(vec![b, t]);
            }
        }
        let mut wires = vec![base, top];
        wires.extend(out);
        wires
    }

    /// The host answers [`Self::primitive_wanted`] (AroundCurve, FitPoints), so Cylinder's
    /// construction modes run natively instead of handing off (`Unsupported`).
    pub fn enable_primitive_modes(&self) -> Self {
        let mut next = self.clone();
        next.prims.host_modes = true;
        next
    }

    /// The document data a primitive construction mode waits for (AroundCurve, FitPoints).
    pub fn primitive_wanted(&self) -> Option<crate::primitives::Wanted> {
        let c = self.command.filter(|c| crate::primitives::owns(*c))?;
        let _ = c;
        if self.state != State::Active {
            return None;
        }
        self.prims.wanted(&self.protocol)
    }

    /// The host's answer to [`Self::primitive_wanted`].
    pub fn feed_primitive_data(
        &self,
        request: u64,
        revision: u64,
        data: crate::primitives::Supplied,
        ctx: &Context,
    ) -> Result<(Self, Reply), Error> {
        self.admit(request, revision)?;
        let Some(c) = self.command.filter(|c| crate::primitives::owns(*c)) else {
            return Err(Error::Unsupported);
        };
        let mut next = Self {
            last_request: request,
            revision,
            ..self.clone()
        };
        let step = next
            .prims
            .supply(c, &mut next.protocol, data, &ctx.cplane, ctx.model_unit)?;
        Ok(next.after(request, step))
    }

    /// Arc / Ellipse / Polygon display-only previews at `cursor`, as `preview.py` draws
    /// them with the same pure_core sampler ops (`None`: not one of them, or a variant
    /// without one -- the host's rubber band then shows).
    fn curve_preview(&self, cursor: [f64; 3]) -> Option<Vec<Vec<[f64; 3]>>> {
        use narwhal_pure_core::preview_primitives::sample;
        const N: usize = crate::primitives::PREVIEW_SEGMENTS;
        let pts: Vec<[f64; 3]> = self
            .protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Point(p) => Some(*p),
                _ => None,
            })
            .collect();
        let first = *pts.first()?;
        let flat = |ps: &[[f64; 3]]| ps.iter().flatten().copied().collect::<Vec<f64>>();
        let rows = |op: u32, d: &[f64], n: usize, flags: u32| sample(op, d, n, flags).ok();
        match self.command? {
            // MEASURED preview.preview_arc, by route.
            CommandId::Arc => {
                use crate::arc::ArcFlow;
                Some(match (self.arc_flow, pts.len()) {
                    (_, 1) => vec![vec![first, cursor]],
                    (ArcFlow::Center | ArcFlow::CenterLength, 2) => {
                        let d = flat(&[first, pts[1], cursor, self.cplane.z]);
                        match rows(8, &d, N, 0).and_then(|mut r| r.pop()) {
                            None => Vec::new(),
                            Some(a) if a.len() == 2 => vec![vec![first, pts[1]]],
                            Some(a) => vec![a, vec![first, pts[1]], vec![first, cursor]],
                        }
                    }
                    (ArcFlow::Direction, 2) => vec![vec![first, pts[1]], vec![pts[1], cursor]],
                    (_, 2) => {
                        let d = flat(&[first, pts[1], cursor]);
                        match rows(7, &d, N, 0).and_then(|mut r| r.pop()) {
                            Some(a) if !a.is_empty() => vec![a],
                            _ => vec![vec![first, pts[1]], vec![pts[1], cursor]],
                        }
                    }
                    _ => return None,
                })
            }
            // OURS: Corner draws the ellipse the two corners make; Diameter+Vertical
            // the standing ellipse it makes -- exactly the result's axes.
            CommandId::Ellipse
                if matches!(
                    (self.ellipse_mode, pts.len()),
                    (ellipse::Mode::Corner, 1) | (ellipse::Mode::DiameterVertical, 2)
                ) =>
            {
                let mut args = self.protocol.args.clone();
                args.push(Arg::Point(cursor));
                let rubber = vec![*pts.last()?, cursor];
                Some(
                    match ellipse::build(self.ellipse_mode, &args, &self.cplane, false) {
                        Ok(g) if self.ellipse_mode == ellipse::Mode::Corner => {
                            vec![ellipse::sample(&g, N)]
                        }
                        Ok(g) => vec![ellipse::sample(&g, N), vec![first, pts[1]], rubber],
                        Err(_) => vec![rubber],
                    },
                )
            }
            // MEASURED preview._variant_preview: Diameter / FromFoci (op 11).
            CommandId::Ellipse
                if matches!(
                    self.ellipse_mode,
                    ellipse::Mode::Diameter
                        | ellipse::Mode::DiameterVertical
                        | ellipse::Mode::FromFoci
                ) =>
            {
                if pts.len() == 1 {
                    return Some(vec![vec![first, cursor]]);
                }
                let third = pts.get(2).copied().unwrap_or(cursor);
                let d = flat(&[first, pts[1], third, self.cplane.z]);
                let foci = u32::from(self.ellipse_mode == ellipse::Mode::FromFoci);
                rows(11, &d, N, foci)
            }
            // MEASURED preview.preview_ellipse (`picked_ellipse`, op 4): every other mode
            // (Default, Vertical, Corner) draws the picked ellipse.
            CommandId::Ellipse => {
                let axis = pts.get(1).copied().unwrap_or(first);
                let axis2 = pts.get(2).copied().unwrap_or(cursor);
                let n = pts.len().min(3);
                match n {
                    1 => Some(vec![vec![first, cursor]]),
                    2 => {
                        let d = flat(&[first, axis, axis2, cursor]);
                        let r = rows(4, &d, N, n as u32)?;
                        let ring = r.into_iter().next()?;
                        Some(if ring.len() == 2 {
                            vec![vec![first, axis], vec![first, cursor]]
                        } else {
                            vec![ring, vec![first, cursor]]
                        })
                    }
                    _ => None,
                }
            }
            // MEASURED preview._variant_preview: the Star (op 12; stage 1 the live
            // polygon, stage 2 the alternating radii), in CPlane-local coordinates.
            CommandId::Polygon if self.polygon.variant == crate::polygon::Variant::Star => {
                let outer = pts.get(1).copied().unwrap_or(cursor);
                let local = |p: [f64; 3]| self.cplane.from_world(p);
                let (c, o, q) = (local(first), local(outer), local(cursor));
                let d = [c[0], c[1], o[0], o[1], q[0], q[1]];
                let stage = if pts.len() == 1 { 1 } else { 2 };
                let sides = self.polygon.num_sides as usize;
                let r = rows(12, &d, sides, stage)?;
                Some(
                    r.into_iter()
                        .map(|row| {
                            row.into_iter()
                                .map(|p| self.cplane.to_world(p[0], p[1], p[2]))
                                .collect()
                        })
                        .collect(),
                )
            }
            // MEASURED preview.preview_polygon, Edge: op 13 solves the local frame from
            // the edge (its end the cursor until picked), op 3 draws it (Flip winds back).
            CommandId::Polygon if self.polygon.variant == crate::polygon::Variant::Edge => {
                let end = pts.get(1).copied().unwrap_or(cursor);
                let flip = matches!(self.protocol.option_value("Flip"), Some(Value::Bool(true)));
                let direction = if flip { -1.0 } else { 1.0 };
                let (a, b) = (self.cplane.from_world(first), self.cplane.from_world(end));
                let sides = self.polygon.num_sides as usize;
                let frame = rows(13, &[a[0], a[1], a[2], b[0], b[1], direction], sides, 0)?;
                let Some(f) = frame.first().filter(|f| f.len() == 2) else {
                    return Some(Vec::new());
                };
                let center = self.cplane.to_world(f[0][0], f[0][1], f[0][2]);
                let mut d = flat(&[center, self.cplane.x, self.cplane.y]);
                d.extend([f[1][0], f[1][1], direction]);
                rows(3, &d, sides, 1)
            }
            // MEASURED preview.preview_arraypolar: the angle-stage guide circle about the
            // centre through the cursor, and the centre-cursor line.
            CommandId::ArrayPolar => {
                let kinds: Vec<u8> = self
                    .protocol
                    .args
                    .iter()
                    .map(|a| u8::from(matches!(a, Arg::Point(_))))
                    .collect();
                let center = match self.protocol.args.get(1) {
                    Some(Arg::Point(p)) => *p,
                    _ => [0.0; 3],
                };
                narwhal_pure_core::preview_compute_arraypolar::compute_arraypolar_preview(
                    &kinds,
                    center,
                    cursor,
                    self.cplane.x,
                    self.cplane.y,
                    N,
                )
                .ok()
            }
            // MEASURED preview.preview_polygon: the centre variant, its corner at the
            // cursor (radius and phase in the CPlane), NumSides and Inscribed live.
            CommandId::Polygon if self.polygon.variant == crate::polygon::Variant::Center => {
                if pts.len() != 1 {
                    return None;
                }
                let (x, y) = (self.cplane.x, self.cplane.y);
                let v = sub(cursor, first);
                let (du, dv) = (dot(v, x), dot(v, y));
                let radius = narwhal_pure_core::detmath::DetMath::dhypot(du, dv);
                if !(radius.is_finite() && radius > 0.0) {
                    return Some(Vec::new());
                }
                let mut d = flat(&[first, x, y]);
                d.extend([
                    radius,
                    narwhal_pure_core::detmath::DetMath::datan2(dv, du),
                    1.0,
                ]);
                let sides = self.polygon.num_sides as usize;
                rows(3, &d, sides, u32::from(self.polygon.inscribed))
            }
            _ => None,
        }
    }

    /// MEASURED `preview.preview_array`: after the first cell corner, the cell rectangle
    /// from it to the cursor (pure_core op 6 in the CPlane, at the corner's height).
    fn array_cell_preview(&self, cursor: [f64; 3]) -> Option<Vec<Vec<[f64; 3]>>> {
        let snap = self.array.snapshot(&self.protocol);
        if snap.role != array::Role::OtherCorner || snap.flags & array::ARRAY_HAS_CORNER == 0 {
            return None;
        }
        let a = self.cplane.from_world(snap.corner);
        let b = self.cplane.from_world(cursor);
        let d = [a[0], a[1], a[2], b[0], b[1], a[2]];
        let r = narwhal_pure_core::preview_primitives::sample(6, &d, 0, 0).ok()?;
        Some(
            r.into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|p| self.cplane.to_world(p[0], p[1], p[2]))
                        .collect()
                })
                .collect(),
        )
    }

    /// `ArrayPolar` with `Rotate=No` at the accept step: the selection whose bounding-box
    /// centre the host must report ([`Self::set_array_polar_pivot`]); `None` otherwise.
    pub fn array_polar_pivot_wanted(&self) -> Option<Vec<String>> {
        if self.state != State::Active
            || self.command != Some(CommandId::ArrayPolar)
            || !self.array_polar.wants_pivot(&self.protocol)
        {
            return None;
        }
        Some(self.array_polar.snapshot(&self.protocol).names)
    }

    /// The current prompt, as the next reply would show it (after a host report such as
    /// `set_pipe_closed_rail` relabels a step).
    pub fn current_prompt(&self) -> String {
        self.reply(0, Transition::Prompt, None, false).prompt
    }

    /// `Pipe`: the host reports whether every selected rail is closed (one radius then).
    pub fn set_pipe_closed_rail(&mut self, closed: bool) {
        if self.command == Some(CommandId::Pipe) && self.state == State::Active {
            self.pipe.set_closed_rail(&mut self.protocol, closed);
        }
    }

    /// The selection's bounding-box centre for `ArrayPolar Rotate=No`.
    pub fn set_array_polar_pivot(&mut self, pivot: [f64; 3]) {
        if self.command == Some(CommandId::ArrayPolar) {
            self.array_polar.set_pivot(pivot);
        }
    }

    /// `ArrayPolar` at "Press Enter to accept" with `Preview=Yes`: the selection's names
    /// and every copy's row-major 3x4 transform (DOCUMENTED Preview); `None` elsewhere.
    pub fn array_polar_preview(&self) -> Option<(Vec<String>, Vec<array_polar::Rows3x4>)> {
        if self.state != State::Active
            || self.command != Some(CommandId::ArrayPolar)
            || self.protocol.has_pending_option()
            || !array_polar::ArrayPolarState::previews(&self.protocol)
        {
            return None;
        }
        match self
            .array_polar
            .payload(&self.protocol, self.cplane.z)
            .ok()?
        {
            Payload::CreateArrayPolar(r) => Some((r.names, r.transforms)),
            _ => None,
        }
    }

    /// `Array` at "Press Enter to accept": the selection's names and the copy offsets
    /// the preview draws them at (MEASURED `preview.preview_array`); `None` elsewhere.
    pub fn array_preview_offsets(&self) -> Option<(Vec<String>, Vec<[f64; 3]>)> {
        if self.state != State::Active || self.command != Some(CommandId::Array) {
            return None;
        }
        if !self.array.previews(&self.protocol) {
            return None;
        }
        let axes = [self.cplane.x, self.cplane.y, self.cplane.z];
        match self.array.payload(&self.protocol, axes).ok()? {
            Payload::CreateArray(r) => Some((r.names, r.offsets)),
            _ => None,
        }
    }

    /// A solid primitive's (or Cylinder's / Fillet Dynamic=Yes's) display-only wireframe at
    /// `cursor` (`None`: not one of them).
    pub fn primitive_preview(&self, cursor: [f64; 3]) -> Option<Vec<Vec<[f64; 3]>>> {
        self.dynamic_preview(Some(cursor))
    }

    /// `Offset SubCrv`: the curve, and the part once both places are picked, for the host to
    /// check ([`Self::answer_offset_part`]); `None` otherwise.
    pub fn offset_part_wanted(&self) -> Option<offset::PartWanted> {
        (self.state == State::Active && self.command == Some(CommandId::Offset))
            .then(|| self.offset.part_wanted(&self.protocol))
            .flatten()
    }

    /// The host's answer to [`Self::offset_part_wanted`]: `None` accepts, a refusal is shown
    /// and asks again.
    pub fn answer_offset_part(
        &self,
        request: u64,
        revision: u64,
        refusal: Option<String>,
    ) -> Result<(Self, Reply), Error> {
        self.admit(request, revision)?;
        if self.offset_part_wanted().is_none() {
            return Err(Error::Unsupported);
        }
        let mut next = Self {
            last_request: request,
            revision,
            ..self.clone()
        };
        let step = next.offset.answer_part(&mut next.protocol, refusal);
        Ok(next.after(request, step))
    }

    /// MEASURED preview.preview_offset: at "Side to offset" the request a click at
    /// `cursor` would make (display only; nothing is fed).
    pub fn offset_preview_request(&self, cursor: [f64; 3]) -> Option<offset::OffsetRequest> {
        if self.state != State::Active
            || self.command != Some(CommandId::Offset)
            || self.offset.picking()
            || self.protocol.step_index != offset::STEP_SIDE
            || self.protocol.pending_option().is_some()
        {
            return None;
        }
        let mut p = self.protocol.clone();
        p.args.truncate(offset::STEP_SIDE);
        p.args.push(Arg::Point(cursor));
        match self.offset.payload(&p, self.cplane.z).ok()? {
            Payload::CreateOffsetCurve(r) => Some(r),
            _ => None,
        }
    }

    /// The axis the current point step is constrained to, `(origin, unit direction)`, or
    /// `None` for the CPlane. MEASURED `Command.axis_constraint` + `ui.pick_point`: a
    /// HEIGHT/DISTANCE step measures along an axis, so the cursor (and the click) must be
    /// projected onto that axis, not flattened onto the CPlane -- in Perspective the CPlane
    /// is world XY, so a Box/Cylinder/Cone height or an extrusion distance was always 0.
    /// Covered: `HeightAxisMixin` (Box, Cylinder, Cone), Line/Move/Copy `Vertical`, and
    /// `_ExtrudeAxisMixin` / `ExtrudeSrfCmd` (the extrusion axis through the distance
    /// origin).
    pub fn axis_constraint(&self) -> Option<([f64; 3], [f64; 3])> {
        if self.state != State::Active || self.protocol.pending_option().is_some() {
            return None;
        }
        let z = self.cplane.z;
        let points: Vec<[f64; 3]> = self
            .protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Point(p) => Some(*p),
                _ => None,
            })
            .collect();
        let kind = self.protocol.current_kind();
        match self.command? {
            // BoxCmd: the HEIGHT prompt, through the last picked corner.
            // Its modes (#221) measure from their own last pick, along the base's normal.
            CommandId::Box | CommandId::MeshBox if self.protocol.step_index >= 2 => {
                match self.box_base {
                    Some(base) => Some((base.pick, base.frame.z)),
                    None => Some((*points.last()?, z)),
                }
            }
            CommandId::Box | CommandId::MeshBox => {
                self.rectangle.as_ref()?.upright_axis(&self.cplane)
            }
            // CylinderCmd "End of cylinder" / ConeCmd height: through the base point.
            CommandId::Cylinder | CommandId::Cone | CommandId::TruncatedCone | CommandId::Tube
                if self
                    .prims
                    .mode_height_axis(self.command?, &self.protocol, &self.cplane)
                    .is_some() =>
            {
                self.prims
                    .mode_height_axis(self.command?, &self.protocol, &self.cplane)
            }
            CommandId::Cylinder | CommandId::Cone | CommandId::TruncatedCone | CommandId::Tube => {
                let prompt = self.protocol.prompt();
                let end = [
                    "End of cylinder",
                    "End of cone",
                    "Top of truncated cone",
                    "End of tube",
                ];
                (!crate::primitives::free_direction(&self.protocol)
                    && end.iter().any(|e| prompt.starts_with(e)))
                .then_some((*points.first()?, z))
            }
            CommandId::Pyramid | CommandId::TruncatedPyramid => {
                self.prims.pyramid_axis(&self.protocol, &self.cplane)
            }
            // LineCmd Vertical: the end rides the CPlane normal through the start.
            CommandId::Line
                if matches!(self.line_mode, Some(LineMode::Vertical)) && points.len() == 1 =>
            {
                Some((points[0], z))
            }
            // MoveCmd Vertical: the last step, through the from point.
            CommandId::Move
                if self.protocol.active_mode() == Some("Vertical")
                    && kind == Some(StepKind::DistanceOrPoint) =>
            {
                Some((*points.last()?, z))
            }
            // MoveCmd Normal: the distance rides the captured surface normal.
            CommandId::Move if self.move_normal && self.protocol.args.len() == 3 => {
                match self.protocol.args.get(2)? {
                    Arg::Point(p) => Some((*p, self.move_normal_dir?)),
                    _ => None,
                }
            }
            CommandId::Rectangle | CommandId::Plane => {
                self.rectangle.as_ref()?.width_axis(&self.cplane)
            }
            CommandId::Copy if self.copy_vertical && kind == Some(StepKind::Point) => {
                Some((*points.first()?, z))
            }
            CommandId::ExtrudeCrv
            | CommandId::ExtrudeCrvTapered
            | CommandId::ExtrudeSrf
            | CommandId::Extrude
                if matches!(kind, Some(StepKind::Distance | StepKind::DistanceOrPoint)) =>
            {
                self.extrude.distance_axis(&self.protocol, self.normal)
            }
            _ => None,
        }
    }

    /// Display-only wireframe preview for an optional `cursor` (`None` when the cursor
    /// is outside a viewport, used by `Fillet Dynamic=Yes` before picking radius points).
    pub fn dynamic_preview(&self, cursor: Option<[f64; 3]>) -> Option<Vec<Vec<[f64; 3]>>> {
        if self.state != State::Active {
            return None;
        }
        if self.command == Some(CommandId::Fillet) {
            return self.corner.preview(&self.protocol, cursor);
        }
        let cursor = cursor?;
        if let Some(w) = self.curve_preview(cursor) {
            return Some(w);
        }
        if self.command == Some(CommandId::Array) {
            return self.array_cell_preview(cursor);
        }
        if self.command == Some(CommandId::Cylinder) {
            return Some(self.cylinder_preview(cursor));
        }
        if self.command == Some(CommandId::Circle) {
            if let Some(w) = self.circle_preview(cursor) {
                return Some(w);
            }
        }
        // #1140: Rectangle/Plane and Box draw the same polylines as `preview_curves`,
        // straight from the live cursor (display only; nothing is stored).
        match (self.command, &self.rectangle) {
            (Some(CommandId::Rectangle | CommandId::Plane), Some(rect)) => {
                return Some(rect.preview_polylines(cursor, &self.cplane));
            }
            (Some(CommandId::Box | CommandId::MeshBox), _)
                if cursor.iter().all(|v| v.is_finite()) =>
            {
                return Some(self.box_preview(cursor));
            }
            _ => {}
        }
        let c = self.command.filter(|c| crate::primitives::owns(*c))?;
        self.prims.preview(c, &self.protocol, cursor, &self.cplane)
    }

    pub fn preview_points(&self) -> Result<Vec<[f64; 3]>, Error> {
        if self.state == State::Finished {
            return Err(Error::Closed);
        }
        if self.command == Some(CommandId::Curvature) {
            return Ok(self.curvature.preview_points());
        }
        if self.command == Some(CommandId::Fillet) {
            return Ok(self.corner.preview_points());
        }
        let mut points: Vec<[f64; 3]> = self
            .protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Point(p) => Some(*p),
                _ => None,
            })
            .collect();
        // Copy's placed copies are collected TO points too (kept as vectors from FROM).
        if let (Some(CommandId::Copy), Some(&from)) = (self.command, points.first()) {
            points.extend(
                self.copies
                    .iter()
                    .map(|v| [from[0] + v[0], from[1] + v[1], from[2] + v[2]]),
            );
        }
        Ok(points)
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
            EffectKind::CreatePoint
                | EffectKind::CreateLine
                | EffectKind::CreateCircle
                | EffectKind::CreatePolygon
                | EffectKind::CreatePolygonPolyline
                | EffectKind::CreatePolyline
                | EffectKind::CreateBox
                | EffectKind::CreateCylinder
                | EffectKind::CreateSphere
                | EffectKind::CreateCone
                | EffectKind::CreateTorus
                | EffectKind::CreateEllipsoid
                | EffectKind::CreateTruncatedCone
                | EffectKind::CreatePyramid
                | EffectKind::CreateTruncatedPyramid
                | EffectKind::CreateTube
                | EffectKind::CreateArc
                | EffectKind::CreateEllipse
                | EffectKind::CreateLoft
                | EffectKind::CreateRectangle
                | EffectKind::CreatePlanarSurface
                | EffectKind::MarkCurvature
                | EffectKind::CreateMeshSphere
                | EffectKind::CreateMeshBox
                | EffectKind::CreateMeshEllipsoid
                | EffectKind::CreateMeshTruncatedCone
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
                        b.owner_name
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
                        b.owner_name
                    ),
                )
            }
            (_, Outcome::Applied { revision, text }) if pending.kind().is_boolean() => {
                // Boolean creation publishes at least one exact solid: revision must advance
                // and `text` is the created display names joined by ", ".
                if revision <= pending.base_revision
                    || !valid_text(text)
                    || text.is_empty()
                    || text.split(", ").any(str::is_empty)
                {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                (Transition::Done, format!("Created {text}"))
            }
            (_, Outcome::Applied { revision, text })
                if matches!(
                    pending.kind(),
                    EffectKind::CopyObjects
                        | EffectKind::CopyTransformed
                        | EffectKind::CopyRigidTransformed
                ) =>
            {
                let (names, sets) = match &pending.payload {
                    Payload::CopyObjects(names, vectors) => (names, vectors.len()),
                    Payload::CopyTransformed(names, ..)
                    | Payload::CopyRigidTransformed(names, _) => (names, 1),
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
                let message = match (pending.kind(), self.command) {
                    (EffectKind::CopyTransformed, Some(CommandId::Rotate)) => {
                        format!("Rotated {made} copy(ies): {text}")
                    }
                    (EffectKind::CopyRigidTransformed, _) => {
                        format!("Moved {made} copy(ies) rigidly: {text}")
                    }
                    (EffectKind::CopyTransformed, Some(CommandId::Mirror)) => {
                        format!("Mirrored {made} copy(ies): {text}")
                    }
                    (EffectKind::CopyTransformed, Some(CommandId::Rotate3D)) => {
                        format!("Rotated {made} copy(ies): {text}")
                    }
                    (
                        EffectKind::CopyTransformed,
                        Some(CommandId::Orient | CommandId::Orient3Pt),
                    ) => {
                        format!("Oriented {made} copy(ies): {text}")
                    }
                    (EffectKind::CopyTransformed, Some(c)) if c.is_scale_family() => {
                        format!("Scaled {made} copy(ies): {text}")
                    }
                    _ => format!("Created {made} copy(ies): {text}"),
                };
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateArray =>
            {
                let Payload::CreateArray(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let message = array::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateExtend =>
            {
                let Payload::CreateExtend(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let message = extend::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (
                Payload::CreateFilletCurves(request) | Payload::CreateChamferCurves(request),
                Outcome::Applied { revision, text },
            ) => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = fillet::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::CreateArcBlend(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = arc_blend::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::ConvertToSingleSpans(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = convert_to_single_spans::applied_message(request, text)
                    .ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::MakeNonPeriodic(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let message =
                    make_nonperiodic::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::MakeUniform(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let message =
                    make_uniform::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::MakePeriodic(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message =
                    make_periodic::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::TrimCurves(request), Outcome::Applied { revision, text }) => {
                // One pick's trim published: the session continues for the next pick.
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = next
                    .trim
                    .applied(&mut next.protocol, request, text)
                    .ok_or(Error::Malformed)?;
                next.revision = revision;
                next.state = State::Active;
                (Transition::Continue, message)
            }
            (Payload::TrimCurves(_), Outcome::Failed { revision, reason }) => {
                // Nothing changed; the host's refusal is the message and the picks go on.
                if revision != pending.base_revision || !valid_text(reason) || reason.is_empty() {
                    return Err(Error::Malformed);
                }
                next.trim.failed(&mut next.protocol);
                next.state = State::Active;
                (Transition::Continue, reason.to_owned())
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateSplit =>
            {
                let Payload::CreateSplit(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision || !split::changed(request, text) {
                    return Err(Error::Malformed);
                }
                let message = split::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::CreateSplit(request), Outcome::Failed { revision, reason }) => {
                // Nothing split: the host reports every object's outcome, nothing published.
                if revision != pending.base_revision || split::changed(request, reason) {
                    return Err(Error::Malformed);
                }
                let message = split::applied_message(request, reason).ok_or(Error::Malformed)?;
                (Transition::Failed, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateDivide =>
            {
                let Payload::CreateDivide(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let message = divide::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateArrayLinear =>
            {
                let Payload::CreateArrayLinear(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let message =
                    array_linear::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                next.array_linear.commit();
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateArrayPolar =>
            {
                let Payload::CreateArrayPolar(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision {
                    return Err(Error::Malformed);
                }
                let mut message =
                    array_polar::applied_message(request, text).ok_or(Error::Malformed)?;
                if self.command == Some(CommandId::Rotate) {
                    message = format!("Rotated {text} copy(ies)");
                }
                next.revision = revision;
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreateRevolve =>
            {
                let Payload::CreateRevolve(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = revolve::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::Curves(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = curve_cmds::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (Payload::Surface(request), Outcome::Applied { revision, text }) => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message =
                    surface_cmds::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                // ExtrudeSrf shares ExtrudeCrv's remembered distance (the next Enter default);
                // ToBoundary has none.
                if request.command == CommandId::ExtrudeSrf
                    && !request.flag(surface_cmds::SURFACE_TO_BOUNDARY)
                {
                    next.extrude.remember_distance(request.distance);
                }
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::CreatePipe =>
            {
                let Payload::CreatePipe(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = pipe::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::ExtrudeCrv =>
            {
                let Payload::ExtrudeCrv(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message = extrude::applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                next.extrude.acknowledge(request);
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text }) if pending.kind() == EffectKind::Extrude => {
                let Payload::Extrude(request) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                let message =
                    extrude::unified_applied_message(request, text).ok_or(Error::Malformed)?;
                next.revision = revision;
                next.extrude.remember_distance(request.distance);
                (Transition::Done, message)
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
                    | Payload::TransformObjects(names, ..)
                    | Payload::RigidTransformObjects(names, _) => names.len(),
                    _ => usize::MAX,
                };
                if changed > bound || revision < pending.base_revision {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let message = match (pending.kind(), self.command) {
                    (EffectKind::RigidTransformObjects, _) => {
                        format!("Moved {changed} object(s) rigidly")
                    }
                    // MEASURED `_TransformCmd._commit`: "<verb> <n> object(s)".
                    (_, Some(CommandId::Rotate)) => format!("Rotated {changed} object(s)"),
                    (_, Some(CommandId::Rotate3D)) => format!("Rotated {changed} object(s)"),
                    (_, Some(CommandId::Orient | CommandId::Orient3Pt)) => {
                        format!("Oriented {changed} object(s)")
                    }
                    (_, Some(c)) if c.is_scale_family() => format!("Scaled {changed} object(s)"),
                    (_, Some(CommandId::Mirror)) => format!("Mirrored {changed} object(s)"),
                    _ => mode_message(pending.kind(), changed),
                };
                (Transition::Done, message)
            }
            (_, Outcome::Applied { revision, text })
                if pending.kind() == EffectKind::EvaluateUVPt =>
            {
                let Payload::EvaluateUVPt(req) = &pending.payload else {
                    return Err(Error::Malformed);
                };
                let valid_rev = if req.create_point {
                    revision > pending.base_revision
                } else {
                    revision >= pending.base_revision
                };
                if !valid_rev || !valid_text(text) || (req.create_point && text.is_empty()) {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let message = if text.is_empty() {
                    "EvaluateUVPt completed".to_owned()
                } else {
                    text.to_owned()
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
                let message = match &pending.payload {
                    Payload::CreateCircle(_, radius, _, true) => {
                        // MEASURED `CircleCmd._vertical_circle_at`:
                        // f"Created {display_name} (vertical, r={_num(r)})".
                        format!("Created {text} (vertical, r={})", text::format_num(*radius))
                    }
                    Payload::CreateCircle(_, radius, _, false) => {
                        // MEASURED `CircleCmd.execute`: f"Created {name} (r={radius:g})".
                        format!("Created {text} (r={})", text::format_g(*radius))
                    }
                    Payload::CreatePrimitive(r) => r.created_message(text),
                    Payload::CreatePolygon { radius, sides, .. } => {
                        // MEASURED `PolygonCmd.execute`: f"Created {name} ({sides} sides, r={radius:g})".
                        format!(
                            "Created {text} ({sides} sides, r={})",
                            text::format_g(*radius)
                        )
                    }
                    Payload::CreatePolyline(points) => {
                        // MEASURED `PolylineCmd.execute`: f"Created {name} ({n} pts{', closed'})".
                        let closed = if crate::polyline::is_closed(points) {
                            ", closed"
                        } else {
                            ""
                        };
                        format!("Created {text} ({} pts{closed})", points.len())
                    }
                    Payload::CreatePolygonPolyline {
                        sides, star: true, ..
                    } => {
                        format!("Created {text} ({sides}-point star)")
                    }
                    Payload::CreatePolygonPolyline {
                        sides, star: false, ..
                    } => {
                        format!("Created {text} ({sides} sides, by edge)")
                    }
                    Payload::CreateEllipse(geom) => {
                        // MEASURED `EllipseCmd.execute`: f"Created {display_name} (a={la:g}, b={lb:g})".
                        let la = text::dist(geom.center, geom.axis1);
                        let lb = text::dist(geom.center, geom.axis2);
                        format!(
                            "Created {text} (a={}, b={})",
                            text::format_g(la),
                            text::format_g(lb)
                        )
                    }
                    Payload::CreateLoft {
                        names,
                        style,
                        closed,
                        start_point,
                        end_point,
                    } => {
                        // MEASURED `LoftCmd.execute`: f"Created {display_name} ({', '.join(tags)})".
                        let mut tags = vec![style.as_str().to_owned()];
                        if *closed {
                            tags.push("Closed".into());
                        }
                        let count = names.len();
                        tags.push(format!(
                            "{count} curve{}",
                            if count == 1 { "" } else { "s" }
                        ));
                        if start_point.is_some() || end_point.is_some() {
                            tags.push("Point".into());
                        }
                        format!("Created {text} ({})", tags.join(", "))
                    }
                    Payload::CreatePlanarSurface(c) => {
                        // MEASURED `PlaneCmd.execute`: f"Created {name} (planar surface,
                        // area {area:g})". The area of the exact rectangle is its two sides'
                        // product (the OCCT face measure the Python twin printed).
                        let area = text::dist(c[0], c[1]) * text::dist(c[1], c[2]);
                        format!(
                            "Created {text} (planar surface, area {})",
                            text::format_g(area)
                        )
                    }
                    Payload::CreateRectangle(_, Some(radius)) => {
                        // MEASURED `RectangleCmd.execute`: f"Created {name} (corners R{radius:g})".
                        format!("Created {text} (corners R{})", text::format_g(*radius))
                    }
                    Payload::MarkCurvature { report, .. } => {
                        next.curvature.completed = true;
                        format!("{report} (marked: {text})")
                    }
                    _ if creates => format!("Created {text}"),
                    _ => text.to_owned(),
                };
                (Transition::Done, message)
            }
            (Payload::JoinCurves(_), Outcome::Failed { revision, reason }) => {
                // MEASURED `JoinCmd.execute`: its refusals are complete sentences and every
                // input is kept (no partial join).
                if revision != pending.base_revision || !valid_text(reason) || reason.is_empty() {
                    return Err(Error::Malformed);
                }
                (Transition::Failed, reason.to_owned())
            }
            (Payload::CreateOffsetCurve(_), Outcome::Failed { revision, reason }) => {
                // MEASURED `OffsetCmd.execute`: its refusals are complete sentences.
                if revision != pending.base_revision || !valid_text(reason) || reason.is_empty() {
                    return Err(Error::Malformed);
                }
                (Transition::Failed, reason.to_owned())
            }
            (_, Outcome::Failed { revision, reason }) => {
                // No partial publication: a failed effect leaves the base revision.
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(Error::Malformed);
                }
                if pending.kind().is_boolean() {
                    let message = if reason.is_empty() {
                        "Boolean failed: the document refused the change -- nothing changed".into()
                    } else {
                        reason.to_owned()
                    };
                    (Transition::Failed, message)
                } else if !reason.is_empty()
                    && (matches!(pending.payload, Payload::Curves(_))
                        || matches!(&pending.payload, Payload::Surface(r)
                            if r.command == CommandId::EdgeSrf))
                {
                    // EdgeSrf's host checks (MEASURED commands.py EdgeSrfCmd.execute:
                    // "EdgeSrf: only curves can be edges (Box1)") answer verbatim too.
                    // MEASURED: the Python curve commands answer their refusal verbatim.
                    (Transition::Failed, reason.to_owned())
                } else {
                    let reason = if reason.is_empty() {
                        "the document refused the change"
                    } else {
                        reason
                    };
                    (Transition::Failed, format!("Error: {reason}"))
                }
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
                | Self::RigidTransformObjects
        )
    }

    /// The exact Boolean command effects (#228).
    pub fn is_boolean(self) -> bool {
        matches!(
            self,
            Self::BooleanUnion | Self::BooleanDifference | Self::BooleanIntersection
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

/// MEASURED `RectangleCmd._cursor_sign`: +1 / -1 depending on which side of `c1` the
/// live cursor lies along `axis` (with no cursor, +1).
fn cursor_sign(cursor: Option<[f64; 3]>, c1: [f64; 3], axis: [f64; 3]) -> f64 {
    let Some(cursor) = cursor else {
        return 1.0;
    };
    if dot(sub(cursor, c1), axis) < -1e-9 {
        -1.0
    } else {
        1.0
    }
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
    let (c, s) = (angle.dcos(), angle.dsin());
    let k = 1.0 - c;
    [
        [c + x * x * k, x * y * k - z * s, x * z * k + y * s],
        [y * x * k + z * s, c + y * y * k, y * z * k - x * s],
        [z * x * k - y * s, z * y * k + x * s, c + z * z * k],
    ]
}

/// `commands._align_m3`: the rotation taking unit `a` onto unit `b` (about a x b; any
/// perpendicular when they are opposite).
fn align_m3(a: [f64; 3], b: [f64; 3]) -> [[f64; 3]; 3] {
    let axis = cross(a, b);
    let s = dot(axis, axis).sqrt();
    let c = dot(a, b).clamp(-1.0, 1.0);
    if s <= 1e-15 {
        if c > 0.0 {
            return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        }
        let seed = if a[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let perp = normalize_cplane(cross(a, seed)).unwrap_or([0.0, 0.0, 1.0]);
        return rotation(perp, std::f64::consts::PI);
    }
    rotation([axis[0] / s, axis[1] / s, axis[2] / s], s.datan2(c))
}

/// `x -> t1 + m3 (x - r1)` as COLUMNS (`_compose_translation(_affine(m3, r1), t1 - r1)`).
fn affine_to(m3: [[f64; 3]; 3], r1: [f64; 3], t1: [f64; 3]) -> [[f64; 3]; 4] {
    let mut m = affine(m3, r1);
    for i in 0..3 {
        m[3][i] += t1[i] - r1[i];
    }
    m
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(b, a);
    dot(d, d).sqrt()
}

/// `OrientCmd._compute` / `Orient3PtCmd._compute` over the picked points (references then
/// targets). `Ok(None)`: not enough points yet (or, live, nothing to show).
fn orient_matrix(
    command: CommandId,
    pts: &[[f64; 3]],
    scale: Option<&Value>,
    live: bool,
) -> Result<Option<[[f64; 3]; 4]>, String> {
    if command == CommandId::Orient {
        if pts.len() < 4 {
            return Ok(None);
        }
        let (r1, r2, t1, t2) = (pts[0], pts[1], pts[2], pts[3]);
        let (Some(a), Some(b)) = (normalize_cplane(sub(r2, r1)), normalize_cplane(sub(t2, t1)))
        else {
            return if live {
                Ok(None)
            } else {
                Err("two reference (or target) points coincide".into())
            };
        };
        let mut m3 = align_m3(a, b);
        let mode = match scale {
            Some(Value::Text(t)) => t.as_str(),
            _ => "No",
        };
        if mode != "No" {
            let f = distance(t1, t2) / distance(r1, r2);
            let s: [[f64; 3]; 3] = if mode.eq_ignore_ascii_case("3D") {
                [[f, 0.0, 0.0], [0.0, f, 0.0], [0.0, 0.0, f]]
            } else {
                let mut s = [[0.0; 3]; 3];
                for (r, row) in s.iter_mut().enumerate() {
                    for (c, v) in row.iter_mut().enumerate() {
                        *v = (if r == c { 1.0 } else { 0.0 }) + (f - 1.0) * b[r] * b[c];
                    }
                }
                s
            };
            let mut out = [[0.0; 3]; 3];
            for r in 0..3 {
                for c in 0..3 {
                    out[r][c] = (0..3).map(|k| s[r][k] * m3[k][c]).sum();
                }
            }
            m3 = out;
        }
        return Ok(Some(affine_to(m3, r1, t1)));
    }
    if pts.len() < 4 {
        return Ok(None);
    }
    let (r1, r2, r3, t1) = (pts[0], pts[1], pts[2], pts[3]);
    if pts.len() == 4 {
        return Ok(live.then(|| {
            let d = sub(t1, r1);
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], d]
        }));
    }
    if pts.len() == 5 {
        if !live {
            return Ok(None);
        }
        let (Some(a), Some(b)) = (
            normalize_cplane(sub(r2, r1)),
            normalize_cplane(sub(pts[4], t1)),
        ) else {
            return Ok(None);
        };
        return Ok(Some(affine_to(align_m3(a, b), r1, t1)));
    }
    let frame = |o: [f64; 3], p: [f64; 3], q: [f64; 3]| {
        let x = normalize_cplane(sub(p, o))?;
        let z = normalize_cplane(cross(x, sub(q, o)))?;
        Some([x, cross(z, x), z])
    };
    let (Some(fr), Some(ft)) = (frame(r1, r2, r3), frame(t1, pts[4], pts[5])) else {
        return if live {
            Ok(None)
        } else {
            Err("three reference (or target) points are in a line".into())
        };
    };
    let mut m3 = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            m3[r][c] = (0..3).map(|k| ft[k][r] * fr[k][c]).sum();
        }
    }
    if matches!(scale, Some(Value::Bool(true))) {
        let f = distance(t1, pts[4]) / distance(r1, r2);
        m3 = m3.map(|row| row.map(|v| v * f));
    }
    Ok(Some(affine_to(m3, r1, t1)))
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

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < 1e-9 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// `cplane.normalize`: unit vector, or `None` when length < 1e-9 (or non-finite).
fn normalize_cplane(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).dpowf(0.5);
    if !length.is_finite() || length < 1e-9 {
        return None;
    }
    let u = [v[0] / length, v[1] / length, v[2] / length];
    u.iter().all(|c| c.is_finite()).then_some(u)
}

pub const LINE_MODE_PLAIN: u32 = 0;
pub const LINE_MODE_VERTICAL: u32 = 1;
pub const LINE_MODE_ANGLED: u32 = 2;
pub const LINE_MODE_FOUR_POINT: u32 = 3;
pub const LINE_MODE_BISECTOR: u32 = 4;

pub const LINE_FLAG_BOTH_SIDES: u32 = 1 << 0;
pub const LINE_FLAG_HAS_AXIS: u32 = 1 << 1;

pub const LINE_ARG_NONE: u32 = 0;
pub const LINE_ARG_POINT: u32 = 1;
pub const LINE_ARG_NUMBER: u32 = 2;

/// Snapshot of live `Line` session state for host preview and axis-constraint glue (#219).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineStateSnapshot {
    pub step_index: u32,
    pub pending_option: u32,
    pub mode: u32,
    pub flags: u32,
    pub arg_count: u32,
    pub arg_kinds: [u32; 4],
    pub args: [[f64; 3]; 4],
    pub axis_origin: [f64; 3],
    pub axis_dir: [f64; 3],
}

/// MEASURED `LineCmd.on_mode`: the Line modes that need a host curve/surface query,
/// refused with `Unsupported` before the start point so the host runs its compatibility
/// path. Vertical, Angled, FourPoint and Bisector run natively (#219).
pub const LINE_HOST_MODES: [&str; 4] = ["Normal", "Perpendicular", "Tangent", "Extension"];

/// Native `Line` construction modes (#219): pure point arithmetic, ported from
/// `commands.py` `LineCmd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineMode {
    Vertical,
    Angled,
    FourPoint,
    Bisector,
}

enum LineModeChoice {
    Native(LineMode),
    Host(&'static str),
}

impl LineMode {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "Vertical" => Some(Self::Vertical),
            "Angled" => Some(Self::Angled),
            "FourPoint" => Some(Self::FourPoint),
            "Bisector" => Some(Self::Bisector),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Vertical => "Vertical",
            Self::Angled => "Angled",
            Self::FourPoint => "FourPoint",
            Self::Bisector => "Bisector",
        }
    }

    /// MEASURED `LineCmd._MODE_STEPS` + `_parse_distance` (the last step takes
    /// a typed length or a picked point projected onto the mode's direction).
    fn steps(self) -> Vec<(String, StepKind)> {
        match self {
            Self::Vertical => vec![
                ("Start of line:".into(), StepKind::Point),
                ("End of line:".into(), StepKind::DistanceOrPoint),
            ],
            Self::Angled => vec![
                ("Start of base line:".into(), StepKind::Point),
                ("End of base line:".into(), StepKind::Point),
                ("Pivot angle:".into(), StepKind::Number),
                ("End of line:".into(), StepKind::DistanceOrPoint),
            ],
            Self::FourPoint => vec![
                ("Start of base line:".into(), StepKind::Point),
                ("End of base line:".into(), StepKind::Point),
                ("Start of line:".into(), StepKind::Point),
                ("End of line:".into(), StepKind::DistanceOrPoint),
            ],
            Self::Bisector => vec![
                ("Start of bisector line:".into(), StepKind::Point),
                ("Start of angle to bisect:".into(), StepKind::Point),
                ("End of angle to bisect:".into(), StepKind::Point),
                ("End of line:".into(), StepKind::DistanceOrPoint),
            ],
        }
    }

    /// MEASURED `LineCmd.on_mode`: Vertical announces itself; the others are silent.
    fn switch_message(self) -> Option<&'static str> {
        match self {
            Self::Vertical => {
                Some("Line: Vertical mode -- pick the start, then the end or a length.")
            }
            Self::Angled | Self::FourPoint | Self::Bisector => None,
        }
    }
}

/// MEASURED `CircleCmd`: the options the host performs (its compatibility path) at any
/// step: Deformable (Python stores it and still draws the exact circle), and the
/// document-dependent AroundCurve, FitPoints and Tangent constructions. `Orientation` is
/// handed off at the plain Radius step only. Diameter, Circumference, Area, 2Point, 3Point
/// and Vertical run natively (#220).
pub const CIRCLE_HOST_OPTIONS: [&str; 4] = ["Deformable", "AroundCurve", "FitPoints", "Tangent"];

// FilletEdge / ChamferEdge option positions in their shared descriptor (#232).
const BEVEL_OPT_SHOW: usize = 0;
const BEVEL_OPT_SIZE: usize = 1;
const BEVEL_OPT_CHAIN: usize = 2;
const BEVEL_OPT_AUTO_CHAIN: usize = 3;
const BEVEL_OPT_CONTINUITY: usize = 4;
const BEVEL_OPT_DIRECTION: usize = 5;
const BEVEL_OPT_ANGLE: usize = 6;
const BEVEL_OPT_GAP: usize = 7;
const BEVEL_OPT_FACE: usize = 8;
const BEVEL_OPT_PREVIOUS: usize = 9;
const BEVEL_OPT_PREVIEW: usize = 10;
const BEVEL_OPT_EDIT: usize = 11;
const BEVEL_OPT_TRIM: usize = 12;
const BEVEL_OPT_HISTORY: usize = 13;
const BEVEL_OPT_SELECT_EDGES: usize = 14;
const BEVEL_OPT_ADD_HANDLE: usize = 15;
const BEVEL_OPT_COPY_HANDLE: usize = 16;
const BEVEL_OPT_SET_ALL: usize = 17;
const BEVEL_OPT_LINK_HANDLES: usize = 18;
const BEVEL_OPT_RAIL_TYPE: usize = 19;
const BEVEL_OPT_FROM_TWO_POINTS: usize = 20;
const BEVEL_CONTINUITIES: [&str; 3] = ["Position", "Tangency", "Curvature"];
const BEVEL_DIRECTIONS: [&str; 3] = ["Forward", "Backward", "Both"];

/// `NC_BEVEL_OP_*`: the typed host operations a bevel session takes as `INPUT_POINT`
/// `[edge_id, op, value]`; operations from `END_QUERY` on name no edge (`edge_id` 0).
pub const BEVEL_OP_REMOVE: i32 = -1;
pub const BEVEL_OP_ADD: i32 = 1;
pub const BEVEL_OP_SET_BOTH: i32 = 2;
pub const BEVEL_OP_SET_START: i32 = 3;
pub const BEVEL_OP_SET_END: i32 = 4;
pub const BEVEL_OP_RESTORE_START: i32 = 5;
pub const BEVEL_OP_RESTORE_END: i32 = 6;
pub const BEVEL_OP_END_QUERY: i32 = 7;
pub const BEVEL_OP_BEGIN_EDIT: i32 = 8;
pub const BEVEL_OP_COMMIT_EDIT: i32 = 9;
pub const BEVEL_OP_DOCUMENT_ANGLE: i32 = 10;
pub const BEVEL_OP_DOCUMENT_GAP: i32 = 11;

pub const BEVEL_EFFECT_TRIM_AND_JOIN: u32 = 1;
pub const BEVEL_EFFECT_REPLACE_INPUT: u32 = 2;
pub const BEVEL_EFFECT_REMEMBER_SELECTION: u32 = 4;

pub const BEVEL_STATE_SHOW: u32 = 1;
pub const BEVEL_STATE_PREVIEW: u32 = 2;
pub const BEVEL_STATE_TRIM_AND_JOIN: u32 = 4;
pub const BEVEL_STATE_AUTO_CHAIN: u32 = 8;
pub const BEVEL_STATE_EDITING: u32 = 16;
pub const BEVEL_STATE_CHAIN_OPEN: u32 = 32;
pub const BEVEL_STATE_HAS_ANGLE: u32 = 64;
pub const BEVEL_STATE_HAS_GAP: u32 = 128;

/// Snapshot of a live FilletEdge / ChamferEdge session (#232).
#[derive(Clone, Debug, PartialEq)]
pub struct BevelStateSnapshot {
    pub phase: u32,
    pub pick: u32,
    pub pending_option: u32,
    pub flags: u32,
    pub continuity: u32,
    pub direction: u32,
    pub next_size: f64,
    pub angle_tolerance: f64,
    pub gap_tolerance: f64,
    /// `[edge_id, r0, r1]` in pick order, as the effect carries them.
    pub edges: Vec<[f64; 3]>,
}

fn stay(message: String) -> Step {
    Step::stay((!message.is_empty()).then_some(message))
}

fn edge_count_text(count: usize) -> String {
    format!("{count} edge(s) selected -- press Enter when done")
}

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
    Refused(String),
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

/// A transform matrix (columns), its defining points, and a Scale-family factor.
type TransformAndFactor = ([[f64; 3]; 4], Vec<[f64; 3]>, Option<f64>);

/// A completed session's command and sticky option values.
pub type StickyUpdate = (CommandId, Vec<(&'static str, Value)>);

/// Sticky option values per command for one app session: a new session starts from them
/// (`seed`), and only a session that completes (`Done`) writes them back (`record`); Esc,
/// a refusal or a failed effect never does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StickyStore {
    values: Vec<(CommandId, &'static str, Value)>,
}

impl StickyStore {
    pub const fn new() -> Self {
        Self { values: Vec::new() }
    }

    /// `session` and its first `reply`, started from the remembered values.
    pub fn seed(&self, session: Session, reply: Reply) -> (Session, Reply) {
        let Some(command) = session.command() else {
            return (session, reply);
        };
        let remembered: Vec<_> = self
            .values
            .iter()
            .filter(|(c, _, _)| *c == command)
            .map(|(_, n, v)| (*n, v.clone()))
            .collect();
        session.seed_sticky(reply, &remembered)
    }

    /// What to remember of `session` after `reply` (`record`): a completed session, or any
    /// reply of a command whose options stick as soon as they are typed.
    pub fn completed(session: &Session, reply: &Reply) -> Option<StickyUpdate> {
        match (reply.transition, session.command()) {
            (Transition::Done, Some(command)) => Some((command, session.sticky_values())),
            // MEASURED `FilletCmd` / `ChamferCmd`: a typed radius or distances is remembered as
            // soon as it is typed, even when the command is then cancelled.
            (_, Some(command @ (CommandId::Fillet | CommandId::Chamfer))) => {
                Some((command, session.sticky_values()))
            }
            _ => None,
        }
    }

    /// Remember a completed session's sticky values.
    pub fn record(&mut self, update: Option<StickyUpdate>) {
        let Some((command, values)) = update else {
            return;
        };
        for (name, value) in values {
            self.values.retain(|(c, n, _)| (*c, *n) != (command, name));
            self.values.push((command, name, value));
        }
    }
}

#[cfg(test)]
mod orient_tests {
    use super::*;

    /// ROWS of the Python matrix -> COLUMNS as `orient_matrix` returns them.
    fn columns(rows: [[f64; 4]; 3]) -> [[f64; 3]; 4] {
        let mut c = [[0.0; 3]; 4];
        for (r, row) in rows.iter().enumerate() {
            for (k, v) in row.iter().enumerate() {
                c[k][r] = *v;
            }
        }
        c
    }

    fn close(a: [[f64; 3]; 4], b: [[f64; 3]; 4]) {
        for k in 0..4 {
            for r in 0..3 {
                assert!((a[k][r] - b[k][r]).abs() < 1e-12, "{a:?} != {b:?}");
            }
        }
    }

    /// Orient / Orient3Pt matrices equal the Python commands' `_compute` (OrientCmd and
    /// Orient3PtCmd with commands._align_m3 / _directional_scale_m3, evaluated in CPython).
    #[test]
    fn orient_matrices_match_python() {
        let pts = [[1.0, 2.0, 3.0], [4.0, 6.0, 3.0], [0.0; 3], [0.0, 0.0, 10.0]];
        let cases = [
            (
                "No",
                [
                    [0.64, -0.48, -0.6, 2.12],
                    [-0.48, 0.36, -0.8, 2.16],
                    [0.6, 0.8, 0.0, -2.2],
                ],
            ),
            (
                "1D",
                [
                    [0.64, -0.48, -0.6, 2.12],
                    [-0.48, 0.36, -0.8, 2.16],
                    [1.2, 1.6, 0.0, -4.4],
                ],
            ),
            (
                "3D",
                [
                    [1.28, -0.96, -1.2, 4.24],
                    [-0.96, 0.72, -1.6, 4.32],
                    [1.2, 1.6, 0.0, -4.4],
                ],
            ),
        ];
        for (mode, rows) in cases {
            let v = Value::Text(mode.into());
            let m = orient_matrix(CommandId::Orient, &pts, Some(&v), false)
                .unwrap()
                .unwrap();
            close(m, columns(rows));
        }
        let p3 = [
            [0.0; 3],
            [2.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
            [5.0, 5.0, 5.0],
            [5.0, 5.0, 9.0],
            [5.0, 7.0, 5.0],
        ];
        let m = orient_matrix(CommandId::Orient3Pt, &p3, Some(&Value::Bool(true)), false)
            .unwrap()
            .unwrap();
        close(
            m,
            columns([
                [0.0, 0.0, -2.0, 5.0],
                [0.0, 2.0, 0.0, 5.0],
                [2.0, 0.0, 0.0, 5.0],
            ]),
        );
        assert_eq!(
            orient_matrix(CommandId::Orient, &[[0.0; 3]; 4], None, false),
            Err("two reference (or target) points coincide".into())
        );
        // Live: Orient3Pt previews a translation at the 4th point.
        assert_eq!(
            orient_matrix(CommandId::Orient3Pt, &p3[..4], None, true)
                .unwrap()
                .unwrap()[3],
            [5.0, 5.0, 5.0]
        );
    }
}
