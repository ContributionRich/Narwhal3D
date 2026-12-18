//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic DXF export planning over already-classified entity records
//! (#679, OURS admission/lifetime policy).
//!
//! Rust owns:
//! - first-seen deterministic layer table and packed `0x1000000 + RRGGBB` layer colors;
//! - per-item resolved layer index/name and `0x000000..0xFFFFFF` display true colors;
//! - model unit header metadata (`$INSUNITS` / `$MEASUREMENT`) with `coord_scale == 1.0`
//!   (no coordinate scaling);
//! - exact vs approximate/skipped/refused diagnostics carrying 16-byte UUID, explicit
//!   object name, tolerance, and refusal reason;
//! - formatted summary or refusal message matching `export_commands._export_dxf`.
//!
//! Curve classification and curve approximation (`_dxf_entities` / `dxf_approx`) remain
//! separately owned. No caller or SDK pointer is retained past `prepare_v1`.

use crate::coords_message::py_format_g;
use crate::dxf::writer_units_metadata;
use crate::raw_span_is_valid;
use std::collections::{HashMap, HashSet};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const BUSY: i32 = 2;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;

pub const ITEM_WRITTEN: u32 = 1;
pub const ITEM_SKIPPED: u32 = 2;
pub const ITEM_REFUSED: u32 = 3;

pub const DIAG_EXACT: u32 = 1;
pub const DIAG_APPROXIMATE: u32 = 2;
pub const DIAG_SKIPPED: u32 = 3;
pub const DIAG_REFUSED: u32 = 4;

pub const REC_LAYER: u32 = 1;
pub const REC_ITEM_PLAN: u32 = 2;
pub const REC_DIAGNOSTIC: u32 = 3;
pub const REC_SUMMARY: u32 = 4;

pub const HEADER_SIZE: usize = 80;
pub const LAYER_PREFIX_SIZE: usize = 24;
pub const ITEM_PLAN_PREFIX_SIZE: usize = 48;
pub const DIAG_PREFIX_SIZE: usize = 56;
pub const SUMMARY_PREFIX_SIZE: usize = 24;

// OURS: conservative admission caps for this planning API.
pub const MAX_ITEMS: u64 = 1_000_000;
pub const MAX_PLANS: usize = 4096;
pub const MAX_NAME_BYTES: u64 = 1024 * 1024;
pub const MAX_UNIT_BYTES: u64 = 64 * 1024;
pub const MAX_PATH_BYTES: u64 = 1024 * 1024;
pub const MAX_TOTAL_STRING_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PLAN_BYTES: usize = 64 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DxfExportItemV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub uuid: [u8; 16],
    pub kind: u32,
    pub exact: u32,
    pub entity_count: u64,
    pub name: *const u8,
    pub name_len: u64,
    pub layer: *const u8,
    pub layer_len: u64,
    pub layer_rgb: [u8; 4],
    pub reserved: u32,
    pub display_rgb: [f64; 3],
    pub reason: *const u8,
    pub reason_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DxfExportPlanPrepareV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub items: *const DxfExportItemV1,
    pub item_count: u64,
    pub items_byte_len: u64,
    pub unit: *const u8,
    pub unit_len: u64,
    pub unit_mode: u8,
    pub reserved: [u8; 7],
    pub tolerance: f64,
    pub path: *const u8,
    pub path_len: u64,
}

const ITEM_SIZE: u32 = size_of::<DxfExportItemV1>() as u32;
const PREPARE_SIZE: u32 = size_of::<DxfExportPlanPrepareV1>() as u32;

struct StoredPlan {
    bytes: Arc<[u8]>,
    active_leases: usize,
    closing: bool,
}

struct PlanStore {
    next_token: u64,
    plans: HashMap<u64, StoredPlan>,
}

static PLANS: OnceLock<Mutex<PlanStore>> = OnceLock::new();

