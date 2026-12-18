//! `InterpCrv` offline native command session and versioned build packet (#691).
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/commands.py` (`InterpCrvCmd`,
//! `_curve_point_prompt`, `_close_gated_prompt`, `_close_variable_curve`, `Command.on_point`,
//! `Command._should_autoclose`) and `narwhal3d/bridge.py` (`make_interpolated_curve`).
//! Reference documentation inspected: `commands/curve.htm#InterpCrv` and the `Alt`
//! keyboard-modifier rule ("Suspends `Polyline`, `Curve`, and `InterpCrv` autoclose").
//!
//! # What this module owns
//!
//! - The `InterpCrv` variable-point session state machine: prompts, `Close` gating at
//!   three points, local pick `Undo` (updating only session state, never document history),
//!   `autoclose` within document tolerance, `Alt` (`suspend_autoclose`) suspending
//!   autoclose without suspending explicit `Close`, `Enter` completion (`>= 2` points) or
//!   early refusal (`< 2` points), `Cancel`, and option handling.
//! - One version=1 / size-tagged build packet (`CreateInterpolatedCurvePacketV1` and its
//!   deterministic byte encoding), carrying the family/op discriminator, ordered
//!   interpolation points, cubic degree request (`3`), periodic flag, tolerance, document
//!   revision, and request/effect identity.
//! - The family-local versioned C ABI (`nc_interpcrv_*`) with strict pointer, alignment,
//!   overlap, capacity, revision, duplicate-claim, and acknowledgement validation.
//! - The consumer preflight contract (`preflight_packet`), validating revision, capability,
//!   layer availability, and packet invariants before any document allocation.
//!
//! # What remains outside this module
//!
//! - Exact NURBS interpolation math lives in `narwhal_pure_core::interpolate`; this module
//!   never implements a second solver.
//! - Production `CommandId` / `catalog.rs` / `commands.py` activation remains off pending
//!   host SDK consumer and actual-host Undo/reload qualification.
//!
//! # OURS choices
//!
//! - The versioned V1 wire layout (`NcInterpCrv*`, `CreateInterpolatedCurvePacketV1`,
//!   `PACKET_FAMILY_ID_V1`, `MAX_POINTS_V1 = 2048` matching
//!   `narwhal_pure_core::interpolate`) and explicit consumer preflight refusal codes are
//!   this project's boundary contract.

use crate::protocol::{strip, CPlane, Descriptor, OptionHit, OptionKind, OptionSpec, Protocol};
use crate::text;
use crate::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, INPUT_CANCEL, INPUT_ENTER, INPUT_POINT,
    INPUT_TEXT, LIMIT, MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED,
    OUT_OF_ORDER, STALE, UNSUPPORTED, VERSION_MISMATCH,
};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};

/// Only schema version accepted or emitted by `create_interpolated_curve_v1`.
pub const SCHEMA_VERSION_V1: u32 = ABI_VERSION;

/// Family discriminator (`"NIC1"` in ASCII big-endian) for `CreateInterpolatedCurvePacketV1`.
pub const PACKET_FAMILY_ID_V1: u32 = 0x4E49_4331;

/// Fixed byte length of the V1 packet header before packed `[f64; 3]` points.
pub const PACKET_HEADER_BYTES_V1: usize = 72;

/// Maximum interpolation points admitted by this session, matching `narwhal_pure_core::interpolate`.
pub const MAX_POINTS_V1: usize = 2048;

/// Maximum UTF-8 bytes accepted for input/outcome text fields.
pub const MAX_TEXT_BYTES_V1: usize = 4096;

/// Bounded session slot count for the family-local C ABI registry.
pub const MAX_SESSIONS_V1: usize = 64;

/// Cubic interpolation degree requested by `InterpCrv`.
pub const INTERP_DEGREE_V1: u32 = 3;

/// Default coincidence/autoclose tolerance when caller specifies none explicitly.
pub const DEFAULT_TOLERANCE_V1: f64 = 1e-3;

/// Duplicate-endpoint normalization tolerance matching `narwhal_pure_core::interpolate`.
const CLOSED_ENDPOINT_TOL_V1: f64 = 1e-12;

/// Packet flag: curve is closed periodic.
pub const PACKET_FLAG_PERIODIC_V1: u32 = 1 << 0;
/// Packet flag: curve closed via start-point autoclose rather than explicit `Close`.
pub const PACKET_FLAG_AUTOCLOSED_V1: u32 = 1 << 1;
const PACKET_VALID_FLAGS_V1: u32 = PACKET_FLAG_PERIODIC_V1 | PACKET_FLAG_AUTOCLOSED_V1;

/// Input flag (`NcInterpCrvInput::flags`): `Alt` key held for this pick, suspending autoclose.
pub const INPUT_FLAG_SUSPEND_AUTOCLOSE_V1: u32 = 1 << 0;
const INPUT_VALID_FLAGS_V1: u32 = INPUT_FLAG_SUSPEND_AUTOCLOSE_V1;

/// Session transition kind matching `engine::Transition` numeric values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum TransitionV1 {
    Prompt = 1,
    Effect = 2,
    Done = 3,
    Cancelled = 4,
    Failed = 5,
}

/// Typed curve-build operation discriminator carried inside `CreateInterpolatedCurvePacketV1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CurveBuildOpV1 {
    /// Open cubic interpolation through every ordered pick (`>= 2` points).
    InterpolateOpen = 1,
    /// Closed periodic cubic interpolation through unique picks (`>= 3` points).
    InterpolatePeriodic = 2,
    /// Control-point curve construction (never emitted by an unmutated `InterpCrv` producer).
    ControlPointCurve = 3,
}

impl CurveBuildOpV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::InterpolateOpen),
            2 => Some(Self::InterpolatePeriodic),
            3 => Some(Self::ControlPointCurve),
            _ => None,
        }
    }

    pub fn is_interpolated(self) -> bool {
        matches!(self, Self::InterpolateOpen | Self::InterpolatePeriodic)
    }

    pub fn is_periodic(self) -> bool {
        matches!(self, Self::InterpolatePeriodic)
    }
}

/// Session-level handle returned by `nc_interpcrv_session_create`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct NcInterpCrvSession {
    pub slot: u32,
    pub generation: u32,
}

/// Initial session configuration (`*const` input).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NcInterpCrvConfig {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub flags: u32,
    pub document_revision: u64,
    pub tolerance: f64,
    pub cplane_origin: [f64; 3],
    pub cplane_xaxis: [f64; 3],
    pub cplane_yaxis: [f64; 3],
    pub cplane_zaxis: [f64; 3],
    pub model_unit: *const u8,
    pub model_unit_len: usize,
}

/// One feed event (`*const` input).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NcInterpCrvInput {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub kind: u32,
    pub flags: u32,
    pub reserved: u32,
    pub pad: u32,
    pub point: [f64; 3],
    pub text: *const u8,
    pub text_len: usize,
}

/// Claim request (`*const` input).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NcInterpCrvClaimRequest {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub pad: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
}

/// Claimed effect summary (`*mut` pure output; caller may pass `MaybeUninit`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NcInterpCrvClaim {
    pub version: u32,
    pub size: u32,
    pub op: u32,
    pub flags: u32,
    pub degree: u32,
    pub point_count: u32,
    pub effect_revision: u64,
    pub tolerance: f64,
    pub first_point: [f64; 3],
    pub last_point: [f64; 3],
}

