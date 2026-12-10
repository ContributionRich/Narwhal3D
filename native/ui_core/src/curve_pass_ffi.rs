//! Additive curve-pass fold/dirty policy & zoom re-tessellation C ABI 1 (#387).
//!
//! Exports:
//! - `narwhal_ui_curve_pass_abi`
//! - `narwhal_ui_curve_pass_create`
//! - `narwhal_ui_curve_pass_destroy`
//! - `narwhal_ui_curve_pass_call`
//!
//! Status codes:
//! - 0: OK
//! - 1: ERR_ARG (invalid descriptor, null/unaligned pointer, overlapping buffers,
//!   bad op, invalid UTF-8/JSON/schema, non-finite float; no mutation)
//! - 2: ERR_HANDLE (unknown or closed handle)
//! - 3: ERR_SHORT (output buffer too small or handle bound exceeded; writes needed
//!   bytes to `*required` when output is too small; no mutation)
//! - 4: ERR_POISON (poisoned registry lock)

use crate::curve_pass::{
    curve_style, CurvePassEngine, FoldCurveInput, MeshDensityState, PlanCandidate, RetessCandidate,
    TickAction, RETESS_SLICE_S,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

const MAX_HANDLES: usize = 65536;
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_HANDLE: u32 = 2;
pub const STATUS_ERR_SHORT: u32 = 3;
pub const STATUS_ERR_POISON: u32 = 4;

pub const OP_DISPLAY_CHANGED: u32 = 0;
pub const OP_DEPSGRAPH_UPDATE: u32 = 1;
pub const OP_BUMP_VIS: u32 = 2;
pub const OP_CURVE_STYLE: u32 = 3;
pub const OP_SYNC_PREFLIGHT: u32 = 4;
pub const OP_SET_HIDDEN: u32 = 5;
pub const OP_RECONCILE: u32 = 6;
pub const OP_SYNC_DECIDE: u32 = 7;
pub const OP_COMMIT_FOLD: u32 = 8;
pub const OP_COMMIT_PLAN: u32 = 9;
pub const OP_STATS: u32 = 10;
pub const OP_PASS_NAMES: u32 = 11;
pub const OP_RECORD_STALE: u32 = 12;
pub const OP_INVALIDATE_FOLD: u32 = 13;
pub const OP_NOTE_VIEW_MOTION: u32 = 14;
pub const OP_NOTE_USER_INTERACTION: u32 = 15;
pub const OP_NOTE_VIEW_WHEEL: u32 = 16;
pub const OP_NAVIGATING: u32 = 17;
pub const OP_NOTE_VIEW_ZOOM: u32 = 18;
pub const OP_DISARM_RETESS: u32 = 19;
pub const OP_RETESS_TICK_BEGIN: u32 = 20;
pub const OP_RETESS_PLAN_QUEUE: u32 = 21;
pub const OP_RECORD_DENSITY: u32 = 22;
pub const OP_RECORDED_DENSITY: u32 = 23;
pub const OP_RETESS_TICK_FINISH: u32 = 24;
pub const OP_FORGET_DENSITIES: u32 = 25;

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, CurvePassEngine>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(Default::default)
}

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_curve_pass_abi() -> u32 {
    1
}

/// Create a new curve-pass & zoom re-tessellation state machine handle.
///
/// # Safety
/// `handle_out` must be non-null, aligned, and writable for one `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_curve_pass_create(handle_out: *mut u64) -> u32 {
    if !raw_span_is_valid(handle_out, 1) {
        return STATUS_ERR_ARG;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.len() >= MAX_HANDLES {
        return STATUS_ERR_SHORT;
    }
    let Some(id) = reg.next.checked_add(1) else {
        return STATUS_ERR_SHORT;
    };
    reg.next = id;
    reg.entries.insert(id, CurvePassEngine::new());
    handle_out.write(id);
    STATUS_OK
}

