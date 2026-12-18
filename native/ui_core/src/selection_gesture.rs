//! Selection drag gesture, trim drag, and click-select policy (#385).
//!
//! Pure, deterministic policy and state-transition engine replacing the Python
//! selection gesture and click-select rules in `narwhal3d/ui.py`.
//!
//! Gesture rules:
//! - Left-to-right drag (`dx >= 0`, including vertical `dx == 0`) is Window.
//! - Right-to-left drag (`dx < 0`) is Crossing.
//! - Sub-threshold drag (`|dx| <= 3.0 && |dy| <= 3.0`) is a click.
//! - Modifiers: plain = Replace, Shift = Add, Ctrl = Remove (Ctrl wins if both).

use std::collections::HashMap;

/// Click vs drag threshold in screen pixels (OURS: 3.0 px).
pub const CLICK_TOLERANCE_PX: f64 = 3.0;

/// Selection rectangle mode determined by horizontal drag direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum DragMode {
    /// Left-to-right drag (and vertical `dx == 0`): fully enclosed objects only.
    Window = 0,
    /// Right-to-left drag: enclosed or partially enclosed objects.
    Crossing = 1,
}

/// Selection modifier action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SelectionAction {
    Replace = 0,
    Add = 1,
    Remove = 2,
}

/// Resolved end-of-gesture dispatch route for `_sel_drag_end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SelectionEndOutcome {
    None = 0,
    AlignClick = 1,
    AlignRejectBatch = 2,
    ClickObject = 3,
    ClickEdge = 4,
    DragControlPoints = 5,
    DragObjects = 6,
}

/// Sub-object hit kind used by `_shift_length_component_pick`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SubobjectKind {
    None = 0,
    Edge = 1,
    Segment = 2,
    Other = 3,
}

/// Pick mode for `_open_selection_choices`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PickMode {
    Object = 0,
    Edge = 1,
    Part = 2,
}

/// Decision route for `_open_selection_choices`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ChoicesRoute {
    NoOp = 0,
    DirectChooseFirst = 1,
    DirectClearOrModifier = 2,
    OpenMenu = 3,
}

/// Normalized rectangle `(min_x, min_y, max_x, max_y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormRect {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

/// True when press and current/release coordinates are within the click tolerance.
///
/// Without a tolerance every click registers as a zero-size drag rectangle and selects
/// nothing. 3 px is OURS: the reference documents the two interactions but not where it
/// draws the line between them.
#[inline]
pub fn is_click(x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
    (x1 - x0).abs() <= CLICK_TOLERANCE_PX && (y1 - y0).abs() <= CLICK_TOLERANCE_PX
}

/// True when a selection press resolves as a single pick, whatever the motion.
///
/// MEASURED (options/mouse.htm): Alt-drag forces a window/crossing selection "any time",
/// which "lets you start your window/crossing very near objects that would otherwise be
/// selected by a single pick". So a press ON a pickable object is a pick, not the start of
/// a rectangle. The app has no object drag yet, so motion after such a press is
/// ignored. Bug #1031: a press inside a shaded face plus a few pixels of hand
/// movement became a left-to-right Window that enclosed nothing and selected nothing.
#[inline]
pub fn press_is_pick(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    press_on_object: bool,
    force_rect: bool,
) -> bool {
    (press_on_object && !force_rect) || is_click(x0, y0, x1, y1)
}

/// Left-to-right (and vertical `dx == 0`) is Window; right-to-left (`dx < 0`) is Crossing.
///
/// MEASURED (commands/selection_commands.htm): "Drag a selection rectangle from left to
/// right to use a window selection" / "from right to left to do a crossing selection".
/// A perfectly vertical drag has no direction to read and is a Window, the stricter mode.
#[inline]
pub fn drag_mode(start_x: f64, end_x: f64) -> DragMode {
    if (end_x - start_x) < 0.0 {
        DragMode::Crossing
    } else {
        DragMode::Window
    }
}

/// Normalize two opposite corners to `(min_x, min_y, max_x, max_y)`.
#[inline]
pub fn normalise_rect(x0: f64, y0: f64, x1: f64, y1: f64) -> NormRect {
    NormRect {
        min_x: x0.min(x1),
        min_y: y0.min(y1),
        max_x: x0.max(x1),
        max_y: y0.max(y1),
    }
}

