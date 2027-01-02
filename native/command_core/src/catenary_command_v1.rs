//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 command-session and typed-packet foundation for `Catenary` (#693).
//!
//! Compatibility source (MEASURED from `narwhal3d/commands.py::CatenaryCmd`,
//! `narwhal3d/native_coil.py`, and reference documentation
//! `commands/catenary.htm`):
//! - Four steps:
//!   0. `"Start of catenary:"` (`StepKind::Point`)
//!   1. `"End of catenary:"` (`StepKind::Point`)
//!   2. `"Catenary axis direction. Press Enter for default:"` (`StepKind::Point`)
//!   3. Final defining step, adapted dynamically when `Mode` changes:
//!      - `ThroughPoint`: `"Point on catenary:"` (`StepKind::Point`)
//!      - `Length`: `"Length of catenary:"` (`StepKind::Number`)
//!      - `Parameter`: `"Catenary parameter:"` (`StepKind::Number`)
//!      - `Apex`: `"Apex point of catenary:"` (`StepKind::Point`)
//! - Options in declaration order: `Mode` (`ThroughPoint`), `Output` (`Smooth`),
//!   `PointCount` (`20`), `MarkApex` (`No`).
//! - Enter at step 2 derives the default axis point `(start + end) / 2 + perp`, where
//!   `perp` is normalized `cross(cplane.z, end - start)` oriented toward `+cplane.y`
//!   (or `+cplane.x` when perpendicular to `cplane.y`).
//! - `Output=Polyline` validates `PointCount` as an exact whole number `>= 2`
//!   (and `<= MAX_POLYLINE_POINTS`) BEFORE invoking the planner or allocating any
//!   polyline buffer.
//! - Curve solving reuses `narwhal_pure_core::coil::narwhal_pure_core_catenary_plan_v2`
//!   (`ThroughPoint`) and `narwhal_pure_core::catenary::narwhal_pure_core_catenary_mode_plan_v1`
//!   (`Length`, `Parameter`, `Apex`). Emitted curve packets are explicitly flagged
//!   `CATENARY_FLAG_APPROXIMATE` (tolerance-qualified cubic C1 NURBS approximation).
//! - MEASURED (`CatenaryCmd.execute`): in `ThroughPoint` mode, `solved_apex` preserves
//!   the entered `through` point (`aux_point`) for `MarkApex`.
//! - Offline ABI boundary: the `catenary_v1_*` `extern "C"` entry points are family-local
//!   Rust-only FFI contracts without `#[no_mangle]` until production activation.
//!
//! Production activation and Python retirement remain deferred until an exact SDK
//! curve/point consumer and live Undo/reload checks are qualified.

use crate::engine::{Error, Input, Outcome, Transition, MAX_TEXT};
use crate::protocol::{
    strip, Arg, CPlane, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol,
    Step, StepKind, Value,
};
use crate::text;
use crate::{
    ContextRecord, EffectResult, InputRecord, ReplyRecord, SessionConfig, SessionHandle,
    SessionResult, ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, INPUT_CANCEL,
    INPUT_ENTER, INPUT_POINT, INPUT_TEXT, INPUT_TEXT_CURSOR, LIMIT, MALFORMED, MAX_SELECTION, OK,
    OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED, OUT_OF_ORDER, REPLY_CLEAR_SELECTION,
    SESSIONS, STALE, UNSUPPORTED, VERSION_MISMATCH,
};
use narwhal_pure_core::catenary::{
    narwhal_pure_core_catenary_mode_plan_v1, CATENARY_MODE_APEX as PURE_MODE_APEX,
    CATENARY_MODE_LENGTH as PURE_MODE_LENGTH, CATENARY_MODE_PARAMETER as PURE_MODE_PARAMETER,
};
use narwhal_pure_core::coil::narwhal_pure_core_catenary_plan_v2;
use narwhal_pure_core::detmath::DetMath;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{self, addr_of, addr_of_mut};
use std::sync::{Arc, Mutex, OnceLock};

/// Schema version for all V1 `catenary_command_v1` packets and FFI records.
pub const CATENARY_PACKET_VERSION_V1: u32 = 1;
/// Family discriminator for the curve/catenary command packet family.
pub const CATENARY_FAMILY_ID_V1: u32 = 1;
/// Typed operation discriminator for catenary curve creation.
pub const CATENARY_OP_CREATE_V1: u32 = 1;
/// Family-local command discriminator accepted by `catenary_v1_session_create`.
pub const COMMAND_CATENARY_V1: u32 = 1;
/// Family-local effect discriminator carried on `ReplyRecord.effect_kind` and `CatenaryClaimV1`.
pub const EFFECT_KIND_CREATE_CATENARY_V1: u32 = 101;

/// Packet mode discriminator: `ThroughPoint`.
pub const CATENARY_MODE_THROUGH_POINT: u32 = 1;
/// Packet mode discriminator: `Length`.
pub const CATENARY_MODE_LENGTH: u32 = 2;
/// Packet mode discriminator: `Parameter`.
pub const CATENARY_MODE_PARAMETER: u32 = 3;
/// Packet mode discriminator: `Apex`.
pub const CATENARY_MODE_APEX: u32 = 4;

/// Packet output discriminator: `Smooth` cubic C1 NURBS approximation.
pub const CATENARY_OUTPUT_SMOOTH: u32 = 1;
/// Packet output discriminator: `Polyline` sampled from the NURBS curve.
pub const CATENARY_OUTPUT_POLYLINE: u32 = 2;

/// Packet flag: place an independent point object at the analytic apex.
pub const CATENARY_FLAG_MARK_APEX: u32 = 1 << 0;
/// Packet flag: curve is a tolerance-qualified approximation (always required).
pub const CATENARY_FLAG_APPROXIMATE: u32 = 1 << 1;
/// Packet flag: `scalar_value` carries a defining scalar (`Length` or `Parameter`).
pub const CATENARY_FLAG_HAS_SCALAR: u32 = 1 << 2;
/// Packet flag: `aux_point` carries a defining point (`ThroughPoint` or `Apex`).
pub const CATENARY_FLAG_HAS_AUX_POINT: u32 = 1 << 3;
/// Packet flag: `solved_parameter` and `solved_arc_length` are populated.
pub const CATENARY_FLAG_HAS_SOLVED_META: u32 = 1 << 4;
/// Bitmask of all defined V1 packet flags.
pub const CATENARY_ALL_FLAGS_V1: u32 = CATENARY_FLAG_MARK_APEX
    | CATENARY_FLAG_APPROXIMATE
    | CATENARY_FLAG_HAS_SCALAR
    | CATENARY_FLAG_HAS_AUX_POINT
    | CATENARY_FLAG_HAS_SOLVED_META;

/// Default document tolerance in model units (`narwhal3d/commands.py::_document_tolerance`).
pub const DEFAULT_TOLERANCE: f64 = 0.01;
/// Default polyline point count (`narwhal3d/commands.py::CatenaryCmd`).
pub const DEFAULT_POINT_COUNT: u32 = 20;
/// Minimum span count emitted by `pure_core` catenary planners.
pub const MIN_CATENARY_SPANS: usize = 8;
/// Maximum span count emitted by `pure_core` catenary planners.
pub const MAX_CATENARY_SPANS: usize = 128;
/// Maximum `[f64; 3]` control points in a planned cubic C1 NURBS catenary.
pub const MAX_CATENARY_POLES: usize = 3 * MAX_CATENARY_SPANS + 1;
/// Maximum openNURBS knots in a planned cubic C1 NURBS catenary.
pub const MAX_CATENARY_KNOTS: usize = 3 * MAX_CATENARY_SPANS + 3;
/// OURS: bounded maximum polyline vertex count accepted by interactive V1 sessions.
pub const MAX_POLYLINE_POINTS: usize = 65_536;

/// Definition mode for a `Catenary` command session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum CatenaryModeV1 {
    #[default]
    ThroughPoint = CATENARY_MODE_THROUGH_POINT,
    Length = CATENARY_MODE_LENGTH,
    Parameter = CATENARY_MODE_PARAMETER,
    Apex = CATENARY_MODE_APEX,
}

impl CatenaryModeV1 {
    /// Parse a mode name from the `Mode` enum option.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "ThroughPoint" => Some(Self::ThroughPoint),
            "Length" => Some(Self::Length),
            "Parameter" => Some(Self::Parameter),
            "Apex" => Some(Self::Apex),
            _ => None,
        }
    }

    /// Decode a raw `u32` packet mode tag.
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            CATENARY_MODE_THROUGH_POINT => Some(Self::ThroughPoint),
            CATENARY_MODE_LENGTH => Some(Self::Length),
            CATENARY_MODE_PARAMETER => Some(Self::Parameter),
            CATENARY_MODE_APEX => Some(Self::Apex),
            _ => None,
        }
    }

    /// Step-3 prompt and `StepKind` for this definition mode.
    pub fn final_step(self) -> (&'static str, StepKind) {
        match self {
            Self::ThroughPoint => ("Point on catenary:", StepKind::Point),
            Self::Length => ("Length of catenary:", StepKind::Number),
            Self::Parameter => ("Catenary parameter:", StepKind::Number),
            Self::Apex => ("Apex point of catenary:", StepKind::Point),
        }
    }

    /// Canonical option string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThroughPoint => "ThroughPoint",
            Self::Length => "Length",
            Self::Parameter => "Parameter",
            Self::Apex => "Apex",
        }
    }
}

/// Output representation for a `Catenary` command session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum CatenaryOutputV1 {
    #[default]
    Smooth = CATENARY_OUTPUT_SMOOTH,
    Polyline = CATENARY_OUTPUT_POLYLINE,
}

impl CatenaryOutputV1 {
    /// Parse an output name from the `Output` enum option.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Smooth" => Some(Self::Smooth),
            "Polyline" => Some(Self::Polyline),
            _ => None,
        }
    }

    /// Decode a raw `u32` packet output tag.
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            CATENARY_OUTPUT_SMOOTH => Some(Self::Smooth),
            CATENARY_OUTPUT_POLYLINE => Some(Self::Polyline),
            _ => None,
        }
    }

    /// Canonical option string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth",
            Self::Polyline => "Polyline",
        }
    }
}

