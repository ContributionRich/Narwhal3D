//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 native command-session and typed packet foundation for `InsertKnot`
//! curve knot insertion (#697).
//!
//! Public source authority (READ, not modified):
//! - `narwhal3d/commands.py` (`InsertKnotCmd`, `_closest_param`)
//! - `native/command_core/src/protocol.rs` (`Descriptor`, `Protocol`, `StepKind`,
//!   `OptionKind`, `OptionSpec`, `Value`, `strip`)
//! - `native/pure_core/src/nearest.rs` (`Nurbs`, `search`)
//! - Reference command documentation: `commands/insertcontrolpoint.htm#InsertKnot`
//!
//! # Scope and Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** local to
//! `narwhal_command_core`. It reuses `command_core::protocol::Descriptor` /
//! `Protocol` and `narwhal_pure_core::nearest::search`, implements a
//! `schema_version = 1` / size-tagged claimable packet with capacity-safe wire
//! serialization and strict correlation/revision/identity validation, and
//! preserves single-record Undo boundaries via `HistoryIntent`.
//!
//! It does **not** allocate a production `CommandId`, modify `engine.rs` or
//! `catalog::NATIVE` / `Executor::Native`, add `#[no_mangle]` exports to
//! `application_core`, or retire/alter `narwhal3d/commands.py`. Production
//! activation and Python retirement remain deferred until exact SDK curve
//! knot-insertion qualification and actual-host Undo/reload checks are complete.
//! Surface knot insertion (`Direction`/`Toggle`) and `SubCrv` remain excluded.
//!
//! # MEASURED vs OURS
//!
//! - **MEASURED** (`narwhal3d/commands.py::InsertKnotCmd`): command name
//!   `"InsertKnot"`, Step 0 `"Select curve or surface for knot insertion:"`
//!   (`StepKind::Objects`, `preselect_names = 1`), Step 1 loop prompt
//!   `"Point on curve to add knot. Press Enter when done:"` (`StepKind::Point`),
//!   options `Automatic` (`Mode`), `Midpoints` (`Toggle`, default `false`),
//!   `Symmetrical` (`Toggle`, default `false`), `Automatic` at Step 0 refuses
//!   `"InsertKnot: select the curve first"`, `Automatic` at Step 1 inserts
//!   midpoints of distinct knot intervals, `Symmetrical=Yes` adds mirror
//!   `domain_min + domain_max - t` when `abs(mirror - t) > 1e-12`, non-curves
//!   and analytic-master curves are refused by name, and bare `Enter` at Step 1
//!   ends the pick loop without adding a history record.
//! - **OURS**: `Midpoints=Yes` terminal marker placement (finishing the command
//!   after placing one point object per distinct knot span without mutating the
//!   curve), the V1 versioned/size-tagged packet and wire structs, bounded
//!   resource limits (`MAX_RECORDS`, `MAX_OUTPUT_INSTANCES`, `MAX_TEXT_BYTES`,
//!   `MAX_PACKET_BYTES`), explicit `DisplayProxyOnly` refusal, and
//!   capacity-preserving claim/serialization retries.

use crate::controller::Step as ControllerStep;
use crate::curve_input::CurveData;
use crate::protocol::{
    strip, Arg, CPlane, Context as ProtocolContext, Descriptor, OptionEvent, OptionKind,
    OptionSpec, Protocol, StepKind, Value,
};
use crate::text;
use narwhal_pure_core::nearest;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::size_of;

/// Required V1 schema version across all inputs, events, packets, steps, and plans.
pub const SCHEMA_VERSION: u32 = 1;

/// Family discriminator for `insert_knot_command_v1` packets (`"IKN1"`).
pub const FAMILY_INSERT_KNOT_COMMAND_V1: u32 = 0x494B_4E31;

/// Operation discriminator for `InsertKnot`.
pub const OP_INSERT_KNOT_V1: u32 = 1;

/// Action discriminator for inserting knots into the accepted curve.
pub const ACTION_INSERT_KNOTS_V1: u32 = 1;

/// Action discriminator for placing midpoint guide markers (`Midpoints=Yes`).
pub const ACTION_PLACE_MIDPOINT_MARKERS_V1: u32 = 2;

/// Trigger mode tag for picked-point insertion.
pub const TRIGGER_PICK_V1: u32 = 1;

/// Trigger mode tag for `Automatic` interval-midpoint knot insertion.
pub const TRIGGER_AUTOMATIC_V1: u32 = 2;

/// Trigger mode tag for `Midpoints=Yes` guide marker placement.
pub const TRIGGER_MIDPOINTS_V1: u32 = 3;

/// Option flag bit: `Midpoints=Yes`.
pub const OPTION_FLAG_MIDPOINTS: u32 = 1 << 0;

/// Option flag bit: `Symmetrical=Yes`.
pub const OPTION_FLAG_SYMMETRICAL: u32 = 1 << 1;

const OPTION_FLAGS_MASK: u32 = OPTION_FLAG_MIDPOINTS | OPTION_FLAG_SYMMETRICAL;

/// Packet flag bit: packet carries `picked_world_point` and `closest_parameter`.
pub const PACKET_FLAG_HAS_PICK: u32 = 1 << 0;

/// Packet flag bit: accepted curve is rational.
pub const PACKET_FLAG_CURVE_RATIONAL: u32 = 1 << 1;

/// Packet flag bit: accepted curve is closed.
pub const PACKET_FLAG_CURVE_CLOSED: u32 = 1 << 2;

const PACKET_FLAGS_MASK: u32 =
    PACKET_FLAG_HAS_PICK | PACKET_FLAG_CURVE_RATIONAL | PACKET_FLAG_CURVE_CLOSED;

/// MEASURED (`InsertKnotCmd.execute`): tolerance below which mirror equals `t`.
pub const SYMMETRY_DEDUP_TOLERANCE: f64 = 1e-12;

/// OURS V1 bound: maximum records across inputs, intervals, knots, params, or markers.
pub const MAX_RECORDS: usize = 65_536;

/// OURS V1 bound: maximum planned output insertions/markers per packet.
pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

/// OURS V1 bound: maximum UTF-8 byte length for any text field.
pub const MAX_TEXT_BYTES: usize = 16_384;

/// OURS V1 bound: maximum serialized packet byte length.
pub const MAX_PACKET_BYTES: usize = 33_554_432;

/// OURS V1 bound: maximum NURBS degree accepted (order 32).
pub const MAX_DEGREE: u32 = 31;

/// OURS V1 bound: maximum control points on one accepted curve.
pub const MAX_CONTROL_POINTS: usize = 65_536;

/// MEASURED (`narwhal3d/commands.py::InsertKnotCmd`): object-selection step prompt.
pub const PROMPT_SELECT_CURVE: &str = "Select curve or surface for knot insertion:";

/// MEASURED (`narwhal3d/commands.py::InsertKnotCmd::LOOP_PROMPT`): knot-pick loop prompt.
pub const PROMPT_PICK_LOCATION: &str = "Point on curve to add knot. Press Enter when done:";

const NIL_ID: [u8; 16] = [0u8; 16];

/// Stable 16-byte object identifier (non-nil).
pub type ObjectId = [u8; 16];

/// Stable 16-byte document identifier (non-nil).
pub type DocumentId = [u8; 16];

/// 3D world point or axis vector `[x, y, z]`.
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

/// Family operation owned by this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum InsertKnotOperation {
    InsertKnot = OP_INSERT_KNOT_V1,
}

impl InsertKnotOperation {
    /// Canonical command name (`narwhal3d/commands.py::InsertKnotCmd`).
    pub const fn command_name(self) -> &'static str {
        "InsertKnot"
    }

    /// Canonical command description (`narwhal3d/commands.py::InsertKnotCmd`).
    pub const fn description(self) -> &'static str {
        "Insert knots into a curve at picked points; Enter when done."
    }

    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            OP_INSERT_KNOT_V1 => Some(Self::InsertKnot),
            _ => None,
        }
    }

    /// Reuses `command_core::protocol::Descriptor` so step prompts, preselection
    /// policy, and option names/kinds match the shared command protocol.
    pub fn descriptor(self) -> Descriptor {
        Descriptor {
            name: self.command_name().to_string(),
            steps: vec![
                (PROMPT_SELECT_CURVE.to_string(), StepKind::Objects),
                (PROMPT_PICK_LOCATION.to_string(), StepKind::Point),
            ],
            variable_points: false,
            options: vec![
                OptionSpec {
                    name: "Automatic".to_string(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Midpoints".to_string(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                OptionSpec {
                    name: "Symmetrical".to_string(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
            ],
            preselect_names: 1,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }
}

/// Typed action emitted in the claimable packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum InsertKnotActionKind {
    InsertKnots = ACTION_INSERT_KNOTS_V1,
    PlaceMidpointMarkers = ACTION_PLACE_MIDPOINT_MARKERS_V1,
}

impl InsertKnotActionKind {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            ACTION_INSERT_KNOTS_V1 => Some(Self::InsertKnots),
            ACTION_PLACE_MIDPOINT_MARKERS_V1 => Some(Self::PlaceMidpointMarkers),
            _ => None,
        }
    }
}

/// Which command trigger produced the packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum InsertKnotTriggerMode {
    Pick = TRIGGER_PICK_V1,
    Automatic = TRIGGER_AUTOMATIC_V1,
    Midpoints = TRIGGER_MIDPOINTS_V1,
}

impl InsertKnotTriggerMode {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            TRIGGER_PICK_V1 => Some(Self::Pick),
            TRIGGER_AUTOMATIC_V1 => Some(Self::Automatic),
            TRIGGER_MIDPOINTS_V1 => Some(Self::Midpoints),
            _ => None,
        }
    }
}

/// Explicit typed option values carried in inputs, sessions, and packets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InsertKnotOptions {
    pub midpoints: bool,
    pub symmetrical: bool,
}

impl InsertKnotOptions {
    fn to_flags(self) -> u32 {
        let mut flags = 0u32;
        if self.midpoints {
            flags |= OPTION_FLAG_MIDPOINTS;
        }
        if self.symmetrical {
            flags |= OPTION_FLAG_SYMMETRICAL;
        }
        flags
    }

    fn from_flags(flags: u32) -> Option<Self> {
        if (flags & !OPTION_FLAGS_MASK) != 0 {
            return None;
        }
        Some(Self {
            midpoints: (flags & OPTION_FLAG_MIDPOINTS) != 0,
            symmetrical: (flags & OPTION_FLAG_SYMMETRICAL) != 0,
        })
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

/// Sub-object component kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    Face,
    Edge,
    Vertex,
}

/// Stable sub-object component identity preserving owner identity and revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentRef {
    pub owner_id: ObjectId,
    pub kind: ComponentKind,
    pub occurrence: u32,
    pub revision: u64,
}

/// Geometry classification of a selected document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GeometryKind {
    Curve = 1,
    Point = 2,
    Surface = 3,
    Polysurface = 4,
    Solid = 5,
    Mesh = 6,
    Other = 7,
}

impl GeometryKind {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Curve),
            2 => Some(Self::Point),
            3 => Some(Self::Surface),
            4 => Some(Self::Polysurface),
            5 => Some(Self::Solid),
            6 => Some(Self::Mesh),
            7 => Some(Self::Other),
            _ => None,
        }
    }
}

/// Homogeneous NURBS control point `(x*w, y*w, z*w, w)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HomogeneousControlPoint {
    pub xw: f64,
    pub yw: f64,
    pub zw: f64,
    pub w: f64,
}

impl HomogeneousControlPoint {
    /// Constructs an unweighted (`w = 1.0`) control point.
    pub const fn unweighted(point: Point3) -> Self {
        Self {
            xw: point[0],
            yw: point[1],
            zw: point[2],
            w: 1.0,
        }
    }

    /// Constructs a weighted control point `(x*w, y*w, z*w, w)` from Euclidean `point` and `w`.
    pub fn weighted(point: Point3, w: f64) -> Self {
        Self {
            xw: point[0] * w,
            yw: point[1] * w,
            zw: point[2] * w,
            w,
        }
    }
}

/// Authoritative curve capability supplied by the host boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveCapability {
    /// Authoritative exact Narwhal NURBS curve data (`knots.len() == cvs.len() + degree - 1`).
    ExactNurbsCurve {
        degree: u32,
        is_rational: bool,
        is_closed: bool,
        has_analytic_master: bool,
        knots: Vec<f64>,
        control_points: Vec<HomogeneousControlPoint>,
    },
    /// Display-proxy tessellation only (explicitly refused by name).
    DisplayProxyOnly,
    /// Non-curve object (surface, polysurface, point, solid, mesh, other).
    NotACurve,
    /// Missing or stale object capability.
    MissingOrStale,
}

/// Immutable host-resolved selection/document item fact.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveSelectionItem {
    pub object_id: ObjectId,
    pub revision: u64,
    pub display_name: String,
    pub layer_id: u32,
    pub kind: GeometryKind,
    pub capability: CurveCapability,
    pub missing: bool,
    pub component: Option<ComponentRef>,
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
    /// Default World Top frame.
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

/// Version=1 / size-tagged initial input snapshot for `Session::begin`.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub schema_version: u32,
    pub struct_size: u32,
    pub reserved: u32,
    pub correlation: Correlation,
    pub operation: InsertKnotOperation,
    pub options: InsertKnotOptions,
    pub frame: Option<CPlaneFrame>,
    pub model_unit: String,
    pub preselected: Vec<CurveSelectionItem>,
    pub known_objects: Vec<CurveSelectionItem>,
}

