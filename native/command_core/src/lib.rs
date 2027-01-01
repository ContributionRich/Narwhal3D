//! Native command sessions behind a versioned C ABI (#203, #205).
//!
//! No host pointer is retained, no borrowed Python object crosses this boundary
//! and no panic unwinds into the caller. Sessions are generation-checked handles
//! into one bounded registry; independent sessions never share state. See
//! `include/command_core.h` for the exact contract and `README.md` for its scope.
pub mod arc;
pub mod arc_blend;
pub mod array;
pub mod array_linear;
pub mod array_polar;
pub mod catalog;
pub mod catalog_abi;
pub mod catenary_command_v1;
pub mod close_curves_command_v1;
pub mod coil_command_v1;
pub mod controller;
pub mod controller_abi;
pub mod convert_to_single_spans;
pub mod create_control_curve_v1;
pub mod create_interpolated_curve_v1;
pub mod crv_deviation;
pub mod curvature;
pub mod curve_cmds;
pub mod curve_endpoint_markers_v1;
pub mod curve_input;
pub mod curve_output;
pub mod curve_through_points_v1;
pub mod divide;
pub mod ellipse;
pub mod engine;
pub mod evaluate_uv_pt;
pub mod extend;
pub mod extract_control_polygon_v1;
pub mod extract_curve_controls_v1;
pub mod extrude;
pub mod fillet;
pub mod find_text;
pub mod handle_curve_session_v1;
pub mod insert_knot_command_v1;
pub mod join;
pub mod join_curves_command_v1;
pub mod layer_commands;
pub mod make_nonperiodic;
pub mod make_periodic;
pub mod make_uniform;
pub mod match_curve_direction_v1;
pub mod mesh_box;
pub mod mesh_quadrics;
pub mod mesh_sphere;
pub mod object_cmds;
pub mod offset;
pub mod other_commands;
pub mod pipe;
pub mod polygon;
pub mod polyline;
pub mod primitives;
pub mod protocol;
pub mod rectangle;
pub mod revolve;
pub mod selection;
pub mod selection_visibility;
pub mod sketch_session;
pub mod split;
pub mod surface_cmds;
pub mod text;
pub mod trim;

pub use catalog_abi::*;
pub use controller_abi::*;
use engine::{CommandId, Error, Input, Outcome, Reply, Session, MAX_TEXT};
use protocol::{CPlane, Context};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

pub const ABI_VERSION: u32 = 1;
pub const OK: i32 = 0;
pub const MALFORMED: i32 = 1;
pub const VERSION_MISMATCH: i32 = 2;
pub const CAPACITY: i32 = 3;
pub const STALE: i32 = 4;
pub const BUSY: i32 = 5;
pub const FAILED: i32 = 6;
pub const CLOSED: i32 = 7;
pub const DUPLICATE: i32 = 8;
pub const OUT_OF_ORDER: i32 = 9;
pub const UNSUPPORTED: i32 = 10;
pub const LIMIT: i32 = 11;

pub const INPUT_ENTER: u32 = 1;
pub const INPUT_CANCEL: u32 = 2;
pub const INPUT_TEXT: u32 = 3;
pub const INPUT_POINT: u32 = 4;
pub const INPUT_TEXT_CURSOR: u32 = 6;
/// Rectangle AroundCurve centre (#564): `point` is the host-snapped WORLD point on the
/// selected curve and `text` the curve tangent there as `"x,y,z"` (exact decimal floats).
pub const INPUT_CURVE_POINT: u32 = 7;
/// Typed operand names the host did not find: the context's selection (#230).
pub const INPUT_UNKNOWN_NAMES: u32 = 8;
/// `NcCurveInput.kind`: exact NURBS curve data (`nc_session_feed_curve`).
pub const INPUT_NURBS_CURVE: u32 = 9;
pub const LOFT_CLOSED: u32 = 1;
pub const LOFT_POINT: u32 = 2;
pub const LOFT_START: u32 = 4;
pub const CURVATURE_TARGET_CURVE: u32 = 1;
pub const CURVATURE_TARGET_SURFACE: u32 = 2;
pub const CURVATURE_FLAG_RATIONAL: u32 = 1;
pub const CURVATURE_FLAG_CLOSED_U: u32 = 2;
pub const CURVATURE_FLAG_CLOSED_V: u32 = 4;

pub const OUTCOME_APPLIED: u32 = 1;
pub const OUTCOME_FAILED: u32 = 2;
pub const OUTCOME_CANCELLED: u32 = 3;

pub const REPLY_CLEAR_SELECTION: u32 = 1;

