//! Curve-only `ExtractControlPolygon` V1 session and typed output packets (#699).
//!
//! Compatibility authority (READ, not modified):
//! - `narwhal3d/commands.py` (`ExtractControlPolygonCmd._curve_points` and curve-only `execute`)
//! - `narwhal3d/bridge.py` (`control_point_count`, `control_point_at`, `_polycurve_table_read`,
//!   `_periodic_wrap`)
//! - Reference command documentation: `commands/extractcontrolpolygon.htm`
//!
//! This module is an offline native foundation deliverable inside `narwhal_command_core`:
//! - Production activation, `CommandId` allocation, catalog `Executor::Native` promotion, and
//!   Python retirement remain deferred until exact SDK curve-writer qualification and host Undo
//!   checks are completed.
//! - Surface-grid and mesh output branches remain explicitly excluded from this curve-only slice.
//! - All computation (curve-control flattening, rational de-weighting, periodic wrap handling,
//!   polycurve joint deduplication, layer selection, and refusal planning) runs in Rust.
//!
//! # MEASURED vs OURS
//!
//! - MEASURED: command name `"ExtractControlPolygon"`, prompt `"Select curves or surfaces:"`,
//!   `StepKind::ObjectsMulti`, `preselect_names = 1`, `cancel_on_empty_set = true`, option
//!   `OutputLayer` (`Current` default, `Input`), degree-1 output polyline per accepted curve,
//!   homogeneous `(X/W, Y/W, Z/W)` de-weighting, periodic `Degree` trailing CV wrap trimming,
//!   polycurve leaf flattening with `POLYCURVE_JOINT_TOLERANCE = 1e-9`, refusal of unsupported
//!   leaf types (e.g. `ArcCurve`) and objects with fewer than 2 control points, and
//!   `"ExtractControlPolygon cancelled"` on empty Enter / Esc.
//! - OURS: family-local `version = 1` size-tagged packet header, wire encoding, `SessionRegistryV1`
//!   handle/revision/claim/resolve contract, `UndoPick` session-local pick rollback,
//!   optional `retained_pick_loop` continuation after `APPLIED`, and bounded resource limits.

use crate::protocol::{
    strip, Arg, CPlane, Context as ProtocolContext, Descriptor, Next, OptionKind, OptionSpec,
    Protocol, StepKind, Value,
};
use crate::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, LIMIT, MALFORMED, MAX_SELECTION, OK,
    OUT_OF_ORDER, REPLY_CLEAR_SELECTION, SESSIONS, STALE, UNSUPPORTED, VERSION_MISMATCH,
};
use std::collections::{HashMap, HashSet};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

/// Schema version required on every V1 packet, descriptor, session record, and wire frame.
pub const SCHEMA_VERSION_V1: u32 = 1;

/// Family discriminator (`"ECP1"` ASCII tag) for ExtractControlPolygon V1 packets.
pub const FAMILY_ID_EXTRACT_CONTROL_POLYGON: u32 = 0x4543_5031;

/// Operation discriminator for curve-only exact control-net extraction.
pub const OP_EXTRACT_CURVE_CONTROL_NET: u32 = 1;

/// Wire packet magic prefix (`"ECP1"`).
pub const PACKET_WIRE_MAGIC_V1: [u8; 4] = *b"ECP1";

/// MEASURED (`narwhal3d/bridge.py::POLYCURVE_JOINT_TOL`): segment endpoints within this
/// distance collapse to a single shared joint vertex.
pub const POLYCURVE_JOINT_TOLERANCE: f64 = 1e-9;

/// OURS bounded limit: maximum number of object records in a single session context/packet.
pub const MAX_OPERANDS_V1: usize = 65_536;

/// OURS bounded limit: maximum raw control points accepted on one curve or segment.
pub const MAX_CONTROL_POINTS_PER_CURVE_V1: usize = 65_536;

/// OURS bounded limit: maximum total vertices emitted across all polylines in one packet.
pub const MAX_TOTAL_VERTICES_V1: usize = 1_048_576;

/// MEASURED (`command_core::engine::MAX_TEXT`): maximum UTF-8 byte length for prompt/message/name.
pub const MAX_TEXT_BYTES_V1: usize = 4_096;

/// OURS bounded limit: maximum serialized packet byte length.
pub const MAX_PACKET_BYTES_V1: usize = 33_554_432;

/// MEASURED (`ExtractControlPolygonCmd.steps`): command prompt text.
pub const PROMPT_SELECT_CURVES_OR_SURFACES: &str = "Select curves or surfaces:";

/// MEASURED (`Command._feed` + `cancel_on_empty_set`): cancellation message.
pub const CANCEL_MESSAGE: &str = "ExtractControlPolygon cancelled";

/// MEASURED (`ExtractControlPolygonCmd.execute`): named refusal when no valid curve exists.
pub const NO_VALID_CURVES_PREFIX: &str =
    "ExtractControlPolygon: nothing to extract -- no valid curves in selection";

/// `SessionConfigV1` flag: keep session open in a retained pick loop after `APPLIED`.
pub const CONFIG_FLAG_RETAINED_PICK_LOOP: u32 = 1;

/// Input kinds accepted by `SessionV1::feed` and `ecp_v1_session_feed`.
pub const INPUT_ENTER: u32 = 1;
pub const INPUT_CANCEL: u32 = 2;
pub const INPUT_TEXT: u32 = 3;
/// OURS: session-local pick undo (removes the most recent uncommitted pick; zero document history).
pub const INPUT_UNDO_PICK: u32 = 8;

/// Transition tags emitted in `ReplyV1` / `ReplyRecordV1`.
pub const TRANSITION_PROMPT: u32 = 1;
pub const TRANSITION_EFFECT: u32 = 2;
pub const TRANSITION_DONE: u32 = 3;
pub const TRANSITION_CANCELLED: u32 = 4;
pub const TRANSITION_FAILED: u32 = 5;

/// Outcome tags accepted by `SessionV1::resolve` / `ecp_v1_session_resolve`.
pub const OUTCOME_APPLIED: u32 = 1;
pub const OUTCOME_FAILED: u32 = 2;
pub const OUTCOME_CANCELLED: u32 = 3;

/// Fixed 16-byte stable object identity (all-zero is invalid).
pub type ObjectIdV1 = [u8; 16];

/// `OutputLayer` command option (`Current` default, or `Input`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum OutputLayerV1 {
    Current = 0,
    Input = 1,
}

impl OutputLayerV1 {
    /// Parses a raw C ABI integer into `OutputLayerV1`.
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Current),
            1 => Some(Self::Input),
            _ => None,
        }
    }

    /// Parses the protocol option text `"Current"` or `"Input"`.
    pub fn from_option_text(text: &str) -> Option<Self> {
        match text {
            "Current" => Some(Self::Current),
            "Input" => Some(Self::Input),
            _ => None,
        }
    }

    /// Canonical option string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Input => "Input",
        }
    }
}

/// Builds and caches the `command_core::protocol::Descriptor` for `ExtractControlPolygon`.
pub fn descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: "ExtractControlPolygon".into(),
            steps: vec![(
                PROMPT_SELECT_CURVES_OR_SURFACES.into(),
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

/// Homogeneous NURBS control point `(x, y, z, w)` where `(x/w, y/w, z/w)` is the Euclidean location.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HomogeneousControlPointV1 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl HomogeneousControlPointV1 {
    /// Constructs an unweighted (`w = 1.0`) control point.
    pub const fn unweighted(point: [f64; 3]) -> Self {
        Self {
            x: point[0],
            y: point[1],
            z: point[2],
            w: 1.0,
        }
    }

    /// Divides out `w`, refusing non-finite values, non-positive weights, or overflow.
    pub fn deweight(self) -> Result<[f64; 3], i32> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.z.is_finite()
            || !self.w.is_finite()
            || self.w <= 0.0
        {
            return Err(MALFORMED);
        }
        let out = [self.x / self.w, self.y / self.w, self.z / self.w];
        if out.iter().all(|v| v.is_finite()) {
            Ok(out)
        } else {
            Err(MALFORMED)
        }
    }
}

/// One segment inside a flattened `PolyCurve`.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveSegmentV1 {
    Nurbs {
        degree: u32,
        is_periodic: bool,
        points: Vec<HomogeneousControlPointV1>,
    },
    Polyline {
        points: Vec<[f64; 3]>,
    },
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    /// Explicitly unsupported leaf segment (e.g. `ArcCurve`), refused by name.
    Unsupported {
        kind: String,
    },
}

/// Authoritative curve/object control data supplied by the host boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveSourceKindV1 {
    Nurbs {
        degree: u32,
        is_periodic: bool,
        points: Vec<HomogeneousControlPointV1>,
    },
    Polyline {
        points: Vec<[f64; 3]>,
    },
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    PolyCurve {
        segments: Vec<CurveSegmentV1>,
    },
    /// Non-curve or excluded object (e.g. Point, Surface, Brep, Mesh), refused by name.
    UnsupportedObject {
        kind: String,
    },
}

/// Authoritative snapshot of one candidate object in the document context.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveInputRecordV1 {
    pub object_id: ObjectIdV1,
    pub object_revision: u64,
    pub name: String,
    pub source_layer: u32,
    pub source: CurveSourceKindV1,
}

impl CurveInputRecordV1 {
    /// Validates structural invariants, text bounds, and numeric finiteness on the record.
    pub fn validate(&self) -> Result<(), i32> {
        if self.object_id == [0u8; 16] {
            return Err(MALFORMED);
        }
        if !valid_text(&self.name) {
            return Err(MALFORMED);
        }
        validate_source_kind(&self.source)
    }
}

/// Context snapshot supplied to `SessionV1::create` / `SessionV1::feed`.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextV1 {
    pub cplane: CPlane,
    pub model_unit: String,
    pub current_layer: u32,
    pub selection: Vec<String>,
    pub objects: Vec<CurveInputRecordV1>,
}

impl Default for ContextV1 {
    fn default() -> Self {
        Self {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters".into(),
            current_layer: 0,
            selection: Vec::new(),
            objects: Vec::new(),
        }
    }
}

