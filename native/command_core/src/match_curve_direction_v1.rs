//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 native command session, typed packet, and consumer preflight contract for
//! `MatchCrvDir` (#701).
//!
//! Public source anchor: `narwhal3d/commands.py` (`MatchCrvDirCmd`).
//! Reuses `narwhal_pure_core::curve_direction::must_reverse` for orientation decisions; no second
//! curve-direction solver is implemented here.
//!
//! Reference documentation inspected: `commands/matchcrvdir.htm` ("Select curve to match:",
//! "Select curves to change:", no command options; if the reference curve is included in the
//! targets it is skipped).
//!
//! Compatibility choices not settled by reference documentation are marked `OURS:`:
//! - versioned, size-tagged binary packet (`match_curve_direction_v1`) with family/op
//!   discriminators, correlation IDs, document revision, and explicit empty options;
//! - resource limits (`MAX_TARGETS_V1`, `MAX_SAMPLES_PER_CURVE_V1`, `MAX_TEXT_BYTES_V1`,
//!   `MAX_PAYLOAD_BYTES_V1`);
//! - strict rejection of display proxies / tessellated triangles and preservation of the
//!   master-bearing named refusal until exact master reversal is separately qualified;
//! - atomic whole-batch refusal preflight before any reversal effect is emitted, and atomic
//!   consumer preflight rollback on final-target failure.
//!
//! This module is an offline native foundation local to `command_core`. Production activation
//! (`Catalog::NATIVE`, `#[no_mangle]` export registration in `application_core`, host SDK curve
//! writer qualification, and Python retirement) remains deferred.

use crate::{
    BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, LIMIT, MALFORMED, OK, OUT_OF_ORDER, STALE,
    UNSUPPORTED, VERSION_MISMATCH,
};
use narwhal_pure_core::curve_direction::{
    must_reverse, Samples, ERR_KIND_MISMATCH, ERR_NO_DIRECTION, ERR_REFERENCE_NO_PLANE,
    ERR_TARGET_NO_PLANE, MAX_SAMPLES,
};
use std::collections::BTreeSet;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

/// V1 schema version required by every input, event, packet, plan, and C-ABI record.
pub const SCHEMA_VERSION_V1: u32 = 1;

/// Magic header for serialized `match_curve_direction_v1` binary packets (`"MCD1"`).
pub const PACKET_MAGIC_V1: [u8; 4] = *b"MCD1";

/// Family discriminator for `MatchCrvDir` (`OURS:`).
pub const FAMILY_MATCH_CURVE_DIRECTION_V1: u32 = 1;

/// Operation discriminator for matching target curve directions to a reference curve (`OURS:`).
pub const OP_MATCH_CURVE_DIRECTION_V1: u32 = 1;

/// OURS: maximum target curves accepted in one batch.
pub const MAX_TARGETS_V1: usize = 65_536;

/// Maximum samples per curve (pinned to `narwhal_pure_core::curve_direction::MAX_SAMPLES`).
pub const MAX_SAMPLES_PER_CURVE_V1: usize = MAX_SAMPLES;

/// OURS: maximum UTF-8 bytes in any single text field.
pub const MAX_TEXT_BYTES_V1: usize = 16_384;

/// OURS: maximum aggregate payload bytes across one packet or batch.
pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

/// Maximum concurrent C-ABI sessions in the family-local registry.
pub const SESSIONS_LIMIT_V1: usize = 64;

/// MEASURED (`commands.py:MatchCrvDirCmd`): prompt for the reference curve.
pub const PROMPT_SELECT_REFERENCE: &str = "Select curve to match:";

/// MEASURED (`commands.py:MatchCrvDirCmd`): prompt for the target curves.
pub const PROMPT_SELECT_TARGETS: &str = "Select curves to change:";

/// MEASURED (`commands.py:Command._feed_objects_step`): message on empty Enter with no selection.
pub const MSG_NOTHING_SELECTED: &str = "Nothing selected";

/// MEASURED (`commands.py:MatchCrvDirCmd`): cancellation message.
pub const MSG_CANCELLED: &str = "MatchCrvDir cancelled";

/// MEASURED (`commands.py:MatchCrvDirCmd`): message when all selected targets were the reference.
pub const MSG_NO_CURVES_TO_CHANGE: &str =
    "MatchCrvDir: no curves to change (the curve to match was skipped)";

/// MEASURED (`commands.py:_flip_refusal` / `MatchCrvDirCmd`): master-bearing refusal suffix.
pub const MSG_MASTER_REFUSAL_SUFFIX: &str =
    "has an analytic master; Flip/Reverse of it is not implemented yet -- flipping the display proxy alone would leave the master unflipped";

/// Stable 16-byte object identifier (all-zero is nil/invalid).
pub type ObjectIdV1 = [u8; 16];

/// Stable 16-byte document identifier (all-zero is nil/invalid).
pub type DocumentIdV1 = [u8; 16];

/// Three-dimensional point in world coordinates.
pub type Point3 = [f64; 3];

/// Exact geometry classification reported by the host/document resolution layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GeometryKindV1 {
    Curve = 1,
    Surface = 2,
    Polysurface = 3,
    Solid = 4,
    Mesh = 5,
    Point = 6,
    DisplayProxy = 7,
    Other = 8,
}

impl GeometryKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Curve),
            2 => Some(Self::Surface),
            3 => Some(Self::Polysurface),
            4 => Some(Self::Solid),
            5 => Some(Self::Mesh),
            6 => Some(Self::Point),
            7 => Some(Self::DisplayProxy),
            8 => Some(Self::Other),
            _ => None,
        }
    }
}

/// Explicit family options for `MatchCrvDir` (`OURS:` none declared; reserved bits must be 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchCrvDirOptionsV1 {
    pub reserved: u32,
}

impl MatchCrvDirOptionsV1 {
    pub fn validate(&self, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        if self.reserved != 0 {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                FamilyFieldV1::Options,
                "MatchCrvDir options reserved bits must be zero",
                false,
            ));
        }
        Ok(())
    }
}

/// Session-local correlation header carried across all V1 records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CorrelationV1 {
    pub session_id: u64,
    pub request_id: u64,
    pub document_id: DocumentIdV1,
    pub document_revision: u64,
}

/// Service-request correlation for resolving named curves from the host document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceCorrelationV1 {
    pub session_id: u64,
    pub service_request_id: u64,
    pub document_id: DocumentIdV1,
    pub base_revision: u64,
}

/// Typed error codes for `match_curve_direction_v1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCodeV1 {
    UnsupportedVersion,
    Malformed,
    InvalidIdentity,
    StaleRevision,
    DuplicateRequest,
    OutOfOrderRequest,
    ReplyMismatch,
    UnexpectedService,
    NonFinite,
    LimitExceeded,
    UnsupportedOption,
    Busy,
    AlreadyComplete,
    DuplicateClaim,
    Refused,
}

/// Typed field discriminator for errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FamilyFieldV1 {
    SchemaVersion,
    Family,
    Operation,
    Options,
    Correlation,
    SessionId,
    RequestId,
    DocumentId,
    DocumentRevision,
    EffectId,
    ServiceRequestId,
    Reference,
    Targets,
    Samples,
    GeometryKind,
    DisplayProxy,
    Text,
    Payload,
    Packet,
    Outcome,
}

/// Structured error returned by the V1 session and packet validators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorV1 {
    pub schema_version: u32,
    pub code: ErrorCodeV1,
    pub correlation: Option<CorrelationV1>,
    pub field: FamilyFieldV1,
    pub diagnostic: String,
    pub retryable: bool,
}

/// Sampled exact curve coordinates supplied by the host/exact-curve reader.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveSampleSetV1 {
    pub closed: bool,
    pub points: Vec<Point3>,
}

impl CurveSampleSetV1 {
    pub fn validate(&self, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        if self.points.len() > MAX_SAMPLES_PER_CURVE_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Samples,
                "curve sample count exceeds MAX_SAMPLES_PER_CURVE_V1",
                false,
            ));
        }
        if self.points.len() < 3 {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                FamilyFieldV1::Samples,
                "curve sample set requires at least 3 samples",
                false,
            ));
        }
        if self
            .points
            .iter()
            .flat_map(|p| p.iter())
            .any(|v| !v.is_finite())
        {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::Samples,
                "curve samples must be finite",
                false,
            ));
        }
        Ok(())
    }
}

/// Resolved operand candidate for reference or target inspection.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveCandidateV1 {
    pub object_id: ObjectIdV1,
    pub revision: u64,
    pub name: String,
    pub found: bool,
    pub geometry_kind: GeometryKindV1,
    pub is_display_proxy: bool,
    pub has_master: bool,
    pub flip_refusal: Option<String>,
    pub samples: Option<CurveSampleSetV1>,
}

/// Stable object identity + revision carried inside a claimable packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperandIdentityV1 {
    pub object_id: ObjectIdV1,
    pub revision: u64,
    pub name: String,
}

/// Per-target classification recorded in the packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TargetDecisionKindV1 {
    Reverse = 1,
    Unchanged = 2,
    SkippedReference = 3,
}

impl TargetDecisionKindV1 {
    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Reverse),
            2 => Some(Self::Unchanged),
            3 => Some(Self::SkippedReference),
            _ => None,
        }
    }
}

/// Ordered entry inside [`MatchCurveDirectionPacketV1`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetPlanEntryV1 {
    pub operand: OperandIdentityV1,
    pub decision: TargetDecisionKindV1,
}

/// History intent for acknowledged changes (`OURS:` uses the host's single Undo record).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum HistoryIntentV1 {
    NoNewRecord = 0,
    ExistingSingleRecordOnApply = 1,
}

/// Versioned, claimable typed packet emitted once whole-batch refusal preflight succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchCurveDirectionPacketV1 {
    pub schema_version: u32,
    pub family: u32,
    pub operation: u32,
    pub options: MatchCrvDirOptionsV1,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_id: DocumentIdV1,
    pub base_revision: u64,
    pub reference: OperandIdentityV1,
    pub ordered_targets: Vec<TargetPlanEntryV1>,
    pub reverse_targets: Vec<OperandIdentityV1>,
    pub reverse_count: u32,
    pub matching_count: u32,
    pub skipped_reference_count: u32,
    pub history_intent: HistoryIntentV1,
}

