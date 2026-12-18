//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 native command-session and exact-fit packet foundation for
//! `CurveThroughPt` (#702).
//!
//! MEASURED compatibility authority (`narwhal3d/commands.py` `CurveThroughPtCmd`,
//! `CurveThroughPolylineCmd.options`, and `narwhal3d/interpolate.py`):
//! - Command name `"CurveThroughPt"`, description
//!   `"Create a curve from selected point objects, ignoring duplicates."`.
//! - Single `StepKind::ObjectsMulti` step `"Select points:"` with
//!   `preselect_names = 1` and `cancel_on_empty_set = true`.
//! - Options in order: `Degree=3` (`NumberValue`), `CurveType=ControlPoint`
//!   (`ControlPoint | Interpolated`), and `Knots=Chord`
//!   (`Uniform | Chord | SqrtChrd`).
//! - Resolves point objects, preserves first-occurrence order, deduplicates
//!   exact coordinates (`-0.0 == 0.0`), requires at least two distinct points
//!   (`"CurveThroughPt: at least two distinct point objects are required"`),
//!   validates `Degree` as a whole number greater than zero
//!   (`"CurveThroughPt: Degree must be a whole number greater than zero"`),
//!   and refuses non-point operands by name (`"CurveThroughPt: '<name>' is not a point object"`).
//! - Construction delegates to the existing exact curve routes (control-point
//!   clamped uniform B-spline or `narwhal_pure_core::interpolate`) and reports
//!   `"Created <display> from <n> distinct points"`.
//!
//! OURS (deliberate offline foundation choices not fixed by the reference CAD
//! application):
//! - The family-local versioned C ABI (`nc_ctp_*`), size-tagged packet
//!   `CurveThroughPointsPacketV1` / `CtpPacketOut`, and `FAMILY_OP_CURVE_THROUGH_PT = 1`.
//! - Resource limits (`MAX_INPUT_POINTS = 65_536`, `MAX_TEXT_BYTES = 16_384`,
//!   `MAX_DEGREE = 2049`, `MAX_SESSIONS = 64`).
//! - Explicit named refusal for display-proxy operands (`is_display_proxy` or
//!   `ObjectKindV1::DisplayProxy`), stale revisions, and non-finite coordinates
//!   before any packet/effect allocation.
//! - Consumer preflight, stable-ID/content revalidation, and transaction
//!   rollback that leaves unrelated observer edits untouched.
//!
//! This module is an offline native foundation only. Production `CommandId` /
//! catalog activation and Python retirement remain deferred until host SDK
//! curve-writer and Undo/reload qualification complete.

use crate::controller::{Action, Failure, Outcome as ControllerOutcome, Step as ControllerStep};
use crate::engine::Error;
use crate::protocol::{
    strip, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, StepKind, Value,
};
use crate::text;
use crate::{
    SessionHandle, ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, LIMIT, MALFORMED, OK,
    OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED, OUT_OF_ORDER, REPLY_CLEAR_SELECTION, STALE,
    UNSUPPORTED, VERSION_MISMATCH,
};
use std::collections::HashSet;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{addr_of, addr_of_mut};
use std::sync::{Arc, Mutex, OnceLock};

/// Schema version of all V1 packets and C-ABI records in this module.
pub const SCHEMA_VERSION: u32 = ABI_VERSION;
/// Family-local operation discriminator for `CurveThroughPt`.
pub const FAMILY_OP_CURVE_THROUGH_PT: u32 = 1;

/// OURS resource limit: maximum operands/points in one ControlPoint packet.
pub const MAX_INPUT_POINTS: usize = 65_536;
/// MEASURED kernel limit (`narwhal_pure_core::interpolate::MAX_POINTS`): maximum distinct points for Interpolated.
pub const MAX_INTERP_POINTS: usize = 2048;
/// OURS resource limit: maximum UTF-8 bytes in one text/name/message field.
pub const MAX_TEXT_BYTES: usize = 16_384;
/// OURS resource limit: maximum curve degree (aligned with `narwhal3d/interpolate.py`).
pub const MAX_DEGREE: u32 = 2049;
/// OURS resource limit: bounded session table capacity.
pub const MAX_SESSIONS: usize = 64;

pub const CTP_INPUT_ENTER: u32 = 1;
pub const CTP_INPUT_CANCEL: u32 = 2;
pub const CTP_INPUT_TEXT: u32 = 3;
pub const CTP_INPUT_PICK_OPERAND: u32 = 4;
pub const CTP_INPUT_CONFIRM_OPERANDS: u32 = 5;
pub const CTP_INPUT_UNKNOWN_NAMES: u32 = 6;

pub const CTP_TRANSITION_PROMPT: u32 = 1;
pub const CTP_TRANSITION_EFFECT: u32 = 2;
pub const CTP_TRANSITION_DONE: u32 = 3;
pub const CTP_TRANSITION_CANCELLED: u32 = 4;
pub const CTP_TRANSITION_FAILED: u32 = 5;

pub const CTP_CURVE_CONTROL_POINT: u32 = 0;
pub const CTP_CURVE_INTERPOLATED: u32 = 1;

pub const CTP_KNOTS_UNIFORM: u32 = 0;
pub const CTP_KNOTS_CHORD: u32 = 1;
pub const CTP_KNOTS_SQRT_CHRD: u32 = 2;

const COMMAND_NAME: &str = "CurveThroughPt";
const PROMPT_STEP: &str = "Select points:";
const ERR_NOT_ENOUGH_POINTS: &str =
    "CurveThroughPt: at least two distinct point objects are required";
const ERR_BAD_DEGREE: &str = "CurveThroughPt: Degree must be a whole number greater than zero";

pub type ObjectIdV1 = [u8; 16];
pub type Point3 = [f64; 3];

/// Shared `command_core::protocol::Descriptor` for `CurveThroughPt`.
pub fn descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        let option = |name: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
            name: name.into(),
            kind,
            default,
        };
        let desc = Descriptor {
            name: COMMAND_NAME.into(),
            steps: vec![(PROMPT_STEP.into(), StepKind::ObjectsMulti)],
            variable_points: false,
            options: vec![
                option("Degree", OptionKind::NumberValue, Some(Value::Number(3.0))),
                option(
                    "CurveType",
                    OptionKind::Enum(vec!["ControlPoint".into(), "Interpolated".into()]),
                    Some(Value::Text("ControlPoint".into())),
                ),
                option(
                    "Knots",
                    OptionKind::Enum(vec!["Uniform".into(), "Chord".into(), "SqrtChrd".into()]),
                    Some(Value::Text("Chord".into())),
                ),
            ],
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        };
        let _ = desc.validate();
        Arc::new(desc)
    })
    .clone()
}

/// Geometry/object classification reported by the host document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ObjectKindV1 {
    Point = 1,
    Curve = 2,
    Surface = 3,
    Polysurface = 4,
    Mesh = 5,
    DisplayProxy = 6,
    Annotation = 7,
    Unknown = 8,
}

impl ObjectKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Point),
            2 => Some(Self::Curve),
            3 => Some(Self::Surface),
            4 => Some(Self::Polysurface),
            5 => Some(Self::Mesh),
            6 => Some(Self::DisplayProxy),
            7 => Some(Self::Annotation),
            8 => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Curve construction mode selected by `CurveType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CurveTypeV1 {
    ControlPoint = CTP_CURVE_CONTROL_POINT,
    Interpolated = CTP_CURVE_INTERPOLATED,
}

impl CurveTypeV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            CTP_CURVE_CONTROL_POINT => Some(Self::ControlPoint),
            CTP_CURVE_INTERPOLATED => Some(Self::Interpolated),
            _ => None,
        }
    }
}

/// Parameterization selected by `Knots` (used by `Interpolated`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum KnotStyleV1 {
    Uniform = CTP_KNOTS_UNIFORM,
    Chord = CTP_KNOTS_CHORD,
    SqrtChrd = CTP_KNOTS_SQRT_CHRD,
}

impl KnotStyleV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            CTP_KNOTS_UNIFORM => Some(Self::Uniform),
            CTP_KNOTS_CHORD => Some(Self::Chord),
            CTP_KNOTS_SQRT_CHRD => Some(Self::SqrtChrd),
            _ => None,
        }
    }
}

/// Resolved host operand fact supplied to the `CurveThroughPt` session.
#[derive(Clone, Debug, PartialEq)]
pub struct PointOperandV1 {
    pub id: ObjectIdV1,
    pub revision: u64,
    pub name: String,
    pub kind: ObjectKindV1,
    pub is_display_proxy: bool,
    pub location: Point3,
}

/// Version=1, size-tagged exact-fit command packet emitted by `Session`.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveThroughPointsPacketV1 {
    pub schema_version: u32,
    pub struct_size: u32,
    pub family_op: u32,
    pub flags: u32,
    pub document_revision: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub curve_type: CurveTypeV1,
    pub knot_style: KnotStyleV1,
    pub degree: u32,
    pub input_ids: Vec<ObjectIdV1>,
    pub points: Vec<Point3>,
}

impl CurveThroughPointsPacketV1 {
    /// Validate packet schema version, size tag, reserved flags, bounds, finiteness,
    /// non-nil IDs, and coordinate uniqueness.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "CurveThroughPt: unsupported packet schema_version {}",
                self.schema_version
            ));
        }
        if self.struct_size as usize != size_of::<CtpPacketOut>() {
            return Err(format!(
                "CurveThroughPt: invalid packet struct_size {}",
                self.struct_size
            ));
        }
        if self.family_op != FAMILY_OP_CURVE_THROUGH_PT {
            return Err(format!(
                "CurveThroughPt: unknown family_op {}",
                self.family_op
            ));
        }
        if self.flags != 0 {
            return Err("CurveThroughPt: nonzero reserved packet flags".into());
        }
        if self.effect_id == 0 {
            return Err("CurveThroughPt: packet requires nonzero effect identity".into());
        }
        if self.degree < 1 || self.degree > MAX_DEGREE {
            return Err(ERR_BAD_DEGREE.into());
        }
        if self.input_ids.len() != self.points.len() {
            return Err("CurveThroughPt: packet input_ids and points length mismatch".into());
        }
        if self.points.len() < 2 || self.points.len() > MAX_INPUT_POINTS {
            return Err(ERR_NOT_ENOUGH_POINTS.into());
        }
        if self.curve_type == CurveTypeV1::Interpolated && self.points.len() > MAX_INTERP_POINTS {
            return Err(format!(
                "CurveThroughPt: interpolated curves support at most {MAX_INTERP_POINTS} distinct points (got {})",
                self.points.len()
            ));
        }
        let mut seen = HashSet::with_capacity(self.points.len());
        for (id, pt) in self.input_ids.iter().zip(self.points.iter()) {
            if *id == [0u8; 16] {
                return Err("CurveThroughPt: nil operand object ID".into());
            }
            let canon = canonical_point(*pt)?;
            let key = [canon[0].to_bits(), canon[1].to_bits(), canon[2].to_bits()];
            if !seen.insert(key) {
                return Err("CurveThroughPt: packet contains duplicate coordinates".into());
            }
        }
        Ok(())
    }
}

/// Session transition kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum TransitionV1 {
    Prompt = CTP_TRANSITION_PROMPT,
    Effect = CTP_TRANSITION_EFFECT,
    Done = CTP_TRANSITION_DONE,
    Cancelled = CTP_TRANSITION_CANCELLED,
    Failed = CTP_TRANSITION_FAILED,
}

/// Reply returned by `Session::create`, `Session::feed`, and `Session::resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionReplyV1 {
    pub request: u64,
    pub revision: u64,
    pub transition: TransitionV1,
    pub effect: u64,
    pub effect_revision: u64,
    pub clear_selection: bool,
    pub prompt: String,
    pub message: String,
    pub packet: Option<CurveThroughPointsPacketV1>,
}

