//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 native command-session and typed packet foundation for `Helix` and
//! `Spiral` (#694).
//!
//! Public source authority: `narwhal3d/commands.py` (`_CoilCmd`, `HelixCmd`,
//! `SpiralCmd`, `_StickySizeMixin`) and reference command documentation
//! (`commands/helix.htm`, `commands/spiral.htm`).
//!
//! # Scope and Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** local to
//! `command_core`. It reuses `command_core::protocol` descriptors/matching,
//! `command_core::text` parsing/formatting, and `narwhal_pure_core::coil`
//! cubic NURBS planning, and implements a version=1 / size-tagged claimable
//! packet (`PacketV1`) with capacity-preserving serialization, strict
//! revision/identity/capability preflight, and single-record Undo boundaries
//! via `HistoryIntent`.
//!
//! It does **not** allocate a production `CommandId`, alter `catalog::NATIVE` /
//! `Executor::Native`, add `#[no_mangle]` exports to `application_core`, or
//! retire the retained Python `_CoilCmd` / `HelixCmd` / `SpiralCmd` path.
//! Production activation remains pending exact SDK NURBS curve-writer
//! qualification and actual-host Undo/reload verification.
//!
//! # MEASURED vs OURS
//!
//! - **MEASURED** (`narwhal3d/commands.py`):
//!   - Shared options: `Vertical`, `AroundCurve`, `Diameter/Radius` (`Radius`
//!     default), `Mode`, `Turns` (default `10.0`), `Pitch` (default `1.0`),
//!     `ReverseTwist`; `Spiral` prepends `Flat`.
//!   - `Turns` / `Pitch` precedence: whichever valid positive value was set most
//!     recently takes precedence; `Turns <= 0` restores the previous value,
//!     re-opens the `Turns` prompt, and reports `"Number must be bigger than or
//!     equal to 1.49012e-08"`.
//!   - `Helix` typed `Vertical` axis lock at step 1 (`"End of axis:"`): a typed
//!     number stays on that prompt with zero effects until bare Enter commits it.
//!   - `Helix` and `Spiral` typed first-radius lock: a typed number at the first
//!     radius step stays on that prompt with zero effects until bare Enter or a
//!     radial point pick commits it; `Spiral` second radius completes immediately.
//!   - `Spiral` `Flat` mode refuses `AroundCurve` immediately and refuses
//!     `Pitch` precedence at build time with zero objects created; `AroundCurve`
//!     and `Vertical` are mutually exclusive.
//!   - `Helix` non-vertical coincident axis endpoints return silently without
//!     creating an object; zero-length `Vertical` or `Spiral` axes refuse.
//! - **OURS**:
//!   - V1 versioned/size-tagged packet schema (`PacketHeaderC`,
//!     `InputOperandRecordC`, `ClaimRequestC`), bounded limits, explicit
//!     `DisplayProxyOnly` / `NoNurbsForm` / `MissingOrStale` spine refusals,
//!     and `UndoStep` session-local rollback before acknowledgement.

use crate::controller::Step as ControllerStep;
use crate::protocol::{
    strip, Arg, CPlane, Context as ProtocolContext, Descriptor, OptionEvent, OptionKind,
    OptionSpec, Protocol, StepKind, Value,
};
use crate::text;
use std::mem::size_of;
use std::sync::{Arc, OnceLock};

/// Required V1 schema version across all inputs, events, packets, plans, and steps.
pub const SCHEMA_VERSION: u32 = 1;

/// Family discriminator (`"COI1"` ASCII tag) for `coil_command_v1` packets.
pub const FAMILY_COIL_COMMAND_V1: u32 = 0x434F_4931;

/// Operation discriminator for `Helix`.
pub const OP_HELIX_V1: u32 = 1;

/// Operation discriminator for `Spiral`.
pub const OP_SPIRAL_V1: u32 = 2;

/// Precedence tag: `Turns` drives turn count and derives pitch.
pub const PRECEDENCE_TAG_TURNS: u32 = 1;

/// Precedence tag: `Pitch` drives turn count from axis/spine length.
pub const PRECEDENCE_TAG_PITCH: u32 = 2;

/// Size interpretation tag: entered value is a radius.
pub const SIZE_MODE_TAG_RADIUS: u32 = 1;

/// Size interpretation tag: entered value is a diameter (radius = value / 2).
pub const SIZE_MODE_TAG_DIAMETER: u32 = 2;

/// Axis/definition tag: straight 3D axis (`start` to `end`).
pub const DEFINITION_TAG_STRAIGHT: u32 = 1;

/// Axis/definition tag: rotation-minimizing coil around a NURBS spine curve.
pub const DEFINITION_TAG_AROUND_CURVE: u32 = 2;

/// Option flag bit: reverse coil winding direction.
pub const OPTION_FLAG_REVERSE_TWIST: u32 = 1 << 0;

/// Option flag bit: straight axis is perpendicular to active CPlane.
pub const OPTION_FLAG_VERTICAL: u32 = 1 << 1;

/// Option flag bit: coil winds around a selected NURBS spine curve.
pub const OPTION_FLAG_AROUND_CURVE: u32 = 1 << 2;

/// Option flag bit: planar spiral in the axis-start plane (`pitch = 0`).
pub const OPTION_FLAG_FLAT: u32 = 1 << 3;

const OPTION_FLAGS_MASK: u32 =
    OPTION_FLAG_REVERSE_TWIST | OPTION_FLAG_VERTICAL | OPTION_FLAG_AROUND_CURVE | OPTION_FLAG_FLAT;

/// MEASURED (`narwhal3d/commands.py::_CoilCmd.DEFAULT_TURNS`): initial turn count.
pub const DEFAULT_TURNS: f64 = 10.0;

/// MEASURED (`narwhal3d/commands.py::_CoilCmd.options`): initial pitch.
pub const DEFAULT_PITCH: f64 = 1.0;

/// MEASURED (`HelixCmd._sticky_defaults`, `SpiralCmd._sticky_defaults`): initial radius 0.
pub const DEFAULT_RADIUS0: f64 = 1.0;

/// MEASURED (`SpiralCmd._sticky_defaults`): initial second radius display default.
pub const DEFAULT_RADIUS1: f64 = 0.0;

/// MEASURED (`narwhal3d/native_coil.py`): default NURBS fitting tolerance.
pub const DEFAULT_TOLERANCE: f64 = 0.01;

/// MEASURED (`narwhal3d/native_coil.py::MAX_TURNS`): maximum supported coil turns.
pub const MAX_TURNS: f64 = 1_000.0;

/// MEASURED (`narwhal3d/commands.py`): degenerate axis length threshold.
pub const AXIS_EPSILON: f64 = 1.0e-12;

/// MEASURED (`narwhal3d/commands.py`): minimum radial projection squared norm.
const RADIAL_PROJ_EPSILON_SQ: f64 = 1.0e-20;

/// OURS V1 bound: maximum UTF-8 byte length for any individual text field.
pub const MAX_TEXT_BYTES: usize = 16_384;

/// OURS V1 bound: maximum spine control points accepted in `AroundCurve`.
pub const MAX_SPINE_CVS: usize = 65_536;

/// OURS V1 bound: maximum spine knots accepted in `AroundCurve`.
pub const MAX_SPINE_KNOTS: usize = MAX_SPINE_CVS + 64;

/// OURS V1 bound: maximum planned cubic NURBS poles in one packet.
pub const MAX_PLANNED_POLES: usize = 524_288;

/// OURS V1 bound: maximum planned cubic NURBS knots in one packet.
pub const MAX_PLANNED_KNOTS: usize = 524_288;

/// OURS V1 bound: maximum operand records in one packet.
pub const MAX_OPERANDS: usize = 16;

/// OURS V1 bound: maximum known spine candidates in `Input`.
pub const MAX_KNOWN_SPINES: usize = 65_536;

/// OURS V1 bound: maximum serialized wire packet byte length (32 MiB).
pub const MAX_PACKET_BYTES: usize = 33_554_432;

const MAX_SPANS_PER_TURN: usize = 96;
const PURE_CORE_ERR_INPUT: i32 = -2;
const PURE_CORE_ERR_SIZE: i32 = -3;
const PURE_CORE_ERR_TOLERANCE: i32 = -4;

const NIL_ID: [u8; 16] = [0u8; 16];

/// Stable 16-byte object identifier (non-nil).
pub type ObjectId = [u8; 16];

/// Stable 16-byte document identifier (non-nil).
pub type DocumentId = [u8; 16];

/// 3D point or vector `[x, y, z]`.
pub type Point3 = [f64; 3];

/// C-ABI status codes aligned with `command_core` root constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum AbiStatus {
    Ok = crate::OK,
    Malformed = crate::MALFORMED,
    VersionMismatch = crate::VERSION_MISMATCH,
    Capacity = crate::CAPACITY,
    Stale = crate::STALE,
    Busy = crate::BUSY,
    Failed = crate::FAILED,
    Closed = crate::CLOSED,
    Duplicate = crate::DUPLICATE,
    OutOfOrder = crate::OUT_OF_ORDER,
    Unsupported = crate::UNSUPPORTED,
    Limit = crate::LIMIT,
}

/// Shared coil command family operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum CoilOperation {
    Helix = OP_HELIX_V1,
    Spiral = OP_SPIRAL_V1,
}

impl CoilOperation {
    /// Canonical command name (`narwhal3d/commands.py`).
    pub const fn command_name(self) -> &'static str {
        match self {
            Self::Helix => "Helix",
            Self::Spiral => "Spiral",
        }
    }

    /// Canonical command description (`narwhal3d/commands.py`).
    pub const fn description(self) -> &'static str {
        match self {
            Self::Helix => "Draw a helical NURBS curve from an axis and radius.",
            Self::Spiral => "Draw a variable-radius spiral NURBS curve.",
        }
    }

    /// Family operation discriminator.
    pub const fn op_discriminator(self) -> u32 {
        self as u32
    }

    /// Parses a raw discriminator into `CoilOperation`.
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            OP_HELIX_V1 => Some(Self::Helix),
            OP_SPIRAL_V1 => Some(Self::Spiral),
            _ => None,
        }
    }

    /// Base step list (`narwhal3d/commands.py::HelixCmd` / `SpiralCmd`).
    pub fn base_steps(self) -> Vec<(String, StepKind)> {
        match self {
            Self::Helix => vec![
                ("Start of axis:".into(), StepKind::Point),
                ("End of axis:".into(), StepKind::Point),
                ("Radius and start point:".into(), StepKind::Distance),
            ],
            Self::Spiral => vec![
                ("Start of axis:".into(), StepKind::Point),
                ("End of axis:".into(), StepKind::Point),
                ("First radius and start point:".into(), StepKind::Distance),
                ("Second radius:".into(), StepKind::Distance),
            ],
        }
    }

    /// Reuses `command_core::protocol::Descriptor` so option resolution,
    /// abbreviations, pending option sub-prompts, and numeric precedence match
    /// the shared protocol engine.
    pub fn descriptor(self) -> Arc<Descriptor> {
        static HELIX: OnceLock<Arc<Descriptor>> = OnceLock::new();
        static SPIRAL: OnceLock<Arc<Descriptor>> = OnceLock::new();
        let shared_options = || -> Vec<OptionSpec> {
            vec![
                OptionSpec {
                    name: "Vertical".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "AroundCurve".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Diameter/Radius".into(),
                    kind: OptionKind::Enum(vec!["Radius".into(), "Diameter".into()]),
                    default: Some(Value::Text("Radius".into())),
                },
                OptionSpec {
                    name: "Mode".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Turns".into(),
                    kind: OptionKind::NumberValue,
                    default: Some(Value::Number(DEFAULT_TURNS)),
                },
                OptionSpec {
                    name: "Pitch".into(),
                    kind: OptionKind::NumberValue,
                    default: Some(Value::Number(DEFAULT_PITCH)),
                },
                OptionSpec {
                    name: "ReverseTwist".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
            ]
        };
        match self {
            Self::Helix => HELIX
                .get_or_init(|| {
                    Arc::new(Descriptor {
                        name: "Helix".into(),
                        steps: Self::Helix.base_steps(),
                        variable_points: false,
                        options: shared_options(),
                        preselect_names: 0,
                        cancel_on_empty_set: false,
                        silent_empty_cancel: false,
                        mode_switches: Vec::new(),
                        step_options: Vec::new(),
                    })
                })
                .clone(),
            Self::Spiral => SPIRAL
                .get_or_init(|| {
                    let mut options = vec![OptionSpec {
                        name: "Flat".into(),
                        kind: OptionKind::Mode,
                        default: None,
                    }];
                    options.extend(shared_options());
                    Arc::new(Descriptor {
                        name: "Spiral".into(),
                        steps: Self::Spiral.base_steps(),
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
        }
    }
}

/// Which parameter drives turn count when axis/spine length is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CoilPrecedence {
    Turns = PRECEDENCE_TAG_TURNS,
    Pitch = PRECEDENCE_TAG_PITCH,
}

impl CoilPrecedence {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            PRECEDENCE_TAG_TURNS => Some(Self::Turns),
            PRECEDENCE_TAG_PITCH => Some(Self::Pitch),
            _ => None,
        }
    }

    /// Canonical display name matching Python `_CoilCmd._coil_mode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Turns => "Turns",
            Self::Pitch => "Pitch",
        }
    }
}

/// Whether an entered size value is interpreted as radius or diameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SizeMode {
    Radius = SIZE_MODE_TAG_RADIUS,
    Diameter = SIZE_MODE_TAG_DIAMETER,
}

impl SizeMode {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            SIZE_MODE_TAG_RADIUS => Some(Self::Radius),
            SIZE_MODE_TAG_DIAMETER => Some(Self::Diameter),
            _ => None,
        }
    }

    /// Canonical lowercase label matching Python `_CoilCmd.size_mode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Radius => "radius",
            Self::Diameter => "diameter",
        }
    }

    /// Converts an entered scalar into a radius, checking finiteness and positivity.
    pub fn to_radius(self, entered: f64) -> Result<f64, String> {
        if !entered.is_finite() {
            return Err("Radius must be a finite number".into());
        }
        let radius = match self {
            Self::Radius => entered,
            Self::Diameter => entered / 2.0,
        };
        if !radius.is_finite() || radius <= 0.0 {
            return Err("Radius must be greater than zero".into());
        }
        Ok(radius)
    }
}

/// Session-local correlation envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Correlation {
    pub session_id: u64,
    pub request_id: u64,
    pub document_id: DocumentId,
    pub document_revision: u64,
}

/// Captured construction-plane frame facts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlaneFrame {
    pub origin: Point3,
    pub x_axis: Point3,
    pub y_axis: Point3,
    pub z_axis: Point3,
}

impl CPlaneFrame {
    /// World Top CPlane (`[0,0,0]`, `+X`, `+Y`, `+Z`).
    pub const WORLD_TOP: Self = Self {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    fn to_protocol_cplane(self) -> CPlane {
        CPlane {
            origin: self.origin,
            x: self.x_axis,
            y: self.y_axis,
            z: self.z_axis,
        }
    }
}

/// Authoritative NURBS spine capability supplied by the host boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum SpineCapability {
    /// Exact NURBS spine curve data ready for `narwhal_pure_core::coil`.
    ExactNurbs {
        degree: u32,
        rational: bool,
        knots: Vec<f64>,
        /// Homogeneous `x*w, y*w, z*w, w` per control point.
        cvs: Vec<f64>,
        start_point: Point3,
        start_tangent: Point3,
        end_point: Point3,
    },
    /// Display tessellation only; refused by name (never used for geometry).
    DisplayProxyOnly,
    /// Object is not a curve (Point, Surface, Solid, Mesh).
    NotACurve,
    /// Curve could not be represented as NURBS.
    NoNurbsForm,
    /// Spine object is missing or stale relative to document revision.
    MissingOrStale,
}

/// Authoritative host snapshot of a spine curve candidate for `AroundCurve`.
#[derive(Clone, Debug, PartialEq)]
pub struct SpineCurveInput {
    pub object_id: ObjectId,
    pub revision: u64,
    pub display_name: String,
    pub layer_id: u32,
    pub missing: bool,
    pub capability: SpineCapability,
}

/// Version=1 / size-tagged initial input snapshot for `Session::begin`.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub schema_version: u32,
    pub struct_size: u32,
    pub reserved: u32,
    pub correlation: Correlation,
    pub operation: CoilOperation,
    pub frame: CPlaneFrame,
    pub model_unit: String,
    pub tolerance: f64,
    pub output_layer: u32,
    pub sticky_radius0: Option<f64>,
    pub sticky_radius1: Option<f64>,
    pub preselected_spine: Option<SpineCurveInput>,
    pub known_spines: Vec<SpineCurveInput>,
}

impl Input {
    /// Convenience constructor setting `schema_version = 1`, `struct_size`, `reserved = 0`,
    /// `"Millimeters"`, and `DEFAULT_TOLERANCE`.
    pub fn new(
        correlation: Correlation,
        operation: CoilOperation,
        frame: CPlaneFrame,
        preselected_spine: Option<SpineCurveInput>,
        known_spines: Vec<SpineCurveInput>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            struct_size: size_of::<InputHeaderC>() as u32,
            reserved: 0,
            correlation,
            operation,
            frame,
            model_unit: "Millimeters".to_string(),
            tolerance: DEFAULT_TOLERANCE,
            output_layer: 0,
            sticky_radius0: None,
            sticky_radius1: None,
            preselected_spine,
            known_spines,
        }
    }
}

