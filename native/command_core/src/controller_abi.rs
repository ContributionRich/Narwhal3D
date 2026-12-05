//! C ABI for the command controller (#206), additive to ABI 1 (exports 15-16).
//!
//! A returned-action loop: `nc_controller_begin` starts a request and returns its
//! first action; the host performs it and `nc_controller_report`s the outcome, which
//! returns the next action, until `NC_ACTION_DONE`. Requests nest (a command run by an
//! action may itself start one): the innermost unfinished request answers reports.
use crate::catalog::Executor;
use crate::catalog_abi::{copy_out, typed, with_catalog};
use crate::controller::{Action, Failure, GateFacts, Machine, Outcome, Step};
use crate::{header_ok, FAILED, LIMIT, MALFORMED, OK, STALE};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

pub const REQUEST_LINE: u32 = 1;
pub const REQUEST_START: u32 = 2;
pub const REQUEST_CANCEL: u32 = 3;

pub const OUTCOME_ACK: u32 = 1;
pub const OUTCOME_STEP: u32 = 2;
pub const OUTCOME_BAD_INPUT: u32 = 3;
pub const OUTCOME_ERROR: u32 = 4;
pub const OUTCOME_DIALOG_OPENED: u32 = 5;
pub const OUTCOME_DIALOG_NOT_OPENED: u32 = 6;
pub const OUTCOME_DIALOG_FAILED: u32 = 7;
pub const OUTCOME_GATE: u32 = 8;
pub const OUTCOME_RAISED: u32 = 9;
pub const OUTCOME_REDELIVER: u32 = 10;

pub const GATE_PENDING_OPTION: u32 = 1;
pub const GATE_FREE_TEXT: u32 = 2;
pub const GATE_NAMES_OBJECT: u32 = 4;
pub const GATE_OPTION_MATCH: u32 = 8;
pub const GATE_CANDIDATE_HAS_STEPS: u32 = 16;

pub const ACTION_LOG: u32 = 1;
pub const ACTION_REPEAT: u32 = 2;
pub const ACTION_DIALOG: u32 = 3;
pub const ACTION_CREATE: u32 = 4;
pub const ACTION_BEGIN: u32 = 5;
pub const ACTION_FEED: u32 = 6;
pub const ACTION_GATE: u32 = 7;
pub const ACTION_CLEAR: u32 = 8;
pub const ACTION_RESTORE: u32 = 9;
pub const ACTION_DONE: u32 = 10;

/// Unfinished requests at once (reentrancy depth).
pub const CONTROLLER_DEPTH: usize = 32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ControllerRequest {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    /// LINE: a command is active. CANCEL: `text` names the active command.
    pub active: u32,
    /// START: `rest` was given.
    pub has_rest: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
    pub rest: *const u8,
    pub rest_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ControllerOutcome {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    /// STEP: the command finished.
    pub done: u32,
    /// GATE: `GATE_*` bits.
    pub gate: u32,
    pub reserved: u32,
    /// STEP message (empty: none), failure text, or the dialog failure's repr.
    pub text: *const u8,
    pub text_len: usize,
}

/// Out: one action. `executor` (`NC_EXECUTOR_*`) and `nested` are set for CREATE.
/// `text`: LOG/REPEAT line, FEED token, GATE raw line. `key`: DIALOG/CREATE/GATE key.
#[repr(C)]
pub struct ControllerAction {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    pub executor: u32,
    pub nested: u32,
    pub reserved: u32,
    pub text: *mut u8,
    pub text_capacity: usize,
    pub text_len: usize,
    pub key: *mut u8,
    pub key_capacity: usize,
    pub key_len: usize,
}

struct Pending {
    machine: Machine,
    /// An action not yet delivered because the caller's buffers were too small.
    undelivered: Option<Action>,
}

static STACK: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

fn guarded(f: impl FnOnce(&mut Vec<Pending>) -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(|| match STACK.lock() {
        Ok(mut stack) => f(&mut stack),
        Err(_) => FAILED,
    }))
    .unwrap_or(FAILED)
}