/// Caller input event for `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub enum InputV1 {
    Enter,
    Cancel,
    Text(String),
    PickOperand(PointOperandV1),
    ConfirmOperands(Vec<PointOperandV1>),
    UnknownNames(Vec<String>),
}

/// Host acknowledgement for a claimed/pending effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeV1<'a> {
    Applied { revision: u64, text: &'a str },
    Failed { revision: u64, reason: &'a str },
    Cancelled { revision: u64 },
}

#[derive(Clone, Debug, PartialEq)]
struct PendingEffect {
    id: u64,
    request: u64,
    base_revision: u64,
    claimed: bool,
    packet: CurveThroughPointsPacketV1,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Prompting,
    Awaiting(PendingEffect),
    Finished,
}

/// Immutable, family-local `CurveThroughPt` command session.
#[derive(Clone, Debug)]
pub struct Session {
    protocol: Protocol,
    state: State,
    revision: u64,
    last_request: u64,
    effect_seq: u64,
    last_effect: u64,
    collected_operands: Vec<PointOperandV1>,
    distinct_keys: HashSet<[u64; 3]>,
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && !text.contains('\0')
}

fn canonical_point(pt: Point3) -> Result<Point3, String> {
    let mut out = [0.0; 3];
    for (dst, src) in out.iter_mut().zip(pt.iter()) {
        if !src.is_finite() {
            return Err("CurveThroughPt: non-finite point coordinate".into());
        }
        *dst = if *src == 0.0 { 0.0 } else { *src };
    }
    Ok(out)
}

fn validate_operand_envelope(op: &PointOperandV1) -> Result<(), Error> {
    if op.id == [0u8; 16] || op.name.is_empty() || !valid_text(&op.name) {
        return Err(Error::Malformed);
    }
    if canonical_point(op.location).is_err() {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn check_operand_kind(op: &PointOperandV1) -> Result<(), String> {
    if op.is_display_proxy || op.kind == ObjectKindV1::DisplayProxy {
        return Err(format!(
            "CurveThroughPt: {} is a display proxy, not an exact point object",
            text::repr(&op.name)
        ));
    }
    if op.kind != ObjectKindV1::Point {
        return Err(format!(
            "CurveThroughPt: {} is not a point object",
            text::repr(&op.name)
        ));
    }
    Ok(())
}

fn collect_unique_points(
    operands: &[PointOperandV1],
) -> Result<(Vec<ObjectIdV1>, Vec<Point3>), String> {
    if operands.len() > MAX_INPUT_POINTS {
        return Err(format!(
            "CurveThroughPt: input count {} exceeds limit {MAX_INPUT_POINTS}",
            operands.len()
        ));
    }
    let mut ids = Vec::with_capacity(operands.len());
    let mut points = Vec::with_capacity(operands.len());
    let mut seen = HashSet::with_capacity(operands.len());
    for op in operands {
        check_operand_kind(op)?;
        let pt = canonical_point(op.location)?;
        let key = [pt[0].to_bits(), pt[1].to_bits(), pt[2].to_bits()];
        if seen.insert(key) {
            ids.push(op.id);
            points.push(pt);
        }
    }
    if points.len() < 2 {
        return Err(ERR_NOT_ENOUGH_POINTS.into());
    }
    Ok((ids, points))
}

fn read_options(protocol: &Protocol) -> Result<(CurveTypeV1, KnotStyleV1, u32), String> {
    let degree_val = match protocol.option_value("Degree") {
        Some(Value::Number(v)) => *v,
        _ => return Err(ERR_BAD_DEGREE.into()),
    };
    if !degree_val.is_finite()
        || degree_val < 1.0
        || degree_val != degree_val.trunc()
        || degree_val > f64::from(MAX_DEGREE)
    {
        return Err(ERR_BAD_DEGREE.into());
    }
    let degree = degree_val as u32;

    let curve_type = match protocol.option_value("CurveType") {
        Some(Value::Text(t)) if t == "ControlPoint" => CurveTypeV1::ControlPoint,
        Some(Value::Text(t)) if t == "Interpolated" => CurveTypeV1::Interpolated,
        Some(Value::Text(t)) => {
            return Err(format!("CurveThroughPt: unsupported CurveType {t:?}"));
        }
        _ => CurveTypeV1::ControlPoint,
    };

    let knot_style = match protocol.option_value("Knots") {
        Some(Value::Text(t)) if t == "Uniform" => KnotStyleV1::Uniform,
        Some(Value::Text(t)) if t == "Chord" => KnotStyleV1::Chord,
        Some(Value::Text(t)) if t == "SqrtChrd" => KnotStyleV1::SqrtChrd,
        Some(Value::Text(t)) => {
            return Err(format!("CurveThroughPt: unsupported Knots {t:?}"));
        }
        _ => KnotStyleV1::Chord,
    };

    Ok((curve_type, knot_style, degree))
}

impl Session {
    /// Start a new `CurveThroughPt` session at `document_revision`.
    ///
    /// If `preselection` is empty, prompts at `"Select points: ( ... )"`.
    /// If `preselection` is non-empty, validates operands and default options:
    /// emits one claimable `CurveThroughPointsPacketV1` effect on success, or
    /// refuses by name before allocating an effect on invalid input.
    pub fn create(
        document_revision: u64,
        preselection: &[PointOperandV1],
        context: &Context<'_>,
    ) -> Result<(Self, SessionReplyV1), Error> {
        if preselection.len() > MAX_INPUT_POINTS {
            return Err(Error::Malformed);
        }
        for op in preselection {
            validate_operand_envelope(op)?;
        }
        let mut protocol = Protocol::new(descriptor());
        let names: Vec<String> = preselection.iter().map(|op| op.name.clone()).collect();
        let begin_ctx = Context {
            cplane: context.cplane,
            model_unit: context.model_unit,
            selection: &names,
        };
        let step = protocol.begin(&begin_ctx);
        let mut distinct_keys = HashSet::with_capacity(preselection.len());
        for op in preselection {
            if check_operand_kind(op).is_ok() {
                if let Ok(pt) = canonical_point(op.location) {
                    distinct_keys.insert([pt[0].to_bits(), pt[1].to_bits(), pt[2].to_bits()]);
                }
            }
        }
        let base = Self {
            protocol,
            state: State::Prompting,
            revision: document_revision,
            last_request: 0,
            effect_seq: 0,
            last_effect: 0,
            collected_operands: preselection.to_vec(),
            distinct_keys,
        };
        if step.next == Next::Execute {
            return Ok(base.build_effect_or_refuse(0, document_revision, step.clear_selection));
        }
        let prompt = base.protocol.prompt();
        Ok((
            base,
            SessionReplyV1 {
                request: 0,
                revision: document_revision,
                transition: TransitionV1::Prompt,
                effect: 0,
                effect_revision: 0,
                clear_selection: step.clear_selection,
                prompt,
                message: step.message.unwrap_or_default(),
                packet: None,
            },
        ))
    }

    fn build_effect_or_refuse(
        mut self,
        request: u64,
        revision: u64,
        clear_selection: bool,
    ) -> (Self, SessionReplyV1) {
        let (ids, points) = match collect_unique_points(&self.collected_operands) {
            Ok(pair) => pair,
            Err(reason) => {
                self.state = State::Finished;
                return (
                    self,
                    SessionReplyV1 {
                        request,
                        revision,
                        transition: TransitionV1::Failed,
                        effect: 0,
                        effect_revision: 0,
                        clear_selection,
                        prompt: String::new(),
                        message: reason,
                        packet: None,
                    },
                );
            }
        };
        let (curve_type, knot_style, degree) = match read_options(&self.protocol) {
            Ok(opts) => opts,
            Err(reason) => {
                self.state = State::Finished;
                return (
                    self,
                    SessionReplyV1 {
                        request,
                        revision,
                        transition: TransitionV1::Failed,
                        effect: 0,
                        effect_revision: 0,
                        clear_selection,
                        prompt: String::new(),
                        message: reason,
                        packet: None,
                    },
                );
            }
        };
        if curve_type == CurveTypeV1::Interpolated && points.len() > MAX_INTERP_POINTS {
            self.state = State::Finished;
            return (
                self,
                SessionReplyV1 {
                    request,
                    revision,
                    transition: TransitionV1::Failed,
                    effect: 0,
                    effect_revision: 0,
                    clear_selection,
                    prompt: String::new(),
                    message: format!(
                        "CurveThroughPt: interpolated curves support at most {MAX_INTERP_POINTS} distinct points (got {})",
                        points.len()
                    ),
                    packet: None,
                },
            );
        }
        let effect_id = self.effect_seq + 1;
        let packet = CurveThroughPointsPacketV1 {
            schema_version: SCHEMA_VERSION,
            struct_size: size_of::<CtpPacketOut>() as u32,
            family_op: FAMILY_OP_CURVE_THROUGH_PT,
            flags: 0,
            document_revision: revision,
            request_id: request,
            effect_id,
            curve_type,
            knot_style,
            degree,
            input_ids: ids,
            points,
        };
        self.effect_seq = effect_id;
        self.state = State::Awaiting(PendingEffect {
            id: effect_id,
            request,
            base_revision: revision,
            claimed: false,
            packet: packet.clone(),
        });
        (
            self,
            SessionReplyV1 {
                request,
                revision,
                transition: TransitionV1::Effect,
                effect: effect_id,
                effect_revision: revision,
                clear_selection,
                prompt: String::new(),
                message: String::new(),
                packet: Some(packet),
            },
        )
    }

    fn finish_cancelled(
        mut self,
        request: u64,
        revision: u64,
        msg: String,
    ) -> (Self, SessionReplyV1) {
        self.state = State::Finished;
        (
            self,
            SessionReplyV1 {
                request,
                revision,
                transition: TransitionV1::Cancelled,
                effect: 0,
                effect_revision: 0,
                clear_selection: false,
                prompt: String::new(),
                message: msg,
                packet: None,
            },
        )
    }

    /// Current prompt line.
    pub fn prompt(&self) -> String {
        match self.state {
            State::Prompting => self.protocol.prompt(),
            _ => String::new(),
        }
    }

    /// Current collected operands (before deduplication).
    pub fn collected_operands(&self) -> &[PointOperandV1] {
        &self.collected_operands
    }

    /// Current distinct coordinate count among collected valid point operands.
    pub fn distinct_point_count(&self) -> usize {
        self.distinct_keys.len()
    }

    fn validate_feed_header(&self, request: u64, revision: u64) -> Result<(), Error> {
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
            State::Awaiting(_) => Err(Error::Busy),
            State::Finished => Err(Error::Closed),
            State::Prompting => Ok(()),
        }
    }

    /// Build the prompt reply for one `PickOperand` event without cloning the
    /// accumulated selection, then apply the pick in place only if `commit` succeeds.
    fn pick_in_place_with(
        &mut self,
        request: u64,
        revision: u64,
        op: PointOperandV1,
        commit: impl FnOnce(&SessionReplyV1) -> Result<(), i32>,
    ) -> Result<(), i32> {
        if let Err(err) = self.validate_feed_header(request, revision) {
            return Err(map_error(err));
        }
        if self.protocol.has_pending_option() || validate_operand_envelope(&op).is_err() {
            return Err(MALFORMED);
        }
        let prompt = self.protocol.prompt();
        if let Err(reason) = check_operand_kind(&op) {
            let reply = SessionReplyV1 {
                request,
                revision,
                transition: TransitionV1::Prompt,
                effect: 0,
                effect_revision: 0,
                clear_selection: false,
                prompt,
                message: reason,
                packet: None,
            };
            commit(&reply)?;
            self.last_request = request;
            self.revision = revision;
            return Ok(());
        }
        if self.collected_operands.len() >= MAX_INPUT_POINTS {
            let reply = SessionReplyV1 {
                request,
                revision,
                transition: TransitionV1::Prompt,
                effect: 0,
                effect_revision: 0,
                clear_selection: false,
                prompt,
                message: format!("CurveThroughPt: operand limit {MAX_INPUT_POINTS} reached"),
                packet: None,
            };
            commit(&reply)?;
            self.last_request = request;
            self.revision = revision;
            return Ok(());
        }
        let canon = canonical_point(op.location).map_err(|_| MALFORMED)?;
        let key = [canon[0].to_bits(), canon[1].to_bits(), canon[2].to_bits()];
        let is_new = !self.distinct_keys.contains(&key);
        let distinct = self.distinct_keys.len() + usize::from(is_new);
        let reply = SessionReplyV1 {
            request,
            revision,
            transition: TransitionV1::Prompt,
            effect: 0,
            effect_revision: 0,
            clear_selection: false,
            prompt,
            message: format!(
                "{} added ({distinct} distinct so far) -- press Enter when done",
                op.name
            ),
            packet: None,
        };
        commit(&reply)?;
        self.last_request = request;
        self.revision = revision;
        self.distinct_keys.insert(key);
        self.collected_operands.push(op);
        Ok(())
    }

    /// Advance the session with one caller input event.
    ///
    /// On any `Err(_)`, the session is untouched.
    pub fn feed(
        &self,
        request: u64,
        revision: u64,
        input: InputV1,
        context: &Context<'_>,
    ) -> Result<(Self, SessionReplyV1), Error> {
        self.validate_feed_header(request, revision)?;

        match &input {
            InputV1::Text(t) if !valid_text(t) => return Err(Error::Malformed),
            InputV1::PickOperand(op) => validate_operand_envelope(op)?,
            InputV1::ConfirmOperands(ops) => {
                if ops.len() > MAX_INPUT_POINTS {
                    return Err(Error::Malformed);
                }
                for op in ops {
                    validate_operand_envelope(op)?;
                }
            }
            InputV1::UnknownNames(names) => {
                if names.is_empty() || names.len() > MAX_INPUT_POINTS {
                    return Err(Error::Malformed);
                }
                for n in names {
                    if n.is_empty() || !valid_text(n) {
                        return Err(Error::Malformed);
                    }
                }
            }
            InputV1::Enter | InputV1::Cancel | InputV1::Text(_) => {}
        }

        let mut next = self.clone();
        next.last_request = request;
        next.revision = revision;

        match input {
            InputV1::Cancel => {
                Ok(next.finish_cancelled(request, revision, format!("{COMMAND_NAME} cancelled")))
            }
            InputV1::PickOperand(op) => {
                if next.protocol.has_pending_option() {
                    return Err(Error::Malformed);
                }
                if let Err(reason) = check_operand_kind(&op) {
                    let prompt = next.protocol.prompt();
                    return Ok((
                        next,
                        SessionReplyV1 {
                            request,
                            revision,
                            transition: TransitionV1::Prompt,
                            effect: 0,
                            effect_revision: 0,
                            clear_selection: false,
                            prompt,
                            message: reason,
                            packet: None,
                        },
                    ));
                }
                if next.collected_operands.len() >= MAX_INPUT_POINTS {
                    let prompt = next.protocol.prompt();
                    return Ok((
                        next,
                        SessionReplyV1 {
                            request,
                            revision,
                            transition: TransitionV1::Prompt,
                            effect: 0,
                            effect_revision: 0,
                            clear_selection: false,
                            prompt,
                            message: format!(
                                "CurveThroughPt: operand limit {MAX_INPUT_POINTS} reached"
                            ),
                            packet: None,
                        },
                    ));
                }
                let canon = canonical_point(op.location).map_err(|_| Error::Malformed)?;
                let key = [canon[0].to_bits(), canon[1].to_bits(), canon[2].to_bits()];
                let op_name = op.name.clone();
                next.distinct_keys.insert(key);
                next.collected_operands.push(op);
                let distinct = next.distinct_keys.len();
                let prompt = next.protocol.prompt();
                Ok((
                    next,
                    SessionReplyV1 {
                        request,
                        revision,
                        transition: TransitionV1::Prompt,
                        effect: 0,
                        effect_revision: 0,
                        clear_selection: false,
                        prompt,
                        message: format!(
                            "{op_name} added ({distinct} distinct so far) -- press Enter when done"
                        ),
                        packet: None,
                    },
                ))
            }
            InputV1::ConfirmOperands(ops) => {
                if next.protocol.has_pending_option() {
                    return Err(Error::Malformed);
                }
                if ops.is_empty() {
                    return Ok(next.finish_cancelled(
                        request,
                        revision,
                        format!("{COMMAND_NAME} cancelled"),
                    ));
                }
                next.collected_operands = ops;
                Ok(next.build_effect_or_refuse(request, revision, false))
            }
            InputV1::UnknownNames(names) => {
                if next.protocol.has_pending_option() {
                    return Err(Error::Malformed);
                }
                let quoted: Vec<String> = names.iter().map(|n| text::repr(n)).collect();
                let noun = if names.len() == 1 {
                    "object"
                } else {
                    "objects"
                };
                let prompt = next.protocol.prompt();
                Ok((
                    next,
                    SessionReplyV1 {
                        request,
                        revision,
                        transition: TransitionV1::Prompt,
                        effect: 0,
                        effect_revision: 0,
                        clear_selection: false,
                        prompt,
                        message: format!(
                            "CurveThroughPt: no point {noun} named {}",
                            quoted.join(", ")
                        ),
                        packet: None,
                    },
                ))
            }
            InputV1::Enter => {
                if next.protocol.has_pending_option() {
                    let step = next.protocol.feed_text("", context);
                    let prompt = next.protocol.prompt();
                    return Ok((
                        next,
                        SessionReplyV1 {
                            request,
                            revision,
                            transition: TransitionV1::Prompt,
                            effect: 0,
                            effect_revision: 0,
                            clear_selection: step.clear_selection,
                            prompt,
                            message: step.message.unwrap_or_default(),
                            packet: None,
                        },
                    ));
                }
                if !next.collected_operands.is_empty() {
                    return Ok(next.build_effect_or_refuse(request, revision, false));
                }
                let step = next.protocol.feed_text("", context);
                Ok(match step.next {
                    Next::Finish | Next::Done => next.finish_cancelled(
                        request,
                        revision,
                        step.message
                            .unwrap_or_else(|| format!("{COMMAND_NAME} cancelled")),
                    ),
                    Next::Execute => {
                        next.build_effect_or_refuse(request, revision, step.clear_selection)
                    }
                    Next::Continue => {
                        let prompt = next.protocol.prompt();
                        (
                            next,
                            SessionReplyV1 {
                                request,
                                revision,
                                transition: TransitionV1::Prompt,
                                effect: 0,
                                effect_revision: 0,
                                clear_selection: step.clear_selection,
                                prompt,
                                message: step.message.unwrap_or_default(),
                                packet: None,
                            },
                        )
                    }
                })
            }
            InputV1::Text(raw) => {
                let stripped = strip(&raw);
                if stripped.is_empty() {
                    if next.protocol.has_pending_option() {
                        let step = next.protocol.feed_text("", context);
                        let prompt = next.protocol.prompt();
                        return Ok((
                            next,
                            SessionReplyV1 {
                                request,
                                revision,
                                transition: TransitionV1::Prompt,
                                effect: 0,
                                effect_revision: 0,
                                clear_selection: step.clear_selection,
                                prompt,
                                message: step.message.unwrap_or_default(),
                                packet: None,
                            },
                        ));
                    }
                    if !next.collected_operands.is_empty() {
                        return Ok(next.build_effect_or_refuse(request, revision, false));
                    }
                }
                if !next.protocol.has_pending_option()
                    && !stripped.is_empty()
                    && !next.protocol.matches_option(stripped, context)
                {
                    let prompt = next.protocol.prompt();
                    return Ok((
                        next,
                        SessionReplyV1 {
                            request,
                            revision,
                            transition: TransitionV1::Prompt,
                            effect: 0,
                            effect_revision: 0,
                            clear_selection: false,
                            prompt,
                            message: format!(
                                "CurveThroughPt: resolve {} via PickOperand/ConfirmOperands or UnknownNames",
                                text::repr(stripped)
                            ),
                            packet: None,
                        },
                    ));
                }
                let step = next.protocol.feed_text(&raw, context);
                Ok(match step.next {
                    Next::Finish | Next::Done => next.finish_cancelled(
                        request,
                        revision,
                        step.message
                            .unwrap_or_else(|| format!("{COMMAND_NAME} cancelled")),
                    ),
                    Next::Execute => {
                        next.build_effect_or_refuse(request, revision, step.clear_selection)
                    }
                    Next::Continue => {
                        let prompt = next.protocol.prompt();
                        (
                            next,
                            SessionReplyV1 {
                                request,
                                revision,
                                transition: TransitionV1::Prompt,
                                effect: 0,
                                effect_revision: 0,
                                clear_selection: step.clear_selection,
                                prompt,
                                message: step.message.unwrap_or_default(),
                                packet: None,
                            },
                        )
                    }
                })
            }
        }
    }

    /// Claim the pending effect once, bound to `{request, effect}` and `revision`.
    pub fn claim(
        &self,
        request: u64,
        effect: u64,
        revision: u64,
    ) -> Result<(Self, CurveThroughPointsPacketV1), Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            State::Prompting => return Err(Error::Stale),
        };
        if effect != pending.id || request != pending.request {
            return Err(if effect != 0 && effect < pending.id {
                Error::Duplicate
            } else {
                Error::Stale
            });
        }
        if pending.claimed {
            return Err(Error::Duplicate);
        }
        if revision != pending.base_revision {
            return Err(Error::Stale);
        }
        let mut next = self.clone();
        next.state = State::Awaiting(PendingEffect {
            claimed: true,
            ..pending.clone()
        });
        Ok((next, pending.packet.clone()))
    }

    /// Read-only access to the pending packet without claiming, advancing state,
    /// allocating, or consuming the effect.
    pub fn pending_packet(
        &self,
        request: u64,
        effect: u64,
    ) -> Result<&CurveThroughPointsPacketV1, Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            State::Prompting => return Err(Error::Stale),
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

    /// Acknowledge the host/consumer outcome for the pending effect.
    ///
    /// `OutcomeV1::Applied` requires the effect to have been exclusively claimed
    /// first via [`Session::claim`] and must advance the document revision.
    /// `OutcomeV1::Failed` and `OutcomeV1::Cancelled` may be reported before or
    /// after claim (e.g. on stale preflight failure), and must carry the effect's
    /// claimed `base_revision` (`effect_revision`), never a newer live document revision.
    pub fn resolve(
        &self,
        request: u64,
        effect: u64,
        outcome: OutcomeV1<'_>,
    ) -> Result<(Self, SessionReplyV1), Error> {
        let pending = match &self.state {
            State::Awaiting(pending) => pending,
            _ if effect != 0 && effect <= self.last_effect => return Err(Error::Duplicate),
            State::Finished => return Err(Error::Closed),
            State::Prompting => return Err(Error::Stale),
        };
        if effect != 0 && effect < pending.id {
            return Err(Error::Duplicate);
        }
        if effect != pending.id || request != pending.request {
            return Err(Error::Stale);
        }
        let mut next = self.clone();
        next.state = State::Finished;
        next.last_effect = pending.id;
        let (transition, message) = match outcome {
            OutcomeV1::Applied { revision, text } => {
                if !pending.claimed {
                    return Err(Error::OutOfOrder);
                }
                if revision <= pending.base_revision || text.is_empty() || !valid_text(text) {
                    return Err(Error::Malformed);
                }
                next.revision = revision;
                (
                    TransitionV1::Done,
                    format!(
                        "Created {text} from {} distinct points",
                        pending.packet.points.len()
                    ),
                )
            }
            OutcomeV1::Failed { revision, reason } => {
                if revision != pending.base_revision || !valid_text(reason) {
                    return Err(Error::Malformed);
                }
                let msg = if reason.is_empty() {
                    "Error: the document refused the change".into()
                } else if reason.starts_with("CurveThroughPt:") {
                    reason.to_owned()
                } else {
                    format!("Error: {reason}")
                };
                (TransitionV1::Failed, msg)
            }
            OutcomeV1::Cancelled { revision } => {
                if revision != pending.base_revision {
                    return Err(Error::Malformed);
                }
                (TransitionV1::Cancelled, format!("{COMMAND_NAME} cancelled"))
            }
        };
        let rev = next.revision;
        Ok((
            next,
            SessionReplyV1 {
                request,
                revision: rev,
                transition,
                effect: 0,
                effect_revision: 0,
                clear_selection: false,
                prompt: String::new(),
                message,
                packet: None,
            },
        ))
    }
}

