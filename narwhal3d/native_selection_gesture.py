"""Thin ctypes bridge to Rust selection drag, trim drag, and click-select policy (#385).

Reuses the shared `narwhal_ui_core` library handle. Rust owns all gesture
direction/threshold/sampling/latching/modifier/grouping/routing rules; Python
keeps only ctypes marshaling and Blender host glue. Missing libraries or ABI
mismatches fail closed with an explicit RuntimeError (no Python fallback).
"""
from __future__ import annotations

import ctypes as C
import importlib.util
from pathlib import Path
import sys

if __package__:
    from . import native_textfield as _editor
else:
    _name = "_narwhal_native_textfield"
    if _name not in sys.modules:
        _spec = importlib.util.spec_from_file_location(
            _name, Path(__file__).with_name("native_textfield.py")
        )
        _mod = importlib.util.module_from_spec(_spec)
        sys.modules[_name] = _mod
        _spec.loader.exec_module(_mod)
    _editor = sys.modules[_name]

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


class SelectionDragInput(C.Structure):
    _fields_ = [
        ("start_x", C.c_double),
        ("start_y", C.c_double),
        ("now_x", C.c_double),
        ("now_y", C.c_double),
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
    ]


class SelectionDragOutput(C.Structure):
    _fields_ = [
        ("min_x", C.c_double),
        ("min_y", C.c_double),
        ("max_x", C.c_double),
        ("max_y", C.c_double),
        ("is_click", C.c_uint32),
        ("active", C.c_uint32),
        ("has_rect", C.c_uint32),
        ("drag_mode", C.c_uint32),
        ("action", C.c_uint32),
        ("outcome", C.c_uint32),
    ]


class TrimDragInput(C.Structure):
    _fields_ = [
        ("start_x", C.c_double),
        ("start_y", C.c_double),
        ("last_x", C.c_double),
        ("last_y", C.c_double),
        ("now_x", C.c_double),
        ("now_y", C.c_double),
        ("sample_px", C.c_double),
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
    ]


class TrimSamplePoint(C.Structure):
    _fields_ = [("rx", C.c_double), ("ry", C.c_double)]