impl Input {
    /// Convenience constructor setting `schema_version = 1`, `struct_size`, and `reserved = 0`.
    pub fn new(
        correlation: Correlation,
        operation: InsertKnotOperation,
        options: InsertKnotOptions,
        frame: Option<CPlaneFrame>,
        preselected: Vec<CurveSelectionItem>,
        known_objects: Vec<CurveSelectionItem>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            struct_size: size_of::<InputHeaderC>() as u32,
            reserved: 0,
            correlation,
            operation,
            options,
            frame,
            model_unit: "Millimeters".to_string(),
            preselected,
            known_objects,
        }
    }
}

/// Interactive input fed into `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub enum EventValue {
    /// Select a curve directly by host-resolved item at Step 0.
    SelectCurve(CurveSelectionItem),
    /// Pick a 3D world point on the curve at Step 1 (`LOOP_PROMPT`).
    Point(Point3),
    /// Typed command-line input (object name, coordinate, option, or empty Enter).
    Text(String),
    /// Explicit attempt to invoke an option (e.g. `Automatic`, `Midpoints=Yes`, `SubCrv`).
    OptionAttempt(String),
    /// Press Enter (ends the pick loop at Step 1 with `NoNewRecord`).
    Enter,
    /// Cancel the command (`Esc`).
    Cancel,
    /// Session-local pick/option undo (only affects uncommitted session state; `NoNewRecord`).
    UndoPick,
    /// Supply updated `known_objects` snapshot alongside an event (optional refresh).
    RefreshKnownObjects(Vec<CurveSelectionItem>),
    /// Service reply envelope (unsupported/unexpected when no external service is pending).
    ServiceReply { service_request_id: u64 },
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
#[derive(Clone, Debug, PartialEq)]
pub enum AcknowledgeOutcome {
    /// `InsertKnots` applied in-place on the target curve, advancing document revision.
    KnotsApplied {
        new_revision: u64,
        modified_object_id: ObjectId,
        updated_curve: CurveCapability,
    },
    /// `PlaceMidpointMarkers` created new point objects without modifying the source curve.
    MarkersApplied {
        new_revision: u64,
        created_object_ids: Vec<ObjectId>,
        created_names: Vec<String>,
    },
    /// Host/SDK execution failed cleanly without mutating the document.
    Failed { revision: u64, reason: String },
    /// Host/SDK cancelled before mutating the document.
    Cancelled { revision: u64 },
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

/// Input operand record carried in the claimable packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketInputOperand {
    pub object_id: ObjectId,
    pub revision: u64,
    pub kind: GeometryKind,
    pub layer_id: u32,
}

/// One distinct knot interval `[start, end]` with `end > start` and `midpoint = (start + end) / 2.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnotInterval {
    pub start: f64,
    pub end: f64,
    pub midpoint: f64,
}

/// Accepted curve identity, domain, and distinct knot structure carried in `PacketV1`.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceptedCurveSpec {
    pub object_id: ObjectId,
    pub revision: u64,
    pub layer_id: u32,
    pub degree: u32,
    pub control_point_count: u32,
    pub is_rational: bool,
    pub is_closed: bool,
    pub domain_min: f64,
    pub domain_max: f64,
    pub distinct_knots: Vec<f64>,
    pub intervals: Vec<KnotInterval>,
}

/// One midpoint guide marker planned under `Midpoints=Yes`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidpointMarker {
    pub source_object_id: ObjectId,
    pub source_revision: u64,
    pub layer_id: u32,
    pub parameter: f64,
    pub point: Point3,
}

/// Version=1 / size-tagged claimable packet for `InsertKnot`.
#[derive(Clone, Debug, PartialEq)]
pub struct PacketV1 {
    pub schema_version: u32,
    pub family_id: u32,
    pub operation: InsertKnotOperation,
    pub action_kind: InsertKnotActionKind,
    pub trigger_mode: InsertKnotTriggerMode,
    pub options: InsertKnotOptions,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub ordered_inputs: Vec<PacketInputOperand>,
    pub curve: AcceptedCurveSpec,
    pub picked_world_point: Option<Point3>,
    pub closest_parameter: Option<f64>,
    pub insertion_parameters: Vec<f64>,
    pub midpoint_markers: Vec<MidpointMarker>,
    pub consume_ids: Vec<ObjectId>,
    pub history_intent: HistoryIntent,
}

/// Typed completion plan emitted on `Applied` acknowledgement or clean loop exit.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanV1 {
    pub schema_version: u32,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub operation: InsertKnotOperation,
    pub action_kind: Option<InsertKnotActionKind>,
    pub curve_object_id: Option<ObjectId>,
    pub insertion_parameters: Vec<f64>,
    pub midpoint_markers: Vec<MidpointMarker>,
    pub created_object_ids: Vec<ObjectId>,
    pub created_names: Vec<String>,
    pub consume_ids: Vec<ObjectId>,
    pub history_intent: HistoryIntent,
    pub actions_applied_in_session: u64,
    pub message: String,
}

impl PlanV1 {
    /// Validates version, correlation, bounds, finiteness, and history invariants on a `PlanV1`.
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
        validate_text(&self.message, "plan message")?;
        if !self.consume_ids.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "InsertKnot plan must not consume curve IDs (edits are in-place or read-only markers)",
                false,
            ));
        }
        if self.insertion_parameters.len() > MAX_OUTPUT_INSTANCES
            || self.midpoint_markers.len() > MAX_OUTPUT_INSTANCES
            || self.created_object_ids.len() > MAX_OUTPUT_INSTANCES
            || self.created_names.len() > MAX_OUTPUT_INSTANCES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "PlanV1 output count exceeds V1 limit",
                false,
            ));
        }
        for &t in &self.insertion_parameters {
            if !t.is_finite() {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    "PlanV1 insertion parameter must be finite",
                    false,
                ));
            }
        }
        for m in &self.midpoint_markers {
            if m.source_object_id == NIL_ID {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PlanV1 midpoint marker source_object_id must be non-nil",
                    false,
                ));
            }
            if !m.parameter.is_finite() || !point_is_finite(m.point) {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    "PlanV1 midpoint marker coordinates must be finite",
                    false,
                ));
            }
        }
        match self.action_kind {
            None => {
                if self.effect_id != 0
                    || self.history_intent != HistoryIntent::NoNewRecord
                    || !self.insertion_parameters.is_empty()
                    || !self.midpoint_markers.is_empty()
                    || !self.created_object_ids.is_empty()
                    || !self.created_names.is_empty()
                {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "loop-exit PlanV1 must carry effect_id == 0, NoNewRecord, and no mutations",
                        false,
                    ));
                }
            }
            Some(InsertKnotActionKind::InsertKnots) => {
                if self.effect_id == 0
                    || self.curve_object_id.is_none_or(|id| id == NIL_ID)
                    || self.history_intent != HistoryIntent::ExistingSingleRecordOnApply
                    || self.insertion_parameters.is_empty()
                    || !self.midpoint_markers.is_empty()
                    || !self.created_object_ids.is_empty()
                    || !self.created_names.is_empty()
                {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "InsertKnots PlanV1 must carry nonzero effect_id, curve ID, params, and ExistingSingleRecordOnApply",
                        false,
                    ));
                }
            }
            Some(InsertKnotActionKind::PlaceMidpointMarkers) => {
                if self.effect_id == 0
                    || self.curve_object_id.is_none_or(|id| id == NIL_ID)
                    || self.history_intent != HistoryIntent::ExistingSingleRecordOnApply
                    || !self.insertion_parameters.is_empty()
                    || self.midpoint_markers.is_empty()
                    || self.created_object_ids.len() != self.midpoint_markers.len()
                    || self.created_names.len() != self.midpoint_markers.len()
                {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "PlaceMidpointMarkers PlanV1 must carry matching markers and created IDs",
                        false,
                    ));
                }
                for m in &self.midpoint_markers {
                    if Some(m.source_object_id) != self.curve_object_id {
                        return Err(make_error(
                            ErrorCode::InvalidIdentity,
                            "PlanV1 midpoint marker source_object_id disagrees with curve_object_id",
                            false,
                        ));
                    }
                }
                validate_created_markers(
                    self.curve_object_id,
                    &self.created_object_ids,
                    &self.created_names,
                )?;
            }
        }
        Ok(())
    }
}

/// Typed error codes covering protocol, ABI, revision, service, authority, and curve refusals.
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
    UnresolvedObject,
    MissingOrStaleIdentity,
    MissingExactCapability,
    AnalyticMasterRefused,
    NonCurveRejected,
    InvalidCurveGeometry,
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
            | Self::InvalidAcknowledgement
            | Self::InvalidCurveGeometry => AbiStatus::Malformed,
            Self::DuplicateRequest | Self::DuplicateClaim | Self::DuplicateAck => {
                AbiStatus::Duplicate
            }
            Self::OutOfOrderRequest | Self::UnexpectedService => AbiStatus::OutOfOrder,
            Self::StaleRevision | Self::MissingOrStaleIdentity => AbiStatus::Stale,
            Self::Busy => AbiStatus::Busy,
            Self::AlreadyComplete => AbiStatus::Closed,
            Self::CapacityTooSmall => AbiStatus::Capacity,
            Self::LimitExceeded => AbiStatus::Limit,
            Self::UnsupportedOption
            | Self::UnsupportedInput
            | Self::UnresolvedObject
            | Self::MissingExactCapability
            | Self::AnalyticMasterRefused
            | Self::NonCurveRejected => AbiStatus::Unsupported,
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

fn bound_text_utf8(mut text: String) -> String {
    if text.len() <= MAX_TEXT_BYTES {
        return text;
    }
    let suffix = "...";
    let max_body = MAX_TEXT_BYTES.saturating_sub(suffix.len());
    let mut end = max_body.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(suffix);
    text
}

fn validate_created_markers(
    curve_object_id: Option<ObjectId>,
    created_object_ids: &[ObjectId],
    created_names: &[String],
) -> Result<(), Error> {
    let mut seen_created = BTreeSet::new();
    for id in created_object_ids {
        if *id == NIL_ID || Some(*id) == curve_object_id || !seen_created.insert(*id) {
            return Err(make_error(
                ErrorCode::InvalidAcknowledgement,
                "created marker object IDs must be non-nil, unique, and distinct from source curve",
                false,
            ));
        }
    }
    for name in created_names {
        if name.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidAcknowledgement,
                "created marker display name must be non-empty",
                false,
            ));
        }
        validate_text(name, "created_name")?;
    }
    Ok(())
}

fn make_error(code: ErrorCode, diagnostic: impl Into<String>, retryable: bool) -> Error {
    Error {
        schema_version: SCHEMA_VERSION,
        code,
        diagnostic: bound_text_utf8(diagnostic.into()),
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

/// Alias matching `StepV1::validate` convention.
pub type StepV1 = Step;

impl Step {
    /// Validates `schema_version`, correlation, bounds, and outcome invariants on this step.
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
        if self.actions.len() > MAX_RECORDS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "Step actions exceed MAX_RECORDS",
                false,
            ));
        }
        match &self.outcome {
            StepOutcome::AwaitInput { prompt, diagnostic } => {
                validate_text(prompt, "step prompt")?;
                if let Some(d) = diagnostic {
                    validate_text(d, "step diagnostic")?;
                }
                let mut has_prompt = false;
                for action in &self.actions {
                    match action {
                        ControllerAction::Prompt(text) => {
                            validate_text(text, "action prompt")?;
                            has_prompt = true;
                        }
                        ControllerAction::Log(text) => {
                            validate_text(text, "action log")?;
                        }
                        _ => {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "AwaitInput step actions may contain only Prompt/Log",
                                false,
                            ));
                        }
                    }
                }
                if !has_prompt {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitInput step actions must contain at least one Prompt",
                        false,
                    ));
                }
                // `AwaitInput` carries `NoNewRecord` for prompts/options, or
                // `ExistingSingleRecordOnApply` when re-entering the pick loop
                // immediately after an acknowledged `KnotsApplied` action.
            }
            StepOutcome::AwaitClaim { packet } => {
                packet.validate()?;
                if packet.correlation != self.correlation {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Step correlation disagrees with AwaitClaim packet correlation",
                        false,
                    ));
                }
                let [ControllerAction::EmitClaimablePacket {
                    effect_id,
                    request_id,
                }] = self.actions.as_slice()
                else {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim step must carry exactly one EmitClaimablePacket action",
                        false,
                    ));
                };
                if *effect_id != packet.effect_id || *request_id != packet.correlation.request_id {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim EmitClaimablePacket action disagrees with packet",
                        false,
                    ));
                }
                if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim step must carry ExistingSingleRecordOnApply",
                        false,
                    ));
                }
            }
            StepOutcome::Done { plan } => {
                plan.validate()?;
                if plan.correlation != self.correlation {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Step correlation disagrees with Done PlanV1 correlation",
                        false,
                    ));
                }
                if plan.history_intent != self.history_intent {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Step history_intent disagrees with PlanV1",
                        false,
                    ));
                }
                let expect_changed =
                    self.history_intent == HistoryIntent::ExistingSingleRecordOnApply;
                let [ControllerAction::Finish { message, changed }] = self.actions.as_slice()
                else {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Done step must carry exactly one Finish action",
                        false,
                    ));
                };
                if message != &plan.message {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Done step Finish.message disagrees with PlanV1.message",
                        false,
                    ));
                }
                if *changed != expect_changed {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Done step Finish.changed disagrees with history_intent",
                        false,
                    ));
                }
            }
            StepOutcome::Refused { error, .. } => {
                if error.schema_version != SCHEMA_VERSION {
                    return Err(make_error(
                        ErrorCode::UnsupportedVersion,
                        "Refused step error has unsupported schema_version",
                        false,
                    ));
                }
                validate_text(&error.diagnostic, "error diagnostic")?;
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Refused step must carry HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                let [ControllerAction::Refuse { error: act_err }] = self.actions.as_slice() else {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Refused step must carry exactly one Refuse action",
                        false,
                    ));
                };
                if act_err != error {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Refused step action error disagrees with outcome",
                        false,
                    ));
                }
            }
            StepOutcome::Cancelled { message } => {
                validate_text(message, "cancel message")?;
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Cancelled step must carry HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                let [ControllerAction::Cancel { message: act_msg }] = self.actions.as_slice()
                else {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Cancelled step must carry exactly one Cancel action",
                        false,
                    ));
                };
                if act_msg != message {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Cancelled step action message disagrees with outcome",
                        false,
                    ));
                }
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
                message: if plan.message.is_empty() {
                    None
                } else {
                    Some(plan.message.clone())
                },
                done: true,
            },
            StepOutcome::Refused { error, terminal } => ControllerStep {
                message: Some(error.diagnostic.clone()),
                done: *terminal,
            },
            StepOutcome::Cancelled { message } => ControllerStep {
                message: Some(message.clone()),
                done: true,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// C-ABI-compatible #[repr(C)] packet headers and request descriptors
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
    pub reserved: u32,
    pub pad: u32,
}