/// Controller action/outcome adapter reusing `command_core::controller::{Action, Outcome, Step}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerBridgeState {
    NeedBegin,
    AwaitingStep,
    Draining(Vec<Action>),
    Finished,
}

/// Lightweight controller-loop driver for one `CurveThroughPt` command turn.
#[derive(Clone, Debug)]
pub struct ControllerBridgeV1 {
    state: ControllerBridgeState,
}

impl Default for ControllerBridgeV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl ControllerBridgeV1 {
    pub fn new() -> Self {
        Self {
            state: ControllerBridgeState::NeedBegin,
        }
    }

    pub fn start(&mut self) -> Action {
        self.state = ControllerBridgeState::AwaitingStep;
        Action::Begin
    }

    pub fn report(
        &mut self,
        outcome: ControllerOutcome,
        next_line: Option<&str>,
    ) -> Result<Action, &'static str> {
        match (&self.state, outcome) {
            (ControllerBridgeState::AwaitingStep, ControllerOutcome::Step(step)) => {
                let mut queue = Vec::new();
                if let Some(msg) = step.message {
                    if !msg.is_empty() {
                        queue.push(Action::Log(msg));
                    }
                }
                if step.done {
                    queue.push(Action::Repeat(COMMAND_NAME.into()));
                    queue.push(Action::Done);
                    self.state = ControllerBridgeState::Draining(queue);
                    self.pop_next()
                } else if let Some(line) = next_line {
                    queue.push(Action::Feed(line.to_owned()));
                    self.state = ControllerBridgeState::Draining(queue);
                    self.pop_next()
                } else {
                    queue.push(Action::Done);
                    self.state = ControllerBridgeState::Draining(queue);
                    self.pop_next()
                }
            }
            (
                ControllerBridgeState::AwaitingStep,
                ControllerOutcome::Failed(Failure::BadInput(msg)),
            )
            | (
                ControllerBridgeState::AwaitingStep,
                ControllerOutcome::Failed(Failure::Error(msg)),
            ) => {
                self.state = ControllerBridgeState::Draining(vec![Action::Log(msg), Action::Done]);
                self.pop_next()
            }
            (ControllerBridgeState::Draining(_), ControllerOutcome::Ack) => self.pop_next(),
            _ => Err("invalid controller outcome for current bridge state"),
        }
    }

    fn pop_next(&mut self) -> Result<Action, &'static str> {
        if let ControllerBridgeState::Draining(queue) = &mut self.state {
            if let Some(first) = queue.first().cloned() {
                queue.remove(0);
                if matches!(first, Action::Done) {
                    self.state = ControllerBridgeState::Finished;
                } else if matches!(first, Action::Feed(_)) && queue.is_empty() {
                    self.state = ControllerBridgeState::AwaitingStep;
                }
                return Ok(first);
            }
        }
        self.state = ControllerBridgeState::Finished;
        Ok(Action::Done)
    }
}