/// Interactive input fed into `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub enum EventValue {
    Enter,
    Cancel,
    Text(String),
    Point(Point3),
    SelectSpine(SpineCurveInput),
    /// OURS: session-local rollback of the most recent uncommitted lock or step.
    UndoStep,
}

/// Version=1 / size-tagged event envelope for `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub schema_version: u32,
    pub struct_size: u32,
    pub reserved: u32,
    pub correlation: Correlation,
    pub value: EventValue,
}

impl Event {
    /// Convenience constructor setting `schema_version = 1`, `struct_size`, and `reserved = 0`.
    pub fn new(correlation: Correlation, value: EventValue) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            struct_size: size_of::<EventHeaderC>() as u32,
            reserved: 0,
            correlation,
            value,
        }
    }
}

/// Consumer acknowledgement for a claimed packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcknowledgeOutcome {
    Applied {
        new_revision: u64,
        created_object_ids: Vec<ObjectId>,
        created_names: Vec<String>,
    },
    Failed {
        revision: u64,
        reason: String,
    },
    Cancelled {
        revision: u64,
    },
}

/// Document history intent for an action or plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryIntent {
    NoNewRecord,
    ExistingSingleRecordOnApply,
}

/// Returned controller action aligned with `command_core::controller` semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerAction {
    Prompt(String),
    Log(String),
    EmitClaimablePacket { effect_id: u64, request_id: u64 },
    Finish { message: String, changed: bool },
    Cancel { message: String },
    Refuse { error: Error },
}

/// Tagged straight-axis or around-curve coil geometry definition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CoilDefinitionV1 {
    Straight {
        start: Point3,
        end: Point3,
        vertical: bool,
        radial_dir: Point3,
        axis_length: f64,
    },
    AroundCurve {
        spine_object_id: ObjectId,
        spine_revision: u64,
        spine_layer_id: u32,
        radial_dir: Point3,
        spine_length: f64,
    },
}

/// Explicit typed option values carried in a claimable coil packet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoilOptionsV1 {
    pub precedence: CoilPrecedence,
    pub turns: f64,
    pub pitch: f64,
    pub entered_turns: f64,
    pub entered_pitch: f64,
    pub radius0: f64,
    pub radius1: f64,
    pub radius0_size_mode: SizeMode,
    pub radius1_size_mode: SizeMode,
    pub radius0_entered: f64,
    pub radius1_entered: f64,
    pub reverse_twist: bool,
    pub flat: bool,
    pub tolerance: f64,
}

impl CoilOptionsV1 {
    fn to_flags(self, def: &CoilDefinitionV1) -> u32 {
        let mut flags = 0u32;
        if self.reverse_twist {
            flags |= OPTION_FLAG_REVERSE_TWIST;
        }
        match def {
            CoilDefinitionV1::Straight { vertical, .. } => {
                if *vertical {
                    flags |= OPTION_FLAG_VERTICAL;
                }
            }
            CoilDefinitionV1::AroundCurve { .. } => {
                flags |= OPTION_FLAG_AROUND_CURVE;
            }
        }
        if self.flat {
            flags |= OPTION_FLAG_FLAT;
        }
        flags
    }
}

/// Tolerance-qualified cubic C1 NURBS curve produced by `narwhal_pure_core::coil`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedNurbsV1 {
    pub degree: u32,
    pub rational: bool,
    pub spans: u32,
    pub max_deviation: f64,
    pub poles: Vec<Point3>,
    pub knots: Vec<f64>,
}

/// Input operand record carried in the claimable packet (the spine curve for `AroundCurve`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketInputOperand {
    pub object_id: ObjectId,
    pub revision: u64,
    pub layer_id: u32,
}

/// Version=1 / size-tagged claimable packet for `Helix` and `Spiral`.
#[derive(Clone, Debug, PartialEq)]
pub struct PacketV1 {
    pub schema_version: u32,
    pub family_id: u32,
    pub operation: CoilOperation,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub output_layer: u32,
    pub ordered_inputs: Vec<PacketInputOperand>,
    pub consume_ids: Vec<ObjectId>,
    pub definition: CoilDefinitionV1,
    pub options: CoilOptionsV1,
    pub nurbs: PlannedNurbsV1,
    pub history_intent: HistoryIntent,
}

/// Typed completion plan emitted after `Applied` acknowledgement.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanV1 {
    pub schema_version: u32,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub operation: CoilOperation,
    pub definition: CoilDefinitionV1,
    pub options: CoilOptionsV1,
    pub created_object_ids: Vec<ObjectId>,
    pub created_names: Vec<String>,
    pub consume_ids: Vec<ObjectId>,
    pub history_intent: HistoryIntent,
    pub message: String,
}

impl PlanV1 {
    /// Validates `PlanV1` invariants: version, correlation, effect identity,
    /// created output consistency, non-consumption, and message bounds.
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported PlanV1 schema_version {}; expected {}",
                    self.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        if self.effect_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 effect_id must be nonzero",
                false,
            ));
        }
        if !self.consume_ids.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "Helix/Spiral never consume source objects (consume_ids must be empty)",
                false,
            ));
        }
        if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 must carry ExistingSingleRecordOnApply",
                false,
            ));
        }
        if self.created_object_ids.len() != 1
            || self.created_names.len() != 1
            || self.created_object_ids[0] == NIL_ID
        {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 requires exactly one non-nil created curve object and name",
                false,
            ));
        }
        validate_text(&self.created_names[0], "created_name")?;
        if self.created_names[0].is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 created_name must not be empty",
                false,
            ));
        }
        validate_text(&self.message, "message")?;
        if let CoilDefinitionV1::AroundCurve {
            spine_object_id, ..
        } = &self.definition
        {
            if self.created_object_ids.contains(spine_object_id) {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "created curve object ID must be distinct from AroundCurve spine operand",
                    false,
                ));
            }
        }
        validate_definition_and_options(
            self.operation,
            &self.definition,
            &self.options,
            self.correlation.document_revision,
            true,
        )?;
        Ok(())
    }
}

/// Typed error codes covering protocol, ABI, revision, service, authority, and domain refusals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    UnsupportedVersion,
    MalformedSize,
    NonZeroReserved,
    InvalidIdentity,
    DuplicateRequest,
    OutOfOrderRequest,
    StaleRevision,
    Busy,
    AlreadyComplete,
    UnexpectedService,
    DuplicateClaim,
    DuplicateAck,
    CapacityTooSmall,
    NonFiniteValue,
    LimitExceeded,
    UnsupportedOption,
    UnsupportedInput,
    InvalidParameters,
    UnresolvedObject,
    MissingOrStaleIdentity,
    MissingExactCapability,
    InvalidAcknowledgement,
    HostFailed,
}

impl ErrorCode {
    /// Maps each semantic/ABI error to the corresponding `AbiStatus`.
    pub const fn abi_status(self) -> AbiStatus {
        match self {
            Self::UnsupportedVersion => AbiStatus::VersionMismatch,
            Self::MalformedSize
            | Self::NonZeroReserved
            | Self::InvalidIdentity
            | Self::NonFiniteValue
            | Self::InvalidAcknowledgement => AbiStatus::Malformed,
            Self::DuplicateRequest | Self::DuplicateClaim | Self::DuplicateAck => {
                AbiStatus::Duplicate
            }
            Self::OutOfOrderRequest => AbiStatus::OutOfOrder,
            Self::StaleRevision | Self::MissingOrStaleIdentity => AbiStatus::Stale,
            Self::Busy => AbiStatus::Busy,
            Self::AlreadyComplete => AbiStatus::Closed,
            Self::CapacityTooSmall => AbiStatus::Capacity,
            Self::LimitExceeded => AbiStatus::Limit,
            Self::UnexpectedService
            | Self::UnsupportedOption
            | Self::UnsupportedInput
            | Self::InvalidParameters
            | Self::UnresolvedObject
            | Self::MissingExactCapability => AbiStatus::Unsupported,
            Self::HostFailed => AbiStatus::Failed,
        }
    }
}

/// Structured, named error returned by session and packet validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub schema_version: u32,
    pub code: ErrorCode,
    pub diagnostic: String,
    pub retryable: bool,
}

fn make_error(code: ErrorCode, diagnostic: impl Into<String>, retryable: bool) -> Error {
    Error {
        schema_version: SCHEMA_VERSION,
        code,
        diagnostic: diagnostic.into(),
        retryable,
    }
}

/// Session transition outcome.
#[derive(Clone, Debug, PartialEq)]
pub enum StepOutcome {
    AwaitInput {
        prompt: String,
        diagnostic: Option<String>,
    },
    AwaitClaim {
        packet: PacketV1,
    },
    Done {
        plan: PlanV1,
    },
    Refused {
        error: Error,
        terminal: bool,
    },
    Cancelled {
        message: String,
    },
}

/// Result of one accepted `Session::begin`, `Session::feed`, or `Session::acknowledge` call.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub schema_version: u32,
    pub correlation: Correlation,
    pub history_intent: HistoryIntent,
    pub actions: Vec<ControllerAction>,
    pub outcome: StepOutcome,
}

impl Step {
    /// Validates `Step` invariants: version, correlation, bounded text,
    /// history intent parity with outcome, and nested packet/plan validation.
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported Step schema_version {}; expected {}",
                    self.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        match &self.outcome {
            StepOutcome::AwaitInput { prompt, diagnostic } => {
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitInput must have HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                validate_text(prompt, "prompt")?;
                if let Some(d) = diagnostic {
                    validate_text(d, "diagnostic")?;
                }
            }
            StepOutcome::AwaitClaim { packet } => {
                if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim must have HistoryIntent::ExistingSingleRecordOnApply",
                        false,
                    ));
                }
                packet.validate()?;
                if self.correlation != packet.correlation {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim Step correlation disagrees with pending packet",
                        false,
                    ));
                }
                let emit_count = self
                    .actions
                    .iter()
                    .filter(|a| matches!(a, ControllerAction::EmitClaimablePacket { .. }))
                    .count();
                let has_matching_emit = self.actions.iter().any(|action| {
                    matches!(
                        action,
                        ControllerAction::EmitClaimablePacket {
                            effect_id,
                            request_id,
                        } if *effect_id == packet.effect_id
                            && *request_id == packet.correlation.request_id
                    )
                });
                if emit_count != 1 || !has_matching_emit {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim Step actions must contain exactly one matching EmitClaimablePacket",
                        false,
                    ));
                }
            }
            StepOutcome::Done { plan } => {
                if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Done must have HistoryIntent::ExistingSingleRecordOnApply",
                        false,
                    ));
                }
                plan.validate()?;
                if self.correlation != plan.correlation {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Done Step correlation disagrees with completion plan",
                        false,
                    ));
                }
            }
            StepOutcome::Refused { error, .. } => {
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Refused must have HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                if error.schema_version != SCHEMA_VERSION {
                    return Err(make_error(
                        ErrorCode::UnsupportedVersion,
                        "Refused error schema_version mismatch",
                        false,
                    ));
                }
                validate_text(&error.diagnostic, "error diagnostic")?;
            }
            StepOutcome::Cancelled { message } => {
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Cancelled must have HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                validate_text(message, "cancel message")?;
            }
        }
        if !matches!(self.outcome, StepOutcome::AwaitClaim { .. })
            && self
                .actions
                .iter()
                .any(|a| matches!(a, ControllerAction::EmitClaimablePacket { .. }))
        {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "non-claim Step must not contain EmitClaimablePacket action",
                false,
            ));
        }
        for action in &self.actions {
            match action {
                ControllerAction::Prompt(text) => validate_text(text, "action prompt")?,
                ControllerAction::Log(text) => validate_text(text, "action log")?,
                ControllerAction::Finish { message, .. } => {
                    validate_text(message, "action finish message")?;
                }
                ControllerAction::Cancel { message } => {
                    validate_text(message, "action cancel message")?;
                }
                ControllerAction::Refuse { error } => {
                    if error.schema_version != SCHEMA_VERSION {
                        return Err(make_error(
                            ErrorCode::UnsupportedVersion,
                            "action Refuse error schema_version mismatch",
                            false,
                        ));
                    }
                    validate_text(&error.diagnostic, "action refuse diagnostic")?;
                }
                ControllerAction::EmitClaimablePacket { .. } => {}
            }
        }
        Ok(())
    }

    /// Projects this transition into `command_core::controller::Step` parity shape.
    pub fn to_controller_step(&self) -> ControllerStep {
        match &self.outcome {
            StepOutcome::AwaitInput { diagnostic, .. } => ControllerStep {
                message: diagnostic.clone(),
                done: false,
            },
            StepOutcome::AwaitClaim { .. } => ControllerStep {
                message: None,
                done: false,
            },
            StepOutcome::Done { plan } => ControllerStep {
                message: Some(plan.message.clone()),
                done: true,
            },
            StepOutcome::Refused { error, terminal } => ControllerStep {
                message: Some(error.diagnostic.clone()),
                done: *terminal,
            },
            StepOutcome::Cancelled { message } => ControllerStep {
                message: if message.is_empty() {
                    None
                } else {
                    Some(message.clone())
                },
                done: true,
            },
        }
    }
}

/// Read-only snapshot of live `Helix` / `Spiral` session state for host preview/UI glue.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshot {
    pub operation: CoilOperation,
    pub step_index: usize,
    pub step_count: usize,
    pub pending_option: Option<String>,
    pub vertical: bool,
    pub around_curve: bool,
    pub flat: bool,
    pub reverse_twist: bool,
    pub precedence: CoilPrecedence,
    pub size_mode: SizeMode,
    pub turns: f64,
    pub pitch: f64,
    pub locked_axis: Option<f64>,
    pub locked_radius: Option<f64>,
    pub prompt: String,
}

// ---------------------------------------------------------------------------
// C-ABI-compatible repr(C) packet headers and request descriptors
// ---------------------------------------------------------------------------

/// `#[repr(C)]` version=1 / size-tagged header for `Input`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputHeaderC {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub op_id: u32,
}

/// `#[repr(C)]` version=1 / size-tagged header for `Event`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventHeaderC {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub pad: u32,
}

/// `#[repr(C)]` version=1 / size-tagged claim request descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimRequestC {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub family_id: u32,
    pub op_id: u32,
    pub reserved: u32,
    pub pad: u32,
}

impl ClaimRequestC {
    /// Creates a V1 `ClaimRequestC` with `reserved = 0` and `pad = 0`.
    pub fn new(
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
        operation: CoilOperation,
    ) -> Self {
        Self {
            version: SCHEMA_VERSION,
            size: size_of::<Self>() as u32,
            request_id,
            effect_id,
            document_revision,
            family_id: FAMILY_COIL_COMMAND_V1,
            op_id: operation.op_discriminator(),
            reserved: 0,
            pad: 0,
        }
    }
}

/// `#[repr(C)]` version=1 / size-tagged wire header for serialized `PacketV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacketHeaderC {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub definition_kind: u32,
    pub precedence: u32,
    pub option_flags: u32,
    pub radius0_size_mode: u32,
    pub radius1_size_mode: u32,
    pub output_layer: u32,
    pub operand_count: u32,
    pub nurbs_degree: u32,
    pub nurbs_spans: u32,
    pub nurbs_pole_count: u32,
    pub nurbs_knot_count: u32,
    pub reserved: u32,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub payload_bytes: u64,
    pub document_id: [u8; 16],
    pub axis_start_or_zero: [f64; 3],
    pub axis_end_or_zero: [f64; 3],
    pub radial_dir: [f64; 3],
    pub axis_or_spine_length: f64,
    pub turns: f64,
    pub pitch: f64,
    pub entered_turns: f64,
    pub entered_pitch: f64,
    pub radius0: f64,
    pub radius1: f64,
    pub radius0_entered: f64,
    pub radius1_entered: f64,
    pub tolerance: f64,
    pub max_deviation: f64,
}

/// `#[repr(C)]` version=1 / size-tagged operand record in wire packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputOperandRecordC {
    pub version: u32,
    pub size: u32,
    pub layer_id: u32,
    pub reserved: u32,
    pub object_id: [u8; 16],
    pub revision: u64,
}

const PACKET_HEADER_WIRE_BYTES: usize = size_of::<PacketHeaderC>();
const INPUT_OPERAND_WIRE_BYTES: usize = size_of::<InputOperandRecordC>();

// ---------------------------------------------------------------------------
// Wire Serialization & Validation
// ---------------------------------------------------------------------------

fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_f64(buf: &mut Vec<u8>, v: f64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_u32(bytes: &[u8], offset: &mut usize) -> Result<u32, Error> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "u32 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading u32",
            false,
        )
    })?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| make_error(ErrorCode::MalformedSize, "u32 slice length mismatch", false))?;
    *offset = end;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64(bytes: &[u8], offset: &mut usize) -> Result<u64, Error> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "u64 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading u64",
            false,
        )
    })?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| make_error(ErrorCode::MalformedSize, "u64 slice length mismatch", false))?;
    *offset = end;
    Ok(u64::from_le_bytes(arr))
}