/// Destroy a curve-pass state machine handle.
#[no_mangle]
pub extern "C" fn narwhal_ui_curve_pass_destroy(handle: u64) -> u32 {
    if handle == 0 {
        return STATUS_ERR_HANDLE;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.remove(&handle).is_some() {
        STATUS_OK
    } else {
        STATUS_ERR_HANDLE
    }
}

/// Invoke an operation on a curve-pass handle using caller-owned UTF-8 JSON buffers.
///
/// All pointer, alignment, bound, and buffer-overlap checks run strictly before any
/// memory read or write. Never forms `&mut [u8]` over uninitialized caller buffers.
/// When `capacity < needed`, writes `needed` to `*required` and returns `STATUS_ERR_SHORT`
/// without mutating the handle's state.
///
/// # Safety
/// - `required` must be non-null, aligned, and writable for one `usize`.
/// - When `input_len > 0`, `input` must be readable for `input_len` initialized bytes.
/// - When `capacity > 0`, `output` must be writable for `capacity` bytes (may be uninitialized).
/// - `input`, `output`, and `required` must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_curve_pass_call(
    handle: u64,
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    // 1. Validate all pointer regions, alignment, and bounds BEFORE any reads/writes.
    if !raw_span_is_valid(required, 1)
        || input_len > MAX_INPUT_BYTES
        || capacity > MAX_OUTPUT_BYTES
        || !raw_span_is_valid(input, input_len)
        || !raw_span_is_valid(output, capacity)
    {
        return STATUS_ERR_ARG;
    }
    let (Some(in_range), Some(out_range), Some(req_range)) = (
        byte_range(input, input_len),
        byte_range(output, capacity),
        byte_range(required, 1),
    ) else {
        return STATUS_ERR_ARG;
    };
    // Check ALL input-vs-output and output-vs-output overlaps BEFORE any reads/writes.
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, req_range)
        || ranges_overlap(out_range, req_range)
    {
        return STATUS_ERR_ARG;
    }

    // Safe to initialize *required now that all regions are validated and disjoint.
    required.write(0);

    if handle == 0 || op > OP_FORGET_DENSITIES {
        return if handle == 0 {
            STATUS_ERR_HANDLE
        } else {
            STATUS_ERR_ARG
        };
    }

    let raw_input: &[u8] = if input_len == 0 {
        b"{}"
    } else {
        std::slice::from_raw_parts(input, input_len)
    };
    let Ok(text) = std::str::from_utf8(raw_input) else {
        return STATUS_ERR_ARG;
    };
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return STATUS_ERR_ARG;
    };
    let Some(obj) = val.as_object() else {
        return STATUS_ERR_ARG;
    };

    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    let Some(engine) = reg.entries.get_mut(&handle) else {
        return STATUS_ERR_HANDLE;
    };

    // Execute op. For read-only ops we never clone; for mutating ops we clone when
    // needed so ERR_SHORT or ERR_ARG leaves state 100% untouched.
    let result_json = if is_read_only_op(op) {
        match dispatch_read_only(engine, op, obj) {
            Some(v) => v,
            None => return STATUS_ERR_ARG,
        }
    } else {
        let mut candidate = engine.clone();
        let Some(v) = dispatch_mut(&mut candidate, op, obj) else {
            return STATUS_ERR_ARG;
        };
        let Ok(bytes) = serde_json::to_vec(&v) else {
            return STATUS_ERR_ARG;
        };
        required.write(bytes.len());
        if capacity < bytes.len() {
            return STATUS_ERR_SHORT;
        }
        *engine = candidate;
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        return STATUS_OK;
    };

    let Ok(bytes) = serde_json::to_vec(&result_json) else {
        return STATUS_ERR_ARG;
    };
    required.write(bytes.len());
    if capacity < bytes.len() {
        return STATUS_ERR_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    }
    STATUS_OK
}

