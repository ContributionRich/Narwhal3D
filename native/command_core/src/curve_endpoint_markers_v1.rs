//! Offline V1 native command-session and packet foundation for `CrvStart` and
//! `CrvEnd` (#700).
//!
//! Public source authority: `narwhal3d/commands.py` (`_CrvEndCmdBase`,
//! `CrvStartCmd`, `CrvEndCmd`) and the reference CAD application help
//! (`commands/crvstart.htm`; `CrvEnd` redirects to the same page).
//!
//! # Scope and Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** local to
//! `command_core`. It reuses `command_core::protocol::Descriptor` and
//! `command_core::controller::Step` semantics, implements a version=1 /
//! size-tagged claimable packet with buffer/capacity negotiation and strict
//! revision/identity/capability preflight, and preserves single-record Undo
//! boundaries via `HistoryIntent`.
//!
//! It does **not** allocate a production `CommandId`, alter `catalog::NATIVE` /
//! `Executor::Native`, add `#[no_mangle]` exports to `application_core`, or
//! activate Python runtime dispatch. Production activation and Python
//! retirement remain deferred until the exact SDK consumer (`CREATE_POINT` /
//! exact curve-endpoint read capability) and actual-host Undo/reload checks are
//! qualified.
//!
//! # MEASURED vs OURS
//!
//! - **MEASURED** (`narwhal3d/commands.py`): one `OBJECTS_MULTI` step
//!   `"Select curves:"`, `preselect_names = 1`, `cancel_on_empty_set = true`,
//!   no command options, exact start (`PointAtStart`) / end (`PointAtEnd`)
//!   coordinates, source layer mapping (`layer_id`), closed curves emit one
//!   coincident point per curve, point-only/non-curve selection emits no markers
//!   and reports `"<Name>: only curves can be marked -- the selection contains
//!   no curves"`, mixed curve + non-curve selection marks the curves and reports
//!   `" (<n> non-curve(s) skipped)"`.
//! - **OURS**: the V1 versioned/size-tagged packet schema (`PacketHeaderC`,
//!   `InputOperandRecordC`, `MarkerRecordC`, `ClaimRequestC`), bounded resource
//!   limits (`MAX_RECORDS`, `MAX_TEXT_BYTES`, `MAX_PACKET_BYTES`), explicit
//!   `DisplayProxyOnly` refusal (never trusting display tessellation endpoints
//!   for a master), and capacity-preserving claim/serialization retries.

use crate::controller::Step as ControllerStep;
use crate::protocol::{Descriptor, StepKind};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::size_of;

/// Required V1 schema version across all inputs, events, packets, and plans.
pub const SCHEMA_VERSION: u32 = 1;

/// Family discriminator for `curve_endpoint_markers_v1` packets.
pub const FAMILY_CURVE_ENDPOINT_MARKERS_V1: u32 = 1;

/// Operation discriminator for `CrvStart`.
pub const OP_CRV_START_V1: u32 = 1;

/// Operation discriminator for `CrvEnd`.
pub const OP_CRV_END_V1: u32 = 2;

/// Endpoint tag value for `Start`.
pub const ENDPOINT_TAG_START: u32 = 1;

/// Endpoint tag value for `End`.
pub const ENDPOINT_TAG_END: u32 = 2;

/// Option flag bit: place created marker points on each source curve's layer.
pub const OPTION_FLAG_PRESERVE_SOURCE_LAYER: u32 = 1 << 0;

/// Option flag bit: skip non-curve items in mixed selections and report count.
pub const OPTION_FLAG_SKIP_NON_CURVES: u32 = 1 << 1;

const OPTION_FLAGS_MASK: u32 = OPTION_FLAG_PRESERVE_SOURCE_LAYER | OPTION_FLAG_SKIP_NON_CURVES;

/// OURS V1 bound: maximum total records across inputs/markers in one envelope.
pub const MAX_RECORDS: usize = 65_536;

/// OURS V1 bound: maximum planned marker point outputs per invocation.
pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

/// OURS V1 bound: maximum UTF-8 byte length for any individual text field.
pub const MAX_TEXT_BYTES: usize = 16_384;

/// OURS V1 bound: maximum serialized packet byte length.
pub const MAX_PACKET_BYTES: usize = 33_554_432;

/// MEASURED (`narwhal3d/commands.py::_CrvEndCmdBase`): step prompt.
pub const PROMPT_SELECT_CURVES: &str = "Select curves:";

const NIL_ID: [u8; 16] = [0u8; 16];

/// Stable 16-byte object identifier (non-nil).
pub type ObjectId = [u8; 16];

/// Stable 16-byte document identifier (non-nil).
pub type DocumentId = [u8; 16];

/// 3D point or axis vector `[x, y, z]`.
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

/// Which curve endpoint a command marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum EndpointChoice {
    Start = ENDPOINT_TAG_START,
    End = ENDPOINT_TAG_END,
}

impl EndpointChoice {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            ENDPOINT_TAG_START => Some(Self::Start),
            ENDPOINT_TAG_END => Some(Self::End),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
        }
    }
}

/// Paired commands owned by this family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum EndpointOperation {
    CrvStart = OP_CRV_START_V1,
    CrvEnd = OP_CRV_END_V1,
}