impl ContextV1 {
    /// Validates CPlane finiteness, model unit, selection bounds, and object records.
    pub fn validate(&self) -> Result<(), i32> {
        if !cplane_is_finite(&self.cplane) {
            return Err(MALFORMED);
        }
        if !valid_text(&self.model_unit) {
            return Err(MALFORMED);
        }
        if self.selection.len() > MAX_SELECTION || self.objects.len() > MAX_OPERANDS_V1 {
            return Err(LIMIT);
        }
        for name in &self.selection {
            if !valid_text(name) {
                return Err(MALFORMED);
            }
        }
        let mut seen_ids = HashSet::with_capacity(self.objects.len());
        for obj in &self.objects {
            obj.validate()?;
            if !seen_ids.insert(obj.object_id) {
                return Err(MALFORMED);
            }
        }
        Ok(())
    }

    fn find_by_name(&self, name: &str) -> Option<&CurveInputRecordV1> {
        let wanted = name.to_lowercase();
        self.objects
            .iter()
            .find(|obj| obj.name.to_lowercase() == wanted)
    }
}

/// One planned degree-1 control polygon output entry.
#[derive(Clone, Debug, PartialEq)]
pub struct CurvePolygonOutputV1 {
    pub source_object_id: ObjectIdV1,
    pub source_object_revision: u64,
    pub source_name: String,
    pub degree: u32,
    pub vertices: Vec<[f64; 3]>,
    pub output_layer: u32,
    pub source_layer: u32,
}

/// Complete typed output packet produced when a curve-only extraction batch is claimed/read.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractControlPolygonPacketV1 {
    pub schema_version: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub output_layer_mode: OutputLayerV1,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub current_layer: u32,
    pub polylines: Vec<CurvePolygonOutputV1>,
    pub skipped_names: Vec<String>,
}

impl ExtractControlPolygonPacketV1 {
    /// Validates every header, invariant, finite vertex coordinate, and resource bound.
    pub fn validate(&self) -> Result<(), i32> {
        if self.schema_version != SCHEMA_VERSION_V1 {
            return Err(VERSION_MISMATCH);
        }
        if self.family_id != FAMILY_ID_EXTRACT_CONTROL_POLYGON
            || self.op_id != OP_EXTRACT_CURVE_CONTROL_NET
            || self.effect_id == 0
        {
            return Err(MALFORMED);
        }
        if self.polylines.is_empty()
            || self.polylines.len() > MAX_OPERANDS_V1
            || self.skipped_names.len() > MAX_OPERANDS_V1
        {
            return Err(LIMIT);
        }
        let mut total_vertices: usize = 0;
        for poly in &self.polylines {
            let expected_layer = match self.output_layer_mode {
                OutputLayerV1::Current => self.current_layer,
                OutputLayerV1::Input => poly.source_layer,
            };
            if poly.source_object_id == [0u8; 16]
                || poly.degree != 1
                || poly.vertices.len() < 2
                || poly.output_layer != expected_layer
                || !valid_text(&poly.source_name)
            {
                return Err(MALFORMED);
            }
            if poly.vertices.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
                return Err(LIMIT);
            }
            for vertex in &poly.vertices {
                if !vertex.iter().all(|v| v.is_finite()) {
                    return Err(MALFORMED);
                }
            }
            total_vertices = total_vertices
                .checked_add(poly.vertices.len())
                .ok_or(LIMIT)?;
            if total_vertices > MAX_TOTAL_VERTICES_V1 {
                return Err(LIMIT);
            }
        }
        for name in &self.skipped_names {
            if !valid_text(name) {
                return Err(MALFORMED);
            }
        }
        Ok(())
    }

    /// Computes total vertex count across all planned polylines.
    pub fn total_vertices(&self) -> usize {
        self.polylines.iter().map(|p| p.vertices.len()).sum()
    }
}

/// C-ABI-compatible fixed packet header (`version = 1`, `size = 64`, zero implicit padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketHeaderV1 {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub reserved: u32,
    pub output_layer_mode: u32,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub current_layer: u32,
    pub polyline_count: u32,
    pub total_vertex_count: u32,
    pub skipped_count: u32,
}

/// C-ABI-compatible descriptor for one planned degree-1 polyline (`version = 1`, `size = 56`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolylineDescriptorV1 {
    pub version: u32,
    pub size: u32,
    pub source_object_id: ObjectIdV1,
    pub source_object_revision: u64,
    pub degree: u32,
    pub output_layer: u32,
    pub source_layer: u32,
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub reserved: u32,
}

/// C-ABI-compatible session configuration (`version = 1`, `size = 32`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionConfigV1 {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub flags: u32,
    pub reserved: u32,
    pub document_revision: u64,
}

/// Generation-checked session handle (`0` slot is invalid).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SessionHandleV1 {
    pub slot: u32,
    pub generation: u32,
}

/// C-ABI-compatible session creation result.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionResultV1 {
    pub status: i32,
    pub session: SessionHandleV1,
}

/// C-ABI-compatible claim record (`version = 1`, `size = 72`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimRecordV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub family_id: u32,
    pub op_id: u32,
    pub output_layer_mode: u32,
    pub reserved: u32,
    pub effect_revision: u64,
    pub polyline_count: u32,
    pub total_vertex_count: u32,
    pub skipped_count: u32,
    pub current_layer: u32,
}

/// C-ABI-compatible caller-owned buffer descriptor for read-only packet access (`CAPACITY` retry).
#[repr(C)]
pub struct PacketBuffersV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub reserved: u32,
    pub header: *mut PacketHeaderV1,
    pub polylines: *mut PolylineDescriptorV1,
    pub polylines_capacity: usize,
    pub polylines_count: usize,
    pub vertices: *mut [f64; 3],
    pub vertices_capacity: usize,
    pub vertices_count: usize,
    pub skipped_names: *mut u8,
    pub skipped_names_capacity: usize,
    pub skipped_names_len: usize,
}

/// C-ABI-compatible reply record (`version = 1`, `size = 112` on 64-bit).
#[repr(C)]
pub struct ReplyRecordV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub flags: u32,
    pub effect_id: u64,
    pub effect_revision: u64,
    pub reserved: u32,
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub prompt_len: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

/// C-ABI-compatible outcome acknowledgement (`version = 1`, `size = 64` on 64-bit).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutcomeRecordV1 {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub outcome: u32,
    pub created_count: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
}

/// Rust-side input event fed to [`SessionV1::feed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEventV1<'a> {
    Enter,
    Cancel,
    Text(&'a str),
    UndoPick,
}

/// Rust-side effect outcome fed to [`SessionV1::resolve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectOutcomeV1<'a> {
    Applied {
        document_revision: u64,
        created_count: u32,
        summary: &'a str,
    },
    Failed {
        document_revision: u64,
        reason: &'a str,
    },
    Cancelled {
        document_revision: u64,
    },
}

/// Rust-side reply returned by [`SessionV1::create`], [`SessionV1::feed`], and [`SessionV1::resolve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyV1 {
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub flags: u32,
    pub effect_id: u64,
    pub effect_revision: u64,
    pub prompt: String,
    pub message: String,
}

#[derive(Clone, Debug)]
struct PendingEffectV1 {
    request_id: u64,
    effect_id: u64,
    base_revision: u64,
    claimed: bool,
    resolved: bool,
    packet: ExtractControlPolygonPacketV1,
}

#[derive(Clone, Debug)]
enum SessionPhaseV1 {
    Prompting,
    Pending(PendingEffectV1),
    Closed,
}

/// Immutable state machine for one `ExtractControlPolygon` curve-only session.
#[derive(Clone, Debug)]
pub struct SessionV1 {
    retained_pick_loop: bool,
    protocol: Protocol,
    picked_bindings: Vec<(String, Option<(ObjectIdV1, u64)>)>,
    last_request_id: u64,
    last_revision: u64,
    next_effect_id: u64,
    phase: SessionPhaseV1,
}

impl SessionV1 {
    /// Creates a new session. Validates config and context before returning.
    pub fn create(config: &SessionConfigV1, context: &ContextV1) -> Result<(Self, ReplyV1), i32> {
        header_ok(config.version, config.size, size_of::<SessionConfigV1>())?;
        if config.reserved != 0
            || (config.flags & !CONFIG_FLAG_RETAINED_PICK_LOOP) != 0
            || config.family_id != FAMILY_ID_EXTRACT_CONTROL_POLYGON
        {
            return Err(MALFORMED);
        }
        if config.op_id != OP_EXTRACT_CURVE_CONTROL_NET {
            return Err(UNSUPPORTED);
        }
        context.validate()?;

        let mut protocol = Protocol::new(descriptor());
        let p_ctx = to_protocol_context(context);
        let step = protocol.begin(&p_ctx);
        let retained_pick_loop = (config.flags & CONFIG_FLAG_RETAINED_PICK_LOOP) != 0;
        let mut session = Self {
            retained_pick_loop,
            protocol,
            picked_bindings: Vec::new(),
            last_request_id: 0,
            last_revision: config.document_revision,
            next_effect_id: 1,
            phase: SessionPhaseV1::Prompting,
        };
        let reply =
            session.finish_protocol_step(0, config.document_revision, step, context, true)?;
        Ok((session, reply))
    }

