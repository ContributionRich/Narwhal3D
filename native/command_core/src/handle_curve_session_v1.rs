//! Family-local `HandleCurve` command-session and typed packet adapter (v1, #692).
//!
//! # Architectural Role (Offline Native Foundation)
//!
//! This module wraps the existing native `HandleCurve` seam and point-state
//! machines in [`narwhal_pure_core::handlecurve`] and
//! [`narwhal_pure_core::handlecurve_spec`] inside a `command_core::protocol`
//! session lifecycle (`create` / `feed` / `claim` / `resolve` / `destroy`) and a
//! version=1, size-tagged packet ABI (`#[repr(C)]`).
//!
//! Production activation in `engine.rs`, `catalog.rs`, `include/command_core.h`,
//! and Python retirement in `narwhal3d/commands.py::HandleCurveCmd` remain
//! explicitly pending until the host exact-curve SDK consumer, Undo/Redo, and
//! save/reload checks are qualified.
//!
//! # Reference & `OURS:` Policy Markers
//!
//! - Measured reference & repo baseline (`commands/handlecurve.htm`,
//!   `narwhal3d/commands.py::HandleCurveCmd`,
//!   `docs/HANDLECURVE_PERSISTENTCLOSE_SHARP_SPEC.md`):
//!   - Prompts: `"Curve point:"`, `"Handle location:"`, `"Next curve point:"`.
//!   - Options: `AutoClose` (toggle, default No), `PersistentClose` (toggle,
//!     default No), `Close` (mode, seam code 1), `Sharp` (mode, seam code 2),
//!     `Undo` (mode).
//!   - `Close` and `Sharp` are visible only when at least two complete
//!     `(anchor, handle)` pairs exist and no anchor is awaiting a handle.
//! - `OURS:` choices:
//!   - Family-local `v1` packet header, request/effect/revision correlation,
//!     two-pass capacity negotiation, returned-action tags, and explicit
//!     preflight/rollback consumer contract.

use crate::protocol::{
    strip, CPlane, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, StepKind,
    Value,
};
use crate::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, INPUT_CANCEL, INPUT_ENTER, INPUT_POINT,
    INPUT_TEXT, INPUT_TEXT_CURSOR, LIMIT, MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED,
    OUTCOME_FAILED, OUT_OF_ORDER, SESSIONS, VERSION_MISMATCH,
};
use narwhal_pure_core::handlecurve::{
    narwhal_pure_core_handlecurve_state_v1, plan_handle_curve_with_mode, HandleCurveError,
    HandleCurvePlan, HandleCurveSeamMode, ACTION_QUERY, PROMPT_CURVE_POINT, PROMPT_HANDLE_LOCATION,
    PROMPT_NEXT_CURVE_POINT, SEAM_NONE,
};
use narwhal_pure_core::handlecurve_spec::{
    build_control_net, AnchorHandle, CommandEvent, ControlNetSpec, HandleCurveSpecSession,
    SeamMode, SessionStatus, SpecError,
};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, OnceLock};

/// Maximum UTF-8 byte length accepted for text inputs and acknowledgement labels.
pub const MAX_TEXT_V1: usize = crate::engine::MAX_TEXT;

/// Maximum `(anchor, handle)` pairs per curve, shared with `narwhal_pure_core`.
pub const MAX_PAIRS_V1: usize = narwhal_pure_core::handlecurve::MAX_ANCHOR_PAIRS;

/// Family/operation discriminator carried in `HandleCurvePacketHeaderV1`.
pub const OP_NONE_V1: u32 = 0;
pub const OP_BUILD_HANDLE_CURVE_V1: u32 = 1;

/// Native seam codes matching `narwhal3d/handlecurve.py` and `pure_core::handlecurve`.
pub const SEAM_OPEN_V1: u32 = 0;
pub const SEAM_SMOOTH_CLOSED_V1: u32 = 1;
pub const SEAM_SHARP_CLOSED_V1: u32 = 2;
pub const SEAM_NONE_V1: u32 = SEAM_NONE as u32;

/// Session reply transition codes.
pub const TRANSITION_PROMPT_V1: u32 = 1;
pub const TRANSITION_EFFECT_V1: u32 = 2;
pub const TRANSITION_DONE_V1: u32 = 3;
pub const TRANSITION_CANCELLED_V1: u32 = 4;
pub const TRANSITION_FAILED_V1: u32 = 5;
pub const TRANSITION_REFUSED_V1: u32 = 6;

/// Controller-aligned returned-action discriminators.
pub const RETURNED_ACTION_PROMPT_V1: u32 = 1;
pub const RETURNED_ACTION_EMIT_EFFECT_V1: u32 = 2;
pub const RETURNED_ACTION_DONE_V1: u32 = 3;
pub const RETURNED_ACTION_CANCEL_V1: u32 = 4;
pub const RETURNED_ACTION_REFUSE_V1: u32 = 5;

/// Reply flag bits.
pub const REPLY_FLAG_HAS_PENDING_ANCHOR_V1: u32 = 1 << 0;
pub const REPLY_FLAG_CAN_CLOSE_V1: u32 = 1 << 1;
pub const REPLY_FLAG_AUTO_CLOSE_V1: u32 = 1 << 2;
pub const REPLY_FLAG_PERSISTENT_CLOSE_V1: u32 = 1 << 3;
pub const REPLY_FLAG_TERMINAL_V1: u32 = 1 << 4;

/// Packet option flag bits.
pub const PACKET_OPT_AUTO_CLOSE_V1: u32 = 1 << 0;
pub const PACKET_OPT_PERSISTENT_CLOSE_V1: u32 = 1 << 1;

/// Additional status code when the session handle is unknown/destroyed or revision is older.
pub const STALE_V1: i32 = crate::STALE;