impl MatchCurveDirectionPacketV1 {
    /// Validate packet version, discriminators, identities, bounds, and counts.
    pub fn validate(&self) -> Result<(), ErrorV1> {
        let corr = Some(CorrelationV1 {
            session_id: self.session_id,
            request_id: self.request_id,
            document_id: self.document_id,
            document_revision: self.base_revision,
        });
        if self.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                "unsupported packet schema_version",
                false,
            ));
        }
        if self.family != FAMILY_MATCH_CURVE_DIRECTION_V1 {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                FamilyFieldV1::Family,
                "unexpected packet family discriminator",
                false,
            ));
        }
        if self.operation != OP_MATCH_CURVE_DIRECTION_V1 {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                FamilyFieldV1::Operation,
                "unexpected packet operation discriminator",
                false,
            ));
        }
        self.options.validate(corr)?;
        if self.session_id == 0
            || self.request_id == 0
            || self.effect_id == 0
            || self.document_id == [0u8; 16]
            || self.reference.object_id == [0u8; 16]
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Correlation,
                "packet identifiers must be non-zero",
                false,
            ));
        }
        if self.ordered_targets.len() > MAX_TARGETS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Targets,
                "packet targets exceed MAX_TARGETS_V1",
                false,
            ));
        }
        validate_text(&self.reference.name, corr, FamilyFieldV1::Reference)?;
        let mut rev_expected = Vec::new();
        let mut rev_count = 0u32;
        let mut match_count = 0u32;
        let mut skip_count = 0u32;
        let mut payload = self.reference.name.len();
        for entry in &self.ordered_targets {
            if entry.operand.object_id == [0u8; 16] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Targets,
                    "packet target object_id must be non-zero",
                    false,
                ));
            }
            validate_text(&entry.operand.name, corr, FamilyFieldV1::Targets)?;
            payload = payload
                .checked_add(entry.operand.name.len())
                .ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Payload,
                        "packet payload overflow",
                        false,
                    )
                })?;
            match entry.decision {
                TargetDecisionKindV1::Reverse => {
                    rev_count = rev_count.saturating_add(1);
                    rev_expected.push(entry.operand.clone());
                }
                TargetDecisionKindV1::Unchanged => {
                    match_count = match_count.saturating_add(1);
                }
                TargetDecisionKindV1::SkippedReference => {
                    skip_count = skip_count.saturating_add(1);
                }
            }
        }
        if payload > MAX_PAYLOAD_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Payload,
                "packet payload exceeds MAX_PAYLOAD_BYTES_V1",
                false,
            ));
        }
        if rev_count == 0
            || rev_count != self.reverse_count
            || match_count != self.matching_count
            || skip_count != self.skipped_reference_count
            || rev_expected != self.reverse_targets
            || self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply
        {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                FamilyFieldV1::Packet,
                "packet summary counts or reverse targets are inconsistent",
                false,
            ));
        }
        Ok(())
    }

    /// Encode this packet into a bounded, self-delimiting binary wire representation.
    pub fn encode(&self) -> Result<Vec<u8>, ErrorV1> {
        self.validate()?;
        let mut out = Vec::with_capacity(128);
        out.extend_from_slice(&PACKET_MAGIC_V1);
        out.extend_from_slice(&self.schema_version.to_le_bytes());
        let size_pos = out.len();
        out.extend_from_slice(&0u32.to_le_bytes()); // total_size patched below
        out.extend_from_slice(&self.family.to_le_bytes());
        out.extend_from_slice(&self.operation.to_le_bytes());
        out.extend_from_slice(&self.options.reserved.to_le_bytes());
        out.extend_from_slice(&self.session_id.to_le_bytes());
        out.extend_from_slice(&self.request_id.to_le_bytes());
        out.extend_from_slice(&self.effect_id.to_le_bytes());
        out.extend_from_slice(&self.document_id);
        out.extend_from_slice(&self.base_revision.to_le_bytes());
        out.extend_from_slice(&(self.history_intent as u32).to_le_bytes());
        out.extend_from_slice(&self.reverse_count.to_le_bytes());
        out.extend_from_slice(&self.matching_count.to_le_bytes());
        out.extend_from_slice(&self.skipped_reference_count.to_le_bytes());
        write_operand(&mut out, &self.reference)?;
        let count = u32::try_from(self.ordered_targets.len()).map_err(|_| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                None,
                FamilyFieldV1::Targets,
                "target count exceeds u32",
                false,
            )
        })?;
        out.extend_from_slice(&count.to_le_bytes());
        for entry in &self.ordered_targets {
            out.push(entry.decision as u8);
            write_operand(&mut out, &entry.operand)?;
        }
        let total = u32::try_from(out.len()).map_err(|_| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                None,
                FamilyFieldV1::Payload,
                "encoded packet exceeds u32",
                false,
            )
        })?;
        if let Some(slot) = out.get_mut(size_pos..size_pos + 4) {
            slot.copy_from_slice(&total.to_le_bytes());
        }
        Ok(out)
    }

    /// Decode and validate a serialized packet byte slice.
    pub fn decode(bytes: &[u8]) -> Result<Self, ErrorV1> {
        let mut cursor = ByteReader::new(bytes);
        let magic = cursor.read_array::<4>()?;
        if magic != PACKET_MAGIC_V1 {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Packet,
                "invalid packet magic",
                false,
            ));
        }
        let schema_version = cursor.read_u32()?;
        if schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "unsupported packet schema_version",
                false,
            ));
        }
        let total_size = cursor.read_u32()? as usize;
        if total_size != bytes.len() {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Packet,
                "packet size tag does not match byte length",
                false,
            ));
        }
        let family = cursor.read_u32()?;
        let operation = cursor.read_u32()?;
        let reserved = cursor.read_u32()?;
        let session_id = cursor.read_u64()?;
        let request_id = cursor.read_u64()?;
        let effect_id = cursor.read_u64()?;
        let document_id = cursor.read_array::<16>()?;
        let base_revision = cursor.read_u64()?;
        let history_raw = cursor.read_u32()?;
        let history_intent = match history_raw {
            1 => HistoryIntentV1::ExistingSingleRecordOnApply,
            _ => {
                return Err(make_error(
                    ErrorCodeV1::Malformed,
                    None,
                    FamilyFieldV1::Packet,
                    "invalid packet history intent",
                    false,
                ))
            }
        };
        let reverse_count = cursor.read_u32()?;
        let matching_count = cursor.read_u32()?;
        let skipped_reference_count = cursor.read_u32()?;
        let reference = read_operand(&mut cursor)?;
        let count = cursor.read_u32()? as usize;
        if count > MAX_TARGETS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                None,
                FamilyFieldV1::Targets,
                "packet targets exceed MAX_TARGETS_V1",
                false,
            ));
        }
        let mut ordered_targets = Vec::with_capacity(count);
        let mut reverse_targets = Vec::new();
        for _ in 0..count {
            let decision_raw = cursor.read_u8()?;
            let decision = TargetDecisionKindV1::from_raw(decision_raw).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::Malformed,
                    None,
                    FamilyFieldV1::Packet,
                    "invalid target decision tag",
                    false,
                )
            })?;
            let operand = read_operand(&mut cursor)?;
            if decision == TargetDecisionKindV1::Reverse {
                reverse_targets.push(operand.clone());
            }
            ordered_targets.push(TargetPlanEntryV1 { operand, decision });
        }
        if !cursor.is_empty() {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Packet,
                "trailing bytes after packet",
                false,
            ));
        }
        let packet = Self {
            schema_version,
            family,
            operation,
            options: MatchCrvDirOptionsV1 { reserved },
            session_id,
            request_id,
            effect_id,
            document_id,
            base_revision,
            reference,
            ordered_targets,
            reverse_targets,
            reverse_count,
            matching_count,
            skipped_reference_count,
            history_intent,
        };
        packet.validate()?;
        Ok(packet)
    }
}

/// Initial session snapshot passed to [`Session::begin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeginInputV1 {
    pub schema_version: u32,
    pub correlation: CorrelationV1,
    pub options: MatchCrvDirOptionsV1,
}

/// Input variants accepted by [`Session::feed`].
#[derive(Clone, Debug, PartialEq)]
pub enum InputValueV1 {
    Enter {
        selection: Vec<String>,
    },
    Cancel,
    Text {
        text: String,
    },
    Option {
        name: String,
    },
    CurvesResolved {
        service_correlation: ServiceCorrelationV1,
        reference: CurveCandidateV1,
        targets: Vec<CurveCandidateV1>,
    },
    ResolvedBatch {
        reference: CurveCandidateV1,
        targets: Vec<CurveCandidateV1>,
    },
}

/// Versioned event passed to [`Session::feed`].
#[derive(Clone, Debug, PartialEq)]
pub struct EventV1 {
    pub schema_version: u32,
    pub correlation: CorrelationV1,
    pub value: InputValueV1,
}

/// Prompt steps for `MatchCrvDir`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum StepKindV1 {
    SelectReference = 1,
    SelectTargets = 2,
}

/// Resolution query emitted once the user confirms targets by name/selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveCurvesRequestV1 {
    pub schema_version: u32,
    pub service_correlation: ServiceCorrelationV1,
    pub reference_name: String,
    pub target_names: Vec<String>,
}

/// Consumer acknowledgement passed to [`Session::resolve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectOutcomeV1 {
    Applied {
        request_id: u64,
        effect_id: u64,
        new_revision: u64,
        reversed_ids: Vec<ObjectIdV1>,
    },
    Failed {
        request_id: u64,
        effect_id: u64,
        revision: u64,
        reason: String,
    },
    Cancelled {
        request_id: u64,
        effect_id: u64,
        revision: u64,
    },
}

/// Outcome returned by [`Session::begin`], [`Session::feed`], and [`Session::resolve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepOutcomeV1 {
    Prompt {
        step: StepKindV1,
        prompt: String,
        message: Option<String>,
        clear_selection: bool,
    },
    AwaitResolution {
        request: ResolveCurvesRequestV1,
    },
    AwaitEffect {
        effect_id: u64,
        base_revision: u64,
        packet: MatchCurveDirectionPacketV1,
    },
    NoChange {
        message: String,
    },
    Completed {
        message: String,
    },
    Cancelled {
        message: String,
    },
    Refused {
        diagnostic: String,
    },
    Failed {
        message: String,
    },
}

/// Versioned step reply emitted by the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepReplyV1 {
    pub schema_version: u32,
    pub correlation: CorrelationV1,
    pub outcome: StepOutcomeV1,
}

#[derive(Clone, Debug)]
enum PhaseV1 {
    SelectReference,
    SelectTargets {
        reference_name: String,
        pending_targets: Vec<String>,
    },
    AwaitResolution {
        service_correlation: ServiceCorrelationV1,
        reference_name: String,
    },
    AwaitEffect {
        effect_id: u64,
        base_revision: u64,
        packet: MatchCurveDirectionPacketV1,
        claimed: bool,
    },
    Closed,
}

/// Family-local `MatchCrvDir` command session.
#[derive(Clone, Debug)]
pub struct Session {
    session_id: u64,
    document_id: DocumentIdV1,
    last_request_id: u64,
    document_revision: u64,
    options: MatchCrvDirOptionsV1,
    next_service_request_id: u64,
    next_effect_id: u64,
    phase: PhaseV1,
}