fn is_read_only_op(op: u32) -> bool {
    matches!(
        op,
        OP_CURVE_STYLE
            | OP_SYNC_DECIDE
            | OP_STATS
            | OP_PASS_NAMES
            | OP_RECORD_STALE
            | OP_NAVIGATING
    )
}

fn req_f64(obj: &Map<String, Value>, key: &str) -> Option<f64> {
    let v = obj.get(key)?.as_f64()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn opt_f64(obj: &Map<String, Value>, key: &str) -> Option<Option<f64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => {
            let f = v.as_f64()?;
            if f.is_finite() {
                Some(Some(f))
            } else {
                None
            }
        }
    }
}

fn req_u64(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key)?.as_u64()
}

fn opt_u64(obj: &Map<String, Value>, key: &str) -> Option<Option<u64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(v.as_u64()?)),
    }
}

fn req_bool(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key)?.as_bool()
}

fn opt_bool(obj: &Map<String, Value>, key: &str) -> Option<Option<bool>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(v.as_bool()?)),
    }
}

fn opt_str(obj: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(v.as_str()?.to_owned())),
    }
}

fn req_str_vec(obj: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let arr = obj.get(key)?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?.to_owned());
    }
    Some(out)
}

fn parse_f64_array<const N: usize>(v: &Value) -> Option<[f64; N]> {
    let arr = v.as_array()?;
    if arr.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (dst, item) in out.iter_mut().zip(arr.iter()) {
        let f = item.as_f64()?;
        if !f.is_finite() {
            return None;
        }
        *dst = f;
    }
    Some(out)
}

fn parse_mesh_state(v: Option<&Value>) -> Option<Option<MeshDensityState>> {
    match v {
        None | Some(Value::Null) => Some(None),
        Some(val) => {
            let arr = val.as_array()?;
            if arr.len() != 4 {
                return None;
            }
            let obj_uid = arr[0].as_i64()?;
            let mesh_uid = arr[1].as_i64()?;
            let vertex_count = arr[2].as_u64()?;
            let tol = match &arr[3] {
                Value::Null => None,
                other => Some(other.as_f64()?),
            };
            let st = MeshDensityState::new(obj_uid, mesh_uid, vertex_count, tol)?;
            Some(Some(st))
        }
    }
}

fn dispatch_read_only(
    engine: &CurvePassEngine,
    op: u32,
    obj: &Map<String, Value>,
) -> Option<Value> {
    match op {
        OP_CURVE_STYLE => {
            let wire_rgb = parse_f64_array::<3>(obj.get("wire_rgb")?)?;
            let layer_rgba = match obj.get("layer_rgba") {
                None | Some(Value::Null) => None,
                Some(v) => Some(parse_f64_array::<4>(v)?),
            };
            let (rgba, width) = curve_style(layer_rgba, wire_rgb);
            Some(json!({ "rgba": rgba, "width": width }))
        }
        OP_SYNC_DECIDE => {
            let items_ver = req_u64(obj, "items_ver")?;
            let doc_moved = req_bool(obj, "doc_moved")?;
            let now = req_f64(obj, "now")?;
            let nav_override = opt_bool(obj, "navigating_override")?;
            let dec = engine.sync_decide(items_ver, doc_moved, now, nav_override)?;
            let stale: Vec<Value> = dec
                .stale_changed
                .into_iter()
                .map(|(n, s)| json!([n, s]))
                .collect();
            Some(json!({
                "should_fold": dec.should_fold,
                "needs_plan": dec.needs_plan,
                "stale_changed": stale,
                "changed_names": dec.changed_names,
                "serial": dec.serial,
            }))
        }
        OP_STATS => {
            let builds = opt_u64(obj, "builds")?.unwrap_or(0);
            let errors = opt_u64(obj, "errors")?.unwrap_or(0);
            let s = engine.stats(builds, errors);
            Some(json!({
                "folds": s.folds,
                "builds": s.builds,
                "dirty": s.dirty,
                "static": s.static_count,
                "groups": s.groups,
                "hidden": s.hidden,
                "errors": s.errors,
            }))
        }
        OP_PASS_NAMES => {
            let present = req_str_vec(obj, "present")?;
            let names = engine.pass_names(&present);
            Some(json!({ "names": names }))
        }
        OP_RECORD_STALE => {
            let name = obj.get("name")?.as_str()?;
            let key_matches = req_bool(obj, "key_matches")?;
            let rec_serial = req_u64(obj, "rec_serial")?;
            let (stale, serial) = engine.record_stale(name, key_matches, rec_serial);
            Some(json!({ "stale": stale, "serial": serial }))
        }
        OP_NAVIGATING => {
            let now = req_f64(obj, "now")?;
            Some(json!({ "navigating": engine.navigating(now) }))
        }
        _ => None,
    }
}