/// Packet serialization query (`*const` input).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NcInterpCrvPacketQuery {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub pad: u32,
    pub request: u64,
    pub effect: u64,
}

/// Packet serialization metadata (`*mut` pure output; caller may pass `MaybeUninit`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NcInterpCrvPacketMeta {
    pub version: u32,
    pub size: u32,
    pub op: u32,
    pub flags: u32,
    pub degree: u32,
    pub point_count: u32,
    pub reserved: u32,
    pub pad: u32,
    pub required_bytes: usize,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub tolerance: f64,
}

/// Effect acknowledgement (`*const` input).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NcInterpCrvEffectResult {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub outcome: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
}

/// Session transition reply (`*mut` pure output; caller may pass `MaybeUninit`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NcInterpCrvReply {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub flags: u32,
    pub op: u32,
    pub point_count: u32,
    pub effect: u64,
    pub effect_revision: u64,
    pub prompt_len: usize,
    pub message_len: usize,
}

/// Version=1 / size-tagged build packet emitted when `InterpCrv` finishes picking.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateInterpolatedCurvePacketV1 {
    pub schema_version: u32,
    pub total_size: u32,
    pub family_id: u32,
    pub op: CurveBuildOpV1,
    pub flags: u32,
    pub degree: u32,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub tolerance: f64,
    pub points: Vec<[f64; 3]>,
}