/// Modifier action: Ctrl removes (wins over Shift), Shift adds, plain replaces.
///
/// MEASURED (commands/selection_commands.htm): Shift adds, Ctrl removes. Both together is
/// not documented; Ctrl wins because removing is the more destructive reading and the
/// other guess could silently grow a selection the user was trying to shrink (OURS).
#[inline]
pub fn modifier_action(shift: bool, ctrl: bool) -> SelectionAction {
    if ctrl {
        SelectionAction::Remove
    } else if shift {
        SelectionAction::Add
    } else {
        SelectionAction::Replace
    }
}

/// Resolve the end of a selection drag gesture.
#[allow(clippy::too_many_arguments)]
pub fn resolve_selection_end(
    start_x: f64,
    start_y: f64,
    now_x: f64,
    now_y: f64,
    shift: bool,
    ctrl: bool,
    was_active: bool,
    is_aligning: bool,
    has_pick_edge: bool,
    has_grips_visible: bool,
) -> (
    bool,
    DragMode,
    NormRect,
    SelectionAction,
    SelectionEndOutcome,
) {
    let click = !was_active || is_click(start_x, start_y, now_x, now_y);
    let mode = drag_mode(start_x, now_x);
    let rect = normalise_rect(start_x, start_y, now_x, now_y);
    let action = modifier_action(shift, ctrl);
    let outcome = if is_aligning {
        if click {
            SelectionEndOutcome::AlignClick
        } else {
            SelectionEndOutcome::AlignRejectBatch
        }
    } else if click {
        if has_pick_edge {
            SelectionEndOutcome::ClickEdge
        } else {
            SelectionEndOutcome::ClickObject
        }
    } else if has_grips_visible {
        SelectionEndOutcome::DragControlPoints
    } else {
        SelectionEndOutcome::DragObjects
    };
    (click, mode, rect, action, outcome)
}

/// Plan dense stroke samples for a Trim drag-over movement.
///
/// Returns `(next_active, samples)`. If `!active` and the cursor is still
/// within click tolerance of `start`, returns `(false, empty)`.
#[allow(clippy::too_many_arguments)]
pub fn plan_trim_samples(
    start_x: f64,
    start_y: f64,
    last_x: f64,
    last_y: f64,
    now_x: f64,
    now_y: f64,
    sample_px: f64,
    active: bool,
    max_samples: usize,
) -> (bool, Vec<(f64, f64)>) {
    if !active && is_click(start_x, start_y, now_x, now_y) {
        return (false, Vec::new());
    }
    let dx = now_x - last_x;
    let dy = now_y - last_y;
    let dist = dx.hypot(dy);
    let raw_steps = (dist / sample_px).ceil();
    let steps = if !raw_steps.is_finite() || raw_steps < 1.0 {
        1usize
    } else if raw_steps >= max_samples as f64 {
        max_samples
    } else {
        raw_steps as usize
    };
    let mut out = Vec::with_capacity(steps);
    let denom = steps as f64;
    for index in 1..=steps {
        let t = (index as f64) / denom;
        out.push((last_x + dx * t, last_y + dy * t));
    }
    (true, out)
}

/// Advance the Trim drag latch state for one sample hit test.
///
/// Returns `(next_latched, should_feed)`.
#[inline]
pub fn trim_step_hit(latched: bool, has_hit: bool) -> (bool, bool) {
    if !has_hit {
        (false, false)
    } else if latched {
        (true, false)
    } else {
        (true, true)
    }
}

/// True only while Trim is waiting for curve/surface parts to remove (`step_index == 1`).
#[inline]
pub fn is_trim_drag_command(is_trim_cmd: bool, step_index: i32) -> bool {
    is_trim_cmd && step_index == 1
}

/// Find the sole cutter index to exclude during a Trim drag sweep.
///
/// A lone cutting object cannot cut itself, so when all cutter names resolve
/// to a single unique name, returns the first index of that name; otherwise `None`.
pub fn trim_drag_excluded_lone_index(cutters: &[&str]) -> Option<usize> {
    let mut sole: Option<(usize, &str)> = None;
    for (idx, &name) in cutters.iter().enumerate() {
        match sole {
            None => sole = Some((idx, name)),
            Some((_, prev)) if prev == name => {}
            Some(_) => return None,
        }
    }
    sole.map(|(idx, _)| idx)
}