impl EndpointOperation {
    /// Canonical command name (`narwhal3d/commands.py`).
    pub const fn command_name(self) -> &'static str {
        match self {
            Self::CrvStart => "CrvStart",
            Self::CrvEnd => "CrvEnd",
        }
    }

    /// Canonical command description (`narwhal3d/commands.py`).
    pub const fn description(self) -> &'static str {
        match self {
            Self::CrvStart => "Place a point object at the start of selected curves.",
            Self::CrvEnd => "Place a point object at the end of selected curves.",
        }
    }

    /// Endpoint marked by this command.
    pub const fn endpoint_choice(self) -> EndpointChoice {
        match self {
            Self::CrvStart => EndpointChoice::Start,
            Self::CrvEnd => EndpointChoice::End,
        }
    }

    /// Family operation discriminator.
    pub const fn op_discriminator(self) -> u32 {
        self as u32
    }

    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            OP_CRV_START_V1 => Some(Self::CrvStart),
            OP_CRV_END_V1 => Some(Self::CrvEnd),
            _ => None,
        }
    }

    /// Reuses `command_core::protocol::Descriptor` so prompt text, preselection
    /// policy, and empty-set cancellation semantics match the shared protocol.
    pub fn descriptor(self) -> Descriptor {
        Descriptor {
            name: self.command_name().to_string(),
            steps: vec![(PROMPT_SELECT_CURVES.to_string(), StepKind::ObjectsMulti)],
            variable_points: false,
            options: Vec::new(),
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }
}

/// Explicit typed option values carried in inputs and serialized packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointMarkerOptions {
    pub endpoint: EndpointChoice,
    pub preserve_source_layer: bool,
    pub skip_non_curves: bool,
}

impl EndpointMarkerOptions {
    /// Default compatibility options for `operation` (MEASURED from `_CrvEndCmdBase`).
    pub const fn for_operation(operation: EndpointOperation) -> Self {
        Self {
            endpoint: operation.endpoint_choice(),
            preserve_source_layer: true,
            skip_non_curves: true,
        }
    }

    fn to_flags(self) -> u32 {
        let mut flags = 0u32;
        if self.preserve_source_layer {
            flags |= OPTION_FLAG_PRESERVE_SOURCE_LAYER;
        }
        if self.skip_non_curves {
            flags |= OPTION_FLAG_SKIP_NON_CURVES;
        }
        flags
    }

    fn from_flags(endpoint: EndpointChoice, flags: u32) -> Option<Self> {
        if (flags & !OPTION_FLAGS_MASK) != 0 {
            return None;
        }
        Some(Self {
            endpoint,
            preserve_source_layer: (flags & OPTION_FLAG_PRESERVE_SOURCE_LAYER) != 0,
            skip_non_curves: (flags & OPTION_FLAG_SKIP_NON_CURVES) != 0,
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

/// Authoritative endpoint capability for a selected object.
///
/// Display-proxy tessellation endpoints are explicitly distinguished and refused
/// by name so an exact master lacking curve-endpoint capability can never fall
/// back to display triangles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EndpointCapability {
    ExactCurveEndpoints {
        start: Point3,
        end: Point3,
        is_closed: bool,
        is_rational: bool,
    },
    DisplayProxyOnly,
    NotACurve,
    MissingOrStale,
}

/// Immutable host-resolved selection item fact.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveSelectionItem {
    pub object_id: ObjectId,
    pub revision: u64,
    pub display_name: String,
    pub layer_id: u32,
    pub kind: GeometryKind,
    pub capability: EndpointCapability,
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

/// Version=1 / size-tagged initial input snapshot for `Session::begin`.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub schema_version: u32,
    pub struct_size: u32,
    pub reserved: u32,
    pub correlation: Correlation,
    pub operation: EndpointOperation,
    pub options: EndpointMarkerOptions,
    pub frame: Option<CPlaneFrame>,
    pub preselected: Vec<CurveSelectionItem>,
    pub known_objects: Vec<CurveSelectionItem>,
}

impl Input {
    /// Convenience constructor setting `schema_version = 1`, `struct_size`, and `reserved = 0`.
    pub fn new(
        correlation: Correlation,
        operation: EndpointOperation,
        options: EndpointMarkerOptions,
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
            preselected,
            known_objects,
        }
    }
}

/// Interactive input fed into `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub enum EventValue {
    AddItems(Vec<CurveSelectionItem>),
    ConfirmSelection,
    Enter,
    Cancel,
    Text(String),
    OptionAttempt(String),
    Point(Point3),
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

/// One endpoint marker output item in a claimable packet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerPoint {
    pub source_object_id: ObjectId,
    pub source_revision: u64,
    pub source_layer_id: u32,
    pub endpoint: EndpointChoice,
    pub point: Point3,
}

/// Input operand record carried in the claimable packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketInputOperand {
    pub object_id: ObjectId,
    pub revision: u64,
    pub kind: GeometryKind,
    pub layer_id: u32,
}

/// Version=1 / size-tagged claimable packet for `CrvStart` / `CrvEnd`.
#[derive(Clone, Debug, PartialEq)]
pub struct PacketV1 {
    pub schema_version: u32,
    pub family_id: u32,
    pub operation: EndpointOperation,
    pub options: EndpointMarkerOptions,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub ordered_inputs: Vec<PacketInputOperand>,
    pub markers: Vec<MarkerPoint>,
    pub skipped_non_curves: u32,
    pub consume_ids: Vec<ObjectId>,
    pub history_intent: HistoryIntent,
}

