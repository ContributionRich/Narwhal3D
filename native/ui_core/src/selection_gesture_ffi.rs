//! C ABI 1 for selection drag gesture, trim drag, and click-select policy (#385).
//!
//! Exports:
//! - `narwhal_ui_selection_gesture_abi`
//! - `narwhal_ui_selection_drag_eval_v1`
//! - `narwhal_ui_trim_drag_plan_v1`
//! - `narwhal_ui_click_policy_v1`
//! - `narwhal_ui_group_candidates_v1`
//! - `narwhal_ui_trim_excluded_v1`
//!
//! Status codes:
//! - 0: OK
//! - 1: invalid descriptor / pointer / alignment / overlap / UTF-8 / flags / non-finite / bound
//! - 3: output buffer too short (`out_count` / `sample_count` receives required length)

use crate::selection_gesture::{
    at_selection_step, ctrl_shift_group_member_applies, drag_mode, group_candidates,
    is_trim_drag_command, modifier_action, normalise_rect, plan_trim_samples, press_is_pick,
    resolve_choices_route, resolve_selection_end, shift_length_component_accept,
    shift_length_component_gate, trim_drag_excluded_lone_index, trim_step_hit, PickMode,
    SelectionAction, SelectionEndOutcome, SubobjectKind,
};

pub const STATUS_OK: u32 = 0;
pub const STATUS_INVALID: u32 = 1;
pub const STATUS_SHORT: u32 = 3;

pub const MAX_TRIM_SAMPLES: usize = 4096;
pub const MAX_CANDIDATES: usize = 65_536;
pub const MAX_STRING_BYTES: usize = 4 * 1024 * 1024;

// Selection drag ops
pub const OP_SEL_UPDATE: u32 = 0;
pub const OP_SEL_RECT: u32 = 1;
pub const OP_SEL_END: u32 = 2;

// Selection drag flags
pub const SEL_FLAG_SHIFT: u32 = 1 << 0;
pub const SEL_FLAG_CTRL: u32 = 1 << 1;
pub const SEL_FLAG_WAS_ACTIVE: u32 = 1 << 2;
pub const SEL_FLAG_IS_ALIGNING: u32 = 1 << 3;
pub const SEL_FLAG_HAS_PICK_EDGE: u32 = 1 << 4;
pub const SEL_FLAG_HAS_GRIPS_VISIBLE: u32 = 1 << 5;
/// The press landed on a pickable object (host pick at the press point).
pub const SEL_FLAG_PRESS_ON_OBJECT: u32 = 1 << 6;
/// Alt was held at the press: always a window/crossing rectangle.
pub const SEL_FLAG_FORCE_RECT: u32 = 1 << 7;
const SEL_FLAG_MASK: u32 = SEL_FLAG_PRESS_ON_OBJECT
    | SEL_FLAG_FORCE_RECT
    | SEL_FLAG_SHIFT
    | SEL_FLAG_CTRL
    | SEL_FLAG_WAS_ACTIVE
    | SEL_FLAG_IS_ALIGNING
    | SEL_FLAG_HAS_PICK_EDGE
    | SEL_FLAG_HAS_GRIPS_VISIBLE;

// Trim drag ops
pub const OP_TRIM_PLAN: u32 = 0;
pub const OP_TRIM_STEP_HIT: u32 = 1;
pub const OP_TRIM_RECT: u32 = 2;

// Trim drag flags
pub const TRIM_FLAG_ACTIVE: u32 = 1 << 0;
pub const TRIM_FLAG_LATCHED: u32 = 1 << 1;
pub const TRIM_FLAG_HAS_HIT: u32 = 1 << 2;
const TRIM_FLAG_MASK: u32 = TRIM_FLAG_ACTIVE | TRIM_FLAG_LATCHED | TRIM_FLAG_HAS_HIT;

// Click policy ops
pub const OP_POLICY_MODIFIER_ACTION: u32 = 0;
pub const OP_POLICY_AT_SELECTION_STEP: u32 = 1;
pub const OP_POLICY_TRIM_COMMAND: u32 = 2;
pub const OP_POLICY_SHIFT_LENGTH_GATE: u32 = 3;
pub const OP_POLICY_SHIFT_LENGTH_HIT: u32 = 4;
pub const OP_POLICY_CTRL_SHIFT_GROUP_CLICK: u32 = 5;
pub const OP_POLICY_OPEN_CHOICES_ROUTE: u32 = 6;

