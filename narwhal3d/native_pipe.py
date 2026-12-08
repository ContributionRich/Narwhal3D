"""Required Rust-backed option validation and normalization for ``Pipe``.

Python owns only marshalling command options via ctypes to
``narwhal_pure_core`` and validating the native reply. No Python fallback
implementation exists; if the native library is missing or stale, a named
``NativePipeError`` is raised without changing the document.
"""
from __future__ import annotations

import array
import ctypes
from dataclasses import dataclass
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_SCHEDULE_POINTS = 1024

_PIPE_OK = 0
_PIPE_ERR_SHORT = 1
_PIPE_ERR_INVALID_ABI = -1
_PIPE_ERR_NON_POSITIVE = -2
_PIPE_ERR_EQUAL_WALLS = -3
_PIPE_ERR_INVALID_CAP = -4
_PIPE_ERR_INVALID_SIZE_MODE = -5
_PIPE_ERR_INVALID_BLEND = -6
_PIPE_ERR_INVALID_SCHEDULE = -7

_CAP_NAMES = {0: "None", 1: "Flat", 2: "Round"}
_BLEND_NAMES = {0: "Local", 1: "Global"}

_U8P = ctypes.POINTER(ctypes.c_uint8)
_F64P = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)


class _PipePlanC(ctypes.Structure):
    _fields_ = [
        ("cap", ctypes.c_int32),
        ("blend", ctypes.c_int32),
        ("thick", ctypes.c_uint8),
        ("tapered", ctypes.c_uint8),
        ("_pad", ctypes.c_uint8 * 6),
        ("outer_start", ctypes.c_double),
        ("outer_end", ctypes.c_double),
        ("inner_start", ctypes.c_double),
        ("inner_end", ctypes.c_double),
    ]


_PLANP = ctypes.POINTER(_PipePlanC)

_lock = threading.Lock()
_cache = None


class NativePipeError(RuntimeError):
    """Required native Pipe option support is missing, stale, or invalid."""