pub const SESSIONS: usize = 64;
pub const MAX_SELECTION: usize = 65_536;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SessionHandle {
    pub slot: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TextRef {
    pub text: *const u8,
    pub len: usize,
}

/// Host facts for one call. Null means World Top, Millimeters, nothing selected.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ContextRecord {
    pub version: u32,
    pub size: u32,
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
    pub model_unit: *const u8,
    pub model_unit_len: usize,
    pub selection: *const TextRef,
    pub selection_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SessionConfig {
    pub version: u32,
    pub size: u32,
    pub command: u32,
    pub reserved: u32,
    pub document_revision: u64,
    pub context: *const ContextRecord,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SessionResult {
    pub status: i32,
    pub session: SessionHandle,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub kind: u32,
    pub reserved: u32,
    pub point: [f64; 3],
    pub text: *const u8,
    pub text_len: usize,
    pub context: *const ContextRecord,
}

/// `NcCurveInput` in include/command_core.h: one named curve's exact NURBS data.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CurveInputRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    /// `NC_INPUT_NURBS_CURVE`.
    pub kind: u32,
    /// `NC_CURVE_*`.
    pub flags: u32,
    pub degree: u32,
    pub rational: u32,
    pub name: *const u8,
    pub name_len: usize,
    pub knots: *const f64,
    pub knot_count: usize,
    /// Four doubles per control point: `x*w, y*w, z*w, w`.
    pub cvs: *const f64,
    pub cv_count: usize,
    pub context: *const ContextRecord,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EffectResult {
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

/// In: request, effect, document_revision (the host's current revision).
/// Out on OK: effect_kind, effect_revision and point, copied from the session.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClaimRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub effect_kind: u32,
    pub reserved: u32,
    pub effect_revision: u64,
    pub point: [f64; 3],
}

/// In: request, effect. Out: count (always), names_len (required bytes, also on
/// CAPACITY) and, on OK, the names separated by single NUL bytes (no trailing NUL).
#[repr(C)]
pub struct NamesRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub count: u32,
    pub reserved: u32,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcEffectCurve` in include/command_core.h. In: request, effect (both 0 = the session's live
/// preview), index (`COUNT_ONLY` = count only), the two buffers and their capacities. Out:
/// count always; for a real index its hints, degree, rational and the required knot_count and
/// cv_count (also on CAPACITY); on OK the data copied.
#[repr(C)]
pub struct EffectCurveRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub index: u32,
    pub count: u32,
    pub kind: u32,
    pub join: u32,
    pub group: u32,
    pub flags: u32,
    pub degree: u32,
    pub rational: u32,
    pub knots: *mut f64,
    pub knot_capacity: usize,
    pub knot_count: usize,
    /// Four doubles per control point: `x*w, y*w, z*w, w`.
    pub cvs: *mut f64,
    pub cv_capacity: usize,
    pub cv_count: usize,
}

/// In: request, effect, points_capacity (room for that many {x,y,z}). Out: count
/// (always, also on CAPACITY) and, on OK, `count` points copied to `points`.
#[repr(C)]
pub struct PointsRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub count: u32,
    pub reserved: u32,
    pub points: *mut [f64; 3],
    pub points_capacity: usize,
}

/// Read-only snapshot of live `Polygon` session state for host preview/UI glue.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PolygonStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub pending_option: u32,
    pub num_sides: u32,
    pub flags: u32,
    pub point_count: u32,
    pub reserved: u32,
    pub points: [[f64; 3]; 2],
}

/// `NcExtrudeState`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ExtrudeStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// 1-based option index whose value is being asked, 0 for none.
    pub pending_option: u32,
    pub flags: u32,
    /// The step index of the first Direction point / of the last SetBasePoint, 0 for none.
    pub direction_index: u32,
    pub base_index: u32,
    pub name_count: u32,
    pub point_count: u32,
    pub reserved: [u32; 2],
    pub default_distance: f64,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
    pub points: *mut [f64; 3],
    pub points_capacity: usize,
}

/// `NcPipeState` in include/command_core.h (#231).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PipeStateRecord {
    pub version: u32,
    pub size: u32,
    /// `pipe::Role`: 0 rails, 1 start, 2 second start, 3 end, 4 second end, 5 station point,
    /// 6 station size.
    pub role: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// 1-based option index whose value is being asked, 0 for none.
    pub pending_option: u32,
    /// `NC_PIPE_*`.
    pub flags: u32,
    /// `NC_PIPE_CAP_*` and `NC_PIPE_BLEND_*`.
    pub cap: u32,
    pub blend: u32,
    pub station_count: u32,
    pub name_count: u32,
    pub reserved: u32,
    /// The entered start / end size as a radius; 0 when none (see the HAS flags).
    pub start_radius: f64,
    pub end_radius: f64,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcArrayState` in include/command_core.h (#006).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ArrayStateRecord {
    pub version: u32,
    pub size: u32,
    /// `array::Role`.
    pub role: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// `NC_ARRAY_*`.
    pub flags: u32,
    /// Zero until all three counts are entered.
    pub counts: [u32; 3],
    pub name_count: u32,
    /// Entered X/Y/Z spacings (see the HAS flags) and the unit cell's first corner.
    pub spacings: [f64; 3],
    pub corner: [f64; 3],
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcArrayLinearState` in include/command_core.h.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ArrayLinearStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// `NC_ARRAY_LINEAR_*`.
    pub flags: u32,
    /// The `Number` option: the total item count, original included.
    pub count: u32,
    pub name_count: u32,
    pub reserved: u32,
    pub first: [f64; 3],
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcArrayPolarState` in include/command_core.h (#705).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ArrayPolarStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// `NC_ARRAY_POLAR_*`.
    pub flags: u32,
    /// Zero until entered.
    pub count: u32,
    pub name_count: u32,
    pub reserved: u32,
    pub center: [f64; 3],
    pub fill: f64,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcDivideState` in include/command_core.h.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DivideStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// `NC_DIVIDE_ROLE_*`.
    pub role: u32,
    /// `NC_DIVIDE_*`.
    pub flags: u32,
    pub name_count: u32,
    /// Curves fed so far (`nc_session_feed_curve`).
    pub curve_count: u32,
    /// The entered count, length or chord length (zero until entered).
    pub value: f64,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcCrvDeviationInterval` in include/command_core.h.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CrvDeviationIntervalRecord {
    pub u_start: f64,
    pub u_end: f64,
    pub min_distance: f64,
    pub max_distance: f64,
    pub start_a: [f64; 3],
    pub start_b: [f64; 3],
    pub end_a: [f64; 3],
    pub end_b: [f64; 3],
    pub min_a: [f64; 3],
    pub min_b: [f64; 3],
    pub max_a: [f64; 3],
    pub max_b: [f64; 3],
    pub min_u: f64,
    pub min_v: f64,
    pub max_u: f64,
    pub max_v: f64,
}

/// `NcCrvDeviationState` in include/command_core.h.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CrvDeviationStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// `NC_CRV_DEVIATION_ROLE_*`.
    pub role: u32,
    /// `NC_CRV_DEVIATION_*`.
    pub flags: u32,
    pub name_count: u32,
    pub curve_count: u32,
    pub interval_count: u32,
    pub reserved: u32,
    pub min_distance: f64,
    pub max_distance: f64,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
    pub intervals: *mut CrvDeviationIntervalRecord,
    pub intervals_capacity: usize,
}

/// `NcRevolveState` in include/command_core.h (#52).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RevolveStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub step_count: u32,
    /// 1-based option index whose value is being asked, 0 for none.
    pub pending_option: u32,
    /// `NC_REVOLVE_*`.
    pub flags: u32,
    pub name_count: u32,
    pub reserved: u32,
    /// Valid when the matching `NC_REVOLVE_HAS_*` flag is set.
    pub axis_start: [f64; 3],
    pub axis_end: [f64; 3],
    pub start_angle: f64,
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// `NcLoftState` in include/command_core.h.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LoftStateRecord {
    pub version: u32,
    pub size: u32,
    /// 0 the curves, 1 the start point, 2 the end point.
    pub step: u32,
    /// 1-based option index whose value is being asked, 0 for none.
    pub pending_option: u32,
    pub flags: u32,
    pub style: u32,
    pub name_count: u32,
    pub reserved: u32,
    /// Zero unless `LOFT_START` is set.
    pub start: [f64; 3],
    pub names: *mut u8,
    pub names_capacity: usize,
    pub names_len: usize,
}

/// Out: active Rectangle session state for host preview, command-bar step kind,
/// ortho permission and axis constraint (#320).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectangleStateRecord {
    pub version: u32,
    pub size: u32,
    pub mode: u32,
    pub step: u32,
    pub flags: u32,
    pub point_count: u32,
    pub scalar: f64,
    pub points: [[f64; 3]; 4],
    pub step_index: u32,
    pub step_count: u32,
    pub steps: [u32; rectangle::RECT_MAX_STEPS],
}

/// Read-only snapshot of live `Line` session state for host preview/axis-constraint glue (#219).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LineStateRecord {
    pub version: u32,
    pub size: u32,
    pub step_index: u32,
    pub pending_option: u32,
    pub mode: u32,
    pub flags: u32,
    pub arg_count: u32,
    pub reserved: u32,
    pub arg_kinds: [u32; 4],
    pub args: [[f64; 3]; 4],
    pub axis_origin: [f64; 3],
    pub axis_dir: [f64; 3],
}