impl Session {
    /// Start a new `MatchCrvDir` session (`request_id == 1`).
    pub fn begin(input: BeginInputV1) -> Result<(Self, StepReplyV1), ErrorV1> {
        let corr = Some(input.correlation);
        if input.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                "unsupported begin schema_version",
                false,
            ));
        }
        validate_correlation(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(make_error(
                ErrorCodeV1::OutOfOrderRequest,
                corr,
                FamilyFieldV1::RequestId,
                "begin request_id must be 1",
                false,
            ));
        }
        input.options.validate(corr)?;
        let session = Self {
            session_id: input.correlation.session_id,
            document_id: input.correlation.document_id,
            last_request_id: 1,
            document_revision: input.correlation.document_revision,
            options: input.options,
            next_service_request_id: 1,
            next_effect_id: 1,
            phase: PhaseV1::SelectReference,
        };
        let reply = StepReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: input.correlation,
            outcome: StepOutcomeV1::Prompt {
                step: StepKindV1::SelectReference,
                prompt: PROMPT_SELECT_REFERENCE.into(),
                message: None,
                clear_selection: false,
            },
        };
        Ok((session, reply))
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.phase, PhaseV1::Closed)
    }

    pub fn last_request_id(&self) -> u64 {
        self.last_request_id
    }

    pub fn document_revision(&self) -> u64 {
        self.document_revision
    }

    /// Feed one event into the session. Any error leaves session state and watermarks unchanged.
    pub fn feed(&mut self, event: EventV1) -> Result<StepReplyV1, ErrorV1> {
        let next_rev = self.validate_event_header(&event)?;
        let mut draft = self.clone();
        draft.last_request_id = event.correlation.request_id;
        draft.document_revision = next_rev;

        let outcome = match (&self.phase, event.value) {
            (PhaseV1::Closed, _) => {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "session is already closed",
                    false,
                ));
            }
            (PhaseV1::AwaitEffect { .. }, _) => {
                return Err(make_error(
                    ErrorCodeV1::Busy,
                    Some(event.correlation),
                    FamilyFieldV1::EffectId,
                    "session has a pending effect; resolve it first",
                    false,
                ));
            }
            (PhaseV1::AwaitResolution { .. }, InputValueV1::Cancel) => {
                draft.phase = PhaseV1::Closed;
                StepOutcomeV1::Cancelled {
                    message: MSG_CANCELLED.into(),
                }
            }
            (
                PhaseV1::AwaitResolution {
                    service_correlation,
                    reference_name,
                },
                InputValueV1::CurvesResolved {
                    service_correlation: reply_corr,
                    reference,
                    targets,
                },
            ) => {
                if reply_corr != *service_correlation
                    || !reference.name.eq_ignore_ascii_case(reference_name)
                {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(event.correlation),
                        FamilyFieldV1::ServiceRequestId,
                        "service reply correlation does not match outstanding resolution request",
                        false,
                    ));
                }
                draft.evaluate_resolved_batch(event.correlation, &reference, &targets)?
            }
            (PhaseV1::AwaitResolution { .. }, _) => {
                return Err(make_error(
                    ErrorCodeV1::Busy,
                    Some(event.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "session is awaiting curve resolution reply",
                    false,
                ));
            }
            (_, InputValueV1::CurvesResolved { .. }) => {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(event.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "no curve resolution request is pending",
                    false,
                ));
            }
            (_, InputValueV1::Cancel) => {
                draft.phase = PhaseV1::Closed;
                StepOutcomeV1::Cancelled {
                    message: MSG_CANCELLED.into(),
                }
            }
            (phase_now, InputValueV1::Option { name }) => {
                validate_text(&name, Some(event.correlation), FamilyFieldV1::Text)?;
                let step = match phase_now {
                    PhaseV1::SelectReference => StepKindV1::SelectReference,
                    PhaseV1::SelectTargets { .. } => StepKindV1::SelectTargets,
                    PhaseV1::AwaitResolution { .. }
                    | PhaseV1::AwaitEffect { .. }
                    | PhaseV1::Closed => StepKindV1::SelectReference,
                };
                let prompt = if step == StepKindV1::SelectReference {
                    PROMPT_SELECT_REFERENCE
                } else {
                    PROMPT_SELECT_TARGETS
                };
                StepOutcomeV1::Prompt {
                    step,
                    prompt: prompt.into(),
                    message: Some(format!(
                        "MatchCrvDir: the {name} option is not implemented yet"
                    )),
                    clear_selection: false,
                }
            }
            (PhaseV1::SelectReference, InputValueV1::Enter { selection }) => {
                validate_name_list(&selection, Some(event.correlation), FamilyFieldV1::Targets)?;
                if let Some(first) = selection.first() {
                    draft.phase = PhaseV1::SelectTargets {
                        reference_name: first.clone(),
                        pending_targets: Vec::new(),
                    };
                    StepOutcomeV1::Prompt {
                        step: StepKindV1::SelectTargets,
                        prompt: PROMPT_SELECT_TARGETS.into(),
                        message: None,
                        clear_selection: true,
                    }
                } else {
                    StepOutcomeV1::Prompt {
                        step: StepKindV1::SelectReference,
                        prompt: PROMPT_SELECT_REFERENCE.into(),
                        message: Some(MSG_NOTHING_SELECTED.into()),
                        clear_selection: false,
                    }
                }
            }
            (PhaseV1::SelectReference, InputValueV1::Text { text }) => {
                validate_text(&text, Some(event.correlation), FamilyFieldV1::Text)?;
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    StepOutcomeV1::Prompt {
                        step: StepKindV1::SelectReference,
                        prompt: PROMPT_SELECT_REFERENCE.into(),
                        message: Some(MSG_NOTHING_SELECTED.into()),
                        clear_selection: false,
                    }
                } else {
                    draft.phase = PhaseV1::SelectTargets {
                        reference_name: trimmed.to_owned(),
                        pending_targets: Vec::new(),
                    };
                    StepOutcomeV1::Prompt {
                        step: StepKindV1::SelectTargets,
                        prompt: PROMPT_SELECT_TARGETS.into(),
                        message: None,
                        clear_selection: true,
                    }
                }
            }
            (
                PhaseV1::SelectTargets {
                    reference_name,
                    pending_targets,
                },
                InputValueV1::Text { text },
            ) => {
                validate_text(&text, Some(event.correlation), FamilyFieldV1::Text)?;
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    draft.confirm_targets(
                        event.correlation,
                        reference_name,
                        pending_targets,
                        &[],
                    )?
                } else {
                    if pending_targets.len() >= MAX_TARGETS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(event.correlation),
                            FamilyFieldV1::Targets,
                            "pending target count exceeds MAX_TARGETS_V1",
                            false,
                        ));
                    }
                    let mut next_pending = pending_targets.clone();
                    next_pending.push(trimmed.to_owned());
                    let count = next_pending.len();
                    draft.phase = PhaseV1::SelectTargets {
                        reference_name: reference_name.clone(),
                        pending_targets: next_pending,
                    };
                    StepOutcomeV1::Prompt {
                        step: StepKindV1::SelectTargets,
                        prompt: PROMPT_SELECT_TARGETS.into(),
                        message: Some(format!(
                            "{trimmed} added ({count} so far) -- press Enter when done"
                        )),
                        clear_selection: false,
                    }
                }
            }
            (
                PhaseV1::SelectTargets {
                    reference_name,
                    pending_targets,
                },
                InputValueV1::Enter { selection },
            ) => {
                validate_name_list(&selection, Some(event.correlation), FamilyFieldV1::Targets)?;
                draft.confirm_targets(
                    event.correlation,
                    reference_name,
                    pending_targets,
                    &selection,
                )?
            }
            (_, InputValueV1::ResolvedBatch { reference, targets }) => {
                draft.evaluate_resolved_batch(event.correlation, &reference, &targets)?
            }
        };

        *self = draft;
        Ok(StepReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: event.correlation,
            outcome,
        })
    }

    /// Claim the pending packet exactly once at `base_revision`.
    pub fn claim(
        &mut self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<MatchCurveDirectionPacketV1, ErrorV1> {
        let PhaseV1::AwaitEffect {
            effect_id: pending_id,
            base_revision,
            packet,
            claimed,
        } = &mut self.phase
        else {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                None,
                FamilyFieldV1::EffectId,
                "no effect is pending",
                false,
            ));
        };
        if effect_id != *pending_id || request_id != self.last_request_id {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                None,
                FamilyFieldV1::EffectId,
                "claim request or effect id does not match pending effect",
                false,
            ));
        }
        if document_revision != *base_revision {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                None,
                FamilyFieldV1::DocumentRevision,
                "document revision moved since effect was emitted",
                false,
            ));
        }
        if *claimed {
            return Err(make_error(
                ErrorCodeV1::DuplicateClaim,
                None,
                FamilyFieldV1::EffectId,
                "effect was already claimed",
                false,
            ));
        }
        *claimed = true;
        Ok(packet.clone())
    }

    /// Read the pending packet without claiming (for serialization retries after claim).
    pub fn peek_packet(
        &self,
        request_id: u64,
        effect_id: u64,
    ) -> Result<&MatchCurveDirectionPacketV1, ErrorV1> {
        let PhaseV1::AwaitEffect {
            effect_id: pending_id,
            packet,
            ..
        } = &self.phase
        else {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                None,
                FamilyFieldV1::EffectId,
                "no effect is pending",
                false,
            ));
        };
        if effect_id != *pending_id || request_id != self.last_request_id {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                None,
                FamilyFieldV1::EffectId,
                "effect id does not match pending effect",
                false,
            ));
        }
        Ok(packet)
    }

    /// Acknowledge the pending effect as `Applied`, `Failed`, or `Cancelled`.
    pub fn resolve(&mut self, outcome: EffectOutcomeV1) -> Result<StepReplyV1, ErrorV1> {
        let PhaseV1::AwaitEffect {
            effect_id: pending_id,
            base_revision,
            packet,
            ..
        } = &self.phase
        else {
            let code = if matches!(self.phase, PhaseV1::Closed) {
                ErrorCodeV1::AlreadyComplete
            } else {
                ErrorCodeV1::StaleRevision
            };
            return Err(make_error(
                code,
                None,
                FamilyFieldV1::EffectId,
                "no pending effect to resolve",
                false,
            ));
        };

        let (req_id, eff_id, new_rev, step_outcome) = match outcome {
            EffectOutcomeV1::Applied {
                request_id,
                effect_id,
                new_revision,
                reversed_ids,
            } => {
                if request_id != self.last_request_id || effect_id != *pending_id {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        None,
                        FamilyFieldV1::EffectId,
                        "applied acknowledgement does not match pending effect",
                        false,
                    ));
                }
                if new_revision <= *base_revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        None,
                        FamilyFieldV1::DocumentRevision,
                        "applied outcome must advance document revision",
                        false,
                    ));
                }
                let expected_ids: Vec<ObjectIdV1> =
                    packet.reverse_targets.iter().map(|t| t.object_id).collect();
                if reversed_ids != expected_ids {
                    return Err(make_error(
                        ErrorCodeV1::Malformed,
                        None,
                        FamilyFieldV1::Outcome,
                        "applied reversed_ids do not match claimed packet",
                        false,
                    ));
                }
                let plural = if packet.reverse_count == 1 {
                    "curve"
                } else {
                    "curves"
                };
                (
                    request_id,
                    effect_id,
                    new_revision,
                    StepOutcomeV1::Completed {
                        message: format!(
                            "MatchCrvDir: {} {plural} reversed, {} already matching",
                            packet.reverse_count, packet.matching_count
                        ),
                    },
                )
            }
            EffectOutcomeV1::Failed {
                request_id,
                effect_id,
                revision,
                reason,
            } => {
                if request_id != self.last_request_id || effect_id != *pending_id {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        None,
                        FamilyFieldV1::EffectId,
                        "failed acknowledgement does not match pending effect",
                        false,
                    ));
                }
                if revision != *base_revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        None,
                        FamilyFieldV1::DocumentRevision,
                        "failed outcome must report base_revision (no partial publication)",
                        false,
                    ));
                }
                validate_text(&reason, None, FamilyFieldV1::Text)?;
                (
                    request_id,
                    effect_id,
                    revision,
                    StepOutcomeV1::Failed {
                        message: if reason.is_empty() {
                            "Error: MatchCrvDir failed".into()
                        } else {
                            format!("Error: {reason}")
                        },
                    },
                )
            }
            EffectOutcomeV1::Cancelled {
                request_id,
                effect_id,
                revision,
            } => {
                if request_id != self.last_request_id || effect_id != *pending_id {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        None,
                        FamilyFieldV1::EffectId,
                        "cancelled acknowledgement does not match pending effect",
                        false,
                    ));
                }
                if revision != *base_revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        None,
                        FamilyFieldV1::DocumentRevision,
                        "cancelled outcome must report base_revision",
                        false,
                    ));
                }
                (
                    request_id,
                    effect_id,
                    revision,
                    StepOutcomeV1::Cancelled {
                        message: MSG_CANCELLED.into(),
                    },
                )
            }
        };

        let _ = (req_id, eff_id);
        self.document_revision = new_rev;
        self.phase = PhaseV1::Closed;
        Ok(StepReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: new_rev,
            },
            outcome: step_outcome,
        })
    }

    fn validate_event_header(&self, event: &EventV1) -> Result<u64, ErrorV1> {
        let corr = Some(event.correlation);
        if event.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                "unsupported event schema_version",
                false,
            ));
        }
        validate_correlation(&event.correlation)?;
        if event.correlation.session_id != self.session_id {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::SessionId,
                "event session_id mismatch",
                false,
            ));
        }
        if event.correlation.document_id != self.document_id {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::DocumentId,
                "event document_id mismatch",
                false,
            ));
        }
        if event.correlation.request_id == self.last_request_id {
            return Err(make_error(
                ErrorCodeV1::DuplicateRequest,
                corr,
                FamilyFieldV1::RequestId,
                "duplicate request_id",
                false,
            ));
        }
        if event.correlation.request_id != self.last_request_id.saturating_add(1) {
            return Err(make_error(
                ErrorCodeV1::OutOfOrderRequest,
                corr,
                FamilyFieldV1::RequestId,
                "out-of-order request_id",
                false,
            ));
        }
        if event.correlation.document_revision < self.document_revision {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                corr,
                FamilyFieldV1::DocumentRevision,
                "document revision is older than already observed",
                false,
            ));
        }
        Ok(event.correlation.document_revision)
    }

    fn confirm_targets(
        &mut self,
        correlation: CorrelationV1,
        reference_name: &str,
        pending: &[String],
        selection: &[String],
    ) -> Result<StepOutcomeV1, ErrorV1> {
        let raw_targets = if !pending.is_empty() {
            pending.to_vec()
        } else {
            selection.to_vec()
        };
        if raw_targets.is_empty() {
            self.phase = PhaseV1::Closed;
            return Ok(StepOutcomeV1::Cancelled {
                message: MSG_CANCELLED.into(),
            });
        }
        let service_request_id = self.next_service_request_id;
        self.next_service_request_id = self.next_service_request_id.saturating_add(1);
        let service_correlation = ServiceCorrelationV1 {
            session_id: self.session_id,
            service_request_id,
            document_id: self.document_id,
            base_revision: correlation.document_revision,
        };
        self.phase = PhaseV1::AwaitResolution {
            service_correlation,
            reference_name: reference_name.to_owned(),
        };
        Ok(StepOutcomeV1::AwaitResolution {
            request: ResolveCurvesRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                service_correlation,
                reference_name: reference_name.to_owned(),
                target_names: raw_targets,
            },
        })
    }

    fn evaluate_resolved_batch(
        &mut self,
        correlation: CorrelationV1,
        reference: &CurveCandidateV1,
        targets: &[CurveCandidateV1],
    ) -> Result<StepOutcomeV1, ErrorV1> {
        let corr = Some(correlation);
        if targets.len() > MAX_TARGETS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Targets,
                "target count exceeds MAX_TARGETS_V1",
                false,
            ));
        }
        validate_candidate(reference, corr, FamilyFieldV1::Reference)?;
        for target in targets {
            validate_candidate(target, corr, FamilyFieldV1::Targets)?;
        }

        if !reference.found {
            self.phase = PhaseV1::Closed;
            return Ok(StepOutcomeV1::Refused {
                diagnostic: format!("MatchCrvDir: {}: no object by that name", reference.name),
            });
        }
        if reference.is_display_proxy || reference.geometry_kind == GeometryKindV1::DisplayProxy {
            self.phase = PhaseV1::Closed;
            return Ok(StepOutcomeV1::Refused {
                diagnostic: format!(
                    "MatchCrvDir: {} is a display proxy -- exact curve geometry is required",
                    reference.name
                ),
            });
        }
        if reference.geometry_kind != GeometryKindV1::Curve {
            self.phase = PhaseV1::Closed;
            return Ok(StepOutcomeV1::Refused {
                diagnostic: format!("MatchCrvDir: {} is not a curve", reference.name),
            });
        }
        let Some(ref_samples) = &reference.samples else {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                FamilyFieldV1::Samples,
                "reference curve is missing sampled geometry",
                false,
            ));
        };

        let mut ordered_targets = Vec::with_capacity(targets.len());
        let mut reverse_targets = Vec::new();
        let mut refused = Vec::new();
        let mut seen_target_ids = BTreeSet::new();
        let mut matching_count = 0u32;
        let mut skipped_reference_count = 0u32;
        let mut non_reference_count = 0usize;

        for target in targets {
            let is_same_object = target.object_id != [0u8; 16]
                && reference.object_id != [0u8; 16]
                && target.object_id == reference.object_id;
            let is_same_name = !reference.name.is_empty()
                && !target.name.is_empty()
                && target.name.eq_ignore_ascii_case(&reference.name);
            if is_same_object || is_same_name {
                skipped_reference_count = skipped_reference_count.saturating_add(1);
                ordered_targets.push(TargetPlanEntryV1 {
                    operand: OperandIdentityV1 {
                        object_id: target.object_id,
                        revision: target.revision,
                        name: target.name.clone(),
                    },
                    decision: TargetDecisionKindV1::SkippedReference,
                });
                continue;
            }
            // OURS: deduplicate repeated target object IDs in pick order so a curve selected twice
            // is classified once rather than reversed twice back to its original orientation.
            if target.found
                && target.object_id != [0u8; 16]
                && !seen_target_ids.insert(target.object_id)
            {
                continue;
            }
            non_reference_count += 1;

            if !target.found {
                refused.push(format!("{}: no object by that name", target.name));
                continue;
            }
            if target.is_display_proxy || target.geometry_kind == GeometryKindV1::DisplayProxy {
                refused.push(format!(
                    "{}: is a display proxy -- MatchCrvDir requires exact curve geometry",
                    target.name
                ));
                continue;
            }
            if target.geometry_kind != GeometryKindV1::Curve {
                refused.push(format!(
                    "{}: is not a curve -- MatchCrvDir applies to curves",
                    target.name
                ));
                continue;
            }
            if target.has_master {
                refused.push(format!("{}: {MSG_MASTER_REFUSAL_SUFFIX}", target.name));
                continue;
            }
            if let Some(reason) = &target.flip_refusal {
                refused.push(format!("{}: {reason}", target.name));
                continue;
            }
            let Some(tgt_samples) = &target.samples else {
                return Err(make_error(
                    ErrorCodeV1::Malformed,
                    corr,
                    FamilyFieldV1::Samples,
                    "curve target is missing sampled geometry",
                    false,
                ));
            };

            match must_reverse(
                Samples {
                    closed: ref_samples.closed,
                    points: &ref_samples.points,
                },
                Samples {
                    closed: tgt_samples.closed,
                    points: &tgt_samples.points,
                },
            ) {
                Ok(true) => {
                    let identity = OperandIdentityV1 {
                        object_id: target.object_id,
                        revision: target.revision,
                        name: target.name.clone(),
                    };
                    reverse_targets.push(identity.clone());
                    ordered_targets.push(TargetPlanEntryV1 {
                        operand: identity,
                        decision: TargetDecisionKindV1::Reverse,
                    });
                }
                Ok(false) => {
                    matching_count = matching_count.saturating_add(1);
                    ordered_targets.push(TargetPlanEntryV1 {
                        operand: OperandIdentityV1 {
                            object_id: target.object_id,
                            revision: target.revision,
                            name: target.name.clone(),
                        },
                        decision: TargetDecisionKindV1::Unchanged,
                    });
                }
                Err(code) => {
                    refused.push(format!(
                        "{}: {}",
                        target.name,
                        direction_refusal_message(code)
                    ));
                }
            }
        }

        if non_reference_count == 0 {
            self.phase = PhaseV1::Closed;
            return Ok(StepOutcomeV1::NoChange {
                message: MSG_NO_CURVES_TO_CHANGE.into(),
            });
        }

        // Atomic preflight gate: emit NO packet and NO reversal if ANY target was refused.
        if !refused.is_empty() {
            self.phase = PhaseV1::Closed;
            let mut lines = Vec::with_capacity(refused.len() + 1);
            lines.push(format!(
                "MatchCrvDir: nothing changed -- {} refused",
                refused.len()
            ));
            lines.extend(refused);
            return Ok(StepOutcomeV1::Refused {
                diagnostic: lines.join("\n"),
            });
        }

        if reverse_targets.is_empty() {
            self.phase = PhaseV1::Closed;
            return Ok(StepOutcomeV1::NoChange {
                message: format!(
                    "MatchCrvDir: 0 curves reversed, {matching_count} already matching"
                ),
            });
        }

        let effect_id = self.next_effect_id;
        self.next_effect_id = self.next_effect_id.saturating_add(1);
        let reverse_count = reverse_targets.len() as u32;
        let packet = MatchCurveDirectionPacketV1 {
            schema_version: SCHEMA_VERSION_V1,
            family: FAMILY_MATCH_CURVE_DIRECTION_V1,
            operation: OP_MATCH_CURVE_DIRECTION_V1,
            options: self.options,
            session_id: self.session_id,
            request_id: correlation.request_id,
            effect_id,
            document_id: self.document_id,
            base_revision: correlation.document_revision,
            reference: OperandIdentityV1 {
                object_id: reference.object_id,
                revision: reference.revision,
                name: reference.name.clone(),
            },
            ordered_targets,
            reverse_targets,
            reverse_count,
            matching_count,
            skipped_reference_count,
            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        };
        packet.validate()?;
        self.phase = PhaseV1::AwaitEffect {
            effect_id,
            base_revision: correlation.document_revision,
            packet: packet.clone(),
            claimed: false,
        };
        Ok(StepOutcomeV1::AwaitEffect {
            effect_id,
            base_revision: correlation.document_revision,
            packet,
        })
    }
}