unsafe fn action_record<'a>(out: *mut ControllerAction) -> Result<&'a mut ControllerAction, i32> {
    let record = out.as_mut().ok_or(MALFORMED)?;
    header_ok(
        record.version,
        record.size,
        std::mem::size_of::<ControllerAction>(),
    )?;
    Ok(record)
}

/// Deliver `action` from the top request; DONE pops it. On CAPACITY it is kept for
/// `OUTCOME_REDELIVER`.
fn deliver(stack: &mut Vec<Pending>, out: &mut ControllerAction, action: Action) -> i32 {
    let (kind, text, key, executor, nested) = match &action {
        Action::Log(t) => (ACTION_LOG, t.as_str(), "", 0, false),
        Action::Repeat(t) => (ACTION_REPEAT, t.as_str(), "", 0, false),
        Action::Dialog(k) => (ACTION_DIALOG, "", k.as_str(), 0, false),
        Action::Create {
            key,
            executor,
            nested,
        } => {
            let executor = match executor {
                Executor::Native(_) => crate::EXECUTOR_NATIVE,
                Executor::HostCompatibility => crate::EXECUTOR_HOST,
                Executor::Unavailable(_) => crate::EXECUTOR_UNAVAILABLE,
            };
            (ACTION_CREATE, "", key.as_str(), executor, *nested)
        }
        Action::Begin => (ACTION_BEGIN, "", "", 0, false),
        Action::Feed(t) => (ACTION_FEED, t.as_str(), "", 0, false),
        Action::Gate { raw, key } => (ACTION_GATE, raw.as_str(), key.as_str(), 0, false),
        Action::Clear => (ACTION_CLEAR, "", "", 0, false),
        Action::Restore => (ACTION_RESTORE, "", "", 0, false),
        Action::Done => (ACTION_DONE, "", "", 0, false),
    };
    let status = copy_out(&mut [
        (
            out.text,
            out.text_capacity,
            &mut out.text_len,
            text.as_bytes(),
        ),
        (out.key, out.key_capacity, &mut out.key_len, key.as_bytes()),
    ]);
    let top = stack.last_mut().expect("a request is open");
    if status != OK {
        top.undelivered = Some(action);
        return status;
    }
    out.kind = kind;
    out.executor = executor;
    out.nested = u32::from(nested);
    if kind == ACTION_DONE {
        stack.pop();
    }
    OK
}

/// Start a request (`NC_REQUEST_*`) and write its first action.
///
/// # Safety
/// `request` must be null or readable with readable spans; `out` null or writable
/// with writable buffers.
#[no_mangle]
pub unsafe extern "C" fn nc_controller_begin(
    request: *const ControllerRequest,
    out: *mut ControllerAction,
) -> i32 {
    let Some(r) = request.as_ref().copied() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(r.version, r.size, std::mem::size_of::<ControllerRequest>()) {
        return status;
    }
    let out = match action_record(out) {
        Ok(out) => out,
        Err(status) => return status,
    };
    let (text, rest) = match (typed(r.text, r.text_len), typed(r.rest, r.rest_len)) {
        (Ok(text), Ok(rest)) => (text, rest),
        _ => return MALFORMED,
    };
    if r.reserved != 0 || r.active > 1 || r.has_rest > 1 {
        return MALFORMED;
    }
    let mut machine = None;
    let status = with_catalog(|slot| {
        let catalog = slot.as_ref().expect("built by with_catalog");
        machine = match r.kind {
            REQUEST_LINE => Some(Machine::line(catalog, text, r.active == 1)),
            REQUEST_START => Some(Machine::start_command(
                catalog,
                text,
                (r.has_rest == 1).then_some(rest),
            )),
            REQUEST_CANCEL => Some(Machine::cancel((r.active == 1).then_some(text))),
            _ => None,
        };
        OK
    });
    let Some(mut machine) = machine else {
        return if status == OK { MALFORMED } else { status };
    };
    guarded(|stack| {
        if stack.len() >= CONTROLLER_DEPTH {
            return LIMIT;
        }
        let first = with_first(&mut machine);
        stack.push(Pending {
            machine,
            undelivered: None,
        });
        match first {
            Some(action) => deliver(stack, out, action),
            None => {
                stack.pop();
                FAILED
            }
        }
    })
}