/// Read-only snapshot of a live `FilletEdge`/`ChamferEdge` session (#232). In: `edges`,
/// `edges_capacity`. `edge_count` is always written, also on CAPACITY.
#[repr(C)]
pub struct BevelStateRecord {
    pub version: u32,
    pub size: u32,
    pub phase: u32,
    pub pick: u32,
    pub pending_option: u32,
    pub flags: u32,
    pub continuity: u32,
    pub direction: u32,
    pub edge_count: u32,
    pub reserved: u32,
    pub next_size: f64,
    pub angle_tolerance: f64,
    pub gap_tolerance: f64,
    pub edges: *mut [f64; 3],
    pub edges_capacity: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CurvatureTargetRecord {
    pub version: u32,
    pub size: u32,
    pub target_kind: u32,
    pub flags: u32,
    pub order_u: u32,
    pub order_v: u32,
    pub reserved: u32,
    pub knots_u: *const f64,
    pub knots_u_len: usize,
    pub knots_v: *const f64,
    pub knots_v_len: usize,
    pub cvs: *const f64,
    pub cvs_len: usize,
}

#[repr(C)]
pub struct ReplyRecord {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub transition: u32,
    pub effect_kind: u32,
    pub flags: u32,
    pub reserved: u32,
    pub effect: u64,
    pub effect_revision: u64,
    pub point: [f64; 3],
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub prompt_len: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

struct Entry {
    generation: u32,
    session: Session,
}

struct Registry {
    next: u32,
    slots: Vec<Option<Entry>>,
    /// The last acknowledged `ExtrudeCrv` distance, the next session's Enter default (#229).
    extrude_distance: f64,
    /// The last counts an `Array` session entered, the next session's Enter defaults (#006).
    array_counts: [u32; 3],
    /// Sticky option values per command, written only when a session completes (`Done`).
    sticky: engine::StickyStore,
    /// `ArrayLinear` `(Number, Preview)` of the last CREATED array (sticky on completion only).
    array_linear: (u32, bool),
    /// The last completed `Curvature` session's `MarkCurvature` option (#978).
    mark_curvature: bool,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 1,
    slots: Vec::new(),
    extrude_distance: 0.0,
    array_counts: array::DEFAULT_COUNTS,
    sticky: engine::StickyStore::new(),
    array_linear: (array_linear::DEFAULT_COUNT, array_linear::DEFAULT_PREVIEW),
    mark_curvature: false,
});

fn code(error: Error) -> i32 {
    match error {
        Error::Malformed => MALFORMED,
        Error::Stale => STALE,
        Error::Duplicate => DUPLICATE,
        Error::OutOfOrder => OUT_OF_ORDER,
        Error::Busy => BUSY,
        Error::Unsupported => UNSUPPORTED,
        Error::Closed => CLOSED,
    }
}

/// Runs `f` under the registry lock; a panic or poisoned lock fails closed.
fn guarded<T: Copy>(fallback: T, f: impl FnOnce(&mut Registry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match REGISTRY.lock() {
        Ok(mut registry) => f(&mut registry),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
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

/// # Safety
/// `ptr` must be valid and properly aligned for `len` `f64` elements when `len > 0`.
unsafe fn borrow_doubles<'a>(ptr: *const f64, len: usize) -> Result<&'a [f64], i32> {
    if len == 0
        || len > MAX_SELECTION
        || ptr.is_null()
        || !(ptr as usize).is_multiple_of(std::mem::align_of::<f64>())
    {
        return Err(MALFORMED);
    }
    let bytes = len
        .checked_mul(std::mem::size_of::<f64>())
        .ok_or(MALFORMED)?;
    if (ptr as usize).checked_add(bytes).is_none() {
        return Err(MALFORMED);
    }
    Ok(std::slice::from_raw_parts(ptr, len))
}

/// # Safety
/// `ptr` must be null with `len == 0`, or valid for `len` bytes.
unsafe fn borrowed_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() || len > MAX_TEXT {
        return Err(MALFORMED);
    }
    match std::str::from_utf8(std::slice::from_raw_parts(ptr, len)) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => Err(MALFORMED),
    }
}

/// An owned copy of the host context; nothing borrowed outlives the call.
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

/// # Safety
/// `ptr` must be null or a valid context whose spans are readable.
unsafe fn context(ptr: *const ContextRecord) -> Result<OwnedContext, i32> {
    let Some(c) = ptr.as_ref().copied() else {
        return Ok(OwnedContext {
            cplane: CPlane::WORLD_TOP,
            unit: "Millimeters".into(),
            selection: Vec::new(),
        });
    };
    header_ok(c.version, c.size, std::mem::size_of::<ContextRecord>())?;
    let plane = [c.origin, c.xaxis, c.yaxis, c.zaxis];
    if !plane.iter().flatten().all(|v| v.is_finite()) {
        return Err(MALFORMED);
    }
    let unit = borrowed_text(c.model_unit, c.model_unit_len)?.to_owned();
    if unit.is_empty() || c.selection_len > MAX_SELECTION {
        return Err(MALFORMED);
    }
    if c.selection.is_null() && c.selection_len != 0 {
        return Err(MALFORMED);
    }
    let refs = if c.selection_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(c.selection, c.selection_len)
    };
    let mut selection = Vec::with_capacity(refs.len());
    for r in refs {
        let name = borrowed_text(r.text, r.len)?;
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

/// Checks reply buffers before anything mutates. On CAPACITY only the two
/// length fields are written and nothing is copied.
fn deliver(out: &mut ReplyRecord, reply: &Reply) -> Result<(), i32> {
    let prompt = reply.prompt.as_bytes();
    let message = reply.message.as_bytes();
    if (out.prompt.is_null() && out.prompt_capacity != 0)
        || (out.message.is_null() && out.message_capacity != 0)
    {
        return Err(MALFORMED);
    }
    if reply
        .effect
        .as_ref()
        .is_some_and(|e| matches!(e.payload, engine::Payload::Execute(_)))
    {
        return Err(FAILED); // a Rust-only effect can never reach the C ABI
    }
    if prompt.len() > out.prompt_capacity || message.len() > out.message_capacity {
        out.prompt_len = prompt.len();
        out.message_len = message.len();
        return Err(CAPACITY);
    }
    // SAFETY: capacities were checked above; the caller guarantees the buffers.
    unsafe {
        if !prompt.is_empty() {
            std::ptr::copy_nonoverlapping(prompt.as_ptr(), out.prompt, prompt.len());
        }
        if !message.is_empty() {
            std::ptr::copy_nonoverlapping(message.as_ptr(), out.message, message.len());
        }
    }
    out.prompt_len = prompt.len();
    out.message_len = message.len();
    out.request = reply.request;
    out.document_revision = reply.revision;
    out.transition = reply.transition as u32;
    out.flags = if reply.clear_selection {
        REPLY_CLEAR_SELECTION
    } else {
        0
    };
    out.reserved = 0;
    match &reply.effect {
        Some(effect) => {
            out.effect_kind = effect.kind() as u32;
            out.effect = effect.id;
            out.effect_revision = effect.base_revision;
            out.point = match &effect.payload {
                engine::Payload::CreatePoint(p)
                | engine::Payload::TranslateObjects(_, p)
                | engine::Payload::CreateLine(p, _)
                | engine::Payload::CreateCircle(p, ..)
                | engine::Payload::CreateBox(p, ..)
                | engine::Payload::CreateCylinder(p, ..)
                | engine::Payload::CreateArc(p, ..) => *p,
                engine::Payload::CreatePrimitive(r) => r.center,
                engine::Payload::CreatePolygon { center, .. } => *center,
                engine::Payload::CreatePolygonPolyline { points, .. }
                | engine::Payload::CreatePolyline(points) => {
                    points.first().copied().unwrap_or([0.0; 3])
                }
                engine::Payload::CreateLoft {
                    style,
                    closed,
                    start_point,
                    end_point,
                    ..
                } => engine::loft_meta(*style, *closed, *start_point, *end_point),
                engine::Payload::CopyObjects(_, vectors) => {
                    vectors.first().copied().unwrap_or([0.0; 3])
                }
                engine::Payload::BooleanUnion {
                    operands,
                    delete_input,
                }
                | engine::Payload::BooleanIntersection {
                    operands,
                    delete_input,
                } => [
                    operands.len() as f64,
                    f64::from(u8::from(*delete_input)),
                    0.0,
                ],
                engine::Payload::BooleanDifference {
                    target_count,
                    delete_input,
                    delete_cutters,
                    ..
                } => [
                    *target_count as f64,
                    f64::from(u8::from(*delete_input)),
                    f64::from(u8::from(*delete_cutters)),
                ],
                engine::Payload::CreateEllipse(geom) => geom.center,
                engine::Payload::FilletEdges(b) | engine::Payload::ChamferEdges(b) => {
                    b.summary_point()
                }
                engine::Payload::ExtrudeCrv(request) => {
                    [request.distance, f64::from(request.flags), 0.0]
                }
                engine::Payload::Extrude(request) => [
                    request.distance,
                    f64::from(request.flags),
                    request.taper_deg,
                ],
                engine::Payload::CreateRectangle(corners, _) => corners[0],
                engine::Payload::CreatePlanarSurface(corners) => corners[0],
                engine::Payload::CreatePipe(request) => request.rows()[1],
                engine::Payload::Surface(request) => request.rows()[0],
                engine::Payload::Curves(request) => {
                    request.points.first().copied().unwrap_or([0.0; 3])
                }
                engine::Payload::CreateRevolve(request) => request.axis[0],
                engine::Payload::MarkCurvature { point, .. } => *point,
                engine::Payload::EvaluateUVPt(ref req) => req.point,
                engine::Payload::CreateMeshSphere(ref req) => req.center,
                engine::Payload::CreateMeshBox(ref req) => req.corner,
                engine::Payload::CreateMeshEllipsoid(ref req) => req.center,
                engine::Payload::CreateMeshTruncatedCone(ref req) => req.base,
                _ => [0.0; 3],
            };
        }
        None => {
            out.effect_kind = 0;
            out.effect = 0;
            out.effect_revision = 0;
            out.point = [0.0; 3];
        }
    }
    Ok(())
}

/// # Safety
/// `out` must be null or a valid, exclusively borrowed reply record.
unsafe fn reply_out<'a>(out: *mut ReplyRecord) -> Result<&'a mut ReplyRecord, i32> {
    let out = out.as_mut().ok_or(MALFORMED)?;
    header_ok(out.version, out.size, std::mem::size_of::<ReplyRecord>())?;
    Ok(out)
}

impl Registry {
    fn get(&mut self, handle: SessionHandle) -> Option<&mut Entry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }

    /// Applies `step` to a session, publishing the new state only if the reply
    /// was delivered. Finished sessions remain addressable until destroyed.
    fn transition(
        &mut self,
        handle: SessionHandle,
        out: &mut ReplyRecord,
        step: impl FnOnce(&Session) -> Result<(Session, Reply), Error>,
    ) -> i32 {
        let Some(entry) = self.get(handle) else {
            return STALE;
        };
        let (next, reply) = match step(&entry.session) {
            Ok(pair) => pair,
            Err(error) => return code(error),
        };
        if let Err(status) = deliver(out, &reply) {
            return status;
        }
        let sticky = engine::StickyStore::completed(&next, &reply);
        let distance = next.remembered_extrude_distance();
        let counts = next.remembered_array_counts();
        let linear = next.remembered_array_linear();
        let mark_curvature = next.remembered_mark_curvature();
        entry.session = next;
        self.sticky.record(sticky);
        if let Some(linear) = linear {
            self.array_linear = linear;
        }
        if let Some(counts) = counts {
            self.array_counts = counts;
        }
        if let Some(distance) = distance {
            self.extrude_distance = distance;
        }
        if let Some(mark) = mark_curvature {
            self.mark_curvature = mark;
        }
        OK
    }
}

#[no_mangle]
pub extern "C" fn nc_abi_version() -> u32 {
    ABI_VERSION
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_create(
    config: *const SessionConfig,
    out: *mut ReplyRecord,
) -> SessionResult {
    let fail = |status| SessionResult {
        status,
        session: SessionHandle::default(),
    };
    let Some(config) = config.as_ref().copied() else {
        return fail(MALFORMED);
    };
    if let Err(status) = header_ok(
        config.version,
        config.size,
        std::mem::size_of::<SessionConfig>(),
    ) {
        return fail(status);
    }
    if config.reserved != 0 {
        return fail(MALFORMED);
    }
    let Some(command) = CommandId::from_raw(config.command) else {
        return fail(UNSUPPORTED);
    };
    let ctx = match context(config.context) {
        Ok(ctx) => ctx,
        Err(status) => return fail(status),
    };
    let out = match reply_out(out) {
        Ok(out) => out,
        Err(status) => return fail(status),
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
            return fail(LIMIT); // never wrap: old handles must never revive
        };
        let (session, reply) = if command == engine::CommandId::Array {
            Session::new_array(config.document_revision, &ctx.view(), registry.array_counts)
        } else if command == engine::CommandId::ArrayLinear {
            Session::new_array_linear(config.document_revision, &ctx.view(), registry.array_linear)
        } else {
            Session::new_with_defaults(
                command,
                config.document_revision,
                &ctx.view(),
                registry.extrude_distance,
                registry.mark_curvature,
            )
        };
        let (session, reply) = registry.sticky.seed(session, reply);
        if let Err(status) = deliver(out, &reply) {
            return fail(status);
        }
        let generation = registry.next;
        registry.next = after;
        let entry = Some(Entry {
            generation,
            session,
        });
        if slot == registry.slots.len() {
            registry.slots.push(entry);
        } else {
            registry.slots[slot] = entry;
        }
        SessionResult {
            status: OK,
            session: SessionHandle {
                slot: slot as u32 + 1,
                generation,
            },
        }
    })
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_feed(
    session: SessionHandle,
    input: *const InputRecord,
    out: *mut ReplyRecord,
) -> i32 {
    let Some(input) = input.as_ref().copied() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        input.version,
        input.size,
        std::mem::size_of::<InputRecord>(),
    ) {
        return status;
    }
    if input.reserved != 0 {
        return MALFORMED;
    }
    let text = match input.kind {
        INPUT_TEXT | INPUT_TEXT_CURSOR | INPUT_CURVE_POINT => {
            match borrowed_text(input.text, input.text_len) {
                Ok(text) => Some(text),
                Err(status) => return status,
            }
        }
        _ if !input.text.is_null() || input.text_len != 0 => return MALFORMED,
        _ => None,
    };
    let parsed = match (input.kind, text) {
        (INPUT_ENTER, _) => Some(Input::Enter),
        (INPUT_CANCEL, _) => Some(Input::Cancel),
        (INPUT_TEXT, Some(text)) => Some(Input::Text(text)),
        (INPUT_POINT, _) => Some(Input::Point(input.point)),
        (INPUT_TEXT_CURSOR, Some(text)) => Some(Input::TextWithCursor(text, input.point)),
        (INPUT_CURVE_POINT, Some(text)) => match parse_vector(text) {
            Some(tangent) => Some(Input::CurvePoint(input.point, tangent)),
            None => return MALFORMED,
        },
        (INPUT_UNKNOWN_NAMES, _) => None,
        _ => return MALFORMED,
    };
    if !matches!(
        input.kind,
        INPUT_POINT | INPUT_TEXT_CURSOR | INPUT_CURVE_POINT
    ) && input.point != [0.0; 3]
    {
        return MALFORMED;
    }
    let ctx = match context(input.context) {
        Ok(ctx) => ctx,
        Err(status) => return status,
    };
    let out = match reply_out(out) {
        Ok(out) => out,
        Err(status) => return status,
    };
    guarded(FAILED, |registry| {
        registry.transition(session, out, |s| {
            let (request, revision) = (input.request, input.document_revision);
            match parsed {
                Some(parsed) => s.feed(request, revision, parsed, &ctx.view()),
                None => s.refuse_names(request, revision, ctx.view().selection),
            }
        })
    })
}

/// Feed one named curve's exact NURBS data (`NC_INPUT_NURBS_CURVE`).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_feed_curve(
    session: SessionHandle,
    input: *const CurveInputRecord,
    out: *mut ReplyRecord,
) -> i32 {
    let Some(input) = input.as_ref().copied() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        input.version,
        input.size,
        std::mem::size_of::<CurveInputRecord>(),
    ) {
        return status;
    }
    if input.kind != INPUT_NURBS_CURVE || input.name_len > MAX_TEXT {
        return MALFORMED;
    }
    let name = match borrowed_text(input.name, input.name_len) {
        Ok(name) => name,
        Err(status) => return status,
    };
    let bounded = |ptr: *const f64, len: usize, limit: usize| -> Result<&[f64], i32> {
        if len == 0 {
            return Ok(&[]);
        }
        if ptr.is_null() || len > limit {
            return Err(MALFORMED);
        }
        // SAFETY: the caller guarantees `len` readable doubles; `len` is bounded above.
        Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
    };
    let cv_limit = curve_input::MAX_CURVE_CVS;
    let (knots, cvs) = match (
        bounded(input.knots, input.knot_count, cv_limit + 64),
        input
            .cv_count
            .checked_mul(4)
            .ok_or(MALFORMED)
            .and_then(|n| bounded(input.cvs, n, (cv_limit + 1) * 4)),
    ) {
        (Ok(k), Ok(c)) => (k, c),
        _ => return MALFORMED,
    };
    let out = match reply_out(out) {
        Ok(out) => out,
        Err(status) => return status,
    };
    let curve = match curve_input::CurveData::new(
        name,
        input.flags,
        input.degree,
        input.rational,
        knots,
        cvs,
    ) {
        Ok(curve) => curve,
        Err(refusal) => {
            // Refused by name: the reason goes to `message` when it fits.
            let reason = format!("curve {name}: {}", refusal.message());
            out.message_len = reason.len();
            if !out.message.is_null() && reason.len() <= out.message_capacity {
                // SAFETY: the caller guarantees `message_capacity` writable bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(reason.as_ptr(), out.message, reason.len())
                };
            }
            return MALFORMED;
        }
    };
    if let Err(status) = context(input.context) {
        return status;
    }
    guarded(FAILED, |registry| {
        registry.transition(session, out, |s| {
            s.feed_curve(input.request, input.document_revision, curve)
        })
    })
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_resolve(
    session: SessionHandle,
    result: *const EffectResult,
    out: *mut ReplyRecord,
) -> i32 {
    let Some(result) = result.as_ref().copied() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        result.version,
        result.size,
        std::mem::size_of::<EffectResult>(),
    ) {
        return status;
    }
    if result.reserved != 0 {
        return MALFORMED;
    }
    let text = match borrowed_text(result.text, result.text_len) {
        Ok(text) => text,
        Err(status) => return status,
    };
    let revision = result.document_revision;
    let outcome = match result.outcome {
        OUTCOME_APPLIED => Outcome::Applied { revision, text },
        OUTCOME_FAILED => Outcome::Failed {
            revision,
            reason: text,
        },
        OUTCOME_CANCELLED if text.is_empty() => Outcome::Cancelled { revision },
        _ => return MALFORMED,
    };
    let out = match reply_out(out) {
        Ok(out) => out,
        Err(status) => return status,
    };
    guarded(FAILED, |registry| {
        registry.transition(session, out, |s| {
            s.resolve(result.request, result.effect, outcome)
        })
    })
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_claim(session: SessionHandle, claim: *mut ClaimRecord) -> i32 {
    let Some(record) = claim.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<ClaimRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 {
        return MALFORMED;
    }
    let (request, effect, revision) = (record.request, record.effect, record.document_revision);
    let claimed = guarded(Err(FAILED), |registry| {
        let Some(entry) = registry.get(session) else {
            return Err(STALE);
        };
        let (next, pending) = entry
            .session
            .claim(request, effect, revision)
            .map_err(code)?;
        let point = match &pending.payload {
            engine::Payload::CreatePoint(p)
            | engine::Payload::TranslateObjects(_, p)
            | engine::Payload::CreateLine(p, _)
            | engine::Payload::CreateCircle(p, ..)
            | engine::Payload::CreateBox(p, ..)
            | engine::Payload::CreateCylinder(p, ..)
            | engine::Payload::CreateArc(p, ..) => *p,
            engine::Payload::CreatePrimitive(r) => r.center,
            engine::Payload::CreatePolygon { center, .. } => *center,
            engine::Payload::CreatePolygonPolyline { points, .. }
            | engine::Payload::CreatePolyline(points) => {
                points.first().copied().unwrap_or([0.0; 3])
            }
            engine::Payload::CreateLoft {
                style,
                closed,
                start_point,
                end_point,
                ..
            } => engine::loft_meta(*style, *closed, *start_point, *end_point),
            engine::Payload::CopyObjects(_, vectors) => {
                vectors.first().copied().unwrap_or([0.0; 3])
            }
            engine::Payload::BooleanUnion {
                operands,
                delete_input,
            }
            | engine::Payload::BooleanIntersection {
                operands,
                delete_input,
            } => [
                operands.len() as f64,
                f64::from(u8::from(*delete_input)),
                0.0,
            ],
            engine::Payload::BooleanDifference {
                target_count,
                delete_input,
                delete_cutters,
                ..
            } => [
                *target_count as f64,
                f64::from(u8::from(*delete_input)),
                f64::from(u8::from(*delete_cutters)),
            ],
            engine::Payload::CreateEllipse(geom) => geom.center,
            engine::Payload::FilletEdges(b) | engine::Payload::ChamferEdges(b) => b.summary_point(),
            engine::Payload::ExtrudeCrv(request) => {
                [request.distance, f64::from(request.flags), 0.0]
            }
            engine::Payload::Extrude(request) => [
                request.distance,
                f64::from(request.flags),
                request.taper_deg,
            ],
            engine::Payload::CreateRectangle(corners, _) => corners[0],
            engine::Payload::CreatePlanarSurface(corners) => corners[0],
            engine::Payload::CreatePipe(request) => request.rows()[1],
            engine::Payload::Surface(request) => request.rows()[0],
            engine::Payload::Curves(request) => request.points.first().copied().unwrap_or([0.0; 3]),
            engine::Payload::CreateRevolve(request) => request.axis[0],
            engine::Payload::CreateArrayPolar(request) => {
                request.rows().get(3).copied().unwrap_or([0.0; 3])
            }
            engine::Payload::CreateDivide(request) => request.rows()[0],
            engine::Payload::CreateExtend(request) => request.rows()[0],
            engine::Payload::CreateSplit(request) => request.rows()[0],
            engine::Payload::TrimCurves(request) => request.rows()[0],
            engine::Payload::CreateFilletCurves(request)
            | engine::Payload::CreateChamferCurves(request) => request.rows()[0],
            engine::Payload::CreateArcBlend(request) => request.rows()[0],
            engine::Payload::ConvertToSingleSpans(request) => request.rows()[0],
            engine::Payload::MakeNonPeriodic(request) => request.row(),
            engine::Payload::MakeUniform(request) => request.row(),
            engine::Payload::MakePeriodic(request) => request.rows()[0],
            engine::Payload::CreateArrayLinear(request) => {
                request.offsets.first().copied().unwrap_or([0.0; 3])
            }
            engine::Payload::CreateOffsetCurve(request) => request.side,
            engine::Payload::CreateArray(request) => {
                request.offsets.first().copied().unwrap_or([0.0; 3])
            }
            engine::Payload::MarkCurvature { point, .. } => *point,
            engine::Payload::EvaluateUVPt(ref req) => req.point,
            engine::Payload::CreateMeshSphere(ref req) => req.center,
            engine::Payload::CreateMeshBox(ref req) => req.corner,
            engine::Payload::CreateMeshEllipsoid(ref req) => req.center,
            engine::Payload::CreateMeshTruncatedCone(ref req) => req.base,
            engine::Payload::DeleteObjects(_)
            | engine::Payload::JoinCurves(_)
            | engine::Payload::HideObjects(_)
            | engine::Payload::LockObjects(_)
            | engine::Payload::ShowHidden
            | engine::Payload::UnlockLocked
            | engine::Payload::TransformObjects(..)
            | engine::Payload::CopyTransformed(..)
            | engine::Payload::RigidTransformObjects(..)
            | engine::Payload::CopyRigidTransformed(..) => [0.0; 3],
            // Rust-only effects can never reach the C ABI.
            engine::Payload::Execute(_) | engine::Payload::SketchFinish(_) => return Err(FAILED),
        };
        entry.session = next;
        Ok((pending.kind() as u32, pending.base_revision, point))
    });
    match claimed {
        Ok((kind, base, point)) => {
            record.effect_kind = kind;
            record.effect_revision = base;
            record.point = point;
            OK
        }
        Err(status) => status,
    }
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_effect_names(
    session: SessionHandle,
    names: *mut NamesRecord,
) -> i32 {
    let Some(record) = names.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<NamesRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 || (record.names.is_null() && record.names_capacity != 0) {
        return MALFORMED;
    }
    let (request, effect) = (record.request, record.effect);
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let names = match entry.session.effect_names(request, effect) {
            Ok(names) => names,
            Err(error) => return code(error),
        };
        let bytes = names.join("\0").into_bytes();
        record.count = names.len() as u32;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_effect_points(
    session: SessionHandle,
    points: *mut PointsRecord,
) -> i32 {
    let Some(record) = points.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<PointsRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 || (record.points.is_null() && record.points_capacity != 0) {
        return MALFORMED;
    }
    let (request, effect) = (record.request, record.effect);
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let points = match entry.session.effect_points(request, effect) {
            Ok(points) => points,
            Err(error) => return code(error),
        };
        record.count = points.len() as u32;
        if points.len() > record.points_capacity {
            return CAPACITY;
        }
        if !points.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(points.as_ptr(), record.points, points.len()) };
        }
        OK
    })
}