// Click policy flags
pub const POLICY_FLAG_SHIFT: u32 = 1 << 0;
pub const POLICY_FLAG_CTRL: u32 = 1 << 1;
pub const POLICY_FLAG_HAS_SUBCRV_STAGE: u32 = 1 << 2;
pub const POLICY_FLAG_SUBCRV_IS_CURVE: u32 = 1 << 3;
pub const POLICY_FLAG_STEP_IS_SELECTION: u32 = 1 << 4;
pub const POLICY_FLAG_HAS_PENDING_OPTION: u32 = 1 << 5;
pub const POLICY_FLAG_IS_TRIM_CMD: u32 = 1 << 6;
pub const POLICY_FLAG_HAS_ACTIVE_CMD: u32 = 1 << 7;
pub const POLICY_FLAG_IS_LENGTH_CMD: u32 = 1 << 8;
pub const POLICY_FLAG_HAS_SELECTED_OBJECTS: u32 = 1 << 9;
pub const POLICY_FLAG_OWNER_IS_SELECTED: u32 = 1 << 10;
pub const POLICY_FLAG_CMD_STEP_IS_OBJECTS: u32 = 1 << 11;
const POLICY_FLAG_MASK: u32 = (1 << 12) - 1;

/// Fixed 40-byte input descriptor for selection drag transitions.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelectionDragInput {
    pub start_x: f64,
    pub start_y: f64,
    pub now_x: f64,
    pub now_y: f64,
    pub op: u32,
    pub flags: u32,
}

/// Fixed 56-byte output descriptor for selection drag transitions.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelectionDragOutput {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub is_click: u32,
    pub active: u32,
    pub has_rect: u32,
    pub drag_mode: u32,
    pub action: u32,
    pub outcome: u32,
}

/// Fixed 64-byte input descriptor for trim drag transitions.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrimDragInput {
    pub start_x: f64,
    pub start_y: f64,
    pub last_x: f64,
    pub last_y: f64,
    pub now_x: f64,
    pub now_y: f64,
    pub sample_px: f64,
    pub op: u32,
    pub flags: u32,
}

/// Fixed 16-byte sample point produced by trim drag planning.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrimSamplePoint {
    pub rx: f64,
    pub ry: f64,
}

/// Fixed 64-byte output descriptor for trim drag transitions.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrimDragOutput {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub sample_count: u64,
    pub active: u32,
    pub next_latched: u32,
    pub should_feed: u32,
    pub has_rect: u32,
    pub drag_mode: u32,
    pub reserved: u32,
}

/// Fixed 64-byte input descriptor for click-select policy queries.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClickPolicyInput {
    pub region_x: f64,
    pub region_y: f64,
    pub rx: f64,
    pub ry: f64,
    pub op: u32,
    pub flags: u32,
    pub step_index: i32,
    pub steps_len: u32,
    pub mode: u32,
    pub subobject_kind: u32,
    pub count_a: u32,
    pub count_b: u32,
}

/// Fixed 40-byte output descriptor for click-select policy queries.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClickPolicyOutput {
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub allowed: u32,
    pub action: u32,
    pub clear_subobjects: u32,
    pub fallback_to_object: u32,
    pub route: u32,
    pub reserved: u32,
}

/// Fixed 12-byte output record for `narwhal_ui_group_candidates_v1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupedCandidateOut {
    pub target_slot: u32,
    pub is_primary: u32,
    pub group_size: u32,
}

const _: () = {
    assert!(std::mem::size_of::<SelectionDragInput>() == 40);
    assert!(std::mem::align_of::<SelectionDragInput>() == 8);
    assert!(std::mem::size_of::<SelectionDragOutput>() == 56);
    assert!(std::mem::align_of::<SelectionDragOutput>() == 8);
    assert!(std::mem::size_of::<TrimDragInput>() == 64);
    assert!(std::mem::align_of::<TrimDragInput>() == 8);
    assert!(std::mem::size_of::<TrimSamplePoint>() == 16);
    assert!(std::mem::align_of::<TrimSamplePoint>() == 8);
    assert!(std::mem::size_of::<TrimDragOutput>() == 64);
    assert!(std::mem::align_of::<TrimDragOutput>() == 8);
    assert!(std::mem::size_of::<ClickPolicyInput>() == 64);
    assert!(std::mem::align_of::<ClickPolicyInput>() == 8);
    assert!(std::mem::size_of::<ClickPolicyOutput>() == 40);
    assert!(std::mem::align_of::<ClickPolicyOutput>() == 8);
    assert!(std::mem::size_of::<GroupedCandidateOut>() == 12);
    assert!(std::mem::align_of::<GroupedCandidateOut>() == 4);
};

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
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[inline]
fn extract_utf8(arena: &[u8], off: u32, len: u32) -> Option<&str> {
    let start = off as usize;
    let end = start.checked_add(len as usize)?;
    let slice = arena.get(start..end)?;
    std::str::from_utf8(slice).ok()
}