/// MEASURED `CatenaryCmd` descriptor (`narwhal3d/commands.py::CatenaryCmd`).
pub fn catenary_descriptor() -> Arc<Descriptor> {
    static CATENARY: OnceLock<Arc<Descriptor>> = OnceLock::new();
    CATENARY
        .get_or_init(|| {
            let (final_prompt, final_kind) = CatenaryModeV1::ThroughPoint.final_step();
            Arc::new(Descriptor {
                name: "Catenary".into(),
                steps: vec![
                    ("Start of catenary:".into(), StepKind::Point),
                    ("End of catenary:".into(), StepKind::Point),
                    (
                        "Catenary axis direction. Press Enter for default:".into(),
                        StepKind::Point,
                    ),
                    (final_prompt.into(), final_kind),
                ],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "Mode".into(),
                        kind: OptionKind::Enum(vec![
                            "ThroughPoint".into(),
                            "Length".into(),
                            "Parameter".into(),
                            "Apex".into(),
                        ]),
                        default: Some(Value::Text("ThroughPoint".into())),
                    },
                    OptionSpec {
                        name: "Output".into(),
                        kind: OptionKind::Enum(vec!["Smooth".into(), "Polyline".into()]),
                        default: Some(Value::Text("Smooth".into())),
                    },
                    OptionSpec {
                        name: "PointCount".into(),
                        kind: OptionKind::NumberValue,
                        default: Some(Value::Number(f64::from(DEFAULT_POINT_COUNT))),
                    },
                    OptionSpec {
                        name: "MarkApex".into(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    },
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        })
        .clone()
}

/// Validate `PointCount` for `Output=Polyline` before any allocation or solve.
///
/// Never truncates fractional values (`2.5` is refused explicitly).
pub fn validate_point_count(value: f64) -> Result<u32, String> {
    if !value.is_finite() || value.fract() != 0.0 || value < 2.0 {
        return Err("Catenary: PointCount must be a whole number >= 2".into());
    }
    if value > MAX_POLYLINE_POINTS as f64 {
        return Err(format!(
            "Catenary: interactive PointCount limit is {MAX_POLYLINE_POINTS}"
        ));
    }
    Ok(value as u32)
}

/// Derive the default axis point at step 2 when Enter is pressed (`CatenaryCmd._enter_default`).
///
/// Returns `None` when the chord is zero-length or parallel to `cplane.z`.
pub fn default_axis_point(cplane: &CPlane, start: [f64; 3], end: [f64; 3]) -> Option<[f64; 3]> {
    let chord = sub3(end, start);
    let mut perp = normalize3(cross3(cplane.z, chord))?;
    let dy = dot3(perp, cplane.y);
    if dy < -1e-12 || (dy.abs() <= 1e-12 && dot3(perp, cplane.x) < 0.0) {
        perp = [-perp[0], -perp[1], -perp[2]];
    }
    let mid = [
        (start[0] + end[0]) * 0.5,
        (start[1] + end[1]) * 0.5,
        (start[2] + end[2]) * 0.5,
    ];
    let out = [mid[0] + perp[0], mid[1] + perp[1], mid[2] + perp[2]];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Versioned, size-tagged C-ABI packet header for one `Catenary` command effect.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CatenaryPacketHeaderV1 {
    pub version: u32,
    pub size: u32,
    pub family: u32,
    pub op: u32,
    pub mode: u32,
    pub output: u32,
    pub point_count: u32,
    pub flags: u32,
    pub reserved: u32,
    pub spans: u32,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub axis_point: [f64; 3],
    pub aux_point: [f64; 3],
    pub solved_apex: [f64; 3],
    pub scalar_value: f64,
    pub tolerance: f64,
    pub deviation: f64,
    pub solved_parameter: f64,
    pub solved_arc_length: f64,
    pub pole_count: u32,
    pub knot_count: u32,
    pub polyline_count: u32,
    pub reserved_tail: u32,
}

/// Claim record for a pending `Catenary` effect (`catenary_v1_session_claim`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CatenaryClaimV1 {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub effect_kind: u32,
    pub mode: u32,
    pub output: u32,
    pub point_count: u32,
    pub flags: u32,
    pub reserved: u32,
    pub effect_revision: u64,
    pub tolerance: f64,
    pub deviation: f64,
    pub solved_apex: [f64; 3],
}

/// Caller-owned packet serialization buffer descriptor (`catenary_v1_session_read_packet`).
#[repr(C)]
pub struct CatenaryPacketBufferV1 {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub reserved: u32,
    pub reserved2: u32,
    pub header: *mut CatenaryPacketHeaderV1,
    pub poles: *mut [f64; 3],
    pub poles_capacity: usize,
    pub poles_len: usize,
    pub knots: *mut f64,
    pub knots_capacity: usize,
    pub knots_len: usize,
    pub polyline: *mut [f64; 3],
    pub polyline_capacity: usize,
    pub polyline_len: usize,
}

/// Typed, owned producer packet emitted by a `CatenarySessionV1` effect.
#[derive(Clone, Debug, PartialEq)]
pub struct CatenaryPacketV1 {
    pub schema_version: u32,
    pub family: u32,
    pub op: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub mode: CatenaryModeV1,
    pub output: CatenaryOutputV1,
    pub point_count: u32,
    pub mark_apex: bool,
    pub is_approximate: bool,
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub axis_point: [f64; 3],
    pub aux_point: Option<[f64; 3]>,
    pub scalar_value: Option<f64>,
    pub tolerance: f64,
    pub deviation: f64,
    pub solved_apex: [f64; 3],
    pub solved_parameter: Option<f64>,
    pub solved_arc_length: Option<f64>,
    pub spans: u32,
    pub poles: Vec<[f64; 3]>,
    pub knots: Vec<f64>,
    pub polyline_points: Vec<[f64; 3]>,
}

impl CatenaryPacketV1 {
    /// Build the flat `#[repr(C)]` packet header for C-ABI consumers.
    pub fn header(&self) -> CatenaryPacketHeaderV1 {
        let mut flags = 0u32;
        if self.mark_apex {
            flags |= CATENARY_FLAG_MARK_APEX;
        }
        if self.is_approximate {
            flags |= CATENARY_FLAG_APPROXIMATE;
        }
        if self.scalar_value.is_some() {
            flags |= CATENARY_FLAG_HAS_SCALAR;
        }
        if self.aux_point.is_some() {
            flags |= CATENARY_FLAG_HAS_AUX_POINT;
        }
        if self.solved_parameter.is_some() && self.solved_arc_length.is_some() {
            flags |= CATENARY_FLAG_HAS_SOLVED_META;
        }
        CatenaryPacketHeaderV1 {
            version: CATENARY_PACKET_VERSION_V1,
            size: size_of::<CatenaryPacketHeaderV1>() as u32,
            family: self.family,
            op: self.op,
            mode: self.mode as u32,
            output: self.output as u32,
            point_count: self.point_count,
            flags,
            reserved: 0,
            spans: self.spans,
            document_revision: self.document_revision,
            request_id: self.request_id,
            effect_id: self.effect_id,
            start: self.start,
            end: self.end,
            axis_point: self.axis_point,
            aux_point: self.aux_point.unwrap_or([0.0; 3]),
            solved_apex: self.solved_apex,
            scalar_value: self.scalar_value.unwrap_or(0.0),
            tolerance: self.tolerance,
            deviation: self.deviation,
            solved_parameter: self.solved_parameter.unwrap_or(0.0),
            solved_arc_length: self.solved_arc_length.unwrap_or(0.0),
            pole_count: self.poles.len() as u32,
            knot_count: self.knots.len() as u32,
            polyline_count: self.polyline_points.len() as u32,
            reserved_tail: 0,
        }
    }

    /// Reconstruct a typed owned packet from a `#[repr(C)]` header and buffers,
    /// validating version, size, reserved fields, bounds, and geometric invariants
    /// BEFORE allocating or copying any owned buffers.
    pub fn from_raw(
        header: &CatenaryPacketHeaderV1,
        poles: &[[f64; 3]],
        knots: &[f64],
        polyline: &[[f64; 3]],
    ) -> Result<Self, i32> {
        let (mode, output, aux_point, scalar_value, solved_parameter, solved_arc_length) =
            validate_raw_packet_borrowed(header, poles, knots, polyline)?;
        Ok(Self {
            schema_version: header.version,
            family: header.family,
            op: header.op,
            request_id: header.request_id,
            effect_id: header.effect_id,
            document_revision: header.document_revision,
            mode,
            output,
            point_count: header.point_count,
            mark_apex: (header.flags & CATENARY_FLAG_MARK_APEX) != 0,
            is_approximate: true,
            start: header.start,
            end: header.end,
            axis_point: header.axis_point,
            aux_point,
            scalar_value,
            tolerance: header.tolerance,
            deviation: header.deviation,
            solved_apex: header.solved_apex,
            solved_parameter,
            solved_arc_length,
            spans: header.spans,
            poles: poles.to_vec(),
            knots: knots.to_vec(),
            polyline_points: polyline.to_vec(),
        })
    }

    /// Validate packet schema, finiteness, bounds, mode invariants, and output structure.
    pub fn validate(&self) -> Result<(), i32> {
        validate_packet_parts(PacketParts {
            schema_version: self.schema_version,
            family: self.family,
            op: self.op,
            request_id: self.request_id,
            effect_id: self.effect_id,
            mode: self.mode,
            output: self.output,
            point_count: self.point_count,
            is_approximate: self.is_approximate,
            start: self.start,
            end: self.end,
            axis_point: self.axis_point,
            aux_point: self.aux_point,
            scalar_value: self.scalar_value,
            tolerance: self.tolerance,
            deviation: self.deviation,
            solved_apex: self.solved_apex,
            solved_parameter: self.solved_parameter,
            solved_arc_length: self.solved_arc_length,
            spans: self.spans,
            poles: &self.poles,
            knots: &self.knots,
            polyline_points: &self.polyline_points,
        })
    }

    /// Evaluate the planned cubic C1 NURBS curve at normalized parameter `u in [0, 1]`.
    pub fn evaluate_nurbs_at(&self, u: f64) -> Option<[f64; 3]> {
        evaluate_cubic_plan(&self.poles, self.spans as usize, u)
    }
}

struct PacketParts<'a> {
    schema_version: u32,
    family: u32,
    op: u32,
    request_id: u64,
    effect_id: u64,
    mode: CatenaryModeV1,
    output: CatenaryOutputV1,
    point_count: u32,
    is_approximate: bool,
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    aux_point: Option<[f64; 3]>,
    scalar_value: Option<f64>,
    tolerance: f64,
    deviation: f64,
    solved_apex: [f64; 3],
    solved_parameter: Option<f64>,
    solved_arc_length: Option<f64>,
    spans: u32,
    poles: &'a [[f64; 3]],
    knots: &'a [f64],
    polyline_points: &'a [[f64; 3]],
}

type DecodedRawPacket = (
    CatenaryModeV1,
    CatenaryOutputV1,
    Option<[f64; 3]>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
);

fn validate_raw_packet_borrowed(
    header: &CatenaryPacketHeaderV1,
    poles: &[[f64; 3]],
    knots: &[f64],
    polyline: &[[f64; 3]],
) -> Result<DecodedRawPacket, i32> {
    if header.size as usize != size_of::<CatenaryPacketHeaderV1>() {
        return Err(MALFORMED);
    }
    if header.version != CATENARY_PACKET_VERSION_V1 {
        return Err(VERSION_MISMATCH);
    }
    if header.reserved != 0
        || header.reserved_tail != 0
        || header.family != CATENARY_FAMILY_ID_V1
        || header.op != CATENARY_OP_CREATE_V1
        || (header.flags & !CATENARY_ALL_FLAGS_V1) != 0
        || (header.flags & CATENARY_FLAG_APPROXIMATE) == 0
    {
        return Err(MALFORMED);
    }
    let Some(mode) = CatenaryModeV1::from_raw(header.mode) else {
        return Err(UNSUPPORTED);
    };
    let Some(output) = CatenaryOutputV1::from_raw(header.output) else {
        return Err(UNSUPPORTED);
    };
    if header.pole_count as usize != poles.len()
        || header.knot_count as usize != knots.len()
        || header.polyline_count as usize != polyline.len()
    {
        return Err(MALFORMED);
    }
    let has_scalar = (header.flags & CATENARY_FLAG_HAS_SCALAR) != 0;
    let has_aux = (header.flags & CATENARY_FLAG_HAS_AUX_POINT) != 0;
    let has_meta = (header.flags & CATENARY_FLAG_HAS_SOLVED_META) != 0;
    let aux_point = has_aux.then_some(header.aux_point);
    let scalar_value = has_scalar.then_some(header.scalar_value);
    let solved_parameter = has_meta.then_some(header.solved_parameter);
    let solved_arc_length = has_meta.then_some(header.solved_arc_length);

    validate_packet_parts(PacketParts {
        schema_version: header.version,
        family: header.family,
        op: header.op,
        request_id: header.request_id,
        effect_id: header.effect_id,
        mode,
        output,
        point_count: header.point_count,
        is_approximate: true,
        start: header.start,
        end: header.end,
        axis_point: header.axis_point,
        aux_point,
        scalar_value,
        tolerance: header.tolerance,
        deviation: header.deviation,
        solved_apex: header.solved_apex,
        solved_parameter,
        solved_arc_length,
        spans: header.spans,
        poles,
        knots,
        polyline_points: polyline,
    })?;
    Ok((
        mode,
        output,
        aux_point,
        scalar_value,
        solved_parameter,
        solved_arc_length,
    ))
}

fn validate_packet_parts(p: PacketParts<'_>) -> Result<(), i32> {
    if p.schema_version != CATENARY_PACKET_VERSION_V1 {
        return Err(VERSION_MISMATCH);
    }
    if p.family != CATENARY_FAMILY_ID_V1
        || p.op != CATENARY_OP_CREATE_V1
        || !p.is_approximate
        || p.request_id == 0
        || p.effect_id == 0
    {
        return Err(MALFORMED);
    }
    if !finite3(p.start)
        || !finite3(p.end)
        || !finite3(p.axis_point)
        || !finite3(p.solved_apex)
        || !p.tolerance.is_finite()
        || p.tolerance <= 0.0
        || !p.deviation.is_finite()
        || p.deviation < 0.0
        || p.deviation > p.tolerance
    {
        return Err(MALFORMED);
    }
    match p.mode {
        CatenaryModeV1::ThroughPoint => {
            let Some(through) = p.aux_point else {
                return Err(MALFORMED);
            };
            if !finite3(through)
                || p.scalar_value.is_some()
                || p.solved_parameter.is_some()
                || p.solved_arc_length.is_some()
                || (p.solved_apex[0] - through[0]).abs() > 1e-12
                || (p.solved_apex[1] - through[1]).abs() > 1e-12
                || (p.solved_apex[2] - through[2]).abs() > 1e-12
            {
                return Err(MALFORMED);
            }
        }
        CatenaryModeV1::Length | CatenaryModeV1::Parameter => {
            let Some(scalar) = p.scalar_value else {
                return Err(MALFORMED);
            };
            if !scalar.is_finite() || scalar <= 0.0 || p.aux_point.is_some() {
                return Err(MALFORMED);
            }
            match (p.solved_parameter, p.solved_arc_length) {
                (Some(a), Some(l)) if a.is_finite() && a > 0.0 && l.is_finite() && l > 0.0 => {}
                _ => return Err(MALFORMED),
            }
        }
        CatenaryModeV1::Apex => {
            let Some(apex_in) = p.aux_point else {
                return Err(MALFORMED);
            };
            if !finite3(apex_in) || p.scalar_value.is_some() {
                return Err(MALFORMED);
            }
            match (p.solved_parameter, p.solved_arc_length) {
                (Some(a), Some(l)) if a.is_finite() && a > 0.0 && l.is_finite() && l > 0.0 => {}
                _ => return Err(MALFORMED),
            }
        }
    }
    let spans = p.spans as usize;
    if !(MIN_CATENARY_SPANS..=MAX_CATENARY_SPANS).contains(&spans) {
        return Err(LIMIT);
    }
    if p.output == CatenaryOutputV1::Polyline && (p.point_count as usize) > MAX_POLYLINE_POINTS {
        return Err(LIMIT);
    }
    let expected_poles = 3 * spans + 1;
    let expected_knots = 3 * spans + 3;
    if p.poles.len() != expected_poles || p.knots.len() != expected_knots {
        return Err(MALFORMED);
    }
    if !p.poles.iter().copied().all(finite3) || !p.knots.iter().all(|k| k.is_finite()) {
        return Err(MALFORMED);
    }
    let coord_scale = [p.start, p.end, p.axis_point, p.solved_apex]
        .into_iter()
        .flatten()
        .fold(1.0_f64, |acc, v| acc.max(v.abs()));
    let geom_eps = 1e-9 * coord_scale;
    let pts_close = |a: [f64; 3], b: [f64; 3]| -> bool {
        (a[0] - b[0]).abs() <= geom_eps
            && (a[1] - b[1]).abs() <= geom_eps
            && (a[2] - b[2]).abs() <= geom_eps
    };
    let (Some(&first_pole), Some(&last_pole)) = (p.poles.first(), p.poles.last()) else {
        return Err(MALFORMED);
    };
    if !pts_close(first_pole, p.start) || !pts_close(last_pole, p.end) {
        return Err(MALFORMED);
    }
    // Validate uniform cubic C1 openNURBS knot multiplicity (3 copies per boundary)
    // and interior join derivative continuity (`P[3b] - P[3b-1] == P[3b+1] - P[3b]`).
    for boundary in 0..=spans {
        let expected_knot = if boundary == 0 {
            0.0
        } else if boundary == spans {
            1.0
        } else {
            boundary as f64 / spans as f64
        };
        let triple = p.knots.get(3 * boundary..3 * boundary + 3);
        if triple != Some(&[expected_knot, expected_knot, expected_knot]) {
            return Err(MALFORMED);
        }
        if boundary > 0 && boundary < spans {
            let (Some(pm), Some(pj), Some(pp)) = (
                p.poles.get(3 * boundary - 1),
                p.poles.get(3 * boundary),
                p.poles.get(3 * boundary + 1),
            ) else {
                return Err(MALFORMED);
            };
            let d_in = [pj[0] - pm[0], pj[1] - pm[1], pj[2] - pm[2]];
            let d_out = [pp[0] - pj[0], pp[1] - pj[1], pp[2] - pj[2]];
            if !pts_close(d_in, d_out) {
                return Err(MALFORMED);
            }
        }
    }
    match p.output {
        CatenaryOutputV1::Smooth => {
            if !p.polyline_points.is_empty() {
                return Err(MALFORMED);
            }
        }
        CatenaryOutputV1::Polyline => {
            let count = p.point_count as usize;
            if count < 2 || p.polyline_points.len() != count {
                return Err(MALFORMED);
            }
            let denom = (count - 1) as f64;
            for (i, &vertex) in p.polyline_points.iter().enumerate() {
                if !finite3(vertex) {
                    return Err(MALFORMED);
                }
                let u = if i == 0 {
                    0.0
                } else if i + 1 == count {
                    1.0
                } else {
                    i as f64 / denom
                };
                let Some(expected) = evaluate_cubic_plan(p.poles, spans, u) else {
                    return Err(MALFORMED);
                };
                if (vertex[0] - expected[0]).abs() > 1e-9
                    || (vertex[1] - expected[1]).abs() > 1e-9
                    || (vertex[2] - expected[2]).abs() > 1e-9
                {
                    return Err(MALFORMED);
                }
            }
        }
    }
    Ok(())
}

/// Primary geometry output produced by a validated consumer plan.
#[derive(Clone, Debug, PartialEq)]
pub enum CatenaryPrimaryOutputV1 {
    /// Cubic C1 NURBS approximation (`poles`, `knots`, `spans`, `deviation`).
    SmoothNurbs {
        poles: Vec<[f64; 3]>,
        knots: Vec<f64>,
        spans: u32,
        deviation: f64,
        is_approximate: bool,
    },
    /// Polyline sampled at `point_count` uniform parameters including endpoints.
    Polyline {
        vertices: Vec<[f64; 3]>,
        deviation: f64,
        is_approximate: bool,
    },
}

/// Preflighted, atomic publication plan for a supported exact SDK/host consumer.
#[derive(Clone, Debug, PartialEq)]
pub struct CatenaryPublicationPlanV1 {
    pub effect_id: u64,
    pub request_id: u64,
    pub base_revision: u64,
    pub primary_output: CatenaryPrimaryOutputV1,
    pub apex_marker: Option<[f64; 3]>,
    pub expected_new_objects: usize,
}

/// Preflight an entire claimed `CatenaryPacketV1` before any document allocation.
///
/// Revalidates schema version, packet invariants, and `current_revision` so any
/// mismatch refuses with zero partial allocation or document mutation.
pub fn preflight_catenary_packet(
    packet: &CatenaryPacketV1,
    current_revision: u64,
) -> Result<CatenaryPublicationPlanV1, Error> {
    preflight_catenary_packet_with_tolerance(packet, current_revision, packet.tolerance)
}

/// Preflight an entire claimed `CatenaryPacketV1` against both `current_revision`
/// and `current_tolerance` before any document allocation.
///
/// Rejects stale revisions, tightened document tolerance (`packet.tolerance > current_tolerance`
/// or `packet.deviation > current_tolerance`), and malformed packets with zero allocation.
pub fn preflight_catenary_packet_with_tolerance(
    packet: &CatenaryPacketV1,
    current_revision: u64,
    current_tolerance: f64,
) -> Result<CatenaryPublicationPlanV1, Error> {
    if !current_tolerance.is_finite() || current_tolerance <= 0.0 {
        return Err(Error::Malformed);
    }
    if packet.document_revision != current_revision {
        return Err(Error::Stale);
    }
    if packet.validate().is_err() {
        return Err(Error::Malformed);
    }
    if packet.tolerance > current_tolerance || packet.deviation > current_tolerance {
        return Err(Error::Stale);
    }
    let primary_output = match packet.output {
        CatenaryOutputV1::Smooth => CatenaryPrimaryOutputV1::SmoothNurbs {
            poles: packet.poles.clone(),
            knots: packet.knots.clone(),
            spans: packet.spans,
            deviation: packet.deviation,
            is_approximate: packet.is_approximate,
        },
        CatenaryOutputV1::Polyline => CatenaryPrimaryOutputV1::Polyline {
            vertices: packet.polyline_points.clone(),
            deviation: packet.deviation,
            is_approximate: packet.is_approximate,
        },
    };
    let apex_marker = packet.mark_apex.then_some(packet.solved_apex);
    let expected_new_objects = 1 + usize::from(apex_marker.is_some());
    Ok(CatenaryPublicationPlanV1 {
        effect_id: packet.effect_id,
        request_id: packet.request_id,
        base_revision: packet.document_revision,
        primary_output,
        apex_marker,
        expected_new_objects,
    })
}

/// Pending effect held by `CatenarySessionV1` until claimed/resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct CatenaryEffectV1 {
    pub id: u64,
    pub request: u64,
    pub base_revision: u64,
    pub packet: CatenaryPacketV1,
}