/// Copy curve `record.index` of `curves` into the caller's buffers (`nc_session_effect_curve`).
///
/// # Safety
/// `record.knots` / `record.cvs` must be valid for their capacities (doubles, and 4 doubles
/// per control point) when non-null.
unsafe fn write_effect_curve(
    record: &mut EffectCurveRecord,
    curves: &[curve_output::OutputCurve],
) -> i32 {
    record.count = curves.len() as u32;
    if record.index == curve_output::COUNT_ONLY {
        return OK;
    }
    let Some(curve) = curves.get(record.index as usize) else {
        return MALFORMED;
    };
    let (knots, cvs) = (curve.knots(), curve.cvs());
    record.kind = curve.kind;
    record.join = curve.join;
    record.group = curve.group;
    record.flags = curve.flags;
    record.degree = curve.degree();
    record.rational = u32::from(curve.rational());
    record.knot_count = knots.len();
    record.cv_count = cvs.len() / 4;
    if knots.len() > record.knot_capacity || cvs.len() / 4 > record.cv_capacity {
        return CAPACITY;
    }
    if !knots.is_empty() {
        // SAFETY: capacity checked above; the caller guarantees the buffer.
        unsafe { std::ptr::copy_nonoverlapping(knots.as_ptr(), record.knots, knots.len()) };
    }
    if !cvs.is_empty() {
        // SAFETY: as above, four doubles per control point.
        unsafe { std::ptr::copy_nonoverlapping(cvs.as_ptr(), record.cvs, cvs.len()) };
    }
    OK
}