/// Abstract host/SDK exact-curve consumer boundary used for atomic preflight & rollback.
///
/// Implementations revalidate stable object IDs and revisions (never re-resolving stale names),
/// stage exact curve reversals without modifying live document objects during preflight, and
/// support rollback of this action's own staged allocations without touching unrelated edits.
pub trait ExactCurveConsumerV1 {
    type StagedToken;

    /// Current document revision.
    fn document_revision(&self) -> u64;

    /// Prepare/stage reversing one curve by exact `(object_id, expected_revision)`.
    /// Must fail by name if missing, revision changed, non-curve, display proxy, or master-bearing.
    fn preflight_stage_reverse(
        &mut self,
        object_id: ObjectIdV1,
        expected_revision: u64,
        expected_name: &str,
    ) -> Result<Self::StagedToken, String>;

    /// Roll back only the allocations/staging performed for `staged`, leaving unrelated edits intact.
    fn rollback_staged(&mut self, staged: Vec<Self::StagedToken>);

    /// Commit all staged reversals atomically in one existing-history Undo step and advance revision.
    fn commit_staged(
        &mut self,
        command_name: &str,
        staged: Vec<Self::StagedToken>,
    ) -> Result<(u64, Vec<ObjectIdV1>), String>;
}

/// Execute one claimed [`MatchCurveDirectionPacketV1`] against an [`ExactCurveConsumerV1`]
/// using full preflight before commit and rollback on error, producing an acknowledgement
/// [`EffectOutcomeV1`].
pub fn apply_packet_atomically<C: ExactCurveConsumerV1>(
    packet: &MatchCurveDirectionPacketV1,
    consumer: &mut C,
) -> EffectOutcomeV1 {
    let fail = |rev: u64, reason: String| EffectOutcomeV1::Failed {
        request_id: packet.request_id,
        effect_id: packet.effect_id,
        revision: rev,
        reason,
    };

    if let Err(err) = packet.validate() {
        return fail(packet.base_revision, err.diagnostic);
    }
    if consumer.document_revision() != packet.base_revision {
        return fail(
            packet.base_revision,
            "document revision moved before packet consumption".into(),
        );
    }
    let mut staged = Vec::with_capacity(packet.reverse_targets.len());
    for target in &packet.reverse_targets {
        match consumer.preflight_stage_reverse(target.object_id, target.revision, &target.name) {
            Ok(token) => staged.push(token),
            Err(reason) => {
                consumer.rollback_staged(staged);
                return fail(packet.base_revision, reason);
            }
        }
    }
    match consumer.commit_staged("MatchCrvDir", staged) {
        Ok((new_revision, reversed_ids)) => EffectOutcomeV1::Applied {
            request_id: packet.request_id,
            effect_id: packet.effect_id,
            new_revision,
            reversed_ids,
        },
        Err(reason) => fail(packet.base_revision, reason),
    }
}