/// Typed completion plan emitted after `Applied` acknowledgement.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanV1 {
    pub schema_version: u32,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub operation: EndpointOperation,
    pub markers: Vec<MarkerPoint>,
    pub created_object_ids: Vec<ObjectId>,
    pub created_names: Vec<String>,
    pub skipped_non_curves: u32,
    pub consume_ids: Vec<ObjectId>,
    pub history_intent: HistoryIntent,
    pub message: String,
}

/// Typed error codes covering protocol, ABI, revision, authority, and domain refusals.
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
    NoCurvesSelected,
    NonCurveRejected,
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
            Self::UnsupportedOption
            | Self::UnsupportedInput
            | Self::MissingExactCapability
            | Self::NoCurvesSelected
            | Self::NonCurveRejected
            | Self::UnresolvedObject => AbiStatus::Unsupported,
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
                message: Some(message.clone()),
                done: true,
            },
        }
    }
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
    pub reserved: u32,
    pub pad: u32,
}

impl ClaimRequestC {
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

/// `#[repr(C)]` version=1 / size-tagged wire header for serialized `PacketV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketHeaderC {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub endpoint: u32,
    pub option_flags: u32,
    pub reserved: u32,
    pub input_count: u32,
    pub marker_count: u32,
    pub skipped_non_curves: u32,
    pub reserved_tail: u32,
    pub pad: u32,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub payload_bytes: u64,
    pub document_id: [u8; 16],
}

/// `#[repr(C)]` version=1 / size-tagged operand record in wire packet.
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

/// `#[repr(C)]` version=1 / size-tagged marker point record in wire packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerRecordC {
    pub version: u32,
    pub size: u32,
    pub endpoint: u32,
    pub source_layer_id: u32,
    pub source_object_id: [u8; 16],
    pub source_revision: u64,
    pub point: [f64; 3],
    pub reserved: u32,
    pub pad: u32,
}

const PACKET_HEADER_WIRE_BYTES: usize = size_of::<PacketHeaderC>();
const INPUT_OPERAND_WIRE_BYTES: usize = size_of::<InputOperandRecordC>();
const MARKER_RECORD_WIRE_BYTES: usize = size_of::<MarkerRecordC>();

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
            "packet coordinate must be finite",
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
    if item.component.is_some() {
        return Err(make_error(
            ErrorCode::UnsupportedInput,
            format!(
                "CrvStart/CrvEnd operate on whole curves; sub-object component selection on '{}' is not supported",
                item.display_name
            ),
            false,
        ));
    }
    if let EndpointCapability::ExactCurveEndpoints { start, end, .. } = item.capability {
        if !point_is_finite(start) || !point_is_finite(end) {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                format!(
                    "curve {} has non-finite endpoint coordinates",
                    item.display_name
                ),
                false,
            ));
        }
    }
    Ok(())
}