impl CreateInterpolatedCurvePacketV1 {
    /// Construct a validated packet for the given operation and ordered points.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        op: CurveBuildOpV1,
        periodic: bool,
        autoclosed: bool,
        tolerance: f64,
        document_revision: u64,
        request_id: u64,
        effect_id: u64,
        points: Vec<[f64; 3]>,
    ) -> Result<Self, i32> {
        let mut flags = 0u32;
        if periodic {
            flags |= PACKET_FLAG_PERIODIC_V1;
        }
        if autoclosed {
            flags |= PACKET_FLAG_AUTOCLOSED_V1;
        }
        let payload_bytes = points
            .len()
            .checked_mul(24)
            .and_then(|n| PACKET_HEADER_BYTES_V1.checked_add(n))
            .ok_or(LIMIT)?;
        let total_size = u32::try_from(payload_bytes).map_err(|_| LIMIT)?;
        let pkt = Self {
            schema_version: SCHEMA_VERSION_V1,
            total_size,
            family_id: PACKET_FAMILY_ID_V1,
            op,
            flags,
            degree: INTERP_DEGREE_V1,
            document_revision,
            request_id,
            effect_id,
            tolerance,
            points,
        };
        pkt.validate()?;
        Ok(pkt)
    }

    pub fn is_periodic(&self) -> bool {
        (self.flags & PACKET_FLAG_PERIODIC_V1) != 0
    }

    pub fn is_autoclosed(&self) -> bool {
        (self.flags & PACKET_FLAG_AUTOCLOSED_V1) != 0
    }

    /// Structural, bounds, finiteness, and tag validation.
    pub fn validate(&self) -> Result<(), i32> {
        if self.schema_version != SCHEMA_VERSION_V1 {
            return Err(VERSION_MISMATCH);
        }
        if self.family_id != PACKET_FAMILY_ID_V1 {
            return Err(MALFORMED);
        }
        if (self.flags & !PACKET_VALID_FLAGS_V1) != 0 {
            return Err(MALFORMED);
        }
        if self.is_autoclosed() && !self.is_periodic() {
            return Err(MALFORMED);
        }
        if self.degree != INTERP_DEGREE_V1 {
            return Err(UNSUPPORTED);
        }
        if !self.tolerance.is_finite() || self.tolerance <= 0.0 {
            return Err(MALFORMED);
        }
        if self.points.len() > MAX_POINTS_V1 {
            return Err(LIMIT);
        }
        if self.points.iter().flatten().any(|v| !v.is_finite()) {
            return Err(MALFORMED);
        }
        let expected_bytes = PACKET_HEADER_BYTES_V1
            .checked_add(self.points.len().checked_mul(24).ok_or(LIMIT)?)
            .ok_or(LIMIT)?;
        if self.total_size as usize != expected_bytes {
            return Err(MALFORMED);
        }
        let min_pts = match self.op {
            CurveBuildOpV1::InterpolateOpen | CurveBuildOpV1::ControlPointCurve => {
                if self.is_periodic() {
                    return Err(MALFORMED);
                }
                2
            }
            CurveBuildOpV1::InterpolatePeriodic => {
                if !self.is_periodic() {
                    return Err(MALFORMED);
                }
                if let (Some(&first), Some(&last)) = (self.points.first(), self.points.last()) {
                    let d = text::dist(first, last);
                    if !d.is_finite() || d <= CLOSED_ENDPOINT_TOL_V1 {
                        return Err(MALFORMED);
                    }
                }
                3
            }
        };
        if self.points.len() < min_pts {
            return Err(MALFORMED);
        }
        if self.request_id == 0 || self.effect_id == 0 {
            return Err(MALFORMED);
        }
        Ok(())
    }

    /// Serialize into deterministic little-endian wire bytes: 72-byte header + packed `[f64; 3]`.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, i32> {
        self.validate()?;
        let mut out = Vec::with_capacity(self.total_size as usize);
        let point_count = u32::try_from(self.points.len()).map_err(|_| LIMIT)?;
        let header_size = u32::try_from(PACKET_HEADER_BYTES_V1).map_err(|_| MALFORMED)?;
        out.extend_from_slice(&self.schema_version.to_le_bytes());
        out.extend_from_slice(&header_size.to_le_bytes());
        out.extend_from_slice(&self.total_size.to_le_bytes());
        out.extend_from_slice(&self.family_id.to_le_bytes());
        out.extend_from_slice(&(self.op as u32).to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved
        out.extend_from_slice(&self.degree.to_le_bytes());
        out.extend_from_slice(&point_count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved2
        out.extend_from_slice(&self.document_revision.to_le_bytes());
        out.extend_from_slice(&self.request_id.to_le_bytes());
        out.extend_from_slice(&self.effect_id.to_le_bytes());
        out.extend_from_slice(&self.tolerance.to_le_bytes());
        for pt in &self.points {
            for coord in pt {
                out.extend_from_slice(&coord.to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Decode and validate a serialized V1 packet from bytes.
    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, i32> {
        if bytes.len() < PACKET_HEADER_BYTES_V1 {
            return Err(MALFORMED);
        }
        let read_u32 = |off: usize| -> Result<u32, i32> {
            let slice = bytes.get(off..off + 4).ok_or(MALFORMED)?;
            let arr: [u8; 4] = slice.try_into().map_err(|_| MALFORMED)?;
            Ok(u32::from_le_bytes(arr))
        };
        let read_u64 = |off: usize| -> Result<u64, i32> {
            let slice = bytes.get(off..off + 8).ok_or(MALFORMED)?;
            let arr: [u8; 8] = slice.try_into().map_err(|_| MALFORMED)?;
            Ok(u64::from_le_bytes(arr))
        };
        let read_f64 = |off: usize| -> Result<f64, i32> {
            let slice = bytes.get(off..off + 8).ok_or(MALFORMED)?;
            let arr: [u8; 8] = slice.try_into().map_err(|_| MALFORMED)?;
            Ok(f64::from_le_bytes(arr))
        };

        let schema_version = read_u32(0)?;
        if schema_version != SCHEMA_VERSION_V1 {
            return Err(VERSION_MISMATCH);
        }
        let header_size = read_u32(4)?;
        if header_size as usize != PACKET_HEADER_BYTES_V1 {
            return Err(MALFORMED);
        }
        let total_size = read_u32(8)?;
        if total_size as usize != bytes.len() {
            return Err(MALFORMED);
        }
        let family_id = read_u32(12)?;
        let op = CurveBuildOpV1::from_raw(read_u32(16)?).ok_or(UNSUPPORTED)?;
        let flags = read_u32(20)?;
        let reserved = read_u32(24)?;
        let degree = read_u32(28)?;
        let point_count = read_u32(32)? as usize;
        let reserved2 = read_u32(36)?;
        if reserved != 0 || reserved2 != 0 {
            return Err(MALFORMED);
        }
        if point_count > MAX_POINTS_V1 {
            return Err(LIMIT);
        }
        let expected_len = PACKET_HEADER_BYTES_V1
            .checked_add(point_count.checked_mul(24).ok_or(LIMIT)?)
            .ok_or(LIMIT)?;
        if bytes.len() != expected_len {
            return Err(MALFORMED);
        }
        let document_revision = read_u64(40)?;
        let request_id = read_u64(48)?;
        let effect_id = read_u64(56)?;
        let tolerance = read_f64(64)?;

        let mut points = Vec::with_capacity(point_count);
        for idx in 0..point_count {
            let base = PACKET_HEADER_BYTES_V1 + idx * 24;
            let x = read_f64(base)?;
            let y = read_f64(base + 8)?;
            let z = read_f64(base + 16)?;
            points.push([x, y, z]);
        }

        let packet = Self {
            schema_version,
            total_size,
            family_id,
            op,
            flags,
            degree,
            document_revision,
            request_id,
            effect_id,
            tolerance,
            points,
        };
        packet.validate()?;
        Ok(packet)
    }
}

/// Refusal returned by [`preflight_packet`] before any document allocation occurs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsumerRefusalV1 {
    StaleRevision { expected: u64, actual: u64 },
    UnsupportedOperation { diagnostic: String },
    MissingExactCapability { diagnostic: String },
    InvalidLayer { diagnostic: String },
    MalformedPacket { status: i32 },
}

/// Validated, preflighted apply plan produced by [`preflight_packet`].
#[derive(Clone, Debug, PartialEq)]
pub struct ApplyPlanV1 {
    pub op: CurveBuildOpV1,
    pub periodic: bool,
    pub autoclosed: bool,
    pub degree: u32,
    pub tolerance: f64,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub points: Vec<[f64; 3]>,
    pub consume_ids: Vec<u64>,
    pub history_label: &'static str,
}

/// Preflight a claimed packet before touching the document or recording Undo history.
///
/// Refuses stale revisions, non-interpolated ops, missing exact capabilities, inactive/invalid
/// layers, or malformed/non-finite packets with zero document allocations or mutations.
pub fn preflight_packet(
    packet: &CreateInterpolatedCurvePacketV1,
    current_revision: u64,
    active_layer_valid: bool,
    exact_capability_available: bool,
) -> Result<ApplyPlanV1, ConsumerRefusalV1> {
    if let Err(status) = packet.validate() {
        return Err(ConsumerRefusalV1::MalformedPacket { status });
    }
    if !packet.op.is_interpolated() {
        return Err(ConsumerRefusalV1::UnsupportedOperation {
            diagnostic: "InterpCrv: control-point construction op is not valid for InterpCrv"
                .into(),
        });
    }
    if packet.document_revision != current_revision {
        return Err(ConsumerRefusalV1::StaleRevision {
            expected: packet.document_revision,
            actual: current_revision,
        });
    }
    if !exact_capability_available {
        return Err(ConsumerRefusalV1::MissingExactCapability {
            diagnostic: "InterpCrv: exact interpolation capability is not available".into(),
        });
    }
    if !active_layer_valid {
        return Err(ConsumerRefusalV1::InvalidLayer {
            diagnostic: "InterpCrv: active output layer is missing or invalid".into(),
        });
    }
    Ok(ApplyPlanV1 {
        op: packet.op,
        periodic: packet.is_periodic(),
        autoclosed: packet.is_autoclosed(),
        degree: packet.degree,
        tolerance: packet.tolerance,
        document_revision: packet.document_revision,
        request_id: packet.request_id,
        effect_id: packet.effect_id,
        points: packet.points.clone(),
        consume_ids: Vec::new(),
        history_label: "InterpCrv",
    })
}

/// Option indices in [`descriptor`].
const OPT_CLOSE: usize = 0;
const OPT_UNDO: usize = 1;

/// MEASURED `InterpCrvCmd` descriptor (`commands.py:InterpCrvCmd`).
pub fn descriptor() -> Arc<Descriptor> {
    static INTERP_CRV: OnceLock<Arc<Descriptor>> = OnceLock::new();
    INTERP_CRV
        .get_or_init(|| {
            let mode = |name: &str| OptionSpec {
                name: name.into(),
                kind: OptionKind::Mode,
                default: None,
            };
            Arc::new(Descriptor {
                name: "InterpCrv".into(),
                steps: Vec::new(),
                variable_points: true,
                options: vec![mode("Close"), mode("Undo")],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        })
        .clone()
}

/// MEASURED `_curve_point_prompt` (`commands.py:4119-4124`).
fn curve_point_base_prompt(point_index_1_based: usize) -> &'static str {
    if point_index_1_based <= 1 {
        "Start of curve:"
    } else if point_index_1_based == 2 {
        "Next point:"
    } else {
        "Next point. Press Enter when done:"
    }
}

/// Drop any trailing duplicate closing endpoints within `1e-12`, matching `narwhal_pure_core::interpolate`.
fn normalize_closed_picks(points: &[[f64; 3]]) -> Vec<[f64; 3]> {
    let mut end = points.len();
    if let Some(&first) = points.first() {
        while end > 2 {
            let Some(&last) = points.get(end - 1) else {
                break;
            };
            let d = text::dist(first, last);
            if d.is_finite() && d <= CLOSED_ENDPOINT_TOL_V1 {
                end -= 1;
            } else {
                break;
            }
        }
    }
    points.get(..end).map_or_else(Vec::new, |s| s.to_vec())
}

/// Input event for [`InterpCrvSession::feed`].
#[derive(Clone, Debug, PartialEq)]
pub enum InterpCrvInput {
    Enter,
    Cancel,
    Point {
        point: [f64; 3],
        suspend_autoclose: bool,
    },
    Text {
        text: String,
        suspend_autoclose: bool,
    },
}

/// Effect acknowledgement for [`InterpCrvSession::resolve`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpCrvOutcome<'a> {
    Applied { revision: u64, text: &'a str },
    Failed { revision: u64, reason: &'a str },
    Cancelled { revision: u64 },
}

/// Pending claimable effect held by an `InterpCrvSession`.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingEffect {
    pub request: u64,
    pub id: u64,
    pub base_revision: u64,
    pub claimed: bool,
    pub packet: CreateInterpolatedCurvePacketV1,
    pub serialized_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
enum SessionPhase {
    Collecting,
    Awaiting(PendingEffect),
    Finished,
}

/// Reply returned by [`InterpCrvSession::begin`], [`InterpCrvSession::feed`], and [`InterpCrvSession::resolve`].
#[derive(Clone, Debug, PartialEq)]
pub struct InterpCrvReply {
    pub request: u64,
    pub revision: u64,
    pub transition: TransitionV1,
    pub prompt: String,
    pub message: String,
    pub effect: Option<PendingEffect>,
}

/// Immutable per-session state for `InterpCrv` (#691).
#[derive(Clone, Debug, PartialEq)]
pub struct InterpCrvSession {
    revision: u64,
    last_request: u64,
    last_effect: u64,
    tolerance: f64,
    cplane: CPlane,
    model_unit: String,
    protocol: Protocol,
    picks: Vec<[f64; 3]>,
    phase: SessionPhase,
}

impl InterpCrvSession {
    /// Start a fresh `InterpCrv` session pinned to `revision`, `tolerance`, and `cplane` (in Millimeters).
    pub fn begin(
        revision: u64,
        tolerance: f64,
        cplane: CPlane,
    ) -> Result<(Self, InterpCrvReply), i32> {
        Self::begin_with_unit(revision, tolerance, cplane, "Millimeters")
    }

    /// Start a fresh `InterpCrv` session pinned to `revision`, `tolerance`, `cplane`, and `model_unit`.
    pub fn begin_with_unit(
        revision: u64,
        tolerance: f64,
        cplane: CPlane,
        model_unit: &str,
    ) -> Result<(Self, InterpCrvReply), i32> {
        if model_unit.is_empty()
            || model_unit.len() > MAX_TEXT_BYTES_V1
            || model_unit.contains('\0')
        {
            return Err(MALFORMED);
        }
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err(MALFORMED);
        }
        let plane_vals = [cplane.origin, cplane.x, cplane.y, cplane.z];
        if !plane_vals.iter().flatten().all(|v| v.is_finite()) {
            return Err(MALFORMED);
        }
        let protocol = Protocol::new(descriptor());
        let session = Self {
            revision,
            last_request: 0,
            last_effect: 0,
            tolerance,
            cplane,
            model_unit: model_unit.to_owned(),
            protocol,
            picks: Vec::new(),
            phase: SessionPhase::Collecting,
        };
        let reply = InterpCrvReply {
            request: 0,
            revision,
            transition: TransitionV1::Prompt,
            prompt: session.prompt(),
            message: String::new(),
            effect: None,
        };
        Ok((session, reply))
    }

    /// Current command prompt (`Close` hidden until 3 picks are collected, MEASURED P18).
    pub fn prompt(&self) -> String {
        if !matches!(self.phase, SessionPhase::Collecting) {
            return String::new();
        }
        let base = curve_point_base_prompt(self.picks.len() + 1);
        if self.picks.len() >= 3 {
            let shown = [OPT_CLOSE, OPT_UNDO];
            self.protocol
                .prompt_with_base_and_options(Some(base), Some(&shown))
        } else {
            let shown = [OPT_UNDO];
            self.protocol
                .prompt_with_base_and_options(Some(base), Some(&shown))
        }
    }

    /// Current collected world points (for read-only preview).
    pub fn picks(&self) -> &[[f64; 3]] {
        &self.picks
    }

    pub fn document_revision(&self) -> u64 {
        self.revision
    }

    pub fn last_request(&self) -> u64 {
        self.last_request
    }

    fn admit(&self, request: u64, revision: u64) -> Result<(), i32> {
        if matches!(self.phase, SessionPhase::Awaiting(_)) {
            return Err(BUSY);
        }
        if matches!(self.phase, SessionPhase::Finished) {
            return Err(CLOSED);
        }
        if request == 0 {
            return Err(MALFORMED);
        }
        if request <= self.last_request {
            return Err(DUPLICATE);
        }
        if request != self.last_request + 1 {
            return Err(OUT_OF_ORDER);
        }
        if revision != self.revision {
            return Err(STALE);
        }
        Ok(())
    }

    /// Advance the session with one input event without mutating `self`.
    pub fn feed(
        &self,
        request: u64,
        revision: u64,
        input: InterpCrvInput,
        model_unit: &str,
    ) -> Result<(Self, InterpCrvReply), i32> {
        self.admit(request, revision)?;
        match &input {
            InterpCrvInput::Point { point, .. } if !point.iter().all(|v| v.is_finite()) => {
                return Err(MALFORMED);
            }
            InterpCrvInput::Text { text, .. }
                if text.len() > MAX_TEXT_BYTES_V1 || text.contains('\0') =>
            {
                return Err(MALFORMED);
            }
            _ => {}
        }

        let mut next = self.clone();
        next.last_request = request;

        match input {
            InterpCrvInput::Cancel => Ok(next.finish_cancelled(request)),
            InterpCrvInput::Enter => next.handle_enter(request),
            InterpCrvInput::Point {
                point,
                suspend_autoclose,
            } => next.handle_point(request, point, suspend_autoclose),
            InterpCrvInput::Text {
                text: raw_text,
                suspend_autoclose,
            } => {
                let trimmed = strip(&raw_text);
                if trimmed.is_empty() {
                    return next.handle_enter(request);
                }
                match next.protocol.match_option(trimmed) {
                    OptionHit::None => {}
                    OptionHit::Branch(OPT_UNDO) => return Ok(next.handle_undo(request)),
                    OptionHit::Branch(OPT_CLOSE) => return next.handle_close(request),
                    OptionHit::Branch(_) => {
                        return Ok(next.stay_prompt(
                            request,
                            format!("InterpCrv: the {trimmed} option is not implemented yet"),
                        ));
                    }
                    OptionHit::Message(msg) => {
                        return Ok(next.stay_prompt(request, msg));
                    }
                    OptionHit::Set(_, _) | OptionHit::NeedsValue(_) => {
                        return Ok(next.stay_prompt(
                            request,
                            format!("InterpCrv: option {trimmed:?} is not supported"),
                        ));
                    }
                }
                let last_pt = next.picks.last().copied();
                match text::parse_point(trimmed, &next.cplane, last_pt, model_unit) {
                    Ok(pt) if pt.iter().all(|v| v.is_finite()) => {
                        next.handle_point(request, pt, suspend_autoclose)
                    }
                    Ok(_) => {
                        Ok(next.stay_prompt(request, "point coordinates must be finite".into()))
                    }
                    Err(err_msg) => Ok(next.stay_prompt(request, err_msg)),
                }
            }
        }
    }

    fn stay_prompt(self, request: u64, message: String) -> (Self, InterpCrvReply) {
        let prompt = self.prompt();
        let revision = self.revision;
        (
            self,
            InterpCrvReply {
                request,
                revision,
                transition: TransitionV1::Prompt,
                prompt,
                message,
                effect: None,
            },
        )
    }

    fn finish_done(mut self, request: u64, message: String) -> (Self, InterpCrvReply) {
        self.phase = SessionPhase::Finished;
        let revision = self.revision;
        (
            self,
            InterpCrvReply {
                request,
                revision,
                transition: TransitionV1::Done,
                prompt: String::new(),
                message,
                effect: None,
            },
        )
    }

    fn finish_cancelled(mut self, request: u64) -> (Self, InterpCrvReply) {
        self.phase = SessionPhase::Finished;
        let revision = self.revision;
        (
            self,
            InterpCrvReply {
                request,
                revision,
                transition: TransitionV1::Cancelled,
                prompt: String::new(),
                message: "InterpCrv cancelled".into(),
                effect: None,
            },
        )
    }

    fn handle_undo(mut self, request: u64) -> (Self, InterpCrvReply) {
        if self.picks.pop().is_none() {
            return self.stay_prompt(request, "InterpCrv: there is no point to undo".into());
        }
        let msg = format!(
            "InterpCrv: removed the last point ({} left)",
            self.picks.len()
        );
        self.stay_prompt(request, msg)
    }

    fn handle_enter(self, request: u64) -> Result<(Self, InterpCrvReply), i32> {
        if self.picks.len() < 2 {
            return Ok(self.finish_done(request, "Need at least 2 points".into()));
        }
        let points = self.picks.clone();
        self.emit_packet(
            request,
            CurveBuildOpV1::InterpolateOpen,
            false,
            false,
            points,
        )
    }

    fn handle_close(self, request: u64) -> Result<(Self, InterpCrvReply), i32> {
        if self.picks.len() < 3 {
            return Ok(self.stay_prompt(
                request,
                "InterpCrv: Close needs at least three points".into(),
            ));
        }
        let unique = normalize_closed_picks(&self.picks);
        if unique.len() < 3 {
            return Ok(self.stay_prompt(
                request,
                "InterpCrv: Close needs at least three points".into(),
            ));
        }
        self.emit_packet(
            request,
            CurveBuildOpV1::InterpolatePeriodic,
            true,
            false,
            unique,
        )
    }

    fn handle_point(
        mut self,
        request: u64,
        point: [f64; 3],
        suspend_autoclose: bool,
    ) -> Result<(Self, InterpCrvReply), i32> {
        if !suspend_autoclose && self.picks.len() >= 3 {
            if let Some(&first) = self.picks.first() {
                let d = text::dist(point, first);
                if d.is_finite() && d <= self.tolerance {
                    let unique = normalize_closed_picks(&self.picks);
                    if unique.len() >= 3 {
                        return self.emit_packet(
                            request,
                            CurveBuildOpV1::InterpolatePeriodic,
                            true,
                            true,
                            unique,
                        );
                    }
                }
            }
        }
        if self.picks.len() >= MAX_POINTS_V1 {
            return Err(LIMIT);
        }
        self.picks.push(point);
        Ok(self.stay_prompt(request, String::new()))
    }

    fn emit_packet(
        mut self,
        request: u64,
        op: CurveBuildOpV1,
        periodic: bool,
        autoclosed: bool,
        points: Vec<[f64; 3]>,
    ) -> Result<(Self, InterpCrvReply), i32> {
        let Some(effect_id) = self.last_effect.checked_add(1) else {
            return Err(LIMIT);
        };
        let packet = CreateInterpolatedCurvePacketV1::new(
            op,
            periodic,
            autoclosed,
            self.tolerance,
            self.revision,
            request,
            effect_id,
            points,
        )?;
        let serialized_bytes = packet.encode_bytes()?;
        let pending = PendingEffect {
            request,
            id: effect_id,
            base_revision: self.revision,
            claimed: false,
            packet,
            serialized_bytes,
        };
        self.last_effect = effect_id;
        self.phase = SessionPhase::Awaiting(pending.clone());
        let revision = self.revision;
        Ok((
            self,
            InterpCrvReply {
                request,
                revision,
                transition: TransitionV1::Effect,
                prompt: String::new(),
                message: String::new(),
                effect: Some(pending),
            },
        ))
    }

    /// Claim the pending effect before touching the document.
    pub fn claim(
        &self,
        request: u64,
        effect: u64,
        revision: u64,
    ) -> Result<(Self, PendingEffect), i32> {
        let pending = match &self.phase {
            SessionPhase::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(DUPLICATE),
            SessionPhase::Finished => return Err(CLOSED),
            _ => return Err(STALE),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                DUPLICATE
            } else {
                STALE
            });
        }
        if pending.claimed {
            return Err(DUPLICATE);
        }
        if revision != pending.base_revision {
            return Err(STALE);
        }
        let mut next = self.clone();
        let mut claimed_pending = pending.clone();
        claimed_pending.claimed = true;
        next.phase = SessionPhase::Awaiting(claimed_pending.clone());
        Ok((next, claimed_pending))
    }

    /// Read-only access to the already-built serialized packet on the pending effect.
    /// Does not mutate state, claim, consume, or re-allocate.
    pub fn pending_packet(&self, request: u64, effect: u64) -> Result<&PendingEffect, i32> {
        let pending = match &self.phase {
            SessionPhase::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(DUPLICATE),
            SessionPhase::Finished => return Err(CLOSED),
            _ => return Err(STALE),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                DUPLICATE
            } else {
                STALE
            });
        }
        Ok(pending)
    }

    /// Acknowledge the pending effect with Applied, Failed, or Cancelled.
    pub fn resolve(
        &self,
        request: u64,
        effect: u64,
        outcome: InterpCrvOutcome<'_>,
    ) -> Result<(Self, InterpCrvReply), i32> {
        let pending = match &self.phase {
            SessionPhase::Awaiting(pending) => pending.clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(DUPLICATE),
            SessionPhase::Finished => return Err(CLOSED),
            _ => return Err(STALE),
        };
        if effect != 0 && effect < pending.id {
            return Err(DUPLICATE);
        }
        if effect != pending.id || request != pending.request {
            return Err(STALE);
        }
        let valid_text = |s: &str| s.len() <= MAX_TEXT_BYTES_V1 && !s.contains('\0');
        let mut next = self.clone();
        next.phase = SessionPhase::Finished;
        let (transition, message) = match outcome {
            InterpCrvOutcome::Applied { revision, text } => {
                if !pending.claimed {
                    return Err(OUT_OF_ORDER);
                }
                if revision <= pending.base_revision || !valid_text(text) || text.is_empty() {
                    return Err(MALFORMED);
                }
                next.revision = revision;
                (TransitionV1::Done, format!("Created {text}"))
            }
            InterpCrvOutcome::Failed { revision, reason } => {
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(MALFORMED);
                }
                let why = if reason.is_empty() {
                    "the document refused the change"
                } else {
                    reason
                };
                (TransitionV1::Failed, format!("Error: {why}"))
            }
            InterpCrvOutcome::Cancelled { revision } => {
                if revision != pending.base_revision {
                    return Err(MALFORMED);
                }
                (TransitionV1::Cancelled, "InterpCrv cancelled".into())
            }
        };
        let revision = next.revision;
        Ok((
            next,
            InterpCrvReply {
                request,
                revision,
                transition,
                prompt: String::new(),
                message,
                effect: None,
            },
        ))
    }
}