impl ClaimRequestC {
    /// Builds a valid V1 claim request.
    pub fn new(request_id: u64, effect_id: u64, document_revision: u64) -> Self {
        Self {
            version: SCHEMA_VERSION,
            size: size_of::<Self>() as u32,
            request_id,
            effect_id,
            document_revision,
            reserved: 0,
            pad: 0,
        }
    }
}

/// `#[repr(C)]` version=1 / size-tagged wire header for serialized `PacketV1` (200 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacketHeaderC {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub action_kind: u32,
    pub trigger_mode: u32,
    pub option_flags: u32,
    pub packet_flags: u32,
    pub curve_layer_id: u32,
    pub curve_degree: u32,
    pub curve_cv_count: u32,
    pub input_count: u32,
    pub distinct_knot_count: u32,
    pub interval_count: u32,
    pub insertion_param_count: u32,
    pub marker_count: u32,
    pub reserved: u32,
    pub pad: u32,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub curve_revision: u64,
    pub payload_bytes: u64,
    pub domain_min: f64,
    pub domain_max: f64,
    pub closest_parameter: f64,
    pub picked_world_point: [f64; 3],
    pub document_id: [u8; 16],
    pub curve_object_id: [u8; 16],
}

/// `#[repr(C)]` version=1 / size-tagged operand record in wire packet (48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputOperandRecordC {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    pub layer_id: u32,
    pub object_id: [u8; 16],
    pub revision: u64,
    pub reserved: u32,
    pub pad: u32,
}

/// `#[repr(C)]` version=1 / size-tagged distinct knot interval record in wire packet (40 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnotIntervalRecordC {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub pad: u32,
    pub start: f64,
    pub end: f64,
    pub midpoint: f64,
}

/// `#[repr(C)]` version=1 / size-tagged insertion parameter record in wire packet (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertionParamRecordC {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub pad: u32,
    pub parameter: f64,
}

/// `#[repr(C)]` version=1 / size-tagged midpoint marker record in wire packet (72 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidpointMarkerRecordC {
    pub version: u32,
    pub size: u32,
    pub layer_id: u32,
    pub reserved: u32,
    pub source_object_id: [u8; 16],
    pub source_revision: u64,
    pub parameter: f64,
    pub point: [f64; 3],
}

const PACKET_HEADER_WIRE_BYTES: usize = size_of::<PacketHeaderC>();
const INPUT_OPERAND_WIRE_BYTES: usize = size_of::<InputOperandRecordC>();
const KNOT_INTERVAL_WIRE_BYTES: usize = size_of::<KnotIntervalRecordC>();
const INSERTION_PARAM_WIRE_BYTES: usize = size_of::<InsertionParamRecordC>();
const MIDPOINT_MARKER_WIRE_BYTES: usize = size_of::<MidpointMarkerRecordC>();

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
            "packet floating-point value must be finite",
            false,
        ));
    }
    Ok(val)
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

fn validate_item_envelope(item: &CurveSelectionItem) -> Result<(), Error> {
    if item.object_id == NIL_ID {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            "selection item object_id must be non-nil",
            false,
        ));
    }
    validate_text(&item.display_name, "display_name")?;
    if let CurveCapability::ExactNurbsCurve {
        degree,
        knots,
        control_points,
        ..
    } = &item.capability
    {
        if *degree == 0 || *degree > MAX_DEGREE {
            return Err(make_error(
                ErrorCode::InvalidCurveGeometry,
                format!(
                    "curve '{}' degree {} outside 1..={MAX_DEGREE}",
                    item.display_name, degree
                ),
                false,
            ));
        }
        if control_points.len() > MAX_CONTROL_POINTS || knots.len() > MAX_RECORDS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                format!(
                    "curve '{}' exceeds V1 control/knot limit",
                    item.display_name
                ),
                false,
            ));
        }
        if knots.iter().any(|k| !k.is_finite()) {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                format!("curve '{}' contains non-finite knot", item.display_name),
                false,
            ));
        }
        for cp in control_points {
            if !cp.xw.is_finite() || !cp.yw.is_finite() || !cp.zw.is_finite() || !cp.w.is_finite() {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    format!(
                        "curve '{}' contains non-finite control point",
                        item.display_name
                    ),
                    false,
                ));
            }
            if cp.w <= 0.0 {
                return Err(make_error(
                    ErrorCode::InvalidCurveGeometry,
                    format!(
                        "curve '{}' contains non-positive weight {}",
                        item.display_name, cp.w
                    ),
                    false,
                ));
            }
        }
    }
    Ok(())
}

/// Validates and converts `CurveCapability::ExactNurbsCurve` into a `CurveData`
/// backed by `narwhal_pure_core::nearest::Nurbs`.
fn validate_and_build_curve_data(
    name: &str,
    cap: &CurveCapability,
) -> Result<CurveData, (ErrorCode, String)> {
    let CurveCapability::ExactNurbsCurve {
        degree,
        is_rational,
        is_closed,
        has_analytic_master,
        knots,
        control_points,
    } = cap
    else {
        return Err((
            ErrorCode::MissingExactCapability,
            format!("InsertKnot: '{name}' lacks authoritative exact NURBS curve data"),
        ));
    };

    if *has_analytic_master {
        return Err((
            ErrorCode::AnalyticMasterRefused,
            format!(
                "InsertKnot: '{name}' has an analytic master; inserting a knot into it is not implemented yet -- mutating the proxy alone would leave the master behind"
            ),
        ));
    }
    if control_points.len() > MAX_CONTROL_POINTS || knots.len() > MAX_RECORDS {
        return Err((
            ErrorCode::LimitExceeded,
            format!("InsertKnot: '{name}' exceeds V1 curve size bounds"),
        ));
    }

    let mut flat_cvs = Vec::with_capacity(control_points.len().saturating_mul(4));
    for cp in control_points {
        flat_cvs.push(cp.xw);
        flat_cvs.push(cp.yw);
        flat_cvs.push(cp.zw);
        flat_cvs.push(cp.w);
    }
    let flags = if *is_closed {
        crate::curve_input::CURVE_CLOSED
    } else {
        0
    };
    let data = CurveData::new(
        name,
        flags,
        *degree,
        u32::from(*is_rational),
        knots,
        &flat_cvs,
    )
    .map_err(|r| {
        (
            ErrorCode::InvalidCurveGeometry,
            format!(
                "InsertKnot: '{name}' has invalid NURBS geometry ({})",
                r.message()
            ),
        )
    })?;
    if data.nurbs().is_none() {
        return Err((
            ErrorCode::InvalidCurveGeometry,
            format!("InsertKnot: '{name}' could not build an exact NURBS evaluator"),
        ));
    }
    Ok(data)
}

fn overflow_safe_midpoint(a: f64, b: f64) -> f64 {
    let diff = b - a;
    let mid = if diff.is_finite() {
        a + 0.5 * diff
    } else {
        0.5 * a + 0.5 * b
    };
    if mid == 0.0 {
        0.0
    } else {
        mid
    }
}

fn overflow_safe_mirror(domain_min: f64, domain_max: f64, t: f64) -> f64 {
    let sum = domain_min + domain_max;
    let m = if sum.is_finite() {
        sum - t
    } else {
        (domain_max - t) + domain_min
    };
    if m == 0.0 {
        0.0
    } else {
        m
    }
}

fn distinct_knots_and_intervals(
    knots: &[f64],
    domain_min: f64,
    domain_max: f64,
) -> (Vec<f64>, Vec<KnotInterval>) {
    let mut vals = Vec::with_capacity(knots.len().saturating_add(2));
    vals.push(if domain_min == 0.0 { 0.0 } else { domain_min });
    for &k in knots {
        if k.is_finite() && k >= domain_min && k <= domain_max {
            vals.push(if k == 0.0 { 0.0 } else { k });
        }
    }
    vals.push(if domain_max == 0.0 { 0.0 } else { domain_max });
    vals.sort_by(f64::total_cmp);

    let mut distinct: Vec<f64> = Vec::with_capacity(vals.len());
    for v in vals {
        match distinct.last().copied() {
            Some(prev) if v <= prev => {}
            _ => distinct.push(v),
        }
    }

    let mut intervals = Vec::with_capacity(distinct.len().saturating_sub(1));
    for pair in distinct.windows(2) {
        if let [a, b] = pair {
            if *b > *a {
                intervals.push(KnotInterval {
                    start: *a,
                    end: *b,
                    midpoint: overflow_safe_midpoint(*a, *b),
                });
            }
        }
    }
    (distinct, intervals)
}