    /// Feeds one caller input, returning `(next_session, reply)` without mutating `self` on error.
    pub fn feed(
        &self,
        request_id: u64,
        document_revision: u64,
        event: InputEventV1<'_>,
        context: &ContextV1,
    ) -> Result<(Self, ReplyV1), i32> {
        self.check_input_envelope(request_id, document_revision)?;
        context.validate()?;

        let mut next = self.clone();
        next.last_request_id = request_id;
        next.last_revision = document_revision;

        match event {
            InputEventV1::Cancel => {
                next.phase = SessionPhaseV1::Closed;
                Ok((
                    next,
                    ReplyV1 {
                        request_id,
                        document_revision,
                        transition: TRANSITION_CANCELLED,
                        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                        flags: 0,
                        effect_id: 0,
                        effect_revision: 0,
                        prompt: String::new(),
                        message: CANCEL_MESSAGE.into(),
                    },
                ))
            }
            InputEventV1::UndoPick => {
                if next.picked_bindings.pop().is_none() {
                    let prompt = next.protocol.prompt();
                    return Ok((
                        next,
                        ReplyV1 {
                            request_id,
                            document_revision,
                            transition: TRANSITION_PROMPT,
                            family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                            op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                            flags: 0,
                            effect_id: 0,
                            effect_revision: 0,
                            prompt,
                            message: "Nothing to undo in current pick set".into(),
                        },
                    ));
                }
                next.rebuild_protocol_with_picks(context);
                let prompt = next.protocol.prompt();
                let msg = if next.picked_bindings.is_empty() {
                    "Removed last pick".into()
                } else {
                    format!(
                        "Removed last pick ({} remaining)",
                        next.picked_bindings.len()
                    )
                };
                Ok((
                    next,
                    ReplyV1 {
                        request_id,
                        document_revision,
                        transition: TRANSITION_PROMPT,
                        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                        flags: 0,
                        effect_id: 0,
                        effect_revision: 0,
                        prompt,
                        message: msg,
                    },
                ))
            }
            InputEventV1::Enter => {
                let p_ctx = to_protocol_context(context);
                let step = next.protocol.feed_text("", &p_ctx);
                let reply =
                    next.finish_protocol_step(request_id, document_revision, step, context, false)?;
                Ok((next, reply))
            }
            InputEventV1::Text(raw) => {
                if raw.len() > MAX_TEXT_BYTES_V1 || raw.bytes().any(|b| b == 0) {
                    return Err(MALFORMED);
                }
                let p_ctx = to_protocol_context(context);
                let was_pending_option = next.protocol.has_pending_option();
                let is_option = !was_pending_option && next.protocol.matches_any_option(raw);
                let stripped = strip(raw);
                if !was_pending_option && !is_option && !stripped.is_empty() {
                    if next.picked_bindings.len() >= MAX_OPERANDS_V1 {
                        return Err(LIMIT);
                    }
                    let binding = context
                        .find_by_name(stripped)
                        .map(|r| (r.object_id, r.object_revision));
                    next.picked_bindings.push((stripped.to_owned(), binding));
                }
                let step = next.protocol.feed_text(raw, &p_ctx);
                let reply =
                    next.finish_protocol_step(request_id, document_revision, step, context, false)?;
                Ok((next, reply))
            }
        }
    }

    /// Exclusively claims the pending packet once before document publication.
    pub fn claim(&self, claim: &mut ClaimRecordV1) -> Result<Self, i32> {
        header_ok(claim.version, claim.size, size_of::<ClaimRecordV1>())?;
        if claim.reserved != 0 {
            return Err(MALFORMED);
        }
        let pending = match &self.phase {
            SessionPhaseV1::Closed => return Err(CLOSED),
            SessionPhaseV1::Prompting => return Err(STALE),
            SessionPhaseV1::Pending(pending) => pending,
        };
        if pending.request_id != claim.request_id || pending.effect_id != claim.effect_id {
            return Err(STALE);
        }
        if pending.claimed || pending.resolved {
            return Err(DUPLICATE);
        }
        if claim.document_revision != pending.base_revision {
            return Err(STALE);
        }

        let header = build_header(&pending.packet);
        claim.family_id = header.family_id;
        claim.op_id = header.op_id;
        claim.output_layer_mode = header.output_layer_mode;
        claim.reserved = 0;
        claim.effect_revision = pending.base_revision;
        claim.polyline_count = header.polyline_count;
        claim.total_vertex_count = header.total_vertex_count;
        claim.skipped_count = header.skipped_count;
        claim.current_layer = header.current_layer;

        let mut next = self.clone();
        if let SessionPhaseV1::Pending(ref mut p) = next.phase {
            p.claimed = true;
        }
        Ok(next)
    }

    /// Returns a cloned copy of the pending packet without mutating session state.
    pub fn pending_packet(
        &self,
        request_id: u64,
        effect_id: u64,
    ) -> Result<&ExtractControlPolygonPacketV1, i32> {
        let pending = match &self.phase {
            SessionPhaseV1::Closed => return Err(CLOSED),
            SessionPhaseV1::Prompting => return Err(STALE),
            SessionPhaseV1::Pending(pending) => pending,
        };
        if pending.request_id != request_id || pending.effect_id != effect_id {
            return Err(STALE);
        }
        if pending.resolved {
            return Err(DUPLICATE);
        }
        Ok(&pending.packet)
    }

    /// Resolves the pending effect with `APPLIED`, `FAILED`, or `CANCELLED`.
    pub fn resolve(&self, outcome: EffectOutcomeV1<'_>) -> Result<(Self, ReplyV1), i32> {
        let pending = match &self.phase {
            SessionPhaseV1::Closed => return Err(CLOSED),
            SessionPhaseV1::Prompting => return Err(STALE),
            SessionPhaseV1::Pending(pending) => pending,
        };
        if pending.resolved {
            return Err(DUPLICATE);
        }

        let mut next = self.clone();
        match outcome {
            EffectOutcomeV1::Applied {
                document_revision,
                created_count,
                summary,
            } => {
                if !valid_outcome_text(summary) {
                    return Err(MALFORMED);
                }
                if usize::from(created_count > 0) == 1 && document_revision <= pending.base_revision
                {
                    return Err(STALE);
                }
                if created_count as usize != pending.packet.polylines.len() {
                    return Err(MALFORMED);
                }
                next.last_revision = document_revision;
                let msg =
                    format_applied_message(created_count, &pending.packet.skipped_names, summary);
                if next.retained_pick_loop {
                    next.reset_for_next_pick_loop();
                    return Ok((
                        next.clone(),
                        ReplyV1 {
                            request_id: pending.request_id,
                            document_revision,
                            transition: TRANSITION_PROMPT,
                            family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                            op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                            flags: REPLY_CLEAR_SELECTION,
                            effect_id: 0,
                            effect_revision: 0,
                            prompt: next.protocol.prompt(),
                            message: msg,
                        },
                    ));
                }
                next.phase = SessionPhaseV1::Closed;
                Ok((
                    next,
                    ReplyV1 {
                        request_id: pending.request_id,
                        document_revision,
                        transition: TRANSITION_DONE,
                        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                        flags: 0,
                        effect_id: 0,
                        effect_revision: 0,
                        prompt: String::new(),
                        message: msg,
                    },
                ))
            }
            EffectOutcomeV1::Failed {
                document_revision,
                reason,
            } => {
                if !valid_outcome_text(reason) || document_revision != pending.base_revision {
                    return Err(MALFORMED);
                }
                next.phase = SessionPhaseV1::Closed;
                let message = bound_text_utf8(if reason.is_empty() {
                    "Error: the document refused the change".into()
                } else {
                    format!("Error: {reason}")
                });
                Ok((
                    next,
                    ReplyV1 {
                        request_id: pending.request_id,
                        document_revision,
                        transition: TRANSITION_FAILED,
                        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                        flags: 0,
                        effect_id: 0,
                        effect_revision: 0,
                        prompt: String::new(),
                        message,
                    },
                ))
            }
            EffectOutcomeV1::Cancelled { document_revision } => {
                if document_revision != pending.base_revision {
                    return Err(MALFORMED);
                }
                next.phase = SessionPhaseV1::Closed;
                Ok((
                    next,
                    ReplyV1 {
                        request_id: pending.request_id,
                        document_revision,
                        transition: TRANSITION_CANCELLED,
                        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                        flags: 0,
                        effect_id: 0,
                        effect_revision: 0,
                        prompt: String::new(),
                        message: CANCEL_MESSAGE.into(),
                    },
                ))
            }
        }
    }

    /// True once the session reached `Done`, `Cancelled`, or `Failed`.
    pub fn is_closed(&self) -> bool {
        matches!(self.phase, SessionPhaseV1::Closed)
    }

    /// Current `OutputLayer` option value.
    pub fn output_layer(&self) -> OutputLayerV1 {
        match self.protocol.option_value("OutputLayer") {
            Some(Value::Text(t)) => {
                OutputLayerV1::from_option_text(t).unwrap_or(OutputLayerV1::Current)
            }
            _ => OutputLayerV1::Current,
        }
    }

    /// Current prompt text.
    pub fn prompt(&self) -> String {
        self.protocol.prompt()
    }

    fn check_input_envelope(&self, request_id: u64, document_revision: u64) -> Result<(), i32> {
        if request_id == 0 {
            return Err(MALFORMED);
        }
        if matches!(self.phase, SessionPhaseV1::Closed) {
            return Err(CLOSED);
        }
        if matches!(self.phase, SessionPhaseV1::Pending(_)) {
            return Err(BUSY);
        }
        if request_id == self.last_request_id {
            return Err(DUPLICATE);
        }
        if request_id < self.last_request_id {
            return Err(OUT_OF_ORDER);
        }
        if document_revision < self.last_revision {
            return Err(STALE);
        }
        Ok(())
    }

    fn rebuild_protocol_with_picks(&mut self, context: &ContextV1) {
        let was_pending_option = self.protocol.has_pending_option();
        let layer_choice = self.output_layer().as_str().to_owned();
        let mut rebuilt = Protocol::new(descriptor());
        rebuilt.set_option_value("OutputLayer", Value::Text(layer_choice));
        let p_ctx = to_protocol_context(context);
        let empty_ctx = ProtocolContext {
            cplane: p_ctx.cplane,
            model_unit: p_ctx.model_unit,
            selection: &[],
        };
        let _ = rebuilt.begin(&empty_ctx);
        for (name, _) in &self.picked_bindings {
            let _ = rebuilt.feed_text(name, &empty_ctx);
        }
        if was_pending_option {
            let _ = rebuilt.feed_text("OutputLayer", &empty_ctx);
        }
        self.protocol = rebuilt;
    }

    fn reset_for_next_pick_loop(&mut self) {
        let layer_choice = self.output_layer().as_str().to_owned();
        let mut rebuilt = Protocol::new(descriptor());
        rebuilt.set_option_value("OutputLayer", Value::Text(layer_choice));
        self.protocol = rebuilt;
        self.picked_bindings.clear();
        self.phase = SessionPhaseV1::Prompting;
    }

