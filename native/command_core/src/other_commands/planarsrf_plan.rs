//! Production activation of `PlanarSrf` (#715).
//!
//! `nc_planarsrf_plan` drives the qualified V1 session in [`super::planarsrf`] over one
//! immutable snapshot of the resolved selection. The host resolves each selected name to
//! a curve (a document query), reports one row per selected item (is it a curve, is it
//! closed), calls the exact builder (`bridge.make_planar_srf`) on the rows this plan sends
//! to it, adds the surfaces inside its one Undo record, and prints the message this module
//! composes. Every decision (no usable curve, no closed curve, which rows go to the
//! builder, which are ignored and the wording) is made here, by the V1 session.
//!
//! Two phases over the same snapshot:
//! * `PLAN`: the session's selection diagnostic finishes the command with its message
//!   (`DONE`), or the confirmed selection's `BuildPlanarSurfaces` service request becomes
//!   the build mask (`BUILD`).
//! * `RESULT`: after the host built `built` surfaces, that count answers the service
//!   request; the session's plan names the ignored rows ("Not curves, ignored: ...", or
//!   silent), or its refusal (`DONE`).
//!
//! Rows are identified as in `mode_plan`: row `i` is the V1 object ID whose first eight
//! bytes are `i + 1`, little-endian. Names travel only for the ignored-row message.
use super::planarsrf;
use crate::{CAPACITY, MALFORMED, OK};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Row flags (`NC_PLANARSRF_CURVE`, `NC_PLANARSRF_CLOSED`).
pub const PLANARSRF_CURVE: u8 = 1;
pub const PLANARSRF_CLOSED: u8 = 2;

/// `NcPlanarSrfPlan.phase`.
pub const PLANARSRF_PLAN: u32 = 0;
pub const PLANARSRF_RESULT: u32 = 1;

/// `NcPlanarSrfPlan.outcome`.
pub const PLANARSRF_BUILD: u32 = 0;
pub const PLANARSRF_DONE: u32 = 1;

/// The family decision, independent of the C record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanarSrfDecision {
    /// Build exact planar surfaces from the rows marked `true`, in row order.
    Build { rows: Vec<bool> },
    /// The command ends and prints `message` (empty means silent).
    Done { message: String },
}

const DOCUMENT: [u8; 16] = [0x50; 16];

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

/// Decide one `PlanarSrf` phase. `names` is required (one per row) in `RESULT`.
pub fn decide(
    phase: u32,
    rows: &[u8],
    names: &[&str],
    built: usize,
) -> Result<PlanarSrfDecision, String> {
    use planarsrf::v1::*;
    if phase > PLANARSRF_RESULT
        || rows
            .iter()
            .any(|f| f & !(PLANARSRF_CURVE | PLANARSRF_CLOSED) != 0)
    {
        return Err("unknown phase or row flag".into());
    }
    if phase == PLANARSRF_RESULT && names.len() != rows.len() {
        return Err("RESULT needs one name per row".into());
    }
    let boundaries = rows
        .iter()
        .enumerate()
        .map(|(i, &f)| {
            let is_curve = f & PLANARSRF_CURVE != 0;
            BoundaryFactV1 {
                operand: OperandRefV1 {
                    object_id: id(i),
                    revision: 1,
                    component: None,
                },
                geometry_ref: ExactRefV1 {
                    token: id(i).to_vec(),
                    geometry_kind: if is_curve {
                        GeometryKindV1::Curve
                    } else {
                        GeometryKindV1::Surface
                    },
                    authority: ExactAuthorityV1::ExactNurbsWithRecipe,
                    recipe_valid: true,
                },
                is_curve,
                // A "closed" non-curve is still no boundary: the V1 session checks both.
                is_closed: f & PLANARSRF_CLOSED != 0,
                component: None,
            }
        })
        .collect();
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
            operation: OperationV1::PlanarSrf,
            boundaries,
        },
    };
    let (mut session, step) = Session::begin(input).map_err(|e| e.diagnostic)?;
    // MEASURED `PlanarSrfCmd.execute`: an unusable selection finishes with its message.
    if let StepOutcomeV1::AwaitInput {
        diagnostic: Some(error),
        ..
    } = step.outcome
    {
        return Ok(PlanarSrfDecision::Done {
            message: error.diagnostic,
        });
    }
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
    let step = feed(
        &mut session,
        EventValueV1::Parsed(ParsedInputV1::ConfirmSelection),
    )?;
    let StepOutcomeV1::AwaitService { request } = step.outcome else {
        return Err(format!("unexpected PlanarSrf outcome {:?}", step.outcome));
    };
    if phase == PLANARSRF_PLAN {
        let FamilyServiceRequestV1::BuildPlanarSurfaces { boundaries, .. } = &request.request;
        let mut build = vec![false; rows.len()];
        for fact in boundaries {
            let r = row(&fact.operand.object_id)
                .filter(|&r| r < rows.len())
                .ok_or("boundary row")?;
            build[r] = true;
        }
        return Ok(PlanarSrfDecision::Build { rows: build });
    }
    // The host's builder answers the service: `built` exact planar surfaces.
    let results = (0..built)
        .map(|i| ExactRefV1 {
            token: (i as u64 + 1).to_le_bytes().to_vec(),
            geometry_kind: GeometryKindV1::Surface,
            authority: ExactAuthorityV1::ExactPlanarWithRecipe,
            recipe_valid: true,
        })
        .collect();
    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: request.correlation,
        result: FamilyServiceResultV1::PlanarSurfacesBuilt {
            results,
            ignored_ids: Vec::new(),
        },
    };
    let step = feed(&mut session, EventValueV1::ServiceReply(reply))?;
    match step.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::PlanarSurfaces { ignored_ids, .. } = plan.family;
            let mut ignored = Vec::with_capacity(ignored_ids.len());
            for oid in &ignored_ids {
                let r = row(oid).filter(|&r| r < names.len()).ok_or("ignored row")?;
                ignored.push(names[r]);
            }
            // MEASURED (#106): a successful PlanarSrf prints nothing, except the
            // selected items that are not curves.
            let message = if ignored.is_empty() {
                String::new()
            } else {
                format!("Not curves, ignored: {}", ignored.join(", "))
            };
            Ok(PlanarSrfDecision::Done { message })
        }
        StepOutcomeV1::Refused { error, .. } => Ok(PlanarSrfDecision::Done {
            message: format!("PlanarSrf: {}", error.diagnostic),
        }),
        other => Err(format!("unexpected PlanarSrf outcome {other:?}")),
    }
}

