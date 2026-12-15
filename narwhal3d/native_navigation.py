"""Required Rust viewport navigation and view-math bridge (#367).

Reuses the shared `narwhal_ui_core` library handle. Rust owns the RMB/MMB/scroll
mapping tables, RMB drag/delay decisions, keymap competitor checks, MMB refusal
messages, quaternion label matching, clip-range/hysteresis math, orthographic
projection / 1:1 zoom math, pixels-per-unit conversion, and scene-extent AABB
reduction. Python owns only ctypes FFI and argument coercion; missing libraries
or ABI mismatches fail closed with no Python fallback.
"""
from __future__ import annotations

import ctypes as C
from functools import lru_cache
import importlib.util
import json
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
STATUS_SHORT = 3

MOD_CTRL = 1 << 0
MOD_SHIFT = 1 << 1
MOD_ALT = 1 << 2

NAV_OP_RMB_ACTION = 0
NAV_OP_MMB_ACTION = 1
NAV_OP_SCROLL_ACTION = 2
NAV_OP_ACTION_INFO = 3

RMB_STEP_MOVE = 0
RMB_STEP_RELEASE = 1
RMB_STEP_VALIDATE_DELAY = 2

RMB_FLAG_DEFAULT_THRESHOLD = 1 << 0
RMB_FLAG_DEFAULT_DELAY = 1 << 1

VIEW_OP_QUAT_CLOSE = 0
VIEW_OP_QUAT_TO_LABEL = 1
VIEW_OP_CLIP_RANGE = 2
VIEW_OP_CLIP_NEEDS_UPDATE = 3
VIEW_OP_ORTHO_PIXSIZE = 4
VIEW_OP_PROJECT_ORTHO = 5
VIEW_OP_ZOOM_1TO1 = 6
VIEW_OP_PIXELS_PER_UNIT = 7

_ACTION_NAMES = (
    "rotate", "pan", "zoom", "dolly", "tilt", "lens", "rotate_camera", "none",
)
_ACTION_CODES = {name: i for i, name in enumerate(_ACTION_NAMES)}
_BLENDER_OPS = (None, "view3d.rotate", "view3d.move", "view3d.zoom", "view3d.dolly")
_MMB_MODE_CODES = {
    "Pan": 0,
    "Rotate": 1,
    "Swap pan and zoom": 2,
    "Most-recently used commands popup menu": 3,
    "Popup this Toolbar": 4,
    "Run this Macro": 5,
}
_RMB_OUTCOMES = (None, "drag", "enter", "menu")
_VIEW_LABELS = ("Perspective", "Top", "Front", "Right", "Custom")

_I64_MIN, _I64_MAX = -(1 << 63), (1 << 63) - 1