/// Convert a non-effect `SessionReplyV1` into a `controller::Step`.
///
/// Returns `None` for `TransitionV1::Effect` because a pending effect must be
/// claimed, applied/failed, and resolved before stepping the controller again.
pub fn reply_to_controller_step(reply: &SessionReplyV1) -> Option<ControllerStep> {
    if reply.transition == TransitionV1::Effect {
        return None;
    }
    let done = matches!(
        reply.transition,
        TransitionV1::Done | TransitionV1::Cancelled | TransitionV1::Failed
    );
    let message = if !reply.message.is_empty() {
        Some(reply.message.clone())
    } else if !reply.prompt.is_empty() {
        Some(reply.prompt.clone())
    } else {
        None
    };
    Some(ControllerStep { message, done })
}

/// Exact B-spline curve representation produced by the consumer preflight.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveBuildResultV1 {
    pub degree: usize,
    pub control_points: Vec<Point3>,
    pub knots: Vec<f64>,
    pub curve_type: CurveTypeV1,
    pub knot_style: KnotStyleV1,
}

impl CurveBuildResultV1 {
    /// Evaluate this exact clamped B-spline curve at parameter `u` via Cox-de Boor.
    pub fn evaluate(&self, u: f64) -> Option<Point3> {
        if !u.is_finite() || self.degree == 0 || self.control_points.len() <= self.degree {
            return None;
        }
        let n = self.control_points.len();
        let p = self.degree;
        if self.knots.len() != n + p + 1 {
            return None;
        }
        let lo_bound = *self.knots.get(p)?;
        let hi_bound = *self.knots.get(n)?;
        if !lo_bound.is_finite() || !hi_bound.is_finite() || lo_bound > hi_bound {
            return None;
        }
        let param = u.clamp(lo_bound, hi_bound);
        let mut k = p;
        while k < n - 1 {
            let next_k = *self.knots.get(k + 1)?;
            if next_k > param {
                break;
            }
            k += 1;
        }
        let mut d: Vec<Point3> = self.control_points.get(k - p..=k)?.to_vec();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let lo = *self.knots.get(j + k - p)?;
                let hi = *self.knots.get(j + 1 + k - r)?;
                let alpha = if hi == lo {
                    0.0
                } else {
                    (param - lo) / (hi - lo)
                };
                let prev = *d.get(j - 1)?;
                let curr = *d.get(j)?;
                let updated = [
                    (1.0 - alpha) * prev[0] + alpha * curr[0],
                    (1.0 - alpha) * prev[1] + alpha * curr[1],
                    (1.0 - alpha) * prev[2] + alpha * curr[2],
                ];
                if let Some(slot) = d.get_mut(j) {
                    *slot = updated;
                }
            }
        }
        d.get(p).copied()
    }
}

