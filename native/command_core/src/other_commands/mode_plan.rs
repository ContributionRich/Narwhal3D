//! Production activation of the whole-document and selected-state Mode families
//! (`HideSwap`/`LockSwap` #729, `ShowSelected`/`UnlockSelected` #730).
//!
//! `nc_mode_plan` drives the qualified V1 sessions in [`super::mode_swaps`] and
//! [`super::selected_modes`] over one immutable snapshot of the document's object
//! modes and answers the session's own state-resolution service from that same
//! snapshot. The host only reads each object's `Mode`, maps a selection to object
//! rows, writes the planned modes inside its one Undo record, and prints the
//! message this module composes. Every decision (eligibility, direction, the
//! no-change wording and the counts) is made here.
//!
//! Objects are identified by their row in the snapshot (row `i` is the V1 object ID
//! whose first eight bytes are `i + 1`, little-endian), so two objects that share a
//! display name are each decided from their own Mode (OURS: the retired Python
//! selected-state form decided by the first object of a name and then wrote every
//! object of that name).
use super::{mode_swaps, selected_modes};
use crate::{CAPACITY, MALFORMED, OK};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// `NcModePlanRequest.operation`.
pub const MODE_PLAN_HIDE_SWAP: u32 = 1;
pub const MODE_PLAN_LOCK_SWAP: u32 = 2;
pub const MODE_PLAN_SHOW_SELECTED: u32 = 3;
pub const MODE_PLAN_UNLOCK_SELECTED: u32 = 4;

/// `NcModePlanRequest.phase`: the command starts (`targets` = the preselection), or
/// the selection prompt was confirmed (`targets` = the objects chosen there).
pub const MODE_PLAN_BEGIN: u32 = 0;
pub const MODE_PLAN_CONFIRM: u32 = 1;

/// Snapshot mode bytes (rhino3dm `ObjectMode` values). Any other value (an instance
/// definition object) is outside both families and never changes.
pub const MODE_NORMAL: u8 = 0;
pub const MODE_HIDDEN: u8 = 1;
pub const MODE_LOCKED: u8 = 2;

/// `NcModePlanRequest.outcome`.
pub const MODE_PLAN_READY: u32 = 0;
pub const MODE_PLAN_NO_CHANGE: u32 = 1;
pub const MODE_PLAN_PROMPT: u32 = 2;

/// The family decision, independent of the C record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModeDecision {
    /// Write `new_modes` (one per snapshot row) in one Undo record; print `message`.
    Ready {
        new_modes: Vec<u8>,
        changed: u32,
        message: String,
    },
    /// Nothing changes and no Undo record is made; `message` empty means silent.
    NoChange { message: String },
    /// Selected-state forms only: open the selection prompt.
    Prompt,
}

fn id(row: usize) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&(row as u64 + 1).to_le_bytes());
    out
}

fn row(id: &[u8; 16]) -> Option<usize> {
    let mut low = [0u8; 8];
    low.copy_from_slice(&id[..8]);
    (u64::from_le_bytes(low) as usize).checked_sub(1)
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

const DOCUMENT: [u8; 16] = [0x4e; 16];

fn swap(operation: u32, modes: &[u8]) -> Result<ModeDecision, String> {
    use mode_swaps::v1::*;
    let (op, b) = if operation == MODE_PLAN_HIDE_SWAP {
        (ModeSwapOperationV1::HideSwap, MODE_HIDDEN)
    } else {
        (ModeSwapOperationV1::LockSwap, MODE_LOCKED)
    };
    let objects = modes
        .iter()
        .enumerate()
        .filter_map(|(i, &m)| {
            let mode = match m {
                MODE_NORMAL => ObjectModeV1::Normal,
                MODE_HIDDEN => ObjectModeV1::Hidden,
                MODE_LOCKED => ObjectModeV1::Locked,
                _ => return None,
            };
            Some(DocumentObjectFactV1 {
                id: id(i),
                mode,
                display_name: String::new(),
            })
        })
        .collect();
    let correlation = CorrelationV1 {
        session_id: 1,
        request_id: 1,
        document_id: DOCUMENT,
        document_revision: 0,
    };
    let input = InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: op,
            objects,
        },
    };
    let (_session, step) = Session::begin(input).map_err(|e| e.diagnostic)?;
    match step.outcome {
        StepOutcomeV1::NoChange { reason } => Ok(ModeDecision::NoChange {
            message: reason.message().to_string(),
        }),
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::ModeSwap { patches, .. } = plan.family;
            let mut new_modes = modes.to_vec();
            let (mut to_b, mut to_a) = (0usize, 0usize);
            for patch in &patches {
                let r = row(&patch.id)
                    .filter(|&r| r < modes.len())
                    .ok_or("patch row")?;
                new_modes[r] = match patch.new_mode {
                    ObjectModeV1::Normal => MODE_NORMAL,
                    ObjectModeV1::Hidden => MODE_HIDDEN,
                    ObjectModeV1::Locked => MODE_LOCKED,
                };
                if new_modes[r] == b {
                    to_b += 1;
                } else {
                    to_a += 1;
                }
            }
            // OURS wording (not measured), carried from the retired Python commands.
            let message = if b == MODE_HIDDEN {
                format!(
                    "Hid {}, showed {}.",
                    plural(to_b, "object"),
                    plural(to_a, "object")
                )
            } else {
                format!(
                    "Locked {}, unlocked {}.",
                    plural(to_b, "object"),
                    plural(to_a, "object")
                )
            };
            Ok(ModeDecision::Ready {
                new_modes,
                changed: patches.len() as u32,
                message,
            })
        }
        other => Err(format!("unexpected mode swap outcome {other:?}")),
    }
}