fn direction_refusal_message(code: i32) -> &'static str {
    match code {
        ERR_KIND_MISMATCH => "an open curve cannot be matched with a closed curve",
        ERR_TARGET_NO_PLANE => "is closed but has no usable plane to compare orientation in",
        ERR_REFERENCE_NO_PLANE => {
            "the curve to match is closed but has no usable plane to compare orientation in"
        }
        ERR_NO_DIRECTION => "has no direction (its start and end coincide and so does its middle)",
        _ => "invalid curve samples",
    }
}

fn validate_correlation(c: &CorrelationV1) -> Result<(), ErrorV1> {
    if c.session_id == 0 {
        return Err(make_error(
            ErrorCodeV1::InvalidIdentity,
            Some(*c),
            FamilyFieldV1::SessionId,
            "session_id must be nonzero",
            false,
        ));
    }
    if c.request_id == 0 {
        return Err(make_error(
            ErrorCodeV1::InvalidIdentity,
            Some(*c),
            FamilyFieldV1::RequestId,
            "request_id must be nonzero",
            false,
        ));
    }
    if c.document_id == [0u8; 16] {
        return Err(make_error(
            ErrorCodeV1::InvalidIdentity,
            Some(*c),
            FamilyFieldV1::DocumentId,
            "document_id must be non-nil",
            false,
        ));
    }
    Ok(())
}

fn validate_text(
    text: &str,
    corr: Option<CorrelationV1>,
    field: FamilyFieldV1,
) -> Result<(), ErrorV1> {
    if text.len() > MAX_TEXT_BYTES_V1 {
        return Err(make_error(
            ErrorCodeV1::LimitExceeded,
            corr,
            field,
            "text field exceeds MAX_TEXT_BYTES_V1",
            false,
        ));
    }
    if text.contains('\0') {
        return Err(make_error(
            ErrorCodeV1::Malformed,
            corr,
            field,
            "text field must not contain NUL bytes",
            false,
        ));
    }
    Ok(())
}

fn validate_name_list(
    names: &[String],
    corr: Option<CorrelationV1>,
    field: FamilyFieldV1,
) -> Result<(), ErrorV1> {
    if names.len() > MAX_TARGETS_V1 {
        return Err(make_error(
            ErrorCodeV1::LimitExceeded,
            corr,
            field,
            "selection exceeds MAX_TARGETS_V1",
            false,
        ));
    }
    let mut payload = 0usize;
    for name in names {
        validate_text(name, corr, field)?;
        if name.trim().is_empty() {
            return Err(make_error(
                ErrorCodeV1::Malformed,
                corr,
                field,
                "selection name must not be empty",
                false,
            ));
        }
        payload = payload.checked_add(name.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Payload,
                "selection payload overflow",
                false,
            )
        })?;
    }
    if payload > MAX_PAYLOAD_BYTES_V1 {
        return Err(make_error(
            ErrorCodeV1::LimitExceeded,
            corr,
            FamilyFieldV1::Payload,
            "selection payload exceeds MAX_PAYLOAD_BYTES_V1",
            false,
        ));
    }
    Ok(())
}

fn validate_candidate(
    c: &CurveCandidateV1,
    corr: Option<CorrelationV1>,
    field: FamilyFieldV1,
) -> Result<(), ErrorV1> {
    validate_text(&c.name, corr, field)?;
    if c.name.trim().is_empty() {
        return Err(make_error(
            ErrorCodeV1::Malformed,
            corr,
            field,
            "candidate name must not be empty",
            false,
        ));
    }
    if c.found && c.object_id == [0u8; 16] {
        return Err(make_error(
            ErrorCodeV1::InvalidIdentity,
            corr,
            field,
            "found object must have non-nil object_id",
            false,
        ));
    }
    if let Some(reason) = &c.flip_refusal {
        validate_text(reason, corr, FamilyFieldV1::Text)?;
    }
    if let Some(samples) = &c.samples {
        samples.validate(corr)?;
    }
    Ok(())
}

fn write_operand(out: &mut Vec<u8>, op: &OperandIdentityV1) -> Result<(), ErrorV1> {
    out.extend_from_slice(&op.object_id);
    out.extend_from_slice(&op.revision.to_le_bytes());
    let name_bytes = op.name.as_bytes();
    let len = u32::try_from(name_bytes.len()).map_err(|_| {
        make_error(
            ErrorCodeV1::LimitExceeded,
            None,
            FamilyFieldV1::Text,
            "operand name exceeds u32",
            false,
        )
    })?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(name_bytes);
    Ok(())
}

fn read_operand(cursor: &mut ByteReader<'_>) -> Result<OperandIdentityV1, ErrorV1> {
    let object_id = cursor.read_array::<16>()?;
    let revision = cursor.read_u64()?;
    let name_len = cursor.read_u32()? as usize;
    if name_len > MAX_TEXT_BYTES_V1 {
        return Err(make_error(
            ErrorCodeV1::LimitExceeded,
            None,
            FamilyFieldV1::Text,
            "operand name exceeds MAX_TEXT_BYTES_V1",
            false,
        ));
    }
    let name_slice = cursor.read_bytes(name_len)?;
    let name = std::str::from_utf8(name_slice)
        .map_err(|_| {
            make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Text,
                "operand name is not valid UTF-8",
                false,
            )
        })?
        .to_owned();
    validate_text(&name, None, FamilyFieldV1::Text)?;
    Ok(OperandIdentityV1 {
        object_id,
        revision,
        name,
    })
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], ErrorV1> {
        let end = self.offset.checked_add(len).ok_or_else(|| {
            make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Packet,
                "packet read overflow",
                false,
            )
        })?;
        let slice = self.bytes.get(self.offset..end).ok_or_else(|| {
            make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Packet,
                "unexpected end of packet",
                false,
            )
        })?;
        self.offset = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, ErrorV1> {
        let b = self.read_bytes(1)?;
        b.first().copied().ok_or_else(|| {
            make_error(
                ErrorCodeV1::Malformed,
                None,
                FamilyFieldV1::Packet,
                "unexpected end of packet",
                false,
            )
        })
    }

    fn read_u32(&mut self) -> Result<u32, ErrorV1> {
        let arr = self.read_array::<4>()?;
        Ok(u32::from_le_bytes(arr))
    }

    fn read_u64(&mut self) -> Result<u64, ErrorV1> {
        let arr = self.read_array::<8>()?;
        Ok(u64::from_le_bytes(arr))
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ErrorV1> {
        let slice = self.read_bytes(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }
}

fn make_error(
    code: ErrorCodeV1,
    correlation: Option<CorrelationV1>,
    field: FamilyFieldV1,
    diagnostic: impl Into<String>,
    retryable: bool,
) -> ErrorV1 {
    ErrorV1 {
        schema_version: SCHEMA_VERSION_V1,
        code,
        correlation,
        field,
        diagnostic: diagnostic.into(),
        retryable,
    }
}

// ---------------------------------------------------------------------------
// Family-local C ABI (deferred from #[no_mangle] until production activation)
// ---------------------------------------------------------------------------

/// `Input` kind constants for `nc_match_crv_dir_v1_feed_text`.
pub const MCD_INPUT_ENTER: u32 = 1;
pub const MCD_INPUT_CANCEL: u32 = 2;
pub const MCD_INPUT_TEXT: u32 = 3;
pub const MCD_INPUT_OPTION: u32 = 4;

/// `Transition` constants in [`McdReplyV1`].
pub const MCD_TRANSITION_PROMPT: u32 = 1;
pub const MCD_TRANSITION_AWAIT_RESOLUTION: u32 = 2;
pub const MCD_TRANSITION_AWAIT_EFFECT: u32 = 3;
pub const MCD_TRANSITION_NO_CHANGE: u32 = 4;
pub const MCD_TRANSITION_COMPLETED: u32 = 5;
pub const MCD_TRANSITION_CANCELLED: u32 = 6;
pub const MCD_TRANSITION_REFUSED: u32 = 7;
pub const MCD_TRANSITION_FAILED: u32 = 8;

/// `Candidate` bit flags in [`McdCurveFactV1`].
pub const MCD_FACT_FOUND: u32 = 1;
pub const MCD_FACT_DISPLAY_PROXY: u32 = 2;
pub const MCD_FACT_HAS_MASTER: u32 = 4;
pub const MCD_FACT_CLOSED: u32 = 8;

/// `Outcome` constants in [`McdEffectOutcomeV1`].
pub const MCD_OUTCOME_APPLIED: u32 = 1;
pub const MCD_OUTCOME_FAILED: u32 = 2;
pub const MCD_OUTCOME_CANCELLED: u32 = 3;

/// Generation-checked family-local session handle.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct McdSessionHandleV1 {
    pub slot: u32,
    pub generation: u32,
}

