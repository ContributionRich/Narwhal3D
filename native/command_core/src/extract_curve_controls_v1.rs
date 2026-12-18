//! Offline V1 native session, typed batch packet, and consumer contract for
//! `ExtractPt` curve-only control-point extraction (#698).
//!
//! Public source anchor: `narwhal3d/commands.py` (`ExtractPtCmd` curve branch of
//! `_points` and `execute`) and reference help `commands/extractpt.htm`.
//!
//! This module is an offline native foundation local to `command_core`. It does
//! not register a production `CommandId`, alter `catalog.rs`, emit `#[no_mangle]`
//! dynamic-library exports, or activate production Python dispatch. Surface,
//! polysurface (`Brep`), and `Mesh` branches remain in Python pending qualified
//! SDK consumer activation.
//!
//! # OURS choices
//!
//! - Family-local V1 envelope, correlation, version=1/size-tagged wire packet,
//!   bounded limits (`MAX_TOTAL_RECORDS_V1`, `MAX_PLANNED_OUTPUTS_V1`,
//!   `MAX_TEXT_BYTES_V1`, `MAX_PAYLOAD_BYTES_V1`), and strict no-state-change
//!   refusals on malformed/stale/duplicate/overflow inputs.
//! - Curve-only admission: `Solid`, `Brep`, `Mesh`, `Point`, `DisplayProxyOnly`,
//!   and master-bearing curves without `has_authoritative_control_net` are
//!   explicitly refused by object kind and name before any control coordinates
//!   are inspected or any output point is allocated.
//! - Missing final input refuses the entire batch before any point allocation.
//! - Homogeneous 4D NURBS controls `(wx, wy, wz, w)` are dehomogenized exactly
//!   once (`[wx / w, wy / w, wz / w]`) after validating finite coordinates and
//!   `w > 0.0`; Euclidean 3D controls pass through without extra division.

use crate::protocol::{
    strip, Arg, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, StepKind, Value,
};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, OnceLock};

/// Only V1 schema/packet version accepted and emitted.
pub const SCHEMA_VERSION_V1: u32 = 1;
/// Family discriminator for `extract_curve_controls_v1` packets.
pub const PACKET_FAMILY_EXTRACT_CURVE_CONTROLS_V1: u32 = 1;
/// Operation discriminator for creating per-control point objects.
pub const PACKET_OP_CREATE_CONTROL_POINTS_V1: u32 = 1;
/// Binary wire magic identifying a serialized `extract_curve_controls_v1` packet.
const PACKET_MAGIC_V1: [u8; 4] = *b"ECC1";

/// OURS resource limit: maximum ordered source operands/records in one request.
pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;
/// OURS resource limit: maximum planned output point instances in one batch.
pub const MAX_PLANNED_OUTPUTS_V1: usize = 65_536;
/// OURS resource limit: maximum UTF-8 bytes in any single text field.
pub const MAX_TEXT_BYTES_V1: usize = 16_384;
/// OURS resource limit: maximum aggregate serialized/text payload bytes.
pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;
/// Bounded C-ABI session registry capacity.
pub const MAX_SESSIONS_V1: usize = 64;

/// C-ABI status codes aligned with `command_core::lib`.
pub const OK: i32 = 0;
pub const MALFORMED: i32 = 1;
pub const VERSION_MISMATCH: i32 = 2;
pub const CAPACITY: i32 = 3;
pub const STALE: i32 = 4;
pub const BUSY: i32 = 5;
pub const FAILED: i32 = 6;
pub const CLOSED: i32 = 7;
pub const DUPLICATE: i32 = 8;
pub const OUT_OF_ORDER: i32 = 9;
pub const UNSUPPORTED: i32 = 10;
pub const LIMIT: i32 = 11;

/// C-ABI input kind constants.
pub const INPUT_ENTER: u32 = 1;
pub const INPUT_CANCEL: u32 = 2;
pub const INPUT_TEXT: u32 = 3;
pub const INPUT_UNKNOWN_NAMES: u32 = 8;

/// C-ABI transition constants.
pub const TRANSITION_PROMPT: u32 = 1;
pub const TRANSITION_EFFECT: u32 = 2;
pub const TRANSITION_DONE: u32 = 3;
pub const TRANSITION_CANCELLED: u32 = 4;
pub const TRANSITION_FAILED: u32 = 5;
pub const TRANSITION_REFUSED: u32 = 6;

/// C-ABI outcome constants for `CEffectResultV1`.
pub const OUTCOME_APPLIED: u32 = 1;
pub const OUTCOME_FAILED: u32 = 2;
pub const OUTCOME_CANCELLED: u32 = 3;

/// C-ABI reply flag requesting selection clear.
pub const REPLY_CLEAR_SELECTION: u32 = 1;

/// Stable 16-byte object identifier (all-zero is invalid).
pub type ObjectIdV1 = [u8; 16];
/// Stable 16-byte document identifier (all-zero is invalid).
pub type DocumentIdV1 = [u8; 16];

/// `OutputLayer` option values (`Current` = 0, `Input` = 1).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputLayerV1 {
    Current = 0,
    Input = 1,
}

impl OutputLayerV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Current),
            1 => Some(Self::Input),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Input => "Input",
        }
    }
}

/// Object kinds presented at the selection/operand boundary.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKindV1 {
    Curve = 1,
    Solid = 2,
    Brep = 3,
    Mesh = 4,
    Point = 5,
    DisplayProxyOnly = 6,
}

impl ObjectKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Curve),
            2 => Some(Self::Solid),
            3 => Some(Self::Brep),
            4 => Some(Self::Mesh),
            5 => Some(Self::Point),
            6 => Some(Self::DisplayProxyOnly),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Curve => "Curve",
            Self::Solid => "Solid",
            Self::Brep => "Brep",
            Self::Mesh => "Mesh",
            Self::Point => "Point",
            Self::DisplayProxyOnly => "DisplayProxyOnly",
        }
    }
}

/// Exact curve subtype.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveKindV1 {
    Nurbs = 1,
    Polyline = 2,
    Line = 3,
    Arc = 4,
    PolyCurve = 5,
}

impl CurveKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Nurbs),
            2 => Some(Self::Polyline),
            3 => Some(Self::Line),
            4 => Some(Self::Arc),
            5 => Some(Self::PolyCurve),
            _ => None,
        }
    }
}

/// Whether incoming control points are homogeneous `(wx, wy, wz, w)` or
/// already-Euclidean `(x, y, z)`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlCoordKindV1 {
    /// Homogeneous `Point4d` (`(wx, wy, wz, w)`): Rust divides by `w` once.
    Homogeneous4d = 1,
    /// Euclidean `Point3d` (`(x, y, z, 1.0)`): passed through without division.
    Euclidean3d = 2,
}

impl ControlCoordKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Homogeneous4d),
            2 => Some(Self::Euclidean3d),
            _ => None,
        }
    }
}

/// Authoritative curve control-net record provided by the exact SDK boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct AuthoritativeCurveControlNetV1 {
    pub object_id: ObjectIdV1,
    pub revision: u64,
    pub name: String,
    pub source_layer: u32,
    pub curve_kind: CurveKindV1,
    pub degree: u32,
    pub is_rational: bool,
    pub has_master: bool,
    pub has_authoritative_control_net: bool,
    pub coord_kind: ControlCoordKindV1,
    /// Control coordinates: `[wx, wy, wz, w]` for `Homogeneous4d`, `[x, y, z, 1.0]` for `Euclidean3d`.
    pub controls: Vec<[f64; 4]>,
    /// Optional knot vector from the source curve (validated finite; never mutated).
    pub knots: Vec<f64>,
}

/// Resolved operand handed to `Session::feed_operands`.
#[derive(Clone, Debug, PartialEq)]
pub enum OperandFactV1 {
    Curve(AuthoritativeCurveControlNetV1),
    RefusedObject {
        object_id: ObjectIdV1,
        revision: u64,
        name: String,
        kind: ObjectKindV1,
    },
    MissingFinalInput {
        name: String,
    },
}

/// Session-local correlation identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CorrelationV1 {
    pub session_id: u64,
    pub request_id: u64,
    pub document_id: DocumentIdV1,
    pub document_revision: u64,
}

/// Summary of one validated source curve preserved inside the batch packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceCurveSummaryV1 {
    pub object_id: ObjectIdV1,
    pub revision: u64,
    pub source_layer: u32,
    pub curve_kind: CurveKindV1,
    pub degree: u32,
    pub point_count: u32,
    pub is_rational: bool,
}

/// One planned independent point object inside `ExtractCurveControlsPacketV1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlannedPointV1 {
    pub source_object_id: ObjectIdV1,
    pub source_revision: u64,
    pub control_index: u32,
    pub layer_index: u32,
    pub position: [f64; 3],
}

/// Version=1, size-tagged, family/op-discriminated output batch packet.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractCurveControlsPacketV1 {
    pub version: u32,
    pub packet_size: u32,
    pub family: u32,
    pub operation: u32,
    pub reserved: u32,
    pub document_id: DocumentIdV1,
    pub document_revision: u64,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub output_layer: OutputLayerV1,
    pub current_layer: u32,
    pub ordered_inputs: Vec<SourceCurveSummaryV1>,
    pub planned_points: Vec<PlannedPointV1>,
}

/// Error codes emitted by the V1 session and packet layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCodeV1 {
    UnsupportedVersion,
    Malformed,
    StaleRevision,
    DuplicateRequest,
    OutOfOrderRequest,
    Busy,
    Closed,
    UnsupportedRoute,
    NonFinite,
    LimitExceeded,
    UnsupportedObjectKind,
    MissingControlNetCapability,
    MissingFinalInput,
    InvalidControlWeight,
    RegistryCapacity,
}

impl ErrorCodeV1 {
    pub fn to_status(self) -> i32 {
        match self {
            Self::UnsupportedVersion => VERSION_MISMATCH,
            Self::Malformed | Self::NonFinite => MALFORMED,
            Self::StaleRevision => STALE,
            Self::DuplicateRequest => DUPLICATE,
            Self::OutOfOrderRequest => OUT_OF_ORDER,
            Self::Busy => BUSY,
            Self::Closed => CLOSED,
            Self::UnsupportedRoute => UNSUPPORTED,
            Self::LimitExceeded | Self::RegistryCapacity => LIMIT,
            Self::UnsupportedObjectKind
            | Self::MissingControlNetCapability
            | Self::MissingFinalInput
            | Self::InvalidControlWeight => MALFORMED,
        }
    }
}

/// Typed session/packet error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionErrorV1 {
    pub schema_version: u32,
    pub code: ErrorCodeV1,
    pub diagnostic: String,
}

impl SessionErrorV1 {
    fn new(code: ErrorCodeV1, diagnostic: impl Into<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION_V1,
            code,
            diagnostic: diagnostic.into(),
        }
    }
}

/// Session lifecycle states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStateKindV1 {
    AwaitingSelection,
    AwaitingOperands,
    PendingEffect,
    Claimed,
    Completed,
    Cancelled,
    Failed,
    Refused,
}

/// Transition reported by `Session::begin`, `feed_input`, `feed_operands`, and `resolve`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionV1 {
    Prompt,
    Effect,
    Done,
    Cancelled,
    Failed,
    Refused,
}

/// Result of one accepted session transition.
#[derive(Clone, Debug, PartialEq)]
pub struct StepV1 {
    pub schema_version: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: TransitionV1,
    pub prompt: String,
    pub message: String,
    pub clear_selection: bool,
    pub effect_id: Option<u64>,
    pub effect_revision: Option<u64>,
    pub refusal_code: Option<ErrorCodeV1>,
}

/// Session creation configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionBeginV1 {
    pub schema_version: u32,
    pub session_id: u64,
    pub document_id: DocumentIdV1,
    pub document_revision: u64,
    pub current_layer: u32,
    pub output_layer_override: Option<OutputLayerV1>,
}

/// User/host input fed while awaiting selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedInputKindV1 {
    Enter,
    Cancel,
    Text(String),
    UnknownNames(Vec<String>),
}

/// Enveloped input for `Session::feed_input`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedInputV1 {
    pub schema_version: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub kind: FeedInputKindV1,
}

/// Enveloped resolved operands for `Session::feed_operands`.
#[derive(Clone, Debug, PartialEq)]
pub struct OperandBatchV1 {
    pub schema_version: u32,
    pub request_id: u64,
    pub document_revision: u64,
    /// Authoritative current layer resolved when confirming/feeding operands.
    pub current_layer: u32,
    pub operands: Vec<OperandFactV1>,
}

/// Outcome acknowledgement passed to `Session::resolve`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectOutcomeV1 {
    Applied { revision: u64, message: String },
    Failed { revision: u64, reason: String },
    Cancelled { revision: u64 },
}