/// One exact curve of a pending effect or of the live preview.
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_effect_curve(
    session: SessionHandle,
    curve: *mut EffectCurveRecord,
) -> i32 {
    let Some(record) = curve.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<EffectCurveRecord>(),
    ) {
        return status;
    }
    if (record.knots.is_null() && record.knot_capacity != 0)
        || (record.cvs.is_null() && record.cv_capacity != 0)
    {
        return MALFORMED;
    }
    let (request, effect) = (record.request, record.effect);
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let curves = if request == 0 && effect == 0 {
            entry.session.preview_curves()
        } else {
            match entry.session.effect_curves(request, effect) {
                Ok(curves) => curves,
                Err(error) => return code(error),
            }
        };
        // SAFETY: buffer validity is the caller's contract, checked for null above.
        unsafe { write_effect_curve(record, &curves) }
    })
}

/// Read-only snapshot of live `Polygon` session state for host preview/UI glue (#321).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_polygon_state(
    session: SessionHandle,
    out: *mut PolygonStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<PolygonStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.polygon_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        record.step_index = snap.step_index;
        record.pending_option = snap.pending_option;
        record.num_sides = snap.num_sides;
        record.flags = snap.flags;
        record.point_count = snap.point_count;
        record.reserved = 0;
        record.points = snap.points;
        OK
    })
}