fn read_f64(bytes: &[u8], offset: &mut usize) -> Result<f64, Error> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "f64 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading f64",
            false,
        )
    })?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| make_error(ErrorCode::MalformedSize, "f64 slice length mismatch", false))?;
    *offset = end;
    let val = f64::from_le_bytes(arr);
    if !val.is_finite() {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "packet scalar/coordinate must be finite",
            false,
        ));
    }
    Ok(val)
}

fn read_point3(bytes: &[u8], offset: &mut usize) -> Result<Point3, Error> {
    Ok([
        read_f64(bytes, offset)?,
        read_f64(bytes, offset)?,
        read_f64(bytes, offset)?,
    ])
}

fn read_id16(bytes: &[u8], offset: &mut usize) -> Result<[u8; 16], Error> {
    let end = offset
        .checked_add(16)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "id16 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading 16-byte ID",
            false,
        )
    })?;
    let arr: [u8; 16] = slice.try_into().map_err(|_| {
        make_error(
            ErrorCode::MalformedSize,
            "id16 slice length mismatch",
            false,
        )
    })?;
    *offset = end;
    Ok(arr)
}

fn point_is_finite(p: Point3) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn validate_text(text: &str, label: &str) -> Result<(), Error> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(make_error(
            ErrorCode::LimitExceeded,
            format!("{label} exceeds MAX_TEXT_BYTES ({MAX_TEXT_BYTES})"),
            false,
        ));
    }
    if text.contains('\0') {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            format!("{label} must not contain NUL bytes"),
            false,
        ));
    }
    Ok(())
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    if max_bytes <= 3 {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_string();
    }
    let mut end = max_bytes - 3;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn validate_frame(frame: &CPlaneFrame) -> Result<(), Error> {
    let ok = [frame.origin, frame.x_axis, frame.y_axis, frame.z_axis]
        .iter()
        .all(|p| point_is_finite(*p));
    if !ok {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "CPlaneFrame contains non-finite coordinate",
            false,
        ));
    }
    let z_len = norm3(frame.z_axis);
    let x_len = norm3(frame.x_axis);
    let y_len = norm3(frame.y_axis);
    if (x_len - 1.0).abs() > 1.0e-6
        || (y_len - 1.0).abs() > 1.0e-6
        || (z_len - 1.0).abs() > 1.0e-6
        || dot3(frame.x_axis, frame.y_axis).abs() > 1.0e-6
        || dot3(frame.x_axis, frame.z_axis).abs() > 1.0e-6
        || dot3(frame.y_axis, frame.z_axis).abs() > 1.0e-6
    {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "CPlaneFrame axes must be orthonormal",
            false,
        ));
    }
    Ok(())
}

fn ptr_ranges_overlap(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_start = a as usize;
    let a_end = a_start.saturating_add(a_len);
    let b_start = b as usize;
    let b_end = b_start.saturating_add(b_len);
    a_start < b_end && b_start < a_end
}

fn validate_correlation(corr: &Correlation) -> Result<(), Error> {
    if corr.session_id == 0 || corr.request_id == 0 || corr.document_id == NIL_ID {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            "correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
            false,
        ));
    }
    Ok(())
}

fn validate_spine_envelope(spine: &SpineCurveInput) -> Result<(), Error> {
    if spine.object_id == NIL_ID {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            "spine object_id must be non-nil",
            false,
        ));
    }
    validate_text(&spine.display_name, "spine display_name")?;
    if let SpineCapability::ExactNurbs {
        degree,
        knots,
        cvs,
        start_point,
        start_tangent,
        end_point,
        ..
    } = &spine.capability
    {
        if !point_is_finite(*start_point)
            || !point_is_finite(*start_tangent)
            || !point_is_finite(*end_point)
        {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                format!(
                    "spine '{}' has non-finite endpoint or tangent",
                    spine.display_name
                ),
                false,
            ));
        }
        if knots.len() > MAX_SPINE_KNOTS || cvs.len() > MAX_SPINE_CVS.saturating_mul(4) {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                format!(
                    "spine '{}' NURBS arrays exceed V1 bounds",
                    spine.display_name
                ),
                false,
            ));
        }
        if cvs.is_empty() || !cvs.len().is_multiple_of(4) {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "spine '{}' CV scalar count {} must be a nonzero multiple of 4",
                    spine.display_name,
                    cvs.len()
                ),
                false,
            ));
        }
        if *degree == 0 || *degree > 31 {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                format!(
                    "spine '{}' NURBS degree {} out of range",
                    spine.display_name, degree
                ),
                false,
            ));
        }
        if knots.iter().any(|v| !v.is_finite()) || cvs.iter().any(|v| !v.is_finite()) {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                format!(
                    "spine '{}' NURBS arrays contain non-finite value",
                    spine.display_name
                ),
                false,
            ));
        }
    }
    Ok(())
}

fn validate_definition_and_options(
    operation: CoilOperation,
    def: &CoilDefinitionV1,
    opts: &CoilOptionsV1,
    doc_revision: u64,
    allow_post_apply_rev: bool,
) -> Result<(), Error> {
    if ![
        opts.turns,
        opts.pitch,
        opts.entered_turns,
        opts.entered_pitch,
        opts.radius0,
        opts.radius1,
        opts.radius0_entered,
        opts.radius1_entered,
        opts.tolerance,
    ]
    .iter()
    .all(|v| v.is_finite())
    {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "coil option scalar must be finite",
            false,
        ));
    }
    if opts.turns <= 0.0 || opts.turns > MAX_TURNS {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            format!("coil turns {} out of range (0, {MAX_TURNS}]", opts.turns),
            false,
        ));
    }
    if opts.entered_turns <= 0.0 || opts.entered_pitch <= 0.0 || opts.tolerance <= 0.0 {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "entered turns, entered pitch, and tolerance must be positive",
            false,
        ));
    }
    if opts.radius0 <= 0.0 || opts.radius1 <= 0.0 {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "coil radii must be positive",
            false,
        ));
    }
    let expected_r0 = opts
        .radius0_size_mode
        .to_radius(opts.radius0_entered)
        .map_err(|msg| {
            make_error(
                ErrorCode::InvalidParameters,
                format!("radius0: {msg}"),
                false,
            )
        })?;
    if (expected_r0 - opts.radius0).abs() > 1.0e-9 * opts.radius0.max(1.0) {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "coil radius0 disagrees with radius0_entered and radius0_size_mode",
            false,
        ));
    }
    let expected_r1 = opts
        .radius1_size_mode
        .to_radius(opts.radius1_entered)
        .map_err(|msg| {
            make_error(
                ErrorCode::InvalidParameters,
                format!("radius1: {msg}"),
                false,
            )
        })?;
    if (expected_r1 - opts.radius1).abs() > 1.0e-9 * opts.radius1.max(1.0) {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "coil radius1 disagrees with radius1_entered and radius1_size_mode",
            false,
        ));
    }
    if operation == CoilOperation::Helix {
        if opts.flat {
            return Err(make_error(
                ErrorCode::UnsupportedOption,
                "Helix does not support Flat option",
                false,
            ));
        }
        if (opts.radius0 - opts.radius1).abs() > 1.0e-12
            || opts.radius0_size_mode != opts.radius1_size_mode
        {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "Helix must carry equal start and end radii",
                false,
            ));
        }
    }
    if opts.flat && opts.precedence == CoilPrecedence::Pitch {
        return Err(make_error(
            ErrorCode::UnsupportedOption,
            "Spiral: Pitch cannot take precedence in Flat mode",
            false,
        ));
    }
    if opts.flat {
        if opts.pitch != 0.0 {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "Flat spiral packet must report pitch == 0.0",
                false,
            ));
        }
    } else if opts.pitch <= 0.0 {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "non-flat coil pitch must be positive",
            false,
        ));
    }

    match def {
        CoilDefinitionV1::Straight {
            start,
            end,
            radial_dir,
            axis_length,
            ..
        } => {
            if !point_is_finite(*start)
                || !point_is_finite(*end)
                || !point_is_finite(*radial_dir)
                || !axis_length.is_finite()
            {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    "straight coil definition contains non-finite coordinate",
                    false,
                ));
            }
            let measured = dist3(*start, *end);
            if *axis_length <= AXIS_EPSILON || measured <= AXIS_EPSILON {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    "straight coil axis start and end must be different",
                    false,
                ));
            }
            if (measured - *axis_length).abs() > 1.0e-6 * measured.max(1.0) {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    "straight coil axis_length disagrees with start-to-end distance",
                    false,
                ));
            }
            if norm3(*radial_dir) <= AXIS_EPSILON {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    "straight coil radial direction must be non-zero",
                    false,
                ));
            }
        }
        CoilDefinitionV1::AroundCurve {
            spine_object_id,
            spine_revision,
            radial_dir,
            spine_length,
            ..
        } => {
            if opts.flat {
                return Err(make_error(
                    ErrorCode::UnsupportedOption,
                    "AroundCurve cannot be combined with Flat",
                    false,
                ));
            }
            if *spine_object_id == NIL_ID {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "AroundCurve spine_object_id must be non-nil",
                    false,
                ));
            }
            if !allow_post_apply_rev && *spine_revision != doc_revision {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "AroundCurve spine_revision disagrees with packet document_revision",
                    false,
                ));
            }
            if !point_is_finite(*radial_dir) || !spine_length.is_finite() {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    "AroundCurve definition contains non-finite coordinate",
                    false,
                ));
            }
            if *spine_length <= AXIS_EPSILON || norm3(*radial_dir) <= AXIS_EPSILON {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    "AroundCurve spine length and radial direction must be positive",
                    false,
                ));
            }
        }
    }
    let total_length = match def {
        CoilDefinitionV1::Straight { axis_length, .. } => *axis_length,
        CoilDefinitionV1::AroundCurve { spine_length, .. } => *spine_length,
    };
    if opts.flat {
        if (opts.turns - opts.entered_turns).abs() > 1.0e-9 * opts.turns.max(1.0) {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "Flat spiral turns disagrees with entered_turns",
                false,
            ));
        }
    } else {
        match opts.precedence {
            CoilPrecedence::Turns => {
                if (opts.turns - opts.entered_turns).abs() > 1.0e-9 * opts.turns.max(1.0) {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "coil turns disagrees with entered_turns under Turns precedence",
                        false,
                    ));
                }
                let expected_pitch = total_length / opts.turns;
                if (opts.pitch - expected_pitch).abs() > 1.0e-6 * expected_pitch.max(1.0) {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "coil pitch disagrees with length / turns",
                        false,
                    ));
                }
            }
            CoilPrecedence::Pitch => {
                if (opts.pitch - opts.entered_pitch).abs() > 1.0e-6 * opts.pitch.max(1.0) {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "coil pitch disagrees with entered_pitch under Pitch precedence",
                        false,
                    ));
                }
                let expected_turns = total_length / opts.pitch;
                if (opts.turns - expected_turns).abs() > 1.0e-6 * expected_turns.max(1.0) {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "coil turns disagrees with length / pitch under Pitch precedence",
                        false,
                    ));
                }
            }
        }
    }
    Ok(())
}