/// Construct the exact NURBS curve data from a validated `CurveThroughPointsPacketV1`.
///
/// `ControlPoint` builds clamped uniform B-spline controls directly (matching
/// `bridge.make_polyline`). `Interpolated` delegates directly to
/// `narwhal_pure_core::interpolate::narwhal_pure_core_interpolate` (no second solver).
pub fn build_exact_curve(
    packet: &CurveThroughPointsPacketV1,
) -> Result<CurveBuildResultV1, String> {
    packet.validate()?;
    match packet.curve_type {
        CurveTypeV1::ControlPoint => {
            let n = packet.points.len();
            let degree = (packet.degree as usize).min(n.saturating_sub(1)).max(1);
            let mut knots = vec![0.0; degree + 1];
            let span_end = (n - degree) as f64;
            for k in 1..(n - degree) {
                knots.push(k as f64);
            }
            knots.extend(std::iter::repeat_n(span_end, degree + 1));
            Ok(CurveBuildResultV1 {
                degree,
                control_points: packet.points.clone(),
                knots,
                curve_type: CurveTypeV1::ControlPoint,
                knot_style: packet.knot_style,
            })
        }
        CurveTypeV1::Interpolated => {
            let n = packet.points.len();
            let degree = packet.degree as usize;
            if degree.is_multiple_of(2) {
                return Err(format!(
                    "CurveThroughPt: interpolation degree must be ODD (got {degree})"
                ));
            }
            let flat_pts: Vec<f64> = packet
                .points
                .iter()
                .flat_map(|p| p.iter().copied())
                .collect();
            let p_clamped = degree.min(n - 1);
            let knot_cap = n + p_clamped + 1;
            let ctrl_cap = n * 3;
            let mut controls = vec![0.0f64; ctrl_cap];
            let mut knots = vec![0.0f64; knot_cap];
            let mut out_degree = 0u64;
            let mut out_ctrl_count = 0u64;
            let mut out_knot_count = 0u64;
            // SAFETY: every pointer references a disjoint local Vec of matching capacity.
            let status = unsafe {
                narwhal_pure_core::interpolate::narwhal_pure_core_interpolate(
                    flat_pts.as_ptr(),
                    n,
                    i64::from(packet.degree),
                    packet.knot_style as u32 as u8,
                    controls.as_mut_ptr(),
                    ctrl_cap,
                    knots.as_mut_ptr(),
                    knot_cap,
                    &mut out_degree,
                    &mut out_ctrl_count,
                    &mut out_knot_count,
                )
            };
            if status != 0 {
                return Err(format!(
                    "CurveThroughPt: exact interpolation refused input (code {status})"
                ));
            }
            let ctrl_len = out_ctrl_count as usize;
            let knot_len = out_knot_count as usize;
            let mut control_points = Vec::with_capacity(ctrl_len);
            for i in 0..ctrl_len {
                let base = i * 3;
                let x = *controls.get(base).ok_or_else(|| {
                    "CurveThroughPt: interpolation control buffer mismatch".to_owned()
                })?;
                let y = *controls.get(base + 1).ok_or_else(|| {
                    "CurveThroughPt: interpolation control buffer mismatch".to_owned()
                })?;
                let z = *controls.get(base + 2).ok_or_else(|| {
                    "CurveThroughPt: interpolation control buffer mismatch".to_owned()
                })?;
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    return Err(
                        "CurveThroughPt: interpolation produced non-finite control coordinates"
                            .to_owned(),
                    );
                }
                control_points.push([x, y, z]);
            }
            let trimmed_knots = knots
                .get(..knot_len)
                .ok_or_else(|| "CurveThroughPt: interpolation knot buffer mismatch".to_owned())?
                .to_vec();
            if !trimmed_knots.iter().all(|v| v.is_finite()) {
                return Err("CurveThroughPt: interpolation produced non-finite knots".to_owned());
            }
            Ok(CurveBuildResultV1 {
                degree: out_degree as usize,
                control_points,
                knots: trimmed_knots,
                curve_type: CurveTypeV1::Interpolated,
                knot_style: packet.knot_style,
            })
        }
    }
}

/// Offline document object record for consumer preflight, revalidation, and
/// rollback/atomicity verification.
#[derive(Clone, Debug, PartialEq)]
pub struct DocObjectV1 {
    pub id: ObjectIdV1,
    pub name: String,
    pub revision: u64,
    pub kind: ObjectKindV1,
    pub is_display_proxy: bool,
    pub layer_id: ObjectIdV1,
    pub group_ids: Vec<ObjectIdV1>,
    pub point_location: Option<Point3>,
    pub curve: Option<CurveBuildResultV1>,
}

/// Offline document snapshot modeling object identity, exact geometry, layers,
/// groups, revision, and unrelated observer edits.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentSnapshotV1 {
    pub revision: u64,
    pub next_curve_seq: u64,
    pub objects: Vec<DocObjectV1>,
    pub observer_edits: Vec<String>,
}

