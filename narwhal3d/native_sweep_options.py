"""Required Rust-backed option validation and station scaling for ``Sweep1`` and ``Sweep2``.

Python owns only command/UI orchestration and ctypes marshalling to
``narwhal_pure_core``. No Python fallback implementation exists.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading
from typing import NamedTuple

_ABI_VERSION = 1
_SWEEP_OPTIONS_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_SENTINEL_U32 = 0xA5A5_5A5A
_SENTINEL_LEN = 0xDEAD_BEEF

_U8P = ctypes.POINTER(ctypes.c_uint8)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_F64P = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeSweepOptionsError(RuntimeError):
    """Required native Sweep options support is missing, stale, or invalid."""


class _SweepOptionPlanC(ctypes.Structure):
    _fields_ = [
        ("rail_count", ctypes.c_uint32),
        ("closed_sweep", ctypes.c_uint8),
        ("has_start_point", ctypes.c_uint8),
        ("has_end_point", ctypes.c_uint8),
        ("maintain_height", ctypes.c_uint8),
        ("shape_blending", ctypes.c_uint32),
        ("refit_enabled", ctypes.c_uint8),
        ("_pad", ctypes.c_uint8 * 3),
        ("refit_tolerance", ctypes.c_double),
    ]


class SweepOptionPlan(NamedTuple):
    rail_count: int
    closed_sweep: bool
    has_start_point: bool
    has_end_point: bool
    maintain_height: bool
    shape_blending: str
    refit_enabled: bool
    refit_tolerance: float


_BLENDING_NAMES = {0: "Local", 1: "Global"}

_DOMAIN_MESSAGES = {
    2: "Sweep rail_count must be 1 (Sweep1) or 2 (Sweep2)",
    3: "Sweep requires at least one cross-section curve (all-point sweep is not supported)",
    4: "ClosedSweep requires closed rail curve(s)",
    5: "ClosedSweep cannot be combined with Point apex sections",
    6: "MaintainHeight is only supported for Sweep2",
    7: "ShapeBlending must be 'Local' or 'Global'",
    8: "RefitRail/RefitRails tolerance must be a positive finite number (or 0 to disable)",
    9: "Sweep station count or rail span is invalid or degenerate",
}


def _library_name():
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
        raise NativeSweepOptionsError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            core_ver = lib.narwhal_pure_core_abi_version
            core_ver.argtypes, core_ver.restype = [], ctypes.c_uint32
            if core_ver() != _ABI_VERSION:
                raise NativeSweepOptionsError(
                    f"Sweep options native core ABI mismatch: {path}"
                )
            sweep_ver = lib.narwhal_pure_core_sweep_options_abi
            sweep_ver.argtypes, sweep_ver.restype = [], ctypes.c_uint32
            if sweep_ver() != _SWEEP_OPTIONS_ABI_VERSION:
                raise NativeSweepOptionsError(
                    f"Sweep options native ABI mismatch: {path}"
                )

            parse_blending = lib.narwhal_pure_core_sweep_parse_blending_v1
            parse_blending.argtypes = [_U8P, ctypes.c_size_t, _U32P]
            parse_blending.restype = ctypes.c_int32

            validate = lib.narwhal_pure_core_sweep_validate_v1
            validate.argtypes = [
                ctypes.c_uint32,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_size_t,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint32,
                ctypes.c_double,
                ctypes.POINTER(_SweepOptionPlanC),
            ]
            validate.restype = ctypes.c_int32

            scales = lib.narwhal_pure_core_sweep_station_scales_v1
            scales.argtypes = [
                ctypes.c_size_t,
                ctypes.c_uint32,
                ctypes.c_double,
                _F64P,
                ctypes.c_size_t,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint32,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            scales.restype = ctypes.c_int32

            refit_budget = lib.narwhal_pure_core_sweep_refit_budget_v1
            refit_budget.argtypes = [ctypes.c_double, ctypes.c_double, _U32P]
            refit_budget.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeSweepOptionsError(
                f"required Sweep options native library missing or stale: {path}: {exc}"
            ) from exc

        bundle = {
            "lib": lib,
            "parse_blending": parse_blending,
            "validate": validate,
            "scales": scales,
            "refit_budget": refit_budget,
        }
        _cache = (signature, bundle)
        return bundle


def require_support():
    """Verify the required native sweep-options ABI is available."""
    _binding()
    return True


def _raise_for_rc(rc, context):
    if rc in _DOMAIN_MESSAGES:
        raise ValueError(_DOMAIN_MESSAGES[rc])
    raise NativeSweepOptionsError(f"Sweep options native {context} failed ({rc})")


def _parse_blending_code(mode):
    global _native_calls
    if not isinstance(mode, str):
        raise ValueError(f"ShapeBlending must be 'Local' or 'Global' (got {mode!r})")
    raw = mode.encode("utf-8")
    buf = (ctypes.c_uint8 * len(raw)).from_buffer_copy(raw) if raw else None
    out_code = ctypes.c_uint32(_SENTINEL_U32)
    bundle = _binding()
    try:
        rc = bundle["parse_blending"](buf, len(raw), ctypes.byref(out_code))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSweepOptionsError(f"Sweep options parse_blending call failed: {exc}") from exc
    if rc != 0:
        if out_code.value != _SENTINEL_U32:
            raise NativeSweepOptionsError("Sweep options native error wrote out_code")
        _raise_for_rc(rc, "parse_blending")
    if out_code.value not in _BLENDING_NAMES:
        raise NativeSweepOptionsError(f"Sweep options returned invalid blending code {out_code.value}")
    _native_calls += 1
    return int(out_code.value)


def parse_shape_blending(mode):
    """Validate and canonicalize a ``ShapeBlending`` name via Rust."""
    return _BLENDING_NAMES[_parse_blending_code(mode)]


def validate_sweep_options(
    *,
    rail_count,
    rail_a_closed,
    rail_b_closed=False,
    section_count=1,
    closed_sweep=False,
    has_start_point=False,
    has_end_point=False,
    maintain_height=False,
    shape_blending="Local",
    refit_tolerance=0.0,
):
    """Validate and normalize ``Sweep1`` / ``Sweep2`` options in Rust."""
    global _native_calls
    if type(rail_count) is bool or not isinstance(rail_count, int):
        raise ValueError("rail_count must be an integer")
    if type(section_count) is bool or not isinstance(section_count, int) or section_count < 0:
        raise ValueError("section_count must be a non-negative integer")
    try:
        tol = float(refit_tolerance)
    except (TypeError, ValueError) as exc:
        raise ValueError(_DOMAIN_MESSAGES[8]) from exc

    blending_code = _parse_blending_code(shape_blending)
    out_plan = _SweepOptionPlanC()
    out_plan.rail_count = _SENTINEL_U32
    bundle = _binding()
    try:
        rc = bundle["validate"](
            rail_count,
            int(bool(rail_a_closed)),
            int(bool(rail_b_closed)),
            section_count,
            int(bool(closed_sweep)),
            int(bool(has_start_point)),
            int(bool(has_end_point)),
            int(bool(maintain_height)),
            blending_code,
            tol,
            ctypes.byref(out_plan),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSweepOptionsError(f"Sweep options validate call failed: {exc}") from exc

    if rc != 0:
        if out_plan.rail_count != _SENTINEL_U32:
            raise NativeSweepOptionsError("Sweep options native error wrote out_plan")
        _raise_for_rc(rc, "validate")

    if out_plan.shape_blending not in _BLENDING_NAMES:
        raise NativeSweepOptionsError("Sweep options returned invalid plan shape_blending")
    _native_calls += 1
    return SweepOptionPlan(
        rail_count=int(out_plan.rail_count),
        closed_sweep=bool(out_plan.closed_sweep),
        has_start_point=bool(out_plan.has_start_point),
        has_end_point=bool(out_plan.has_end_point),
        maintain_height=bool(out_plan.maintain_height),
        shape_blending=_BLENDING_NAMES[int(out_plan.shape_blending)],
        refit_enabled=bool(out_plan.refit_enabled),
        refit_tolerance=float(out_plan.refit_tolerance),
    )


def compute_station_scales(
    station_count,
    *,
    rail_count=1,
    base_span=1.0,
    station_spans=None,
    maintain_height=False,
    has_start_point=False,
    has_end_point=False,
    shape_blending="Local",
):
    """Compute per-station ``(sx, sy, sz)`` scale triples in Rust."""
    global _native_calls
    if type(station_count) is bool or not isinstance(station_count, int) or station_count < 0:
        raise ValueError(_DOMAIN_MESSAGES[9])
    blending_code = _parse_blending_code(shape_blending)
    spans_list = list(station_spans) if station_spans is not None else []
    if spans_list:
        in_buf = array.array("d", (float(s) for s in spans_list))
        in_ptr = (ctypes.c_double * len(in_buf)).from_buffer(in_buf)
    else:
        in_buf, in_ptr = None, None

    needed = station_count * 3
    out_buf = array.array("d", [math.nan]) * needed if needed else None
    out_ptr = (ctypes.c_double * needed).from_buffer(out_buf) if needed else None
    out_len = ctypes.c_size_t(_SENTINEL_LEN)

    bundle = _binding()
    try:
        rc = bundle["scales"](
            station_count,
            int(rail_count),
            float(base_span),
            in_ptr,
            len(spans_list),
            int(bool(maintain_height)),
            int(bool(has_start_point)),
            int(bool(has_end_point)),
            blending_code,
            out_ptr,
            needed,
            ctypes.byref(out_len),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSweepOptionsError(f"Sweep options station_scales call failed: {exc}") from exc

    if rc != 0:
        if rc != 1 and out_len.value != _SENTINEL_LEN:
            raise NativeSweepOptionsError("Sweep options native error wrote out_len")
        _raise_for_rc(rc, "station_scales")

    if out_len.value != needed or (out_buf is not None and any(not math.isfinite(v) for v in out_buf)):
        raise NativeSweepOptionsError("Sweep options native returned malformed station scales")
    _native_calls += 1
    return [(out_buf[i], out_buf[i + 1], out_buf[i + 2]) for i in range(0, needed, 3)]


def refit_initial_point_count(rail_length, tolerance):
    """Return Rust's initial control-point budget for ``RefitRail`` / ``RefitRails``."""
    global _native_calls
    out_pts = ctypes.c_uint32(_SENTINEL_U32)
    bundle = _binding()
    try:
        rc = bundle["refit_budget"](float(rail_length), float(tolerance), ctypes.byref(out_pts))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSweepOptionsError(f"Sweep options refit_budget call failed: {exc}") from exc
    if rc != 0:
        if out_pts.value != _SENTINEL_U32:
            raise NativeSweepOptionsError("Sweep options native error wrote out_points")
        _raise_for_rc(rc, "refit_budget")
    _native_calls += 1
    return int(out_pts.value)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