fn selected(
    operation: u32,
    phase: u32,
    modes: &[u8],
    targets: &[u32],
) -> Result<ModeDecision, String> {
    use selected_modes::v1::*;
    let op = if operation == MODE_PLAN_SHOW_SELECTED {
        SelectedModeOperationV1::ShowSelected
    } else {
        SelectedModeOperationV1::UnlockSelected
    };
    let fact = |m: u8| match m {
        MODE_NORMAL => Some(ObjectModeV1::Normal),
        MODE_HIDDEN => Some(ObjectModeV1::Hidden),
        MODE_LOCKED => Some(ObjectModeV1::Locked),
        _ => None,
    };
    let document_objects = modes
        .iter()
        .enumerate()
        .filter_map(|(i, &m)| fact(m).map(|mode| DocumentObjectModeFactV1 { id: id(i), mode }))
        .collect();
    let mut chosen = Vec::with_capacity(targets.len());
    for &t in targets {
        if t as usize >= modes.len() {
            return Err("target row out of range".into());
        }
        chosen.push(id(t as usize));
    }
    let preselected_ids = if phase == MODE_PLAN_BEGIN {
        chosen.clone()
    } else {
        Vec::new()
    };
    let mut correlation = CorrelationV1 {
        session_id: 1,
        request_id: 1,
        document_id: DOCUMENT,
        document_revision: 0,
    };
    let input = InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation,
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: op,
            document_objects,
            preselected_ids,
        },
    };
    let (mut session, mut step) = Session::begin(input).map_err(|e| e.diagnostic)?;
    let mut feed = |session: &mut Session, value: EventValueV1| {
        correlation.request_id += 1;
        session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                value,
            })
            .map_err(|e| e.diagnostic)
    };
    if phase == MODE_PLAN_CONFIRM {
        if let StepOutcomeV1::AwaitInput { .. } = step.outcome {
            if !chosen.is_empty() {
                let pick = ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(chosen));
                feed(&mut session, EventValueV1::Parsed(pick))?;
            }
            step = feed(&mut session, EventValueV1::Parsed(ParsedInputV1::Enter))?;
        }
    }
    if let StepOutcomeV1::AwaitService { request } = &step.outcome {
        // The resolution service is answered from the same immutable snapshot.
        let FamilyServiceRequestV1::ResolveStateSelection {
            selected_ids,
            required_mode,
        } = &request.request;
        let mut ordered_ids = Vec::new();
        let mut observed_modes = Vec::new();
        for sid in selected_ids {
            let observed = row(sid).and_then(|r| modes.get(r).copied()).and_then(fact);
            if observed == Some(*required_mode) {
                ordered_ids.push(*sid);
                observed_modes.push(*required_mode);
            }
        }
        let reply = ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: request.correlation,
            result: FamilyServiceResultV1::StateSelectionResolved {
                ordered_ids,
                observed_modes,
            },
        };
        step = feed(&mut session, EventValueV1::ServiceReply(reply))?;
    }
    match step.outcome {
        StepOutcomeV1::AwaitInput { .. } if phase == MODE_PLAN_BEGIN => Ok(ModeDecision::Prompt),
        StepOutcomeV1::NoChange { reason } => Ok(ModeDecision::NoChange {
            message: match reason {
                FamilyNoChangeV1::NoHiddenObjects { message } => message,
                // MEASURED (research_all_13 notes 070, 161, 182): ends silently.
                FamilyNoChangeV1::EmptyEligibleSelection => String::new(),
            },
        }),
        StepOutcomeV1::Cancelled => Ok(ModeDecision::NoChange {
            message: String::new(),
        }),
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::SelectedModes { patches } = plan.family;
            let mut new_modes = modes.to_vec();
            for patch in &patches {
                let r = row(&patch.id)
                    .filter(|&r| r < modes.len())
                    .ok_or("patch row")?;
                new_modes[r] = MODE_NORMAL;
                debug_assert_eq!(patch.new_mode, ObjectModeV1::Normal);
            }
            let verb = if op == SelectedModeOperationV1::ShowSelected {
                "Showed"
            } else {
                "Unlocked"
            };
            Ok(ModeDecision::Ready {
                new_modes,
                changed: patches.len() as u32,
                message: format!("{verb} {}", plural(patches.len(), "object")),
            })
        }
        other => Err(format!("unexpected selected-mode outcome {other:?}")),
    }
}