/// C record for [`nc_planarsrf_plan`] (`NcPlanarSrfPlan` in `include/command_core.h`).
#[repr(C)]
pub struct PlanarSrfPlan {
    pub version: u32,
    pub size: u32,
    pub phase: u32,
    pub outcome: u32,
    /// `count` row flags (`PLANARSRF_CURVE | PLANARSRF_CLOSED`).
    pub rows: *const u8,
    pub count: usize,
    /// RESULT: the rows' names, each followed by one NUL byte.
    pub names: *const u8,
    pub names_len: usize,
    /// RESULT: the number of surfaces the host built.
    pub built: usize,
    /// `count` bytes; on OK with outcome BUILD, 1 marks a row sent to the builder.
    pub build: *mut u8,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

/// Decide a `PlanarSrf` phase (see the module docs). Returns NC_OK, NC_MALFORMED (bad
/// record or an internal refusal; nothing is written) or NC_CAPACITY (`message_len`
/// holds the required size; retry the same request).
///
/// # Safety
/// `request` must point to a valid record whose pointers cover their counts.
#[no_mangle]
pub unsafe extern "C" fn nc_planarsrf_plan(request: *mut PlanarSrfPlan) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(r) = request.as_mut() else {
            return MALFORMED;
        };
        if r.version != crate::ABI_VERSION
            || r.size as usize != std::mem::size_of::<PlanarSrfPlan>()
        {
            return MALFORMED;
        }
        if (r.count > 0 && (r.rows.is_null() || r.build.is_null()))
            || (r.names_len > 0 && r.names.is_null())
            || r.count > 1 << 20
            || r.names_len > 1 << 24
            || r.built > 1 << 20
        {
            return MALFORMED;
        }
        let rows = if r.count == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(r.rows, r.count)
        };
        let raw = if r.names_len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(r.names, r.names_len)
        };
        let Ok(text) = std::str::from_utf8(raw) else {
            return MALFORMED;
        };
        let names: Vec<&str> = match text.strip_suffix('\0') {
            Some(body) => body.split('\0').collect(),
            None if text.is_empty() => Vec::new(),
            None => return MALFORMED,
        };
        let decision = match decide(r.phase, rows, &names, r.built) {
            Ok(d) => d,
            Err(_) => return MALFORMED,
        };
        let message = match &decision {
            PlanarSrfDecision::Done { message } => message.as_str(),
            PlanarSrfDecision::Build { .. } => "",
        };
        r.message_len = message.len();
        if message.len() > r.message_capacity || (!message.is_empty() && r.message.is_null()) {
            return CAPACITY;
        }
        if !message.is_empty() {
            std::ptr::copy_nonoverlapping(message.as_ptr(), r.message, message.len());
        }
        match decision {
            PlanarSrfDecision::Build { rows } => {
                for (i, b) in rows.iter().enumerate() {
                    *r.build.add(i) = u8::from(*b);
                }
                r.outcome = PLANARSRF_BUILD;
            }
            PlanarSrfDecision::Done { .. } => r.outcome = PLANARSRF_DONE,
        }
        OK
    }))
    .unwrap_or(MALFORMED)
}