/// Enveloped acknowledgement for `Session::resolve`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectAckV1 {
    pub schema_version: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub outcome: EffectOutcomeV1,
}

/// Descriptor for `ExtractPt`, MEASURED from `narwhal3d/commands.py::ExtractPtCmd`.
pub fn extract_pt_descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: "ExtractPt".into(),
            steps: vec![(
                "Select curves, surfaces, or meshes:".into(),
                StepKind::ObjectsMulti,
            )],
            variable_points: false,
            options: vec![OptionSpec {
                name: "OutputLayer".into(),
                kind: OptionKind::Enum(vec!["Current".into(), "Input".into()]),
                default: Some(Value::Text("Current".into())),
            }],
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

fn add_budget(budget: &mut usize, bytes: usize, label: &str) -> Result<(), SessionErrorV1> {
    let next = budget.checked_add(bytes).ok_or_else(|| {
        SessionErrorV1::new(
            ErrorCodeV1::LimitExceeded,
            format!("{label} budget overflow"),
        )
    })?;
    if next > MAX_PAYLOAD_BYTES_V1 {
        return Err(SessionErrorV1::new(
            ErrorCodeV1::LimitExceeded,
            format!("{label} exceeds MAX_PAYLOAD_BYTES_V1"),
        ));
    }
    *budget = next;
    Ok(())
}

fn format_unknown_names(unknown: &[String]) -> String {
    if unknown.is_empty() {
        return "Nothing selected".into();
    }
    let mut out = String::from("No object named ");
    for (idx, name) in unknown.iter().enumerate() {
        let formatted = format!("{name:?}");
        let sep_len = if idx == 0 { 0 } else { 2 };
        // Leave room for ", ... (and N more)" suffix within MAX_TEXT_BYTES_V1.
        if out.len() + sep_len + formatted.len() + 32 > MAX_TEXT_BYTES_V1 {
            if idx == 0 {
                let mut end = (MAX_TEXT_BYTES_V1 / 2).min(formatted.len());
                while end > 0 && !formatted.is_char_boundary(end) {
                    end -= 1;
                }
                out.push_str(&formatted[..end]);
                out.push_str("...");
                if unknown.len() > 1 {
                    out.push_str(&format!(" (and {} more)", unknown.len() - 1));
                }
            } else {
                let omitted = unknown.len() - idx;
                out.push_str(&format!(", ... (and {omitted} more)"));
            }
            return out;
        }
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&formatted);
    }
    out
}

fn bounded_label(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_owned();
    }
    let mut end = max_bytes.saturating_sub(3).min(name.len());
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 3);
    out.push_str(&name[..end]);
    out.push_str("...");
    out
}

fn bound_text_bytes(mut text: String) -> String {
    if text.len() <= MAX_TEXT_BYTES_V1 {
        return text;
    }
    let suffix = "...";
    let mut end = MAX_TEXT_BYTES_V1
        .saturating_sub(suffix.len())
        .min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(suffix);
    text
}

fn validate_text(text: &str, label: &str) -> Result<(), SessionErrorV1> {
    if text.len() > MAX_TEXT_BYTES_V1 {
        return Err(SessionErrorV1::new(
            ErrorCodeV1::LimitExceeded,
            format!("{label} exceeds MAX_TEXT_BYTES_V1"),
        ));
    }
    if text.contains('\0') {
        return Err(SessionErrorV1::new(
            ErrorCodeV1::Malformed,
            format!("{label} must not contain NUL bytes"),
        ));
    }
    Ok(())
}

fn is_nil_id(id: &[u8; 16]) -> bool {
    id.iter().all(|&b| b == 0)
}

fn dehomogenize_control_point(
    raw: [f64; 4],
    coord_kind: ControlCoordKindV1,
    curve_name: &str,
    index: usize,
) -> Result<[f64; 3], SessionErrorV1> {
    let label = bounded_label(curve_name, MAX_TEXT_BYTES_V1 - 256);
    let [x, y, z, w] = raw;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() || !w.is_finite() {
        return Err(SessionErrorV1::new(
            ErrorCodeV1::NonFinite,
            format!("ExtractPt (curve-only): '{label}' control point {index} is non-finite"),
        ));
    }
    match coord_kind {
        ControlCoordKindV1::Homogeneous4d => {
            if w <= 0.0 {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::InvalidControlWeight,
                    format!(
                        "ExtractPt (curve-only): '{label}' control point {index} has non-positive weight {w}"
                    ),
                ));
            }
            let pos = [x / w, y / w, z / w];
            if !pos.iter().all(|v| v.is_finite()) {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    format!(
                        "ExtractPt (curve-only): '{label}' control point {index} overflowed during dehomogenization"
                    ),
                ));
            }
            Ok(pos)
        }
        ControlCoordKindV1::Euclidean3d => Ok([x, y, z]),
    }
}

fn wire_size_for_counts(input_count: usize, point_count: usize) -> Option<usize> {
    // Fixed wire header:
    // magic(4) + version(4) + packet_size(4) + family(4) + operation(4) + reserved(4)
    // + document_id(16) + document_revision(8) + session_id(8) + request_id(8) + effect_id(8)
    // + output_layer(4) + current_layer(4) + input_count(4) + point_count(4) = 88 bytes.
    const HEADER_BYTES: usize = 88;
    // Per SourceCurveSummaryV1:
    // object_id(16) + revision(8) + source_layer(4) + curve_kind(4) + degree(4) + point_count(4) + is_rational(4) + pad(4) = 48 bytes.
    const INPUT_BYTES: usize = 48;
    // Per PlannedPointV1:
    // source_object_id(16) + source_revision(8) + control_index(4) + layer_index(4) + position(24) = 56 bytes.
    const POINT_BYTES: usize = 56;
    let inputs_total = input_count.checked_mul(INPUT_BYTES)?;
    let points_total = point_count.checked_mul(POINT_BYTES)?;
    HEADER_BYTES
        .checked_add(inputs_total)?
        .checked_add(points_total)
}

impl ExtractCurveControlsPacketV1 {
    /// Validate schema version, size tag, discriminators, reserved bits, bounds, and finiteness.
    pub fn validate(&self) -> Result<(), SessionErrorV1> {
        if self.version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                format!("unsupported packet version {}", self.version),
            ));
        }
        if self.family != PACKET_FAMILY_EXTRACT_CURVE_CONTROLS_V1
            || self.operation != PACKET_OP_CREATE_CONTROL_POINTS_V1
        {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "invalid packet family or operation discriminator",
            ));
        }
        if self.reserved != 0 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "packet reserved bits must be zero",
            ));
        }
        if self.session_id == 0
            || self.request_id == 0
            || self.effect_id == 0
            || is_nil_id(&self.document_id)
        {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "packet identity fields must be nonzero",
            ));
        }
        if self.ordered_inputs.is_empty() || self.planned_points.is_empty() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::MissingFinalInput,
                "packet must contain at least one input curve and one planned point",
            ));
        }
        if self.ordered_inputs.len() > MAX_TOTAL_RECORDS_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "packet ordered_inputs exceeds MAX_TOTAL_RECORDS_V1",
            ));
        }
        if self.planned_points.len() > MAX_PLANNED_OUTPUTS_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "packet planned_points exceeds MAX_PLANNED_OUTPUTS_V1",
            ));
        }
        let expected_wire =
            wire_size_for_counts(self.ordered_inputs.len(), self.planned_points.len())
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    SessionErrorV1::new(ErrorCodeV1::LimitExceeded, "packet size overflow")
                })?;
        if self.packet_size != expected_wire {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                format!(
                    "packet_size mismatch: expected {expected_wire}, got {}",
                    self.packet_size
                ),
            ));
        }
        if expected_wire as usize > MAX_PAYLOAD_BYTES_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "packet payload exceeds MAX_PAYLOAD_BYTES_V1",
            ));
        }
        let mut expected_total_points: usize = 0;
        for input in &self.ordered_inputs {
            if is_nil_id(&input.object_id) || input.point_count == 0 || input.degree == 0 {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Malformed,
                    "packet source curve summary has invalid identity or zero count/degree",
                ));
            }
            expected_total_points = expected_total_points
                .checked_add(input.point_count as usize)
                .ok_or_else(|| {
                    SessionErrorV1::new(ErrorCodeV1::LimitExceeded, "point count overflow")
                })?;
        }
        if expected_total_points != self.planned_points.len() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "planned_points length does not match sum of source curve control counts",
            ));
        }
        let mut cursor: usize = 0;
        for input in &self.ordered_inputs {
            let expected_layer = match self.output_layer {
                OutputLayerV1::Input => input.source_layer,
                OutputLayerV1::Current => self.current_layer,
            };
            for idx in 0..input.point_count {
                let Some(pt) = self.planned_points.get(cursor) else {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::Malformed,
                        "missing planned point during packet validation",
                    ));
                };
                if pt.source_object_id != input.object_id
                    || pt.source_revision != input.revision
                    || pt.control_index != idx
                    || pt.layer_index != expected_layer
                {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::Malformed,
                        "planned point metadata or layer assignment does not match packet contract",
                    ));
                }
                if !pt.position.iter().all(|v| v.is_finite()) {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        "planned point contains non-finite coordinate",
                    ));
                }
                cursor += 1;
            }
        }
        Ok(())
    }

    /// Encode into the deterministic version=1, size-tagged binary packet.
    /// Does not modify any state and performs no arbitrary string execution serialization.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, SessionErrorV1> {
        self.validate()?;
        let total_size = self.packet_size as usize;
        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&PACKET_MAGIC_V1);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.packet_size.to_le_bytes());
        out.extend_from_slice(&self.family.to_le_bytes());
        out.extend_from_slice(&self.operation.to_le_bytes());
        out.extend_from_slice(&self.reserved.to_le_bytes());
        out.extend_from_slice(&self.document_id);
        out.extend_from_slice(&self.document_revision.to_le_bytes());
        out.extend_from_slice(&self.session_id.to_le_bytes());
        out.extend_from_slice(&self.request_id.to_le_bytes());
        out.extend_from_slice(&self.effect_id.to_le_bytes());
        out.extend_from_slice(&(self.output_layer as u32).to_le_bytes());
        out.extend_from_slice(&self.current_layer.to_le_bytes());
        out.extend_from_slice(&(self.ordered_inputs.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.planned_points.len() as u32).to_le_bytes());
        for input in &self.ordered_inputs {
            out.extend_from_slice(&input.object_id);
            out.extend_from_slice(&input.revision.to_le_bytes());
            out.extend_from_slice(&input.source_layer.to_le_bytes());
            out.extend_from_slice(&(input.curve_kind as u32).to_le_bytes());
            out.extend_from_slice(&input.degree.to_le_bytes());
            out.extend_from_slice(&input.point_count.to_le_bytes());
            out.extend_from_slice(&u32::from(input.is_rational).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        for pt in &self.planned_points {
            out.extend_from_slice(&pt.source_object_id);
            out.extend_from_slice(&pt.source_revision.to_le_bytes());
            out.extend_from_slice(&pt.control_index.to_le_bytes());
            out.extend_from_slice(&pt.layer_index.to_le_bytes());
            for coord in pt.position {
                out.extend_from_slice(&coord.to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Decode and strictly validate a binary packet produced by `encode_bytes`.
    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, SessionErrorV1> {
        if bytes.len() > MAX_PAYLOAD_BYTES_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "packet bytes exceed MAX_PAYLOAD_BYTES_V1",
            ));
        }
        let mut cursor = ByteCursor::new(bytes);
        let magic = cursor.take_arr::<4>()?;
        if magic != PACKET_MAGIC_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "invalid packet magic",
            ));
        }
        let version = cursor.take_u32()?;
        if version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                format!("unsupported packet version {version}"),
            ));
        }
        let packet_size = cursor.take_u32()?;
        let family = cursor.take_u32()?;
        let operation = cursor.take_u32()?;
        let reserved = cursor.take_u32()?;
        let document_id = cursor.take_arr::<16>()?;
        let document_revision = cursor.take_u64()?;
        let session_id = cursor.take_u64()?;
        let request_id = cursor.take_u64()?;
        let effect_id = cursor.take_u64()?;
        let output_layer_raw = cursor.take_u32()?;
        let output_layer = OutputLayerV1::from_raw(output_layer_raw).ok_or_else(|| {
            SessionErrorV1::new(ErrorCodeV1::Malformed, "invalid OutputLayer discriminator")
        })?;
        let current_layer = cursor.take_u32()?;
        let input_count = cursor.take_u32()? as usize;
        let point_count = cursor.take_u32()? as usize;
        if input_count > MAX_TOTAL_RECORDS_V1 || point_count > MAX_PLANNED_OUTPUTS_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "decoded packet counts exceed limits",
            ));
        }
        let expected_len = wire_size_for_counts(input_count, point_count).ok_or_else(|| {
            SessionErrorV1::new(ErrorCodeV1::LimitExceeded, "decoded packet size overflow")
        })?;
        if bytes.len() != expected_len || packet_size as usize != bytes.len() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "packet byte length does not match size tag and counts",
            ));
        }
        let mut ordered_inputs = Vec::with_capacity(input_count);
        for _ in 0..input_count {
            let object_id = cursor.take_arr::<16>()?;
            let revision = cursor.take_u64()?;
            let source_layer = cursor.take_u32()?;
            let curve_kind_raw = cursor.take_u32()?;
            let curve_kind = CurveKindV1::from_raw(curve_kind_raw).ok_or_else(|| {
                SessionErrorV1::new(ErrorCodeV1::Malformed, "invalid curve kind discriminator")
            })?;
            let degree = cursor.take_u32()?;
            let pt_count = cursor.take_u32()?;
            let is_rational_raw = cursor.take_u32()?;
            let pad = cursor.take_u32()?;
            if pad != 0 || is_rational_raw > 1 {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Malformed,
                    "invalid input summary reserved/rational bits",
                ));
            }
            ordered_inputs.push(SourceCurveSummaryV1 {
                object_id,
                revision,
                source_layer,
                curve_kind,
                degree,
                point_count: pt_count,
                is_rational: is_rational_raw == 1,
            });
        }
        let mut planned_points = Vec::with_capacity(point_count);
        for _ in 0..point_count {
            let source_object_id = cursor.take_arr::<16>()?;
            let source_revision = cursor.take_u64()?;
            let control_index = cursor.take_u32()?;
            let layer_index = cursor.take_u32()?;
            let position = [cursor.take_f64()?, cursor.take_f64()?, cursor.take_f64()?];
            planned_points.push(PlannedPointV1 {
                source_object_id,
                source_revision,
                control_index,
                layer_index,
                position,
            });
        }
        if !cursor.at_end() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "trailing bytes after decoded packet",
            ));
        }
        let packet = Self {
            version,
            packet_size,
            family,
            operation,
            reserved,
            document_id,
            document_revision,
            session_id,
            request_id,
            effect_id,
            output_layer,
            current_layer,
            ordered_inputs,
            planned_points,
        };
        packet.validate()?;
        Ok(packet)
    }
}