    fn finish_protocol_step(
        &mut self,
        request_id: u64,
        document_revision: u64,
        step: crate::protocol::Step,
        context: &ContextV1,
        from_begin: bool,
    ) -> Result<ReplyV1, i32> {
        let flags = if step.clear_selection {
            REPLY_CLEAR_SELECTION
        } else {
            0
        };
        match step.next {
            Next::Continue => Ok(ReplyV1 {
                request_id,
                document_revision,
                transition: TRANSITION_PROMPT,
                family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                flags,
                effect_id: 0,
                effect_revision: 0,
                prompt: self.protocol.prompt(),
                message: bound_text_utf8(step.message.unwrap_or_default()),
            }),
            Next::Finish | Next::Done => {
                self.phase = SessionPhaseV1::Closed;
                Ok(ReplyV1 {
                    request_id,
                    document_revision,
                    transition: TRANSITION_CANCELLED,
                    family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                    op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                    flags,
                    effect_id: 0,
                    effect_revision: 0,
                    prompt: String::new(),
                    message: bound_text_utf8(step.message.unwrap_or_else(|| CANCEL_MESSAGE.into())),
                })
            }
            Next::Execute => {
                let names = match self.protocol.args.first() {
                    Some(Arg::Names(names)) => names.as_slice(),
                    _ => &[],
                };
                let bindings: Vec<Option<(ObjectIdV1, u64)>> = if self.picked_bindings.is_empty() {
                    vec![None; names.len()]
                } else {
                    self.picked_bindings.iter().map(|(_, b)| *b).collect()
                };
                match build_curve_packet_with_bindings(
                    names,
                    &bindings,
                    context,
                    self.output_layer(),
                    document_revision,
                    request_id,
                    self.next_effect_id,
                ) {
                    Ok(packet) => {
                        let effect_id = self.next_effect_id;
                        self.next_effect_id = self.next_effect_id.saturating_add(1);
                        self.phase = SessionPhaseV1::Pending(PendingEffectV1 {
                            request_id,
                            effect_id,
                            base_revision: document_revision,
                            claimed: false,
                            resolved: false,
                            packet,
                        });
                        Ok(ReplyV1 {
                            request_id,
                            document_revision,
                            transition: TRANSITION_EFFECT,
                            family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                            op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                            flags,
                            effect_id,
                            effect_revision: document_revision,
                            prompt: String::new(),
                            message: String::new(),
                        })
                    }
                    Err(PacketBuildError::MissingOrStale(msg)) if !from_begin => {
                        self.reset_for_next_pick_loop();
                        Ok(ReplyV1 {
                            request_id,
                            document_revision,
                            transition: TRANSITION_PROMPT,
                            family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                            op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                            flags: flags | REPLY_CLEAR_SELECTION,
                            effect_id: 0,
                            effect_revision: 0,
                            prompt: self.protocol.prompt(),
                            message: bound_text_utf8(msg),
                        })
                    }
                    Err(
                        PacketBuildError::MissingOrStale(msg) | PacketBuildError::Terminal(msg),
                    ) => {
                        self.phase = SessionPhaseV1::Closed;
                        Ok(ReplyV1 {
                            request_id,
                            document_revision,
                            transition: TRANSITION_CANCELLED,
                            family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
                            op_id: OP_EXTRACT_CURVE_CONTROL_NET,
                            flags,
                            effect_id: 0,
                            effect_revision: 0,
                            prompt: String::new(),
                            message: bound_text_utf8(msg),
                        })
                    }
                }
            }
        }
    }
}

enum PacketBuildError {
    MissingOrStale(String),
    Terminal(String),
}

/// Evaluates curve-only control polygon extraction over `names` against `context`.
///
/// Refuses missing objects, empty/insufficient control sets, or non-curve/unsupported selections
/// by name without producing a packet.
pub fn build_curve_packet(
    names: &[String],
    context: &ContextV1,
    output_layer_mode: OutputLayerV1,
    document_revision: u64,
    request_id: u64,
    effect_id: u64,
) -> Result<ExtractControlPolygonPacketV1, String> {
    let bindings = vec![None; names.len()];
    build_curve_packet_with_bindings(
        names,
        &bindings,
        context,
        output_layer_mode,
        document_revision,
        request_id,
        effect_id,
    )
    .map_err(|e| match e {
        PacketBuildError::MissingOrStale(m) | PacketBuildError::Terminal(m) => m,
    })
}

fn build_curve_packet_with_bindings(
    names: &[String],
    bindings: &[Option<(ObjectIdV1, u64)>],
    context: &ContextV1,
    output_layer_mode: OutputLayerV1,
    document_revision: u64,
    request_id: u64,
    effect_id: u64,
) -> Result<ExtractControlPolygonPacketV1, PacketBuildError> {
    if names.is_empty() {
        return Err(PacketBuildError::Terminal(CANCEL_MESSAGE.into()));
    }
    if names.len() > MAX_OPERANDS_V1 {
        return Err(PacketBuildError::Terminal(format!(
            "ExtractControlPolygon: selection exceeds limit of {MAX_OPERANDS_V1} objects"
        )));
    }

    let mut by_lower_name: HashMap<String, &CurveInputRecordV1> =
        HashMap::with_capacity(context.objects.len());
    for obj in &context.objects {
        by_lower_name.entry(obj.name.to_lowercase()).or_insert(obj);
    }

    let mut polylines = Vec::new();
    let mut skipped_names = Vec::new();
    let mut skipped_details = Vec::new();
    let mut total_vertices: usize = 0;

    for (idx, name) in names.iter().enumerate() {
        let key = name.to_lowercase();
        let Some(record) = by_lower_name.get(&key).copied() else {
            return Err(PacketBuildError::MissingOrStale(format!(
                "No object named {name:?}"
            )));
        };
        if let Some(Some((bound_id, bound_rev))) = bindings.get(idx) {
            if record.object_id != *bound_id || record.object_revision != *bound_rev {
                return Err(PacketBuildError::MissingOrStale(format!(
                    "ExtractControlPolygon: {name:?} changed or was replaced since it was picked"
                )));
            }
        }
        match extract_curve_control_polygon(record, context.current_layer, output_layer_mode) {
            Ok(poly) => {
                let next_total = total_vertices
                    .checked_add(poly.vertices.len())
                    .filter(|&sum| sum <= MAX_TOTAL_VERTICES_V1)
                    .ok_or_else(|| {
                        PacketBuildError::Terminal(format!(
                            "ExtractControlPolygon: vertex count exceeds limit of {MAX_TOTAL_VERTICES_V1}"
                        ))
                    })?;
                total_vertices = next_total;
                polylines.push(poly);
            }
            Err(reason) => {
                skipped_names.push(record.name.clone());
                skipped_details.push(format!("{} ({})", record.name, reason));
            }
        }
    }

    if polylines.is_empty() {
        return Err(PacketBuildError::Terminal(format!(
            "{NO_VALID_CURVES_PREFIX}: {}",
            skipped_details.join(", ")
        )));
    }

    let packet = ExtractControlPolygonPacketV1 {
        schema_version: SCHEMA_VERSION_V1,
        family_id: FAMILY_ID_EXTRACT_CONTROL_POLYGON,
        op_id: OP_EXTRACT_CURVE_CONTROL_NET,
        output_layer_mode,
        document_revision,
        request_id,
        effect_id,
        current_layer: context.current_layer,
        polylines,
        skipped_names,
    };
    encoded_packet_size(&packet).map_err(|code| {
        PacketBuildError::Terminal(format!(
            "ExtractControlPolygon: packet exceeds V1 limits (status {code})"
        ))
    })?;
    Ok(packet)
}

/// Extracts one degree-1 control polygon from an authoritative [`CurveInputRecordV1`].
pub fn extract_curve_control_polygon(
    record: &CurveInputRecordV1,
    current_layer: u32,
    output_layer_mode: OutputLayerV1,
) -> Result<CurvePolygonOutputV1, String> {
    let vertices = extract_curve_vertices(&record.source)?;
    if vertices.len() < 2 {
        return Err("fewer than 2 control points".into());
    }
    if vertices.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
        return Err(format!(
            "exceeds maximum {MAX_CONTROL_POINTS_PER_CURVE_V1} control points"
        ));
    }
    let output_layer = match output_layer_mode {
        OutputLayerV1::Current => current_layer,
        OutputLayerV1::Input => record.source_layer,
    };
    Ok(CurvePolygonOutputV1 {
        source_object_id: record.object_id,
        source_object_revision: record.object_revision,
        source_name: record.name.clone(),
        degree: 1,
        vertices,
        output_layer,
        source_layer: record.source_layer,
    })
}

fn extract_curve_vertices(source: &CurveSourceKindV1) -> Result<Vec<[f64; 3]>, String> {
    match source {
        CurveSourceKindV1::Nurbs {
            degree,
            is_periodic,
            points,
        } => extract_nurbs_vertices(*degree, *is_periodic, points),
        CurveSourceKindV1::Polyline { points } => extract_polyline_vertices(points),
        CurveSourceKindV1::Line { start, end } => {
            if !point_is_finite(*start) || !point_is_finite(*end) {
                return Err("non-finite line endpoint".into());
            }
            Ok(vec![*start, *end])
        }
        CurveSourceKindV1::PolyCurve { segments } => extract_polycurve_vertices(segments),
        CurveSourceKindV1::UnsupportedObject { kind } => {
            Err(format!("unsupported object kind {kind}"))
        }
    }
}

fn extract_nurbs_vertices(
    degree: u32,
    is_periodic: bool,
    points: &[HomogeneousControlPointV1],
) -> Result<Vec<[f64; 3]>, String> {
    if degree == 0 {
        return Err("NURBS degree must be at least 1".into());
    }
    if points.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
        return Err(format!(
            "exceeds maximum {MAX_CONTROL_POINTS_PER_CURVE_V1} control points"
        ));
    }
    let wrapped = if is_periodic { degree as usize } else { 0 };
    let Some(distinct_len) = points.len().checked_sub(wrapped) else {
        return Err("periodic NURBS curve has fewer CVs than wrap degree".into());
    };
    if distinct_len < 2 {
        return Err("fewer than 2 distinct control points".into());
    }
    let mut out = Vec::with_capacity(distinct_len);
    for cp in points.iter().take(distinct_len) {
        let pt = cp
            .deweight()
            .map_err(|_| String::from("invalid or non-finite NURBS control point/weight"))?;
        out.push(pt);
    }
    Ok(out)
}