/// Canonical `command_core::protocol::Descriptor` for `HandleCurve`.
pub fn handle_curve_descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: "HandleCurve".into(),
            steps: vec![("Curve point:".into(), StepKind::Point)],
            variable_points: true,
            options: vec![
                OptionSpec {
                    name: "AutoClose".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                OptionSpec {
                    name: "PersistentClose".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                OptionSpec {
                    name: "Close".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Sharp".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Undo".into(),
                    kind: OptionKind::Mode,
                    default: None,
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

/// Session lifecycle error mapped to `command_core` status codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionErrorV1 {
    Malformed,
    VersionMismatch,
    Stale,
    Duplicate,
    OutOfOrder,
    Busy,
    Closed,
    Limit,
}

impl SessionErrorV1 {
    /// Convert to `command_core` status integer.
    pub fn code(self) -> i32 {
        match self {
            Self::Malformed => MALFORMED,
            Self::VersionMismatch => VERSION_MISMATCH,
            Self::Stale => STALE_V1,
            Self::Duplicate => DUPLICATE,
            Self::OutOfOrder => OUT_OF_ORDER,
            Self::Busy => BUSY,
            Self::Closed => CLOSED,
            Self::Limit => LIMIT,
        }
    }
}

/// Typed returned action emitted by one session transition.
#[derive(Clone, Debug, PartialEq)]
pub enum ReturnedActionV1 {
    Prompt {
        prompt: String,
        message: String,
    },
    EmitEffect {
        effect_id: u64,
        base_revision: u64,
        seam_mode: SeamMode,
        pair_count: usize,
    },
    Done {
        message: String,
    },
    Cancel {
        message: String,
    },
    Refuse {
        message: String,
        terminal: bool,
    },
}

/// Transition kind for [`ReplyV1`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum TransitionV1 {
    Prompt = TRANSITION_PROMPT_V1,
    Effect = TRANSITION_EFFECT_V1,
    Done = TRANSITION_DONE_V1,
    Cancelled = TRANSITION_CANCELLED_V1,
    Failed = TRANSITION_FAILED_V1,
    Refused = TRANSITION_REFUSED_V1,
}

/// Claimable typed packet emitted when a HandleCurve build is ready.
#[derive(Clone, Debug, PartialEq)]
pub struct HandleCurvePacketV1 {
    pub version: u32,
    pub family_op: u32,
    pub seam_mode: SeamMode,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub auto_close: bool,
    pub persistent_close: bool,
    pub auto_close_tol: f64,
    pub pairs: Vec<AnchorHandle>,
}

impl HandleCurvePacketV1 {
    /// Validate packet invariants and materialize the exact control net via `pure_core`.
    pub fn build_exact_control_net(&self) -> Result<ControlNetSpec, SpecError> {
        if self.version != ABI_VERSION
            || self.family_op != OP_BUILD_HANDLE_CURVE_V1
            || !self.auto_close_tol.is_finite()
            || self.auto_close_tol <= 0.0
        {
            return Err(SpecError::InvalidTolerance);
        }
        build_control_net(&self.pairs, self.seam_mode)
    }

    /// Materialize the exact control net through `plan_handle_curve_with_mode`.
    pub fn plan_exact_curve(&self) -> Result<HandleCurvePlan, HandleCurveError> {
        if self.version != ABI_VERSION || self.family_op != OP_BUILD_HANDLE_CURVE_V1 {
            return Err(HandleCurveError::InvalidCount);
        }
        let mut flat = Vec::with_capacity(self.pairs.len().saturating_mul(2));
        for pair in &self.pairs {
            flat.push(pair.anchor);
            flat.push(pair.handle);
        }
        plan_handle_curve_with_mode(&flat, to_pure_seam(self.seam_mode))
    }
}

/// Host/consumer acknowledgement for a claimed or pending effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectOutcomeV1<'a> {
    Applied { revision: u64, label: &'a str },
    Failed { revision: u64, reason: &'a str },
    Cancelled { revision: u64 },
}

/// Reply returned from `create`, `feed`, and `resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplyV1 {
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: TransitionV1,
    pub action: ReturnedActionV1,
    pub prompt: String,
    pub message: String,
    pub effect_id: u64,
    pub effect_revision: u64,
    pub family_op: u32,
    pub seam_mode: Option<SeamMode>,
    pub pair_count: usize,
    pub has_pending_anchor: bool,
    pub can_close: bool,
    pub auto_close: bool,
    pub persistent_close: bool,
    pub terminal: bool,
}

/// Read-only snapshot of live `HandleCurveSessionV1` state.
#[derive(Clone, Debug, PartialEq)]
pub struct StateSnapshotV1 {
    pub prompt_kind: u8,
    pub can_close: bool,
    pub preview_seam: u8,
    pub pending_anchor: Option<[f64; 3]>,
    pub auto_close: bool,
    pub persistent_close: bool,
    pub pairs: Vec<AnchorHandle>,
}

/// Host input fed to [`HandleCurveSessionV1::feed`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionInputV1<'a> {
    Enter,
    Cancel,
    Text(&'a str),
    Point([f64; 3]),
    TextWithCursor(&'a str, [f64; 3]),
}

#[derive(Clone, Debug, PartialEq)]
struct PendingEffect {
    packet: HandleCurvePacketV1,
    claimed: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Lifecycle {
    Active,
    Awaiting(PendingEffect),
    Finished,
}

/// Immutable-transition command session for `HandleCurve` reusing
/// `command_core::protocol::Protocol` and `narwhal_pure_core::handlecurve*`.
#[derive(Clone, Debug)]
pub struct HandleCurveSessionV1 {
    protocol: Protocol,
    spec: HandleCurveSpecSession,
    lifecycle: Lifecycle,
    last_request: u64,
    observed_revision: u64,
    next_effect_id: u64,
    resolved_effect: Option<(u64, u64)>,
}

fn to_pure_seam(mode: SeamMode) -> HandleCurveSeamMode {
    match mode {
        SeamMode::Open => HandleCurveSeamMode::Open,
        SeamMode::SmoothClosed => HandleCurveSeamMode::SmoothClosed,
        SeamMode::SharpClosed => HandleCurveSeamMode::SharpClosed,
    }
}

fn seam_code(mode: SeamMode) -> u32 {
    match mode {
        SeamMode::Open => SEAM_OPEN_V1,
        SeamMode::SmoothClosed => SEAM_SMOOTH_CLOSED_V1,
        SeamMode::SharpClosed => SEAM_SHARP_CLOSED_V1,
    }
}

fn is_finite_pt(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn is_finite_cplane(cplane: &CPlane) -> bool {
    [cplane.origin, cplane.x, cplane.y, cplane.z]
        .iter()
        .flatten()
        .all(|v| v.is_finite())
}

fn flat_points(pairs: &[AnchorHandle], pending: Option<[f64; 3]>) -> Vec<f64> {
    let extra = usize::from(pending.is_some());
    let mut out = Vec::with_capacity((pairs.len() * 2 + extra) * 3);
    for pair in pairs {
        out.extend_from_slice(&pair.anchor);
        out.extend_from_slice(&pair.handle);
    }
    if let Some(a) = pending {
        out.extend_from_slice(&a);
    }
    out
}

fn query_pure_core_state(
    pairs: &[AnchorHandle],
    pending: Option<[f64; 3]>,
    auto_close: bool,
    persistent_close: bool,
    auto_close_tol: f64,
) -> (u8, bool, u8) {
    let flat = flat_points(pairs, pending);
    let point_count = pairs.len() * 2 + usize::from(pending.is_some());
    let ptr = if point_count == 0 {
        std::ptr::null()
    } else {
        flat.as_ptr()
    };
    let mut out_state = [0u8; 6];
    // SAFETY: `flat` has `point_count * 3` finite f64 elements and `out_state` is
    // a distinct 6-byte stack array.
    let rc = unsafe {
        narwhal_pure_core_handlecurve_state_v1(
            ptr,
            point_count,
            u8::from(auto_close),
            u8::from(persistent_close),
            auto_close_tol,
            ACTION_QUERY,
            std::ptr::null(),
            out_state.as_mut_ptr(),
        )
    };
    if rc == 0 {
        (out_state[0], out_state[1] != 0, out_state[2])
    } else {
        let prompt_kind = if pending.is_some() {
            PROMPT_HANDLE_LOCATION
        } else if pairs.is_empty() {
            PROMPT_CURVE_POINT
        } else {
            PROMPT_NEXT_CURVE_POINT
        };
        let can_close = pending.is_none() && pairs.len() >= 2;
        let preview_seam = if pairs.len() < 2 {
            SEAM_NONE
        } else if persistent_close {
            SEAM_SMOOTH_CLOSED_V1 as u8
        } else {
            SEAM_OPEN_V1 as u8
        };
        (prompt_kind, can_close, preview_seam)
    }
}

fn spec_error_message(err: SpecError, prefix: Option<&str>) -> String {
    match (err, prefix) {
        (SpecError::MissingHandleForAnchor, Some(op)) => {
            format!("HandleCurve: pick a handle for every curve point before {op}")
        }
        (SpecError::MissingHandleForAnchor, None) => {
            "HandleCurve: pick a handle for every curve point".into()
        }
        (SpecError::TooFewPairs, Some(op)) => {
            format!("HandleCurve: {op} needs at least 2 curve point/handle pairs")
        }
        (SpecError::TooFewPairs, None) => {
            "HandleCurve: at least two curve points are required".into()
        }
        (SpecError::DegenerateClosingSpan, _) => "HandleCurve: closing span is degenerate".into(),
        (SpecError::NonFiniteCoordinate, _) => {
            "HandleCurve: handle curve points must be finite".into()
        }
        (SpecError::TooManyPairs, _) => {
            "HandleCurve: too many points (limit 50,000 anchor/handle pairs)".into()
        }
        (SpecError::InvalidTolerance, _) => {
            "HandleCurve: auto_close_tol must be finite and positive".into()
        }
        (SpecError::SessionAlreadyFinished, _) => "HandleCurve: session is already finished".into(),
    }
}

impl HandleCurveSessionV1 {
    /// Start a new `HandleCurve` command session at `document_revision`.
    pub fn new(
        document_revision: u64,
        auto_close: bool,
        persistent_close: bool,
        auto_close_tol: f64,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let mut spec =
            HandleCurveSpecSession::new(auto_close_tol).map_err(|_| SessionErrorV1::Malformed)?;
        spec.auto_close = auto_close;
        spec.persistent_close = persistent_close;
        let mut protocol = Protocol::new(handle_curve_descriptor());
        protocol.set_option_value("AutoClose", Value::Bool(auto_close));
        protocol.set_option_value("PersistentClose", Value::Bool(persistent_close));
        let _ = protocol.begin(&Context::default());
        let session = Self {
            protocol,
            spec,
            lifecycle: Lifecycle::Active,
            last_request: 0,
            observed_revision: document_revision,
            next_effect_id: 1,
            resolved_effect: None,
        };
        let prompt = session.current_prompt();
        let reply = session.build_reply(
            0,
            document_revision,
            TransitionV1::Prompt,
            ReturnedActionV1::Prompt {
                prompt: prompt.clone(),
                message: String::new(),
            },
            String::new(),
            None,
            false,
        );
        Ok((session, reply))
    }

    /// True once the session reached a terminal state (`Done`, `Cancelled`, `Failed`, or terminal `Refused`).
    pub fn is_finished(&self) -> bool {
        matches!(self.lifecycle, Lifecycle::Finished)
    }

    /// Current formatted command prompt, hiding `Close` and `Sharp` until two complete pairs exist.
    pub fn current_prompt(&self) -> String {
        let (prompt_kind, can_close, _) = query_pure_core_state(
            &self.spec.pairs,
            self.spec.pending_anchor,
            self.spec.auto_close,
            self.spec.persistent_close,
            self.spec.auto_close_tol,
        );
        let base = match prompt_kind {
            PROMPT_HANDLE_LOCATION => "Handle location:",
            PROMPT_NEXT_CURVE_POINT => "Next curve point:",
            _ => "Curve point:",
        };
        let shown: &[usize] = if can_close {
            &[0, 1, 2, 3, 4]
        } else {
            &[0, 1, 4]
        };
        self.protocol
            .prompt_with_base_and_options(Some(base), Some(shown))
    }

    /// Read-only snapshot of live session state, backed by `pure_core::handlecurve`.
    pub fn snapshot(&self) -> StateSnapshotV1 {
        let (prompt_kind, can_close, preview_seam) = query_pure_core_state(
            &self.spec.pairs,
            self.spec.pending_anchor,
            self.spec.auto_close,
            self.spec.persistent_close,
            self.spec.auto_close_tol,
        );
        StateSnapshotV1 {
            prompt_kind,
            can_close,
            preview_seam,
            pending_anchor: self.spec.pending_anchor,
            auto_close: self.spec.auto_close,
            persistent_close: self.spec.persistent_close,
            pairs: self.spec.pairs.clone(),
        }
    }

    /// Live preview control net via `handlecurve_spec::HandleCurveSpecSession`.
    pub fn preview_control_net(
        &self,
        cursor: Option<[f64; 3]>,
    ) -> Result<Option<ControlNetSpec>, SpecError> {
        self.spec.preview_control_net(cursor)
    }

    /// Apply one input without mutating `self` on refusal.
    pub fn feed(
        &self,
        request_id: u64,
        document_revision: u64,
        input: SessionInputV1<'_>,
        context: &Context<'_>,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        if !is_finite_cplane(&context.cplane)
            || context.model_unit.is_empty()
            || context.model_unit.len() > MAX_TEXT_V1
            || context.model_unit.contains('\0')
        {
            return Err(SessionErrorV1::Malformed);
        }
        match input {
            SessionInputV1::Point(p) | SessionInputV1::TextWithCursor(_, p) if !is_finite_pt(p) => {
                return Err(SessionErrorV1::Malformed);
            }
            SessionInputV1::Text(t) | SessionInputV1::TextWithCursor(t, _)
                if t.len() > MAX_TEXT_V1 || t.contains('\0') =>
            {
                return Err(SessionErrorV1::Malformed);
            }
            _ => {}
        }
        match self.lifecycle {
            Lifecycle::Finished => return Err(SessionErrorV1::Closed),
            Lifecycle::Awaiting(_) => return Err(SessionErrorV1::Busy),
            Lifecycle::Active => {}
        }
        if request_id == 0 {
            return Err(SessionErrorV1::Malformed);
        }
        if request_id == self.last_request {
            return Err(SessionErrorV1::Duplicate);
        }
        if request_id < self.last_request {
            return Err(SessionErrorV1::OutOfOrder);
        }
        if document_revision < self.observed_revision {
            return Err(SessionErrorV1::Stale);
        }

        let mut next = self.clone();
        next.last_request = request_id;
        next.observed_revision = document_revision;

        match input {
            SessionInputV1::Cancel => {
                next.lifecycle = Lifecycle::Finished;
                let msg = "HandleCurve cancelled".to_string();
                let reply = next.build_reply(
                    request_id,
                    document_revision,
                    TransitionV1::Cancelled,
                    ReturnedActionV1::Cancel {
                        message: msg.clone(),
                    },
                    msg,
                    None,
                    true,
                );
                Ok((next, reply))
            }
            SessionInputV1::Enter => next.handle_enter(request_id, document_revision),
            SessionInputV1::Point(pt) => {
                if next.protocol.has_pending_option() {
                    return Err(SessionErrorV1::Malformed);
                }
                next.handle_pick_point(request_id, document_revision, pt)
            }
            SessionInputV1::Text(line) | SessionInputV1::TextWithCursor(line, _) => {
                next.handle_text(request_id, document_revision, line, context)
            }
        }
    }

    fn handle_text(
        mut self,
        request_id: u64,
        document_revision: u64,
        line: &str,
        context: &Context<'_>,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let trimmed = strip(line);
        if self.protocol.has_pending_option() {
            let (step, opt_event) = self.protocol.feed_text_with_option_event(trimmed, context);
            if let Some(OptionEvent::Set(name, value)) = opt_event {
                return self.apply_option_set(
                    request_id,
                    document_revision,
                    &name,
                    value,
                    step.message,
                );
            }
            let msg = step.message.unwrap_or_default();
            let prompt = self.current_prompt();
            let reply = self.build_reply(
                request_id,
                document_revision,
                TransitionV1::Prompt,
                ReturnedActionV1::Prompt {
                    prompt,
                    message: msg.clone(),
                },
                msg,
                None,
                false,
            );
            return Ok((self, reply));
        }

        if trimmed.is_empty() {
            return self.handle_enter(request_id, document_revision);
        }

        let (step, opt_event) = self.protocol.feed_text_with_option_event(trimmed, context);
        match opt_event {
            Some(OptionEvent::Set(name, value)) => {
                self.apply_option_set(request_id, document_revision, &name, value, step.message)
            }
            Some(OptionEvent::Mode(name)) => self.handle_mode(request_id, document_revision, &name),
            None => {
                if self.protocol.has_pending_option() || step.message.is_some() {
                    // Option prompt or parse error: `protocol` already left `args` untouched on error.
                    let msg = step.message.unwrap_or_default();
                    let reply = self.prompt_reply(request_id, document_revision, msg);
                    return Ok((self, reply));
                }
                // `protocol` parsed a valid point and pushed it onto `protocol.args`.
                let Some(&crate::protocol::Arg::Point(pt)) = self.protocol.args.last() else {
                    return Err(SessionErrorV1::Malformed);
                };
                if !is_finite_pt(pt) {
                    self.protocol.retract();
                    let msg = spec_error_message(SpecError::NonFiniteCoordinate, None);
                    let reply = self.refuse_reply(request_id, document_revision, msg, false);
                    return Ok((self, reply));
                }
                // Rewind protocol.args once and let `handle_pick_point` push iff kept.
                self.protocol.retract();
                self.handle_pick_point(request_id, document_revision, pt)
            }
        }
    }

    fn apply_option_set(
        mut self,
        request_id: u64,
        document_revision: u64,
        name: &str,
        value: Value,
        default_msg: Option<String>,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let Value::Bool(flag) = value else {
            return Err(SessionErrorV1::Malformed);
        };
        let prev = match name {
            "AutoClose" => self.spec.auto_close,
            "PersistentClose" => self.spec.persistent_close,
            _ => return Err(SessionErrorV1::Malformed),
        };
        let event = match name {
            "AutoClose" => CommandEvent::ToggleAutoClose(Some(flag)),
            "PersistentClose" => CommandEvent::TogglePersistentClose(Some(flag)),
            _ => return Err(SessionErrorV1::Malformed),
        };
        if let Err(err) = self.spec.apply(event) {
            self.protocol.set_option_value(name, Value::Bool(prev));
            let msg = spec_error_message(err, None);
            let reply = self.refuse_reply(request_id, document_revision, msg, false);
            return Ok((self, reply));
        }
        let msg =
            default_msg.unwrap_or_else(|| format!("{name}={}", if flag { "Yes" } else { "No" }));
        let reply = self.prompt_reply(request_id, document_revision, msg);
        Ok((self, reply))
    }

    fn handle_mode(
        mut self,
        request_id: u64,
        document_revision: u64,
        name: &str,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        match name {
            "Undo" => {
                let outcome = match self.spec.apply(CommandEvent::Undo) {
                    Ok(out) => out,
                    Err(err) => {
                        let msg = spec_error_message(err, None);
                        let reply = self.refuse_reply(request_id, document_revision, msg, false);
                        return Ok((self, reply));
                    }
                };
                if !self.protocol.args.is_empty() {
                    self.protocol.retract();
                }
                let reply = self.prompt_reply(request_id, document_revision, outcome.message);
                Ok((self, reply))
            }
            "Close" => self.try_close_mode(
                request_id,
                document_revision,
                SeamMode::SmoothClosed,
                "Close",
            ),
            "Sharp" => self.try_close_mode(
                request_id,
                document_revision,
                SeamMode::SharpClosed,
                "Sharp",
            ),
            _ => {
                let msg = format!("HandleCurve: the {name} option is not implemented yet");
                let reply = self.refuse_reply(request_id, document_revision, msg, false);
                Ok((self, reply))
            }
        }
    }

    fn handle_pick_point(
        mut self,
        request_id: u64,
        document_revision: u64,
        pt: [f64; 3],
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let outcome = match self.spec.apply(CommandEvent::PickPoint(pt)) {
            Ok(out) => out,
            Err(err) => {
                let msg = spec_error_message(err, None);
                let reply = self.refuse_reply(request_id, document_revision, msg, false);
                return Ok((self, reply));
            }
        };
        if outcome.done {
            // AutoClose closed smoothly without retaining `pt`.
            return self.emit_build_effect(request_id, document_revision, SeamMode::SmoothClosed);
        }
        self.protocol.advance_arg(crate::protocol::Arg::Point(pt));
        let reply = self.prompt_reply(request_id, document_revision, outcome.message);
        Ok((self, reply))
    }

    fn try_close_mode(
        mut self,
        request_id: u64,
        document_revision: u64,
        seam_mode: SeamMode,
        label: &str,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        if self.spec.pending_anchor.is_some() {
            let msg = spec_error_message(SpecError::MissingHandleForAnchor, Some("closing"));
            let reply = self.refuse_reply(request_id, document_revision, msg, false);
            return Ok((self, reply));
        }
        if self.spec.pairs.len() < 2 {
            let msg = spec_error_message(SpecError::TooFewPairs, Some(label));
            let reply = self.refuse_reply(request_id, document_revision, msg, false);
            return Ok((self, reply));
        }
        let event = match seam_mode {
            SeamMode::SharpClosed => CommandEvent::Sharp,
            SeamMode::SmoothClosed => CommandEvent::Close,
            SeamMode::Open => return Err(SessionErrorV1::Malformed),
        };
        if let Err(err) = self.spec.apply(event) {
            let msg = spec_error_message(err, Some(label));
            let reply = self.refuse_reply(request_id, document_revision, msg, false);
            return Ok((self, reply));
        }
        self.emit_build_effect(request_id, document_revision, seam_mode)
    }

    fn handle_enter(
        mut self,
        request_id: u64,
        document_revision: u64,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        // Incomplete-pair guard: refuse when an anchor lacks its outgoing handle.
        if self.spec.pending_anchor.is_some() {
            self.spec.status = SessionStatus::Refused(SpecError::MissingHandleForAnchor);
            self.lifecycle = Lifecycle::Finished;
            let msg = spec_error_message(SpecError::MissingHandleForAnchor, None);
            let reply = self.refuse_reply(request_id, document_revision, msg, true);
            return Ok((self, reply));
        }
        if self.spec.pairs.len() < 2 {
            self.spec.status = SessionStatus::Refused(SpecError::TooFewPairs);
            self.lifecycle = Lifecycle::Finished;
            let msg = spec_error_message(SpecError::TooFewPairs, None);
            let reply = self.refuse_reply(request_id, document_revision, msg, true);
            return Ok((self, reply));
        }
        let mode = if self.spec.persistent_close {
            SeamMode::SmoothClosed
        } else {
            SeamMode::Open
        };
        if let Err(err) = self.spec.apply(CommandEvent::Enter) {
            self.lifecycle = Lifecycle::Finished;
            let msg = spec_error_message(err, None);
            let reply = self.refuse_reply(request_id, document_revision, msg, true);
            return Ok((self, reply));
        }
        self.emit_build_effect(request_id, document_revision, mode)
    }

    fn prompt_reply(&self, request_id: u64, document_revision: u64, message: String) -> ReplyV1 {
        let prompt = self.current_prompt();
        self.build_reply(
            request_id,
            document_revision,
            TransitionV1::Prompt,
            ReturnedActionV1::Prompt {
                prompt,
                message: message.clone(),
            },
            message,
            None,
            false,
        )
    }

    fn refuse_reply(
        &self,
        request_id: u64,
        document_revision: u64,
        message: String,
        terminal: bool,
    ) -> ReplyV1 {
        self.build_reply(
            request_id,
            document_revision,
            TransitionV1::Refused,
            ReturnedActionV1::Refuse {
                message: message.clone(),
                terminal,
            },
            message,
            None,
            terminal,
        )
    }

    fn emit_build_effect(
        mut self,
        request_id: u64,
        document_revision: u64,
        seam_mode: SeamMode,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let pairs = self.spec.pairs.clone();
        let effect_id = self.next_effect_id;
        let next_effect_id = effect_id.checked_add(1).ok_or(SessionErrorV1::Limit)?;
        let packet = HandleCurvePacketV1 {
            version: ABI_VERSION,
            family_op: OP_BUILD_HANDLE_CURVE_V1,
            seam_mode,
            request_id,
            effect_id,
            document_revision,
            auto_close: self.spec.auto_close,
            persistent_close: self.spec.persistent_close,
            auto_close_tol: self.spec.auto_close_tol,
            pairs,
        };
        if packet.plan_exact_curve().is_err() {
            self.lifecycle = Lifecycle::Finished;
            let reply = self.refuse_reply(
                request_id,
                document_revision,
                "HandleCurve: unable to plan curve".to_string(),
                true,
            );
            return Ok((self, reply));
        }
        let pair_count = packet.pairs.len();
        self.next_effect_id = next_effect_id;
        self.lifecycle = Lifecycle::Awaiting(PendingEffect {
            packet: packet.clone(),
            claimed: false,
        });
        let reply = self.build_reply(
            request_id,
            document_revision,
            TransitionV1::Effect,
            ReturnedActionV1::EmitEffect {
                effect_id,
                base_revision: document_revision,
                seam_mode,
                pair_count,
            },
            String::new(),
            Some(&packet),
            false,
        );
        Ok((self, reply))
    }

    /// Exclusively claim the pending effect packet for publication.
    pub fn claim(
        &self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<(Self, HandleCurvePacketV1), SessionErrorV1> {
        let Lifecycle::Awaiting(pending) = &self.lifecycle else {
            return Err(SessionErrorV1::Stale);
        };
        if pending.packet.request_id != request_id || pending.packet.effect_id != effect_id {
            return Err(SessionErrorV1::Stale);
        }
        if pending.claimed {
            return Err(SessionErrorV1::Duplicate);
        }
        if document_revision != pending.packet.document_revision {
            return Err(SessionErrorV1::Stale);
        }
        let mut next = self.clone();
        next.lifecycle = Lifecycle::Awaiting(PendingEffect {
            packet: pending.packet.clone(),
            claimed: true,
        });
        Ok((next, pending.packet.clone()))
    }

    /// Acknowledge the outcome of the pending effect (`APPLIED`, `FAILED`, or `CANCELLED`).
    pub fn resolve(
        &self,
        request_id: u64,
        effect_id: u64,
        outcome: EffectOutcomeV1<'_>,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let pending = match &self.lifecycle {
            Lifecycle::Awaiting(pending) => pending,
            Lifecycle::Finished => {
                return Err(if self.resolved_effect == Some((request_id, effect_id)) {
                    SessionErrorV1::Duplicate
                } else if effect_id != 0 && effect_id < self.next_effect_id {
                    SessionErrorV1::Stale
                } else {
                    SessionErrorV1::Closed
                });
            }
            Lifecycle::Active => return Err(SessionErrorV1::Stale),
        };
        if pending.packet.request_id != request_id || pending.packet.effect_id != effect_id {
            return Err(SessionErrorV1::Stale);
        }
        let base_rev = pending.packet.document_revision;
        let seam = pending.packet.seam_mode;
        let mut next = self.clone();
        match outcome {
            EffectOutcomeV1::Applied { revision, label } => {
                if label.len() > MAX_TEXT_V1 || label.contains('\0') {
                    return Err(SessionErrorV1::Malformed);
                }
                let label = strip(label);
                if revision <= base_rev || label.is_empty() {
                    return Err(SessionErrorV1::Malformed);
                }
                next.observed_revision = revision;
                next.resolved_effect = Some((request_id, effect_id));
                next.lifecycle = Lifecycle::Finished;
                let msg = match seam {
                    SeamMode::SharpClosed => {
                        format!("Created {label} (sharp closed cubic NURBS)")
                    }
                    SeamMode::Open | SeamMode::SmoothClosed => {
                        format!("Created {label} (C1 cubic NURBS)")
                    }
                };
                let reply = next.build_reply(
                    request_id,
                    revision,
                    TransitionV1::Done,
                    ReturnedActionV1::Done {
                        message: msg.clone(),
                    },
                    msg,
                    Some(&pending.packet),
                    true,
                );
                Ok((next, reply))
            }
            EffectOutcomeV1::Failed { revision, reason } => {
                if revision != base_rev || reason.len() > MAX_TEXT_V1 || reason.contains('\0') {
                    return Err(SessionErrorV1::Malformed);
                }
                next.resolved_effect = Some((request_id, effect_id));
                next.lifecycle = Lifecycle::Finished;
                let msg = if strip(reason).is_empty() {
                    "Error: the document refused the change".to_string()
                } else {
                    format!("Error: {reason}")
                };
                let reply = next.build_reply(
                    request_id,
                    revision,
                    TransitionV1::Failed,
                    ReturnedActionV1::Refuse {
                        message: msg.clone(),
                        terminal: true,
                    },
                    msg,
                    Some(&pending.packet),
                    true,
                );
                Ok((next, reply))
            }
            EffectOutcomeV1::Cancelled { revision } => {
                if revision != base_rev {
                    return Err(SessionErrorV1::Malformed);
                }
                next.resolved_effect = Some((request_id, effect_id));
                next.lifecycle = Lifecycle::Finished;
                let msg = "HandleCurve cancelled".to_string();
                let reply = next.build_reply(
                    request_id,
                    revision,
                    TransitionV1::Cancelled,
                    ReturnedActionV1::Cancel {
                        message: msg.clone(),
                    },
                    msg,
                    Some(&pending.packet),
                    true,
                );
                Ok((next, reply))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_reply(
        &self,
        request_id: u64,
        document_revision: u64,
        transition: TransitionV1,
        action: ReturnedActionV1,
        message: String,
        packet: Option<&HandleCurvePacketV1>,
        terminal: bool,
    ) -> ReplyV1 {
        let (_, can_close, _) = query_pure_core_state(
            &self.spec.pairs,
            self.spec.pending_anchor,
            self.spec.auto_close,
            self.spec.persistent_close,
            self.spec.auto_close_tol,
        );
        let prompt = if terminal || transition == TransitionV1::Effect {
            String::new()
        } else {
            self.current_prompt()
        };
        ReplyV1 {
            request_id,
            document_revision,
            transition,
            action,
            prompt,
            message,
            effect_id: packet.map_or(0, |p| p.effect_id),
            effect_revision: packet.map_or(0, |p| p.document_revision),
            family_op: packet.map_or(OP_NONE_V1, |p| p.family_op),
            seam_mode: packet.map(|p| p.seam_mode),
            pair_count: packet.map_or(self.spec.pairs.len(), |p| p.pairs.len()),
            has_pending_anchor: self.spec.pending_anchor.is_some(),
            can_close,
            auto_close: self.spec.auto_close,
            persistent_close: self.spec.persistent_close,
            terminal,
        }
    }
}

/// Exact consumer interface for offline verification of claimed `HandleCurvePacketV1`
/// execution, preflight, rollback, and Undo/Redo invariants.
pub trait HandleCurveConsumerV1 {
    /// Preflight and apply one claimed packet, returning `(new_revision, label)` or failure reason.
    fn apply_packet(&mut self, packet: &HandleCurvePacketV1) -> Result<(u64, String), String>;
}

/// Error returned by [`execute_claimed_packet_v1`].
///
/// If `consumer.apply_packet` already mutated the document and [`HandleCurveSessionV1::resolve`]
/// subsequently rejected the returned metadata, `claimed_session` is preserved so the caller
/// can retry `resolve` without re-applying the effect.
#[derive(Clone, Debug)]
pub struct ExecutionErrorV1 {
    pub error: SessionErrorV1,
    pub claimed_session: Option<Box<HandleCurveSessionV1>>,
}

/// Drive one claimed packet through a consumer and resolve the session with its outcome.
pub fn execute_claimed_packet_v1(
    session: &HandleCurveSessionV1,
    request_id: u64,
    effect_id: u64,
    document_revision: u64,
    consumer: &mut dyn HandleCurveConsumerV1,
) -> Result<(HandleCurveSessionV1, ReplyV1), ExecutionErrorV1> {
    let (claimed_session, packet) = session
        .claim(request_id, effect_id, document_revision)
        .map_err(|error| ExecutionErrorV1 {
            error,
            claimed_session: None,
        })?;
    let resolved = match consumer.apply_packet(&packet) {
        Ok((new_revision, label)) => claimed_session.resolve(
            request_id,
            effect_id,
            EffectOutcomeV1::Applied {
                revision: new_revision,
                label: &label,
            },
        ),
        Err(reason) => claimed_session.resolve(
            request_id,
            effect_id,
            EffectOutcomeV1::Failed {
                revision: packet.document_revision,
                reason: &reason,
            },
        ),
    };
    resolved.map_err(|error| ExecutionErrorV1 {
        error,
        claimed_session: Some(Box::new(claimed_session)),
    })
}

// ---------------------------------------------------------------------------
// Versioned C-ABI records and functions (family-local, no #[no_mangle] yet)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct HandleCurveSessionHandleV1 {
    pub slot: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandleCurveAnchorPairV1 {
    pub anchor: [f64; 3],
    pub handle: [f64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HandleCurveSessionConfigV1 {
    pub version: u32,
    pub size: u32,
    pub auto_close: u8,
    pub persistent_close: u8,
    pub reserved_u8: [u8; 2],
    pub reserved: u32,
    pub document_revision: u64,
    pub auto_close_tol: f64,
    pub cplane_origin: [f64; 3],
    pub cplane_xaxis: [f64; 3],
    pub cplane_yaxis: [f64; 3],
    pub cplane_zaxis: [f64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HandleCurveInputRecordV1 {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    pub reserved: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub point: [f64; 3],
    pub text: *const u8,
    pub text_len: usize,
    pub model_unit: *const u8,
    pub model_unit_len: usize,
    pub cplane_origin: [f64; 3],
    pub cplane_xaxis: [f64; 3],
    pub cplane_yaxis: [f64; 3],
    pub cplane_zaxis: [f64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandleCurveReplyRecordV1 {
    pub version: u32,
    pub size: u32,
    pub transition: u32,
    pub action: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub effect_id: u64,
    pub effect_revision: u64,
    pub family_op: u32,
    pub seam_mode: u32,
    pub pair_count: u32,
    pub flags: u32,
    pub prompt_len: usize,
    pub message_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HandleCurveClaimRequestV1 {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub reserved2: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandleCurvePacketHeaderV1 {
    pub version: u32,
    pub size: u32,
    pub family_op: u32,
    pub seam_mode: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub option_flags: u32,
    pub pair_count: u32,
    pub auto_close_tol: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HandleCurveEffectResultV1 {
    pub version: u32,
    pub size: u32,
    pub outcome: u32,
    pub reserved: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub text: *const u8,
    pub text_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandleCurveStateSnapshotRecordV1 {
    pub version: u32,
    pub size: u32,
    pub prompt_kind: u32,
    pub can_close: u32,
    pub preview_seam: u32,
    pub has_pending_anchor: u32,
    pub auto_close: u32,
    pub persistent_close: u32,
    pub pair_count: u32,
    pub reserved: u32,
    pub pending_anchor: [f64; 3],
}

#[derive(Clone, Copy)]
struct ByteSpan {
    start: usize,
    end: usize,
}

fn byte_span<T>(ptr: *const T, count: usize) -> Option<ByteSpan> {
    let bytes = count.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    if count > 0 {
        if ptr.is_null() || !start.is_multiple_of(align_of::<T>()) {
            return None;
        }
    } else if !ptr.is_null() && !start.is_multiple_of(align_of::<T>()) {
        return None;
    }
    let end = start.checked_add(bytes)?;
    Some(ByteSpan { start, end })
}

fn spans_overlap(a: ByteSpan, b: ByteSpan) -> bool {
    a.start < a.end && b.start < b.end && a.start < b.end && b.start < a.end
}

fn disjoint_spans(spans: &[ByteSpan]) -> bool {
    for (i, &a) in spans.iter().enumerate() {
        for &b in spans.get(i + 1..).unwrap_or(&[]) {
            if spans_overlap(a, b) {
                return false;
            }
        }
    }
    true
}

fn check_header(version: u32, size: u32, expected: usize) -> Result<(), i32> {
    if size as usize != expected {
        return Err(MALFORMED);
    }
    if version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    Ok(())
}

unsafe fn read_const<T: Copy>(ptr: *const T) -> Option<(T, ByteSpan)> {
    let span = byte_span(ptr, 1)?;
    // SAFETY: `byte_span` verified non-null, aligned, and non-wrapping for 1 `T`;
    // caller guarantees initialization and validity for the duration of the FFI call.
    let val = unsafe { std::ptr::read(ptr) };
    Some((val, span))
}

unsafe fn read_utf8_input<'a>(ptr: *const u8, len: usize) -> Result<(&'a str, ByteSpan), i32> {
    if len > MAX_TEXT_V1 {
        return Err(MALFORMED);
    }
    let span = byte_span(ptr, len).ok_or(MALFORMED)?;
    if len == 0 {
        return Ok(("", span));
    }
    // SAFETY: `byte_span` verified non-null, aligned, and `len <= isize::MAX`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok((text, span)),
        _ => Err(MALFORMED),
    }
}

struct Entry {
    generation: u32,
    session: HandleCurveSessionV1,
}

struct Registry {
    next: u32,
    slots: Vec<Option<Entry>>,
}

impl Registry {
    fn get(&mut self, handle: HandleCurveSessionHandleV1) -> Option<&mut Entry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 1,
    slots: Vec::new(),
});

fn guarded<T: Copy>(fallback: T, f: impl FnOnce(&mut Registry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match REGISTRY.lock() {
        Ok(mut registry) => f(&mut registry),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

#[allow(clippy::too_many_arguments)]
fn validate_reply_outputs(
    out_reply: *mut HandleCurveReplyRecordV1,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_prompt_len: *mut usize,
    out_message: *mut u8,
    message_capacity: usize,
    out_message_len: *mut usize,
) -> Result<[ByteSpan; 5], i32> {
    let reply_span = byte_span(out_reply.cast_const(), 1).ok_or(MALFORMED)?;
    let prompt_span = byte_span(out_prompt.cast_const(), prompt_capacity).ok_or(MALFORMED)?;
    let prompt_len_span = byte_span(out_prompt_len.cast_const(), 1).ok_or(MALFORMED)?;
    let message_span = byte_span(out_message.cast_const(), message_capacity).ok_or(MALFORMED)?;
    let message_len_span = byte_span(out_message_len.cast_const(), 1).ok_or(MALFORMED)?;
    let spans = [
        reply_span,
        prompt_span,
        prompt_len_span,
        message_span,
        message_len_span,
    ];
    if !disjoint_spans(&spans) {
        return Err(MALFORMED);
    }
    Ok(spans)
}

#[allow(clippy::too_many_arguments)]
unsafe fn write_reply(
    reply: &ReplyV1,
    out_reply: *mut HandleCurveReplyRecordV1,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_prompt_len: *mut usize,
    out_message: *mut u8,
    message_capacity: usize,
    out_message_len: *mut usize,
) -> Result<(), i32> {
    let prompt_bytes = reply.prompt.as_bytes();
    let msg_bytes = reply.message.as_bytes();
    if prompt_bytes.len() > prompt_capacity || msg_bytes.len() > message_capacity {
        // SAFETY: `out_prompt_len` and `out_message_len` were validated non-null,
        // aligned, and disjoint before any call to `write_reply`.
        unsafe {
            std::ptr::write(out_prompt_len, prompt_bytes.len());
            std::ptr::write(out_message_len, msg_bytes.len());
        }
        return Err(CAPACITY);
    }
    let action = match reply.action {
        ReturnedActionV1::Prompt { .. } => RETURNED_ACTION_PROMPT_V1,
        ReturnedActionV1::EmitEffect { .. } => RETURNED_ACTION_EMIT_EFFECT_V1,
        ReturnedActionV1::Done { .. } => RETURNED_ACTION_DONE_V1,
        ReturnedActionV1::Cancel { .. } => RETURNED_ACTION_CANCEL_V1,
        ReturnedActionV1::Refuse { .. } => RETURNED_ACTION_REFUSE_V1,
    };
    let flags = (u32::from(reply.has_pending_anchor) * REPLY_FLAG_HAS_PENDING_ANCHOR_V1)
        | (u32::from(reply.can_close) * REPLY_FLAG_CAN_CLOSE_V1)
        | (u32::from(reply.auto_close) * REPLY_FLAG_AUTO_CLOSE_V1)
        | (u32::from(reply.persistent_close) * REPLY_FLAG_PERSISTENT_CLOSE_V1)
        | (u32::from(reply.terminal) * REPLY_FLAG_TERMINAL_V1);
    let record = HandleCurveReplyRecordV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveReplyRecordV1>() as u32,
        transition: reply.transition as u32,
        action,
        request_id: reply.request_id,
        document_revision: reply.document_revision,
        effect_id: reply.effect_id,
        effect_revision: reply.effect_revision,
        family_op: reply.family_op,
        seam_mode: reply.seam_mode.map_or(SEAM_NONE_V1, seam_code),
        pair_count: reply.pair_count as u32,
        flags,
        prompt_len: prompt_bytes.len(),
        message_len: msg_bytes.len(),
    };
    // SAFETY: every output pointer and capacity was validated and disjointness-checked
    // above; buffers are written with `copy_nonoverlapping` / `ptr::write` without forming `&mut`.
    unsafe {
        if !prompt_bytes.is_empty() {
            std::ptr::copy_nonoverlapping(prompt_bytes.as_ptr(), out_prompt, prompt_bytes.len());
        }
        if !msg_bytes.is_empty() {
            std::ptr::copy_nonoverlapping(msg_bytes.as_ptr(), out_message, msg_bytes.len());
        }
        std::ptr::write(out_prompt_len, prompt_bytes.len());
        std::ptr::write(out_message_len, msg_bytes.len());
        std::ptr::write(out_reply, record);
    }
    Ok(())
}

/// Create a `HandleCurve` v1 command session behind a generation-checked handle.
///
/// # Safety
/// Runtime pre-access checks validate non-null, alignment, non-wrapping span
/// bounds, and pairwise disjointness before any reads or writes (returning
/// `MALFORMED` otherwise). Because address and span checks alone cannot prove
/// allocation validity or provenance, the caller must guarantee that `config`
/// points to a valid initialized `HandleCurveSessionConfigV1` and every output
/// pointer (`out_session`, `out_reply`, `out_prompt_len`, `out_message_len`, and
/// `out_prompt`/`out_message` for any non-zero capacity) refers to valid
/// writable (possibly uninitialized) storage for the duration of the call.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn hc_session_create_v1(
    config: *const HandleCurveSessionConfigV1,
    out_session: *mut HandleCurveSessionHandleV1,
    out_reply: *mut HandleCurveReplyRecordV1,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_prompt_len: *mut usize,
    out_message: *mut u8,
    message_capacity: usize,
    out_message_len: *mut usize,
) -> i32 {
    let Some((cfg, cfg_span)) = (unsafe { read_const(config) }) else {
        return MALFORMED;
    };
    let Some(sess_span) = byte_span(out_session.cast_const(), 1) else {
        return MALFORMED;
    };
    let Ok(reply_spans) = validate_reply_outputs(
        out_reply,
        out_prompt,
        prompt_capacity,
        out_prompt_len,
        out_message,
        message_capacity,
        out_message_len,
    ) else {
        return MALFORMED;
    };
    let all_spans = [
        cfg_span,
        sess_span,
        reply_spans[0],
        reply_spans[1],
        reply_spans[2],
        reply_spans[3],
        reply_spans[4],
    ];
    if !disjoint_spans(&all_spans) {
        return MALFORMED;
    }
    if let Err(status) = check_header(
        cfg.version,
        cfg.size,
        size_of::<HandleCurveSessionConfigV1>(),
    ) {
        return status;
    }
    if cfg.reserved != 0
        || cfg.reserved_u8 != [0; 2]
        || cfg.auto_close > 1
        || cfg.persistent_close > 1
    {
        return MALFORMED;
    }
    let cplane = CPlane {
        origin: cfg.cplane_origin,
        x: cfg.cplane_xaxis,
        y: cfg.cplane_yaxis,
        z: cfg.cplane_zaxis,
    };
    if !is_finite_cplane(&cplane) {
        return MALFORMED;
    }
    let (session, reply) = match HandleCurveSessionV1::new(
        cfg.document_revision,
        cfg.auto_close == 1,
        cfg.persistent_close == 1,
        cfg.auto_close_tol,
    ) {
        Ok(pair) => pair,
        Err(err) => return err.code(),
    };
    guarded(FAILED, |registry| {
        let slot = registry
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(registry.slots.len());
        if slot == SESSIONS {
            return LIMIT;
        }
        let Some(after) = registry.next.checked_add(1) else {
            return LIMIT;
        };
        if let Err(status) = unsafe {
            write_reply(
                &reply,
                out_reply,
                out_prompt,
                prompt_capacity,
                out_prompt_len,
                out_message,
                message_capacity,
                out_message_len,
            )
        } {
            return status;
        }
        let generation = registry.next;
        registry.next = after;
        let handle = HandleCurveSessionHandleV1 {
            slot: slot as u32 + 1,
            generation,
        };
        let entry = Some(Entry {
            generation,
            session,
        });
        if let Some(existing) = registry.slots.get_mut(slot) {
            *existing = entry;
        } else {
            registry.slots.push(entry);
        }
        // SAFETY: `out_session` was validated non-null, aligned, and disjoint above.
        unsafe { std::ptr::write(out_session, handle) };
        OK
    })
}

/// Feed one input record into an active `HandleCurve` v1 session.
///
/// When `input.model_unit` is null and `input.model_unit_len == 0`, the unit
/// defaults to `"Millimeters"`; otherwise `input.model_unit` must point to a
/// non-empty, NUL-free UTF-8 unit string of at most `MAX_TEXT_V1` bytes.
///
/// # Safety
/// Runtime pre-access checks validate non-null, alignment, non-wrapping span
/// bounds, and pairwise disjointness before any reads or writes (returning
/// `MALFORMED` otherwise). Because address and span checks alone cannot prove
/// allocation validity or provenance, the caller must guarantee that `input`
/// points to a valid initialized `HandleCurveInputRecordV1`, any active input
/// byte spans (`text`, `model_unit`) point to valid initialized `u8` slices,
/// and all output pointers/capacities refer to valid writable (possibly
/// uninitialized) storage for the duration of the call.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn hc_session_feed_v1(
    session: HandleCurveSessionHandleV1,
    input: *const HandleCurveInputRecordV1,
    out_reply: *mut HandleCurveReplyRecordV1,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_prompt_len: *mut usize,
    out_message: *mut u8,
    message_capacity: usize,
    out_message_len: *mut usize,
) -> i32 {
    let Some((inp, inp_span)) = (unsafe { read_const(input) }) else {
        return MALFORMED;
    };
    let Ok(reply_spans) = validate_reply_outputs(
        out_reply,
        out_prompt,
        prompt_capacity,
        out_prompt_len,
        out_message,
        message_capacity,
        out_message_len,
    ) else {
        return MALFORMED;
    };
    if let Err(status) = check_header(inp.version, inp.size, size_of::<HandleCurveInputRecordV1>())
    {
        return status;
    }
    if inp.reserved != 0 {
        return MALFORMED;
    }
    let (text, text_span) = match inp.kind {
        INPUT_TEXT | INPUT_TEXT_CURSOR => {
            match unsafe { read_utf8_input(inp.text, inp.text_len) } {
                Ok(pair) => pair,
                Err(status) => return status,
            }
        }
        _ if !inp.text.is_null() || inp.text_len != 0 => return MALFORMED,
        _ => ("", ByteSpan { start: 0, end: 0 }),
    };
    let (model_unit, unit_span) = if inp.model_unit.is_null() && inp.model_unit_len == 0 {
        ("Millimeters", ByteSpan { start: 0, end: 0 })
    } else {
        match unsafe { read_utf8_input(inp.model_unit, inp.model_unit_len) } {
            Ok(("", _)) => return MALFORMED,
            Ok(pair) => pair,
            Err(status) => return status,
        }
    };
    if !matches!(inp.kind, INPUT_POINT | INPUT_TEXT_CURSOR) && inp.point != [0.0; 3] {
        return MALFORMED;
    }
    let all_spans = [
        inp_span,
        text_span,
        unit_span,
        reply_spans[0],
        reply_spans[1],
        reply_spans[2],
        reply_spans[3],
        reply_spans[4],
    ];
    if !disjoint_spans(&all_spans) {
        return MALFORMED;
    }
    let parsed = match inp.kind {
        INPUT_ENTER => SessionInputV1::Enter,
        INPUT_CANCEL => SessionInputV1::Cancel,
        INPUT_TEXT => SessionInputV1::Text(text),
        INPUT_POINT => SessionInputV1::Point(inp.point),
        INPUT_TEXT_CURSOR => SessionInputV1::TextWithCursor(text, inp.point),
        _ => return MALFORMED,
    };
    let cplane = CPlane {
        origin: inp.cplane_origin,
        x: inp.cplane_xaxis,
        y: inp.cplane_yaxis,
        z: inp.cplane_zaxis,
    };
    let ctx = Context {
        cplane,
        model_unit,
        selection: &[],
    };
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE_V1;
        };
        let (next, reply) =
            match entry
                .session
                .feed(inp.request_id, inp.document_revision, parsed, &ctx)
            {
                Ok(pair) => pair,
                Err(err) => return err.code(),
            };
        if let Err(status) = unsafe {
            write_reply(
                &reply,
                out_reply,
                out_prompt,
                prompt_capacity,
                out_prompt_len,
                out_message,
                message_capacity,
                out_message_len,
            )
        } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Read-only snapshot of live `HandleCurve` v1 session state with two-pass capacity query.
///
/// # Safety
/// Runtime pre-access checks validate non-null, alignment, non-wrapping span
/// bounds, and pairwise disjointness before any writes (returning `MALFORMED`
/// otherwise). Because address and span checks alone cannot prove allocation
/// validity or provenance, the caller must guarantee that `out_state`,
/// `out_pair_count`, and `out_pairs` (for any non-zero `pairs_capacity`) refer
/// to valid writable (possibly uninitialized) storage for the duration of the call.
pub unsafe extern "C" fn hc_session_state_v1(
    session: HandleCurveSessionHandleV1,
    out_state: *mut HandleCurveStateSnapshotRecordV1,
    out_pairs: *mut HandleCurveAnchorPairV1,
    pairs_capacity: usize,
    out_pair_count: *mut u32,
) -> i32 {
    let Some(state_span) = byte_span(out_state.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(pairs_span) = byte_span(out_pairs.cast_const(), pairs_capacity) else {
        return MALFORMED;
    };
    let Some(count_span) = byte_span(out_pair_count.cast_const(), 1) else {
        return MALFORMED;
    };
    if !disjoint_spans(&[state_span, pairs_span, count_span]) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE_V1;
        };
        let snap = entry.session.snapshot();
        let needed = snap.pairs.len();
        if needed > pairs_capacity {
            // SAFETY: `out_pair_count` validated non-null, aligned, and disjoint above.
            unsafe { std::ptr::write(out_pair_count, needed as u32) };
            return CAPACITY;
        }
        let c_pairs: Vec<HandleCurveAnchorPairV1> = snap
            .pairs
            .iter()
            .map(|p| HandleCurveAnchorPairV1 {
                anchor: p.anchor,
                handle: p.handle,
            })
            .collect();
        let record = HandleCurveStateSnapshotRecordV1 {
            version: ABI_VERSION,
            size: size_of::<HandleCurveStateSnapshotRecordV1>() as u32,
            prompt_kind: u32::from(snap.prompt_kind),
            can_close: u32::from(snap.can_close),
            preview_seam: u32::from(snap.preview_seam),
            has_pending_anchor: u32::from(snap.pending_anchor.is_some()),
            auto_close: u32::from(snap.auto_close),
            persistent_close: u32::from(snap.persistent_close),
            pair_count: needed as u32,
            reserved: 0,
            pending_anchor: snap.pending_anchor.unwrap_or([0.0; 3]),
        };
        // SAFETY: `out_pairs`, `out_pair_count`, and `out_state` are validated,
        // aligned, and pairwise disjoint; `pairs_capacity >= needed`.
        unsafe {
            if !c_pairs.is_empty() {
                std::ptr::copy_nonoverlapping(c_pairs.as_ptr(), out_pairs, c_pairs.len());
            }
            std::ptr::write(out_pair_count, needed as u32);
            std::ptr::write(out_state, record);
        }
        OK
    })
}

/// Claim the pending `HandleCurve` v1 build packet with two-pass capacity negotiation.
///
/// On `CAPACITY`, writes only `*out_pair_count`, touches neither `out_packet` nor
/// `out_pairs`, and leaves the session's claim state untouched so retry succeeds.
///
/// # Safety
/// Runtime pre-access checks validate non-null, alignment, non-wrapping span
/// bounds, and pairwise disjointness before any reads or writes (returning
/// `MALFORMED` otherwise). Because address and span checks alone cannot prove
/// allocation validity or provenance, the caller must guarantee that `req`
/// points to a valid initialized `HandleCurveClaimRequestV1` and `out_packet`,
/// `out_pair_count`, and `out_pairs` (for any non-zero `pairs_capacity`) refer
/// to valid writable (possibly uninitialized) storage for the duration of the call.
pub unsafe extern "C" fn hc_session_claim_packet_v1(
    session: HandleCurveSessionHandleV1,
    req: *const HandleCurveClaimRequestV1,
    out_packet: *mut HandleCurvePacketHeaderV1,
    out_pairs: *mut HandleCurveAnchorPairV1,
    pairs_capacity: usize,
    out_pair_count: *mut u32,
) -> i32 {
    let Some((claim_req, req_span)) = (unsafe { read_const(req) }) else {
        return MALFORMED;
    };
    let Some(pkt_span) = byte_span(out_packet.cast_const(), 1) else {
        return MALFORMED;
    };
    let Some(pairs_span) = byte_span(out_pairs.cast_const(), pairs_capacity) else {
        return MALFORMED;
    };
    let Some(count_span) = byte_span(out_pair_count.cast_const(), 1) else {
        return MALFORMED;
    };
    if !disjoint_spans(&[req_span, pkt_span, pairs_span, count_span]) {
        return MALFORMED;
    }
    if let Err(status) = check_header(
        claim_req.version,
        claim_req.size,
        size_of::<HandleCurveClaimRequestV1>(),
    ) {
        return status;
    }
    if claim_req.reserved != 0 || claim_req.reserved2 != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE_V1;
        };
        let (next, packet) = match entry.session.claim(
            claim_req.request_id,
            claim_req.effect_id,
            claim_req.document_revision,
        ) {
            Ok(pair) => pair,
            Err(err) => return err.code(),
        };
        let needed = packet.pairs.len();
        if needed > pairs_capacity {
            // SAFETY: `out_pair_count` validated non-null, aligned, and disjoint above.
            // Session state is intentionally NOT updated so retry succeeds cleanly.
            unsafe { std::ptr::write(out_pair_count, needed as u32) };
            return CAPACITY;
        }
        let c_pairs: Vec<HandleCurveAnchorPairV1> = packet
            .pairs
            .iter()
            .map(|p| HandleCurveAnchorPairV1 {
                anchor: p.anchor,
                handle: p.handle,
            })
            .collect();
        let option_flags = (u32::from(packet.auto_close) * PACKET_OPT_AUTO_CLOSE_V1)
            | (u32::from(packet.persistent_close) * PACKET_OPT_PERSISTENT_CLOSE_V1);
        let header = HandleCurvePacketHeaderV1 {
            version: ABI_VERSION,
            size: size_of::<HandleCurvePacketHeaderV1>() as u32,
            family_op: packet.family_op,
            seam_mode: seam_code(packet.seam_mode),
            request_id: packet.request_id,
            effect_id: packet.effect_id,
            document_revision: packet.document_revision,
            option_flags,
            pair_count: needed as u32,
            auto_close_tol: packet.auto_close_tol,
        };
        // SAFETY: `out_pairs`, `out_pair_count`, and `out_packet` are validated,
        // aligned, and pairwise disjoint; `pairs_capacity >= needed`.
        unsafe {
            if !c_pairs.is_empty() {
                std::ptr::copy_nonoverlapping(c_pairs.as_ptr(), out_pairs, c_pairs.len());
            }
            std::ptr::write(out_pair_count, needed as u32);
            std::ptr::write(out_packet, header);
        }
        entry.session = next;
        OK
    })
}

/// Resolve a pending `HandleCurve` v1 effect with `APPLIED`, `FAILED`, or `CANCELLED`.
///
/// # Safety
/// Runtime pre-access checks validate non-null, alignment, non-wrapping span
/// bounds, and pairwise disjointness before any reads or writes (returning
/// `MALFORMED` otherwise). Because address and span checks alone cannot prove
/// allocation validity or provenance, the caller must guarantee that `result`
/// points to a valid initialized `HandleCurveEffectResultV1`, any non-empty
/// `text` slice points to valid initialized UTF-8 bytes, and all output
/// pointers/capacities refer to valid writable (possibly uninitialized)
/// storage for the duration of the call.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn hc_session_resolve_v1(
    session: HandleCurveSessionHandleV1,
    result: *const HandleCurveEffectResultV1,
    out_reply: *mut HandleCurveReplyRecordV1,
    out_prompt: *mut u8,
    prompt_capacity: usize,
    out_prompt_len: *mut usize,
    out_message: *mut u8,
    message_capacity: usize,
    out_message_len: *mut usize,
) -> i32 {
    let Some((res, res_span)) = (unsafe { read_const(result) }) else {
        return MALFORMED;
    };
    let Ok(reply_spans) = validate_reply_outputs(
        out_reply,
        out_prompt,
        prompt_capacity,
        out_prompt_len,
        out_message,
        message_capacity,
        out_message_len,
    ) else {
        return MALFORMED;
    };
    if let Err(status) = check_header(
        res.version,
        res.size,
        size_of::<HandleCurveEffectResultV1>(),
    ) {
        return status;
    }
    if res.reserved != 0 {
        return MALFORMED;
    }
    let Ok((text, text_span)) = (unsafe { read_utf8_input(res.text, res.text_len) }) else {
        return MALFORMED;
    };
    let all_spans = [
        res_span,
        text_span,
        reply_spans[0],
        reply_spans[1],
        reply_spans[2],
        reply_spans[3],
        reply_spans[4],
    ];
    if !disjoint_spans(&all_spans) {
        return MALFORMED;
    }
    let outcome = match res.outcome {
        OUTCOME_APPLIED => EffectOutcomeV1::Applied {
            revision: res.document_revision,
            label: text,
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
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE_V1;
        };
        let (next, reply) = match entry
            .session
            .resolve(res.request_id, res.effect_id, outcome)
        {
            Ok(pair) => pair,
            Err(err) => return err.code(),
        };
        if let Err(status) = unsafe {
            write_reply(
                &reply,
                out_reply,
                out_prompt,
                prompt_capacity,
                out_prompt_len,
                out_message,
                message_capacity,
                out_message_len,
            )
        } {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Destroy a `HandleCurve` v1 session handle, abandoning any unclaimed or unresolved effect.
pub extern "C" fn hc_session_destroy_v1(session: HandleCurveSessionHandleV1) -> i32 {
    guarded(FAILED, |registry| {
        if registry.get(session).is_none() {
            return STALE_V1;
        }
        if let Some(slot_ref) = registry.slots.get_mut(session.slot as usize - 1) {
            *slot_ref = None;
        }
        OK
    })
}

/// Number of live `HandleCurve` v1 sessions (diagnostic only).
pub extern "C" fn hc_session_count_v1() -> u32 {
    guarded(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}
