"""Required Rust-backed option validation, Sweep2 station scaling, and rail-refit
search planning for ``Sweep1`` and ``Sweep2``.

Python owns only host glue and ctypes marshalling to ``narwhal_pure_core``.
No Python fallback implementation exists.
"""
from __future__ import annotations

import ctypes
import os
from pathlib import Path
import sys
import threading
from typing import NamedTuple

_ABI_VERSION = 1
_SWEEP_OPTIONS_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_SENTINEL_U32 = 0xA5A5_5A5A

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
        ("maintain_height", ctypes.c_uint8),
        ("refit_enabled", ctypes.c_uint8),
        ("_pad", ctypes.c_uint8 * 2),
        ("refit_tolerance", ctypes.c_double),
    ]


class SweepOptionPlan(NamedTuple):
    rail_count: int
    maintain_height: bool
    refit_enabled: bool
    refit_tolerance: float


_DOMAIN_MESSAGES = {
    2: "Sweep rail_count must be 1 (Sweep1) or 2 (Sweep2)",
    3: "Sweep requires at least one cross-section curve (all-point sweep is not supported)",
    4: "ClosedSweep is not implemented yet",
    5: "Point is not implemented yet",
    6: "MaintainHeight is only supported for Sweep2",
    7: "RefitRail/RefitRails tolerance must be a positive finite number (or 0 to disable)",
    8: "Sweep station count, rail length, or rail span is invalid or degenerate",
    9: "RefitRail/RefitRails could not fit the rail within tolerance",
}


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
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

            validate = lib.narwhal_pure_core_sweep_validate_v1
            validate.argtypes = [
                ctypes.c_uint32,
                ctypes.c_size_t,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_double,
                ctypes.POINTER(_SweepOptionPlanC),
            ]
            validate.restype = ctypes.c_int32

            scales = lib.narwhal_pure_core_sweep_station_scales_v1
            scales.argtypes = [
                ctypes.c_size_t,
                ctypes.c_double,
                _F64P,
                ctypes.c_size_t,
                ctypes.c_uint8,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            scales.restype = ctypes.c_int32

            refit_budget = lib.narwhal_pure_core_sweep_refit_budget_v1
            refit_budget.argtypes = [ctypes.c_double, ctypes.c_double, _U32P]
            refit_budget.restype = ctypes.c_int32

            refit_step_fn = lib.narwhal_pure_core_sweep_refit_step_v1
            refit_step_fn.argtypes = [
                ctypes.c_uint32,
                ctypes.c_double,
                ctypes.c_double,
                _U32P,
            ]
            refit_step_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeSweepOptionsError(
                f"required Sweep options native library missing or stale: {path}: {exc}"
            ) from exc

        bundle = {
            "lib": lib,
            "validate": validate,
            "scales": scales,
            "refit_budget": refit_budget,
            "refit_step": refit_step_fn,
        }
        _cache = (signature, bundle)
        return bundle


def _raise_for_rc(rc, context):
    if rc in _DOMAIN_MESSAGES:
        raise ValueError(_DOMAIN_MESSAGES[rc])
    raise NativeSweepOptionsError(f"Sweep options native {context} failed ({rc})")


def validate_sweep_options(
    *,
    rail_count,
    section_count=1,
    closed_sweep=False,
    has_start_point=False,
    has_end_point=False,
    maintain_height=False,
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
        raise ValueError(_DOMAIN_MESSAGES[7]) from exc

    out_plan = _SweepOptionPlanC()
    out_plan.rail_count = _SENTINEL_U32
    bundle = _binding()
    try:
        rc = bundle["validate"](
            rail_count,
            section_count,
            int(bool(closed_sweep)),
            int(bool(has_start_point)),
            int(bool(has_end_point)),
            int(bool(maintain_height)),
            tol,
            ctypes.byref(out_plan),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSweepOptionsError(f"Sweep options validate call failed: {exc}") from exc

    if rc != 0:
        if out_plan.rail_count != _SENTINEL_U32:
            raise NativeSweepOptionsError("Sweep options native error wrote out_plan")
        _raise_for_rc(rc, "validate")

    _native_calls += 1
    return SweepOptionPlan(
        rail_count=int(out_plan.rail_count),
        maintain_height=bool(out_plan.maintain_height),
        refit_enabled=bool(out_plan.refit_enabled),
        refit_tolerance=float(out_plan.refit_tolerance),
    )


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


def refit_step(current_points, deviation, tolerance):
    """Return ``0`` when refit converged, or the next point budget to try, via Rust."""
    global _native_calls
    out_next = ctypes.c_uint32(_SENTINEL_U32)
    bundle = _binding()
    try:
        rc = bundle["refit_step"](
            int(current_points),
            float(deviation),
            float(tolerance),
            ctypes.byref(out_next),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSweepOptionsError(f"Sweep options refit_step call failed: {exc}") from exc
    if rc != 0:
        if out_next.value != _SENTINEL_U32:
            raise NativeSweepOptionsError("Sweep options native error wrote out_next_points")
        _raise_for_rc(rc, "refit_step")
    _native_calls += 1
    return int(out_next.value)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
