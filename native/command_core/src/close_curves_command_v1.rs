//! Offline V1 `CloseCrv` command session, policy, and typed batch packet (#696).
//!
//! Public compatibility source (MEASURED, READ-ONLY): `narwhal3d/commands.py` (`CloseCrvCmd`)
//! and `narwhal3d/bridge.py` (`curve_ends`, `control_point_count`, `set_control_point`,
//! `make_line`, `join_curves`). Reference documentation inspected: `commands/closecrv.htm`.
//! Compatibility choices not settled by the reference are explicitly marked `OURS:`.
//!
//! This module is an offline native foundation inside `command_core`:
//! - Reuses `command_core::protocol::{Descriptor, Protocol, StepKind, OptionKind, OptionSpec, Value}`
//!   and mirrors `nc_session_*` lifetime, request-ordering, claim, and acknowledgement semantics.
//! - Preflights the entire curve batch in Rust before emitting a versioned, size-tagged
//!   `close_curves_command_v1` packet (`MoveEndpoint` vs `AddLineAndJoin`) plus outcome counts.
//! - Exposes family-local `extern "C"` entry points (not yet `#[no_mangle]` production exports).
//!   Caller preconditions: caller-supplied input pointers must reference live, readable, initialized
//!   records/slices for the duration of the call; output pointers (`out_reply`, `out_claim`,
//!   `out_packet`, and their buffer spans) must reference live, writable, properly aligned storage
//!   for their stated capacities, with input header/capacity fields initialized (`version`, `size`,
//!   `reserved`, `request`/`effect` where applicable, and buffer pointers/capacities).
//!   Runtime validation checks pointer nullness, alignment (`align_of::<T>()`), `isize::MAX` and
//!   address-wrap bounds (`byte_span`), header `version`/`size`, `reserved` bits, finite floats,
//!   and pairwise overlap before any output write (`byte_span` checks pointer shape/arithmetic, not
//!   allocation provenance).
//! - Production activation and Python retirement remain deferred pending exact SDK consumer
//!   and actual-host Undo/reload qualification; Python `CloseCrvCmd` remains the live route.

use crate::protocol::{
    Arg, CPlane, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step,
    StepKind, Value,
};
use crate::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, INPUT_CANCEL, INPUT_ENTER, INPUT_TEXT,
    LIMIT, MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED, OUT_OF_ORDER,
    REPLY_CLEAR_SELECTION, STALE,
};
use narwhal_pure_core::detmath::DetMath;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{addr_of, addr_of_mut};
use std::sync::{Arc, Mutex, OnceLock};

/// Schema version for all V1 `close_curves_command_v1` packets and records.
pub const SCHEMA_VERSION_V1: u32 = 1;

/// Family discriminator for `close_curves_command_v1` packets.
pub const FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1: u32 = 1;

/// Family-local effect kind discriminator for claimed `CloseCrv` batch packets.
pub const EFFECT_CLOSE_CURVES_BATCH_V1: u32 = 101;

/// Input kind for popping the most recent manual curve pick from session state only.
/// OURS: local pick Undo modifies only session state and creates no document history.
pub const INPUT_UNDO_PICK: u32 = 9;

pub const TRANSITION_PROMPT: u32 = 1;
pub const TRANSITION_EFFECT: u32 = 2;
pub const TRANSITION_DONE: u32 = 3;
pub const TRANSITION_CANCELLED: u32 = 4;
pub const TRANSITION_FAILED: u32 = 5;

/// OURS: maximum operands in one `CloseCrv` batch (matches `command_core::MAX_SELECTION`).
pub const MAX_BATCH_ITEMS_V1: usize = 65_536;
/// OURS: maximum UTF-8 byte length for text fields (matches `engine::MAX_TEXT`).
pub const MAX_TEXT_BYTES_V1: usize = 4_096;
/// OURS: maximum number of C-ABI sessions in the family-local registry.
pub const MAX_SESSIONS_V1: usize = 64;
/// MEASURED: `narwhal3d/commands.py` `CloseCrvCmd` join tolerance floor (`max(tol, 1e-9)`).
pub const DEFAULT_JOIN_TOLERANCE_FLOOR: f64 = 1e-9;

/// MEASURED: canonical command name from `CloseCrvCmd.name`.
pub const COMMAND_NAME: &str = "CloseCrv";
/// MEASURED: prompt string from `CloseCrvCmd.steps`.
pub const PROMPT_SELECT_CURVES: &str = "Select open curves to close:";
pub const MSG_CANCELLED: &str = "CloseCrv cancelled";
pub const MSG_NO_OPEN_CURVES_CLOSED: &str = "CloseCrv: no open curves closed";

pub const OPERAND_FLAG_RECIPE_VALID: u32 = 1 << 0;
pub const OPERAND_FLAG_SUPPORTS_ENDPOINT_EDIT: u32 = 1 << 1;
pub const OPERAND_FLAG_SUPPORTS_JOIN_LINE: u32 = 1 << 2;
pub const OPERAND_FLAG_IS_CLOSED: u32 = 1 << 3;
pub const OPERAND_FLAG_IS_PERIODIC: u32 = 1 << 4;
pub const OPERAND_KNOWN_FLAGS: u32 = OPERAND_FLAG_RECIPE_VALID
    | OPERAND_FLAG_SUPPORTS_ENDPOINT_EDIT
    | OPERAND_FLAG_SUPPORTS_JOIN_LINE
    | OPERAND_FLAG_IS_CLOSED
    | OPERAND_FLAG_IS_PERIODIC;

pub const PACKET_OP_MIXED_BATCH: u32 = 1;
pub const PACKET_OP_MOVE_ENDPOINTS_ONLY: u32 = 2;
pub const PACKET_OP_ADD_LINES_AND_JOIN_ONLY: u32 = 3;

pub const OP_KIND_MOVE_ENDPOINT: u32 = 1;
pub const OP_KIND_ADD_LINE_AND_JOIN: u32 = 2;

/// Non-nil stable 16-byte object identifier.
pub type ObjectIdV1 = [u8; 16];

/// Geometry kind reported by the exact host boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum OperandGeometryKindV1 {
    Curve = 1,
    Surface = 2,
    Polysurface = 3,
    Solid = 4,
    Point = 5,
    Extrusion = 6,
    Mesh = 7,
    DisplayProxy = 8,
}

impl OperandGeometryKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Curve),
            2 => Some(Self::Surface),
            3 => Some(Self::Polysurface),
            4 => Some(Self::Solid),
            5 => Some(Self::Point),
            6 => Some(Self::Extrusion),
            7 => Some(Self::Mesh),
            8 => Some(Self::DisplayProxy),
            _ => None,
        }
    }
}

/// Authority kind for a curve operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CurveAuthorityV1 {
    ExactNurbsMaster = 1,
    ExactPolylineMaster = 2,
    ExactPolyCurveMaster = 3,
    ExactAnalyticArcOrLine = 4,
    DisplayTrianglesOnly = 5,
    MissingMaster = 6,
}

impl CurveAuthorityV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::ExactNurbsMaster),
            2 => Some(Self::ExactPolylineMaster),
            3 => Some(Self::ExactPolyCurveMaster),
            4 => Some(Self::ExactAnalyticArcOrLine),
            5 => Some(Self::DisplayTrianglesOnly),
            6 => Some(Self::MissingMaster),
            _ => None,
        }
    }

    pub fn is_exact(self) -> bool {
        matches!(
            self,
            Self::ExactNurbsMaster
                | Self::ExactPolylineMaster
                | Self::ExactPolyCurveMaster
                | Self::ExactAnalyticArcOrLine
        )
    }
}

/// Resolved curve/object facts passed into the `CloseCrv` session.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveOperandFactV1 {
    pub object_id: ObjectIdV1,
    pub revision: u64,
    pub name: String,
    pub geometry_kind: OperandGeometryKindV1,
    pub authority: CurveAuthorityV1,
    pub recipe_valid: bool,
    pub supports_in_place_endpoint_edit: bool,
    pub supports_join_line_replace: bool,
    pub is_closed: bool,
    pub is_periodic: bool,
    pub control_point_count: u32,
    pub start_point: [f64; 3],
    pub end_point: [f64; 3],
    pub layer_index: u32,
}

/// MEASURED `CloseCrvCmd` outcome counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutcomeCountsV1 {
    pub added_segments: u32,
    pub moved_endpoints: u32,
    pub left_open: u32,
    pub not_curves: u32,
    pub already_closed: u32,
}

/// Typed operation emitted inside a claimed `CloseCurvesPacketV1`.
#[derive(Clone, Debug, PartialEq)]
pub enum CloseCurveOperationV1 {
    MoveEndpoint {
        object_id: ObjectIdV1,
        object_revision: u64,
        name: String,
        layer_index: u32,
        control_point_index: u32,
        preserved_control_count: u32,
        target_point: [f64; 3],
        original_end_point: [f64; 3],
        gap: f64,
    },
    AddLineAndJoin {
        object_id: ObjectIdV1,
        object_revision: u64,
        name: String,
        layer_index: u32,
        line_start: [f64; 3],
        line_end: [f64; 3],
        join_tolerance: f64,
        gap: f64,
    },
}

impl CloseCurveOperationV1 {
    pub fn object_id(&self) -> ObjectIdV1 {
        match self {
            Self::MoveEndpoint { object_id, .. } | Self::AddLineAndJoin { object_id, .. } => {
                *object_id
            }
        }
    }

    pub fn object_revision(&self) -> u64 {
        match self {
            Self::MoveEndpoint {
                object_revision, ..
            }
            | Self::AddLineAndJoin {
                object_revision, ..
            } => *object_revision,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::MoveEndpoint { name, .. } | Self::AddLineAndJoin { name, .. } => name,
        }
    }