impl DocumentSnapshotV1 {
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            next_curve_seq: 1,
            objects: Vec::new(),
            observer_edits: Vec::new(),
        }
    }

    pub fn object_by_id(&self, id: ObjectIdV1) -> Option<&DocObjectV1> {
        self.objects.iter().find(|o| o.id == id)
    }

    fn allocate_fresh_id(&self, start_seq: u64) -> Result<(ObjectIdV1, u64), String> {
        let mut seq = start_seq;
        loop {
            let mut id = [0u8; 16];
            if let Some(head) = id.get_mut(..2) {
                head.copy_from_slice(&[0xC0, 0x70]);
            }
            if let Some(tail) = id.get_mut(8..16) {
                tail.copy_from_slice(&seq.to_le_bytes());
            }
            let next_seq = seq
                .checked_add(1)
                .ok_or_else(|| "CurveThroughPt: curve object ID sequence exhausted".to_owned())?;
            if !self.objects.iter().any(|o| o.id == id) {
                return Ok((id, next_seq));
            }
            seq = next_seq;
        }
    }

    /// Preflight the claimed packet against the document, revalidate every stable
    /// ID and coordinate, construct the exact curve, and commit atomically.
    ///
    /// On any failure (including `inject_commit_failure`), rolls back this
    /// transaction's own allocations and document changes without reverting
    /// unrelated `observer_edits`.
    pub fn apply_packet_with_preflight(
        &mut self,
        packet: &CurveThroughPointsPacketV1,
        layer_id: ObjectIdV1,
        group_ids: &[ObjectIdV1],
        inject_commit_failure: Option<&str>,
    ) -> Result<(ObjectIdV1, String, u64), String> {
        packet.validate()?;
        if self.revision != packet.document_revision {
            return Err(format!(
                "CurveThroughPt: stale packet revision {} (document at {})",
                packet.document_revision, self.revision
            ));
        }
        for (id, expected_pt) in packet.input_ids.iter().zip(packet.points.iter()) {
            let Some(obj) = self.object_by_id(*id) else {
                return Err("CurveThroughPt: source point object no longer exists".into());
            };
            if obj.is_display_proxy || obj.kind == ObjectKindV1::DisplayProxy {
                return Err(format!(
                    "CurveThroughPt: {} is a display proxy, not an exact point object",
                    text::repr(&obj.name)
                ));
            }
            if obj.kind != ObjectKindV1::Point {
                return Err(format!(
                    "CurveThroughPt: {} is not a point object",
                    text::repr(&obj.name)
                ));
            }
            let Some(loc) = obj.point_location else {
                return Err(format!(
                    "CurveThroughPt: {} is missing point coordinates",
                    text::repr(&obj.name)
                ));
            };
            let canon_loc = canonical_point(loc)?;
            let canon_exp = canonical_point(*expected_pt)?;
            if canon_loc != canon_exp {
                return Err(format!(
                    "CurveThroughPt: {} moved since command packet creation",
                    text::repr(&obj.name)
                ));
            }
        }

        // Preflight exact construction and ID/revision advancement before touching document state.
        let built = build_exact_curve(packet)?;
        let saved_next_seq = self.next_curve_seq;
        let saved_object_len = self.objects.len();
        let saved_revision = self.revision;
        let (curve_id, next_seq) = self.allocate_fresh_id(saved_next_seq)?;
        let new_revision = saved_revision
            .checked_add(1)
            .ok_or_else(|| "CurveThroughPt: document revision exhausted".to_owned())?;
        let display_name = format!("Curve {saved_next_seq}");
        let new_obj = DocObjectV1 {
            id: curve_id,
            name: display_name.clone(),
            revision: new_revision,
            kind: ObjectKindV1::Curve,
            is_display_proxy: false,
            layer_id,
            group_ids: group_ids.to_vec(),
            point_location: None,
            curve: Some(built),
        };
        self.next_curve_seq = next_seq;
        self.objects.push(new_obj);
        self.revision = new_revision;

        if let Some(reason) = inject_commit_failure {
            // Roll back ONLY this transaction's own allocations/changes.
            self.objects.truncate(saved_object_len);
            self.next_curve_seq = saved_next_seq;
            self.revision = saved_revision;
            return Err(reason.to_owned());
        }

        Ok((curve_id, display_name, new_revision))
    }
}