impl PacketV1 {
    /// Validates version, family/op/option invariants, bounds, finiteness, and
    /// identity coherence on this packet.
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
        if self.family_id != FAMILY_CURVE_ENDPOINT_MARKERS_V1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                format!(
                    "unsupported family_id {}; expected {}",
                    self.family_id, FAMILY_CURVE_ENDPOINT_MARKERS_V1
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
        if self.options.endpoint != self.operation.endpoint_choice() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet option endpoint disagrees with operation",
                false,
            ));
        }
        if self.ordered_inputs.len().saturating_add(self.markers.len()) > MAX_RECORDS
            || self.markers.len() > MAX_OUTPUT_INSTANCES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet record count exceeds V1 limit",
                false,
            ));
        }
        if self.markers.is_empty() {
            return Err(make_error(
                ErrorCode::NoCurvesSelected,
                "packet must contain at least one marker",
                false,
            ));
        }
        if !self.consume_ids.is_empty() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "CrvStart/CrvEnd never consume source curves (consume_ids must be empty)",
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
        if !self.options.skip_non_curves && self.skipped_non_curves != 0 {
            return Err(make_error(
                ErrorCode::NonCurveRejected,
                "skipped_non_curves must be zero when skip_non_curves is disabled",
                false,
            ));
        }
        let mut operand_by_id: BTreeMap<ObjectId, Vec<&PacketInputOperand>> = BTreeMap::new();
        let mut seen_facts: BTreeMap<ObjectId, (GeometryKind, u32, u64)> = BTreeMap::new();
        let mut curve_operand_count: usize = 0;
        let mut non_curve_operand_count: usize = 0;
        for op in &self.ordered_inputs {
            if op.object_id == NIL_ID {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "packet input operand object_id must be non-nil",
                    false,
                ));
            }
            if op.revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "packet operand revision disagrees with packet document_revision",
                    false,
                ));
            }
            if let Some(&(prev_kind, prev_layer, prev_rev)) = seen_facts.get(&op.object_id) {
                if prev_kind != op.kind || prev_layer != op.layer_id || prev_rev != op.revision {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "packet contains conflicting facts for the same object_id",
                        false,
                    ));
                }
            } else {
                seen_facts.insert(op.object_id, (op.kind, op.layer_id, op.revision));
            }
            if op.kind == GeometryKind::Curve {
                curve_operand_count = curve_operand_count.saturating_add(1);
                operand_by_id.entry(op.object_id).or_default().push(op);
            } else {
                if !self.options.skip_non_curves {
                    return Err(make_error(
                        ErrorCode::NonCurveRejected,
                        "packet contains non-curve operand while skip_non_curves is disabled",
                        false,
                    ));
                }
                non_curve_operand_count = non_curve_operand_count.saturating_add(1);
            }
        }
        if self.markers.len() != curve_operand_count {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                format!(
                    "packet marker count ({}) disagrees with curve operand count ({curve_operand_count})",
                    self.markers.len()
                ),
                false,
            ));
        }
        if self.skipped_non_curves as usize != non_curve_operand_count {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                format!(
                    "packet skipped_non_curves ({}) disagrees with non-curve operand count ({non_curve_operand_count})",
                    self.skipped_non_curves
                ),
                false,
            ));
        }
        let mut consumed_curve_occurrences: BTreeMap<ObjectId, usize> = BTreeMap::new();
        for m in &self.markers {
            if m.source_object_id == NIL_ID {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "packet marker source_object_id must be non-nil",
                    false,
                ));
            }
            if m.endpoint != self.options.endpoint {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "packet marker endpoint disagrees with packet option",
                    false,
                ));
            }
            if !point_is_finite(m.point) {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    "packet marker point must be finite",
                    false,
                ));
            }
            let matching_ops = operand_by_id.get(&m.source_object_id).ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "packet marker source_object_id has no matching curve operand in ordered_inputs",
                    false,
                )
            })?;
            let seen_idx = consumed_curve_occurrences
                .entry(m.source_object_id)
                .or_insert(0);
            let op = matching_ops.get(*seen_idx).copied().ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "packet markers exceed matching curve operands for source_object_id",
                    false,
                )
            })?;
            *seen_idx = seen_idx.saturating_add(1);
            if m.source_revision != self.correlation.document_revision
                || m.source_revision != op.revision
            {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "packet marker source_revision disagrees with operand/packet document_revision",
                    false,
                ));
            }
            let expected_layer = if self.options.preserve_source_layer {
                op.layer_id
            } else {
                0
            };
            if m.source_layer_id != expected_layer {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    format!(
                        "packet marker source_layer_id ({}) disagrees with expected layer ({expected_layer})",
                        m.source_layer_id
                    ),
                    false,
                ));
            }
        }
        Ok(())
    }

    /// Serializes this validated packet into canonical little-endian wire bytes
    /// matching `PacketHeaderC` + `InputOperandRecordC`s + `MarkerRecordC`s.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let body_inputs = self
            .ordered_inputs
            .len()
            .checked_mul(INPUT_OPERAND_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "input byte overflow", false))?;
        let body_markers = self
            .markers
            .len()
            .checked_mul(MARKER_RECORD_WIRE_BYTES)
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "marker byte overflow", false))?;
        let total = PACKET_HEADER_WIRE_BYTES
            .checked_add(body_inputs)
            .and_then(|v| v.checked_add(body_markers))
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "packet byte overflow", false))?;
        if total > MAX_PACKET_BYTES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                format!("packet size {total} exceeds MAX_PACKET_BYTES ({MAX_PACKET_BYTES})"),
                false,
            ));
        }

        let mut out = Vec::with_capacity(total);
        // PacketHeaderC (104 bytes)
        write_u32(&mut out, SCHEMA_VERSION);
        write_u32(&mut out, size_of::<PacketHeaderC>() as u32);
        write_u32(&mut out, self.family_id);
        write_u32(&mut out, self.operation.op_discriminator());
        write_u32(&mut out, self.options.endpoint as u32);
        write_u32(&mut out, self.options.to_flags());
        write_u32(&mut out, 0); // reserved
        write_u32(&mut out, self.ordered_inputs.len() as u32);
        write_u32(&mut out, self.markers.len() as u32);
        write_u32(&mut out, self.skipped_non_curves);
        write_u32(&mut out, 0); // reserved_tail
        write_u32(&mut out, 0); // pad
        write_u64(&mut out, self.correlation.session_id);
        write_u64(&mut out, self.correlation.request_id);
        write_u64(&mut out, self.effect_id);
        write_u64(&mut out, self.correlation.document_revision);
        write_u64(&mut out, total as u64);
        out.extend_from_slice(&self.correlation.document_id);

        // InputOperandRecordC (48 bytes each)
        for op in &self.ordered_inputs {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, size_of::<InputOperandRecordC>() as u32);
            write_u32(&mut out, op.kind as u32);
            write_u32(&mut out, op.layer_id);
            out.extend_from_slice(&op.object_id);
            write_u64(&mut out, op.revision);
            write_u32(&mut out, 0); // reserved
            write_u32(&mut out, 0); // pad
        }

        // MarkerRecordC (72 bytes each)
        for marker in &self.markers {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, size_of::<MarkerRecordC>() as u32);
            write_u32(&mut out, marker.endpoint as u32);
            write_u32(&mut out, marker.source_layer_id);
            out.extend_from_slice(&marker.source_object_id);
            write_u64(&mut out, marker.source_revision);
            for coord in marker.point {
                write_f64(&mut out, coord);
            }
            write_u32(&mut out, 0); // reserved
            write_u32(&mut out, 0); // pad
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
        if header_size as usize != size_of::<PacketHeaderC>() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed PacketHeaderC size {header_size}; expected {}",
                    size_of::<PacketHeaderC>()
                ),
                false,
            ));
        }
        let family_id = read_u32(bytes, &mut off)?;
        let op_raw = read_u32(bytes, &mut off)?;
        let endpoint_raw = read_u32(bytes, &mut off)?;
        let option_flags = read_u32(bytes, &mut off)?;
        let reserved = read_u32(bytes, &mut off)?;
        let input_count = read_u32(bytes, &mut off)? as usize;
        let marker_count = read_u32(bytes, &mut off)? as usize;
        let skipped_non_curves = read_u32(bytes, &mut off)?;
        let reserved_tail = read_u32(bytes, &mut off)?;
        let pad = read_u32(bytes, &mut off)?;
        let session_id = read_u64(bytes, &mut off)?;
        let request_id = read_u64(bytes, &mut off)?;
        let effect_id = read_u64(bytes, &mut off)?;
        let document_revision = read_u64(bytes, &mut off)?;
        let payload_bytes = read_u64(bytes, &mut off)?;
        let document_id = read_id16(bytes, &mut off)?;

        if reserved != 0 || reserved_tail != 0 || pad != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "packet header reserved bits must be zero",
                false,
            ));
        }
        if family_id != FAMILY_CURVE_ENDPOINT_MARKERS_V1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "unknown family_id in packet header",
                false,
            ));
        }
        let operation = EndpointOperation::from_raw(op_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown op_id in packet header",
                false,
            )
        })?;
        let endpoint = EndpointChoice::from_raw(endpoint_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown endpoint tag in packet header",
                false,
            )
        })?;
        let options =
            EndpointMarkerOptions::from_flags(endpoint, option_flags).ok_or_else(|| {
                make_error(
                    ErrorCode::NonZeroReserved,
                    "reserved option flag bits must be zero",
                    false,
                )
            })?;
        if input_count.saturating_add(marker_count) > MAX_RECORDS
            || marker_count > MAX_OUTPUT_INSTANCES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet record counts exceed V1 limits",
                false,
            ));
        }
        let expected_bytes = PACKET_HEADER_WIRE_BYTES
            .checked_add(input_count * INPUT_OPERAND_WIRE_BYTES)
            .and_then(|v| v.checked_add(marker_count * MARKER_RECORD_WIRE_BYTES))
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
            if rec_size as usize != size_of::<InputOperandRecordC>() {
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

        let mut markers = Vec::with_capacity(marker_count);
        for _ in 0..marker_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported MarkerRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != size_of::<MarkerRecordC>() {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed MarkerRecordC size",
                    false,
                ));
            }
            let ep_raw = read_u32(bytes, &mut off)?;
            let ep = EndpointChoice::from_raw(ep_raw).ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "unknown endpoint in marker record",
                    false,
                )
            })?;
            let source_layer_id = read_u32(bytes, &mut off)?;
            let source_object_id = read_id16(bytes, &mut off)?;
            let source_revision = read_u64(bytes, &mut off)?;
            let x = read_f64(bytes, &mut off)?;
            let y = read_f64(bytes, &mut off)?;
            let z = read_f64(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            let rec_pad = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 || rec_pad != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "marker record reserved bits must be zero",
                    false,
                ));
            }
            markers.push(MarkerPoint {
                source_object_id,
                source_revision,
                source_layer_id,
                endpoint: ep,
                point: [x, y, z],
            });
        }

        let packet = Self {
            schema_version: version,
            family_id,
            operation,
            options,
            correlation: Correlation {
                session_id,
                request_id,
                document_id,
                document_revision,
            },
            effect_id,
            ordered_inputs,
            markers,
            skipped_non_curves,
            consume_ids: Vec::new(),
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        packet.validate()?;
        Ok(packet)
    }
}

