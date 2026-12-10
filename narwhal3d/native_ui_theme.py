"""Required Rust UI scale, DPI, colour, and theme transport (Theme ABI 1, #386).

Python is necessary only for ctypes and Blender/Python tuple/dict marshalling.
Missing or ABI-mismatched native libraries fail closed with RuntimeError.
"""
from __future__ import annotations

import ctypes as C
from functools import lru_cache
import json
import os
from pathlib import Path
import platform
import sys

_LIMIT = 8 * 1024 * 1024
_IMPORT_ENV_LIBRARY = os.environ.get("NARWHAL_UI_CORE_LIBRARY")
_IMPORT_MACHINE = platform.machine().lower()


def _library_path() -> Path:
    name = (
        "narwhal_ui_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_ui_core.dylib"
        if sys.platform == "darwin"
        else "libnarwhal_ui_core.so"
    )
    configured = os.environ.get("NARWHAL_UI_CORE_LIBRARY")
    if configured is None:
        configured = _IMPORT_ENV_LIBRARY
    if configured == "":
        raise RuntimeError("empty NARWHAL_UI_CORE_LIBRARY path")
    path = Path(configured) if configured else Path(__file__).with_name("native") / name
    if configured is None and not path.is_file():
        system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
        raw_machine = platform.machine().lower() or _IMPORT_MACHINE
        machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(raw_machine, raw_machine)
        path = (
            Path(__file__).resolve().parents[1]
            / "artifacts/ui-core"
            / (system + "-" + machine)
            / name
        )
    return path


