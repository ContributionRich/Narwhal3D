"""Thin ctypes bridge to Rust selection drag, trim drag, and click-select policy (#385).

Reuses the shared `narwhal_ui_core` library handle. Rust owns all gesture
direction/threshold/sampling/latching/modifier/grouping/routing rules; Python
keeps only ctypes marshaling and Blender host glue. Missing libraries or ABI
mismatches fail closed with an explicit RuntimeError (no Python fallback).
"""
from __future__ import annotations

import ctypes as C

from . import native_abi as A

STATUS_OK = 0
STATUS_INVALID = 1
STATUS_SHORT = 3

OP_SEL_UPDATE = 0
OP_SEL_RECT = 1
OP_SEL_END = 2

SEL_FLAG_SHIFT = 1 << 0
SEL_FLAG_CTRL = 1 << 1
SEL_FLAG_WAS_ACTIVE = 1 << 2
SEL_FLAG_IS_ALIGNING = 1 << 3
SEL_FLAG_HAS_PICK_EDGE = 1 << 4
SEL_FLAG_HAS_GRIPS_VISIBLE = 1 << 5
SEL_FLAG_PRESS_ON_OBJECT = 1 << 6
SEL_FLAG_FORCE_RECT = 1 << 7

OUTCOME_NONE = 0
OUTCOME_ALIGN_CLICK = 1
OUTCOME_ALIGN_REJECT_BATCH = 2
OUTCOME_CLICK_OBJECT = 3
OUTCOME_CLICK_EDGE = 4
OUTCOME_DRAG_CONTROL_POINTS = 5
OUTCOME_DRAG_OBJECTS = 6

OP_TRIM_PLAN = 0
OP_TRIM_STEP_HIT = 1
OP_TRIM_RECT = 2

TRIM_FLAG_ACTIVE = 1 << 0
TRIM_FLAG_LATCHED = 1 << 1
TRIM_FLAG_HAS_HIT = 1 << 2

OP_POLICY_MODIFIER_ACTION = 0
OP_POLICY_AT_SELECTION_STEP = 1
OP_POLICY_TRIM_COMMAND = 2
OP_POLICY_SHIFT_LENGTH_GATE = 3
OP_POLICY_SHIFT_LENGTH_HIT = 4
OP_POLICY_CTRL_SHIFT_GROUP_CLICK = 5
OP_POLICY_OPEN_CHOICES_ROUTE = 6

POLICY_FLAG_SHIFT = 1 << 0
POLICY_FLAG_CTRL = 1 << 1
POLICY_FLAG_HAS_SUBCRV_STAGE = 1 << 2
POLICY_FLAG_SUBCRV_IS_CURVE = 1 << 3
POLICY_FLAG_STEP_IS_SELECTION = 1 << 4
POLICY_FLAG_HAS_PENDING_OPTION = 1 << 5
POLICY_FLAG_IS_TRIM_CMD = 1 << 6
POLICY_FLAG_HAS_ACTIVE_CMD = 1 << 7
POLICY_FLAG_IS_LENGTH_CMD = 1 << 8
POLICY_FLAG_HAS_SELECTED_OBJECTS = 1 << 9
POLICY_FLAG_OWNER_IS_SELECTED = 1 << 10
POLICY_FLAG_CMD_STEP_IS_OBJECTS = 1 << 11

ROUTE_NOOP = 0
ROUTE_DIRECT_CHOOSE_FIRST = 1
ROUTE_DIRECT_CLEAR_OR_MODIFIER = 2
ROUTE_OPEN_MENU = 3

_DRAG_MODES = ("window", "crossing")
_ACTIONS = ("replace", "add", "remove")
_PICK_MODES = {"object": 0, "edge": 1, "part": 2}
_SUBOBJ_KINDS = {None: 0, "Edge": 1, "Segment": 2}


_ns = globals()
SelectionDragInput = A.struct("SelectionDragInput", "start_x start_y now_x now_y:f64 op flags:u32", _ns)
SelectionDragOutput = A.struct(
    "SelectionDragOutput", "min_x min_y max_x max_y:f64 is_click active has_rect drag_mode action "
    "outcome:u32", _ns)