#[no_mangle]
pub extern "C" fn narwhal_ui_selection_gesture_abi() -> u32 {
    1
}

/// Evaluate selection drag update, live rectangle, or end-of-gesture dispatch.
///
/// # Safety
/// - `input` must be non-null, aligned, and readable for one `SelectionDragInput`.
/// - `output` must be non-null, aligned, and writable for one `SelectionDragOutput`.
/// - `input` and `output` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_selection_drag_eval_v1(
    input: *const SelectionDragInput,
    output: *mut SelectionDragOutput,
) -> u32 {
    if input.is_null()
        || output.is_null()
        || !raw_span_is_valid(input, 1)
        || !raw_span_is_valid(output, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out)) = (byte_range(input, 1), byte_range(output, 1)) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) {
        return STATUS_INVALID;
    }

    let inp = std::ptr::read(input);
    if (inp.flags & !SEL_FLAG_MASK) != 0
        || !inp.start_x.is_finite()
        || !inp.start_y.is_finite()
        || !inp.now_x.is_finite()
        || !inp.now_y.is_finite()
    {
        return STATUS_INVALID;
    }

    let shift = (inp.flags & SEL_FLAG_SHIFT) != 0;
    let ctrl = (inp.flags & SEL_FLAG_CTRL) != 0;
    let was_active = (inp.flags & SEL_FLAG_WAS_ACTIVE) != 0;
    let held_pick = press_is_pick(
        inp.start_x,
        inp.start_y,
        inp.now_x,
        inp.now_y,
        (inp.flags & SEL_FLAG_PRESS_ON_OBJECT) != 0,
        (inp.flags & SEL_FLAG_FORCE_RECT) != 0,
    );

    let reply = match inp.op {
        OP_SEL_UPDATE => {
            let click = held_pick;
            let active = !click;
            let rect = normalise_rect(inp.start_x, inp.start_y, inp.now_x, inp.now_y);
            let mode = drag_mode(inp.start_x, inp.now_x);
            let action = modifier_action(shift, ctrl);
            SelectionDragOutput {
                min_x: rect.min_x,
                min_y: rect.min_y,
                max_x: rect.max_x,
                max_y: rect.max_y,
                is_click: u32::from(click),
                active: u32::from(active),
                has_rect: u32::from(active),
                drag_mode: mode as u32,
                action: action as u32,
                outcome: SelectionEndOutcome::None as u32,
            }
        }
        OP_SEL_RECT => {
            if !was_active {
                SelectionDragOutput::default()
            } else {
                let rect = normalise_rect(inp.start_x, inp.start_y, inp.now_x, inp.now_y);
                let mode = drag_mode(inp.start_x, inp.now_x);
                SelectionDragOutput {
                    min_x: rect.min_x,
                    min_y: rect.min_y,
                    max_x: rect.max_x,
                    max_y: rect.max_y,
                    is_click: 0,
                    active: 1,
                    has_rect: 1,
                    drag_mode: mode as u32,
                    action: SelectionAction::Replace as u32,
                    outcome: SelectionEndOutcome::None as u32,
                }
            }
        }
        OP_SEL_END => {
            let is_aligning = (inp.flags & SEL_FLAG_IS_ALIGNING) != 0;
            let has_pick_edge = (inp.flags & SEL_FLAG_HAS_PICK_EDGE) != 0;
            let has_grips_visible = (inp.flags & SEL_FLAG_HAS_GRIPS_VISIBLE) != 0;
            let (click, mode, rect, action, outcome) = resolve_selection_end(
                inp.start_x,
                inp.start_y,
                inp.now_x,
                inp.now_y,
                shift,
                ctrl,
                was_active && !held_pick,
                is_aligning,
                has_pick_edge,
                has_grips_visible,
            );
            SelectionDragOutput {
                min_x: rect.min_x,
                min_y: rect.min_y,
                max_x: rect.max_x,
                max_y: rect.max_y,
                is_click: u32::from(click),
                active: u32::from(!click),
                has_rect: u32::from(!click),
                drag_mode: mode as u32,
                action: action as u32,
                outcome: outcome as u32,
            }
        }
        _ => return STATUS_INVALID,
    };

    std::ptr::write(output, reply);
    STATUS_OK
}