    pub fn layer_index(&self) -> u32 {
        match self {
            Self::MoveEndpoint { layer_index, .. } | Self::AddLineAndJoin { layer_index, .. } => {
                *layer_index
            }
        }
    }
}

/// Batch operation discriminator derived from `CloseCurvesPacketV1.operations`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PacketOpDiscriminatorV1 {
    MixedBatch = PACKET_OP_MIXED_BATCH,
    MoveEndpointsOnly = PACKET_OP_MOVE_ENDPOINTS_ONLY,
    AddLinesAndJoinOnly = PACKET_OP_ADD_LINES_AND_JOIN_ONLY,
}

impl PacketOpDiscriminatorV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            PACKET_OP_MIXED_BATCH => Some(Self::MixedBatch),
            PACKET_OP_MOVE_ENDPOINTS_ONLY => Some(Self::MoveEndpointsOnly),
            PACKET_OP_ADD_LINES_AND_JOIN_ONLY => Some(Self::AddLinesAndJoinOnly),
            _ => None,
        }
    }
}

/// Version=1 typed batch packet produced when `CloseCrv` emits a document-changing effect.
#[derive(Clone, Debug, PartialEq)]
pub struct CloseCurvesPacketV1 {
    pub schema_version: u32,
    pub family_id: u32,
    pub op_discriminator: PacketOpDiscriminatorV1,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub close_wide_gaps_with_line: bool,
    pub tolerance: f64,
    pub counts: OutcomeCountsV1,
    pub operations: Vec<CloseCurveOperationV1>,
}

/// History intent carried into the exact consumer contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryIntentV1 {
    ExistingSingleRecordOnApply,
}

/// Consumer-side ID/layer contract for one validated packet operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsumerActionKindV1 {
    InPlaceMoveEndpoint {
        retained_object_id: ObjectIdV1,
        control_point_index: u32,
        preserved_control_count: u32,
    },
    ReplaceWithJoinedLine {
        consumed_object_id: ObjectIdV1,
        requires_fresh_output_id: bool,
    },
}

/// Consumer execution plan produced by [`preflight_close_packet`].
#[derive(Clone, Debug, PartialEq)]
pub struct CloseCurvesConsumerPlanV1 {
    pub packet: CloseCurvesPacketV1,
    pub history_intent: HistoryIntentV1,
    pub actions: Vec<(ObjectIdV1, u32, ConsumerActionKindV1)>,
}

/// Session-level errors matching `command_core::engine::Error` semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    Malformed,
    Stale,
    Duplicate,
    OutOfOrder,
    Busy,
    Unsupported,
    Closed,
    Limit,
}

impl SessionError {
    pub fn to_status(self) -> i32 {
        match self {
            Self::Malformed => MALFORMED,
            Self::Stale => STALE,
            Self::Duplicate => DUPLICATE,
            Self::OutOfOrder => OUT_OF_ORDER,
            Self::Busy => BUSY,
            Self::Unsupported => crate::UNSUPPORTED,
            Self::Closed => CLOSED,
            Self::Limit => LIMIT,
        }
    }
}

/// Session transition returned by `new`, `feed`, and `resolve`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum TransitionV1 {
    Prompt = TRANSITION_PROMPT,
    Effect = TRANSITION_EFFECT,
    Done = TRANSITION_DONE,
    Cancelled = TRANSITION_CANCELLED,
    Failed = TRANSITION_FAILED,
}

/// Session reply emitted by `CloseCurvesSession`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionReplyV1 {
    pub request: u64,
    pub revision: u64,
    pub transition: TransitionV1,
    pub effect: Option<PendingEffectV1>,
    pub prompt: String,
    pub message: String,
    pub clear_selection: bool,
}

/// Pending effect stored inside the session until claimed and resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingEffectV1 {
    pub id: u64,
    pub request: u64,
    pub base_revision: u64,
    pub packet: CloseCurvesPacketV1,
}

/// Outcome fed back by the host/consumer after attempting the claimed packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectOutcomeV1<'a> {
    Applied { revision: u64, text: &'a str },
    Failed { revision: u64, reason: &'a str },
    Cancelled { revision: u64 },
}

/// Input event fed to [`CloseCurvesSession::feed`].
#[derive(Clone, Debug, PartialEq)]
pub enum SessionInputV1 {
    Enter,
    Cancel,
    Text(String),
    UndoPick,
}

#[derive(Clone, Debug, PartialEq)]
enum SessionState {
    Prompting,
    Awaiting(PendingEffectV1),
    Finished,
}

/// Immutable-step command session for `CloseCrv` (`close_curves_command_v1`).
#[derive(Clone, Debug)]
pub struct CloseCurvesSession {
    protocol: Protocol,
    revision: u64,
    last_request: u64,
    next_effect: u64,
    last_effect: u64,
    claimed: bool,
    state: SessionState,
    picked_operands: Vec<CurveOperandFactV1>,
}

/// Shared descriptor reusing `command_core::protocol::Descriptor`.
pub fn close_curves_descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: COMMAND_NAME.into(),
            steps: vec![(PROMPT_SELECT_CURVES.into(), StepKind::ObjectsMulti)],
            variable_points: false,
            options: vec![
                OptionSpec {
                    name: "CloseWideGapsWithLine".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(true)),
                },
                OptionSpec {
                    name: "Tolerance".into(),
                    kind: OptionKind::NumberValue,
                    default: Some(Value::Number(0.0)),
                },
            ],
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES_V1 && !text.contains('\0')
}

fn valid_cplane(cplane: &CPlane) -> bool {
    [cplane.origin, cplane.x, cplane.y, cplane.z]
        .iter()
        .flatten()
        .all(|v| v.is_finite())
}

fn validate_operand_facts(operands: &[CurveOperandFactV1]) -> Result<(), SessionError> {
    if operands.len() > MAX_BATCH_ITEMS_V1 {
        return Err(SessionError::Limit);
    }
    let mut seen_ids = BTreeSet::new();
    for op in operands {
        if op.object_id == [0; 16] || !seen_ids.insert(op.object_id) {
            return Err(SessionError::Malformed);
        }
        if op.name.is_empty() || !valid_text(&op.name) {
            return Err(SessionError::Malformed);
        }
        if !op
            .start_point
            .iter()
            .chain(op.end_point.iter())
            .all(|v| v.is_finite())
        {
            return Err(SessionError::Malformed);
        }
    }
    Ok(())
}

fn distance_3d(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    let d = dx.dhypot(dy).dhypot(dz);
    d.is_finite().then_some(d)
}

/// Truncate `text` to at most `MAX_TEXT_BYTES_V1` bytes on a valid UTF-8 boundary so
/// refusal diagnostics built around max-length operand names stay acknowledgeable.
pub fn bound_diagnostic_text(text: &str) -> String {
    if text.len() <= MAX_TEXT_BYTES_V1 {
        return text.to_owned();
    }
    let mut end = MAX_TEXT_BYTES_V1;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_owned()
}

/// Format the MEASURED `CloseCrvCmd` summary message from exact outcome counts.
pub fn format_outcome_message(counts: &OutcomeCountsV1) -> String {
    let mut parts = Vec::new();
    if counts.added_segments > 0 {
        parts.push(format!("{} by adding segments", counts.added_segments));
    }
    if counts.moved_endpoints > 0 {
        parts.push(format!("{} by moving endpoints", counts.moved_endpoints));
    }
    if counts.left_open > 0 {
        parts.push(format!("{} left open", counts.left_open));
    }
    if counts.not_curves > 0 {
        parts.push(format!("{} not a curve", counts.not_curves));
    }
    if counts.already_closed > 0 {
        parts.push(format!("{} already closed", counts.already_closed));
    }
    if counts.added_segments == 0 && counts.moved_endpoints == 0 {
        let mut msg = MSG_NO_OPEN_CURVES_CLOSED.to_owned();
        if !parts.is_empty() {
            msg.push_str(" (");
            msg.push_str(&parts.join(", "));
            msg.push(')');
        }
        return msg;
    }
    format!("Closed {}.", parts.join(" and "))
}

fn op_discriminator_for(ops: &[CloseCurveOperationV1]) -> Option<PacketOpDiscriminatorV1> {
    let mut has_move = false;
    let mut has_line = false;
    for op in ops {
        match op {
            CloseCurveOperationV1::MoveEndpoint { .. } => has_move = true,
            CloseCurveOperationV1::AddLineAndJoin { .. } => has_line = true,
        }
    }
    match (has_move, has_line) {
        (true, true) => Some(PacketOpDiscriminatorV1::MixedBatch),
        (true, false) => Some(PacketOpDiscriminatorV1::MoveEndpointsOnly),
        (false, true) => Some(PacketOpDiscriminatorV1::AddLinesAndJoinOnly),
        (false, false) => None,
    }
}