TrimDragInput = A.struct(
    "TrimDragInput", "start_x start_y last_x last_y now_x now_y sample_px:f64 op flags:u32", _ns)
TrimSamplePoint = A.struct("TrimSamplePoint", "rx ry:f64", _ns)
TrimDragOutput = A.struct(
    "TrimDragOutput", "min_x min_y max_x max_y:f64 sample_count:u64 active next_latched should_feed "
    "has_rect drag_mode reserved:u32", _ns)
ClickPolicyInput = A.struct(
    "ClickPolicyInput", "region_x region_y rx ry:f64 op flags:u32 step_index:i32 steps_len mode "
    "subobject_kind count_a count_b:u32", _ns)
ClickPolicyOutput = A.struct(
    "ClickPolicyOutput", "anchor_x anchor_y:f64 allowed action clear_subobjects fallback_to_object "
    "route reserved:u32", _ns)
GroupedCandidateOut = A.struct("GroupedCandidateOut", "target_slot is_primary group_size:u32", _ns)

library = A.Binding(
    RuntimeError, A.ui_core,
    {
        "narwhal_ui_selection_drag_eval_v1": "u32: *SelectionDragInput *SelectionDragOutput",
        "narwhal_ui_trim_drag_plan_v1": "u32: *TrimDragInput *TrimSamplePoint usize *TrimDragOutput",
        "narwhal_ui_click_policy_v1": "u32: *ClickPolicyInput *ClickPolicyOutput",
        "narwhal_ui_group_candidates_v1": "u32: *u32 *u32 usize *GroupedCandidateOut usize *usize",
        "narwhal_ui_trim_excluded_v1": "u32: ptr usize *u32 *u32 usize *i32",
    },
    abi=(("narwhal_ui_selection_gesture_abi", 1),), ns=_ns,
    missing="native selection gesture ABI 1 unavailable: {exc}",
    mismatch="native selection gesture ABI 1 unavailable: selection gesture ABI mismatch",
)


def _drag(what, *fields):
    out = SelectionDragOutput()
    inp = SelectionDragInput(*fields)
    status = library().narwhal_ui_selection_drag_eval_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_selection_drag_eval_v1({what}) failed: status={status}")
    return out