/// Session reply emitted by `CatenarySessionV1`.
#[derive(Clone, Debug, PartialEq)]
pub struct CatenaryReplyV1 {
    pub request: u64,
    pub revision: u64,
    pub transition: Transition,
    pub effect: Option<CatenaryEffectV1>,
    pub prompt: String,
    pub message: String,
    pub clear_selection: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum SessionState {
    Active,
    Awaiting(Box<CatenaryEffectV1>),
    Finished,
}

/// Offline family-local V1 command session for `Catenary` (#693).
#[derive(Clone, Debug, PartialEq)]
pub struct CatenarySessionV1 {
    protocol: Protocol,
    state: SessionState,
    last_request: u64,
    revision: u64,
    last_effect: u64,
    claimed: bool,
    mode: CatenaryModeV1,
    tolerance: f64,
    cplane: CPlane,
}

impl CatenarySessionV1 {
    /// Start a new `Catenary` session with `DEFAULT_TOLERANCE` (`0.01`).
    pub fn new(revision: u64, ctx: &Context) -> (Self, CatenaryReplyV1) {
        Self::new_inner(revision, DEFAULT_TOLERANCE, ctx)
    }

    /// Start a new `Catenary` session with an explicit positive finite document tolerance.
    pub fn with_tolerance(
        revision: u64,
        tolerance: f64,
        ctx: &Context,
    ) -> Result<(Self, CatenaryReplyV1), Error> {
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err(Error::Malformed);
        }
        Ok(Self::new_inner(revision, tolerance, ctx))
    }