/// Evaluate trim drag sample planning, latch step, or feedback rectangle.
///
/// # Safety
/// - `input` must be non-null, aligned, and readable for one `TrimDragInput`.
/// - `out_result` must be non-null, aligned, and writable for one `TrimDragOutput`.
/// - For nonzero `out_capacity`, `out_samples` must be aligned and writable for
///   `out_capacity` `TrimSamplePoint` values.
/// - Output buffers must not overlap each other or `input`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_trim_drag_plan_v1(
    input: *const TrimDragInput,
    out_samples: *mut TrimSamplePoint,
    out_capacity: usize,
    out_result: *mut TrimDragOutput,
) -> u32 {
    if input.is_null()
        || out_result.is_null()
        || !raw_span_is_valid(input, 1)
        || !raw_span_is_valid(out_result, 1)
        || !raw_span_is_valid(out_samples, out_capacity)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_samples), Some(r_out)) = (
        byte_range(input, 1),
        byte_range(out_samples, out_capacity),
        byte_range(out_result, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_samples)
        || ranges_overlap(r_in, r_out)
        || ranges_overlap(r_samples, r_out)
    {
        return STATUS_INVALID;
    }

    let inp = std::ptr::read(input);
    if (inp.flags & !TRIM_FLAG_MASK) != 0 {
        return STATUS_INVALID;
    }

    let active = (inp.flags & TRIM_FLAG_ACTIVE) != 0;
    let latched = (inp.flags & TRIM_FLAG_LATCHED) != 0;
    let has_hit = (inp.flags & TRIM_FLAG_HAS_HIT) != 0;

    match inp.op {
        OP_TRIM_PLAN => {
            if !inp.start_x.is_finite()
                || !inp.start_y.is_finite()
                || !inp.last_x.is_finite()
                || !inp.last_y.is_finite()
                || !inp.now_x.is_finite()
                || !inp.now_y.is_finite()
                || !inp.sample_px.is_finite()
                || inp.sample_px <= 0.0
            {
                return STATUS_INVALID;
            }
            let (next_active, samples) = plan_trim_samples(
                inp.start_x,
                inp.start_y,
                inp.last_x,
                inp.last_y,
                inp.now_x,
                inp.now_y,
                inp.sample_px,
                active,
                MAX_TRIM_SAMPLES,
            );
            let reply = TrimDragOutput {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
                sample_count: samples.len() as u64,
                active: u32::from(next_active),
                next_latched: u32::from(latched),
                should_feed: 0,
                has_rect: 0,
                drag_mode: 0,
                reserved: 0,
            };
            std::ptr::write(out_result, reply);
            if samples.len() > out_capacity {
                return STATUS_SHORT;
            }
            for (idx, (rx, ry)) in samples.into_iter().enumerate() {
                std::ptr::write(out_samples.add(idx), TrimSamplePoint { rx, ry });
            }
            STATUS_OK
        }
        OP_TRIM_STEP_HIT => {
            let (next_latched, should_feed) = trim_step_hit(latched, has_hit);
            let reply = TrimDragOutput {
                active: u32::from(active),
                next_latched: u32::from(next_latched),
                should_feed: u32::from(should_feed),
                ..TrimDragOutput::default()
            };
            std::ptr::write(out_result, reply);
            STATUS_OK
        }
        OP_TRIM_RECT => {
            if !inp.start_x.is_finite()
                || !inp.start_y.is_finite()
                || !inp.last_x.is_finite()
                || !inp.last_y.is_finite()
            {
                return STATUS_INVALID;
            }
            let reply = if !active {
                TrimDragOutput::default()
            } else {
                let rect = normalise_rect(inp.start_x, inp.start_y, inp.last_x, inp.last_y);
                let mode = drag_mode(inp.start_x, inp.last_x);
                TrimDragOutput {
                    min_x: rect.min_x,
                    min_y: rect.min_y,
                    max_x: rect.max_x,
                    max_y: rect.max_y,
                    sample_count: 0,
                    active: 1,
                    next_latched: u32::from(latched),
                    should_feed: 0,
                    has_rect: 1,
                    drag_mode: mode as u32,
                    reserved: 0,
                }
            };
            std::ptr::write(out_result, reply);
            STATUS_OK
        }
        _ => STATUS_INVALID,
    }
}