/// Preflight and build one batch packet (or no-op counts, or named refusal) from resolved facts.
fn evaluate_close_batch(
    operands: &[CurveOperandFactV1],
    close_wide_gaps_with_line: bool,
    tolerance: f64,
    request_id: u64,
    effect_id: u64,
    document_revision: u64,
) -> Result<(OutcomeCountsV1, Option<CloseCurvesPacketV1>), String> {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err("CloseCrv: Tolerance must be finite and non-negative".into());
    }
    let effective_tol = if tolerance > 0.0 { tolerance } else { 0.0 };

    let mut counts = OutcomeCountsV1::default();
    let mut operations = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for op in operands {
        if op.object_id == [0; 16] || !seen_ids.insert(op.object_id) {
            return Err(format!(
                "CloseCrv: invalid or duplicate operand identity for '{}'",
                op.name
            ));
        }
        match op.geometry_kind {
            OperandGeometryKindV1::DisplayProxy | OperandGeometryKindV1::Mesh => {
                return Err(format!(
                    "CloseCrv: '{}' uses a display proxy instead of exact curve geometry",
                    op.name
                ));
            }
            OperandGeometryKindV1::Surface
            | OperandGeometryKindV1::Polysurface
            | OperandGeometryKindV1::Solid
            | OperandGeometryKindV1::Point
            | OperandGeometryKindV1::Extrusion => {
                counts.not_curves = counts
                    .not_curves
                    .checked_add(1)
                    .ok_or_else(|| "CloseCrv: not_curves counter overflow".to_owned())?;
                continue;
            }
            OperandGeometryKindV1::Curve => {}
        }

        if !op.authority.is_exact() || !op.recipe_valid {
            return Err(format!(
                "CloseCrv: '{}' lacks an authoritative exact curve master/recipe",
                op.name
            ));
        }

        if op.is_closed {
            counts.already_closed = counts
                .already_closed
                .checked_add(1)
                .ok_or_else(|| "CloseCrv: already_closed counter overflow".to_owned())?;
            continue;
        }

        let Some(gap) = distance_3d(op.start_point, op.end_point) else {
            return Err(format!(
                "CloseCrv: '{}' has non-finite or overflowing endpoint distance",
                op.name
            ));
        };

        if effective_tol == 0.0 || gap <= effective_tol {
            if op.is_periodic {
                return Err(format!(
                    "CloseCrv: cannot move endpoint of periodic curve '{}'",
                    op.name
                ));
            }
            if op.control_point_count < 2 {
                return Err(format!(
                    "CloseCrv: curve '{}' requires at least 2 control points for endpoint move",
                    op.name
                ));
            }
            if !op.supports_in_place_endpoint_edit {
                return Err(format!(
                    "CloseCrv: unsupported in-place endpoint master edit on '{}'",
                    op.name
                ));
            }
            operations.push(CloseCurveOperationV1::MoveEndpoint {
                object_id: op.object_id,
                object_revision: op.revision,
                name: op.name.clone(),
                layer_index: op.layer_index,
                control_point_index: op.control_point_count - 1,
                preserved_control_count: op.control_point_count,
                target_point: op.start_point,
                original_end_point: op.end_point,
                gap,
            });
            counts.moved_endpoints = counts
                .moved_endpoints
                .checked_add(1)
                .ok_or_else(|| "CloseCrv: moved_endpoints counter overflow".to_owned())?;
        } else if !close_wide_gaps_with_line {
            counts.left_open = counts
                .left_open
                .checked_add(1)
                .ok_or_else(|| "CloseCrv: left_open counter overflow".to_owned())?;
        } else {
            if !op.supports_join_line_replace {
                return Err(format!(
                    "CloseCrv: unsupported exact line-join master edit on '{}'",
                    op.name
                ));
            }
            operations.push(CloseCurveOperationV1::AddLineAndJoin {
                object_id: op.object_id,
                object_revision: op.revision,
                name: op.name.clone(),
                layer_index: op.layer_index,
                line_start: op.end_point,
                line_end: op.start_point,
                join_tolerance: effective_tol.max(DEFAULT_JOIN_TOLERANCE_FLOOR),
                gap,
            });
            counts.added_segments = counts
                .added_segments
                .checked_add(1)
                .ok_or_else(|| "CloseCrv: added_segments counter overflow".to_owned())?;
        }
    }

    let packet = op_discriminator_for(&operations).map(|op_discriminator| CloseCurvesPacketV1 {
        schema_version: SCHEMA_VERSION_V1,
        family_id: FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1,
        op_discriminator,
        request_id,
        effect_id,
        document_revision,
        close_wide_gaps_with_line,
        tolerance: effective_tol,
        counts,
        operations,
    });

    Ok((counts, packet))
}

impl CloseCurvesPacketV1 {
    /// Validate packet version, family/op discriminators, bounds, finite numbers, and counts.
    pub fn validate(&self) -> Result<(), SessionError> {
        if self.schema_version != SCHEMA_VERSION_V1
            || self.family_id != FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1
            || self.effect_id == 0
            || !self.tolerance.is_finite()
            || self.tolerance < 0.0
            || self.operations.is_empty()
            || self.operations.len() > MAX_BATCH_ITEMS_V1
        {
            return Err(SessionError::Malformed);
        }
        let total_reported = u64::from(self.counts.added_segments)
            + u64::from(self.counts.moved_endpoints)
            + u64::from(self.counts.left_open)
            + u64::from(self.counts.not_curves)
            + u64::from(self.counts.already_closed);
        if total_reported > MAX_BATCH_ITEMS_V1 as u64 {
            return Err(SessionError::Limit);
        }
        let expected_disc =
            op_discriminator_for(&self.operations).ok_or(SessionError::Malformed)?;
        if self.op_discriminator != expected_disc {
            return Err(SessionError::Malformed);
        }
        let mut moved = 0u32;
        let mut added = 0u32;
        let mut seen_ids = BTreeSet::new();
        for op in &self.operations {
            let id = op.object_id();
            if id == [0; 16] || !seen_ids.insert(id) {
                return Err(SessionError::Malformed);
            }
            if op.name().is_empty() || !valid_text(op.name()) {
                return Err(SessionError::Malformed);
            }
            match op {
                CloseCurveOperationV1::MoveEndpoint {
                    control_point_index,
                    preserved_control_count,
                    target_point,
                    original_end_point,
                    gap,
                    ..
                } => {
                    if *preserved_control_count < 2
                        || *control_point_index != *preserved_control_count - 1
                        || !target_point
                            .iter()
                            .chain(original_end_point.iter())
                            .all(|v| v.is_finite())
                        || !gap.is_finite()
                        || *gap < 0.0
                    {
                        return Err(SessionError::Malformed);
                    }
                    let Some(computed_gap) = distance_3d(*target_point, *original_end_point) else {
                        return Err(SessionError::Malformed);
                    };
                    if (*gap - computed_gap).abs() > 1e-12 * computed_gap.max(1.0) {
                        return Err(SessionError::Malformed);
                    }
                    if self.tolerance > 0.0 && computed_gap > self.tolerance {
                        return Err(SessionError::Malformed);
                    }
                    moved = moved.checked_add(1).ok_or(SessionError::Limit)?;
                }
                CloseCurveOperationV1::AddLineAndJoin {
                    line_start,
                    line_end,
                    join_tolerance,
                    gap,
                    ..
                } => {
                    if !line_start
                        .iter()
                        .chain(line_end.iter())
                        .all(|v| v.is_finite())
                        || !join_tolerance.is_finite()
                        || *join_tolerance < DEFAULT_JOIN_TOLERANCE_FLOOR
                        || !gap.is_finite()
                        || *gap < 0.0
                    {
                        return Err(SessionError::Malformed);
                    }
                    let Some(computed_gap) = distance_3d(*line_end, *line_start) else {
                        return Err(SessionError::Malformed);
                    };
                    if (*gap - computed_gap).abs() > 1e-12 * computed_gap.max(1.0) {
                        return Err(SessionError::Malformed);
                    }
                    if !self.close_wide_gaps_with_line
                        || self.tolerance <= 0.0
                        || computed_gap <= self.tolerance
                        || *join_tolerance != self.tolerance.max(DEFAULT_JOIN_TOLERANCE_FLOOR)
                    {
                        return Err(SessionError::Malformed);
                    }
                    added = added.checked_add(1).ok_or(SessionError::Limit)?;
                }
            }
        }
        if moved != self.counts.moved_endpoints || added != self.counts.added_segments {
            return Err(SessionError::Malformed);
        }
        Ok(())
    }
}