class TrimDragOutput(C.Structure):
    _fields_ = [
        ("min_x", C.c_double),
        ("min_y", C.c_double),
        ("max_x", C.c_double),
        ("max_y", C.c_double),
        ("sample_count", C.c_uint64),
        ("active", C.c_uint32),
        ("next_latched", C.c_uint32),
        ("should_feed", C.c_uint32),
        ("has_rect", C.c_uint32),
        ("drag_mode", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class ClickPolicyInput(C.Structure):
    _fields_ = [
        ("region_x", C.c_double),
        ("region_y", C.c_double),
        ("rx", C.c_double),
        ("ry", C.c_double),
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("step_index", C.c_int32),
        ("steps_len", C.c_uint32),
        ("mode", C.c_uint32),
        ("subobject_kind", C.c_uint32),
        ("count_a", C.c_uint32),
        ("count_b", C.c_uint32),
    ]


class ClickPolicyOutput(C.Structure):
    _fields_ = [
        ("anchor_x", C.c_double),
        ("anchor_y", C.c_double),
        ("allowed", C.c_uint32),
        ("action", C.c_uint32),
        ("clear_subobjects", C.c_uint32),
        ("fallback_to_object", C.c_uint32),
        ("route", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class GroupedCandidateOut(C.Structure):
    _fields_ = [
        ("target_slot", C.c_uint32),
        ("is_primary", C.c_uint32),
        ("group_size", C.c_uint32),
    ]


_bound = None


def library():
    """Return the bound `narwhal_ui_core` library or raise RuntimeError."""
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("selection gesture policy requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_selection_gesture_abi.argtypes = []
        lib.narwhal_ui_selection_gesture_abi.restype = C.c_uint32
        if lib.narwhal_ui_selection_gesture_abi() != 1:
            raise RuntimeError("selection gesture ABI mismatch")
        lib.narwhal_ui_selection_drag_eval_v1.argtypes = [
            C.POINTER(SelectionDragInput),
            C.POINTER(SelectionDragOutput),
        ]
        lib.narwhal_ui_selection_drag_eval_v1.restype = C.c_uint32
        lib.narwhal_ui_trim_drag_plan_v1.argtypes = [
            C.POINTER(TrimDragInput),
            C.POINTER(TrimSamplePoint),
            C.c_size_t,
            C.POINTER(TrimDragOutput),
        ]
        lib.narwhal_ui_trim_drag_plan_v1.restype = C.c_uint32
        lib.narwhal_ui_click_policy_v1.argtypes = [
            C.POINTER(ClickPolicyInput),
            C.POINTER(ClickPolicyOutput),
        ]
        lib.narwhal_ui_click_policy_v1.restype = C.c_uint32
        lib.narwhal_ui_group_candidates_v1.argtypes = [
            C.POINTER(C.c_uint32),
            C.POINTER(C.c_uint32),
            C.c_size_t,
            C.POINTER(GroupedCandidateOut),
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_group_candidates_v1.restype = C.c_uint32
        lib.narwhal_ui_trim_excluded_v1.argtypes = [
            C.c_void_p,
            C.c_size_t,
            C.POINTER(C.c_uint32),
            C.POINTER(C.c_uint32),
            C.c_size_t,
            C.POINTER(C.c_int32),
        ]
        lib.narwhal_ui_trim_excluded_v1.restype = C.c_uint32
    except (AttributeError, OSError, RuntimeError) as exc:
        raise RuntimeError(f"native selection gesture ABI 1 unavailable: {exc}") from exc
    _bound = lib
    return lib


def selection_drag_update(start_x, start_y, now_x, now_y, shift=False, ctrl=False):
    lib = library()
    flags = (SEL_FLAG_SHIFT if shift else 0) | (SEL_FLAG_CTRL if ctrl else 0)
    inp = SelectionDragInput(float(start_x), float(start_y), float(now_x), float(now_y), OP_SEL_UPDATE, flags)
    out = SelectionDragOutput()
    status = lib.narwhal_ui_selection_drag_eval_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_selection_drag_eval_v1(update) failed: status={status}")
    return bool(out.active)


def selection_drag_rect(start_x, start_y, now_x, now_y, active):
    lib = library()
    inp = SelectionDragInput(
        float(start_x), float(start_y), float(now_x), float(now_y),
        OP_SEL_RECT, SEL_FLAG_WAS_ACTIVE if active else 0,
    )
    out = SelectionDragOutput()
    status = lib.narwhal_ui_selection_drag_eval_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_selection_drag_eval_v1(rect) failed: status={status}")
    if not out.has_rect:
        return None
    return ((out.min_x, out.min_y, out.max_x, out.max_y), _DRAG_MODES[out.drag_mode])


def selection_drag_end(
    start_x, start_y, now_x, now_y,
    *, shift=False, ctrl=False, was_active=False,
    is_aligning=False, has_pick_edge=False, has_grips_visible=False,
):
    lib = library()
    flags = (
        (SEL_FLAG_SHIFT if shift else 0)
        | (SEL_FLAG_CTRL if ctrl else 0)
        | (SEL_FLAG_WAS_ACTIVE if was_active else 0)
        | (SEL_FLAG_IS_ALIGNING if is_aligning else 0)
        | (SEL_FLAG_HAS_PICK_EDGE if has_pick_edge else 0)
        | (SEL_FLAG_HAS_GRIPS_VISIBLE if has_grips_visible else 0)
    )
    inp = SelectionDragInput(float(start_x), float(start_y), float(now_x), float(now_y), OP_SEL_END, flags)
    out = SelectionDragOutput()
    status = lib.narwhal_ui_selection_drag_eval_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_selection_drag_eval_v1(end) failed: status={status}")
    return (
        int(out.outcome),
        _DRAG_MODES[out.drag_mode],
        (out.min_x, out.min_y, out.max_x, out.max_y),
        _ACTIONS[out.action],
    )


def trim_drag_rect(start_x, start_y, last_x, last_y, active):
    lib = library()
    inp = TrimDragInput(
        float(start_x), float(start_y), float(last_x), float(last_y), 0.0, 0.0, 1.0,
        OP_TRIM_RECT, TRIM_FLAG_ACTIVE if active else 0,
    )
    out = TrimDragOutput()
    status = lib.narwhal_ui_trim_drag_plan_v1(C.byref(inp), None, 0, C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_trim_drag_plan_v1(rect) failed: status={status}")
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
    lib = library()
    flags = (TRIM_FLAG_LATCHED if latched else 0) | (TRIM_FLAG_HAS_HIT if has_hit else 0)
    inp = TrimDragInput(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, OP_TRIM_STEP_HIT, flags)
    out = TrimDragOutput()
    status = lib.narwhal_ui_trim_drag_plan_v1(C.byref(inp), None, 0, C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_trim_drag_plan_v1(step) failed: status={status}")
    return (bool(out.next_latched), bool(out.should_feed))


def trim_drag_command(is_trim_cmd, step_index):
    lib = library()
    inp = ClickPolicyInput(
        0.0, 0.0, 0.0, 0.0, OP_POLICY_TRIM_COMMAND,
        POLICY_FLAG_IS_TRIM_CMD if is_trim_cmd else 0,
        int(step_index), 0, 0, 0, 0, 0,
    )
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(trim_cmd) failed: status={status}")
    return bool(out.allowed)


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
    lib = library()
    flags = (POLICY_FLAG_SHIFT if shift else 0) | (POLICY_FLAG_CTRL if ctrl else 0)
    inp = ClickPolicyInput(0.0, 0.0, 0.0, 0.0, OP_POLICY_MODIFIER_ACTION, flags, 0, 0, 0, 0, 0, 0)
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(modifier) failed: status={status}")
    return (_ACTIONS[out.action], bool(out.clear_subobjects))


def at_selection_step(has_subcrv_stage, subcrv_is_curve, step_index, steps_len,
                      step_kind_is_selection, has_pending_option):
    lib = library()
    flags = (
        (POLICY_FLAG_HAS_SUBCRV_STAGE if has_subcrv_stage else 0)
        | (POLICY_FLAG_SUBCRV_IS_CURVE if subcrv_is_curve else 0)
        | (POLICY_FLAG_STEP_IS_SELECTION if step_kind_is_selection else 0)
        | (POLICY_FLAG_HAS_PENDING_OPTION if has_pending_option else 0)
    )
    inp = ClickPolicyInput(
        0.0, 0.0, 0.0, 0.0, OP_POLICY_AT_SELECTION_STEP, flags,
        int(step_index), int(steps_len), 0, 0, 0, 0,
    )
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(at_step) failed: status={status}")
    return bool(out.allowed)


def shift_length_gate(shift, ctrl, has_active_cmd, is_length_cmd, has_selected_objects):
    lib = library()
    flags = (
        (POLICY_FLAG_SHIFT if shift else 0)
        | (POLICY_FLAG_CTRL if ctrl else 0)
        | (POLICY_FLAG_HAS_ACTIVE_CMD if has_active_cmd else 0)
        | (POLICY_FLAG_IS_LENGTH_CMD if is_length_cmd else 0)
        | (POLICY_FLAG_HAS_SELECTED_OBJECTS if has_selected_objects else 0)
    )
    inp = ClickPolicyInput(0.0, 0.0, 0.0, 0.0, OP_POLICY_SHIFT_LENGTH_GATE, flags, 0, 0, 0, 0, 0, 0)
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(shift_gate) failed: status={status}")
    return bool(out.allowed)


def shift_length_accept(is_length_cmd, subobj_kind, owner_is_selected, owner_group_size):
    lib = library()
    flags = (
        (POLICY_FLAG_IS_LENGTH_CMD if is_length_cmd else 0)
        | (POLICY_FLAG_OWNER_IS_SELECTED if owner_is_selected else 0)
    )
    kind_code = _SUBOBJ_KINDS.get(subobj_kind, 3)
    inp = ClickPolicyInput(
        0.0, 0.0, 0.0, 0.0, OP_POLICY_SHIFT_LENGTH_HIT, flags,
        0, 0, 0, kind_code, int(owner_group_size), 0,
    )
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(shift_hit) failed: status={status}")
    return bool(out.allowed)


def ctrl_shift_group_member_applies(unique_name_count, group_size):
    lib = library()
    inp = ClickPolicyInput(
        0.0, 0.0, 0.0, 0.0, OP_POLICY_CTRL_SHIFT_GROUP_CLICK, 0,
        0, 0, 0, 0, int(unique_name_count), int(group_size),
    )
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(ctrl_shift) failed: status={status}")
    return bool(out.allowed)


def open_choices_route(mode, candidate_count, shift, ctrl, cmd_step_is_objects,
                       has_pending_option, region_x, region_y, rx, ry):
    lib = library()
    flags = (
        (POLICY_FLAG_SHIFT if shift else 0)
        | (POLICY_FLAG_CTRL if ctrl else 0)
        | (POLICY_FLAG_CMD_STEP_IS_OBJECTS if cmd_step_is_objects else 0)
        | (POLICY_FLAG_HAS_PENDING_OPTION if has_pending_option else 0)
    )
    mode_code = _PICK_MODES[mode]
    inp = ClickPolicyInput(
        float(region_x), float(region_y), float(rx), float(ry),
        OP_POLICY_OPEN_CHOICES_ROUTE, flags, 0, 0, mode_code, 0, int(candidate_count), 0,
    )
    out = ClickPolicyOutput()
    status = lib.narwhal_ui_click_policy_v1(C.byref(inp), C.byref(out))
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_click_policy_v1(choices) failed: status={status}")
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