fn extract_polyline_vertices(points: &[[f64; 3]]) -> Result<Vec<[f64; 3]>, String> {
    if points.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
        return Err(format!(
            "exceeds maximum {MAX_CONTROL_POINTS_PER_CURVE_V1} control points"
        ));
    }
    if points.len() < 2 {
        return Err("fewer than 2 polyline points".into());
    }
    if !points.iter().all(|p| point_is_finite(*p)) {
        return Err("non-finite polyline vertex".into());
    }
    Ok(points.to_vec())
}

fn extract_polycurve_vertices(segments: &[CurveSegmentV1]) -> Result<Vec<[f64; 3]>, String> {
    if segments.is_empty() {
        return Err("empty polycurve".into());
    }
    if segments.len() > MAX_OPERANDS_V1 {
        return Err("polycurve segment count exceeds limit".into());
    }
    let mut vertices: Vec<[f64; 3]> = Vec::new();
    let total_segments = segments.len();
    for (seg_idx, seg) in segments.iter().enumerate() {
        let leaf_pts = match seg {
            CurveSegmentV1::Nurbs {
                degree,
                is_periodic,
                points,
            } => extract_nurbs_vertices(*degree, *is_periodic, points)?,
            CurveSegmentV1::Polyline { points } => extract_polyline_vertices(points)?,
            CurveSegmentV1::Line { start, end } => {
                if !point_is_finite(*start) || !point_is_finite(*end) {
                    return Err("non-finite line segment endpoint".into());
                }
                vec![*start, *end]
            }
            CurveSegmentV1::Unsupported { kind } => {
                return Err(format!("unsupported polycurve segment {kind}"));
            }
        };
        let leaf_len = leaf_pts.len();
        let is_last_seg = seg_idx + 1 == total_segments;
        for (idx, pt) in leaf_pts.into_iter().enumerate() {
            if idx == 0 {
                if let Some(&prev) = vertices.last() {
                    if dist_3d(prev, pt) <= POLYCURVE_JOINT_TOLERANCE {
                        continue;
                    }
                }
            }
            let is_closing_seam = is_last_seg
                && idx + 1 == leaf_len
                && vertices
                    .first()
                    .is_some_and(|&first| dist_3d(first, pt) <= POLYCURVE_JOINT_TOLERANCE);
            if is_closing_seam && vertices.len() > 1 {
                continue;
            }
            if vertices.len() >= MAX_CONTROL_POINTS_PER_CURVE_V1 {
                return Err(format!(
                    "polycurve exceeds maximum {MAX_CONTROL_POINTS_PER_CURVE_V1} control points"
                ));
            }
            vertices.push(pt);
        }
    }
    if vertices.len() < 2 {
        return Err("polycurve collapsed to fewer than 2 distinct control points".into());
    }
    Ok(vertices)
}

/// Builds the C-ABI-compatible [`PacketHeaderV1`] for a validated packet.
pub fn build_header(packet: &ExtractControlPolygonPacketV1) -> PacketHeaderV1 {
    PacketHeaderV1 {
        version: packet.schema_version,
        size: size_of::<PacketHeaderV1>() as u32,
        family_id: packet.family_id,
        op_id: packet.op_id,
        reserved: 0,
        output_layer_mode: packet.output_layer_mode as u32,
        document_revision: packet.document_revision,
        request_id: packet.request_id,
        effect_id: packet.effect_id,
        current_layer: packet.current_layer,
        polyline_count: packet.polylines.len() as u32,
        total_vertex_count: packet.total_vertices() as u32,
        skipped_count: packet.skipped_names.len() as u32,
    }
}

/// Computes the exact serialized byte length of a validated packet.
pub fn encoded_packet_size(packet: &ExtractControlPolygonPacketV1) -> Result<usize, i32> {
    packet.validate()?;
    // 4-byte magic + 64-byte header + N * 56-byte descriptors + V * 24-byte coords + skipped table
    let mut size: usize = 4usize
        .checked_add(size_of::<PacketHeaderV1>())
        .ok_or(LIMIT)?;
    let desc_bytes = packet
        .polylines
        .len()
        .checked_mul(size_of::<PolylineDescriptorV1>())
        .ok_or(LIMIT)?;
    let vert_bytes = packet.total_vertices().checked_mul(24).ok_or(LIMIT)?;
    size = size
        .checked_add(desc_bytes)
        .and_then(|s| s.checked_add(vert_bytes))
        .ok_or(LIMIT)?;
    for name in &packet.skipped_names {
        size = size
            .checked_add(4)
            .and_then(|s| s.checked_add(name.len()))
            .ok_or(LIMIT)?;
    }
    if size > MAX_PACKET_BYTES_V1 {
        return Err(LIMIT);
    }
    Ok(size)
}

/// Encodes `packet` into `out_buf` with strict capacity negotiation.
///
/// On `CAPACITY`, returns `Err((CAPACITY, required_bytes))` without writing to `out_buf`.
pub fn encode_packet_into(
    packet: &ExtractControlPolygonPacketV1,
    out_buf: &mut [u8],
) -> Result<usize, (i32, usize)> {
    let required = encoded_packet_size(packet).map_err(|code| (code, 0))?;
    if out_buf.len() < required {
        return Err((CAPACITY, required));
    }

    let mut cursor = 0usize;
    let mut push_bytes = |bytes: &[u8]| -> Result<(), (i32, usize)> {
        let end = cursor.checked_add(bytes.len()).ok_or((LIMIT, required))?;
        let dst = out_buf.get_mut(cursor..end).ok_or((CAPACITY, required))?;
        dst.copy_from_slice(bytes);
        cursor = end;
        Ok(())
    };

    push_bytes(&PACKET_WIRE_MAGIC_V1)?;
    let header = build_header(packet);
    push_bytes(&header.version.to_le_bytes())?;
    push_bytes(&header.size.to_le_bytes())?;
    push_bytes(&header.family_id.to_le_bytes())?;
    push_bytes(&header.op_id.to_le_bytes())?;
    push_bytes(&header.reserved.to_le_bytes())?;
    push_bytes(&header.output_layer_mode.to_le_bytes())?;
    push_bytes(&header.document_revision.to_le_bytes())?;
    push_bytes(&header.request_id.to_le_bytes())?;
    push_bytes(&header.effect_id.to_le_bytes())?;
    push_bytes(&header.current_layer.to_le_bytes())?;
    push_bytes(&header.polyline_count.to_le_bytes())?;
    push_bytes(&header.total_vertex_count.to_le_bytes())?;
    push_bytes(&header.skipped_count.to_le_bytes())?;

    let mut vertex_offset = 0u32;
    for poly in &packet.polylines {
        let v_count = poly.vertices.len() as u32;
        push_bytes(&SCHEMA_VERSION_V1.to_le_bytes())?;
        push_bytes(&(size_of::<PolylineDescriptorV1>() as u32).to_le_bytes())?;
        push_bytes(&poly.source_object_id)?;
        push_bytes(&poly.source_object_revision.to_le_bytes())?;
        push_bytes(&poly.degree.to_le_bytes())?;
        push_bytes(&poly.output_layer.to_le_bytes())?;
        push_bytes(&poly.source_layer.to_le_bytes())?;
        push_bytes(&vertex_offset.to_le_bytes())?;
        push_bytes(&v_count.to_le_bytes())?;
        push_bytes(&0u32.to_le_bytes())?;
        vertex_offset = vertex_offset
            .checked_add(v_count)
            .ok_or((LIMIT, required))?;
    }

    for poly in &packet.polylines {
        for v in &poly.vertices {
            push_bytes(&v[0].to_le_bytes())?;
            push_bytes(&v[1].to_le_bytes())?;
            push_bytes(&v[2].to_le_bytes())?;
        }
    }

    for name in &packet.skipped_names {
        push_bytes(&(name.len() as u32).to_le_bytes())?;
        push_bytes(name.as_bytes())?;
    }

    Ok(cursor)
}