// ---------------------------------------------------------------------------
// C ABI: versioned, size-tagged, bounds/alignment/overlap-checked exports
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CtpOperandInput {
    pub version: u32,
    pub size: u32,
    pub id: [u8; 16],
    pub revision: u64,
    pub kind: u32,
    pub is_display_proxy: u32,
    pub location: [f64; 3],
    pub name: *const u8,
    pub name_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CtpSessionConfig {
    pub version: u32,
    pub size: u32,
    pub family_op: u32,
    pub reserved: u32,
    pub document_revision: u64,
    pub preselection: *const CtpOperandInput,
    pub preselection_len: usize,
    pub cplane_origin: [f64; 3],
    pub cplane_xaxis: [f64; 3],
    pub cplane_yaxis: [f64; 3],
    pub cplane_zaxis: [f64; 3],
    pub model_unit: *const u8,
    pub model_unit_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CtpInput {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub kind: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
    pub operands: *const CtpOperandInput,
    pub operands_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CtpReply {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub family_op: u32,
    pub flags: u32,
    pub reserved: u32,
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
pub struct CtpClaim {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub reserved: u32,
    pub family_op: u32,
    pub effect_revision: u64,
    pub curve_type: u32,
    pub knot_style: u32,
    pub degree: u32,
    pub point_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CtpPacketOut {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub reserved: u32,
    pub family_op: u32,
    pub flags: u32,
    pub document_revision: u64,
    pub curve_type: u32,
    pub knot_style: u32,
    pub degree: u32,
    pub point_count: u32,
    pub input_ids: *mut [u8; 16],
    pub input_ids_capacity: usize,
    pub points: *mut [f64; 3],
    pub points_capacity: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CtpEffectResult {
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

struct RegistryEntry {
    generation: u32,
    session: Session,
}

struct SessionRegistry {
    next: u32,
    slots: Vec<Option<RegistryEntry>>,
}

static CTP_REGISTRY: Mutex<SessionRegistry> = Mutex::new(SessionRegistry {
    next: 1,
    slots: Vec::new(),
});

impl SessionRegistry {
    fn get_mut(&mut self, handle: SessionHandle) -> Option<&mut RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }

    fn get(&self, handle: SessionHandle) -> Option<&RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get(index)?.as_ref()?;
        (entry.generation == handle.generation).then_some(entry)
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

fn guarded<T: Copy>(fallback: T, f: impl FnOnce(&mut SessionRegistry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match CTP_REGISTRY.lock() {
        Ok(mut registry) => f(&mut registry),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

fn header_ok(version: u32, size: u32, expected: usize) -> Result<(), i32> {
    if size as usize != expected {
        return Err(MALFORMED);
    }
    if version != SCHEMA_VERSION {
        return Err(VERSION_MISMATCH);
    }
    Ok(())
}

fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return ptr.is_null() || (ptr as usize).is_multiple_of(align_of::<T>());
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn byte_range<T>(ptr: *const T, len: usize) -> Result<Option<(usize, usize)>, i32> {
    if !raw_span_is_valid(ptr, len) {
        return Err(MALFORMED);
    }
    if len == 0 {
        return Ok(None);
    }
    let bytes = len.checked_mul(size_of::<T>()).ok_or(MALFORMED)?;
    let start = ptr as usize;
    let end = start.checked_add(bytes).ok_or(MALFORMED)?;
    Ok(Some((start, end)))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn check_no_output_overlap(
    output_ranges: &[Option<(usize, usize)>],
    input_ranges: &[Option<(usize, usize)>],
) -> Result<(), i32> {
    for (i, out_i) in output_ranges.iter().enumerate() {
        let Some(a) = *out_i else { continue };
        for out_j in output_ranges.iter().skip(i + 1) {
            if let Some(b) = *out_j {
                if ranges_overlap(a, b) {
                    return Err(MALFORMED);
                }
            }
        }
        for inp in input_ranges {
            if let Some(b) = *inp {
                if ranges_overlap(a, b) {
                    return Err(MALFORMED);
                }
            }
        }
    }
    Ok(())
}

unsafe fn read_borrowed_text(
    ptr: *const u8,
    len: usize,
    ranges: &mut Vec<Option<(usize, usize)>>,
) -> Result<String, i32> {
    if len == 0 {
        if !raw_span_is_valid(ptr, 0) {
            return Err(MALFORMED);
        }
        return Ok(String::new());
    }
    if len > MAX_TEXT_BYTES {
        return Err(MALFORMED);
    }
    ranges.push(byte_range(ptr, len)?);
    let bytes = std::slice::from_raw_parts(ptr, len);
    match std::str::from_utf8(bytes) {
        Ok(s) if !s.contains('\0') => Ok(s.to_owned()),
        _ => Err(MALFORMED),
    }
}

unsafe fn read_operands(
    ptr: *const CtpOperandInput,
    len: usize,
    input_ranges: &mut Vec<Option<(usize, usize)>>,
) -> Result<Vec<PointOperandV1>, i32> {
    if len > MAX_INPUT_POINTS {
        return Err(MALFORMED);
    }
    if len == 0 {
        if !raw_span_is_valid(ptr, 0) {
            return Err(MALFORMED);
        }
        return Ok(Vec::new());
    }
    input_ranges.push(byte_range(ptr, len)?);
    let slice = std::slice::from_raw_parts(ptr, len);
    let mut out = Vec::with_capacity(len);
    for raw in slice {
        header_ok(raw.version, raw.size, size_of::<CtpOperandInput>())?;
        if raw.id == [0u8; 16] || raw.is_display_proxy > 1 {
            return Err(MALFORMED);
        }
        let Some(kind) = ObjectKindV1::from_raw(raw.kind) else {
            return Err(MALFORMED);
        };
        if !raw.location.iter().all(|v| v.is_finite()) {
            return Err(MALFORMED);
        }
        let name = read_borrowed_text(raw.name, raw.name_len, input_ranges)?;
        if name.is_empty() {
            return Err(MALFORMED);
        }
        out.push(PointOperandV1 {
            id: raw.id,
            revision: raw.revision,
            name,
            kind,
            is_display_proxy: raw.is_display_proxy != 0,
            location: raw.location,
        });
    }
    Ok(out)
}

struct ReplyHeader {
    prompt: *mut u8,
    prompt_capacity: usize,
    message: *mut u8,
    message_capacity: usize,
    ranges: [Option<(usize, usize)>; 3],
}

unsafe fn validate_reply_out(out: *mut CtpReply) -> Result<ReplyHeader, i32> {
    if out.is_null() {
        return Err(MALFORMED);
    }
    let struct_range = byte_range(out.cast_const(), 1)?;
    let version = std::ptr::read(addr_of!((*out).version));
    let size = std::ptr::read(addr_of!((*out).size));
    header_ok(version, size, size_of::<CtpReply>())?;
    let reserved = std::ptr::read(addr_of!((*out).reserved));
    if reserved != 0 {
        return Err(MALFORMED);
    }
    let prompt = std::ptr::read(addr_of!((*out).prompt));
    let prompt_capacity = std::ptr::read(addr_of!((*out).prompt_capacity));
    let message = std::ptr::read(addr_of!((*out).message));
    let message_capacity = std::ptr::read(addr_of!((*out).message_capacity));
    let prompt_range = byte_range(prompt.cast_const(), prompt_capacity)?;
    let message_range = byte_range(message.cast_const(), message_capacity)?;
    let ranges = [struct_range, prompt_range, message_range];
    check_no_output_overlap(&ranges, &[])?;
    Ok(ReplyHeader {
        prompt,
        prompt_capacity,
        message,
        message_capacity,
        ranges,
    })
}

unsafe fn write_reply(
    out: *mut CtpReply,
    hdr: &ReplyHeader,
    reply: &SessionReplyV1,
) -> Result<(), i32> {
    let prompt_bytes = reply.prompt.as_bytes();
    let message_bytes = reply.message.as_bytes();
    if prompt_bytes.len() > hdr.prompt_capacity || message_bytes.len() > hdr.message_capacity {
        std::ptr::write(addr_of_mut!((*out).prompt_len), prompt_bytes.len());
        std::ptr::write(addr_of_mut!((*out).message_len), message_bytes.len());
        return Err(CAPACITY);
    }
    if !prompt_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(prompt_bytes.as_ptr(), hdr.prompt, prompt_bytes.len());
    }
    if !message_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(message_bytes.as_ptr(), hdr.message, message_bytes.len());
    }
    std::ptr::write(addr_of_mut!((*out).request), reply.request);
    std::ptr::write(addr_of_mut!((*out).document_revision), reply.revision);
    std::ptr::write(addr_of_mut!((*out).transition), reply.transition as u32);
    std::ptr::write(
        addr_of_mut!((*out).family_op),
        if reply.effect != 0 {
            FAMILY_OP_CURVE_THROUGH_PT
        } else {
            0
        },
    );
    std::ptr::write(
        addr_of_mut!((*out).flags),
        if reply.clear_selection {
            REPLY_CLEAR_SELECTION
        } else {
            0
        },
    );
    std::ptr::write(addr_of_mut!((*out).reserved), 0);
    std::ptr::write(addr_of_mut!((*out).effect), reply.effect);
    std::ptr::write(addr_of_mut!((*out).effect_revision), reply.effect_revision);
    std::ptr::write(addr_of_mut!((*out).prompt_len), prompt_bytes.len());
    std::ptr::write(addr_of_mut!((*out).message_len), message_bytes.len());
    Ok(())
}

/// Family-local C-ABI version (`1`).
#[no_mangle]
pub extern "C" fn nc_ctp_abi_version() -> u32 {
    SCHEMA_VERSION
}

/// Create a `CurveThroughPt` session behind a generation-checked handle.
///
/// # Safety
/// - `config` must point to a readable, initialized `CtpSessionConfig`.
/// - When `config.model_unit_len > 0`, `config.model_unit` must point to readable,
///   initialized bytes for `config.model_unit_len` bytes.
/// - When `config.preselection_len > 0`, `config.preselection` must point to
///   readable, initialized `CtpOperandInput` records for `config.preselection_len`
///   elements, and each operand with `name_len > 0` must have readable, initialized
///   bytes at `name` for `name_len` bytes.
/// - `out_session` must point to writable storage for one `SessionHandle`.
/// - `out_reply` must point to a `CtpReply` whose input header fields
///   (`version`, `size`, `reserved`, `prompt`, `prompt_capacity`, `message`,
///   `message_capacity`) are initialized, and whose `prompt` / `message` pointers
///   are writable for their declared capacities.
/// - All output spans (`out_session`, `out_reply`, `out_reply.prompt`,
///   `out_reply.message`) must be pairwise disjoint and disjoint from all input spans.
#[no_mangle]
pub unsafe extern "C" fn nc_ctp_session_create(
    config: *const CtpSessionConfig,
    out_session: *mut SessionHandle,
    out_reply: *mut CtpReply,
) -> i32 {
    if config.is_null() || out_session.is_null() {
        return MALFORMED;
    }
    let Ok(cfg_range) = byte_range(config, 1) else {
        return MALFORMED;
    };
    let Ok(sess_range) = byte_range(out_session.cast_const(), 1) else {
        return MALFORMED;
    };
    let reply_hdr = match validate_reply_out(out_reply) {
        Ok(h) => h,
        Err(status) => return status,
    };

    let cfg = std::ptr::read(config);
    if let Err(status) = header_ok(cfg.version, cfg.size, size_of::<CtpSessionConfig>()) {
        return status;
    }
    if cfg.reserved != 0 {
        return MALFORMED;
    }
    if cfg.family_op != FAMILY_OP_CURVE_THROUGH_PT {
        return UNSUPPORTED;
    }
    let plane = [
        cfg.cplane_origin,
        cfg.cplane_xaxis,
        cfg.cplane_yaxis,
        cfg.cplane_zaxis,
    ];
    if !plane.iter().flatten().all(|v| v.is_finite()) {
        return MALFORMED;
    }

    let mut input_ranges = vec![cfg_range];
    let unit = match read_borrowed_text(cfg.model_unit, cfg.model_unit_len, &mut input_ranges) {
        Ok(u) if u.is_empty() => "Millimeters".to_owned(),
        Ok(u) => u,
        Err(status) => return status,
    };
    let preselection =
        match read_operands(cfg.preselection, cfg.preselection_len, &mut input_ranges) {
            Ok(ops) => ops,
            Err(status) => return status,
        };

    let mut output_ranges = Vec::with_capacity(4);
    output_ranges.push(sess_range);
    output_ranges.extend_from_slice(&reply_hdr.ranges);
    if let Err(status) = check_no_output_overlap(&output_ranges, &input_ranges) {
        return status;
    }

    let ctx = Context {
        cplane: crate::protocol::CPlane {
            origin: cfg.cplane_origin,
            x: cfg.cplane_xaxis,
            y: cfg.cplane_yaxis,
            z: cfg.cplane_zaxis,
        },
        model_unit: &unit,
        selection: &[],
    };

    guarded(FAILED, |registry| {
        let slot = registry
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(registry.slots.len());
        if slot == MAX_SESSIONS {
            return LIMIT;
        }
        let Some(after) = registry.next.checked_add(1) else {
            return LIMIT;
        };
        let (session, reply) = match Session::create(cfg.document_revision, &preselection, &ctx) {
            Ok(pair) => pair,
            Err(err) => return map_error(err),
        };
        if let Err(status) = write_reply(out_reply, &reply_hdr, &reply) {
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
        std::ptr::write(
            out_session,
            SessionHandle {
                slot: slot as u32 + 1,
                generation,
            },
        );
        OK
    })
}

/// Feed one input event into a live `CurveThroughPt` session.
///
/// # Safety
/// - `input` must point to a readable, initialized `CtpInput`.
/// - For text/unknown-name inputs with `text_len > 0`, `input.text` must point to
///   readable, initialized bytes for `input.text_len` bytes.
/// - For pick/confirm operand inputs with `operands_len > 0`, `input.operands`
///   must point to readable, initialized `CtpOperandInput` records for
///   `input.operands_len` elements, and each operand's `name` must be readable
///   and initialized for its `name_len` bytes.
/// - `out_reply` must point to a `CtpReply` with initialized input header fields
///   (`version`, `size`, `reserved`, `prompt`, `prompt_capacity`, `message`,
///   `message_capacity`) and writable `prompt` / `message` buffers for their
///   declared capacities, disjoint from each other and from all input spans.
#[no_mangle]
pub unsafe extern "C" fn nc_ctp_session_feed(
    session: SessionHandle,
    input: *const CtpInput,
    out_reply: *mut CtpReply,
) -> i32 {
    if input.is_null() {
        return MALFORMED;
    }
    let Ok(in_range) = byte_range(input, 1) else {
        return MALFORMED;
    };
    let reply_hdr = match validate_reply_out(out_reply) {
        Ok(h) => h,
        Err(status) => return status,
    };

    let inp = std::ptr::read(input);
    if let Err(status) = header_ok(inp.version, inp.size, size_of::<CtpInput>()) {
        return status;
    }
    if inp.reserved != 0 {
        return MALFORMED;
    }

    let mut input_ranges = vec![in_range];
    let parsed = match inp.kind {
        CTP_INPUT_ENTER => {
            if !inp.text.is_null()
                || inp.text_len != 0
                || !inp.operands.is_null()
                || inp.operands_len != 0
            {
                return MALFORMED;
            }
            InputV1::Enter
        }
        CTP_INPUT_CANCEL => {
            if !inp.text.is_null()
                || inp.text_len != 0
                || !inp.operands.is_null()
                || inp.operands_len != 0
            {
                return MALFORMED;
            }
            InputV1::Cancel
        }
        CTP_INPUT_TEXT => {
            if !inp.operands.is_null() || inp.operands_len != 0 {
                return MALFORMED;
            }
            let text = match read_borrowed_text(inp.text, inp.text_len, &mut input_ranges) {
                Ok(t) => t,
                Err(status) => return status,
            };
            InputV1::Text(text)
        }
        CTP_INPUT_PICK_OPERAND => {
            if !inp.text.is_null() || inp.text_len != 0 || inp.operands_len != 1 {
                return MALFORMED;
            }
            let mut ops = match read_operands(inp.operands, inp.operands_len, &mut input_ranges) {
                Ok(v) => v,
                Err(status) => return status,
            };
            let Some(op) = ops.pop() else {
                return MALFORMED;
            };
            InputV1::PickOperand(op)
        }
        CTP_INPUT_CONFIRM_OPERANDS => {
            if !inp.text.is_null() || inp.text_len != 0 {
                return MALFORMED;
            }
            let ops = match read_operands(inp.operands, inp.operands_len, &mut input_ranges) {
                Ok(v) => v,
                Err(status) => return status,
            };
            InputV1::ConfirmOperands(ops)
        }
        CTP_INPUT_UNKNOWN_NAMES => {
            if !inp.operands.is_null() || inp.operands_len != 0 {
                return MALFORMED;
            }
            let text = match read_borrowed_text(inp.text, inp.text_len, &mut input_ranges) {
                Ok(t) => t,
                Err(status) => return status,
            };
            let names: Vec<String> = text
                .split('\n')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            if names.is_empty() {
                return MALFORMED;
            }
            InputV1::UnknownNames(names)
        }
        _ => return MALFORMED,
    };

    if let Err(status) = check_no_output_overlap(&reply_hdr.ranges, &input_ranges) {
        return status;
    }

    let ctx = Context::default();
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        if let InputV1::PickOperand(op) = parsed {
            return match entry.session.pick_in_place_with(
                inp.request,
                inp.document_revision,
                op,
                |reply| write_reply(out_reply, &reply_hdr, reply),
            ) {
                Ok(()) => OK,
                Err(status) => status,
            };
        }
        let (next, reply) =
            match entry
                .session
                .feed(inp.request, inp.document_revision, parsed, &ctx)
            {
                Ok(pair) => pair,
                Err(err) => return map_error(err),
            };
        if let Err(status) = write_reply(out_reply, &reply_hdr, &reply) {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Exclusively claim the pending effect for `{request, effect}` at `document_revision`.
///
/// # Safety
/// `claim` must be a valid aligned pointer to `CtpClaim` with caller-initialized
/// input header fields (`version`, `size`, `request`, `effect`, `document_revision`, `reserved`).
#[no_mangle]
pub unsafe extern "C" fn nc_ctp_session_claim(session: SessionHandle, claim: *mut CtpClaim) -> i32 {
    if claim.is_null() || !raw_span_is_valid(claim.cast_const(), 1) {
        return MALFORMED;
    }
    let version = std::ptr::read(addr_of!((*claim).version));
    let size = std::ptr::read(addr_of!((*claim).size));
    if let Err(status) = header_ok(version, size, size_of::<CtpClaim>()) {
        return status;
    }
    let reserved = std::ptr::read(addr_of!((*claim).reserved));
    if reserved != 0 {
        return MALFORMED;
    }
    let request = std::ptr::read(addr_of!((*claim).request));
    let effect = std::ptr::read(addr_of!((*claim).effect));
    let revision = std::ptr::read(addr_of!((*claim).document_revision));

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        let (next, packet) = match entry.session.claim(request, effect, revision) {
            Ok(pair) => pair,
            Err(err) => return map_error(err),
        };
        entry.session = next;
        std::ptr::write(addr_of_mut!((*claim).family_op), packet.family_op);
        std::ptr::write(
            addr_of_mut!((*claim).effect_revision),
            packet.document_revision,
        );
        std::ptr::write(addr_of_mut!((*claim).curve_type), packet.curve_type as u32);
        std::ptr::write(addr_of_mut!((*claim).knot_style), packet.knot_style as u32);
        std::ptr::write(addr_of_mut!((*claim).degree), packet.degree);
        std::ptr::write(
            addr_of_mut!((*claim).point_count),
            packet.points.len() as u32,
        );
        OK
    })
}

/// Read-only typed packet accessor for `{request, effect}`.
///
/// On `CAPACITY`, writes only `point_count`, leaves `input_ids` and `points`
/// untouched, and never advances session state or consumes the effect.
///
/// # Safety
/// `out_packet` and its `input_ids` / `points` output buffers must be valid,
/// aligned, and pairwise non-overlapping for their declared capacities.
#[no_mangle]
pub unsafe extern "C" fn nc_ctp_session_packet(
    session: SessionHandle,
    out_packet: *mut CtpPacketOut,
) -> i32 {
    if out_packet.is_null() {
        return MALFORMED;
    }
    let Ok(struct_range) = byte_range(out_packet.cast_const(), 1) else {
        return MALFORMED;
    };
    let version = std::ptr::read(addr_of!((*out_packet).version));
    let size = std::ptr::read(addr_of!((*out_packet).size));
    if let Err(status) = header_ok(version, size, size_of::<CtpPacketOut>()) {
        return status;
    }
    let reserved = std::ptr::read(addr_of!((*out_packet).reserved));
    if reserved != 0 {
        return MALFORMED;
    }
    let request = std::ptr::read(addr_of!((*out_packet).request));
    let effect = std::ptr::read(addr_of!((*out_packet).effect));
    let input_ids = std::ptr::read(addr_of!((*out_packet).input_ids));
    let input_ids_capacity = std::ptr::read(addr_of!((*out_packet).input_ids_capacity));
    let points = std::ptr::read(addr_of!((*out_packet).points));
    let points_capacity = std::ptr::read(addr_of!((*out_packet).points_capacity));

    let Ok(ids_range) = byte_range(input_ids.cast_const(), input_ids_capacity) else {
        return MALFORMED;
    };
    let Ok(pts_range) = byte_range(points.cast_const(), points_capacity) else {
        return MALFORMED;
    };
    if let Err(status) = check_no_output_overlap(&[struct_range, ids_range, pts_range], &[]) {
        return status;
    }

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let packet = match entry.session.pending_packet(request, effect) {
            Ok(pkt) => pkt,
            Err(err) => return map_error(err),
        };
        let count = packet.points.len();
        if count > input_ids_capacity || count > points_capacity {
            std::ptr::write(addr_of_mut!((*out_packet).point_count), count as u32);
            return CAPACITY;
        }
        if count > 0 {
            std::ptr::copy_nonoverlapping(packet.input_ids.as_ptr(), input_ids, count);
            std::ptr::copy_nonoverlapping(packet.points.as_ptr(), points, count);
        }
        std::ptr::write(addr_of_mut!((*out_packet).family_op), packet.family_op);
        std::ptr::write(addr_of_mut!((*out_packet).flags), packet.flags);
        std::ptr::write(
            addr_of_mut!((*out_packet).document_revision),
            packet.document_revision,
        );
        std::ptr::write(
            addr_of_mut!((*out_packet).curve_type),
            packet.curve_type as u32,
        );
        std::ptr::write(
            addr_of_mut!((*out_packet).knot_style),
            packet.knot_style as u32,
        );
        std::ptr::write(addr_of_mut!((*out_packet).degree), packet.degree);
        std::ptr::write(addr_of_mut!((*out_packet).point_count), count as u32);
        OK
    })
}

/// Report the host/consumer acknowledgement (`APPLIED`, `FAILED`, `CANCELLED`).
///
/// `OUTCOME_APPLIED` requires the effect to have been claimed via
/// [`nc_ctp_session_claim`] and must advance `document_revision`.
/// `OUTCOME_FAILED` and `OUTCOME_CANCELLED` must report the effect's claimed
/// base revision (`effect_revision`), never a newer live document revision.
///
/// # Safety
/// - `result` must point to a readable, initialized `CtpEffectResult`.
/// - When `result.text_len > 0`, `result.text` must point to readable, initialized
///   UTF-8 bytes for `result.text_len` bytes.
/// - `out_reply` must point to a `CtpReply` with initialized input header fields
///   (`version`, `size`, `reserved`, `prompt`, `prompt_capacity`, `message`,
///   `message_capacity`) and writable `prompt` / `message` buffers for their
///   declared capacities, disjoint from each other and from all input spans.
#[no_mangle]
pub unsafe extern "C" fn nc_ctp_session_resolve(
    session: SessionHandle,
    result: *const CtpEffectResult,
    out_reply: *mut CtpReply,
) -> i32 {
    if result.is_null() {
        return MALFORMED;
    }
    let Ok(res_range) = byte_range(result, 1) else {
        return MALFORMED;
    };
    let reply_hdr = match validate_reply_out(out_reply) {
        Ok(h) => h,
        Err(status) => return status,
    };

    let res = std::ptr::read(result);
    if let Err(status) = header_ok(res.version, res.size, size_of::<CtpEffectResult>()) {
        return status;
    }
    if res.reserved != 0 {
        return MALFORMED;
    }

    let mut input_ranges = vec![res_range];
    let text = match read_borrowed_text(res.text, res.text_len, &mut input_ranges) {
        Ok(t) => t,
        Err(status) => return status,
    };

    if let Err(status) = check_no_output_overlap(&reply_hdr.ranges, &input_ranges) {
        return status;
    }

    let outcome = match res.outcome {
        OUTCOME_APPLIED => OutcomeV1::Applied {
            revision: res.document_revision,
            text: &text,
        },
        OUTCOME_FAILED => OutcomeV1::Failed {
            revision: res.document_revision,
            reason: &text,
        },
        OUTCOME_CANCELLED if text.is_empty() => OutcomeV1::Cancelled {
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
            Err(err) => return map_error(err),
        };
        if let Err(status) = write_reply(out_reply, &reply_hdr, &reply) {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Destroy a `CurveThroughPt` session handle in any state.
#[no_mangle]
pub extern "C" fn nc_ctp_session_count() -> u32 {
    guarded(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}

/// Destroy a `CurveThroughPt` session handle; future calls return `STALE`.
#[no_mangle]
pub extern "C" fn nc_ctp_session_destroy(session: SessionHandle) -> i32 {
    guarded(FAILED, |registry| {
        let Some(index) = session.slot.checked_sub(1).map(|i| i as usize) else {
            return STALE;
        };
        let Some(slot) = registry.slots.get_mut(index) else {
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