fn dispatch_mut(engine: &mut CurvePassEngine, op: u32, obj: &Map<String, Value>) -> Option<Value> {
    match op {
        OP_DISPLAY_CHANGED => {
            let names = req_str_vec(obj, "names")?;
            let removed = obj.get("removed").and_then(Value::as_bool).unwrap_or(false);
            let now = req_f64(obj, "now")?;
            if !engine.display_changed(&names, removed, now) {
                return None;
            }
            Some(json!({
                "serial": engine.serial,
                "vis": engine.vis,
                "scene": engine.scene,
                "t": engine.dg_t,
            }))
        }
        OP_DEPSGRAPH_UPDATE => {
            let changed = req_str_vec(obj, "changed")?;
            let vis = req_bool(obj, "vis")?;
            let scene = req_bool(obj, "scene")?;
            let now = req_f64(obj, "now")?;
            if !engine.depsgraph_update(&changed, vis, scene, now) {
                return None;
            }
            Some(json!({
                "serial": engine.serial,
                "vis": engine.vis,
                "scene": engine.scene,
                "t": engine.dg_t,
            }))
        }
        OP_BUMP_VIS => {
            let vis = engine.bump_vis();
            Some(json!({ "vis": vis }))
        }
        OP_SYNC_PREFLIGHT => {
            let doc_key = opt_str(obj, "doc_key")?;
            let vis_ov = opt_u64(obj, "vis_override")?;
            let scene_ov = opt_u64(obj, "scene_override")?;
            let pf = engine.sync_preflight(doc_key.as_deref(), vis_ov, scene_ov);
            Some(json!({
                "need_hidden": pf.need_hidden,
                "doc_moved": pf.doc_moved,
                "vis": pf.vis,
                "scene": pf.scene,
            }))
        }
        OP_SET_HIDDEN => {
            let hidden = req_str_vec(obj, "hidden")?;
            engine.set_hidden(&hidden);
            Some(json!({ "hidden_count": engine.hidden.len() }))
        }
        OP_RECONCILE => {
            let present = req_str_vec(obj, "present")?;
            let doc_key = opt_str(obj, "doc_key")?;
            let added = engine.reconcile(&present, doc_key);
            Some(json!({ "reconciled": added, "serial": engine.serial }))
        }
        OP_COMMIT_FOLD => {
            let items_ver = req_u64(obj, "items_ver")?;
            let present = req_str_vec(obj, "present")?;
            let wire_rgb = parse_f64_array::<3>(obj.get("wire_rgb")?)?;
            let now = req_f64(obj, "now")?;
            let raw_curves = obj.get("curves")?.as_array()?;
            let mut curves = Vec::with_capacity(raw_curves.len());
            for item in raw_curves {
                let cobj = item.as_object()?;
                let name = cobj.get("name")?.as_str()?.to_owned();
                let count = usize::try_from(cobj.get("count")?.as_u64()?).ok()?;
                let layer_rgba = match cobj.get("rgba") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(parse_f64_array::<4>(v)?),
                };
                curves.push(FoldCurveInput {
                    name,
                    count,
                    layer_rgba,
                });
            }
            let out = engine.commit_fold(items_ver, &present, &curves, wire_rgb, now)?;
            let groups: Vec<Value> = out
                .groups
                .into_iter()
                .map(|g| {
                    json!({
                        "rgba": g.rgba,
                        "width": g.width,
                        "total": g.total,
                        "members": g.members,
                    })
                })
                .collect();
            let mut ranges = Map::new();
            for (k, (gi, off, cnt)) in out.ranges {
                ranges.insert(k, json!([gi, off, cnt]));
            }
            Some(json!({
                "groups": groups,
                "ranges": ranges,
                "folds": out.folds,
                "serial": out.serial,
            }))
        }
        OP_COMMIT_PLAN => {
            let raw = obj.get("candidates")?.as_array()?;
            let mut cands = Vec::with_capacity(raw.len());
            for item in raw {
                let cobj = item.as_object()?;
                cands.push(PlanCandidate {
                    name: cobj.get("name")?.as_str()?.to_owned(),
                    exists: cobj.get("exists")?.as_bool()?,
                    app_drawn: cobj.get("app_drawn")?.as_bool()?,
                });
            }
            let out = engine.commit_plan(&cands);
            let mut plan_map = Map::new();
            for (gi, segs) in out.plan {
                let seg_vals: Vec<Value> = segs.into_iter().map(|(a, c)| json!([a, c])).collect();
                plan_map.insert(gi.to_string(), Value::Array(seg_vals));
            }
            Some(json!({
                "dirty": out.dirty,
                "plan": plan_map,
                "dirty_serial": out.dirty_serial,
            }))
        }
        OP_INVALIDATE_FOLD => {
            engine.invalidate_fold();
            Some(json!({ "ok": true }))
        }
        OP_NOTE_VIEW_MOTION => {
            let region_ptr = req_u64(obj, "region_ptr")?;
            let mat = parse_f64_array::<16>(obj.get("view_matrix")?)?;
            let dist = req_f64(obj, "view_distance")?;
            let persp = req_bool(obj, "is_perspective")?;
            let now = req_f64(obj, "now")?;
            let moved = engine.note_view_motion(region_ptr, mat, dist, persp, now)?;
            Some(json!({ "moved": moved, "motion_t": engine.motion_t }))
        }
        OP_NOTE_USER_INTERACTION => {
            let now = req_f64(obj, "now")?;
            if !engine.note_user_interaction(now) {
                return None;
            }
            Some(json!({ "input_t": engine.input_t }))
        }
        OP_NOTE_VIEW_WHEEL => {
            let over_tabs = req_bool(obj, "over_tabs")?;
            let now = req_f64(obj, "now")?;
            let consumed = engine.note_view_wheel(over_tabs, now)?;
            Some(json!({ "consumed": consumed }))
        }
        OP_NOTE_VIEW_ZOOM => {
            let region_ptr = req_u64(obj, "region_ptr")?;
            let ppu = req_f64(obj, "ppu")?;
            let doc_key = opt_str(obj, "doc_key")?;
            let now = req_f64(obj, "now")?;
            let view = match obj.get("view_matrix") {
                None | Some(Value::Null) => None,
                Some(mv) => {
                    let mat = parse_f64_array::<16>(mv)?;
                    let dist = req_f64(obj, "view_distance")?;
                    let persp = req_bool(obj, "is_perspective")?;
                    Some((mat, dist, persp))
                }
            };
            let (should_arm, target_ppu) =
                engine.note_view_zoom(region_ptr, ppu, view, doc_key.as_deref(), now)?;
            Some(json!({
                "should_arm": should_arm,
                "target_ppu": target_ppu,
                "motion_t": engine.motion_t,
            }))
        }
        OP_DISARM_RETESS => {
            engine.disarm_retess();
            Some(json!({ "ok": true }))
        }
        OP_RETESS_TICK_BEGIN => {
            let live_regions = match obj.get("live_regions") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let arr = v.as_array()?;
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        out.push(item.as_u64()?);
                    }
                    Some(out)
                }
            };
            let doc_key = opt_str(obj, "doc_key")?;
            let now = req_f64(obj, "now")?;
            let nav_override = opt_bool(obj, "navigating_override")?;
            let override_ppu = opt_f64(obj, "override_ppu")?;
            let force_replan = obj
                .get("force_replan")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let act = engine.retess_tick_begin(
                live_regions.as_deref(),
                doc_key.as_deref(),
                now,
                nav_override,
                override_ppu,
                force_replan,
            )?;
            match act {
                TickAction::DeferNav(s) => Some(json!({ "action": "defer_nav", "defer_s": s })),
                TickAction::Done => Some(json!({ "action": "done" })),
                TickAction::Replan(ppu) => {
                    Some(json!({ "action": "replan", "ppu": ppu, "slice_s": RETESS_SLICE_S }))
                }
                TickAction::RunSlice(ppu) => {
                    Some(json!({ "action": "run_slice", "ppu": ppu, "slice_s": RETESS_SLICE_S }))
                }
            }
        }
        OP_RETESS_PLAN_QUEUE => {
            let ppu = req_f64(obj, "ppu")?;
            let doc_key = opt_str(obj, "doc_key")?;
            let use_visible = req_bool(obj, "use_visible")?;
            let deferred_mode = req_bool(obj, "deferred_mode")?;
            let commit_job = obj
                .get("commit_job")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw = obj.get("candidates")?.as_array()?;
            let mut cands = Vec::with_capacity(raw.len());
            for item in raw {
                let cobj = item.as_object()?;
                let name = cobj.get("name")?.as_str()?.to_owned();
                let length = req_f64(cobj, "length")?;
                let visible = req_bool(cobj, "visible")?;
                let display_tol = req_f64(cobj, "display_tol")?;
                let mesh_state = parse_mesh_state(cobj.get("mesh_state"))?;
                cands.push(RetessCandidate {
                    name,
                    length,
                    visible,
                    display_tol,
                    mesh_state,
                });
            }
            let out = engine.retess_plan_queue(
                ppu,
                doc_key,
                use_visible,
                deferred_mode,
                commit_job,
                &cands,
            )?;
            let indices: Vec<usize> = out.queue.iter().map(|it| it.candidate_index).collect();
            let queue: Vec<Value> = out
                .queue
                .into_iter()
                .map(|it| json!([it.prio, it.name, it.want]))
                .collect();
            Some(json!({
                "queue": queue,
                "indices": indices,
                "deferred": out.deferred,
            }))
        }
        OP_RECORD_DENSITY => {
            let name = obj.get("name")?.as_str()?.to_owned();
            let want = u32::try_from(req_u64(obj, "want")?).ok()?;
            let mesh_state = parse_mesh_state(obj.get("mesh_state"))?;
            engine.record_density(name, want, mesh_state);
            Some(json!({ "ok": true }))
        }
        OP_RECORDED_DENSITY => {
            let name = obj.get("name")?.as_str()?;
            let mesh_state = parse_mesh_state(obj.get("mesh_state"))?;
            let density = engine.recorded_density(name, mesh_state);
            Some(json!({ "density": density }))
        }
        OP_RETESS_TICK_FINISH => {
            let remaining = usize::try_from(req_u64(obj, "remaining")?).ok()?;
            let doc_key = opt_str(obj, "doc_key")?;
            let failed = obj.get("failed").and_then(Value::as_bool).unwrap_or(false);
            let next = engine.retess_tick_finish(remaining, doc_key, failed);
            Some(json!({ "next_interval": next }))
        }
        OP_FORGET_DENSITIES => {
            engine.forget_densities();
            Some(json!({ "ok": true }))
        }
        _ => None,
    }
}