impl PacketV1 {
    /// Validates version, family/action/trigger/options, correlation, bounds,
    /// finiteness, and curve/parameter/marker consistency.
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
        if self.family_id != FAMILY_INSERT_KNOT_COMMAND_V1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                format!(
                    "unsupported family_id {}; expected {}",
                    self.family_id, FAMILY_INSERT_KNOT_COMMAND_V1
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        if self.effect_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet effect_id must be nonzero",
                false,
            ));
        }
        if !self.consume_ids.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "InsertKnot never consumes source curves (consume_ids must be empty)",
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
        let Some(op_in) = self.ordered_inputs.first() else {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "InsertKnot packet must contain exactly one ordered curve operand",
                false,
            ));
        };
        if self.ordered_inputs.len() != 1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "InsertKnot packet must contain exactly one ordered curve operand",
                false,
            ));
        }
        if op_in.object_id == NIL_ID
            || op_in.object_id != self.curve.object_id
            || op_in.kind != GeometryKind::Curve
            || op_in.revision != self.correlation.document_revision
            || self.curve.revision != self.correlation.document_revision
            || op_in.layer_id != self.curve.layer_id
        {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet operand identity/revision/layer disagrees with accepted curve",
                false,
            ));
        }
        if self.curve.degree == 0
            || self.curve.degree > MAX_DEGREE
            || (self.curve.control_point_count as usize) < (self.curve.degree as usize + 1)
            || (self.curve.control_point_count as usize) > MAX_CONTROL_POINTS
        {
            return Err(make_error(
                ErrorCode::InvalidCurveGeometry,
                "packet curve degree or control_point_count is invalid",
                false,
            ));
        }
        if !self.curve.domain_min.is_finite()
            || !self.curve.domain_max.is_finite()
            || self.curve.domain_max <= self.curve.domain_min
        {
            return Err(make_error(
                ErrorCode::InvalidCurveGeometry,
                "packet curve domain must be finite and strictly increasing",
                false,
            ));
        }
        if self.curve.distinct_knots.len() > MAX_RECORDS
            || self.curve.intervals.len() > MAX_RECORDS
            || self.insertion_parameters.len() > MAX_OUTPUT_INSTANCES
            || self.midpoint_markers.len() > MAX_OUTPUT_INSTANCES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet record counts exceed V1 limits",
                false,
            ));
        }
        if self.curve.distinct_knots.len() < 2
            || self.curve.intervals.len() + 1 != self.curve.distinct_knots.len()
        {
            return Err(make_error(
                ErrorCode::InvalidCurveGeometry,
                "packet distinct_knots and intervals are inconsistent",
                false,
            ));
        }
        let canon_min = if self.curve.domain_min == 0.0 {
            0.0
        } else {
            self.curve.domain_min
        };
        let canon_max = if self.curve.domain_max == 0.0 {
            0.0
        } else {
            self.curve.domain_max
        };
        if self.curve.distinct_knots.first().copied() != Some(canon_min)
            || self.curve.distinct_knots.last().copied() != Some(canon_max)
        {
            return Err(make_error(
                ErrorCode::InvalidCurveGeometry,
                "packet distinct_knots endpoints must match curve domain [domain_min, domain_max]",
                false,
            ));
        }
        for pair in self.curve.distinct_knots.windows(2) {
            if let [a, b] = pair {
                if !a.is_finite() || !b.is_finite() || *b <= *a {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        "packet distinct_knots must be finite and strictly increasing",
                        false,
                    ));
                }
            }
        }
        for (idx, iv) in self.curve.intervals.iter().enumerate() {
            let expected_start = self.curve.distinct_knots.get(idx).copied();
            let expected_end = self.curve.distinct_knots.get(idx + 1).copied();
            let expected_mid = overflow_safe_midpoint(iv.start, iv.end);
            if !iv.start.is_finite()
                || !iv.end.is_finite()
                || !iv.midpoint.is_finite()
                || iv.end <= iv.start
                || Some(iv.start) != expected_start
                || Some(iv.end) != expected_end
                || iv.midpoint != expected_mid
            {
                return Err(make_error(
                    ErrorCode::InvalidCurveGeometry,
                    "packet knot interval disagrees with distinct_knots or expected midpoint",
                    false,
                ));
            }
        }
        match (self.picked_world_point, self.closest_parameter) {
            (Some(pt), Some(t)) => {
                if !point_is_finite(pt) || !t.is_finite() {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        "packet pick location/parameter must be finite",
                        false,
                    ));
                }
                if t < self.curve.domain_min || t > self.curve.domain_max {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        "packet closest_parameter lies outside curve domain",
                        false,
                    ));
                }
                if self.trigger_mode != InsertKnotTriggerMode::Pick {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "picked point/parameter is valid only with TriggerMode::Pick",
                        false,
                    ));
                }
            }
            (None, None) => {
                if self.trigger_mode == InsertKnotTriggerMode::Pick {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "TriggerMode::Pick requires picked_world_point and closest_parameter",
                        false,
                    ));
                }
            }
            _ => {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "picked_world_point and closest_parameter must both be present or both absent",
                    false,
                ));
            }
        }
        match self.action_kind {
            InsertKnotActionKind::InsertKnots => {
                if self.trigger_mode == InsertKnotTriggerMode::Midpoints {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "InsertKnots action cannot have TriggerMode::Midpoints",
                        false,
                    ));
                }
                if self.options.midpoints {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "InsertKnots action cannot have Midpoints=Yes",
                        false,
                    ));
                }
                if self.insertion_parameters.is_empty() || !self.midpoint_markers.is_empty() {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "InsertKnots packet requires non-empty insertion_parameters and no markers",
                        false,
                    ));
                }
                for pair in self.insertion_parameters.windows(2) {
                    if let [a, b] = pair {
                        if *b < *a {
                            return Err(make_error(
                                ErrorCode::InvalidCurveGeometry,
                                "insertion_parameters must be sorted in ascending order",
                                false,
                            ));
                        }
                    }
                }
                for &t in &self.insertion_parameters {
                    if !t.is_finite() || t < self.curve.domain_min || t > self.curve.domain_max {
                        return Err(make_error(
                            ErrorCode::InvalidCurveGeometry,
                            "insertion parameter lies outside curve domain",
                            false,
                        ));
                    }
                }
                match self.trigger_mode {
                    InsertKnotTriggerMode::Automatic => {
                        let expected: Vec<f64> =
                            self.curve.intervals.iter().map(|iv| iv.midpoint).collect();
                        if self.insertion_parameters != expected {
                            return Err(make_error(
                                ErrorCode::InvalidCurveGeometry,
                                "Automatic packet insertion_parameters must match knot interval midpoints",
                                false,
                            ));
                        }
                    }
                    InsertKnotTriggerMode::Pick => {
                        let Some(t) = self.closest_parameter else {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "Pick packet missing closest_parameter",
                                false,
                            ));
                        };
                        let clamped_t = t.clamp(self.curve.domain_min, self.curve.domain_max);
                        let mirror = overflow_safe_mirror(
                            self.curve.domain_min,
                            self.curve.domain_max,
                            clamped_t,
                        )
                        .clamp(self.curve.domain_min, self.curve.domain_max);
                        let max_len = if self.options.symmetrical { 2 } else { 1 };
                        if self.insertion_parameters.len() > max_len
                            || !self.insertion_parameters.contains(&clamped_t)
                            || self.insertion_parameters.iter().any(|&p| {
                                p != clamped_t && (!self.options.symmetrical || p != mirror)
                            })
                        {
                            return Err(make_error(
                                ErrorCode::InvalidCurveGeometry,
                                "Pick packet insertion_parameters disagree with closest_parameter and Symmetrical option",
                                false,
                            ));
                        }
                    }
                    InsertKnotTriggerMode::Midpoints => {}
                }
            }
            InsertKnotActionKind::PlaceMidpointMarkers => {
                if self.trigger_mode != InsertKnotTriggerMode::Midpoints {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "PlaceMidpointMarkers requires TriggerMode::Midpoints",
                        false,
                    ));
                }
                if !self.options.midpoints {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "PlaceMidpointMarkers requires options.midpoints == true",
                        false,
                    ));
                }
                if !self.insertion_parameters.is_empty()
                    || self.midpoint_markers.len() != self.curve.intervals.len()
                {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "PlaceMidpointMarkers requires one marker per knot interval and zero insertions",
                        false,
                    ));
                }
                for (m, iv) in self.midpoint_markers.iter().zip(&self.curve.intervals) {
                    if m.source_object_id != self.curve.object_id
                        || m.source_revision != self.correlation.document_revision
                        || m.layer_id != self.curve.layer_id
                    {
                        return Err(make_error(
                            ErrorCode::InvalidIdentity,
                            "midpoint marker metadata disagrees with accepted curve",
                            false,
                        ));
                    }
                    if !m.parameter.is_finite()
                        || !point_is_finite(m.point)
                        || m.parameter != iv.midpoint
                    {
                        return Err(make_error(
                            ErrorCode::NonFiniteValue,
                            "midpoint marker parameter/point disagrees with interval midpoint",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Strictly validates every packet invariant including full `Symmetrical=Yes`
    /// mirror parameter completeness (used by wire decoding and consumer preflight).
    pub fn validate_strict(&self) -> Result<(), Error> {
        self.validate()?;
        if self.action_kind == InsertKnotActionKind::InsertKnots
            && self.trigger_mode == InsertKnotTriggerMode::Pick
            && self.options.symmetrical
        {
            if let Some(t) = self.closest_parameter {
                let clamped_t = t.clamp(self.curve.domain_min, self.curve.domain_max);
                let mirror =
                    overflow_safe_mirror(self.curve.domain_min, self.curve.domain_max, clamped_t);
                let mut expected = vec![clamped_t];
                if (mirror - clamped_t).abs() > SYMMETRY_DEDUP_TOLERANCE {
                    expected.push(mirror.clamp(self.curve.domain_min, self.curve.domain_max));
                }
                expected.sort_by(f64::total_cmp);
                if self.insertion_parameters != expected {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        "Symmetrical Pick packet insertion_parameters disagree with expected mirrored parameters",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    /// Serializes this validated packet into canonical little-endian wire bytes.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, Error> {
        self.validate_strict()?;
        let body_inputs = self
            .ordered_inputs
            .len()
            .checked_mul(INPUT_OPERAND_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "input byte overflow", false))?;
        let body_knots = self
            .curve
            .distinct_knots
            .len()
            .checked_mul(8)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "knot byte overflow", false))?;
        let body_intervals = self
            .curve
            .intervals
            .len()
            .checked_mul(KNOT_INTERVAL_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "interval byte overflow", false))?;
        let body_params = self
            .insertion_parameters
            .len()
            .checked_mul(INSERTION_PARAM_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "param byte overflow", false))?;
        let body_markers = self
            .midpoint_markers
            .len()
            .checked_mul(MIDPOINT_MARKER_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "marker byte overflow", false))?;
        let total = PACKET_HEADER_WIRE_BYTES
            .checked_add(body_inputs)
            .and_then(|v| v.checked_add(body_knots))
            .and_then(|v| v.checked_add(body_intervals))
            .and_then(|v| v.checked_add(body_params))
            .and_then(|v| v.checked_add(body_markers))
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "packet byte overflow", false))?;
        if total > MAX_PACKET_BYTES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                format!("packet size {total} exceeds MAX_PACKET_BYTES ({MAX_PACKET_BYTES})"),
                false,
            ));
        }

        let mut packet_flags = 0u32;
        if self.picked_world_point.is_some() {
            packet_flags |= PACKET_FLAG_HAS_PICK;
        }
        if self.curve.is_rational {
            packet_flags |= PACKET_FLAG_CURVE_RATIONAL;
        }
        if self.curve.is_closed {
            packet_flags |= PACKET_FLAG_CURVE_CLOSED;
        }
        let picked = self.picked_world_point.unwrap_or([0.0; 3]);
        let closest_param = self.closest_parameter.unwrap_or(0.0);

        let mut out = Vec::with_capacity(total);
        // PacketHeaderC (200 bytes)
        write_u32(&mut out, SCHEMA_VERSION);
        write_u32(&mut out, PACKET_HEADER_WIRE_BYTES as u32);
        write_u32(&mut out, self.family_id);
        write_u32(&mut out, self.operation as u32);
        write_u32(&mut out, self.action_kind as u32);
        write_u32(&mut out, self.trigger_mode as u32);
        write_u32(&mut out, self.options.to_flags());
        write_u32(&mut out, packet_flags);
        write_u32(&mut out, self.curve.layer_id);
        write_u32(&mut out, self.curve.degree);
        write_u32(&mut out, self.curve.control_point_count);
        write_u32(&mut out, self.ordered_inputs.len() as u32);
        write_u32(&mut out, self.curve.distinct_knots.len() as u32);
        write_u32(&mut out, self.curve.intervals.len() as u32);
        write_u32(&mut out, self.insertion_parameters.len() as u32);
        write_u32(&mut out, self.midpoint_markers.len() as u32);
        write_u32(&mut out, 0); // reserved
        write_u32(&mut out, 0); // pad
        write_u64(&mut out, self.correlation.session_id);
        write_u64(&mut out, self.correlation.request_id);
        write_u64(&mut out, self.effect_id);
        write_u64(&mut out, self.correlation.document_revision);
        write_u64(&mut out, self.curve.revision);
        write_u64(&mut out, total as u64);
        write_f64(&mut out, self.curve.domain_min);
        write_f64(&mut out, self.curve.domain_max);
        write_f64(&mut out, closest_param);
        for c in picked {
            write_f64(&mut out, c);
        }
        out.extend_from_slice(&self.correlation.document_id);
        out.extend_from_slice(&self.curve.object_id);

        for op in &self.ordered_inputs {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, INPUT_OPERAND_WIRE_BYTES as u32);
            write_u32(&mut out, op.kind as u32);
            write_u32(&mut out, op.layer_id);
            out.extend_from_slice(&op.object_id);
            write_u64(&mut out, op.revision);
            write_u32(&mut out, 0); // reserved
            write_u32(&mut out, 0); // pad
        }

        for &k in &self.curve.distinct_knots {
            write_f64(&mut out, k);
        }

        for iv in &self.curve.intervals {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, KNOT_INTERVAL_WIRE_BYTES as u32);
            write_u32(&mut out, 0); // reserved
            write_u32(&mut out, 0); // pad
            write_f64(&mut out, iv.start);
            write_f64(&mut out, iv.end);
            write_f64(&mut out, iv.midpoint);
        }

        for &param in &self.insertion_parameters {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, INSERTION_PARAM_WIRE_BYTES as u32);
            write_u32(&mut out, 0); // reserved
            write_u32(&mut out, 0); // pad
            write_f64(&mut out, param);
        }

        for m in &self.midpoint_markers {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, MIDPOINT_MARKER_WIRE_BYTES as u32);
            write_u32(&mut out, m.layer_id);
            write_u32(&mut out, 0); // reserved
            out.extend_from_slice(&m.source_object_id);
            write_u64(&mut out, m.source_revision);
            write_f64(&mut out, m.parameter);
            for c in m.point {
                write_f64(&mut out, c);
            }
        }

        Ok(out)
    }

    /// Decodes and strictly validates wire packet bytes.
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
        let action_raw = read_u32(bytes, &mut off)?;
        let trigger_raw = read_u32(bytes, &mut off)?;
        let option_flags = read_u32(bytes, &mut off)?;
        let packet_flags = read_u32(bytes, &mut off)?;
        let curve_layer_id = read_u32(bytes, &mut off)?;
        let curve_degree = read_u32(bytes, &mut off)?;
        let curve_cv_count = read_u32(bytes, &mut off)?;
        let input_count = read_u32(bytes, &mut off)? as usize;
        let distinct_knot_count = read_u32(bytes, &mut off)? as usize;
        let interval_count = read_u32(bytes, &mut off)? as usize;
        let insertion_param_count = read_u32(bytes, &mut off)? as usize;
        let marker_count = read_u32(bytes, &mut off)? as usize;
        let reserved = read_u32(bytes, &mut off)?;
        let pad = read_u32(bytes, &mut off)?;
        let session_id = read_u64(bytes, &mut off)?;
        let request_id = read_u64(bytes, &mut off)?;
        let effect_id = read_u64(bytes, &mut off)?;
        let document_revision = read_u64(bytes, &mut off)?;
        let curve_revision = read_u64(bytes, &mut off)?;
        let payload_bytes = read_u64(bytes, &mut off)?;
        let domain_min = read_f64(bytes, &mut off)?;
        let domain_max = read_f64(bytes, &mut off)?;
        let closest_param_raw = read_f64(bytes, &mut off)?;
        let px = read_f64(bytes, &mut off)?;
        let py = read_f64(bytes, &mut off)?;
        let pz = read_f64(bytes, &mut off)?;
        let document_id = read_id16(bytes, &mut off)?;
        let curve_object_id = read_id16(bytes, &mut off)?;

        if reserved != 0 || pad != 0 || (packet_flags & !PACKET_FLAGS_MASK) != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "packet header reserved/flag bits must be zero",
                false,
            ));
        }
        if family_id != FAMILY_INSERT_KNOT_COMMAND_V1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "unknown family_id in packet header",
                false,
            ));
        }
        let operation = InsertKnotOperation::from_raw(op_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown op_id in packet header",
                false,
            )
        })?;
        let action_kind = InsertKnotActionKind::from_raw(action_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown action_kind in packet header",
                false,
            )
        })?;
        let trigger_mode = InsertKnotTriggerMode::from_raw(trigger_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown trigger_mode in packet header",
                false,
            )
        })?;
        let options = InsertKnotOptions::from_flags(option_flags).ok_or_else(|| {
            make_error(
                ErrorCode::NonZeroReserved,
                "reserved option flag bits must be zero",
                false,
            )
        })?;
        if input_count > MAX_RECORDS
            || distinct_knot_count > MAX_RECORDS
            || interval_count > MAX_RECORDS
            || insertion_param_count > MAX_OUTPUT_INSTANCES
            || marker_count > MAX_OUTPUT_INSTANCES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet record counts exceed V1 limits",
                false,
            ));
        }

        let expected_bytes = PACKET_HEADER_WIRE_BYTES
            .checked_add(input_count.saturating_mul(INPUT_OPERAND_WIRE_BYTES))
            .and_then(|v| v.checked_add(distinct_knot_count.saturating_mul(8)))
            .and_then(|v| v.checked_add(interval_count.saturating_mul(KNOT_INTERVAL_WIRE_BYTES)))
            .and_then(|v| {
                v.checked_add(insertion_param_count.saturating_mul(INSERTION_PARAM_WIRE_BYTES))
            })
            .and_then(|v| v.checked_add(marker_count.saturating_mul(MIDPOINT_MARKER_WIRE_BYTES)))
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

        let mut ordered_inputs = Vec::with_capacity(input_count);
        for _ in 0..input_count {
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
            let kind_raw = read_u32(bytes, &mut off)?;
            let kind = GeometryKind::from_raw(kind_raw).ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "unknown geometry kind in operand record",
                    false,
                )
            })?;
            let layer_id = read_u32(bytes, &mut off)?;
            let object_id = read_id16(bytes, &mut off)?;
            let revision = read_u64(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            let rec_pad = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 || rec_pad != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "operand record reserved bits must be zero",
                    false,
                ));
            }
            ordered_inputs.push(PacketInputOperand {
                object_id,
                revision,
                kind,
                layer_id,
            });
        }

        let mut distinct_knots = Vec::with_capacity(distinct_knot_count);
        for _ in 0..distinct_knot_count {
            distinct_knots.push(read_f64(bytes, &mut off)?);
        }

        let mut intervals = Vec::with_capacity(interval_count);
        for _ in 0..interval_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported KnotIntervalRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != KNOT_INTERVAL_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed KnotIntervalRecordC size",
                    false,
                ));
            }
            let rec_reserved = read_u32(bytes, &mut off)?;
            let rec_pad = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 || rec_pad != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "interval record reserved bits must be zero",
                    false,
                ));
            }
            let start = read_f64(bytes, &mut off)?;
            let end = read_f64(bytes, &mut off)?;
            let midpoint = read_f64(bytes, &mut off)?;
            intervals.push(KnotInterval {
                start,
                end,
                midpoint,
            });
        }

        let mut insertion_parameters = Vec::with_capacity(insertion_param_count);
        for _ in 0..insertion_param_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported InsertionParamRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != INSERTION_PARAM_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed InsertionParamRecordC size",
                    false,
                ));
            }
            let rec_reserved = read_u32(bytes, &mut off)?;
            let rec_pad = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 || rec_pad != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "insertion param record reserved bits must be zero",
                    false,
                ));
            }
            insertion_parameters.push(read_f64(bytes, &mut off)?);
        }

        let mut midpoint_markers = Vec::with_capacity(marker_count);
        for _ in 0..marker_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported MidpointMarkerRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != MIDPOINT_MARKER_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed MidpointMarkerRecordC size",
                    false,
                ));
            }
            let layer_id = read_u32(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "marker record reserved bits must be zero",
                    false,
                ));
            }
            let source_object_id = read_id16(bytes, &mut off)?;
            let source_revision = read_u64(bytes, &mut off)?;
            let parameter = read_f64(bytes, &mut off)?;
            let mx = read_f64(bytes, &mut off)?;
            let my = read_f64(bytes, &mut off)?;
            let mz = read_f64(bytes, &mut off)?;
            midpoint_markers.push(MidpointMarker {
                source_object_id,
                source_revision,
                layer_id,
                parameter,
                point: [mx, my, mz],
            });
        }

        let has_pick = (packet_flags & PACKET_FLAG_HAS_PICK) != 0;
        let (picked_world_point, closest_parameter) = if has_pick {
            (Some([px, py, pz]), Some(closest_param_raw))
        } else {
            (None, None)
        };

        let packet = Self {
            schema_version: version,
            family_id,
            operation,
            action_kind,
            trigger_mode,
            options,
            correlation: Correlation {
                session_id,
                request_id,
                document_id,
                document_revision,
            },
            effect_id,
            ordered_inputs,
            curve: AcceptedCurveSpec {
                object_id: curve_object_id,
                revision: curve_revision,
                layer_id: curve_layer_id,
                degree: curve_degree,
                control_point_count: curve_cv_count,
                is_rational: (packet_flags & PACKET_FLAG_CURVE_RATIONAL) != 0,
                is_closed: (packet_flags & PACKET_FLAG_CURVE_CLOSED) != 0,
                domain_min,
                domain_max,
                distinct_knots,
                intervals,
            },
            picked_world_point,
            closest_parameter,
            insertion_parameters,
            midpoint_markers,
            consume_ids: Vec::new(),
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        packet.validate_strict()?;
        Ok(packet)
    }
}