impl PacketV1 {
    /// Validates version, family/op/option invariants, bounds, finiteness,
    /// planned cubic NURBS consistency, and identity coherence.
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported PacketV1 schema_version {}; expected {}",
                    self.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if self.family_id != FAMILY_COIL_COMMAND_V1 {
            return Err(make_error(
                ErrorCode::UnexpectedService,
                format!(
                    "unsupported family_id {}; expected {}",
                    self.family_id, FAMILY_COIL_COMMAND_V1
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        if self.effect_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "effect_id must be nonzero",
                false,
            ));
        }
        if !self.consume_ids.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "Helix/Spiral never consume operands (consume_ids must be empty)",
                false,
            ));
        }
        if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "claimable packet must specify ExistingSingleRecordOnApply",
                false,
            ));
        }
        if self.ordered_inputs.len() > MAX_OPERANDS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet ordered_inputs exceeds MAX_OPERANDS",
                false,
            ));
        }
        validate_definition_and_options(
            self.operation,
            &self.definition,
            &self.options,
            self.correlation.document_revision,
            false,
        )?;

        match &self.definition {
            CoilDefinitionV1::Straight { .. } => {
                if !self.ordered_inputs.is_empty() {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "straight coil packet must have empty ordered_inputs",
                        false,
                    ));
                }
            }
            CoilDefinitionV1::AroundCurve {
                spine_object_id,
                spine_revision,
                spine_layer_id,
                ..
            } => {
                if self.ordered_inputs.len() != 1 {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AroundCurve packet must carry exactly one spine operand",
                        false,
                    ));
                }
                let op = &self.ordered_inputs[0];
                if op.object_id != *spine_object_id
                    || op.revision != *spine_revision
                    || op.layer_id != *spine_layer_id
                {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AroundCurve ordered_inputs disagrees with spine definition",
                        false,
                    ));
                }
            }
        }

        // Validate planned cubic C1 NURBS geometry.
        if self.nurbs.degree != 3 || self.nurbs.rational {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "coil NURBS must be non-rational cubic (degree 3)",
                false,
            ));
        }
        if self.nurbs.spans == 0
            || self.nurbs.poles.len() > MAX_PLANNED_POLES
            || self.nurbs.knots.len() > MAX_PLANNED_KNOTS
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "coil NURBS span/pole/knot counts invalid or exceed V1 limits",
                false,
            ));
        }
        let expected_poles = (self.nurbs.spans as usize)
            .checked_mul(3)
            .and_then(|v| v.checked_add(1))
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "pole count overflow", false))?;
        let expected_knots = expected_poles + 2;
        if self.nurbs.poles.len() != expected_poles || self.nurbs.knots.len() != expected_knots {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "coil NURBS pole/knot count mismatch: poles {} (expected {expected_poles}), knots {} (expected {expected_knots})",
                    self.nurbs.poles.len(),
                    self.nurbs.knots.len()
                ),
                false,
            ));
        }
        if !self.nurbs.max_deviation.is_finite()
            || self.nurbs.max_deviation < 0.0
            || self.nurbs.max_deviation > self.options.tolerance
        {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "coil NURBS max_deviation is non-finite or exceeds requested tolerance",
                false,
            ));
        }
        if self.nurbs.poles.iter().any(|p| !point_is_finite(*p))
            || self.nurbs.knots.iter().any(|k| !k.is_finite())
        {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                "coil NURBS poles or knots contain non-finite value",
                false,
            ));
        }
        if !self.nurbs.knots.len().is_multiple_of(3) {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "coil NURBS compact cubic knot count must be a multiple of 3",
                false,
            ));
        }
        let mut breaks = Vec::with_capacity(self.nurbs.spans as usize + 1);
        for triple in self.nurbs.knots.chunks_exact(3) {
            let (k0, k1, k2) = (triple[0], triple[1], triple[2]);
            if k1 != k0 || k2 != k0 {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    "coil NURBS compact cubic breaks must carry exact multiplicity 3",
                    false,
                ));
            }
            if let Some(&prev) = breaks.last() {
                if k0 <= prev {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "coil NURBS compact cubic knot breaks must strictly increase",
                        false,
                    ));
                }
            }
            breaks.push(k0);
        }
        let spans = self.nurbs.spans as usize;
        for span in 0..spans.saturating_sub(1) {
            if let (Some(&b0), Some(&b1), Some(&b2), Some(&p_prev), Some(&p_join), Some(&p_next)) = (
                breaks.get(span),
                breaks.get(span + 1),
                breaks.get(span + 2),
                self.nurbs.poles.get(3 * span + 2),
                self.nurbs.poles.get(3 * span + 3),
                self.nurbs.poles.get(3 * span + 4),
            ) {
                let d_left = scale3(sub3(p_join, p_prev), 3.0 / (b1 - b0));
                let d_right = scale3(sub3(p_next, p_join), 3.0 / (b2 - b1));
                let scale = norm3(d_left).max(norm3(d_right)).max(1.0);
                if dist3(d_left, d_right) > 1.0e-5 * scale {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "coil NURBS poles violate C1 continuity at span join",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    /// Serializes this validated packet into canonical little-endian wire bytes:
    /// `PacketHeaderC` + `InputOperandRecordC`s + `poles` (`[f64; 3]`) + `knots` (`f64`).
    pub fn encode_bytes(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let body_inputs = self
            .ordered_inputs
            .len()
            .checked_mul(INPUT_OPERAND_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "input byte overflow", false))?;
        let body_poles = self
            .nurbs
            .poles
            .len()
            .checked_mul(24)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "pole byte overflow", false))?;
        let body_knots = self
            .nurbs
            .knots
            .len()
            .checked_mul(8)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "knot byte overflow", false))?;
        let total = PACKET_HEADER_WIRE_BYTES
            .checked_add(body_inputs)
            .and_then(|v| v.checked_add(body_poles))
            .and_then(|v| v.checked_add(body_knots))
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "packet byte overflow", false))?;
        if total > MAX_PACKET_BYTES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                format!("packet size {total} exceeds MAX_PACKET_BYTES ({MAX_PACKET_BYTES})"),
                false,
            ));
        }

        let (def_kind, axis_start, axis_end, radial_dir, axis_or_spine_length) =
            match self.definition {
                CoilDefinitionV1::Straight {
                    start,
                    end,
                    radial_dir,
                    axis_length,
                    ..
                } => (DEFINITION_TAG_STRAIGHT, start, end, radial_dir, axis_length),
                CoilDefinitionV1::AroundCurve {
                    radial_dir,
                    spine_length,
                    ..
                } => (
                    DEFINITION_TAG_AROUND_CURVE,
                    [0.0; 3],
                    [0.0; 3],
                    radial_dir,
                    spine_length,
                ),
            };

        let mut out = Vec::with_capacity(total);
        // PacketHeaderC
        write_u32(&mut out, SCHEMA_VERSION);
        write_u32(&mut out, size_of::<PacketHeaderC>() as u32);
        write_u32(&mut out, self.family_id);
        write_u32(&mut out, self.operation.op_discriminator());
        write_u32(&mut out, def_kind);
        write_u32(&mut out, self.options.precedence as u32);
        write_u32(&mut out, self.options.to_flags(&self.definition));
        write_u32(&mut out, self.options.radius0_size_mode as u32);
        write_u32(&mut out, self.options.radius1_size_mode as u32);
        write_u32(&mut out, self.output_layer);
        write_u32(&mut out, self.ordered_inputs.len() as u32);
        write_u32(&mut out, self.nurbs.degree);
        write_u32(&mut out, self.nurbs.spans);
        write_u32(&mut out, self.nurbs.poles.len() as u32);
        write_u32(&mut out, self.nurbs.knots.len() as u32);
        write_u32(&mut out, 0); // reserved
        write_u64(&mut out, self.correlation.session_id);
        write_u64(&mut out, self.correlation.request_id);
        write_u64(&mut out, self.effect_id);
        write_u64(&mut out, self.correlation.document_revision);
        write_u64(&mut out, total as u64);
        out.extend_from_slice(&self.correlation.document_id);
        for pt in [axis_start, axis_end, radial_dir] {
            for coord in pt {
                write_f64(&mut out, coord);
            }
        }
        write_f64(&mut out, axis_or_spine_length);
        write_f64(&mut out, self.options.turns);
        write_f64(&mut out, self.options.pitch);
        write_f64(&mut out, self.options.entered_turns);
        write_f64(&mut out, self.options.entered_pitch);
        write_f64(&mut out, self.options.radius0);
        write_f64(&mut out, self.options.radius1);
        write_f64(&mut out, self.options.radius0_entered);
        write_f64(&mut out, self.options.radius1_entered);
        write_f64(&mut out, self.options.tolerance);
        write_f64(&mut out, self.nurbs.max_deviation);

        // InputOperandRecordC
        for op in &self.ordered_inputs {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, size_of::<InputOperandRecordC>() as u32);
            write_u32(&mut out, op.layer_id);
            write_u32(&mut out, 0); // reserved
            out.extend_from_slice(&op.object_id);
            write_u64(&mut out, op.revision);
        }

        for pole in &self.nurbs.poles {
            for coord in pole {
                write_f64(&mut out, *coord);
            }
        }
        for knot in &self.nurbs.knots {
            write_f64(&mut out, *knot);
        }
        Ok(out)
    }

    /// Decodes and strictly validates wire packet bytes (version, struct sizes,
    /// reserved bits, bounds, finiteness, and identity consistency).
    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < PACKET_HEADER_WIRE_BYTES {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "packet shorter than PacketHeaderC",
                false,
            ));
        }
        if bytes.len() > MAX_PACKET_BYTES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet exceeds MAX_PACKET_BYTES",
                false,
            ));
        }
        let mut off = 0usize;
        let version = read_u32(bytes, &mut off)?;
        if version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!("unsupported packet header version {version}"),
                false,
            ));
        }
        let header_size = read_u32(bytes, &mut off)?;
        if header_size as usize != PACKET_HEADER_WIRE_BYTES {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed PacketHeaderC size {header_size}; expected {PACKET_HEADER_WIRE_BYTES}"
                ),
                false,
            ));
        }
        let family_id = read_u32(bytes, &mut off)?;
        let op_raw = read_u32(bytes, &mut off)?;
        let def_kind = read_u32(bytes, &mut off)?;
        let prec_raw = read_u32(bytes, &mut off)?;
        let option_flags = read_u32(bytes, &mut off)?;
        let r0_mode_raw = read_u32(bytes, &mut off)?;
        let r1_mode_raw = read_u32(bytes, &mut off)?;
        let output_layer = read_u32(bytes, &mut off)?;
        let operand_count = read_u32(bytes, &mut off)? as usize;
        let nurbs_degree = read_u32(bytes, &mut off)?;
        let nurbs_spans = read_u32(bytes, &mut off)?;
        let pole_count = read_u32(bytes, &mut off)? as usize;
        let knot_count = read_u32(bytes, &mut off)? as usize;
        let reserved = read_u32(bytes, &mut off)?;
        let session_id = read_u64(bytes, &mut off)?;
        let request_id = read_u64(bytes, &mut off)?;
        let effect_id = read_u64(bytes, &mut off)?;
        let document_revision = read_u64(bytes, &mut off)?;
        let payload_bytes = read_u64(bytes, &mut off)?;
        let document_id = read_id16(bytes, &mut off)?;
        let axis_start = read_point3(bytes, &mut off)?;
        let axis_end = read_point3(bytes, &mut off)?;
        let radial_dir = read_point3(bytes, &mut off)?;
        let axis_or_spine_length = read_f64(bytes, &mut off)?;
        let turns = read_f64(bytes, &mut off)?;
        let pitch = read_f64(bytes, &mut off)?;
        let entered_turns = read_f64(bytes, &mut off)?;
        let entered_pitch = read_f64(bytes, &mut off)?;
        let radius0 = read_f64(bytes, &mut off)?;
        let radius1 = read_f64(bytes, &mut off)?;
        let radius0_entered = read_f64(bytes, &mut off)?;
        let radius1_entered = read_f64(bytes, &mut off)?;
        let tolerance = read_f64(bytes, &mut off)?;
        let max_deviation = read_f64(bytes, &mut off)?;

        if reserved != 0 || (option_flags & !OPTION_FLAGS_MASK) != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "packet header reserved or unknown option bits must be zero",
                false,
            ));
        }
        if family_id != FAMILY_COIL_COMMAND_V1 {
            return Err(make_error(
                ErrorCode::UnexpectedService,
                "unknown family_id in packet header",
                false,
            ));
        }
        let operation = CoilOperation::from_raw(op_raw).ok_or_else(|| {
            make_error(
                ErrorCode::UnexpectedService,
                "unknown op_id in packet header",
                false,
            )
        })?;
        let precedence = CoilPrecedence::from_raw(prec_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown precedence tag in packet header",
                false,
            )
        })?;
        let radius0_size_mode = SizeMode::from_raw(r0_mode_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown radius0 size mode in packet header",
                false,
            )
        })?;
        let radius1_size_mode = SizeMode::from_raw(r1_mode_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown radius1 size mode in packet header",
                false,
            )
        })?;
        if operand_count > MAX_OPERANDS
            || pole_count > MAX_PLANNED_POLES
            || knot_count > MAX_PLANNED_KNOTS
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet counts exceed V1 limits",
                false,
            ));
        }
        let expected_bytes = PACKET_HEADER_WIRE_BYTES
            .checked_add(operand_count.saturating_mul(INPUT_OPERAND_WIRE_BYTES))
            .and_then(|v| v.checked_add(pole_count.saturating_mul(24)))
            .and_then(|v| v.checked_add(knot_count.saturating_mul(8)))
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "packet size overflow", false))?;
        if payload_bytes != expected_bytes as u64 || bytes.len() != expected_bytes {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "packet payload_bytes {payload_bytes} / buffer len {} != expected {expected_bytes}",
                    bytes.len()
                ),
                false,
            ));
        }

        let mut ordered_inputs = Vec::with_capacity(operand_count);
        for _ in 0..operand_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported InputOperandRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != INPUT_OPERAND_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed InputOperandRecordC size",
                    false,
                ));
            }
            let layer_id = read_u32(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "operand record reserved bits must be zero",
                    false,
                ));
            }
            let object_id = read_id16(bytes, &mut off)?;
            let revision = read_u64(bytes, &mut off)?;
            ordered_inputs.push(PacketInputOperand {
                object_id,
                revision,
                layer_id,
            });
        }

        let mut poles = Vec::with_capacity(pole_count);
        for _ in 0..pole_count {
            poles.push(read_point3(bytes, &mut off)?);
        }
        let mut knots = Vec::with_capacity(knot_count);
        for _ in 0..knot_count {
            knots.push(read_f64(bytes, &mut off)?);
        }

        let vertical = (option_flags & OPTION_FLAG_VERTICAL) != 0;
        let around = (option_flags & OPTION_FLAG_AROUND_CURVE) != 0;
        let reverse_twist = (option_flags & OPTION_FLAG_REVERSE_TWIST) != 0;
        let flat = (option_flags & OPTION_FLAG_FLAT) != 0;

        let definition = match def_kind {
            DEFINITION_TAG_STRAIGHT => {
                if around {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Straight definition cannot set OPTION_FLAG_AROUND_CURVE",
                        false,
                    ));
                }
                CoilDefinitionV1::Straight {
                    start: axis_start,
                    end: axis_end,
                    vertical,
                    radial_dir,
                    axis_length: axis_or_spine_length,
                }
            }
            DEFINITION_TAG_AROUND_CURVE => {
                if !around || vertical {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AroundCurve definition requires OPTION_FLAG_AROUND_CURVE and !VERTICAL",
                        false,
                    ));
                }
                if axis_start != [0.0, 0.0, 0.0] || axis_end != [0.0, 0.0, 0.0] {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        "AroundCurve packet must carry zero axis_start and axis_end fields",
                        false,
                    ));
                }
                let spine = ordered_inputs.first().ok_or_else(|| {
                    make_error(
                        ErrorCode::InvalidIdentity,
                        "AroundCurve packet missing spine operand",
                        false,
                    )
                })?;
                CoilDefinitionV1::AroundCurve {
                    spine_object_id: spine.object_id,
                    spine_revision: spine.revision,
                    spine_layer_id: spine.layer_id,
                    radial_dir,
                    spine_length: axis_or_spine_length,
                }
            }
            _ => {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "unknown definition_kind in packet header",
                    false,
                ));
            }
        };

        let packet = Self {
            schema_version: version,
            family_id,
            operation,
            correlation: Correlation {
                session_id,
                request_id,
                document_id,
                document_revision,
            },
            effect_id,
            output_layer,
            ordered_inputs,
            consume_ids: Vec::new(),
            definition,
            options: CoilOptionsV1 {
                precedence,
                turns,
                pitch,
                entered_turns,
                entered_pitch,
                radius0,
                radius1,
                radius0_size_mode,
                radius1_size_mode,
                radius0_entered,
                radius1_entered,
                reverse_twist,
                flat,
                tolerance,
            },
            nurbs: PlannedNurbsV1 {
                degree: nurbs_degree,
                rational: false,
                spans: nurbs_spans,
                max_deviation,
                poles,
                knots,
            },
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        packet.validate()?;
        Ok(packet)
    }
}

// ---------------------------------------------------------------------------
// Math & Pure-Core Coil Planning Helpers
// ---------------------------------------------------------------------------

fn dot3(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: Point3, b: Point3) -> Point3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: Point3, b: Point3) -> Point3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(v: Point3, s: f64) -> Point3 {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn dist3(a: Point3, b: Point3) -> f64 {
    text::dist(a, b)
}

fn norm3(v: Point3) -> f64 {
    dot3(v, v).sqrt()
}

fn project_radial_candidates(
    axis_vec: Point3,
    candidates: &[Point3],
    err_msg: &'static str,
) -> Result<Point3, Error> {
    let axis_sq = dot3(axis_vec, axis_vec);
    if !axis_sq.is_finite() || axis_sq <= 1.0e-24 {
        return Err(make_error(ErrorCode::InvalidParameters, err_msg, false));
    }
    for &dir in candidates {
        let proj_scale = dot3(dir, axis_vec) / axis_sq;
        let projected = sub3(dir, scale3(axis_vec, proj_scale));
        let proj_sq = dot3(projected, projected);
        if proj_sq.is_finite() && proj_sq > RADIAL_PROJ_EPSILON_SQ {
            return Ok(projected);
        }
    }
    Err(make_error(ErrorCode::InvalidParameters, err_msg, false))
}

#[allow(clippy::too_many_arguments)]
fn plan_straight_coil_nurbs(
    start: Point3,
    end: Point3,
    radial: Point3,
    radius0: f64,
    radius1: f64,
    turns: f64,
    reverse: bool,
    tolerance: f64,
    flat: bool,
) -> Result<PlannedNurbsV1, Error> {
    let max_spans = (turns * MAX_SPANS_PER_TURN as f64).ceil().max(1.0) as usize;
    let pole_cap = 3 * (3 * max_spans + 1);
    let knot_cap = 3 * max_spans + 3;
    if pole_cap / 3 > MAX_PLANNED_POLES || knot_cap > MAX_PLANNED_KNOTS {
        return Err(make_error(
            ErrorCode::LimitExceeded,
            "requested coil spans exceed V1 buffer bounds",
            false,
        ));
    }
    let mut poles_buf = vec![0.0_f64; pole_cap];
    let mut knots_buf = vec![0.0_f64; knot_cap];
    let mut out_poles: u64 = 0;
    let mut out_knots: u64 = 0;
    let mut out_spans: u64 = 0;
    let mut out_dev: f64 = 0.0;
    // SAFETY: disjoint stack/Vec buffers sized from `pole_cap` and `knot_cap`.
    let rc = unsafe {
        narwhal_pure_core::coil::narwhal_pure_core_coil_plan(
            start.as_ptr(),
            end.as_ptr(),
            radial.as_ptr(),
            radius0,
            radius1,
            turns,
            u8::from(reverse),
            tolerance,
            u8::from(flat),
            poles_buf.as_mut_ptr(),
            pole_cap,
            knots_buf.as_mut_ptr(),
            knot_cap,
            &mut out_poles,
            &mut out_knots,
            &mut out_spans,
            &mut out_dev,
        )
    };
    if rc == PURE_CORE_ERR_INPUT {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "axis and radial direction must be non-zero",
            false,
        ));
    }
    if rc == PURE_CORE_ERR_TOLERANCE {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "requested coil tolerance was not achieved",
            false,
        ));
    }
    if rc != 0 {
        return Err(make_error(
            ErrorCode::HostFailed,
            format!("native coil planner refused input (status {rc})"),
            false,
        ));
    }
    unpack_planned_nurbs(
        &poles_buf,
        &knots_buf,
        out_poles as usize,
        out_knots as usize,
        out_spans,
        out_dev,
    )
}

struct AroundCurveCallOutput {
    rc: i32,
    poles: Vec<f64>,
    knots: Vec<f64>,
    out_poles: u64,
    out_knots: u64,
    out_spans: u64,
    out_degree: f64,
    out_length: f64,
    out_turns: f64,
    out_reason: u32,
}