fn plans_lock() -> Result<std::sync::MutexGuard<'static, PlanStore>, i32> {
    PLANS
        .get_or_init(|| {
            Mutex::new(PlanStore {
                next_token: 1,
                plans: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

struct LeaseGuard {
    token: u64,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if let Ok(mut store) = plans_lock() {
            if let Some(entry) = store.plans.get_mut(&self.token) {
                entry.active_leases = entry.active_leases.saturating_sub(1);
            }
        }
    }
}

fn spans_overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<A>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<B>()) else {
        return true;
    };
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn checked_utf8<'a>(
    ptr: *const u8,
    len_u64: u64,
    max_len: u64,
    token_ptr: *const u64,
    reject_newlines: bool,
) -> Result<&'a str, i32> {
    if len_u64 > max_len {
        return Err(LIMIT);
    }
    let Ok(len) = usize::try_from(len_u64) else {
        return Err(LIMIT);
    };
    if !raw_span_is_valid(ptr, len) || spans_overlap(ptr, len, token_ptr, 1) {
        return Err(INVALID);
    }
    let slice = if len == 0 {
        &[]
    } else {
        // SAFETY: `raw_span_is_valid(ptr, len)` verified non-null, alignment, isize::MAX,
        // and non-wrapping span; caller guarantees initialized readable bytes for this call.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    };
    let Ok(text) = std::str::from_utf8(slice) else {
        return Err(INVALID);
    };
    if text.as_bytes().contains(&0) {
        return Err(INVALID);
    }
    if reject_newlines && text.as_bytes().iter().any(|&b| b == b'\n' || b == b'\r') {
        return Err(INVALID);
    }
    Ok(text)
}

fn dxf_coord_scale(_unit_lower: &str) -> f64 {
    // OURS: DXF export writes coordinates in the document's model units unchanged.
    1.0
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_i64(out: &mut Vec<u8>, value: i64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_f64(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_le_bytes());
}

struct PlannedLayer {
    name: String,
    color: u32,
}

struct PlannedItem {
    uuid: [u8; 16],
    input_index: u32,
    layer_index: u32,
    layer_name: String,
    true_color: u32,
    exact: bool,
}

struct PlannedDiag {
    diag_kind: u32,
    uuid: [u8; 16],
    entity_count: u64,
    tolerance: f64,
    name: String,
    reason: String,
}

struct BuiltPlan {
    insunits: i64,
    measurement: i64,
    coord_scale: f64,
    tolerance: f64,
    exportable: bool,
    total_entities: u64,
    layers: Vec<PlannedLayer>,
    item_plans: Vec<PlannedItem>,
    diagnostics: Vec<PlannedDiag>,
    unit_lower: String,
    message: String,
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(text.len());
    for ch in first.to_uppercase() {
        out.push(ch);
    }
    out.push_str(chars.as_str());
    out
}

fn pack_display_true_color(rgb: [f64; 3]) -> Result<u32, i32> {
    let mut channels = [0u32; 3];
    for (idx, val) in rgb.iter().enumerate() {
        if !val.is_finite() || !(0.0..=1.0).contains(val) {
            return Err(INVALID);
        }
        let rounded = (*val * 255.0).round_ties_even();
        let clamped = rounded.clamp(0.0, 255.0) as u32;
        if let Some(slot) = channels.get_mut(idx) {
            *slot = clamped;
        }
    }
    Ok((channels[0] << 16) | (channels[1] << 8) | channels[2])
}

unsafe fn build_plan(
    req: &DxfExportPlanPrepareV1,
    token_ptr: *const u64,
) -> Result<BuiltPlan, i32> {
    if req.reserved != [0u8; 7] || req.unit_mode > 1 {
        return Err(INVALID);
    }
    if !req.tolerance.is_finite() || req.tolerance <= 0.0 {
        return Err(INVALID);
    }
    if req.item_count > MAX_ITEMS {
        return Err(LIMIT);
    }
    let Some(expected_items_bytes) = req.item_count.checked_mul(u64::from(ITEM_SIZE)) else {
        return Err(LIMIT);
    };
    if expected_items_bytes != req.items_byte_len {
        return Err(INVALID);
    }
    let Ok(item_count) = usize::try_from(req.item_count) else {
        return Err(LIMIT);
    };
    if !raw_span_is_valid(req.items, item_count)
        || spans_overlap(req.items, item_count, token_ptr, 1)
    {
        return Err(INVALID);
    }

    let unit_str =
        unsafe { checked_utf8(req.unit, req.unit_len, MAX_UNIT_BYTES, token_ptr, false) }?;
    let path_str =
        unsafe { checked_utf8(req.path, req.path_len, MAX_PATH_BYTES, token_ptr, false) }?;

    let Some((insunits, measurement_opt)) =
        writer_units_metadata(unit_str.as_bytes(), req.unit_mode)
    else {
        return Err(INVALID);
    };
    let measurement = measurement_opt.unwrap_or(-1);
    let unit_lower = if req.unit_mode == 0 && unit_str.is_empty() {
        "millimeters".to_string()
    } else {
        unit_str.to_lowercase()
    };
    let coord_scale = dxf_coord_scale(&unit_lower);

    let mut seen_uuids: HashSet<[u8; 16]> = HashSet::with_capacity(item_count);
    let mut layer_indices: HashMap<String, usize> = HashMap::new();
    let mut layers: Vec<PlannedLayer> = Vec::new();
    let mut item_plans: Vec<PlannedItem> = Vec::new();
    let mut diagnostics: Vec<PlannedDiag> = Vec::with_capacity(item_count);
    let mut approx_names: Vec<String> = Vec::new();
    let mut skipped_names: Vec<String> = Vec::new();
    let mut refused_order: Vec<String> = Vec::new();
    let mut refused_groups: HashMap<String, Vec<String>> = HashMap::new();
    let mut total_entities: u64 = 0;
    let mut total_string_bytes: usize = unit_lower.len().saturating_add(path_str.len());

    for idx in 0..item_count {
        // SAFETY: `raw_span_is_valid(req.items, item_count)` and alignment are verified above;
        // `items_byte_len == item_count * ITEM_SIZE`.
        let item = unsafe { ptr::read(req.items.add(idx)) };
        if item.abi_version != ABI_VERSION
            || item.record_size != ITEM_SIZE
            || item.layer_rgb[3] != 0
            || item.reserved != 0
        {
            return Err(INVALID);
        }
        if item.uuid == [0u8; 16] || !seen_uuids.insert(item.uuid) {
            return Err(INVALID);
        }
        let raw_name =
            unsafe { checked_utf8(item.name, item.name_len, MAX_NAME_BYTES, token_ptr, false) }?;
        let raw_layer =
            unsafe { checked_utf8(item.layer, item.layer_len, MAX_NAME_BYTES, token_ptr, true) }?;
        let raw_reason = unsafe {
            checked_utf8(
                item.reason,
                item.reason_len,
                MAX_NAME_BYTES,
                token_ptr,
                false,
            )
        }?;

        total_string_bytes = total_string_bytes
            .checked_add(raw_name.len())
            .and_then(|n| n.checked_add(raw_layer.len()))
            .and_then(|n| n.checked_add(raw_reason.len()))
            .filter(|n| *n <= MAX_TOTAL_STRING_BYTES)
            .ok_or(LIMIT)?;

        let obj_name = if raw_name.is_empty() {
            "object".to_string()
        } else {
            raw_name.to_string()
        };

        match item.kind {
            ITEM_WRITTEN => {
                if !matches!(item.exact, 0 | 1) || item.entity_count == 0 || !raw_reason.is_empty()
                {
                    return Err(INVALID);
                }
                let exact = item.exact == 1;
                let true_color = pack_display_true_color(item.display_rgb)?;
                total_entities = total_entities.checked_add(item.entity_count).ok_or(LIMIT)?;

                let layer_name = if raw_layer.is_empty() {
                    "0".to_string()
                } else {
                    raw_layer.to_string()
                };
                let layer_color = 0x100_0000_u32
                    | (u32::from(item.layer_rgb[0]) << 16)
                    | (u32::from(item.layer_rgb[1]) << 8)
                    | u32::from(item.layer_rgb[2]);
                let layer_idx = if let Some(&existing) = layer_indices.get(&layer_name) {
                    if let Some(slot) = layers.get_mut(existing) {
                        slot.color = layer_color;
                    }
                    existing
                } else {
                    let next = layers.len();
                    layer_indices.insert(layer_name.clone(), next);
                    layers.push(PlannedLayer {
                        name: layer_name.clone(),
                        color: layer_color,
                    });
                    next
                };
                let Ok(input_index) = u32::try_from(idx) else {
                    return Err(LIMIT);
                };
                let Ok(layer_index_u32) = u32::try_from(layer_idx) else {
                    return Err(LIMIT);
                };
                item_plans.push(PlannedItem {
                    uuid: item.uuid,
                    input_index,
                    layer_index: layer_index_u32,
                    layer_name,
                    true_color,
                    exact,
                });
                if exact {
                    diagnostics.push(PlannedDiag {
                        diag_kind: DIAG_EXACT,
                        uuid: item.uuid,
                        entity_count: item.entity_count,
                        tolerance: 0.0,
                        name: obj_name,
                        reason: String::new(),
                    });
                } else {
                    approx_names.push(obj_name.clone());
                    diagnostics.push(PlannedDiag {
                        diag_kind: DIAG_APPROXIMATE,
                        uuid: item.uuid,
                        entity_count: item.entity_count,
                        tolerance: req.tolerance,
                        name: obj_name,
                        reason: String::new(),
                    });
                }
            }
            ITEM_SKIPPED => {
                if item.exact != 0
                    || item.entity_count != 0
                    || !raw_layer.is_empty()
                    || !raw_reason.is_empty()
                {
                    return Err(INVALID);
                }
                skipped_names.push(obj_name.clone());
                diagnostics.push(PlannedDiag {
                    diag_kind: DIAG_SKIPPED,
                    uuid: item.uuid,
                    entity_count: 0,
                    tolerance: 0.0,
                    name: obj_name,
                    reason: String::new(),
                });
            }
            ITEM_REFUSED => {
                if item.exact != 0
                    || item.entity_count != 0
                    || !raw_layer.is_empty()
                    || raw_reason.is_empty()
                {
                    return Err(INVALID);
                }
                if !refused_groups.contains_key(raw_reason) {
                    refused_order.push(raw_reason.to_string());
                    refused_groups.insert(raw_reason.to_string(), Vec::new());
                }
                if let Some(names) = refused_groups.get_mut(raw_reason) {
                    names.push(obj_name.clone());
                }
                diagnostics.push(PlannedDiag {
                    diag_kind: DIAG_REFUSED,
                    uuid: item.uuid,
                    entity_count: 0,
                    tolerance: 0.0,
                    name: obj_name,
                    reason: raw_reason.to_string(),
                });
            }
            _ => return Err(INVALID),
        }
    }

    let exportable = total_entities > 0;
    let message = if !exportable {
        if !refused_order.is_empty() {
            let mut parts = Vec::with_capacity(refused_order.len());
            for why in &refused_order {
                let names = refused_groups.get(why).map(Vec::as_slice).unwrap_or(&[]);
                parts.push(format!("{why}: {}", names.join(", ")));
            }
            format!("nothing to export -- {}", parts.join("; "))
        } else {
            "nothing to export -- DXF export writes curves, and no curve was selected (surfaces and solids are not written to DXF yet)".to_string()
        }
    } else {
        let noun = if total_entities == 1 {
            "entity"
        } else {
            "entities"
        };
        let mut msg = format!("Exported {total_entities} DXF {noun} to {path_str}");
        if insunits > 0 {
            msg.push_str(&format!(" (in {unit_lower}, $INSUNITS {insunits})"));
        } else {
            msg.push_str(&format!(
                " (in {unit_lower}; DXF has no code for it, so the file is unitless)"
            ));
        }
        if !approx_names.is_empty() {
            let tol_text = py_format_g(req.tolerance);
            msg.push_str(&format!(
                ". APPROXIMATE (polyline within {tol_text} {unit_lower}): {}",
                approx_names.join(", ")
            ));
        }
        if !skipped_names.is_empty() {
            msg.push_str(&format!(
                ". NOT written (DXF export writes curves only): {}",
                skipped_names.join(", ")
            ));
        }
        for why in &refused_order {
            let names = refused_groups.get(why).map(Vec::as_slice).unwrap_or(&[]);
            let cap = capitalize_first(why);
            msg.push_str(&format!(". {cap}: {}", names.join(", ")));
        }
        msg
    };

    Ok(BuiltPlan {
        insunits,
        measurement,
        coord_scale,
        tolerance: req.tolerance,
        exportable,
        total_entities,
        layers,
        item_plans,
        diagnostics,
        unit_lower,
        message,
    })
}

fn serialize_plan(token: u64, plan: &BuiltPlan) -> Result<Vec<u8>, i32> {
    let mut total_bytes = HEADER_SIZE;

    for layer in &plan.layers {
        let rec_size = LAYER_PREFIX_SIZE
            .checked_add(layer.name.len())
            .filter(|n| u32::try_from(*n).is_ok())
            .ok_or(LIMIT)?;
        total_bytes = total_bytes.checked_add(rec_size).ok_or(LIMIT)?;
    }
    for item in &plan.item_plans {
        let rec_size = ITEM_PLAN_PREFIX_SIZE
            .checked_add(item.layer_name.len())
            .filter(|n| u32::try_from(*n).is_ok())
            .ok_or(LIMIT)?;
        total_bytes = total_bytes.checked_add(rec_size).ok_or(LIMIT)?;
    }
    for diag in &plan.diagnostics {
        let rec_size = DIAG_PREFIX_SIZE
            .checked_add(diag.name.len())
            .and_then(|n| n.checked_add(diag.reason.len()))
            .filter(|n| u32::try_from(*n).is_ok())
            .ok_or(LIMIT)?;
        total_bytes = total_bytes.checked_add(rec_size).ok_or(LIMIT)?;
    }
    let summary_size = SUMMARY_PREFIX_SIZE
        .checked_add(plan.unit_lower.len())
        .and_then(|n| n.checked_add(plan.message.len()))
        .filter(|n| u32::try_from(*n).is_ok())
        .ok_or(LIMIT)?;
    total_bytes = total_bytes.checked_add(summary_size).ok_or(LIMIT)?;
    if total_bytes > MAX_PLAN_BYTES || i64::try_from(total_bytes).is_err() {
        return Err(LIMIT);
    }

    let Ok(layer_count_u32) = u32::try_from(plan.layers.len()) else {
        return Err(LIMIT);
    };
    let Ok(item_plan_count_u32) = u32::try_from(plan.item_plans.len()) else {
        return Err(LIMIT);
    };
    let Ok(diag_count_u32) = u32::try_from(plan.diagnostics.len()) else {
        return Err(LIMIT);
    };

    let mut out = Vec::with_capacity(total_bytes);
    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, HEADER_SIZE as u32);
    push_u64(&mut out, token);
    push_i64(&mut out, plan.insunits);
    push_i64(&mut out, plan.measurement);
    push_f64(&mut out, plan.coord_scale);
    push_f64(&mut out, plan.tolerance);
    push_u32(&mut out, u32::from(plan.exportable));
    push_u32(&mut out, 0);
    push_u64(&mut out, plan.total_entities);
    push_u32(&mut out, layer_count_u32);
    push_u32(&mut out, item_plan_count_u32);
    push_u32(&mut out, diag_count_u32);
    push_u32(&mut out, 1);

    for layer in &plan.layers {
        let rec_size = (LAYER_PREFIX_SIZE + layer.name.len()) as u32;
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_size);
        push_u32(&mut out, REC_LAYER);
        push_u32(&mut out, 0);
        push_u32(&mut out, layer.color);
        push_u32(&mut out, layer.name.len() as u32);
        out.extend_from_slice(layer.name.as_bytes());
    }

    for item in &plan.item_plans {
        let rec_size = (ITEM_PLAN_PREFIX_SIZE + item.layer_name.len()) as u32;
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_size);
        push_u32(&mut out, REC_ITEM_PLAN);
        push_u32(&mut out, u32::from(item.exact));
        out.extend_from_slice(&item.uuid);
        push_u32(&mut out, item.input_index);
        push_u32(&mut out, item.layer_index);
        push_u32(&mut out, item.true_color);
        push_u32(&mut out, item.layer_name.len() as u32);
        out.extend_from_slice(item.layer_name.as_bytes());
    }

    for diag in &plan.diagnostics {
        let rec_size = (DIAG_PREFIX_SIZE + diag.name.len() + diag.reason.len()) as u32;
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_size);
        push_u32(&mut out, REC_DIAGNOSTIC);
        push_u32(&mut out, diag.diag_kind);
        out.extend_from_slice(&diag.uuid);
        push_u64(&mut out, diag.entity_count);
        push_f64(&mut out, diag.tolerance);
        push_u32(&mut out, diag.name.len() as u32);
        push_u32(&mut out, diag.reason.len() as u32);
        out.extend_from_slice(diag.name.as_bytes());
        out.extend_from_slice(diag.reason.as_bytes());
    }

    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, summary_size as u32);
    push_u32(&mut out, REC_SUMMARY);
    push_u32(&mut out, u32::from(plan.exportable));
    push_u32(&mut out, plan.unit_lower.len() as u32);
    push_u32(&mut out, plan.message.len() as u32);
    out.extend_from_slice(plan.unit_lower.as_bytes());
    out.extend_from_slice(plan.message.as_bytes());

    Ok(out)
}