// ---------------------------------------------------------------------------
// Family-local C ABI registry and strict pointer/span validation
// ---------------------------------------------------------------------------

struct RegistryEntry {
    generation: u32,
    session: InterpCrvSession,
}

struct Registry {
    next: u32,
    slots: Vec<Option<RegistryEntry>>,
}

impl Registry {
    fn get(&self, handle: NcInterpCrvSession) -> Option<&RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get(index)?.as_ref()?;
        (entry.generation == handle.generation).then_some(entry)
    }

    fn get_mut(&mut self, handle: NcInterpCrvSession) -> Option<&mut RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

static INTERPCRV_REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 1,
    slots: Vec::new(),
});

fn guarded<T: Copy>(fallback: T, f: impl FnOnce(&mut Registry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match INTERPCRV_REGISTRY.lock() {
        Ok(mut registry) => f(&mut registry),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn check_disjoint(outputs: &[(usize, usize)], inputs: &[(usize, usize)]) -> bool {
    for (i, &out_i) in outputs.iter().enumerate() {
        if let Some(rest) = outputs.get(i + 1..) {
            for &out_j in rest {
                if ranges_overlap(out_i, out_j) {
                    return false;
                }
            }
        }
        for &in_k in inputs {
            if ranges_overlap(out_i, in_k) {
                return false;
            }
        }
    }
    true
}

fn header_ok(version: u32, size: u32, expected: usize) -> Result<(), i32> {
    if size as usize != expected {
        return Err(MALFORMED);
    }
    if version != SCHEMA_VERSION_V1 {
        return Err(VERSION_MISMATCH);
    }
    Ok(())
}

fn borrowed_text_range(ptr: *const u8, len: usize) -> Result<(usize, usize), i32> {
    if len == 0 {
        if !ptr.is_null() {
            return Err(MALFORMED);
        }
        return Ok((0, 0));
    }
    if len > MAX_TEXT_BYTES_V1 {
        return Err(MALFORMED);
    }
    byte_range(ptr, len).ok_or(MALFORMED)
}

/// # Safety
/// - `ptr` and `len` must have been validated by [`borrowed_text_range`] and checked disjoint
///   from all mutable output buffers.
/// - When `len > 0`, `ptr` must reference live, initialized memory of `len` bytes for `'a`.
unsafe fn read_borrowed_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    if len == 0 {
        return Ok("");
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    match std::str::from_utf8(slice) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => Err(MALFORMED),
    }
}

fn make_reply_record(reply: &InterpCrvReply) -> NcInterpCrvReply {
    let (op, flags, point_count, effect_id, effect_rev) = match &reply.effect {
        Some(eff) => (
            eff.packet.op as u32,
            eff.packet.flags,
            eff.packet.points.len() as u32,
            eff.id,
            eff.base_revision,
        ),
        None => (0, 0, 0, 0, 0),
    };
    NcInterpCrvReply {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvReply>() as u32,
        request: reply.request,
        document_revision: reply.revision,
        transition: reply.transition as u32,
        flags,
        op,
        point_count,
        effect: effect_id,
        effect_revision: effect_rev,
        prompt_len: reply.prompt.len(),
        message_len: reply.message.len(),
    }
}

/// Check capacities and write reply buffers using raw pointer writes only (`MaybeUninit`-safe).
/// On `CAPACITY`, writes ONLY `out_reply` with required `prompt_len`/`message_len` and leaves
/// `out_prompt`/`out_message` untouched.
///
/// # Safety
/// All output pointers and capacities must already be validated and pairwise disjoint.
unsafe fn deliver_reply(
    out_reply: *mut NcInterpCrvReply,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_message: *mut u8,
    message_capacity: usize,
    reply: &InterpCrvReply,
) -> Result<(), i32> {
    let prompt_bytes = reply.prompt.as_bytes();
    let msg_bytes = reply.message.as_bytes();
    let record = make_reply_record(reply);
    if prompt_bytes.len() > prompt_capacity || msg_bytes.len() > message_capacity {
        ptr::write(out_reply, record);
        return Err(CAPACITY);
    }
    if !prompt_bytes.is_empty() {
        ptr::copy_nonoverlapping(prompt_bytes.as_ptr(), out_prompt, prompt_bytes.len());
    }
    if !msg_bytes.is_empty() {
        ptr::copy_nonoverlapping(msg_bytes.as_ptr(), out_message, msg_bytes.len());
    }
    ptr::write(out_reply, record);
    Ok(())
}

/// Create a new `InterpCrv` session.
///
/// Caller-owned output pointers (`out_session`, `out_reply`, `out_prompt`, `out_message`) may
/// point to uninitialized (`MaybeUninit`) storage; all spans and pairwise overlaps are validated
/// before any session allocation or write occurs.
///
/// # Safety
/// - `config` must point to live, initialized storage for `NcInterpCrvConfig`.
/// - If `config.model_unit_len > 0`, `config.model_unit` must reference live, initialized UTF-8
///   bytes for that length; if `config.model_unit_len == 0`, `config.model_unit` must be null.
/// - `out_session` and `out_reply` must reference live, writable storage (may be `MaybeUninit`),
///   non-null, aligned, and non-overlapping.
/// - When capacities are nonzero, `out_prompt`/`out_message` must reference live, writable buffers
///   (may be `MaybeUninit`) for their full declared capacities; null is accepted for capacity `0`.
/// - Span checks validate addresses, alignment, and non-overlap only; callers remain responsible
///   for allocation liveness and initialization of inputs.
#[no_mangle]
pub unsafe extern "C" fn nc_interpcrv_session_create(
    config: *const NcInterpCrvConfig,
    out_session: *mut NcInterpCrvSession,
    out_reply: *mut NcInterpCrvReply,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_message: *mut u8,
    message_capacity: usize,
) -> i32 {
    let Some(cfg_range) = byte_range(config, 1) else {
        return MALFORMED;
    };
    let Some(sess_range) = byte_range(out_session.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(reply_range) = byte_range(out_reply.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(prompt_range) = byte_range(out_prompt.cast_const(), prompt_capacity) else {
        return MALFORMED;
    };
    let Some(msg_range) = byte_range(out_message.cast_const(), message_capacity) else {
        return MALFORMED;
    };
    if !check_disjoint(
        &[sess_range, reply_range, prompt_range, msg_range],
        &[cfg_range],
    ) {
        return MALFORMED;
    }

    let cfg = ptr::read(config);
    if let Err(status) = header_ok(cfg.version, cfg.size, size_of::<NcInterpCrvConfig>()) {
        return status;
    }
    if cfg.reserved != 0 || cfg.flags != 0 {
        return MALFORMED;
    }
    let unit_range = match borrowed_text_range(cfg.model_unit, cfg.model_unit_len) {
        Ok(range) => range,
        Err(status) => return status,
    };
    if !check_disjoint(
        &[sess_range, reply_range, prompt_range, msg_range],
        &[unit_range],
    ) {
        return MALFORMED;
    }
    let model_unit = if cfg.model_unit_len == 0 {
        "Millimeters"
    } else {
        match read_borrowed_text(cfg.model_unit, cfg.model_unit_len) {
            Ok(unit) => unit,
            Err(status) => return status,
        }
    };
    let cplane = CPlane {
        origin: cfg.cplane_origin,
        x: cfg.cplane_xaxis,
        y: cfg.cplane_yaxis,
        z: cfg.cplane_zaxis,
    };
    let (session, reply) = match InterpCrvSession::begin_with_unit(
        cfg.document_revision,
        cfg.tolerance,
        cplane,
        model_unit,
    ) {
        Ok(pair) => pair,
        Err(status) => return status,
    };

    guarded(FAILED, |registry| {
        let slot = registry
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(registry.slots.len());
        if slot == MAX_SESSIONS_V1 {
            return LIMIT;
        }
        let Some(after) = registry.next.checked_add(1) else {
            return LIMIT;
        };
        if let Err(status) = deliver_reply(
            out_reply,
            out_prompt,
            prompt_capacity,
            out_message,
            message_capacity,
            &reply,
        ) {
            return status;
        }
        let generation = registry.next;
        registry.next = after;
        let entry = Some(RegistryEntry {
            generation,
            session,
        });
        if let Some(existing) = registry.slots.get_mut(slot) {
            *existing = entry;
        } else {
            registry.slots.push(entry);
        }
        ptr::write(
            out_session,
            NcInterpCrvSession {
                slot: slot as u32 + 1,
                generation,
            },
        );
        OK
    })
}

/// Feed one input event to an `InterpCrv` session.
///
/// # Safety
/// - `input` must point to live, initialized storage for `NcInterpCrvInput`.
/// - When `kind == INPUT_TEXT` and `input.text_len > 0`, `input.text` must reference live,
///   initialized UTF-8 bytes for `input.text_len`; when `text_len == 0`, `input.text` must be null.
/// - `out_reply` must reference live, writable storage (may be `MaybeUninit`), and when
///   capacities are nonzero `out_prompt`/`out_message` must reference live, writable buffers
///   (may be `MaybeUninit`); null is accepted for capacity `0`.
/// - Span checks validate addresses, alignment, and non-overlap only.
#[no_mangle]
pub unsafe extern "C" fn nc_interpcrv_session_feed(
    session: NcInterpCrvSession,
    input: *const NcInterpCrvInput,
    out_reply: *mut NcInterpCrvReply,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_message: *mut u8,
    message_capacity: usize,
) -> i32 {
    let Some(in_range) = byte_range(input, 1) else {
        return MALFORMED;
    };
    let Some(reply_range) = byte_range(out_reply.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(prompt_range) = byte_range(out_prompt.cast_const(), prompt_capacity) else {
        return MALFORMED;
    };
    let Some(msg_range) = byte_range(out_message.cast_const(), message_capacity) else {
        return MALFORMED;
    };
    if !check_disjoint(&[reply_range, prompt_range, msg_range], &[in_range]) {
        return MALFORMED;
    }

    let inp = ptr::read(input);
    if let Err(status) = header_ok(inp.version, inp.size, size_of::<NcInterpCrvInput>()) {
        return status;
    }
    if inp.reserved != 0 || inp.pad != 0 || (inp.flags & !INPUT_VALID_FLAGS_V1) != 0 {
        return MALFORMED;
    }

    let parsed = match inp.kind {
        INPUT_ENTER => {
            if !inp.text.is_null() || inp.text_len != 0 || inp.point != [0.0; 3] {
                return MALFORMED;
            }
            InterpCrvInput::Enter
        }
        INPUT_CANCEL => {
            if !inp.text.is_null() || inp.text_len != 0 || inp.point != [0.0; 3] {
                return MALFORMED;
            }
            InterpCrvInput::Cancel
        }
        INPUT_POINT => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            InterpCrvInput::Point {
                point: inp.point,
                suspend_autoclose: (inp.flags & INPUT_FLAG_SUSPEND_AUTOCLOSE_V1) != 0,
            }
        }
        INPUT_TEXT => {
            if inp.point != [0.0; 3] {
                return MALFORMED;
            }
            let text_range = match borrowed_text_range(inp.text, inp.text_len) {
                Ok(range) => range,
                Err(status) => return status,
            };
            if !check_disjoint(&[reply_range, prompt_range, msg_range], &[text_range]) {
                return MALFORMED;
            }
            let txt = match read_borrowed_text(inp.text, inp.text_len) {
                Ok(txt) => txt,
                Err(status) => return status,
            };
            InterpCrvInput::Text {
                text: txt.to_owned(),
                suspend_autoclose: (inp.flags & INPUT_FLAG_SUSPEND_AUTOCLOSE_V1) != 0,
            }
        }
        _ => return MALFORMED,
    };

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        let model_unit = entry.session.model_unit.clone();
        let (next, reply) =
            match entry
                .session
                .feed(inp.request, inp.document_revision, parsed, &model_unit)
            {
                Ok(pair) => pair,
                Err(status) => return status,
            };
        if let Err(status) = deliver_reply(
            out_reply,
            out_prompt,
            prompt_capacity,
            out_message,
            message_capacity,
            &reply,
        ) {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Claim the pending effect on `session` before reading/publishing into the document.
///
/// # Safety
/// - `claim_req` must point to live, initialized storage for `NcInterpCrvClaimRequest`.
/// - `out_claim` must reference live, writable storage (may be `MaybeUninit`) and must not
///   overlap `claim_req`.
/// - Span checks validate addresses, alignment, and non-overlap only.
#[no_mangle]
pub unsafe extern "C" fn nc_interpcrv_session_claim(
    session: NcInterpCrvSession,
    claim_req: *const NcInterpCrvClaimRequest,
    out_claim: *mut NcInterpCrvClaim,
) -> i32 {
    let Some(req_range) = byte_range(claim_req, 1) else {
        return MALFORMED;
    };
    let Some(out_range) = byte_range(out_claim.cast_const(), 1) else {
        return MALFORMED;
    };
    if !check_disjoint(&[out_range], &[req_range]) {
        return MALFORMED;
    }
    let req = ptr::read(claim_req);
    if let Err(status) = header_ok(req.version, req.size, size_of::<NcInterpCrvClaimRequest>()) {
        return status;
    }
    if req.reserved != 0 || req.pad != 0 {
        return MALFORMED;
    }

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        let (next, pending) =
            match entry
                .session
                .claim(req.request, req.effect, req.document_revision)
            {
                Ok(pair) => pair,
                Err(status) => return status,
            };
        let first_point = pending.packet.points.first().copied().unwrap_or([0.0; 3]);
        let last_point = pending.packet.points.last().copied().unwrap_or([0.0; 3]);
        entry.session = next;
        ptr::write(
            out_claim,
            NcInterpCrvClaim {
                version: SCHEMA_VERSION_V1,
                size: size_of::<NcInterpCrvClaim>() as u32,
                op: pending.packet.op as u32,
                flags: pending.packet.flags,
                degree: pending.packet.degree,
                point_count: pending.packet.points.len() as u32,
                effect_revision: pending.base_revision,
                tolerance: pending.packet.tolerance,
                first_point,
                last_point,
            },
        );
        OK
    })
}

/// Two-pass serialization of the pending `CreateInterpolatedCurvePacketV1` into caller-owned bytes.
///
/// Serialization retry does not advance state, re-allocate, or consume the pending effect:
/// - On `CAPACITY`, writes `out_meta` with `required_bytes` and leaves `out_bytes` untouched.
/// - On `OK`, writes `out_bytes` and `out_meta`.
///
/// # Safety
/// - `query` must point to live, initialized storage for `NcInterpCrvPacketQuery`.
/// - `out_meta` must reference live, writable storage (may be `MaybeUninit`).
/// - When `out_capacity > 0`, `out_bytes` must reference live, writable storage (may be
///   `MaybeUninit`); null is accepted for capacity `0`. Outputs must be pairwise disjoint.
/// - Span checks validate addresses, alignment, and non-overlap only.
#[no_mangle]
pub unsafe extern "C" fn nc_interpcrv_packet_serialize(
    session: NcInterpCrvSession,
    query: *const NcInterpCrvPacketQuery,
    out_bytes: *mut u8,
    out_capacity: usize,
    out_meta: *mut NcInterpCrvPacketMeta,
) -> i32 {
    let Some(q_range) = byte_range(query, 1) else {
        return MALFORMED;
    };
    let Some(meta_range) = byte_range(out_meta.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(bytes_range) = byte_range(out_bytes.cast_const(), out_capacity) else {
        return MALFORMED;
    };
    if !check_disjoint(&[meta_range, bytes_range], &[q_range]) {
        return MALFORMED;
    }

    let q = ptr::read(query);
    if let Err(status) = header_ok(q.version, q.size, size_of::<NcInterpCrvPacketQuery>()) {
        return status;
    }
    if q.reserved != 0 || q.pad != 0 {
        return MALFORMED;
    }

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let pending = match entry.session.pending_packet(q.request, q.effect) {
            Ok(p) => p,
            Err(status) => return status,
        };
        let meta = NcInterpCrvPacketMeta {
            version: SCHEMA_VERSION_V1,
            size: size_of::<NcInterpCrvPacketMeta>() as u32,
            op: pending.packet.op as u32,
            flags: pending.packet.flags,
            degree: pending.packet.degree,
            point_count: pending.packet.points.len() as u32,
            reserved: 0,
            pad: 0,
            required_bytes: pending.serialized_bytes.len(),
            document_revision: pending.packet.document_revision,
            request_id: pending.packet.request_id,
            effect_id: pending.packet.effect_id,
            tolerance: pending.packet.tolerance,
        };
        if pending.serialized_bytes.len() > out_capacity {
            ptr::write(out_meta, meta);
            return CAPACITY;
        }
        if !pending.serialized_bytes.is_empty() {
            ptr::copy_nonoverlapping(
                pending.serialized_bytes.as_ptr(),
                out_bytes,
                pending.serialized_bytes.len(),
            );
        }
        ptr::write(out_meta, meta);
        OK
    })
}

/// Acknowledge a pending effect (`APPLIED`, `FAILED`, or `CANCELLED`).
///
/// # Safety
/// - `result` must point to live, initialized storage for `NcInterpCrvEffectResult`.
/// - When `result.text_len > 0`, `result.text` must reference live, initialized UTF-8 bytes
///   for `result.text_len`; when `text_len == 0`, `result.text` must be null.
/// - `out_reply` must reference live, writable storage (may be `MaybeUninit`), and when
///   capacities are nonzero `out_prompt`/`out_message` must reference live, writable buffers
///   (may be `MaybeUninit`); null is accepted for capacity `0`.
/// - Span checks validate addresses, alignment, and non-overlap only.
#[no_mangle]
pub unsafe extern "C" fn nc_interpcrv_session_resolve(
    session: NcInterpCrvSession,
    result: *const NcInterpCrvEffectResult,
    out_reply: *mut NcInterpCrvReply,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_message: *mut u8,
    message_capacity: usize,
) -> i32 {
    let Some(res_range) = byte_range(result, 1) else {
        return MALFORMED;
    };
    let Some(reply_range) = byte_range(out_reply.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(prompt_range) = byte_range(out_prompt.cast_const(), prompt_capacity) else {
        return MALFORMED;
    };
    let Some(msg_range) = byte_range(out_message.cast_const(), message_capacity) else {
        return MALFORMED;
    };
    if !check_disjoint(&[reply_range, prompt_range, msg_range], &[res_range]) {
        return MALFORMED;
    }

    let res = ptr::read(result);
    if let Err(status) = header_ok(res.version, res.size, size_of::<NcInterpCrvEffectResult>()) {
        return status;
    }
    if res.reserved != 0 {
        return MALFORMED;
    }
    let txt_range = match borrowed_text_range(res.text, res.text_len) {
        Ok(range) => range,
        Err(status) => return status,
    };
    if !check_disjoint(&[reply_range, prompt_range, msg_range], &[txt_range]) {
        return MALFORMED;
    }
    let txt = match read_borrowed_text(res.text, res.text_len) {
        Ok(txt) => txt,
        Err(status) => return status,
    };
    let outcome = match res.outcome {
        OUTCOME_APPLIED => InterpCrvOutcome::Applied {
            revision: res.document_revision,
            text: txt,
        },
        OUTCOME_FAILED => InterpCrvOutcome::Failed {
            revision: res.document_revision,
            reason: txt,
        },
        OUTCOME_CANCELLED if txt.is_empty() => InterpCrvOutcome::Cancelled {
            revision: res.document_revision,
        },
        _ => return MALFORMED,
    };

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        let (next, reply) = match entry.session.resolve(res.request, res.effect, outcome) {
            Ok(pair) => pair,
            Err(status) => return status,
        };
        if let Err(status) = deliver_reply(
            out_reply,
            out_prompt,
            prompt_capacity,
            out_message,
            message_capacity,
            &reply,
        ) {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Read-only snapshot of collected points on an active `InterpCrv` session.
///
/// # Safety
/// - `out_count` must reference live, writable storage (may be `MaybeUninit`), non-null,
///   aligned, and disjoint from `out_points`.
/// - When `points_capacity > 0`, `out_points` must reference live, writable storage (may be
///   `MaybeUninit`) for `points_capacity` points; null is accepted for capacity `0`.
/// - Span checks validate addresses, alignment, and non-overlap only.
#[no_mangle]
pub unsafe extern "C" fn nc_interpcrv_session_preview_points(
    session: NcInterpCrvSession,
    out_points: *mut [f64; 3],
    points_capacity: usize,
    out_count: *mut usize,
) -> i32 {
    let Some(count_range) = byte_range(out_count.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(pts_range) = byte_range(out_points.cast_const(), points_capacity) else {
        return MALFORMED;
    };
    if !check_disjoint(&[count_range, pts_range], &[]) {
        return MALFORMED;
    }

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        if matches!(entry.session.phase, SessionPhase::Finished) {
            return CLOSED;
        }
        let pts = entry.session.picks();
        if pts.len() > points_capacity {
            ptr::write(out_count, pts.len());
            return CAPACITY;
        }
        if !pts.is_empty() {
            ptr::copy_nonoverlapping(pts.as_ptr(), out_points, pts.len());
        }
        ptr::write(out_count, pts.len());
        OK
    })
}

/// Destroy an `InterpCrv` session in any state.
#[no_mangle]
pub extern "C" fn nc_interpcrv_session_destroy(session: NcInterpCrvSession) -> i32 {
    guarded(FAILED, |registry| {
        let Some(index) = session.slot.checked_sub(1) else {
            return STALE;
        };
        let Some(slot) = registry.slots.get_mut(index as usize) else {
            return STALE;
        };
        let Some(entry) = slot.as_ref() else {
            return STALE;
        };
        if entry.generation != session.generation {
            return STALE;
        }
        *slot = None;
        OK
    })
}

/// Count of live `InterpCrv` sessions (diagnostic only).
#[no_mangle]
pub extern "C" fn nc_interpcrv_session_count() -> u32 {
    guarded(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}