struct ByteCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn at_end(&self) -> bool {
        self.pos == self.bytes.len()
    }

    fn take_slice(&mut self, len: usize) -> Result<&'a [u8], SessionErrorV1> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| SessionErrorV1::new(ErrorCodeV1::Malformed, "packet cursor overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| SessionErrorV1::new(ErrorCodeV1::Malformed, "truncated packet bytes"))?;
        self.pos = end;
        Ok(slice)
    }

    fn take_arr<const N: usize>(&mut self) -> Result<[u8; N], SessionErrorV1> {
        let slice = self.take_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn take_u32(&mut self) -> Result<u32, SessionErrorV1> {
        Ok(u32::from_le_bytes(self.take_arr::<4>()?))
    }

    fn take_u64(&mut self) -> Result<u64, SessionErrorV1> {
        Ok(u64::from_le_bytes(self.take_arr::<8>()?))
    }

    fn take_f64(&mut self) -> Result<f64, SessionErrorV1> {
        let val = f64::from_le_bytes(self.take_arr::<8>()?);
        if !val.is_finite() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::NonFinite,
                "packet contains non-finite float",
            ));
        }
        Ok(val)
    }
}

#[derive(Clone, Debug)]
enum InternalState {
    AwaitingSelection,
    AwaitingOperands {
        selected_names: Vec<String>,
    },
    PendingEffect {
        packet: ExtractCurveControlsPacketV1,
    },
    Claimed {
        packet: ExtractCurveControlsPacketV1,
    },
    Completed,
    Cancelled,
    Failed,
    Refused,
}

/// Immutable-transition command session for `ExtractPt` curve-only control extraction.
#[derive(Clone, Debug)]
pub struct Session {
    session_id: u64,
    document_id: DocumentIdV1,
    document_revision: u64,
    current_layer: u32,
    protocol: Protocol,
    prompt: String,
    last_request_id: u64,
    next_effect_id: u64,
    last_effect_id: u64,
    state: InternalState,
}