/// Decodes and validates a serialized wire packet, rejecting version, size, reserved bits,
/// non-finite coordinates, or malformed bounds.
pub fn decode_packet(bytes: &[u8]) -> Result<ExtractControlPolygonPacketV1, i32> {
    if bytes.len() > MAX_PACKET_BYTES_V1 {
        return Err(LIMIT);
    }
    let mut cursor = 0usize;
    let take = |cursor: &mut usize, len: usize| -> Result<&[u8], i32> {
        let end = cursor.checked_add(len).ok_or(MALFORMED)?;
        let slice = bytes.get(*cursor..end).ok_or(MALFORMED)?;
        *cursor = end;
        Ok(slice)
    };
    let read_u32 = |cursor: &mut usize| -> Result<u32, i32> {
        let slice = take(cursor, 4)?;
        let arr: [u8; 4] = slice.try_into().map_err(|_| MALFORMED)?;
        Ok(u32::from_le_bytes(arr))
    };
    let read_u64 = |cursor: &mut usize| -> Result<u64, i32> {
        let slice = take(cursor, 8)?;
        let arr: [u8; 8] = slice.try_into().map_err(|_| MALFORMED)?;
        Ok(u64::from_le_bytes(arr))
    };
    let read_f64 = |cursor: &mut usize| -> Result<f64, i32> {
        let slice = take(cursor, 8)?;
        let arr: [u8; 8] = slice.try_into().map_err(|_| MALFORMED)?;
        let val = f64::from_le_bytes(arr);
        if val.is_finite() {
            Ok(val)
        } else {
            Err(MALFORMED)
        }
    };

    let magic = take(&mut cursor, 4)?;
    if magic != PACKET_WIRE_MAGIC_V1 {
        return Err(MALFORMED);
    }
    let version = read_u32(&mut cursor)?;
    if version != SCHEMA_VERSION_V1 {
        return Err(VERSION_MISMATCH);
    }
    let header_size = read_u32(&mut cursor)?;
    if header_size as usize != size_of::<PacketHeaderV1>() {
        return Err(MALFORMED);
    }
    let family_id = read_u32(&mut cursor)?;
    let op_id = read_u32(&mut cursor)?;
    let reserved = read_u32(&mut cursor)?;
    let output_layer_raw = read_u32(&mut cursor)?;
    let document_revision = read_u64(&mut cursor)?;
    let request_id = read_u64(&mut cursor)?;
    let effect_id = read_u64(&mut cursor)?;
    let current_layer = read_u32(&mut cursor)?;
    let polyline_count = read_u32(&mut cursor)?;
    let total_vertex_count = read_u32(&mut cursor)?;
    let skipped_count = read_u32(&mut cursor)?;

    if reserved != 0
        || family_id != FAMILY_ID_EXTRACT_CONTROL_POLYGON
        || op_id != OP_EXTRACT_CURVE_CONTROL_NET
        || effect_id == 0
    {
        return Err(MALFORMED);
    }
    let Some(output_layer_mode) = OutputLayerV1::from_raw(output_layer_raw) else {
        return Err(MALFORMED);
    };
    if polyline_count == 0
        || polyline_count as usize > MAX_OPERANDS_V1
        || skipped_count as usize > MAX_OPERANDS_V1
        || total_vertex_count as usize > MAX_TOTAL_VERTICES_V1
    {
        return Err(LIMIT);
    }

    let mut descriptors = Vec::with_capacity(polyline_count as usize);
    let mut expected_offset = 0u32;
    for _ in 0..polyline_count {
        let desc_ver = read_u32(&mut cursor)?;
        if desc_ver != SCHEMA_VERSION_V1 {
            return Err(VERSION_MISMATCH);
        }
        let desc_size = read_u32(&mut cursor)?;
        if desc_size as usize != size_of::<PolylineDescriptorV1>() {
            return Err(MALFORMED);
        }
        let id_slice = take(&mut cursor, 16)?;
        let source_object_id: [u8; 16] = id_slice.try_into().map_err(|_| MALFORMED)?;
        let source_object_revision = read_u64(&mut cursor)?;
        let degree = read_u32(&mut cursor)?;
        let output_layer = read_u32(&mut cursor)?;
        let source_layer = read_u32(&mut cursor)?;
        let vertex_offset = read_u32(&mut cursor)?;
        let vertex_count = read_u32(&mut cursor)?;
        let desc_reserved = read_u32(&mut cursor)?;
        if desc_reserved != 0
            || source_object_id == [0u8; 16]
            || degree != 1
            || vertex_count < 2
            || vertex_offset != expected_offset
        {
            return Err(MALFORMED);
        }
        expected_offset = expected_offset.checked_add(vertex_count).ok_or(LIMIT)?;
        descriptors.push(PolylineDescriptorV1 {
            version: desc_ver,
            size: desc_size,
            source_object_id,
            source_object_revision,
            degree,
            output_layer,
            source_layer,
            vertex_offset,
            vertex_count,
            reserved: 0,
        });
    }
    if expected_offset != total_vertex_count {
        return Err(MALFORMED);
    }

    let mut flat_vertices = Vec::with_capacity(total_vertex_count as usize);
    for _ in 0..total_vertex_count {
        let x = read_f64(&mut cursor)?;
        let y = read_f64(&mut cursor)?;
        let z = read_f64(&mut cursor)?;
        flat_vertices.push([x, y, z]);
    }

    let mut polylines = Vec::with_capacity(descriptors.len());
    for desc in descriptors {
        let start = desc.vertex_offset as usize;
        let end = start.checked_add(desc.vertex_count as usize).ok_or(LIMIT)?;
        let slice = flat_vertices.get(start..end).ok_or(MALFORMED)?;
        polylines.push(CurvePolygonOutputV1 {
            source_object_id: desc.source_object_id,
            source_object_revision: desc.source_object_revision,
            // Wire packet does not store object display names for emitted polylines (identity is object_id).
            source_name: format!("curve_{}", desc.vertex_offset),
            degree: desc.degree,
            vertices: slice.to_vec(),
            output_layer: desc.output_layer,
            source_layer: desc.source_layer,
        });
    }

    let mut skipped_names = Vec::with_capacity(skipped_count as usize);
    for _ in 0..skipped_count {
        let name_len = read_u32(&mut cursor)? as usize;
        if name_len == 0 || name_len > MAX_TEXT_BYTES_V1 {
            return Err(MALFORMED);
        }
        let raw_name = take(&mut cursor, name_len)?;
        let text = std::str::from_utf8(raw_name).map_err(|_| MALFORMED)?;
        if !valid_text(text) {
            return Err(MALFORMED);
        }
        skipped_names.push(text.to_owned());
    }

    if cursor != bytes.len() {
        return Err(MALFORMED);
    }

    let packet = ExtractControlPolygonPacketV1 {
        schema_version: version,
        family_id,
        op_id,
        output_layer_mode,
        document_revision,
        request_id,
        effect_id,
        current_layer,
        polylines,
        skipped_names,
    };
    packet.validate()?;
    Ok(packet)
}

#[derive(Clone, Debug)]
struct SlotEntryV1 {
    generation: u32,
    session: SessionV1,
}

/// Generation-checked bounded session registry (`SESSIONS = 64`).
///
/// Mirrors `command_core::lib::Registry` without introducing a process-global `Mutex`.
#[derive(Debug, Default)]
pub struct SessionRegistryV1 {
    slots: Vec<Option<SlotEntryV1>>,
    next_generation: u32,
    poisoned: bool,
}

impl SessionRegistryV1 {
    /// Creates an empty session registry.
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            next_generation: 1,
            poisoned: false,
        }
    }

    /// Number of active (undestroyed) sessions in this registry.
    pub fn count(&self) -> u32 {
        if self.poisoned {
            return u32::MAX;
        }
        self.slots.iter().flatten().count() as u32
    }

    fn get(&self, handle: SessionHandleV1) -> Option<&SlotEntryV1> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get(index)?.as_ref()?;
        (entry.generation == handle.generation).then_some(entry)
    }

    fn insert(&mut self, session: SessionV1) -> Result<SessionHandleV1, i32> {
        if self.next_generation == u32::MAX {
            return Err(LIMIT);
        }
        let slot = match self.slots.iter().position(Option::is_none) {
            Some(i) => i,
            None if self.slots.len() >= SESSIONS => return Err(LIMIT),
            None => self.slots.len(),
        };
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        let entry = Some(SlotEntryV1 {
            generation,
            session,
        });
        if slot == self.slots.len() {
            self.slots.push(entry);
        } else if let Some(slot_ref) = self.slots.get_mut(slot) {
            *slot_ref = entry;
        } else {
            return Err(FAILED);
        }
        Ok(SessionHandleV1 {
            slot: slot as u32 + 1,
            generation,
        })
    }

    fn replace(&mut self, handle: SessionHandleV1, session: SessionV1) -> Result<(), i32> {
        let index = handle.slot.checked_sub(1).ok_or(STALE)? as usize;
        let slot = self.slots.get_mut(index).ok_or(STALE)?;
        let Some(entry) = slot.as_mut() else {
            return Err(STALE);
        };
        if entry.generation != handle.generation {
            return Err(STALE);
        }
        entry.session = session;
        Ok(())
    }

    /// Destroys a session in any state; abandoned pending effects can never be resolved afterwards.
    pub fn destroy(&mut self, handle: SessionHandleV1) -> i32 {
        if self.poisoned {
            return FAILED;
        }
        let Some(index) = handle.slot.checked_sub(1) else {
            return STALE;
        };
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return STALE;
        };
        match slot {
            Some(entry) if entry.generation == handle.generation => {
                *slot = None;
                OK
            }
            _ => STALE,
        }
    }

    /// Reads the pending packet without mutating session state.
    pub fn pending_packet(
        &self,
        handle: SessionHandleV1,
        request_id: u64,
        effect_id: u64,
    ) -> Result<&ExtractControlPolygonPacketV1, i32> {
        if self.poisoned {
            return Err(FAILED);
        }
        let entry = self.get(handle).ok_or(STALE)?;
        entry.session.pending_packet(request_id, effect_id)
    }
}

/// Creates a session inside `registry` and writes the initial reply into `out`.
///
/// # Safety
/// `registry`, `config`, `context`, and `out` must be valid, non-aliasing pointers for the duration
/// of this call. Reply buffers inside `out` must cover their declared capacities.
pub unsafe extern "C" fn ecp_v1_session_create(
    registry: *mut SessionRegistryV1,
    config: *const SessionConfigV1,
    context: &ContextV1,
    out: *mut ReplyRecordV1,
) -> SessionResultV1 {
    let fail = |status: i32| SessionResultV1 {
        status,
        session: SessionHandleV1::default(),
    };
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_mut() else {
            return fail(MALFORMED);
        };
        if reg.poisoned {
            return fail(FAILED);
        }
        let Some(cfg) = aligned_ref(config) else {
            return fail(MALFORMED);
        };
        let out_ref = match reply_out(out) {
            Ok(r) => r,
            Err(status) => return fail(status),
        };
        let (session, reply) = match SessionV1::create(&cfg, context) {
            Ok(pair) => pair,
            Err(status) => return fail(status),
        };
        // Pre-flight capacity before inserting into registry so CAPACITY creates no session.
        if let Err(status) = deliver_reply(out_ref, &reply) {
            return fail(status);
        }
        match reg.insert(session) {
            Ok(handle) => SessionResultV1 {
                status: OK,
                session: handle,
            },
            Err(status) => fail(status),
        }
    }));
    match res {
        Ok(result) => result,
        Err(_) => {
            if let Some(reg) = registry.as_mut() {
                reg.poisoned = true;
            }
            fail(FAILED)
        }
    }
}