fn with_first(machine: &mut Machine) -> Option<Action> {
    let mut action = None;
    with_catalog(|slot| {
        action = machine
            .next(slot.as_ref().expect("built"), Outcome::Ack)
            .ok();
        OK
    });
    action
}

/// Report the outcome of the last action of the innermost request and write the
/// next one. NC_STALE with no open request; NC_MALFORMED for an outcome that does
/// not answer the last action (the request is unchanged).
///
/// # Safety
/// `outcome` must be null or readable with a readable text span; `out` as for
/// `nc_controller_begin`.
#[no_mangle]
pub unsafe extern "C" fn nc_controller_report(
    outcome: *const ControllerOutcome,
    out: *mut ControllerAction,
) -> i32 {
    let Some(o) = outcome.as_ref().copied() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(o.version, o.size, std::mem::size_of::<ControllerOutcome>()) {
        return status;
    }
    let out = match action_record(out) {
        Ok(out) => out,
        Err(status) => return status,
    };
    let Ok(text) = typed(o.text, o.text_len) else {
        return MALFORMED;
    };
    if o.reserved != 0 || o.done > 1 || o.gate > 31 {
        return MALFORMED;
    }
    let bit = |b: u32| o.gate & b != 0;
    let parsed = match o.kind {
        OUTCOME_ACK => Some(Outcome::Ack),
        OUTCOME_STEP => Some(Outcome::Step(Step {
            message: (!text.is_empty()).then(|| text.to_owned()),
            done: o.done == 1,
        })),
        OUTCOME_BAD_INPUT => Some(Outcome::Failed(Failure::BadInput(text.to_owned()))),
        OUTCOME_ERROR => Some(Outcome::Failed(Failure::Error(text.to_owned()))),
        OUTCOME_DIALOG_OPENED => Some(Outcome::Dialog(Some(Ok(true)))),
        OUTCOME_DIALOG_NOT_OPENED => Some(Outcome::Dialog(None)),
        OUTCOME_DIALOG_FAILED => Some(Outcome::Dialog(Some(Err(text.to_owned())))),
        OUTCOME_GATE => Some(Outcome::Gate(GateFacts {
            pending_option: bit(GATE_PENDING_OPTION),
            free_text: bit(GATE_FREE_TEXT),
            names_object: bit(GATE_NAMES_OBJECT),
            option_match: bit(GATE_OPTION_MATCH),
            candidate_has_steps: bit(GATE_CANDIDATE_HAS_STEPS),
        })),
        OUTCOME_RAISED => Some(Outcome::Raised),
        OUTCOME_REDELIVER => None,
        _ => return MALFORMED,
    };
    guarded(|stack| {
        let Some(top) = stack.last_mut() else {
            return STALE;
        };
        let action = match (parsed, top.undelivered.take()) {
            (None, Some(action)) => action,
            (None, None) => return MALFORMED,
            (Some(_), Some(action)) => {
                top.undelivered = Some(action);
                return MALFORMED;
            }
            (Some(outcome), None) => {
                let mut next = Err(MALFORMED);
                with_catalog(|slot| {
                    let catalog = slot.as_ref().expect("built");
                    next = top.machine.next(catalog, outcome).map_err(|_| MALFORMED);
                    OK
                });
                match next {
                    Ok(action) => action,
                    Err(status) => return status,
                }
            }
        };
        deliver(stack, out, action)
    })
}