    fn new_inner(revision: u64, tolerance: f64, ctx: &Context) -> (Self, CatenaryReplyV1) {
        let mut protocol = Protocol::new(catenary_descriptor());
        let step = protocol.begin(ctx);
        let session = Self {
            protocol,
            state: SessionState::Active,
            last_request: 0,
            revision,
            last_effect: 0,
            claimed: false,
            mode: CatenaryModeV1::ThroughPoint,
            tolerance,
            cplane: ctx.cplane,
        };
        session.after(0, step)
    }

    /// Current protocol state (read-only).
    pub fn protocol(&self) -> &Protocol {
        &self.protocol
    }

    /// Active definition mode (`ThroughPoint`, `Length`, `Parameter`, or `Apex`).
    pub fn mode(&self) -> CatenaryModeV1 {
        self.mode
    }

    /// Document tolerance bound for this session.
    pub fn tolerance(&self) -> f64 {
        self.tolerance
    }

    /// Last observed document revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the session has terminated.
    pub fn finished(&self) -> bool {
        self.state == SessionState::Finished
    }

    /// Whether the pending effect has already been claimed.
    pub fn claimed(&self) -> bool {
        self.claimed
    }

    /// World points collected so far (for live preview consumers).
    pub fn preview_points(&self) -> Result<Vec<[f64; 3]>, Error> {
        if self.state == SessionState::Finished {
            return Err(Error::Closed);
        }
        Ok(self
            .protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Point(p) => Some(*p),
                _ => None,
            })
            .collect())
    }

    fn admit(&self, request: u64, revision: u64) -> Result<(), Error> {
        if request == 0 {
            return Err(Error::Malformed);
        }
        if request == self.last_request {
            return Err(Error::Duplicate);
        }
        if request < self.last_request {
            return Err(Error::OutOfOrder);
        }
        if revision < self.revision {
            return Err(Error::Stale);
        }
        match self.state {
            SessionState::Active => Ok(()),
            SessionState::Awaiting(_) => Err(Error::Busy),
            SessionState::Finished => Err(Error::Closed),
        }
    }

    /// Feed one normalized input. Returns the next immutable session and reply;
    /// callers must publish the new session only if reply delivery succeeds.
    pub fn feed(
        &self,
        request: u64,
        revision: u64,
        input: Input,
        ctx: &Context,
    ) -> Result<(Self, CatenaryReplyV1), Error> {
        self.feed_with_tolerance(request, revision, self.tolerance, input, ctx)
    }

    /// Feed one normalized input while refreshing the active document tolerance.
    ///
    /// Ensures mid-session document settings changes (for example tightening tolerance
    /// between revisions) apply to the final curve solve instead of reusing stale creation tolerance.
    pub fn feed_with_tolerance(
        &self,
        request: u64,
        revision: u64,
        tolerance: f64,
        input: Input,
        ctx: &Context,
    ) -> Result<(Self, CatenaryReplyV1), Error> {
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err(Error::Malformed);
        }
        self.admit(request, revision)?;
        match input {
            Input::Point(p) | Input::TextWithCursor(_, p) if !finite3(p) => {
                return Err(Error::Malformed)
            }
            Input::Text(t) | Input::TextWithCursor(t, _)
                if t.len() > MAX_TEXT || t.contains('\0') =>
            {
                return Err(Error::Malformed)
            }
            Input::CurvePoint(_, _) => return Err(Error::Malformed),
            _ => {}
        }
        let input = match input {
            Input::TextWithCursor(t, _) => Input::Text(t),
            other => other,
        };
        let mut next = Self {
            last_request: request,
            revision,
            tolerance,
            cplane: ctx.cplane,
            ..self.clone()
        };
        let step = next.feed_inner(input, ctx)?;
        Ok(next.after(request, step))
    }

    fn feed_inner(&mut self, input: Input, ctx: &Context) -> Result<Step, Error> {
        let is_enter_at_axis = self.protocol.step_index == 2
            && !self.protocol.has_pending_option()
            && matches!(input, Input::Enter | Input::Text(_))
            && match input {
                Input::Enter => true,
                Input::Text(t) => strip(t).is_empty(),
                _ => false,
            };
        if is_enter_at_axis {
            if let (Some(Arg::Point(start)), Some(Arg::Point(end))) =
                (self.protocol.args.first(), self.protocol.args.get(1))
            {
                return match default_axis_point(&ctx.cplane, *start, *end) {
                    Some(axis) => Ok(self.protocol.advance_arg(Arg::Point(axis))),
                    None => Ok(Step::finish(Some("Catenary cancelled".into()))),
                };
            }
        }
        match input {
            Input::Enter => Ok(self.protocol.feed_text("", ctx)),
            Input::Cancel => Ok(Step::finish(Some("Catenary cancelled".into()))),
            Input::Text(line) => {
                let (step, event) = self.protocol.feed_text_with_option_event(line, ctx);
                if let Some(OptionEvent::Set(name, Value::Text(mode_name))) = event {
                    if name == "Mode" {
                        if let Some(next_mode) = CatenaryModeV1::from_name(&mode_name) {
                            self.mode = next_mode;
                            self.sync_final_step();
                        }
                    }
                }
                Ok(step)
            }
            Input::Point(p) => match self.protocol.feed_point(p) {
                Some(step) => Ok(step),
                None => Err(Error::Unsupported),
            },
            Input::TextWithCursor(..) | Input::CurvePoint(..) => Err(Error::Malformed),
        }
    }

    fn sync_final_step(&mut self) {
        let (prompt, kind) = self.mode.final_step();
        let mut steps = self.protocol.active_steps().to_vec();
        if let Some(slot) = steps.get_mut(3) {
            *slot = (prompt.into(), kind);
            self.protocol.set_steps(steps);
        }
    }

    fn after(mut self, request: u64, step: Step) -> (Self, CatenaryReplyV1) {
        let Step {
            message,
            next,
            clear_selection,
        } = step;
        let transition = match next {
            Next::Continue => Transition::Prompt,
            Next::Finish | Next::Done => {
                self.state = SessionState::Finished;
                Transition::Cancelled
            }
            Next::Execute => {
                let effect_id = self.last_effect + 1;
                match self.build_packet(request, effect_id) {
                    Ok(packet) => {
                        let effect = CatenaryEffectV1 {
                            id: effect_id,
                            request,
                            base_revision: self.revision,
                            packet,
                        };
                        self.last_effect = effect_id;
                        self.claimed = false;
                        self.state = SessionState::Awaiting(Box::new(effect));
                        Transition::Effect
                    }
                    Err(reason) => {
                        self.state = SessionState::Finished;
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
        };
        let reply = self.reply(request, transition, message, clear_selection);
        (self, reply)
    }

    fn build_packet(&self, request_id: u64, effect_id: u64) -> Result<CatenaryPacketV1, String> {
        let point_arg = |idx: usize| -> Result<[f64; 3], String> {
            match self.protocol.args.get(idx) {
                Some(Arg::Point(p)) if finite3(*p) => Ok(*p),
                _ => Err(
                    "Catenary: catenary parameters must be finite; tolerance must be positive"
                        .into(),
                ),
            }
        };
        let number_arg = |idx: usize| -> Result<f64, String> {
            match self.protocol.args.get(idx) {
                Some(Arg::Number(v)) if v.is_finite() => Ok(*v),
                _ => Err(
                    "Catenary: catenary parameters must be finite; tolerance must be positive"
                        .into(),
                ),
            }
        };

        let start = point_arg(0)?;
        let end = point_arg(1)?;
        let axis_point = point_arg(2)?;

        let output_name = match self.protocol.option_value("Output") {
            Some(Value::Text(s)) => s.as_str(),
            _ => "Smooth",
        };
        let output = CatenaryOutputV1::from_name(output_name)
            .ok_or_else(|| "Catenary: unsupported output option".to_owned())?;

        let raw_count = match self.protocol.option_value("PointCount") {
            Some(Value::Number(v)) => *v,
            _ => f64::from(DEFAULT_POINT_COUNT),
        };
        // Pre-allocation validation: Polyline requires an exact integral count >= 2 BEFORE
        // calling the solver or allocating curve/polyline buffers.
        let point_count = match output {
            CatenaryOutputV1::Polyline => validate_point_count(raw_count)?,
            CatenaryOutputV1::Smooth => {
                if raw_count.is_finite()
                    && raw_count.fract() == 0.0
                    && raw_count >= 2.0
                    && raw_count <= MAX_POLYLINE_POINTS as f64
                {
                    raw_count as u32
                } else {
                    0
                }
            }
        };

        let mark_apex = matches!(
            self.protocol.option_value("MarkApex"),
            Some(Value::Bool(true))
        );

        let (
            aux_point,
            scalar_value,
            solved_apex,
            solved_parameter,
            solved_arc_length,
            poles,
            knots,
            spans,
            deviation,
        ) = match self.mode {
            CatenaryModeV1::ThroughPoint => {
                let through = point_arg(3)?;
                let solved = solve_through_point(start, end, axis_point, through, self.tolerance)?;
                (
                    Some(through),
                    None,
                    through,
                    None,
                    None,
                    solved.poles,
                    solved.knots,
                    solved.spans,
                    solved.deviation,
                )
            }
            CatenaryModeV1::Length => {
                let length = number_arg(3)?;
                let solved = solve_mode(
                    PURE_MODE_LENGTH,
                    start,
                    end,
                    axis_point,
                    length,
                    None,
                    self.tolerance,
                )?;
                (
                    None,
                    Some(length),
                    solved.apex,
                    Some(solved.parameter),
                    Some(solved.arc_length),
                    solved.poles,
                    solved.knots,
                    solved.spans,
                    solved.deviation,
                )
            }
            CatenaryModeV1::Parameter => {
                let parameter = number_arg(3)?;
                let solved = solve_mode(
                    PURE_MODE_PARAMETER,
                    start,
                    end,
                    axis_point,
                    parameter,
                    None,
                    self.tolerance,
                )?;
                (
                    None,
                    Some(parameter),
                    solved.apex,
                    Some(solved.parameter),
                    Some(solved.arc_length),
                    solved.poles,
                    solved.knots,
                    solved.spans,
                    solved.deviation,
                )
            }
            CatenaryModeV1::Apex => {
                let apex_in = point_arg(3)?;
                let solved = solve_mode(
                    PURE_MODE_APEX,
                    start,
                    end,
                    axis_point,
                    0.0,
                    Some(apex_in),
                    self.tolerance,
                )?;
                (
                    Some(apex_in),
                    None,
                    solved.apex,
                    Some(solved.parameter),
                    Some(solved.arc_length),
                    solved.poles,
                    solved.knots,
                    solved.spans,
                    solved.deviation,
                )
            }
        };

        let polyline_points = match output {
            CatenaryOutputV1::Smooth => Vec::new(),
            CatenaryOutputV1::Polyline => {
                sample_cubic_polyline(&poles, spans as usize, point_count as usize)?
            }
        };

        let packet = CatenaryPacketV1 {
            schema_version: CATENARY_PACKET_VERSION_V1,
            family: CATENARY_FAMILY_ID_V1,
            op: CATENARY_OP_CREATE_V1,
            request_id,
            effect_id,
            document_revision: self.revision,
            mode: self.mode,
            output,
            point_count,
            mark_apex,
            is_approximate: true,
            start,
            end,
            axis_point,
            aux_point,
            scalar_value,
            tolerance: self.tolerance,
            deviation,
            solved_apex,
            solved_parameter,
            solved_arc_length,
            spans,
            poles,
            knots,
            polyline_points,
        };
        if packet.validate().is_err() {
            return Err("Catenary: planned curve packet failed validation".into());
        }
        Ok(packet)
    }

    fn reply(
        &self,
        request: u64,
        transition: Transition,
        message: Option<String>,
        clear_selection: bool,
    ) -> CatenaryReplyV1 {
        let effect = match &self.state {
            SessionState::Awaiting(e) if transition == Transition::Effect => Some((**e).clone()),
            _ => None,
        };
        let prompt = if self.state == SessionState::Active {
            self.protocol.prompt()
        } else {
            String::new()
        };
        CatenaryReplyV1 {
            request,
            revision: self.revision,
            transition,
            effect,
            prompt,
            message: message.unwrap_or_default(),
            clear_selection,
        }
    }

    /// Claim the pending effect once for `{request, effect, revision}`.
    pub fn claim(
        &self,
        request: u64,
        effect: u64,
        revision: u64,
    ) -> Result<(Self, CatenaryEffectV1), Error> {
        let pending = match &self.state {
            SessionState::Awaiting(pending) => (**pending).clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            SessionState::Finished => return Err(Error::Closed),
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

    /// Read-only access to the awaiting effect's packet (safe to retry on `CAPACITY`).
    pub fn packet(&self, request: u64, effect: u64) -> Result<&CatenaryPacketV1, Error> {
        let pending = match &self.state {
            SessionState::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            SessionState::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                Error::Duplicate
            } else {
                Error::Stale
            });
        }
        Ok(&pending.packet)
    }

    /// Acknowledge the host outcome for the pending effect.
    pub fn resolve(
        &self,
        request: u64,
        effect: u64,
        outcome: Outcome,
    ) -> Result<(Self, CatenaryReplyV1), Error> {
        let pending = match &self.state {
            SessionState::Awaiting(pending) => (**pending).clone(),
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            SessionState::Finished => return Err(Error::Closed),
            _ => return Err(Error::Stale),
        };
        if effect != 0 && effect < pending.id {
            return Err(Error::Duplicate);
        }
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        let mut next = Self {
            state: SessionState::Finished,
            claimed: false,
            ..self.clone()
        };
        let (transition, message) = match outcome {
            Outcome::Applied { revision, text } => {
                if revision <= pending.base_revision || !valid_text(text) || text.is_empty() {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                let dev = format_3g(pending.packet.deviation);
                (
                    Transition::Done,
                    format!(
                        "Created {text} ({}; approximate NURBS deviation {dev})",
                        pending.packet.output.as_str()
                    ),
                )
            }
            Outcome::Failed { revision, reason } => {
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
            Outcome::Cancelled { revision } => {
                if revision != pending.base_revision {
                    return Err(Error::Malformed);
                }
                (Transition::Cancelled, "Catenary cancelled".into())
            }
        };
        let reply = next.reply(request, transition, Some(message), false);
        Ok((next, reply))
    }
}

struct SolvedCurve {
    poles: Vec<[f64; 3]>,
    knots: Vec<f64>,
    spans: u32,
    deviation: f64,
    apex: [f64; 3],
    parameter: f64,
    arc_length: f64,
}

fn solve_through_point(
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    through: [f64; 3],
    tolerance: f64,
) -> Result<SolvedCurve, String> {
    let mut raw_poles = vec![0.0_f64; 3 * MAX_CATENARY_POLES];
    let mut knots = vec![0.0_f64; MAX_CATENARY_KNOTS];
    let (mut npoles, mut nknots, mut nspans) = (0u64, 0u64, 0u64);
    let (mut deviation, mut reason) = (0.0_f64, 0u32);
    // SAFETY: all input and output pointers reference distinct, aligned, initialized buffers.
    let rc = unsafe {
        narwhal_pure_core_catenary_plan_v2(
            start.as_ptr(),
            end.as_ptr(),
            axis_point.as_ptr(),
            through.as_ptr(),
            tolerance,
            raw_poles.as_mut_ptr(),
            raw_poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut npoles,
            &mut nknots,
            &mut nspans,
            &mut deviation,
            &mut reason,
        )
    };
    if rc != 0 {
        return Err(through_reason_message(reason));
    }
    let unpacked = unpack_curve(&raw_poles, &knots, npoles, nknots, nspans)?;
    Ok(SolvedCurve {
        poles: unpacked.poles,
        knots: unpacked.knots,
        spans: unpacked.spans,
        deviation,
        apex: through,
        parameter: 0.0,
        arc_length: 0.0,
    })
}

fn solve_mode(
    mode_id: u32,
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    scalar_value: f64,
    apex_point: Option<[f64; 3]>,
    tolerance: f64,
) -> Result<SolvedCurve, String> {
    let mut raw_poles = vec![0.0_f64; 3 * MAX_CATENARY_POLES];
    let mut knots = vec![0.0_f64; MAX_CATENARY_KNOTS];
    let (mut npoles, mut nknots, mut nspans) = (0u64, 0u64, 0u64);
    let (mut deviation, mut out_param, mut out_len) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut out_apex = [0.0_f64; 3];
    let mut reason = 0u32;
    let apex_ptr = apex_point.as_ref().map_or(ptr::null(), |p| p.as_ptr());
    // SAFETY: all input and output spans are disjoint, aligned, and valid for their lengths.
    let rc = unsafe {
        narwhal_pure_core_catenary_mode_plan_v1(
            mode_id,
            start.as_ptr(),
            end.as_ptr(),
            axis_point.as_ptr(),
            scalar_value,
            apex_ptr,
            tolerance,
            raw_poles.as_mut_ptr(),
            raw_poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut npoles,
            &mut nknots,
            &mut nspans,
            &mut deviation,
            out_apex.as_mut_ptr(),
            &mut out_param,
            &mut out_len,
            &mut reason,
        )
    };
    if rc != 0 {
        return Err(mode_reason_message(reason));
    }
    let unpacked = unpack_curve(&raw_poles, &knots, npoles, nknots, nspans)?;
    Ok(SolvedCurve {
        poles: unpacked.poles,
        knots: unpacked.knots,
        spans: unpacked.spans,
        deviation,
        apex: out_apex,
        parameter: out_param,
        arc_length: out_len,
    })
}

struct UnpackedCurve {
    poles: Vec<[f64; 3]>,
    knots: Vec<f64>,
    spans: u32,
}

fn unpack_curve(
    raw_poles: &[f64],
    raw_knots: &[f64],
    npoles: u64,
    nknots: u64,
    nspans: u64,
) -> Result<UnpackedCurve, String> {
    let np = npoles as usize;
    let nk = nknots as usize;
    let ns = nspans as usize;
    if !(MIN_CATENARY_SPANS..=MAX_CATENARY_SPANS).contains(&ns)
        || np != 3 * (3 * ns + 1)
        || nk != 3 * ns + 3
        || np > raw_poles.len()
        || nk > raw_knots.len()
    {
        return Err("Catenary: native catenary planner returned an invalid curve plan".into());
    }
    let mut poles = Vec::with_capacity(3 * ns + 1);
    for i in 0..(3 * ns + 1) {
        let base = 3 * i;
        let (Some(&x), Some(&y), Some(&z)) = (
            raw_poles.get(base),
            raw_poles.get(base + 1),
            raw_poles.get(base + 2),
        ) else {
            return Err("Catenary: native catenary planner returned truncated poles".into());
        };
        poles.push([x, y, z]);
    }
    let Some(knot_slice) = raw_knots.get(..nk) else {
        return Err("Catenary: native catenary planner returned truncated knots".into());
    };
    Ok(UnpackedCurve {
        poles,
        knots: knot_slice.to_vec(),
        spans: ns as u32,
    })
}

fn through_reason_message(reason: u32) -> String {
    let detail = match reason {
        1 => "catenary parameters must be finite; tolerance must be positive",
        2 => "direction must be non-zero",
        3 => "catenary endpoints must have a non-zero horizontal span perpendicular to the axis",
        4 => "ThroughPoint must lie between the endpoints, below the line joining them, in their plane",
        5 => "requested catenary tolerance was not achieved",
        _ => "catenary arithmetic could not resolve a finite curve",
    };
    format!("Catenary: {detail}")
}

fn mode_reason_message(reason: u32) -> String {
    let detail = match reason {
        1 => "catenary parameters must be finite; tolerance must be positive",
        2 => "direction must be non-zero",
        3 => "catenary endpoints must have a non-zero horizontal span perpendicular to the axis",
        4 => "unsupported catenary mode",
        5 => "catenary length must be greater than the chord length between endpoints",
        6 => "catenary parameter must be positive",
        7 => "catenary apex must lie strictly below both endpoints along the catenary axis",
        8 => "requested catenary tolerance was not achieved",
        _ => "catenary arithmetic could not resolve a finite curve",
    };
    format!("Catenary: {detail}")
}

fn evaluate_cubic_plan(poles: &[[f64; 3]], spans: usize, u: f64) -> Option<[f64; 3]> {
    if spans == 0 || !u.is_finite() || poles.len() != 3 * spans + 1 {
        return None;
    }
    if u <= 0.0 {
        return poles.first().copied();
    }
    if u >= 1.0 {
        return poles.last().copied();
    }
    let scaled = u * spans as f64;
    let span = (scaled.floor() as usize).min(spans - 1);
    let t = (scaled - span as f64).clamp(0.0, 1.0);
    let base = 3 * span;
    let p0 = poles.get(base)?;
    let p1 = poles.get(base + 1)?;
    let p2 = poles.get(base + 2)?;
    let p3 = poles.get(base + 3)?;
    let s = 1.0 - t;
    let b0 = s * s * s;
    let b1 = 3.0 * s * s * t;
    let b2 = 3.0 * s * t * t;
    let b3 = t * t * t;
    Some([
        p0[0] * b0 + p1[0] * b1 + p2[0] * b2 + p3[0] * b3,
        p0[1] * b0 + p1[1] * b1 + p2[1] * b2 + p3[1] * b3,
        p0[2] * b0 + p1[2] * b1 + p2[2] * b2 + p3[2] * b3,
    ])
}

fn sample_cubic_polyline(
    poles: &[[f64; 3]],
    spans: usize,
    count: usize,
) -> Result<Vec<[f64; 3]>, String> {
    if !(2..=MAX_POLYLINE_POINTS).contains(&count) {
        return Err("Catenary: PointCount must be a whole number >= 2".into());
    }
    let mut vertices = Vec::with_capacity(count);
    let denom = (count - 1) as f64;
    for i in 0..count {
        let u = if i == 0 {
            0.0
        } else if i + 1 == count {
            1.0
        } else {
            i as f64 / denom
        };
        let pt = evaluate_cubic_plan(poles, spans, u)
            .ok_or_else(|| "Catenary: polyline sampling failed".to_owned())?;
        if !finite3(pt) {
            return Err("Catenary: polyline vertex is not finite".into());
        }
        vertices.push(pt);
    }
    Ok(vertices)
}

fn finite3(p: [f64; 3]) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot3(v, v).sqrt();
    if !len.is_finite() || len <= 1e-12 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.contains('\0')
}

fn format_3g(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return text::format_g(v);
    }
    let abs = v.abs();
    let exp = abs.dlog10().floor() as i32;
    if (-4..3).contains(&exp) {
        let decimals = (2 - exp).max(0) as usize;
        let s = format!("{v:.decimals$}");
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            s
        }
    } else {
        let mantissa = abs / 10.0_f64.dpowi(exp);
        let sign = if v.is_sign_negative() { "-" } else { "" };
        let m_str = format!("{mantissa:.2}");
        let m_trimmed = m_str.trim_end_matches('0').trim_end_matches('.');
        let exp_sign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{m_trimmed}e{exp_sign}{:02}", exp.unsigned_abs())
    }
}

// ============================================================================
// Family-local C-ABI Session Registry & Typed Packet Accessor (ABI 1)
// ============================================================================

/// Upper-16-bit tag distinguishing `Catenary` V1 session handles from ordinary `command_core` handles.
const CATENARY_HANDLE_SLOT_TAG: u32 = 0x4341_0000;
const CATENARY_HANDLE_SLOT_MASK: u32 = 0xFFFF;

struct CatenaryEntry {
    generation: u32,
    session: CatenarySessionV1,
}

struct CatenaryRegistry {
    next: u32,
    slots: Vec<Option<CatenaryEntry>>,
}

static CATENARY_REGISTRY: Mutex<CatenaryRegistry> = Mutex::new(CatenaryRegistry {
    next: 1,
    slots: Vec::new(),
});

fn decode_catenary_slot(handle: SessionHandle) -> Option<usize> {
    if (handle.slot & !CATENARY_HANDLE_SLOT_MASK) != CATENARY_HANDLE_SLOT_TAG {
        return None;
    }
    let raw_index = (handle.slot & CATENARY_HANDLE_SLOT_MASK).checked_sub(1)? as usize;
    (raw_index < SESSIONS).then_some(raw_index)
}

fn encode_catenary_handle(slot_index: usize, generation: u32) -> SessionHandle {
    SessionHandle {
        slot: (slot_index as u32 + 1) | CATENARY_HANDLE_SLOT_TAG,
        generation,
    }
}

fn map_error(err: Error) -> i32 {
    match err {
        Error::Malformed => MALFORMED,
        Error::Stale => STALE,
        Error::Duplicate => DUPLICATE,
        Error::OutOfOrder => OUT_OF_ORDER,
        Error::Busy => BUSY,
        Error::Unsupported => UNSUPPORTED,
        Error::Closed => CLOSED,
    }
}

fn guarded<T: Copy>(fallback: T, f: impl FnOnce(&mut CatenaryRegistry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match CATENARY_REGISTRY.lock() {
        Ok(mut registry) => f(&mut registry),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

impl CatenaryRegistry {
    fn get(&mut self, handle: SessionHandle) -> Option<&mut CatenaryEntry> {
        let index = decode_catenary_slot(handle)?;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        if !ptr.is_null() && !(ptr as usize).is_multiple_of(align_of::<T>()) {
            return None;
        }
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn ensure_disjoint(ranges: &[(usize, usize)]) -> bool {
    for (i, &a) in ranges.iter().enumerate() {
        for &b in ranges.iter().skip(i + 1) {
            if ranges_overlap(a, b) {
                return false;
            }
        }
    }
    true
}

fn outputs_disjoint(in_ranges: &[(usize, usize)], out_ranges: &[(usize, usize)]) -> bool {
    if !ensure_disjoint(out_ranges) {
        return false;
    }
    for &out_r in out_ranges {
        for &in_r in in_ranges {
            if ranges_overlap(out_r, in_r) {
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
    if version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    Ok(())
}

struct OwnedContext {
    cplane: CPlane,
    unit: String,
    selection: Vec<String>,
}

impl OwnedContext {
    fn view(&self) -> Context<'_> {
        Context {
            cplane: self.cplane,
            model_unit: &self.unit,
            selection: &self.selection,
        }
    }
}

unsafe fn read_borrowed_text<'a>(
    ptr: *const u8,
    len: usize,
    ranges: &mut Vec<(usize, usize)>,
) -> Result<&'a str, i32> {
    let Some(range) = byte_range(ptr, len) else {
        return Err(MALFORMED);
    };
    if len > MAX_TEXT {
        return Err(MALFORMED);
    }
    if len == 0 {
        return Ok("");
    }
    ranges.push(range);
    // SAFETY: `byte_range` validated non-null, alignment, and `len <= MAX_TEXT`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => Err(MALFORMED),
    }
}

unsafe fn read_context(
    ptr: *const ContextRecord,
    ranges: &mut Vec<(usize, usize)>,
) -> Result<OwnedContext, i32> {
    if ptr.is_null() {
        return Ok(OwnedContext {
            cplane: CPlane::WORLD_TOP,
            unit: "Millimeters".into(),
            selection: Vec::new(),
        });
    }
    let Some(range) = byte_range(ptr, 1) else {
        return Err(MALFORMED);
    };
    ranges.push(range);
    // SAFETY: `byte_range` verified non-null, aligned, non-wrapping span for one ContextRecord.
    let c = unsafe { ptr.read() };
    header_ok(c.version, c.size, size_of::<ContextRecord>())?;
    if ![c.origin, c.xaxis, c.yaxis, c.zaxis]
        .iter()
        .flatten()
        .all(|v| v.is_finite())
    {
        return Err(MALFORMED);
    }
    // SAFETY: validated pointer passed through `read_borrowed_text`.
    let unit = unsafe { read_borrowed_text(c.model_unit, c.model_unit_len, ranges)? }.to_owned();
    if unit.is_empty() || c.selection_len > MAX_SELECTION {
        return Err(MALFORMED);
    }
    let Some(sel_range) = byte_range(c.selection, c.selection_len) else {
        return Err(MALFORMED);
    };
    let refs: &[crate::TextRef] = if c.selection_len == 0 {
        &[]
    } else {
        ranges.push(sel_range);
        // SAFETY: `byte_range` validated alignment, non-null, and size bounds.
        unsafe { std::slice::from_raw_parts(c.selection, c.selection_len) }
    };
    let mut selection = Vec::with_capacity(refs.len());
    for r in refs {
        // SAFETY: `r.text` is checked by `read_borrowed_text`.
        let name = unsafe { read_borrowed_text(r.text, r.len, ranges)? };
        if name.is_empty() {
            return Err(MALFORMED);
        }
        selection.push(name.to_owned());
    }
    Ok(OwnedContext {
        cplane: CPlane {
            origin: c.origin,
            x: c.xaxis,
            y: c.yaxis,
            z: c.zaxis,
        },
        unit,
        selection,
    })
}

struct ReplyTarget {
    ptr: *mut ReplyRecord,
    prompt: *mut u8,
    prompt_capacity: usize,
    message: *mut u8,
    message_capacity: usize,
}

unsafe fn prepare_reply_target(
    out: *mut ReplyRecord,
    out_ranges: &mut Vec<(usize, usize)>,
) -> Result<ReplyTarget, i32> {
    let Some(r_out) = byte_range(out.cast_const(), 1) else {
        return Err(MALFORMED);
    };
    out_ranges.push(r_out);
    // SAFETY: `byte_range` verified `out` is non-null, aligned, and valid for one ReplyRecord;
    // we read only the caller-initialized input metadata fields via `addr_of!`.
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
    header_ok(version, size, size_of::<ReplyRecord>())?;
    let Some(r_prompt) = byte_range(prompt.cast_const(), prompt_capacity) else {
        return Err(MALFORMED);
    };
    let Some(r_message) = byte_range(message.cast_const(), message_capacity) else {
        return Err(MALFORMED);
    };
    if prompt_capacity > 0 {
        out_ranges.push(r_prompt);
    }
    if message_capacity > 0 {
        out_ranges.push(r_message);
    }
    Ok(ReplyTarget {
        ptr: out,
        prompt,
        prompt_capacity,
        message,
        message_capacity,
    })
}

unsafe fn deliver_reply(target: &ReplyTarget, reply: &CatenaryReplyV1) -> Result<(), i32> {
    let prompt = reply.prompt.as_bytes();
    let message = reply.message.as_bytes();
    if prompt.len() > target.prompt_capacity || message.len() > target.message_capacity {
        // SAFETY: `target.ptr` was validated and is disjoint from all inputs/buffers;
        // write only the required length fields on CAPACITY.
        unsafe {
            addr_of_mut!((*target.ptr).prompt_len).write(prompt.len());
            addr_of_mut!((*target.ptr).message_len).write(message.len());
        }
        return Err(CAPACITY);
    }
    // SAFETY: capacities checked and all output buffers verified disjoint and aligned.
    unsafe {
        if !prompt.is_empty() {
            ptr::copy_nonoverlapping(prompt.as_ptr(), target.prompt, prompt.len());
        }
        if !message.is_empty() {
            ptr::copy_nonoverlapping(message.as_ptr(), target.message, message.len());
        }
        addr_of_mut!((*target.ptr).prompt_len).write(prompt.len());
        addr_of_mut!((*target.ptr).message_len).write(message.len());
        addr_of_mut!((*target.ptr).request).write(reply.request);
        addr_of_mut!((*target.ptr).document_revision).write(reply.revision);
        addr_of_mut!((*target.ptr).transition).write(reply.transition as u32);
        addr_of_mut!((*target.ptr).flags).write(if reply.clear_selection {
            REPLY_CLEAR_SELECTION
        } else {
            0
        });
        addr_of_mut!((*target.ptr).reserved).write(0);
        match &reply.effect {
            Some(effect) => {
                addr_of_mut!((*target.ptr).effect_kind).write(EFFECT_KIND_CREATE_CATENARY_V1);
                addr_of_mut!((*target.ptr).effect).write(effect.id);
                addr_of_mut!((*target.ptr).effect_revision).write(effect.base_revision);
                addr_of_mut!((*target.ptr).point).write(effect.packet.start);
            }
            None => {
                addr_of_mut!((*target.ptr).effect_kind).write(0);
                addr_of_mut!((*target.ptr).effect).write(0);
                addr_of_mut!((*target.ptr).effect_revision).write(0);
                addr_of_mut!((*target.ptr).point).write([0.0; 3]);
            }
        }
    }
    Ok(())
}

/// Create an offline `Catenary` V1 session behind the family-local ABI.
///
/// # Safety
/// - When valid, `config` must point to a readable, initialized `SessionConfig` (and
///   when `config.context` is non-null, a readable `ContextRecord` and its nested UTF-8
///   spans). Read-only selection name buffers may alias one another.
/// - Null, misaligned, non-zero reserved/version/size mismatches, and input/output overlap
///   checks on `config`, `out`, and buffer metadata run before any output write or nested
///   unchecked dereference, returning `MALFORMED` / `VERSION_MISMATCH` / `UNSUPPORTED`.
/// - When `out` passes header checks, callers must have initialized `out.{version, size,
///   prompt, prompt_capacity, message, message_capacity}` while `out.{request,
///   document_revision, transition, effect_kind, flags, reserved, effect, effect_revision,
///   point, prompt_len, message_len}` and the writable disjoint `prompt`/`message` byte
///   buffers may be uninitialized.
pub unsafe extern "C" fn catenary_v1_session_create(
    config: *const SessionConfig,
    tolerance: f64,
    out: *mut ReplyRecord,
) -> SessionResult {
    let fail = |status| SessionResult {
        status,
        session: SessionHandle::default(),
    };
    let mut in_ranges = Vec::new();
    let mut out_ranges = Vec::new();
    let Some(r_cfg) = byte_range(config, 1) else {
        return fail(MALFORMED);
    };
    in_ranges.push(r_cfg);
    // SAFETY: `r_cfg` validated non-null, aligned, and non-wrapping.
    let cfg = unsafe { config.read() };
    if let Err(status) = header_ok(cfg.version, cfg.size, size_of::<SessionConfig>()) {
        return fail(status);
    }
    if cfg.reserved != 0 {
        return fail(MALFORMED);
    }
    if cfg.command != COMMAND_CATENARY_V1 {
        return fail(UNSUPPORTED);
    }
    // SAFETY: validated inside `read_context`.
    let ctx = match unsafe { read_context(cfg.context, &mut in_ranges) } {
        Ok(ctx) => ctx,
        Err(status) => return fail(status),
    };
    // SAFETY: validated inside `prepare_reply_target`.
    let target = match unsafe { prepare_reply_target(out, &mut out_ranges) } {
        Ok(target) => target,
        Err(status) => return fail(status),
    };
    if !outputs_disjoint(&in_ranges, &out_ranges) {
        return fail(MALFORMED);
    }
    let (session, reply) =
        match CatenarySessionV1::with_tolerance(cfg.document_revision, tolerance, &ctx.view()) {
            Ok(pair) => pair,
            Err(err) => return fail(map_error(err)),
        };
    guarded(fail(FAILED), |registry| {
        let slot = registry
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(registry.slots.len());
        if slot == SESSIONS {
            return fail(LIMIT);
        }
        let Some(after) = registry.next.checked_add(1) else {
            return fail(LIMIT);
        };
        // SAFETY: `target` and its buffers were validated and checked disjoint above.
        if let Err(status) = unsafe { deliver_reply(&target, &reply) } {
            return fail(status);
        }
        let generation = registry.next;
        registry.next = after;
        let entry = Some(CatenaryEntry {
            generation,
            session,
        });
        if let Some(existing) = registry.slots.get_mut(slot) {
            *existing = entry;
        } else {
            registry.slots.push(entry);
        }
        SessionResult {
            status: OK,
            session: encode_catenary_handle(slot, generation),
        }
    })
}

/// Feed one normalized input into a `Catenary` V1 session.
///
/// # Safety
/// - Non-null, aligned `input` / `out` metadata headers are validated before any output
///   write; unaligned, overlapping, or bad-header calls fail before reading unvalidated
///   nested spans or writing outputs.
/// - For valid calls, `input` (and its nested `text` / `context` spans, where selection
///   buffers may alias) must be initialized and readable, and `out` must satisfy the same
///   disjoint initialized-metadata / uninitialized-output contract as
///   [`catenary_v1_session_create`].
pub unsafe extern "C" fn catenary_v1_session_feed(
    session: SessionHandle,
    input: *const InputRecord,
    out: *mut ReplyRecord,
) -> i32 {
    let mut in_ranges = Vec::new();
    let mut out_ranges = Vec::new();
    let Some(r_in) = byte_range(input, 1) else {
        return MALFORMED;
    };
    in_ranges.push(r_in);
    // SAFETY: `r_in` validated non-null, aligned, and non-wrapping.
    let inp = unsafe { input.read() };
    if let Err(status) = header_ok(inp.version, inp.size, size_of::<InputRecord>()) {
        return status;
    }
    if inp.reserved != 0 {
        return MALFORMED;
    }
    let text = match inp.kind {
        INPUT_TEXT | INPUT_TEXT_CURSOR => {
            // SAFETY: `read_borrowed_text` validates pointer, alignment, and length.
            match unsafe { read_borrowed_text(inp.text, inp.text_len, &mut in_ranges) } {
                Ok(t) => Some(t),
                Err(status) => return status,
            }
        }
        _ if !inp.text.is_null() || inp.text_len != 0 => return MALFORMED,
        _ => None,
    };
    if !matches!(inp.kind, INPUT_POINT | INPUT_TEXT_CURSOR) && inp.point != [0.0; 3] {
        return MALFORMED;
    }
    let parsed = match (inp.kind, text) {
        (INPUT_ENTER, _) => Input::Enter,
        (INPUT_CANCEL, _) => Input::Cancel,
        (INPUT_TEXT, Some(t)) => Input::Text(t),
        (INPUT_POINT, _) => Input::Point(inp.point),
        (INPUT_TEXT_CURSOR, Some(t)) => Input::TextWithCursor(t, inp.point),
        _ => return MALFORMED,
    };
    // SAFETY: validated inside `read_context`.
    let ctx = match unsafe { read_context(inp.context, &mut in_ranges) } {
        Ok(ctx) => ctx,
        Err(status) => return status,
    };
    // SAFETY: validated inside `prepare_reply_target`.
    let target = match unsafe { prepare_reply_target(out, &mut out_ranges) } {
        Ok(target) => target,
        Err(status) => return status,
    };
    if !outputs_disjoint(&in_ranges, &out_ranges) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let (next, reply) =
            match entry
                .session
                .feed(inp.request, inp.document_revision, parsed, &ctx.view())
            {
                Ok(pair) => pair,
                Err(err) => return map_error(err),
            };
        // SAFETY: `target` and its buffers were validated and checked disjoint above.
        if let Err(status) = unsafe { deliver_reply(&target, &reply) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Claim a pending `Catenary` effect once and write its summary metadata to `claim`.
///
/// # Safety
/// `claim` must be non-null, aligned, and writable for one `CatenaryClaimV1`.
/// Callers must initialize `claim.{version, size, request, effect, document_revision,
/// reserved}`; the remaining output fields may be uninitialized and are written via
/// `addr_of_mut!`.
pub unsafe extern "C" fn catenary_v1_session_claim(
    session: SessionHandle,
    claim: *mut CatenaryClaimV1,
) -> i32 {
    if byte_range(claim.cast_const(), 1).is_none() {
        return MALFORMED;
    }
    // SAFETY: `claim` is non-null, aligned, and valid for one `CatenaryClaimV1`.
    let (version, size, request, effect, document_revision, reserved) = unsafe {
        (
            addr_of!((*claim).version).read(),
            addr_of!((*claim).size).read(),
            addr_of!((*claim).request).read(),
            addr_of!((*claim).effect).read(),
            addr_of!((*claim).document_revision).read(),
            addr_of!((*claim).reserved).read(),
        )
    };
    if let Err(status) = header_ok(version, size, size_of::<CatenaryClaimV1>()) {
        return status;
    }
    if reserved != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let (next, pending) = match entry.session.claim(request, effect, document_revision) {
            Ok(pair) => pair,
            Err(err) => return map_error(err),
        };
        let header = pending.packet.header();
        entry.session = next;
        // SAFETY: `claim` validated above; write output fields without creating `&mut`.
        unsafe {
            addr_of_mut!((*claim).effect_kind).write(EFFECT_KIND_CREATE_CATENARY_V1);
            addr_of_mut!((*claim).mode).write(header.mode);
            addr_of_mut!((*claim).output).write(header.output);
            addr_of_mut!((*claim).point_count).write(header.point_count);
            addr_of_mut!((*claim).flags).write(header.flags);
            addr_of_mut!((*claim).effect_revision).write(pending.base_revision);
            addr_of_mut!((*claim).tolerance).write(header.tolerance);
            addr_of_mut!((*claim).deviation).write(header.deviation);
            addr_of_mut!((*claim).solved_apex).write(header.solved_apex);
        }
        OK
    })
}

/// Serialize the awaiting effect's typed `Catenary` packet into caller buffers.
///
/// Read-only on session state: retrying after `CAPACITY` does not advance state,
/// allocate twice, or consume the effect.
///
/// # Safety
/// - Non-null, aligned `out` header metadata and pointer/capacity ranges are checked for
///   alignment and disjointness before any write; unaligned or overlapping output buffers
///   return `MALFORMED` untouched.
/// - For valid calls, `out.{version, size, request, effect, reserved, reserved2, header,
///   poles, poles_capacity, knots, knots_capacity, polyline, polyline_capacity}` must be
///   initialized, while `*_len` and the `header`, `poles`, `knots`, and `polyline`
///   backing buffers may be uninitialized and must be writable, aligned, and pairwise
///   disjoint from `out` and one another.
pub unsafe extern "C" fn catenary_v1_session_read_packet(
    session: SessionHandle,
    out: *mut CatenaryPacketBufferV1,
) -> i32 {
    let Some(r_buf) = byte_range(out.cast_const(), 1) else {
        return MALFORMED;
    };
    // SAFETY: `out` is non-null, aligned, and valid; read only caller-initialized input fields.
    let (
        version,
        size,
        request,
        effect,
        reserved,
        reserved2,
        header_ptr,
        poles_ptr,
        poles_cap,
        knots_ptr,
        knots_cap,
        poly_ptr,
        poly_cap,
    ) = unsafe {
        (
            addr_of!((*out).version).read(),
            addr_of!((*out).size).read(),
            addr_of!((*out).request).read(),
            addr_of!((*out).effect).read(),
            addr_of!((*out).reserved).read(),
            addr_of!((*out).reserved2).read(),
            addr_of!((*out).header).read(),
            addr_of!((*out).poles).read(),
            addr_of!((*out).poles_capacity).read(),
            addr_of!((*out).knots).read(),
            addr_of!((*out).knots_capacity).read(),
            addr_of!((*out).polyline).read(),
            addr_of!((*out).polyline_capacity).read(),
        )
    };
    if let Err(status) = header_ok(version, size, size_of::<CatenaryPacketBufferV1>()) {
        return status;
    }
    if reserved != 0 || reserved2 != 0 {
        return MALFORMED;
    }
    let Some(r_header) = byte_range(header_ptr.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(r_poles) = byte_range(poles_ptr.cast_const(), poles_cap) else {
        return MALFORMED;
    };
    let Some(r_knots) = byte_range(knots_ptr.cast_const(), knots_cap) else {
        return MALFORMED;
    };
    let Some(r_poly) = byte_range(poly_ptr.cast_const(), poly_cap) else {
        return MALFORMED;
    };
    if !ensure_disjoint(&[r_buf, r_header, r_poles, r_knots, r_poly]) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let packet = match entry.session.packet(request, effect) {
            Ok(packet) => packet,
            Err(err) => return map_error(err),
        };
        let need_poles = packet.poles.len();
        let need_knots = packet.knots.len();
        let need_poly = packet.polyline_points.len();
        // SAFETY: `out` is validated and disjoint; write lengths on both CAPACITY and OK.
        unsafe {
            addr_of_mut!((*out).poles_len).write(need_poles);
            addr_of_mut!((*out).knots_len).write(need_knots);
            addr_of_mut!((*out).polyline_len).write(need_poly);
        }
        if need_poles > poles_cap || need_knots > knots_cap || need_poly > poly_cap {
            return CAPACITY;
        }
        let header = packet.header();
        // SAFETY: all output spans are validated, aligned, sized, and pairwise disjoint.
        unsafe {
            ptr::write(header_ptr, header);
            if need_poles > 0 {
                ptr::copy_nonoverlapping(packet.poles.as_ptr(), poles_ptr, need_poles);
            }
            if need_knots > 0 {
                ptr::copy_nonoverlapping(packet.knots.as_ptr(), knots_ptr, need_knots);
            }
            if need_poly > 0 {
                ptr::copy_nonoverlapping(packet.polyline_points.as_ptr(), poly_ptr, need_poly);
            }
        }
        OK
    })
}

/// Acknowledge the host outcome (`APPLIED`, `FAILED`, `CANCELLED`) of a pending effect.
///
/// # Safety
/// - `result` and `out` undergo the same pre-write pointer, alignment, header, and
///   disjointness checks as [`catenary_v1_session_feed`].
/// - For valid calls, `result` (and its `text` span when `text_len > 0`) must be
///   initialized and readable, and `out` must satisfy [`catenary_v1_session_create`].
pub unsafe extern "C" fn catenary_v1_session_resolve(
    session: SessionHandle,
    result: *const EffectResult,
    out: *mut ReplyRecord,
) -> i32 {
    let mut in_ranges = Vec::new();
    let mut out_ranges = Vec::new();
    let Some(r_res) = byte_range(result, 1) else {
        return MALFORMED;
    };
    in_ranges.push(r_res);
    // SAFETY: `r_res` validated non-null, aligned, and non-wrapping.
    let res = unsafe { result.read() };
    if let Err(status) = header_ok(res.version, res.size, size_of::<EffectResult>()) {
        return status;
    }
    if res.reserved != 0 {
        return MALFORMED;
    }
    // SAFETY: `read_borrowed_text` validates pointer, alignment, and length.
    let text = match unsafe { read_borrowed_text(res.text, res.text_len, &mut in_ranges) } {
        Ok(t) => t,
        Err(status) => return status,
    };
    let rev = res.document_revision;
    let outcome = match res.outcome {
        OUTCOME_APPLIED => Outcome::Applied {
            revision: rev,
            text,
        },
        OUTCOME_FAILED => Outcome::Failed {
            revision: rev,
            reason: text,
        },
        OUTCOME_CANCELLED if text.is_empty() => Outcome::Cancelled { revision: rev },
        _ => return MALFORMED,
    };
    // SAFETY: validated inside `prepare_reply_target`.
    let target = match unsafe { prepare_reply_target(out, &mut out_ranges) } {
        Ok(target) => target,
        Err(status) => return status,
    };
    if !outputs_disjoint(&in_ranges, &out_ranges) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let (next, reply) = match entry.session.resolve(res.request, res.effect, outcome) {
            Ok(pair) => pair,
            Err(err) => return map_error(err),
        };
        // SAFETY: `target` and its buffers were validated and checked disjoint above.
        if let Err(status) = unsafe { deliver_reply(&target, &reply) } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Validate a raw serialized packet header and its geometry buffers without allocating.
///
/// # Safety
/// `header` must point to one fully initialized `CatenaryPacketHeaderV1`, and non-empty
/// `poles`/`knots`/`polyline` spans must point to initialized elements for their lengths.
pub unsafe extern "C" fn catenary_v1_packet_validate(
    header: *const CatenaryPacketHeaderV1,
    poles: *const [f64; 3],
    poles_len: usize,
    knots: *const f64,
    knots_len: usize,
    polyline: *const [f64; 3],
    polyline_len: usize,
) -> i32 {
    if byte_range(header, 1).is_none()
        || byte_range(poles, poles_len).is_none()
        || byte_range(knots, knots_len).is_none()
        || byte_range(polyline, polyline_len).is_none()
    {
        return MALFORMED;
    }
    // SAFETY: validated non-null, aligned, and bounded spans above.
    let hdr = unsafe { header.read() };
    // SAFETY: validated above; zero-len spans use empty slices.
    let poles_slice = if poles_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(poles, poles_len) }
    };
    let knots_slice = if knots_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(knots, knots_len) }
    };
    let poly_slice = if polyline_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(polyline, polyline_len) }
    };
    match validate_raw_packet_borrowed(&hdr, poles_slice, knots_slice, poly_slice) {
        Ok(_) => OK,
        Err(status) => status,
    }
}

/// Destroy a `Catenary` V1 session in any state.
pub extern "C" fn catenary_v1_session_destroy(session: SessionHandle) -> i32 {
    guarded(FAILED, |registry| {
        if registry.get(session).is_none() {
            return STALE;
        }
        if let Some(slot) =
            decode_catenary_slot(session).and_then(|idx| registry.slots.get_mut(idx))
        {
            *slot = None;
        }
        OK
    })
}

/// Number of live `Catenary` V1 sessions.
pub extern "C" fn catenary_v1_session_count() -> u32 {
    guarded(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}