#[allow(clippy::too_many_arguments)]
fn invoke_around_curve_plan(
    spine_order: usize,
    spine_knots: &[f64],
    spine_cvs: &[f64],
    spine_rational: bool,
    radial: Point3,
    radius0: f64,
    radius1: f64,
    turns_or_pitch: f64,
    use_pitch: bool,
    reverse: bool,
    tolerance: f64,
    pole_cap: usize,
    knot_cap: usize,
) -> AroundCurveCallOutput {
    let mut poles = vec![0.0_f64; pole_cap];
    let mut knots = vec![0.0_f64; knot_cap];
    let mut out_poles: u64 = 0;
    let mut out_knots: u64 = 0;
    let mut out_spans: u64 = 0;
    let mut out_degree: f64 = 0.0;
    let mut out_length: f64 = 0.0;
    let mut out_turns: f64 = 0.0;
    let mut out_reason: u32 = 0;
    // SAFETY: disjoint Vec/stack spans matching declared capacities.
    let rc = unsafe {
        narwhal_pure_core::coil::narwhal_pure_core_coil_around_curve_plan(
            spine_order,
            spine_knots.as_ptr(),
            spine_knots.len(),
            spine_cvs.as_ptr(),
            spine_cvs.len() / 4,
            u8::from(spine_rational),
            radial.as_ptr(),
            radius0,
            radius1,
            turns_or_pitch,
            u8::from(use_pitch),
            u8::from(reverse),
            tolerance,
            poles.as_mut_ptr(),
            pole_cap,
            knots.as_mut_ptr(),
            knot_cap,
            &mut out_poles,
            &mut out_knots,
            &mut out_spans,
            &mut out_degree,
            &mut out_length,
            &mut out_turns,
            &mut out_reason,
        )
    };
    AroundCurveCallOutput {
        rc,
        poles,
        knots,
        out_poles,
        out_knots,
        out_spans,
        out_degree,
        out_length,
        out_turns,
        out_reason,
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_around_curve_coil_nurbs(
    spine_degree: u32,
    spine_knots: &[f64],
    spine_cvs: &[f64],
    spine_rational: bool,
    radial: Point3,
    radius0: f64,
    radius1: f64,
    turns_or_pitch: f64,
    use_pitch: bool,
    reverse: bool,
    tolerance: f64,
) -> Result<(PlannedNurbsV1, f64, f64), Error> {
    let spine_order = (spine_degree as usize) + 1;
    let initial_spans = if !use_pitch && turns_or_pitch.is_finite() && turns_or_pitch > 0.0 {
        ((turns_or_pitch * MAX_SPANS_PER_TURN as f64).ceil() as usize).clamp(16, 131_072)
    } else {
        1024
    };
    let mut pole_cap = 3 * (3 * initial_spans + 1);
    let mut knot_cap = 3 * initial_spans + 3;

    let mut call = invoke_around_curve_plan(
        spine_order,
        spine_knots,
        spine_cvs,
        spine_rational,
        radial,
        radius0,
        radius1,
        turns_or_pitch,
        use_pitch,
        reverse,
        tolerance,
        pole_cap,
        knot_cap,
    );
    if call.rc == PURE_CORE_ERR_SIZE && call.out_poles > 0 && call.out_knots > 0 {
        pole_cap = call.out_poles as usize;
        knot_cap = call.out_knots as usize;
        if pole_cap / 3 > MAX_PLANNED_POLES || knot_cap > MAX_PLANNED_KNOTS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "around-curve coil NURBS exceeds V1 buffer bounds",
                false,
            ));
        }
        call = invoke_around_curve_plan(
            spine_order,
            spine_knots,
            spine_cvs,
            spine_rational,
            radial,
            radius0,
            radius1,
            turns_or_pitch,
            use_pitch,
            reverse,
            tolerance,
            pole_cap,
            knot_cap,
        );
    }

    if call.rc == PURE_CORE_ERR_INPUT || call.rc == PURE_CORE_ERR_TOLERANCE {
        let msg = match call.out_reason {
            1 => "around-curve coil parameters must be finite; radii, turns and tolerance must be positive",
            2 => "spine curve is degenerate or has zero length",
            3 => "spine start tangent and radial direction must not be parallel",
            4 => "requested coil tolerance was not achieved",
            5 => "around-curve coil arithmetic could not resolve a finite curve",
            _ => "around-curve coil parameters refused",
        };
        return Err(make_error(ErrorCode::InvalidParameters, msg, false));
    }
    if call.rc != 0 {
        return Err(make_error(
            ErrorCode::HostFailed,
            format!(
                "native around-curve coil planner failed (status {})",
                call.rc
            ),
            false,
        ));
    }
    let nurbs = unpack_planned_nurbs(
        &call.poles,
        &call.knots,
        call.out_poles as usize,
        call.out_knots as usize,
        call.out_spans,
        call.out_degree,
    )?;
    if !call.out_length.is_finite()
        || call.out_length <= AXIS_EPSILON
        || !call.out_turns.is_finite()
        || call.out_turns <= 0.0
    {
        return Err(make_error(
            ErrorCode::InvalidParameters,
            "around-curve coil returned invalid spine length or turn count",
            false,
        ));
    }
    Ok((nurbs, call.out_length, call.out_turns))
}

fn unpack_planned_nurbs(
    poles_buf: &[f64],
    knots_buf: &[f64],
    pole_values: usize,
    knot_values: usize,
    spans_u64: u64,
    max_deviation: f64,
) -> Result<PlannedNurbsV1, Error> {
    if pole_values > poles_buf.len()
        || knot_values > knots_buf.len()
        || !pole_values.is_multiple_of(3)
        || pole_values < 12
    {
        return Err(make_error(
            ErrorCode::HostFailed,
            "coil planner returned invalid pole/knot buffer counts",
            false,
        ));
    }
    let pole_count = pole_values / 3;
    let spans = u32::try_from(spans_u64).map_err(|_| {
        make_error(
            ErrorCode::LimitExceeded,
            "coil NURBS span count exceeds u32",
            false,
        )
    })?;
    let mut poles = Vec::with_capacity(pole_count);
    for chunk in poles_buf[..pole_values].chunks_exact(3) {
        poles.push([chunk[0], chunk[1], chunk[2]]);
    }
    let knots = knots_buf[..knot_values].to_vec();
    Ok(PlannedNurbsV1 {
        degree: 3,
        rational: false,
        spans,
        max_deviation,
        poles,
        knots,
    })
}

// ---------------------------------------------------------------------------
// Session State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct CoilPolicyState {
    precedence: CoilPrecedence,
    turns: f64,
    pitch: f64,
    reverse_twist: bool,
    vertical: bool,
    around_curve: bool,
    flat: bool,
    size_mode: SizeMode,
    around_radial_hint: Option<Point3>,
    around_size_modes: [Option<SizeMode>; 2],
    locked_axis: Option<f64>,
    locked_radius: Option<f64>,
    selected_spine: Option<Arc<SpineCurveInput>>,
    sticky_radius0: f64,
    sticky_radius1: f64,
}

#[derive(Clone, Debug, PartialEq)]
enum SessionPhase {
    Prompting,
    AwaitClaim {
        packet: Box<PacketV1>,
        claimed: bool,
    },
    Closed,
}

/// Snapshot for session-local `UndoStep` rollback before any packet is emitted.
#[derive(Clone, Debug)]
struct PromptCheckpoint {
    protocol: Protocol,
    policy: CoilPolicyState,
}

/// Offline V1 native session for `Helix` and `Spiral`.
///
/// Intentionally does not implement `Clone` so a pending claimable effect
/// cannot be duplicated across two session handles.
#[derive(Debug)]
pub struct Session {
    session_id: u64,
    document_id: DocumentId,
    observed_revision: u64,
    last_request_id: u64,
    next_effect_id: u64,
    operation: CoilOperation,
    frame: CPlaneFrame,
    model_unit: String,
    tolerance: f64,
    output_layer: u32,
    known_spines: Vec<Arc<SpineCurveInput>>,
    preselected_spine: Option<Arc<SpineCurveInput>>,
    protocol: Protocol,
    policy: CoilPolicyState,
    undo_stack: Vec<PromptCheckpoint>,
    phase: SessionPhase,
}