/// Read-only snapshot of live `Line` session state for host preview/axis-constraint glue (#219).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_line_state(
    session: SessionHandle,
    out: *mut LineStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<LineStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.line_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        record.step_index = snap.step_index;
        record.pending_option = snap.pending_option;
        record.mode = snap.mode;
        record.flags = snap.flags;
        record.arg_count = snap.arg_count;
        record.reserved = 0;
        record.arg_kinds = snap.arg_kinds;
        record.args = snap.args;
        record.axis_origin = snap.axis_origin;
        record.axis_dir = snap.axis_dir;
        OK
    })
}

/// Read-only `Pipe` state (#231).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_pipe_state(
    session: SessionHandle,
    out: *mut PipeStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<PipeStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 || (record.names.is_null() && record.names_capacity != 0) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.pipe_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.role = snap.role as u32;
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.pending_option = snap.pending_option.map_or(0, |i| i as u32 + 1);
        record.flags = snap.flags;
        record.cap = snap.cap as u32;
        record.blend = snap.blend as u32;
        record.station_count = snap.station_count as u32;
        record.name_count = snap.names.len() as u32;
        record.start_radius = snap.start_radius;
        record.end_radius = snap.end_radius;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// Read-only `Array` state (#006).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_array_state(
    session: SessionHandle,
    out: *mut ArrayStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<ArrayStateRecord>(),
    ) {
        return status;
    }
    if record.names.is_null() && record.names_capacity != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.array_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.role = snap.role as u32;
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.flags = snap.flags;
        record.counts = snap.counts;
        record.name_count = snap.names.len() as u32;
        record.spacings = snap.spacings;
        record.corner = snap.corner;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// Read-only `ArrayLinear` state.
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_array_linear_state(
    session: SessionHandle,
    out: *mut ArrayLinearStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<ArrayLinearStateRecord>(),
    ) {
        return status;
    }
    if record.names.is_null() && record.names_capacity != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.array_linear_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.flags = snap.flags;
        record.count = snap.count;
        record.name_count = snap.names.len() as u32;
        record.reserved = 0;
        record.first = snap.first;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// The `ArrayLinear` live-preview copy offsets for a WORLD cursor.
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_array_linear_preview(
    session: SessionHandle,
    cursor: *const [f64; 3],
    out: *mut [f64; 3],
    capacity: usize,
    count: *mut usize,
) -> i32 {
    let (Some(cursor), Some(count)) = (cursor.as_ref().copied(), count.as_mut()) else {
        return MALFORMED;
    };
    if out.is_null() && capacity != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let offsets = match entry.session.array_linear_preview(cursor) {
            Ok(offsets) => offsets,
            Err(error) => return code(error),
        };
        *count = offsets.len();
        if offsets.len() > capacity {
            return CAPACITY;
        }
        if !offsets.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(offsets.as_ptr(), out, offsets.len()) };
        }
        OK
    })
}

/// Read-only `ArrayPolar` state (#705).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_array_polar_state(
    session: SessionHandle,
    out: *mut ArrayPolarStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<ArrayPolarStateRecord>(),
    ) {
        return status;
    }
    if record.names.is_null() && record.names_capacity != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.array_polar_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.flags = snap.flags;
        record.count = snap.count;
        record.name_count = snap.names.len() as u32;
        record.reserved = 0;
        record.center = snap.center;
        record.fill = snap.fill;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// Read-only `Divide` state.
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_divide_state(
    session: SessionHandle,
    out: *mut DivideStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<DivideStateRecord>(),
    ) {
        return status;
    }
    if record.names.is_null() && record.names_capacity != 0 {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.divide_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.role = snap.role;
        record.flags = snap.flags;
        record.name_count = snap.names.len() as u32;
        record.curve_count = snap.curve_count as u32;
        record.value = snap.value;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

fn c_span<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if count == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let bytes = count.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn c_spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 != a.1 && b.0 != b.1 && a.0 < b.1 && b.0 < a.1
}

/// Read-only `CrvDeviation` state, computed overlap intervals, and display markers.
///
/// # Safety
/// `out` must point to an aligned `CrvDeviationStateRecord` with initialized input
/// header/buffer fields (`version`, `size`, `reserved`, `names`, `names_capacity`,
/// `intervals`, `intervals_capacity`), and any non-empty output buffers must be writable
/// and disjoint from `out` and each other.
#[no_mangle]
pub unsafe extern "C" fn nc_session_crv_deviation_state(
    session: SessionHandle,
    out: *mut CrvDeviationStateRecord,
) -> i32 {
    const MAX_TOTAL_RECORDS: usize = 65_536;
    let Some(out_range) = c_span(out, 1) else {
        return MALFORMED;
    };
    // SAFETY: `out` is non-null, aligned, and non-wrapping per check above; read only
    // documented input fields so caller output fields may remain uninitialized.
    let (version, size, reserved, names_ptr, names_capacity, intervals_ptr, intervals_capacity) = unsafe {
        (
            std::ptr::read(std::ptr::addr_of!((*out).version)),
            std::ptr::read(std::ptr::addr_of!((*out).size)),
            std::ptr::read(std::ptr::addr_of!((*out).reserved)),
            std::ptr::read(std::ptr::addr_of!((*out).names)),
            std::ptr::read(std::ptr::addr_of!((*out).names_capacity)),
            std::ptr::read(std::ptr::addr_of!((*out).intervals)),
            std::ptr::read(std::ptr::addr_of!((*out).intervals_capacity)),
        )
    };
    if let Err(status) = header_ok(
        version,
        size,
        std::mem::size_of::<CrvDeviationStateRecord>(),
    ) {
        return status;
    }
    if reserved != 0
        || (names_ptr.is_null() && names_capacity != 0)
        || (intervals_ptr.is_null() && intervals_capacity != 0)
        || names_capacity > MAX_TOTAL_RECORDS * 256
        || intervals_capacity > MAX_TOTAL_RECORDS
    {
        return MALFORMED;
    }
    let (Some(names_range), Some(intervals_range)) = (
        c_span(names_ptr, names_capacity),
        c_span(intervals_ptr, intervals_capacity),
    ) else {
        return MALFORMED;
    };
    if c_spans_overlap(out_range, names_range)
        || c_spans_overlap(out_range, intervals_range)
        || c_spans_overlap(names_range, intervals_range)
    {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.crv_deviation_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        if snap.intervals.len() > MAX_TOTAL_RECORDS {
            return LIMIT;
        }
        // SAFETY: `out` is non-null, aligned, and disjoint from buffers; write lengths first.
        unsafe {
            std::ptr::write(std::ptr::addr_of_mut!((*out).names_len), bytes.len());
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).interval_count),
                snap.intervals.len() as u32,
            );
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).name_count),
                snap.names.len() as u32,
            );
        }
        if bytes.len() > names_capacity || snap.intervals.len() > intervals_capacity {
            return CAPACITY;
        }
        let rows: Vec<CrvDeviationIntervalRecord> = snap
            .intervals
            .iter()
            .map(|iv| CrvDeviationIntervalRecord {
                u_start: iv.u_start,
                u_end: iv.u_end,
                min_distance: iv.min_distance,
                max_distance: iv.max_distance,
                start_a: iv.start_a,
                start_b: iv.start_b,
                end_a: iv.end_a,
                end_b: iv.end_b,
                min_a: iv.min_a,
                min_b: iv.min_b,
                max_a: iv.max_a,
                max_b: iv.max_b,
                min_u: iv.min_u,
                min_v: iv.min_v,
                max_u: iv.max_u,
                max_v: iv.max_v,
            })
            .collect();
        // SAFETY: capacities and disjointness checked above; `out` is valid and aligned.
        unsafe {
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).step_index),
                snap.step_index as u32,
            );
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).step_count),
                snap.step_count as u32,
            );
            std::ptr::write(std::ptr::addr_of_mut!((*out).role), snap.role);
            std::ptr::write(std::ptr::addr_of_mut!((*out).flags), snap.flags);
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).curve_count),
                snap.curve_count as u32,
            );
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).min_distance),
                snap.min_distance,
            );
            std::ptr::write(
                std::ptr::addr_of_mut!((*out).max_distance),
                snap.max_distance,
            );
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), names_ptr, bytes.len());
            }
            if !rows.is_empty() {
                std::ptr::copy_nonoverlapping(rows.as_ptr(), intervals_ptr, rows.len());
            }
        }
        OK
    })
}