unsafe fn prepare_impl(
    request: *const DxfExportPlanPrepareV1,
    token: *mut u64,
) -> Result<u64, i32> {
    if request.is_null() || token.is_null() {
        return Err(INVALID);
    }
    if !(request as usize).is_multiple_of(align_of::<DxfExportPlanPrepareV1>())
        || !(token as usize).is_multiple_of(align_of::<u64>())
    {
        return Err(INVALID);
    }
    // Reject overlap with the 8-byte {abi_version, record_size} prefix before reading it.
    if spans_overlap(
        request.cast::<u8>(),
        8,
        token.cast::<u8>(),
        size_of::<u64>(),
    ) {
        return Err(INVALID);
    }
    // SAFETY: `request` is non-null, aligned for `DxfExportPlanPrepareV1` (align 8),
    // and its 8-byte prefix does not overlap `token`.
    let (abi_version, record_size) = unsafe {
        let head = request.cast::<u32>();
        (ptr::read(head), ptr::read(head.add(1)))
    };
    if abi_version != ABI_VERSION || record_size != PREPARE_SIZE {
        return Err(INVALID);
    }
    if spans_overlap(request, 1, token, 1) {
        return Err(INVALID);
    }
    // SAFETY: `request` is non-null, aligned, `record_size == sizeof(DxfExportPlanPrepareV1)`,
    // and does not overlap `token`.
    let req = unsafe { ptr::read(request) };
    let built = unsafe { build_plan(&req, token.cast_const()) }?;

    let mut store = plans_lock()?;
    if store.plans.len() >= MAX_PLANS {
        return Err(LIMIT);
    }
    let mut next = store.next_token;
    while next == 0 || store.plans.contains_key(&next) {
        next = next.checked_add(1).ok_or(LIMIT)?;
    }
    let bytes = serialize_plan(next, &built)?;
    store.next_token = next.checked_add(1).ok_or(LIMIT)?;
    store.plans.insert(
        next,
        StoredPlan {
            bytes: Arc::from(bytes),
            active_leases: 0,
            closing: false,
        },
    );
    Ok(next)
}