/// Caller-supplied config for creating a `MatchCrvDir` session.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdConfigV1 {
    pub version: u32,
    pub size: u32,
    pub family: u32,
    pub operation: u32,
    pub session_id: u64,
    pub document_revision: u64,
    pub document_id: [u8; 16],
    pub options_reserved: u32,
    pub reserved: u32,
}

/// Caller-owned UTF-8 string slice.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdTextRefV1 {
    pub ptr: *const u8,
    pub len: usize,
}

/// Caller-supplied text/enter/cancel event.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdTextInputV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub kind: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
    pub selection: *const McdTextRefV1,
    pub selection_len: usize,
}

/// Caller-supplied resolved curve candidate record.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdCurveFactV1 {
    pub version: u32,
    pub size: u32,
    pub object_id: [u8; 16],
    pub revision: u64,
    pub name: *const u8,
    pub name_len: usize,
    pub geometry_kind: u32,
    pub flags: u32,
    pub flip_refusal: *const u8,
    pub flip_refusal_len: usize,
    pub samples: *const [f64; 3],
    pub sample_count: usize,
}

/// Caller-supplied resolved batch of reference + ordered targets.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdResolvedBatchInputV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub service_request_id: u64,
    pub is_service_reply: u32,
    pub reserved: u32,
    pub reference: McdCurveFactV1,
    pub targets: *const McdCurveFactV1,
    pub targets_len: usize,
}

/// Claim request header.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdClaimRequestV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub reserved: u32,
    pub pad: u32,
}

/// Output summary written on successful claim.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McdPacketHeaderV1 {
    pub version: u32,
    pub size: u32,
    pub family: u32,
    pub operation: u32,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub base_revision: u64,
    pub reverse_count: u32,
    pub matching_count: u32,
    pub skipped_reference_count: u32,
    pub packet_bytes_len: u32,
}

/// Outcome acknowledgement input for resolving a pending effect.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdEffectOutcomeV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub outcome: u32,
    pub reserved: u32,
    pub reversed_ids: *const [u8; 16],
    pub reversed_ids_len: usize,
    pub reason: *const u8,
    pub reason_len: usize,
}

/// Pure output struct written via `std::ptr::write` (caller may pass `MaybeUninit`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McdReplyV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub step_kind: u32,
    pub clear_selection: u32,
    pub reserved: u32,
    pub effect_id: u64,
    pub service_request_id: u64,
}

/// Output buffer descriptor passed by pointer to avoid wide argument lists.
/// All pointed-to destinations may be uninitialized (`MaybeUninit`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct McdReplyOutV1 {
    pub reply: *mut McdReplyV1,
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub prompt_len: *mut usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: *mut usize,
}

struct AbiEntry {
    generation: u32,
    session: Session,
}

struct AbiRegistry {
    next_gen: u32,
    slots: Vec<Option<AbiEntry>>,
}

static ABI_REGISTRY: Mutex<AbiRegistry> = Mutex::new(AbiRegistry {
    next_gen: 1,
    slots: Vec::new(),
});

impl AbiRegistry {
    fn get_mut(&mut self, handle: McdSessionHandleV1) -> Option<&mut AbiEntry> {
        let idx = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(idx)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

fn abi_guarded<F>(f: F) -> i32
where
    F: FnOnce(&mut AbiRegistry) -> i32,
{
    catch_unwind(AssertUnwindSafe(|| match ABI_REGISTRY.lock() {
        Ok(mut reg) => f(&mut reg),
        Err(_) => FAILED,
    }))
    .unwrap_or(FAILED)
}

fn error_to_abi_status(err: &ErrorV1) -> i32 {
    match err.code {
        ErrorCodeV1::UnsupportedVersion => VERSION_MISMATCH,
        ErrorCodeV1::Malformed | ErrorCodeV1::InvalidIdentity | ErrorCodeV1::NonFinite => MALFORMED,
        ErrorCodeV1::StaleRevision
        | ErrorCodeV1::ReplyMismatch
        | ErrorCodeV1::UnexpectedService => STALE,
        ErrorCodeV1::DuplicateRequest | ErrorCodeV1::DuplicateClaim => DUPLICATE,
        ErrorCodeV1::OutOfOrderRequest => OUT_OF_ORDER,
        ErrorCodeV1::LimitExceeded => LIMIT,
        ErrorCodeV1::UnsupportedOption => UNSUPPORTED,
        ErrorCodeV1::Busy => BUSY,
        ErrorCodeV1::AlreadyComplete => CLOSED,
        ErrorCodeV1::Refused => FAILED,
    }
}

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    len: usize,
}

impl Span {
    fn from_raw<T>(ptr: *const T, count: usize) -> Option<Self> {
        let bytes = count.checked_mul(size_of::<T>())?;
        if bytes == 0 {
            return Some(Self { start: 0, len: 0 });
        }
        if ptr.is_null() {
            return None;
        }
        let start = ptr as usize;
        start.checked_add(bytes)?;
        Some(Self { start, len: bytes })
    }

    fn overlaps(self, other: Self) -> bool {
        if self.len == 0 || other.len == 0 {
            return false;
        }
        self.start < other.start + other.len && other.start < self.start + self.len
    }
}

fn ptr_aligned<T>(ptr: *const T) -> bool {
    !ptr.is_null() && (ptr as usize).is_multiple_of(align_of::<T>())
}

unsafe fn read_aligned<T: Copy>(ptr: *const T) -> Result<T, i32> {
    if !ptr_aligned(ptr) {
        return Err(MALFORMED);
    }
    Ok(std::ptr::read(ptr))
}

fn check_header(version: u32, size: u32, expected: usize) -> Result<(), i32> {
    if size as usize != expected {
        return Err(MALFORMED);
    }
    if version != SCHEMA_VERSION_V1 {
        return Err(VERSION_MISMATCH);
    }
    Ok(())
}

fn validate_pairwise_disjoint(inputs: &[Span], outputs: &[Span]) -> Result<(), i32> {
    for (i, a) in outputs.iter().enumerate() {
        for b in outputs.iter().skip(i + 1) {
            if a.overlaps(*b) {
                return Err(MALFORMED);
            }
        }
        for inp in inputs {
            if a.overlaps(*inp) {
                return Err(MALFORMED);
            }
        }
    }
    Ok(())
}

unsafe fn read_utf8_span<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() || len > MAX_TEXT_BYTES_V1 {
        return Err(if len > MAX_TEXT_BYTES_V1 {
            LIMIT
        } else {
            MALFORMED
        });
    }
    let bytes = std::slice::from_raw_parts(ptr, len);
    match std::str::from_utf8(bytes) {
        Ok(s) if !s.contains('\0') => Ok(s),
        _ => Err(MALFORMED),
    }
}

unsafe fn reply_out_spans(out: &McdReplyOutV1) -> Result<[Span; 5], i32> {
    if !ptr_aligned(out.reply)
        || !ptr_aligned(out.prompt_len)
        || !ptr_aligned(out.message_len)
        || (out.prompt_capacity > 0 && out.prompt.is_null())
        || (out.message_capacity > 0 && out.message.is_null())
    {
        return Err(MALFORMED);
    }
    Ok([
        Span::from_raw(out.reply, 1).ok_or(MALFORMED)?,
        Span::from_raw(out.prompt, out.prompt_capacity).ok_or(MALFORMED)?,
        Span::from_raw(out.prompt_len, 1).ok_or(MALFORMED)?,
        Span::from_raw(out.message, out.message_capacity).ok_or(MALFORMED)?,
        Span::from_raw(out.message_len, 1).ok_or(MALFORMED)?,
    ])
}

unsafe fn validate_reply_out(
    out_ptr: *const McdReplyOutV1,
    input_spans: &[Span],
    extra_outputs: &[Span],
) -> Result<McdReplyOutV1, i32> {
    let out = read_aligned(out_ptr)?;
    let reply_spans = reply_out_spans(&out)?;
    let mut all_inputs = Vec::with_capacity(input_spans.len() + 1);
    all_inputs.push(Span::from_raw(out_ptr, 1).ok_or(MALFORMED)?);
    all_inputs.extend_from_slice(input_spans);
    let mut all_outputs = Vec::with_capacity(reply_spans.len() + extra_outputs.len());
    all_outputs.extend_from_slice(&reply_spans);
    all_outputs.extend_from_slice(extra_outputs);
    validate_pairwise_disjoint(&all_inputs, &all_outputs)?;
    Ok(out)
}