/// Evaluate click-select, step, modifier, and ambiguity-menu routing policies.
///
/// # Safety
/// - `input` must be non-null, aligned, and readable for one `ClickPolicyInput`.
/// - `output` must be non-null, aligned, and writable for one `ClickPolicyOutput`.
/// - `input` and `output` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_click_policy_v1(
    input: *const ClickPolicyInput,
    output: *mut ClickPolicyOutput,
) -> u32 {
    if input.is_null()
        || output.is_null()
        || !raw_span_is_valid(input, 1)
        || !raw_span_is_valid(output, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out)) = (byte_range(input, 1), byte_range(output, 1)) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) {
        return STATUS_INVALID;
    }

    let inp = std::ptr::read(input);
    if (inp.flags & !POLICY_FLAG_MASK) != 0 {
        return STATUS_INVALID;
    }

    let shift = (inp.flags & POLICY_FLAG_SHIFT) != 0;
    let ctrl = (inp.flags & POLICY_FLAG_CTRL) != 0;

    let mut reply = ClickPolicyOutput::default();
    match inp.op {
        OP_POLICY_MODIFIER_ACTION => {
            let action = modifier_action(shift, ctrl);
            reply.action = action as u32;
            reply.clear_subobjects = u32::from(!(shift || ctrl));
            reply.allowed = 1;
        }
        OP_POLICY_AT_SELECTION_STEP => {
            let allowed = at_selection_step(
                (inp.flags & POLICY_FLAG_HAS_SUBCRV_STAGE) != 0,
                (inp.flags & POLICY_FLAG_SUBCRV_IS_CURVE) != 0,
                inp.step_index,
                inp.steps_len as usize,
                (inp.flags & POLICY_FLAG_STEP_IS_SELECTION) != 0,
                (inp.flags & POLICY_FLAG_HAS_PENDING_OPTION) != 0,
            );
            reply.allowed = u32::from(allowed);
        }
        OP_POLICY_TRIM_COMMAND => {
            let allowed =
                is_trim_drag_command((inp.flags & POLICY_FLAG_IS_TRIM_CMD) != 0, inp.step_index);
            reply.allowed = u32::from(allowed);
        }
        OP_POLICY_SHIFT_LENGTH_GATE => {
            let allowed = shift_length_component_gate(
                shift,
                ctrl,
                (inp.flags & POLICY_FLAG_HAS_ACTIVE_CMD) != 0,
                (inp.flags & POLICY_FLAG_IS_LENGTH_CMD) != 0,
                (inp.flags & POLICY_FLAG_HAS_SELECTED_OBJECTS) != 0,
            );
            reply.allowed = u32::from(allowed);
        }
        OP_POLICY_SHIFT_LENGTH_HIT => {
            let kind = match inp.subobject_kind {
                0 => SubobjectKind::None,
                1 => SubobjectKind::Edge,
                2 => SubobjectKind::Segment,
                3 => SubobjectKind::Other,
                _ => return STATUS_INVALID,
            };
            let allowed = shift_length_component_accept(
                (inp.flags & POLICY_FLAG_IS_LENGTH_CMD) != 0,
                kind,
                (inp.flags & POLICY_FLAG_OWNER_IS_SELECTED) != 0,
                inp.count_a,
            );
            reply.allowed = u32::from(allowed);
        }
        OP_POLICY_CTRL_SHIFT_GROUP_CLICK => {
            let allowed = ctrl_shift_group_member_applies(inp.count_a, inp.count_b);
            reply.allowed = u32::from(allowed);
        }
        OP_POLICY_OPEN_CHOICES_ROUTE => {
            if !inp.region_x.is_finite()
                || !inp.region_y.is_finite()
                || !inp.rx.is_finite()
                || !inp.ry.is_finite()
            {
                return STATUS_INVALID;
            }
            let mode = match inp.mode {
                0 => PickMode::Object,
                1 => PickMode::Edge,
                2 => PickMode::Part,
                _ => return STATUS_INVALID,
            };
            let (fallback, route, ax, ay) = resolve_choices_route(
                mode,
                inp.count_a as usize,
                shift,
                ctrl,
                (inp.flags & POLICY_FLAG_CMD_STEP_IS_OBJECTS) != 0,
                (inp.flags & POLICY_FLAG_HAS_PENDING_OPTION) != 0,
                inp.region_x,
                inp.region_y,
                inp.rx,
                inp.ry,
            );
            reply.fallback_to_object = u32::from(fallback);
            reply.route = route as u32;
            reply.anchor_x = ax;
            reply.anchor_y = ay;
            reply.allowed = 1;
        }
        _ => return STATUS_INVALID,
    }

    std::ptr::write(output, reply);
    STATUS_OK
}