impl Session {
    /// Create a new `ExtractPt` curve-only session using `command_core::protocol`.
    pub fn begin(
        config: SessionBeginV1,
        ctx: &Context<'_>,
    ) -> Result<(Self, StepV1), SessionErrorV1> {
        if config.schema_version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                format!("unsupported schema_version {}", config.schema_version),
            ));
        }
        if config.session_id == 0 || is_nil_id(&config.document_id) {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "session_id and document_id must be nonzero",
            ));
        }
        validate_text(ctx.model_unit, "model_unit")?;
        if ctx.model_unit.is_empty() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "model_unit must not be empty",
            ));
        }
        if ctx.selection.len() > MAX_TOTAL_RECORDS_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "selection exceeds MAX_TOTAL_RECORDS_V1",
            ));
        }
        let mut budget = ctx.model_unit.len();
        if budget > MAX_PAYLOAD_BYTES_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "model_unit exceeds MAX_PAYLOAD_BYTES_V1",
            ));
        }
        for name in ctx.selection {
            validate_text(name, "selection name")?;
            if name.is_empty() {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Malformed,
                    "selection name must not be empty",
                ));
            }
            add_budget(&mut budget, name.len(), "selection")?;
        }
        let mut protocol = Protocol::new(extract_pt_descriptor());
        if let Some(layer) = config.output_layer_override {
            protocol.set_option_value("OutputLayer", Value::Text(layer.as_str().into()));
        }
        let step = protocol.begin(ctx);
        let prompt = protocol.prompt();
        let (state, transition, message) = match step.next {
            Next::Execute => {
                let names = extract_arg_names(&protocol);
                (
                    InternalState::AwaitingOperands {
                        selected_names: names,
                    },
                    TransitionV1::Prompt,
                    step.message.unwrap_or_default(),
                )
            }
            Next::Continue => (
                InternalState::AwaitingSelection,
                TransitionV1::Prompt,
                step.message.unwrap_or_default(),
            ),
            Next::Finish | Next::Done => (
                InternalState::Cancelled,
                TransitionV1::Cancelled,
                step.message.unwrap_or_else(|| "ExtractPt cancelled".into()),
            ),
        };
        let session = Self {
            session_id: config.session_id,
            document_id: config.document_id,
            document_revision: config.document_revision,
            current_layer: config.current_layer,
            protocol,
            prompt: prompt.clone(),
            last_request_id: 1,
            next_effect_id: 1,
            last_effect_id: 0,
            state,
        };
        Ok((
            session,
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 1,
                document_revision: config.document_revision,
                transition,
                prompt,
                message,
                clear_selection: step.clear_selection,
                effect_id: None,
                effect_revision: None,
                refusal_code: None,
            },
        ))
    }

    pub fn state_kind(&self) -> SessionStateKindV1 {
        match &self.state {
            InternalState::AwaitingSelection => SessionStateKindV1::AwaitingSelection,
            InternalState::AwaitingOperands { .. } => SessionStateKindV1::AwaitingOperands,
            InternalState::PendingEffect { .. } => SessionStateKindV1::PendingEffect,
            InternalState::Claimed { .. } => SessionStateKindV1::Claimed,
            InternalState::Completed => SessionStateKindV1::Completed,
            InternalState::Cancelled => SessionStateKindV1::Cancelled,
            InternalState::Failed => SessionStateKindV1::Failed,
            InternalState::Refused => SessionStateKindV1::Refused,
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(
            self.state,
            InternalState::Completed
                | InternalState::Cancelled
                | InternalState::Failed
                | InternalState::Refused
        )
    }

    pub fn output_layer(&self) -> OutputLayerV1 {
        match self.protocol.option_value("OutputLayer") {
            Some(Value::Text(s)) if s == "Input" => OutputLayerV1::Input,
            _ => OutputLayerV1::Current,
        }
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn selected_names(&self) -> &[String] {
        match &self.state {
            InternalState::AwaitingOperands { selected_names } => selected_names,
            _ => &[],
        }
    }

    pub fn pending_packet(&self) -> Option<&ExtractCurveControlsPacketV1> {
        match &self.state {
            InternalState::PendingEffect { packet } | InternalState::Claimed { packet } => {
                Some(packet)
            }
            _ => None,
        }
    }

    fn admit_request(
        &self,
        schema_version: u32,
        request_id: u64,
        revision: u64,
    ) -> Result<(), SessionErrorV1> {
        if schema_version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                format!("unsupported schema_version {schema_version}"),
            ));
        }
        if self.is_closed() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Closed,
                "session is already closed",
            ));
        }
        if request_id == 0 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "request_id must be nonzero",
            ));
        }
        if request_id == self.last_request_id {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::DuplicateRequest,
                format!("duplicate request_id {request_id}"),
            ));
        }
        if request_id < self.last_request_id || request_id != self.last_request_id + 1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                format!(
                    "expected request_id {}, got {request_id}",
                    self.last_request_id + 1
                ),
            ));
        }
        if revision < self.document_revision {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::StaleRevision,
                format!(
                    "stale document revision {revision} < {}",
                    self.document_revision
                ),
            ));
        }
        Ok(())
    }

    /// Feed a selection/option/enter/cancel input while awaiting selection.
    pub fn feed_input(
        &self,
        input: FeedInputV1,
        ctx: &Context<'_>,
    ) -> Result<(Self, StepV1), SessionErrorV1> {
        self.admit_request(
            input.schema_version,
            input.request_id,
            input.document_revision,
        )?;
        if matches!(
            self.state,
            InternalState::PendingEffect { .. } | InternalState::Claimed { .. }
        ) {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Busy,
                "an effect packet is pending acknowledgement",
            ));
        }
        if !matches!(self.state, InternalState::AwaitingSelection) {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Busy,
                "session is awaiting resolved operands for confirmed selection",
            ));
        }
        validate_text(ctx.model_unit, "model_unit")?;
        if ctx.model_unit.is_empty() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                "model_unit must not be empty",
            ));
        }
        if ctx.selection.len() > MAX_TOTAL_RECORDS_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "selection exceeds MAX_TOTAL_RECORDS_V1",
            ));
        }
        let mut budget = ctx.model_unit.len();
        if budget > MAX_PAYLOAD_BYTES_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "model_unit exceeds MAX_PAYLOAD_BYTES_V1",
            ));
        }
        for name in ctx.selection {
            validate_text(name, "selection name")?;
            if name.is_empty() {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Malformed,
                    "selection name must not be empty",
                ));
            }
            add_budget(&mut budget, name.len(), "selection")?;
        }
        let mut next = self.clone();
        next.last_request_id = input.request_id;
        next.document_revision = input.document_revision;

        match input.kind {
            FeedInputKindV1::Cancel => {
                next.state = InternalState::Cancelled;
                next.prompt = String::new();
                Ok((
                    next,
                    StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        request_id: input.request_id,
                        document_revision: input.document_revision,
                        transition: TransitionV1::Cancelled,
                        prompt: String::new(),
                        message: "ExtractPt cancelled".into(),
                        clear_selection: false,
                        effect_id: None,
                        effect_revision: None,
                        refusal_code: None,
                    },
                ))
            }
            FeedInputKindV1::UnknownNames(unknown) => {
                if unknown.len() > MAX_TOTAL_RECORDS_V1 {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        "unknown names exceed limit",
                    ));
                }
                let mut u_budget = 0usize;
                for name in &unknown {
                    validate_text(name, "unknown name")?;
                    add_budget(&mut u_budget, name.len(), "unknown names")?;
                }
                let msg = format_unknown_names(&unknown);
                let prompt = next.prompt.clone();
                Ok((
                    next,
                    StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        request_id: input.request_id,
                        document_revision: input.document_revision,
                        transition: TransitionV1::Prompt,
                        prompt,
                        message: msg,
                        clear_selection: false,
                        effect_id: None,
                        effect_revision: None,
                        refusal_code: None,
                    },
                ))
            }
            FeedInputKindV1::Enter | FeedInputKindV1::Text(_) => {
                let line = match &input.kind {
                    FeedInputKindV1::Enter => "",
                    FeedInputKindV1::Text(t) => {
                        validate_text(t, "input text")?;
                        t.as_str()
                    }
                    _ => "",
                };
                let stripped = strip(line);
                if !stripped.is_empty()
                    && !next.protocol.has_pending_option()
                    && !next.protocol.matches_option(line, ctx)
                {
                    let pending = next.protocol.pending_multi();
                    if pending.len() >= MAX_TOTAL_RECORDS_V1 {
                        return Err(SessionErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            "accumulated selection exceeds MAX_TOTAL_RECORDS_V1",
                        ));
                    }
                    let mut retained_bytes: usize = 0;
                    for s in pending {
                        add_budget(&mut retained_bytes, s.len(), "accumulated selection")?;
                    }
                    add_budget(&mut retained_bytes, stripped.len(), "accumulated selection")?;
                }
                let step = next.protocol.feed_text(line, ctx);
                let prompt = bound_text_bytes(next.protocol.prompt());
                next.prompt = prompt.clone();
                let (next_state, transition, message) = match step.next {
                    Next::Continue => (
                        InternalState::AwaitingSelection,
                        TransitionV1::Prompt,
                        bound_text_bytes(step.message.unwrap_or_default()),
                    ),
                    Next::Finish | Next::Done => (
                        InternalState::Cancelled,
                        TransitionV1::Cancelled,
                        bound_text_bytes(
                            step.message.unwrap_or_else(|| "ExtractPt cancelled".into()),
                        ),
                    ),
                    Next::Execute => {
                        let names = extract_arg_names(&next.protocol);
                        (
                            InternalState::AwaitingOperands {
                                selected_names: names,
                            },
                            TransitionV1::Prompt,
                            bound_text_bytes(step.message.unwrap_or_default()),
                        )
                    }
                };
                next.state = next_state;
                Ok((
                    next,
                    StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        request_id: input.request_id,
                        document_revision: input.document_revision,
                        transition,
                        prompt,
                        message,
                        clear_selection: step.clear_selection,
                        effect_id: None,
                        effect_revision: None,
                        refusal_code: None,
                    },
                ))
            }
        }
    }

    /// Feed resolved authoritative curve control-net records for the confirmed
    /// name-based selection, validating every operand before planning the batch packet.
    ///
    /// Confirmed selections follow the command-line protocol (name-based), and
    /// each resolved operand binds its exact `(object_id, revision)` snapshot into
    /// the emitted packet for consumer preflight/commit verification.
    ///
    /// Envelope/bounds/non-finite/correlation errors return `Err(SessionErrorV1)`
    /// without mutating session state. Semantic operand refusals (`Solid`, `Brep`,
    /// `Mesh`, `Point`, `DisplayProxyOnly`, missing authoritative control-net
    /// capability, missing final input, or non-positive weight) transition cleanly
    /// to `Refused` with zero planned points and zero packet allocation.
    pub fn feed_operands(&self, batch: OperandBatchV1) -> Result<(Self, StepV1), SessionErrorV1> {
        self.feed_operands_inner(batch, None)
    }

    fn feed_operands_inner(
        &self,
        batch: OperandBatchV1,
        empty_controls_override: Option<&[bool]>,
    ) -> Result<(Self, StepV1), SessionErrorV1> {
        self.admit_request(
            batch.schema_version,
            batch.request_id,
            batch.document_revision,
        )?;
        if matches!(
            self.state,
            InternalState::PendingEffect { .. } | InternalState::Claimed { .. }
        ) {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Busy,
                "an effect packet is already pending",
            ));
        }
        let expected_names = match &self.state {
            InternalState::AwaitingOperands { selected_names } => selected_names.as_slice(),
            InternalState::AwaitingSelection => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    "selection must be confirmed before feeding operands",
                ))
            }
            _ => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Closed,
                    "session cannot accept operands in this state",
                ))
            }
        };
        if batch.operands.len() > MAX_TOTAL_RECORDS_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "operands exceed MAX_TOTAL_RECORDS_V1",
            ));
        }
        // Pass 1: aggregate payload budget, identity/name matching, and semantic
        // refusals BEFORE inspecting any curve control coordinates or planning points.
        let mut payload_budget = 0usize;
        for (op_idx, op) in batch.operands.iter().enumerate() {
            match op {
                OperandFactV1::Curve(curve) => {
                    validate_text(&curve.name, "operand name")?;
                    if curve.name.is_empty() || is_nil_id(&curve.object_id) {
                        return Err(SessionErrorV1::new(
                            ErrorCodeV1::Malformed,
                            "curve operand requires non-empty name and nonzero object_id",
                        ));
                    }
                    add_budget(&mut payload_budget, curve.name.len(), "operand names")?;
                    if !curve.has_master || curve.has_authoritative_control_net {
                        if curve.controls.len() > MAX_PLANNED_OUTPUTS_V1 {
                            return Err(SessionErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                "curve controls exceed MAX_PLANNED_OUTPUTS_V1",
                            ));
                        }
                        if curve.knots.len() > MAX_TOTAL_RECORDS_V1 {
                            return Err(SessionErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                "curve knots exceed MAX_TOTAL_RECORDS_V1",
                            ));
                        }
                        let ctrl_bytes = curve
                            .controls
                            .len()
                            .checked_mul(std::mem::size_of::<[f64; 4]>())
                            .ok_or_else(|| {
                                SessionErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    "curve control byte size overflow",
                                )
                            })?;
                        let knot_bytes = curve
                            .knots
                            .len()
                            .checked_mul(std::mem::size_of::<f64>())
                            .ok_or_else(|| {
                                SessionErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    "curve knot byte size overflow",
                                )
                            })?;
                        add_budget(&mut payload_budget, ctrl_bytes, "curve controls")?;
                        add_budget(&mut payload_budget, knot_bytes, "curve knots")?;
                    }
                    if let Some(expected_name) = expected_names.get(op_idx) {
                        if !expected_name.eq_ignore_ascii_case(&curve.name) {
                            return Err(SessionErrorV1::new(
                                ErrorCodeV1::Malformed,
                                format!(
                                    "operand {op_idx} name '{}' does not match confirmed selection '{}'",
                                    curve.name, expected_name
                                ),
                            ));
                        }
                    }
                }
                OperandFactV1::RefusedObject {
                    object_id, name, ..
                } => {
                    validate_text(name, "operand name")?;
                    if name.is_empty() || is_nil_id(object_id) {
                        return Err(SessionErrorV1::new(
                            ErrorCodeV1::Malformed,
                            "refused operand requires non-empty name and nonzero object_id",
                        ));
                    }
                    add_budget(&mut payload_budget, name.len(), "operand names")?;
                    if let Some(expected_name) = expected_names.get(op_idx) {
                        if !expected_name.eq_ignore_ascii_case(name) {
                            return Err(SessionErrorV1::new(
                                ErrorCodeV1::Malformed,
                                format!(
                                    "operand {op_idx} name '{name}' does not match confirmed selection '{expected_name}'"
                                ),
                            ));
                        }
                    }
                }
                OperandFactV1::MissingFinalInput { name } => {
                    validate_text(name, "missing operand name")?;
                    add_budget(&mut payload_budget, name.len(), "operand names")?;
                    if !name.is_empty() {
                        if let Some(expected_name) = expected_names.get(op_idx) {
                            if !expected_name.eq_ignore_ascii_case(name) {
                                return Err(SessionErrorV1::new(
                                    ErrorCodeV1::Malformed,
                                    format!(
                                        "operand {op_idx} name '{name}' does not match confirmed selection '{expected_name}'"
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }

        if batch.operands.len() > expected_names.len() {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::Malformed,
                format!(
                    "operand count {} exceeds confirmed selection count {}",
                    batch.operands.len(),
                    expected_names.len()
                ),
            ));
        }
        if batch.operands.is_empty() || batch.operands.len() < expected_names.len() {
            return Ok(self.refuse_batch(
                batch.request_id,
                batch.document_revision,
                ErrorCodeV1::MissingFinalInput,
                "ExtractPt (curve-only): missing final input operand; batch refused before any point allocation".into(),
            ));
        }

        for (op_idx, op) in batch.operands.iter().enumerate() {
            match op {
                OperandFactV1::MissingFinalInput { name } => {
                    let label = if name.is_empty() {
                        String::from("<unnamed>")
                    } else {
                        bounded_label(name, MAX_TEXT_BYTES_V1 - 256)
                    };
                    return Ok(self.refuse_batch(
                        batch.request_id,
                        batch.document_revision,
                        ErrorCodeV1::MissingFinalInput,
                        format!(
                            "ExtractPt (curve-only): missing final input '{label}'; batch refused before any point allocation"
                        ),
                    ));
                }
                OperandFactV1::RefusedObject { name, kind, .. } => {
                    let label = bounded_label(name, MAX_TEXT_BYTES_V1 - 256);
                    let kind_label = kind.label();
                    return Ok(self.refuse_batch(
                        batch.request_id,
                        batch.document_revision,
                        ErrorCodeV1::UnsupportedObjectKind,
                        format!(
                            "ExtractPt (curve-only): '{label}' ({kind_label}) is not supported by curve-only extraction; zero points allocated"
                        ),
                    ));
                }
                OperandFactV1::Curve(curve) => {
                    if curve.has_master && !curve.has_authoritative_control_net {
                        let label = bounded_label(&curve.name, MAX_TEXT_BYTES_V1 - 256);
                        return Ok(self.refuse_batch(
                            batch.request_id,
                            batch.document_revision,
                            ErrorCodeV1::MissingControlNetCapability,
                            format!(
                                "ExtractPt (curve-only): '{label}' is a master-bearing curve without authoritative control-net capability (DisplayProxyOnly is never inspected)"
                            ),
                        ));
                    }
                    let controls_empty = empty_controls_override
                        .and_then(|flags| flags.get(op_idx).copied())
                        .unwrap_or(curve.controls.is_empty() || curve.degree == 0);
                    if controls_empty {
                        let label = bounded_label(&curve.name, MAX_TEXT_BYTES_V1 - 256);
                        return Ok(self.refuse_batch(
                            batch.request_id,
                            batch.document_revision,
                            ErrorCodeV1::MissingFinalInput,
                            format!(
                                "ExtractPt (curve-only): '{label}' has no authoritative control points; batch refused before allocation"
                            ),
                        ));
                    }
                }
            }
        }

        // Pass 2: validate exact finite controls/knots and plan point batch.
        let mut ordered_inputs = Vec::with_capacity(batch.operands.len());
        let mut planned_points = Vec::new();
        let output_layer = self.output_layer();
        let effective_current_layer = batch.current_layer;

        for op in &batch.operands {
            let OperandFactV1::Curve(curve) = op else {
                continue;
            };
            for &k in &curve.knots {
                if !k.is_finite() {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        format!(
                            "ExtractPt (curve-only): '{}' knot is non-finite",
                            curve.name
                        ),
                    ));
                }
            }
            let next_total = planned_points
                .len()
                .checked_add(curve.controls.len())
                .ok_or_else(|| {
                    SessionErrorV1::new(ErrorCodeV1::LimitExceeded, "total planned points overflow")
                })?;
            if next_total > MAX_PLANNED_OUTPUTS_V1 {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    "total planned points exceed MAX_PLANNED_OUTPUTS_V1",
                ));
            }
            let layer_index = match output_layer {
                OutputLayerV1::Input => curve.source_layer,
                OutputLayerV1::Current => effective_current_layer,
            };
            ordered_inputs.push(SourceCurveSummaryV1 {
                object_id: curve.object_id,
                revision: curve.revision,
                source_layer: curve.source_layer,
                curve_kind: curve.curve_kind,
                degree: curve.degree,
                point_count: curve.controls.len() as u32,
                is_rational: curve.is_rational,
            });
            for (ctrl_idx, &raw) in curve.controls.iter().enumerate() {
                let position = match dehomogenize_control_point(
                    raw,
                    curve.coord_kind,
                    &curve.name,
                    ctrl_idx,
                ) {
                    Ok(pos) => pos,
                    Err(err) => {
                        if err.code == ErrorCodeV1::InvalidControlWeight {
                            return Ok(self.refuse_batch(
                                batch.request_id,
                                batch.document_revision,
                                ErrorCodeV1::InvalidControlWeight,
                                err.diagnostic,
                            ));
                        }
                        return Err(err);
                    }
                };
                planned_points.push(PlannedPointV1 {
                    source_object_id: curve.object_id,
                    source_revision: curve.revision,
                    control_index: ctrl_idx as u32,
                    layer_index,
                    position,
                });
            }
        }

        let packet_size = wire_size_for_counts(ordered_inputs.len(), planned_points.len())
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                SessionErrorV1::new(ErrorCodeV1::LimitExceeded, "packet size overflow")
            })?;
        if packet_size as usize > MAX_PAYLOAD_BYTES_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                "packet size exceeds MAX_PAYLOAD_BYTES_V1",
            ));
        }

        let effect_id = self.next_effect_id;
        let next_effect_id = effect_id.checked_add(1).ok_or_else(|| {
            SessionErrorV1::new(ErrorCodeV1::LimitExceeded, "effect_id exhausted")
        })?;
        let packet = ExtractCurveControlsPacketV1 {
            version: SCHEMA_VERSION_V1,
            packet_size,
            family: PACKET_FAMILY_EXTRACT_CURVE_CONTROLS_V1,
            operation: PACKET_OP_CREATE_CONTROL_POINTS_V1,
            reserved: 0,
            document_id: self.document_id,
            document_revision: batch.document_revision,
            session_id: self.session_id,
            request_id: batch.request_id,
            effect_id,
            output_layer,
            current_layer: effective_current_layer,
            ordered_inputs,
            planned_points,
        };
        packet.validate()?;

        let mut next = self.clone();
        next.current_layer = effective_current_layer;
        next.last_request_id = batch.request_id;
        next.document_revision = batch.document_revision;
        next.next_effect_id = next_effect_id;
        next.state = InternalState::PendingEffect { packet };
        next.prompt = String::new();

        Ok((
            next,
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: batch.request_id,
                document_revision: batch.document_revision,
                transition: TransitionV1::Effect,
                prompt: String::new(),
                message: String::new(),
                clear_selection: false,
                effect_id: Some(effect_id),
                effect_revision: Some(batch.document_revision),
                refusal_code: None,
            },
        ))
    }

    fn refuse_batch(
        &self,
        request_id: u64,
        document_revision: u64,
        code: ErrorCodeV1,
        message: String,
    ) -> (Self, StepV1) {
        let message = bound_text_bytes(message);
        let mut next = self.clone();
        next.last_request_id = request_id;
        next.document_revision = document_revision;
        next.state = InternalState::Refused;
        next.prompt = String::new();
        (
            next,
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id,
                document_revision,
                transition: TransitionV1::Refused,
                prompt: String::new(),
                message,
                clear_selection: false,
                effect_id: None,
                effect_revision: None,
                refusal_code: Some(code),
            },
        )
    }

    /// Claim the pending packet exactly once at the matching request, effect, and revision.
    ///
    /// `Session` uses immutable state transitions: callers must adopt and publish the
    /// returned successor `Self` (as the C-ABI registry does under its lock) to enforce
    /// single-claim semantics across subsequent calls.
    pub fn claim(
        &self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<(Self, ExtractCurveControlsPacketV1), SessionErrorV1> {
        match &self.state {
            InternalState::PendingEffect { packet } => {
                if effect_id != packet.effect_id || request_id != packet.request_id {
                    return Err(if effect_id != 0 && effect_id < packet.effect_id {
                        SessionErrorV1::new(ErrorCodeV1::DuplicateRequest, "effect already handled")
                    } else {
                        SessionErrorV1::new(ErrorCodeV1::StaleRevision, "stale request or effect")
                    });
                }
                if document_revision != packet.document_revision {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        format!(
                            "claim revision {document_revision} != packet revision {}",
                            packet.document_revision
                        ),
                    ));
                }
                let mut next = self.clone();
                next.state = InternalState::Claimed {
                    packet: packet.clone(),
                };
                Ok((next, packet.clone()))
            }
            InternalState::Claimed { packet } => {
                if effect_id == packet.effect_id {
                    Err(SessionErrorV1::new(
                        ErrorCodeV1::DuplicateRequest,
                        "effect packet already claimed",
                    ))
                } else {
                    Err(SessionErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        "stale effect_id",
                    ))
                }
            }
            _ if effect_id != 0 && effect_id <= self.last_effect_id => Err(SessionErrorV1::new(
                ErrorCodeV1::DuplicateRequest,
                "effect already resolved",
            )),
            _ if self.is_closed() => Err(SessionErrorV1::new(
                ErrorCodeV1::Closed,
                "session is closed",
            )),
            _ => Err(SessionErrorV1::new(
                ErrorCodeV1::StaleRevision,
                "no pending effect packet to claim",
            )),
        }
    }

    /// Serialize the pending/claimed packet without advancing state, allocating twice, or consuming it.
    pub fn serialize_packet(
        &self,
        request_id: u64,
        effect_id: u64,
    ) -> Result<Vec<u8>, SessionErrorV1> {
        let packet = match &self.state {
            InternalState::PendingEffect { packet } | InternalState::Claimed { packet } => packet,
            _ if effect_id != 0 && effect_id <= self.last_effect_id => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    "effect already resolved",
                ))
            }
            _ if self.is_closed() => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Closed,
                    "session is closed",
                ))
            }
            _ => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    "no pending or claimed effect packet",
                ))
            }
        };
        if request_id != packet.request_id || effect_id != packet.effect_id {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::StaleRevision,
                "request_id or effect_id does not match active packet",
            ));
        }
        packet.encode_bytes()
    }

    /// Acknowledge `APPLIED`, `FAILED`, or `CANCELLED` from the exact consumer.
    pub fn resolve(&self, ack: EffectAckV1) -> Result<(Self, StepV1), SessionErrorV1> {
        if ack.schema_version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                format!("unsupported schema_version {}", ack.schema_version),
            ));
        }
        let packet = match &self.state {
            InternalState::PendingEffect { packet } | InternalState::Claimed { packet } => packet,
            _ if ack.effect_id != 0 && ack.effect_id <= self.last_effect_id => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    "effect already resolved",
                ))
            }
            _ if self.is_closed() => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::Closed,
                    "session is closed",
                ))
            }
            _ => {
                return Err(SessionErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    "no pending effect to resolve",
                ))
            }
        };
        if ack.effect_id != 0 && ack.effect_id < packet.effect_id {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::DuplicateRequest,
                "stale duplicate effect acknowledgement",
            ));
        }
        if ack.effect_id != packet.effect_id || ack.request_id != packet.request_id {
            return Err(SessionErrorV1::new(
                ErrorCodeV1::StaleRevision,
                "acknowledgement request_id/effect_id does not match active packet",
            ));
        }
        let mut next = self.clone();
        next.last_effect_id = packet.effect_id;
        next.prompt = String::new();

        let (transition, next_rev, message, new_state) = match ack.outcome {
            EffectOutcomeV1::Applied { revision, message } => {
                validate_text(&message, "applied message")?;
                if revision <= packet.document_revision {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::Malformed,
                        "APPLIED outcome must advance document_revision",
                    ));
                }
                let final_msg = if message.is_empty() {
                    format!(
                        "ExtractPt: created {} point object(s) for {} object(s)",
                        packet.planned_points.len(),
                        packet.ordered_inputs.len()
                    )
                } else {
                    message
                };
                (
                    TransitionV1::Done,
                    revision,
                    final_msg,
                    InternalState::Completed,
                )
            }
            EffectOutcomeV1::Failed { revision, reason } => {
                validate_text(&reason, "failure reason")?;
                if revision != packet.document_revision {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::Malformed,
                        "FAILED outcome must preserve base document_revision",
                    ));
                }
                let final_msg = if reason.is_empty() {
                    "ExtractPt: failed; nothing was changed".into()
                } else {
                    reason
                };
                (
                    TransitionV1::Failed,
                    revision,
                    final_msg,
                    InternalState::Failed,
                )
            }
            EffectOutcomeV1::Cancelled { revision } => {
                if revision != packet.document_revision {
                    return Err(SessionErrorV1::new(
                        ErrorCodeV1::Malformed,
                        "CANCELLED outcome must preserve base document_revision",
                    ));
                }
                (
                    TransitionV1::Cancelled,
                    revision,
                    "ExtractPt cancelled".into(),
                    InternalState::Cancelled,
                )
            }
        };
        next.document_revision = next_rev;
        next.state = new_state;
        Ok((
            next,
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: ack.request_id,
                document_revision: next_rev,
                transition,
                prompt: String::new(),
                message,
                clear_selection: false,
                effect_id: Some(packet.effect_id),
                effect_revision: Some(packet.document_revision),
                refusal_code: None,
            },
        ))
    }
}