class NavActionReply(C.Structure):
    _fields_ = [
        ("action", C.c_uint32),
        ("blender_op", C.c_uint32),
        ("implemented", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class RmbStepRequest(C.Structure):
    _fields_ = [
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("delay_ms_int", C.c_int64),
        ("a", C.c_double),
        ("b", C.c_double),
        ("c", C.c_double),
        ("d", C.c_double),
        ("e", C.c_double),
        ("f", C.c_double),
    ]


class RmbStepReply(C.Structure):
    _fields_ = [
        ("outcome", C.c_uint32),
        ("valid", C.c_uint32),
        ("delay_ms_int", C.c_int64),
        ("moved_px", C.c_double),
    ]


class ViewMathRequest(C.Structure):
    _fields_ = [
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("v", C.c_double * 10),
    ]


class ViewMathReply(C.Structure):
    _fields_ = [
        ("code", C.c_uint32),
        ("flag", C.c_uint32),
        ("out0", C.c_double),
        ("out1", C.c_double),
    ]


_bound_lib: C.CDLL | None = None


def _lib() -> C.CDLL:
    global _bound_lib
    lib = _editor.library()
    if _bound_lib is lib:
        return lib
    try:
        lib.narwhal_ui_nav_abi.argtypes = []
        lib.narwhal_ui_nav_abi.restype = C.c_uint32
        if lib.narwhal_ui_nav_abi() != 1:
            raise RuntimeError("navigation ABI mismatch")
        lib.narwhal_ui_nav_map.argtypes = [
            C.c_uint32, C.c_uint32, C.c_uint32,
            C.c_void_p, C.c_size_t,
        ]
        lib.narwhal_ui_nav_map.restype = C.c_uint32
        lib.narwhal_ui_nav_rmb_step.argtypes = [
            C.c_void_p, C.c_size_t,
            C.c_void_p, C.c_size_t,
        ]
        lib.narwhal_ui_nav_rmb_step.restype = C.c_uint32
        lib.narwhal_ui_nav_is_competitor.argtypes = [
            C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.c_void_p,
        ]
        lib.narwhal_ui_nav_is_competitor.restype = C.c_uint32
        lib.narwhal_ui_nav_mmb_message.argtypes = [
            C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.c_void_p,
        ]
        lib.narwhal_ui_nav_mmb_message.restype = C.c_uint32
        lib.narwhal_ui_nav_tables.argtypes = [
            C.c_void_p, C.c_size_t, C.c_void_p,
        ]
        lib.narwhal_ui_nav_tables.restype = C.c_uint32
        lib.narwhal_ui_view_math.argtypes = [
            C.c_void_p, C.c_size_t,
            C.c_void_p, C.c_size_t,
        ]
        lib.narwhal_ui_view_math.restype = C.c_uint32
        lib.narwhal_ui_view_scene_extent.argtypes = [
            C.c_double, C.c_void_p, C.c_void_p, C.c_size_t,
            C.c_void_p, C.c_void_p,
        ]
        lib.narwhal_ui_view_scene_extent.restype = C.c_uint32
    except (OSError, AttributeError, RuntimeError) as exc:
        raise RuntimeError("required native UI navigation ABI 1 is unavailable") from exc
    _bound_lib = lib
    return lib


def _mods(ctrl: bool, shift: bool, alt: bool) -> int:
    return (MOD_CTRL if ctrl else 0) | (MOD_SHIFT if shift else 0) | (MOD_ALT if alt else 0)


def _nav_map(op: int, arg0: int, mods: int) -> NavActionReply:
    reply = NavActionReply()
    rc = _lib().narwhal_ui_nav_map(op, arg0, mods, C.byref(reply), C.sizeof(reply))
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_map failed: status {rc}")
    return reply


def blender_op(action) -> str | None:
    code = _ACTION_CODES.get(action, 7)
    return _BLENDER_OPS[_nav_map(NAV_OP_ACTION_INFO, code, 0).blender_op]


def is_implemented(action) -> bool:
    code = _ACTION_CODES.get(action, 7)
    return bool(_nav_map(NAV_OP_ACTION_INFO, code, 0).implemented)


def rmb_action(perspective: bool, ctrl: bool = False, shift: bool = False,
               alt: bool = False) -> str:
    reply = _nav_map(NAV_OP_RMB_ACTION, 1 if perspective else 0, _mods(ctrl, shift, alt))
    return _ACTION_NAMES[reply.action]


def mmb_action(mode, ctrl: bool = False, shift: bool = False, alt: bool = False) -> str:
    code = _MMB_MODE_CODES.get(mode, 0xFFFF)
    reply = _nav_map(NAV_OP_MMB_ACTION, code, _mods(ctrl, shift, alt))
    return _ACTION_NAMES[reply.action]


def scroll_action(ctrl: bool = False, shift: bool = False, alt: bool = False) -> str:
    reply = _nav_map(NAV_OP_SCROLL_ACTION, 0, _mods(ctrl, shift, alt))
    return _ACTION_NAMES[reply.action]


@lru_cache(maxsize=1)
def tables() -> dict:
    """Return the authoritative Rust-owned navigation tables and defaults."""
    lib = _lib()
    needed = C.c_size_t(0)
    rc = lib.narwhal_ui_nav_tables(None, 0, C.byref(needed))
    if rc != STATUS_SHORT or needed.value == 0:
        raise RuntimeError(f"narwhal_ui_nav_tables sizing failed: status {rc}")
    buf = C.create_string_buffer(needed.value)
    rc = lib.narwhal_ui_nav_tables(buf, needed.value, C.byref(needed))
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_tables read failed: status {rc}")
    return json.loads(buf.raw[:needed.value].decode("utf-8"))


def rmb_move_step(press_x: float, press_y: float, cur_x: float, cur_y: float,
                  prev_moved_px: float,
                  drag_threshold_px: float | None = None) -> tuple[float, bool]:
    flags = RMB_FLAG_DEFAULT_THRESHOLD if drag_threshold_px is None else 0
    req = RmbStepRequest(
        op=RMB_STEP_MOVE, flags=flags, delay_ms_int=0,
        a=float(press_x), b=float(press_y), c=float(cur_x), d=float(cur_y),
        e=float(prev_moved_px),
        f=0.0 if drag_threshold_px is None else float(drag_threshold_px),
    )
    reply = RmbStepReply()
    rc = _lib().narwhal_ui_nav_rmb_step(
        C.byref(req), C.sizeof(req), C.byref(reply), C.sizeof(reply)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_rmb_step(move) failed: status {rc}")
    return reply.moved_px, reply.outcome == 1


def rmb_release_action(held_ms: float, moved_px: float,
                       delay_ms: float | None = None,
                       drag_threshold_px: float | None = None) -> str:
    flags = (
        (RMB_FLAG_DEFAULT_DELAY if delay_ms is None else 0)
        | (RMB_FLAG_DEFAULT_THRESHOLD if drag_threshold_px is None else 0)
    )
    req = RmbStepRequest(
        op=RMB_STEP_RELEASE, flags=flags, delay_ms_int=0,
        a=float(held_ms), b=float(moved_px),
        c=0.0 if delay_ms is None else float(delay_ms),
        d=0.0 if drag_threshold_px is None else float(drag_threshold_px),
        e=0.0, f=0.0,
    )
    reply = RmbStepReply()
    rc = _lib().narwhal_ui_nav_rmb_step(
        C.byref(req), C.sizeof(req), C.byref(reply), C.sizeof(reply)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_rmb_step(release) failed: status {rc}")
    return _RMB_OUTCOMES[reply.outcome]


def validate_context_menu_delay_ms(ms) -> int | None:
    try:
        value = int(ms)
    except (TypeError, ValueError):
        return None
    if not (_I64_MIN <= value <= _I64_MAX):
        return None
    req = RmbStepRequest(op=RMB_STEP_VALIDATE_DELAY, flags=0, delay_ms_int=value)
    reply = RmbStepReply()
    rc = _lib().narwhal_ui_nav_rmb_step(
        C.byref(req), C.sizeof(req), C.byref(reply), C.sizeof(reply)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_rmb_step(validate) failed: status {rc}")
    return int(reply.delay_ms_int) if reply.valid else None


def is_rmb_competitor(keymap_name: str, idname: str) -> bool:
    km_b = str(keymap_name).encode("utf-8")
    id_b = str(idname).encode("utf-8")
    km_buf = C.create_string_buffer(km_b) if km_b else None
    id_buf = C.create_string_buffer(id_b) if id_b else None
    out = C.c_uint32(0)
    rc = _lib().narwhal_ui_nav_is_competitor(
        km_buf, len(km_b), id_buf, len(id_b), C.byref(out)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_is_competitor failed: status {rc}")
    return bool(out.value)


def mmb_message(mode) -> str | None:
    lib = _lib()
    if not isinstance(mode, str):
        return f"{mode!r} is not a supported middle-mouse-button mode"
    mode_b = mode.encode("utf-8")
    mode_buf = C.create_string_buffer(mode_b) if mode_b else None
    needed = C.c_size_t(0)
    rc = lib.narwhal_ui_nav_mmb_message(mode_buf, len(mode_b), None, 0, C.byref(needed))
    if rc == STATUS_OK and needed.value == 0:
        return None
    if rc != STATUS_SHORT or needed.value == 0:
        raise RuntimeError(f"narwhal_ui_nav_mmb_message sizing failed: status {rc}")
    out_buf = C.create_string_buffer(needed.value)
    rc = lib.narwhal_ui_nav_mmb_message(
        mode_buf, len(mode_b), out_buf, needed.value, C.byref(needed)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_nav_mmb_message read failed: status {rc}")
    return out_buf.raw[:needed.value].decode("utf-8")


def _view_math(op: int, flags: int, values: tuple[float, ...]) -> ViewMathReply:
    arr = (C.c_double * 10)(*values)
    req = ViewMathRequest(op=op, flags=flags, v=arr)
    reply = ViewMathReply()
    rc = _lib().narwhal_ui_view_math(
        C.byref(req), C.sizeof(req), C.byref(reply), C.sizeof(reply)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_view_math({op}) failed: status {rc}")
    return reply


def quat_close(a, b, tol: float = 1e-3) -> bool:
    qa = [float(c) for c in a]
    qb = [float(c) for c in b]
    if len(qa) != 4 or len(qb) != 4:
        return False
    reply = _view_math(VIEW_OP_QUAT_CLOSE, 0, (*qa, *qb, float(tol)))
    return bool(reply.flag)


def quat_to_label(view_rotation, view_perspective, tol: float = 1e-3) -> str:
    q = [float(c) for c in view_rotation]
    if len(q) != 4:
        return "Perspective" if view_perspective == "PERSP" else "Custom"
    is_persp = 1 if view_perspective == "PERSP" else 0
    reply = _view_math(VIEW_OP_QUAT_TO_LABEL, is_persp, (*q, float(tol)))
    return _VIEW_LABELS[reply.code]


def clip_range_for(view_distance, view_location, scene_radius,
                   scene_center=(0.0, 0.0, 0.0)) -> tuple[float, float]:
    reply = _view_math(
        VIEW_OP_CLIP_RANGE, 0,
        (
            float(view_distance),
            float(view_location[0]), float(view_location[1]), float(view_location[2]),
            float(scene_radius),
            float(scene_center[0]), float(scene_center[1]), float(scene_center[2]),
        ),
    )
    return reply.out0, reply.out1


def clip_range_needs_update(want_start: float, want_end: float,
                            have_start: float, have_end: float) -> bool:
    reply = _view_math(
        VIEW_OP_CLIP_NEEDS_UPDATE, 0,
        (float(want_start), float(want_end), float(have_start), float(have_end)),
    )
    return bool(reply.flag)


def ortho_pixsize(region_w, region_h, view_distance, lens_mm, sensor_size_mm) -> float:
    try:
        vals = (
            float(region_w), float(region_h), float(view_distance),
            float(lens_mm), float(sensor_size_mm),
        )
    except (TypeError, ValueError, OverflowError):
        return 0.0
    return _view_math(VIEW_OP_ORTHO_PIXSIZE, 0, vals).out0


def project_ortho_point(x, y, z, region_w, region_h, view_distance,
                        lens_mm, sensor_size_mm) -> tuple[float, float]:
    try:
        vals = (
            float(x), float(y), float(z),
            float(region_w), float(region_h), float(view_distance),
            float(lens_mm), float(sensor_size_mm),
        )
    except (TypeError, ValueError, OverflowError):
        return 0.0, 0.0
    reply = _view_math(VIEW_OP_PROJECT_ORTHO, 0, vals)
    return reply.out0, reply.out1


def zoom_1to1_distance(region_w, region_h, unit_scale_to_mm, dpi, lens_mm,
                       sensor_size_mm, *, strict: bool = False) -> float:
    try:
        vals = (
            float(region_w), float(region_h), float(unit_scale_to_mm),
            float(dpi), float(lens_mm), float(sensor_size_mm),
        )
    except (TypeError, ValueError, OverflowError):
        if strict:
            raise ValueError(
                "Zoom 1to1 needs finite positive dimensions, scale, DPI and lens "
                "with a representable distance"
            )
        return 31.494
    reply = _view_math(VIEW_OP_ZOOM_1TO1, 0, vals)
    if not reply.flag and strict:
        raise ValueError(
            "Zoom 1to1 needs finite positive dimensions, scale, DPI and lens "
            "with a representable distance"
        )
    return reply.out0


def pixels_per_unit_from_points(a, b, span: float) -> float | None:
    try:
        vals = (
            float(a[0]), float(a[1]), float(a[2]),
            float(b[0]), float(b[1]), float(b[2]),
            float(span),
        )
    except (TypeError, ValueError, OverflowError):
        return None
    reply = _view_math(VIEW_OP_PIXELS_PER_UNIT, 0, vals)
    return reply.out0 if reply.flag else None


def scene_extent_from_boxes(grid_extent: float, mins_flat, maxs_flat) -> tuple[tuple[float, float, float], float]:
    n_coords = len(mins_flat)
    if n_coords != len(maxs_flat) or n_coords % 3 != 0:
        raise ValueError("mins_flat and maxs_flat must have equal lengths divisible by 3")
    box_count = n_coords // 3
    mins_arr = (C.c_double * n_coords)(*mins_flat) if box_count else None
    maxs_arr = (C.c_double * n_coords)(*maxs_flat) if box_count else None
    out_center = (C.c_double * 3)()
    out_radius = C.c_double(0.0)
    rc = _lib().narwhal_ui_view_scene_extent(
        float(grid_extent), mins_arr, maxs_arr, box_count, out_center, C.byref(out_radius)
    )
    if rc != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_view_scene_extent failed: status {rc}")
    return (out_center[0], out_center[1], out_center[2]), out_radius.value