/// Read-only `Revolve` state (#52).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_revolve_state(
    session: SessionHandle,
    out: *mut RevolveStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<RevolveStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 || (record.names.is_null() && record.names_capacity != 0) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.revolve_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.pending_option = snap.pending_option.map_or(0, |i| i as u32 + 1);
        record.flags = snap.flags;
        record.name_count = snap.names.len() as u32;
        record.axis_start = snap.axis_start;
        record.axis_end = snap.axis_end;
        record.start_angle = snap.start_angle;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// Read-only `ExtrudeCrv` state (#229).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_extrude_state(
    session: SessionHandle,
    out: *mut ExtrudeStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<ExtrudeStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != [0; 2]
        || (record.names.is_null() && record.names_capacity != 0)
        || (record.points.is_null() && record.points_capacity != 0)
    {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.extrude_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.step_index = snap.step_index as u32;
        record.step_count = snap.step_count as u32;
        record.pending_option = snap.pending_option.map_or(0, |i| i as u32 + 1);
        record.flags = snap.flags;
        record.direction_index = snap.direction_index.unwrap_or(0) as u32;
        record.base_index = snap.base_index.unwrap_or(0) as u32;
        record.name_count = snap.names.len() as u32;
        record.point_count = snap.points.len() as u32;
        record.default_distance = snap.default_distance;
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity || snap.points.len() > record.points_capacity {
            return CAPACITY;
        }
        // SAFETY: capacities checked above; the caller guarantees both buffers.
        unsafe {
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len());
            }
            if !snap.points.is_empty() {
                std::ptr::copy_nonoverlapping(
                    snap.points.as_ptr(),
                    record.points,
                    snap.points.len(),
                );
            }
        }
        OK
    })
}

/// Read-only snapshot of live `FilletEdge`/`ChamferEdge` session state (#232).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_bevel_state(
    session: SessionHandle,
    out: *mut BevelStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<BevelStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 || (record.edges.is_null() && record.edges_capacity != 0) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.bevel_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        record.edge_count = snap.edges.len() as u32;
        if snap.edges.len() > record.edges_capacity {
            return CAPACITY;
        }
        record.phase = snap.phase;
        record.pick = snap.pick;
        record.pending_option = snap.pending_option;
        record.flags = snap.flags;
        record.continuity = snap.continuity;
        record.direction = snap.direction;
        record.next_size = snap.next_size;
        record.angle_tolerance = snap.angle_tolerance;
        record.gap_tolerance = snap.gap_tolerance;
        if !snap.edges.is_empty() {
            // SAFETY: the caller gave `edges_capacity` writable rows, checked above.
            unsafe {
                std::ptr::copy_nonoverlapping(snap.edges.as_ptr(), record.edges, snap.edges.len());
            }
        }
        OK
    })
}

/// Set per-session Cylinder sticky `(radius, height)` defaults supplied by the host (#488).
#[no_mangle]
pub extern "C" fn nc_session_set_cylinder_sticky(
    session: SessionHandle,
    radius: f64,
    height: f64,
) -> i32 {
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        match entry.session.set_cylinder_sticky(radius, height) {
            Ok(next) => {
                entry.session = next;
                OK
            }
            Err(error) => code(error),
        }
    })
}

/// Set the document's absolute tolerance for a session that measures with it (Extend).
#[no_mangle]
pub extern "C" fn nc_session_set_document_tolerance(session: SessionHandle, tolerance: f64) -> i32 {
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        match entry.session.set_document_tolerance(tolerance) {
            Ok(next) => {
                entry.session = next;
                OK
            }
            Err(error) => code(error),
        }
    })
}

/// The live viewport cursor (WORLD) for the session's preview curves (Extend's dynamic end).
#[no_mangle]
pub extern "C" fn nc_session_set_preview_cursor(
    session: SessionHandle,
    x: f64,
    y: f64,
    z: f64,
) -> i32 {
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        match entry.session.set_preview_cursor([x, y, z]) {
            Ok(next) => {
                entry.session = next;
                OK
            }
            Err(error) => code(error),
        }
    })
}

/// The transform family's live-preview matrix (four COLUMNS) for a WORLD cursor;
/// `*present` is 0 when there is nothing to preview at this step.
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_transform_preview(
    session: SessionHandle,
    cursor: *const [f64; 3],
    out: *mut [[f64; 3]; 4],
    present: *mut u32,
) -> i32 {
    let (Some(cursor), Some(out), Some(present)) =
        (cursor.as_ref().copied(), out.as_mut(), present.as_mut())
    else {
        return MALFORMED;
    };
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        match entry.session.transform_preview(cursor) {
            Ok(Some(m)) => {
                *out = m;
                *present = 1;
                OK
            }
            Ok(None) => {
                *present = 0;
                OK
            }
            Err(error) => code(error),
        }
    })
}

/// Read-only world points collected so far in an active session (#322, host preview).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_preview_points(
    session: SessionHandle,
    points: *mut PointsRecord,
) -> i32 {
    let Some(record) = points.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<PointsRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0
        || record.request != 0
        || record.effect != 0
        || (record.points.is_null() && record.points_capacity != 0)
    {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let pts = match entry.session.preview_points() {
            Ok(pts) => pts,
            Err(error) => return code(error),
        };
        record.count = pts.len() as u32;
        if pts.len() > record.points_capacity {
            return CAPACITY;
        }
        if !pts.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(pts.as_ptr(), record.points, pts.len()) };
        }
        OK
    })
}

/// `"x,y,z"` -> three finite floats (the INPUT_CURVE_POINT tangent).
fn parse_vector(text: &str) -> Option<[f64; 3]> {
    let mut out = [0.0; 3];
    let mut parts = text.split(',');
    for slot in &mut out {
        *slot = parts.next()?.trim().parse::<f64>().ok()?;
        if !slot.is_finite() {
            return None;
        }
    }
    parts.next().is_none().then_some(out)
}

/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_loft_state(
    session: SessionHandle,
    out: *mut LoftStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<LoftStateRecord>(),
    ) {
        return status;
    }
    if record.reserved != 0 || (record.names.is_null() && record.names_capacity != 0) {
        return MALFORMED;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.loft_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        let bytes = snap.names.join("\0").into_bytes();
        record.step = snap.step;
        record.pending_option = snap.pending_option.map_or(0, |i| i as u32 + 1);
        record.flags = (u32::from(snap.closed) * LOFT_CLOSED)
            | (u32::from(snap.point) * LOFT_POINT)
            | (u32::from(snap.start.is_some()) * LOFT_START);
        record.style = snap.style as u32;
        record.name_count = snap.names.len() as u32;
        record.start = snap.start.unwrap_or_default();
        record.names_len = bytes.len();
        if bytes.len() > record.names_capacity {
            return CAPACITY;
        }
        if !bytes.is_empty() {
            // SAFETY: the capacity is checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), record.names, bytes.len()) };
        }
        OK
    })
}

/// Read-only snapshot of an active/awaiting Rectangle session (#320).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_rectangle_state(
    session: SessionHandle,
    out: *mut RectangleStateRecord,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<RectangleStateRecord>(),
    ) {
        return status;
    }
    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = match entry.session.rectangle_state() {
            Ok(snap) => snap,
            Err(error) => return code(error),
        };
        record.mode = snap.mode;
        record.step = snap.step;
        record.flags = snap.flags;
        record.point_count = snap.point_count;
        record.scalar = snap.scalar;
        record.points = snap.points;
        record.step_index = snap.step_index;
        record.step_count = snap.step_count;
        record.steps = snap.steps;
        OK
    })
}