/// Feeds an input event into `session` inside `registry`, writing `out` on `OK` or required sizes on `CAPACITY`.
///
/// # Safety
/// All non-null pointers must be valid and non-overlapping for the duration of the call.
pub unsafe extern "C" fn ecp_v1_session_feed(
    registry: *mut SessionRegistryV1,
    session: SessionHandleV1,
    request_id: u64,
    document_revision: u64,
    kind: u32,
    reserved: u32,
    text: *const u8,
    text_len: usize,
    context: &ContextV1,
    out: *mut ReplyRecordV1,
) -> i32 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_mut() else {
            return MALFORMED;
        };
        if reg.poisoned {
            return FAILED;
        }
        if reserved != 0 {
            return MALFORMED;
        }
        let parsed = match kind {
            INPUT_ENTER if text.is_null() && text_len == 0 => InputEventV1::Enter,
            INPUT_CANCEL if text.is_null() && text_len == 0 => InputEventV1::Cancel,
            INPUT_UNDO_PICK if text.is_null() && text_len == 0 => InputEventV1::UndoPick,
            INPUT_TEXT => match borrowed_text(text, text_len) {
                Ok(s) => InputEventV1::Text(s),
                Err(status) => return status,
            },
            _ => return MALFORMED,
        };
        let out_ref = match reply_out(out) {
            Ok(r) => r,
            Err(status) => return status,
        };
        let Some(entry) = reg.get(session) else {
            return STALE;
        };
        let (next_session, reply) =
            match entry
                .session
                .feed(request_id, document_revision, parsed, context)
            {
                Ok(pair) => pair,
                Err(status) => return status,
            };
        if let Err(status) = deliver_reply(out_ref, &reply) {
            return status;
        }
        match reg.replace(session, next_session) {
            Ok(()) => OK,
            Err(status) => status,
        }
    }));
    match res {
        Ok(status) => status,
        Err(_) => {
            if let Some(reg) = registry.as_mut() {
                reg.poisoned = true;
            }
            FAILED
        }
    }
}

/// Claims the pending packet once for `(request_id, effect_id, document_revision)`.
///
/// # Safety
/// `registry` and `claim` must be valid, non-aliasing pointers.
pub unsafe extern "C" fn ecp_v1_session_claim(
    registry: *mut SessionRegistryV1,
    session: SessionHandleV1,
    claim: *mut ClaimRecordV1,
) -> i32 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_mut() else {
            return MALFORMED;
        };
        if reg.poisoned {
            return FAILED;
        }
        let Some(record) = aligned_mut(claim) else {
            return MALFORMED;
        };
        let Some(entry) = reg.get(session) else {
            return STALE;
        };
        let next_session = match entry.session.claim(record) {
            Ok(s) => s,
            Err(status) => return status,
        };
        match reg.replace(session, next_session) {
            Ok(()) => OK,
            Err(status) => status,
        }
    }));
    match res {
        Ok(status) => status,
        Err(_) => {
            if let Some(reg) = registry.as_mut() {
                reg.poisoned = true;
            }
            FAILED
        }
    }
}

/// Read-only accessor copying header, polyline descriptors, vertices, and NUL-separated skipped names.
///
/// Never mutates session state, never consumes an effect, and supports `CAPACITY` retry.
///
/// # Safety
/// `registry`, `buffers`, and any non-null output buffer pointers must address valid, non-overlapping memory.
pub unsafe extern "C" fn ecp_v1_session_read_packet(
    registry: *const SessionRegistryV1,
    session: SessionHandleV1,
    buffers: *mut PacketBuffersV1,
) -> i32 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_ref() else {
            return MALFORMED;
        };
        if reg.poisoned {
            return FAILED;
        }
        let buf_addr = buffers as usize;
        let Some(buf) = aligned_mut(buffers) else {
            return MALFORMED;
        };
        if let Err(status) = header_ok(buf.version, buf.size, size_of::<PacketBuffersV1>()) {
            return status;
        }
        if buf.reserved != 0
            || (buf.polylines.is_null() && buf.polylines_capacity != 0)
            || (buf.vertices.is_null() && buf.vertices_capacity != 0)
            || (buf.skipped_names.is_null() && buf.skipped_names_capacity != 0)
            || !is_aligned::<PacketHeaderV1>(buf.header)
            || !is_aligned::<PolylineDescriptorV1>(buf.polylines)
            || !is_aligned::<[f64; 3]>(buf.vertices)
        {
            return MALFORMED;
        }
        // Check non-overlap between `buffers` itself and all caller output buffers before touching memory.
        if output_spans_overlap(buf_addr, buf) {
            return MALFORMED;
        }
        let packet = match reg.pending_packet(session, buf.request_id, buf.effect_id) {
            Ok(p) => p,
            Err(status) => return status,
        };
        let total_vertices = packet.total_vertices();
        let skipped_bytes = packet.skipped_names.join("\0").into_bytes();

        buf.polylines_count = packet.polylines.len();
        buf.vertices_count = total_vertices;
        buf.skipped_names_len = skipped_bytes.len();

        if buf.header.is_null()
            || buf.polylines_capacity < packet.polylines.len()
            || buf.vertices_capacity < total_vertices
            || buf.skipped_names_capacity < skipped_bytes.len()
        {
            return CAPACITY;
        }

        std::ptr::write(buf.header, build_header(packet));
        let mut vertex_offset = 0u32;
        for (i, poly) in packet.polylines.iter().enumerate() {
            let v_count = poly.vertices.len() as u32;
            let desc = PolylineDescriptorV1 {
                version: SCHEMA_VERSION_V1,
                size: size_of::<PolylineDescriptorV1>() as u32,
                source_object_id: poly.source_object_id,
                source_object_revision: poly.source_object_revision,
                degree: poly.degree,
                output_layer: poly.output_layer,
                source_layer: poly.source_layer,
                vertex_offset,
                vertex_count: v_count,
                reserved: 0,
            };
            std::ptr::write(buf.polylines.add(i), desc);
            if !poly.vertices.is_empty() {
                std::ptr::copy_nonoverlapping(
                    poly.vertices.as_ptr(),
                    buf.vertices.add(vertex_offset as usize),
                    poly.vertices.len(),
                );
            }
            vertex_offset = vertex_offset.saturating_add(v_count);
        }
        if !skipped_bytes.is_empty() {
            std::ptr::copy_nonoverlapping(
                skipped_bytes.as_ptr(),
                buf.skipped_names,
                skipped_bytes.len(),
            );
        }
        OK
    }));
    res.unwrap_or(FAILED)
}

/// Serializes the pending packet into a caller-owned byte slice with `CAPACITY` negotiation.
///
/// Read-only on the session: retry never advances state, allocates twice, or consumes the effect.
///
/// # Safety
/// `registry`, `out_len`, and `out_buf` (when `out_capacity > 0`) must be valid pointers, and
/// `out_len` must not overlap the `out_buf[..out_capacity]` byte range.
pub unsafe extern "C" fn ecp_v1_encode_packet(
    registry: *const SessionRegistryV1,
    session: SessionHandleV1,
    request_id: u64,
    effect_id: u64,
    out_buf: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_ref() else {
            return MALFORMED;
        };
        if reg.poisoned {
            return FAILED;
        }
        if out_len.is_null() || !is_aligned::<usize>(out_len) {
            return MALFORMED;
        }
        if out_buf.is_null() && out_capacity != 0 {
            return MALFORMED;
        }
        if !out_buf.is_null()
            && spans_overlap(
                out_buf as usize,
                out_capacity,
                out_len as usize,
                size_of::<usize>(),
            )
        {
            return MALFORMED;
        }
        let packet = match reg.pending_packet(session, request_id, effect_id) {
            Ok(p) => p,
            Err(status) => return status,
        };
        let required = match encoded_packet_size(packet) {
            Ok(sz) => sz,
            Err(status) => return status,
        };
        // Write via ptr::write instead of forming `&mut usize` over potentially uninitialized storage.
        std::ptr::write(out_len, required);
        if out_capacity < required || out_buf.is_null() {
            return CAPACITY;
        }
        let mut scratch = vec![0u8; required];
        match encode_packet_into(packet, &mut scratch) {
            Ok(written) if written == required => {
                std::ptr::copy_nonoverlapping(scratch.as_ptr(), out_buf, written);
                OK
            }
            Ok(_) => FAILED,
            Err((status, _)) => status,
        }
    }));
    res.unwrap_or(FAILED)
}

/// Resolves a pending effect with an `APPLIED`, `FAILED`, or `CANCELLED` acknowledgement.
///
/// # Safety
/// `registry`, `outcome`, and `out` must be valid, non-aliasing pointers.
pub unsafe extern "C" fn ecp_v1_session_resolve(
    registry: *mut SessionRegistryV1,
    session: SessionHandleV1,
    outcome: *const OutcomeRecordV1,
    out: *mut ReplyRecordV1,
) -> i32 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_mut() else {
            return MALFORMED;
        };
        if reg.poisoned {
            return FAILED;
        }
        let Some(rec) = aligned_ref(outcome) else {
            return MALFORMED;
        };
        if let Err(status) = header_ok(rec.version, rec.size, size_of::<OutcomeRecordV1>()) {
            return status;
        }
        if rec.reserved != 0 {
            return MALFORMED;
        }
        let text = match borrowed_text(rec.text, rec.text_len) {
            Ok(t) => t,
            Err(status) => return status,
        };
        let out_ref = match reply_out(out) {
            Ok(r) => r,
            Err(status) => return status,
        };
        let Some(entry) = reg.get(session) else {
            return STALE;
        };
        let pending = match &entry.session.phase {
            SessionPhaseV1::Closed => return CLOSED,
            SessionPhaseV1::Prompting => return STALE,
            SessionPhaseV1::Pending(p) => p,
        };
        if pending.request_id != rec.request_id || pending.effect_id != rec.effect_id {
            return STALE;
        }
        let parsed = match rec.outcome {
            OUTCOME_APPLIED => EffectOutcomeV1::Applied {
                document_revision: rec.document_revision,
                created_count: rec.created_count,
                summary: text,
            },
            OUTCOME_FAILED if rec.created_count == 0 => EffectOutcomeV1::Failed {
                document_revision: rec.document_revision,
                reason: text,
            },
            OUTCOME_CANCELLED if text.is_empty() && rec.created_count == 0 => {
                EffectOutcomeV1::Cancelled {
                    document_revision: rec.document_revision,
                }
            }
            _ => return MALFORMED,
        };
        let (next_session, reply) = match entry.session.resolve(parsed) {
            Ok(pair) => pair,
            Err(status) => return status,
        };
        if let Err(status) = deliver_reply(out_ref, &reply) {
            return status;
        }
        match reg.replace(session, next_session) {
            Ok(()) => OK,
            Err(status) => status,
        }
    }));
    match res {
        Ok(status) => status,
        Err(_) => {
            if let Some(reg) = registry.as_mut() {
                reg.poisoned = true;
            }
            FAILED
        }
    }
}