/// Real production consumer preflight contract: validates a claimed packet against live
/// document object facts by stable `object_id` and `revision` (never re-resolving by name)
/// before any document edit or allocation occurs.
pub fn preflight_close_packet(
    packet: &CloseCurvesPacketV1,
    live_document_revision: u64,
    live_objects: &[CurveOperandFactV1],
) -> Result<CloseCurvesConsumerPlanV1, String> {
    packet
        .validate()
        .map_err(|_| "CloseCrv: malformed or invalid command packet".to_owned())?;
    if live_document_revision != packet.document_revision {
        return Err(format!(
            "CloseCrv: stale document revision (packet {}, live {})",
            packet.document_revision, live_document_revision
        ));
    }
    let mut live_index = BTreeMap::new();
    for fact in live_objects {
        live_index.insert(fact.object_id, fact);
    }
    let mut actions = Vec::with_capacity(packet.operations.len());
    for op in &packet.operations {
        let id = op.object_id();
        let Some(&live) = live_index.get(&id) else {
            return Err(bound_diagnostic_text(&format!(
                "CloseCrv: operand '{}' no longer exists at its stable identity",
                op.name()
            )));
        };
        if live.revision != op.object_revision() {
            return Err(format!(
                "CloseCrv: operand '{}' revision is stale (expected {}, live {})",
                op.name(),
                op.object_revision(),
                live.revision
            ));
        }
        if live.geometry_kind != OperandGeometryKindV1::Curve {
            return Err(format!("CloseCrv: '{}' is not a curve", op.name()));
        }
        if !live.authority.is_exact() || !live.recipe_valid {
            return Err(format!(
                "CloseCrv: '{}' lacks an authoritative exact curve master/recipe",
                op.name()
            ));
        }
        if live.is_closed {
            return Err(format!("CloseCrv: '{}' is already closed", op.name()));
        }
        match op {
            CloseCurveOperationV1::MoveEndpoint {
                control_point_index,
                preserved_control_count,
                target_point,
                original_end_point,
                ..
            } => {
                if live.is_periodic
                    || !live.supports_in_place_endpoint_edit
                    || live.control_point_count != *preserved_control_count
                    || live.start_point != *target_point
                    || live.end_point != *original_end_point
                {
                    return Err(format!(
                        "CloseCrv: unsupported or changed in-place endpoint state on '{}'",
                        op.name()
                    ));
                }
                actions.push((
                    id,
                    live.layer_index,
                    ConsumerActionKindV1::InPlaceMoveEndpoint {
                        retained_object_id: id,
                        control_point_index: *control_point_index,
                        preserved_control_count: *preserved_control_count,
                    },
                ));
            }
            CloseCurveOperationV1::AddLineAndJoin {
                line_start,
                line_end,
                ..
            } => {
                if !live.supports_join_line_replace
                    || live.end_point != *line_start
                    || live.start_point != *line_end
                {
                    return Err(format!(
                        "CloseCrv: unsupported or changed exact line-join state on '{}'",
                        op.name()
                    ));
                }
                actions.push((
                    id,
                    live.layer_index,
                    ConsumerActionKindV1::ReplaceWithJoinedLine {
                        consumed_object_id: id,
                        requires_fresh_output_id: true,
                    },
                ));
            }
        }
    }
    Ok(CloseCurvesConsumerPlanV1 {
        packet: packet.clone(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        actions,
    })
}

impl CloseCurvesSession {
    /// Start a new `CloseCrv` session at `revision` with host `cplane`, `model_unit`, and `operands`.
    pub fn new(
        revision: u64,
        cplane: CPlane,
        model_unit: &str,
        operands: &[CurveOperandFactV1],
    ) -> Result<(Self, SessionReplyV1), SessionError> {
        if !valid_cplane(&cplane) || model_unit.is_empty() || !valid_text(model_unit) {
            return Err(SessionError::Malformed);
        }
        validate_operand_facts(operands)?;
        let names: Vec<String> = operands.iter().map(|o| o.name.clone()).collect();
        let ctx = Context {
            cplane,
            model_unit,
            selection: &names,
        };
        let mut protocol = Protocol::new(close_curves_descriptor());
        let step = protocol.begin(&ctx);
        let mut session = Self {
            protocol,
            revision,
            last_request: 0,
            next_effect: 1,
            last_effect: 0,
            claimed: false,
            state: SessionState::Prompting,
            picked_operands: Vec::new(),
        };
        let reply = session.apply_protocol_step(0, step, operands);
        Ok((session, reply))
    }

    fn current_options(&self) -> (bool, f64) {
        let close_wide = matches!(
            self.protocol.option_value("CloseWideGapsWithLine"),
            Some(Value::Bool(true))
        );
        let tolerance = match self.protocol.option_value("Tolerance") {
            Some(Value::Number(v)) => *v,
            _ => 0.0,
        };
        (close_wide, tolerance)
    }

    fn resolve_execution_operands(
        &self,
        names: &[String],
        current_operands: &[CurveOperandFactV1],
    ) -> Result<Vec<CurveOperandFactV1>, String> {
        let mut resolved = Vec::with_capacity(names.len());
        let mut seen_ids = BTreeSet::new();
        if !self.picked_operands.is_empty() {
            let mut by_id = BTreeMap::new();
            for fact in current_operands {
                by_id.insert(fact.object_id, fact);
            }
            for picked in &self.picked_operands {
                // Never re-resolve a manual pick by display name to a different object ID.
                match by_id.get(&picked.object_id) {
                    Some(&live) if live.revision == picked.revision => {
                        if seen_ids.insert(live.object_id) {
                            resolved.push(live.clone());
                        }
                    }
                    Some(&live) => {
                        return Err(bound_diagnostic_text(&format!(
                            "CloseCrv: picked operand '{}' revision changed ({} -> {})",
                            picked.name, picked.revision, live.revision
                        )));
                    }
                    None => {
                        return Err(bound_diagnostic_text(&format!(
                            "CloseCrv: picked operand '{}' is no longer present at its picked identity",
                            picked.name
                        )));
                    }
                }
            }
            return Ok(resolved);
        }
        for name in names {
            let Some(fact) = current_operands.iter().find(|o| o.name == *name) else {
                return Err(bound_diagnostic_text(&format!(
                    "CloseCrv: '{}' has no exact curve operand record",
                    name
                )));
            };
            if seen_ids.insert(fact.object_id) {
                resolved.push(fact.clone());
            }
        }
        Ok(resolved)
    }

    fn apply_protocol_step(
        &mut self,
        request: u64,
        step: Step,
        current_operands: &[CurveOperandFactV1],
    ) -> SessionReplyV1 {
        match step.next {
            Next::Continue => {
                self.state = SessionState::Prompting;
                SessionReplyV1 {
                    request,
                    revision: self.revision,
                    transition: TransitionV1::Prompt,
                    effect: None,
                    prompt: self.protocol.prompt(),
                    message: step.message.unwrap_or_default(),
                    clear_selection: step.clear_selection,
                }
            }
            Next::Finish | Next::Done => {
                self.state = SessionState::Finished;
                SessionReplyV1 {
                    request,
                    revision: self.revision,
                    transition: TransitionV1::Cancelled,
                    effect: None,
                    prompt: String::new(),
                    message: step.message.unwrap_or_else(|| MSG_CANCELLED.to_owned()),
                    clear_selection: step.clear_selection,
                }
            }
            Next::Execute => {
                let names = match self.protocol.args.first() {
                    Some(Arg::Names(n)) => n.clone(),
                    _ => Vec::new(),
                };
                let (close_wide, tol) = self.current_options();
                let resolved = match self.resolve_execution_operands(&names, current_operands) {
                    Ok(v) => v,
                    Err(msg) => {
                        self.state = SessionState::Finished;
                        return SessionReplyV1 {
                            request,
                            revision: self.revision,
                            transition: TransitionV1::Failed,
                            effect: None,
                            prompt: String::new(),
                            message: msg,
                            clear_selection: step.clear_selection,
                        };
                    }
                };
                let effect_id = self.next_effect;
                match evaluate_close_batch(
                    &resolved,
                    close_wide,
                    tol,
                    request,
                    effect_id,
                    self.revision,
                ) {
                    Err(refusal) => {
                        self.state = SessionState::Finished;
                        SessionReplyV1 {
                            request,
                            revision: self.revision,
                            transition: TransitionV1::Failed,
                            effect: None,
                            prompt: String::new(),
                            message: bound_diagnostic_text(&refusal),
                            clear_selection: step.clear_selection,
                        }
                    }
                    Ok((counts, None)) => {
                        self.state = SessionState::Finished;
                        SessionReplyV1 {
                            request,
                            revision: self.revision,
                            transition: TransitionV1::Done,
                            effect: None,
                            prompt: String::new(),
                            message: format_outcome_message(&counts),
                            clear_selection: step.clear_selection,
                        }
                    }
                    Ok((_counts, Some(packet))) => {
                        self.next_effect = self.next_effect.saturating_add(1);
                        let pending = PendingEffectV1 {
                            id: effect_id,
                            request,
                            base_revision: self.revision,
                            packet,
                        };
                        self.state = SessionState::Awaiting(pending.clone());
                        SessionReplyV1 {
                            request,
                            revision: self.revision,
                            transition: TransitionV1::Effect,
                            effect: Some(pending),
                            prompt: String::new(),
                            message: String::new(),
                            clear_selection: step.clear_selection,
                        }
                    }
                }
            }
        }
    }

    /// Feed one caller event (`Enter`, `Cancel`, `Text`, or `UndoPick`) into the session.
    /// Any error returns without modifying `self`.
    pub fn feed(
        &self,
        request: u64,
        revision: u64,
        input: SessionInputV1,
        cplane: CPlane,
        model_unit: &str,
        operands: &[CurveOperandFactV1],
    ) -> Result<(Self, SessionReplyV1), SessionError> {
        if !valid_cplane(&cplane) || model_unit.is_empty() || !valid_text(model_unit) {
            return Err(SessionError::Malformed);
        }
        validate_operand_facts(operands)?;
        if self.state == SessionState::Finished {
            return Err(SessionError::Closed);
        }
        if request == 0 {
            return Err(SessionError::Malformed);
        }
        if request == self.last_request {
            return Err(SessionError::Duplicate);
        }
        if request < self.last_request {
            return Err(SessionError::OutOfOrder);
        }
        if matches!(self.state, SessionState::Awaiting(_)) {
            return Err(SessionError::Busy);
        }
        if revision < self.revision {
            return Err(SessionError::Stale);
        }
        if let SessionInputV1::Text(ref t) = input {
            if !valid_text(t) {
                return Err(SessionError::Malformed);
            }
        }

        let mut next = self.clone();
        next.last_request = request;
        next.revision = revision;

        let names: Vec<String> = operands.iter().map(|o| o.name.clone()).collect();
        let ctx = Context {
            cplane,
            model_unit,
            selection: &names,
        };

        match input {
            SessionInputV1::Cancel => {
                next.state = SessionState::Finished;
                let reply = SessionReplyV1 {
                    request,
                    revision: next.revision,
                    transition: TransitionV1::Cancelled,
                    effect: None,
                    prompt: String::new(),
                    message: MSG_CANCELLED.to_owned(),
                    clear_selection: false,
                };
                Ok((next, reply))
            }
            SessionInputV1::UndoPick => {
                if next.picked_operands.pop().is_none() {
                    let reply = SessionReplyV1 {
                        request,
                        revision: next.revision,
                        transition: TransitionV1::Prompt,
                        effect: None,
                        prompt: next.protocol.prompt(),
                        message: "CloseCrv: no picked curve to undo".into(),
                        clear_selection: false,
                    };
                    return Ok((next, reply));
                }
                let (close_wide, tol) = next.current_options();
                let mut rebuilt = Protocol::new(close_curves_descriptor());
                rebuilt.set_option_value("CloseWideGapsWithLine", Value::Bool(close_wide));
                rebuilt.set_option_value("Tolerance", Value::Number(tol));
                let remaining_names: Vec<String> = next
                    .picked_operands
                    .iter()
                    .map(|o| o.name.clone())
                    .collect();
                rebuilt.extend_pending_multi(&remaining_names);
                next.protocol = rebuilt;
                let reply = SessionReplyV1 {
                    request,
                    revision: next.revision,
                    transition: TransitionV1::Prompt,
                    effect: None,
                    prompt: next.protocol.prompt(),
                    message: format!(
                        "CloseCrv: removed last curve pick ({} remaining)",
                        next.picked_operands.len()
                    ),
                    clear_selection: false,
                };
                Ok((next, reply))
            }
            SessionInputV1::Enter => {
                let step = next.protocol.feed_text("", &ctx);
                let reply = next.apply_protocol_step(request, step, operands);
                Ok((next, reply))
            }
            SessionInputV1::Text(raw) => {
                let (_, prev_tol) = next.current_options();
                let before_multi = next.protocol.pending_multi().len();
                let (mut step, event) = next.protocol.feed_text_with_option_event(&raw, &ctx);
                if let Some(OptionEvent::Set(ref opt_name, Value::Number(val))) = event {
                    if opt_name == "Tolerance" && (!val.is_finite() || val < 0.0) {
                        next.protocol
                            .set_option_value("Tolerance", Value::Number(prev_tol));
                        step = Step {
                            message: Some("CloseCrv: Tolerance must be finite and >= 0".into()),
                            next: Next::Continue,
                            clear_selection: false,
                        };
                    }
                }
                let after_multi = next.protocol.pending_multi().len();
                if after_multi > before_multi {
                    if next.picked_operands.len() >= MAX_BATCH_ITEMS_V1 {
                        return Err(SessionError::Limit);
                    }
                    if let Some(added_name) = next.protocol.pending_multi().last().cloned() {
                        if let Some(fact) = operands.iter().find(|o| o.name == added_name) {
                            next.picked_operands.push(fact.clone());
                        } else {
                            // Refuse unresolvable pick immediately instead of storing an unbound name.
                            next.state = SessionState::Finished;
                            return Ok((
                                next,
                                SessionReplyV1 {
                                    request,
                                    revision,
                                    transition: TransitionV1::Failed,
                                    effect: None,
                                    prompt: String::new(),
                                    message: bound_diagnostic_text(&format!(
                                        "CloseCrv: '{}' has no exact curve operand record",
                                        added_name
                                    )),
                                    clear_selection: false,
                                },
                            ));
                        }
                    }
                }
                let reply = next.apply_protocol_step(request, step, operands);
                Ok((next, reply))
            }
        }
    }

    /// Claim the pending batch effect. Validates request, effect ID, revision, and single claim.
    pub fn claim(
        &self,
        request: u64,
        effect: u64,
        revision: u64,
    ) -> Result<(Self, PendingEffectV1), SessionError> {
        let pending = match &self.state {
            SessionState::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(SessionError::Duplicate),
            SessionState::Finished => return Err(SessionError::Closed),
            _ => return Err(SessionError::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                SessionError::Duplicate
            } else {
                SessionError::Stale
            });
        }
        if self.claimed {
            return Err(SessionError::Duplicate);
        }
        if revision != pending.base_revision {
            return Err(SessionError::Stale);
        }
        let next = Self {
            claimed: true,
            ..self.clone()
        };
        Ok((next, pending))
    }

    /// Inspect the pending effect without claiming or modifying state (idempotent retry).
    pub fn pending_effect(
        &self,
        request: u64,
        effect: u64,
    ) -> Result<&PendingEffectV1, SessionError> {
        let pending = match &self.state {
            SessionState::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(SessionError::Duplicate),
            SessionState::Finished => return Err(SessionError::Closed),
            _ => return Err(SessionError::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                SessionError::Duplicate
            } else {
                SessionError::Stale
            });
        }
        Ok(pending)
    }

    /// Resolve a claimed pending effect with `Applied`, `Failed`, or `Cancelled`.
    pub fn resolve(
        &self,
        request: u64,
        effect: u64,
        outcome: EffectOutcomeV1<'_>,
    ) -> Result<(Self, SessionReplyV1), SessionError> {
        let pending = match &self.state {
            SessionState::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(SessionError::Duplicate),
            SessionState::Finished => return Err(SessionError::Closed),
            _ => return Err(SessionError::Stale),
        };
        if effect != 0 && effect < pending.id {
            return Err(SessionError::Duplicate);
        }
        if effect != pending.id || request != pending.request {
            return Err(SessionError::Stale);
        }
        if !self.claimed {
            return Err(SessionError::OutOfOrder);
        }
        let mut next = Self {
            state: SessionState::Finished,
            last_effect: pending.id,
            claimed: false,
            ..self.clone()
        };
        let (transition, message) = match outcome {
            EffectOutcomeV1::Applied { revision, text } => {
                if revision <= pending.base_revision || !valid_text(text) {
                    return Err(SessionError::Malformed);
                }
                next.revision = revision;
                let base_msg = format_outcome_message(&pending.packet.counts);
                let msg = if text.is_empty() {
                    base_msg
                } else {
                    format!("{base_msg} ({text})")
                };
                (TransitionV1::Done, msg)
            }
            EffectOutcomeV1::Failed { revision, reason } => {
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(SessionError::Malformed);
                }
                let msg = if reason.is_empty() {
                    "CloseCrv failed. Nothing was changed.".to_owned()
                } else {
                    format!("CloseCrv failed: {reason} -- nothing changed")
                };
                (TransitionV1::Failed, msg)
            }
            EffectOutcomeV1::Cancelled { revision } => {
                if revision != pending.base_revision {
                    return Err(SessionError::Malformed);
                }
                (TransitionV1::Cancelled, MSG_CANCELLED.to_owned())
            }
        };
        let reply = SessionReplyV1 {
            request,
            revision: next.revision,
            transition,
            effect: None,
            prompt: String::new(),
            message,
            clear_selection: false,
        };
        Ok((next, reply))
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn claimed(&self) -> bool {
        self.claimed
    }
}