@dataclass(frozen=True)
class PipePlan:
    """Validated, normalized Pipe parameters in radius units."""

    cap: str
    blend: str
    thick: bool
    tapered: bool
    outer_start: float
    outer_end: float
    inner_start: float
    inner_end: float


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativePipeError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (
        Path(signature[1]).expanduser()
        if signature[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativePipeError(f"Pipe native ABI mismatch: {path}")

            fn_radius = lib.narwhal_pure_core_pipe_radius_from_input_v1
            fn_radius.argtypes = [ctypes.c_double, ctypes.c_uint8, _F64P]
            fn_radius.restype = ctypes.c_int32

            fn_plan = lib.narwhal_pure_core_pipe_plan_v1
            fn_plan.argtypes = [
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                ctypes.c_uint8,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                _PLANP,
            ]
            fn_plan.restype = ctypes.c_int32

            fn_schedule = lib.narwhal_pure_core_pipe_schedule_v1
            fn_schedule.argtypes = [
                _F64P,
                _F64P,
                ctypes.c_size_t,
                ctypes.c_uint8,
                _F64P,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            fn_schedule.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativePipeError(
                f"required Pipe native library missing or stale: {path}: {exc}"
            ) from exc
        bundle = (fn_radius, fn_plan, fn_schedule)
        _cache = (signature, bundle, lib)
        return bundle


def _utf8_buf(text: str):
    raw = str(text).encode("utf-8")
    if not raw:
        return None, 0
    buf = (ctypes.c_uint8 * len(raw)).from_buffer_copy(raw)
    return buf, len(raw)


def _raise_for_status(rc: int, context: str) -> None:
    if rc == _PIPE_ERR_NON_POSITIVE:
        raise ValueError(f"{context}: radius/diameter must be finite and positive")
    if rc == _PIPE_ERR_EQUAL_WALLS:
        raise ValueError(
            f"{context}: Thick pipe inner and outer wall sizes must differ"
        )
    if rc == _PIPE_ERR_INVALID_CAP:
        raise ValueError(f"{context}: invalid Cap mode (expected None, Flat, or Round)")
    if rc == _PIPE_ERR_INVALID_SIZE_MODE:
        raise ValueError(
            f"{context}: invalid Diameter/Radius mode (expected Radius or Diameter)"
        )
    if rc == _PIPE_ERR_INVALID_BLEND:
        raise ValueError(
            f"{context}: invalid ShapeBlending mode (expected Local or Global)"
        )
    if rc == _PIPE_ERR_INVALID_SCHEDULE:
        raise ValueError(
            f"{context}: radius schedule requires 2..{_MAX_SCHEDULE_POINTS} distinct "
            "parameters in [0, 1]"
        )
    raise NativePipeError(f"{context}: native ABI error ({rc})")


def radius_from_input(value: float, *, is_diameter: bool = False) -> float:
    """Convert a single entered radius or diameter to a validated radius in Rust."""
    fn_radius, _, _ = _binding()
    out = ctypes.c_double(0.0)
    rc = int(fn_radius(float(value), 1 if is_diameter else 0, ctypes.byref(out)))
    if rc != _PIPE_OK:
        _raise_for_status(rc, "Pipe")
    return float(out.value)


def plan_pipe(
    *,
    cap: str = "Flat",
    size_mode: str = "Radius",
    blend: str = "Local",
    thick: bool = False,
    start_value: float = 1.0,
    end_value: float = 1.0,
    second_start_value: float = 0.0,
    second_end_value: float = 0.0,
) -> PipePlan:
    """Validate and normalize Pipe options via ``narwhal_pure_core``."""
    _, fn_plan, _ = _binding()
    cap_buf, cap_len = _utf8_buf(cap)
    size_buf, size_len = _utf8_buf(size_mode)
    blend_buf, blend_len = _utf8_buf(blend)
    out = _PipePlanC()
    rc = int(
        fn_plan(
            cap_buf,
            cap_len,
            size_buf,
            size_len,
            blend_buf,
            blend_len,
            1 if thick else 0,
            float(start_value),
            float(end_value),
            float(second_start_value),
            float(second_end_value),
            ctypes.byref(out),
        )
    )
    if rc != _PIPE_OK:
        _raise_for_status(rc, "Pipe")
    cap_name = _CAP_NAMES.get(int(out.cap))
    blend_name = _BLEND_NAMES.get(int(out.blend))
    if cap_name is None or blend_name is None:
        raise NativePipeError(
            f"Pipe: unexpected native plan enums (cap={out.cap}, blend={out.blend})"
        )
    return PipePlan(
        cap=cap_name,
        blend=blend_name,
        thick=bool(out.thick),
        tapered=bool(out.tapered),
        outer_start=float(out.outer_start),
        outer_end=float(out.outer_end),
        inner_start=float(out.inner_start),
        inner_end=float(out.inner_end),
    )


def normalize_radius_schedule(
    params, values, *, is_diameter: bool = False
) -> list[tuple[float, float]]:
    """Validate, convert, and sort a ``(param, radius)`` schedule in Rust."""
    _, _, fn_schedule = _binding()
    p_list = [float(x) for x in params]
    v_list = [float(x) for x in values]
    if len(p_list) != len(v_list):
        raise ValueError("Pipe: parameter and radius counts must match")
    count = len(p_list)
    if count < 2 or count > _MAX_SCHEDULE_POINTS:
        raise ValueError(
            f"Pipe: radius schedule requires 2..{_MAX_SCHEDULE_POINTS} distinct "
            "parameters in [0, 1]"
        )

    p_arr = array.array("d", p_list)
    v_arr = array.array("d", v_list)
    p_view = (ctypes.c_double * count).from_buffer(p_arr)
    v_view = (ctypes.c_double * count).from_buffer(v_arr)
    needed = ctypes.c_size_t(0)
    diam_flag = 1 if is_diameter else 0

    rc = int(
        fn_schedule(
            p_view, v_view, count, diam_flag, None, None, 0, ctypes.byref(needed)
        )
    )
    if rc != _PIPE_ERR_SHORT:
        _raise_for_status(rc, "Pipe")
    req = int(needed.value)
    if req != count:
        raise NativePipeError(
            f"Pipe: native schedule length mismatch ({req} vs {count})"
        )

    out_p_arr = array.array("d", [0.0] * req)
    out_r_arr = array.array("d", [0.0] * req)
    out_p_view = (ctypes.c_double * req).from_buffer(out_p_arr)
    out_r_view = (ctypes.c_double * req).from_buffer(out_r_arr)

    rc2 = int(
        fn_schedule(
            p_view,
            v_view,
            count,
            diam_flag,
            out_p_view,
            out_r_view,
            req,
            ctypes.byref(needed),
        )
    )
    if rc2 != _PIPE_OK:
        _raise_for_status(rc2, "Pipe")
    return list(zip(out_p_arr, out_r_arr))