fn reply_texts(reply: &StepReplyV1) -> (u32, u32, bool, u64, u64, &str, &str) {
    match &reply.outcome {
        StepOutcomeV1::Prompt {
            step,
            prompt,
            message,
            clear_selection,
        } => (
            MCD_TRANSITION_PROMPT,
            *step as u32,
            *clear_selection,
            0,
            0,
            prompt.as_str(),
            message.as_deref().unwrap_or(""),
        ),
        StepOutcomeV1::AwaitResolution { request } => (
            MCD_TRANSITION_AWAIT_RESOLUTION,
            0,
            false,
            0,
            request.service_correlation.service_request_id,
            "",
            "",
        ),
        StepOutcomeV1::AwaitEffect { effect_id, .. } => {
            (MCD_TRANSITION_AWAIT_EFFECT, 0, false, *effect_id, 0, "", "")
        }
        StepOutcomeV1::NoChange { message } => {
            (MCD_TRANSITION_NO_CHANGE, 0, false, 0, 0, "", message)
        }
        StepOutcomeV1::Completed { message } => {
            (MCD_TRANSITION_COMPLETED, 0, false, 0, 0, "", message)
        }
        StepOutcomeV1::Cancelled { message } => {
            (MCD_TRANSITION_CANCELLED, 0, false, 0, 0, "", message)
        }
        StepOutcomeV1::Refused { diagnostic } => {
            (MCD_TRANSITION_REFUSED, 0, false, 0, 0, "", diagnostic)
        }
        StepOutcomeV1::Failed { message } => (MCD_TRANSITION_FAILED, 0, false, 0, 0, "", message),
    }
}

unsafe fn write_step_reply(out: &McdReplyOutV1, reply: &StepReplyV1) -> Result<(), i32> {
    let (transition, step_kind, clear_sel, effect_id, svc_id, prompt, msg) = reply_texts(reply);
    let p_bytes = prompt.as_bytes();
    let m_bytes = msg.as_bytes();
    if p_bytes.len() > out.prompt_capacity || m_bytes.len() > out.message_capacity {
        std::ptr::write(out.prompt_len, p_bytes.len());
        std::ptr::write(out.message_len, m_bytes.len());
        return Err(CAPACITY);
    }
    if !p_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(p_bytes.as_ptr(), out.prompt, p_bytes.len());
    }
    if !m_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(m_bytes.as_ptr(), out.message, m_bytes.len());
    }
    std::ptr::write(out.prompt_len, p_bytes.len());
    std::ptr::write(out.message_len, m_bytes.len());
    std::ptr::write(
        out.reply,
        McdReplyV1 {
            version: SCHEMA_VERSION_V1,
            size: size_of::<McdReplyV1>() as u32,
            request_id: reply.correlation.request_id,
            document_revision: reply.correlation.document_revision,
            transition,
            step_kind,
            clear_selection: u32::from(clear_sel),
            reserved: 0,
            effect_id,
            service_request_id: svc_id,
        },
    );
    Ok(())
}

/// Family-local ABI version (`1`).
pub extern "C" fn nc_match_crv_dir_v1_abi_version() -> u32 {
    SCHEMA_VERSION_V1
}

/// Create a family-local `MatchCrvDir` session.
///
/// # Safety
/// `config` must point to a readable `McdConfigV1`. `out_session` and `out_reply` must point
/// to valid, properly aligned, non-overlapping writable slots (may be `MaybeUninit`).
/// `out_reply`'s prompt/message buffers must cover their declared capacities.
pub unsafe extern "C" fn nc_match_crv_dir_v1_session_create(
    config: *const McdConfigV1,
    out_session: *mut McdSessionHandleV1,
    out_reply: *const McdReplyOutV1,
) -> i32 {
    let cfg = match read_aligned(config) {
        Ok(c) => c,
        Err(status) => return status,
    };
    if let Err(status) = check_header(cfg.version, cfg.size, size_of::<McdConfigV1>()) {
        return status;
    }
    if cfg.reserved != 0
        || cfg.options_reserved != 0
        || cfg.family != FAMILY_MATCH_CURVE_DIRECTION_V1
        || cfg.operation != OP_MATCH_CURVE_DIRECTION_V1
    {
        return MALFORMED;
    }
    if !ptr_aligned(out_session) {
        return MALFORMED;
    }
    let cfg_span = match Span::from_raw(config, 1) {
        Some(s) => s,
        None => return MALFORMED,
    };
    let sess_span = match Span::from_raw(out_session, 1) {
        Some(s) => s,
        None => return MALFORMED,
    };
    let reply_out = match validate_reply_out(out_reply, &[cfg_span], &[sess_span]) {
        Ok(o) => o,
        Err(status) => return status,
    };

    let (session, reply) = match Session::begin(BeginInputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: CorrelationV1 {
            session_id: cfg.session_id,
            request_id: 1,
            document_id: cfg.document_id,
            document_revision: cfg.document_revision,
        },
        options: MatchCrvDirOptionsV1 {
            reserved: cfg.options_reserved,
        },
    }) {
        Ok(pair) => pair,
        Err(err) => return error_to_abi_status(&err),
    };

    abi_guarded(|reg| {
        let slot = reg
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(reg.slots.len());
        if slot == SESSIONS_LIMIT_V1 {
            return LIMIT;
        }
        let Some(next_gen) = reg.next_gen.checked_add(1) else {
            return LIMIT;
        };
        if let Err(status) = write_step_reply(&reply_out, &reply) {
            return status;
        }
        let generation = reg.next_gen;
        reg.next_gen = next_gen;
        let entry = Some(AbiEntry {
            generation,
            session,
        });
        if let Some(existing) = reg.slots.get_mut(slot) {
            *existing = entry;
        } else {
            reg.slots.push(entry);
        }
        std::ptr::write(
            out_session,
            McdSessionHandleV1 {
                slot: (slot as u32) + 1,
                generation,
            },
        );
        OK
    })
}

/// Feed a text/enter/cancel/option event into a session.
///
/// # Safety
/// `input` and `out_reply` must point to readable, aligned descriptors; all buffer pointers
/// must cover their declared capacities and must not overlap each other or any input buffer.
pub unsafe extern "C" fn nc_match_crv_dir_v1_feed_text(
    handle: McdSessionHandleV1,
    input: *const McdTextInputV1,
    out_reply: *const McdReplyOutV1,
) -> i32 {
    let inp = match read_aligned(input) {
        Ok(i) => i,
        Err(status) => return status,
    };
    if let Err(status) = check_header(inp.version, inp.size, size_of::<McdTextInputV1>()) {
        return status;
    }
    if inp.reserved != 0
        || (inp.text.is_null() && inp.text_len != 0)
        || (inp.selection.is_null() && inp.selection_len != 0)
        || (inp.selection_len > 0 && !ptr_aligned(inp.selection))
    {
        return MALFORMED;
    }
    if inp.selection_len > MAX_TARGETS_V1 {
        return LIMIT;
    }
    let mut in_spans = Vec::with_capacity(3 + inp.selection_len);
    let Some(inp_span) = Span::from_raw(input, 1) else {
        return MALFORMED;
    };
    in_spans.push(inp_span);
    let Some(txt_span) = Span::from_raw(inp.text, inp.text_len) else {
        return MALFORMED;
    };
    in_spans.push(txt_span);
    let Some(sel_span) = Span::from_raw(inp.selection, inp.selection_len) else {
        return MALFORMED;
    };
    in_spans.push(sel_span);

    let sel_refs = if inp.selection_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(inp.selection, inp.selection_len)
    };
    for r in sel_refs {
        let Some(s) = Span::from_raw(r.ptr, r.len) else {
            return MALFORMED;
        };
        in_spans.push(s);
    }
    let reply_out = match validate_reply_out(out_reply, &in_spans, &[]) {
        Ok(o) => o,
        Err(status) => return status,
    };

    let text = match read_utf8_span(inp.text, inp.text_len) {
        Ok(s) => s.to_owned(),
        Err(status) => return status,
    };
    let mut selection = Vec::with_capacity(sel_refs.len());
    for r in sel_refs {
        match read_utf8_span(r.ptr, r.len) {
            Ok(name) => selection.push(name.to_owned()),
            Err(status) => return status,
        }
    }

    let value = match inp.kind {
        MCD_INPUT_ENTER if inp.text_len == 0 => InputValueV1::Enter { selection },
        MCD_INPUT_CANCEL if inp.text_len == 0 && inp.selection_len == 0 => InputValueV1::Cancel,
        MCD_INPUT_TEXT if inp.selection_len == 0 => InputValueV1::Text { text },
        MCD_INPUT_OPTION if inp.selection_len == 0 => InputValueV1::Option { name: text },
        _ => return MALFORMED,
    };

    abi_guarded(|reg| {
        let Some(entry) = reg.get_mut(handle) else {
            return STALE;
        };
        let mut next_session = entry.session.clone();
        let event = EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: CorrelationV1 {
                session_id: next_session.session_id,
                request_id: inp.request_id,
                document_id: next_session.document_id,
                document_revision: inp.document_revision,
            },
            value,
        };
        let reply = match next_session.feed(event) {
            Ok(r) => r,
            Err(err) => return error_to_abi_status(&err),
        };
        if let Err(status) = write_step_reply(&reply_out, &reply) {
            return status;
        }
        entry.session = next_session;
        OK
    })
}

unsafe fn collect_fact_spans(raw: &McdCurveFactV1, spans: &mut Vec<Span>) -> Result<(), i32> {
    check_header(raw.version, raw.size, size_of::<McdCurveFactV1>())?;
    if (raw.flags
        & !(MCD_FACT_FOUND | MCD_FACT_DISPLAY_PROXY | MCD_FACT_HAS_MASTER | MCD_FACT_CLOSED))
        != 0
        || (raw.name.is_null() && raw.name_len != 0)
        || (raw.flip_refusal.is_null() && raw.flip_refusal_len != 0)
        || (raw.samples.is_null() && raw.sample_count != 0)
        || (raw.sample_count > 0 && !ptr_aligned(raw.samples))
    {
        return Err(MALFORMED);
    }
    if raw.sample_count > MAX_SAMPLES_PER_CURVE_V1 {
        return Err(LIMIT);
    }
    spans.push(Span::from_raw(raw.name, raw.name_len).ok_or(MALFORMED)?);
    spans.push(Span::from_raw(raw.flip_refusal, raw.flip_refusal_len).ok_or(MALFORMED)?);
    spans.push(Span::from_raw(raw.samples, raw.sample_count).ok_or(MALFORMED)?);
    Ok(())
}

unsafe fn parse_curve_fact(raw: &McdCurveFactV1) -> Result<CurveCandidateV1, i32> {
    let geometry_kind = GeometryKindV1::from_raw(raw.geometry_kind).ok_or(MALFORMED)?;
    let name = read_utf8_span(raw.name, raw.name_len)?.to_owned();
    let flip_refusal = if raw.flip_refusal_len == 0 {
        None
    } else {
        Some(read_utf8_span(raw.flip_refusal, raw.flip_refusal_len)?.to_owned())
    };
    let samples = if raw.sample_count == 0 {
        None
    } else {
        let pts = std::slice::from_raw_parts(raw.samples, raw.sample_count).to_vec();
        Some(CurveSampleSetV1 {
            closed: (raw.flags & MCD_FACT_CLOSED) != 0,
            points: pts,
        })
    };
    Ok(CurveCandidateV1 {
        object_id: raw.object_id,
        revision: raw.revision,
        name,
        found: (raw.flags & MCD_FACT_FOUND) != 0,
        geometry_kind,
        is_display_proxy: (raw.flags & MCD_FACT_DISPLAY_PROXY) != 0,
        has_master: (raw.flags & MCD_FACT_HAS_MASTER) != 0,
        flip_refusal,
        samples,
    })
}