impl Session {
    /// Starts a new `Helix` or `Spiral` session from a version=1 / size-tagged
    /// initial snapshot.
    pub fn begin(input: Input) -> Result<(Self, Step), Error> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported Input schema_version {}; expected {}",
                    input.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if input.struct_size as usize != size_of::<InputHeaderC>() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed Input struct_size {}; expected {}",
                    input.struct_size,
                    size_of::<InputHeaderC>()
                ),
                false,
            ));
        }
        if input.reserved != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "Input reserved bits must be zero",
                false,
            ));
        }
        validate_correlation(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(make_error(
                ErrorCode::OutOfOrderRequest,
                "Session::begin requires correlation.request_id == 1",
                false,
            ));
        }
        validate_frame(&input.frame)?;
        validate_text(&input.model_unit, "model_unit")?;
        if input.model_unit.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "model_unit must not be empty",
                false,
            ));
        }
        if !input.tolerance.is_finite() || input.tolerance <= 0.0 {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "tolerance must be finite and positive",
                false,
            ));
        }
        let sticky_r0 = input.sticky_radius0.unwrap_or(DEFAULT_RADIUS0);
        let sticky_r1 = input.sticky_radius1.unwrap_or(DEFAULT_RADIUS1);
        if !sticky_r0.is_finite() || sticky_r0 <= 0.0 || !sticky_r1.is_finite() || sticky_r1 < 0.0 {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                "sticky defaults must be finite (radius0 > 0, radius1 >= 0)",
                false,
            ));
        }
        if input.known_spines.len() > MAX_KNOWN_SPINES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "known_spines exceeds MAX_KNOWN_SPINES",
                false,
            ));
        }
        if let Some(spine) = &input.preselected_spine {
            validate_spine_envelope(spine)?;
        }
        for spine in &input.known_spines {
            validate_spine_envelope(spine)?;
        }

        let desc = input.operation.descriptor();
        if desc.validate().is_err() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "invalid protocol descriptor",
                false,
            ));
        }

        let mut protocol = Protocol::new(desc);
        let p_ctx = ProtocolContext {
            cplane: input.frame.to_protocol_cplane(),
            model_unit: &input.model_unit,
            selection: &[],
        };
        let _ = protocol.begin(&p_ctx);

        let session = Self {
            session_id: input.correlation.session_id,
            document_id: input.correlation.document_id,
            observed_revision: input.correlation.document_revision,
            last_request_id: input.correlation.request_id,
            next_effect_id: 1,
            operation: input.operation,
            frame: input.frame,
            model_unit: input.model_unit,
            tolerance: input.tolerance,
            output_layer: input.output_layer,
            known_spines: input.known_spines.into_iter().map(Arc::new).collect(),
            preselected_spine: input.preselected_spine.map(Arc::new),
            protocol,
            policy: CoilPolicyState {
                precedence: CoilPrecedence::Turns,
                turns: DEFAULT_TURNS,
                pitch: DEFAULT_PITCH,
                reverse_twist: false,
                vertical: false,
                around_curve: false,
                flat: false,
                size_mode: SizeMode::Radius,
                around_radial_hint: None,
                around_size_modes: [None, None],
                locked_axis: None,
                locked_radius: None,
                selected_spine: None,
                sticky_radius0: sticky_r0,
                sticky_radius1: sticky_r1,
            },
            undo_stack: Vec::new(),
            phase: SessionPhase::Prompting,
        };
        let prompt = session.prompt();
        Ok((
            session,
            Step {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions: vec![ControllerAction::Prompt(prompt.clone())],
                outcome: StepOutcome::AwaitInput {
                    prompt,
                    diagnostic: None,
                },
            },
        ))
    }

    /// Returns true once the session has finished (`Done`, `Cancelled`, or terminal `Refused`).
    pub fn is_closed(&self) -> bool {
        matches!(self.phase, SessionPhase::Closed)
    }

    /// Returns the pending claimable packet if awaiting claim/acknowledgement.
    pub fn pending_packet(&self) -> Option<&PacketV1> {
        match &self.phase {
            SessionPhase::AwaitClaim { packet, .. } => Some(packet),
            _ => None,
        }
    }

    /// Returns true when the pending packet has already been claimed.
    pub fn is_claimed(&self) -> bool {
        matches!(self.phase, SessionPhase::AwaitClaim { claimed: true, .. })
    }

    /// Current formatted prompt, including sticky `<value>` when applicable.
    pub fn prompt(&self) -> String {
        if self.protocol.has_pending_option() || self.policy.around_curve {
            return self.protocol.prompt();
        }
        let idx = self.protocol.step_index;
        let base_steps = self.operation.base_steps();
        let active_steps = self.protocol.steps();
        let sticky_val = match (self.operation, idx) {
            (CoilOperation::Helix, 2) | (CoilOperation::Spiral, 2) => {
                Some(self.policy.sticky_radius0)
            }
            (CoilOperation::Spiral, 3) => Some(self.policy.sticky_radius1),
            _ => None,
        };
        if let (Some(val), Some(base_step), Some(cur_step)) =
            (sticky_val, base_steps.get(idx), active_steps.get(idx))
        {
            if base_step == cur_step {
                let label = cur_step.0.trim_end_matches(':');
                let with_default = format!("{label} <{val:.3}>:");
                return self.protocol.prompt_with_base(Some(&with_default));
            }
        }
        self.protocol.prompt()
    }

    /// Returns a read-only snapshot of live session state.
    pub fn snapshot(&self) -> SessionSnapshot {
        let pending_option = self
            .protocol
            .pending_option()
            .and_then(|i| self.protocol.option_spec(i))
            .map(|o| o.name.clone());
        SessionSnapshot {
            operation: self.operation,
            step_index: self.protocol.step_index,
            step_count: self.protocol.steps().len(),
            pending_option,
            vertical: self.policy.vertical,
            around_curve: self.policy.around_curve,
            flat: self.policy.flat,
            reverse_twist: self.policy.reverse_twist,
            precedence: self.policy.precedence,
            size_mode: self.policy.size_mode,
            turns: self.policy.turns,
            pitch: self.policy.pitch,
            locked_axis: self.policy.locked_axis,
            locked_radius: self.policy.locked_radius,
            prompt: self.prompt(),
        }
    }

    fn radius_step_index(&self) -> usize {
        if self.policy.around_curve {
            1
        } else {
            2
        }
    }

    fn push_checkpoint(&mut self) {
        let checkpoint = PromptCheckpoint {
            protocol: self.protocol.clone(),
            policy: self.policy.clone(),
        };
        self.push_explicit_checkpoint(checkpoint);
    }

    fn push_explicit_checkpoint(&mut self, checkpoint: PromptCheckpoint) {
        const MAX_UNDO_CHECKPOINTS: usize = 256;
        if self.undo_stack.len() >= MAX_UNDO_CHECKPOINTS {
            let excess = self.undo_stack.len() + 1 - MAX_UNDO_CHECKPOINTS;
            self.undo_stack.drain(0..excess);
        }
        self.undo_stack.push(checkpoint);
    }

    /// Feeds one interactive input into the session. Any envelope/correlation
    /// refusal or `Busy` leaves session state untouched so retries succeed.
    pub fn feed(&mut self, event: Event) -> Result<Step, Error> {
        if event.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported Event schema_version {}; expected {}",
                    event.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if event.struct_size as usize != size_of::<EventHeaderC>() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed Event struct_size {}; expected {}",
                    event.struct_size,
                    size_of::<EventHeaderC>()
                ),
                false,
            ));
        }
        if event.reserved != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "Event reserved bits must be zero",
                false,
            ));
        }
        validate_correlation(&event.correlation)?;
        if event.correlation.session_id != self.session_id
            || event.correlation.document_id != self.document_id
        {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "event session_id or document_id does not match active session",
                false,
            ));
        }
        if event.correlation.request_id == self.last_request_id {
            return Err(make_error(
                ErrorCode::DuplicateRequest,
                format!("duplicate request_id {}", event.correlation.request_id),
                false,
            ));
        }
        if event.correlation.request_id != self.last_request_id + 1 {
            return Err(make_error(
                ErrorCode::OutOfOrderRequest,
                format!(
                    "out-of-order request_id {}; expected {}",
                    event.correlation.request_id,
                    self.last_request_id + 1
                ),
                false,
            ));
        }
        if event.correlation.document_revision < self.observed_revision {
            return Err(make_error(
                ErrorCode::StaleRevision,
                format!(
                    "stale document_revision {} < observed {}",
                    event.correlation.document_revision, self.observed_revision
                ),
                false,
            ));
        }

        match &self.phase {
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::AlreadyComplete,
                    "session is already closed",
                    false,
                ));
            }
            SessionPhase::AwaitClaim { .. } => {
                return Err(make_error(
                    ErrorCode::Busy,
                    "cannot feed input while an effect packet is pending acknowledgement",
                    false,
                ));
            }
            SessionPhase::Prompting => {}
        }

        // Validate payload bounds before advancing watermarks.
        match &event.value {
            EventValue::Text(raw) => validate_text(raw, "input text")?,
            EventValue::Point(pt) => {
                if !point_is_finite(*pt) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        "point input contains non-finite coordinate",
                        false,
                    ));
                }
            }
            EventValue::SelectSpine(spine) => validate_spine_envelope(spine)?,
            EventValue::Enter | EventValue::Cancel | EventValue::UndoStep => {}
        }

        self.observed_revision = event.correlation.document_revision;
        self.last_request_id = event.correlation.request_id;

        match event.value {
            EventValue::Cancel => Ok(self.cancel_step(
                event.correlation,
                format!("{} cancelled", self.operation.command_name()),
            )),
            EventValue::UndoStep => Ok(self.handle_undo_step(event.correlation)),
            EventValue::Enter => Ok(self.handle_text_input(event.correlation, "")),
            EventValue::Text(raw) => Ok(self.handle_text_input(event.correlation, &raw)),
            EventValue::Point(pt) => Ok(self.handle_point_input(event.correlation, pt)),
            EventValue::SelectSpine(spine) => {
                Ok(self.handle_select_spine(event.correlation, Arc::new(spine)))
            }
        }
    }

    fn handle_undo_step(&mut self, correlation: Correlation) -> Step {
        match self.undo_stack.pop() {
            Some(checkpoint) => {
                self.protocol = checkpoint.protocol;
                self.policy = checkpoint.policy;
                self.stay_step(correlation, Some("Undid last session step".to_string()))
            }
            None => self.stay_step(correlation, Some("Nothing to undo in session".to_string())),
        }
    }

    fn handle_text_input(&mut self, correlation: Correlation, raw: &str) -> Step {
        let trimmed = strip(raw);

        // 1. Pending option sub-prompt handles its own Enter / value / invalid-Turns re-ask.
        if self.protocol.has_pending_option() {
            return self.feed_protocol_option(correlation, raw);
        }

        // 2. Option / mode matching (numeric_input_wins is enforced by Protocol).
        if !trimmed.is_empty() {
            let p_ctx = ProtocolContext {
                cplane: self.frame.to_protocol_cplane(),
                model_unit: &self.model_unit,
                selection: &[],
            };
            if self.protocol.matches_option(raw, &p_ctx) {
                return self.feed_protocol_option(correlation, raw);
            }
        }

        // 3. Step-specific logic.
        let step_idx = self.protocol.step_index;
        if self.policy.around_curve && step_idx == 0 {
            return self.handle_around_curve_text_selection(correlation, trimmed);
        }

        // Helix Vertical axis lock at step 1 ("End of axis:").
        if self.operation == CoilOperation::Helix
            && self.policy.vertical
            && step_idx == 1
            && self.protocol.args.len() == 1
        {
            if !trimmed.is_empty() {
                if let Ok(val) = text::parse_number(trimmed, &self.model_unit) {
                    if !val.is_finite() {
                        return self.refuse_non_terminal(
                            correlation,
                            ErrorCode::NonFiniteValue,
                            "Axis length must be finite",
                        );
                    }
                    self.push_checkpoint();
                    self.policy.locked_axis = Some(val);
                    return self.stay_step(correlation, None);
                }
                if let Some(start) = self.first_point_arg() {
                    match text::parse_point(
                        trimmed,
                        &self.frame.to_protocol_cplane(),
                        Some(start),
                        &self.model_unit,
                    ) {
                        Ok(pt) => {
                            self.push_checkpoint();
                            self.policy.locked_axis = None;
                            let dist = dot3(sub3(pt, start), self.frame.z_axis);
                            let step = self.protocol.advance_arg(Arg::Number(dist));
                            return self.finish_protocol_step(correlation, step);
                        }
                        Err(msg) => return self.stay_step(correlation, Some(msg)),
                    }
                }
            } else if let Some(val) = self.policy.locked_axis {
                self.push_checkpoint();
                self.policy.locked_axis = None;
                let step = self.protocol.advance_arg(Arg::Number(val));
                return self.finish_protocol_step(correlation, step);
            }
        }

        // Spiral Vertical distance parsing at step 1 (no lock).
        if self.operation == CoilOperation::Spiral
            && self.policy.vertical
            && step_idx == 1
            && self.protocol.args.len() == 1
            && !trimmed.is_empty()
        {
            if let Ok(val) = text::parse_number(trimmed, &self.model_unit) {
                self.push_checkpoint();
                let step = self.protocol.advance_arg(Arg::Number(val));
                return self.finish_protocol_step(correlation, step);
            }
            if let Some(start) = self.first_point_arg() {
                match text::parse_point(
                    trimmed,
                    &self.frame.to_protocol_cplane(),
                    Some(start),
                    &self.model_unit,
                ) {
                    Ok(pt) => {
                        self.push_checkpoint();
                        let dist = dot3(sub3(pt, start), self.frame.z_axis);
                        let step = self.protocol.advance_arg(Arg::Number(dist));
                        return self.finish_protocol_step(correlation, step);
                    }
                    Err(msg) => return self.stay_step(correlation, Some(msg)),
                }
            }
        }

        // Shared first-radius lock (Helix radius step, or Spiral first radius step).
        let radius_idx = self.radius_step_index();
        if step_idx == radius_idx && self.protocol.args.len() == radius_idx {
            if !trimmed.is_empty() {
                if let Ok(val) = text::parse_number(trimmed, &self.model_unit) {
                    if !val.is_finite() {
                        return self.refuse_non_terminal(
                            correlation,
                            ErrorCode::NonFiniteValue,
                            "Radius must be finite",
                        );
                    }
                    self.push_checkpoint();
                    self.policy.locked_radius = Some(val);
                    return self.stay_step(correlation, None);
                }
            }
            if let Some(locked) = self.policy.locked_radius {
                if trimmed.is_empty() || trimmed.contains(',') || trimmed.contains('<') {
                    let parsed_hint = if trimmed.contains(',') || trimmed.contains('<') {
                        if self.policy.around_curve {
                            match self.compute_around_radial_pick_text(trimmed) {
                                Ok((_, hint)) => Some(hint),
                                Err(msg) => {
                                    return self.stay_step(
                                        correlation,
                                        Some(format!("{}: {msg}", self.operation.command_name())),
                                    );
                                }
                            }
                        } else {
                            let Some(base) = self.first_point_arg() else {
                                return self.stay_step(
                                    correlation,
                                    Some(
                                        "there is no reference point to measure that distance from"
                                            .into(),
                                    ),
                                );
                            };
                            if let Err(msg) = text::parse_point(
                                trimmed,
                                &self.frame.to_protocol_cplane(),
                                Some(base),
                                &self.model_unit,
                            ) {
                                return self.stay_step(correlation, Some(msg));
                            }
                            None
                        }
                    } else {
                        None
                    };
                    self.push_checkpoint();
                    self.policy.locked_radius = None;
                    if let Some(Some(hint)) = parsed_hint {
                        self.policy.around_radial_hint = Some(hint);
                    }
                    if self.policy.around_curve {
                        self.policy.around_size_modes[0] = Some(self.policy.size_mode);
                    }
                    let step = self.protocol.advance_arg(Arg::Number(locked));
                    return self.finish_protocol_step(correlation, step);
                }
            }
        }

        // Empty Enter: sticky default if active, else cancel.
        if trimmed.is_empty() {
            if let Some(sticky) = self.active_sticky_default() {
                self.push_checkpoint();
                let step = self.protocol.advance_arg(Arg::Number(sticky));
                return self.finish_protocol_step(correlation, step);
            }
            return self.cancel_step(
                correlation,
                format!("{} cancelled", self.operation.command_name()),
            );
        }

        // Radius distance parsing when unlocked (point pick or second radius).
        if self.policy.around_curve && step_idx >= 1 {
            let slot = step_idx.saturating_sub(1).min(1);
            if let Ok(val) = text::parse_number(trimmed, &self.model_unit) {
                self.push_checkpoint();
                if let Some(entry) = self.policy.around_size_modes.get_mut(slot) {
                    *entry = Some(self.policy.size_mode);
                }
                let step = self.protocol.advance_arg(Arg::Number(val));
                return self.finish_protocol_step(correlation, step);
            }
            let base = if step_idx == 1 {
                self.spine_start_point()
            } else {
                self.spine_end_point()
            };
            let Some(base) = base else {
                return self.refuse_terminal(
                    correlation,
                    ErrorCode::MissingOrStaleIdentity,
                    "no spine curve selected",
                );
            };
            let pt = match text::parse_point(
                trimmed,
                &self.frame.to_protocol_cplane(),
                Some(base),
                &self.model_unit,
            ) {
                Ok(p) => p,
                Err(msg) => return self.stay_step(correlation, Some(msg)),
            };
            self.push_checkpoint();
            if let Some(entry) = self.policy.around_size_modes.get_mut(slot) {
                *entry = Some(self.policy.size_mode);
            }
            let val = if step_idx == 1 {
                self.record_around_radial_from_point(pt)
            } else {
                dist3(base, pt)
            };
            let step = self.protocol.advance_arg(Arg::Number(val));
            return self.finish_protocol_step(correlation, step);
        }

        // Straight-axis radius step(s) (point pick or Spiral second radius number).
        if !self.policy.around_curve && step_idx >= 2 {
            if let Ok(val) = text::parse_number(trimmed, &self.model_unit) {
                self.push_checkpoint();
                let step = self.protocol.advance_arg(Arg::Number(val));
                return self.finish_protocol_step(correlation, step);
            }
            let base = if step_idx == 2 {
                self.first_point_arg()
            } else {
                self.resolved_axis_end()
            };
            let Some(base) = base else {
                return self.stay_step(
                    correlation,
                    Some("there is no reference point to measure that distance from".into()),
                );
            };
            let pt = match text::parse_point(
                trimmed,
                &self.frame.to_protocol_cplane(),
                Some(base),
                &self.model_unit,
            ) {
                Ok(p) => p,
                Err(msg) => return self.stay_step(correlation, Some(msg)),
            };
            self.push_checkpoint();
            let step = self.protocol.advance_arg(Arg::Number(dist3(base, pt)));
            return self.finish_protocol_step(correlation, step);
        }

        // General step (Start of axis / End of axis point).
        let prev = PromptCheckpoint {
            protocol: self.protocol.clone(),
            policy: self.policy.clone(),
        };
        let step = {
            let p_ctx = ProtocolContext {
                cplane: self.frame.to_protocol_cplane(),
                model_unit: &self.model_unit,
                selection: &[],
            };
            self.protocol.feed_text(raw, &p_ctx)
        };
        let changed = !matches!(step.next, crate::protocol::Next::Continue)
            || self.protocol.step_index != prev.protocol.step_index
            || self.protocol.args.len() != prev.protocol.args.len()
            || self.protocol.pending_option() != prev.protocol.pending_option();
        if changed {
            self.push_explicit_checkpoint(prev);
        }
        self.finish_protocol_step(correlation, step)
    }

    fn handle_point_input(&mut self, correlation: Correlation, pt: Point3) -> Step {
        if self.protocol.has_pending_option() {
            return self.refuse_non_terminal(
                correlation,
                ErrorCode::UnsupportedInput,
                "point pick is not valid while an option value is pending",
            );
        }
        let step_idx = self.protocol.step_index;
        if self.policy.around_curve && step_idx == 0 {
            return self.refuse_non_terminal(
                correlation,
                ErrorCode::UnsupportedInput,
                format!(
                    "{}: point pick is not valid at 'Select curve:'",
                    self.operation.command_name()
                ),
            );
        }

        // Vertical axis point pick -> signed projection onto CPlane normal.
        if self.policy.vertical && step_idx == 1 {
            if let Some(start) = self.first_point_arg() {
                self.push_checkpoint();
                self.policy.locked_axis = None;
                let dist = dot3(sub3(pt, start), self.frame.z_axis);
                let step = self.protocol.advance_arg(Arg::Number(dist));
                return self.finish_protocol_step(correlation, step);
            }
        }

        // Locked radius + point pick -> commits locked radius (and records radial hint).
        let radius_idx = self.radius_step_index();
        if step_idx == radius_idx {
            if let Some(locked) = self.policy.locked_radius {
                self.push_checkpoint();
                self.policy.locked_radius = None;
                if self.policy.around_curve {
                    let _ = self.record_around_radial_from_point(pt);
                    self.policy.around_size_modes[0] = Some(self.policy.size_mode);
                }
                let step = self.protocol.advance_arg(Arg::Number(locked));
                return self.finish_protocol_step(correlation, step);
            }
        }

        // Unlocked AroundCurve radius point pick.
        if self.policy.around_curve && step_idx >= 1 {
            self.push_checkpoint();
            let slot = step_idx.saturating_sub(1).min(1);
            if let Some(entry) = self.policy.around_size_modes.get_mut(slot) {
                *entry = Some(self.policy.size_mode);
            }
            let val = if step_idx == 1 {
                self.record_around_radial_from_point(pt)
            } else if let Some(end_pt) = self.spine_end_point() {
                dist3(end_pt, pt)
            } else {
                0.0
            };
            let step = self.protocol.advance_arg(Arg::Number(val));
            return self.finish_protocol_step(correlation, step);
        }

        // Straight-axis Spiral second radius measures from axis end (not axis start).
        if !self.policy.around_curve && step_idx == 3 {
            if let Some(end_pt) = self.resolved_axis_end() {
                self.push_checkpoint();
                let step = self.protocol.advance_arg(Arg::Number(dist3(end_pt, pt)));
                return self.finish_protocol_step(correlation, step);
            }
        }

        // Straight-axis step 0 / step 1 / Helix radius step 2 (measured from axis start).
        self.push_checkpoint();
        let step = if !self.policy.around_curve && step_idx == 2 {
            match self.first_point_arg() {
                Some(start) => self.protocol.advance_arg(Arg::Number(dist3(start, pt))),
                None => crate::protocol::Step {
                    message: Some(
                        "there is no reference point to measure that distance from".into(),
                    ),
                    next: crate::protocol::Next::Continue,
                    clear_selection: false,
                },
            }
        } else {
            self.protocol
                .feed_point(pt)
                .unwrap_or(crate::protocol::Step {
                    message: Some("point input is not valid at this step".into()),
                    next: crate::protocol::Next::Continue,
                    clear_selection: false,
                })
        };
        self.finish_protocol_step(correlation, step)
    }

    fn handle_select_spine(
        &mut self,
        correlation: Correlation,
        spine: Arc<SpineCurveInput>,
    ) -> Step {
        if self.protocol.has_pending_option() {
            return self.refuse_non_terminal(
                correlation,
                ErrorCode::UnsupportedInput,
                "spine selection is not valid while an option value is pending",
            );
        }
        if !self.policy.around_curve || self.protocol.step_index != 0 {
            return self.refuse_non_terminal(
                correlation,
                ErrorCode::UnsupportedInput,
                format!(
                    "{}: SelectSpine is only valid at 'Select curve:' in AroundCurve mode",
                    self.operation.command_name()
                ),
            );
        }
        self.accept_spine_candidate(correlation, spine)
    }

    fn handle_around_curve_text_selection(
        &mut self,
        correlation: Correlation,
        trimmed: &str,
    ) -> Step {
        let cmd = self.operation.command_name();
        if trimmed.is_empty() {
            if let Some(pre) = self.preselected_spine.clone() {
                return self.accept_spine_candidate(correlation, pre);
            }
            return self.stay_step(
                correlation,
                Some(format!(
                    "{cmd}: no curve selected -- select a curve, then press Enter"
                )),
            );
        }
        let wanted = trimmed.to_lowercase();
        let matches: Vec<Arc<SpineCurveInput>> = self
            .known_spines
            .iter()
            .filter(|s| s.display_name.to_lowercase() == wanted)
            .cloned()
            .collect();
        match matches.as_slice() {
            [] => self.stay_step(
                correlation,
                Some(format!("{cmd}: no curve named '{trimmed}'")),
            ),
            [single] => self.accept_spine_candidate(correlation, Arc::clone(single)),
            _ => self.refuse_terminal(
                correlation,
                ErrorCode::InvalidIdentity,
                format!("{cmd}: spine name '{trimmed}' is ambiguous without stable ID"),
            ),
        }
    }

    fn accept_spine_candidate(
        &mut self,
        correlation: Correlation,
        spine: Arc<SpineCurveInput>,
    ) -> Step {
        let cmd = self.operation.command_name();
        if spine.missing || spine.revision != correlation.document_revision {
            return self.refuse_terminal(
                correlation,
                ErrorCode::MissingOrStaleIdentity,
                format!(
                    "{cmd}: '{}' has missing or stale identity (item rev {}, doc rev {})",
                    spine.display_name, spine.revision, correlation.document_revision
                ),
            );
        }
        match &spine.capability {
            SpineCapability::DisplayProxyOnly => {
                return self.refuse_terminal(
                    correlation,
                    ErrorCode::MissingExactCapability,
                    format!(
                        "{cmd}: '{}' lacks authoritative NURBS spine capability (display-proxy tessellation refused)",
                        spine.display_name
                    ),
                );
            }
            SpineCapability::NotACurve => {
                return self.stay_step(
                    correlation,
                    Some(format!(
                        "{cmd}: {} is not a curve -- select a curve",
                        spine.display_name
                    )),
                );
            }
            SpineCapability::NoNurbsForm => {
                return self.refuse_terminal(
                    correlation,
                    ErrorCode::MissingExactCapability,
                    format!(
                        "{cmd}: '{}' could not be represented as NURBS",
                        spine.display_name
                    ),
                );
            }
            SpineCapability::MissingOrStale => {
                return self.refuse_terminal(
                    correlation,
                    ErrorCode::MissingOrStaleIdentity,
                    format!("{cmd}: '{}' is missing or stale", spine.display_name),
                );
            }
            SpineCapability::ExactNurbs { .. } => {}
        }
        self.push_checkpoint();
        let label = spine.display_name.clone();
        self.policy.selected_spine = Some(spine);
        let step = self.protocol.advance_arg(Arg::Text(label));
        self.finish_protocol_step(correlation, step)
    }

    fn feed_protocol_option(&mut self, correlation: Correlation, raw: &str) -> Step {
        let prev = PromptCheckpoint {
            protocol: self.protocol.clone(),
            policy: self.policy.clone(),
        };
        let prev_pending_opt = self.protocol.pending_option();
        let (step, opt_event) = {
            let p_ctx = ProtocolContext {
                cplane: self.frame.to_protocol_cplane(),
                model_unit: &self.model_unit,
                selection: &[],
            };
            self.protocol.feed_text_with_option_event(raw, &p_ctx)
        };
        let cmd = self.operation.command_name();
        let mut state_changed = false;
        let diag = match opt_event {
            Some(OptionEvent::Set(name, value)) => match name.as_str() {
                "Diameter/Radius" => {
                    let text_val = match value {
                        Value::Text(t) => t,
                        _ => String::new(),
                    };
                    self.policy.size_mode = if text_val.to_ascii_lowercase().starts_with('d') {
                        SizeMode::Diameter
                    } else {
                        SizeMode::Radius
                    };
                    self.refresh_radius_step_labels();
                    state_changed = true;
                    Some(format!(
                        "{cmd}: size input is {}",
                        self.policy.size_mode.as_str()
                    ))
                }
                "Turns" | "Pitch" => {
                    let number = match value {
                        Value::Number(v) => v,
                        _ => f64::NAN,
                    };
                    let prev_num = if name == "Turns" {
                        self.policy.turns
                    } else {
                        self.policy.pitch
                    };
                    if !number.is_finite() || number <= 0.0 {
                        self.protocol
                            .set_option_value(&name, Value::Number(prev_num));
                        if name == "Turns" {
                            if let Some(idx) = self
                                .protocol
                                .descriptor()
                                .options
                                .iter()
                                .position(|o| o.name == "Turns")
                            {
                                self.protocol.set_pending_option(Some(idx));
                            }
                            state_changed = self.protocol.pending_option() != prev_pending_opt;
                            Some("Number must be bigger than or equal to 1.49012e-08".to_string())
                        } else {
                            state_changed = self.protocol.pending_option() != prev_pending_opt;
                            Some(format!("{cmd}: {name} must be greater than zero"))
                        }
                    } else {
                        state_changed = true;
                        if name == "Turns" {
                            self.policy.turns = number;
                            self.policy.precedence = CoilPrecedence::Turns;
                        } else {
                            self.policy.pitch = number;
                            self.policy.precedence = CoilPrecedence::Pitch;
                        }
                        Some(format!(
                            "{cmd}: {name}={} takes precedence",
                            text::format_g(number)
                        ))
                    }
                }
                _ => {
                    state_changed = self.protocol.pending_option() != prev_pending_opt
                        || self.protocol.step_index != prev.protocol.step_index
                        || self.protocol.args.len() != prev.protocol.args.len();
                    step.message
                }
            },
            Some(OptionEvent::Mode(name)) => match name.as_str() {
                "AroundCurve" => {
                    if self.protocol.step_index > 0 || !self.protocol.args.is_empty() {
                        Some(format!(
                            "{cmd}: AroundCurve must be chosen before the axis start"
                        ))
                    } else if self.policy.vertical {
                        Some(format!(
                            "{cmd}: AroundCurve cannot be combined with Vertical"
                        ))
                    } else if self.policy.flat {
                        Some(format!("{cmd}: AroundCurve cannot be combined with Flat"))
                    } else {
                        state_changed = true;
                        self.policy.around_curve = true;
                        self.policy.around_radial_hint = None;
                        self.policy.around_size_modes = [None, None];
                        self.policy.locked_radius = None;
                        let mut steps = vec![("Select curve:".to_string(), StepKind::Objects)];
                        for (orig, kind) in self.operation.base_steps().into_iter().skip(2) {
                            let label = if self.policy.size_mode == SizeMode::Diameter {
                                to_diameter_label(&orig)
                            } else {
                                orig
                            };
                            steps.push((label, kind));
                        }
                        self.protocol.set_steps(steps);
                        Some(format!("{cmd}: AroundCurve -- select a spine curve"))
                    }
                }
                "Vertical" => {
                    if self.policy.around_curve {
                        Some(format!(
                            "{cmd}: Vertical cannot be combined with AroundCurve"
                        ))
                    } else if self.protocol.step_index > 1 {
                        Some(format!(
                            "{cmd}: Vertical must be chosen before the axis end"
                        ))
                    } else {
                        state_changed = true;
                        self.policy.vertical = true;
                        let axis_label = match self.operation {
                            CoilOperation::Helix => "End of axis:",
                            CoilOperation::Spiral => "Axis length:",
                        };
                        let mut steps = self.protocol.steps().to_vec();
                        if let Some(slot) = steps.get_mut(1) {
                            *slot = (axis_label.to_string(), StepKind::Distance);
                        }
                        self.protocol.set_steps(steps);
                        Some(format!("{cmd}: axis is vertical to the construction plane"))
                    }
                }
                "Flat" => {
                    if self.policy.around_curve {
                        Some("Spiral: Flat cannot be combined with AroundCurve".to_string())
                    } else {
                        state_changed = true;
                        self.policy.flat = true;
                        Some(
                            "Spiral: Flat=Yes -- the curve remains in the axis-start plane"
                                .to_string(),
                        )
                    }
                }
                "ReverseTwist" => {
                    state_changed = true;
                    self.policy.reverse_twist = !self.policy.reverse_twist;
                    Some(format!(
                        "{cmd}: ReverseTwist={}",
                        if self.policy.reverse_twist {
                            "Yes"
                        } else {
                            "No"
                        }
                    ))
                }
                "Mode" => Some(format!(
                    "{cmd}: {} takes precedence; ReverseTwist={}",
                    self.policy.precedence.as_str(),
                    if self.policy.reverse_twist {
                        "Yes"
                    } else {
                        "No"
                    }
                )),
                _ => step.message,
            },
            None => {
                state_changed = self.protocol.pending_option() != prev_pending_opt
                    || self.protocol.step_index != prev.protocol.step_index
                    || self.protocol.args.len() != prev.protocol.args.len();
                step.message
            }
        };
        if state_changed {
            self.push_explicit_checkpoint(prev);
        }
        self.stay_step(correlation, diag)
    }

    fn refresh_radius_step_labels(&mut self) {
        let base_steps = self.operation.base_steps();
        let mut cur_steps = self.protocol.steps().to_vec();
        let start_idx = self.radius_step_index();
        for idx in start_idx..cur_steps.len() {
            let orig_idx = if self.policy.around_curve {
                idx + 1
            } else {
                idx
            };
            if let (Some((orig_label, _)), Some((cur_label, _))) =
                (base_steps.get(orig_idx), cur_steps.get_mut(idx))
            {
                *cur_label = if self.policy.size_mode == SizeMode::Diameter {
                    to_diameter_label(orig_label)
                } else {
                    orig_label.clone()
                };
            }
        }
        self.protocol.set_steps(cur_steps);
    }

    fn finish_protocol_step(
        &mut self,
        correlation: Correlation,
        step: crate::protocol::Step,
    ) -> Step {
        match step.next {
            crate::protocol::Next::Continue => {
                // MEASURED (#068 item 8): in non-vertical, non-around Helix, an axis end
                // coincident with start closes silently with no radius prompt and zero objects.
                if self.operation == CoilOperation::Helix
                    && !self.policy.vertical
                    && !self.policy.around_curve
                    && self.protocol.args.len() == 2
                {
                    if let (Some(p0), Some(p1)) = (self.first_point_arg(), self.second_point_arg())
                    {
                        if dist3(p0, p1) <= AXIS_EPSILON {
                            return self.cancel_step(correlation, String::new());
                        }
                    }
                }
                self.stay_step(correlation, step.message)
            }
            crate::protocol::Next::Finish | crate::protocol::Next::Done => {
                self.cancel_step(correlation, step.message.unwrap_or_default())
            }
            crate::protocol::Next::Execute => self.preflight_and_build_packet(correlation),
        }
    }

    fn preflight_and_build_packet(&mut self, correlation: Correlation) -> Step {
        match self.build_packet_inner(correlation) {
            Ok(packet) => {
                let effect_id = packet.effect_id;
                self.phase = SessionPhase::AwaitClaim {
                    packet: Box::new(packet.clone()),
                    claimed: false,
                };
                Step {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    actions: vec![ControllerAction::EmitClaimablePacket {
                        effect_id,
                        request_id: correlation.request_id,
                    }],
                    outcome: StepOutcome::AwaitClaim { packet },
                }
            }
            Err(err) => self.refuse_terminal(correlation, err.code, err.diagnostic),
        }
    }

    fn build_packet_inner(&mut self, correlation: Correlation) -> Result<PacketV1, Error> {
        let cmd = self.operation.command_name();
        if self.policy.around_curve {
            let spine = self.policy.selected_spine.clone().ok_or_else(|| {
                make_error(
                    ErrorCode::MissingOrStaleIdentity,
                    format!("{cmd}: no spine curve selected"),
                    false,
                )
            })?;
            if spine.missing || spine.revision != correlation.document_revision {
                return Err(make_error(
                    ErrorCode::MissingOrStaleIdentity,
                    format!("{cmd}: '{}' is missing or stale", spine.display_name),
                    false,
                ));
            }
            let (spine_degree, spine_rational, spine_knots, spine_cvs, start_tangent) =
                match &spine.capability {
                    SpineCapability::ExactNurbs {
                        degree,
                        rational,
                        knots,
                        cvs,
                        start_tangent,
                        ..
                    } => (
                        *degree,
                        *rational,
                        knots.clone(),
                        cvs.clone(),
                        *start_tangent,
                    ),
                    SpineCapability::DisplayProxyOnly | SpineCapability::NoNurbsForm => {
                        return Err(make_error(
                            ErrorCode::MissingExactCapability,
                            format!(
                                "{cmd}: '{}' lacks authoritative NURBS spine capability",
                                spine.display_name
                            ),
                            false,
                        ));
                    }
                    SpineCapability::NotACurve => {
                        return Err(make_error(
                            ErrorCode::UnsupportedInput,
                            format!("{cmd}: '{}' is not a curve", spine.display_name),
                            false,
                        ));
                    }
                    SpineCapability::MissingOrStale => {
                        return Err(make_error(
                            ErrorCode::MissingOrStaleIdentity,
                            format!("{cmd}: '{}' is missing or stale", spine.display_name),
                            false,
                        ));
                    }
                };
            let r0_entered = self.number_arg(1).ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidParameters,
                    format!("{cmd}: missing first radius"),
                    false,
                )
            })?;
            let r0_mode = self.policy.around_size_modes[0].unwrap_or(self.policy.size_mode);
            let radius0 = r0_mode.to_radius(r0_entered).map_err(|msg| {
                make_error(ErrorCode::InvalidParameters, format!("{cmd}: {msg}"), false)
            })?;

            let (r1_entered, r1_mode, radius1) = match self.operation {
                CoilOperation::Helix => (r0_entered, r0_mode, radius0),
                CoilOperation::Spiral => {
                    let v = self.number_arg(2).ok_or_else(|| {
                        make_error(
                            ErrorCode::InvalidParameters,
                            "Spiral: missing second radius",
                            false,
                        )
                    })?;
                    let mode = self.policy.around_size_modes[1].unwrap_or(self.policy.size_mode);
                    let r1 = mode.to_radius(v).map_err(|msg| {
                        make_error(
                            ErrorCode::InvalidParameters,
                            format!("Spiral: {msg}"),
                            false,
                        )
                    })?;
                    (v, mode, r1)
                }
            };

            let mut candidates = Vec::with_capacity(3);
            if let Some(hint) = self.policy.around_radial_hint {
                candidates.push(hint);
            }
            candidates.push(self.frame.x_axis);
            candidates.push(self.frame.y_axis);
            let radial_dir = project_radial_candidates(
                start_tangent,
                &candidates,
                "the spine curve has no usable initial radial direction",
            )?;

            let use_pitch = self.policy.precedence == CoilPrecedence::Pitch;
            let turns_or_pitch = if use_pitch {
                self.policy.pitch
            } else {
                self.policy.turns
            };
            if !turns_or_pitch.is_finite() || turns_or_pitch <= 0.0 {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    format!("{cmd}: Turns/Pitch must be greater than zero"),
                    false,
                ));
            }
            if !use_pitch && turns_or_pitch > MAX_TURNS {
                return Err(make_error(
                    ErrorCode::InvalidParameters,
                    format!("{cmd}: Turns must be at most {MAX_TURNS}"),
                    false,
                ));
            }

            let (nurbs, spine_length, resolved_turns) = plan_around_curve_coil_nurbs(
                spine_degree,
                &spine_knots,
                &spine_cvs,
                spine_rational,
                radial_dir,
                radius0,
                radius1,
                turns_or_pitch,
                use_pitch,
                self.policy.reverse_twist,
                self.tolerance,
            )?;
            let resolved_pitch = spine_length / resolved_turns;
            let effect_id = self.next_effect_id;
            self.next_effect_id = self.next_effect_id.saturating_add(1);
            let packet = PacketV1 {
                schema_version: SCHEMA_VERSION,
                family_id: FAMILY_COIL_COMMAND_V1,
                operation: self.operation,
                correlation,
                effect_id,
                output_layer: self.output_layer,
                ordered_inputs: vec![PacketInputOperand {
                    object_id: spine.object_id,
                    revision: spine.revision,
                    layer_id: spine.layer_id,
                }],
                consume_ids: Vec::new(),
                definition: CoilDefinitionV1::AroundCurve {
                    spine_object_id: spine.object_id,
                    spine_revision: spine.revision,
                    spine_layer_id: spine.layer_id,
                    radial_dir,
                    spine_length,
                },
                options: CoilOptionsV1 {
                    precedence: self.policy.precedence,
                    turns: resolved_turns,
                    pitch: resolved_pitch,
                    entered_turns: self.policy.turns,
                    entered_pitch: self.policy.pitch,
                    radius0,
                    radius1,
                    radius0_size_mode: r0_mode,
                    radius1_size_mode: r1_mode,
                    radius0_entered: r0_entered,
                    radius1_entered: r1_entered,
                    reverse_twist: self.policy.reverse_twist,
                    flat: false,
                    tolerance: self.tolerance,
                },
                nurbs,
                history_intent: HistoryIntent::ExistingSingleRecordOnApply,
            };
            packet.validate()?;
            return Ok(packet);
        }

        // Straight-axis Helix / Spiral.
        let start = self.first_point_arg().ok_or_else(|| {
            make_error(
                ErrorCode::InvalidParameters,
                format!("{cmd}: missing axis start"),
                false,
            )
        })?;
        let end = self.resolved_axis_end().ok_or_else(|| {
            make_error(
                ErrorCode::InvalidParameters,
                if self.policy.vertical {
                    format!("{cmd}: missing vertical axis length")
                } else {
                    format!("{cmd}: missing axis end")
                },
                false,
            )
        })?;
        let axis_length = dist3(start, end);
        if !axis_length.is_finite() || axis_length <= AXIS_EPSILON {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                format!("{cmd}: axis start and end must be different"),
                false,
            ));
        }
        if self.operation == CoilOperation::Spiral
            && self.policy.flat
            && self.policy.precedence == CoilPrecedence::Pitch
        {
            return Err(make_error(
                ErrorCode::UnsupportedOption,
                "Spiral: Pitch cannot take precedence in Flat mode",
                false,
            ));
        }

        let r0_entered = self.number_arg(2).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidParameters,
                format!("{cmd}: missing radius"),
                false,
            )
        })?;
        let mode = self.policy.size_mode;
        let radius0 = mode.to_radius(r0_entered).map_err(|msg| {
            make_error(ErrorCode::InvalidParameters, format!("{cmd}: {msg}"), false)
        })?;

        let (r1_entered, radius1) = match self.operation {
            CoilOperation::Helix => (r0_entered, radius0),
            CoilOperation::Spiral => {
                let v = self.number_arg(3).ok_or_else(|| {
                    make_error(
                        ErrorCode::InvalidParameters,
                        "Spiral: missing second radius",
                        false,
                    )
                })?;
                let r1 = mode.to_radius(v).map_err(|msg| {
                    make_error(
                        ErrorCode::InvalidParameters,
                        format!("Spiral: {msg}"),
                        false,
                    )
                })?;
                (v, r1)
            }
        };

        let turns = match self.policy.precedence {
            CoilPrecedence::Pitch => {
                if !self.policy.pitch.is_finite() || self.policy.pitch <= 0.0 {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        format!("{cmd}: Pitch must be greater than zero"),
                        false,
                    ));
                }
                axis_length / self.policy.pitch
            }
            CoilPrecedence::Turns => {
                if !self.policy.turns.is_finite() || self.policy.turns <= 0.0 {
                    return Err(make_error(
                        ErrorCode::InvalidParameters,
                        format!("{cmd}: Turns must be greater than zero"),
                        false,
                    ));
                }
                self.policy.turns
            }
        };
        if !turns.is_finite() || turns <= 0.0 || turns > MAX_TURNS {
            return Err(make_error(
                ErrorCode::InvalidParameters,
                format!("{cmd}: resolved turn count {turns} out of range (0, {MAX_TURNS}]"),
                false,
            ));
        }

        let radial_dir = project_radial_candidates(
            sub3(end, start),
            &[self.frame.x_axis, self.frame.y_axis],
            "the axis has no usable radial direction",
        )?;

        let nurbs = plan_straight_coil_nurbs(
            start,
            end,
            radial_dir,
            radius0,
            radius1,
            turns,
            self.policy.reverse_twist,
            self.tolerance,
            self.policy.flat,
        )?;
        let pitch = if self.policy.flat {
            0.0
        } else {
            axis_length / turns
        };
        let effect_id = self.next_effect_id;
        self.next_effect_id = self.next_effect_id.saturating_add(1);
        let packet = PacketV1 {
            schema_version: SCHEMA_VERSION,
            family_id: FAMILY_COIL_COMMAND_V1,
            operation: self.operation,
            correlation,
            effect_id,
            output_layer: self.output_layer,
            ordered_inputs: Vec::new(),
            consume_ids: Vec::new(),
            definition: CoilDefinitionV1::Straight {
                start,
                end,
                vertical: self.policy.vertical,
                radial_dir,
                axis_length,
            },
            options: CoilOptionsV1 {
                precedence: self.policy.precedence,
                turns,
                pitch,
                entered_turns: self.policy.turns,
                entered_pitch: self.policy.pitch,
                radius0,
                radius1,
                radius0_size_mode: mode,
                radius1_size_mode: mode,
                radius0_entered: r0_entered,
                radius1_entered: r1_entered,
                reverse_twist: self.policy.reverse_twist,
                flat: self.policy.flat,
                tolerance: self.tolerance,
            },
            nurbs,
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        packet.validate()?;
        Ok(packet)
    }

    fn first_point_arg(&self) -> Option<Point3> {
        match self.protocol.args.first() {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        }
    }

    fn second_point_arg(&self) -> Option<Point3> {
        match self.protocol.args.get(1) {
            Some(Arg::Point(p)) => Some(*p),
            _ => None,
        }
    }

    fn number_arg(&self, idx: usize) -> Option<f64> {
        match self.protocol.args.get(idx) {
            Some(Arg::Number(v)) => Some(*v),
            _ => None,
        }
    }

    fn resolved_axis_end(&self) -> Option<Point3> {
        if self.policy.vertical {
            let start = self.first_point_arg()?;
            let len = self.number_arg(1)?;
            Some(add3(start, scale3(self.frame.z_axis, len)))
        } else {
            self.second_point_arg()
        }
    }

    fn spine_start_point(&self) -> Option<Point3> {
        match &self.policy.selected_spine.as_ref()?.capability {
            SpineCapability::ExactNurbs { start_point, .. } => Some(*start_point),
            _ => None,
        }
    }

    fn spine_end_point(&self) -> Option<Point3> {
        match &self.policy.selected_spine.as_ref()?.capability {
            SpineCapability::ExactNurbs { end_point, .. } => Some(*end_point),
            _ => None,
        }
    }

    fn compute_around_radial_pick_text(
        &self,
        trimmed: &str,
    ) -> Result<(f64, Option<Point3>), String> {
        let (base, start_tangent) =
            match &self.policy.selected_spine.as_ref().map(|s| &s.capability) {
                Some(SpineCapability::ExactNurbs {
                    start_point,
                    start_tangent,
                    ..
                }) => (*start_point, *start_tangent),
                _ => return Err("no spine curve selected".into()),
            };
        let pt = text::parse_point(
            trimmed,
            &self.frame.to_protocol_cplane(),
            Some(base),
            &self.model_unit,
        )?;
        Ok(Self::compute_radial_with_tangent(base, start_tangent, pt))
    }

    fn record_around_radial_from_point(&mut self, pt: Point3) -> f64 {
        let Some(SpineCapability::ExactNurbs {
            start_point,
            start_tangent,
            ..
        }) = self.policy.selected_spine.as_ref().map(|s| &s.capability)
        else {
            return 0.0;
        };
        let (dist, hint) = Self::compute_radial_with_tangent(*start_point, *start_tangent, pt);
        if let Some(proj) = hint {
            self.policy.around_radial_hint = Some(proj);
        }
        dist
    }

    fn compute_radial_with_tangent(
        base: Point3,
        start_tangent: Point3,
        pt: Point3,
    ) -> (f64, Option<Point3>) {
        let delta = sub3(pt, base);
        let t_sq = dot3(start_tangent, start_tangent);
        if t_sq > 1.0e-24 {
            let proj = sub3(
                delta,
                scale3(start_tangent, dot3(delta, start_tangent) / t_sq),
            );
            let proj_sq = dot3(proj, proj);
            if proj_sq > RADIAL_PROJ_EPSILON_SQ {
                return (proj_sq.sqrt(), Some(proj));
            }
        }
        (dist3(base, pt), None)
    }

    fn active_sticky_default(&self) -> Option<f64> {
        if self.policy.around_curve {
            return None;
        }
        let idx = self.protocol.step_index;
        let base_steps = self.operation.base_steps();
        let cur_steps = self.protocol.steps();
        if base_steps.get(idx) != cur_steps.get(idx) {
            return None;
        }
        match (self.operation, idx) {
            (CoilOperation::Helix, 2) | (CoilOperation::Spiral, 2) => {
                Some(self.policy.sticky_radius0)
            }
            (CoilOperation::Spiral, 3) if self.policy.sticky_radius1 > 0.0 => {
                Some(self.policy.sticky_radius1)
            }
            _ => None,
        }
    }

    fn stay_step(&self, correlation: Correlation, diagnostic: Option<String>) -> Step {
        let prompt = truncate_utf8_bytes(&self.prompt(), MAX_TEXT_BYTES);
        let diagnostic = diagnostic.map(|d| truncate_utf8_bytes(&d, MAX_TEXT_BYTES));
        let mut actions = Vec::new();
        if let Some(diag) = &diagnostic {
            actions.push(ControllerAction::Log(diag.clone()));
        }
        actions.push(ControllerAction::Prompt(prompt.clone()));
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::NoNewRecord,
            actions,
            outcome: StepOutcome::AwaitInput { prompt, diagnostic },
        }
    }

    fn cancel_step(&mut self, correlation: Correlation, message: String) -> Step {
        self.phase = SessionPhase::Closed;
        let message = truncate_utf8_bytes(&message, MAX_TEXT_BYTES);
        let mut actions = Vec::new();
        if !message.is_empty() {
            actions.push(ControllerAction::Cancel {
                message: message.clone(),
            });
        }
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::NoNewRecord,
            actions,
            outcome: StepOutcome::Cancelled { message },
        }
    }

    fn refuse_terminal(
        &mut self,
        correlation: Correlation,
        code: ErrorCode,
        diagnostic: impl Into<String>,
    ) -> Step {
        self.phase = SessionPhase::Closed;
        let bounded = truncate_utf8_bytes(&diagnostic.into(), MAX_TEXT_BYTES);
        let err = make_error(code, bounded, false);
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::NoNewRecord,
            actions: vec![ControllerAction::Refuse { error: err.clone() }],
            outcome: StepOutcome::Refused {
                error: err,
                terminal: true,
            },
        }
    }

    fn refuse_non_terminal(
        &self,
        correlation: Correlation,
        code: ErrorCode,
        diagnostic: impl Into<String>,
    ) -> Step {
        let bounded = truncate_utf8_bytes(&diagnostic.into(), MAX_TEXT_BYTES);
        let err = make_error(code, bounded, true);
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::NoNewRecord,
            actions: vec![ControllerAction::Refuse { error: err.clone() }],
            outcome: StepOutcome::Refused {
                error: err,
                terminal: false,
            },
        }
    }

    /// Claims the pending packet exclusively for `{request_id, effect_id, document_revision}`.
    /// Refusals (duplicate claim, stale revision, mismatched ID, closed) leave state unchanged.
    pub fn claim(
        &mut self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<PacketV1, Error> {
        let (packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => (packet, *claimed),
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::AlreadyComplete,
                    "cannot claim packet on a closed session",
                    false,
                ));
            }
            SessionPhase::Prompting => {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "no pending packet to claim",
                    false,
                ));
            }
        };

        if effect_id == 0 || request_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "claim requires nonzero request_id and effect_id",
                false,
            ));
        }
        if effect_id != packet.effect_id || request_id != packet.correlation.request_id {
            return Err(make_error(
                ErrorCode::StaleRevision,
                "claim request_id or effect_id does not match pending packet",
                false,
            ));
        }
        if already_claimed {
            return Err(make_error(
                ErrorCode::DuplicateClaim,
                "pending packet was already claimed",
                false,
            ));
        }
        if document_revision != packet.correlation.document_revision {
            return Err(make_error(
                ErrorCode::StaleRevision,
                format!(
                    "stale claim revision {} != packet revision {}",
                    document_revision, packet.correlation.document_revision
                ),
                false,
            ));
        }

        let out = (**packet).clone();
        self.phase = SessionPhase::AwaitClaim {
            packet: Box::new(out.clone()),
            claimed: true,
        };
        Ok(out)
    }

    /// Validates a `ClaimRequestC` envelope (version, size, reserved bits, family/op service)
    /// and claims the pending packet atomically; any error leaves state unchanged.
    pub fn claim_checked(&mut self, req: &ClaimRequestC) -> Result<PacketV1, Error> {
        if req.version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported ClaimRequestC version {}; expected {}",
                    req.version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if req.size as usize != size_of::<ClaimRequestC>() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed ClaimRequestC size {}; expected {}",
                    req.size,
                    size_of::<ClaimRequestC>()
                ),
                false,
            ));
        }
        if req.reserved != 0 || req.pad != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "ClaimRequestC reserved/pad bits must be zero",
                false,
            ));
        }
        if req.family_id != FAMILY_COIL_COMMAND_V1 || req.op_id != self.operation.op_discriminator()
        {
            return Err(make_error(
                ErrorCode::UnexpectedService,
                format!(
                    "unexpected service family_id={} op_id={} for {}",
                    req.family_id,
                    req.op_id,
                    self.operation.command_name()
                ),
                false,
            ));
        }
        self.claim(req.request_id, req.effect_id, req.document_revision)
    }

    /// Serializes the pending (or claimed) packet into a caller-owned buffer with
    /// C-ABI-compatible pointer/capacity negotiation.
    ///
    /// On `AbiStatus::Capacity`, writes the required byte length to `*out_written`,
    /// writes zero bytes to `out_buf`, and never advances state, allocates a new
    /// effect ID, or consumes the pending packet.
    ///
    /// # Safety
    /// A null `out_written`, a null `out_buf` with `capacity > 0`, or an
    /// `out_written` storage range overlapping `out_buf[..capacity]` returns
    /// `AbiStatus::Malformed` before dereferencing. Non-null pointers must be
    /// valid, aligned, and disjoint, and `out_buf` must cover `capacity` writable bytes.
    pub unsafe fn serialize_packet_raw(
        &self,
        out_buf: *mut u8,
        capacity: usize,
        out_written: *mut usize,
    ) -> AbiStatus {
        if out_written.is_null() || (out_buf.is_null() && capacity != 0) {
            return AbiStatus::Malformed;
        }
        if ptr_ranges_overlap(
            out_written.cast::<u8>(),
            size_of::<usize>(),
            out_buf,
            capacity,
        ) {
            return AbiStatus::Malformed;
        }
        let Some(packet) = self.pending_packet() else {
            return if self.is_closed() {
                AbiStatus::Closed
            } else {
                AbiStatus::Stale
            };
        };
        let bytes = match packet.encode_bytes() {
            Ok(b) => b,
            Err(err) => return err.code.abi_status(),
        };
        out_written.write(bytes.len());
        if bytes.len() > capacity {
            return AbiStatus::Capacity;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
        }
        AbiStatus::Ok
    }

    /// Claims and serializes the pending packet in a single C-ABI-compatible call.
    ///
    /// Capacity validation runs **before** marking the packet claimed, so an
    /// `AbiStatus::Capacity` retry with a larger buffer succeeds without hitting
    /// `AbiStatus::Duplicate` or advancing session state.
    ///
    /// # Safety
    /// A null `claim_req`, null `out_written`, null `out_buf` with
    /// `capacity > 0`, or an `out_written` storage range overlapping
    /// `out_buf[..capacity]` returns `AbiStatus::Malformed` before dereferencing.
    /// Non-null pointers must be valid, aligned, and disjoint, and `out_buf`
    /// must cover `capacity` writable bytes.
    pub unsafe fn claim_packet_raw(
        &mut self,
        claim_req: *const ClaimRequestC,
        out_buf: *mut u8,
        capacity: usize,
        out_written: *mut usize,
    ) -> AbiStatus {
        let Some(req) = claim_req.as_ref().copied() else {
            return AbiStatus::Malformed;
        };
        if req.size as usize != size_of::<ClaimRequestC>() {
            return AbiStatus::Malformed;
        }
        if req.version != SCHEMA_VERSION {
            return AbiStatus::VersionMismatch;
        }
        if req.reserved != 0 || req.pad != 0 {
            return AbiStatus::Malformed;
        }
        if out_written.is_null() || (out_buf.is_null() && capacity != 0) {
            return AbiStatus::Malformed;
        }
        if ptr_ranges_overlap(
            out_written.cast::<u8>(),
            size_of::<usize>(),
            out_buf,
            capacity,
        ) {
            return AbiStatus::Malformed;
        }
        if req.family_id != FAMILY_COIL_COMMAND_V1 || req.op_id != self.operation.op_discriminator()
        {
            return AbiStatus::Unsupported;
        }

        let (packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => ((**packet).clone(), *claimed),
            SessionPhase::Closed => return AbiStatus::Closed,
            SessionPhase::Prompting => return AbiStatus::Stale,
        };
        if req.request_id == 0 || req.effect_id == 0 {
            return AbiStatus::Malformed;
        }
        if req.effect_id != packet.effect_id || req.request_id != packet.correlation.request_id {
            return AbiStatus::Stale;
        }
        if already_claimed {
            return AbiStatus::Duplicate;
        }
        if req.document_revision != packet.correlation.document_revision {
            return AbiStatus::Stale;
        }

        let bytes = match packet.encode_bytes() {
            Ok(b) => b,
            Err(err) => return err.code.abi_status(),
        };
        out_written.write(bytes.len());
        if bytes.len() > capacity {
            return AbiStatus::Capacity;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
        }
        self.phase = SessionPhase::AwaitClaim {
            packet: Box::new(packet),
            claimed: true,
        };
        AbiStatus::Ok
    }

    /// Acknowledges the pending packet after host execution (`Applied`, `Failed`, or `Cancelled`).
    pub fn acknowledge(
        &mut self,
        request_id: u64,
        effect_id: u64,
        outcome: AcknowledgeOutcome,
    ) -> Result<Step, Error> {
        let (packet, claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => ((**packet).clone(), *claimed),
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::DuplicateAck,
                    "session already acknowledged or closed",
                    false,
                ));
            }
            SessionPhase::Prompting => {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "no pending packet to acknowledge",
                    false,
                ));
            }
        };

        if effect_id != packet.effect_id || request_id != packet.correlation.request_id {
            return Err(make_error(
                ErrorCode::StaleRevision,
                "acknowledgement request_id or effect_id does not match pending packet",
                false,
            ));
        }

        match outcome {
            AcknowledgeOutcome::Applied {
                new_revision,
                created_object_ids,
                created_names,
            } => {
                if !claimed {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Applied acknowledgement requires a prior successful claim",
                        true,
                    ));
                }
                if new_revision <= packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        format!(
                            "Applied acknowledgement must advance document_revision past {}",
                            packet.correlation.document_revision
                        ),
                        false,
                    ));
                }
                if created_object_ids.len() != 1 || created_names.len() != 1 {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Applied acknowledgement must report exactly one created curve ID and name",
                        false,
                    ));
                }
                if created_object_ids[0] == NIL_ID {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Applied acknowledgement created_object_id must be non-nil",
                        false,
                    ));
                }
                validate_text(&created_names[0], "created_name")?;
                if created_names[0].is_empty() {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Applied acknowledgement created_name must not be empty",
                        false,
                    ));
                }

                let display_name = &created_names[0];
                let turns_txt = text::format_g(packet.options.turns);
                let pitch_txt = text::format_g(packet.options.pitch);
                let dev_txt = format!("{:.3}", packet.nurbs.max_deviation);
                let raw_suffix = match self.operation {
                    CoilOperation::Helix => format!(
                        " ({turns_txt} turns, pitch {pitch_txt}, NURBS deviation {dev_txt})"
                    ),
                    CoilOperation::Spiral => format!(
                        " ({turns_txt} turns, pitch {pitch_txt}, radii {}->{}, NURBS deviation {dev_txt})",
                        text::format_g(packet.options.radius0),
                        text::format_g(packet.options.radius1),
                    ),
                };
                let full_message = format!("Created {display_name}{raw_suffix}");
                let message = truncate_utf8_bytes(&full_message, MAX_TEXT_BYTES);

                let corr = Correlation {
                    document_revision: new_revision,
                    ..packet.correlation
                };
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    effect_id: packet.effect_id,
                    operation: self.operation,
                    definition: packet.definition,
                    options: packet.options,
                    created_object_ids,
                    created_names,
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    message: message.clone(),
                };
                plan.validate()?;
                let step = Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    actions: vec![ControllerAction::Finish {
                        message,
                        changed: true,
                    }],
                    outcome: StepOutcome::Done { plan },
                };
                step.validate()?;
                self.observed_revision = new_revision;
                self.phase = SessionPhase::Closed;
                Ok(step)
            }
            AcknowledgeOutcome::Failed { revision, reason } => {
                validate_text(&reason, "failure reason")?;
                if revision < packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::StaleRevision,
                        format!(
                            "Failed acknowledgement revision {revision} < packet revision {}",
                            packet.correlation.document_revision
                        ),
                        false,
                    ));
                }
                let diag = if reason.is_empty() {
                    format!("{}: host execution failed", self.operation.command_name())
                } else {
                    format!("{}: {reason}", self.operation.command_name())
                };
                let bounded_diag = truncate_utf8_bytes(&diag, MAX_TEXT_BYTES);
                self.observed_revision = self.observed_revision.max(revision);
                self.phase = SessionPhase::Closed;
                let err = make_error(ErrorCode::HostFailed, bounded_diag, false);
                let corr = Correlation {
                    document_revision: revision,
                    ..packet.correlation
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Refuse { error: err.clone() }],
                    outcome: StepOutcome::Refused {
                        error: err,
                        terminal: true,
                    },
                })
            }
            AcknowledgeOutcome::Cancelled { revision } => {
                if revision < packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::StaleRevision,
                        format!(
                            "Cancelled acknowledgement revision {revision} < packet revision {}",
                            packet.correlation.document_revision
                        ),
                        false,
                    ));
                }
                self.observed_revision = self.observed_revision.max(revision);
                self.phase = SessionPhase::Closed;
                let msg = format!("{} cancelled", self.operation.command_name());
                let corr = Correlation {
                    document_revision: revision,
                    ..packet.correlation
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Cancel {
                        message: msg.clone(),
                    }],
                    outcome: StepOutcome::Cancelled { message: msg },
                })
            }
        }
    }
}

fn to_diameter_label(orig: &str) -> String {
    orig.replace("radius", "diameter")
        .replace("Radius", "Diameter")
}