/// Destroys a session handle; returns `STALE` if already destroyed or unknown.
///
/// # Safety
/// `registry` must be a valid pointer (null returns `MALFORMED`).
pub unsafe extern "C" fn ecp_v1_session_destroy(
    registry: *mut SessionRegistryV1,
    session: SessionHandleV1,
) -> i32 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(reg) = registry.as_mut() else {
            return MALFORMED;
        };
        reg.destroy(session)
    }));
    res.unwrap_or(FAILED)
}

fn header_ok(version: u32, size: u32, expected_size: usize) -> Result<(), i32> {
    if version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    if size as usize != expected_size {
        return Err(MALFORMED);
    }
    Ok(())
}

fn valid_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_TEXT_BYTES_V1 && !text.bytes().any(|b| b == 0)
}

fn valid_outcome_text(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES_V1 && !text.bytes().any(|b| b == 0)
}

fn point_is_finite(p: [f64; 3]) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn cplane_is_finite(cp: &CPlane) -> bool {
    point_is_finite(cp.origin)
        && point_is_finite(cp.x)
        && point_is_finite(cp.y)
        && point_is_finite(cp.z)
}

fn dist_3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn validate_source_kind(kind: &CurveSourceKindV1) -> Result<(), i32> {
    match kind {
        CurveSourceKindV1::Nurbs { points, .. } => {
            if points.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
                return Err(LIMIT);
            }
            for p in points {
                if !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite() || !p.w.is_finite() {
                    return Err(MALFORMED);
                }
            }
            Ok(())
        }
        CurveSourceKindV1::Polyline { points } => {
            if points.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
                return Err(LIMIT);
            }
            if !points.iter().all(|p| point_is_finite(*p)) {
                return Err(MALFORMED);
            }
            Ok(())
        }
        CurveSourceKindV1::Line { start, end } => {
            if !point_is_finite(*start) || !point_is_finite(*end) {
                return Err(MALFORMED);
            }
            Ok(())
        }
        CurveSourceKindV1::PolyCurve { segments } => {
            if segments.len() > MAX_OPERANDS_V1 {
                return Err(LIMIT);
            }
            for seg in segments {
                match seg {
                    CurveSegmentV1::Nurbs { points, .. } => {
                        if points.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
                            return Err(LIMIT);
                        }
                        for p in points {
                            if !p.x.is_finite()
                                || !p.y.is_finite()
                                || !p.z.is_finite()
                                || !p.w.is_finite()
                            {
                                return Err(MALFORMED);
                            }
                        }
                    }
                    CurveSegmentV1::Polyline { points } => {
                        if points.len() > MAX_CONTROL_POINTS_PER_CURVE_V1 {
                            return Err(LIMIT);
                        }
                        if !points.iter().all(|p| point_is_finite(*p)) {
                            return Err(MALFORMED);
                        }
                    }
                    CurveSegmentV1::Line { start, end } => {
                        if !point_is_finite(*start) || !point_is_finite(*end) {
                            return Err(MALFORMED);
                        }
                    }
                    CurveSegmentV1::Unsupported { kind } => {
                        if !valid_text(kind) {
                            return Err(MALFORMED);
                        }
                    }
                }
            }
            Ok(())
        }
        CurveSourceKindV1::UnsupportedObject { kind } => {
            if !valid_text(kind) {
                return Err(MALFORMED);
            }
            Ok(())
        }
    }
}

fn to_protocol_context(ctx: &ContextV1) -> ProtocolContext<'_> {
    ProtocolContext {
        cplane: ctx.cplane,
        model_unit: &ctx.model_unit,
        selection: &ctx.selection,
    }
}

fn bound_text_utf8(mut text: String) -> String {
    if text.len() <= MAX_TEXT_BYTES_V1 {
        return text;
    }
    let suffix = "...";
    let mut cut = MAX_TEXT_BYTES_V1.saturating_sub(suffix.len());
    while !text.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    text.truncate(cut);
    text.push_str(suffix);
    text
}

fn format_applied_message(created_count: u32, skipped_names: &[String], summary: &str) -> String {
    let base = if summary.is_empty() {
        format!("ExtractControlPolygon: created {created_count} polyline(s) from curve(s)")
    } else {
        summary.to_owned()
    };
    if skipped_names.is_empty() {
        return bound_text_utf8(base);
    }
    let prefix = format!("{base} ({} skipped: ", skipped_names.len());
    let mut out = prefix.clone();
    let mut included = 0usize;
    for name in skipped_names {
        let sep = if included == 0 { "" } else { ", " };
        let candidate_len = out.len() + sep.len() + name.len() + 1;
        let more_suffix_len = if included + 1 < skipped_names.len() {
            5 // ", ..."
        } else {
            0
        };
        if candidate_len + more_suffix_len > MAX_TEXT_BYTES_V1 {
            break;
        }
        out.push_str(sep);
        out.push_str(name);
        included += 1;
    }
    if included == 0 {
        return bound_text_utf8(format!("{base} ({} skipped)", skipped_names.len()));
    }
    if included < skipped_names.len() {
        out.push_str(", ...");
    }
    out.push(')');
    bound_text_utf8(out)
}

unsafe fn borrowed_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    if len == 0 {
        return if ptr.is_null() {
            Ok("")
        } else {
            Err(MALFORMED)
        };
    }
    if ptr.is_null() || len > MAX_TEXT_BYTES_V1 {
        return Err(MALFORMED);
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    let text = std::str::from_utf8(slice).map_err(|_| MALFORMED)?;
    if text.bytes().any(|b| b == 0) {
        return Err(MALFORMED);
    }
    Ok(text)
}

fn is_aligned<T>(ptr: *const T) -> bool {
    ptr.is_null() || (ptr as usize).is_multiple_of(align_of::<T>())
}

unsafe fn aligned_ref<T: Copy>(ptr: *const T) -> Option<T> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    ptr.as_ref().copied()
}

unsafe fn aligned_mut<'a, T>(ptr: *mut T) -> Option<&'a mut T> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    ptr.as_mut()
}

unsafe fn reply_out<'a>(out: *mut ReplyRecordV1) -> Result<&'a mut ReplyRecordV1, i32> {
    let out_addr = out as usize;
    let Some(r) = aligned_mut(out) else {
        return Err(MALFORMED);
    };
    header_ok(r.version, r.size, size_of::<ReplyRecordV1>())?;
    if (r.prompt.is_null() && r.prompt_capacity != 0)
        || (r.message.is_null() && r.message_capacity != 0)
    {
        return Err(MALFORMED);
    }
    if (!r.prompt.is_null()
        && spans_overlap(
            out_addr,
            size_of::<ReplyRecordV1>(),
            r.prompt as usize,
            r.prompt_capacity,
        ))
        || (!r.message.is_null()
            && spans_overlap(
                out_addr,
                size_of::<ReplyRecordV1>(),
                r.message as usize,
                r.message_capacity,
            ))
    {
        return Err(MALFORMED);
    }
    if !r.prompt.is_null()
        && !r.message.is_null()
        && spans_overlap(
            r.prompt as usize,
            r.prompt_capacity,
            r.message as usize,
            r.message_capacity,
        )
    {
        return Err(MALFORMED);
    }
    Ok(r)
}

unsafe fn deliver_reply(out: &mut ReplyRecordV1, reply: &ReplyV1) -> Result<(), i32> {
    let p_bytes = reply.prompt.as_bytes();
    let m_bytes = reply.message.as_bytes();
    out.prompt_len = p_bytes.len();
    out.message_len = m_bytes.len();
    if p_bytes.len() > out.prompt_capacity || m_bytes.len() > out.message_capacity {
        return Err(CAPACITY);
    }
    out.request_id = reply.request_id;
    out.document_revision = reply.document_revision;
    out.transition = reply.transition;
    out.family_id = reply.family_id;
    out.op_id = reply.op_id;
    out.flags = reply.flags;
    out.effect_id = reply.effect_id;
    out.effect_revision = reply.effect_revision;
    out.reserved = 0;
    if !p_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(p_bytes.as_ptr(), out.prompt, p_bytes.len());
    }
    if !m_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(m_bytes.as_ptr(), out.message, m_bytes.len());
    }
    Ok(())
}

fn spans_overlap(a_ptr: usize, a_len: usize, b_ptr: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a_ptr.saturating_add(a_len);
    let b_end = b_ptr.saturating_add(b_len);
    a_ptr < b_end && b_ptr < a_end
}

fn output_spans_overlap(buffers_addr: usize, buf: &PacketBuffersV1) -> bool {
    let spans = [
        (buffers_addr, size_of::<PacketBuffersV1>()),
        (
            if buf.header.is_null() {
                0
            } else {
                buf.header as usize
            },
            if buf.header.is_null() {
                0
            } else {
                size_of::<PacketHeaderV1>()
            },
        ),
        (
            buf.polylines as usize,
            buf.polylines_capacity
                .saturating_mul(size_of::<PolylineDescriptorV1>()),
        ),
        (
            buf.vertices as usize,
            buf.vertices_capacity.saturating_mul(size_of::<[f64; 3]>()),
        ),
        (buf.skipped_names as usize, buf.skipped_names_capacity),
    ];
    for (i, &(ap, al)) in spans.iter().enumerate() {
        for &(bp, bl) in spans.iter().skip(i + 1) {
            if spans_overlap(ap, al, bp, bl) {
                return true;
            }
        }
    }
    false
}