// ---------------------------------------------------------------------------
// Session State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum SessionPhase {
    Collecting {
        staged_items: Vec<CurveSelectionItem>,
        pending_typed_names: Vec<String>,
    },
    AwaitClaim {
        packet: PacketV1,
        claimed: bool,
    },
    Closed,
}

/// Offline V1 native session for `CrvStart` and `CrvEnd`.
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
    operation: EndpointOperation,
    options: EndpointMarkerOptions,
    known_objects: Vec<CurveSelectionItem>,
    phase: SessionPhase,
}

impl Session {
    /// Starts a new `CrvStart` or `CrvEnd` session from a version=1 / size-tagged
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
        if input.options.endpoint != input.operation.endpoint_choice() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "Input options.endpoint disagrees with operation",
                false,
            ));
        }
        if let Some(frame) = &input.frame {
            validate_frame(frame)?;
        }
        let descriptor = input.operation.descriptor();
        if descriptor.validate().is_err() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "invalid protocol descriptor",
                false,
            ));
        }
        if input.preselected.len() > MAX_RECORDS || input.known_objects.len() > MAX_RECORDS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "selection or known_objects exceeds MAX_RECORDS",
                false,
            ));
        }
        for item in input.preselected.iter().chain(input.known_objects.iter()) {
            validate_item_envelope(item)?;
        }

        let mut session = Self {
            session_id: input.correlation.session_id,
            document_id: input.correlation.document_id,
            observed_revision: input.correlation.document_revision,
            last_request_id: input.correlation.request_id,
            next_effect_id: 1,
            operation: input.operation,
            options: input.options,
            known_objects: input.known_objects,
            phase: SessionPhase::Collecting {
                staged_items: Vec::new(),
                pending_typed_names: Vec::new(),
            },
        };

        if input.preselected.is_empty() {
            let prompt = PROMPT_SELECT_CURVES.to_string();
            return Ok((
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
            ));
        }

        let step = session.preflight_and_build_packet(input.correlation, &input.preselected);
        Ok((session, step))
    }

    /// Returns true once the session has finished (Done, Cancelled, or terminal Refused).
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
            EventValue::Point(p) => {
                if !point_is_finite(p) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        "point input contains non-finite coordinate",
                        false,
                    ));
                }
                Err(make_error(
                    ErrorCode::UnsupportedInput,
                    format!(
                        "{}: point pick is not valid at '{}'",
                        self.operation.command_name(),
                        PROMPT_SELECT_CURVES
                    ),
                    true,
                ))
            }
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
            EventValue::AddItems(items) => {
                if items.is_empty() {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AddItems must contain at least one selection item",
                        true,
                    ));
                }
                let new_len = items.len();
                let (staged_len, pending_len) = match &self.phase {
                    SessionPhase::Collecting {
                        staged_items,
                        pending_typed_names,
                    } => (staged_items.len(), pending_typed_names.len()),
                    _ => (0, 0),
                };
                if staged_len
                    .saturating_add(pending_len)
                    .saturating_add(new_len)
                    > MAX_RECORDS
                {
                    return Err(make_error(
                        ErrorCode::LimitExceeded,
                        "staged selection exceeds MAX_RECORDS",
                        false,
                    ));
                }
                for item in &items {
                    validate_item_envelope(item)?;
                }
                let last_label = items
                    .last()
                    .map(|i| i.display_name.clone())
                    .unwrap_or_default();
                if let SessionPhase::Collecting { staged_items, .. } = &mut self.phase {
                    staged_items.extend(items);
                }
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                let total_so_far = staged_len
                    .saturating_add(new_len)
                    .saturating_add(pending_len);
                let diag =
                    format!("{last_label} added ({total_so_far} so far) -- press Enter when done");
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![
                        ControllerAction::Log(diag.clone()),
                        ControllerAction::Prompt(PROMPT_SELECT_CURVES.to_string()),
                    ],
                    outcome: StepOutcome::AwaitInput {
                        prompt: PROMPT_SELECT_CURVES.to_string(),
                        diagnostic: Some(diag),
                    },
                })
            }
            EventValue::OptionAttempt(opt_text) => {
                validate_text(&opt_text, "option text")?;
                let opt_name = opt_text.split('=').next().unwrap_or(&opt_text).trim();
                Err(make_error(
                    ErrorCode::UnsupportedOption,
                    format!(
                        "{}: option '{}' is not implemented yet",
                        self.operation.command_name(),
                        opt_name
                    ),
                    true,
                ))
            }
            EventValue::Text(raw_text) => {
                validate_text(&raw_text, "input text")?;
                let trimmed = raw_text.trim();
                if trimmed.is_empty() {
                    self.confirm_collected(event.correlation)
                } else {
                    let (staged_len, pending_len) = match &self.phase {
                        SessionPhase::Collecting {
                            staged_items,
                            pending_typed_names,
                        } => (staged_items.len(), pending_typed_names.len()),
                        _ => (0, 0),
                    };
                    if staged_len.saturating_add(pending_len) >= MAX_RECORDS {
                        return Err(make_error(
                            ErrorCode::LimitExceeded,
                            "staged selection exceeds MAX_RECORDS",
                            false,
                        ));
                    }
                    let owned = trimmed.to_string();
                    if let SessionPhase::Collecting {
                        pending_typed_names,
                        ..
                    } = &mut self.phase
                    {
                        pending_typed_names.push(owned);
                    }
                    self.observed_revision = event.correlation.document_revision;
                    self.last_request_id = event.correlation.request_id;
                    let total_so_far = staged_len.saturating_add(pending_len).saturating_add(1);
                    let diag =
                        format!("{trimmed} added ({total_so_far} so far) -- press Enter when done");
                    Ok(Step {
                        schema_version: SCHEMA_VERSION,
                        correlation: event.correlation,
                        history_intent: HistoryIntent::NoNewRecord,
                        actions: vec![
                            ControllerAction::Log(diag.clone()),
                            ControllerAction::Prompt(PROMPT_SELECT_CURVES.to_string()),
                        ],
                        outcome: StepOutcome::AwaitInput {
                            prompt: PROMPT_SELECT_CURVES.to_string(),
                            diagnostic: Some(diag),
                        },
                    })
                }
            }
            EventValue::Enter | EventValue::ConfirmSelection => {
                self.confirm_collected(event.correlation)
            }
        }
    }

    fn refuse_step(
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

    fn confirm_collected(&mut self, correlation: Correlation) -> Result<Step, Error> {
        self.observed_revision = correlation.document_revision;
        self.last_request_id = correlation.request_id;

        let (has_staged, has_pending) = match &self.phase {
            SessionPhase::Collecting {
                staged_items,
                pending_typed_names,
            } => (!staged_items.is_empty(), !pending_typed_names.is_empty()),
            _ => (false, false),
        };

        if !has_staged && !has_pending {
            self.phase = SessionPhase::Closed;
            let msg = format!("{} cancelled", self.operation.command_name());
            return Ok(Step {
                schema_version: SCHEMA_VERSION,
                correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions: vec![ControllerAction::Cancel {
                    message: msg.clone(),
                }],
                outcome: StepOutcome::Cancelled { message: msg },
            });
        }

        // MEASURED (`narwhal3d/commands.py::_feed_objects_multi_step`): when names
        // are typed, use the typed set; staged picks are used only when nothing
        // was typed.
        let selected: Vec<CurveSelectionItem> = if has_pending {
            let pending_names = match &mut self.phase {
                SessionPhase::Collecting {
                    pending_typed_names,
                    ..
                } => std::mem::take(pending_typed_names),
                _ => Vec::new(),
            };
            let mut by_name: HashMap<String, Option<usize>> =
                HashMap::with_capacity(self.known_objects.len());
            for (idx, obj) in self.known_objects.iter().enumerate() {
                let key = obj.display_name.to_lowercase();
                by_name
                    .entry(key)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(idx));
            }
            let mut resolved = Vec::with_capacity(pending_names.len());
            for name in &pending_names {
                let key = name.to_lowercase();
                match by_name.get(&key) {
                    None => {
                        let diag = format!(
                            "{}: object '{}' was not found in the active revision",
                            self.operation.command_name(),
                            name
                        );
                        return Ok(Step {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            history_intent: HistoryIntent::NoNewRecord,
                            actions: vec![
                                ControllerAction::Log(diag.clone()),
                                ControllerAction::Prompt(PROMPT_SELECT_CURVES.to_string()),
                            ],
                            outcome: StepOutcome::AwaitInput {
                                prompt: PROMPT_SELECT_CURVES.to_string(),
                                diagnostic: Some(diag),
                            },
                        });
                    }
                    Some(None) => {
                        let msg = format!(
                            "{}: object name '{}' is ambiguous without stable ID",
                            self.operation.command_name(),
                            name
                        );
                        return Ok(self.refuse_step(correlation, ErrorCode::InvalidIdentity, msg));
                    }
                    Some(Some(idx)) => {
                        if let Some(found) = self.known_objects.get(*idx) {
                            resolved.push(found.clone());
                        }
                    }
                }
            }
            resolved
        } else {
            match &mut self.phase {
                SessionPhase::Collecting { staged_items, .. } => std::mem::take(staged_items),
                _ => Vec::new(),
            }
        };

        Ok(self.preflight_and_build_packet(correlation, &selected))
    }

    fn preflight_and_build_packet(
        &mut self,
        correlation: Correlation,
        items: &[CurveSelectionItem],
    ) -> Step {
        let cmd_name = self.operation.command_name();
        let endpoint = self.options.endpoint;

        if items.len() > MAX_RECORDS {
            return self.refuse_step(
                correlation,
                ErrorCode::LimitExceeded,
                format!("{cmd_name}: selection exceeds MAX_RECORDS ({MAX_RECORDS})"),
            );
        }

        let mut ordered_inputs = Vec::with_capacity(items.len());
        let mut seen_facts: BTreeMap<ObjectId, (GeometryKind, u32, u64)> = BTreeMap::new();
        let mut markers = Vec::new();
        let mut skipped_non_curves: u32 = 0;

        for item in items {
            if item.missing || item.revision != correlation.document_revision {
                return self.refuse_step(
                    correlation,
                    ErrorCode::MissingOrStaleIdentity,
                    format!(
                        "{cmd_name}: '{}' has missing or stale identity (item rev {}, doc rev {})",
                        item.display_name, item.revision, correlation.document_revision
                    ),
                );
            }
            if let Some(&(prev_kind, prev_layer, prev_rev)) = seen_facts.get(&item.object_id) {
                if prev_kind != item.kind
                    || prev_layer != item.layer_id
                    || prev_rev != item.revision
                {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::InvalidIdentity,
                        format!(
                            "{cmd_name}: '{}' carries conflicting facts for the same object_id",
                            item.display_name
                        ),
                    );
                }
            } else {
                seen_facts.insert(item.object_id, (item.kind, item.layer_id, item.revision));
            }

            ordered_inputs.push(PacketInputOperand {
                object_id: item.object_id,
                revision: item.revision,
                kind: item.kind,
                layer_id: item.layer_id,
            });

            if item.kind != GeometryKind::Curve {
                if !self.options.skip_non_curves {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::NonCurveRejected,
                        format!("{cmd_name}: '{}' is not a curve", item.display_name),
                    );
                }
                skipped_non_curves = skipped_non_curves.saturating_add(1);
                continue;
            }

            match item.capability {
                EndpointCapability::MissingOrStale => {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MissingOrStaleIdentity,
                        format!(
                            "{cmd_name}: '{}' failed preflight due to missing or stale capability",
                            item.display_name
                        ),
                    );
                }
                EndpointCapability::DisplayProxyOnly => {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MissingExactCapability,
                        format!(
                            "{cmd_name}: '{}' lacks authoritative exact curve endpoint capability (display-proxy tessellation refused)",
                            item.display_name
                        ),
                    );
                }
                EndpointCapability::NotACurve => {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MissingExactCapability,
                        format!(
                            "{cmd_name}: '{}' is marked Curve without exact endpoint capability",
                            item.display_name
                        ),
                    );
                }
                EndpointCapability::ExactCurveEndpoints { start, end, .. } => {
                    let point = match endpoint {
                        EndpointChoice::Start => start,
                        EndpointChoice::End => end,
                    };
                    if !point_is_finite(point) {
                        return self.refuse_step(
                            correlation,
                            ErrorCode::NonFiniteValue,
                            format!("{cmd_name}: '{}' endpoint is not finite", item.display_name),
                        );
                    }
                    let source_layer_id = if self.options.preserve_source_layer {
                        item.layer_id
                    } else {
                        0
                    };
                    markers.push(MarkerPoint {
                        source_object_id: item.object_id,
                        source_revision: item.revision,
                        source_layer_id,
                        endpoint,
                        point,
                    });
                }
            }
        }

        if markers.is_empty() {
            return self.refuse_step(
                correlation,
                ErrorCode::NoCurvesSelected,
                format!(
                    "{cmd_name}: only curves can be marked -- the selection contains no curves"
                ),
            );
        }

        if ordered_inputs.len().saturating_add(markers.len()) > MAX_RECORDS
            || markers.len() > MAX_OUTPUT_INSTANCES
        {
            return self.refuse_step(
                correlation,
                ErrorCode::LimitExceeded,
                format!("{cmd_name}: packet record count exceeds MAX_RECORDS ({MAX_RECORDS})"),
            );
        }

        let effect_id = self.next_effect_id;
        self.next_effect_id = self.next_effect_id.saturating_add(1);
        let packet = PacketV1 {
            schema_version: SCHEMA_VERSION,
            family_id: FAMILY_CURVE_ENDPOINT_MARKERS_V1,
            operation: self.operation,
            options: self.options,
            correlation,
            effect_id,
            ordered_inputs,
            markers,
            skipped_non_curves,
            consume_ids: Vec::new(),
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        self.phase = SessionPhase::AwaitClaim {
            packet: packet.clone(),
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

        let out = packet.clone();
        self.phase = SessionPhase::AwaitClaim {
            packet: out.clone(),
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
    /// `out_written` storage range overlapping `out_buf[..capacity]` is checked
    /// and returns `AbiStatus::Malformed` before dereferencing. Non-null pointers
    /// must be valid, aligned, and disjoint, and `out_buf` must cover `capacity`
    /// writable bytes.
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
    /// `out_buf[..capacity]` is checked and returns `AbiStatus::Malformed` before
    /// dereferencing. Non-null pointers must be valid, aligned, and disjoint,
    /// and `out_buf` must cover `capacity` writable bytes.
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

        let (packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => (packet.clone(), *claimed),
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
            packet,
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
            SessionPhase::AwaitClaim { packet, claimed } => (packet.clone(), *claimed),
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
                if created_object_ids.len() != packet.markers.len()
                    || created_names.len() != packet.markers.len()
                {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        format!(
                            "Applied acknowledgement created count ({}/{}) must match markers ({})",
                            created_object_ids.len(),
                            created_names.len(),
                            packet.markers.len()
                        ),
                        false,
                    ));
                }
                let source_ids: BTreeSet<ObjectId> =
                    packet.ordered_inputs.iter().map(|i| i.object_id).collect();
                let mut seen_created = BTreeSet::new();
                for id in &created_object_ids {
                    if *id == NIL_ID || source_ids.contains(id) || !seen_created.insert(*id) {
                        return Err(make_error(
                            ErrorCode::InvalidAcknowledgement,
                            "created marker object IDs must be non-nil, unique, and distinct from source inputs",
                            false,
                        ));
                    }
                }
                for name in &created_names {
                    if name.is_empty() {
                        return Err(make_error(
                            ErrorCode::InvalidAcknowledgement,
                            "created marker display name must be non-empty",
                            false,
                        ));
                    }
                    validate_text(name, "created_name")?;
                }

                self.observed_revision = new_revision;
                self.phase = SessionPhase::Closed;

                let made = packet.markers.len();
                let where_label = packet.options.endpoint.label();
                let mut msg = format!(
                    "{}: placed {made} point object(s) at the {where_label} of {made} curve(s)",
                    packet.operation.command_name()
                );
                if packet.skipped_non_curves > 0 {
                    msg.push_str(&format!(
                        " ({} non-curve(s) skipped)",
                        packet.skipped_non_curves
                    ));
                }

                let ack_corr = Correlation {
                    document_revision: new_revision,
                    ..packet.correlation
                };
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
                    effect_id: packet.effect_id,
                    operation: packet.operation,
                    markers: packet.markers,
                    created_object_ids,
                    created_names,
                    skipped_non_curves: packet.skipped_non_curves,
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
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
                if revision != packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Failed acknowledgement must preserve base document_revision",
                        false,
                    ));
                }
                validate_text(&reason, "failure reason")?;
                self.phase = SessionPhase::Closed;
                let diagnostic = if reason.is_empty() {
                    "Error: the document refused the change".to_string()
                } else {
                    format!("Error: {reason}")
                };
                let err = make_error(ErrorCode::HostFailed, diagnostic, false);
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: packet.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Refuse { error: err.clone() }],
                    outcome: StepOutcome::Refused {
                        error: err,
                        terminal: true,
                    },
                })
            }
            AcknowledgeOutcome::Cancelled { revision } => {
                if revision != packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Cancelled acknowledgement must preserve base document_revision",
                        false,
                    ));
                }
                self.phase = SessionPhase::Closed;
                let msg = format!("{} cancelled", packet.operation.command_name());
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: packet.correlation,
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