/// Decide one Mode-family command over a snapshot of object modes.
pub fn decide(
    operation: u32,
    phase: u32,
    modes: &[u8],
    targets: &[u32],
) -> Result<ModeDecision, String> {
    if phase > MODE_PLAN_CONFIRM {
        return Err("unknown phase".into());
    }
    match operation {
        MODE_PLAN_HIDE_SWAP | MODE_PLAN_LOCK_SWAP
            if phase == MODE_PLAN_BEGIN && targets.is_empty() =>
        {
            swap(operation, modes)
        }
        MODE_PLAN_SHOW_SELECTED | MODE_PLAN_UNLOCK_SELECTED => {
            selected(operation, phase, modes, targets)
        }
        _ => Err("unknown operation or phase".into()),
    }
}

/// C record for [`nc_mode_plan`] (`NcModePlanRequest` in `include/command_core.h`).
#[repr(C)]
pub struct ModePlanRequest {
    pub version: u32,
    pub size: u32,
    pub operation: u32,
    pub phase: u32,
    pub modes: *const u8,
    pub count: usize,
    pub targets: *const u32,
    pub target_count: usize,
    /// `count` bytes; written on OK with outcome READY.
    pub new_modes: *mut u8,
    pub outcome: u32,
    pub changed: u32,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

/// Decide a Mode-family command (see the module docs). Returns NC_OK, NC_MALFORMED
/// (bad record or an internal refusal; nothing is written) or NC_CAPACITY
/// (`message_len` holds the required size; retry the same request).
///
/// # Safety
/// `request` must point to a valid record whose pointers cover their counts.
#[no_mangle]
pub unsafe extern "C" fn nc_mode_plan(request: *mut ModePlanRequest) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(r) = request.as_mut() else {
            return MALFORMED;
        };
        if r.version != crate::ABI_VERSION
            || r.size as usize != std::mem::size_of::<ModePlanRequest>()
        {
            return MALFORMED;
        }
        if (r.count > 0 && (r.modes.is_null() || r.new_modes.is_null()))
            || (r.target_count > 0 && r.targets.is_null())
            || r.count > 1 << 24
            || r.target_count > 1 << 24
        {
            return MALFORMED;
        }
        let modes = if r.count == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(r.modes, r.count)
        };
        let targets = if r.target_count == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(r.targets, r.target_count)
        };
        let decision = match decide(r.operation, r.phase, modes, targets) {
            Ok(d) => d,
            Err(_) => return MALFORMED,
        };
        let message = match &decision {
            ModeDecision::Ready { message, .. } | ModeDecision::NoChange { message } => {
                message.as_str()
            }
            ModeDecision::Prompt => "",
        };
        r.message_len = message.len();
        if message.len() > r.message_capacity || (!message.is_empty() && r.message.is_null()) {
            return CAPACITY;
        }
        if !message.is_empty() {
            std::ptr::copy_nonoverlapping(message.as_ptr(), r.message, message.len());
        }
        match decision {
            ModeDecision::Ready {
                new_modes, changed, ..
            } => {
                std::ptr::copy_nonoverlapping(new_modes.as_ptr(), r.new_modes, new_modes.len());
                r.outcome = MODE_PLAN_READY;
                r.changed = changed;
            }
            ModeDecision::NoChange { .. } => {
                r.outcome = MODE_PLAN_NO_CHANGE;
                r.changed = 0;
            }
            ModeDecision::Prompt => {
                r.outcome = MODE_PLAN_PROMPT;
                r.changed = 0;
            }
        }
        OK
    }))
    .unwrap_or(MALFORMED)
}