// ---------------------------------------------------------------------------
// Session State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum BoundCurveTarget {
    Unselected,
    /// Step 0 accepted a name/item; validated on Step 1 action (or Midpoints transition).
    ByName(String),
    Item(CurveSelectionItem),
}

#[derive(Clone, Debug, PartialEq)]
enum SessionPhase {
    Collecting {
        target: BoundCurveTarget,
        staged_pick: Option<Point3>,
    },
    AwaitClaim {
        target_item: CurveSelectionItem,
        packet: Box<PacketV1>,
        claimed: bool,
    },
    Closed,
}

/// Offline V1 native session for `InsertKnot` repeated-pick, symmetric, and
/// automatic command packets.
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
    operation: InsertKnotOperation,
    frame: CPlaneFrame,
    model_unit: String,
    protocol: Protocol,
    known_objects: Vec<CurveSelectionItem>,
    actions_applied: u64,
    phase: SessionPhase,
}

impl Session {
    /// Starts a new `InsertKnot` session from a `schema_version = 1` / size-tagged
    /// initial snapshot. Any validation failure returns `Err(Error)` with zero state.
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
        let frame = input.frame.unwrap_or(CPlaneFrame::WORLD_TOP);
        validate_frame(&frame)?;
        if input.model_unit.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "model_unit must be non-empty",
                false,
            ));
        }
        validate_text(&input.model_unit, "model_unit")?;
        if input.preselected.len() > MAX_RECORDS || input.known_objects.len() > MAX_RECORDS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "preselected or known_objects exceeds MAX_RECORDS",
                false,
            ));
        }
        for item in input.preselected.iter().chain(input.known_objects.iter()) {
            validate_item_envelope(item)?;
        }

        let descriptor = input.operation.descriptor();
        if descriptor.validate().is_err() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "invalid protocol descriptor",
                false,
            ));
        }

        let mut protocol = Protocol::new(std::sync::Arc::new(descriptor));
        protocol.set_option_value("Midpoints", Value::Bool(input.options.midpoints));
        protocol.set_option_value("Symmetrical", Value::Bool(input.options.symmetrical));

        let preselect_names: Vec<String> = input
            .preselected
            .iter()
            .map(|i| i.display_name.clone())
            .collect();
        let p_ctx = ProtocolContext {
            cplane: frame.to_protocol_cplane(),
            model_unit: &input.model_unit,
            selection: &preselect_names,
        };
        let _begin_step = protocol.begin(&p_ctx);

        let mut known_objects = Vec::with_capacity(input.known_objects.len());
        let mut by_id: BTreeMap<ObjectId, usize> = BTreeMap::new();
        for obj in input.known_objects {
            if let Some(&idx) = by_id.get(&obj.object_id) {
                if known_objects.get(idx) != Some(&obj) {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        format!(
                            "Input known_objects contains conflicting rows for '{}'",
                            obj.display_name
                        ),
                        false,
                    ));
                }
            } else {
                by_id.insert(obj.object_id, known_objects.len());
                known_objects.push(obj);
            }
        }
        for pre in &input.preselected {
            if let Some(&idx) = by_id.get(&pre.object_id) {
                if known_objects.get(idx) != Some(pre) {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        format!(
                            "Input preselected item '{}' conflicts with known_objects",
                            pre.display_name
                        ),
                        false,
                    ));
                }
            } else {
                if known_objects.len() >= MAX_RECORDS {
                    return Err(make_error(
                        ErrorCode::LimitExceeded,
                        "merged preselected and known_objects exceeds MAX_RECORDS",
                        false,
                    ));
                }
                by_id.insert(pre.object_id, known_objects.len());
                known_objects.push(pre.clone());
            }
        }

        let initial_target = match input.preselected.first() {
            Some(first) => BoundCurveTarget::Item(first.clone()),
            None => BoundCurveTarget::Unselected,
        };

        let mut session = Self {
            session_id: input.correlation.session_id,
            document_id: input.correlation.document_id,
            observed_revision: input.correlation.document_revision,
            last_request_id: input.correlation.request_id,
            next_effect_id: 1,
            operation: input.operation,
            frame,
            model_unit: input.model_unit,
            protocol,
            known_objects,
            actions_applied: 0,
            phase: SessionPhase::Collecting {
                target: initial_target,
                staged_pick: None,
            },
        };

        if session.protocol.step_index == 1 && session.options().midpoints {
            let step = session.emit_midpoints_packet(input.correlation);
            return Ok((session, step));
        }

        let prompt = session.protocol.prompt();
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

    /// Current typed options held by this session.
    pub fn options(&self) -> InsertKnotOptions {
        InsertKnotOptions {
            midpoints: matches!(
                self.protocol.option_value("Midpoints"),
                Some(Value::Bool(true))
            ),
            symmetrical: matches!(
                self.protocol.option_value("Symmetrical"),
                Some(Value::Bool(true))
            ),
        }
    }

    /// Current `Protocol` step index (0 = curve selection, 1 = knot point loop).
    pub fn step_index(&self) -> usize {
        self.protocol.step_index
    }

    /// Current formatted command prompt.
    pub fn prompt(&self) -> String {
        self.protocol.prompt()
    }

    /// Returns true once the session has reached `Done`, `Cancelled`, or terminal `Refused`.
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

    /// Feeds one interactive input into the session. Any envelope, correlation,
    /// revision, or `Busy`/`AlreadyComplete`/`UnexpectedService` error leaves
    /// session state completely untouched so retries succeed.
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
        if event.correlation.request_id < self.last_request_id
            || event.correlation.request_id != self.last_request_id + 1
        {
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

        if let EventValue::ServiceReply { .. } = event.value {
            return Err(make_error(
                ErrorCode::UnexpectedService,
                "InsertKnot session has no pending external service request",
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
            SessionPhase::Collecting { .. } => {}
        }

        match event.value {
            EventValue::ServiceReply { .. } => Err(make_error(
                ErrorCode::UnexpectedService,
                "InsertKnot session has no pending external service request",
                false,
            )),
            EventValue::Cancel => {
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                self.phase = SessionPhase::Closed;
                let msg = format!("{} cancelled", self.operation.command_name());
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Cancel {
                        message: msg.clone(),
                    }],
                    outcome: StepOutcome::Cancelled { message: msg },
                })
            }
            EventValue::RefreshKnownObjects(items) => {
                if items.len() > MAX_RECORDS {
                    return Err(make_error(
                        ErrorCode::LimitExceeded,
                        "known_objects refresh exceeds MAX_RECORDS",
                        false,
                    ));
                }
                let mut deduped = Vec::with_capacity(items.len());
                let mut by_id: BTreeMap<ObjectId, usize> = BTreeMap::new();
                for item in items {
                    validate_item_envelope(&item)?;
                    if let Some(&idx) = by_id.get(&item.object_id) {
                        if deduped.get(idx) != Some(&item) {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                format!(
                                    "RefreshKnownObjects contains conflicting rows for '{}'",
                                    item.display_name
                                ),
                                false,
                            ));
                        }
                    } else {
                        by_id.insert(item.object_id, deduped.len());
                        deduped.push(item);
                    }
                }
                self.known_objects = deduped;
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                let prompt = self.protocol.prompt();
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Prompt(prompt.clone())],
                    outcome: StepOutcome::AwaitInput {
                        prompt,
                        diagnostic: None,
                    },
                })
            }
            EventValue::UndoPick => {
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                let diag = match &mut self.phase {
                    SessionPhase::Collecting {
                        target,
                        staged_pick,
                    } => {
                        if staged_pick.take().is_some() {
                            Some("InsertKnot: cleared staged pick".to_string())
                        } else if self.protocol.step_index == 1 && self.actions_applied == 0 {
                            *target = BoundCurveTarget::Unselected;
                            self.rebuild_protocol_for_step(0);
                            Some("InsertKnot: cleared selected curve".to_string())
                        } else {
                            Some("InsertKnot: nothing uncommitted to undo in session".to_string())
                        }
                    }
                    _ => None,
                };
                let prompt = self.protocol.prompt();
                let mut actions = Vec::new();
                if let Some(d) = &diag {
                    actions.push(ControllerAction::Log(d.clone()));
                }
                actions.push(ControllerAction::Prompt(prompt.clone()));
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions,
                    outcome: StepOutcome::AwaitInput {
                        prompt,
                        diagnostic: diag,
                    },
                })
            }
            EventValue::SelectCurve(item) => {
                validate_item_envelope(&item)?;
                if self.protocol.step_index != 0 {
                    return Err(make_error(
                        ErrorCode::UnsupportedInput,
                        format!(
                            "InsertKnot: curve already selected; expected point pick at '{}'",
                            PROMPT_PICK_LOCATION
                        ),
                        true,
                    ));
                }
                if item.missing || item.revision != event.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::MissingOrStaleIdentity,
                        format!(
                            "InsertKnot: selected '{}' has missing or stale revision (item rev {}, event rev {})",
                            item.display_name,
                            item.revision,
                            event.correlation.document_revision
                        ),
                        true,
                    ));
                }
                if !self
                    .known_objects
                    .iter()
                    .any(|k| k.object_id == item.object_id)
                {
                    if self.known_objects.len() >= MAX_RECORDS {
                        return Err(make_error(
                            ErrorCode::LimitExceeded,
                            "known_objects exceeds MAX_RECORDS",
                            false,
                        ));
                    }
                    self.known_objects.push(item.clone());
                } else if let Some(slot) = self
                    .known_objects
                    .iter_mut()
                    .find(|k| k.object_id == item.object_id)
                {
                    *slot = item.clone();
                }

                let name = item.display_name.clone();
                let _ = self.protocol.advance_arg(Arg::Text(name));
                if let SessionPhase::Collecting { target, .. } = &mut self.phase {
                    *target = BoundCurveTarget::Item(item);
                }
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;

                if self.protocol.step_index == 1 && self.options().midpoints {
                    return Ok(self.emit_midpoints_packet(event.correlation));
                }

                let prompt = self.protocol.prompt();
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Prompt(prompt.clone())],
                    outcome: StepOutcome::AwaitInput {
                        prompt,
                        diagnostic: None,
                    },
                })
            }
            EventValue::Point(pt) => {
                if !point_is_finite(pt) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        "picked point contains non-finite coordinate",
                        false,
                    ));
                }
                if self.protocol.step_index != 1 {
                    return Err(make_error(
                        ErrorCode::UnsupportedInput,
                        format!(
                            "InsertKnot: point pick is not valid at '{}'",
                            PROMPT_SELECT_CURVE
                        ),
                        true,
                    ));
                }
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                Ok(self.emit_pick_packet(event.correlation, pt))
            }
            EventValue::Enter => {
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                Ok(self.handle_enter(event.correlation))
            }
            EventValue::OptionAttempt(opt_text) => {
                validate_text(&opt_text, "option text")?;
                let trimmed = strip(&opt_text);
                if trimmed.is_empty() {
                    return Err(make_error(
                        ErrorCode::UnsupportedOption,
                        "InsertKnot: option text cannot be empty",
                        true,
                    ));
                }
                self.handle_option_or_text(event.correlation, trimmed, true)
            }
            EventValue::Text(raw_text) => {
                validate_text(&raw_text, "input text")?;
                let trimmed = strip(&raw_text);
                if trimmed.is_empty() && !self.protocol.has_pending_option() {
                    self.observed_revision = event.correlation.document_revision;
                    self.last_request_id = event.correlation.request_id;
                    return Ok(self.handle_enter(event.correlation));
                }
                self.handle_option_or_text(event.correlation, trimmed, false)
            }
        }
    }

    fn handle_enter(&mut self, correlation: Correlation) -> Step {
        if self.protocol.step_index == 1 {
            // MEASURED (`InsertKnotCmd._feed`): Enter at Step 1 ends the pick loop
            // without adding a history record (bare Enter adds none).
            self.phase = SessionPhase::Closed;
            let msg = if self.actions_applied == 0 {
                "InsertKnot cancelled".to_string()
            } else {
                String::new()
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                effect_id: 0,
                operation: self.operation,
                action_kind: None,
                curve_object_id: None,
                insertion_parameters: Vec::new(),
                midpoint_markers: Vec::new(),
                created_object_ids: Vec::new(),
                created_names: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntent::NoNewRecord,
                actions_applied_in_session: self.actions_applied,
                message: msg.clone(),
            };
            return Step {
                schema_version: SCHEMA_VERSION,
                correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions: vec![ControllerAction::Finish {
                    message: msg,
                    changed: false,
                }],
                outcome: StepOutcome::Done { plan },
            };
        }

        let p_ctx = ProtocolContext {
            cplane: self.frame.to_protocol_cplane(),
            model_unit: &self.model_unit,
            selection: &[],
        };
        let step = self.protocol.feed_text("", &p_ctx);
        let prompt = self.protocol.prompt();
        let mut actions = Vec::new();
        if let Some(m) = &step.message {
            actions.push(ControllerAction::Log(m.clone()));
        }
        actions.push(ControllerAction::Prompt(prompt.clone()));
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::NoNewRecord,
            actions,
            outcome: StepOutcome::AwaitInput {
                prompt,
                diagnostic: step.message,
            },
        }
    }

    fn handle_option_or_text(
        &mut self,
        correlation: Correlation,
        text_in: &str,
        require_option: bool,
    ) -> Result<Step, Error> {
        let p_ctx = ProtocolContext {
            cplane: self.frame.to_protocol_cplane(),
            model_unit: &self.model_unit,
            selection: &[],
        };
        let is_opt =
            self.protocol.has_pending_option() || self.protocol.matches_option(text_in, &p_ctx);

        if require_option && !is_opt {
            let opt_name = text_in.split('=').next().unwrap_or(text_in).trim();
            return Err(make_error(
                ErrorCode::UnsupportedOption,
                format!("InsertKnot: the {opt_name} option is not implemented yet"),
                true,
            ));
        }

        if is_opt {
            let (step, opt_event) = self.protocol.feed_text_with_option_event(text_in, &p_ctx);
            self.observed_revision = correlation.document_revision;
            self.last_request_id = correlation.request_id;

            if let Some(OptionEvent::Mode(mode_name)) = &opt_event {
                if mode_name == "Automatic" {
                    if self.protocol.step_index != 1 {
                        let msg = "InsertKnot: select the curve first".to_string();
                        let prompt = self.protocol.prompt();
                        return Ok(Step {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            history_intent: HistoryIntent::NoNewRecord,
                            actions: vec![
                                ControllerAction::Log(msg.clone()),
                                ControllerAction::Prompt(prompt.clone()),
                            ],
                            outcome: StepOutcome::AwaitInput {
                                prompt,
                                diagnostic: Some(msg),
                            },
                        });
                    }
                    return Ok(self.emit_automatic_packet(correlation));
                }
            }

            if let Some(OptionEvent::Set(opt_name, Value::Bool(true))) = &opt_event {
                if opt_name == "Midpoints" && self.protocol.step_index == 1 {
                    return Ok(self.emit_midpoints_packet(correlation));
                }
            }

            let prompt = self.protocol.prompt();
            let bounded_diag = step.message.map(bound_text_utf8);
            let mut actions = Vec::new();
            if let Some(m) = &bounded_diag {
                actions.push(ControllerAction::Log(m.clone()));
            }
            actions.push(ControllerAction::Prompt(prompt.clone()));
            return Ok(Step {
                schema_version: SCHEMA_VERSION,
                correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions,
                outcome: StepOutcome::AwaitInput {
                    prompt,
                    diagnostic: bounded_diag,
                },
            });
        }

        // Non-option text input at Step 0 or Step 1.
        if self.protocol.step_index == 0 {
            let wanted = text_in.to_lowercase();
            let matches: Vec<CurveSelectionItem> = self
                .known_objects
                .iter()
                .filter(|obj| obj.display_name.to_lowercase() == wanted)
                .cloned()
                .collect();
            if matches.len() > 1 {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    format!(
                        "InsertKnot: object name '{}' is ambiguous without stable ID",
                        text_in
                    ),
                    true,
                ));
            }
            let step = self.protocol.feed_text(text_in, &p_ctx);
            self.observed_revision = correlation.document_revision;
            self.last_request_id = correlation.request_id;
            if let SessionPhase::Collecting { target, .. } = &mut self.phase {
                *target = match matches.into_iter().next() {
                    Some(item) => BoundCurveTarget::Item(item),
                    None => BoundCurveTarget::ByName(text_in.to_string()),
                };
            }
            if self.protocol.step_index == 1 && self.options().midpoints {
                return Ok(self.emit_midpoints_packet(correlation));
            }
            let prompt = self.protocol.prompt();
            let bounded_diag = step.message.map(bound_text_utf8);
            let mut actions = Vec::new();
            if let Some(m) = &bounded_diag {
                actions.push(ControllerAction::Log(m.clone()));
            }
            actions.push(ControllerAction::Prompt(prompt.clone()));
            return Ok(Step {
                schema_version: SCHEMA_VERSION,
                correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions,
                outcome: StepOutcome::AwaitInput {
                    prompt,
                    diagnostic: bounded_diag,
                },
            });
        }

        // Step 1: parse world/cplane point via command_core::text::parse_point.
        let cplane = self.frame.to_protocol_cplane();
        match text::parse_point(text_in, &cplane, None, &self.model_unit) {
            Ok(pt) => {
                if !point_is_finite(pt) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        "parsed point contains non-finite coordinate",
                        false,
                    ));
                }
                self.observed_revision = correlation.document_revision;
                self.last_request_id = correlation.request_id;
                Ok(self.emit_pick_packet(correlation, pt))
            }
            Err(err_msg) => {
                self.observed_revision = correlation.document_revision;
                self.last_request_id = correlation.request_id;
                let bounded_err = bound_text_utf8(err_msg);
                let prompt = self.protocol.prompt();
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![
                        ControllerAction::Log(bounded_err.clone()),
                        ControllerAction::Prompt(prompt.clone()),
                    ],
                    outcome: StepOutcome::AwaitInput {
                        prompt,
                        diagnostic: Some(bounded_err),
                    },
                })
            }
        }
    }

    fn rebuild_protocol_for_step(&mut self, target_step: usize) {
        let opts = self.options();
        let mut rebuilt = Protocol::new(std::sync::Arc::new(self.operation.descriptor()));
        rebuilt.set_option_value("Midpoints", Value::Bool(opts.midpoints));
        rebuilt.set_option_value("Symmetrical", Value::Bool(opts.symmetrical));
        if target_step == 1 {
            let p_ctx = ProtocolContext {
                cplane: self.frame.to_protocol_cplane(),
                model_unit: &self.model_unit,
                selection: &[],
            };
            let _ = rebuilt.feed_text("curve", &p_ctx);
        }
        self.protocol = rebuilt;
    }

    fn refuse_terminal(
        &mut self,
        correlation: Correlation,
        code: ErrorCode,
        diagnostic: impl Into<String>,
    ) -> Step {
        self.phase = SessionPhase::Closed;
        let err = make_error(code, diagnostic, false);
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

    fn resolve_bound_curve(
        &self,
        correlation: Correlation,
    ) -> Result<(CurveSelectionItem, CurveData), (ErrorCode, String)> {
        let target = match &self.phase {
            SessionPhase::Collecting { target, .. } => target,
            SessionPhase::AwaitClaim { target_item, .. } => {
                return validate_and_build_curve_data(
                    &target_item.display_name,
                    &target_item.capability,
                )
                .map(|data| (target_item.clone(), data));
            }
            SessionPhase::Closed => {
                return Err((
                    ErrorCode::AlreadyComplete,
                    "session is already closed".into(),
                ));
            }
        };

        let resolved_item: CurveSelectionItem = match target {
            BoundCurveTarget::Unselected => {
                return Err((
                    ErrorCode::UnresolvedObject,
                    "InsertKnot: select a curve to insert a knot into".into(),
                ));
            }
            BoundCurveTarget::ByName(name) => {
                let wanted = name.to_lowercase();
                let matches: Vec<&CurveSelectionItem> = self
                    .known_objects
                    .iter()
                    .filter(|obj| obj.display_name.to_lowercase() == wanted)
                    .collect();
                match matches.as_slice() {
                    [] => {
                        return Err((
                            ErrorCode::UnresolvedObject,
                            format!("No object named '{}'", name),
                        ));
                    }
                    [one] => (*one).clone(),
                    _ => {
                        return Err((
                            ErrorCode::InvalidIdentity,
                            format!(
                                "InsertKnot: object name '{}' is ambiguous without stable ID",
                                name
                            ),
                        ));
                    }
                }
            }
            BoundCurveTarget::Item(bound) => {
                if bound.component.is_some() {
                    return Err((
                        ErrorCode::UnsupportedInput,
                        format!(
                            "InsertKnot: sub-object component selection on '{}' is not supported (SubCrv is not implemented yet)",
                            bound.display_name
                        ),
                    ));
                }
                // Revalidate against `known_objects` so deleted or mutated objects are caught.
                let Some(latest) = self
                    .known_objects
                    .iter()
                    .find(|obj| obj.object_id == bound.object_id)
                else {
                    return Err((
                        ErrorCode::MissingOrStaleIdentity,
                        format!(
                            "InsertKnot: '{}' is no longer present in the active document",
                            bound.display_name
                        ),
                    ));
                };
                latest.clone()
            }
        };

        if resolved_item.missing || resolved_item.revision != correlation.document_revision {
            return Err((
                ErrorCode::MissingOrStaleIdentity,
                format!(
                    "InsertKnot: '{}' has missing or stale identity (item rev {}, doc rev {})",
                    resolved_item.display_name,
                    resolved_item.revision,
                    correlation.document_revision
                ),
            ));
        }
        if resolved_item.component.is_some() {
            return Err((
                ErrorCode::UnsupportedInput,
                format!(
                    "InsertKnot: sub-object component selection on '{}' is not supported (SubCrv is not implemented yet)",
                    resolved_item.display_name
                ),
            ));
        }
        if resolved_item.kind != GeometryKind::Curve {
            return Err((
                ErrorCode::NonCurveRejected,
                format!(
                    "InsertKnot: '{}' is not a curve (knot insertion on surfaces needs a direction, which this command does not take)",
                    resolved_item.display_name
                ),
            ));
        }
        match &resolved_item.capability {
            CurveCapability::MissingOrStale => {
                return Err((
                    ErrorCode::MissingOrStaleIdentity,
                    format!(
                        "InsertKnot: '{}' failed preflight due to missing or stale capability",
                        resolved_item.display_name
                    ),
                ));
            }
            CurveCapability::DisplayProxyOnly => {
                return Err((
                    ErrorCode::MissingExactCapability,
                    format!(
                        "InsertKnot: '{}' lacks authoritative exact NURBS curve capability (display-proxy tessellation refused)",
                        resolved_item.display_name
                    ),
                ));
            }
            CurveCapability::NotACurve => {
                return Err((
                    ErrorCode::NonCurveRejected,
                    format!(
                        "InsertKnot: '{}' is not a curve (knot insertion on surfaces needs a direction, which this command does not take)",
                        resolved_item.display_name
                    ),
                ));
            }
            CurveCapability::ExactNurbsCurve { .. } => {}
        }

        let curve_data =
            validate_and_build_curve_data(&resolved_item.display_name, &resolved_item.capability)?;
        Ok((resolved_item, curve_data))
    }

    fn build_curve_spec(
        item: &CurveSelectionItem,
        curve_data: &CurveData,
    ) -> Result<(AcceptedCurveSpec, f64, f64), (ErrorCode, String)> {
        let Some(nurbs) = curve_data.nurbs() else {
            return Err((
                ErrorCode::InvalidCurveGeometry,
                format!(
                    "InsertKnot: '{}' has no valid NURBS domain",
                    item.display_name
                ),
            ));
        };
        let (domain_min, domain_max) = nurbs.domain();
        if !domain_min.is_finite() || !domain_max.is_finite() || domain_max <= domain_min {
            return Err((
                ErrorCode::InvalidCurveGeometry,
                format!(
                    "InsertKnot: '{}' has degenerate domain [{domain_min}, {domain_max}]",
                    item.display_name
                ),
            ));
        }
        let (distinct_knots, intervals) =
            distinct_knots_and_intervals(&curve_data.knots, domain_min, domain_max);
        if intervals.is_empty() || intervals.len() > MAX_OUTPUT_INSTANCES {
            return Err((
                ErrorCode::LimitExceeded,
                format!(
                    "InsertKnot: '{}' interval count ({}) out of V1 bounds",
                    item.display_name,
                    intervals.len()
                ),
            ));
        }
        let cv_count = curve_data.cvs.len() / 4;
        let spec = AcceptedCurveSpec {
            object_id: item.object_id,
            revision: item.revision,
            layer_id: item.layer_id,
            degree: curve_data.degree as u32,
            control_point_count: cv_count as u32,
            is_rational: curve_data.rational,
            is_closed: curve_data.closed(),
            domain_min,
            domain_max,
            distinct_knots,
            intervals,
        };
        Ok((spec, domain_min, domain_max))
    }

    fn emit_pick_packet(&mut self, correlation: Correlation, picked_world: Point3) -> Step {
        let (item, curve_data) = match self.resolve_bound_curve(correlation) {
            Ok(pair) => pair,
            Err((code, msg)) => return self.refuse_terminal(correlation, code, msg),
        };
        let (curve_spec, domain_min, domain_max) = match Self::build_curve_spec(&item, &curve_data)
        {
            Ok(triple) => triple,
            Err((code, msg)) => return self.refuse_terminal(correlation, code, msg),
        };
        let Some(nurbs) = curve_data.nurbs() else {
            return self.refuse_terminal(
                correlation,
                ErrorCode::InvalidCurveGeometry,
                "InsertKnot: invalid NURBS curve",
            );
        };

        // Reuse the existing nearest-parameter service (`narwhal_pure_core::nearest::search`).
        let closest = nearest::search(&nurbs, picked_world, curve_data.closed());
        if !closest.t.is_finite() {
            return self.refuse_terminal(
                correlation,
                ErrorCode::NonFiniteValue,
                "InsertKnot: closest-parameter search returned non-finite parameter",
            );
        }
        let t = closest.t.clamp(domain_min, domain_max);
        let opts = self.options();
        let mut params = vec![t];
        if opts.symmetrical {
            let mirror = overflow_safe_mirror(domain_min, domain_max, t);
            if (mirror - t).abs() > SYMMETRY_DEDUP_TOLERANCE {
                params.push(mirror.clamp(domain_min, domain_max));
            }
        }
        params.sort_by(f64::total_cmp);

        if let Err((code, msg)) =
            Self::check_insertion_output_capacity(&item.display_name, &curve_data, params.len())
        {
            return self.refuse_terminal(correlation, code, msg);
        }

        self.finalize_packet(
            correlation,
            item,
            curve_spec,
            InsertKnotActionKind::InsertKnots,
            InsertKnotTriggerMode::Pick,
            Some(picked_world),
            Some(t),
            params,
            Vec::new(),
        )
    }

    fn emit_automatic_packet(&mut self, correlation: Correlation) -> Step {
        let (item, curve_data) = match self.resolve_bound_curve(correlation) {
            Ok(pair) => pair,
            Err((code, msg)) => return self.refuse_terminal(correlation, code, msg),
        };
        let (curve_spec, _, _) = match Self::build_curve_spec(&item, &curve_data) {
            Ok(triple) => triple,
            Err((code, msg)) => return self.refuse_terminal(correlation, code, msg),
        };
        let params: Vec<f64> = curve_spec.intervals.iter().map(|iv| iv.midpoint).collect();
        if let Err((code, msg)) =
            Self::check_insertion_output_capacity(&item.display_name, &curve_data, params.len())
        {
            return self.refuse_terminal(correlation, code, msg);
        }
        self.finalize_packet(
            correlation,
            item,
            curve_spec,
            InsertKnotActionKind::InsertKnots,
            InsertKnotTriggerMode::Automatic,
            None,
            None,
            params,
            Vec::new(),
        )
    }

    fn check_insertion_output_capacity(
        name: &str,
        curve_data: &CurveData,
        added_knots: usize,
    ) -> Result<(), (ErrorCode, String)> {
        let cur_cvs = curve_data.cvs.len() / 4;
        let next_cvs = cur_cvs.checked_add(added_knots);
        if next_cvs.is_none_or(|c| c > MAX_CONTROL_POINTS) {
            return Err((
                ErrorCode::LimitExceeded,
                format!(
                    "InsertKnot: '{name}' insertion exceeds MAX_CONTROL_POINTS ({MAX_CONTROL_POINTS})"
                ),
            ));
        }
        let next_knots = curve_data.knots.len().checked_add(added_knots);
        if next_knots.is_none_or(|k| k > MAX_RECORDS) {
            return Err((
                ErrorCode::LimitExceeded,
                format!("InsertKnot: '{name}' insertion exceeds MAX_RECORDS ({MAX_RECORDS})"),
            ));
        }
        Ok(())
    }

    fn emit_midpoints_packet(&mut self, correlation: Correlation) -> Step {
        let (item, curve_data) = match self.resolve_bound_curve(correlation) {
            Ok(pair) => pair,
            Err((code, msg)) => return self.refuse_terminal(correlation, code, msg),
        };
        let (curve_spec, _, _) = match Self::build_curve_spec(&item, &curve_data) {
            Ok(triple) => triple,
            Err((code, msg)) => return self.refuse_terminal(correlation, code, msg),
        };
        let Some(nurbs) = curve_data.nurbs() else {
            return self.refuse_terminal(
                correlation,
                ErrorCode::InvalidCurveGeometry,
                "InsertKnot: invalid NURBS curve",
            );
        };

        let mut markers = Vec::with_capacity(curve_spec.intervals.len());
        for iv in &curve_spec.intervals {
            let pt = nurbs.point(iv.midpoint);
            if !point_is_finite(pt) {
                return self.refuse_terminal(
                    correlation,
                    ErrorCode::NonFiniteValue,
                    "InsertKnot: exact curve midpoint evaluation produced non-finite point",
                );
            }
            markers.push(MidpointMarker {
                source_object_id: item.object_id,
                source_revision: item.revision,
                layer_id: item.layer_id,
                parameter: iv.midpoint,
                point: pt,
            });
        }

        self.finalize_packet(
            correlation,
            item,
            curve_spec,
            InsertKnotActionKind::PlaceMidpointMarkers,
            InsertKnotTriggerMode::Midpoints,
            None,
            None,
            Vec::new(),
            markers,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_packet(
        &mut self,
        correlation: Correlation,
        item: CurveSelectionItem,
        curve_spec: AcceptedCurveSpec,
        action_kind: InsertKnotActionKind,
        trigger_mode: InsertKnotTriggerMode,
        picked_world_point: Option<Point3>,
        closest_parameter: Option<f64>,
        insertion_parameters: Vec<f64>,
        midpoint_markers: Vec<MidpointMarker>,
    ) -> Step {
        let effect_id = self.next_effect_id;
        self.next_effect_id = self.next_effect_id.saturating_add(1);

        let ordered_inputs = vec![PacketInputOperand {
            object_id: item.object_id,
            revision: item.revision,
            kind: item.kind,
            layer_id: item.layer_id,
        }];
        let packet = PacketV1 {
            schema_version: SCHEMA_VERSION,
            family_id: FAMILY_INSERT_KNOT_COMMAND_V1,
            operation: self.operation,
            action_kind,
            trigger_mode,
            options: self.options(),
            correlation,
            effect_id,
            ordered_inputs,
            curve: curve_spec,
            picked_world_point,
            closest_parameter,
            insertion_parameters,
            midpoint_markers,
            consume_ids: Vec::new(),
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        if let Err(err) = packet.validate() {
            self.phase = SessionPhase::Closed;
            return Step {
                schema_version: SCHEMA_VERSION,
                correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions: vec![ControllerAction::Refuse { error: err.clone() }],
                outcome: StepOutcome::Refused {
                    error: err,
                    terminal: true,
                },
            };
        }

        self.phase = SessionPhase::AwaitClaim {
            target_item: item,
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

    /// Claims the pending packet exclusively for `{request_id, effect_id, document_revision}`.
    /// Any refusal leaves session state completely untouched.
    pub fn claim(
        &mut self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<PacketV1, Error> {
        let (target_item, packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim {
                target_item,
                packet,
                claimed,
            } => (target_item, packet, *claimed),
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::AlreadyComplete,
                    "cannot claim packet on a closed session",
                    false,
                ));
            }
            SessionPhase::Collecting { .. } => {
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
            target_item: target_item.clone(),
            packet: Box::new(out.clone()),
            claimed: true,
        };
        Ok(out)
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
        if out_written.is_null()
            || !(out_written as usize).is_multiple_of(std::mem::align_of::<usize>())
            || (out_buf.is_null() && capacity != 0)
        {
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
    /// `claim_req` and `out_written` must be valid, aligned, non-overlapping pointers,
    /// and `out_buf` (when `capacity > 0`) must be valid for `capacity` writable bytes
    /// and disjoint from `out_written` and `claim_req`.
    pub unsafe fn claim_packet_raw(
        &mut self,
        claim_req: *const ClaimRequestC,
        out_buf: *mut u8,
        capacity: usize,
        out_written: *mut usize,
    ) -> AbiStatus {
        if claim_req.is_null()
            || !(claim_req as usize).is_multiple_of(std::mem::align_of::<ClaimRequestC>())
        {
            return AbiStatus::Malformed;
        }
        let req = claim_req.read();
        if req.size as usize != size_of::<ClaimRequestC>() {
            return AbiStatus::Malformed;
        }
        if req.version != SCHEMA_VERSION {
            return AbiStatus::VersionMismatch;
        }
        if req.reserved != 0 || req.pad != 0 {
            return AbiStatus::Malformed;
        }
        if out_written.is_null()
            || !(out_written as usize).is_multiple_of(std::mem::align_of::<usize>())
            || (out_buf.is_null() && capacity != 0)
        {
            return AbiStatus::Malformed;
        }
        if ptr_ranges_overlap(
            out_written.cast::<u8>(),
            size_of::<usize>(),
            out_buf,
            capacity,
        ) || ptr_ranges_overlap(
            claim_req.cast::<u8>(),
            size_of::<ClaimRequestC>(),
            out_buf,
            capacity,
        ) || ptr_ranges_overlap(
            claim_req.cast::<u8>(),
            size_of::<ClaimRequestC>(),
            out_written.cast::<u8>(),
            size_of::<usize>(),
        ) {
            return AbiStatus::Malformed;
        }

        let (target_item, packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim {
                target_item,
                packet,
                claimed,
            } => (target_item.clone(), (**packet).clone(), *claimed),
            SessionPhase::Closed => return AbiStatus::Closed,
            SessionPhase::Collecting { .. } => return AbiStatus::Stale,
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
            target_item,
            packet: Box::new(packet),
            claimed: true,
        };
        AbiStatus::Ok
    }

    /// Acknowledges the pending packet after host/SDK execution.
    ///
    /// - `KnotsApplied` returns the session to Step 1 (`LOOP_PROMPT`) with the
    ///   updated exact curve snapshot and `new_revision`, preserving the single
    ///   Undo boundary for that accepted action (`ExistingSingleRecordOnApply`).
    /// - `MarkersApplied` closes the session (`Midpoints=Yes` terminal behavior,
    ///   OURS #50) with `ExistingSingleRecordOnApply`.
    /// - `Failed` / `Cancelled` close the session with `NoNewRecord`.
    pub fn acknowledge(
        &mut self,
        request_id: u64,
        effect_id: u64,
        outcome: AcknowledgeOutcome,
    ) -> Result<Step, Error> {
        let (target_item, packet, claimed) = match &self.phase {
            SessionPhase::AwaitClaim {
                target_item,
                packet,
                claimed,
            } => (target_item.clone(), (**packet).clone(), *claimed),
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::DuplicateAck,
                    "session already acknowledged or closed",
                    false,
                ));
            }
            SessionPhase::Collecting { .. } => {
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
            AcknowledgeOutcome::KnotsApplied {
                new_revision,
                modified_object_id,
                updated_curve,
            } => {
                if packet.action_kind != InsertKnotActionKind::InsertKnots {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "KnotsApplied is only valid for InsertKnots packets",
                        false,
                    ));
                }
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
                if modified_object_id != packet.curve.object_id {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "in-place knot insertion must retain the source curve object_id",
                        false,
                    ));
                }
                let prev_curve = validate_and_build_curve_data(
                    &target_item.display_name,
                    &target_item.capability,
                )
                .map_err(|(code, msg)| make_error(code, msg, false))?;
                let validated_curve =
                    validate_and_build_curve_data(&target_item.display_name, &updated_curve)
                        .map_err(|(code, msg)| make_error(code, msg, false))?;
                let updated_cv_count = validated_curve.cvs.len() / 4;
                let prev_cv_count = packet.curve.control_point_count as usize;
                let expected_cv_count = prev_cv_count + packet.insertion_parameters.len();
                if updated_cv_count != expected_cv_count {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        format!(
                            "KnotsApplied expected control point count {expected_cv_count} (got {updated_cv_count})"
                        ),
                        false,
                    ));
                }
                let (Some(prev_nurbs), Some(after_nurbs)) =
                    (prev_curve.nurbs(), validated_curve.nurbs())
                else {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        "KnotsApplied produced invalid NURBS curve",
                        false,
                    ));
                };
                let (dmin, dmax) = after_nurbs.domain();
                if dmin != packet.curve.domain_min || dmax != packet.curve.domain_max {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        "KnotsApplied changed curve domain unexpectedly",
                        false,
                    ));
                }
                // Verify exact knot-multiplicity delta (neither missing nor extra knots) in O(N log N).
                let canon_bits = |t: f64| -> u64 {
                    if t == 0.0 {
                        0.0_f64.to_bits()
                    } else {
                        t.to_bits()
                    }
                };
                let mut before_counts: BTreeMap<u64, usize> = BTreeMap::new();
                for &k in &prev_curve.knots {
                    *before_counts.entry(canon_bits(k)).or_insert(0) += 1;
                }
                let mut after_counts: BTreeMap<u64, usize> = BTreeMap::new();
                for &k in &validated_curve.knots {
                    *after_counts.entry(canon_bits(k)).or_insert(0) += 1;
                }
                let mut requested_counts: BTreeMap<u64, (f64, usize)> = BTreeMap::new();
                for &t in &packet.insertion_parameters {
                    requested_counts
                        .entry(canon_bits(t))
                        .and_modify(|e| e.1 += 1)
                        .or_insert((t, 1));
                }
                for (bits, (t_val, req_count)) in &requested_counts {
                    let before = before_counts.get(bits).copied().unwrap_or(0);
                    let after = after_counts.get(bits).copied().unwrap_or(0);
                    if after != before.saturating_add(*req_count) {
                        return Err(make_error(
                            ErrorCode::InvalidCurveGeometry,
                            format!(
                                "KnotsApplied knot multiplicity at {t_val} was {after}, expected {before} + {req_count}"
                            ),
                            false,
                        ));
                    }
                }
                for (bits, after) in &after_counts {
                    if !requested_counts.contains_key(bits) {
                        let before = before_counts.get(bits).copied().unwrap_or(0);
                        if *after != before {
                            return Err(make_error(
                                ErrorCode::InvalidCurveGeometry,
                                "KnotsApplied modified knots that were not requested by the packet",
                                false,
                            ));
                        }
                    }
                }
                for bits in before_counts.keys() {
                    if !after_counts.contains_key(bits) {
                        return Err(make_error(
                            ErrorCode::InvalidCurveGeometry,
                            "KnotsApplied removed an existing knot",
                            false,
                        ));
                    }
                }
                // Verify shape preservation across the domain, every resulting knot span, and inserted knots.
                let mut probe_params: Vec<f64> = (0..=16)
                    .map(|i| {
                        let u = (i as f64) / 16.0;
                        let diff = dmax - dmin;
                        if diff.is_finite() {
                            dmin + u * diff
                        } else {
                            (1.0 - u) * dmin + u * dmax
                        }
                    })
                    .collect();
                let (_, after_intervals) =
                    distinct_knots_and_intervals(&validated_curve.knots, dmin, dmax);
                for span in &after_intervals {
                    probe_params.push(span.midpoint);
                }
                probe_params.extend_from_slice(&packet.insertion_parameters);
                for t in probe_params {
                    let p0 = prev_nurbs.point(t);
                    let p1 = after_nurbs.point(t);
                    if !point_is_finite(p0) || !point_is_finite(p1) {
                        return Err(make_error(
                            ErrorCode::NonFiniteValue,
                            "KnotsApplied shape evaluation produced non-finite coordinate",
                            false,
                        ));
                    }
                    let scale = p0
                        .iter()
                        .chain(&p1)
                        .fold(1.0_f64, |acc, v| acc.max(v.abs()));
                    let tol = 1e-9 * (1.0 + scale);
                    if (p0[0] - p1[0]).abs() > tol
                        || (p0[1] - p1[1]).abs() > tol
                        || (p0[2] - p1[2]).abs() > tol
                    {
                        return Err(make_error(
                            ErrorCode::InvalidCurveGeometry,
                            "KnotsApplied altered the curve shape instead of performing exact knot refinement",
                            false,
                        ));
                    }
                }

                let mut refreshed_item = target_item;
                refreshed_item.revision = new_revision;
                refreshed_item.capability = updated_curve;
                if let Some(slot) = self
                    .known_objects
                    .iter_mut()
                    .find(|obj| obj.object_id == refreshed_item.object_id)
                {
                    *slot = refreshed_item.clone();
                }

                self.observed_revision = new_revision;
                self.actions_applied = self.actions_applied.saturating_add(1);
                self.phase = SessionPhase::Collecting {
                    target: BoundCurveTarget::Item(refreshed_item),
                    staged_pick: None,
                };
                self.rebuild_protocol_for_step(1);

                let curve_name = self
                    .known_objects
                    .iter()
                    .find(|o| o.object_id == packet.curve.object_id)
                    .map(|o| o.display_name.as_str())
                    .unwrap_or("curve");
                let msg = if packet.insertion_parameters.len() > 8 {
                    let preview = packet
                        .insertion_parameters
                        .iter()
                        .take(4)
                        .map(|t| text::format_g(*t))
                        .collect::<Vec<_>>()
                        .join(", ");
                    bound_text_utf8(format!(
                        "{curve_name}: {} knots inserted ({preview}, ...)",
                        packet.insertion_parameters.len()
                    ))
                } else {
                    let shown = packet
                        .insertion_parameters
                        .iter()
                        .map(|t| text::format_g(*t))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let plural = if packet.insertion_parameters.len() == 1 {
                        ""
                    } else {
                        "s"
                    };
                    bound_text_utf8(format!("{curve_name}: knot{plural} inserted at {shown}"))
                };
                let prompt = self.protocol.prompt();
                let ack_corr = Correlation {
                    document_revision: new_revision,
                    ..packet.correlation
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    actions: vec![
                        ControllerAction::Log(msg.clone()),
                        ControllerAction::Prompt(prompt.clone()),
                    ],
                    outcome: StepOutcome::AwaitInput {
                        prompt,
                        diagnostic: Some(msg),
                    },
                })
            }
            AcknowledgeOutcome::MarkersApplied {
                new_revision,
                created_object_ids,
                created_names,
            } => {
                if packet.action_kind != InsertKnotActionKind::PlaceMidpointMarkers {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "MarkersApplied is only valid for PlaceMidpointMarkers packets",
                        false,
                    ));
                }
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
                if created_object_ids.len() != packet.midpoint_markers.len()
                    || created_names.len() != packet.midpoint_markers.len()
                {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        format!(
                            "MarkersApplied count ({}/{}) must match midpoint_markers ({})",
                            created_object_ids.len(),
                            created_names.len(),
                            packet.midpoint_markers.len()
                        ),
                        false,
                    ));
                }
                validate_created_markers(
                    Some(packet.curve.object_id),
                    &created_object_ids,
                    &created_names,
                )?;
                let known_ids: BTreeSet<ObjectId> =
                    self.known_objects.iter().map(|obj| obj.object_id).collect();
                for id in &created_object_ids {
                    if known_ids.contains(id) {
                        return Err(make_error(
                            ErrorCode::InvalidAcknowledgement,
                            "created marker object ID already exists in known_objects",
                            false,
                        ));
                    }
                }

                self.observed_revision = new_revision;
                self.actions_applied = self.actions_applied.saturating_add(1);
                self.phase = SessionPhase::Closed;

                let msg = format!(
                    "InsertKnot: {} midpoint markers placed",
                    packet.midpoint_markers.len()
                );
                let ack_corr = Correlation {
                    document_revision: new_revision,
                    ..packet.correlation
                };
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
                    effect_id: packet.effect_id,
                    operation: packet.operation,
                    action_kind: Some(InsertKnotActionKind::PlaceMidpointMarkers),
                    curve_object_id: Some(packet.curve.object_id),
                    insertion_parameters: Vec::new(),
                    midpoint_markers: packet.midpoint_markers,
                    created_object_ids,
                    created_names,
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    actions_applied_in_session: self.actions_applied,
                    message: msg.clone(),
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    actions: vec![ControllerAction::Finish {
                        message: msg,
                        changed: true,
                    }],
                    outcome: StepOutcome::Done { plan },
                })
            }
            AcknowledgeOutcome::Failed { revision, reason } => {
                if revision < packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Failed acknowledgement revision cannot precede packet base document_revision",
                        false,
                    ));
                }
                validate_text(&reason, "failure reason")?;
                self.observed_revision = revision;
                self.phase = SessionPhase::Closed;
                let diagnostic = if reason.is_empty() {
                    "Error: the document refused the change".to_string()
                } else {
                    bound_text_utf8(format!("Error: {reason}"))
                };
                let err = make_error(ErrorCode::HostFailed, diagnostic, false);
                let ack_corr = Correlation {
                    document_revision: revision,
                    ..packet.correlation
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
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
                        ErrorCode::InvalidAcknowledgement,
                        "Cancelled acknowledgement revision cannot precede packet base document_revision",
                        false,
                    ));
                }
                self.observed_revision = revision;
                self.phase = SessionPhase::Closed;
                let msg = format!("{} cancelled", packet.operation.command_name());
                let ack_corr = Correlation {
                    document_revision: revision,
                    ..packet.correlation
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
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

/// Validates a `PacketV1` against an authoritative document state snapshot
/// (identity, document_id, revision, whole-curve kind, component scope, layer,
/// and exact curve spec).
pub fn preflight_packet_against_items(
    packet: &PacketV1,
    document_id: DocumentId,
    document_revision: u64,
    objects: &BTreeMap<ObjectId, CurveSelectionItem>,
) -> Result<(), Error> {
    packet.validate_strict()?;
    if packet.correlation.document_id != document_id {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            "packet document_id does not match target document",
            false,
        ));
    }
    if packet.correlation.document_revision != document_revision {
        return Err(make_error(
            ErrorCode::StaleRevision,
            format!(
                "stale packet revision {} != document revision {document_revision}",
                packet.correlation.document_revision
            ),
            false,
        ));
    }
    let Some(item) = objects.get(&packet.curve.object_id) else {
        return Err(make_error(
            ErrorCode::MissingOrStaleIdentity,
            "packet curve object_id is missing from document",
            false,
        ));
    };
    if item.missing || item.revision != document_revision {
        return Err(make_error(
            ErrorCode::MissingOrStaleIdentity,
            "document curve revision does not match packet revision",
            false,
        ));
    }
    if item.kind != GeometryKind::Curve || item.component.is_some() {
        return Err(make_error(
            ErrorCode::UnsupportedInput,
            "document target is not a whole curve",
            false,
        ));
    }
    let curve_data = validate_and_build_curve_data(&item.display_name, &item.capability)
        .map_err(|(code, msg)| make_error(code, msg, false))?;
    let (live_spec, dmin, dmax) = Session::build_curve_spec(item, &curve_data)
        .map_err(|(code, msg)| make_error(code, msg, false))?;
    if live_spec != packet.curve {
        return Err(make_error(
            ErrorCode::MissingOrStaleIdentity,
            "document curve facts disagree with packet curve specification",
            false,
        ));
    }
    let Some(nurbs) = curve_data.nurbs() else {
        return Err(make_error(
            ErrorCode::InvalidCurveGeometry,
            "document curve lacks valid NURBS evaluator",
            false,
        ));
    };
    match packet.action_kind {
        InsertKnotActionKind::InsertKnots => {
            Session::check_insertion_output_capacity(
                &item.display_name,
                &curve_data,
                packet.insertion_parameters.len(),
            )
            .map_err(|(code, msg)| make_error(code, msg, false))?;
            if packet.trigger_mode == InsertKnotTriggerMode::Pick {
                if let (Some(picked_pt), Some(closest_param)) =
                    (packet.picked_world_point, packet.closest_parameter)
                {
                    let live_search = nearest::search(&nurbs, picked_pt, curve_data.closed());
                    if !live_search.t.is_finite() {
                        return Err(make_error(
                            ErrorCode::NonFiniteValue,
                            "live nearest-parameter search returned non-finite parameter",
                            false,
                        ));
                    }
                    let live_closest = live_search.t.clamp(dmin, dmax);
                    if live_closest != closest_param {
                        return Err(make_error(
                            ErrorCode::InvalidCurveGeometry,
                            "packet closest_parameter disagrees with live curve nearest parameter",
                            false,
                        ));
                    }
                }
            }
        }
        InsertKnotActionKind::PlaceMidpointMarkers => {
            for m in &packet.midpoint_markers {
                let live_pt = nurbs.point(m.parameter);
                if !point_is_finite(live_pt)
                    || (live_pt[0] - m.point[0]).abs() > SYMMETRY_DEDUP_TOLERANCE
                    || (live_pt[1] - m.point[1]).abs() > SYMMETRY_DEDUP_TOLERANCE
                    || (live_pt[2] - m.point[2]).abs() > SYMMETRY_DEDUP_TOLERANCE
                {
                    return Err(make_error(
                        ErrorCode::InvalidCurveGeometry,
                        "packet midpoint marker coordinates disagree with live curve evaluation",
                        false,
                    ));
                }
            }
        }
    }
    Ok(())
}