/// Prepare an immutable DXF export plan over already classified entity records.
///
/// On success writes a nonzero token to `*token` and returns `0` (`OK`).
/// On any failure `*token` is untouched and no plan is stored.
///
/// # Safety
/// `request` must address one aligned `DxfExportPlanPrepareV1` valid for this call;
/// all non-empty spans referenced by `request` and its items must be valid, readable,
/// and non-overlapping with `token`. `token` must address one aligned, writable `u64`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_dxf_export_plan_prepare_v1(
    request: *const DxfExportPlanPrepareV1,
    token: *mut u64,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| unsafe { prepare_impl(request, token) })) {
        Ok(Ok(value)) => {
            // SAFETY: `prepare_impl` verified `token` is non-null, aligned, and disjoint
            // from every input span; `ptr::write` avoids forming `&mut u64` over uninit memory.
            unsafe { ptr::write(token, value) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the serialized DXF export plan for `token`.
///
/// Returns `>= 0` (the required byte length), copying into `output` ONLY when
/// `capacity >= required_len`. When `capacity < required_len` (including `output == NULL`
/// and `capacity == 0` as a length query), `output` is left byte-for-byte untouched.
/// Returns `< 0` (`-ABSENT`, `-INVALID`, `-PANIC`, `-POISONED`) on failure.
///
/// # Safety
/// When `capacity > 0`, `output` must be non-null and writable for `capacity` bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_dxf_export_plan_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || !raw_span_is_valid(output.cast_const(), capacity) {
        return -i64::from(INVALID);
    }
    if token == 0 {
        return -i64::from(ABSENT);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<usize, i32> {
        let bytes = {
            let mut store = plans_lock()?;
            let entry = store.plans.get_mut(&token).ok_or(ABSENT)?;
            if entry.closing {
                return Err(ABSENT);
            }
            entry.active_leases = entry.active_leases.checked_add(1).ok_or(LIMIT)?;
            Arc::clone(&entry.bytes)
        };
        let _lease = LeaseGuard { token };
        let required = bytes.len();
        if required <= capacity && required > 0 {
            // SAFETY: `required <= capacity`, `output` is non-null and writable for `capacity`
            // bytes, and `bytes` is an owned Rust allocation disjoint from caller `output`.
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), output, required);
            }
        }
        Ok(required)
    }));
    match result {
        Ok(Ok(len)) => len as i64,
        Ok(Err(status)) => -i64::from(status),
        Err(_) => -i64::from(PANIC),
    }
}