// ---------------------------------------------------------------------------
// Family-local C ABI records & sound raw-pointer FFI functions
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CloseCurvesSessionHandle {
    pub slot: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseCurvesSessionResult {
    pub status: i32,
    pub session: CloseCurvesSessionHandle,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CloseCurvesOperandRecord {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub geometry_kind: u32,
    pub authority: u32,
    pub flags: u32,
    pub control_point_count: u32,
    pub layer_index: u32,
    pub revision: u64,
    pub name_len: usize,
    pub name: *const u8,
    pub object_id: [u8; 16],
    pub start_point: [f64; 3],
    pub end_point: [f64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CloseCurvesContextRecord {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub reserved2: u32,
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
    pub model_unit: *const u8,
    pub model_unit_len: usize,
    pub operands: *const CloseCurvesOperandRecord,
    pub operands_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CloseCurvesSessionConfig {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub reserved: u32,
    pub document_revision: u64,
    pub context: *const CloseCurvesContextRecord,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CloseCurvesInputRecord {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    pub reserved: u32,
    pub request: u64,
    pub document_revision: u64,
    pub text: *const u8,
    pub text_len: usize,
    pub context: *const CloseCurvesContextRecord,
}

#[repr(C)]
pub struct CloseCurvesReplyRecord {
    pub version: u32,
    pub size: u32,
    pub transition: u32,
    pub effect_kind: u32,
    pub flags: u32,
    pub reserved: u32,
    pub request: u64,
    pub document_revision: u64,
    pub effect: u64,
    pub effect_revision: u64,
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub prompt_len: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CloseCurvesClaimRecord {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub effect_kind: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub effect_revision: u64,
    pub tolerance: f64,
    pub close_wide_gaps_with_line: u8,
    pub reserved: [u8; 7],
    pub added_segments: u32,
    pub moved_endpoints: u32,
    pub left_open: u32,
    pub not_curves: u32,
    pub already_closed: u32,
    pub operation_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloseCurvesOpRecord {
    pub version: u32,
    pub size: u32,
    pub op_kind: u32,
    pub reserved: u32,
    pub object_id: [u8; 16],
    pub object_revision: u64,
    pub layer_index: u32,
    pub control_point_index: u32,
    pub preserved_control_count: u32,
    pub name_offset: u32,
    pub name_len: u32,
    pub reserved2: u32,
    pub point_a: [f64; 3],
    pub point_b: [f64; 3],
    pub tolerance: f64,
    pub gap: f64,
}

#[repr(C)]
pub struct CloseCurvesPacketHeader {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_discriminator: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub tolerance: f64,
    pub close_wide_gaps_with_line: u8,
    pub reserved: [u8; 7],
    pub added_segments: u32,
    pub moved_endpoints: u32,
    pub left_open: u32,
    pub not_curves: u32,
    pub already_closed: u32,
    pub operation_count: u32,
    pub operations: *mut CloseCurvesOpRecord,
    pub operations_capacity: usize,
    pub operations_written: usize,
    pub names_buf: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CloseCurvesOutcomeRecord {
    pub version: u32,
    pub size: u32,
    pub outcome: u32,
    pub reserved: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub text: *const u8,
    pub text_len: usize,
}

#[derive(Clone, Copy)]
struct ByteSpan {
    start: usize,
    end: usize,
}

fn byte_span<T>(ptr: *const T, count: usize) -> Option<ByteSpan> {
    if count == 0 {
        return Some(ByteSpan { start: 0, end: 0 });
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = count.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some(ByteSpan { start, end })
}

fn spans_overlap(a: ByteSpan, b: ByteSpan) -> bool {
    a.start < a.end && b.start < b.end && a.start < b.end && b.start < a.end
}

fn any_spans_overlap(spans: &[ByteSpan]) -> bool {
    for (i, a) in spans.iter().enumerate() {
        for b in spans.iter().skip(i + 1) {
            if spans_overlap(*a, *b) {
                return true;
            }
        }
    }
    false
}

fn header_ok(version: u32, size: u32, expected: usize) -> Result<(), i32> {
    if size as usize != expected {
        return Err(MALFORMED);
    }
    if version != ABI_VERSION {
        return Err(crate::VERSION_MISMATCH);
    }
    Ok(())
}

unsafe fn read_checked_input_struct<T: Copy>(ptr: *const T) -> Result<(T, ByteSpan), i32> {
    let Some(span) = byte_span(ptr, 1) else {
        return Err(MALFORMED);
    };
    // SAFETY: `byte_span` verified non-null, alignment, and non-wrapping size.
    let val = unsafe { ptr.read() };
    Ok((val, span))
}

unsafe fn read_borrowed_text<'a>(ptr: *const u8, len: usize) -> Result<(&'a str, ByteSpan), i32> {
    if len > MAX_TEXT_BYTES_V1 {
        return Err(MALFORMED);
    }
    let Some(span) = byte_span(ptr, len) else {
        return Err(MALFORMED);
    };
    if len == 0 {
        return Ok(("", span));
    }
    // SAFETY: `byte_span` verified non-null, aligned, bounded, and non-wrapping.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    match std::str::from_utf8(slice) {
        Ok(s) if !s.contains('\0') => Ok((s, span)),
        _ => Err(MALFORMED),
    }
}

struct ParsedContext {
    cplane: CPlane,
    unit: String,
    operands: Vec<CurveOperandFactV1>,
    input_spans: Vec<ByteSpan>,
}

unsafe fn read_context(ptr: *const CloseCurvesContextRecord) -> Result<ParsedContext, i32> {
    if ptr.is_null() {
        return Ok(ParsedContext {
            cplane: CPlane::WORLD_TOP,
            unit: "Millimeters".into(),
            operands: Vec::new(),
            input_spans: Vec::new(),
        });
    }
    // SAFETY: validated in `read_checked_input_struct`.
    let (ctx, ctx_span) = unsafe { read_checked_input_struct(ptr)? };
    header_ok(ctx.version, ctx.size, size_of::<CloseCurvesContextRecord>())?;
    if ctx.reserved != 0 || ctx.reserved2 != 0 {
        return Err(MALFORMED);
    }
    let cplane = CPlane {
        origin: ctx.origin,
        x: ctx.xaxis,
        y: ctx.yaxis,
        z: ctx.zaxis,
    };
    if !valid_cplane(&cplane) {
        return Err(MALFORMED);
    }
    // SAFETY: validated in `read_borrowed_text`.
    let (unit, unit_span) = unsafe { read_borrowed_text(ctx.model_unit, ctx.model_unit_len)? };
    if unit.is_empty() {
        return Err(MALFORMED);
    }
    if ctx.operands_len > MAX_BATCH_ITEMS_V1 {
        return Err(LIMIT);
    }
    let Some(ops_span) = byte_span(ctx.operands, ctx.operands_len) else {
        return Err(MALFORMED);
    };
    let mut input_spans = Vec::with_capacity(3 + ctx.operands_len);
    input_spans.push(ctx_span);
    input_spans.push(unit_span);
    input_spans.push(ops_span);

    let mut operands = Vec::with_capacity(ctx.operands_len);
    let mut seen_ids = BTreeSet::new();
    for i in 0..ctx.operands_len {
        // SAFETY: `ops_span` verified `ctx.operands_len` aligned, non-wrapping records.
        let rec = unsafe { ctx.operands.add(i).read() };
        header_ok(rec.version, rec.size, size_of::<CloseCurvesOperandRecord>())?;
        if rec.reserved != 0 || (rec.flags & !OPERAND_KNOWN_FLAGS) != 0 {
            return Err(MALFORMED);
        }
        let Some(geometry_kind) = OperandGeometryKindV1::from_raw(rec.geometry_kind) else {
            return Err(MALFORMED);
        };
        let Some(authority) = CurveAuthorityV1::from_raw(rec.authority) else {
            return Err(MALFORMED);
        };
        if rec.object_id == [0; 16] || !seen_ids.insert(rec.object_id) {
            return Err(MALFORMED);
        }
        if !rec
            .start_point
            .iter()
            .chain(rec.end_point.iter())
            .all(|v| v.is_finite())
        {
            return Err(MALFORMED);
        }
        // SAFETY: validated in `read_borrowed_text`.
        let (name, name_span) = unsafe { read_borrowed_text(rec.name, rec.name_len)? };
        if name.is_empty() {
            return Err(MALFORMED);
        }
        input_spans.push(name_span);
        operands.push(CurveOperandFactV1 {
            object_id: rec.object_id,
            revision: rec.revision,
            name: name.to_owned(),
            geometry_kind,
            authority,
            recipe_valid: (rec.flags & OPERAND_FLAG_RECIPE_VALID) != 0,
            supports_in_place_endpoint_edit: (rec.flags & OPERAND_FLAG_SUPPORTS_ENDPOINT_EDIT) != 0,
            supports_join_line_replace: (rec.flags & OPERAND_FLAG_SUPPORTS_JOIN_LINE) != 0,
            is_closed: (rec.flags & OPERAND_FLAG_IS_CLOSED) != 0,
            is_periodic: (rec.flags & OPERAND_FLAG_IS_PERIODIC) != 0,
            control_point_count: rec.control_point_count,
            start_point: rec.start_point,
            end_point: rec.end_point,
            layer_index: rec.layer_index,
        });
    }
    Ok(ParsedContext {
        cplane,
        unit: unit.to_owned(),
        operands,
        input_spans,
    })
}

struct ValidatedReplyOut {
    ptr: *mut CloseCurvesReplyRecord,
    prompt: *mut u8,
    prompt_capacity: usize,
    message: *mut u8,
    message_capacity: usize,
    spans: [ByteSpan; 3],
}

unsafe fn validate_reply_out(out: *mut CloseCurvesReplyRecord) -> Result<ValidatedReplyOut, i32> {
    let Some(out_span) = byte_span(out.cast_const(), 1) else {
        return Err(MALFORMED);
    };
    // SAFETY: `out_span` verified non-null, aligned, and readable for header/capacity fields.
    let (version, size, prompt, prompt_capacity, message, message_capacity) = unsafe {
        (
            addr_of!((*out).version).read(),
            addr_of!((*out).size).read(),
            addr_of!((*out).prompt).read(),
            addr_of!((*out).prompt_capacity).read(),
            addr_of!((*out).message).read(),
            addr_of!((*out).message_capacity).read(),
        )
    };
    header_ok(version, size, size_of::<CloseCurvesReplyRecord>())?;
    let Some(prompt_span) = byte_span(prompt.cast_const(), prompt_capacity) else {
        return Err(MALFORMED);
    };
    let Some(message_span) = byte_span(message.cast_const(), message_capacity) else {
        return Err(MALFORMED);
    };
    let spans = [out_span, prompt_span, message_span];
    if any_spans_overlap(&spans) {
        return Err(MALFORMED);
    }
    Ok(ValidatedReplyOut {
        ptr: out,
        prompt,
        prompt_capacity,
        message,
        message_capacity,
        spans,
    })
}

unsafe fn write_reply_out(out: &ValidatedReplyOut, reply: &SessionReplyV1) -> Result<(), i32> {
    let prompt_bytes = reply.prompt.as_bytes();
    let msg_bytes = reply.message.as_bytes();
    if prompt_bytes.len() > out.prompt_capacity || msg_bytes.len() > out.message_capacity {
        // SAFETY: `out.ptr` validated by `validate_reply_out`. Only required lengths are written.
        unsafe {
            addr_of_mut!((*out.ptr).prompt_len).write(prompt_bytes.len());
            addr_of_mut!((*out.ptr).message_len).write(msg_bytes.len());
        }
        return Err(CAPACITY);
    }
    // SAFETY: capacities and non-overlapping spans were verified before any write.
    unsafe {
        if !prompt_bytes.is_empty() {
            std::ptr::copy_nonoverlapping(prompt_bytes.as_ptr(), out.prompt, prompt_bytes.len());
        }
        if !msg_bytes.is_empty() {
            std::ptr::copy_nonoverlapping(msg_bytes.as_ptr(), out.message, msg_bytes.len());
        }
        addr_of_mut!((*out.ptr).prompt_len).write(prompt_bytes.len());
        addr_of_mut!((*out.ptr).message_len).write(msg_bytes.len());
        addr_of_mut!((*out.ptr).request).write(reply.request);
        addr_of_mut!((*out.ptr).document_revision).write(reply.revision);
        addr_of_mut!((*out.ptr).transition).write(reply.transition as u32);
        addr_of_mut!((*out.ptr).flags).write(if reply.clear_selection {
            REPLY_CLEAR_SELECTION
        } else {
            0
        });
        addr_of_mut!((*out.ptr).reserved).write(0);
        match &reply.effect {
            Some(eff) => {
                addr_of_mut!((*out.ptr).effect_kind).write(EFFECT_CLOSE_CURVES_BATCH_V1);
                addr_of_mut!((*out.ptr).effect).write(eff.id);
                addr_of_mut!((*out.ptr).effect_revision).write(eff.base_revision);
            }
            None => {
                addr_of_mut!((*out.ptr).effect_kind).write(0);
                addr_of_mut!((*out.ptr).effect).write(0);
                addr_of_mut!((*out.ptr).effect_revision).write(0);
            }
        }
    }
    Ok(())
}

struct RegistryEntry {
    generation: u32,
    session: CloseCurvesSession,
}

struct SessionRegistry {
    next_generation: u32,
    slots: Vec<Option<RegistryEntry>>,
}

impl SessionRegistry {
    fn get(&mut self, handle: CloseCurvesSessionHandle) -> Option<&mut RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }

    fn get_ref(&self, handle: CloseCurvesSessionHandle) -> Option<&RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get(index)?.as_ref()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

static CLOSE_CURVES_REGISTRY: Mutex<SessionRegistry> = Mutex::new(SessionRegistry {
    next_generation: 1,
    slots: Vec::new(),
});

fn guarded<T: Copy>(fallback: T, f: impl FnOnce(&mut SessionRegistry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match CLOSE_CURVES_REGISTRY.lock() {
        Ok(mut reg) => f(&mut reg),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

pub extern "C" fn close_curves_v1_abi_version() -> u32 {
    ABI_VERSION
}

/// Create a family-local `CloseCrv` session.
///
/// # Safety
/// `config`, its nested spans, and `out_reply` must satisfy the C ABI contract
/// (non-null, aligned, non-overlapping, bounded). Uninitialized output fields of
/// `out_reply` are never read and are written via `ptr::write`.
pub unsafe extern "C" fn close_curves_v1_session_create(
    config: *const CloseCurvesSessionConfig,
    out_reply: *mut CloseCurvesReplyRecord,
) -> CloseCurvesSessionResult {
    let fail = |status| CloseCurvesSessionResult {
        status,
        session: CloseCurvesSessionHandle::default(),
    };
    let (cfg, cfg_span) = match unsafe { read_checked_input_struct(config) } {
        Ok(v) => v,
        Err(s) => return fail(s),
    };
    if let Err(s) = header_ok(cfg.version, cfg.size, size_of::<CloseCurvesSessionConfig>()) {
        return fail(s);
    }
    if cfg.reserved != 0 || cfg.family_id != FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1 {
        return fail(MALFORMED);
    }
    let ctx = match unsafe { read_context(cfg.context) } {
        Ok(c) => c,
        Err(s) => return fail(s),
    };
    let reply_out = match unsafe { validate_reply_out(out_reply) } {
        Ok(r) => r,
        Err(s) => return fail(s),
    };
    for in_span in std::iter::once(&cfg_span).chain(ctx.input_spans.iter()) {
        for out_span in &reply_out.spans {
            if spans_overlap(*in_span, *out_span) {
                return fail(MALFORMED);
            }
        }
    }

    let (session, reply) = match CloseCurvesSession::new(
        cfg.document_revision,
        ctx.cplane,
        &ctx.unit,
        &ctx.operands,
    ) {
        Ok(pair) => pair,
        Err(e) => return fail(e.to_status()),
    };

    guarded(fail(FAILED), |reg| {
        let slot = reg
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(reg.slots.len());
        if slot >= MAX_SESSIONS_V1 {
            return fail(LIMIT);
        }
        let Some(next_gen) = reg.next_generation.checked_add(1) else {
            return fail(LIMIT);
        };
        if let Err(status) = unsafe { write_reply_out(&reply_out, &reply) } {
            return fail(status);
        }
        let generation = reg.next_generation;
        reg.next_generation = next_gen;
        let entry = Some(RegistryEntry {
            generation,
            session,
        });
        if let Some(target) = reg.slots.get_mut(slot) {
            *target = entry;
        } else {
            reg.slots.push(entry);
        }
        CloseCurvesSessionResult {
            status: OK,
            session: CloseCurvesSessionHandle {
                slot: slot as u32 + 1,
                generation,
            },
        }
    })
}

/// Feed one input into an existing `CloseCrv` session.
///
/// # Safety
/// `input`, its nested spans, and `out_reply` must be non-null, aligned, and non-overlapping.
pub unsafe extern "C" fn close_curves_v1_session_feed(
    session: CloseCurvesSessionHandle,
    input: *const CloseCurvesInputRecord,
    out_reply: *mut CloseCurvesReplyRecord,
) -> i32 {
    let (inp, inp_span) = match unsafe { read_checked_input_struct(input) } {
        Ok(v) => v,
        Err(s) => return s,
    };
    if let Err(s) = header_ok(inp.version, inp.size, size_of::<CloseCurvesInputRecord>()) {
        return s;
    }
    if inp.reserved != 0 {
        return MALFORMED;
    }
    let (parsed_input, text_span) = match inp.kind {
        INPUT_ENTER => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            (SessionInputV1::Enter, ByteSpan { start: 0, end: 0 })
        }
        INPUT_CANCEL => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            (SessionInputV1::Cancel, ByteSpan { start: 0, end: 0 })
        }
        INPUT_UNDO_PICK => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            (SessionInputV1::UndoPick, ByteSpan { start: 0, end: 0 })
        }
        INPUT_TEXT => {
            let (s, sp) = match unsafe { read_borrowed_text(inp.text, inp.text_len) } {
                Ok(v) => v,
                Err(status) => return status,
            };
            (SessionInputV1::Text(s.to_owned()), sp)
        }
        _ => return MALFORMED,
    };
    let ctx = match unsafe { read_context(inp.context) } {
        Ok(c) => c,
        Err(s) => return s,
    };
    let reply_out = match unsafe { validate_reply_out(out_reply) } {
        Ok(r) => r,
        Err(s) => return s,
    };
    for in_span in [inp_span, text_span].iter().chain(ctx.input_spans.iter()) {
        for out_span in &reply_out.spans {
            if spans_overlap(*in_span, *out_span) {
                return MALFORMED;
            }
        }
    }

    guarded(FAILED, |reg| {
        let Some(entry) = reg.get(session) else {
            return STALE;
        };
        let (next, reply) = match entry.session.feed(
            inp.request,
            inp.document_revision,
            parsed_input,
            ctx.cplane,
            &ctx.unit,
            &ctx.operands,
        ) {
            Ok(pair) => pair,
            Err(e) => return e.to_status(),
        };
        if let Err(status) = unsafe { write_reply_out(&reply_out, &reply) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Claim a pending `CloseCrv` batch effect.
///
/// # Safety
/// `out_claim` must point to a valid, aligned `CloseCurvesClaimRecord` with initialized
/// `version`, `size`, `request`, `effect`, `document_revision`, and `reserved` fields.
pub unsafe extern "C" fn close_curves_v1_session_claim(
    session: CloseCurvesSessionHandle,
    out_claim: *mut CloseCurvesClaimRecord,
) -> i32 {
    if byte_span(out_claim.cast_const(), 1).is_none() {
        return MALFORMED;
    }
    // SAFETY: validated non-null, aligned, non-wrapping. Only input header fields read.
    let (version, size, request, effect, document_revision, reserved) = unsafe {
        (
            addr_of!((*out_claim).version).read(),
            addr_of!((*out_claim).size).read(),
            addr_of!((*out_claim).request).read(),
            addr_of!((*out_claim).effect).read(),
            addr_of!((*out_claim).document_revision).read(),
            addr_of!((*out_claim).reserved).read(),
        )
    };
    if let Err(s) = header_ok(version, size, size_of::<CloseCurvesClaimRecord>()) {
        return s;
    }
    if reserved != [0u8; 7] {
        return MALFORMED;
    }

    guarded(FAILED, |reg| {
        let Some(entry) = reg.get(session) else {
            return STALE;
        };
        let (next, pending) = match entry.session.claim(request, effect, document_revision) {
            Ok(pair) => pair,
            Err(e) => return e.to_status(),
        };
        // SAFETY: `out_claim` is valid and aligned; pure-out fields written via `ptr::write`.
        unsafe {
            addr_of_mut!((*out_claim).family_id).write(pending.packet.family_id);
            addr_of_mut!((*out_claim).effect_kind).write(EFFECT_CLOSE_CURVES_BATCH_V1);
            addr_of_mut!((*out_claim).effect_revision).write(pending.base_revision);
            addr_of_mut!((*out_claim).tolerance).write(pending.packet.tolerance);
            addr_of_mut!((*out_claim).close_wide_gaps_with_line)
                .write(u8::from(pending.packet.close_wide_gaps_with_line));
            addr_of_mut!((*out_claim).added_segments).write(pending.packet.counts.added_segments);
            addr_of_mut!((*out_claim).moved_endpoints).write(pending.packet.counts.moved_endpoints);
            addr_of_mut!((*out_claim).left_open).write(pending.packet.counts.left_open);
            addr_of_mut!((*out_claim).not_curves).write(pending.packet.counts.not_curves);
            addr_of_mut!((*out_claim).already_closed).write(pending.packet.counts.already_closed);
            addr_of_mut!((*out_claim).operation_count)
                .write(pending.packet.operations.len() as u32);
        }
        entry.session = next;
        OK
    })
}

/// Read the pending typed `close_curves_command_v1` packet into caller-owned buffers.
///
/// Idempotent: returning `CAPACITY` writes only `operation_count`, `operations_written = 0`,
/// and `names_len`, without advancing state, allocating twice, or consuming the effect.
///
/// # Safety
/// `out_packet` must be non-null and aligned with initialized input fields (`version`, `size`,
/// `request`, `effect`, `reserved`, `operations`, `operations_capacity`, `names_buf`,
/// `names_capacity`). `operations` and `names_buf` must be aligned, writable for their
/// capacities, and mutually non-overlapping with `out_packet`.
pub unsafe extern "C" fn close_curves_v1_session_read_packet(
    session: CloseCurvesSessionHandle,
    out_packet: *mut CloseCurvesPacketHeader,
) -> i32 {
    let Some(hdr_span) = byte_span(out_packet.cast_const(), 1) else {
        return MALFORMED;
    };
    // SAFETY: `hdr_span` verified non-null, aligned, non-wrapping. Only input fields read.
    let (
        version,
        size,
        request,
        effect,
        reserved,
        operations,
        operations_capacity,
        names_buf,
        names_capacity,
    ) = unsafe {
        (
            addr_of!((*out_packet).version).read(),
            addr_of!((*out_packet).size).read(),
            addr_of!((*out_packet).request).read(),
            addr_of!((*out_packet).effect).read(),
            addr_of!((*out_packet).reserved).read(),
            addr_of!((*out_packet).operations).read(),
            addr_of!((*out_packet).operations_capacity).read(),
            addr_of!((*out_packet).names_buf).read(),
            addr_of!((*out_packet).names_capacity).read(),
        )
    };
    if let Err(s) = header_ok(version, size, size_of::<CloseCurvesPacketHeader>()) {
        return s;
    }
    if reserved != [0u8; 7] {
        return MALFORMED;
    }
    let Some(ops_span) = byte_span(operations.cast_const(), operations_capacity) else {
        return MALFORMED;
    };
    let Some(names_span) = byte_span(names_buf.cast_const(), names_capacity) else {
        return MALFORMED;
    };
    if any_spans_overlap(&[hdr_span, ops_span, names_span]) {
        return MALFORMED;
    }

    guarded(FAILED, |reg| {
        let Some(entry) = reg.get_ref(session) else {
            return STALE;
        };
        let pending = match entry.session.pending_effect(request, effect) {
            Ok(p) => p,
            Err(e) => return e.to_status(),
        };
        let packet = &pending.packet;
        let op_count = packet.operations.len();
        let mut total_names_bytes = 0usize;
        for op in &packet.operations {
            let Some(next_total) = total_names_bytes.checked_add(op.name().len()) else {
                return LIMIT;
            };
            total_names_bytes = next_total;
            if u32::try_from(op.name().len()).is_err() {
                return LIMIT;
            }
        }
        if u32::try_from(total_names_bytes).is_err() {
            return LIMIT;
        }

        // SAFETY: `out_packet` is valid, aligned, and non-overlapping with caller buffers.
        unsafe {
            addr_of_mut!((*out_packet).operation_count).write(op_count as u32);
            addr_of_mut!((*out_packet).names_len).write(total_names_bytes);
        }
        if op_count > operations_capacity || total_names_bytes > names_capacity {
            // SAFETY: capacity shortfall leaves payload buffers untouched and writes 0 written.
            unsafe {
                addr_of_mut!((*out_packet).operations_written).write(0);
            }
            return CAPACITY;
        }
        let mut name_cursor = 0usize;
        // SAFETY: capacities and non-overlapping spans verified above.
        unsafe {
            for (i, op) in packet.operations.iter().enumerate() {
                let name_bytes = op.name().as_bytes();
                let name_offset = name_cursor as u32;
                let name_len = name_bytes.len() as u32;
                if !name_bytes.is_empty() {
                    std::ptr::copy_nonoverlapping(
                        name_bytes.as_ptr(),
                        names_buf.add(name_cursor),
                        name_bytes.len(),
                    );
                }
                name_cursor += name_bytes.len();
                let rec = match op {
                    CloseCurveOperationV1::MoveEndpoint {
                        object_id,
                        object_revision,
                        layer_index,
                        control_point_index,
                        preserved_control_count,
                        target_point,
                        original_end_point,
                        gap,
                        ..
                    } => CloseCurvesOpRecord {
                        version: SCHEMA_VERSION_V1,
                        size: size_of::<CloseCurvesOpRecord>() as u32,
                        op_kind: OP_KIND_MOVE_ENDPOINT,
                        reserved: 0,
                        object_id: *object_id,
                        object_revision: *object_revision,
                        layer_index: *layer_index,
                        control_point_index: *control_point_index,
                        preserved_control_count: *preserved_control_count,
                        name_offset,
                        name_len,
                        reserved2: 0,
                        point_a: *target_point,
                        point_b: *original_end_point,
                        tolerance: packet.tolerance,
                        gap: *gap,
                    },
                    CloseCurveOperationV1::AddLineAndJoin {
                        object_id,
                        object_revision,
                        layer_index,
                        line_start,
                        line_end,
                        join_tolerance,
                        gap,
                        ..
                    } => CloseCurvesOpRecord {
                        version: SCHEMA_VERSION_V1,
                        size: size_of::<CloseCurvesOpRecord>() as u32,
                        op_kind: OP_KIND_ADD_LINE_AND_JOIN,
                        reserved: 0,
                        object_id: *object_id,
                        object_revision: *object_revision,
                        layer_index: *layer_index,
                        control_point_index: 0,
                        preserved_control_count: 0,
                        name_offset,
                        name_len,
                        reserved2: 0,
                        point_a: *line_start,
                        point_b: *line_end,
                        tolerance: *join_tolerance,
                        gap: *gap,
                    },
                };
                operations.add(i).write(rec);
            }
            addr_of_mut!((*out_packet).family_id).write(packet.family_id);
            addr_of_mut!((*out_packet).op_discriminator).write(packet.op_discriminator as u32);
            addr_of_mut!((*out_packet).document_revision).write(packet.document_revision);
            addr_of_mut!((*out_packet).tolerance).write(packet.tolerance);
            addr_of_mut!((*out_packet).close_wide_gaps_with_line)
                .write(u8::from(packet.close_wide_gaps_with_line));
            addr_of_mut!((*out_packet).added_segments).write(packet.counts.added_segments);
            addr_of_mut!((*out_packet).moved_endpoints).write(packet.counts.moved_endpoints);
            addr_of_mut!((*out_packet).left_open).write(packet.counts.left_open);
            addr_of_mut!((*out_packet).not_curves).write(packet.counts.not_curves);
            addr_of_mut!((*out_packet).already_closed).write(packet.counts.already_closed);
            addr_of_mut!((*out_packet).operations_written).write(op_count);
        }
        OK
    })
}

/// Acknowledge a claimed `CloseCrv` batch effect (`APPLIED`, `FAILED`, or `CANCELLED`).
///
/// # Safety
/// `outcome`, its text span, and `out_reply` must be non-null, aligned, and non-overlapping.
pub unsafe extern "C" fn close_curves_v1_session_resolve(
    session: CloseCurvesSessionHandle,
    outcome: *const CloseCurvesOutcomeRecord,
    out_reply: *mut CloseCurvesReplyRecord,
) -> i32 {
    let (out_rec, rec_span) = match unsafe { read_checked_input_struct(outcome) } {
        Ok(v) => v,
        Err(s) => return s,
    };
    if let Err(s) = header_ok(
        out_rec.version,
        out_rec.size,
        size_of::<CloseCurvesOutcomeRecord>(),
    ) {
        return s;
    }
    if out_rec.reserved != 0 {
        return MALFORMED;
    }
    let (text, text_span) = match unsafe { read_borrowed_text(out_rec.text, out_rec.text_len) } {
        Ok(v) => v,
        Err(s) => return s,
    };
    let parsed_outcome = match out_rec.outcome {
        OUTCOME_APPLIED => EffectOutcomeV1::Applied {
            revision: out_rec.document_revision,
            text,
        },
        OUTCOME_FAILED => EffectOutcomeV1::Failed {
            revision: out_rec.document_revision,
            reason: text,
        },
        OUTCOME_CANCELLED if text.is_empty() => EffectOutcomeV1::Cancelled {
            revision: out_rec.document_revision,
        },
        _ => return MALFORMED,
    };
    let reply_out = match unsafe { validate_reply_out(out_reply) } {
        Ok(r) => r,
        Err(s) => return s,
    };
    for in_span in &[rec_span, text_span] {
        for out_span in &reply_out.spans {
            if spans_overlap(*in_span, *out_span) {
                return MALFORMED;
            }
        }
    }

    guarded(FAILED, |reg| {
        let Some(entry) = reg.get(session) else {
            return STALE;
        };
        let (next, reply) =
            match entry
                .session
                .resolve(out_rec.request, out_rec.effect, parsed_outcome)
            {
                Ok(pair) => pair,
                Err(e) => return e.to_status(),
            };
        if let Err(status) = unsafe { write_reply_out(&reply_out, &reply) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Destroy a family-local session handle.
pub extern "C" fn close_curves_v1_session_destroy(session: CloseCurvesSessionHandle) -> i32 {
    guarded(FAILED, |reg| {
        if reg.get(session).is_none() {
            return STALE;
        }
        if let Some(index) = session.slot.checked_sub(1) {
            if let Some(slot) = reg.slots.get_mut(index as usize) {
                *slot = None;
            }
        }
        OK
    })
}

/// Count live sessions in the family-local registry (diagnostic only).
pub extern "C" fn close_curves_v1_session_count() -> u32 {
    guarded(u32::MAX, |reg| reg.slots.iter().flatten().count() as u32)
}