def _trim(what, *fields):
    out = TrimDragOutput()
    inp = TrimDragInput(*fields)
    status = library().narwhal_ui_trim_drag_plan_v1(C.byref(inp), None, 0, C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_trim_drag_plan_v1({what}) failed: status={status}")
    return out


def _policy(what, op, flags, step_index=0, steps_len=0, mode=0, kind=0, count_a=0, count_b=0,
            region=(0.0, 0.0, 0.0, 0.0)):
    out = ClickPolicyOutput()
    inp = ClickPolicyInput(*region, op, flags, step_index, steps_len, mode, kind, count_a, count_b)
    status = library().narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1({what}) failed: status={status}")
    return out


def _flags(*pairs):
    return sum(flag for flag, on in pairs if on)


def selection_drag_update(start_x, start_y, now_x, now_y, shift=False, ctrl=False,
                          press_on_object=False, force_rect=False):
    flags = _flags((SEL_FLAG_SHIFT, shift), (SEL_FLAG_CTRL, ctrl),
                   (SEL_FLAG_PRESS_ON_OBJECT, press_on_object), (SEL_FLAG_FORCE_RECT, force_rect))
    out = _drag("update", float(start_x), float(start_y), float(now_x), float(now_y),
                OP_SEL_UPDATE, flags)
    return bool(out.active)


def selection_drag_rect(start_x, start_y, now_x, now_y, active):
    out = _drag("rect", float(start_x), float(start_y), float(now_x), float(now_y),
                OP_SEL_RECT, SEL_FLAG_WAS_ACTIVE if active else 0)
    if not out.has_rect:
        return None
    return ((out.min_x, out.min_y, out.max_x, out.max_y), _DRAG_MODES[out.drag_mode])


def selection_drag_end(
    start_x, start_y, now_x, now_y,
    *, shift=False, ctrl=False, was_active=False,
    is_aligning=False, has_pick_edge=False, has_grips_visible=False,
    press_on_object=False, force_rect=False,
):
    flags = _flags(
        (SEL_FLAG_SHIFT, shift), (SEL_FLAG_CTRL, ctrl), (SEL_FLAG_WAS_ACTIVE, was_active),
        (SEL_FLAG_IS_ALIGNING, is_aligning), (SEL_FLAG_HAS_PICK_EDGE, has_pick_edge),
        (SEL_FLAG_HAS_GRIPS_VISIBLE, has_grips_visible),
        (SEL_FLAG_PRESS_ON_OBJECT, press_on_object), (SEL_FLAG_FORCE_RECT, force_rect),
    )
    out = _drag("end", float(start_x), float(start_y), float(now_x), float(now_y), OP_SEL_END, flags)
    return (
        int(out.outcome),
        _DRAG_MODES[out.drag_mode],
        (out.min_x, out.min_y, out.max_x, out.max_y),
        _ACTIONS[out.action],
    )


def trim_drag_rect(start_x, start_y, last_x, last_y, active):
    out = _trim("rect", float(start_x), float(start_y), float(last_x), float(last_y), 0.0, 0.0, 1.0,
                OP_TRIM_RECT, TRIM_FLAG_ACTIVE if active else 0)
    if not out.has_rect:
        return None
    return ((out.min_x, out.min_y, out.max_x, out.max_y), _DRAG_MODES[out.drag_mode])


def trim_drag_plan(start_x, start_y, last_x, last_y, now_x, now_y, sample_px, active):
    lib = library()
    inp = TrimDragInput(
        float(start_x), float(start_y), float(last_x), float(last_y),
        float(now_x), float(now_y), float(sample_px),
        OP_TRIM_PLAN, TRIM_FLAG_ACTIVE if active else 0,
    )
    out = TrimDragOutput()
    status = lib.narwhal_ui_trim_drag_plan_v1(C.byref(inp), None, 0, C.byref(out))
    if status == STATUS_OK and out.sample_count == 0:
        return (bool(out.active), [])
    if status != STATUS_SHORT:
        raise RuntimeError(f"narwhal_ui_trim_drag_plan_v1(size) failed: status={status}")
    count = int(out.sample_count)
    buf = (TrimSamplePoint * count)()
    status = lib.narwhal_ui_trim_drag_plan_v1(C.byref(inp), buf, count, C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_trim_drag_plan_v1(fill) failed: status={status}")
    return (bool(out.active), [(buf[i].rx, buf[i].ry) for i in range(count)])


def trim_drag_step_hit(latched, has_hit):
    flags = _flags((TRIM_FLAG_LATCHED, latched), (TRIM_FLAG_HAS_HIT, has_hit))
    out = _trim("step", 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, OP_TRIM_STEP_HIT, flags)
    return (bool(out.next_latched), bool(out.should_feed))


def trim_drag_command(is_trim_cmd, step_index):
    flags = POLICY_FLAG_IS_TRIM_CMD if is_trim_cmd else 0
    return bool(_policy("trim_cmd", OP_POLICY_TRIM_COMMAND, flags, int(step_index)).allowed)


def trim_drag_excluded(cutters):
    lib = library()
    names = [n for n in (cutters or ()) if isinstance(n, str)]
    if not names:
        return frozenset()
    arena = bytearray()
    offs = (C.c_uint32 * len(names))()
    lens = (C.c_uint32 * len(names))()
    for i, name in enumerate(names):
        b = name.encode("utf-8")
        offs[i] = len(arena)
        lens[i] = len(b)
        arena.extend(b)
    buf = (C.c_uint8 * len(arena)).from_buffer(arena) if arena else None
    out_idx = C.c_int32(-1)
    status = lib.narwhal_ui_trim_excluded_v1(buf, len(arena), offs, lens, len(names), C.byref(out_idx))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_trim_excluded_v1 failed: status={status}")
    if out_idx.value < 0:
        return frozenset()
    return frozenset((names[out_idx.value],))


def modifier_action(shift=False, ctrl=False):
    flags = _flags((POLICY_FLAG_SHIFT, shift), (POLICY_FLAG_CTRL, ctrl))
    out = _policy("modifier", OP_POLICY_MODIFIER_ACTION, flags)
    return (_ACTIONS[out.action], bool(out.clear_subobjects))


def at_selection_step(has_subcrv_stage, subcrv_is_curve, step_index, steps_len,
                      step_kind_is_selection, has_pending_option):
    flags = _flags(
        (POLICY_FLAG_HAS_SUBCRV_STAGE, has_subcrv_stage), (POLICY_FLAG_SUBCRV_IS_CURVE, subcrv_is_curve),
        (POLICY_FLAG_STEP_IS_SELECTION, step_kind_is_selection),
        (POLICY_FLAG_HAS_PENDING_OPTION, has_pending_option),
    )
    out = _policy("at_step", OP_POLICY_AT_SELECTION_STEP, flags, int(step_index), int(steps_len))
    return bool(out.allowed)


def shift_length_gate(shift, ctrl, has_active_cmd, is_length_cmd, has_selected_objects):
    flags = _flags(
        (POLICY_FLAG_SHIFT, shift), (POLICY_FLAG_CTRL, ctrl), (POLICY_FLAG_HAS_ACTIVE_CMD, has_active_cmd),
        (POLICY_FLAG_IS_LENGTH_CMD, is_length_cmd),
        (POLICY_FLAG_HAS_SELECTED_OBJECTS, has_selected_objects),
    )
    return bool(_policy("shift_gate", OP_POLICY_SHIFT_LENGTH_GATE, flags).allowed)


def shift_length_accept(is_length_cmd, subobj_kind, owner_is_selected, owner_group_size):
    flags = _flags((POLICY_FLAG_IS_LENGTH_CMD, is_length_cmd),
                   (POLICY_FLAG_OWNER_IS_SELECTED, owner_is_selected))
    out = _policy("shift_hit", OP_POLICY_SHIFT_LENGTH_HIT, flags,
                  kind=_SUBOBJ_KINDS.get(subobj_kind, 3), count_a=int(owner_group_size))
    return bool(out.allowed)


def ctrl_shift_group_member_applies(unique_name_count, group_size):
    out = _policy("ctrl_shift", OP_POLICY_CTRL_SHIFT_GROUP_CLICK, 0,
                  count_a=int(unique_name_count), count_b=int(group_size))
    return bool(out.allowed)


def open_choices_route(mode, candidate_count, shift, ctrl, cmd_step_is_objects,
                       has_pending_option, region_x, region_y, rx, ry):
    flags = _flags(
        (POLICY_FLAG_SHIFT, shift), (POLICY_FLAG_CTRL, ctrl),
        (POLICY_FLAG_CMD_STEP_IS_OBJECTS, cmd_step_is_objects),
        (POLICY_FLAG_HAS_PENDING_OPTION, has_pending_option),
    )
    mode_code = _PICK_MODES[mode]
    out = _policy("choices", OP_POLICY_OPEN_CHOICES_ROUTE, flags, mode=mode_code,
                  count_a=int(candidate_count),
                  region=(float(region_x), float(region_y), float(rx), float(ry)))
    return (bool(out.fallback_to_object), int(out.route), (out.anchor_x, out.anchor_y))


def group_candidates(group_keys, group_sizes):
    lib = library()
    n = len(group_keys)
    if n == 0:
        return []
    keys = (C.c_uint32 * n)(*group_keys)
    sizes = (C.c_uint32 * n)(*group_sizes)
    out_entries = (GroupedCandidateOut * n)()
    out_count = C.c_size_t(0)
    status = lib.narwhal_ui_group_candidates_v1(keys, sizes, n, out_entries, n, C.byref(out_count))
    if status != STATUS_OK or out_count.value != n:
        raise RuntimeError(f"narwhal_ui_group_candidates_v1 failed: status={status}")
    return [(int(e.target_slot), bool(e.is_primary), int(e.group_size)) for e in out_entries]