fn extract_arg_names(protocol: &Protocol) -> Vec<String> {
    match protocol.args.first() {
        Some(Arg::Names(names)) => names.clone(),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Concrete exact-consumer contract: preflight, rollback, and atomicity
// ---------------------------------------------------------------------------

/// Concrete consumer boundary implemented by the exact SDK/host document target.
///
/// Implementations must ensure:
/// - `allocate_point` leaves zero surviving point in the document when returning `Err`
///   (any partial insertion must be cleaned up before `Err` is returned).
/// - `commit_batch_revision` atomically revalidates `expected_inputs` (IDs + revisions)
///   and the destination layers of `created_ids`, and either publishes the entire batch
///   and advances the revision (`Ok`) or leaves the revision and observer-visible state
///   unchanged (`Err`).
pub trait PointBatchTargetV1 {
    fn document_id(&self) -> DocumentIdV1;
    fn document_revision(&self) -> u64;
    fn verify_source_curve(
        &self,
        object_id: ObjectIdV1,
        expected_revision: u64,
    ) -> Result<(), String>;
    fn layer_exists(&self, layer_index: u32) -> bool;
    fn preflight_point(&self, position: [f64; 3], layer_index: u32) -> Result<(), String>;
    fn allocate_point(
        &mut self,
        position: [f64; 3],
        layer_index: u32,
    ) -> Result<ObjectIdV1, String>;
    fn rollback_allocated_point(&mut self, id: ObjectIdV1) -> Result<(), String>;
    fn commit_batch_revision(
        &mut self,
        expected_inputs: &[SourceCurveSummaryV1],
        created_ids: &[ObjectIdV1],
    ) -> Result<u64, String>;
}

/// Successful consumer execution report used for `EffectOutcomeV1::Applied`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsumerOutcomeV1 {
    pub new_revision: u64,
    pub created_ids: Vec<ObjectIdV1>,
    pub message: String,
}

/// Consumer failure report tracking packet base revision, observed target revision,
/// and any surviving IDs / rollback errors if cleanup was incomplete.
///
/// Any future SDK consumer adapter MUST check `rollback_complete()` before emitting a
/// normal `EffectOutcomeV1::Failed` acknowledgment; when `unrolled_ids` is non-empty,
/// the adapter must preserve the surviving IDs and block command replay until document
/// reconciliation completes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsumerFailureV1 {
    pub reason: String,
    /// The packet's base revision (to pass in `EffectOutcomeV1::Failed`).
    pub base_revision: u64,
    /// The live document revision observed on `target` at failure time.
    pub observed_target_revision: u64,
    pub rolled_back_count: usize,
    /// IDs allocated by this action whose rollback failed (non-empty means incomplete cleanup).
    pub unrolled_ids: Vec<ObjectIdV1>,
    /// Errors encountered while rolling back `unrolled_ids`.
    pub rollback_errors: Vec<String>,
}

impl ConsumerFailureV1 {
    pub fn rollback_complete(&self) -> bool {
        self.unrolled_ids.is_empty() && self.rollback_errors.is_empty()
    }
}

fn rollback_allocated<T: PointBatchTargetV1>(
    target: &mut T,
    allocated: &[ObjectIdV1],
) -> (usize, Vec<ObjectIdV1>, Vec<String>) {
    let mut rolled_back = 0usize;
    let mut unrolled_ids = Vec::new();
    let mut rollback_errors = Vec::new();
    for id in allocated.iter().rev() {
        match target.rollback_allocated_point(*id) {
            Ok(()) => rolled_back += 1,
            Err(err) => {
                unrolled_ids.push(*id);
                rollback_errors.push(err);
            }
        }
    }
    (rolled_back, unrolled_ids, rollback_errors)
}