/// Close and release `token`.
///
/// Marks `token` closing immediately so subsequent `read_v1` calls fail with `-ABSENT`.
/// If one or more `read_v1` leases are active, retains the plan and returns `BUSY` (2);
/// the caller must retain and retry `release_v1` once active leases drain. When zero
/// leases remain, frees the plan and returns `OK` (0). Unknown, 0, or already-freed
/// tokens return `ABSENT` (1).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_dxf_export_plan_release_v1(token: u64) -> i32 {
    if token == 0 {
        return ABSENT;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let freed = {
            let mut store = plans_lock()?;
            let entry = store.plans.get_mut(&token).ok_or(ABSENT)?;
            entry.closing = true;
            if entry.active_leases > 0 {
                return Err(BUSY);
            }
            store.plans.remove(&token)
        };
        drop(freed);
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const UUID_1: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

    #[test]
    fn struct_layouts_match_c_header() {
        assert_eq!(size_of::<DxfExportItemV1>(), 120);
        assert_eq!(align_of::<DxfExportItemV1>(), 8);
        assert_eq!(size_of::<DxfExportPlanPrepareV1>(), 80);
        assert_eq!(align_of::<DxfExportPlanPrepareV1>(), 8);
    }

    #[test]
    fn release_busy_retains_plan_and_drains_on_retry() {
        let name = b"line1";
        let layer = b"Cut";
        let unit = b"Inches";
        let path = b"out.dxf";
        let item = DxfExportItemV1 {
            abi_version: 1,
            record_size: ITEM_SIZE,
            uuid: UUID_1,
            kind: ITEM_WRITTEN,
            exact: 1,
            entity_count: 1,
            name: name.as_ptr(),
            name_len: name.len() as u64,
            layer: layer.as_ptr(),
            layer_len: layer.len() as u64,
            layer_rgb: [255, 0, 0, 0],
            reserved: 0,
            display_rgb: [1.0, 0.0, 0.0],
            reason: ptr::null(),
            reason_len: 0,
        };
        let req = DxfExportPlanPrepareV1 {
            abi_version: 1,
            record_size: PREPARE_SIZE,
            items: &item,
            item_count: 1,
            items_byte_len: u64::from(ITEM_SIZE),
            unit: unit.as_ptr(),
            unit_len: unit.len() as u64,
            unit_mode: 1,
            reserved: [0; 7],
            tolerance: 0.001,
            path: path.as_ptr(),
            path_len: path.len() as u64,
        };
        let mut token = MaybeUninit::<u64>::uninit();
        let rc = unsafe { narwhal_dxf_export_plan_prepare_v1(&req, token.as_mut_ptr()) };
        assert_eq!(rc, OK);
        let tok = unsafe { token.assume_init() };
        assert_ne!(tok, 0);

        // Hold an in-flight read lease.
        {
            let mut store = plans_lock().unwrap();
            store.plans.get_mut(&tok).unwrap().active_leases = 1;
        }
        let _lease = LeaseGuard { token: tok };

        // Release marks closing and returns BUSY without freeing.
        assert_eq!(narwhal_dxf_export_plan_release_v1(tok), BUSY);
        // Closing rejects new read acquisitions.
        assert_eq!(
            unsafe { narwhal_dxf_export_plan_read_v1(tok, ptr::null_mut(), 0) },
            -i64::from(ABSENT)
        );
        // Still retained in store until lease finishes.
        assert!(plans_lock().unwrap().plans.contains_key(&tok));

        // Drop the lease, then retry release -> drains and frees.
        drop(_lease);
        assert_eq!(narwhal_dxf_export_plan_release_v1(tok), OK);
        assert_eq!(narwhal_dxf_export_plan_release_v1(tok), ABSENT);
    }
}