/// Feed resolved curve facts (or service reply) into a session.
///
/// # Safety
/// `input` and `out_reply` must point to valid aligned records with non-overlapping buffers.
pub unsafe extern "C" fn nc_match_crv_dir_v1_feed_resolved(
    handle: McdSessionHandleV1,
    input: *const McdResolvedBatchInputV1,
    out_reply: *const McdReplyOutV1,
) -> i32 {
    let inp = match read_aligned(input) {
        Ok(i) => i,
        Err(status) => return status,
    };
    if let Err(status) = check_header(inp.version, inp.size, size_of::<McdResolvedBatchInputV1>()) {
        return status;
    }
    if inp.reserved != 0
        || inp.is_service_reply > 1
        || (inp.targets.is_null() && inp.targets_len != 0)
        || (inp.targets_len > 0 && !ptr_aligned(inp.targets))
    {
        return MALFORMED;
    }
    if inp.targets_len > MAX_TARGETS_V1 {
        return LIMIT;
    }
    let mut in_spans = Vec::with_capacity(8 + inp.targets_len * 3);
    let Some(inp_span) = Span::from_raw(input, 1) else {
        return MALFORMED;
    };
    in_spans.push(inp_span);
    let Some(tgts_span) = Span::from_raw(inp.targets, inp.targets_len) else {
        return MALFORMED;
    };
    in_spans.push(tgts_span);
    if let Err(status) = collect_fact_spans(&inp.reference, &mut in_spans) {
        return status;
    }
    let raw_targets = if inp.targets_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(inp.targets, inp.targets_len)
    };
    for raw in raw_targets {
        if let Err(status) = collect_fact_spans(raw, &mut in_spans) {
            return status;
        }
    }
    let reply_out = match validate_reply_out(out_reply, &in_spans, &[]) {
        Ok(o) => o,
        Err(status) => return status,
    };

    let reference = match parse_curve_fact(&inp.reference) {
        Ok(r) => r,
        Err(status) => return status,
    };
    let mut targets = Vec::with_capacity(raw_targets.len());
    for raw in raw_targets {
        match parse_curve_fact(raw) {
            Ok(t) => targets.push(t),
            Err(status) => return status,
        }
    }

    abi_guarded(|reg| {
        let Some(entry) = reg.get_mut(handle) else {
            return STALE;
        };
        let mut next_session = entry.session.clone();
        let value = if inp.is_service_reply == 1 {
            InputValueV1::CurvesResolved {
                service_correlation: ServiceCorrelationV1 {
                    session_id: next_session.session_id,
                    service_request_id: inp.service_request_id,
                    document_id: next_session.document_id,
                    base_revision: inp.document_revision,
                },
                reference,
                targets,
            }
        } else {
            InputValueV1::ResolvedBatch { reference, targets }
        };
        let event = EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: CorrelationV1 {
                session_id: next_session.session_id,
                request_id: inp.request_id,
                document_id: next_session.document_id,
                document_revision: inp.document_revision,
            },
            value,
        };
        let reply = match next_session.feed(event) {
            Ok(r) => r,
            Err(err) => return error_to_abi_status(&err),
        };
        if let Err(status) = write_step_reply(&reply_out, &reply) {
            return status;
        }
        entry.session = next_session;
        OK
    })
}

/// Claim a pending effect and serialize its typed `match_curve_direction_v1` packet.
///
/// Capacity negotiation (`CAPACITY`) writes ONLY `*out_packet_len` and leaves the effect
/// unclaimed so retrying with a larger buffer succeeds without `DUPLICATE`.
///
/// # Safety
/// All output pointers (`out_summary`, `out_packet_bytes`, `out_packet_len`) must be valid,
/// aligned, non-overlapping, and writable for their capacities (may be `MaybeUninit`).
pub unsafe extern "C" fn nc_match_crv_dir_v1_claim_packet(
    handle: McdSessionHandleV1,
    req: *const McdClaimRequestV1,
    out_summary: *mut McdPacketHeaderV1,
    out_packet_bytes: *mut u8,
    packet_capacity: usize,
    out_packet_len: *mut usize,
) -> i32 {
    let claim_req = match read_aligned(req) {
        Ok(r) => r,
        Err(status) => return status,
    };
    if let Err(status) = check_header(
        claim_req.version,
        claim_req.size,
        size_of::<McdClaimRequestV1>(),
    ) {
        return status;
    }
    if claim_req.reserved != 0
        || claim_req.pad != 0
        || !ptr_aligned(out_summary)
        || !ptr_aligned(out_packet_len)
        || (packet_capacity > 0 && out_packet_bytes.is_null())
    {
        return MALFORMED;
    }
    let in_spans = [match Span::from_raw(req, 1) {
        Some(s) => s,
        None => return MALFORMED,
    }];
    let out_spans = [
        match Span::from_raw(out_summary, 1) {
            Some(s) => s,
            None => return MALFORMED,
        },
        match Span::from_raw(out_packet_bytes, packet_capacity) {
            Some(s) => s,
            None => return MALFORMED,
        },
        match Span::from_raw(out_packet_len, 1) {
            Some(s) => s,
            None => return MALFORMED,
        },
    ];
    if let Err(status) = validate_pairwise_disjoint(&in_spans, &out_spans) {
        return status;
    }

    abi_guarded(|reg| {
        let Some(entry) = reg.get_mut(handle) else {
            return STALE;
        };
        let mut next_session = entry.session.clone();
        let packet = match next_session.claim(
            claim_req.request_id,
            claim_req.effect_id,
            claim_req.document_revision,
        ) {
            Ok(p) => p,
            Err(err) => return error_to_abi_status(&err),
        };
        let bytes = match packet.encode() {
            Ok(b) => b,
            Err(err) => return error_to_abi_status(&err),
        };
        if bytes.len() > packet_capacity {
            std::ptr::write(out_packet_len, bytes.len());
            return CAPACITY;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_packet_bytes, bytes.len());
        }
        std::ptr::write(out_packet_len, bytes.len());
        std::ptr::write(
            out_summary,
            McdPacketHeaderV1 {
                version: SCHEMA_VERSION_V1,
                size: size_of::<McdPacketHeaderV1>() as u32,
                family: packet.family,
                operation: packet.operation,
                session_id: packet.session_id,
                request_id: packet.request_id,
                effect_id: packet.effect_id,
                base_revision: packet.base_revision,
                reverse_count: packet.reverse_count,
                matching_count: packet.matching_count,
                skipped_reference_count: packet.skipped_reference_count,
                packet_bytes_len: bytes.len() as u32,
            },
        );
        entry.session = next_session;
        OK
    })
}

/// Acknowledge a claimed effect (`APPLIED`, `FAILED`, or `CANCELLED`).
///
/// # Safety
/// `outcome` and `out_reply` must point to valid aligned descriptors with non-overlapping buffers.
pub unsafe extern "C" fn nc_match_crv_dir_v1_resolve(
    handle: McdSessionHandleV1,
    outcome: *const McdEffectOutcomeV1,
    out_reply: *const McdReplyOutV1,
) -> i32 {
    let outc = match read_aligned(outcome) {
        Ok(o) => o,
        Err(status) => return status,
    };
    if let Err(status) = check_header(outc.version, outc.size, size_of::<McdEffectOutcomeV1>()) {
        return status;
    }
    if outc.reserved != 0
        || (outc.reversed_ids.is_null() && outc.reversed_ids_len != 0)
        || (outc.reversed_ids_len > 0 && !ptr_aligned(outc.reversed_ids))
        || (outc.reason.is_null() && outc.reason_len != 0)
    {
        return MALFORMED;
    }
    if outc.reversed_ids_len > MAX_TARGETS_V1 {
        return LIMIT;
    }
    let in_spans = [
        match Span::from_raw(outcome, 1) {
            Some(s) => s,
            None => return MALFORMED,
        },
        match Span::from_raw(outc.reversed_ids, outc.reversed_ids_len) {
            Some(s) => s,
            None => return MALFORMED,
        },
        match Span::from_raw(outc.reason, outc.reason_len) {
            Some(s) => s,
            None => return MALFORMED,
        },
    ];
    let reply_out = match validate_reply_out(out_reply, &in_spans, &[]) {
        Ok(o) => o,
        Err(status) => return status,
    };
    let reversed_ids = if outc.reversed_ids_len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(outc.reversed_ids, outc.reversed_ids_len).to_vec()
    };
    let reason = match read_utf8_span(outc.reason, outc.reason_len) {
        Ok(s) => s.to_owned(),
        Err(status) => return status,
    };

    let parsed = match outc.outcome {
        MCD_OUTCOME_APPLIED if reason.is_empty() => EffectOutcomeV1::Applied {
            request_id: outc.request_id,
            effect_id: outc.effect_id,
            new_revision: outc.document_revision,
            reversed_ids,
        },
        MCD_OUTCOME_FAILED if reversed_ids.is_empty() => EffectOutcomeV1::Failed {
            request_id: outc.request_id,
            effect_id: outc.effect_id,
            revision: outc.document_revision,
            reason,
        },
        MCD_OUTCOME_CANCELLED if reversed_ids.is_empty() && reason.is_empty() => {
            EffectOutcomeV1::Cancelled {
                request_id: outc.request_id,
                effect_id: outc.effect_id,
                revision: outc.document_revision,
            }
        }
        _ => return MALFORMED,
    };

    abi_guarded(|reg| {
        let Some(entry) = reg.get_mut(handle) else {
            return STALE;
        };
        let mut next_session = entry.session.clone();
        let reply = match next_session.resolve(parsed) {
            Ok(r) => r,
            Err(err) => return error_to_abi_status(&err),
        };
        if let Err(status) = write_step_reply(&reply_out, &reply) {
            return status;
        }
        entry.session = next_session;
        OK
    })
}

/// Destroy a family-local session handle.
pub extern "C" fn nc_match_crv_dir_v1_session_destroy(handle: McdSessionHandleV1) -> i32 {
    abi_guarded(|reg| {
        let Some(idx) = handle.slot.checked_sub(1).map(|s| s as usize) else {
            return STALE;
        };
        let Some(slot) = reg.slots.get_mut(idx) else {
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

/// Validate that an object-ID list has no duplicate non-nil IDs (`OURS:` helper).
pub fn has_unique_object_ids(ids: &[ObjectIdV1]) -> bool {
    let mut seen = BTreeSet::new();
    ids.iter().all(|id| *id != [0u8; 16] && seen.insert(*id))
}