/// Preflight and atomically apply `packet` against `target`.
///
/// Revalidates stable source object IDs and revisions before any allocation,
/// preflights all layers and points, allocates fresh output IDs, and rolls back
/// only this action's own allocations if any allocation (including the final one)
/// or commit fails—without reverting unrelated observer edits.
pub fn execute_packet_with_target<T: PointBatchTargetV1>(
    packet: &ExtractCurveControlsPacketV1,
    target: &mut T,
) -> Result<ConsumerOutcomeV1, ConsumerFailureV1> {
    let observed_rev = target.document_revision();
    let pkt_rev = packet.document_revision;
    if let Err(err) = packet.validate() {
        return Err(ConsumerFailureV1 {
            reason: err.diagnostic,
            base_revision: pkt_rev,
            observed_target_revision: observed_rev,
            rolled_back_count: 0,
            unrolled_ids: Vec::new(),
            rollback_errors: Vec::new(),
        });
    }
    if target.document_id() != packet.document_id {
        return Err(ConsumerFailureV1 {
            reason: "ExtractPt: target document_id does not match packet".into(),
            base_revision: pkt_rev,
            observed_target_revision: observed_rev,
            rolled_back_count: 0,
            unrolled_ids: Vec::new(),
            rollback_errors: Vec::new(),
        });
    }
    if observed_rev != pkt_rev {
        return Err(ConsumerFailureV1 {
            reason: format!(
                "ExtractPt: stale document revision {observed_rev} != packet revision {pkt_rev}"
            ),
            base_revision: pkt_rev,
            observed_target_revision: observed_rev,
            rolled_back_count: 0,
            unrolled_ids: Vec::new(),
            rollback_errors: Vec::new(),
        });
    }
    // Preflight all source curves and planned outputs before any allocation.
    for input in &packet.ordered_inputs {
        if let Err(reason) = target.verify_source_curve(input.object_id, input.revision) {
            return Err(ConsumerFailureV1 {
                reason,
                base_revision: pkt_rev,
                observed_target_revision: target.document_revision(),
                rolled_back_count: 0,
                unrolled_ids: Vec::new(),
                rollback_errors: Vec::new(),
            });
        }
    }
    for pt in &packet.planned_points {
        if !target.layer_exists(pt.layer_index) {
            return Err(ConsumerFailureV1 {
                reason: format!("ExtractPt: target layer {} does not exist", pt.layer_index),
                base_revision: pkt_rev,
                observed_target_revision: target.document_revision(),
                rolled_back_count: 0,
                unrolled_ids: Vec::new(),
                rollback_errors: Vec::new(),
            });
        }
        if let Err(reason) = target.preflight_point(pt.position, pt.layer_index) {
            return Err(ConsumerFailureV1 {
                reason,
                base_revision: pkt_rev,
                observed_target_revision: target.document_revision(),
                rolled_back_count: 0,
                unrolled_ids: Vec::new(),
                rollback_errors: Vec::new(),
            });
        }
    }

    let mut allocated = Vec::with_capacity(packet.planned_points.len());
    for pt in &packet.planned_points {
        match target.allocate_point(pt.position, pt.layer_index) {
            Ok(id) => allocated.push(id),
            Err(reason) => {
                let (rolled_back_count, unrolled_ids, rollback_errors) =
                    rollback_allocated(target, &allocated);
                return Err(ConsumerFailureV1 {
                    reason,
                    base_revision: pkt_rev,
                    observed_target_revision: target.document_revision(),
                    rolled_back_count,
                    unrolled_ids,
                    rollback_errors,
                });
            }
        }
    }

    match target.commit_batch_revision(&packet.ordered_inputs, &allocated) {
        Ok(new_revision) => Ok(ConsumerOutcomeV1 {
            new_revision,
            created_ids: allocated,
            message: format!(
                "ExtractPt: created {} point object(s) for {} object(s)",
                packet.planned_points.len(),
                packet.ordered_inputs.len()
            ),
        }),
        Err(reason) => {
            let (rolled_back_count, unrolled_ids, rollback_errors) =
                rollback_allocated(target, &allocated);
            Err(ConsumerFailureV1 {
                reason,
                base_revision: pkt_rev,
                observed_target_revision: target.document_revision(),
                rolled_back_count,
                unrolled_ids,
                rollback_errors,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Family-local C-ABI structs & sound raw-pointer functions (offline; no #[no_mangle])
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionHandleV1 {
    pub slot: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CTextRefV1 {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CSessionConfigV1 {
    pub version: u32,
    pub size: u32,
    pub session_id: u64,
    pub document_id: [u8; 16],
    pub document_revision: u64,
    pub current_layer: u32,
    pub has_output_layer_override: u32,
    pub output_layer_override: u32,
    pub reserved: u32,
    pub model_unit: *const u8,
    pub model_unit_len: usize,
    pub selection: *const CTextRefV1,
    pub selection_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CReplyBuffersV1 {
    pub version: u32,
    pub size: u32,
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub reserved: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CReplyV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub flags: u32,
    pub effect_id: u64,
    pub effect_revision: u64,
    pub prompt_len: usize,
    pub message_len: usize,
    pub refusal_code: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CInputV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub kind: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
    pub model_unit: *const u8,
    pub model_unit_len: usize,
    pub selection: *const CTextRefV1,
    pub selection_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct COperandV1 {
    pub version: u32,
    pub size: u32,
    pub object_id: [u8; 16],
    pub revision: u64,
    pub object_kind: u32,
    pub curve_kind: u32,
    pub source_layer: u32,
    pub degree: u32,
    pub is_rational: u32,
    pub has_master: u32,
    pub has_authoritative_control_net: u32,
    pub coord_kind: u32,
    pub is_missing_final: u32,
    pub reserved: u32,
    pub name: *const u8,
    pub name_len: usize,
    pub controls: *const [f64; 4],
    pub control_count: usize,
    pub knots: *const f64,
    pub knot_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct COperandBatchV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub current_layer: u32,
    pub reserved: u32,
    pub operands: *const COperandV1,
    pub operand_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CClaimRequestV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub reserved: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CPacketHeaderV1 {
    pub version: u32,
    pub size: u32,
    pub family: u32,
    pub operation: u32,
    pub reserved: u32,
    pub _pad: u32,
    pub document_id: [u8; 16],
    pub document_revision: u64,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub output_layer: u32,
    pub current_layer: u32,
    pub input_count: u32,
    pub point_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CSourceInputV1 {
    pub object_id: [u8; 16],
    pub revision: u64,
    pub source_layer: u32,
    pub curve_kind: u32,
    pub degree: u32,
    pub point_count: u32,
    pub is_rational: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlannedPointV1 {
    pub source_object_id: [u8; 16],
    pub source_revision: u64,
    pub control_index: u32,
    pub layer_index: u32,
    pub position: [f64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CEffectResultV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub outcome: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
}

struct RegistryEntry {
    generation: u32,
    session: Session,
}

struct SessionRegistry {
    next_generation: u32,
    slots: Vec<Option<RegistryEntry>>,
}

static REGISTRY: Mutex<SessionRegistry> = Mutex::new(SessionRegistry {
    next_generation: 1,
    slots: Vec::new(),
});

impl SessionRegistry {
    fn get_mut(&mut self, handle: SessionHandleV1) -> Option<&mut RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

fn guarded_c<T: Copy>(fallback: T, f: impl FnOnce(&mut SessionRegistry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match REGISTRY.lock() {
        Ok(mut guard) => f(&mut guard),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

fn raw_span_is_valid<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn byte_range<T>(ptr: *const T, count: usize) -> Result<Option<(usize, usize)>, i32> {
    if count == 0 {
        return Ok(None);
    }
    if !raw_span_is_valid(ptr, count) {
        return Err(MALFORMED);
    }
    let bytes = count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(MALFORMED)?;
    let start = ptr as usize;
    let end = start.checked_add(bytes).ok_or(MALFORMED)?;
    Ok(Some((start, end)))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

fn check_output_overlaps(
    writable: &[Option<(usize, usize)>],
    inputs: &[Option<(usize, usize)>],
) -> bool {
    for (i, &wi) in writable.iter().enumerate() {
        for &wj in writable.iter().skip(i + 1) {
            if ranges_overlap(wi, wj) {
                return true;
            }
        }
        for &inp in inputs {
            if ranges_overlap(wi, inp) {
                return true;
            }
        }
    }
    false
}

fn any_overlap(ranges: &[Option<(usize, usize)>]) -> bool {
    for (i, &ri) in ranges.iter().enumerate() {
        for &rj in ranges.iter().skip(i + 1) {
            if ranges_overlap(ri, rj) {
                return true;
            }
        }
    }
    false
}

/// Read an aligned, version=1, size-tagged C input record without forming a `&T`
/// before verifying null, alignment, size, and version.
unsafe fn read_versioned_struct<T: Copy>(ptr: *const T) -> Result<T, i32> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return Err(MALFORMED);
    }
    if (ptr as usize)
        .checked_add(std::mem::size_of::<T>())
        .is_none()
    {
        return Err(MALFORMED);
    }
    let version = unsafe { std::ptr::read_unaligned(ptr.cast::<u32>()) };
    let size = unsafe { std::ptr::read_unaligned(ptr.cast::<u32>().add(1)) };
    if size as usize != std::mem::size_of::<T>() {
        return Err(MALFORMED);
    }
    if version != SCHEMA_VERSION_V1 {
        return Err(VERSION_MISMATCH);
    }
    Ok(unsafe { std::ptr::read(ptr) })
}

unsafe fn read_borrowed_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    if len == 0 {
        return Ok("");
    }
    if len > MAX_TEXT_BYTES_V1 || !raw_span_is_valid(ptr, len) {
        return Err(MALFORMED);
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    match std::str::from_utf8(slice) {
        Ok(s) if !s.contains('\0') => Ok(s),
        _ => Err(MALFORMED),
    }
}

unsafe fn read_selection(
    ptr: *const CTextRefV1,
    len: usize,
    ranges: &mut Vec<Option<(usize, usize)>>,
) -> Result<Vec<String>, i32> {
    if len > MAX_TOTAL_RECORDS_V1 {
        return Err(LIMIT);
    }
    if len == 0 {
        if !ptr.is_null() {
            // Allowed only if len == 0.
        }
        return Ok(Vec::new());
    }
    let refs_range = byte_range(ptr, len)?;
    ranges.push(refs_range);
    let refs = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut out = Vec::with_capacity(len);
    let mut budget = 0usize;
    for r in refs {
        if r.len == 0 {
            return Err(MALFORMED);
        }
        let Some(next) = budget.checked_add(r.len) else {
            return Err(LIMIT);
        };
        if next > MAX_PAYLOAD_BYTES_V1 {
            return Err(LIMIT);
        }
        budget = next;
        ranges.push(byte_range(r.ptr, r.len)?);
        let text = unsafe { read_borrowed_text(r.ptr, r.len)? };
        if text.is_empty() {
            return Err(MALFORMED);
        }
        out.push(text.to_owned());
    }
    Ok(out)
}

fn validate_reply_targets(
    bufs: &CReplyBuffersV1,
    out_reply: *mut CReplyV1,
    other_ranges: &[Option<(usize, usize)>],
) -> Result<(), i32> {
    if bufs.reserved != 0 || bufs._pad != 0 {
        return Err(MALFORMED);
    }
    if (bufs.prompt.is_null() && bufs.prompt_capacity != 0)
        || (bufs.message.is_null() && bufs.message_capacity != 0)
        || bufs.prompt_capacity > MAX_PAYLOAD_BYTES_V1
        || bufs.message_capacity > MAX_PAYLOAD_BYTES_V1
    {
        return Err(MALFORMED);
    }
    let out_range = byte_range(out_reply.cast_const(), 1)?;
    let prompt_range = byte_range(bufs.prompt.cast_const(), bufs.prompt_capacity)?;
    let msg_range = byte_range(bufs.message.cast_const(), bufs.message_capacity)?;
    if check_output_overlaps(&[out_range, prompt_range, msg_range], other_ranges) {
        return Err(MALFORMED);
    }
    Ok(())
}

unsafe fn write_reply(
    bufs: &CReplyBuffersV1,
    out_reply: *mut CReplyV1,
    step: &StepV1,
) -> Result<(), i32> {
    let prompt_bytes = step.prompt.as_bytes();
    let msg_bytes = step.message.as_bytes();
    let transition = match step.transition {
        TransitionV1::Prompt => TRANSITION_PROMPT,
        TransitionV1::Effect => TRANSITION_EFFECT,
        TransitionV1::Done => TRANSITION_DONE,
        TransitionV1::Cancelled => TRANSITION_CANCELLED,
        TransitionV1::Failed => TRANSITION_FAILED,
        TransitionV1::Refused => TRANSITION_REFUSED,
    };
    let flags = if step.clear_selection {
        REPLY_CLEAR_SELECTION
    } else {
        0
    };
    let refusal_code = step.refusal_code.map_or(0, |c| c as u32 + 1);
    let record = CReplyV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CReplyV1>() as u32,
        request_id: step.request_id,
        document_revision: step.document_revision,
        transition,
        flags,
        effect_id: step.effect_id.unwrap_or(0),
        effect_revision: step.effect_revision.unwrap_or(0),
        prompt_len: prompt_bytes.len(),
        message_len: msg_bytes.len(),
        refusal_code,
        reserved: 0,
    };
    unsafe { std::ptr::write(out_reply, record) };
    if prompt_bytes.len() > bufs.prompt_capacity || msg_bytes.len() > bufs.message_capacity {
        return Err(CAPACITY);
    }
    if !prompt_bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(prompt_bytes.as_ptr(), bufs.prompt, prompt_bytes.len());
        }
    }
    if !msg_bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(msg_bytes.as_ptr(), bufs.message, msg_bytes.len());
        }
    }
    Ok(())
}

fn packet_header(packet: &ExtractCurveControlsPacketV1) -> CPacketHeaderV1 {
    CPacketHeaderV1 {
        version: packet.version,
        size: std::mem::size_of::<CPacketHeaderV1>() as u32,
        family: packet.family,
        operation: packet.operation,
        reserved: packet.reserved,
        _pad: 0,
        document_id: packet.document_id,
        document_revision: packet.document_revision,
        session_id: packet.session_id,
        request_id: packet.request_id,
        effect_id: packet.effect_id,
        output_layer: packet.output_layer as u32,
        current_layer: packet.current_layer,
        input_count: packet.ordered_inputs.len() as u32,
        point_count: packet.planned_points.len() as u32,
    }
}

/// Create a new bounded session via C ABI.
///
/// Null, misaligned, non-zero reserved/padding, invalid version/size, and
/// overlapping output/input pointers are rejected deterministically (`MALFORMED`,
/// `VERSION_MISMATCH`, `LIMIT`) before any writes.
///
/// # Safety
/// Every non-null span that passes validation must refer to valid, non-dangling
/// backing storage for its declared length; `out_handle`, `out_reply`, and any
/// non-empty `prompt`/`message` buffers in `reply_bufs` must be writable for
/// their declared capacities.
pub unsafe extern "C" fn ecc_v1_session_create(
    config: *const CSessionConfigV1,
    reply_bufs: *const CReplyBuffersV1,
    out_handle: *mut SessionHandleV1,
    out_reply: *mut CReplyV1,
) -> i32 {
    let cfg = match unsafe { read_versioned_struct(config) } {
        Ok(c) => c,
        Err(status) => return status,
    };
    let bufs = match unsafe { read_versioned_struct(reply_bufs) } {
        Ok(b) => b,
        Err(status) => return status,
    };
    if cfg.reserved != 0 || cfg.has_output_layer_override > 1 {
        return MALFORMED;
    }
    let output_layer_override = if cfg.has_output_layer_override == 1 {
        match OutputLayerV1::from_raw(cfg.output_layer_override) {
            Some(v) => Some(v),
            None => return MALFORMED,
        }
    } else if cfg.output_layer_override != 0 {
        return MALFORMED;
    } else {
        None
    };
    if cfg.model_unit.is_null() && cfg.model_unit_len != 0 {
        return MALFORMED;
    }
    if cfg.selection.is_null() && cfg.selection_len != 0 {
        return MALFORMED;
    }
    let mut ranges = Vec::new();
    let Ok(cfg_r) = byte_range(config, 1) else {
        return MALFORMED;
    };
    let Ok(bufs_r) = byte_range(reply_bufs, 1) else {
        return MALFORMED;
    };
    let Ok(handle_r) = byte_range(out_handle.cast_const(), 1) else {
        return MALFORMED;
    };
    let Ok(unit_r) = byte_range(cfg.model_unit, cfg.model_unit_len) else {
        return MALFORMED;
    };
    ranges.push(cfg_r);
    ranges.push(bufs_r);
    ranges.push(unit_r);

    let selection = match unsafe { read_selection(cfg.selection, cfg.selection_len, &mut ranges) } {
        Ok(s) => s,
        Err(status) => return status,
    };
    let out_reply_r = match byte_range(out_reply.cast_const(), 1) {
        Ok(r) => r,
        Err(status) => return status,
    };
    if let Err(status) = validate_reply_targets(&bufs, out_reply, &ranges) {
        return status;
    }
    let prompt_r_check = byte_range(bufs.prompt.cast_const(), bufs.prompt_capacity).unwrap_or(None);
    let msg_r_check = byte_range(bufs.message.cast_const(), bufs.message_capacity).unwrap_or(None);
    if check_output_overlaps(&[handle_r], &ranges)
        || check_output_overlaps(&[handle_r], &[out_reply_r, prompt_r_check, msg_r_check])
    {
        return MALFORMED;
    }
    let model_unit = if cfg.model_unit_len == 0 {
        "Millimeters"
    } else {
        match unsafe { read_borrowed_text(cfg.model_unit, cfg.model_unit_len) } {
            Ok(s) => s,
            Err(status) => return status,
        }
    };
    let ctx = Context {
        cplane: crate::protocol::CPlane::WORLD_TOP,
        model_unit,
        selection: &selection,
    };
    let begin_cfg = SessionBeginV1 {
        schema_version: cfg.version,
        session_id: cfg.session_id,
        document_id: cfg.document_id,
        document_revision: cfg.document_revision,
        current_layer: cfg.current_layer,
        output_layer_override,
    };
    let (session, step) = match Session::begin(begin_cfg, &ctx) {
        Ok(pair) => pair,
        Err(err) => return err.code.to_status(),
    };
    guarded_c(FAILED, |registry| {
        let slot = registry
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(registry.slots.len());
        if slot == MAX_SESSIONS_V1 {
            return LIMIT;
        }
        let Some(next_gen) = registry.next_generation.checked_add(1) else {
            return LIMIT;
        };
        if let Err(status) = unsafe { write_reply(&bufs, out_reply, &step) } {
            return status;
        }
        let generation = registry.next_generation;
        registry.next_generation = next_gen;
        let entry = Some(RegistryEntry {
            generation,
            session,
        });
        if let Some(slot_ref) = registry.slots.get_mut(slot) {
            *slot_ref = entry;
        } else {
            registry.slots.push(entry);
        }
        unsafe {
            std::ptr::write(
                out_handle,
                SessionHandleV1 {
                    slot: slot as u32 + 1,
                    generation,
                },
            );
        }
        OK
    })
}

/// Feed selection/option/enter/cancel input to an existing session via C ABI.
///
/// Null, misaligned, invalid version/size, and overlapping output/input pointers
/// are rejected deterministically before any writes.
///
/// # Safety
/// Every non-null span that passes validation must refer to valid, non-dangling
/// backing storage for its declared length; `out_reply` and any non-empty
/// `prompt`/`message` buffers in `reply_bufs` must be writable.
pub unsafe extern "C" fn ecc_v1_session_feed_input(
    handle: SessionHandleV1,
    input: *const CInputV1,
    reply_bufs: *const CReplyBuffersV1,
    out_reply: *mut CReplyV1,
) -> i32 {
    let inp = match unsafe { read_versioned_struct(input) } {
        Ok(i) => i,
        Err(status) => return status,
    };
    let bufs = match unsafe { read_versioned_struct(reply_bufs) } {
        Ok(b) => b,
        Err(status) => return status,
    };
    if inp.reserved != 0 {
        return MALFORMED;
    }
    if inp.selection.is_null() && inp.selection_len != 0 {
        return MALFORMED;
    }
    let mut ranges = Vec::new();
    let Ok(inp_r) = byte_range(input, 1) else {
        return MALFORMED;
    };
    let Ok(bufs_r) = byte_range(reply_bufs, 1) else {
        return MALFORMED;
    };
    let Ok(text_r) = byte_range(inp.text, inp.text_len) else {
        return MALFORMED;
    };
    let Ok(unit_r) = byte_range(inp.model_unit, inp.model_unit_len) else {
        return MALFORMED;
    };
    ranges.push(inp_r);
    ranges.push(bufs_r);
    ranges.push(text_r);
    ranges.push(unit_r);

    let selection = match unsafe { read_selection(inp.selection, inp.selection_len, &mut ranges) } {
        Ok(s) => s,
        Err(status) => return status,
    };
    if let Err(status) = validate_reply_targets(&bufs, out_reply, &ranges) {
        return status;
    }
    let model_unit = if inp.model_unit_len == 0 {
        "Millimeters"
    } else {
        match unsafe { read_borrowed_text(inp.model_unit, inp.model_unit_len) } {
            Ok(s) => s,
            Err(status) => return status,
        }
    };
    let kind = match inp.kind {
        INPUT_ENTER => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            FeedInputKindV1::Enter
        }
        INPUT_CANCEL => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            FeedInputKindV1::Cancel
        }
        INPUT_TEXT => match unsafe { read_borrowed_text(inp.text, inp.text_len) } {
            Ok(s) => FeedInputKindV1::Text(s.to_owned()),
            Err(status) => return status,
        },
        INPUT_UNKNOWN_NAMES => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            FeedInputKindV1::UnknownNames(selection.clone())
        }
        _ => return MALFORMED,
    };
    let ctx = Context {
        cplane: crate::protocol::CPlane::WORLD_TOP,
        model_unit,
        selection: &selection,
    };
    let feed_v1 = FeedInputV1 {
        schema_version: inp.version,
        request_id: inp.request_id,
        document_revision: inp.document_revision,
        kind,
    };
    guarded_c(FAILED, |registry| {
        let Some(entry) = registry.get_mut(handle) else {
            return STALE;
        };
        let (next, step) = match entry.session.feed_input(feed_v1, &ctx) {
            Ok(pair) => pair,
            Err(err) => return err.code.to_status(),
        };
        if let Err(status) = unsafe { write_reply(&bufs, out_reply, &step) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Feed resolved authoritative curve control-net records to an existing session via C ABI.
///
/// Null, misaligned, invalid version/size, and overlapping output/input pointers
/// are rejected deterministically before any writes.
///
/// # Safety
/// Every non-null operand array, control array, knot array, and name span that
/// passes validation must refer to valid, non-dangling backing storage;
/// `out_reply` and any non-empty `prompt`/`message` buffers in `reply_bufs`
/// must be writable.
pub unsafe extern "C" fn ecc_v1_session_feed_operands(
    handle: SessionHandleV1,
    batch: *const COperandBatchV1,
    reply_bufs: *const CReplyBuffersV1,
    out_reply: *mut CReplyV1,
) -> i32 {
    let hdr = match unsafe { read_versioned_struct(batch) } {
        Ok(b) => b,
        Err(status) => return status,
    };
    let bufs = match unsafe { read_versioned_struct(reply_bufs) } {
        Ok(b) => b,
        Err(status) => return status,
    };
    if hdr.reserved != 0 {
        return MALFORMED;
    }
    if hdr.operand_count > MAX_TOTAL_RECORDS_V1 {
        return LIMIT;
    }
    if hdr.operands.is_null() && hdr.operand_count != 0 {
        return MALFORMED;
    }
    let mut ranges = Vec::new();
    let Ok(hdr_r) = byte_range(batch, 1) else {
        return MALFORMED;
    };
    let Ok(bufs_r) = byte_range(reply_bufs, 1) else {
        return MALFORMED;
    };
    let Ok(ops_r) = byte_range(hdr.operands, hdr.operand_count) else {
        return MALFORMED;
    };
    ranges.push(hdr_r);
    ranges.push(bufs_r);
    ranges.push(ops_r);

    struct ParsedHeader<'a> {
        raw: COperandV1,
        name: &'a str,
        kind: ObjectKindV1,
    }

    let mut headers = Vec::with_capacity(hdr.operand_count);
    let mut is_empty_controls = Vec::with_capacity(hdr.operand_count);
    let mut payload_budget = 0usize;
    let mut has_semantic_refusal = false;

    for idx in 0..hdr.operand_count {
        let op_ptr = unsafe { hdr.operands.add(idx) };
        let op = match unsafe { read_versioned_struct(op_ptr) } {
            Ok(o) => o,
            Err(status) => return status,
        };
        if op.reserved != 0
            || op.is_rational > 1
            || op.has_master > 1
            || op.has_authoritative_control_net > 1
            || op.is_missing_final > 1
        {
            return MALFORMED;
        }
        if op.control_count > MAX_PLANNED_OUTPUTS_V1 || op.knot_count > MAX_TOTAL_RECORDS_V1 {
            return LIMIT;
        }
        let Ok(name_r) = byte_range(op.name, op.name_len) else {
            return MALFORMED;
        };
        let Ok(ctrl_r) = byte_range(op.controls, op.control_count) else {
            return MALFORMED;
        };
        let Ok(knot_r) = byte_range(op.knots, op.knot_count) else {
            return MALFORMED;
        };
        ranges.push(name_r);
        ranges.push(ctrl_r);
        ranges.push(knot_r);

        let name = match unsafe { read_borrowed_text(op.name, op.name_len) } {
            Ok(s) => s,
            Err(status) => return status,
        };
        if add_budget(&mut payload_budget, name.len(), "operand names").is_err() {
            return LIMIT;
        }
        if op.is_missing_final == 1 {
            has_semantic_refusal = true;
            is_empty_controls.push(false);
            headers.push(ParsedHeader {
                raw: op,
                name,
                kind: ObjectKindV1::Curve,
            });
            continue;
        }
        let Some(kind) = ObjectKindV1::from_raw(op.object_kind) else {
            return MALFORMED;
        };
        let missing_auth = op.has_master == 1 && op.has_authoritative_control_net == 0;
        let empty_ctrl = op.control_count == 0 || op.degree == 0;
        is_empty_controls.push(empty_ctrl);
        if kind != ObjectKindV1::Curve || missing_auth || empty_ctrl {
            has_semantic_refusal = true;
            headers.push(ParsedHeader {
                raw: op,
                name,
                kind,
            });
            continue;
        }
        let Some(ctrl_bytes) = op
            .control_count
            .checked_mul(std::mem::size_of::<[f64; 4]>())
        else {
            return LIMIT;
        };
        let Some(knot_bytes) = op.knot_count.checked_mul(std::mem::size_of::<f64>()) else {
            return LIMIT;
        };
        if add_budget(&mut payload_budget, ctrl_bytes, "curve controls").is_err()
            || add_budget(&mut payload_budget, knot_bytes, "curve knots").is_err()
        {
            return LIMIT;
        }
        headers.push(ParsedHeader {
            raw: op,
            name,
            kind,
        });
    }

    if let Err(status) = validate_reply_targets(&bufs, out_reply, &ranges) {
        return status;
    }

    let mut operands = Vec::with_capacity(headers.len());
    for h in headers {
        let op = h.raw;
        let name = h.name.to_owned();
        if op.is_missing_final == 1 {
            operands.push(OperandFactV1::MissingFinalInput { name });
            continue;
        }
        if h.kind != ObjectKindV1::Curve {
            operands.push(OperandFactV1::RefusedObject {
                object_id: op.object_id,
                revision: op.revision,
                name,
                kind: h.kind,
            });
            continue;
        }
        let Some(curve_kind) = CurveKindV1::from_raw(op.curve_kind) else {
            return MALFORMED;
        };
        let Some(coord_kind) = ControlCoordKindV1::from_raw(op.coord_kind) else {
            return MALFORMED;
        };
        let (controls, knots) = if has_semantic_refusal
            || (op.has_master == 1 && op.has_authoritative_control_net == 0)
        {
            // Skip copying curve arrays when a semantic refusal already aborts the batch
            // or authoritative capability is absent.
            (Vec::new(), Vec::new())
        } else {
            let controls = if op.control_count == 0 {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(op.controls, op.control_count) }.to_vec()
            };
            let knots = if op.knot_count == 0 {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(op.knots, op.knot_count) }.to_vec()
            };
            (controls, knots)
        };
        operands.push(OperandFactV1::Curve(AuthoritativeCurveControlNetV1 {
            object_id: op.object_id,
            revision: op.revision,
            name,
            source_layer: op.source_layer,
            curve_kind,
            degree: op.degree,
            is_rational: op.is_rational == 1,
            has_master: op.has_master == 1,
            has_authoritative_control_net: op.has_authoritative_control_net == 1,
            coord_kind,
            controls,
            knots,
        }));
    }

    let batch_v1 = OperandBatchV1 {
        schema_version: hdr.version,
        request_id: hdr.request_id,
        document_revision: hdr.document_revision,
        current_layer: hdr.current_layer,
        operands,
    };

    guarded_c(FAILED, |registry| {
        let Some(entry) = registry.get_mut(handle) else {
            return STALE;
        };
        let (next, step) = match entry
            .session
            .feed_operands_inner(batch_v1, Some(&is_empty_controls))
        {
            Ok(pair) => pair,
            Err(err) => return err.code.to_status(),
        };
        if let Err(status) = unsafe { write_reply(&bufs, out_reply, &step) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Claim the pending packet exactly once, writing `CPacketHeaderV1` into `out_header`.
///
/// Null, misaligned, invalid version/size, and overlapping `claim`/`out_header`
/// pointers are rejected deterministically before any writes.
///
/// # Safety
/// Every non-null pointer that passes validation must refer to valid backing
/// storage, and `out_header` must be writable.
pub unsafe extern "C" fn ecc_v1_session_claim(
    handle: SessionHandleV1,
    claim: *const CClaimRequestV1,
    out_header: *mut CPacketHeaderV1,
) -> i32 {
    let req = match unsafe { read_versioned_struct(claim) } {
        Ok(c) => c,
        Err(status) => return status,
    };
    if req.reserved != 0 || req._pad != 0 {
        return MALFORMED;
    }
    let Ok(claim_r) = byte_range(claim, 1) else {
        return MALFORMED;
    };
    let Ok(out_r) = byte_range(out_header.cast_const(), 1) else {
        return MALFORMED;
    };
    if any_overlap(&[claim_r, out_r]) {
        return MALFORMED;
    }
    guarded_c(FAILED, |registry| {
        let Some(entry) = registry.get_mut(handle) else {
            return STALE;
        };
        let (next, packet) =
            match entry
                .session
                .claim(req.request_id, req.effect_id, req.document_revision)
            {
                Ok(pair) => pair,
                Err(err) => return err.code.to_status(),
            };
        unsafe { std::ptr::write(out_header, packet_header(&packet)) };
        entry.session = next;
        OK
    })
}

/// Serialize the active packet into `out_buf` (`out_cap` bytes), writing the exact
/// required byte length to `out_len`. On `CAPACITY`, `out_buf` is untouched and
/// session state is unchanged so retry succeeds idempotently.
///
/// Null, misaligned, and overlapping `out_len`/`out_buf` pointers are rejected
/// deterministically before any writes.
///
/// # Safety
/// `out_len` must be writable for a `usize` when non-null and aligned; when
/// `out_cap != 0` and validation passes, `out_buf` must be writable for `out_cap` bytes.
pub unsafe extern "C" fn ecc_v1_session_serialize_packet(
    handle: SessionHandleV1,
    request_id: u64,
    effect_id: u64,
    out_len: *mut usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    if out_cap > MAX_PAYLOAD_BYTES_V1 {
        return LIMIT;
    }
    if out_buf.is_null() && out_cap != 0 {
        return MALFORMED;
    }
    let Ok(len_r) = byte_range(out_len.cast_const(), 1) else {
        return MALFORMED;
    };
    let Ok(buf_r) = byte_range(out_buf.cast_const(), out_cap) else {
        return MALFORMED;
    };
    if any_overlap(&[len_r, buf_r]) {
        return MALFORMED;
    }
    guarded_c(FAILED, |registry| {
        let Some(entry) = registry.get_mut(handle) else {
            return STALE;
        };
        let bytes = match entry.session.serialize_packet(request_id, effect_id) {
            Ok(b) => b,
            Err(err) => return err.code.to_status(),
        };
        unsafe { std::ptr::write(out_len, bytes.len()) };
        if bytes.len() > out_cap {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len()) };
        }
        OK
    })
}

/// Typed accessor writing `CPacketHeaderV1`, `CSourceInputV1` array, and
/// `CPlannedPointV1` array without advancing or consuming session state.
///
/// Null, misaligned, over-limit capacity, and pairwise overlapping output
/// pointers are rejected deterministically before any writes.
///
/// # Safety
/// `out_inputs_len`, `out_points_len`, `out_header`, and any non-empty
/// `out_inputs`/`out_points` buffers that pass validation must be backed by
/// writable storage for their declared capacities.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn ecc_v1_session_read_packet_records(
    handle: SessionHandleV1,
    request_id: u64,
    effect_id: u64,
    out_header: *mut CPacketHeaderV1,
    out_inputs_len: *mut usize,
    out_inputs: *mut CSourceInputV1,
    out_inputs_cap: usize,
    out_points_len: *mut usize,
    out_points: *mut CPlannedPointV1,
    out_points_cap: usize,
) -> i32 {
    if out_inputs_cap > MAX_TOTAL_RECORDS_V1 || out_points_cap > MAX_PLANNED_OUTPUTS_V1 {
        return LIMIT;
    }
    if (out_inputs.is_null() && out_inputs_cap != 0)
        || (out_points.is_null() && out_points_cap != 0)
    {
        return MALFORMED;
    }
    let Ok(hdr_r) = byte_range(out_header.cast_const(), 1) else {
        return MALFORMED;
    };
    let Ok(in_len_r) = byte_range(out_inputs_len.cast_const(), 1) else {
        return MALFORMED;
    };
    let Ok(in_buf_r) = byte_range(out_inputs.cast_const(), out_inputs_cap) else {
        return MALFORMED;
    };
    let Ok(pt_len_r) = byte_range(out_points_len.cast_const(), 1) else {
        return MALFORMED;
    };
    let Ok(pt_buf_r) = byte_range(out_points.cast_const(), out_points_cap) else {
        return MALFORMED;
    };
    if any_overlap(&[hdr_r, in_len_r, in_buf_r, pt_len_r, pt_buf_r]) {
        return MALFORMED;
    }
    guarded_c(FAILED, |registry| {
        let Some(entry) = registry.get_mut(handle) else {
            return STALE;
        };
        let Some(packet) = entry.session.pending_packet() else {
            return if entry.session.is_closed() {
                CLOSED
            } else {
                STALE
            };
        };
        if request_id != packet.request_id || effect_id != packet.effect_id {
            return STALE;
        }
        let inputs: Vec<CSourceInputV1> = packet
            .ordered_inputs
            .iter()
            .map(|i| CSourceInputV1 {
                object_id: i.object_id,
                revision: i.revision,
                source_layer: i.source_layer,
                curve_kind: i.curve_kind as u32,
                degree: i.degree,
                point_count: i.point_count,
                is_rational: u32::from(i.is_rational),
                reserved: 0,
            })
            .collect();
        let points: Vec<CPlannedPointV1> = packet
            .planned_points
            .iter()
            .map(|p| CPlannedPointV1 {
                source_object_id: p.source_object_id,
                source_revision: p.source_revision,
                control_index: p.control_index,
                layer_index: p.layer_index,
                position: p.position,
            })
            .collect();
        unsafe {
            std::ptr::write(out_inputs_len, inputs.len());
            std::ptr::write(out_points_len, points.len());
        }
        if inputs.len() > out_inputs_cap || points.len() > out_points_cap {
            return CAPACITY;
        }
        unsafe {
            std::ptr::write(out_header, packet_header(packet));
            if !inputs.is_empty() {
                std::ptr::copy_nonoverlapping(inputs.as_ptr(), out_inputs, inputs.len());
            }
            if !points.is_empty() {
                std::ptr::copy_nonoverlapping(points.as_ptr(), out_points, points.len());
            }
        }
        OK
    })
}

/// Acknowledge consumer outcome (`APPLIED`, `FAILED`, or `CANCELLED`) via C ABI.
///
/// Null, misaligned, invalid version/size, and overlapping output/input pointers
/// are rejected deterministically before any writes.
///
/// # Safety
/// Every non-null span that passes validation must refer to valid backing
/// storage; `out_reply` and any non-empty `prompt`/`message` buffers in
/// `reply_bufs` must be writable.
pub unsafe extern "C" fn ecc_v1_session_resolve(
    handle: SessionHandleV1,
    result: *const CEffectResultV1,
    reply_bufs: *const CReplyBuffersV1,
    out_reply: *mut CReplyV1,
) -> i32 {
    let res = match unsafe { read_versioned_struct(result) } {
        Ok(r) => r,
        Err(status) => return status,
    };
    let bufs = match unsafe { read_versioned_struct(reply_bufs) } {
        Ok(b) => b,
        Err(status) => return status,
    };
    if res.reserved != 0 {
        return MALFORMED;
    }
    let Ok(res_r) = byte_range(result, 1) else {
        return MALFORMED;
    };
    let Ok(bufs_r) = byte_range(reply_bufs, 1) else {
        return MALFORMED;
    };
    let Ok(text_r) = byte_range(res.text, res.text_len) else {
        return MALFORMED;
    };
    if let Err(status) = validate_reply_targets(&bufs, out_reply, &[res_r, bufs_r, text_r]) {
        return status;
    }
    let text = match unsafe { read_borrowed_text(res.text, res.text_len) } {
        Ok(s) => s.to_owned(),
        Err(status) => return status,
    };
    let outcome = match res.outcome {
        OUTCOME_APPLIED => EffectOutcomeV1::Applied {
            revision: res.document_revision,
            message: text,
        },
        OUTCOME_FAILED => EffectOutcomeV1::Failed {
            revision: res.document_revision,
            reason: text,
        },
        OUTCOME_CANCELLED if text.is_empty() => EffectOutcomeV1::Cancelled {
            revision: res.document_revision,
        },
        _ => return MALFORMED,
    };
    let ack = EffectAckV1 {
        schema_version: res.version,
        request_id: res.request_id,
        effect_id: res.effect_id,
        outcome,
    };
    guarded_c(FAILED, |registry| {
        let Some(entry) = registry.get_mut(handle) else {
            return STALE;
        };
        let (next, step) = match entry.session.resolve(ack) {
            Ok(pair) => pair,
            Err(err) => return err.code.to_status(),
        };
        if let Err(status) = unsafe { write_reply(&bufs, out_reply, &step) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Destroy a session handle. Returns `STALE` if already destroyed or unknown.
pub extern "C" fn ecc_v1_session_destroy(handle: SessionHandleV1) -> i32 {
    guarded_c(FAILED, |registry| {
        let Some(index) = handle.slot.checked_sub(1).map(|i| i as usize) else {
            return STALE;
        };
        let Some(slot) = registry.slots.get_mut(index) else {
            return STALE;
        };
        let Some(entry) = slot.as_ref() else {
            return STALE;
        };
        if entry.generation != handle.generation {
            return STALE;
        }
        *slot = None;
        OK
    })
}

/// Count live sessions in the bounded family-local registry.
pub extern "C" fn ecc_v1_session_count() -> u32 {
    guarded_c(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}