/// Collapse pick candidates by group membership while preserving first-seen order.
///
/// # Safety
/// - `out_count` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `count`, `group_keys` and `group_sizes` must be aligned and
///   readable for `count` `u32` values.
/// - For nonzero `out_capacity`, `out_entries` must be aligned and writable for
///   `out_capacity` `GroupedCandidateOut` values.
/// - Output buffers must not overlap each other or any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_group_candidates_v1(
    group_keys: *const u32,
    group_sizes: *const u32,
    count: usize,
    out_entries: *mut GroupedCandidateOut,
    out_capacity: usize,
    out_count: *mut usize,
) -> u32 {
    if count > MAX_CANDIDATES
        || out_count.is_null()
        || !raw_span_is_valid(out_count, 1)
        || !raw_span_is_valid(group_keys, count)
        || !raw_span_is_valid(group_sizes, count)
        || !raw_span_is_valid(out_entries, out_capacity)
    {
        return STATUS_INVALID;
    }

    let (Some(r_keys), Some(r_sizes), Some(r_entries), Some(r_count)) = (
        byte_range(group_keys, count),
        byte_range(group_sizes, count),
        byte_range(out_entries, out_capacity),
        byte_range(out_count, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_keys, r_entries)
        || ranges_overlap(r_keys, r_count)
        || ranges_overlap(r_sizes, r_entries)
        || ranges_overlap(r_sizes, r_count)
        || ranges_overlap(r_entries, r_count)
    {
        return STATUS_INVALID;
    }

    std::ptr::write(out_count, count);
    if count > out_capacity {
        return STATUS_SHORT;
    }
    if count == 0 {
        return STATUS_OK;
    }

    let keys = std::slice::from_raw_parts(group_keys, count);
    let sizes = std::slice::from_raw_parts(group_sizes, count);
    let plan = group_candidates(keys, sizes);
    for (idx, item) in plan.into_iter().enumerate() {
        std::ptr::write(
            out_entries.add(idx),
            GroupedCandidateOut {
                target_slot: item.target_slot,
                is_primary: u32::from(item.is_primary),
                group_size: item.group_size,
            },
        );
    }
    STATUS_OK
}

/// Determine whether a Trim command has a lone cutter to exclude from drag-over sweeps.
///
/// Writes the index of the lone cutter (`0..count`) into `*out_index`, or `-1`
/// if there are 0 or >= 2 distinct cutter names.
///
/// # Safety
/// - `out_index` must be non-null, aligned, and writable for one `i32`.
/// - For nonzero `names_len`, `names` must be readable for `names_len` bytes.
/// - For nonzero `count`, `offsets` and `lens` must be aligned and readable for
///   `count` `u32` values.
/// - `out_index` must not overlap any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_trim_excluded_v1(
    names: *const u8,
    names_len: usize,
    offsets: *const u32,
    lens: *const u32,
    count: usize,
    out_index: *mut i32,
) -> u32 {
    if count > MAX_CANDIDATES
        || names_len > MAX_STRING_BYTES
        || out_index.is_null()
        || !raw_span_is_valid(out_index, 1)
        || !raw_span_is_valid(names, names_len)
        || !raw_span_is_valid(offsets, count)
        || !raw_span_is_valid(lens, count)
    {
        return STATUS_INVALID;
    }

    let (Some(r_names), Some(r_offs), Some(r_lens), Some(r_out)) = (
        byte_range(names, names_len),
        byte_range(offsets, count),
        byte_range(lens, count),
        byte_range(out_index, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_names, r_out)
        || ranges_overlap(r_offs, r_out)
        || ranges_overlap(r_lens, r_out)
    {
        return STATUS_INVALID;
    }

    let arena = if names_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(names, names_len)
    };
    let off_slice = if count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(offsets, count)
    };
    let len_slice = if count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(lens, count)
    };

    let mut cutters = Vec::with_capacity(count);
    for (&off, &len) in off_slice.iter().zip(len_slice.iter()) {
        let Some(name) = extract_utf8(arena, off, len) else {
            return STATUS_INVALID;
        };
        cutters.push(name);
    }

    let result = match trim_drag_excluded_lone_index(&cutters) {
        Some(idx) if idx <= i32::MAX as usize => idx as i32,
        _ => -1,
    };
    std::ptr::write(out_index, result);
    STATUS_OK
}