/// Attach an exact NURBS curve or surface target to an active `Curvature` session (#978).
///
/// # Safety
/// See `include/command_core.h`.
#[no_mangle]
pub unsafe extern "C" fn nc_session_set_curvature_target(
    session: SessionHandle,
    target: *const CurvatureTargetRecord,
) -> i32 {
    if target.is_null()
        || !(target as usize).is_multiple_of(std::mem::align_of::<CurvatureTargetRecord>())
    {
        return MALFORMED;
    }
    let target = unsafe { std::ptr::read(target) };
    if let Err(status) = header_ok(
        target.version,
        target.size,
        std::mem::size_of::<CurvatureTargetRecord>(),
    ) {
        return status;
    }
    if target.reserved != 0
        || (target.flags
            & !(CURVATURE_FLAG_RATIONAL | CURVATURE_FLAG_CLOSED_U | CURVATURE_FLAG_CLOSED_V))
            != 0
    {
        return MALFORMED;
    }
    let total = target
        .knots_u_len
        .checked_add(target.knots_v_len)
        .and_then(|n| n.checked_add(target.cvs_len))
        .filter(|&n| n <= MAX_SELECTION);
    if total.is_none() {
        return MALFORMED;
    }
    let rational = (target.flags & CURVATURE_FLAG_RATIONAL) != 0;
    let closed_u = (target.flags & CURVATURE_FLAG_CLOSED_U) != 0;
    let closed_v = (target.flags & CURVATURE_FLAG_CLOSED_V) != 0;
    let built = match target.target_kind {
        CURVATURE_TARGET_CURVE => {
            if target.knots_v_len != 0 || !target.knots_v.is_null() {
                return MALFORMED;
            }
            let (Ok(knots), Ok(cvs)) = (
                borrow_doubles(target.knots_u, target.knots_u_len),
                borrow_doubles(target.cvs, target.cvs_len),
            ) else {
                return MALFORMED;
            };
            match curvature::CurvatureTarget::nurbs_curve(
                target.order_u as usize,
                knots.to_vec(),
                cvs.to_vec(),
                rational,
                closed_u,
            ) {
                Ok(built) => built,
                Err(_) => return MALFORMED,
            }
        }
        CURVATURE_TARGET_SURFACE => {
            let (Ok(knots_u), Ok(knots_v), Ok(cvs)) = (
                borrow_doubles(target.knots_u, target.knots_u_len),
                borrow_doubles(target.knots_v, target.knots_v_len),
                borrow_doubles(target.cvs, target.cvs_len),
            ) else {
                return MALFORMED;
            };
            match curvature::CurvatureTarget::nurbs_surface(
                [target.order_u as usize, target.order_v as usize],
                knots_u.to_vec(),
                knots_v.to_vec(),
                cvs.to_vec(),
                rational,
                closed_u,
                closed_v,
            ) {
                Ok(built) => built,
                Err(_) => return MALFORMED,
            }
        }
        _ => return MALFORMED,
    };

    guarded(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        match entry.session.set_curvature_target(built) {
            Ok(next) => {
                entry.session = next;
                OK
            }
            Err(error) => code(error),
        }
    })
}

/// Destroys a session in any state. A pending effect is abandoned: the host must
/// not publish it afterwards, and its outcome can no longer be reported.
#[no_mangle]
pub extern "C" fn nc_session_destroy(session: SessionHandle) -> i32 {
    guarded(FAILED, |registry| {
        if registry.get(session).is_none() {
            return STALE;
        }
        registry.slots[session.slot as usize - 1] = None;
        OK
    })
}

/// Number of live sessions (finished-but-undestroyed included). Diagnostic only.
#[no_mangle]
pub extern "C" fn nc_session_count() -> u32 {
    guarded(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_flags_carry_the_clear_selection_request() {
        let mut prompt = [0u8; 8];
        let mut out = ReplyRecord {
            version: ABI_VERSION,
            size: std::mem::size_of::<ReplyRecord>() as u32,
            request: 0,
            document_revision: 0,
            transition: 0,
            effect_kind: 0,
            flags: 77,
            reserved: 77,
            effect: 0,
            effect_revision: 0,
            point: [0.0; 3],
            prompt: prompt.as_mut_ptr(),
            prompt_capacity: prompt.len(),
            prompt_len: 0,
            message: std::ptr::null_mut(),
            message_capacity: 0,
            message_len: 0,
        };
        let mut reply = Reply {
            request: 1,
            revision: 0,
            transition: engine::Transition::Prompt,
            effect: None,
            prompt: "Next".into(),
            message: String::new(),
            clear_selection: true,
        };
        deliver(&mut out, &reply).unwrap();
        assert_eq!((out.flags, out.reserved), (REPLY_CLEAR_SELECTION, 0));
        reply.clear_selection = false;
        deliver(&mut out, &reply).unwrap();
        assert_eq!(out.flags, 0);
    }

    fn curve_record() -> EffectCurveRecord {
        EffectCurveRecord {
            version: ABI_VERSION,
            size: std::mem::size_of::<EffectCurveRecord>() as u32,
            request: 1,
            effect: 1,
            index: 0,
            count: 0,
            kind: 0,
            join: 0,
            group: 0,
            flags: 0,
            degree: 0,
            rational: 0,
            knots: std::ptr::null_mut(),
            knot_capacity: 0,
            knot_count: 0,
            cvs: std::ptr::null_mut(),
            cv_capacity: 0,
            cv_count: 0,
        }
    }

    #[test]
    fn effect_curve_copies_exact_data_and_hints() {
        use curve_output::*;
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let arc = OutputCurve::new(
            KIND_ARC,
            JOIN_JOINED,
            3,
            2,
            true,
            &[0.0, 0.0, 1.0, 1.0],
            &[1.0, 0.0, 0.0, 1.0, h, h, 0.0, h, 0.0, 1.0, 0.0, 1.0],
        )
        .unwrap();
        let curves = [OutputCurve::source(3), arc.clone()];
        let mut r = curve_record();
        r.index = COUNT_ONLY;
        assert_eq!(unsafe { write_effect_curve(&mut r, &curves) }, OK);
        assert_eq!(r.count, 2);
        r.index = 1;
        assert_eq!(unsafe { write_effect_curve(&mut r, &curves) }, CAPACITY);
        assert_eq!(
            (r.knot_count, r.cv_count, r.degree, r.rational),
            (4, 3, 2, 1)
        );
        let (mut knots, mut cvs) = ([0.0; 4], [0.0; 12]);
        r.knots = knots.as_mut_ptr();
        r.knot_capacity = 4;
        r.cvs = cvs.as_mut_ptr();
        r.cv_capacity = 3;
        assert_eq!(unsafe { write_effect_curve(&mut r, &curves) }, OK);
        assert_eq!(
            (r.kind, r.join, r.group, r.flags),
            (KIND_ARC, JOIN_JOINED, 3, 0)
        );
        assert_eq!(&knots[..], arc.knots());
        assert_eq!(&cvs[..], arc.cvs());
        r.index = 0;
        assert_eq!(unsafe { write_effect_curve(&mut r, &curves) }, OK);
        assert_eq!(
            (r.flags, r.knot_count, r.cv_count, r.degree),
            (FLAG_SOURCE, 0, 0, 0)
        );
        r.index = 2;
        assert_eq!(unsafe { write_effect_curve(&mut r, &curves) }, MALFORMED);
        assert_eq!(r.count, 2);
    }

    #[test]
    fn output_curve_refuses_a_class_hint_its_data_contradicts() {
        use curve_output::*;
        let line = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0];
        let knots = [0.0, 1.0, 2.0];
        assert!(OutputCurve::new(KIND_POLYLINE, JOIN_NEW, 0, 1, false, &knots, &line).is_ok());
        assert!(OutputCurve::new(KIND_LINE, JOIN_NEW, 0, 1, false, &knots, &line).is_err());
        assert!(
            OutputCurve::new(KIND_LINE, JOIN_NEW, 0, 1, false, &[0.0, 1.0], &line[..8]).is_ok()
        );
        assert!(OutputCurve::new(KIND_ARC, JOIN_NEW, 0, 1, false, &knots, &line).is_err());
        let quad = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0];
        let quad_knots = [0.0, 0.0, 1.0, 1.0];
        assert!(OutputCurve::new(KIND_NURBS, JOIN_NEW, 0, 2, false, &quad_knots, &quad).is_ok());
        assert!(
            OutputCurve::new(KIND_POLYLINE, JOIN_NEW, 0, 2, false, &quad_knots, &quad).is_err()
        );
        assert!(OutputCurve::new(4, JOIN_NEW, 0, 1, false, &knots, &line).is_err());
        assert!(OutputCurve::new(KIND_NURBS, 3, 0, 1, false, &knots, &line).is_err());
    }

    #[test]
    fn effect_curve_without_a_pending_effect_is_stale_and_preview_is_empty() {
        let mut r = curve_record();
        r.index = curve_output::COUNT_ONLY;
        assert_eq!(
            unsafe {
                nc_session_effect_curve(
                    SessionHandle {
                        slot: u32::MAX,
                        generation: 7,
                    },
                    &mut r,
                )
            },
            STALE
        );
        assert_eq!(
            unsafe {
                nc_session_effect_curve(
                    SessionHandle {
                        slot: u32::MAX,
                        generation: 7,
                    },
                    std::ptr::null_mut(),
                )
            },
            MALFORMED
        );
        r.size -= 8;
        assert_eq!(
            unsafe {
                nc_session_effect_curve(
                    SessionHandle {
                        slot: u32::MAX,
                        generation: 7,
                    },
                    &mut r,
                )
            },
            MALFORMED
        );
        r.size += 8;
        r.knot_capacity = 1;
        assert_eq!(
            unsafe {
                nc_session_effect_curve(
                    SessionHandle {
                        slot: u32::MAX,
                        generation: 7,
                    },
                    &mut r,
                )
            },
            MALFORMED
        );
    }
}