@lru_cache(maxsize=1)
def _binding():
    path = _library_path()
    try:
        lib = C.CDLL(str(path))
        abi = lib.narwhal_ui_theme_abi
        abi.argtypes, abi.restype = [], C.c_uint32
        if abi() != 1:
            raise RuntimeError("theme ABI mismatch")
        scale_fn = lib.narwhal_ui_scale_compute
        scale_fn.argtypes = [
            C.c_uint32,
            C.c_double,
            C.c_double,
            C.c_double,
            C.c_int64,
            C.POINTER(C.c_double),
            C.POINTER(C.c_uint32),
        ]
        scale_fn.restype = C.c_uint32

        color_fn = lib.narwhal_ui_color_convert
        color_fn.argtypes = [
            C.c_uint32,
            C.c_double,
            C.c_double,
            C.c_double,
            C.c_double,
            C.POINTER(C.c_double),
            C.c_size_t,
        ]
        color_fn.restype = C.c_uint32

        query_fn = lib.narwhal_ui_theme_query
        query_fn.argtypes = [
            C.c_uint32,
            C.c_void_p,
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        query_fn.restype = C.c_uint32
    except (OSError, AttributeError, RuntimeError) as error:
        raise RuntimeError("required native UI theme ABI 1 is unavailable") from error
    return lib, scale_fn, color_fn, query_fn


def _scale_call(op: int, a: float = 0.0, b: float = 0.0, c: float = 0.0, i_arg: int = 0):
    _, scale_fn, _, _ = _binding()
    out_val = C.c_double()
    out_flag = C.c_uint32()
    status = scale_fn(op, a, b, c, i_arg, C.byref(out_val), C.byref(out_flag))
    if status != 0:
        raise RuntimeError(f"native UI scale op {op} failed: status {status}")
    return out_val.value, bool(out_flag.value)


def _query_json(op: int, payload: bytes = b""):
    _, _, _, query_fn = _binding()
    src = C.create_string_buffer(payload) if payload else None
    needed = C.c_size_t()
    status = query_fn(op, src, len(payload), None, 0, C.byref(needed))
    if status != 0 or not 0 < needed.value <= _LIMIT:
        raise RuntimeError(f"native UI theme query {op} sizing failed: status {status}")
    capacity = needed.value
    buf = C.create_string_buffer(capacity)
    status = query_fn(op, src, len(payload), buf, capacity, C.byref(needed))
    if status != 0 or needed.value != capacity:
        raise RuntimeError(f"native UI theme query {op} read failed: status {status}")
    return json.loads(buf.raw.decode("utf-8"))


def valid_percent(percent) -> bool:
    if type(percent) is not int:
        return False
    _, ok = _scale_call(2, i_arg=percent)
    return ok


def auto_scale(window_w, window_h) -> float:
    try:
        w, h = float(window_w), float(window_h)
    except (TypeError, ValueError):
        return 1.0
    val, _ = _scale_call(0, a=w, b=h)
    return val


def chosen_scale(percent, window_w, window_h) -> float:
    is_int = type(percent) is int
    try:
        w, h = float(window_w), float(window_h)
    except (TypeError, ValueError):
        w, h = 0.0, 0.0
    val, _ = _scale_call(3, a=w, b=h, c=(1.0 if is_int else 0.0), i_arg=(percent if is_int else 0))
    return val


def blender_view_scale(target, effective_now, view_now) -> float:
    try:
        t = float(target)
    except (TypeError, ValueError):
        t = 1.0
    try:
        eff, vn = float(effective_now), float(view_now)
    except (TypeError, ValueError):
        eff, vn = 1.0, 1.0
    val, _ = _scale_call(1, a=t, b=eff, c=vn)
    return val


def px(value, scale) -> float:
    val, _ = _scale_call(4, a=float(value), b=float(scale))
    return val


def scale_int_px(base: int, scale: float) -> int:
    val, _ = _scale_call(5, a=float(scale), i_arg=int(base))
    return int(val)


def clamp_env_scale(scale: float):
    val, ok = _scale_call(6, a=float(scale))
    return val if ok else None


def srgb_to_linear(component) -> float:
    _, _, color_fn, _ = _binding()
    out = C.c_double()
    status = color_fn(0, float(component), 0.0, 0.0, 0.0, C.byref(out), 1)
    if status != 0:
        raise RuntimeError(f"native srgb_to_linear failed: status {status}")
    return out.value


def rgb01(rgb, alpha: float = 1.0) -> tuple[float, float, float, float]:
    _, _, color_fn, _ = _binding()
    out = (C.c_double * 4)()
    status = color_fn(1, float(rgb[0]), float(rgb[1]), float(rgb[2]), float(alpha), out, 4)
    if status != 0:
        raise RuntimeError(f"native rgb01 failed: status {status}")
    return (out[0], out[1], out[2], out[3])


def linear(rgb, alpha: float = 1.0) -> tuple[float, float, float, float]:
    _, _, color_fn, _ = _binding()
    out = (C.c_double * 4)()
    status = color_fn(2, float(rgb[0]), float(rgb[1]), float(rgb[2]), float(alpha), out, 4)
    if status != 0:
        raise RuntimeError(f"native linear failed: status {status}")
    return (out[0], out[1], out[2], out[3])


def palettes() -> dict[str, dict[str, tuple[int, int, int]]]:
    raw = _query_json(0)
    return {
        theme: {k: (v[0], v[1], v[2]) for k, v in tokens.items()}
        for theme, tokens in raw.items()
    }


def normalize_theme_name(raw: str) -> tuple[bool, str]:
    res = _query_json(1, raw.encode("utf-8"))
    return bool(res["valid"]), str(res["name"])


def _tuple_props(mapping: dict) -> dict:
    return {k: (tuple(v) if isinstance(v, list) else v) for k, v in mapping.items()}


def blender_theme(theme_name: str) -> dict[str, dict]:
    raw = _query_json(2, theme_name.encode("utf-8"))
    return {widget: _tuple_props(props) for widget, props in raw.items()}


def space_colours(theme_name: str) -> dict[str, tuple[tuple[int, int, int], ...]]:
    raw = _query_json(3, theme_name.encode("utf-8"))
    return {
        editor: tuple((c[0], c[1], c[2]) for c in triples)
        for editor, triples in raw.items()
    }


def grid_blend(grid_minor, viewport_bg) -> str:
    payload = json.dumps(
        {"grid_minor": list(grid_minor), "viewport_bg": list(viewport_bg)},
        separators=(",", ":"),
    ).encode("utf-8")
    return str(_query_json(4, payload))


def blender_theme_plan(theme_name: str) -> dict:
    raw = _query_json(5, theme_name.encode("utf-8"))
    return {
        "widgets": {w: _tuple_props(props) for w, props in raw["widgets"].items()},
        "menu_shadow_fac": raw["menu_shadow_fac"],
        "menu_shadow_width": raw["menu_shadow_width"],
        "spaces": {ed: _tuple_props(props) for ed, props in raw["spaces"].items()},
        "editor_border": tuple(raw["editor_border"]),
        "editor_outline": tuple(raw["editor_outline"]),
    }