/// True while the active command is waiting at an object-selection step.
#[inline]
pub fn at_selection_step(
    has_subcrv_stage: bool,
    subcrv_is_curve: bool,
    step_index: i32,
    steps_len: usize,
    step_kind_is_selection: bool,
    has_pending_option: bool,
) -> bool {
    if has_subcrv_stage {
        return subcrv_is_curve;
    }
    step_index >= 0
        && (step_index as usize) < steps_len
        && step_kind_is_selection
        && !has_pending_option
}

/// Pre-pick gate for `_shift_length_component_pick`.
#[inline]
pub fn shift_length_component_gate(
    shift: bool,
    ctrl: bool,
    has_active_cmd: bool,
    is_length_cmd: bool,
    has_selected_objects: bool,
) -> bool {
    if !shift || ctrl {
        return false;
    }
    if has_active_cmd && !is_length_cmd {
        return false;
    }
    if !is_length_cmd && !has_selected_objects {
        return false;
    }
    true
}

/// Post-pick decision for `_shift_length_component_pick`.
#[inline]
pub fn shift_length_component_accept(
    is_length_cmd: bool,
    kind: SubobjectKind,
    owner_is_selected: bool,
    owner_group_size: u32,
) -> bool {
    match kind {
        SubobjectKind::Edge => {
            if is_length_cmd {
                true
            } else {
                owner_is_selected && owner_group_size == 1
            }
        }
        SubobjectKind::Segment => is_length_cmd,
        SubobjectKind::None | SubobjectKind::Other => false,
    }
}

/// True when Ctrl+Shift-click targets exactly one grouped object (`group_size >= 2`).
#[inline]
pub fn ctrl_shift_group_member_applies(unique_name_count: u32, group_size: u32) -> bool {
    unique_name_count == 1 && group_size >= 2
}

/// Compute edge->object fallback, dispatch route, and popup anchor for `_open_selection_choices`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_choices_route(
    mode: PickMode,
    candidate_count: usize,
    shift: bool,
    ctrl: bool,
    cmd_step_is_objects: bool,
    has_pending_option: bool,
    region_x: f64,
    region_y: f64,
    rx: f64,
    ry: f64,
) -> (bool, ChoicesRoute, f64, f64) {
    let fallback_to_object = mode == PickMode::Edge
        && (candidate_count == 0 || shift || ctrl)
        && cmd_step_is_objects
        && !has_pending_option;
    let route = if candidate_count >= 2 {
        ChoicesRoute::OpenMenu
    } else if candidate_count == 1 {
        ChoicesRoute::DirectChooseFirst
    } else if mode == PickMode::Object {
        ChoicesRoute::DirectClearOrModifier
    } else {
        ChoicesRoute::NoOp
    };
    let anchor_x = region_x + rx + 8.0;
    let anchor_y = region_y + ry - 8.0;
    (fallback_to_object, route, anchor_x, anchor_y)
}

/// Collapse rule for one candidate in `grouped_pick_candidates`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupedCandidatePlan {
    pub target_slot: u32,
    pub is_primary: bool,
    pub group_size: u32,
}

/// Collapse candidates belonging to the same multi-object group into one entry,
/// preserving exact first-seen order.
pub fn group_candidates(group_keys: &[u32], group_sizes: &[u32]) -> Vec<GroupedCandidatePlan> {
    let mut out = Vec::with_capacity(group_keys.len());
    let mut positions: HashMap<u32, u32> = HashMap::new();
    let mut next_slot: u32 = 0;

    for (&key, &size) in group_keys.iter().zip(group_sizes.iter()) {
        if size <= 1 {
            out.push(GroupedCandidatePlan {
                target_slot: next_slot,
                is_primary: true,
                group_size: size,
            });
            next_slot = next_slot.saturating_add(1);
            continue;
        }
        if let Some(&slot) = positions.get(&key) {
            out.push(GroupedCandidatePlan {
                target_slot: slot,
                is_primary: false,
                group_size: size,
            });
        } else {
            let slot = next_slot;
            positions.insert(key, slot);
            out.push(GroupedCandidatePlan {
                target_slot: slot,
                is_primary: true,
                group_size: size,
            });
            next_slot = next_slot.saturating_add(1);
        }
    }
    out
}
